package com.androidtools.agent;

import android.net.Network;

import java.io.ByteArrayOutputStream;
import java.io.Closeable;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.EOFException;
import java.io.IOException;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.InetAddress;
import java.net.Inet6Address;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.security.SecureRandom;
import java.util.Arrays;
import java.util.Base64;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.Semaphore;

/** Private authenticated endpoint for the packet engine; only upstream sockets are protected. */
final class TunnelProxy implements Closeable {
    private static final int TIMEOUT = 5000;
    private static final int UDP_IDLE = 60000;
    private static final int MAX_UDP = 65507;
    private final AgentVpnService vpn;
    private final ServerSocket server;
    private final Semaphore flows = new Semaphore(128);
    private final Set<Closeable> sockets = ConcurrentHashMap.newKeySet();
    private final String type;
    private final String host;
    private final int port;
    private final byte[] username;
    private final byte[] password;
    private final String enginePassword;
    private final InetAddress dns;
    private final boolean doh;
    private boolean closed;
    private static final byte[] SUCCESS = {5, 0, 0, 1, 0, 0, 0, 0, 0, 0};

    TunnelProxy(AgentVpnService vpn, String type, String host, int port,
                String username, String password, InetAddress dns, boolean doh) throws IOException {
        this.vpn = vpn;
        this.type = type;
        this.host = host;
        this.port = port;
        this.username = username.getBytes(StandardCharsets.UTF_8);
        this.password = password.getBytes(StandardCharsets.UTF_8);
        this.dns = dns;
        this.doh = doh;
        byte[] nonce = new byte[24];
        new SecureRandom().nextBytes(nonce);
        enginePassword = Base64.getUrlEncoder().withoutPadding().encodeToString(nonce);
        // Explicit IPv4: the native client config uses this same numeric endpoint.
        server = new ServerSocket(0, 32, InetAddress.getByAddress(new byte[]{127, 0, 0, 1}));
        fork("vpn-proxy", this::accept);
    }

    String engineConfig() {
        return "tunnel:\n  mtu: 1500\n  ipv4: 198.18.0.1\n  ipv6: 'fd00:4154::1'\n"
            + "socks5:\n  address: 127.0.0.1\n  port: " + server.getLocalPort()
            + "\n  udp: tcp\n  username: agent\n  password: " + enginePassword
            + "\nmisc:\n  connect-timeout: 10000\n  read-write-timeout: 60000\n";
    }

    private interface Task { void run() throws IOException; }

    private static Thread fork(String name, Task task) {
        Thread thread = new Thread(() -> {
            try { task.run(); } catch (IOException ignored) { /* one flow ended */ }
        }, name);
        thread.setDaemon(true);
        thread.start();
        return thread;
    }

    private void accept() throws IOException {
        while (!server.isClosed()) {
            Socket client = server.accept();
            if (!flows.tryAcquire()) {
                client.close();
                continue;
            }
            fork("vpn-flow", () -> {
                try (Socket owned = track(client)) {
                    serve(owned);
                } finally {
                    sockets.remove(client);
                    flows.release();
                }
            });
        }
    }

    private <T extends Closeable> T track(T socket) throws IOException {
        synchronized (sockets) {
            if (!closed) {
                sockets.add(socket);
                return socket;
            }
        }
        socket.close();
        throw new IOException("Tunnel closed");
    }

    @Override public void close() {
        synchronized (sockets) {
            closed = true;
            closeQuietly(server);
            for (Closeable socket : sockets) closeQuietly(socket);
            sockets.clear();
        }
    }

    private static void closeQuietly(Closeable socket) {
        if (socket == null) return;
        try { socket.close(); } catch (IOException ignored) { }
    }

    private void serve(Socket client) throws IOException {
        client.setSoTimeout(TIMEOUT);
        DataInputStream in = new DataInputStream(client.getInputStream());
        DataOutputStream out = new DataOutputStream(client.getOutputStream());
        require(in.readUnsignedByte() == 5);
        byte[] methods = bytes(in, in.readUnsignedByte());
        boolean auth = false;
        for (byte method : methods) auth |= method == 2;
        out.write(new byte[]{5, auth ? (byte) 2 : (byte) 0xff});
        if (!auth) return;
        require(in.readUnsignedByte() == 1);
        byte[] user = bytes(in, in.readUnsignedByte());
        byte[] pass = bytes(in, in.readUnsignedByte());
        boolean accepted = Arrays.equals(user, "agent".getBytes(StandardCharsets.US_ASCII))
            && java.security.MessageDigest.isEqual(pass, enginePassword.getBytes(StandardCharsets.US_ASCII));
        out.write(new byte[]{1, accepted ? (byte) 0 : (byte) 1});
        if (!accepted) return;

        require(in.readUnsignedByte() == 5);
        int command = in.readUnsignedByte();
        require(in.readUnsignedByte() == 0);
        Address destination = Address.read(in);
        if (command == 1 && doh && isResolver(destination)) {
            out.write(SUCCESS);
            client.setSoTimeout(UDP_IDLE);
            while (true) {
                byte[] request = bytes(in, in.readUnsignedShort());
                byte[] response = resolve(destination, request);
                out.writeShort(response.length);
                out.write(response);
            }
        } else if (command == 1) {
            Socket remote;
            try {
                remote = connect(destination);
            } catch (IOException failure) {
                out.write(new byte[]{5, 1, 0, 1, 0, 0, 0, 0, 0, 0});
                return;
            }
            try (Socket connected = remote) {
                out.write(SUCCESS);
                client.setSoTimeout(0);
                connected.setSoTimeout(0);
                Thread upload = fork("vpn-upload", () -> copy(client, connected));
                copy(connected, client);
                try {
                    upload.join();
                } catch (InterruptedException cancelled) {
                    Thread.currentThread().interrupt();
                }
            } finally {
                sockets.remove(remote);
            }
        } else if (command == 5) { // HEV's private UDP-over-TCP framing.
            out.write(SUCCESS);
            client.setSoTimeout(UDP_IDLE);
            datagrams(in, out);
        } else {
            out.write(new byte[]{5, 7, 0, 1, 0, 0, 0, 0, 0, 0});
        }
    }

    private static void copy(Socket from, Socket to) throws IOException {
        try {
            byte[] chunk = new byte[16384];
            int count;
            while ((count = from.getInputStream().read(chunk)) != -1)
                to.getOutputStream().write(chunk, 0, count);
            to.shutdownOutput();
        } catch (IOException failure) {
            closeQuietly(from);
            closeQuietly(to);
            throw failure;
        }
    }

    private Network proxyNetwork() throws IOException {
        if ("usb".equals(type)) return null;
        Network network = vpn.underlyingNetwork();
        if (network == null) throw new IOException("No physical network");
        return network;
    }

    private Socket dial() throws IOException {
        return dial(proxyNetwork());
    }

    private Socket dial(Network network) throws IOException {
        IOException failure = new IOException("No proxy address");
        // Only the proxy locator is resolved on the physical network.
        InetAddress[] candidates = network == null
            ? new InetAddress[]{InetAddress.getByAddress(new byte[]{127, 0, 0, 1})}
            : network.getAllByName(host);
        for (InetAddress address : candidates) {
            Socket socket = track(new Socket());
            try {
                require(vpn.protect(socket));
                if (network != null) network.bindSocket(socket);
                socket.connect(new InetSocketAddress(address, port), TIMEOUT);
                socket.setSoTimeout(TIMEOUT);
                socket.setTcpNoDelay(true);
                return socket;
            } catch (IOException error) {
                failure = error;
                closeQuietly(socket);
                sockets.remove(socket);
            }
        }
        throw failure;
    }

    void probe() throws IOException {
        Address endpoint = doh ? Address.literal(CloudflareDoh.address(), CloudflareDoh.PORT)
            : Address.literal(dns, 53);
        Socket socket = connect(endpoint);
        try (Socket owned = socket) {
            if (doh) CloudflareDoh.probe(owned);
        } finally {
            sockets.remove(socket);
        }
    }

    private Socket connect(Address destination) throws IOException {
        Socket socket = dial();
        try {
            if ("http".equals(type)) {
                httpConnect(socket, destination);
            } else {
                socksAuth(socket);
                socksRequest(socket, 1, destination);
            }
            return socket;
        } catch (IOException error) {
            closeQuietly(socket);
            sockets.remove(socket);
            throw error;
        }
    }

    private void socksAuth(Socket socket) throws IOException {
        DataOutputStream out = new DataOutputStream(socket.getOutputStream());
        DataInputStream in = new DataInputStream(socket.getInputStream());
        byte method = username.length == 0 && password.length == 0 ? (byte) 0 : (byte) 2;
        out.write(new byte[]{5, 1, method});
        require(in.readUnsignedByte() == 5 && in.readUnsignedByte() == method);
        if (method == 2) {
            out.writeByte(1);
            out.writeByte(username.length);
            out.write(username);
            out.writeByte(password.length);
            out.write(password);
            require(in.readUnsignedByte() == 1 && in.readUnsignedByte() == 0);
        }
    }

    private static Address socksRequest(Socket socket, int command, Address address) throws IOException {
        DataOutputStream out = new DataOutputStream(socket.getOutputStream());
        out.write(new byte[]{5, (byte) command, 0});
        out.write(address.wire);
        DataInputStream in = new DataInputStream(socket.getInputStream());
        require(in.readUnsignedByte() == 5 && in.readUnsignedByte() == 0 && in.readUnsignedByte() == 0);
        return Address.read(in);
    }

    private void httpConnect(Socket socket, Address destination) throws IOException {
        String authority = destination.authority();
        String request = "CONNECT " + authority + " HTTP/1.1\r\nHost: " + authority + "\r\n";
        if (username.length != 0 || password.length != 0) {
            ByteArrayOutputStream value = new ByteArrayOutputStream();
            value.write(username, 0, username.length);
            value.write(':');
            value.write(password, 0, password.length);
            request += "Proxy-Authorization: Basic "
                + Base64.getEncoder().encodeToString(value.toByteArray()) + "\r\n";
        }
        socket.getOutputStream().write((request + "\r\n").getBytes(StandardCharsets.US_ASCII));

        // Consume only the CONNECT headers; any coalesced payload belongs to the tunnel.
        DataInputStream in = new DataInputStream(socket.getInputStream());
        ByteArrayOutputStream headers = new ByteArrayOutputStream();
        int tail = 0;
        while (headers.size() < 16384 && tail != 0x0d0a0d0a) {
            int value = in.readUnsignedByte();
            headers.write(value);
            tail = (tail << 8) | value;
        }
        require(tail == 0x0d0a0d0a);
        String first = new String(headers.toByteArray(), StandardCharsets.US_ASCII).split("\r\n", 2)[0];
        require(first.matches("HTTP/1\\.[01] 2[0-9]{2}(?: .*)?"));
    }

    private void datagrams(DataInputStream in, DataOutputStream out) throws IOException {
        UdpRelay relay = null;
        try {
            while (true) {
                int length = in.readUnsignedShort();
                int headerLength = in.readUnsignedByte();
                Address target = Address.read(in);
                require(headerLength == target.wire.length + 3 && length <= MAX_UDP);
                byte[] payload = bytes(in, length);
                if (isResolver(target)) {
                    try {
                        replyDatagram(out, target, resolve(target, payload));
                    } catch (IOException ignored) { /* Drop; the resolver can retry. */ }
                } else if ("socks5".equals(type) && target.port != 53) {
                    try {
                        if (relay == null || relay.udp.isClosed()) relay = new UdpRelay(out);
                        relay.send(target, payload);
                    } catch (IOException ignored) {
                        closeQuietly(relay);
                        relay = null;
                    }
                }
            }
        } finally {
            closeQuietly(relay);
        }
    }

    private boolean isResolver(Address address) {
        return address.port == 53 && dns.equals(address.literal);
    }

    private byte[] resolve(Address destination, byte[] payload) throws IOException {
        Address endpoint = doh ? Address.literal(CloudflareDoh.address(), CloudflareDoh.PORT) : destination;
        Socket socket = connect(endpoint);
        try (Socket owned = socket) {
            if (doh) return CloudflareDoh.query(owned, payload);
            DataOutputStream out = new DataOutputStream(owned.getOutputStream());
            out.writeShort(payload.length);
            out.write(payload);
            DataInputStream in = new DataInputStream(owned.getInputStream());
            int size = in.readUnsignedShort();
            require(size >= 12 && size <= MAX_UDP);
            return bytes(in, size);
        } finally {
            sockets.remove(socket);
        }
    }

    private static void replyDatagram(DataOutputStream client, Address source, byte[] response)
            throws IOException {
        synchronized (client) {
            client.writeShort(response.length);
            client.writeByte(source.wire.length + 3);
            client.write(source.wire);
            client.write(response);
        }
    }

    private final class UdpRelay implements Closeable {
        private final Socket control;
        private final DatagramSocket udp;

        UdpRelay(DataOutputStream client) throws IOException {
            Network network = proxyNetwork();
            control = dial(network);
            DatagramSocket datagram = null;
            try {
                socksAuth(control);
                datagram = track(new DatagramSocket());
                require(vpn.protect(datagram));
                network.bindSocket(datagram);
                InetAddress any = InetAddress.getByAddress(new byte[control.getInetAddress().getAddress().length]);
                Address relay = socksRequest(control, 3, Address.literal(any, 0));
                InetAddress address = relay.literal == null ? network.getByName(relay.host) : relay.literal;
                if (address.isAnyLocalAddress()) address = control.getInetAddress();
                require(relay.port != 0);
                datagram.connect(address, relay.port);
                datagram.setSoTimeout(UDP_IDLE);
                control.setSoTimeout(0);
                udp = datagram;
                fork("vpn-udp", () -> {
                    try {
                        receive(client);
                    } finally {
                        close();
                    }
                });
                fork("vpn-udp-control", () -> {
                    try {
                        control.getInputStream().read();
                    } finally {
                        close();
                    }
                });
            } catch (IOException failure) {
                closeQuietly(datagram);
                if (datagram != null) sockets.remove(datagram);
                closeQuietly(control);
                sockets.remove(control);
                throw failure;
            }
        }

        void send(Address target, byte[] data) throws IOException {
            if (3 + target.wire.length + data.length > MAX_UDP) return;
            byte[] packet = new byte[3 + target.wire.length + data.length];
            System.arraycopy(target.wire, 0, packet, 3, target.wire.length);
            System.arraycopy(data, 0, packet, 3 + target.wire.length, data.length);
            udp.send(new DatagramPacket(packet, packet.length));
        }

        private void receive(DataOutputStream client) throws IOException {
            while (!udp.isClosed()) {
                byte[] data = new byte[MAX_UDP];
                DatagramPacket packet = new DatagramPacket(data, data.length);
                udp.receive(packet);
                DataInputStream input = new DataInputStream(
                    new java.io.ByteArrayInputStream(data, 0, packet.getLength()));
                try {
                    require(input.readUnsignedShort() == 0 && input.readUnsignedByte() == 0);
                    Address source = Address.read(input);
                    if (source.literal == null || source.port == 53) continue;
                    replyDatagram(client, source, bytes(input, input.available()));
                } catch (EOFException ignored) { /* Malformed datagram. */ }
            }
        }

        @Override public void close() {
            udp.close();
            closeQuietly(control);
            sockets.remove(udp);
            sockets.remove(control);
        }
    }

    private static final class Address {
        final byte[] wire;
        final InetAddress literal;
        final String host;
        final int port;

        Address(byte[] wire, InetAddress literal, String host, int port) {
            this.wire = wire;
            this.literal = literal;
            this.host = host;
            this.port = port;
        }

        static Address literal(InetAddress address, int port) {
            byte[] ip = address.getAddress();
            byte[] encoded = new byte[ip.length + 3];
            encoded[0] = (byte) (ip.length == 4 ? 1 : 4);
            System.arraycopy(ip, 0, encoded, 1, ip.length);
            encoded[encoded.length - 2] = (byte) (port >> 8);
            encoded[encoded.length - 1] = (byte) port;
            return new Address(encoded, address, address.getHostAddress(), port);
        }

        static Address read(DataInputStream input) throws IOException {
            int kind = input.readUnsignedByte();
            if (kind == 1 || kind == 4) {
                InetAddress ip = kind == 1 ? InetAddress.getByAddress(bytes(input, 4))
                    : Inet6Address.getByAddress(null, bytes(input, 16), -1);
                return literal(ip, input.readUnsignedShort());
            }
            require(kind == 3);
            int length = input.readUnsignedByte();
            require(length > 0);
            byte[] domain = bytes(input, length);
            int port = input.readUnsignedShort();
            String host = new String(domain, StandardCharsets.US_ASCII);
            require(host.matches("[A-Za-z0-9.\\-]+"));
            byte[] wire = new byte[length + 4];
            wire[0] = 3;
            wire[1] = (byte) length;
            System.arraycopy(domain, 0, wire, 2, length);
            wire[length + 2] = (byte) (port >> 8);
            wire[length + 3] = (byte) port;
            return new Address(wire, null, host, port);
        }

        String authority() {
            return (host.indexOf(':') >= 0 ? "[" + host + "]" : host) + ":" + port;
        }
    }

    private static byte[] bytes(DataInputStream input, int length) throws IOException {
        byte[] result = new byte[length];
        input.readFully(result);
        return result;
    }

    private static void require(boolean valid) throws IOException {
        if (!valid) throw new IOException("Proxy protocol rejected");
    }
}

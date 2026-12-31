package com.androidtools.agent;

import javax.net.ssl.SNIHostName;
import javax.net.ssl.SSLParameters;
import javax.net.ssl.SSLSocket;
import javax.net.ssl.SSLSocketFactory;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.Socket;
import java.net.UnknownHostException;
import java.nio.charset.StandardCharsets;
import java.util.Collections;
import java.util.Locale;

/** Cloudflare DoH over an already established and protected proxy tunnel. */
final class CloudflareDoh {
    private static final String HOST = "cloudflare-dns.com";
    private static final String MIME = "application/dns-message";
    private static final int MAX_MESSAGE = 65507;
    private static final int MAX_LINE = 8192;
    static final int PORT = 443;

    private CloudflareDoh() { }

    static InetAddress address() throws UnknownHostException {
        return InetAddress.getByAddress(new byte[]{1, 1, 1, 1});
    }

    static void probe(Socket tunnel) throws IOException {
        try (SSLSocket socket = open(tunnel)) {
            socket.startHandshake();
        }
    }

    static byte[] query(Socket tunnel, byte[] query) throws IOException {
        if (query.length < 12 || query.length > MAX_MESSAGE) {
            throw new IOException("Invalid DNS message size");
        }
        try (SSLSocket socket = open(tunnel)) {
            socket.startHandshake();
            String headers = "POST /dns-query HTTP/1.1\r\n"
                + "Host: " + HOST + "\r\nAccept: " + MIME + "\r\nContent-Type: " + MIME
                + "\r\nContent-Length: " + query.length + "\r\nConnection: close\r\n\r\n";
            OutputStream out = socket.getOutputStream();
            out.write(headers.getBytes(StandardCharsets.US_ASCII));
            out.write(query);
            out.flush();
            byte[] response = readResponse(new DataInputStream(socket.getInputStream()));
            if (response[0] != query[0] || response[1] != query[1] || (response[2] & 0x80) == 0) {
                throw new IOException("Unexpected DoH response");
            }
            return response;
        }
    }

    private static SSLSocket open(Socket tunnel) throws IOException {
        SSLSocketFactory factory = (SSLSocketFactory) SSLSocketFactory.getDefault();
        SSLSocket socket = (SSLSocket) factory.createSocket(tunnel, HOST, PORT, true);
        SSLParameters settings = socket.getSSLParameters();
        settings.setEndpointIdentificationAlgorithm("HTTPS");
        settings.setServerNames(Collections.singletonList(new SNIHostName(HOST)));
        socket.setSSLParameters(settings);
        socket.setSoTimeout(tunnel.getSoTimeout());
        return socket;
    }

    static byte[] readResponse(DataInputStream in) throws IOException {
        String status = line(in);
        if (!status.matches("HTTP/1\\.[01] 200(?: .*)?")) {
            throw new IOException("Cloudflare DoH rejected the request");
        }
        String contentType = "";
        String encoding = "";
        int length = -1;
        int headers = status.length();
        while (true) {
            String field = line(in);
            if (field.isEmpty()) break;
            headers += field.length() + 2;
            int colon = field.indexOf(':');
            if (headers > 16384 || colon <= 0) throw new IOException("Invalid DoH headers");
            String name = field.substring(0, colon).toLowerCase(Locale.ROOT);
            String value = field.substring(colon + 1).trim();
            switch (name) {
                case "content-type":
                    contentType = value.split(";", 2)[0].trim();
                    break;
                case "transfer-encoding":
                    encoding = value;
                    break;
                case "content-length":
                    if (length != -1) throw new IOException("Ambiguous DoH length");
                    length = size(value, 10);
                    break;
                default:
                    break;
            }
        }
        if (!MIME.equalsIgnoreCase(contentType) || (!encoding.isEmpty() && length >= 0)) {
            throw new IOException("Unexpected DoH response headers");
        }
        byte[] payload;
        if (encoding.equalsIgnoreCase("chunked")) {
            payload = chunks(in);
        } else if (encoding.isEmpty() && length >= 0) {
            payload = new byte[length];
            in.readFully(payload);
        } else if (encoding.isEmpty()) {
            ByteArrayOutputStream output = new ByteArrayOutputStream();
            byte[] chunk = new byte[8192];
            int count;
            while ((count = in.read(chunk)) != -1) {
                if (output.size() + count > MAX_MESSAGE) throw new IOException("DoH response too large");
                output.write(chunk, 0, count);
            }
            payload = output.toByteArray();
        } else {
            throw new IOException("Unsupported DoH response encoding");
        }
        if (payload.length < 12) throw new IOException("Truncated DoH response");
        return payload;
    }

    private static byte[] chunks(DataInputStream in) throws IOException {
        ByteArrayOutputStream data = new ByteArrayOutputStream();
        while (true) {
            int count = size(line(in).split(";", 2)[0], 16);
            if (count == 0) return data.toByteArray();
            if (data.size() + count > MAX_MESSAGE) throw new IOException("DoH response too large");
            byte[] chunk = new byte[count];
            in.readFully(chunk);
            data.write(chunk, 0, count);
            if (!line(in).isEmpty()) throw new IOException("Invalid DoH chunk terminator");
        }
    }

    private static int size(String value, int base) throws IOException {
        try {
            int result = Integer.parseInt(value, base);
            if (result >= 0 && result <= MAX_MESSAGE) return result;
        } catch (NumberFormatException ignored) { }
        throw new IOException("Invalid DoH response length");
    }

    private static String line(DataInputStream in) throws IOException {
        ByteArrayOutputStream line = new ByteArrayOutputStream();
        while (line.size() < MAX_LINE) {
            int next = in.readUnsignedByte();
            if (next == '\r' && in.readUnsignedByte() == '\n') {
                return new String(line.toByteArray(), StandardCharsets.US_ASCII);
            }
            if (next < 32 && next != '\t') break;
            line.write(next);
        }
        throw new IOException("Invalid DoH response line");
    }
}

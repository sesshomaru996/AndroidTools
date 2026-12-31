package com.androidtools.agent;

import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.net.ConnectivityManager;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.VpnService;
import android.os.BatteryManager;
import android.util.AtomicFile;
import android.util.Log;
import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.InetAddress;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.MessageDigest;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;
import javax.net.ssl.HttpsURLConnection;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

final class ControlServer {
    private static final String TAG = "AndroidToolsAgent";
    private static final String SOCKET = "androidtools.agent.v1";
    private static final int ADB_SHELL_UID = 2000;
    private static final int MAX_REQUEST_BYTES = 32768;
    private static final int TIMEOUT_MS = 5000;
    private static final int VERSION = 1;
    private static final byte[] HEX = "0123456789abcdef".getBytes(StandardCharsets.US_ASCII);

    private final Context context;
    private final ConnectivityManager connectivity;
    private final byte[] token;
    private final LocalServerSocket listener;
    private final ThreadPoolExecutor clients = new ThreadPoolExecutor(
            2, 2, 20, TimeUnit.SECONDS, new ArrayBlockingQueue<>(8));
    private String publicIp;
    private Network checkedNetwork;
    private long configuration;

    ControlServer(Context context) throws IOException {
        this.context = context;
        connectivity = context.getSystemService(ConnectivityManager.class);
        token = loadToken(context);
        listener = new LocalServerSocket(SOCKET);
        new Thread(this::accept, "adb-control").start();
    }

    private static byte[] loadToken(Context context) throws IOException {
        AtomicFile storage = new AtomicFile(new File(context.getFilesDir(), "control.token"));
        try {
            byte[] existing = storage.readFully();
            if (new String(existing, StandardCharsets.US_ASCII).matches("[a-f0-9]{64}")) {
                return existing;
            }
        } catch (FileNotFoundException ignored) {
            // First launch.
        }

        byte[] random = new byte[32];
        new SecureRandom().nextBytes(random);
        byte[] encoded = hex(random);
        FileOutputStream stream = storage.startWrite();
        try {
            stream.write(encoded);
            storage.finishWrite(stream);
            return encoded;
        } catch (IOException failure) {
            storage.failWrite(stream);
            throw failure;
        }
    }

    private static byte[] hex(byte[] raw) {
        byte[] encoded = new byte[raw.length * 2];
        for (int index = 0; index < raw.length; index++) {
            encoded[index * 2] = HEX[(raw[index] & 0xff) >>> 4];
            encoded[index * 2 + 1] = HEX[raw[index] & 15];
        }
        return encoded;
    }

    private JSONObject hello(JSONObject request) throws JSONException, GeneralSecurityException {
        String challenge = request.optString("challenge");
        if (!challenge.matches("[a-f0-9]{64}")) {
            throw new GeneralSecurityException("Malformed hello challenge");
        }
        Mac mac = Mac.getInstance("HmacSHA256");
        mac.init(new SecretKeySpec(token, "HmacSHA256"));
        JSONObject response = new JSONObject();
        response.put("request_id", request.optString("request_id"));
        response.put("ok", true);
        response.put("proof", new String(hex(mac.doFinal(challenge.getBytes(StandardCharsets.US_ASCII))),
                StandardCharsets.US_ASCII));
        return response;
    }

    private void accept() {
        while (true) {
            LocalSocket client;
            try {
                client = listener.accept();
            } catch (IOException failure) {
                Log.e(TAG, "ADB control listener stopped", failure);
                return;
            }
            try {
                int user = client.getPeerCredentials().getUid();
                if (user != ADB_SHELL_UID && user != 0) {
                    client.close();
                    continue;
                }
                clients.execute(() -> serve(client));
            } catch (IOException | RejectedExecutionException rejected) {
                try {
                    client.close();
                } catch (IOException ignored) {
                    // The client has disconnected.
                }
            }
        }
    }

    private static JSONObject request(InputStream input) throws IOException, JSONException {
        ByteArrayOutputStream line = new ByteArrayOutputStream();
        for (int value; (value = input.read()) != -1; ) {
            if (value == '\n') {
                return new JSONObject(new String(line.toByteArray(), StandardCharsets.UTF_8));
            }
            if (line.size() >= MAX_REQUEST_BYTES) {
                throw new IOException("Control request exceeds size limit");
            }
            line.write(value);
        }
        return null;
    }

    private void serve(LocalSocket client) {
        try (LocalSocket connection = client) {
            connection.setSoTimeout(TIMEOUT_MS);
            BufferedInputStream input = new BufferedInputStream(connection.getInputStream());
            JSONObject handshake = request(input);
            if (handshake == null || !"hello".equals(handshake.optString("command"))) {
                return;
            }
            reply(connection, hello(handshake));
            for (JSONObject request; (request = request(input)) != null; ) {
                byte[] supplied = request.optString("token").getBytes(StandardCharsets.UTF_8);
                if (!MessageDigest.isEqual(token, supplied)) {
                    return;
                }
                JSONObject response = new JSONObject();
                response.put("request_id", request.optString("request_id"));
                try {
                    dispatch(request);
                    response.put("ok", true);
                } catch (IllegalArgumentException failure) {
                    response.put("ok", false);
                    response.put("error", failure.getMessage());
                } catch (IllegalStateException | SecurityException failure) {
                    response.put("ok", false);
                    response.put("error", "Open AndroidTools Agent on the device and retry.");
                } catch (IOException failure) {
                    response.put("ok", false);
                    response.put("error", "Public IP check failed through the active VPN.");
                }
                response.put("status", status());
                reply(connection, response);
            }
        } catch (IOException | JSONException | GeneralSecurityException ignored) {
            // Disconnected, idle, or malformed client; never log request contents.
        }
    }

    private static void reply(LocalSocket connection, JSONObject response) throws IOException {
        connection.getOutputStream().write((response.toString() + "\n").getBytes(StandardCharsets.UTF_8));
    }

    private void dispatch(JSONObject request) throws IOException {
        switch (request.optString("command")) {
            case "status":
                return;
            case "start":
                start(request);
                return;
            case "stop":
                stop();
                return;
            case "check_ip":
                checkIp();
                return;
            default:
                throw new IllegalArgumentException("Unknown control command.");
        }
    }

    private synchronized void start(JSONObject request) {
        if (VpnService.prepare(context) != null) {
            throw new IllegalArgumentException("Authorize the VPN in AndroidTools Agent first.");
        }
        String host = request.optString("host").trim();
        int port = request.optInt("port", -1);
        String type = request.optString("type", "socks5");
        if (host.isEmpty() || host.length() > 253 || !host.matches("[a-zA-Z0-9._:%\\[\\]-]+")
                || port < 1 || port > 65535) {
            throw new IllegalArgumentException("Enter a valid proxy hostname/IP and port.");
        }
        if (!"socks5".equals(type) && !"http".equals(type) && !"usb".equals(type)) {
            throw new IllegalArgumentException("Unknown proxy type.");
        }
        ArrayList<String> allowed = apps(request, "allowed_apps");
        ArrayList<String> disallowed = apps(request, "disallowed_apps");
        if (!allowed.isEmpty() && !disallowed.isEmpty()) {
            throw new IllegalArgumentException("Choose an allow list or a deny list, not both.");
        }
        Intent intent = new Intent(context, AgentVpnService.class)
                .setAction("com.androidtools.agent.START_VPN")
                .putExtra("host", host)
                .putExtra("port", port)
                .putExtra("type", type)
                .putExtra("dns", request.optString("dns", "1.1.1.1"))
                .putExtra("doh", request.optBoolean("doh", false))
                .putExtra("username", request.optString("username"))
                .putExtra("password", request.optString("password"))
                .putStringArrayListExtra("allowed_apps", allowed)
                .putStringArrayListExtra("disallowed_apps", disallowed);
        context.startForegroundService(intent);
        clearIp();
    }

    private static ArrayList<String> apps(JSONObject request, String key) {
        ArrayList<String> result = new ArrayList<>();
        JSONArray items = request.optJSONArray(key);
        if (items == null) {
            if (request.has(key) && !request.isNull(key)) {
                throw new IllegalArgumentException("App lists must contain package names.");
            }
            return result;
        }
        for (int index = 0; index < items.length(); index++) {
            String name = items.optString(index);
            if (!name.matches("[a-zA-Z0-9_]+(\\.[a-zA-Z0-9_]+)*")) {
                throw new IllegalArgumentException("App lists must contain package names.");
            }
            result.add(name);
        }
        return result;
    }

    private synchronized void stop() {
        context.stopService(new Intent(context, AgentVpnService.class));
        clearIp();
    }

    private void clearIp() {
        configuration++;
        publicIp = null;
        checkedNetwork = null;
    }

    private Network activeVpn() {
        Network network = connectivity.getActiveNetwork();
        NetworkCapabilities capabilities = connectivity.getNetworkCapabilities(network);
        return capabilities != null && capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
                ? network : null;
    }

    private void checkIp() throws IOException {
        Network vpn;
        long version;
        synchronized (this) {
            vpn = activeVpn();
            if (vpn == null || !"running".equals(AgentVpnService.status().optString("status"))) {
                throw new IllegalArgumentException("The Agent is not routed through its VPN.");
            }
            publicIp = null;
            checkedNetwork = null;
            version = configuration;
        }
        HttpsURLConnection request = (HttpsURLConnection) vpn.openConnection(
                new URL("https://api.ipify.org"));
        request.setInstanceFollowRedirects(false);
        request.setConnectTimeout(TIMEOUT_MS);
        request.setReadTimeout(TIMEOUT_MS);
        try {
            if (request.getResponseCode() != 200) {
                throw new IOException("Unexpected public IP response");
            }
            String address;
            try (InputStream input = request.getInputStream()) {
                ByteArrayOutputStream response = new ByteArrayOutputStream();
                for (int value; (value = input.read()) != -1; ) {
                    if (response.size() >= 80) {
                        throw new IOException("Unexpected public IP response length");
                    }
                    response.write(value);
                }
                address = new String(response.toByteArray(), StandardCharsets.US_ASCII).trim();
            }
            if (!address.matches("[0-9]{1,3}(\\.[0-9]{1,3}){3}") && !address.matches("[a-fA-F0-9:]+:[a-fA-F0-9:]+")) {
                throw new IOException("Invalid public IP response");
            }
            String validated = InetAddress.getByName(address).getHostAddress();
            synchronized (this) {
                if (version != configuration || !vpn.equals(activeVpn())) {
                    throw new IllegalArgumentException("The VPN changed during the IP check.");
                }
                publicIp = validated;
                checkedNetwork = vpn;
            }
        } finally {
            request.disconnect();
        }
    }

    private synchronized JSONObject status() throws JSONException {
        JSONObject vpn = AgentVpnService.status();
        String state = vpn.optString("status", "stopped");
        JSONObject result = new JSONObject();
        result.put("version", VERSION);
        result.put("heartbeat_ms", System.currentTimeMillis());
        result.put("vpn_prepared", VpnService.prepare(context) == null);
        result.put("vpn_state", state);
        result.put("vpn_error", vpn.opt("error") == null ? JSONObject.NULL : vpn.opt("error"));
        result.put("network", networkType());
        result.put("rx_bytes", vpn.optLong("rx_bytes"));
        result.put("tx_bytes", vpn.optLong("tx_bytes"));
        result.put("rx_packets", vpn.optLong("rx_packets"));
        result.put("tx_packets", vpn.optLong("tx_packets"));
        result.put("public_ip", "running".equals(state) && checkedNetwork != null
                && checkedNetwork.equals(activeVpn()) ? publicIp : JSONObject.NULL);

        Intent battery = context.registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
        int level = battery == null ? -1 : battery.getIntExtra(BatteryManager.EXTRA_LEVEL, -1);
        int scale = battery == null ? 0 : battery.getIntExtra(BatteryManager.EXTRA_SCALE, 0);
        int temperature = battery == null ? Integer.MIN_VALUE
                : battery.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, Integer.MIN_VALUE);
        result.put("battery_percent", level >= 0 && scale > 0 ? Math.round(100f * level / scale) : JSONObject.NULL);
        result.put("battery_temperature_c", temperature != Integer.MIN_VALUE ? temperature / 10.0 : JSONObject.NULL);
        return result;
    }

    private String networkType() {
        NetworkCapabilities active = connectivity.getNetworkCapabilities(connectivity.getActiveNetwork());
        if (active == null) {
            return "offline";
        }
        if (active.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)) {
            return "wifi";
        }
        if (active.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) {
            return "cellular";
        }
        if (active.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)) {
            return "ethernet";
        }
        return "other";
    }
}

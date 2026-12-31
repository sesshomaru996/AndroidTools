package com.androidtools.agent;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.VpnService;
import android.os.Build;
import android.os.IBinder;
import android.os.ParcelFileDescriptor;
import android.system.Os;
import android.system.OsConstants;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.IOException;
import java.net.InetAddress;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;

public final class AgentVpnService extends VpnService {
    public static final String START = "com.androidtools.agent.START_VPN";
    public static final String STOP = "com.androidtools.agent.STOP_VPN";
    private static final String CHANNEL = "agent-vpn";
    private static final int NOTIFICATION = 201;
    private static final ScheduledExecutorService lifecycle = Executors.newSingleThreadScheduledExecutor();
    // Probes never block status, reconfiguration, or Stop.
    private static final ScheduledExecutorService health = Executors.newScheduledThreadPool(2);
    private static volatile State state = new State("stopped", "");
    private static volatile boolean libraryLoaded;

    private static final class State {
        final String status;
        final String error;
        State(String status, String error) {
            this.status = status;
            this.error = error;
        }
    }

    private static native void resetEngine();
    private static native void stopEngine();
    private static native int runEngine(byte[] config, int fd);
    private static native long[] engineStats();

    private volatile Session session;
    private volatile boolean destroyed;

    public static JSONObject status() {
        State current = state;
        long[] stats = libraryLoaded ? engineStats() : new long[4];
        JSONObject result = new JSONObject();
        try {
            result.put("status", current.status);
            result.put("error", current.error);
            result.put("tx_packets", stats[0]);
            result.put("tx_bytes", stats[1]);
            result.put("rx_packets", stats[2]);
            result.put("rx_bytes", stats[3]);
        } catch (JSONException impossible) {
            throw new IllegalStateException(impossible);
        }
        return result;
    }

    @Override public IBinder onBind(Intent intent) {
        return super.onBind(intent);
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent == null || STOP.equals(intent.getAction())) {
            stopSelfResult(startId);
            return START_NOT_STICKY;
        }
        if (!START.equals(intent.getAction())) {
            stopSelfResult(startId);
            return START_NOT_STICKY;
        }
        NotificationManager manager = getSystemService(NotificationManager.class);
        manager.createNotificationChannel(new NotificationChannel(
            CHANNEL, "AndroidTools VPN", NotificationManager.IMPORTANCE_LOW));
        Notification notification = notification("Starting VPN");
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(NOTIFICATION, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SYSTEM_EXEMPTED);
        } else {
            startForeground(NOTIFICATION, notification);
        }
        lifecycle.execute(() -> start(intent));
        return START_NOT_STICKY;
    }

    @Override public void onRevoke() {
        stopSelf();
    }

    @Override public void onDestroy() {
        destroyed = true;
        lifecycle.execute(() -> {
            closeSession();
            state = new State("stopped", "");
        });
        super.onDestroy();
    }

    private void start(Intent intent) {
        if (destroyed) return;
        Session candidate = null;
        TunnelProxy pendingProxy = null;
        try {
            Config config = new Config(intent);
            if (!libraryLoaded) {
                System.loadLibrary("androidtools-vpn");
                libraryLoaded = true;
            }
            Builder builder = new Builder()
                .setSession("AndroidTools VPN")
                .setMtu(1500)
                .setBlocking(false)
                .addAddress("198.18.0.1", 32)
                .addAddress("fd00:4154::1", 128)
                .addRoute("0.0.0.0", 0)
                .addRoute("::", 0)
                .addDnsServer(config.dns);
            if (Build.VERSION.SDK_INT >= 29) builder.setMetered(false);
            for (String app : config.allowed) builder.addAllowedApplication(app);
            for (String app : config.disallowed) builder.addDisallowedApplication(app);

            pendingProxy = new TunnelProxy(this, config.type, config.host, config.port,
                config.username, config.password, config.dns, config.doh);
            ParcelFileDescriptor tun = builder.establish();
            if (tun == null) throw new IOException("Android VPN approval is required");
            candidate = new Session(tun, pendingProxy);
            pendingProxy = null;
            // Establish first; selected traffic never falls through between configurations.
            closeSession();
            session = candidate;
            if (!destroyed) candidate.start();
        } catch (Exception | LinkageError failure) {
            if (pendingProxy != null) pendingProxy.close();
            if (candidate != null && candidate != session) candidate.close();
            String message = failure instanceof LinkageError ? "VPN engine is not installed"
                : failure instanceof android.content.pm.PackageManager.NameNotFoundException
                    ? "A selected app is not installed" : failure.getMessage();
            if (session == null) update("error", message == null ? "Could not establish VPN" : message);
            else update(state.status, message == null ? "Could not change VPN profile" : message);
        }
    }

    private void closeSession() {
        Session previous = session;
        session = null;
        if (previous != null) previous.close();
    }

    private void update(String status, String error) {
        state = new State(status, error);
        if (!destroyed) {
            String detail;
            switch (status) {
                case "running": detail = "VPN connected"; break;
                case "reconnecting": detail = "Proxy unavailable · traffic blocked"; break;
                case "error": detail = "VPN error"; break;
                default: detail = "Starting VPN";
            }
            getSystemService(NotificationManager.class).notify(NOTIFICATION, notification(detail));
        }
    }

    private Notification notification(String text) {
        Intent stop = new Intent(this, AgentVpnService.class).setAction(STOP);
        PendingIntent pendingStop = PendingIntent.getService(this, 0, stop,
            PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        return new Notification.Builder(this, CHANNEL)
            .setSmallIcon(android.R.drawable.stat_sys_warning)
            .setContentTitle("AndroidTools VPN")
            .setContentText(text)
            .setOngoing(true)
            .addAction(new Notification.Action.Builder(null, "Stop VPN", pendingStop).build())
            .build();
    }

    Network underlyingNetwork() {
        ConnectivityManager cm = getSystemService(ConnectivityManager.class);
        Network active = cm.getActiveNetwork();
        if (physical(cm.getNetworkCapabilities(active))) return active;
        Network fallback = null;
        for (Network network : cm.getAllNetworks()) {
            NetworkCapabilities capabilities = cm.getNetworkCapabilities(network);
            if (!physical(capabilities)) continue;
            if (capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)) return network;
            if (fallback == null) fallback = network;
        }
        return fallback;
    }

    private static boolean physical(NetworkCapabilities capabilities) {
        return capabilities != null
            && capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            && capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET);
    }

    private final class Session {
        final ParcelFileDescriptor tun;
        final TunnelProxy proxy;
        Thread engine;
        ScheduledFuture<?> monitor;
        volatile boolean finished;
        boolean closed;

        Session(ParcelFileDescriptor tun, TunnelProxy proxy) {
            this.tun = tun;
            this.proxy = proxy;
        }

        void start() {
            update("starting", "");
            resetEngine();
            int fd = tun.getFd();
            byte[] config = proxy.engineConfig().getBytes(StandardCharsets.UTF_8);
            engine = new Thread(() -> {
                int result = runEngine(config, fd);
                finished = true;
                lifecycle.execute(() -> {
                    if (session == this && !destroyed) {
                        update("error", "VPN engine exited (" + result + "); traffic remains blocked");
                    }
                });
            }, "vpn-packet-engine");
            engine.start();
            monitor = health.scheduleWithFixedDelay(this::check, 0, 3, TimeUnit.SECONDS);
        }

        void check() {
            if (finished || session != this || destroyed) return;
            State result;
            try {
                proxy.probe();
                result = new State("running", "");
            } catch (IOException failure) {
                result = new State("reconnecting", "Proxy unavailable or rejected authentication");
            }
            State report = result;
            lifecycle.execute(() -> {
                State before = state;
                if (!finished && session == this && !destroyed
                    && (!before.status.equals(report.status) || !before.error.equals(report.error))) {
                    update(report.status, report.error);
                }
            });
        }

        void close() {
            if (closed) return;
            closed = true;
            if (monitor != null) monitor.cancel(false);
            proxy.close();
            if (engine != null) {
                stopEngine();
                boolean interrupted = false;
                while (engine.isAlive()) {
                    try {
                        engine.join();
                    } catch (InterruptedException ignored) {
                        interrupted = true;
                    }
                }
                if (interrupted) Thread.currentThread().interrupt();
            }
            try { tun.close(); } catch (IOException ignored) { }
        }
    }

    private static final class Config {
        final String type;
        final String host;
        final int port;
        final String username;
        final String password;
        final InetAddress dns;
        final boolean doh;
        final Set<String> allowed;
        final Set<String> disallowed;

        Config(Intent intent) {
            type = extra(intent, "type", "socks5");
            if (!type.equals("socks5") && !type.equals("http") && !type.equals("usb"))
                throw new IllegalArgumentException("Unknown proxy type");
            host = type.equals("usb") ? "127.0.0.1" : extra(intent, "host", "").trim();
            port = intent.getIntExtra("port", 0);
            if (host.isEmpty() || port < 1 || port > 65535)
                throw new IllegalArgumentException("A valid proxy host and port are required");
            username = extra(intent, "username", "");
            password = extra(intent, "password", "");
            if (!type.equals("http") && ((!username.isEmpty() || !password.isEmpty())
                && (username.isEmpty() || password.isEmpty()
                || username.getBytes(StandardCharsets.UTF_8).length > 255
                || password.getBytes(StandardCharsets.UTF_8).length > 255)))
                throw new IllegalArgumentException("SOCKS5 credentials must each be 1–255 UTF-8 bytes");
            doh = intent.getBooleanExtra("doh", false);
            String resolver = extra(intent, "dns", "1.1.1.1");
            dns = Os.inet_pton(resolver.indexOf(':') >= 0 ? OsConstants.AF_INET6 : OsConstants.AF_INET,
                resolver);
            if (dns == null || dns.isAnyLocalAddress()) {
                throw new IllegalArgumentException("DNS requires a numeric resolver address");
            }
            allowed = appList(intent, "allowed_apps");
            disallowed = appList(intent, "disallowed_apps");
            if (!allowed.isEmpty() && !disallowed.isEmpty())
                throw new IllegalArgumentException("Use either an app allowlist or a denylist");
        }

        private static String extra(Intent intent, String key, String fallback) {
            String value = intent.getStringExtra(key);
            return value == null ? fallback : value;
        }

        private static Set<String> appList(Intent intent, String key) {
            ArrayList<String> values = intent.getStringArrayListExtra(key);
            return values == null ? Collections.emptySet() : new HashSet<>(values);
        }
    }
}

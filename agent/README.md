# AndroidTools Agent

The Agent is the on-device companion for the desktop AndroidTools network panel. It runs the VPN and reports battery, network, and tunnel counters to the desktop over authorized ADB. The control socket does not listen on a device TCP port.

## Build

Use JDK 17 or later, Android SDK platform 36, and Android NDK 28.2.13676358. Set `ANDROID_HOME` or a local `sdk.dir` in `local.properties`, then run:

```powershell
.\setup-native.ps1
.\gradlew.bat :app:assembleDebug
```

The universal debug APK is `app/build/outputs/apk/debug/app-debug.apk` (arm64-v8a, armeabi-v7a, and x86_64). The debug variant is intentional: the authorized desktop uses `adb shell run-as com.androidtools.agent cat files/control.token` to read the private, randomly generated token. The release variant does not expose the ADB endpoint.

## Connect

Install and open AndroidTools Agent using the desktop Components panel, then tap **Authorize VPN** and approve the Android confirmation. Keep the activity open while starting a VPN. Use **Stop VPN** in the app or on the desktop to disconnect.

The desktop connects to `localabstract:androidtools.agent.v1` through the selected device's ADB transport without forwarding a host port. The Agent accepts only the device's ADB shell or root peer. The desktop first verifies the Agent's HMAC response to a fresh challenge on that connection; subsequent newline-delimited JSON requests carry the token. Commands are `status`, `start`, `stop`, and `check_ip`. The public IP check makes an HTTPS request through the active VPN only; if app routing excludes the Agent, the check returns an error rather than using the device's underlying network.

## DNS over HTTPS

Enable **Cloudflare DoH** in the desktop proxy profile, or send `"doh": true` in the authenticated `start` request. It defaults to off. The Agent handles UDP and TCP DNS addressed to the VPN's configured DNS server and sends those requests to `https://cloudflare-dns.com/dns-query` through the selected proxy. The proxy must be able to connect to `1.1.1.1:443`. If it cannot, intercepted queries fail rather than retrying with plaintext DNS.

This setting does not change Android's system Private DNS setting, applications' own encrypted resolvers, or traffic outside the VPN's app scope. It does not encrypt DNS sent to other resolver addresses by apps that bypass the configured VPN resolver.

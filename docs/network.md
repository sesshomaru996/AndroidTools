# Network and device setup

Use trusted devices and a trusted ADB host. None of these features require root. Mirroring works without installing the Agent.

## First use

1. Select one or more online phones in Devices. On the wall, right-click a phone title to open Network or Components for that phone. A device group selected in Network overrides the Devices selection.
2. In Components, **Check all components** inspects the selected phones. **Setup Recommended** stages the bundled scrcpy server and starts the Inspector. The optional Agent checkbox installs/opens the APK as well. Shizuku setup starts an existing installation only. Repair updates a helper; an APK update needs the same signing key. Do not uninstall just to bypass a signature mismatch: it removes app data.
3. For Agent VPN or USB gateway, open AndroidTools Agent and tap **Authorize VPN**. Accept Android's dialog and keep the activity open for initial startup. A different active VPN may be displaced. Vendor battery restrictions and background launch rules may require reopening the Agent.
4. In **Network → Proxy library**, add a proxy, paste lines or import a UTF-8 TXT/CSV. No proxy is needed for PC Internet. A missing saved proxy is an error, not permission to go direct.
5. Select **Assignments**, a route and a strategy. **Save & apply** remembers the assignment and starts work on up to four phones concurrently. **Start saved** reapplies the saved route. Read each device's result, not just the saved configuration. **Stop / restore** stops the managed route without deleting the saved assignment.
6. Use **Check phone IP** on an active Agent VPN or USB gateway. An IP check is a single HTTPS request, not proof of complete DNS, IPv6 or app coverage. Check the target app too.

| Mode | Data path | Limits |
| --- | --- | --- |
| System HTTP | Android global HTTP setting | HTTP without credentials, IPv4/domain. Apps can ignore it. No UDP, DNS or IP guarantee. |
| Agent VPN | Android TUN → SOCKS5 or HTTP CONNECT | SOCKS5 UDP needs upstream UDP ASSOCIATE. HTTP supports TCP only. Credentials are sent to the Agent. |
| USB gateway | Android TUN → ADB reverse → PC → optional HTTP, HTTPS or SOCKS5 proxy | TCP only plus intercepted DNS. None uses PC Internet. Set aggregate kbit/s per phone, 0 for unlimited. Keep PC, app and transport connected. |
| Direct / restore | Stop managed VPN and restore a previously saved HTTP setting | Not a command to remove another VPN or bypass network policy. |

**USB gateway** uses the selected ADB transport. Use a physical USB connection to operate without Wi-Fi. A wireless ADB connection still needs the underlying LAN and can be interrupted by VPN policy. USB throughput is shared with screen streams. Stop the route before disconnecting the cable or closing AndroidTools. If connectivity is lost, use Stop VPN on the phone.

## Library, storage and monitoring

- Inputs: `host:port`, `host:port:user:password`, `user:password@host:port`, or a URL with `http://`, `https://` or `socks5://`. Use brackets for IPv6 and percent-encode URI credentials. CSV columns: `name,group,kind,host,port,username,password,expires`. Expiry dates use UTC, YYYY-MM-DD. Export omits credentials.
- Proxy checks contact api64.ipify.org **from the PC via the proxy**. Optional rechecks run every 15 minutes. The Agent checks api.ipify.org **from the phone through the VPN**. Both destinations see the exit IP. Health is based on the last check.
- Manual/shared uses one endpoint, sequential cycles through the pool, one-to-one reserves endpoints already assigned to other phones, including offline ones. The device key uses the reported serial identity when available, otherwise the ADB serial. Check assignments after changing transports or reusing a Wi-Fi address. Reapply after editing a proxy.
- Network profiles store routing options and proxy IDs. Proxy records are encrypted using Windows DPAPI for the current user in `%LOCALAPPDATA%\RustAndroidScrcpy\proxy-library.dpapi`. Keep the original TXT/CSV secure. TCP SOCKS5 and HTTP Basic do not encrypt credentials in transit; use a trusted network or the gateway with a TLS-protected HTTPS upstream. The gateway forwards only ephemeral local relay credentials to the APK.
- Network log and traffic history are per desktop session. Traffic bars show sampled payload deltas, not billing counters. Auto reconnect is opt-in during the desktop session; a failed health poll can switch to a configured backup. No silent direct fallback. A manually stopped/revoked VPN needs a fresh start.
- The Agent APK is a **debug build** for trusted ADB environments, not a Play distribution. It uses a private app token and an authenticated abstract socket. Any trusted ADB shell can read that token. Revoke ADB access from untrusted computers.

## DNS, scope and recovery

Default DNS forwards through the proxy to 1.1.1.1 on TCP 53, or the configured resolver IP. If the upstream permits only port 443, select Cloudflare DNS over HTTPS. This uses 1.1.1.1:443 with TLS for cloudflare-dns.com, without plaintext fallback. Hostname lookup of the proxy itself may use the physical network.

An empty package list routes all permitted apps. With an allow list, include com.androidtools.agent for its exit-IP check. App-specific DNS and Android Private DNS are separate from the configured resolver. Traffic within a live tunnel may be blocked on upstream failure; this is **not** Android always-on lockdown. Stopping the service, rebooting, revocation, excluded apps or a crash can expose the normal route.

The desktop records the previous system HTTP setting before writing a new one and refuses to overwrite an intervening external change. Preserve the local data directory until restoration. Stop the route before uninstalling the Agent. Scrcpy cleanup removes only the staged copy; fresh sessions still have the normal upload fallback. Inspector remains an on-demand shell process, not a permanent installed package.

## Validation

Run `cargo test --workspace --locked --release`. For a synthetic throughput check, run `cargo test --release -p RustAndroidScrcpy --bin AndroidTools benchmark_20_gateway_sessions -- --ignored --nocapture`. This verifies 20 local authenticated relays, not 20 physical phones. In agent/, after setup-native.ps1, run `.\gradlew.bat :app:testDebugUnitTest :app:lintDebug :app:assembleDebug`.

For device acceptance use a test phone, then a representative fleet. Record original HTTP settings and IP; try valid and invalid credentials; check IPv4, IPv6, DNS and per-app scope at a controlled endpoint. Interrupt the upstream, unplug/reconnect USB, restart the Agent and reboot. Verify restoration and continued mirror control. For a 24-hour run, track memory, CPU, USB load, latency, dropped sessions, orphaned mappings and battery temperature. Loopback results do not substitute for these checks.

# AndroidTools

One Windows x64 desktop app for Android project builds, device management, mirroring, and AI-assisted testing. It integrates [RustAndroidScrcpy](https://github.com/sesshomaru996/RustAndroidScrcpy) with the existing build library, CLI, and MCP tools. Run the project's own Gradle wrapper, keep verbose logs local, and verify artifacts before deploying them to devices.

- **AndroidTools.exe:** Android project build/check controls, job management, build diagnostics, artifact verification, and history in the same native GUI as Devices, Device tools, AI Automation, and Preferences.
- **ras.exe:** Combined CLI and local MCP server with 21 tools for both device and build workflows. Supports stdio and authenticated loopback HTTP.
- **atools.exe:** Compatibility CLI and stdio MCP for the original nine build tools. Existing scripts and build job data remain usable.

Keep the `tools` directory beside the executables. See [Device Wall and bulk actions](scrcpy/docs/device-wall.md) for multi-device control, APK installation, macros and Build & Deploy All. [Device manager guide](scrcpy/README.md) covers wireless pairing, mirroring, recording, file/app management, live previews, and the AI dashboard. [Device automation reference](scrcpy/docs/automation.md) covers the 12 device tools and connection settings.

## Network and device setup

Select phones in **Devices**, then open **Components** to check helpers or install the optional AndroidTools Agent. Open **Network → Proxy library** to add endpoints and **Assignments** to apply saved routes to devices or groups. Mirroring, automation and the basic HTTP system setting do not require the APK. See [Network and device setup](docs/network.md) for supported protocols, limits, safety and recovery.

## Build and install

Use PowerShell 7.2+, Rustup with stable-x86_64-pc-windows-msvc, Visual Studio C++ Build Tools and Windows SDK. Packaging also requires Git, FFmpeg on PATH, JDK 17+, Android SDK platform 36, Build Tools and NDK 28.2.13676358. Set JAVA_HOME and ANDROID_HOME if necessary. The package script fetches the pinned native VPN source, builds the optional debug Agent and puts it in tools/androidtools-agent.apk. Install the Codex CLI only if using automatic registration.

```powershell
cargo test --workspace --locked --release
pwsh -NoProfile -File .\scripts\package.ps1 -InstallCodex
codex mcp get android_tools_unified
& .\dist\AndroidTools\AndroidTools.exe
$at = (Resolve-Path .\dist\AndroidTools\atools.exe).Path
$ras = (Resolve-Path .\dist\AndroidTools\ras.exe).Path
& $at --help
& $ras --help
```

The script builds `dist/AndroidTools` and `dist/AndroidTools-win64.zip`, including the pinned official scrcpy 5.1 Windows bundle, FFmpeg, and the UI inspector helper. With `-InstallCodex`, it also installs both skills (`android-build` and `rust-android-scrcpy`) in the current user's `~/.agents/skills` and registers the combined `android_tools_unified` MCP server. Omit `-InstallCodex` for only the portable package. Close older MCP hosts or the GUI if Windows is locking the executables before replacing them. Start a new AI session to discover the server and skills. Do not move the executable after registration. For Claude Code and agy, see [Register with AI clients](#register-with-ai-clients).

If active sessions are still using the old package, build into a separate directory without interrupting them: `pwsh -NoProfile -File .\scripts\package.ps1 -OutputDirectory dist/AndroidTools-Unified`. The archive uses the selected directory name; a relative output directory is resolved from the repository root. Launch the GUI and register MCP from the directory you actually package.

For full app bundle validation, also place the official `bundletool-all.jar` beside the executables. The packaging script does not include it.

## Register with AI clients

This repository is the only source needed for both build and device work. Register one MCP server, `android_tools_unified`, which runs `ras.exe mcp --stdio`, and copy both skills:

| Client | MCP configuration | Skills directory |
|---|---|---|
| Codex | `~/.codex/config.toml` | `~/.agents/skills` |
| Claude Code | user scope in `~/.claude.json` | `~/.claude/skills` |
| agy (Antigravity CLI) | `~/.gemini/config/mcp_config.json` | `~/.gemini/config/skills` |

Run from the repository root, for the clients you use. Set `$dist` to the directory you packaged:

```powershell
$dist = (Resolve-Path .\dist\AndroidTools).Path
$ras = Join-Path $dist 'ras.exe'
codex mcp add android_tools_unified '--' $ras mcp --stdio
claude mcp add --scope user android_tools_unified '--' $ras mcp --stdio
agy mcp add android_tools_unified '--' $ras mcp --stdio
foreach ($skills in "$HOME\.agents\skills", "$HOME\.claude\skills", "$HOME\.gemini\config\skills") {
    New-Item -ItemType Directory -Force $skills | Out-Null
    Copy-Item .\skills\android-build, .\scrcpy\skills\rust-android-scrcpy -Destination $skills -Recurse -Force
}
```

`package.ps1 -InstallCodex` performs the Codex part only. For Codex, also add `tool_timeout_sec = 180` under `[mcp_servers.android_tools_unified]` so that long waits and workflows are not cut off. Keep the quotes around `'--'`: PowerShell otherwise drops it when a client is installed as a `.ps1` script. For any other MCP client, use the absolute executable:

```json
{"mcpServers":{"android_tools_unified":{"command":"D:/Tools/AndroidTools/ras.exe","args":["mcp","--stdio"]}}}
```

Check the registration with `codex mcp get android_tools_unified`, `claude mcp get android_tools_unified` or `agy mcp list`, then start a new session. The server should list 21 tools.

### Replace the separate installations

Earlier setups registered `android_tools` (`atools.exe`, build only) and `rust_android_scrcpy` (`ras.exe` from the separate RustAndroidScrcpy repository). Both are redundant once `android_tools_unified` works. Remove them from each client:

```powershell
codex mcp remove android_tools; codex mcp remove rust_android_scrcpy
claude mcp remove --scope user android_tools; claude mcp remove --scope user rust_android_scrcpy
agy mcp remove android_tools; agy mcp remove rust_android_scrcpy
```

- Update global instruction files such as `~/.claude/CLAUDE.md` and `~/.codex/AGENTS.md` if they name the old servers or paths.
- Tool names stay the same with one exception: Gradle logs are `build_logs` in the unified server, because `logs` is device Logcat.
- Build history and device data stay in `%LOCALAPPDATA%\AndroidTools` and `%LOCALAPPDATA%\RustAndroidScrcpy`. Both old and new executables use these directories.
- Sessions that were already open keep running the old executables until they are closed.

### Desktop app design

Colors, fonts and shared widgets live in `scrcpy/src/theme.rs`; pages use them instead of literals. The theme follows Windows until you choose Light or Dark. `scrcpy/scripts/make-logo.py` draws the logo, tray and executable icons into `scrcpy/assets` (needs Pillow).

Debug builds can picture every page with sample devices, without contacting ADB. Set `ANDROIDTOOLS_DEMO` to an output folder, plus `ANDROIDTOOLS_DEMO_SMALL=1` for the minimum window size, then run `target\debug\AndroidTools.exe`.

![Devices, light theme](docs/images/devices-light.png)
![Devices, dark theme](docs/images/devices-dark.png)

### Repackaging an existing installation (read this first, AI agents included)

- Package into the directory the clients are registered with, or they keep running the old build. Read it from `claude mcp get android_tools_unified` or `codex mcp get android_tools_unified`. The script default is `dist/AndroidTools`, so for a registration under `dist/AndroidTools-Unified` run `pwsh -NoProfile -File .\scripts\package.ps1 -OutputDirectory dist/AndroidTools-Unified`.
- The script requires PowerShell 7.2+ (`pwsh`). Windows PowerShell 5.1 cannot run it. Check with `Get-Command pwsh` and install PowerShell 7 if it is missing.
- Open AI sessions and the GUI lock the executables in that directory. Close them before packaging, or package into a new directory and register MCP again with that path. Do not kill processes you did not start without asking.
- Copy both skills to every client again afterwards, as shown above.

### Update or remove

After pulling changes, package again and repeat the skill copy. MCP needs registering again only if the executable path changes. To uninstall, run `mcp remove android_tools_unified` in each client and delete the two skill folders; job history is kept.

## Usage

```powershell
$app = 'D:\src\App'
& $at inspect $app
& $at doctor $app
& $at inspect $app --deep
& $at check compile --project $app
& $at build $app --variant release --split-abi --plan
& $at build $app --variant release --format aab
$job = & $at build $app --variant debug --performance --background | ConvertFrom-Json
& $at job wait $job.job --timeout-s 30
& $at job status $job.job
& $at logs $job.job --detail normal --limit 5
& $at history --project $app --limit 3
& $at history compare $job.job previous
& $at dependencies $app --configuration debugRuntimeClasspath --dependency okhttp
& $at artifact list --module-dir "$app\app"
```

The nine build tools share CLI and MCP argument names. In the combined `ras` CLI and MCP, use `build_logs` for build logs and `logs` for device Logcat. The original `atools` CLI and MCP retain their build `logs` name. Use hyphens for flags, underscores for JSON. Pass a JSON object as the only argument or pipe it to `atools TOOL -` or `ras TOOL -`. Use absolute paths for MCP. The Rust library exposes `android_tools::tools()` and `run(name, args)`; a host starting jobs must support the same private worker entry point as atools.

```powershell
& $ras device
$job = & $ras build $app --variant debug --background | ConvertFrom-Json
& $ras job wait $job.job --timeout-s 30
& $ras build_logs $job.job --detail normal --limit 5
& $ras logs --device '<device serial>' --package com.example.app --limit 5
```

- [Project detection, profiles, build and check](docs/build.md). Fast inspection is heuristic. Deep inspection runs Gradle. Review plans for framework prep, custom variants and ABI support. Static metadata cache lives in the MCP process, not on disk.
- [Diagnostics and token measurements](docs/diagnostics.md). Read the completed job's diagnostics before requesting detail. For dependency trees use paged full logs. With --performance, Gradle saves a local HTML profile; report parsing is best effort and parallel task durations are not additive.
- [Artifact verification, diff and signing](docs/artifacts.md). Signature verification is distinct from signer pinning. Place the official bundletool-all.jar next to atools.exe or set BUNDLETOOL_JAR to a trusted bundletool-all.jar before starting the host for full bundle checks. Never put passwords in profiles or arguments.
- [Skill and examples](skills/android-build/SKILL.md). Use the verified APK path for authorized installation through the integrated device tools. A build does not prove installation or runtime behavior.

## Jobs and supervision

CLI waits by default. MCP starts builds, checks and dependency reports in background by default. Save the job ID. Call job with action wait repeatedly until ok is present; a wait timeout returns current state, not cancellation. job cancel targets a queued or running job. No automatic retries or global daemon shutdown. Use job list after reconnecting.

Default worker budget: 1800 seconds including queueing, 600 seconds without output during execution. Adjust timeout_s and idle_timeout_s (1–86400). Verification subprocesses have separate deadlines. The watchdog monitors output, not CPU: quiet builds may need longer. Cancelling a Gradle client cannot guarantee that an existing independent daemon stopped immediately.

Jobs serialize per Gradle root; ATOOLS_MAX_BUILDS defaults to 2 across roots sharing a data directory. Locks do not cover direct external Gradle commands. Store history, plans and redacted logs under %LOCALAPPDATA%/AndroidTools/jobs or ATOOLS_HOME/jobs. Use a private, writable directory. Retain or archive finished records locally as needed. Treat repository scripts, wrappers and plugins as executable code: use trusted projects only. Redaction is best effort. Review diagnostics before sharing externally.

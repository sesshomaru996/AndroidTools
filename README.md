# AndroidTools

One Windows x64 desktop app for Android project builds, device management, mirroring, and AI-assisted testing. It integrates [RustAndroidScrcpy](https://github.com/sesshomaru996/RustAndroidScrcpy) with the existing build library, CLI, and MCP tools. Run the project's own Gradle wrapper, keep verbose logs local, and verify artifacts before deploying them to devices.

- **AndroidTools.exe:** Android project build/check controls, job management, build diagnostics, artifact verification, and history in the same native GUI as Devices, Device tools, AI Automation, and Preferences.
- **ras.exe:** Combined CLI and local MCP server with 21 tools for both device and build workflows. Supports stdio and authenticated loopback HTTP.
- **atools.exe:** Compatibility CLI and stdio MCP for the original nine build tools. Existing scripts and build job data remain usable.

Keep the `tools` directory beside the executables. [Device manager guide](scrcpy/README.md) covers wireless pairing, mirroring, recording, file/app management, live previews, and the AI dashboard. [Device automation reference](scrcpy/docs/automation.md) covers the 12 device tools and connection settings.

## Build and install

Use PowerShell 7.2+, Rustup with stable-x86_64-pc-windows-msvc, Visual Studio C++ Build Tools and Windows SDK. For packaging, install FFmpeg on PATH, JDK 17+, and Android SDK platform 34+ and Build Tools for the UI inspector helper. Install the JDK and Android SDK required by target apps as well. Set JAVA_HOME and ANDROID_HOME if necessary. Install the Codex CLI only if using automatic registration.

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

The script builds `dist/AndroidTools` and `dist/AndroidTools-win64.zip`, including the pinned official scrcpy 5.1 Windows bundle, FFmpeg, and the UI inspector helper. With `-InstallCodex`, it also installs both skills (`android-build` and `rust-android-scrcpy`) in the current user's `~/.agents/skills` and registers the combined `android_tools_unified` MCP server. Omit `-InstallCodex` for only the portable package. Close older MCP hosts or the GUI if Windows is locking the executables before replacing them. Start a new AI session to discover the server and skills. Do not move the executable after registration. For another MCP client, use the absolute executable:

```json
{"mcpServers":{"android_tools_unified":{"command":"D:/Tools/AndroidTools/ras.exe","args":["mcp","--stdio"]}}}
```

If active sessions are still using the old package, build into a separate directory without interrupting them: `pwsh -NoProfile -File .\scripts\package.ps1 -OutputDirectory dist/AndroidTools-Unified`. The archive uses the selected directory name; a relative output directory is resolved from the repository root. Launch the GUI and register MCP from the directory you actually package.

Copy [the build skill](skills/android-build) and [the device skill](scrcpy/skills/rust-android-scrcpy) into that client's skill directory if supported. See [installation prompt](docs/install-prompt.md). To remove registration, use `codex mcp remove android_tools_unified`; the skills and job history are separate local files.

The existing `android_tools` registration (atools) can stay in place for build-only automation. Existing RustAndroidScrcpy CLI commands still work in the new `ras.exe`; the `rust_android_scrcpy` server name also remains valid if you point it to this executable. The new unified registration does not modify or remove older entries. To use only one server after confirming the combined server works, remove the redundant `android_tools` and `rust_android_scrcpy` registrations with `codex mcp remove <name>`.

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

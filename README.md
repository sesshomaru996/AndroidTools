# AndroidTools

Windows x64 CLI, Rust library and local stdio MCP for Android builds. Run the project's own wrapper, keep verbose output off the AI context, and inspect the actual files. No device service, LLM API or remote log upload. Use RustAndroidScrcpy separately for authorized device tests.

## Build and install

Use PowerShell 7.2+, Rustup with stable-x86_64-pc-windows-msvc, Visual Studio C++ Build Tools and Windows SDK. Install the JDK and Android SDK required by the target app. Set JAVA_HOME and ANDROID_HOME if necessary. Install the Codex CLI for automatic registration.

```powershell
cargo test --locked --release
pwsh -NoProfile -File .\scripts\package.ps1 -InstallCodex
codex mcp get android_tools
$at = (Resolve-Path .\dist\AndroidTools\atools.exe).Path
& $at --help
```

The script updates the local portable folder, the current user's ~/.agents/skills/android-build and the android_tools Codex server. Omit -InstallCodex for just the portable folder. Close older MCP hosts using the executable before replacing it. Start a new AI session to discover the server and skill. Do not move the executable after registration. For another MCP client point its stdio server to the absolute executable:

```json
{"mcpServers":{"android_tools":{"command":"D:/Tools/AndroidTools/atools.exe","args":["mcp","--stdio"]}}}
```

Copy [the skill folder](skills/android-build) into that client's skill directory if supported. See [installation prompt](docs/install-prompt.md). Remove Codex registration with `codex mcp remove android_tools`; the skill and job history are separate local files.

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

Nine tools share CLI and MCP argument names. Use hyphens for flags, underscores for JSON. Pass a JSON object as the only argument or pipe it to `atools TOOL -`. Use absolute paths for MCP. The Rust library exposes `android_tools::tools()` and `run(name, args)`; a host starting jobs must support the same private worker entry point as atools. Use the CLI for integration from other processes.

- [Project detection, profiles, build and check](docs/build.md). Fast inspection is heuristic. Deep inspection runs Gradle. Review plans for framework prep, custom variants and ABI support. Static metadata cache lives in the MCP process, not on disk.
- [Diagnostics and token measurements](docs/diagnostics.md). Read the completed job's diagnostics before requesting detail. For dependency trees use paged full logs. With --performance, Gradle saves a local HTML profile; report parsing is best effort and parallel task durations are not additive.
- [Artifact verification, diff and signing](docs/artifacts.md). Signature verification is distinct from signer pinning. Place the official bundletool-all.jar next to atools.exe or set BUNDLETOOL_JAR to a trusted bundletool-all.jar before starting the host for full bundle checks. Never put passwords in profiles or arguments.
- [Skill and examples](skills/android-build/SKILL.md). Pass the verified path to the device tool only when requested. A build does not prove installation or runtime behavior.

## Jobs and supervision

CLI waits by default. MCP starts builds, checks and dependency reports in background by default. Save the job ID. Call job with action wait repeatedly until ok is present; a wait timeout returns current state, not cancellation. job cancel targets a queued or running job. No automatic retries or global daemon shutdown. Use job list after reconnecting.

Default worker budget: 1800 seconds including queueing, 600 seconds without output during execution. Adjust timeout_s and idle_timeout_s (1–86400). Verification subprocesses have separate deadlines. The watchdog monitors output, not CPU: quiet builds may need longer. Cancelling a Gradle client cannot guarantee that an existing independent daemon stopped immediately.

Jobs serialize per Gradle root; ATOOLS_MAX_BUILDS defaults to 2 across roots sharing a data directory. Locks do not cover direct external Gradle commands. Store history, plans and redacted logs under %LOCALAPPDATA%/AndroidTools/jobs or ATOOLS_HOME/jobs. Use a private, writable directory. Retain or archive finished records locally as needed. Treat repository scripts, wrappers and plugins as executable code: use trusted projects only. Redaction is best effort. Review diagnostics before sharing externally.

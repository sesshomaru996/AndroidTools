# Build projects

The examples use `atools`, found in the packaged directory. `ras` accepts the same commands, and the `android_tools_unified` MCP server offers the same tools and arguments.

Run in a **trusted** project or pass `--project PATH`. Use `--plan` before a new build recipe. The wrapper, plugins, toolchain and project scripts execute with the current user's permissions. Deep inspection also runs Gradle.

```powershell
atools inspect
atools inspect --deep --offline
atools doctor --variant release
atools build --module :app --flavor demo --variant debug --plan
atools build --variant release --split-abi --background
atools build --variant release --format aab
atools check compile --variant debug
atools check resources
atools check test
atools check lint
atools check validate
atools dependencies --configuration debugRuntimeClasspath
atools dependencies --dependency androidx.core --configuration debugRuntimeClasspath
```

- Discovery checks the project root, then Android subdirectory, then nested wrappers (up to seven levels). For ambiguous matches, pass a specific Gradle root. Modules come from common settings includes and conventional module directories; remapped and dynamically included projects may need manual Gradle use.
- The default inspection is static. Unknown computed values can be null. ABI lists, build types, flavors, version data and minification flags are hints, not evaluated declarations. Static metadata is cached by input content in the running process. Deep mode runs a bounded (90 second) module task query; when available, matching assemble/package tasks refine variants. Other fields remain static. Multiple flavor dimensions: pass a complete variant, e.g. `--variant demoEuropeDebug`.
- Doctor checks available tools, selected JDK compatibility thresholds, SDK directories, license file presence, disk space, signing declarations and Gradle daemon registry. These do not establish a running daemon, complete SDK licenses, valid signing credentials, or full toolchain compatibility. Configure missing prerequisites through the project or SDK manager; this tool never rewrites Gradle scripts. Gradle itself may download tools/dependencies.
- Gradle builds default to incremental debug APK. `--clean` explicitly runs module clean first. `--build-cache` enables Gradle's own cache. `--performance` adds Gradle profiling. Offline mode does not provision a missing wrapper distribution. Compile and resources run variant-specific Android tasks, test runs local unit tests, validate runs the module's broader check task. Dependencies default to the variant's runtime classpath.
- A single `--abi arm64-v8a` can select one artifact from a project that produces several splits. It does not remove native libraries or change the source. A project restricted to one matching ABI can use its regular APK. `--split-abi` requires recognized split support. `--universal` asks for verification of the unsplit/universal output, not repacking. AAB builds leave ABI handling to the project. Unsupported combinations can fail planning or artifact verification. Release uses the project's signing settings; `--unsigned` permits unsigned output, not removal of a signature.

## Optional profiles

Place `.androidtools.toml` in the supplied project directory or wrapper root. CLI/MCP fields override the selected profile, then project defaults. Flags in gradle_properties become `-Pname` and must be non-secret property names only. Use the example only if the project implements that property.

```toml
[project]
module = ":app"

[profiles.distribution]
variant = "release"
format = "apk"
gradle_properties = ["abiSplits"]

[profiles.store]
variant = "release"
format = "aab"
```

`atools build --profile distribution --plan` previews a named recipe. Additional profile keys: flavor, abi, split_abi, universal, offline, build_cache. Do not store credentials here.

## Framework boundaries

- Flutter Android wrappers under a pubspec project use Flutter on PATH for APK/appbundle builds, with debug/profile/release, optional flavor and APK split/target-platform selection. Prepare Flutter dependencies first. Gradle-only flags are not forwarded to Flutter builds. Checks still use the Android wrapper.
- React Native and Capacitor use the existing Gradle project. Install dependencies, generate native sources and run project-specific build/sync steps before packaging; the tool does not refresh web assets.
- Unity requires an exported Gradle project. Export again after Unity-side changes. Other generated projects need their existing Android wrapper and standard output layout.
- No automatic device action follows a build. Verify the artifact and use the integrated device tools in AndroidTools for authorized installation and runtime checks.

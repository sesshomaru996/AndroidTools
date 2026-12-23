# APK and app bundle verification

Use the `artifact` tool through MCP or CLI:

```powershell
atools artifact list --module-dir .\app --variant release
atools artifact inspect .\app.apk --detail full
atools artifact verify .\app.apk --abi arm64-v8a --package com.example.demo --version-code 42
atools artifact release .\app.apk --certificate-sha256 $env:EXPECTED_CERT_SHA256
atools artifact diff .\previous.apk .\app.apk --limit 5
$env:BUNDLETOOL_JAR = "C:\tools\bundletool-all.jar"
atools artifact release .\app.aab
```

Example MCP input: `{"action":"verify","path":"C:/build/demo.apk","package":"com.example.demo","version_code":42}`.
Use absolute paths for MCP; its working directory may not be the project.

- `list` scans the module's `build/outputs`. This is an inventory, **not** proof of a successful build.
- `inspect` reports size, file SHA-256, native ABIs and signature status. Its `ok` means readable, not signed. Use `detail: "full"` for library names and permissions. `abis: []` means no packaged native libraries were detected, not a runtime compatibility guarantee.
- `verify` checks the signature and any supplied constraints. `abi` requires a single matching ABI. For universal native APKs verify through the build plan so the project's expected ABI set is available. `unsigned: true` permits recognized unsigned output; it neither disables signing nor accepts arbitrary signature errors.
- `release` also rejects debug builds, recognizable Android debug certificates, bad APK alignment and missing bundle validation. Provide `certificate_sha256` to check signer identity (first signer; colon separators optional). Without a reference, a valid signature does not establish the correct key. The AAB upload certificate may differ from the Play app signing certificate. This check does not establish Play policy compliance, device behavior or permission to publish.
- `diff` compares package metadata and reports file size changes and largest compressed ZIP entry deltas in bytes, second file minus first. Use `limit` to restrict the size ranking.

## Prerequisites and scope

APK checks use Android SDK build-tools (`aapt2`, `zipalign -c 4`, `apksigner.jar`). Set `ANDROID_HOME` if needed. Set `JAVA_HOME` or make Java, jarsigner and keytool available on PATH. AAB checks use ZIP structure, JDK signature integrity and, when `bundletool-all.jar` is installed beside the running executable (`ras.exe` for the unified MCP server, `atools.exe` for its CLI) or `BUNDLETOOL_JAR` points to the trusted [standalone bundletool JAR](https://github.com/google/bundletool/releases), bundle validation and the base manifest. Set the variable before starting the MCP host. Without it, AAB signature and structure checks are partial and `release` fails. APK alignment is not a 16 KB page-size compatibility check.

After a build, verification uses AGP output metadata for the selected APK variant and checks package, version code and ABI filters against the actual file. AAB paths are selected by bundle variant directory. Ambiguous unsplit outputs fail. A file older than the job is marked `pre_existing` (e.g., Gradle UP-TO-DATE), not claimed as newly generated. Available mapping and native symbol files are listed under `reports`; preserve them with the matching build. Standard AGP output layout is assumed. A split APK with a manifest `split` name may require additional APKs. Install and runtime testing are separate steps.

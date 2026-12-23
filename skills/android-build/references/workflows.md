# Examples (MCP tool and arguments)

Use the actual absolute path in place of D:/src/App. These examples show the unified MCP (`build_logs`); for the legacy build-only MCP use `logs` instead.

    inspect {"project":"D:/src/App"}
    inspect {"project":"D:/src/App","deep":true,"offline":true}
    doctor {"project":"D:/src/App"}
    check {"project":"D:/src/App","check":"compile","variant":"debug"}
    build {"project":"D:/src/App","module":":app","variant":"release","split_abi":true,"plan":true}
    build {"project":"D:/src/App","profile":"distribution","timeout_s":1800,"idle_timeout_s":600}
    job {"job":"ID","action":"wait","timeout_s":30}
    build_logs {"job":"ID","detail":"normal","context":3,"limit":5}
    build_logs {"job":"ID","since":"previous"}
    dependencies {"project":"D:/src/App","dependency":"okhttp","configuration":"debugRuntimeClasspath"}
    build_logs {"job":"ID","detail":"full","task":":app:dependencyInsight","max_bytes":3000}
    artifact {"action":"verify","path":"D:/out/app.apk","abi":"arm64-v8a","package":"org.example.app"}
    artifact {"action":"diff","path":"D:/out/old.apk","other":"D:/out/new.apk"}

A profile is a named entry from .androidtools.toml, not necessarily a Gradle build type. Use variant:"profile" for a Gradle profile variant. Do not assume a project supports ABI selection. Use format:"aab" without APK splits for Play bundles. AAB is not directly installable. If the build needs a framework sync, check the project instructions and generated Android directory first.

For stalled jobs inspect job status and paged logs, cancel only the requested job. Keep distinct worktrees separate. If an earlier session exited, history with project and limit finds its jobs. Compare only equivalent builds. Distinguish tool errors from compiler diagnostics.

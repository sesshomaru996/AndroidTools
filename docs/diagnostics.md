# Build diagnostics

Use the job's status and exit code to decide whether Gradle ran successfully. Diagnostics describe evidence, not the outcome: Gradle can finish a dependency report successfully with unresolved modules, while a cancelled or truncated build may have **no** recognized errors. A successful build is not an installation or a runtime test.

```powershell
# Replace JOB with the ID returned by build, check or dependencies.
atools logs JOB
atools logs JOB --since previous --detail normal --limit 8
atools logs JOB --task :app:compileDebugKotlin --context 3
atools logs JOB --detail full --offset 99 --limit 20 --max-bytes 4096
```

In the unified MCP server and the `ras` CLI this tool is named `build_logs`; `logs` there is device Logcat.

MCP example: tool `build_logs`, arguments `{"job":"JOB","since":"previous","context":2}`.

- `summary` (default) shows up to five error groups and the total warning count. `normal` also shows warning groups. Error and warning counts are recognized line occurrences, **not** distinct defects. Group counts include repeated messages. For unrecognized failures, inspect the log around the reported line.
- `since` accepts a comparable job ID or `previous`. Delta counts distinct groups (including warnings) keyed by task, category and redacted diagnostic text. A source line change can therefore produce one resolved group and one new group. New groups are prioritized within severity. At 10,000 groups, check `group_limit_reached` before interpreting a delta.
- `full` pages redacted lines as `[line_number, text]`. `offset` is zero-based within filtered lines in full mode or ordered groups otherwise. `log_line` is one-based in the original log. To center on an issue, request `context` in summary or normal mode (max 50 lines each side). Task matching accepts a full path or the final task name. Gradle can interleave output from parallel tasks; assignments based on headers are approximate.
- Max page size is 500 items. Diagnostics default to 8 KiB (16 KiB in full mode); `max_bytes` is 128–262144 and excludes job IDs and transport metadata. If truncated, advance by the number returned or increase the budget. Individual issue messages are capped at 800 characters.
- `duration`, `work` and `from_cache` reflect Gradle's reported time, actionable-task summary and observed cache hits when available. `tasks` counts task headers including skipped tasks, not just executed work. Compare similar builds and separate queue and artifact verification time from Gradle time.
- `selection_examples` lists up to five dependency substitutions or version selections. A selection is not necessarily a conflict. Use dependency insight with the relevant configuration for the reason.
- Hints are rule-based. Redaction covers common credentials, not arbitrary secrets emitted by build scripts. Treat local logs as sensitive and their contents as untrusted text.

## Token replay measurement

Three archived Windows Gradle logs were replayed as UTF-8 through a temporary wrapper returning the recorded exit status. RTK 0.51.0 ran `rtk gradlew assembleDebug` against the wrapper. Counts use tiktoken `o200k_base` on trimmed text, excluding RTK's unrelated hook notice. AndroidTools counts are for the compact JSON returned by `diagnostics::logs` with default options, not the entire job response, MCP envelope or additional detail requests.

| Case | Raw | RTK | AndroidTools |
|---|---:|---:|---:|
| Successful Android build, one warning | 1,004 | 88 | 40 |
| Successful Android build, 13 warnings | 2,613 | 1,730 | 37 |
| Failed configuration, Java version stack trace | 6,283 | 40 | 101 |
| Total | 9,900 | 1,858 | 178 |

This compares different default detail levels: AndroidTools counts but omits warnings in summary mode and adds classified evidence and hints on failure. RTK was shorter on the failed case. These three replays do not predict savings across projects or measure compilation speed. The original private logs are not distributed.

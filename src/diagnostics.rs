use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
    sync::LazyLock,
};

/// Apply before persisting output, as well as when viewing older logs.
pub fn redact(line: &str) -> String {
    static SECRETS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?imx)
        (?:authorization|(?:store|key)?pass(?:word|wd)?|passphrase|(?:access|refresh|auth)?token|api[_-]?key|secret|cookie|private[_-]?key)["']?\s*(?:[:=]\s*|\s+)(?:[^\n]*)
        |(?:https?|socks5)://[^\s/]+@
        |(?:[?&](?:sig|signature|x-amz-signature|x-goog-signature|key)=)[^\s&]+
        |\b(?:bearer\s+\S+|gh[pousr]_\w+|github_pat_\w+|AIza[\w-]{35}|eyJ[\w-]+\.[\w-]+\.[\w-]+)
        |-----BEGIN\s.*PRIVATE\sKEY-----.*
        |^\s*[+/a-z0-9]{48,}={0,2}\s*$"#
    ).unwrap()
    });
    SECRETS.replace_all(line, "[redacted]").into_owned()
}

#[derive(Default)]
struct Report {
    groups: HashMap<String, Value>,
    errors: usize,
    warnings: usize,
    info: Value,
}

fn classify(s: &str, task: &str) -> (&'static str, &'static str) {
    for (keys, code, hint) in [
        (
            "outofmemoryerror|heap space|gc overhead|cannot allocate memory",
            "memory",
            "Check Gradle JVM heap and parallel workers.",
        ),
        (
            "no space left|disk full|not enough space",
            "disk",
            "Check free space on project and Gradle drives.",
        ),
        (
            "access denied|access is denied|accessdeniedexception|used by another process|unable to delete|timeout waiting to lock",
            "filesystem",
            "Check file locks and permissions.",
        ),
        (
            "unknownhostexception|could not get 'http|timed out|pkix|connection refused|connection reset|network is unreachable|status code ",
            "network",
            "Check repository URL, access, proxy and TLS.",
        ),
        (
            "keystore|key store|signingconfig|signing config|failed to read key|could not read key",
            "signing",
            "Check signing configuration and keystore availability.",
        ),
        (
            "unsupported class file|unsupported major|java_home|jdk version|requires java|requires jdk|java version|jvm target|jvm-target|javaversion.parse|invalid source release",
            "jdk",
            "Check JDK, Gradle, AGP and Kotlin compatibility.",
        ),
        (
            "sdk location|sdk directory|sdk packages|android sdk|sdk platform|licenses have not been accepted|build tools revision",
            "sdk",
            "Check Android SDK components and licenses.",
        ),
        (
            "plugin [id:|plugin with id|plugin was not found",
            "plugin",
            "Check plugin version and pluginManagement repositories.",
        ),
        (
            "could not resolve|could not find |could not download|could not determine the dependencies|could not locate|dependency resolution|requires libraries",
            "dependency",
            "Check coordinates, repositories and version constraints.",
        ),
        (
            "manifest merger|manifest validation",
            "manifest",
            "Inspect merged manifest and conflicting attributes.",
        ),
        (
            "aapt|resource linking|resource compilation|resource not found|error: resource |error: style ",
            "resources",
            "Check source XML and referenced resources.",
        ),
        (
            "duplicate class|defined multiple times|cannot fit requested classes|dexarchive|d8:",
            "dex",
            "Inspect the resolved runtime classpath and duplicate classes.",
        ),
        (
            "missing classes detected|missing class |r8:|com.android.tools.r8",
            "r8",
            "Inspect missing_rules.txt and required dependencies.",
        ),
        (
            "abi filters|abifilters|unsupported abi|no matching abi",
            "abi",
            "Compare ABI filters with packaged native libraries.",
        ),
        (
            "cmake|ndk|ninja:|ld.lld:|linker command|undefined reference|clang:|c/c++:|.cpp:",
            "native",
            "Check NDK/CMake versions and the native tool output.",
        ),
        (
            "unresolved reference",
            "kotlin.unresolved_reference",
            "Check symbol, imports and module dependencies.",
        ),
        (
            "type mismatch|incompatible types",
            "type_mismatch",
            "Compare expected and provided types.",
        ),
        (
            "overload resolution ambiguity",
            "kotlin.overload",
            "Check overloads and argument types.",
        ),
        (
            "cannot find symbol",
            "java.symbol",
            "Check package, imports and generated sources.",
        ),
        (
            "lint found|lint errors|lint detected",
            "lint",
            "Inspect the lint report for the issue ID.",
        ),
        (
            "there were failing tests|assertionerror|assertionfailederror|tests completed,",
            "test",
            "Inspect the failing test and its XML report.",
        ),
        (
            "daemon disappeared|daemon has disappeared|daemon was stopped",
            "daemon",
            "Inspect daemon logs, memory pressure and JVM crash reports.",
        ),
    ] {
        if keys.split('|').any(|k| s.contains(k)) {
            return (code, hint);
        }
    }
    if task.contains("lint") {
        ("lint", "Inspect the lint report.")
    } else if task.contains("Test") || task.contains(":test") {
        ("test", "Inspect the test report.")
    } else {
        ("gradle", "Inspect the task log and nested causes.")
    }
}

fn read_lines(path: &Path, mut visit: impl FnMut(usize, &str) -> bool) -> Result<(), String> {
    let file = File::open(path).map_err(|e| format!("open log: {e}"))?;
    for (i, bytes) in BufReader::new(file).split(b'\n').enumerate() {
        let bytes = bytes.map_err(|e| format!("read log: {e}"))?;
        let line = String::from_utf8_lossy(&bytes);
        if !visit(i + 1, redact(&line).trim_end()) {
            break;
        }
    }
    Ok(())
}

fn task_header(line: &str) -> Option<&str> {
    line.strip_prefix("> Task ")?.split_whitespace().next()
}

fn matches_task(task: &str, filter: &str) -> bool {
    filter.is_empty() || task == filter || task.rsplit(':').next() == Some(filter)
}

fn parse(path: &Path, filter: &str) -> Result<Report, String> {
    static LOC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^(?:file://|[A-Z]:\s+)?(.+?\.(?:kt|kts|java|groovy|gradle|xml|c|cpp|h|dart|js|ts|rs)):\s*\(?(\d+)(?:[:,] *(\d+))?\)?[: ]+(.*)$"
    ).unwrap()
    });
    static LEVEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:[ew]:\s+|(?:(?:fatal )?error|warning)(?:[: ]|$))").unwrap()
    });
    static DETAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)^(?:caused by:|.*(?:exception|assertionerror|outofmemoryerror):|manifest merger failed|android resource linking failed|ninja: build stopped|cmake error|ld\.lld: error|aapt: error|lint found [1-9]|.* > .* FAILED$|.*\d+ tests completed, [1-9]\d* failed|could not (?:resolve|find|download)|the daemon has disappeared|gradle build daemon disappeared|plugin \[id:.*was not found)"
    ).unwrap()
    });
    let mut r = Report {
        info: json!({}),
        ..Default::default()
    };
    let mut task = String::new();
    let mut what = false;
    let mut tasks = 0;
    let mut cached = 0;
    let mut selections = Vec::new();
    let mut jdk_version_error = false;
    let mut failed = false;
    let mut report_line = 0;
    read_lines(path, |n, raw| {
        let line = raw.trim();
        if let Some(t) = task_header(line) {
            task = t.to_owned();
            if matches_task(t, filter) {
                tasks += 1;
                if line.ends_with(" FROM-CACHE") {
                    cached += 1
                }
                if line.ends_with(" FAILED") {
                    r.info["failed_task"] = json!(t)
                }
            }
            return true;
        }
        if let Some(duration) = line
            .strip_prefix("BUILD SUCCESSFUL in ")
            .or_else(|| line.strip_prefix("BUILD FAILED in "))
        {
            failed = line.starts_with("BUILD FAILED");
            report_line = n;
            r.info["duration"] = json!(duration);
            return true;
        }
        if line.contains(" actionable task") && line.starts_with(|c: char| c.is_ascii_digit()) {
            r.info["work"] = json!(line);
            return true;
        }
        if line.starts_with('*') {
            what = line == "* What went wrong:";
            return true;
        }
        if let Some(t) = line
            .strip_prefix("Execution failed for task '")
            .and_then(|s| s.split('\'').next())
        {
            task = t.to_owned();
            if matches_task(t, filter) {
                r.info["failed_task"] = json!(t)
            }
            return true;
        }
        if !matches_task(&task, filter) || line.is_empty() || line.starts_with("... ") {
            return true;
        }
        if line.starts_with("at ") {
            jdk_version_error |= line.contains("JavaVersion.parse(");
            return true;
        }
        let s = line.trim_start_matches(['>', ' ']);
        if (task.ends_with(":dependencies") || task.ends_with(":dependencyInsight"))
            && s.contains(" -> ")
            && !s.ends_with(" FAILED")
        {
            let selection = s
                .split_once("--- ")
                .map_or(s, |(_, s)| s)
                .trim_end_matches(" (*)");
            if selections.len() < 5 && !selections.iter().any(|s| s == selection) {
                selections.push(selection.chars().take(200).collect::<String>());
            }
        }
        let compiler_line = s.strip_prefix("C/C++: ").unwrap_or(s);
        let prefix = LEVEL.find(compiler_line);
        let text = prefix
            .as_ref()
            .map_or(compiler_line, |p| compiler_line[p.end()..].trim_start());
        let loc = LOC.captures(text);
        let msg = loc.as_ref().map_or(text, |c| c.get(4).unwrap().as_str());
        let level = LEVEL.find(msg).or(prefix);
        let dep_failure = s.ends_with(" FAILED") && (s.contains("--- ") || s.contains(" -> "));
        if level.is_none() && !what && !DETAIL.is_match(s) && !dep_failure {
            return true;
        }
        let warning = level.is_some_and(|p| p.as_str().starts_with(['w', 'W']));
        if warning {
            r.warnings += 1
        } else {
            r.errors += 1
        }
        let (code, hint) = if dep_failure {
            (
                "dependency",
                "Check dependency resolution and repository access.",
            )
        } else {
            classify(&s.to_ascii_lowercase(), &task)
        };
        let key = format!("{task}\n{code}\n{s}");
        if let Some(old) = r.groups.get_mut(&key) {
            old["count"] = json!(old["count"].as_u64().unwrap() + 1);
        } else if r.groups.len() < 10_000 {
            let mut issue = json!({"type":code,"severity":if warning{"warning"}else{"error"},
                "message":msg.chars().take(800).collect::<String>(),"log_line":n,"count":1});
            if !warning {
                issue["hint"] = json!(hint)
            }
            if !task.is_empty() {
                issue["task"] = json!(task)
            }
            if let Some(c) = loc {
                let file = &c[1];
                issue["file"] = json!(if file.starts_with('/')
                    && file.as_bytes().get(2) == Some(&b':')
                {
                    &file[1..]
                } else {
                    file
                });
                issue["line"] = json!(c[2].parse::<usize>().ok());
                if let Some(col) = c.get(3) {
                    issue["column"] = json!(col.as_str().parse::<usize>().ok())
                }
            }
            r.groups.insert(key, issue);
        } else {
            r.info["group_limit_reached"] = json!(true)
        }
        true
    })?;
    if tasks > 0 {
        r.info["tasks"] = json!(tasks)
    }
    if cached > 0 {
        r.info["from_cache"] = json!(cached)
    }
    if !selections.is_empty() {
        r.info["selection_examples"] = json!(selections)
    }
    if jdk_version_error {
        for issue in r.groups.values_mut() {
            if issue["message"]
                .as_str()
                .is_some_and(|s| s.contains("IllegalArgumentException:"))
            {
                let (code, hint) = classify("javaversion.parse", "");
                issue["type"] = json!(code);
                issue["hint"] = json!(hint);
            }
        }
    }
    if failed && r.errors == 0 && filter.is_empty() {
        r.errors = 1;
        r.groups.insert("build.failed".into(),json!({"type":"gradle","message":"Build failed without a recognized diagnostic; inspect the task log.","log_line":report_line,"severity":"error","count":1}));
    }
    Ok(r)
}

/// Summary contains error groups; "normal" also includes warnings. Full mode
/// pages redacted lines instead of groups. Offsets are zero-based, log_line is 1-based.
pub fn logs(path: &Path, a: &Value, previous: Option<&Path>) -> Result<Value, String> {
    let filter = a["task"].as_str().unwrap_or_default();
    let detail = a["detail"].as_str().unwrap_or("summary");
    if !matches!(detail, "summary" | "normal" | "full") {
        return Err("detail must be summary, normal or full".into());
    }
    let full = detail == "full";
    let offset = a["offset"].as_u64().unwrap_or_default() as usize;
    let limit = a["limit"]
        .as_u64()
        .unwrap_or(if full { 80 } else { 5 })
        .clamp(1, 500) as usize;
    let context = a["context"].as_u64().unwrap_or_default().min(50) as usize;
    let budget = a["max_bytes"]
        .as_u64()
        .unwrap_or(if full { 16384 } else { 8192 })
        .min(262144) as usize;
    if budget < 128 {
        return Err("max_bytes must be at least 128".into());
    }
    let mut r = parse(path, filter)?;
    let out = &mut r.info;
    out["errors"] = json!(r.errors);
    out["warnings"] = json!(r.warnings);
    if let Some(old) = previous {
        let old = parse(old, filter)?;
        if old.info["group_limit_reached"] == true {
            out["group_limit_reached"] = json!(true);
        }
        let mut remaining = 0;
        for (k, v) in &mut r.groups {
            if old.groups.contains_key(k) {
                remaining += 1
            } else {
                v["new"] = json!(true)
            }
        }
        out["delta"] = json!({"new":r.groups.len()-remaining,"resolved":old.groups.len()-remaining,"remaining":remaining});
    }

    let mut room = budget.saturating_sub(out.to_string().len() + 48);
    let mut truncated = false;
    let mut positions = Vec::new();
    if !full {
        let mut issues: Vec<_> = r
            .groups
            .into_values()
            .filter(|v| detail == "normal" || v["severity"] == "error")
            .collect();
        issues.sort_by_key(|v| {
            (
                v["severity"] == "warning",
                v["new"] != true,
                v["type"] == "gradle",
                v["file"].is_null(),
                v["log_line"].as_u64(),
            )
        });
        let mut page = Vec::new();
        for issue in issues.into_iter().skip(offset) {
            let size = issue.to_string().len() + 1;
            if page.len() == limit || size > room {
                truncated = true;
                break;
            }
            room -= size;
            positions.push(issue["log_line"].as_u64().unwrap() as usize);
            page.push(issue);
        }
        out["issues"] = Value::Array(page);
    }
    if full || context > 0 {
        let mut lines = Vec::new();
        let mut skip = offset;
        let mut include = filter.is_empty();
        positions.sort_unstable();
        let mut positions = positions.into_iter().peekable();
        read_lines(path, |n, line| {
            if let Some(t) = task_header(line) {
                include = matches_task(t, filter)
            }
            if full {
                if !include {
                    return true;
                }
                if skip > 0 {
                    skip -= 1;
                    return true;
                }
            } else {
                while positions.next_if(|p| *p + context < n).is_some() {}
                let Some(p) = positions.peek() else {
                    return false;
                };
                if *p > n + context {
                    return true;
                }
            }
            let item = json!([n, line]);
            let size = item.to_string().len() + 1;
            if (full && lines.len() == limit) || size > room {
                truncated = true;
                if lines.is_empty() && room >= 32 {
                    // Worst-case JSON escaping uses six bytes per character.
                    lines.push(json!([
                        n,
                        format!(
                            "{}…",
                            line.chars().take((room - 30) / 6).collect::<String>()
                        )
                    ]));
                }
                return false;
            }
            room -= size;
            lines.push(item);
            true
        })?;
        out["lines"] = Value::Array(lines);
    }
    if truncated {
        out["truncated"] = json!(true)
    }
    if out.to_string().len() > budget {
        return Ok(json!({"errors":r.errors,"warnings":r.warnings,"truncated":true}));
    }
    Ok(r.info)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(name: &str, content: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("atools-diag-{}-{name}", std::process::id()));
        std::fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn secret_redaction() {
        for sample in [
            "-Pandroid.injected.signing.store.password=hunter42",
            "keyPassword = 'hunter42 is secret'",
            r#"{"access_token":"hunter42"}"#,
            "Authorization: Bearer hunter42",
            "https://foo:hunter42@host.invalid/path",
            "--api-key hunter42",
            "https://foo.invalid/resource?sig=hunter42",
        ] {
            assert!(!redact(sample).contains("hunter42"), "{sample}")
        }
    }

    #[test]
    fn dedupe_delta_and_context() {
        let first = fixture(
            "old",
            "e: file:///C:/A.kt:2:3 Unresolved reference: Foo\ne: removed\n",
        );
        let path = fixture(
            "current",
            "password=hunter42\ne: file:///C:/A.kt:2:3 Unresolved reference: Foo\ne: file:///C:/A.kt:2:3 Unresolved reference: Foo\nC:\\work\\B.java:12: error: cannot find symbol\nw: unused\n> Task :app:compileDebugKotlin FAILED\nBUILD FAILED in 2s",
        );
        let v = logs(&path, &json!({"context":1}), Some(&first)).unwrap();
        assert_eq!(v["failed_task"], ":app:compileDebugKotlin");
        assert_eq!(v["errors"], 3);
        assert_eq!(v["warnings"], 1);
        assert_eq!(v["issues"][0]["type"], "java.symbol");
        assert_eq!(v["issues"][1]["file"], "C:/A.kt");
        assert_eq!(v["issues"][1]["column"], 3);
        assert_eq!(v["issues"][1]["count"], 2);
        assert_eq!(v["delta"], json!({"new":2,"remaining":1,"resolved":1}));
        assert_eq!(v["lines"][0], json!([1, "[redacted]"]));
        std::fs::remove_file(first).unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn successful_dependency_report_can_still_show_unresolved_modules() {
        let p = fixture(
            "deps",
            "> Task :app:dependencies\n+--- org:foo:1 -> 2\n+--- org:unknown:1 FAILED\nBUILD SUCCESSFUL in 1s\n",
        );
        let v = logs(&p, &json!({}), None).unwrap();
        assert_eq!(v["errors"], 1);
        assert_eq!(v["selection_examples"], json!(["org:foo:1 -> 2"]));
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn nested_causes_and_kotlin_warnings() {
        let p = fixture(
            "nested",
            "> Task :app:compileDebugKotlin FAILED\nw: file:///home/src/Feature.kt: (7, 23): check\n* What went wrong:\nExecution failed for task ':app:compileDebugKotlin'.\n> Could not resolve org:dep:1\n* Exception is:\nCaused by: java.net.UnknownHostException: offline.invalid\n\tat network.connect(X:5)\nBUILD FAILED in 1s",
        );
        let v = logs(&p, &json!({"detail":"normal"}), None).unwrap();
        assert_eq!(v["errors"], 2);
        assert_eq!(v["issues"][0]["type"], "dependency");
        assert_eq!(v["issues"][1]["type"], "network");
        assert_eq!(v["issues"][2]["file"], "/home/src/Feature.kt");
        assert_eq!(v["issues"][2]["column"], 23);
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn large_first_line_does_not_block_paging() {
        let p = fixture(
            "large",
            &format!(
                "{}\nC/C++: native.cpp:11:2: error: unknown type\n",
                "界".repeat(5000)
            ),
        );
        let v = logs(&p, &json!({"detail":"full","max_bytes":300}), None).unwrap();
        assert!(v.to_string().len() <= 300);
        assert!(v["lines"][0][1].as_str().unwrap().ends_with('…'));
        let v = logs(&p, &json!({}), None).unwrap();
        assert_eq!(v["issues"][0]["file"], "native.cpp");
        assert_eq!(v["issues"][0]["type"], "native");
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn paging_and_filters() {
        let p = fixture(
            "pages",
            "> Task :app:lintDebug\napp/src/main/AndroidManifest.xml:28: Error: Wrong value [Type]\n> Task :app:testDebugUnitTest\nFooTest > broken FAILED\n> Task :app:dependencies\n+--- org.test:missing:1 FAILED\n",
        );
        for (task, code) in [
            ("lintDebug", "lint"),
            ("testDebugUnitTest", "test"),
            ("dependencies", "dependency"),
        ] {
            let v = logs(&p, &json!({"task":task}), None).unwrap();
            assert_eq!(v["issues"][0]["type"], code);
            assert_eq!(v["errors"], 1);
        }
        let page = logs(&p, &json!({"detail":"full","offset":3,"limit":1}), None).unwrap();
        assert_eq!(page["lines"], json!([[4, "FooTest > broken FAILED"]]));
        assert_eq!(page["truncated"], true);
        let small = logs(&p, &json!({"max_bytes":128}), None).unwrap();
        assert!(small.to_string().len() <= 128);
        std::fs::remove_file(p).unwrap();
    }
}

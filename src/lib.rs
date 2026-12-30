pub mod artifacts;
pub mod bounded;
pub use bounded::output as bounded_output;
pub mod diagnostics;
pub mod jobs;
pub mod performance;
pub mod project;
use serde_json::{Value, json};

const BUILD: &str = "project module variant flavor profile format abi split_abi universal offline build_cache performance clean plan background timeout_s idle_timeout_s unsigned certificate_sha256 package version_code";
const TOOLS: [(&str, &str, &str); 9] = [
    (
        "inspect",
        "Discover a trusted Android project. deep executes Gradle task discovery.",
        "project module deep offline",
    ),
    (
        "doctor",
        "Check Android build prerequisites without changing them.",
        "project module variant",
    ),
    (
        "build",
        "Build APK or AAB. plan previews. MCP defaults to background; use job wait.",
        BUILD,
    ),
    (
        "check",
        "Run check: compile, resources, test, lint or validate. Same job lifecycle as build.",
        BUILD,
    ),
    (
        "dependencies",
        "Dependency tree or insight for dependency and configuration. Read job logs for details.",
        BUILD,
    ),
    (
        "job",
        "action: status, wait (timeout_s), cancel or list.",
        "job action timeout_s limit project",
    ),
    (
        "logs",
        "Grouped diagnostics. detail normal includes warnings; full pages log lines. since: previous or job ID.",
        "job since detail context offset limit max_bytes task",
    ),
    (
        "artifact",
        "action: inspect, verify, release, diff (path vs other) or list (module_dir).",
        "action path other project module limit module_dir variant format abi universal split_abi unsigned package certificate_sha256 version_code detail",
    ),
    (
        "history",
        "List builds or action compare with job and since (previous or ID).",
        "action project job since limit",
    ),
];
fn key_type(key: &str) -> &'static str {
    match key {
        "deep" | "offline" | "split_abi" | "universal" | "performance" | "build_cache"
        | "clean" | "plan" | "background" | "unsigned" => "boolean",
        "timeout_s" | "idle_timeout_s" | "limit" | "offset" | "max_bytes" | "version_code"
        | "context" => "integer",
        _ => "string",
    }
}
pub fn tools() -> Vec<Value> {
    let mut list = Vec::new();
    for (name, desc, fields) in TOOLS {
        let mut props = json!({});
        for key in fields.split_whitespace() {
            props[key] = json!({"type":key_type(key)});
        }
        if name == "check" {
            props["check"] =
                json!({"type":"string","enum":["compile","resources","lint","test","validate"]});
        }
        if name == "dependencies" {
            for key in ["configuration", "dependency"] {
                props[key] = json!({"type":"string"});
            }
        }
        list.push(json!({
            "name":name,"description":desc,
            "inputSchema":{"type":"object","properties":props,"additionalProperties":false}
        }));
    }
    list
}
pub fn run(name: &str, mut a: Value) -> Result<Value, String> {
    let schema = tools()
        .into_iter()
        .find(|t| t["name"] == name)
        .ok_or("unknown tool; run atools --help")?;
    for (key, v) in a.as_object().ok_or("expected JSON object")? {
        let ty = schema["inputSchema"]["properties"][key]["type"]
            .as_str()
            .ok_or_else(|| format!("unknown option: {key}"))?;
        let valid = match ty {
            "boolean" => v.is_boolean(),
            "integer" => v.as_u64().is_some_and(|n| n <= u32::MAX as u64),
            _ => v.as_str().is_some_and(|s| !s.contains(['\n', '\r', '\0'])),
        };
        if !valid {
            return Err(format!("expected {ty} for {key}"));
        }
        if let Some(choices) = schema["inputSchema"]["properties"][key]["enum"].as_array()
            && !choices.contains(v)
        {
            return Err(format!("invalid {key}; expected one of {choices:?}"));
        }
    }
    match name {
        "inspect" => project::inspect(&a),
        "doctor" => project::doctor(&a),
        "build" | "check" | "dependencies" => {
            if name == "check" && a["check"].is_null() {
                a["check"] = json!("compile")
            }
            if name == "dependencies" {
                a["check"] = json!(if a["dependency"].is_string() {
                    "insight"
                } else {
                    "dependencies"
                })
            }
            jobs::build(&a)
        }
        "job" => jobs::job(&a),
        "logs" => jobs::logs(&a),
        "history" => jobs::history(&a),
        "artifact" => artifacts::artifact(&a),
        _ => unreachable!(),
    }
}

pub fn cli(name: &str, args: Vec<String>) -> Result<Value, String> {
    let mut args = args.into_iter().peekable();
    if args.peek().is_some_and(|s| s.starts_with('{') || s == "-") {
        let s = args.next().unwrap();
        if args.next().is_some() {
            return Err("use either JSON or flags".into());
        }
        let data = if s == "-" {
            std::io::read_to_string(std::io::stdin()).map_err(|e| e.to_string())?
        } else {
            s
        };
        return serde_json::from_str(&data).map_err(|e| e.to_string());
    }
    let mut a = json!({});
    while let Some(s) = args.next() {
        if let Some(flag) = s.strip_prefix("--") {
            let k = flag.replace('-', "_");
            a[&k] = match key_type(&k) {
                "boolean" => {
                    if args
                        .peek()
                        .is_some_and(|s| matches!(s.as_str(), "true" | "false"))
                    {
                        json!(args.next().unwrap() == "true")
                    } else {
                        json!(true)
                    }
                }
                "integer" => json!(
                    args.next()
                        .ok_or("missing number")?
                        .parse::<u64>()
                        .map_err(|_| "invalid integer")?
                ),
                _ => json!(
                    args.next()
                        .filter(|s| !s.starts_with("--"))
                        .ok_or_else(|| format!("missing value for {flag}"))?
                ),
            }
        } else {
            let k = match name {
                "job" | "history" | "artifact" if a["action"].is_null() => "action",
                "job" | "logs" | "history" if a["job"].is_null() => "job",
                "history" => "since",
                "artifact" if a["path"].is_null() => "path",
                "artifact" => "other",
                "check" if a["check"].is_null() => "check",
                _ => "project",
            };
            if !a[k].is_null() {
                return Err(format!("unexpected argument {s}"));
            }
            a[k] = json!(s)
        }
    }
    Ok(a)
}

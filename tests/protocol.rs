use android_tools::{cli, run, tools};
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn cli_types_and_contract() {
    let args = |s: &str| s.split_whitespace().map(String::from).collect();
    assert_eq!(
        cli(
            "build",
            args("--variant profile --split-abi --timeout-s 99 --build-cache false")
        )
        .unwrap(),
        json!({"variant":"profile","split_abi":true,"timeout_s":99,"build_cache":false})
    );
    assert_eq!(
        cli("history", args("compare b2 b1")).unwrap(),
        json!({"action":"compare","job":"b2","since":"b1"})
    );
    assert!(cli("build", args("--variant --plan")).is_err());
    assert!(run("build", json!({"clean":"false"})).is_err());
    assert!(run("build", json!({"varaint":"release"})).is_err());
    assert!(run("__worker", json!({})).is_err());
}
#[test]
fn stdio_round_trip() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_atools"))
        .args(["mcp", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for line in [
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"job","arguments":{"job":"../invalid"}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"ping"}),
    ] {
        writeln!(input, "{line}").unwrap()
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 4);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[1]["result"]["tools"], json!(tools()));
    assert_eq!(replies[2]["result"]["isError"], true);
    assert_eq!(replies[3]["result"], json!({}));
}

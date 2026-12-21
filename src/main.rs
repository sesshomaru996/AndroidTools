use android_tools::{cli, diagnostics, jobs, run, tools};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
fn result(r: Result<Value, String>) -> Value {
    r.unwrap_or_else(|e| json!({"ok":false,"error":diagnostics::redact(&e)}))
}
fn rpc(req: Value) -> Option<Value> {
    let id = &req["id"];
    let error = |code, message: &str| {
        Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
    };
    if req["jsonrpc"] != "2.0" || !req["method"].is_string() {
        return error(-32600, "Invalid Request");
    }
    if req.get("id").is_none() {
        return None;
    }
    let p = &req["params"];
    let data = match req["method"].as_str()? {
        "initialize" => {
            let version = match p["protocolVersion"].as_str() {
                Some(v @ ("2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25")) => v,
                _ => "2025-11-25",
            };
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"android_tools","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":tools()}),
        "tools/call" => {
            let Some(name) = p["name"].as_str() else {
                return error(-32602, "Missing tool name");
            };
            let mut a = p.get("arguments").cloned().unwrap_or(json!({}));
            if !a.is_object() {
                return error(-32602, "Expected arguments object");
            }
            if matches!(name, "build" | "check" | "dependencies") && a["background"].is_null() {
                a["background"] = json!(true)
            }
            let v = result(run(name, a));
            json!({"content":[{"type":"text","text":v.to_string()}],"isError":v["ok"]==false})
        }
        _ => return error(-32601, "Method not found"),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":data}))
}
fn serve() -> io::Result<()> {
    for line in io::stdin().lock().lines() {
        let response = match serde_json::from_str(&line?) {
            Ok(req) => rpc(req),
            Err(_) => Some(
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            ),
        };
        if let Some(v) = response {
            println!("{v}");
            io::stdout().flush()?
        }
    }
    Ok(())
}
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    let mut args = std::env::args().skip(1);
    let name = args.next().unwrap_or_default();
    let v = match name.as_str() {
        "mcp" if args.all(|arg| arg == "--stdio") => {
            return if serve().is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        "" | "help" | "-h" | "--help" => {
            println!(
                "atools {} <tool> [JSON | - | --key value ...]  |  atools mcp --stdio",
                env!("CARGO_PKG_VERSION")
            );
            for t in tools() {
                println!(
                    "{}: {}\n  {}",
                    t["name"].as_str().unwrap(),
                    t["description"].as_str().unwrap(),
                    t["inputSchema"]["properties"]
                        .as_object()
                        .unwrap()
                        .keys()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            }
            return ExitCode::SUCCESS;
        }
        "__worker" => result(jobs::worker(&json!({"job":args.next()}))),
        _ => result(cli(&name, args.collect()).and_then(|a| run(&name, a))),
    };
    println!("{v}");
    if v["ok"] == false {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

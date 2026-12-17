//! A small program for the `plugin:shell` tests (`tests/shell.rs`). It
//! behaves the same on every OS, unlike `echo` or `sleep`, which Windows does
//! not have as programs.
//!
//!   args A B …     prints each argument as `[A]`
//!   env NAME       prints the variable's value, or `<unset>`
//!   cwd            prints the current folder
//!   exit N         prints `bye` to stderr, exits with code N
//!   sleep MS       sleeps, then prints `woke`
//!   lines N        prints `line 1` … `line N`
//!   bytes N        prints one line of N `x`
//!   bad-utf8       prints a line that is not valid UTF-8
//!   ticker FILE    appends a line to FILE every 50 ms, forever
//!   tree FILE      starts `ticker FILE` as a child and waits for it
//!   mcp            an MCP server on stdio for the external plugin tests
//!                  (`tests/plugins.rs`); its tools are listed in [`mcp`]

use std::io::Write;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    let num = |i: usize| arg(i).parse::<u64>().unwrap_or(0);
    let mut out = std::io::stdout().lock();
    match arg(0).as_str() {
        "args" => {
            for a in &args[1..] {
                writeln!(out, "[{a}]").unwrap();
            }
        }
        "env" => {
            let v = std::env::var(arg(1)).unwrap_or_else(|_| "<unset>".into());
            writeln!(out, "{v}").unwrap();
        }
        "cwd" => writeln!(out, "{}", std::env::current_dir().unwrap().display()).unwrap(),
        "exit" => {
            eprintln!("bye");
            std::process::exit(num(1) as i32);
        }
        "sleep" => {
            std::thread::sleep(Duration::from_millis(num(1)));
            writeln!(out, "woke").unwrap();
        }
        "lines" => {
            for i in 1..=num(1) {
                writeln!(out, "line {i}").unwrap();
            }
        }
        "bytes" => writeln!(out, "{}", "x".repeat(num(1) as usize)).unwrap(),
        "bad-utf8" => out.write_all(b"ok \xff\xfe end\n").unwrap(),
        "ticker" => loop {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(arg(1))
                .unwrap();
            f.write_all(b"t\n").unwrap();
            drop(f);
            std::thread::sleep(Duration::from_millis(50));
        },
        "tree" => {
            let exe = std::env::current_exe().unwrap();
            let mut child = std::process::Command::new(exe)
                .arg("ticker")
                .arg(arg(1))
                .spawn()
                .unwrap();
            writeln!(out, "started").unwrap();
            out.flush().unwrap();
            // The ticker never ends, so this waits until the tree is killed.
            let _ = child.wait();
        }
        "mcp" => mcp(&args[1..]),
        other => {
            eprintln!("unknown command {other:?}");
            std::process::exit(2);
        }
    }
}

/// A small MCP server, written by hand on purpose: the core's `rmcp` client
/// must work with servers it did not come with. It answers `initialize` with
/// protocol version 2025-06-18 and `server/discover` with "method not found",
/// as older servers do. `args` are the launch arguments; the tool `launch`
/// returns them. Tools:
///
///   echo {…}           read-only; its arguments come back as structuredContent
///   text               only text content: `hello` and `world` on two lines
///   fail               a result with isError, text `it broke`
///   flaky              read-only, and fails like `fail`
///   rpc-error          a JSON-RPC error, -32602 `bad arguments`
///   crash              prints `dying` to stderr and exits with code 7
///   slow {steps, ms}   a progress notification per step, then `done`
///   env {name}         the variable's value as structuredContent `value`
///   launch             the launch arguments and the folder it runs in
///   stderr             three lines on stderr, then a result
///   hang               never answers
///   tree {file}        starts `ticker FILE` as a child, never answers
fn mcp(launch: &[String]) {
    use serde_json::{Value, json};
    use std::io::BufRead;

    let send = |v: Value| {
        let mut out = std::io::stdout().lock();
        writeln!(out, "{v}").unwrap();
        out.flush().unwrap();
    };
    let tool = |name: &str, read_only: bool| {
        json!({
            "name": name,
            "inputSchema": {"type": "object"},
            "annotations": {"readOnlyHint": read_only},
        })
    };
    let tools = json!([
        tool("echo", true),
        tool("text", false),
        tool("fail", false),
        tool("flaky", true),
        tool("rpc-error", false),
        tool("crash", false),
        tool("slow", true),
        tool("env", true),
        tool("launch", true),
        tool("stderr", false),
        tool("hang", false),
        tool("tree", false),
        tool("count", true),
    ]);
    let text = |t: &str| json!([{"type": "text", "text": t}]);
    // `count`: how many times this server process was called with it.
    let mut count = 0u64;

    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { return };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // Notifications have no id and get no answer.
        let Some(id) = msg.get("id").cloned() else {
            continue;
        };
        let ok = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
        let err = |code: i64, message: &str| json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}});
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let reply = match msg["method"].as_str().unwrap_or_default() {
            "initialize" => ok(json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "thymbra-test-helper", "version": "1.0.0"},
            })),
            "ping" => ok(json!({})),
            "tools/list" => ok(json!({"tools": tools})),
            "tools/call" => {
                let a = params.get("arguments").cloned().unwrap_or(json!({}));
                let num = |k: &str| a.get(k).and_then(Value::as_u64).unwrap_or(0);
                match params["name"].as_str().unwrap_or_default() {
                    "echo" => ok(json!({"content": text("echoed"), "structuredContent": a})),
                    "count" => {
                        count += 1;
                        ok(json!({"content": [], "structuredContent": {"count": count}}))
                    }
                    "text" => ok(json!({"content": text("hello\nworld")})),
                    "fail" | "flaky" => ok(json!({"content": text("it broke"), "isError": true})),
                    "rpc-error" => err(-32602, "bad arguments"),
                    "crash" => {
                        eprintln!("dying");
                        std::process::exit(7);
                    }
                    "slow" => {
                        let token = params["_meta"]["progressToken"].clone();
                        let steps = num("steps");
                        for i in 1..=steps {
                            std::thread::sleep(Duration::from_millis(num("ms")));
                            send(json!({
                                "jsonrpc": "2.0",
                                "method": "notifications/progress",
                                "params": {"progressToken": token, "progress": i, "total": steps, "message": format!("step {i}")},
                            }));
                        }
                        ok(json!({"content": text("done")}))
                    }
                    "env" => {
                        let name = a["name"].as_str().unwrap_or_default();
                        let v = std::env::var(name).unwrap_or_else(|_| "<unset>".into());
                        ok(json!({"content": [], "structuredContent": {"value": v}}))
                    }
                    "launch" => ok(json!({
                        "content": [],
                        "structuredContent": {
                            "args": launch,
                            "cwd": std::env::current_dir().unwrap().display().to_string(),
                        },
                    })),
                    "stderr" => {
                        for i in 1..=3 {
                            eprintln!("note {i}");
                        }
                        ok(json!({"content": text("noted")}))
                    }
                    "hang" => loop {
                        std::thread::sleep(Duration::from_secs(60));
                    },
                    "tree" => {
                        let exe = std::env::current_exe().unwrap();
                        let mut child = std::process::Command::new(exe)
                            .arg("ticker")
                            .arg(a["file"].as_str().unwrap_or_default())
                            .spawn()
                            .unwrap();
                        // The ticker never ends: this waits until the tree
                        // is killed, and never answers.
                        let _ = child.wait();
                        std::process::exit(1);
                    }
                    other => err(-32602, &format!("unknown tool {other}")),
                }
            }
            _ => err(-32601, "method not found"),
        };
        send(reply);
    }
}

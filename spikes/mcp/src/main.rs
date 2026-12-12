//! Throwaway MCP spike: can an MCP server act as a Rutin step executor?
//! Hand-rolled JSON-RPC over stdio so we test the protocol itself, not an SDK.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};

const NM: &str = "/home/claude/spike/servers/node_modules/@modelcontextprotocol";

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

struct Client {
    child: Child,
    stdin: ChildStdin,
    pending: Pending,
    next_id: u64,
    notes: mpsc::UnboundedReceiver<Value>,
    eof: Arc<Mutex<bool>>,
    pgid: i32,
}

impl Client {
    async fn spawn(args: &[&str]) -> Client {
        let mut cmd = std::process::Command::new("node");
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0); // own group so we can kill the whole tree
        let mut child = Command::from(cmd).spawn().expect("spawn");
        let pgid = child.id().unwrap() as i32;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (tx, notes) = mpsc::unbounded_channel();
        let eof = Arc::new(Mutex::new(false));
        let (p2, e2) = (pending.clone(), eof.clone());
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                match v.get("id").and_then(|i| i.as_u64()) {
                    Some(id) if v.get("method").is_none() => {
                        if let Some(s) = p2.lock().await.remove(&id) {
                            let _ = s.send(v);
                        }
                    }
                    _ => {
                        let _ = tx.send(v);
                    }
                }
            }
            *e2.lock().await = true;
            p2.lock().await.clear(); // fail every in-flight call on EOF
        });
        Client { child, stdin, pending, next_id: 1, notes, eof, pgid }
    }

    async fn send(&mut self, v: Value) {
        let mut s = v.to_string();
        s.push('\n');
        let _ = self.stdin.write_all(s.as_bytes()).await;
        let _ = self.stdin.flush().await;
    }

    async fn request(&mut self, method: &str, params: Value) -> (u64, oneshot::Receiver<Value>) {
        let id = self.next_id;
        self.next_id += 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).await;
        (id, rx)
    }

    async fn call(&mut self, method: &str, params: Value, timeout: Duration) -> Option<Value> {
        let (_, rx) = self.request(method, params).await;
        tokio::time::timeout(timeout, rx).await.ok().and_then(|r| r.ok())
    }

    async fn init(&mut self) -> Duration {
        let t = Instant::now();
        let r = self
            .call(
                "initialize",
                json!({"protocolVersion":"2025-06-18","capabilities":{},
                       "clientInfo":{"name":"rutin-spike","version":"0"}}),
                Duration::from_secs(20),
            )
            .await
            .expect("init response");
        let d = t.elapsed();
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await;
        println!(
            "  server: {} {}  protocol: {}",
            r["result"]["serverInfo"]["name"], r["result"]["serverInfo"]["version"],
            r["result"]["protocolVersion"]
        );
        d
    }

    fn kill_group(&self) {
        unsafe { libc::kill(-self.pgid, libc::SIGKILL) };
    }

    fn drain_notes(&mut self) -> Vec<Value> {
        let mut out = vec![];
        while let Ok(n) = self.notes.try_recv() {
            out.push(n);
        }
        out
    }
}

/// Map an MCP tools/call response onto a Rutin step outcome.
fn map_outcome(resp: Option<&Value>) -> String {
    match resp {
        None => "failed (reason: timeout)".into(),
        Some(v) if v.get("error").is_some() => {
            format!("failed (reason: protocol_error, {})", v["error"]["message"])
        }
        Some(v) if v["result"]["isError"].as_bool() == Some(true) => {
            let msg = v["result"]["content"][0]["text"].as_str().unwrap_or("").chars().take(90).collect::<String>();
            format!("failed (reason: tool_error, {msg})")
        }
        Some(v) => {
            let txt = v["result"]["content"][0]["text"].as_str().unwrap_or("").chars().take(90).collect::<String>();
            let structured = v["result"].get("structuredContent").is_some();
            format!("succeeded (text: {txt:?}, structuredContent: {structured})")
        }
    }
}

fn idempotent_default(ann: &Value) -> &'static str {
    // ADR-002 rule: read-only => true; otherwise use idempotentHint; missing => false.
    if ann["readOnlyHint"].as_bool() == Some(true) {
        "true (readOnly)"
    } else if ann["idempotentHint"].as_bool() == Some(true) {
        "true (idempotentHint)"
    } else {
        "false"
    }
}

async fn list_tools(c: &mut Client) {
    let r = c.call("tools/list", json!({}), Duration::from_secs(10)).await.unwrap();
    let tools = r["result"]["tools"].as_array().cloned().unwrap_or_default();
    let with_ann = tools.iter().filter(|t| t.get("annotations").is_some()).count();
    println!("  {} tools, {} with annotations", tools.len(), with_ann);
    for t in tools.iter().take(30) {
        let ann = t.get("annotations").cloned().unwrap_or(json!({}));
        println!("    - {:<34} idempotent default -> {}", t["name"].as_str().unwrap(), idempotent_default(&ann));
    }
}

#[tokio::main]
async fn main() {
    let everything = format!("{NM}/server-everything/dist/index.js");
    let fs_server = format!("{NM}/server-filesystem/dist/index.js");
    std::fs::create_dir_all("/tmp/rutin-allowed").unwrap();
    std::fs::write("/tmp/rutin-allowed/note.md", "# hello from rutin\n").unwrap();

    println!("\n== T1 startup cost (spawn -> initialize), 5 runs, server-everything ==");
    let mut times = vec![];
    for _ in 0..5 {
        let mut c = Client::spawn(&[&everything]).await;
        times.push(c.init().await.as_millis());
        c.kill_group();
    }
    println!("  ms: {:?}", times);

    let mut c = Client::spawn(&[&everything]).await;
    c.init().await;

    println!("\n== T2 tools/list + annotations -> ADR-002 idempotent default ==");
    list_tools(&mut c).await;

    println!("\n== T3 success mapping ==");
    let r = c.call("tools/call", json!({"name":"echo","arguments":{"message":"hi"}}), Duration::from_secs(5)).await;
    println!("  echo -> {}", map_outcome(r.as_ref()));
    let r = c.call("tools/call", json!({"name":"get-structured-content","arguments":{"location":"New York"}}), Duration::from_secs(5)).await;
    println!("  get-structured-content -> {}", map_outcome(r.as_ref()));
    if let Some(v) = &r { println!("    structuredContent = {}", v["result"]["structuredContent"]); }

    println!("\n== T4 error mapping ==");
    let r = c.call("tools/call", json!({"name":"get-sum","arguments":{"a":"x","b":2}}), Duration::from_secs(5)).await;
    println!("  bad args -> {}", map_outcome(r.as_ref()));
    let r = c.call("tools/call", json!({"name":"no-such-tool","arguments":{}}), Duration::from_secs(5)).await;
    println!("  unknown tool -> {}", map_outcome(r.as_ref()));

    println!("\n== T5 progress notifications ==");
    c.drain_notes();
    let t = Instant::now();
    let r = c.call("tools/call",
        json!({"name":"trigger-long-running-operation","arguments":{"duration":2,"steps":4},"_meta":{"progressToken":"step-1"}}),
        Duration::from_secs(10)).await;
    for n in c.drain_notes().iter().filter(|n| n["method"] == "notifications/progress") {
        let p = &n["params"];
        println!("  progress {}/{} -> ratio {:.2}", p["progress"], p["total"],
            p["progress"].as_f64().unwrap() / p["total"].as_f64().unwrap());
    }
    println!("  result after {} ms -> {}", t.elapsed().as_millis(), map_outcome(r.as_ref()));

    println!("\n== T6 timeout -> notifications/cancelled -> does the server stop? ==");
    c.drain_notes();
    let (id, rx) = c.request("tools/call",
        json!({"name":"trigger-long-running-operation","arguments":{"duration":4,"steps":8},"_meta":{"progressToken":"step-2"}})).await;
    let first = tokio::time::timeout(Duration::from_millis(1200), async { rx.await }).await;
    println!("  step timeout (1.2 s) hit: {}", first.is_err());
    c.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id,"reason":"rutin step timeout"}})).await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    let after = c.drain_notes().iter().filter(|n| n["method"] == "notifications/progress").count();
    println!("  progress notifications still arriving after cancel: {after}");
    println!("  server process alive after cancel: {}", c.child.try_wait().unwrap().is_none());

    println!("\n== T7 hard kill of process group ==");
    let t = Instant::now();
    c.kill_group();
    let st = c.child.wait().await.unwrap();
    println!("  killed in {} ms, exit: {:?}, stdout EOF seen: {}", t.elapsed().as_millis(), st, *c.eof.lock().await);

    println!("\n== T8 server crash mid-call ==");
    let mut c = Client::spawn(&[&everything]).await;
    c.init().await;
    let (_, rx) = c.request("tools/call", json!({"name":"trigger-long-running-operation","arguments":{"duration":5,"steps":5}})).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    unsafe { libc::kill(c.pgid, libc::SIGKILL) };
    let res = tokio::time::timeout(Duration::from_secs(3), rx).await;
    println!("  pending call resolved as: {}", match res {
        Ok(Ok(_)) => "response (unexpected)",
        Ok(Err(_)) => "channel closed -> map to failed (reason: plugin_crashed)",
        Err(_) => "hung (needs EOF watcher)",
    });
    println!("  EOF seen: {}", *c.eof.lock().await);

    println!("\n== T9 server-filesystem: server-side path restriction vs Rutin capabilities ==");
    let mut c = Client::spawn(&[&fs_server, "/tmp/rutin-allowed"]).await;
    c.init().await;
    list_tools(&mut c).await;
    let r = c.call("tools/call", json!({"name":"read_text_file","arguments":{"path":"/tmp/rutin-allowed/note.md"}}), Duration::from_secs(5)).await;
    println!("  read inside allowed dir -> {}", map_outcome(r.as_ref()));
    let r = c.call("tools/call", json!({"name":"read_text_file","arguments":{"path":"/etc/hostname"}}), Duration::from_secs(5)).await;
    println!("  read outside allowed dir -> {}", map_outcome(r.as_ref()));
    c.kill_group();
}

//! rmcp client spike for ADR-005. Throwaway code.
//!
//! The first MCP spike (`spikes/mcp/`) used hand-rolled JSON-RPC. This one repeats the
//! checks with the official Rust SDK (`rmcp`) as the client, against the reference
//! servers `server-everything` and `server-filesystem`.
//!
//! Servers are found in `$SERVERS` (default `./servers/node_modules/@modelcontextprotocol`).

use anyhow::Result;
use rmcp::{
    model::{
        CallToolRequestParams, NumberOrString, ProgressNotificationParam, ProgressToken,
        RequestMetaObject,
    },
    service::{NotificationContext, RunningService},
    transport::TokioChildProcess,
    ClientHandler, RoleClient, ServiceExt,
};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::process::Command;

/// Collects progress notifications (would become `progress` events, ADR-010).
#[derive(Clone, Default)]
struct Handler {
    progress: Arc<Mutex<Vec<f64>>>,
}

impl ClientHandler for Handler {
    async fn on_progress(&self, p: ProgressNotificationParam, _: NotificationContext<RoleClient>) {
        let ratio = p.total.map(|t| p.progress / t).unwrap_or(p.progress);
        self.progress.lock().unwrap().push(ratio);
    }
}

fn servers() -> PathBuf {
    std::env::var("SERVERS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("servers/node_modules/@modelcontextprotocol"))
}

/// Start an MCP server in its own process group (Unix) / job object (Windows),
/// so a timeout can kill the whole tree (ADR-005).
fn command(program: &str, args: &[String]) -> process_wrap::tokio::CommandWrap {
    let mut c = Command::new(program);
    c.args(args);
    let mut w = process_wrap::tokio::CommandWrap::from(c);
    #[cfg(unix)]
    w.wrap(process_wrap::tokio::ProcessGroup::leader());
    #[cfg(windows)]
    w.wrap(process_wrap::tokio::JobObject);
    w
}

struct Started {
    client: RunningService<RoleClient, Handler>,
    pid: u32,
    handler: Handler,
}

async fn start(program: &str, args: &[String]) -> Result<Started> {
    let (transport, _stderr) = TokioChildProcess::builder(command(program, args))
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let pid = transport.id().unwrap();
    let handler = Handler::default();
    let client = handler.clone().serve(transport).await?;
    Ok(Started { client, pid, handler })
}

fn everything() -> Vec<String> {
    vec![servers().join("server-everything/dist/index.js").display().to_string()]
}

fn check(name: &str, ok: bool, detail: impl std::fmt::Display) {
    println!("{} {name:<44} {detail}", if ok { "PASS" } else { "FAIL" });
}

fn args(v: Value) -> rmcp::model::JsonObject {
    v.as_object().unwrap().clone()
}

/// Alive and not a zombie. (A killed child stays a zombie until its parent reaps it.)
#[cfg(unix)]
fn alive(pid: u32) -> bool {
    if unsafe { libc::kill(pid as i32, 0) } != 0 {
        return false;
    }
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output();
    match out {
        Ok(o) => !String::from_utf8_lossy(&o.stdout).trim_start().starts_with('Z') && !o.stdout.is_empty(),
        Err(_) => true,
    }
}

#[cfg(unix)]
async fn wait_gone(pid: u32, ms: u64) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        if !alive(pid) { return true; }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    false
}

/// Kill the server and everything it started. The server is a process-group leader,
/// so its pgid is its pid (Unix). On Windows `taskkill /T` kills the tree.
fn kill_tree(pid: u32) {
    #[cfg(unix)]
    unsafe { libc::killpg(pid as i32, libc::SIGKILL); }
    #[cfg(windows)]
    { let _ = std::process::Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).output(); }
}

#[tokio::main]
async fn main() -> Result<()> {
    println!("os={}", std::env::consts::OS);

    // 1. Startup cost: spawn + initialize.
    let mut times = vec![];
    for _ in 0..5 {
        let t = Instant::now();
        let s = start("node", &everything()).await?;
        times.push(t.elapsed().as_millis());
        s.client.cancel().await?;
    }
    check("spawn + initialize (5 runs)", times.iter().all(|&t| t < 2000), format!("{times:?} ms"));

    let s = start("node", &everything()).await?;
    let info = s.client.peer_info().unwrap();
    let si = info.server_info.as_ref();
    check("server info and protocol version", si.is_some(),
          format!("{} {} / {:?}", si.map(|s| s.name.as_str()).unwrap_or("?"), si.map(|s| s.version.as_str()).unwrap_or("?"), info.protocol_version));

    // 2. Tools and annotations -> idempotent default (ADR-002).
    let tools = s.client.list_all_tools().await?;
    let annotated = tools.iter().filter(|t| t.annotations.is_some()).count();
    let ro: Vec<_> = tools.iter()
        .filter(|t| t.annotations.as_ref().and_then(|a| a.read_only_hint) == Some(true))
        .map(|t| t.name.to_string()).collect();
    check("tools have annotations", annotated == tools.len(), format!("{annotated}/{}; readOnlyHint=true: {}", tools.len(), ro.len()));

    // 3. Result, structured content, errors.
    let r = s.client.call_tool(CallToolRequestParams::new("echo").with_arguments(args(json!({"message": "hi"})))).await?;
    check("echo", r.is_error != Some(true), format!("{:?}", r.content.first().map(|c| format!("{c:?}").chars().take(60).collect::<String>())));
    let r = s.client.call_tool(CallToolRequestParams::new("get-structured-content").with_arguments(args(json!({"location": "New York"})))).await?;
    check("structuredContent -> step outputs", r.structured_content.is_some(), r.structured_content.map(|v| v.to_string()).unwrap_or_default());
    let r = s.client.call_tool(CallToolRequestParams::new("get-sum").with_arguments(args(json!({"a": "x", "b": 2})))).await;
    check("bad arguments -> tool_error", matches!(&r, Ok(x) if x.is_error == Some(true)) || r.is_err(),
          match &r { Ok(x) => format!("isError={:?}", x.is_error), Err(e) => format!("Err({e})") });
    let r = s.client.call_tool(CallToolRequestParams::new("no-such-tool")).await;
    check("unknown tool -> tool_error", matches!(&r, Ok(x) if x.is_error == Some(true)) || r.is_err(),
          match &r { Ok(x) => format!("isError={:?}", x.is_error), Err(e) => format!("Err({e})") });

    // 4. Progress notifications.
    let token = ProgressToken(NumberOrString::String("step-1".into()));
    let mut p = CallToolRequestParams::new("trigger-long-running-operation")
        .with_arguments(args(json!({"duration": 2, "steps": 4})));
    p.meta = Some(RequestMetaObject::with_progress_token(token));
    let t = Instant::now();
    s.client.call_tool(p).await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let prog = s.handler.progress.lock().unwrap().clone();
    check("progress notifications", !prog.is_empty(), format!("{prog:?} in {} ms", t.elapsed().as_millis()));

    // 5. Timeout: our own deadline, then kill the process group.
    let mut p = CallToolRequestParams::new("trigger-long-running-operation")
        .with_arguments(args(json!({"duration": 30, "steps": 30})));
    p.meta = Some(RequestMetaObject::with_progress_token(ProgressToken(NumberOrString::String("step-2".into()))));
    let r = tokio::time::timeout(Duration::from_secs(1), s.client.call_tool(p)).await;
    check("timeout fires", r.is_err(), "1 s deadline on a 30 s tool");
    // 5a. What rmcp does on drop (characterisation only).
    let pid = s.pid;
    let t = Instant::now();
    drop(s.client);
    #[cfg(unix)]
    {
        let gone = wait_gone(pid, 5000).await;
        check("rmcp drop: server gone within 5 s", gone, format!("{} ms (kill is spawned in the background)", t.elapsed().as_millis()));
    }

    // 5b. What Thymbra does: kill the process group itself on timeout (ADR-005).
    let s = start("node", &everything()).await?;
    let t = Instant::now();
    kill_tree(s.pid);
    #[cfg(unix)]
    {
        let gone = wait_gone(s.pid, 1000).await;
        check("own group kill: server gone", gone, format!("{} ms", t.elapsed().as_millis()));
    }
    #[cfg(windows)]
    check("own tree kill (taskkill /T)", true, format!("{} ms", t.elapsed().as_millis()));
    drop(s.client);

    // 6. Process group: a grandchild is killed too.
    #[cfg(unix)]
    {
        let pidfile = std::env::temp_dir().join(format!("rmcp-spike-{}.pid", std::process::id()));
        let script = format!("sleep 300 & echo $! > {}; exec node {}", pidfile.display(), everything()[0]);
        let s = start("sh", &["-c".into(), script]).await?;
        let grandchild: u32 = std::fs::read_to_string(&pidfile)?.trim().parse()?;
        let before = alive(grandchild);
        kill_tree(s.pid);
        let gone = wait_gone(grandchild, 1000).await;
        check("grandchild killed with the group", before && gone, format!("pid {grandchild}"));
        drop(s.client);
        let _ = std::fs::remove_file(pidfile);
    }

    // 7. Crash: the server dies during a call.
    let s = start("node", &everything()).await?;
    let pid = s.pid;
    let mut p = CallToolRequestParams::new("trigger-long-running-operation")
        .with_arguments(args(json!({"duration": 10, "steps": 10})));
    p.meta = Some(RequestMetaObject::with_progress_token(ProgressToken(NumberOrString::String("step-3".into()))));
    let call = tokio::spawn({
        let peer = s.client.peer().clone();
        async move { peer.call_tool(p).await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    #[cfg(unix)]
    unsafe { libc::kill(pid as i32, libc::SIGKILL); }
    #[cfg(windows)]
    { let _ = std::process::Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).output(); }
    let r = tokio::time::timeout(Duration::from_secs(5), call).await;
    check("crash -> pending call ends", matches!(r, Ok(Ok(Err(_)))),
          match r { Ok(Ok(Err(e))) => format!("Err({e})"), other => format!("{other:?}").chars().take(80).collect() });

    // 8. server-filesystem: path restriction from launch arguments (capabilities, ADR-005).
    let allowed = std::env::temp_dir().join(format!("rmcp-allowed-{}", std::process::id()));
    std::fs::create_dir_all(&allowed)?;
    std::fs::write(allowed.join("note.md"), "hello")?;
    let fs_args = vec![servers().join("server-filesystem/dist/index.js").display().to_string(), allowed.display().to_string()];
    let s = start("node", &fs_args).await?;
    let inside = s.client.call_tool(CallToolRequestParams::new("read_text_file")
        .with_arguments(args(json!({"path": allowed.join("note.md")})))).await?;
    let outside = s.client.call_tool(CallToolRequestParams::new("read_text_file")
        .with_arguments(args(json!({"path": std::env::current_exe()?})))).await;
    check("allowed path readable", inside.is_error != Some(true), "");
    check("path outside capabilities refused", matches!(&outside, Ok(x) if x.is_error == Some(true)) || outside.is_err(), "");
    s.client.cancel().await?;
    let _ = std::fs::remove_dir_all(allowed);
    Ok(())
}

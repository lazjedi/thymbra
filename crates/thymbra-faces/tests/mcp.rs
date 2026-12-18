//! The MCP server of `thymbra mcp` and a daemon in one process (ADR-012,
//! ADR-018): an rmcp client plays the agent, over an in-memory pipe for MCP
//! and the real socket or pipe for IPC.

#[path = "../../thymbra-core/tests/support/http_server.rs"]
mod http_server;

use std::sync::Arc;
use std::time::Duration;

use http_server::Server;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, Implementation,
    ProtocolVersion,
};
use rmcp::service::{ClientLifecycleMode, ClientServiceExt, RunningService};
use rmcp::{ClientHandler, RoleClient, ServiceExt};
use serde_json::{Value, json};
use thymbra_core::approvals::ApprovalStore;
use thymbra_core::clock::FakeClock;
use thymbra_core::workspace::Workspace;
use thymbra_faces::client::{Client, ConnectError};
use thymbra_faces::daemon::{self, DaemonError};
use thymbra_faces::mcp;
use thymbra_faces::notify::{Notification, Notifier};
use thymbra_faces::protocol::{Call, RunInfo};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const THINK: &str = "---\nthymbra: 1\nid: think\n---\n# Think\n\n## Ponder\n\nThink it over.\n\n```step\nid: ponder\nexecutor: agent\n```\n";

/// An agent step that may make http requests to `127.0.0.1`.
const WEB: &str = "---\nthymbra: 1\nid: web\ncapabilities:\n  hosts: [127.0.0.1]\n  plugins: [http]\n---\n# Web\n\n## Fetch\n\nFetch the page.\n\n```step\nid: fetch\nexecutor: agent\n```\n";

struct Silent;

impl Notifier for Silent {
    fn show(&self, _: &Notification) -> Result<(), String> {
        Ok(())
    }
}

/// A workspace with `think.md` and its daemon.
struct World {
    _dir: tempfile::TempDir,
    ws: Workspace,
    stop: Option<oneshot::Sender<()>>,
    daemon: Option<JoinHandle<Result<(), DaemonError>>>,
}

impl World {
    async fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        std::fs::create_dir_all(root.join("procedures")).unwrap();
        std::fs::write(root.join("thymbra.toml"), "").unwrap();
        std::fs::write(root.join("procedures/think.md"), THINK).unwrap();
        std::fs::write(root.join("procedures/web.md"), WEB).unwrap();
        let ws = Workspace::open(&root).unwrap();
        let services = daemon::Services {
            clock: Arc::new(FakeClock::new("2026-12-16T09:00:00Z".parse().unwrap())),
            approvals: ApprovalStore::at(dir.path().join("approvals.toml"), &root),
            settings: None,
            notifier: Arc::new(Silent),
            http_token: None,
        };
        let (tx, rx) = oneshot::channel::<()>();
        let stop = async move {
            let _ = rx.await;
        };
        let daemon = tokio::spawn(daemon::run(ws.clone(), services, stop));
        let w = World {
            _dir: dir,
            ws,
            stop: Some(tx),
            daemon: Some(daemon),
        };
        drop(w.client().await);
        w
    }

    /// Connects, waiting for the daemon to start listening.
    async fn client(&self) -> Client {
        connect(self.ws.clone()).await.unwrap()
    }

    /// An agent talking to a new `thymbra mcp` server, named `name`.
    async fn agent(&self, name: &str, lifecycle: Lifecycle) -> RunningService<RoleClient, Agent> {
        let ws = self.ws.clone();
        let connect: mcp::Connect = Arc::new(move || Box::pin(connect(ws.clone())));
        let server = mcp::Server::new(connect);
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let (read, write) = tokio::io::split(theirs);
        tokio::spawn(async move { server.serve(read, write).await });
        let agent = Agent(name.into());
        match lifecycle {
            Lifecycle::Initialize => agent.serve(ours).await.unwrap(),
            Lifecycle::Auto => {
                let mode = ClientLifecycleMode::Auto {
                    preferred_versions: vec![ProtocolVersion::LATEST],
                    legacy_version: None,
                };
                agent.serve_with_lifecycle(ours, mode).await.unwrap()
            }
        }
    }

    async fn stop(mut self) {
        let _ = self.stop.take().unwrap().send(());
        self.daemon.take().unwrap().await.unwrap().unwrap();
    }
}

async fn connect(ws: Workspace) -> Result<Client, String> {
    for _ in 0..200 {
        match Client::connect(&ws).await {
            Ok(c) => return Ok(c),
            Err(ConnectError::NotRunning) => tokio::time::sleep(Duration::from_millis(10)).await,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("the daemon did not start listening".into())
}

/// `initialize` first, as most clients do now, or whatever the server
/// offers (`server/discover`, then requests that carry the client's name).
enum Lifecycle {
    Initialize,
    Auto,
}

#[derive(Clone)]
struct Agent(String);

impl ClientHandler for Agent {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new(self.0.clone(), "1.0"),
        )
    }
}

/// Calls `tool`; its structured result, or the error text.
async fn call(
    agent: &RunningService<RoleClient, Agent>,
    tool: &str,
    args: Value,
) -> Result<Value, String> {
    let Value::Object(args) = args else {
        panic!("arguments are an object")
    };
    let params = CallToolRequestParams::new(tool.to_string()).with_arguments(args);
    let result: CallToolResult = agent.call_tool(params).await.unwrap();
    if result.is_error == Some(true) {
        let text = result.content.iter().filter_map(|c| c.as_text());
        return Err(text.map(|t| t.text.as_str()).collect());
    }
    Ok(result.structured_content.expect("a structured result"))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_does_a_step_over_mcp() {
    let w = World::new().await;
    let agent = w.agent("test-agent", Lifecycle::Initialize).await;
    let info = agent.peer_info().unwrap();
    assert_eq!(info.server_info.as_ref().unwrap().name, "thymbra");
    assert!(info.instructions.as_ref().unwrap().contains("submit_plan"));

    let tools = agent.list_all_tools().await.unwrap();
    let names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
    assert!(names.contains(&"claim_step".to_string()), "{names:?}");
    assert!(!names.iter().any(|n| n == "approve"), "{names:?}");

    // Reading.
    let list = call(&agent, "list_procedures", json!({})).await.unwrap();
    assert_eq!(list["procedures"][0]["id"], "think");
    let think = call(&agent, "get_procedure", json!({"id": "think"}))
        .await
        .unwrap();
    assert_eq!(think["source"], THINK);
    assert_eq!(think["state"], "ok");
    let e = call(&agent, "get_procedure", json!({"id": "nope"})).await;
    assert_eq!(e.unwrap_err(), "no procedure `nope`");

    let started = call(&agent, "start_run", json!({"procedure": "think"}))
        .await
        .unwrap();
    let run = started["run_id"].as_str().unwrap().to_string();
    let steps = call(&agent, "list_agent_steps", json!({})).await.unwrap();
    assert_eq!(steps["steps"][0]["step"], "ponder");

    // The claim: the name is the client's.
    let claim = call(&agent, "claim_step", json!({"run": run, "step": "ponder"}))
        .await
        .unwrap();
    assert_eq!(claim["task"].as_str().unwrap().trim(), "Think it over.");
    let lease = claim["lease"].as_str().unwrap().to_string();
    let on = |more: Value| {
        let mut args = json!({"run": run, "step": "ponder", "lease": lease});
        args.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        args
    };
    let beat = call(&agent, "heartbeat", on(json!({}))).await.unwrap();
    assert_eq!(beat["lease_until"], claim["lease_until"]);

    let plan = json!({"summary": "Think, and call nothing"});
    let answer = call(&agent, "submit_plan", on(json!({"plan": plan})))
        .await
        .unwrap();
    assert_eq!(answer["approved"], false);

    // A person approves the plan, outside MCP.
    let mut person = w.client().await;
    let info: RunInfo = person
        .call(Call::GetRun { run: run.clone() })
        .await
        .unwrap();
    assert_eq!(info.steps[0].agent.as_deref(), Some("test-agent"));
    let () = person
        .call(Call::Approve {
            run: run.clone(),
            step: "ponder".into(),
        })
        .await
        .unwrap();

    let progress = on(json!({"progress": 0.5, "message": "half way"}));
    let ok = call(&agent, "report_progress", progress).await.unwrap();
    assert_eq!(ok, json!({"ok": true}));
    let outputs = json!({"outputs": {"answer": 42}});
    call(&agent, "complete_step", on(outputs)).await.unwrap();
    let done = call(&agent, "get_run", json!({"run": run})).await.unwrap();
    assert_eq!(done["status"], "succeeded");
    assert_eq!(done["steps"][0]["outputs"]["answer"], 42);

    agent.cancel().await.unwrap();
    w.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mistakes_are_tool_errors() {
    let w = World::new().await;
    let agent = w.agent("test-agent", Lifecycle::Initialize).await;

    // The agent reads these and can try again.
    let e = call(&agent, "get_run", json!({})).await.unwrap_err();
    assert!(e.contains("missing field `run`"), "{e}");
    let e = call(
        &agent,
        "claim_step",
        json!({"run": "r", "step": "s", "agent": "me"}),
    )
    .await
    .unwrap_err();
    assert_eq!(e, "`claim_step` has no argument `agent`");
    let e = call(&agent, "get_run", json!({"run": "zzz"}))
        .await
        .unwrap_err();
    assert!(e.contains("zzz"), "{e}");
    let bad = json!({"run": "r", "step": "s", "lease": "l", "message": "m"});
    assert!(call(&agent, "fail_step", bad).await.is_err());

    // A tool that does not exist is a protocol error.
    let params = CallToolRequestParams::new("approve");
    assert!(agent.call_tool(params).await.is_err());

    agent.cancel().await.unwrap();
    w.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_name_also_comes_without_initialize() {
    let w = World::new().await;
    let agent = w.agent("other-agent", Lifecycle::Auto).await;
    let started = call(&agent, "start_run", json!({"procedure": "think"}))
        .await
        .unwrap();
    let run = started["run_id"].as_str().unwrap();
    call(&agent, "claim_step", json!({"run": run, "step": "ponder"}))
        .await
        .unwrap();
    let info = call(&agent, "get_run", json!({"run": run})).await.unwrap();
    assert_eq!(info["steps"][0]["agent"], "other-agent");

    agent.cancel().await.unwrap();
    w.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_connection_is_opened_again() {
    let w = World::new().await;
    let agent = w.agent("test-agent", Lifecycle::Initialize).await;
    call(&agent, "list_procedures", json!({})).await.unwrap();

    // The daemon stops: the next call fails, the one after it connects
    // again (to a daemon started meanwhile).
    let root = w.ws.root().to_path_buf();
    let dir = tempfile::tempdir().unwrap();
    let mut client = w.client().await;
    let () = client.call(Call::Shutdown).await.unwrap();
    let World {
        _dir, mut daemon, ..
    } = w;
    daemon.take().unwrap().await.unwrap().unwrap();
    let e = call(&agent, "list_procedures", json!({}))
        .await
        .unwrap_err();
    assert!(e.contains("connects again"), "{e}");

    let services = daemon::Services {
        clock: Arc::new(FakeClock::new("2026-12-16T09:00:00Z".parse().unwrap())),
        approvals: ApprovalStore::at(dir.path().join("approvals.toml"), &root),
        settings: None,
        notifier: Arc::new(Silent),
        http_token: None,
    };
    let (tx, rx) = oneshot::channel::<()>();
    let ws = Workspace::open(&root).unwrap();
    let again = tokio::spawn(daemon::run(ws, services, async move {
        let _ = rx.await;
    }));
    let list = call(&agent, "list_procedures", json!({})).await.unwrap();
    assert_eq!(list["procedures"][0]["id"], "think");

    agent.cancel().await.unwrap();
    let _ = tx.send(());
    again.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_calls_a_plugin_over_mcp() {
    let server = Server::start().await;
    let w = World::new().await;
    let mut person = w.client().await;
    let () = person
        .call(Call::ApproveProcedure { id: "web".into() })
        .await
        .unwrap();
    let agent = w.agent("test-agent", Lifecycle::Initialize).await;
    let started = call(&agent, "start_run", json!({"procedure": "web"}))
        .await
        .unwrap();
    let run = started["run_id"].as_str().unwrap().to_string();
    let claim = call(&agent, "claim_step", json!({"run": run, "step": "fetch"}))
        .await
        .unwrap();
    let lease = claim["lease"].as_str().unwrap().to_string();
    let on = |more: Value| {
        let mut args = json!({"run": run, "step": "fetch", "lease": lease});
        args.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        args
    };
    let approve = Call::Approve {
        run: run.clone(),
        step: "fetch".into(),
    };
    // The tools of a plugin, for the plan.
    let tools = call(&agent, "list_plugin_tools", on(json!({"plugin": "http"})))
        .await
        .unwrap();
    assert_eq!(tools["tools"][0]["name"], "request");
    assert_eq!(tools["tools"][0]["read_only"], false);
    let e = call(&agent, "list_plugin_tools", on(json!({"plugin": "git"})))
        .await
        .unwrap_err();
    assert!(e.contains("not in the step's capabilities"), "{e}");
    let plan = json!({"summary": "Look first"});
    call(&agent, "submit_plan", on(json!({"plan": plan})))
        .await
        .unwrap();
    let () = person.call(approve.clone()).await.unwrap();

    // A request the plan does not have: a person extends the plan.
    let echo =
        on(json!({"plugin": "http", "tool": "request", "args": {"url": server.url("/echo")}}));
    let e = call(&agent, "call_tool", echo.clone()).await.unwrap_err();
    assert!(e.contains("plan extension"), "{e}");
    let info: RunInfo = person
        .call(Call::GetRun { run: run.clone() })
        .await
        .unwrap();
    let step = &info.steps[0];
    assert_eq!(step.status, "waiting (needs_approval: plan_extension)");
    assert_eq!(
        (step.state.as_str(), step.what.as_deref()),
        ("waiting", Some("plan_extension"))
    );
    assert_eq!(
        step.extension.as_ref().unwrap()["calls"][0]["hosts"],
        json!(["127.0.0.1"])
    );
    let () = person.call(approve).await.unwrap();

    let got = call(&agent, "call_tool", echo).await.unwrap();
    assert_eq!(got["status"], "ok");
    assert_eq!(got["outputs"]["status"], 200);
    assert_eq!(got["output_file"], "fetch.1.call-2.log");
    // A request that ran and failed is a tool error, with its result.
    let missing =
        on(json!({"plugin": "http", "tool": "request", "args": {"url": server.url("/missing")}}));
    let e = call(&agent, "call_tool", missing).await.unwrap_err();
    let failed: Value = serde_json::from_str(&e).unwrap();
    assert_eq!(failed["status"], "error");
    assert!(failed["message"].as_str().unwrap().contains("404"), "{e}");
    // A plugin outside the capabilities: refused.
    let notify = on(json!({"plugin": "notify", "tool": "send", "args": {"message": "hi"}}));
    let e = call(&agent, "call_tool", notify).await.unwrap_err();
    assert!(e.contains("not in the step's capabilities"), "{e}");

    call(&agent, "complete_step", on(json!({}))).await.unwrap();
    let done = call(&agent, "get_run", json!({"run": run})).await.unwrap();
    assert_eq!(done["status"], "succeeded");
    let calls: Vec<&str> = done["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"]["type"] == "tool_called")
        .map(|e| e["event"]["status"].as_str().unwrap())
        .collect();
    assert_eq!(calls, ["denied", "ok", "error", "denied"]);
    // The step lists the same calls, for the UI's sub-rows.
    let rows = done["steps"][0]["calls"].as_array().unwrap();
    let statuses: Vec<&str> = rows.iter().map(|c| c["status"].as_str().unwrap()).collect();
    assert_eq!(statuses, calls);
    assert_eq!(
        (
            &rows[1]["plugin"],
            &rows[1]["tool"],
            &rows[1]["output_file"]
        ),
        (
            &json!("http"),
            &json!("request"),
            &json!("fetch.1.call-2.log")
        )
    );
    assert!(rows[1]["at"].is_string() && rows[1]["duration_ms"].is_u64());

    agent.cancel().await.unwrap();
    w.stop().await;
}

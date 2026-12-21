//! The daemon and its client in one process, over a real socket or pipe
//! (ADR-017): handshake, requests, version mismatch, shutdown, a second
//! daemon, a stale socket, notifications, the webhook.

#[path = "../../thymbra-core/tests/support/http_server.rs"]
mod http_server;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::Timestamp;
use serde_json::Value;
use thymbra_core::approvals::ApprovalStore;
use thymbra_core::clock::FakeClock;
use thymbra_core::engine;
use thymbra_core::workspace::{LockError, Workspace};
use thymbra_faces::client::{CallError, Client, ConnectError};
use thymbra_faces::daemon::{self, DaemonError};
use thymbra_faces::endpoint::{DaemonFile, Endpoint};
use thymbra_faces::notify::{Notification, Notifier};
use thymbra_faces::protocol::{
    AgentStepInfo, Call, ClaimInfo, DaemonStatus, Hello, LeaseInfo, NotificationSettings, PlanInfo,
    ProcedureInfo, RunInfo, RunPage, Started, TestChannel, WebhookInfo, code,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const WAIT: &str = "---\nthymbra: 1\nid: wait\n---\n# Wait\n\n## Look\n\n```step\nid: look\nexecutor: human\nchoice: [OK, Not OK]\n```\n";

/// Keeps the notifications it is asked to show.
#[derive(Default)]
struct Recorder(Mutex<Vec<Notification>>);

impl Notifier for Recorder {
    fn show(&self, n: &Notification) -> Result<(), String> {
        self.0.lock().unwrap().push(n.clone());
        Ok(())
    }
}

impl Recorder {
    fn titles(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|n| n.title.clone())
            .collect()
    }
}

struct World {
    _dir: tempfile::TempDir,
    ws: Workspace,
    approvals: ApprovalStore,
    settings: PathBuf,
    http_token: PathBuf,
    shown: Arc<Recorder>,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        std::fs::create_dir_all(root.join("procedures")).unwrap();
        std::fs::write(root.join("thymbra.toml"), "").unwrap();
        std::fs::write(root.join("procedures/wait.md"), WAIT).unwrap();
        World::at(dir, &root)
    }

    fn at(dir: tempfile::TempDir, root: &Path) -> World {
        World {
            ws: Workspace::open(root).unwrap(),
            approvals: ApprovalStore::at(dir.path().join("approvals.toml"), root),
            settings: dir.path().join("settings.toml"),
            http_token: dir.path().join("http-token"),
            shown: Arc::default(),
            _dir: dir,
        }
    }

    /// Waits until a notification with `title` was shown.
    async fn shown(&self, title: &str) {
        for _ in 0..200 {
            if self.shown.titles().iter().any(|t| t == title) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("`{title}` not in {:?}", self.shown.titles());
    }

    /// Starts a daemon; send to the sender to stop it.
    fn daemon(&self) -> (oneshot::Sender<()>, JoinHandle<Result<(), DaemonError>>) {
        let (tx, rx) = oneshot::channel::<()>();
        let clock = Arc::new(FakeClock::new("2026-12-14T09:00:00Z".parse().unwrap()));
        let stop = async move {
            let _ = rx.await;
        };
        let services = daemon::Services {
            clock,
            approvals: self.approvals.clone(),
            settings: Some(self.settings.clone()),
            notifier: self.shown.clone(),
            http_token: Some(self.http_token.clone()),
        };
        let task = tokio::spawn(daemon::run(self.ws.clone(), services, stop));
        (tx, task)
    }

    /// Connects, waiting for the daemon to start listening.
    async fn client(&self) -> Client {
        for _ in 0..200 {
            match Client::connect(&self.ws).await {
                Ok(c) => return c,
                Err(ConnectError::NotRunning) => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                Err(e) => panic!("{e}"),
            }
        }
        panic!("the daemon did not start listening");
    }
}

fn rpc_code(e: CallError) -> i64 {
    match e {
        CallError::Rpc(e) => e.code,
        other => panic!("expected an error answer, got {other}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_over_ipc() {
    let w = World::new();
    let (stop, task) = w.daemon();
    let mut c = w.client().await;
    assert!(c.compatible());

    let list: Vec<ProcedureInfo> = c.call(Call::ListProcedures).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id.as_deref(), Some("wait"));
    assert_eq!(list[0].state, "ok");

    let started: Started = c
        .call(Call::StartRun {
            procedure: "wait".into(),
            inputs: Default::default(),
        })
        .await
        .unwrap();
    assert!(!started.awaiting_procedure_approval);
    let run = started.run_id.to_string();

    let waiting: RunPage = c
        .call(Call::ListRuns {
            procedure: None,
            status: Some("waiting,running".into()),
            since: None,
            before: None,
            limit: None,
        })
        .await
        .unwrap();
    assert_eq!(
        (waiting.runs.len(), waiting.total, waiting.next),
        (1, 1, None)
    );
    assert_eq!(waiting.runs[0].trigger, "manual");
    assert_eq!(waiting.procedures.len(), 1);

    // A short start of the id is enough.
    let info: RunInfo = c
        .call(Call::GetRun {
            run: run[..10].into(),
        })
        .await
        .unwrap();
    assert_eq!(info.steps[0].status, "waiting (needs_input)");

    let () = c
        .call(Call::Complete {
            run: run.clone(),
            step: "look".into(),
            choice: Some("OK".into()),
        })
        .await
        .unwrap();
    let info: RunInfo = c.call(Call::GetRun { run: run.clone() }).await.unwrap();
    assert_eq!(info.summary.status.as_deref(), Some("succeeded"));
    assert_eq!(info.steps[0].outputs["choice"], "OK");

    // Failures are error answers; the connection stays usable.
    let e = c
        .call::<Value>(Call::GetRun { run: "zzz".into() })
        .await
        .unwrap_err();
    assert_eq!(rpc_code(e), code::FAILED);
    let e = c
        .call::<Value>(Call::Cancel { run: run.clone() })
        .await
        .unwrap_err();
    assert_eq!(rpc_code(e), code::FAILED);
    let e = c
        .call::<Value>(Call::ListRuns {
            procedure: None,
            status: Some("nope".into()),
            since: None,
            before: None,
            limit: None,
        })
        .await
        .unwrap_err();
    assert_eq!(rpc_code(e), code::FAILED);

    // Trusting a plugin that is not installed fails and names the manifest
    // it looked for.
    let e = c
        .call::<serde_json::Value>(Call::TrustPlugin {
            id: "nothing".into(),
        })
        .await
        .unwrap_err();
    let message = e.to_string();
    assert_eq!(rpc_code(e), code::FAILED);
    assert!(message.contains("thymbra-plugin.toml"), "{message}");

    let status: DaemonStatus = c.call(Call::Status).await.unwrap();
    assert_eq!(status.pid, std::process::id());
    assert_eq!(status.open_runs, 0);

    let _ = stop.send(());
    task.await.unwrap().unwrap();
}

const THINK: &str = "---\nthymbra: 1\nid: think\n---\n# Think\n\n## Ponder\n\nThink it over.\n\n```step\nid: ponder\nexecutor: agent\n```\n";

/// What `thymbra mcp` forwards for an agent (ADR-012), with a person's
/// approval of the plan in between.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_over_ipc() {
    let w = World::new();
    std::fs::write(w.ws.root().join("procedures/think.md"), THINK).unwrap();
    let (stop, task) = w.daemon();
    let mut c = w.client().await;
    let started: Started = c
        .call(Call::StartRun {
            procedure: "think".into(),
            inputs: Default::default(),
        })
        .await
        .unwrap();
    let run = started.run_id.to_string();

    let steps: Vec<AgentStepInfo> = c.call(Call::ListAgentSteps).await.unwrap();
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].step, "ponder");
    let claim: ClaimInfo = c
        .call(Call::ClaimStep {
            run: run.clone(),
            step: "ponder".into(),
            agent: "claude-code".into(),
        })
        .await
        .unwrap();
    assert_eq!(claim.task.trim(), "Think it over.");
    assert_eq!(claim.heartbeat_seconds, 60);
    assert_eq!(claim.plan_approval, "per_run");
    assert!(claim.capabilities.plugins.is_empty());

    // A plan that asks for more than the step may: refused.
    let wide = serde_json::json!({"summary": "s", "calls": [{"plugin": "shell", "tool": "run", "command": "ls"}]});
    let e = c
        .call::<Value>(Call::SubmitPlan {
            run: run.clone(),
            step: "ponder".into(),
            lease: claim.lease.clone(),
            plan: wide,
        })
        .await
        .unwrap_err();
    assert!(e.to_string().contains("not in the capabilities"), "{e}");
    let answer: PlanInfo = c
        .call(Call::SubmitPlan {
            run: run.clone(),
            step: "ponder".into(),
            lease: claim.lease.clone(),
            plan: serde_json::json!({"summary": "Think, and call nothing"}),
        })
        .await
        .unwrap();
    assert!(!answer.approved);

    // `show` has the plan; a person approves it.
    let info: RunInfo = c.call(Call::GetRun { run: run.clone() }).await.unwrap();
    let step = &info.steps[0];
    assert_eq!(step.status, "waiting (needs_approval: plan)");
    assert_eq!(step.agent.as_deref(), Some("claude-code"));
    assert_eq!(
        step.plan.as_ref().unwrap()["summary"],
        "Think, and call nothing"
    );
    let () = c
        .call(Call::Approve {
            run: run.clone(),
            step: "ponder".into(),
        })
        .await
        .unwrap();

    let lease: LeaseInfo = c
        .call(Call::Heartbeat {
            run: run.clone(),
            step: "ponder".into(),
            lease: claim.lease.clone(),
        })
        .await
        .unwrap();
    // The fake clock stands still: the lease ends where it did.
    assert_eq!(lease.lease_until, claim.lease_until);
    let e = c
        .call::<Value>(Call::FailStep {
            run: run.clone(),
            step: "ponder".into(),
            lease: "someone-else".into(),
            message: "no".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(rpc_code(e), code::FAILED);
    let outputs = [("answer".to_string(), serde_json::json!(42))]
        .into_iter()
        .collect();
    let () = c
        .call(Call::CompleteStep {
            run: run.clone(),
            step: "ponder".into(),
            lease: claim.lease,
            outputs,
        })
        .await
        .unwrap();
    let info: RunInfo = c.call(Call::GetRun { run }).await.unwrap();
    assert_eq!(info.summary.status.as_deref(), Some("succeeded"));
    assert_eq!(info.steps[0].outputs["answer"], 42);
    assert!(info.steps[0].plan_approved);

    let _ = stop.send(());
    task.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn hello_comes_first() {
    let w = World::new();
    let (stop, task) = w.daemon();
    drop(w.client().await);

    let stream = Endpoint::for_client(&w.ws)
        .unwrap()
        .connect()
        .await
        .unwrap();
    let (r, mut wr) = tokio::io::split(stream);
    let mut lines = BufReader::new(r).lines();
    let mut ask = async |line: &str| -> Value {
        wr.write_all(format!("{line}\n").as_bytes()).await.unwrap();
        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap()
    };
    let a = ask("not json").await;
    assert_eq!(a["error"]["code"], code::PARSE_ERROR);
    let a = ask(r#"{"jsonrpc":"2.0","id":1,"method":"list_procedures"}"#).await;
    assert_eq!(a["error"]["code"], code::HANDSHAKE);
    assert_eq!(a["id"], 1);
    let a = ask(r#"{"jsonrpc":"2.0","id":2,"method":"no_such_method"}"#).await;
    assert_eq!(a["error"]["code"], code::INVALID_REQUEST);
    assert_eq!(a["id"], 2);

    let _ = stop.send(());
    task.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn another_version_can_only_stop_the_daemon() {
    let w = World::new();
    let (_stop, task) = w.daemon();
    drop(w.client().await);

    let mut old = Client::connect_as(&w.ws, 99, "0.0.0-old").await.unwrap();
    assert!(!old.compatible());
    let daemon: Hello = old.daemon.clone();
    assert_eq!(daemon.version, thymbra_faces::protocol::VERSION);
    let e = old.call::<Value>(Call::ListProcedures).await.unwrap_err();
    assert_eq!(rpc_code(e), code::HANDSHAKE);

    let () = old.call(Call::Shutdown).await.unwrap();
    task.await.unwrap().unwrap();
    // Everything the daemon made is gone and the lock is free.
    assert!(!w.ws.is_locked());
    assert_eq!(DaemonFile::read(&w.ws), None);
    #[cfg(unix)]
    assert!(!w.ws.state_dir().join("daemon.sock").exists());
    assert!(matches!(
        Client::connect(&w.ws).await,
        Err(ConnectError::NotRunning)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_daemon_is_refused() {
    let w = World::new();
    let (stop, task) = w.daemon();
    drop(w.client().await);
    let (_stop2, second) = w.daemon();
    let r = second.await.unwrap();
    assert!(
        matches!(
            r,
            Err(DaemonError::Engine(engine::Error::Lock(LockError::Held(_))))
        ),
        "{r:?}"
    );
    // The first one still answers.
    let mut c = w.client().await;
    let _: DaemonStatus = c.call(Call::Status).await.unwrap();
    let _ = stop.send(());
    task.await.unwrap().unwrap();
}

/// A daemon that was killed leaves its socket file; the next one replaces it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_socket_is_replaced() {
    let w = World::new();
    w.ws.create_state_dir().unwrap();
    let sock = w.ws.state_dir().join("daemon.sock");
    drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
    assert!(sock.exists());
    assert!(matches!(
        Client::connect(&w.ws).await,
        Err(ConnectError::NotRunning)
    ));

    let (stop, task) = w.daemon();
    let mut c = w.client().await;
    let _: DaemonStatus = c.call(Call::Status).await.unwrap();
    let _ = stop.send(());
    task.await.unwrap().unwrap();
}

/// A workspace path too long for a socket path still gets a daemon.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_workspace_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("d".repeat(60)).join("e".repeat(60));
    std::fs::create_dir_all(root.join("procedures")).unwrap();
    std::fs::write(root.join("thymbra.toml"), "").unwrap();
    let w = World::at(dir, &root);
    let (stop, task) = w.daemon();
    let mut c = w.client().await;
    let _: DaemonStatus = c.call(Call::Status).await.unwrap();
    let file = DaemonFile::read(&w.ws).unwrap();
    assert!(!Path::new(&file.endpoint).starts_with(&root));
    assert_eq!(
        file.started,
        "2026-12-14T09:00:00Z".parse::<Timestamp>().unwrap()
    );
    let _ = stop.send(());
    task.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn notifications() {
    let w = World::new();
    std::fs::write(
        w.ws.procedures_dir().join("broken.md"),
        "---\nthymbra: 1\nid: broken\nschedule: every 1h\n---\n# Broken\n",
    )
    .unwrap();
    let (stop, task) = w.daemon();
    let mut c = w.client().await;
    // Invalid from the start.
    w.shown("broken is invalid").await;

    // A human step waits: the default settings tell about it.
    let _: Started = c
        .call(Call::StartRun {
            procedure: "wait".into(),
            inputs: Default::default(),
        })
        .await
        .unwrap();
    w.shown("wait needs you").await;

    // Turned off: logged, not shown.
    std::fs::write(&w.settings, "os_notifications = false\n").unwrap();
    let before = w.shown.titles().len();
    let _: Started = c
        .call(Call::StartRun {
            procedure: "wait".into(),
            inputs: Default::default(),
        })
        .await
        .unwrap();
    std::fs::write(
        w.ws.procedures_dir().join("broken2.md"),
        "---\nthymbra: 1\n---\n",
    )
    .unwrap();
    let () = c.call(Call::Reload).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(w.shown.titles().len(), before, "{:?}", w.shown.titles());

    // On again: a file that becomes invalid is told.
    std::fs::remove_file(&w.settings).unwrap();
    std::fs::write(
        w.ws.procedures_dir().join("wait.md"),
        "---\nthymbra: 1\nid: wait\nschedule: every 1h\n---\n# Wait\n",
    )
    .unwrap();
    let () = c.call(Call::Reload).await.unwrap();
    w.shown("wait is invalid").await;

    let _ = stop.send(());
    task.await.unwrap().unwrap();
}

/// `get_notifications` and `test_notification` (`docs/spec/ui.md`,
/// *Notifications*): the settings as the daemon reads them, and a test that
/// follows `os_notifications`.
#[tokio::test(flavor = "multi_thread")]
async fn notification_settings_and_test_messages() {
    let server = http_server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ws");
    std::fs::create_dir_all(root.join("procedures")).unwrap();
    std::fs::write(
        root.join("thymbra.toml"),
        format!(
            "[notify.webhook]\nurl = \"{}\"\nevents = [\"waiting\"]\n",
            server.url("/hook")
        ),
    )
    .unwrap();
    let w = World::at(dir, &root);
    std::fs::write(
        &w.settings,
        "os_notifications = false\nnotify_on = [\"failed\"]\n",
    )
    .unwrap();
    let (stop, task) = w.daemon();
    let mut c = w.client().await;

    let got: NotificationSettings = c.call(Call::GetNotifications).await.unwrap();
    assert_eq!(
        got,
        NotificationSettings {
            os_notifications: false,
            notify_on: vec!["failed".into()],
            problem: None,
            webhook: Some(WebhookInfo {
                url_secret: None,
                secret: None,
                events: vec!["waiting".into()],
            }),
        }
    );

    // Off: the test is refused, as a real notification would not show.
    let test = |channel| Call::TestNotification { channel };
    let e = c
        .call::<Value>(test(TestChannel::Os))
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("OS notifications are off"), "{e}");
    assert!(w.shown.titles().is_empty());

    // `settings.toml` is read for each one, so turning them on applies at once.
    std::fs::write(&w.settings, "os_notifications = true\n").unwrap();
    c.call::<Value>(test(TestChannel::Os)).await.unwrap();
    assert_eq!(w.shown.titles(), ["Thymbra"]);

    // The webhook gets a message about no run.
    c.call::<Value>(test(TestChannel::Webhook)).await.unwrap();
    let got = server.wait_for(1).await;
    let body: Value = serde_json::from_str(&got[0].body).unwrap();
    assert_eq!(body["event"], "test");
    assert_eq!(body["title"], "Thymbra");
    assert!(body.get("run").is_none(), "{body}");

    // An invalid file: its problem, and the defaults meanwhile.
    std::fs::write(&w.settings, "os_notification = true\n").unwrap();
    let got: NotificationSettings = c.call(Call::GetNotifications).await.unwrap();
    assert!(got.os_notifications);
    assert_eq!(got.notify_on, ["waiting", "failed"]);
    assert!(got.problem.unwrap().contains("settings.toml"));
    let _ = stop.send(());
    task.await.unwrap().unwrap();
}

/// Without `[notify.webhook]` there is nothing to test.
#[tokio::test(flavor = "multi_thread")]
async fn a_webhook_test_needs_a_webhook() {
    let w = World::new();
    let (stop, task) = w.daemon();
    let mut c = w.client().await;
    let got: NotificationSettings = c.call(Call::GetNotifications).await.unwrap();
    assert_eq!(got.webhook, None);
    let e = c
        .call::<Value>(Call::TestNotification {
            channel: TestChannel::Webhook,
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("no [notify.webhook]"), "{e}");
    let _ = stop.send(());
    task.await.unwrap().unwrap();
}

/// The run changes in `[notify.webhook] events` are posted to the webhook.
#[tokio::test(flavor = "multi_thread")]
async fn the_webhook_hears_run_changes() {
    let server = http_server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ws");
    std::fs::create_dir_all(root.join("procedures")).unwrap();
    std::fs::write(
        root.join("thymbra.toml"),
        format!(
            "[notify.webhook]\nurl = \"{}\"\nevents = [\"waiting\"]\n",
            server.url("/hook")
        ),
    )
    .unwrap();
    std::fs::write(root.join("procedures/wait.md"), WAIT).unwrap();
    let w = World::at(dir, &root);
    let (stop, task) = w.daemon();
    let mut c = w.client().await;
    let started: Started = c
        .call(Call::StartRun {
            procedure: "wait".into(),
            inputs: Default::default(),
        })
        .await
        .unwrap();
    let got = server.wait_for(1).await;
    assert_eq!(
        (got[0].method.as_str(), got[0].path.as_str()),
        ("POST", "/hook")
    );
    let body: Value = serde_json::from_str(&got[0].body).unwrap();
    assert_eq!(body["event"], "waiting");
    assert_eq!(body["procedure"], "wait");
    assert_eq!(body["run"], started.run_id.to_string());
    assert_eq!(body["step"], "look");
    assert_eq!(body["title"], "wait needs you");
    let _ = stop.send(());
    task.await.unwrap().unwrap();
}

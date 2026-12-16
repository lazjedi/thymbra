//! The daemon (ADR-017): owns the [`Engine`] and answers IPC requests.
//!
//! One task runs the engine ([`Engine::serve`]); each connection has its own
//! task, which reads one request per line and sends the engine a job for it.
//! Read-only requests are answered from the files, without the engine, the
//! same way a CLI does without a daemon. Engine events become OS
//! notifications ([`crate::notify`]), and the run changes the workspace's
//! webhook asks for are posted to it, one after another.

use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use interprocess::local_socket::tokio::{Listener, Stream};
use interprocess::local_socket::traits::tokio::Listener as _;
use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use thymbra_core::approvals::ApprovalStore;
use thymbra_core::clock::Clock;
use thymbra_core::engine::{self, Engine, EngineEvent, Job};
use thymbra_core::mask::Masker;
use thymbra_core::plugins::webhook;
use thymbra_core::run::Command;
use thymbra_core::runlog::Actor;
use thymbra_core::secrets::SecretStore;
use thymbra_core::views::FindError;
use thymbra_core::workspace::{NotifyEvent, Webhook, Workspace};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::endpoint::{DaemonFile, Endpoint};
use crate::notify::{Decision, Notifications, Notifier, WebhookNote, for_webhook};
use crate::protocol::{
    Call, DaemonStatus, Hello, PROTOCOL, Request, Response, Started, TrustedPlugin, VERSION, code,
};
use crate::read;

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    /// Another core holds the workspace lock, or the workspace cannot be read.
    #[error(transparent)]
    Engine(#[from] engine::Error),
    #[error("cannot listen at {endpoint}: {source}")]
    Listen {
        endpoint: String,
        #[source]
        source: io::Error,
    },
    #[error("cannot write {path}: {source}")]
    DaemonFile {
        path: std::path::PathBuf,
        #[source]
        source: io::Error,
    },
}

/// What the daemon uses besides the workspace.
pub struct Services {
    pub clock: Arc<dyn Clock>,
    pub approvals: ApprovalStore,
    /// The user's `settings.toml`; `None`: the defaults.
    pub settings: Option<PathBuf>,
    pub notifier: Arc<dyn Notifier>,
}

impl std::fmt::Debug for Services {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Services")
            .field("approvals", &self.approvals)
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

/// What every connection task needs.
struct Shared {
    ws: Workspace,
    approvals: ApprovalStore,
    clock: Arc<dyn Clock>,
    jobs: mpsc::Sender<Job>,
    shutdown: Notify,
    started: Timestamp,
}

/// Runs the daemon of `ws` until `stop` completes or a client sends
/// `shutdown`. Takes the workspace lock first: a second daemon of the same
/// workspace fails with [`engine::Error::Lock`].
pub async fn run(
    ws: Workspace,
    services: Services,
    stop: impl Future<Output = ()>,
) -> Result<(), DaemonError> {
    let Services {
        clock,
        approvals,
        settings,
        notifier,
    } = services;
    let mut engine = Engine::open(ws.clone(), clock.clone(), approvals.clone())?;
    for p in engine.problems() {
        log(&format!("problem: {p}"));
    }
    // The webhook's sender, if `thymbra.toml` has one.
    let (webhook, poster) = match ws.config.notify.webhook.clone() {
        Some(hook) => {
            let (tx, rx) = mpsc::unbounded_channel();
            let events = hook.events.clone();
            let poster = tokio::spawn(post_to_webhook(rx, hook, approvals.secrets()));
            (Some(WebhookQueue { events, tx }), Some(poster))
        }
        None => (None, None),
    };
    // What happened while the engine opened: interrupted steps, invalid
    // files, runs for missed occurrences.
    let mut notifications = Notifications::new(settings);
    let mut tellers = Tellers {
        notifications: &mut notifications,
        notifier: &notifier,
        webhook: webhook.as_ref(),
    };
    for event in engine.take_early_events() {
        handle(&event, &mut tellers);
    }
    let endpoint = Endpoint::for_daemon(&ws).map_err(|source| DaemonError::Listen {
        endpoint: ws.state_dir().display().to_string(),
        source,
    })?;
    let listener = endpoint.listen().map_err(|source| DaemonError::Listen {
        endpoint: endpoint.as_str().into(),
        source,
    })?;
    let started = clock.now();
    let file = DaemonFile {
        pid: std::process::id(),
        version: VERSION.into(),
        endpoint: endpoint.as_str().into(),
        started,
    };
    file.write(&ws).map_err(|source| DaemonError::DaemonFile {
        path: DaemonFile::path(&ws),
        source,
    })?;
    log(&format!(
        "Thymbra {VERSION} daemon for {} listening at {} (pid {})",
        ws.root().display(),
        endpoint.as_str(),
        file.pid
    ));

    let events = engine.subscribe();
    let (jobs, jobs_rx) = mpsc::channel(64);
    let shared = Arc::new(Shared {
        ws: ws.clone(),
        approvals,
        clock,
        jobs,
        shutdown: Notify::new(),
        started,
    });
    let accept = tokio::spawn(accept_loop(listener, shared.clone()));
    let logger = tokio::spawn(watch_events(events, notifications, notifier, webhook));

    let mut serve = Box::pin(engine.serve(jobs_rx));
    tokio::select! {
        _ = &mut serve => {}
        _ = shared.shutdown.notified() => log("stopping: asked over IPC"),
        _ = stop => log("stopping"),
    }
    // Stop listening (the socket file goes with the listener) and remove
    // `daemon.json` while the lock is still held, so a daemon starting next
    // cannot have its files removed by this one.
    accept.abort();
    let _ = accept.await;
    logger.abort();
    if let Some(p) = poster {
        p.abort();
    }
    DaemonFile::remove(&ws);
    // Dropping the engine releases the lock and kills running steps; on the
    // next start they follow the interrupted-step rule (ADR-002).
    drop(serve);
    Ok(())
}

async fn accept_loop(listener: Listener, shared: Arc<Shared>) {
    loop {
        match listener.accept().await {
            Ok(conn) => {
                tokio::spawn(serve_connection(conn, shared.clone()));
            }
            Err(e) => {
                log(&format!("accept failed: {e}"));
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

/// Prints problems and notices to the daemon's output (`.thymbra/daemon.log`
/// when started in the background) and shows notifications.
async fn watch_events(
    mut events: tokio::sync::broadcast::Receiver<EngineEvent>,
    mut notifications: Notifications,
    notifier: Arc<dyn Notifier>,
    webhook: Option<WebhookQueue>,
) {
    use tokio::sync::broadcast::error::RecvError;
    let mut tellers = Tellers {
        notifications: &mut notifications,
        notifier: &notifier,
        webhook: webhook.as_ref(),
    };
    loop {
        let event = match events.recv().await {
            Ok(e) => e,
            Err(RecvError::Lagged(n)) => {
                log(&format!("missed {n} events"));
                continue;
            }
            Err(RecvError::Closed) => return,
        };
        handle(&event, &mut tellers);
    }
}

/// Run changes waiting to be posted to the webhook, and which kinds it wants.
struct WebhookQueue {
    events: Vec<NotifyEvent>,
    tx: mpsc::UnboundedSender<WebhookNote>,
}

/// Everything that hears about engine events.
struct Tellers<'a> {
    notifications: &'a mut Notifications,
    notifier: &'a Arc<dyn Notifier>,
    webhook: Option<&'a WebhookQueue>,
}

fn handle(event: &EngineEvent, tellers: &mut Tellers<'_>) {
    match event {
        EngineEvent::Problem(p) => log(&format!("problem: {p}")),
        EngineEvent::Notice {
            run_id,
            procedure_id,
            notice,
        } => log(&format!("{procedure_id} {run_id}: {notice:?}")),
        EngineEvent::Invalid { error, .. } => log(&format!("invalid: {error}")),
        // Progress is for the live view (step 7), not for the log.
        EngineEvent::Appended { .. } | EngineEvent::Progress { .. } => {}
    }
    tell(tellers.notifications, tellers.notifier, event);
    if let Some(q) = tellers.webhook
        && let Some(note) = for_webhook(event, &q.events)
    {
        let _ = q.tx.send(note);
    }
}

/// Posts each note to the webhook, in order. Its secrets are read for each
/// one, so a changed secret applies at once; a failure is logged, masked.
async fn post_to_webhook(
    mut notes: mpsc::UnboundedReceiver<WebhookNote>,
    hook: Webhook,
    secrets: SecretStore,
) {
    while let Some(note) = notes.recv().await {
        let (h, s) = (hook.clone(), secrets.clone());
        // The keychain may be slow: not on the runtime's threads.
        let resolved = tokio::task::spawn_blocking(move || webhook::Target::resolve(&h, &s))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        let target = match resolved {
            Ok(t) => t,
            Err(e) => {
                log(&format!("cannot send to the webhook: {e}"));
                continue;
            }
        };
        let n = &note.notification;
        let message = webhook::Message {
            event: note.kind.as_str(),
            title: &n.title,
            message: &n.body,
            procedure: &note.procedure,
            run: note.run,
            step: note.step.as_deref(),
        };
        match webhook::post(&target, &message, webhook::TIMEOUT).await {
            Ok(()) => log(&format!("webhook: {}: {}", n.title, n.body)),
            Err(e) => {
                let masked = Masker::new(target.secrets()).mask_str(&e);
                log(&format!("cannot send to the webhook: {masked}"));
            }
        }
    }
}

/// Shows the notification for `event`, if it gives one, on a thread of its
/// own; logs it either way.
fn tell(notifications: &mut Notifications, notifier: &Arc<dyn Notifier>, event: &EngineEvent) {
    let decision = notifications.decide(event);
    if let Some(p) = notifications.take_problem() {
        log(&format!("problem: {p}; using the default settings"));
    }
    match decision {
        None => {}
        Some(Decision::Off(n)) => log(&format!("notify (off): {}: {}", n.title, n.body)),
        Some(Decision::Show(n)) => {
            log(&format!("notify: {}: {}", n.title, n.body));
            let notifier = notifier.clone();
            std::thread::spawn(move || {
                if let Err(e) = notifier.show(&n) {
                    log(&format!("cannot show the notification: {e}"));
                }
            });
        }
    }
}

fn log(message: &str) {
    eprintln!("{} {message}", Timestamp::now());
}

/// Where a connection is in the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Greeting {
    None,
    /// `hello` with another version: only `shutdown` is accepted.
    Mismatch,
    Ok,
}

async fn serve_connection(conn: Stream, shared: Arc<Shared>) {
    #[cfg(unix)]
    if !same_user(&conn) {
        return;
    }
    let (r, mut w) = tokio::io::split(conn);
    let mut lines = BufReader::new(r).lines();
    let mut greeting = Greeting::None;
    while let Ok(Some(line)) = lines.next_line().await {
        let (resp, stop) = answer(&line, &mut greeting, &shared).await;
        let mut text = match serde_json::to_string(&resp) {
            Ok(t) => t,
            Err(e) => {
                let r = Response::err(resp.id, code::FAILED, e.to_string());
                serde_json::to_string(&r).expect("plain data")
            }
        };
        text.push('\n');
        if w.write_all(text.as_bytes()).await.is_err() || w.flush().await.is_err() {
            return;
        }
        if stop {
            shared.shutdown.notify_one();
            return;
        }
    }
}

/// Only the daemon's own user may talk to it (ADR-017); the `0700` folder
/// already keeps others out.
#[cfg(unix)]
fn same_user(conn: &Stream) -> bool {
    use interprocess::local_socket::traits::StreamCommon as _;
    let me = rustix::process::geteuid().as_raw();
    conn.peer_creds()
        .ok()
        .and_then(|c| c.euid())
        .is_some_and(|uid| uid == me)
}

/// The answer to one request line, and whether the daemon should stop.
async fn answer(line: &str, greeting: &mut Greeting, shared: &Shared) -> (Response, bool) {
    let value: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return (Response::err(None, code::PARSE_ERROR, e.to_string()), false),
    };
    let id = value.get("id").and_then(Value::as_u64);
    let req: Request = match serde_json::from_value(value) {
        Ok(r) => r,
        Err(e) => {
            return (
                Response::err(id, code::INVALID_REQUEST, e.to_string()),
                false,
            );
        }
    };
    let id = req.id;
    match (req.call, *greeting) {
        (Call::Hello { protocol, version }, _) => {
            let hello = Hello {
                protocol: PROTOCOL,
                version: VERSION.into(),
                pid: std::process::id(),
            };
            *greeting = if protocol == PROTOCOL && version == VERSION {
                Greeting::Ok
            } else {
                Greeting::Mismatch
            };
            (Response::ok(id, to_value(&hello)), false)
        }
        (_, Greeting::None) => (
            Response::err(Some(id), code::HANDSHAKE, "send `hello` first"),
            false,
        ),
        (Call::Shutdown, _) => (Response::ok(id, Value::Null), true),
        (_, Greeting::Mismatch) => (
            Response::err(
                Some(id),
                code::HANDSHAKE,
                format!("the daemon runs Thymbra {VERSION}; restart it to use this version"),
            ),
            false,
        ),
        (call, Greeting::Ok) => {
            let result = if call.is_read_only() {
                read_only(call, shared).await
            } else {
                on_engine(call, shared).await
            };
            let resp = match result {
                Ok(v) => Response::ok(id, v),
                Err(message) => Response::err(Some(id), code::FAILED, message),
            };
            (resp, false)
        }
    }
}

/// `list`, `runs` and `show`: read from the files on a blocking thread.
async fn read_only(call: Call, shared: &Shared) -> Result<Value, String> {
    let ws = shared.ws.clone();
    let approvals = shared.approvals.clone();
    let now = shared.clock.now();
    let task = tokio::task::spawn_blocking(move || match call {
        Call::ListProcedures => read::procedures(&ws, &approvals, now)
            .map(|v| to_value(&v))
            .map_err(|e| e.to_string()),
        Call::ListRuns { procedure, status } => {
            let status = match status.as_deref().map(|s| (s, read::parse_status(s))) {
                None => None,
                Some((_, Some(st))) => Some(st),
                Some((s, None)) => return Err(format!("unknown run status `{s}`")),
            };
            Ok(to_value(&read::runs(&ws, procedure.as_deref(), status)))
        }
        Call::GetRun { run } => read::run(&ws, &run)
            .map(|v| to_value(&v))
            .map_err(|e: FindError| e.to_string()),
        other => Err(format!("`{other:?}` is not a read-only request")),
    });
    task.await.map_err(|e| e.to_string())?
}

/// Requests that change something: carried out by the engine, one at a time.
async fn on_engine(call: Call, shared: &Shared) -> Result<Value, String> {
    let (tx, rx) = oneshot::channel();
    let started = shared.started;
    let workspace = shared.ws.root().to_path_buf();
    let job: Job = Box::new(move |engine: &mut Engine| {
        let _ = tx.send(apply(engine, call, started, workspace));
    });
    shared
        .jobs
        .send(job)
        .await
        .map_err(|_| "the daemon is stopping".to_string())?;
    rx.await.map_err(|_| "the daemon is stopping".to_string())?
}

fn apply(
    engine: &mut Engine,
    call: Call,
    started: Timestamp,
    workspace: std::path::PathBuf,
) -> Result<Value, String> {
    let by = Actor::Cli;
    let done = |r: engine::Result<()>| r.map(|()| Value::Null).map_err(|e| e.to_string());
    match call {
        Call::Status => Ok(to_value(&DaemonStatus {
            pid: std::process::id(),
            version: VERSION.into(),
            workspace,
            started,
            open_runs: engine.open_runs().count(),
            problems: engine.problems().to_vec(),
        })),
        Call::StartRun { procedure, inputs } => {
            let run_id = engine
                .start_run(&procedure, &inputs)
                .map_err(|e| e.to_string())?;
            let awaiting_procedure_approval = engine
                .open_runs()
                .find(|(id, _)| *id == run_id)
                .and_then(|(_, m)| m)
                .is_some_and(|m| m.state().awaiting_procedure_approval);
            Ok(to_value(&Started {
                run_id,
                awaiting_procedure_approval,
            }))
        }
        Call::Complete { run, step, choice } => {
            done(engine.command(&run, Command::Complete { step, choice, by }))
        }
        Call::Approve { run, step } => done(engine.command(&run, Command::Approve { step, by })),
        Call::Reject { run, step } => done(engine.command(&run, Command::Reject { step, by })),
        Call::Resolve {
            run,
            step,
            resolution,
        } => done(engine.command(
            &run,
            Command::Resolve {
                step,
                resolution,
                by,
            },
        )),
        Call::Cancel { run } => done(engine.command(&run, Command::Cancel { by })),
        Call::ApproveProcedure { id } => done(engine.approve_procedure(&id, by)),
        Call::TrustPlugin { id } => engine
            .trust_plugin(&id, by)
            .map(|t| {
                to_value(&TrustedPlugin {
                    version: t.version,
                    hash: t.hash,
                })
            })
            .map_err(|e| e.to_string()),
        Call::Reload => done(engine.reload()),
        other => Err(format!("`{other:?}` is not handled by the engine")),
    }
}

fn to_value(v: &impl Serialize) -> Value {
    serde_json::to_value(v).expect("plain data")
}

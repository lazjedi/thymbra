//! The daemon (ADR-017): owns the [`Engine`] and answers IPC requests, and
//! the UI's over local HTTP ([`crate::http`]).
//!
//! One task runs the engine ([`Engine::serve`]); each connection has its own
//! task, which reads one request per line and sends the engine a job for it.
//! Read-only requests are answered from the files, without the engine, the
//! same way a CLI does without a daemon. Both faces go through [`call`], so
//! they apply the same rules. Engine events become OS notifications
//! ([`crate::notify`]), and the run changes the workspace's webhook asks for
//! are posted to it, one after another.

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use interprocess::local_socket::tokio::{Listener, Stream};
use interprocess::local_socket::traits::tokio::Listener as _;
use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use thymbra_core::approvals::ApprovalStore;
use thymbra_core::clock::Clock;
use thymbra_core::engine::{self, Engine, EngineEvent, Job, Subscriptions};
use thymbra_core::index::RunIndex;
use thymbra_core::mask::Masker;
use thymbra_core::plugins::webhook;
use thymbra_core::procedure::PlanApproval;
use thymbra_core::run::{self, Command};
use thymbra_core::runlog::Actor;
use thymbra_core::secrets::SecretStore;
use thymbra_core::settings::UserSettings;
use thymbra_core::views::FindError;
use thymbra_core::workspace::{NotifyEvent, Webhook, Workspace};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinSet;

use crate::endpoint::{DaemonFile, Endpoint};
use crate::http;
use crate::notify::{Decision, Notification, Notifications, Notifier, WebhookNote, for_webhook};
use crate::protocol::{
    AgentStepInfo, Call, CapabilitiesInfo, ClaimInfo, DaemonStatus, Hello, LeaseInfo, PROTOCOL,
    PlanInfo, PluginTool, PluginTools, Reindexed, Request, Response, Revoked, Started, TestChannel,
    ToolResult, TrustedPlugin, VERSION, code,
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
    /// The local HTTP token's file (`http-token` in the user config folder);
    /// `None`: no local HTTP.
    pub http_token: Option<PathBuf>,
}

impl std::fmt::Debug for Services {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Services")
            .field("approvals", &self.approvals)
            .field("settings", &self.settings)
            .field("http_token", &self.http_token)
            .finish_non_exhaustive()
    }
}

/// What every connection task needs, IPC or HTTP.
pub(crate) struct Shared {
    pub(crate) ws: Workspace,
    pub(crate) approvals: ApprovalStore,
    clock: Arc<dyn Clock>,
    jobs: mpsc::Sender<Job>,
    shutdown: Notify,
    started: Timestamp,
    /// Where local HTTP listens, e.g. `127.0.0.1:49152`.
    http: Option<String>,
    /// The user's `settings.toml`, for `get_notifications`; `None`: the
    /// defaults.
    settings: Option<PathBuf>,
    /// Shows `test_notification`'s OS notification.
    notifier: Arc<dyn Notifier>,
    /// For the live view's subscribers.
    pub(crate) subscriptions: Subscriptions,
}

/// Why a request failed; local HTTP answers with a status for each kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailureKind {
    /// No such run or procedure.
    NotFound,
    /// The request itself is wrong: an unknown input, an ambiguous run id, …
    BadRequest,
    /// It does not fit the run's state now: a step that does not wait, a
    /// run that has ended, …
    Conflict,
    /// Something went wrong in the daemon: a file that cannot be written, …
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) kind: FailureKind,
    pub(crate) message: String,
}

impl Failure {
    pub(crate) fn new(kind: FailureKind, message: impl Into<String>) -> Failure {
        Failure {
            kind,
            message: message.into(),
        }
    }
}

impl From<engine::Error> for Failure {
    fn from(e: engine::Error) -> Failure {
        use engine::Error as E;
        let kind = match &e {
            E::Find(FindError::NotFound(_))
            | E::UnknownProcedure(_)
            | E::NoApproval(_)
            | E::NoStoredPlan { .. } => FailureKind::NotFound,
            E::Find(FindError::Ambiguous(_))
            | E::Input(_)
            | E::Run(run::EngineError::BadPlan(_))
            | E::CallRefused(_) => FailureKind::BadRequest,
            E::Run(run::EngineError::NotAllowed(_) | run::EngineError::Stale { .. })
            | E::Ended(_)
            | E::NotStarted(_) => FailureKind::Conflict,
            _ => FailureKind::Internal,
        };
        Failure::new(kind, e.to_string())
    }
}

impl From<FindError> for Failure {
    fn from(e: FindError) -> Failure {
        let kind = match e {
            FindError::NotFound(_) => FailureKind::NotFound,
            FindError::Ambiguous(_) => FailureKind::BadRequest,
        };
        Failure::new(kind, e.to_string())
    }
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
        http_token,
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
    let mut notifications = Notifications::new(settings.clone());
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
    // Local HTTP for the UI. Without it the daemon still runs the schedules
    // and answers IPC, so a problem here is logged, not fatal.
    let http_listener = match &http_token {
        None => None,
        Some(token) => match http::listen(token).await {
            Ok(l) => Some(l),
            Err(e) => {
                log(&format!("problem: no local HTTP: {e}"));
                None
            }
        },
    };
    let http_addr = http_listener.as_ref().map(|l| l.addr().to_string());
    let started = clock.now();
    let file = DaemonFile {
        pid: std::process::id(),
        version: VERSION.into(),
        endpoint: endpoint.as_str().into(),
        http: http_addr.clone(),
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
    if let Some(addr) = &http_addr {
        log(&format!("local HTTP for the UI at http://{addr}"));
    }

    let events = engine.subscribe();
    let (jobs, jobs_rx) = mpsc::channel(64);
    let shared = Arc::new(Shared {
        ws: ws.clone(),
        approvals,
        clock,
        jobs,
        shutdown: Notify::new(),
        started,
        http: http_addr,
        settings,
        notifier: notifier.clone(),
        subscriptions: engine.subscriptions(),
    });
    let accept = tokio::spawn(accept_loop(listener, shared.clone()));
    let http_server = match (http_listener, http_token) {
        (Some(l), Some(token)) => Some(tokio::spawn(http::serve(l, token, shared.clone()))),
        _ => None,
    };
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
    if let Some(h) = http_server {
        h.abort();
        let _ = h.await;
    }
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
    // The open connections end with this task, when the daemon stops: a
    // stopped daemon answers nothing, and its clients see the connection
    // close.
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(conn) => {
                    connections.spawn(serve_connection(conn, shared.clone()));
                }
                Err(e) => {
                    log(&format!("accept failed: {e}"));
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            },
            // Forget the connections that ended.
            Some(_) = connections.join_next() => {}
        }
    }
}

/// Writes problems and notices to the daemon log (`logfile`) and shows
/// notifications.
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
        EngineEvent::RunsChanged { note } => log(note),
        // These are for the live view (step 7), not for the log.
        EngineEvent::Appended { .. }
        | EngineEvent::Progress { .. }
        | EngineEvent::ProceduresChanged => {}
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
            procedure: Some(&note.procedure),
            run: Some(note.run),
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

/// One line in the daemon log, with the time now (`logfile::write`).
pub(crate) fn log(message: &str) {
    crate::logfile::write(message);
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
        (c, Greeting::Ok) => {
            let resp = match call(shared, c, Actor::Cli).await {
                Ok(v) => Response::ok(id, v),
                Err(f) => Response::err(Some(id), code::FAILED, f.message),
            };
            (resp, false)
        }
    }
}

/// Carries out `call` for a client of either face: read-only calls from the
/// files, the others by the engine, one at a time. `by` goes into the log
/// with a decision (`approved`, `human_input`, …).
pub(crate) async fn call(shared: &Shared, call: Call, by: Actor) -> Result<Value, Failure> {
    if call.is_read_only() {
        read_only(call, shared).await
    } else {
        on_engine(call, by, shared).await
    }
}

/// `list`, `runs` and `show`: read from the files on a blocking thread.
async fn read_only(call: Call, shared: &Shared) -> Result<Value, Failure> {
    use FailureKind::Internal;
    let ws = shared.ws.clone();
    let approvals = shared.approvals.clone();
    let settings = shared.settings.clone();
    let now = shared.clock.now();
    let task = tokio::task::spawn_blocking(move || {
        // The engine keeps the index up to date; each request reads it.
        let index = read::daemon_index(&ws);
        read_only_on(call, &ws, &index, &approvals, settings.as_deref(), now)
    });
    task.await
        .map_err(|e| Failure::new(Internal, e.to_string()))?
}

/// The answer to a read-only `call`, on a blocking thread.
fn read_only_on(
    call: Call,
    ws: &Workspace,
    index: &RunIndex,
    approvals: &ApprovalStore,
    settings: Option<&Path>,
    now: Timestamp,
) -> Result<Value, Failure> {
    use FailureKind::{BadRequest, Internal};
    match call {
        Call::ListProcedures => read::procedures(ws, index, approvals, now)
            .map(|v| to_value(&v))
            .map_err(|e| Failure::new(Internal, e.to_string())),
        Call::GetProcedure { id } => match read::procedure(ws, index, approvals, now, &id) {
            Ok(p) => Ok(to_value(&p)),
            Err(e @ read::ProcedureError::NotFound(_)) => {
                Err(Failure::new(FailureKind::NotFound, e.to_string()))
            }
            Err(e) => Err(Failure::new(Internal, e.to_string())),
        },
        Call::ListRuns {
            procedure,
            status,
            since,
            before,
            limit,
        } => {
            let q = read::run_query(
                procedure,
                status.as_deref(),
                since,
                before.as_deref(),
                limit,
            )
            .map_err(|e| Failure::new(BadRequest, e))?;
            read::runs(index, &q)
                .map(|page| to_value(&page))
                .map_err(|e| Failure::new(Internal, e))
        }
        Call::GetRun { run } => read::run(index, &run)
            .map(|v| to_value(&v))
            .map_err(Failure::from),
        Call::ListPlugins => read::plugins(ws, index, approvals)
            .map(|v| to_value(&v))
            .map_err(|e| Failure::new(Internal, e.to_string())),
        Call::ListSecrets => read::secrets(ws, approvals)
            .map(|v| to_value(&v))
            .map_err(|e| Failure::new(Internal, e)),
        Call::GetNotifications => Ok(to_value(&read::notifications(ws, settings))),
        other => Err(Failure::new(
            Internal,
            format!("`{other:?}` is not a read-only request"),
        )),
    }
}

/// Requests that change something: carried out by the engine, one at a time.
async fn on_engine(call: Call, by: Actor, shared: &Shared) -> Result<Value, Failure> {
    match call {
        Call::CallTool { .. } => return call_tool(call, shared).await,
        Call::ListPluginTools { .. } => return list_plugin_tools(call, shared).await,
        Call::TestNotification { channel } => return test_notification(channel, shared).await,
        _ => {}
    }
    let (tx, rx) = oneshot::channel();
    let status = StatusFacts {
        started: shared.started,
        workspace: shared.ws.root().to_path_buf(),
        http: shared.http.clone(),
    };
    let job: Job = Box::new(move |engine: &mut Engine| {
        let _ = tx.send(apply(engine, call, by, status));
    });
    shared.jobs.send(job).await.map_err(|_| stopping())?;
    rx.await.map_err(|_| stopping())?
}

/// `test_notification`: a message that says it is a test, sent at once and
/// outside the engine. The OS one follows `os_notifications`, so it shows
/// what the setting does; the webhook's error is masked like a run
/// change's.
async fn test_notification(channel: TestChannel, shared: &Shared) -> Result<Value, Failure> {
    use FailureKind::{Conflict, Internal};
    let name = shared.ws.root().file_name().map_or_else(
        || shared.ws.root().display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let n = Notification {
        title: "Thymbra".into(),
        body: format!("A test notification for the workspace {name}."),
    };
    let joined = |e: tokio::task::JoinError| Failure::new(Internal, e.to_string());
    match channel {
        TestChannel::Os => {
            let settings = shared.settings.clone();
            let notifier = shared.notifier.clone();
            let shown = n.clone();
            // The OS call may be slow: not on the runtime's threads.
            tokio::task::spawn_blocking(move || {
                // An invalid file gives the defaults, as for any notification.
                let on = settings
                    .map(|f| UserSettings::load(&f).map_or(true, |s| s.os_notifications))
                    .unwrap_or(true);
                if !on {
                    return Err(Failure::new(
                        Conflict,
                        "OS notifications are off; turn them on with `thymbra notifications on`",
                    ));
                }
                notifier.show(&shown).map_err(|e| {
                    Failure::new(Internal, format!("cannot show the notification: {e}"))
                })
            })
            .await
            .map_err(joined)??;
            log(&format!("notify: {}: {}", n.title, n.body));
        }
        TestChannel::Webhook => {
            let Some(hook) = shared.ws.config.notify.webhook.clone() else {
                return Err(Failure::new(
                    Conflict,
                    "thymbra.toml has no [notify.webhook]",
                ));
            };
            let secrets = shared.approvals.secrets();
            let target =
                tokio::task::spawn_blocking(move || webhook::Target::resolve(&hook, &secrets))
                    .await
                    .map_err(joined)?
                    .map_err(|e| {
                        Failure::new(Conflict, format!("cannot send to the webhook: {e}"))
                    })?;
            let message = webhook::Message {
                event: "test",
                title: &n.title,
                message: &n.body,
                procedure: None,
                run: None,
                step: None,
            };
            if let Err(e) = webhook::post(&target, &message, webhook::TIMEOUT).await {
                let masked = Masker::new(target.secrets()).mask_str(&e);
                log(&format!("cannot send to the webhook: {masked}"));
                return Err(Failure::new(
                    Internal,
                    format!("cannot send to the webhook: {masked}"),
                ));
            }
            log(&format!("webhook: {}: {}", n.title, n.body));
        }
    }
    Ok(Value::Null)
}

fn stopping() -> Failure {
    Failure::new(FailureKind::Internal, "the daemon is stopping")
}

/// `list_plugin_tools` (ADR-018): like `call_tool`, the answer may come
/// once an external plugin's server has started.
async fn list_plugin_tools(call: Call, shared: &Shared) -> Result<Value, Failure> {
    let Call::ListPluginTools {
        run,
        step,
        lease,
        plugin,
    } = call
    else {
        unreachable!("only `list_plugin_tools` comes here")
    };
    let (tx, rx) = oneshot::channel();
    let job: Job = Box::new(move |engine: &mut Engine| {
        let _ = tx.send(engine.list_plugin_tools(&run, &step, &lease, &plugin));
    });
    shared.jobs.send(job).await.map_err(|_| stopping())?;
    let answer = rx.await.map_err(|_| stopping())??;
    let tools = answer
        .await
        .map_err(|_| stopping())?
        .map_err(|why| Failure::new(FailureKind::Conflict, why))?;
    let tools = tools
        .into_iter()
        .map(|t| PluginTool {
            name: t.name,
            description: t.description,
            input_schema: t.input_schema,
            read_only: t.read_only,
        })
        .collect();
    Ok(to_value(&PluginTools { tools }))
}

/// `call_tool` (ADR-018): the engine checks the call and starts it; the
/// answer comes when the call ends. The engine goes on with other requests
/// meanwhile.
async fn call_tool(call: Call, shared: &Shared) -> Result<Value, Failure> {
    let Call::CallTool {
        run,
        step,
        lease,
        plugin,
        tool,
        args,
    } = call
    else {
        unreachable!("only `call_tool` comes here")
    };
    let (tx, rx) = oneshot::channel();
    let job: Job = Box::new(move |engine: &mut Engine| {
        let _ = tx.send(engine.call_tool(&run, &step, &lease, &plugin, &tool, args));
    });
    shared.jobs.send(job).await.map_err(|_| stopping())?;
    let answer = rx.await.map_err(|_| stopping())??;
    let a = answer.await.map_err(|_| stopping())?;
    Ok(to_value(&ToolResult {
        status: if a.ok { "ok" } else { "error" }.into(),
        outputs: a.outputs,
        message: a.message,
        output_file: a.output_file,
    }))
}

/// What `status` tells besides the engine's own state.
struct StatusFacts {
    started: Timestamp,
    workspace: PathBuf,
    http: Option<String>,
}

fn apply(engine: &mut Engine, call: Call, by: Actor, facts: StatusFacts) -> Result<Value, Failure> {
    let done = |r: engine::Result<()>| r.map(|()| Value::Null).map_err(Failure::from);
    match call {
        Call::Status => Ok(to_value(&DaemonStatus {
            pid: std::process::id(),
            version: VERSION.into(),
            workspace: facts.workspace,
            started: facts.started,
            http: facts.http,
            open_runs: engine.open_runs().count(),
            retention_days: engine.workspace().config.runs.retention_days,
            problems: engine.problems().to_vec(),
        })),
        Call::StartRun { procedure, inputs } => {
            let run_id = engine.start_run(&procedure, &inputs)?;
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
        Call::RevokeApproval { procedure, plan } => match plan {
            Some(step) => engine
                .forget_plan(&procedure, &step)
                .map(|()| to_value(&Revoked { cancelled: vec![] }))
                .map_err(Failure::from),
            None => engine
                .revoke_approval(&procedure, by)
                .map(|cancelled| to_value(&Revoked { cancelled }))
                .map_err(Failure::from),
        },
        Call::TrustPlugin { id } => engine
            .trust_plugin(&id, by)
            .map(|t| {
                to_value(&TrustedPlugin {
                    version: t.version,
                    hash: t.hash,
                })
            })
            .map_err(Failure::from),
        Call::Reload => done(engine.reload()),
        Call::Reindex => engine
            .reindex()
            .map(|done| {
                to_value(&Reindexed {
                    runs: done.runs,
                    unreadable: done.unreadable,
                })
            })
            .map_err(|e| Failure::new(FailureKind::Internal, e.to_string())),
        Call::ListAgentSteps => {
            let steps: Vec<AgentStepInfo> = engine
                .agent_steps()
                .into_iter()
                .map(|s| AgentStepInfo {
                    run_id: s.run_id,
                    procedure_id: s.procedure_id,
                    step: s.step,
                    title: s.title,
                })
                .collect();
            Ok(to_value(&steps))
        }
        Call::ClaimStep { run, step, agent } => {
            let c = engine.claim_step(&run, &step, &agent)?;
            let caps = c.capabilities;
            Ok(to_value(&ClaimInfo {
                lease: c.lease,
                lease_until: c.lease_until,
                heartbeat_seconds: c.heartbeat.as_secs(),
                task: c.task,
                capabilities: CapabilitiesInfo {
                    read: caps.read,
                    write: caps.write,
                    hosts: caps.hosts,
                    plugins: caps.plugins,
                    secrets: caps.secrets,
                },
                plan_approval: match c.plan_approval {
                    PlanApproval::PerRun => "per_run".into(),
                    PlanApproval::Once => "once".into(),
                },
            }))
        }
        Call::Heartbeat { run, step, lease } => {
            let lease_until = engine.heartbeat(&run, &step, &lease)?;
            Ok(to_value(&LeaseInfo { lease_until }))
        }
        Call::SubmitPlan {
            run,
            step,
            lease,
            plan,
        } => {
            let approved = engine.submit_plan(&run, &step, &lease, plan)?;
            Ok(to_value(&PlanInfo { approved }))
        }
        Call::ReportProgress {
            run,
            step,
            lease,
            progress,
            message,
        } => done(engine.report_progress(&run, &step, &lease, progress, message)),
        Call::CompleteStep {
            run,
            step,
            lease,
            outputs,
        } => done(engine.complete_step(&run, &step, &lease, outputs)),
        Call::FailStep {
            run,
            step,
            lease,
            message,
        } => done(engine.fail_step(&run, &step, &lease, message)),
        other => Err(Failure::new(
            FailureKind::Internal,
            format!("`{other:?}` is not handled by the engine"),
        )),
    }
}

fn to_value(v: &impl Serialize) -> Value {
    serde_json::to_value(v).expect("plain data")
}

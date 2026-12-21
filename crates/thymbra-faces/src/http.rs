//! Local HTTP for the UI (ADR-004, ADR-010, ADR-017): the daemon's calls as
//! REST resources, and the run events as Server-Sent Events.
//!
//! The CLI and `thymbra mcp` use IPC; only the UI uses this. It listens on
//! `127.0.0.1`, at a port the OS picks when the daemon starts, written to
//! `.thymbra/daemon.json` as `http`. Every request must
//!
//! - say `Host: 127.0.0.1:<port>` or `Host: localhost:<port>`, so a web page
//!   that points a name of its own at 127.0.0.1 (DNS rebinding) is turned
//!   away;
//! - have no `Origin`, or the UI's ([`UI_ORIGINS`]), so other web pages are
//!   turned away;
//! - carry `Authorization: Bearer <token>`, the token in [`TOKEN_FILE`] in
//!   the user config folder. The file is read for each request, so a new
//!   token takes effect at once.
//!
//! A CORS preflight (`OPTIONS`) from the UI's origin is answered without the
//! token: browsers send none with it. Decisions that come with the UI's
//! origin are logged `by: ui`, the others `by: http`.

use std::convert::Infallible;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use indexmap::IndexMap;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use thymbra_core::engine::{EngineEvent, OutputLine};
use thymbra_core::runlog::{Actor, Resolution};
use thymbra_core::views::FindError;
use tokio::net::TcpListener;
use tokio::sync::broadcast::{Receiver, error::RecvError};

use crate::daemon::{self, Failure, FailureKind, Shared};
use crate::protocol::{Call, TestChannel};
use crate::read::{self, OutputError};

/// The token's file in the user config folder (`docs/spec/workspace.md`).
pub const TOKEN_FILE: &str = "http-token";

/// The UI's origins: Tauri's on macOS and Linux, and on Windows.
pub const UI_ORIGINS: [&str; 3] = [
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
];

/// A shorter token is no token: an empty file, or one being written.
const MIN_TOKEN_LEN: usize = 32;

/// Creates the token file if there is none: 32 random bytes as 64 hex
/// digits, readable by its owner only (`0600` on Unix; on Windows the user
/// config folder is the user's own). A file that is there is kept, so the
/// daemons of all workspaces and the UI share one token. Delete the file to
/// get a new token at the next daemon start.
pub fn ensure_token(path: &Path) -> io::Result<()> {
    use std::io::Write;
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(path) {
        Ok(mut file) => {
            file.write_all(format!("{token}\n").as_bytes())?;
            file.sync_all()
        }
        // Another daemon started at the same moment and wrote it.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

/// The token in the file's text, if it is one.
pub fn parse_token(text: &str) -> Option<&str> {
    let token = text.trim();
    (token.len() >= MIN_TOKEN_LEN).then_some(token)
}

/// A socket bound for local HTTP, not answering yet.
#[derive(Debug)]
pub struct Listening {
    listener: TcpListener,
    addr: SocketAddr,
}

impl Listening {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

/// Makes sure the token file exists, then binds `127.0.0.1` at a port the
/// OS picks: every workspace has its own daemon, so a fixed port would clash.
pub async fn listen(token: &Path) -> io::Result<Listening> {
    ensure_token(token)
        .map_err(|e| io::Error::new(e.kind(), format!("cannot create {}: {e}", token.display())))?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let addr = listener.local_addr()?;
    Ok(Listening { listener, addr })
}

/// What the handlers share.
struct Face {
    shared: Arc<Shared>,
    token: PathBuf,
    port: u16,
}

/// Answers requests until the task is aborted.
pub(crate) async fn serve(listening: Listening, token: PathBuf, shared: Arc<Shared>) {
    let face = Arc::new(Face {
        shared,
        token,
        port: listening.addr.port(),
    });
    if let Err(e) = axum::serve(listening.listener, router(face)).await {
        daemon::log(&format!("problem: local HTTP stopped: {e}"));
    }
}

/// The resources (`docs/spec/interfaces.md`, *Local HTTP*), behind [`guard`].
fn router(face: Arc<Face>) -> Router {
    Router::new()
        .route("/status", get(status))
        .route("/procedures", get(procedures))
        .route("/procedures/{id}", get(get_procedure))
        .route("/procedures/{id}/approve", post(approve_procedure))
        .route("/runs", get(runs).post(start_run))
        .route("/runs/{run}", get(get_run))
        .route("/runs/{run}/cancel", post(cancel))
        .route("/runs/{run}/steps/{step}/approve", post(approve))
        .route("/runs/{run}/steps/{step}/reject", post(reject))
        .route("/runs/{run}/steps/{step}/complete", post(complete))
        .route("/runs/{run}/steps/{step}/resolve", post(resolve))
        .route("/runs/{run}/steps/{step}/output", get(output))
        .route("/plugins", get(plugins))
        .route("/secrets", get(secrets))
        .route("/notifications", get(notifications))
        .route("/notifications/test", post(test_notification))
        .route("/events", get(events))
        .fallback(|| async { refuse(StatusCode::NOT_FOUND, "no such resource") })
        .layer(middleware::from_fn_with_state(face.clone(), guard))
        .with_state(face)
}

/// Who sent a request that passed [`guard`]: `ui` or `http`, for `by`.
#[derive(Debug, Clone, Copy)]
struct Caller(Actor);

/// Checks `Host`, `Origin` and the token before any resource sees the
/// request, and adds the CORS headers the UI needs to read the answer.
async fn guard(State(face): State<Arc<Face>>, mut req: Request, next: Next) -> Response {
    let headers = req.headers();
    if !host_is_ours(headers, face.port) {
        return refuse(
            StatusCode::FORBIDDEN,
            "the Host header must be 127.0.0.1:<port> or localhost:<port>",
        );
    }
    let Ok(origin) = ui_origin(headers) else {
        return refuse(
            StatusCode::FORBIDDEN,
            "requests from this origin are refused",
        );
    };
    if req.method() == Method::OPTIONS {
        return with_cors(StatusCode::NO_CONTENT.into_response(), origin, true);
    }
    let token = tokio::fs::read_to_string(&face.token).await.ok();
    let expected = token.as_deref().and_then(parse_token);
    if !bearer_matches(headers, expected) {
        let resp = refuse(
            StatusCode::UNAUTHORIZED,
            "send `Authorization: Bearer <token>`, the token in `http-token` in the user config folder",
        );
        return with_cors(resp, origin, false);
    }
    let by = if origin.is_some() {
        Actor::Ui
    } else {
        Actor::Http
    };
    req.extensions_mut().insert(Caller(by));
    with_cors(next.run(req).await, origin, false)
}

fn host_is_ours(headers: &HeaderMap, port: u16) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
}

/// `Ok(None)`: no `Origin` (not a browser); `Ok(Some(_))`: the UI's;
/// `Err(())`: any other.
fn ui_origin(headers: &HeaderMap) -> Result<Option<&'static str>, ()> {
    let Some(given) = headers.get(header::ORIGIN) else {
        return Ok(None);
    };
    UI_ORIGINS
        .into_iter()
        .find(|o| given.as_bytes() == o.as_bytes())
        .map(Some)
        .ok_or(())
}

fn bearer_matches(headers: &HeaderMap, expected: Option<&str>) -> bool {
    let Some(expected) = expected else {
        return false;
    };
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    given.is_some_and(|g| same(g.as_bytes(), expected.as_bytes()))
}

/// Compares in a time that does not depend on where the two differ, so the
/// token cannot be guessed byte by byte from the answer times.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Lets the UI's page read the answer; a preflight also says what it may send.
fn with_cors(mut resp: Response, origin: Option<&'static str>, preflight: bool) -> Response {
    let Some(origin) = origin else {
        return resp;
    };
    let h = resp.headers_mut();
    h.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static(origin),
    );
    h.insert(header::VARY, HeaderValue::from_static("Origin"));
    if preflight {
        h.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST"),
        );
        h.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("authorization, content-type"),
        );
        h.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("600"),
        );
    }
    resp
}

/// An error answer: `{"error": "<why>"}`.
fn refuse(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn failed(f: &Failure) -> Response {
    let status = match f.kind {
        FailureKind::NotFound => StatusCode::NOT_FOUND,
        FailureKind::BadRequest => StatusCode::BAD_REQUEST,
        FailureKind::Conflict => StatusCode::CONFLICT,
        FailureKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    };
    refuse(status, &f.message)
}

/// Carries out `call` like an IPC request. No result (an approval, a
/// cancel, …) is `204 No Content`; any other is JSON, the same as over IPC.
async fn answer(face: &Face, Caller(by): Caller, call: Call) -> Response {
    match daemon::call(&face.shared, call, by).await {
        Ok(Value::Null) => StatusCode::NO_CONTENT.into_response(),
        Ok(v) => Json(v).into_response(),
        Err(f) => failed(&f),
    }
}

/// A JSON request body; an empty one is `{}`.
fn body<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Response> {
    let bytes: &[u8] = if bytes.iter().all(u8::is_ascii_whitespace) {
        b"{}"
    } else {
        bytes
    };
    serde_json::from_slice(bytes).map_err(|e| {
        refuse(
            StatusCode::BAD_REQUEST,
            &format!("the body does not fit this resource: {e}"),
        )
    })
}

fn query<T>(q: Result<Query<T>, QueryRejection>) -> Result<T, Response> {
    q.map(|Query(q)| q)
        .map_err(|e| refuse(StatusCode::BAD_REQUEST, &e.body_text()))
}

type Face_ = State<Arc<Face>>;
type By = Extension<Caller>;

async fn status(State(f): Face_, Extension(c): By) -> Response {
    answer(&f, c, Call::Status).await
}

async fn procedures(State(f): Face_, Extension(c): By) -> Response {
    answer(&f, c, Call::ListProcedures).await
}

async fn get_procedure(
    State(f): Face_,
    Extension(c): By,
    UrlPath(id): UrlPath<String>,
) -> Response {
    answer(&f, c, Call::GetProcedure { id }).await
}

async fn approve_procedure(
    State(f): Face_,
    Extension(c): By,
    UrlPath(id): UrlPath<String>,
) -> Response {
    answer(&f, c, Call::ApproveProcedure { id }).await
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunsQuery {
    procedure: Option<String>,
    /// Comma-separated.
    status: Option<String>,
    since: Option<jiff::Timestamp>,
    before: Option<String>,
    limit: Option<usize>,
}

async fn runs(
    State(f): Face_,
    Extension(c): By,
    q: Result<Query<RunsQuery>, QueryRejection>,
) -> Response {
    match query(q) {
        Ok(q) => {
            let call = Call::ListRuns {
                procedure: q.procedure,
                status: q.status,
                since: q.since,
                before: q.before,
                limit: q.limit,
            };
            answer(&f, c, call).await
        }
        Err(r) => r,
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StartRun {
    procedure: String,
    #[serde(default)]
    inputs: IndexMap<String, String>,
}

async fn start_run(State(f): Face_, Extension(c): By, bytes: Bytes) -> Response {
    match body::<StartRun>(&bytes) {
        Ok(b) => {
            let call = Call::StartRun {
                procedure: b.procedure,
                inputs: b.inputs,
            };
            answer(&f, c, call).await
        }
        Err(r) => r,
    }
}

async fn get_run(State(f): Face_, Extension(c): By, UrlPath(run): UrlPath<String>) -> Response {
    answer(&f, c, Call::GetRun { run }).await
}

async fn cancel(State(f): Face_, Extension(c): By, UrlPath(run): UrlPath<String>) -> Response {
    answer(&f, c, Call::Cancel { run }).await
}

async fn approve(
    State(f): Face_,
    Extension(c): By,
    UrlPath((run, step)): UrlPath<(String, String)>,
) -> Response {
    answer(&f, c, Call::Approve { run, step }).await
}

async fn reject(
    State(f): Face_,
    Extension(c): By,
    UrlPath((run, step)): UrlPath<(String, String)>,
) -> Response {
    answer(&f, c, Call::Reject { run, step }).await
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Complete {
    choice: Option<String>,
}

async fn complete(
    State(f): Face_,
    Extension(c): By,
    UrlPath((run, step)): UrlPath<(String, String)>,
    bytes: Bytes,
) -> Response {
    match body::<Complete>(&bytes) {
        Ok(b) => {
            let call = Call::Complete {
                run,
                step,
                choice: b.choice,
            };
            answer(&f, c, call).await
        }
        Err(r) => r,
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Resolve {
    resolution: Resolution,
}

async fn resolve(
    State(f): Face_,
    Extension(c): By,
    UrlPath((run, step)): UrlPath<(String, String)>,
    bytes: Bytes,
) -> Response {
    match body::<Resolve>(&bytes) {
        Ok(b) => {
            let call = Call::Resolve {
                run,
                step,
                resolution: b.resolution,
            };
            answer(&f, c, call).await
        }
        Err(r) => r,
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputQuery {
    attempt: Option<u32>,
}

/// A step's output file as text, so a window opened late shows what the
/// live view missed (ADR-010).
async fn output(
    State(f): Face_,
    UrlPath((run, step)): UrlPath<(String, String)>,
    q: Result<Query<OutputQuery>, QueryRejection>,
) -> Response {
    let q = match query(q) {
        Ok(q) => q,
        Err(r) => return r,
    };
    let ws = f.shared.ws.clone();
    let read = tokio::task::spawn_blocking(move || {
        read::output(&read::daemon_index(&ws), &run, &step, q.attempt)
    });
    match read.await {
        Ok(Ok(text)) => {
            ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response()
        }
        Ok(Err(e)) => {
            let status = match &e {
                OutputError::Find(FindError::Ambiguous(_)) => StatusCode::BAD_REQUEST,
                OutputError::Read { .. } => StatusCode::INTERNAL_SERVER_ERROR,
                _ => StatusCode::NOT_FOUND,
            };
            refuse(status, &e.to_string())
        }
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// The workspace's plugins (`read::plugins`).
async fn plugins(State(f): Face_, Extension(c): By) -> Response {
    answer(&f, c, Call::ListPlugins).await
}

/// The secrets' names, where their values are, when they were set and who
/// uses them; those the workspace names without a value. Never a value
/// (ADR-008).
async fn secrets(State(f): Face_, Extension(c): By) -> Response {
    answer(&f, c, Call::ListSecrets).await
}

/// The user's notification settings and the workspace's webhook, without
/// its URL.
async fn notifications(State(f): Face_, Extension(c): By) -> Response {
    answer(&f, c, Call::GetNotifications).await
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TestNotification {
    channel: TestChannel,
}

/// `{"channel": "os" | "webhook"}`: sends a test message; `204` once it is
/// sent.
async fn test_notification(State(f): Face_, Extension(c): By, bytes: Bytes) -> Response {
    match body::<TestNotification>(&bytes) {
        Ok(b) => answer(&f, c, Call::TestNotification { channel: b.channel }).await,
        Err(r) => r,
    }
}

/// The live view (ADR-010): every event written to a run log
/// (`appended`), plugin progress (`progress`) and each line of step output
/// (`output`), as they happen. A client that falls behind gets `lagged` and
/// should read the runs again (`GET /runs/{run}`, `…/output`).
async fn events(State(f): Face_) -> Response {
    let subs = &f.shared.subscriptions;
    let (Some(events), Some(output)) = (subs.events(), subs.output()) else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "the daemon is stopping");
    };
    let stream = futures_util::stream::unfold((events, output), |(mut events, mut output)| async {
        let next = next_sse(&mut events, &mut output).await?;
        Some((Ok::<_, Infallible>(next), (events, output)))
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// The next event for the live view; `None` once the engine is gone.
async fn next_sse(
    events: &mut Receiver<EngineEvent>,
    output: &mut Receiver<OutputLine>,
) -> Option<SseEvent> {
    loop {
        tokio::select! {
            e = events.recv() => match e {
                Ok(e) => {
                    if let Some(sse) = engine_event(&e) {
                        return Some(sse);
                    }
                }
                Err(RecvError::Lagged(n)) => return Some(lagged("events", n)),
                Err(RecvError::Closed) => return None,
            },
            l = output.recv() => match l {
                Ok(l) => return Some(output_event(&l)),
                Err(RecvError::Lagged(n)) => return Some(lagged("output", n)),
                Err(RecvError::Closed) => return None,
            },
        }
    }
}

fn sse(name: &str, data: Value) -> SseEvent {
    // JSON escapes line breaks, so `data` is one line.
    SseEvent::default().event(name).data(data.to_string())
}

/// Run events, already masked as in the log, and `procedures` when the
/// procedure list may have changed; notices and problems are for the
/// daemon's own notifications and log.
fn engine_event(e: &EngineEvent) -> Option<SseEvent> {
    match e {
        EngineEvent::Appended {
            run_id,
            procedure_id,
            record,
        } => Some(sse(
            "appended",
            json!({
                "run_id": run_id,
                "procedure_id": procedure_id,
                "seq": record.seq,
                "at": record.at,
                "event": serde_json::to_value(&record.event).unwrap_or_default(),
            }),
        )),
        EngineEvent::Progress {
            run_id,
            procedure_id,
            step,
            ratio,
            message,
        } => Some(sse(
            "progress",
            json!({
                "run_id": run_id,
                "procedure_id": procedure_id,
                "step": step,
                "ratio": ratio,
                "message": message,
            }),
        )),
        // No data: the UI reads `GET /procedures` again.
        EngineEvent::ProceduresChanged => Some(sse("procedures", json!({}))),
        // No data either: the UI reads its run lists again.
        EngineEvent::RunsChanged { .. } => Some(sse("runs", json!({}))),
        EngineEvent::Notice { .. } | EngineEvent::Problem(_) | EngineEvent::Invalid { .. } => None,
    }
}

fn output_event(l: &OutputLine) -> SseEvent {
    sse(
        "output",
        json!({
            "run_id": l.run_id,
            "procedure_id": l.procedure_id,
            "step": l.step,
            "attempt": l.attempt,
            "line": l.line,
        }),
    )
}

fn lagged(stream: &str, missed: u64) -> SseEvent {
    sse("lagged", json!({ "stream": stream, "missed": missed }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn only_our_host() {
        assert!(host_is_ours(&headers(&[("host", "127.0.0.1:4000")]), 4000));
        assert!(host_is_ours(&headers(&[("host", "LocalHost:4000")]), 4000));
        assert!(!host_is_ours(&headers(&[("host", "127.0.0.1:4001")]), 4000));
        assert!(!host_is_ours(
            &headers(&[("host", "evil.example:4000")]),
            4000
        ));
        assert!(!host_is_ours(&headers(&[("host", "127.0.0.1")]), 4000));
        assert!(!host_is_ours(&headers(&[]), 4000));
    }

    #[test]
    fn only_the_ui_origin() {
        assert_eq!(ui_origin(&headers(&[])), Ok(None));
        assert_eq!(
            ui_origin(&headers(&[("origin", "tauri://localhost")])),
            Ok(Some("tauri://localhost"))
        );
        assert_eq!(
            ui_origin(&headers(&[("origin", "http://tauri.localhost")])),
            Ok(Some("http://tauri.localhost"))
        );
        assert!(ui_origin(&headers(&[("origin", "https://evil.example")])).is_err());
        assert!(ui_origin(&headers(&[("origin", "null")])).is_err());
    }

    #[test]
    fn the_token_must_match() {
        let t = "a".repeat(64);
        let ok = headers(&[("authorization", &format!("Bearer {t}"))]);
        assert!(bearer_matches(&ok, Some(&t)));
        assert!(!bearer_matches(&ok, None));
        let wrong = headers(&[("authorization", &format!("Bearer {}", "b".repeat(64)))]);
        assert!(!bearer_matches(&wrong, Some(&t)));
        let short = headers(&[("authorization", "Bearer aaa")]);
        assert!(!bearer_matches(&short, Some(&t)));
        let basic = headers(&[("authorization", &format!("Basic {t}"))]);
        assert!(!bearer_matches(&basic, Some(&t)));
        assert!(!bearer_matches(&headers(&[]), Some(&t)));
    }

    #[test]
    fn a_token_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config").join(TOKEN_FILE);
        ensure_token(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let token = parse_token(&text).unwrap().to_string();
        assert_eq!(token.len(), 64);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        // A file that is there is kept.
        ensure_token(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(parse_token(""), None);
        assert_eq!(parse_token("short\n"), None);
    }
}

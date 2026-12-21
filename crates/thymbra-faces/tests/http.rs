//! Local HTTP for the UI (ADR-004, ADR-010, ADR-017), against a real daemon
//! in this process: the Host, Origin and token checks, the resources, and
//! the live view over Server-Sent Events.
//!
//! Requests are written by hand over TCP, so a test can send any header,
//! also ones an HTTP client would not let it send.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use thymbra_core::approvals::ApprovalStore;
use thymbra_core::clock::FakeClock;
use thymbra_core::workspace::Workspace;
use thymbra_faces::daemon::{self, DaemonError};
use thymbra_faces::endpoint::DaemonFile;
use thymbra_faces::http::{TOKEN_FILE, parse_token};
use thymbra_faces::notify::{Notification, Notifier};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const WAIT: &str = "---\nthymbra: 1\nid: wait\n---\n# Wait\n\n## Look\n\n```step\nid: look\nexecutor: human\nchoice: [OK, Not OK]\n```\n";

/// Runs `cargo --version`, which every machine that runs these tests has.
fn version() -> String {
    let cargo = std::env::var("CARGO")
        .expect("run by cargo")
        .replace('\\', "/");
    format!(
        "---\nthymbra: 1\nid: version\ninputs:\n  who:\n    type: string\n  times:\n    type: number\n    default: 2\ncapabilities:\n  plugins: [shell]\n---\n# Version\n\n## Ask\n\n```step\nid: ask\nexecutor: plugin:shell\nrun: '\"{cargo}\" --version'\n```\n\n## Look\n\n```step\nid: look\nexecutor: human\n```\n\nLook for ${{{{ inputs.who }}}} at ${{{{ steps.ask.outputs.x }}}}, ${{{{ inputs.times }}}} times.\n"
    )
}

struct Quiet;

impl Notifier for Quiet {
    fn show(&self, _: &Notification) -> Result<(), String> {
        Ok(())
    }
}

struct World {
    dir: tempfile::TempDir,
    ws: Workspace,
    approvals: ApprovalStore,
}

impl World {
    fn new(procedures: &[(&str, String)]) -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        std::fs::create_dir_all(root.join("procedures")).unwrap();
        std::fs::write(root.join("thymbra.toml"), "").unwrap();
        for (name, src) in procedures {
            std::fs::write(root.join("procedures").join(name), src).unwrap();
        }
        World {
            ws: Workspace::open(&root).unwrap(),
            approvals: ApprovalStore::at(dir.path().join("approvals.toml"), &root),
            dir,
        }
    }

    fn token_file(&self) -> PathBuf {
        self.dir.path().join(TOKEN_FILE)
    }

    /// Starts a daemon and waits until local HTTP listens; send to the
    /// sender to stop it.
    async fn daemon(
        &self,
    ) -> (
        oneshot::Sender<()>,
        JoinHandle<Result<(), DaemonError>>,
        Http,
    ) {
        let (tx, rx) = oneshot::channel::<()>();
        let services = daemon::Services {
            clock: Arc::new(FakeClock::new("2026-12-16T09:00:00Z".parse().unwrap())),
            approvals: self.approvals.clone(),
            settings: None,
            notifier: Arc::new(Quiet),
            http_token: Some(self.token_file()),
        };
        let stop = async move {
            let _ = rx.await;
        };
        let task = tokio::spawn(daemon::run(self.ws.clone(), services, stop));
        for _ in 0..500 {
            if let Some(addr) = DaemonFile::read(&self.ws).and_then(|f| f.http) {
                let text = std::fs::read_to_string(self.token_file()).unwrap();
                let token = parse_token(&text).unwrap().to_string();
                return (tx, task, Http { addr, token });
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("local HTTP did not start");
    }
}

/// Where the daemon listens and its token.
struct Http {
    addr: String,
    token: String,
}

#[derive(Debug)]
struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.body))
    }

    fn error(&self) -> String {
        self.json()["error"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }
}

impl Http {
    fn host(&self) -> String {
        format!("Host: {}", self.addr)
    }

    fn bearer(&self) -> String {
        format!("Authorization: Bearer {}", self.token)
    }

    /// Sends a request with exactly `headers`, and reads the whole answer.
    async fn raw(&self, method: &str, path: &str, headers: &[&str], body: &str) -> Answer {
        let mut conn = TcpStream::connect(&self.addr).await.unwrap();
        let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
        for h in headers {
            req.push_str(h);
            req.push_str("\r\n");
        }
        if !body.is_empty() {
            req.push_str("Content-Type: application/json\r\n");
        }
        req.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
        conn.write_all(req.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        conn.read_to_end(&mut raw).await.unwrap();
        let text = String::from_utf8(raw).unwrap();
        let (head, rest) = text.split_once("\r\n\r\n").unwrap();
        let mut lines = head.lines();
        let status = lines.next().unwrap().split(' ').nth(1).unwrap();
        let headers: Vec<(String, String)> = lines
            .filter_map(|l| l.split_once(": "))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let chunked = headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v == "chunked");
        let body = if chunked {
            let mut buf = rest.as_bytes().to_vec();
            String::from_utf8(dechunk(&mut buf)).unwrap()
        } else {
            rest.to_string()
        };
        Answer {
            status: status.parse().unwrap(),
            headers,
            body,
        }
    }

    /// A request as the UI sends it, without its origin: `by: http`.
    async fn send(&self, method: &str, path: &str, body: &str) -> Answer {
        self.raw(method, path, &[&self.host(), &self.bearer()], body)
            .await
    }

    /// `GET /procedures` with exactly `headers`.
    async fn procedures_with(&self, headers: &[&str]) -> Answer {
        self.raw("GET", "/procedures", headers, "").await
    }

    async fn get(&self, path: &str) -> Answer {
        self.send("GET", path, "").await
    }

    async fn post(&self, path: &str, body: &str) -> Answer {
        self.send("POST", path, body).await
    }

    /// Opens the live view.
    async fn events(&self) -> Events {
        let mut conn = TcpStream::connect(&self.addr).await.unwrap();
        let req = format!(
            "GET /events HTTP/1.1\r\n{}\r\n{}\r\n\r\n",
            self.host(),
            self.bearer()
        );
        conn.write_all(req.as_bytes()).await.unwrap();
        let mut events = Events {
            conn,
            raw: Vec::new(),
            body: Vec::new(),
        };
        // The headers: once they are here, the daemon has subscribed.
        let head = loop {
            if let Some(i) = find(&events.raw, b"\r\n\r\n") {
                let head = String::from_utf8(events.raw[..i].to_vec()).unwrap();
                events.raw.drain(..i + 4);
                break head;
            }
            events.read().await;
        };
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("text/event-stream"), "{head}");
        events
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Takes the complete chunks off the front of `raw` (chunked transfer
/// encoding) and returns their data.
fn dechunk(raw: &mut Vec<u8>) -> Vec<u8> {
    let mut data = Vec::new();
    while let Some(i) = find(raw, b"\r\n") {
        let size = std::str::from_utf8(&raw[..i]).unwrap();
        let size = usize::from_str_radix(size.split(';').next().unwrap().trim(), 16).unwrap();
        if raw.len() < i + 2 + size + 2 {
            break;
        }
        data.extend_from_slice(&raw[i + 2..i + 2 + size]);
        raw.drain(..i + 2 + size + 2);
        if size == 0 {
            break;
        }
    }
    data
}

/// The live view's stream: one Server-Sent Event at a time.
struct Events {
    conn: TcpStream,
    raw: Vec<u8>,
    body: Vec<u8>,
}

impl Events {
    async fn read(&mut self) {
        let mut buf = [0u8; 8192];
        let n = tokio::time::timeout(Duration::from_secs(20), self.conn.read(&mut buf))
            .await
            .expect("no event within 20 s")
            .unwrap();
        assert!(n > 0, "the stream ended");
        self.raw.extend_from_slice(&buf[..n]);
    }

    /// The next event's name and data; keep-alive comments are skipped.
    async fn next(&mut self) -> (String, Value) {
        loop {
            let data = dechunk(&mut self.raw);
            self.body.extend_from_slice(&data);
            if let Some(i) = find(&self.body, b"\n\n") {
                let block = String::from_utf8(self.body[..i].to_vec()).unwrap();
                self.body.drain(..i + 2);
                let mut name = None;
                let mut data = None;
                for line in block.lines() {
                    if let Some(n) = line.strip_prefix("event: ") {
                        name = Some(n.to_string());
                    } else if let Some(d) = line.strip_prefix("data: ") {
                        data = Some(serde_json::from_str(d).unwrap());
                    }
                }
                if let (Some(name), Some(data)) = (name, data) {
                    return (name, data);
                }
                continue;
            }
            self.read().await;
        }
    }

    /// Skips events until `pick` returns something for one.
    async fn until<T>(&mut self, mut pick: impl FnMut(&str, &Value) -> Option<T>) -> T {
        loop {
            let (name, data) = self.next().await;
            if let Some(t) = pick(&name, &data) {
                return t;
            }
        }
    }
}

/// The type of an `appended` event, if it is one of `run`.
fn appended<'a>(name: &str, data: &'a Value, run: &str) -> Option<&'a str> {
    (name == "appended" && data["run_id"] == run)
        .then(|| data["event"]["type"].as_str())
        .flatten()
}

async fn stop(tx: oneshot::Sender<()>, task: JoinHandle<Result<(), DaemonError>>) {
    let _ = tx.send(());
    task.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn host_origin_and_token_are_checked() {
    let w = World::new(&[("wait.md", WAIT.into())]);
    let (tx, task, http) = w.daemon().await;
    let (host, bearer) = (http.host(), http.bearer());
    let (host, bearer) = (host.as_str(), bearer.as_str());

    // Another host name, even one that points at 127.0.0.1 (DNS rebinding).
    let port = http.addr.rsplit(':').next().unwrap();
    let evil = format!("Host: evil.example:{port}");
    let a = http.procedures_with(&[&evil, bearer]).await;
    assert_eq!(a.status, 403, "{a:?}");
    assert!(a.error().contains("Host"), "{a:?}");
    let a = http.procedures_with(&[bearer]).await;
    assert_eq!(a.status, 403, "no Host: {a:?}");
    let local = format!("Host: localhost:{port}");
    let a = http.procedures_with(&[&local, bearer]).await;
    assert_eq!(a.status, 200, "{a:?}");

    // No token, a wrong one, another scheme.
    let a = http.procedures_with(&[host]).await;
    assert_eq!(a.status, 401, "{a:?}");
    assert!(a.error().contains("http-token"), "{a:?}");
    let wrong = format!("Authorization: Bearer {}", "0".repeat(64));
    assert_eq!(http.procedures_with(&[host, &wrong]).await.status, 401);
    let basic = format!("Authorization: Basic {}", http.token);
    assert_eq!(http.procedures_with(&[host, &basic]).await.status, 401);

    // Another web page, even with the token.
    let page = "Origin: https://evil.example";
    let a = http.procedures_with(&[host, bearer, page]).await;
    assert_eq!(a.status, 403, "{a:?}");
    assert_eq!(a.header("access-control-allow-origin"), None);
    let a = http.raw("OPTIONS", "/procedures", &[host, page], "").await;
    assert_eq!(a.status, 403, "{a:?}");

    // The UI: its preflight needs no token, its requests do.
    let ui = "Origin: tauri://localhost";
    let preflight = [
        host,
        ui,
        "Access-Control-Request-Method: POST",
        "Access-Control-Request-Headers: authorization, content-type",
    ];
    let a = http.raw("OPTIONS", "/runs", &preflight, "").await;
    assert_eq!(a.status, 204, "{a:?}");
    let allowed = |a: &Answer, name: &str| a.header(name).unwrap_or_default().to_string();
    assert_eq!(
        allowed(&a, "access-control-allow-origin"),
        "tauri://localhost"
    );
    assert!(allowed(&a, "access-control-allow-headers").contains("authorization"));
    assert!(allowed(&a, "access-control-allow-methods").contains("POST"));
    let a = http.procedures_with(&[host, ui]).await;
    assert_eq!(a.status, 401, "{a:?}");
    assert_eq!(
        allowed(&a, "access-control-allow-origin"),
        "tauri://localhost"
    );
    let a = http.procedures_with(&[host, bearer, ui]).await;
    assert_eq!(a.status, 200, "{a:?}");
    assert_eq!(
        allowed(&a, "access-control-allow-origin"),
        "tauri://localhost"
    );

    // Unknown resources, behind the same checks.
    let a = http.raw("GET", "/nope", &[host], "").await;
    assert_eq!(a.status, 401, "{a:?}");
    let a = http.get("/nope").await;
    assert_eq!(a.status, 404, "{a:?}");
    assert_eq!(a.error(), "no such resource");

    // The file is read for each request: a new token applies at once.
    let new = "f".repeat(64);
    std::fs::write(w.token_file(), format!("{new}\n")).unwrap();
    assert_eq!(http.get("/procedures").await.status, 401);
    let fresh = format!("Authorization: Bearer {new}");
    assert_eq!(http.procedures_with(&[host, &fresh]).await.status, 200);
    // An empty file is no token at all.
    std::fs::write(w.token_file(), "").unwrap();
    let a = http
        .procedures_with(&[host, "Authorization: Bearer "])
        .await;
    assert_eq!(a.status, 401, "{a:?}");

    stop(tx, task).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_resources_mirror_the_cli() {
    let w = World::new(&[("wait.md", WAIT.into())]);
    let (tx, task, http) = w.daemon().await;

    let a = http.get("/status").await;
    assert_eq!(a.status, 200, "{a:?}");
    assert_eq!(a.json()["http"], http.addr.as_str());
    assert_eq!(a.json()["open_runs"], 0);

    let a = http.get("/procedures").await;
    assert_eq!(a.json()[0]["id"], "wait");
    assert_eq!(a.json()[0]["state"], "ok");

    // Start a run, look at it, finish its human step.
    let a = http.post("/runs", r#"{"procedure": "wait"}"#).await;
    assert_eq!(a.status, 200, "{a:?}");
    let run = a.json()["run_id"].as_str().unwrap().to_string();
    let a = http.get("/runs").await;
    assert_eq!(a.json()["runs"][0]["run_id"], run.as_str());
    assert_eq!(
        (a.json()["total"].clone(), a.json()["next"].clone()),
        (json!(1), json!(null))
    );
    assert_eq!(
        a.json()["procedures"],
        json!([{"id": "wait", "title": "Wait"}])
    );
    let a = http
        .get("/runs?procedure=wait&status=waiting,running&since=2000-01-01T00:00:00Z&limit=1")
        .await;
    assert_eq!(a.json()["runs"].as_array().unwrap().len(), 1, "{a:?}");
    assert_eq!(http.get("/runs?before=bogus").await.status, 400);
    let a = http.get(&format!("/runs/{}", &run[..10])).await;
    assert_eq!(a.json()["steps"][0]["status"], "waiting (needs_input)");

    let path = format!("/runs/{run}/steps/look/complete");
    let a = http.post(&path, r#"{"choice": "OK"}"#).await;
    assert_eq!(a.status, 204, "{a:?}");
    assert_eq!(a.body, "");
    let a = http.get(&format!("/runs/{run}")).await;
    assert_eq!(a.json()["status"], "succeeded");
    // A decision over HTTP without the UI's origin is logged `by: http`.
    let input = a.json()["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event"]["type"] == "human_input")
        .cloned()
        .unwrap();
    assert_eq!(input["event"]["by"], "http");

    // Errors: a status for each kind, the reason in `error`.
    let a = http.post(&path, r#"{"choice": "OK"}"#).await;
    assert_eq!(a.status, 409, "the run has ended: {a:?}");
    let a = http.post("/runs", r#"{"procedure": "nope"}"#).await;
    assert_eq!(a.status, 404, "{a:?}");
    assert!(a.error().contains("nope"), "{a:?}");
    let a = http
        .post("/runs", r#"{"procedure": "wait", "input": {}}"#)
        .await;
    assert_eq!(a.status, 400, "an unknown field: {a:?}");
    let a = http.post("/runs", "not json").await;
    assert_eq!(a.status, 400, "{a:?}");
    let a = http
        .post("/runs", r#"{"procedure": "wait", "inputs": {"x": "1"}}"#)
        .await;
    assert_eq!(a.status, 400, "an unknown input: {a:?}");
    assert_eq!(http.get("/runs/ZZZZ").await.status, 404);
    assert_eq!(http.get("/runs?status=bogus").await.status, 400);
    let a = http
        .post(
            &format!("/runs/{run}/steps/look/resolve"),
            r#"{"resolution": "later"}"#,
        )
        .await;
    assert_eq!(a.status, 400, "{a:?}");
    let a = http.send("DELETE", &format!("/runs/{run}"), "").await;
    assert_eq!(a.status, 405, "{a:?}");

    // The UI's origin: `by: ui`. Cancel a second run from it.
    let a = http.post("/runs", r#"{"procedure": "wait"}"#).await;
    let second = a.json()["run_id"].as_str().unwrap().to_string();
    let (host, bearer) = (http.host(), http.bearer());
    let ui = [host.as_str(), &bearer, "Origin: http://tauri.localhost"];
    let a = http
        .raw("POST", &format!("/runs/{second}/cancel"), &ui, "")
        .await;
    assert_eq!(a.status, 204, "{a:?}");
    let a = http.get(&format!("/runs/{second}")).await;
    assert_eq!(a.json()["status"], "cancelled");
    let cancelled = a.json()["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event"]["type"] == "run_cancelled")
        .cloned()
        .unwrap();
    assert_eq!(cancelled["event"]["reason"], "cancelled by ui");

    stop(tx, task).await;
}

/// Reads `GET /runs/{run}` until `done` holds for it.
async fn run_until(http: &Http, run: &str, done: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..400 {
        let info = http.get(&format!("/runs/{run}")).await.json();
        if done(&info) {
            return info;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("run {run} did not get there");
}

/// What the UI reads as fields, not as text (`docs/spec/ui.md`, *Data*).
#[tokio::test(flavor = "multi_thread")]
async fn procedures_and_runs_as_the_ui_reads_them() {
    let broken = "---\nthymbra: 1\nid: broken\nschedule: every 1m\n---\n# Broken\n";
    let w = World::new(&[
        ("wait.md", WAIT.into()),
        ("version.md", version()),
        ("broken.md", broken.into()),
    ]);
    let (tx, task, http) = w.daemon().await;

    // An invalid file: its errors with their place, no outline.
    let a = http.get("/procedures/broken").await;
    assert_eq!(a.status, 200, "{a:?}");
    let p = a.json();
    assert_eq!(p["state"], "invalid");
    assert_eq!(p["source"], broken);
    assert_eq!(p["outline"], Value::Null);
    let errors: Vec<&Value> = p["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["severity"] == "error")
        .collect();
    assert!(
        errors
            .iter()
            .any(|d| d["line"].is_u64() && d.to_string().contains("tz")),
        "{p}"
    );
    let a = http.get("/procedures").await;
    let listed = a.json();
    let listed = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "broken")
        .unwrap();
    assert_eq!(listed["diagnostics"], p["diagnostics"]);

    // A valid one: what it says, for its view and its approval.
    let p = http.get("/procedures/version").await.json();
    assert_eq!(p["state"], "needs_approval");
    assert_eq!(p["diagnostics"], json!([]));
    assert_eq!(p["tz"], Value::Null);
    let o = &p["outline"];
    assert_eq!(
        (&o["missed"], &o["overlap"], &o["plan_approval"]),
        (&json!("once"), &json!("skip"), &json!("per_run"))
    );
    assert_eq!(
        o["inputs"],
        json!([{"name": "who", "type": "string", "default": null},
               {"name": "times", "type": "number", "default": 2}])
    );
    assert_eq!(o["capabilities"]["plugins"], json!(["shell"]));
    let ask = &o["steps"][0];
    assert_eq!((&ask["id"], &ask["title"]), (&json!("ask"), &json!("Ask")));
    assert_eq!(ask["executor"], "plugin:shell");
    assert!(
        ask["run"].as_str().unwrap().ends_with(" --version"),
        "{ask}"
    );
    assert_eq!(ask["approval"], "none");
    assert_eq!(o["steps"][1]["executor"], "human");
    assert_eq!(http.get("/procedures/nope").await.status, 404);

    // A run that waits for its procedure's approval: in *Needs you*.
    let a = http
        .post(
            "/runs",
            r#"{"procedure": "version", "inputs": {"who": "me"}}"#,
        )
        .await;
    assert_eq!(a.json()["awaiting_procedure_approval"], true);
    let run = a.json()["run_id"].as_str().unwrap().to_string();
    let r = http.get("/runs?procedure=version").await.json()["runs"].clone();
    assert_eq!(r[0]["title"], "Version");
    assert_eq!(
        r[0]["waiting"],
        json!([{"step": null, "title": "Version", "reason": "needs_approval",
                "what": "procedure", "since": null}])
    );
    assert_eq!(
        http.post(&format!("/runs/{run}/cancel"), "").await.status,
        204
    );
    // An ended run waits for nothing, even with a wait left in its state.
    let info = http.get(&format!("/runs/{run}")).await.json();
    assert_eq!(info["status"], "cancelled");
    assert_eq!(info["waiting"], json!([]));
    // What a person reads: the values known, the others as written.
    let look = &info["steps"][1];
    assert_eq!(
        look["definition"]["description"],
        "Look for ${{ inputs.who }} at ${{ steps.ask.outputs.x }}, ${{ inputs.times }} times."
    );
    assert_eq!(
        look["filled"]["description"],
        "Look for me at ${{ steps.ask.outputs.x }}, 2 times."
    );
    assert_eq!(
        info["steps"][0]["filled"]["run"],
        info["steps"][0]["definition"]["run"]
    );

    // A human step: its state, why it waits, since when, its choices.
    let a = http.post("/runs", r#"{"procedure": "wait"}"#).await;
    let run = a.json()["run_id"].as_str().unwrap().to_string();
    let info = run_until(&http, &run, |i| i["steps"][0]["state"] == "waiting").await;
    assert_eq!(info["title"], "Wait");
    assert_eq!(info["started_at"], "2026-12-16T09:00:00Z");
    assert_eq!(info["ended_at"], Value::Null);
    assert_eq!(info["skipped_occurrences"], 0);
    let look = &info["steps"][0];
    assert_eq!(look["reason"], "needs_input");
    assert_eq!(look.get("what"), None);
    assert_eq!(look["since"], "2026-12-16T09:00:00Z");
    assert_eq!(look["started_at"], "2026-12-16T09:00:00Z");
    assert_eq!(info["missed"], Value::Null);
    assert_eq!(look["definition"]["choice"], json!(["OK", "Not OK"]));
    assert_eq!(look["calls"], json!([]));
    assert_eq!(
        info["waiting"],
        json!([{"step": "look", "title": "Look", "reason": "needs_input",
                "what": null, "since": "2026-12-16T09:00:00Z"}])
    );
    let path = format!("/runs/{run}/steps/look/complete");
    assert_eq!(http.post(&path, r#"{"choice": "OK"}"#).await.status, 204);
    let info = http.get(&format!("/runs/{run}")).await.json();
    assert_eq!(info["steps"][0]["state"], "succeeded");
    assert_eq!(info["steps"][0]["definition"]["approval"], "none");
    assert_eq!(info["waiting"], json!([]));
    assert_eq!(info["ended_at"], "2026-12-16T09:00:00Z");

    stop(tx, task).await;
}

/// The secrets page (`docs/spec/ui.md`, *Secrets*): names, never values,
/// with who uses each, and the names used without a value.
#[tokio::test(flavor = "multi_thread")]
async fn secrets_are_listed_without_values_with_their_users() {
    // `deploy` reads `api_key` in a step and names `hook_token` only in its
    // capabilities; a plugin's manifest and the webhook name the others.
    let deploy = "---\nthymbra: 1\nid: deploy\ntitle: Deploy\ncapabilities:\n  plugins: [shell]\n  secrets: [api_key, hook_token]\n---\n# Deploy\n\n## Push\n\n```step\nid: push\nexecutor: plugin:shell\nrun: deploy\nsecrets: [api_key]\nenv:\n  KEY: ${{ secrets.api_key }}\n```\n";
    let mut w = World::new(&[("deploy.md", deploy.into()), ("wait.md", WAIT.into())]);
    let root = w.ws.root().to_path_buf();
    std::fs::write(
        root.join("thymbra.toml"),
        "[notify.webhook]\nurl_secret = \"slack_url\"\nsecret = \"hook_token\"\n",
    )
    .unwrap();
    w.ws = Workspace::open(&root).unwrap();
    let mailer = w.ws.plugins_dir().join("mailer");
    std::fs::create_dir_all(&mailer).unwrap();
    std::fs::write(
        mailer.join("thymbra-plugin.toml"),
        "id = \"mailer\"\nversion = \"1.0.0\"\ncommand = [\"node\", \"m.js\"]\nsecrets = [\"smtp_password\", \"api_key\"]\nsecret_env = { smtp_password = \"SMTP\", api_key = \"KEY\" }\n",
    )
    .unwrap();
    std::fs::write(
        w.dir.path().join("secrets.toml"),
        "[api_key]\nstore = \"file\"\nset_at = \"2026-12-16T08:00:00Z\"\nvalue = \"s3cret-value\"\n\n\
         [unused]\nstore = \"file\"\nset_at = \"2026-12-15T08:00:00Z\"\nvalue = \"other-s3cret\"\n",
    )
    .unwrap();
    let (tx, task, http) = w.daemon().await;
    let a = http.get("/secrets").await;
    assert_eq!(a.status, 200, "{a:?}");
    assert!(!a.body.contains("s3cret"), "{a:?}");
    let sep = std::path::MAIN_SEPARATOR;
    let procedure = |steps: Value| {
        json!({"kind": "procedure", "id": "deploy", "title": "Deploy",
               "path": format!("procedures{sep}deploy.md"), "steps": steps})
    };
    let plugin = json!({"kind": "plugin", "id": "mailer", "title": "mailer",
                        "path": format!("plugins{sep}mailer"), "steps": []});
    let webhook =
        json!({"kind": "webhook", "id": "", "title": "", "path": "thymbra.toml", "steps": []});
    assert_eq!(
        a.json(),
        json!({
            "secrets": [
                {"name": "api_key", "place": "file", "set_at": "2026-12-16T08:00:00Z",
                 "used_by": [procedure(json!(["push"])), plugin]},
                {"name": "unused", "place": "file", "set_at": "2026-12-15T08:00:00Z", "used_by": []},
            ],
            "missing": [
                {"name": "hook_token", "used_by": [procedure(json!([])), webhook]},
                {"name": "slack_url", "used_by": [webhook]},
                {"name": "smtp_password", "used_by": [plugin]},
            ],
        })
    );
    stop(tx, task).await;
}

/// The notifications page (`docs/spec/ui.md`, *Notifications*): the
/// settings, and a test message for each channel.
#[tokio::test(flavor = "multi_thread")]
async fn notifications_and_their_tests() {
    let w = World::new(&[("wait.md", WAIT.into())]);
    let (tx, task, http) = w.daemon().await;
    let a = http.get("/notifications").await;
    assert_eq!(a.status, 200, "{a:?}");
    assert_eq!(
        a.json(),
        json!({"os_notifications": true, "notify_on": ["waiting", "failed"],
               "problem": null, "webhook": null})
    );
    let test = |channel: &str| format!(r#"{{"channel": "{channel}"}}"#);
    assert_eq!(
        http.post("/notifications/test", &test("os")).await.status,
        204
    );
    let a = http.post("/notifications/test", &test("webhook")).await;
    assert_eq!(a.status, 409, "{a:?}");
    assert!(a.error().contains("no [notify.webhook]"), "{a:?}");
    assert_eq!(
        http.post("/notifications/test", &test("sms")).await.status,
        400
    );
    stop(tx, task).await;
}

/// The plugins page (`docs/spec/ui.md`, *Plugins*): trust, the manifest,
/// who uses a plugin and which steps wait for it.
#[tokio::test(flavor = "multi_thread")]
async fn plugins_with_their_trust_and_users() {
    let forecast = "---\nthymbra: 1\nid: forecast\ncapabilities:\n  plugins: [weather]\n  secrets: [weather_key]\n---\n# Forecast\n\n## Ask\n\n```step\nid: ask\nexecutor: plugin:weather\ntool: get\nsecrets: [weather_key]\n```\n";
    let digest = "---\nthymbra: 1\nid: digest\ncapabilities:\n  plugins: [weather]\n---\n# Digest\n\n## Sum up\n\n```step\nid: sum\nexecutor: agent\n```\n";
    let w = World::new(&[
        ("forecast.md", forecast.into()),
        ("digest.md", digest.into()),
        ("wait.md", WAIT.into()),
    ]);
    let plugins = w.ws.plugins_dir();
    std::fs::create_dir_all(plugins.join("weather")).unwrap();
    std::fs::write(
        plugins.join("weather").join("thymbra-plugin.toml"),
        "id = \"weather\"\nversion = \"0.1.0\"\ncommand = [\"node\", \"index.js\"]\nsecrets = [\"weather_key\"]\nsecret_env = { weather_key = \"WEATHER_KEY\" }\n\n[capabilities]\nread_args = [\"--allow\", \"{path}\"]\n",
    )
    .unwrap();
    std::fs::create_dir_all(plugins.join("broken")).unwrap();
    std::fs::write(
        plugins.join("broken").join("thymbra-plugin.toml"),
        "not toml [",
    )
    .unwrap();
    std::fs::write(
        w.dir.path().join("secrets.toml"),
        "[weather_key]\nstore = \"file\"\nset_at = \"2026-12-16T08:00:00Z\"\nvalue = \"k3y\"\n",
    )
    .unwrap();
    let (tx, task, http) = w.daemon().await;

    // A run whose plugin step waits: the plugin is not trusted.
    assert_eq!(
        http.post("/procedures/forecast/approve", "").await.status,
        204
    );
    let a = http.post("/runs", r#"{"procedure": "forecast"}"#).await;
    let run = a.json()["run_id"].as_str().unwrap().to_string();
    run_until(&http, &run, |r| r["steps"][0]["what"] == "plugin").await;

    let a = http.get("/plugins").await;
    assert_eq!(a.status, 200, "{a:?}");
    let list = a.json();
    assert_eq!(list["built_in"], json!(["shell", "http", "notify", "git"]));
    let broken = &list["plugins"][0];
    assert_eq!(broken["id"], "broken");
    assert_eq!(broken["trust"], "broken");
    assert!(
        broken["problem"]
            .as_str()
            .unwrap()
            .contains("thymbra-plugin.toml"),
        "{broken}"
    );
    assert_eq!(broken["manifest"], Value::Null);
    let weather = &list["plugins"][1];
    assert_eq!(weather["id"], "weather");
    assert_eq!(
        weather["path"],
        json!(format!("plugins{}weather", std::path::MAIN_SEPARATOR))
    );
    assert_eq!(weather["trust"], "not_trusted");
    assert_eq!(
        weather["manifest"],
        json!({
            "version": "0.1.0",
            "command": ["node", "index.js"],
            "secrets": [{"name": "weather_key", "env": "WEATHER_KEY", "set": true}],
            "passes": {"read": ["--allow", "{path}"], "write": [], "hosts": []},
        })
    );
    // In path order: the agent's procedure names it only in its capabilities.
    let users: Vec<(&str, &Value)> = weather["used_by"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| (u["id"].as_str().unwrap(), &u["steps"]))
        .collect();
    assert_eq!(
        users,
        [("digest", &json!([])), ("forecast", &json!(["ask"]))]
    );
    let waiting = weather["waiting"].as_array().unwrap();
    assert_eq!(waiting.len(), 1, "{weather}");
    assert_eq!(waiting[0]["run_id"], run.as_str());
    assert_eq!(waiting[0]["procedure_id"], "forecast");
    assert_eq!(waiting[0]["step"], "ask");
    assert_eq!(waiting[0]["title"], "Ask");
    assert!(!a.body.contains("k3y"), "{a:?}");

    // Once the run is cancelled, nothing waits for it.
    assert_eq!(
        http.post(&format!("/runs/{run}/cancel"), "").await.status,
        204
    );
    run_until(&http, &run, |r| r["status"] == "cancelled").await;
    let a = http.get("/plugins").await;
    assert_eq!(a.json()["plugins"][1]["waiting"], json!([]));
    stop(tx, task).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_live_view_follows_a_run() {
    let w = World::new(&[("wait.md", WAIT.into()), ("version.md", version())]);
    let (tx, task, http) = w.daemon().await;
    let mut events = http.events().await;

    // A human step: its events as they are written.
    let a = http.post("/runs", r#"{"procedure": "wait"}"#).await;
    let run = a.json()["run_id"].as_str().unwrap().to_string();
    let first = events
        .until(|n, d| appended(n, d, &run).map(str::to_string))
        .await;
    assert_eq!(first, "run_started");
    events
        .until(|n, d| (appended(n, d, &run) == Some("step_waiting")).then_some(()))
        .await;
    let path = format!("/runs/{run}/steps/look/complete");
    assert_eq!(http.post(&path, r#"{"choice": "OK"}"#).await.status, 204);
    let data = events
        .until(|n, d| (appended(n, d, &run) == Some("human_input")).then(|| d.clone()))
        .await;
    assert_eq!(data["procedure_id"], "wait");
    assert_eq!(data["event"]["outputs"]["choice"], "OK");
    assert!(
        data["seq"].as_u64().is_some() && data["at"].is_string(),
        "{data}"
    );
    events
        .until(|n, d| (appended(n, d, &run) == Some("run_succeeded")).then_some(()))
        .await;

    // A shell step: its output, line by line, and then from its file.
    let a = http.post("/procedures/version/approve", "").await;
    assert_eq!(a.status, 204, "{a:?}");
    // The procedure list changed: the UI reads it again.
    let data = events
        .until(|n, d| (n == "procedures").then(|| d.clone()))
        .await;
    assert_eq!(data, json!({}));
    let a = http
        .post(
            "/runs",
            r#"{"procedure": "version", "inputs": {"who": "me"}}"#,
        )
        .await;
    let run = a.json()["run_id"].as_str().unwrap().to_string();
    let line = events
        .until(|n, d| {
            (n == "output"
                && d["run_id"] == run.as_str()
                && d["line"].as_str()?.starts_with("cargo "))
            .then(|| d.clone())
        })
        .await;
    assert_eq!(line["step"], "ask");
    assert_eq!(line["attempt"], 1);
    events
        .until(|n, d| (appended(n, d, &run) == Some("step_waiting")).then_some(()))
        .await;
    let a = http.get(&format!("/runs/{run}/steps/ask/output")).await;
    assert_eq!(a.status, 200, "{a:?}");
    assert_eq!(a.header("content-type"), Some("text/plain; charset=utf-8"));
    assert!(a.body.starts_with("$ "), "{}", a.body);
    assert!(
        a.body.contains(line["line"].as_str().unwrap()),
        "{}",
        a.body
    );
    let a = http
        .get(&format!("/runs/{run}/steps/ask/output?attempt=1"))
        .await;
    assert_eq!(a.status, 200, "{a:?}");
    let a = http
        .get(&format!("/runs/{run}/steps/ask/output?attempt=2"))
        .await;
    assert_eq!(a.status, 404, "{a:?}");
    let a = http.get(&format!("/runs/{run}/steps/look/output")).await;
    assert_eq!(a.status, 404, "a human step has no output: {a:?}");
    let a = http
        .get(&format!("/runs/{run}/steps/..%2F..%2Fthymbra.toml/output"))
        .await;
    assert_eq!(a.status, 404, "only steps of the run: {a:?}");

    // The stream ends with the daemon.
    stop(tx, task).await;
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let mut buf = [0u8; 1024];
            match events.conn.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "the stream did not end");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_token_file_the_daemon_makes_one() {
    let w = World::new(&[("wait.md", WAIT.into())]);
    assert!(!w.token_file().exists());
    let (tx, task, http) = w.daemon().await;
    assert_eq!(http.token.len(), 64);
    assert_eq!(http.get("/status").await.status, 200);
    stop(tx, task).await;
    // The next daemon keeps it.
    let (tx, task, again) = w.daemon().await;
    assert_eq!(again.token, http.token);
    assert_ne!(again.addr, "");
    stop(tx, task).await;
    // `daemon.json` goes when the daemon stops.
    assert!(DaemonFile::read(&w.ws).is_none());
}

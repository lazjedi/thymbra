//! `plugin:http` and the webhook channel against a small local server
//! (`support/http_server.rs`): requests, outputs, masking, redirects,
//! timeouts.

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;
use support::http_server::Server;
use thymbra_core::interp::Reference;
use thymbra_core::mask::Masker;
use thymbra_core::plugins::http::{HttpRequest, execute, prepare};
use thymbra_core::plugins::output::Output;
use thymbra_core::plugins::webhook::{self, Target};
use thymbra_core::procedure::{Step, ValidationContext, parse};
use thymbra_core::run::Outcome;
use thymbra_core::runlog::{FailReason, Values};
use thymbra_core::secrets::{Mode, SecretStore};
use thymbra_core::workspace::Webhook;
use tokio::sync::oneshot;

const SECRET: &str = "s3cret-value";

/// The step of a procedure with one http step whose `with` is `with_yaml`
/// (indented by two spaces). It may use secret `tok`.
fn step(with_yaml: &str) -> Step {
    let src = format!(
        "---\nthymbra: 1\nid: t\ninputs:\n  path: {{type: string}}\ncapabilities:\n  plugins: [http]\n  hosts: [127.0.0.1, example.com]\n  secrets: [tok]\n---\n# T\n\n## Call\n\n```step\nid: call\nexecutor: plugin:http\nsecrets: [tok]\nwith:\n{with_yaml}```\n"
    );
    let parsed = parse(Path::new("t.md"), &src, &ValidationContext::default());
    let errors: Vec<String> = parsed.diagnostics.iter().map(|d| d.to_string()).collect();
    let mut p = parsed.procedure.unwrap_or_else(|| panic!("{errors:?}"));
    p.steps.remove(0)
}

fn lookup(r: &Reference) -> Option<String> {
    match r {
        Reference::Secret(n) if n == "tok" => Some(SECRET.into()),
        Reference::Input(n) if n == "path" => Some("/echo".into()),
        _ => None,
    }
}

fn request(with_yaml: &str) -> HttpRequest {
    prepare(&step(with_yaml), &["127.0.0.1".into()], &lookup).unwrap()
}

struct Ran {
    outcome: Outcome,
    file: String,
    took: Duration,
}

async fn send(req: &HttpRequest, timeout: Duration) -> Ran {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("call.1.log");
    let (_keep, cancel) = oneshot::channel();
    let t = Instant::now();
    let outcome = execute(
        req,
        &Output::file(&out),
        timeout,
        &Masker::new([SECRET]),
        cancel,
    )
    .await;
    Ran {
        outcome,
        took: t.elapsed(),
        file: std::fs::read_to_string(&out).unwrap_or_default(),
    }
}

fn outputs(o: &Outcome) -> &Values {
    match o {
        Outcome::Succeeded { outputs, .. } => outputs,
        other => panic!("not succeeded: {other:?}"),
    }
}

fn failure(o: &Outcome) -> (FailReason, &str) {
    match o {
        Outcome::Failed { reason, message } => (*reason, message.as_str()),
        other => panic!("not failed: {other:?}"),
    }
}

#[tokio::test]
async fn a_get_gives_status_headers_body_and_json() {
    let server = Server::start().await;
    let req = request(&format!(
        "  url: \"{}${{{{ inputs.path }}}}\"\n  headers:\n    authorization: Bearer ${{{{ secrets.tok }}}}\n",
        server.url("")
    ));
    let ran = send(&req, Duration::from_secs(20)).await;
    let o = outputs(&ran.outcome);
    assert_eq!(o["status"], 200);
    assert_eq!(o["headers"]["content-type"], "application/json");
    assert!(o["headers"].get("set-cookie").is_none(), "{o:?}");
    // The secret reaches the server; masking the log is the run's job.
    assert_eq!(o["json"]["authorization"], format!("Bearer {SECRET}"));
    assert_eq!(o["json"]["method"], "GET");
    assert!(o["body"].as_str().unwrap().starts_with('{'));
    let Outcome::Succeeded { output_file, .. } = &ran.outcome else {
        unreachable!()
    };
    assert_eq!(output_file.as_deref(), Some("call.1.log"));

    // The output file: request and response, masked; no cookie.
    assert!(!ran.file.contains(SECRET), "{}", ran.file);
    assert!(ran.file.contains("> GET http://127.0.0.1:"), "{}", ran.file);
    assert!(
        ran.file.contains("> authorization: Bearer ***"),
        "{}",
        ran.file
    );
    assert!(ran.file.contains("< HTTP 200 OK"), "{}", ran.file);
    assert!(
        ran.file.contains("< set-cookie: (left out)"),
        "{}",
        ran.file
    );
    assert!(!ran.file.contains("abc123"), "{}", ran.file);
    let got = server.requests();
    assert_eq!(got[0].header("authorization"), Some("Bearer s3cret-value"));
    assert!(got[0].header("user-agent").unwrap().starts_with("thymbra/"));
}

#[tokio::test]
async fn a_map_body_is_sent_as_json() {
    let server = Server::start().await;
    let req = request(&format!(
        "  method: post\n  url: {}\n  body:\n    name: Laz\n    count: 2\n",
        server.url("/echo")
    ));
    let ran = send(&req, Duration::from_secs(20)).await;
    let o = outputs(&ran.outcome);
    assert_eq!(o["json"]["method"], "POST");
    let got = &server.requests()[0];
    assert_eq!(got.header("content-type"), Some("application/json"));
    let body: serde_json::Value = serde_json::from_str(&got.body).unwrap();
    assert_eq!(body, json!({"name": "Laz", "count": 2}));
    assert!(
        ran.file.contains("> {\"name\":\"Laz\",\"count\":2}"),
        "{}",
        ran.file
    );
}

#[tokio::test]
async fn a_status_other_than_2xx_fails() {
    let server = Server::start().await;
    let ran = send(
        &request(&format!("  url: {}\n", server.url("/missing"))),
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(
        failure(&ran.outcome),
        (FailReason::ToolError, "HTTP 404 Not Found: no such thing")
    );
    assert!(ran.file.contains("< HTTP 404 Not Found\n"), "{}", ran.file);
    assert!(ran.file.contains("no such thing"), "{}", ran.file);
}

#[tokio::test]
async fn redirects_are_followed_only_to_allowed_hosts() {
    let server = Server::start().await;
    let ran = send(
        &request(&format!("  url: {}\n", server.url("/redirect"))),
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(outputs(&ran.outcome)["status"], 200);
    assert_eq!(server.requests().len(), 2);

    // `localhost` is another host name than `127.0.0.1`.
    let server = Server::start().await;
    let ran = send(
        &request(&format!("  url: {}\n", server.url("/redirect-out"))),
        Duration::from_secs(20),
    )
    .await;
    let (reason, message) = failure(&ran.outcome);
    assert_eq!(reason, FailReason::ToolError);
    assert!(
        message.contains("a redirect to host `localhost`, which is not in the capabilities' `hosts`, was not followed"),
        "{message}"
    );
    assert_eq!(server.requests().len(), 1, "the redirect was not followed");
}

#[tokio::test]
async fn timeout_and_cancel_end_the_request() {
    let server = Server::start().await;
    let req = request(&format!("  url: {}\n", server.url("/slow")));
    let ran = send(&req, Duration::from_millis(300)).await;
    assert_eq!(
        failure(&ran.outcome),
        (FailReason::Timeout, "no response within 0s")
    );
    assert!(ran.took < Duration::from_secs(10), "{:?}", ran.took);

    let dir = tempfile::tempdir().unwrap();
    let (kill, cancel) = oneshot::channel();
    let out = dir.path().join("call.1.log");
    let masker = Masker::default();
    let output = Output::file(&out);
    let call = execute(&req, &output, Duration::from_secs(60), &masker, cancel);
    let t = Instant::now();
    let (outcome, ()) = tokio::join!(call, async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = kill.send(());
    });
    assert_eq!(failure(&outcome).0, FailReason::Cancelled);
    assert!(t.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn a_long_body_is_cut_and_is_no_output() {
    let server = Server::start().await;
    let ran = send(
        &request(&format!("  url: {}\n", server.url("/big"))),
        Duration::from_secs(20),
    )
    .await;
    let o = outputs(&ran.outcome);
    assert_eq!(o["status"], 200);
    assert!(o.get("body").is_none());
    assert!(
        ran.file
            .contains("[the body is longer than 1 MiB; the rest was not read]"),
        "{}",
        &ran.file[ran.file.len() - 200..]
    );
    assert!(ran.file.len() < 1024 * 1024 + 4096, "{}", ran.file.len());
}

#[tokio::test]
async fn no_server_is_a_tool_error() {
    // A port nobody listens on any more.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let ran = send(
        &request(&format!("  url: http://127.0.0.1:{port}/\n")),
        Duration::from_secs(20),
    )
    .await;
    let (reason, message) = failure(&ran.outcome);
    assert_eq!(reason, FailReason::ToolError);
    assert!(message.contains("error sending request"), "{message}");
}

#[test]
fn prepare_checks_the_filled_in_values() {
    let s = step("  url: \"http://127.0.0.1${{ inputs.path }}\"\n");
    // The host is checked again once the URL is known.
    let e = prepare(&s, &["example.com".into()], &lookup).unwrap_err();
    assert!(e.to_string().contains("host `127.0.0.1` is not in"), "{e}");
    let e = prepare(&s, &["127.0.0.1".into()], &|_| None).unwrap_err();
    assert_eq!(
        e.to_string(),
        "`${{ inputs.path }}` has no value in this run"
    );
}

/// A real HTTPS request, to check TLS and the OS's certificates; it needs
/// the internet, so run it by hand:
/// `cargo test -p thymbra-core --test http -- --ignored`.
#[tokio::test]
#[ignore = "needs the internet"]
async fn a_real_https_request() {
    let s = step("  url: https://example.com/\n");
    let req = prepare(&s, &["example.com".into()], &lookup).unwrap();
    let ran = send(&req, Duration::from_secs(30)).await;
    assert_eq!(outputs(&ran.outcome)["status"], 200, "{}", ran.file);
}

fn store(dir: &Path) -> SecretStore {
    SecretStore::at(dir.join("secrets.toml"), Mode::File)
}

fn message() -> webhook::Message<'static> {
    webhook::Message {
        event: "failed",
        title: "backup failed",
        message: "thymbra show 01M9RDSB45GB",
        procedure: Some("backup"),
        run: Some("01M9RDSB45GBNZWE1DDA8X0KR7".parse().unwrap()),
        step: None,
    }
}

#[tokio::test]
async fn the_webhook_gets_json_with_the_token() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let secrets = store(dir.path());
    let now = jiff::Timestamp::UNIX_EPOCH;
    secrets.set("hook_url", &server.url("/hook"), now).unwrap();
    secrets.set("hook_tok", "tok-123", now).unwrap();
    let hook = Webhook {
        url: None,
        url_secret: Some("hook_url".into()),
        secret: Some("hook_tok".into()),
        events: vec![],
    };
    let target = Target::resolve(&hook, &secrets).unwrap();
    webhook::post(&target, &message(), Duration::from_secs(20))
        .await
        .unwrap();
    let got = &server.requests()[0];
    assert_eq!((got.method.as_str(), got.path.as_str()), ("POST", "/hook"));
    assert_eq!(got.header("authorization"), Some("Bearer tok-123"));
    assert_eq!(got.header("content-type"), Some("application/json"));
    let body: serde_json::Value = serde_json::from_str(&got.body).unwrap();
    assert_eq!(body["text"], "backup failed\nthymbra show 01M9RDSB45GB");
    assert_eq!(body["event"], "failed");
    assert!(body.get("step").is_none());

    // A failure names the URL; the secret URL is masked with the target's
    // secrets.
    secrets
        .set("hook_url", &server.url("/hook-fail"), now)
        .unwrap();
    let target = Target::resolve(&hook, &secrets).unwrap();
    let e = webhook::post(&target, &message(), Duration::from_secs(20))
        .await
        .unwrap_err();
    assert_eq!(e, "the webhook answered HTTP 500 Internal Server Error");
    let gone = Webhook {
        url: Some(format!("http://127.0.0.1:{}/hook", free_port())),
        url_secret: None,
        secret: None,
        events: vec![],
    };
    let target = Target::resolve(&gone, &secrets).unwrap();
    let e = webhook::post(&target, &message(), Duration::from_secs(20))
        .await
        .unwrap_err();
    assert!(e.contains("error sending request"), "{e}");
    let masked = Masker::new(Target::resolve(&hook, &secrets).unwrap().secrets())
        .mask_str(&format!("failed: {}", server.url("/hook-fail")));
    assert_eq!(masked, "failed: ***");
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

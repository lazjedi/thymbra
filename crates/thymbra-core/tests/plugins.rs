//! Running external plugin steps for real: the helper program in
//! `test-helper/main.rs` plays an MCP server (`thymbra-test-helper mcp`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use thymbra_core::mask::Masker;
use thymbra_core::plugins::mcp::{Deadline, Ended, McpCall, Progress, Session, execute};
use thymbra_core::plugins::output::Output;
use thymbra_core::run::Outcome;
use thymbra_core::runlog::{FailReason, Values};
use tokio::sync::oneshot;

const HELPER: &str = env!("CARGO_BIN_EXE_thymbra-test-helper");

fn call(tool: &str, arguments: Value, dir: &Path) -> McpCall {
    McpCall {
        program: HELPER.into(),
        args: vec!["mcp".into(), "--root".into(), "/data".into()],
        env: vec![("PLUGIN_UNITS".into(), "metric".into())],
        cwd: dir.to_path_buf(),
        tool: tool.into(),
        arguments: arguments.as_object().cloned().unwrap_or_default(),
    }
}

struct Ran {
    ended: Ended,
    file: String,
    took: Duration,
    progress: Vec<Progress>,
}

async fn run_with(c: &McpCall, dir: &Path, timeout: Duration, masker: &Masker) -> Ran {
    let out = dir.join("step.1.log");
    let (_keep, cancel) = oneshot::channel();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let h = heard.clone();
    let t = Instant::now();
    let ended = execute(
        c,
        &Output::file(&out),
        timeout,
        masker,
        cancel,
        Arc::new(move |p| h.lock().unwrap().push(p)),
    )
    .await;
    let took = t.elapsed();
    let progress = heard.lock().unwrap().clone();
    Ran {
        ended,
        file: std::fs::read_to_string(&out).unwrap_or_default(),
        took,
        progress,
    }
}

async fn run(tool: &str, arguments: Value) -> (Ran, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let c = call(tool, arguments, dir.path());
    let r = run_with(&c, dir.path(), Duration::from_secs(20), &Masker::default()).await;
    (r, dir)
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
async fn structured_content_becomes_the_outputs() {
    let (r, _dir) = run("echo", json!({"city": "Izmir", "days": 3})).await;
    let o = outputs(&r.ended.outcome);
    assert_eq!(o["city"], json!("Izmir"));
    assert_eq!(o["days"], json!(3));
    assert_eq!(r.ended.read_only, Some(true));
    match &r.ended.outcome {
        Outcome::Succeeded { output_file, .. } => {
            assert_eq!(output_file.as_deref(), Some("step.1.log"))
        }
        _ => unreachable!(),
    }
    // The file: the command, the call, the text of the result.
    let mut lines = r.file.lines();
    assert!(lines.next().unwrap().starts_with("$ "), "{}", r.file);
    assert!(lines.next().unwrap().starts_with("> echo {"), "{}", r.file);
    assert!(r.file.contains("--- result\nechoed\n"), "{}", r.file);
}

#[tokio::test]
async fn text_becomes_outputs_text_without_structured_content() {
    let (r, _dir) = run("text", json!({})).await;
    assert_eq!(outputs(&r.ended.outcome)["text"], json!("hello\nworld"));
    assert_eq!(r.ended.read_only, Some(false));
}

#[tokio::test]
async fn launch_arguments_env_and_folder_reach_the_server() {
    let (r, dir) = run("launch", json!({})).await;
    let o = outputs(&r.ended.outcome);
    assert_eq!(o["args"], json!(["--root", "/data"]));
    let cwd = PathBuf::from(o["cwd"].as_str().unwrap());
    assert_eq!(
        cwd.canonicalize().unwrap(),
        dir.path().canonicalize().unwrap()
    );

    let (r, _dir) = run("env", json!({"name": "PLUGIN_UNITS"})).await;
    assert_eq!(outputs(&r.ended.outcome)["value"], json!("metric"));
}

#[tokio::test]
async fn errors_are_tool_errors() {
    let (r, _dir) = run("fail", json!({})).await;
    let (reason, message) = failure(&r.ended.outcome);
    assert_eq!(reason, FailReason::ToolError);
    assert!(message.contains("it broke"), "{message}");
    assert_eq!(
        r.ended.read_only,
        Some(false),
        "the hint is kept on failure"
    );

    let (r, _dir) = run("rpc-error", json!({})).await;
    let (reason, message) = failure(&r.ended.outcome);
    assert_eq!(reason, FailReason::ToolError);
    assert!(
        message.contains("bad arguments") && message.contains("-32602"),
        "{message}"
    );

    let (r, _dir) = run("no-such-tool", json!({})).await;
    let (reason, message) = failure(&r.ended.outcome);
    assert_eq!(reason, FailReason::ToolError);
    assert!(
        message.contains("no tool `no-such-tool`") && message.contains("echo"),
        "{message}"
    );
}

#[tokio::test]
async fn a_missing_program_is_a_tool_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = call("echo", json!({}), dir.path());
    c.program = dir.path().join("no-such-program").display().to_string();
    let r = run_with(&c, dir.path(), Duration::from_secs(20), &Masker::default()).await;
    let (reason, message) = failure(&r.ended.outcome);
    assert_eq!(reason, FailReason::ToolError);
    assert!(message.contains("cannot start"), "{message}");
}

#[tokio::test]
async fn a_crash_is_plugin_crashed_and_stderr_is_kept() {
    let (r, _dir) = run("crash", json!({})).await;
    let (reason, message) = failure(&r.ended.outcome);
    assert_eq!(reason, FailReason::PluginCrashed);
    assert!(message.contains("exit code 7"), "{message}");
    assert!(r.file.contains("dying"), "{}", r.file);

    let (r, _dir) = run("stderr", json!({})).await;
    outputs(&r.ended.outcome);
    assert!(r.file.contains("note 1\nnote 2\nnote 3\n"), "{}", r.file);
}

#[tokio::test]
async fn a_server_that_is_not_mcp_fails_at_startup() {
    // `lines 3` prints three lines that are not JSON-RPC, then exits.
    let dir = tempfile::tempdir().unwrap();
    let mut c = call("echo", json!({}), dir.path());
    c.args = vec!["lines".into(), "3".into()];
    let r = run_with(&c, dir.path(), Duration::from_secs(20), &Masker::default()).await;
    let (reason, _) = failure(&r.ended.outcome);
    assert!(
        matches!(reason, FailReason::PluginCrashed | FailReason::ToolError),
        "{:?}",
        r.ended
    );
    assert!(r.took < Duration::from_secs(15), "took {:?}", r.took);
}

#[tokio::test]
async fn progress_is_passed_on_at_most_a_few_times_a_second() {
    let (r, _dir) = run("slow", json!({"steps": 8, "ms": 100})).await;
    assert_eq!(outputs(&r.ended.outcome)["text"], json!("done"));
    // 8 notifications over ~800 ms, at most one per 250 ms.
    assert!(
        !r.progress.is_empty() && r.progress.len() <= 5,
        "{:?}",
        r.progress
    );
    let first = &r.progress[0];
    assert_eq!(first.ratio, Some(0.125));
    assert_eq!(first.message.as_deref(), Some("step 1"));
}

#[tokio::test]
async fn secrets_are_masked_in_the_file_and_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let c = call("echo", json!({"token": "s3cr3t-v"}), dir.path());
    let masker = Masker::new(["s3cr3t-v"]);
    let r = run_with(&c, dir.path(), Duration::from_secs(20), &masker).await;
    assert_eq!(outputs(&r.ended.outcome)["token"], json!("***"));
    assert!(!r.file.contains("s3cr3t-v"), "{}", r.file);
}

/// The ticker file stops growing: the grandchild is dead too.
fn assert_stops_growing(ticks: &Path) {
    std::thread::sleep(Duration::from_millis(400));
    let size = std::fs::metadata(ticks).map(|m| m.len()).unwrap_or(0);
    std::thread::sleep(Duration::from_millis(400));
    let later = std::fs::metadata(ticks).map(|m| m.len()).unwrap_or(0);
    assert_eq!(size, later, "a process of the tree is still running");
}

#[tokio::test]
async fn timeout_kills_the_whole_tree() {
    let dir = tempfile::tempdir().unwrap();
    let ticks = dir.path().join("ticks");
    let c = call("tree", json!({"file": ticks}), dir.path());
    let r = run_with(&c, dir.path(), Duration::from_secs(2), &Masker::default()).await;
    let (reason, _) = failure(&r.ended.outcome);
    assert_eq!(reason, FailReason::Timeout);
    assert!(r.took < Duration::from_secs(8), "took {:?}", r.took);
    assert!(ticks.exists(), "the grandchild never ran");
    assert_stops_growing(&ticks);
}

#[tokio::test]
async fn cancel_kills_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let ticks = dir.path().join("ticks");
    let c = call("tree", json!({"file": ticks}), dir.path());
    let out = dir.path().join("step.1.log");
    let (stop, cancel) = oneshot::channel();
    let task = tokio::spawn(async move {
        execute(
            &c,
            &Output::file(&out),
            Duration::from_secs(60),
            &Masker::default(),
            cancel,
            Arc::new(|_| {}),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(1500)).await;
    stop.send(()).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(8), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(failure(&ended.outcome).0, FailReason::Cancelled);
    assert_stops_growing(&ticks);
}

/// An agent step keeps the server open between its calls (ADR-018): one
/// process answers them all, until it is gone.
#[tokio::test]
async fn a_session_serves_several_calls() {
    let dir = tempfile::tempdir().unwrap();
    let c = call("count", json!({}), dir.path());
    let out = Output::file(dir.path().join("calls.log"));
    let mut file = out.create().await.unwrap();
    let (_keep, mut cancel) = oneshot::channel();
    let masker = Masker::default();
    let deadline = Deadline::after(Duration::from_secs(20));
    let session = Session::start(
        &c,
        &mut file,
        &masker,
        deadline,
        &mut cancel,
        Arc::new(|_| {}),
    )
    .await
    .unwrap();
    let count = session
        .tools()
        .into_iter()
        .find(|t| t.name == "count")
        .unwrap();
    assert_eq!(count.read_only, Some(true));
    assert_eq!(count.input_schema, json!({"type": "object"}));

    let mut session = Some(session);
    for n in 1..=2 {
        let s = session.take().unwrap();
        let args = serde_json::Map::new();
        let (ended, s) = s
            .call("count", args, &mut file, &masker, deadline, &mut cancel)
            .await;
        assert_eq!(outputs(&ended.outcome)["count"], n);
        assert_eq!(ended.read_only, Some(true));
        session = s;
    }
    // A tool it does not have: an error, and the server stays.
    let s = session.take().unwrap();
    let args = serde_json::Map::new();
    let (ended, s) = s
        .call("nope", args, &mut file, &masker, deadline, &mut cancel)
        .await;
    let (reason, message) = failure(&ended.outcome);
    assert_eq!(reason, FailReason::ToolError);
    assert!(message.contains("no tool `nope`"), "{message}");
    // A crash ends it.
    let args = serde_json::Map::new();
    let s = s.expect("still open");
    let (ended, s) = s
        .call("crash", args, &mut file, &masker, deadline, &mut cancel)
        .await;
    assert_eq!(failure(&ended.outcome).0, FailReason::PluginCrashed);
    assert!(s.is_none());
    drop(file);
    let text = std::fs::read_to_string(dir.path().join("calls.log")).unwrap();
    assert_eq!(text.matches("$ ").count(), 1, "{text}");
    assert_eq!(text.matches("> count {}").count(), 2, "{text}");
    assert!(text.contains("dying"), "{text}");
}

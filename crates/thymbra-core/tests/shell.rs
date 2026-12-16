//! Running `plugin:shell` commands for real, with the helper program in
//! `test-helper/main.rs` (it behaves the same on every OS).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;
use thymbra_core::mask::Masker;
use thymbra_core::plugins::output::Output;
use thymbra_core::plugins::shell::{STDOUT_OUTPUT_LIMIT, ShellCommand, execute};
use thymbra_core::run::Outcome;
use thymbra_core::runlog::FailReason;
use tokio::sync::oneshot;

const HELPER: &str = env!("CARGO_BIN_EXE_thymbra-test-helper");

fn helper(args: &[&str], cwd: &Path) -> ShellCommand {
    ShellCommand {
        program: HELPER.into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        env: Vec::new(),
        cwd: cwd.to_path_buf(),
        raw_windows_arg: false,
    }
}

struct Ran {
    outcome: Outcome,
    file: String,
    took: Duration,
}

async fn run_with(cmd: &ShellCommand, dir: &Path, timeout: Duration, masker: &Masker) -> Ran {
    let out = dir.join("step.1.log");
    let (_keep, cancel) = oneshot::channel();
    let t = Instant::now();
    let outcome = execute(cmd, &Output::file(&out), timeout, masker, cancel).await;
    let took = t.elapsed();
    Ran {
        outcome,
        file: std::fs::read_to_string(&out).unwrap_or_default(),
        took,
    }
}

async fn run(args: &[&str]) -> (Ran, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let r = run_with(
        &helper(args, dir.path()),
        dir.path(),
        Duration::from_secs(20),
        &Masker::default(),
    )
    .await;
    (r, dir)
}

fn outputs(o: &Outcome) -> &thymbra_core::runlog::Values {
    match o {
        Outcome::Succeeded { outputs, .. } => outputs,
        other => panic!("not succeeded: {other:?}"),
    }
}

fn failure(o: &Outcome) -> (FailReason, &str) {
    match o {
        Outcome::Failed { reason, message } => (*reason, message),
        other => panic!("not failed: {other:?}"),
    }
}

#[tokio::test]
async fn arguments_arrive_one_by_one() {
    let tricky = r#"hello Laz "the" O'Brien; rm -rf / $HOME *"#;
    let (r, _dir) = run(&["args", tricky, "two words", ""]).await;
    let out = outputs(&r.outcome);
    assert_eq!(out["exit_code"], json!(0));
    assert_eq!(out["stdout"], json!(format!("[{tricky}]\n[two words]\n[]")));
    let Outcome::Succeeded { output_file, .. } = &r.outcome else {
        unreachable!()
    };
    assert_eq!(output_file.as_deref(), Some("step.1.log"));
    // The file starts with the command line, then the output.
    assert!(r.file.starts_with("$ "), "{}", r.file);
    assert!(r.file.contains("[two words]\n"), "{}", r.file);
}

#[tokio::test]
async fn env_and_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = helper(&["env", "THYMBRA_TEST_VALUE"], dir.path());
    cmd.env.push(("THYMBRA_TEST_VALUE".into(), "v 1".into()));
    let r = run_with(
        &cmd,
        dir.path(),
        Duration::from_secs(20),
        &Masker::default(),
    )
    .await;
    assert_eq!(outputs(&r.outcome)["stdout"], json!("v 1"));

    let r = run_with(
        &helper(&["cwd"], dir.path()),
        dir.path(),
        Duration::from_secs(20),
        &Masker::default(),
    )
    .await;
    let printed = PathBuf::from(outputs(&r.outcome)["stdout"].as_str().unwrap());
    assert_eq!(
        printed.canonicalize().unwrap(),
        dir.path().canonicalize().unwrap()
    );
}

#[tokio::test]
async fn a_non_zero_exit_code_fails() {
    let (r, _dir) = run(&["exit", "3"]).await;
    let (reason, message) = failure(&r.outcome);
    assert_eq!(reason, FailReason::ToolError);
    assert!(message.contains("exited with code 3"), "{message}");
    // stderr is in the file too.
    assert!(r.file.contains("bye\n"), "{}", r.file);
}

#[tokio::test]
async fn a_missing_program_fails() {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = helper(&[], dir.path());
    cmd.program = "thymbra-no-such-program".into();
    let r = run_with(
        &cmd,
        dir.path(),
        Duration::from_secs(20),
        &Masker::default(),
    )
    .await;
    let (reason, message) = failure(&r.outcome);
    assert_eq!(reason, FailReason::ToolError);
    assert!(
        message.contains("cannot start `thymbra-no-such-program`"),
        "{message}"
    );
}

#[tokio::test]
async fn output_is_kept_in_order_and_long_stdout_only_in_the_file() {
    let (r, _dir) = run(&["lines", "2000"]).await;
    assert!(r.file.ends_with("line 1999\nline 2000\n"));
    assert_eq!(r.file.lines().count(), 2001);

    let n = &(STDOUT_OUTPUT_LIMIT + 10).to_string();
    let (r, _dir) = run(&["bytes", n]).await;
    let out = outputs(&r.outcome);
    assert!(out.get("stdout").is_none(), "too long for outputs");
    assert_eq!(out["exit_code"], json!(0));
    assert!(r.file.len() > STDOUT_OUTPUT_LIMIT);
}

#[tokio::test]
async fn invalid_utf8_is_replaced() {
    let (r, _dir) = run(&["bad-utf8"]).await;
    assert_eq!(
        outputs(&r.outcome)["stdout"],
        json!("ok \u{fffd}\u{fffd} end")
    );
}

#[tokio::test]
async fn secrets_are_masked_in_the_file_and_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = helper(&["env", "TOK"], dir.path());
    cmd.env.push(("TOK".into(), "s3cr3t-v".into()));
    let r = run_with(
        &cmd,
        dir.path(),
        Duration::from_secs(20),
        &Masker::new(["s3cr3t-v"]),
    )
    .await;
    assert_eq!(outputs(&r.outcome)["stdout"], json!("***"));
    assert!(!r.file.contains("s3cr3t-v"));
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
    let cmd = helper(&["tree", ticks.to_str().unwrap()], dir.path());
    let r = run_with(&cmd, dir.path(), Duration::from_secs(1), &Masker::default()).await;
    let (reason, _) = failure(&r.outcome);
    assert_eq!(reason, FailReason::Timeout);
    assert!(r.took < Duration::from_secs(8), "took {:?}", r.took);
    assert!(r.file.contains("started"), "{}", r.file);
    assert!(ticks.exists(), "the grandchild never ran");
    assert_stops_growing(&ticks);
}

#[tokio::test]
async fn cancel_kills_the_whole_tree() {
    let dir = tempfile::tempdir().unwrap();
    let ticks = dir.path().join("ticks");
    let cmd = helper(&["tree", ticks.to_str().unwrap()], dir.path());
    let out = dir.path().join("step.1.log");
    let (stop, cancel) = oneshot::channel();
    let task = tokio::spawn(async move {
        execute(
            &cmd,
            &Output::file(&out),
            Duration::from_secs(60),
            &Masker::default(),
            cancel,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(800)).await;
    stop.send(()).unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(8), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(failure(&outcome).0, FailReason::Cancelled);
    assert_stops_growing(&ticks);
}

#[tokio::test]
async fn shell_true_uses_the_system_shell() {
    let dir = tempfile::tempdir().unwrap();
    let text = if cfg!(windows) {
        "echo one& echo two"
    } else {
        "echo one; echo two"
    };
    let cmd = ShellCommand {
        program: if cfg!(windows) { "cmd" } else { "sh" }.into(),
        args: vec![if cfg!(windows) { "/C" } else { "-c" }.into(), text.into()],
        env: Vec::new(),
        cwd: dir.path().to_path_buf(),
        raw_windows_arg: cfg!(windows),
    };
    let r = run_with(
        &cmd,
        dir.path(),
        Duration::from_secs(20),
        &Masker::default(),
    )
    .await;
    let stdout = outputs(&r.outcome)["stdout"]
        .as_str()
        .unwrap()
        .replace(' ', "");
    assert_eq!(stdout, "one\ntwo");
}

//! `plugin:git` and `git.auto_commit` with the real `git` program, in
//! temporary repositories (a bare one stands in for the remote).

#[path = "support/git.rs"]
mod git_support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use git_support::{git, repo};
use serde_json::json;
use thymbra_core::mask::Masker;
use thymbra_core::plugins::git::{Action, DEFAULT_USERNAME, GitCall, auto_commit, execute};
use thymbra_core::plugins::output::Output;
use thymbra_core::run::Outcome;
use thymbra_core::runlog::{FailReason, Values};
use tokio::sync::oneshot;

/// `repo` with a bare `remote.git` next to it as `origin`.
fn with_remote(base: &Path, repo: &Path) -> PathBuf {
    let remote = base.join("remote.git");
    git(
        base,
        &["init", "--quiet", "--bare", "-b", "main", "remote.git"],
    );
    git(repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    remote
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn commit(message: &str, paths: &[&str]) -> Action {
    Action::Commit {
        message: message.into(),
        paths: paths.iter().map(|p| p.to_string()).collect(),
    }
}

fn push(remote: Option<&str>, branch: Option<&str>, token: Option<&str>) -> Action {
    Action::Push {
        remote: remote.map(str::to_string),
        branch: branch.map(str::to_string),
        token: token.map(str::to_string),
        username: DEFAULT_USERNAME.into(),
    }
}

struct Ran {
    outcome: Outcome,
    /// The step's output file.
    file: String,
}

async fn run(repo: &Path, action: Action, masker: &Masker) -> Ran {
    let out = repo.parent().unwrap().join("step.1.log");
    let (_keep, cancel) = oneshot::channel();
    let call = GitCall {
        repo: repo.to_path_buf(),
        action,
    };
    let outcome = execute(
        &call,
        &Output::file(&out),
        Duration::from_secs(60),
        masker,
        cancel,
    )
    .await;
    Ran {
        outcome,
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
        Outcome::Failed { reason, message } => (*reason, message),
        other => panic!("not failed: {other:?}"),
    }
}

#[tokio::test]
async fn commit_and_nothing_to_commit() {
    let dir = tempfile::tempdir().unwrap();
    let r = repo(&dir.path().join("r"));
    write(&r.join("notes/today.md"), "hello\n");

    let ran = run(&r, commit("Notes of today", &["."]), &Masker::default()).await;
    let out = outputs(&ran.outcome);
    assert_eq!(out["committed"], json!(true));
    assert_eq!(out["commit"], json!(git(&r, &["rev-parse", "HEAD"])));
    assert_eq!(git(&r, &["log", "--format=%s"]), "Notes of today");
    assert_eq!(git(&r, &["status", "--porcelain"]), "");
    assert!(
        ran.file.contains("$ git add --all -- ':(literal).'"),
        "{}",
        ran.file
    );
    let Outcome::Succeeded { output_file, .. } = &ran.outcome else {
        unreachable!()
    };
    assert_eq!(output_file.as_deref(), Some("step.1.log"));

    let again = run(&r, commit("Again", &["."]), &Masker::default()).await;
    assert_eq!(outputs(&again.outcome), &{
        let mut v = Values::new();
        v.insert("committed".into(), json!(false));
        v
    });
    assert_eq!(git(&r, &["rev-list", "--count", "HEAD"]), "1");
}

#[tokio::test]
async fn a_commit_takes_only_its_paths() {
    let dir = tempfile::tempdir().unwrap();
    let r = repo(&dir.path().join("r"));
    write(&r.join("a.md"), "a\n");
    write(&r.join("b.md"), "b\n");
    write(&r.join("staged.md"), "s\n");
    // Staged by the user, outside the step's paths: it stays staged.
    git(&r, &["add", "staged.md"]);
    // The workspace's state folder never goes in, even when not ignored.
    write(&r.join(".thymbra/lock"), "");
    write(&r.join("sub/.thymbra/x"), "");

    let ran = run(&r, commit("Only a", &["a.md"]), &Masker::default()).await;
    assert_eq!(outputs(&ran.outcome)["committed"], json!(true));
    assert_eq!(
        git(&r, &["show", "--format=", "--name-only", "HEAD"]),
        "a.md"
    );
    assert_eq!(git(&r, &["diff", "--cached", "--name-only"]), "staged.md");

    // The rest: `.thymbra/` at the top stays out; deeper ones are ordinary.
    let ran = run(&r, commit("The rest", &["."]), &Masker::default()).await;
    assert_eq!(outputs(&ran.outcome)["committed"], json!(true));
    let files = git(&r, &["ls-files"]);
    assert!(!files.contains(".thymbra/lock"), "{files}");
    assert!(files.contains("sub/.thymbra/x"), "{files}");
    assert!(
        files.contains("b.md") && files.contains("staged.md"),
        "{files}"
    );
}

#[tokio::test]
async fn paths_are_literal() {
    let dir = tempfile::tempdir().unwrap();
    let r = repo(&dir.path().join("r"));
    write(&r.join("a.md"), "a\n");
    write(&r.join("b.md"), "b\n");
    // A pattern matches nothing: there is no file named `*.md`.
    let ran = run(&r, commit("Pattern", &["*.md"]), &Masker::default()).await;
    let (reason, message) = failure(&ran.outcome);
    assert_eq!(reason, FailReason::ToolError);
    assert!(
        message.starts_with("`git add` exited with code"),
        "{message}"
    );
}

#[tokio::test]
async fn push_to_the_remote() {
    let dir = tempfile::tempdir().unwrap();
    let r = repo(&dir.path().join("r"));
    let remote = with_remote(dir.path(), &r);
    write(&r.join("a.md"), "a\n");
    let ran = run(&r, commit("First", &["."]), &Masker::default()).await;
    let head = outputs(&ran.outcome)["commit"].clone();

    // No upstream yet: the current branch goes to `origin`.
    let ran = run(&r, push(None, None, None), &Masker::default()).await;
    let out = outputs(&ran.outcome);
    assert_eq!(out["remote"], json!("origin"));
    assert_eq!(out["branch"], json!("main"));
    assert_eq!(json!(git(&remote, &["rev-parse", "main"])), head);
    assert!(ran.file.contains("$ git push origin main"), "{}", ran.file);

    // Named, to another branch name.
    git(&r, &["branch", "side"]);
    let ran = run(
        &r,
        push(Some("origin"), Some("side"), None),
        &Masker::default(),
    )
    .await;
    assert_eq!(outputs(&ran.outcome)["branch"], json!("side"));
    assert_eq!(json!(git(&remote, &["rev-parse", "side"])), head);
}

#[tokio::test]
async fn failures_say_why() {
    let dir = tempfile::tempdir().unwrap();
    // Not a repository.
    let plain = dir.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let ran = run(&plain, commit("m", &["."]), &Masker::default()).await;
    let (reason, message) = failure(&ran.outcome);
    assert_eq!(reason, FailReason::ToolError);
    assert!(
        message.starts_with("`git add` exited with code 128: fatal: not a git repository"),
        "{message}"
    );

    // No remote.
    let r = repo(&dir.path().join("r"));
    write(&r.join("a.md"), "a\n");
    run(&r, commit("First", &["."]), &Masker::default()).await;
    let ran = run(&r, push(None, None, None), &Masker::default()).await;
    let (_, message) = failure(&ran.outcome);
    assert!(
        message.starts_with("`git push` exited with code"),
        "{message}"
    );

    // A detached HEAD has no branch to push.
    git(&r, &["checkout", "--quiet", "--detach"]);
    let ran = run(&r, push(None, None, None), &Masker::default()).await;
    assert_eq!(
        failure(&ran.outcome).1,
        "HEAD is not on a branch; give `with.branch`"
    );
}

#[tokio::test]
async fn a_token_needs_an_https_remote_and_stays_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let r = repo(&dir.path().join("r"));
    with_remote(dir.path(), &r);
    write(&r.join("a.md"), "a\n");
    run(&r, commit("First", &["."]), &Masker::default()).await;
    let masker = Masker::new(["tok-s3cret".to_string()]);
    let ran = run(&r, push(None, Some("main"), Some("tok-s3cret")), &masker).await;
    let (reason, message) = failure(&ran.outcome);
    assert_eq!(reason, FailReason::ToolError);
    assert_eq!(
        message,
        "`token` works only with an https:// remote, and `origin` is not one"
    );
    assert!(!ran.file.contains("tok-s3cret"), "{}", ran.file);
}

#[tokio::test]
async fn auto_commit_commits_the_workspace_and_pushes() {
    let dir = tempfile::tempdir().unwrap();
    let r = repo(&dir.path().join("r"));
    let remote = with_remote(dir.path(), &r);
    let ws = r.join("ws");
    write(&ws.join("runs/one.md"), "run\n");
    write(&ws.join(".thymbra/lock"), "");
    write(&r.join("outside.md"), "not the workspace's\n");
    let t = Duration::from_secs(60);

    let id = auto_commit(&ws, "Thymbra: one succeeded", false, t, &Masker::default())
        .await
        .unwrap()
        .expect("a commit");
    assert_eq!(id, git(&r, &["rev-parse", "HEAD"]));
    assert_eq!(git(&r, &["ls-files"]), "ws/runs/one.md");
    assert_eq!(
        auto_commit(&ws, "nothing", false, t, &Masker::default()).await,
        Ok(None)
    );

    // With `push`: the branch goes to its upstream, also when nothing changed.
    git(&r, &["push", "--quiet", "-u", "origin", "main"]);
    write(&ws.join("runs/two.md"), "run\n");
    let id = auto_commit(&ws, "Thymbra: two failed", true, t, &Masker::default())
        .await
        .unwrap()
        .expect("a commit");
    assert_eq!(git(&remote, &["rev-parse", "main"]), id);
    assert_eq!(
        auto_commit(&ws, "nothing", true, t, &Masker::default()).await,
        Ok(None)
    );
}

#[tokio::test]
async fn auto_commit_outside_a_repository() {
    let dir = tempfile::tempdir().unwrap();
    let err = auto_commit(
        dir.path(),
        "m",
        false,
        Duration::from_secs(60),
        &Masker::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err,
        "the workspace is not in a git repository: run `git init` there, or set `auto_commit = \"off\"`"
    );

    // A push without an upstream fails after the commit.
    let r = repo(&dir.path().join("r"));
    write(&r.join("a.md"), "a\n");
    let err = auto_commit(&r, "m", true, Duration::from_secs(60), &Masker::default())
        .await
        .unwrap_err();
    assert!(err.starts_with("`git push` exited with code"), "{err}");
    assert_eq!(git(&r, &["rev-list", "--count", "HEAD"]), "1");
}

/// By hand: one real push over HTTPS with a token, to the repository in
/// `THYMBRA_TEST_PUSH_URL` (e.g. `https://github.com/<you>/<repo>.git`) with
/// the token in `THYMBRA_TEST_PUSH_TOKEN` (allowed to write contents). It
/// pushes one commit to a new branch `thymbra-test-<time>`; delete it after.
/// No credential helper takes part, so only the token can let it in.
#[tokio::test]
#[ignore = "pushes to a real repository: set THYMBRA_TEST_PUSH_URL and THYMBRA_TEST_PUSH_TOKEN"]
async fn a_real_https_push_with_a_token() {
    let (Ok(url), Ok(token)) = (
        std::env::var("THYMBRA_TEST_PUSH_URL"),
        std::env::var("THYMBRA_TEST_PUSH_TOKEN"),
    ) else {
        panic!("set THYMBRA_TEST_PUSH_URL and THYMBRA_TEST_PUSH_TOKEN");
    };
    let dir = tempfile::tempdir().unwrap();
    let r = repo(&dir.path().join("r"));
    // An empty value clears the helpers of the user's and the system's
    // settings (Git Credential Manager, osxkeychain, …).
    git(&r, &["config", "credential.helper", ""]);
    git(&r, &["remote", "add", "origin", &url]);
    let branch = format!(
        "thymbra-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    );
    git(&r, &["checkout", "--quiet", "-b", &branch]);
    write(&r.join("thymbra-test.md"), "A test push from Thymbra.\n");
    run(
        &r,
        commit("Thymbra: a test push", &["."]),
        &Masker::default(),
    )
    .await;

    let masker = Masker::new([token.clone()]);
    let ran = run(&r, push(None, None, Some(&token)), &masker).await;
    assert!(!ran.file.contains(&token), "{}", ran.file);
    let out = outputs(&ran.outcome);
    assert_eq!(out["branch"], json!(branch));
    println!("pushed {branch}; delete it from the repository");
}

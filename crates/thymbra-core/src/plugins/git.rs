//! `plugin:git` and `git.auto_commit` (ADR-009): commits and pushes with the
//! system's `git` program, so the user's git settings, hooks, SSH keys and
//! credential helpers (macOS Keychain, Git Credential Manager) apply.
//!
//! - [`check_with`]: the validator's part, the shape of `with`.
//! - [`prepare`]: fills in `${{ … }}` and finds the repository folder, which
//!   must be inside the capabilities' `write` (ADR-004).
//! - [`execute`]: runs the git commands of one step attempt, one after
//!   another, into the step's output file.
//! - [`auto_commit`]: the commit (and push) after a run ended.
//!
//! git never asks for anything: it has no terminal (`GIT_TERMINAL_PROMPT=0`,
//! `GCM_INTERACTIVE=never`, `SSH_ASKPASS_REQUIRE=never`), so a push without
//! credentials fails instead of waiting. A `token` reaches git through the
//! environment, never the command line, which other programs can see
//! (ADR-008).

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use indexmap::IndexMap;
use serde_json::Value;
use tokio::fs::File;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::oneshot;

use super::shell::{Exit, PrepareError, Ran, ShellCommand, run_program};
use super::{WithProblem, fill, is_literal};
use crate::interp::Reference;
use crate::mask::Masker;
use crate::procedure::Step;
use crate::run::Outcome;
use crate::runlog::{FailReason, Values};
use crate::workspace::STATE_DIR;

const COMMIT_KEYS: [&str; 4] = ["action", "repo", "message", "paths"];
const PUSH_KEYS: [&str; 6] = ["action", "repo", "remote", "branch", "token", "username"];
const ALL_KEYS: [&str; 8] = [
    "action", "repo", "message", "paths", "remote", "branch", "token", "username",
];
/// The user name sent with a `token`; GitHub accepts any name with a token.
pub const DEFAULT_USERNAME: &str = "x-access-token";

/// What a step does.
#[derive(Clone, PartialEq, Eq)]
pub enum Action {
    /// Stages `paths` (relative to the repository folder) and commits them.
    Commit { message: String, paths: Vec<String> },
    /// Pushes `branch` (default: the current one) to `remote` (default: the
    /// branch's remote, else `origin`).
    Push {
        remote: Option<String>,
        branch: Option<String>,
        /// For an `https://` remote: sent as HTTP basic auth.
        token: Option<String>,
        username: String,
    },
}

/// Leaves out the token.
impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Action::Commit { message, paths } => f
                .debug_struct("Commit")
                .field("message", message)
                .field("paths", paths)
                .finish(),
            Action::Push {
                remote,
                branch,
                token,
                username,
            } => f
                .debug_struct("Push")
                .field("remote", remote)
                .field("branch", branch)
                .field("token", &token.as_ref().map(|_| "…"))
                .field("username", username)
                .finish(),
        }
    }
}

/// A step's git work, ready to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCall {
    /// The folder git runs in: absolute, as the user wrote it (a
    /// canonicalized Windows path, `\\?\C:\…`, confuses git).
    pub repo: PathBuf,
    pub action: Action,
}

/// What is wrong with a git step's `with`. `write` are the step's
/// capabilities' `write` paths.
pub fn check_with(with: &IndexMap<String, Value>, write: &[String]) -> Vec<WithProblem> {
    let mut out = Vec::new();
    let mut add = |key: Option<&str>, message: String| out.push(WithProblem::new(key, message));
    if write.is_empty() {
        add(
            None,
            "plugin:git works only inside the capabilities' `write`, and there is none".into(),
        );
    }
    let action = match with.get("action") {
        None => {
            add(
                None,
                "a plugin:git step needs `with.action`: `commit` or `push`".into(),
            );
            None
        }
        Some(Value::String(a)) if a == "commit" || a == "push" => Some(a.as_str()),
        Some(_) => {
            add(Some("action"), "`action` is `commit` or `push`".into());
            None
        }
    };
    // Keys of the other action, and unknown keys.
    let (ours, other): (&[&str], &str) = match action {
        Some("commit") => (&COMMIT_KEYS, "push"),
        Some(_) => (&PUSH_KEYS, "commit"),
        None => (&ALL_KEYS, ""),
    };
    for k in with.keys().filter(|k| !ours.contains(&k.as_str())) {
        let message = if ALL_KEYS.contains(&k.as_str()) {
            format!("`{k}` is for `action: {other}`")
        } else {
            format!(
                "`{k}` is not an argument of plugin:git; it takes {}",
                list(ours)
            )
        };
        add(Some(k), message);
    }
    if action == Some("commit") && !with.contains_key("message") {
        add(None, "`action: commit` needs `with.message`".into());
    }
    for k in ["repo", "message", "remote", "branch", "token", "username"] {
        match with.get(k) {
            Some(Value::String(s)) if is_literal(s) => {
                if let Err(e) = check_text(k, s) {
                    add(Some(k), e);
                }
            }
            Some(Value::String(_)) | None => {}
            Some(_) => add(Some(k), format!("`{k}` must be text")),
        }
    }
    if with.contains_key("username") && !with.contains_key("token") {
        add(Some("username"), "`username` goes with `token`".into());
    }
    match with.get("paths").map(paths_of) {
        Some(None) => add(Some("paths"), "`paths` is a path or a list of paths".into()),
        Some(Some(paths)) => {
            if paths.is_empty() {
                add(Some("paths"), "`paths` is empty".into());
            }
            for p in paths.into_iter().filter(|p| is_literal(p)) {
                if let Err(e) = check_path(p) {
                    add(Some("paths"), e);
                }
            }
        }
        None => {}
    }
    out
}

/// `a`, `b`, `c` in backticks.
fn list(keys: &[&str]) -> String {
    keys.iter()
        .map(|k| format!("`{k}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `paths` as a list: one path or a list of them.
fn paths_of(v: &Value) -> Option<Vec<&str>> {
    match v {
        Value::String(s) => Some(vec![s]),
        Value::Array(a) => a.iter().map(Value::as_str).collect(),
        _ => None,
    }
}

/// A text argument's value, checked once it is known.
fn check_text(key: &str, value: &str) -> Result<(), String> {
    match key {
        "message" if value.trim().is_empty() => Err("`message` is empty".into()),
        // git would read them as options.
        "remote" | "branch" if value.is_empty() || value.starts_with('-') => {
            Err(format!("`{key}` is not a valid name: `{value}`"))
        }
        _ => Ok(()),
    }
}

/// A path to commit stays inside the repository folder: it is relative and
/// has no `..`. (git reads it literally: no patterns, no `:/`.)
fn check_path(p: &str) -> Result<(), String> {
    let path = Path::new(p);
    let inside = !p.is_empty()
        && !path.has_root()
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if inside {
        Ok(())
    } else {
        Err(format!(
            "`{p}` is not a path inside the repository folder: give a relative path without `..`"
        ))
    }
}

/// The git work of `step`. `write` are its capabilities' `write` paths;
/// `home` expands a leading `~`; relative paths are taken from `workspace`,
/// which is also the default repository folder.
pub fn prepare(
    step: &Step,
    write: &[String],
    lookup: &dyn Fn(&Reference) -> Option<String>,
    home: Option<&Path>,
    workspace: &Path,
) -> Result<GitCall, PrepareError> {
    let invalid = PrepareError::Invalid;
    let text = |key: &str| -> Result<Option<String>, PrepareError> {
        let value = match step.with.get(key) {
            None => return Ok(None),
            Some(Value::String(s)) => fill(s, lookup)?,
            Some(_) => return Err(invalid(format!("`{key}` must be text"))),
        };
        check_text(key, &value).map_err(invalid)?;
        Ok(Some(value))
    };
    let repo = match text("repo")? {
        Some(r) => resolve(&r, home, workspace),
        None => workspace.to_path_buf(),
    };
    check_write(&repo, write, home, workspace).map_err(invalid)?;
    let action = match text("action")?.as_deref() {
        Some("commit") => {
            let message = text("message")?
                .ok_or_else(|| invalid("`action: commit` needs `with.message`".into()))?;
            let paths: Vec<String> = match step.with.get("paths") {
                None => vec![".".to_string()],
                Some(v) => paths_of(v)
                    .ok_or_else(|| invalid("`paths` is a path or a list of paths".into()))?
                    .into_iter()
                    .map(|p| fill(p, lookup))
                    .collect::<Result<_, _>>()?,
            };
            if paths.is_empty() {
                return Err(invalid("`paths` is empty".into()));
            }
            for p in &paths {
                check_path(p).map_err(invalid)?;
            }
            Action::Commit { message, paths }
        }
        Some("push") => Action::Push {
            remote: text("remote")?,
            branch: text("branch")?,
            token: text("token")?,
            username: text("username")?.unwrap_or_else(|| DEFAULT_USERNAME.into()),
        },
        _ => return Err(invalid("`action` is `commit` or `push`".into())),
    };
    Ok(GitCall { repo, action })
}

/// `path` with a leading `~` expanded; a relative path is taken from
/// `workspace`.
fn resolve(path: &str, home: Option<&Path>, workspace: &Path) -> PathBuf {
    let expanded = match (home, path.strip_prefix('~')) {
        (Some(h), Some("")) => h.to_path_buf(),
        (Some(h), Some(rest)) if rest.starts_with(['/', '\\']) => h.join(&rest[1..]),
        _ => PathBuf::from(path),
    };
    if expanded.is_absolute() {
        expanded
    } else {
        workspace.join(expanded)
    }
}

/// `repo` is one of the `write` folders or inside one. Compared after
/// resolving links and `..`, so a path cannot step out of its folder.
fn check_write(
    repo: &Path,
    write: &[String],
    home: Option<&Path>,
    workspace: &Path,
) -> Result<(), String> {
    let real = repo
        .canonicalize()
        .map_err(|e| format!("cannot open the repository folder {}: {e}", repo.display()))?;
    let allowed = write.iter().any(|w| {
        resolve(w, home, workspace)
            .canonicalize()
            .is_ok_and(|w| real.starts_with(w))
    });
    if allowed {
        Ok(())
    } else {
        Err(format!(
            "the repository folder {} is not inside the capabilities' `write`",
            repo.display()
        ))
    }
}

/// Runs git commands in one folder, one after another, into one output,
/// within one deadline.
struct Git<'a> {
    repo: &'a Path,
    out: &'a mut (dyn AsyncWrite + Unpin + Send),
    deadline: tokio::time::Instant,
    /// For the message when the deadline passes.
    timeout: Duration,
    masker: &'a Masker,
    cancel: &'a mut oneshot::Receiver<()>,
    /// Added to every command's environment.
    env: Vec<(String, String)>,
}

impl Git<'_> {
    /// Runs `git <args>`. After an exit other than [`Exit::Code`] (timeout,
    /// cancelled, git missing) the caller stops: see [`run_program`].
    async fn run(&mut self, args: &[&str]) -> Ran {
        let mut env: Vec<(String, String)> = [
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GCM_INTERACTIVE", "never"),
            ("SSH_ASKPASS_REQUIRE", "never"),
            // `:(literal)` and `:(exclude)` below must work.
            ("GIT_LITERAL_PATHSPECS", "0"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        env.extend(self.env.iter().cloned());
        let cmd = ShellCommand {
            program: "git".into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            env,
            cwd: self.repo.to_path_buf(),
            raw_windows_arg: false,
        };
        run_program(&cmd, self.out, self.deadline, self.masker, self.cancel).await
    }

    /// Runs `git <args>`; any exit but code 0 is an error.
    async fn ok(&mut self, args: &[&str]) -> Result<Ran, (FailReason, String)> {
        let ran = self.run(args).await;
        match ran.exit {
            Exit::Code(0) => Ok(ran),
            _ => Err(self.failure(args, &ran)),
        }
    }

    /// Why `git <args>` failed, with git's last line, which usually says why.
    fn failure(&self, args: &[&str], ran: &Ran) -> (FailReason, String) {
        let name = format!("git {}", args.first().copied().unwrap_or_default());
        let (reason, mut message) = ran.exit.failure(&name, self.timeout);
        match (&ran.exit, &ran.last_line) {
            (Exit::Code(_), Some(line)) => message = format!("{message}: {line}"),
            (Exit::NotStarted(_), _) => message.push_str("; is git installed?"),
            _ => {}
        }
        (reason, message)
    }

    /// Stages and commits `paths`; gives the new commit's id, `None` when
    /// nothing changed.
    async fn commit(
        &mut self,
        message: &str,
        paths: &[String],
    ) -> Result<Option<String>, (FailReason, String)> {
        // Paths are read as paths: no patterns, no `:/` for the repository's
        // top. The workspace's state folder never goes into history.
        let mut pathspecs: Vec<String> = paths.iter().map(|p| format!(":(literal){p}")).collect();
        pathspecs.push(format!(":(exclude){STATE_DIR}"));
        let with_paths = |args: &[&str]| -> Vec<String> {
            let mut v: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            v.push("--".into());
            v.extend(pathspecs.iter().cloned());
            v
        };
        let add = with_paths(&["add", "--all"]);
        self.ok(&strs(&add)).await?;
        let diff = with_paths(&["diff", "--cached", "--quiet"]);
        let ran = self.run(&strs(&diff)).await;
        match ran.exit {
            Exit::Code(0) => return Ok(None),
            Exit::Code(1) => {}
            _ => return Err(self.failure(&strs(&diff), &ran)),
        }
        // With paths, `git commit` takes only them, not what else is staged.
        let message = format!("--message={message}");
        let commit = with_paths(&["commit", "--quiet", &message]);
        self.ok(&strs(&commit)).await?;
        let head = self.ok(&["rev-parse", "HEAD"]).await?;
        Ok(head.stdout)
    }

    /// The first line git prints for `args`: `Ok(None)` when it exits with a
    /// code other than 0 (no such value).
    async fn value(&mut self, args: &[&str]) -> Result<Option<String>, (FailReason, String)> {
        let ran = self.run(args).await;
        match (&ran.exit, &ran.stdout) {
            (Exit::Code(0), Some(s)) if !s.trim().is_empty() => {
                Ok(s.lines().next().map(|l| l.trim().to_string()))
            }
            (Exit::Code(_), _) => Ok(None),
            _ => Err(self.failure(args, &ran)),
        }
    }
}

fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

/// Runs `call`: its git commands go to `output_file`, masked. Sending on
/// `cancel`, or dropping its sender, kills the running command.
///
/// - commit: outputs `committed` (false when nothing changed) and `commit`
///   (the new commit's id);
/// - push: outputs `remote` and `branch`;
/// - a git command that fails, or no git: `failed`, `tool_error`, with git's
///   last line; `timeout` passed: `failed`, `timeout`.
pub async fn execute(
    call: &GitCall,
    output_file: &Path,
    timeout: Duration,
    masker: &Masker,
    cancel: oneshot::Receiver<()>,
) -> Outcome {
    let failed = |(reason, message): (FailReason, String)| Outcome::Failed {
        reason,
        message: masker.mask_str(&message),
    };
    let file_name = output_file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());
    let mut file = match File::create(output_file).await {
        Ok(f) => f,
        Err(e) => {
            return failed((
                FailReason::ToolError,
                format!("cannot create {}: {e}", output_file.display()),
            ));
        }
    };
    let mut cancel = cancel;
    let mut git = Git {
        repo: &call.repo,
        out: &mut file,
        deadline: tokio::time::Instant::now() + timeout,
        timeout,
        masker,
        cancel: &mut cancel,
        env: Vec::new(),
    };
    let result = match &call.action {
        Action::Commit { message, paths } => git.commit(message, paths).await.map(|commit| {
            let mut o = Values::new();
            o.insert("committed".into(), commit.is_some().into());
            if let Some(c) = commit {
                o.insert("commit".into(), c.into());
            }
            o
        }),
        Action::Push {
            remote,
            branch,
            token,
            username,
        } => {
            push(
                &mut git,
                remote.as_deref(),
                branch.as_deref(),
                token.as_deref(),
                username,
            )
            .await
        }
    };
    let _ = file.flush().await;
    match result {
        Ok(outputs) => Outcome::Succeeded {
            outputs,
            output_file: file_name,
        },
        Err(e) => failed(e),
    }
}

/// Pushes `branch` (default: the current one) to `remote` (default: the
/// branch's remote, else `origin`), with `token` when given.
async fn push(
    git: &mut Git<'_>,
    remote: Option<&str>,
    branch: Option<&str>,
    token: Option<&str>,
    username: &str,
) -> Result<Values, (FailReason, String)> {
    let branch = match branch {
        Some(b) => b.to_string(),
        None => git
            .value(&["symbolic-ref", "--short", "--quiet", "HEAD"])
            .await?
            .ok_or((
                FailReason::ToolError,
                "HEAD is not on a branch; give `with.branch`".to_string(),
            ))?,
    };
    let remote = match remote {
        Some(r) => r.to_string(),
        None => git
            .value(&["config", "--get", &format!("branch.{branch}.remote")])
            .await?
            .unwrap_or_else(|| "origin".into()),
    };
    if let Some(token) = token {
        let url = git
            .value(&["remote", "get-url", &remote])
            .await?
            .unwrap_or_default();
        if !url.starts_with("https://") {
            return Err((
                FailReason::ToolError,
                format!("`token` works only with an https:// remote, and `{remote}` is not one"),
            ));
        }
        git.env = token_env(&url, username, token);
    }
    git.ok(&["push", &remote, &branch]).await?;
    let mut o = Values::new();
    o.insert("remote".into(), remote.into());
    o.insert("branch".into(), branch.into());
    Ok(o)
}

/// The environment that makes git send `token` to `url` as HTTP basic auth
/// (`http.<url>.extraHeader`, through `GIT_CONFIG_*`: git 2.31 or later).
fn token_env(url: &str, username: &str, token: &str) -> Vec<(String, String)> {
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{username}:{token}"));
    vec![
        ("GIT_CONFIG_COUNT".into(), "1".into()),
        ("GIT_CONFIG_KEY_0".into(), format!("http.{url}.extraHeader")),
        (
            "GIT_CONFIG_VALUE_0".into(),
            format!("Authorization: Basic {basic}"),
        ),
    ]
}

/// The commit after a run ended (`git.auto_commit = "on_run_end"`): stages
/// and commits everything in the `workspace` folder but `.thymbra/`
/// (`.gitignore` applies; what is staged elsewhere in the repository is left
/// alone), then, when
/// `push` is set, pushes the current branch to its upstream, also when
/// nothing changed (an earlier push may have failed). Gives the new commit's
/// id, `None` when nothing changed, or an error to log as a warning.
pub async fn auto_commit(
    workspace: &Path,
    message: &str,
    push: bool,
    timeout: Duration,
    masker: &Masker,
) -> Result<Option<String>, String> {
    let mut out = tokio::io::sink();
    // Nothing cancels it: the sender lives as long as this function.
    let (_keep, mut cancel) = oneshot::channel();
    let mut git = Git {
        repo: workspace,
        out: &mut out,
        deadline: tokio::time::Instant::now() + timeout,
        timeout,
        masker,
        cancel: &mut cancel,
        env: Vec::new(),
    };
    let msg = |(_, m): (FailReason, String)| masker.mask_str(&m);
    if git
        .value(&["rev-parse", "--is-inside-work-tree"])
        .await
        .map_err(msg)?
        .is_none()
    {
        return Err("the workspace is not in a git repository: run `git init` there, or set `auto_commit = \"off\"`".into());
    }
    let commit = git.commit(message, &[".".into()]).await.map_err(msg)?;
    if push {
        git.ok(&["push"]).await.map_err(msg)?;
    }
    Ok(commit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn messages(w: Value, write: &[&str]) -> Vec<String> {
        let with: IndexMap<String, Value> = serde_json::from_value(w).unwrap();
        let write: Vec<String> = write.iter().map(|s| s.to_string()).collect();
        check_with(&with, &write)
            .into_iter()
            .map(|p| p.message)
            .collect()
    }

    #[test]
    fn with_is_checked() {
        let none: Vec<String> = vec![];
        assert_eq!(
            messages(json!({"action": "commit", "message": "m"}), &["."]),
            none
        );
        assert_eq!(
            messages(
                json!({"action": "commit", "message": "${{ inputs.m }}", "paths": ["a", "b/c"]}),
                &["."]
            ),
            none
        );
        assert_eq!(
            messages(
                json!({"action": "push", "remote": "o", "branch": "main", "token": "t", "username": "u"}),
                &["."]
            ),
            none
        );
        assert_eq!(
            messages(json!({"action": "commit"}), &[]),
            [
                "plugin:git works only inside the capabilities' `write`, and there is none",
                "`action: commit` needs `with.message`",
            ]
        );
        assert_eq!(
            messages(
                json!({"action": "commit", "message": "m", "remote": "o", "x": 1}),
                &["."]
            ),
            [
                "`remote` is for `action: push`",
                "`x` is not an argument of plugin:git; it takes `action`, `repo`, `message`, `paths`",
            ]
        );
        assert_eq!(
            messages(json!({"action": "pull"}), &["."]),
            ["`action` is `commit` or `push`"]
        );
        assert_eq!(
            messages(json!({"message": "m", "x": 1}), &["."]),
            [
                "a plugin:git step needs `with.action`: `commit` or `push`",
                "`x` is not an argument of plugin:git; it takes `action`, `repo`, `message`, `paths`, `remote`, `branch`, `token`, `username`",
            ]
        );
        assert_eq!(
            messages(
                json!({"action": "push", "username": "u", "branch": 1, "remote": "-x"}),
                &["."]
            ),
            [
                "`remote` is not a valid name: `-x`",
                "`branch` must be text",
                "`username` goes with `token`",
            ]
        );
        assert_eq!(
            messages(
                json!({"action": "commit", "message": " ", "paths": [1]}),
                &["."]
            ),
            ["`message` is empty", "`paths` is a path or a list of paths"]
        );
        assert_eq!(
            messages(
                json!({"action": "commit", "message": "m", "paths": []}),
                &["."]
            ),
            ["`paths` is empty"]
        );
        assert_eq!(
            messages(
                json!({"action": "commit", "message": "m", "paths": ["../x", "/etc"]}),
                &["."]
            ),
            [
                "`../x` is not a path inside the repository folder: give a relative path without `..`",
                "`/etc` is not a path inside the repository folder: give a relative path without `..`",
            ]
        );
    }

    #[test]
    fn the_token_goes_into_the_environment() {
        let env = token_env("https://example.com/r.git", "x-access-token", "s3cret");
        assert_eq!(env[0], ("GIT_CONFIG_COUNT".into(), "1".into()));
        assert_eq!(env[1].1, "http.https://example.com/r.git.extraHeader");
        // base64("x-access-token:s3cret")
        assert_eq!(
            env[2].1,
            "Authorization: Basic eC1hY2Nlc3MtdG9rZW46czNjcmV0"
        );
    }

    #[test]
    fn paths_resolve_from_the_workspace() {
        let ws = Path::new("/ws");
        let home = Path::new("/home/laz");
        assert_eq!(resolve(".", Some(home), ws), Path::new("/ws/."));
        assert_eq!(
            resolve("~/notes", Some(home), ws),
            Path::new("/home/laz/notes")
        );
        assert_eq!(resolve("~", Some(home), ws), home);
        assert_eq!(resolve("~x", Some(home), ws), Path::new("/ws/~x"));
        if cfg!(unix) {
            assert_eq!(resolve("/srv/repo", Some(home), ws), Path::new("/srv/repo"));
        }
    }

    #[test]
    fn paths_stay_inside() {
        assert!(check_path(".").is_ok());
        assert!(check_path("notes/a.md").is_ok());
        assert!(check_path("./notes").is_ok());
        assert!(check_path("").is_err());
        assert!(check_path("a/../../b").is_err());
        assert!(check_path("/a").is_err());
        if cfg!(windows) {
            assert!(check_path("C:a").is_err());
            assert!(check_path("C:\\a").is_err());
        }
    }
}

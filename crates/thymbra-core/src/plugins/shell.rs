//! `plugin:shell`: runs a step's `run` command line (ADR-005, ADR-015,
//! `docs/spec/procedure-format.md`, *Shell steps*).
//!
//! Two parts:
//!
//! - [`prepare`] turns a step into a [`ShellCommand`]. With `shell: false`
//!   (the default) `run` is split into arguments with POSIX shell-word rules
//!   *before* `${{ … }}` values are put in, so a value always stays inside its
//!   argument, whatever characters it holds. No shell is involved. With
//!   `shell: true` the text goes to `sh -c` / `cmd /C` unchanged.
//! - [`execute`] starts the program in its own process group (Unix) or Job
//!   Object (Windows), writes its output to the step's output file, and kills
//!   the whole process tree on timeout or cancel.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::fs::File;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

use super::{read_lines, spawn_in_group};
use crate::interp::Reference;
use crate::mask::Masker;
use crate::procedure::Step;
use crate::run::Outcome;
use crate::runlog::{FailReason, Values};

/// How much of stdout becomes `outputs.stdout`. Longer output is only in the
/// output file.
pub const STDOUT_OUTPUT_LIMIT: usize = 16 * 1024;

/// A program and its arguments, ready to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCommand {
    pub program: String,
    pub args: Vec<String>,
    /// Added to the environment the core runs with.
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    /// With `shell: true` on Windows: pass the text to `cmd /C` without the
    /// quoting Rust applies to arguments, which `cmd` does not understand.
    pub raw_windows_arg: bool,
}

impl ShellCommand {
    /// The command line for people, e.g. in the output file. Arguments with
    /// spaces or quotes are quoted.
    pub fn display(&self) -> String {
        let quote =
            |a: &str| shlex::try_quote(a).map_or_else(|_| a.to_string(), |q| q.into_owned());
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .map(quote)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PrepareError {
    #[error("`run` is empty")]
    Empty,
    #[error("`run` cannot be split into arguments: {0}")]
    Split(String),
    #[error("`${{{{ {0} }}}}` has no value in this run")]
    Missing(Reference),
    #[error("{0}")]
    Template(String),
    /// A built-in plugin's `with`, once filled in, is not what it needs.
    #[error("{0}")]
    Invalid(String),
}

/// Splits a command line into arguments with POSIX shell-word rules (quotes
/// and backslashes). A `${{ … }}` reference counts as one word part even when
/// it is written with spaces inside, so `echo ${{ inputs.x }}` is two words.
/// The references are left in the words, still to be filled in.
pub fn split_command(run: &str) -> Result<Vec<String>, PrepareError> {
    // Hide each reference behind a placeholder without spaces or quotes, let
    // the shell-word splitter run, then put the references back.
    const OPEN: char = '\u{E000}';
    const CLOSE: char = '\u{E001}';
    let mut refs: Vec<&str> = Vec::new();
    let mut hidden = String::with_capacity(run.len());
    let mut rest = run;
    while let Some(i) = rest.find("${{") {
        // `$${{` is a literal `${{`: no reference, keep the text as it is.
        if rest[..i].ends_with('$') {
            hidden.push_str(&rest[..i + 3]);
            rest = &rest[i + 3..];
            continue;
        }
        let Some(len) = rest[i..].find("}}") else {
            break; // The template parser reports this one.
        };
        hidden.push_str(&rest[..i]);
        hidden.push(OPEN);
        hidden.push_str(&refs.len().to_string());
        hidden.push(CLOSE);
        refs.push(&rest[i..i + len + 2]);
        rest = &rest[i + len + 2..];
    }
    hidden.push_str(rest);

    let words = shlex::split(&hidden).ok_or_else(|| {
        PrepareError::Split("a quote is not closed, or the line ends with `\\`".into())
    })?;
    if words.is_empty() {
        return Err(PrepareError::Empty);
    }
    Ok(words
        .into_iter()
        .map(|w| {
            let mut out = String::with_capacity(w.len());
            let mut parts = w.split(OPEN);
            out.push_str(parts.next().unwrap_or_default());
            for part in parts {
                let (n, tail) = part.split_once(CLOSE).unwrap_or((part, ""));
                out.push_str(
                    n.parse::<usize>()
                        .ok()
                        .and_then(|n| refs.get(n))
                        .copied()
                        .unwrap_or(""),
                );
                out.push_str(tail);
            }
            out
        })
        .collect())
}

/// The command for `step`. `lookup` gives the value of each reference,
/// secrets included (they may only appear in `env`, the validator checks
/// that). `home` expands a leading `~`; `cwd` is where the program starts
/// (the workspace folder).
pub fn prepare(
    step: &Step,
    lookup: &dyn Fn(&Reference) -> Option<String>,
    home: Option<&Path>,
    cwd: &Path,
) -> Result<ShellCommand, PrepareError> {
    let fill = |text: &str| super::fill(text, lookup);
    let run = step.run.as_deref().unwrap_or_default();
    let env = step
        .env
        .iter()
        .map(|(k, v)| Ok((k.clone(), fill(v)?)))
        .collect::<Result<Vec<_>, PrepareError>>()?;

    if step.shell {
        if run.trim().is_empty() {
            return Err(PrepareError::Empty);
        }
        let (program, flag) = if cfg!(windows) {
            ("cmd", "/C")
        } else {
            ("sh", "-c")
        };
        return Ok(ShellCommand {
            program: program.into(),
            args: vec![flag.into(), run.into()],
            env,
            cwd: cwd.to_path_buf(),
            raw_windows_arg: cfg!(windows),
        });
    }

    let mut words = Vec::new();
    for word in split_command(run)? {
        let word = match (home, word.strip_prefix('~')) {
            (Some(home), Some("")) => home.display().to_string(),
            (Some(home), Some(rest)) if rest.starts_with('/') => {
                format!("{}{rest}", home.display())
            }
            _ => word,
        };
        words.push(fill(&word)?);
    }
    let program = words.remove(0);
    Ok(ShellCommand {
        program,
        args: words,
        env,
        cwd: cwd.to_path_buf(),
        raw_windows_arg: false,
    })
}

/// Runs `cmd`, writing its output (stdout and stderr, masked) to
/// `output_file`, whose file name becomes `output_file` in the outcome.
/// Sending on `cancel`, or dropping its sender, kills the process tree.
///
/// - exit code 0: `succeeded`, outputs `exit_code` and, if it is at most
///   [`STDOUT_OUTPUT_LIMIT`] bytes, `stdout` (without its last line break);
/// - another exit code, or the program cannot start: `failed`, `tool_error`;
/// - `timeout` passed: the tree is killed, `failed`, `timeout`;
/// - cancelled: the tree is killed, `failed`, `cancelled`.
pub async fn execute(
    cmd: &ShellCommand,
    output_file: &Path,
    timeout: Duration,
    masker: &Masker,
    cancel: oneshot::Receiver<()>,
) -> Outcome {
    let failed = |reason, message: String| Outcome::Failed {
        reason,
        message: masker.mask_str(&message),
    };
    let file_name = output_file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());

    let mut file = match File::create(output_file).await {
        Ok(f) => f,
        Err(e) => {
            return failed(
                FailReason::ToolError,
                format!("cannot create {}: {e}", output_file.display()),
            );
        }
    };
    let mut cancel = cancel;
    let deadline = tokio::time::Instant::now() + timeout;
    let ran = run_program(cmd, &mut file, deadline, masker, &mut cancel).await;
    let _ = file.flush().await;

    match ran.exit {
        Exit::Code(0) => {
            let mut outputs = Values::new();
            outputs.insert("exit_code".into(), 0.into());
            if let Some(stdout) = ran.stdout {
                outputs.insert("stdout".into(), stdout.into());
            }
            Outcome::Succeeded {
                outputs,
                output_file: file_name,
            }
        }
        exit => {
            let (reason, message) = exit.failure(&cmd.program, timeout);
            failed(reason, message)
        }
    }
}

/// How a program run by [`run_program`] ended.
#[derive(Debug)]
pub(crate) enum Exit {
    /// It could not be started.
    NotStarted(std::io::Error),
    Code(i32),
    /// Ended by a signal (Unix).
    Signal,
    WaitFailed(std::io::Error),
    /// The deadline passed; the process tree was killed.
    TimedOut,
    /// Cancelled; the process tree was killed.
    Cancelled,
}

impl Exit {
    /// The reason and message of a step that ended this way (not for code 0).
    /// `timeout` is the step's, for the message.
    pub(crate) fn failure(&self, program: &str, timeout: Duration) -> (FailReason, String) {
        match self {
            Exit::NotStarted(e) => (
                FailReason::ToolError,
                format!("cannot start `{program}`: {e}"),
            ),
            Exit::Code(code) => (
                FailReason::ToolError,
                format!("`{program}` exited with code {code}"),
            ),
            Exit::Signal => (
                FailReason::ToolError,
                format!("`{program}` was ended by a signal"),
            ),
            Exit::WaitFailed(e) => (
                FailReason::ToolError,
                format!("waiting for `{program}` failed: {e}"),
            ),
            Exit::TimedOut => (
                FailReason::Timeout,
                format!(
                    "no result within {}s; the process tree was killed",
                    timeout.as_secs()
                ),
            ),
            Exit::Cancelled => (
                FailReason::Cancelled,
                "the run was cancelled; the process tree was killed".into(),
            ),
        }
    }
}

/// What [`run_program`] saw.
#[derive(Debug)]
pub(crate) struct Ran {
    pub exit: Exit,
    /// stdout, masked, without its last line break; `None` when it is longer
    /// than [`STDOUT_OUTPUT_LIMIT`].
    pub stdout: Option<String>,
    /// The last line of output that is not blank (stdout or stderr), masked:
    /// it often says why a program failed.
    pub last_line: Option<String>,
}

/// Runs `cmd` once: writes `$ <command line>` and then its output (stdout
/// and stderr in arrival order) to `out`, all masked. Kills the process tree
/// when `deadline` passes or `cancel` fires (or its sender is dropped).
/// Several programs can share one `out`, `deadline` and `cancel`, one after
/// another; once `cancel` fired, do not run another.
pub(crate) async fn run_program(
    cmd: &ShellCommand,
    out: &mut (dyn AsyncWrite + Unpin + Send),
    deadline: tokio::time::Instant,
    masker: &Masker,
    cancel: &mut oneshot::Receiver<()>,
) -> Ran {
    let _ = out
        .write_all(
            masker
                .mask_str(&format!("$ {}\n", cmd.display()))
                .as_bytes(),
        )
        .await;
    let mut child = match spawn(cmd) {
        Ok(c) => c,
        Err(e) => {
            return Ran {
                exit: Exit::NotStarted(e),
                stdout: None,
                last_line: None,
            };
        }
    };

    // Both streams feed one channel; lines go to `out` in arrival order.
    let (tx, mut rx) = mpsc::channel::<(bool, String)>(256);
    let mut readers = Vec::new();
    if let Some(o) = child.stdout().take() {
        readers.push(tokio::spawn(read_lines(o, true, tx.clone())));
    }
    if let Some(e) = child.stderr().take() {
        readers.push(tokio::spawn(read_lines(e, false, tx.clone())));
    }
    drop(tx);

    let mut stdout = String::new();
    let mut stdout_too_long = false;
    let mut last_line = None;
    let mut write_line = |is_stdout: bool, line: String, buf: &mut Vec<u8>| {
        let line = masker.mask_str(&line);
        buf.extend_from_slice(line.as_bytes());
        buf.push(b'\n');
        if !line.trim().is_empty() {
            last_line = Some(line.trim().to_string());
        }
        if is_stdout && !stdout_too_long {
            stdout.push_str(&line);
            stdout.push('\n');
            stdout_too_long = stdout.len() > STDOUT_OUTPUT_LIMIT + 1;
        }
    };

    let sleep = tokio::time::sleep_until(deadline);
    tokio::pin!(sleep);
    let mut buf = Vec::new();
    let exit = loop {
        tokio::select! {
            line = rx.recv() => match line {
                Some((is_stdout, line)) => {
                    write_line(is_stdout, line, &mut buf);
                    let _ = out.write_all(&buf).await;
                    buf.clear();
                }
                // Both streams closed: wait for the exit below.
                None => break None,
            },
            status = child.wait() => break Some(exited(status)),
            _ = &mut sleep => break Some(Exit::TimedOut),
            _ = &mut *cancel => break Some(Exit::Cancelled),
        }
    };
    let exit = match exit {
        Some(exit) => exit,
        None => tokio::select! {
            status = child.wait() => exited(status),
            _ = &mut sleep => Exit::TimedOut,
            _ = &mut *cancel => Exit::Cancelled,
        },
    };
    if matches!(exit, Exit::TimedOut | Exit::Cancelled) {
        // Kill the group / job, not just the program (ADR-005).
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    // The rest of the output. A process that left a child behind holding the
    // pipe open does not keep the step going for more than a moment.
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some((is_stdout, line)) = rx.recv().await {
            write_line(is_stdout, line, &mut buf);
        }
    })
    .await;
    for r in readers {
        r.abort();
    }
    let _ = out.write_all(&buf).await;
    if stdout.ends_with('\n') {
        stdout.pop();
    }
    Ran {
        exit,
        stdout: (!stdout_too_long).then_some(stdout),
        last_line,
    }
}

fn exited(status: std::io::Result<std::process::ExitStatus>) -> Exit {
    match status {
        Ok(s) => s.code().map_or(Exit::Signal, Exit::Code),
        Err(e) => Exit::WaitFailed(e),
    }
}

/// Starts the program in its own process group (Unix) or Job Object (Windows),
/// so that killing it reaches its children too.
fn spawn(cmd: &ShellCommand) -> std::io::Result<Box<dyn process_wrap::tokio::ChildWrapper>> {
    let mut c = tokio::process::Command::new(&cmd.program);
    #[cfg(windows)]
    if cmd.raw_windows_arg {
        // `cmd /C <text>`: `cmd` parses the text itself.
        c.arg(&cmd.args[0]).raw_arg(&cmd.args[1]);
    } else {
        c.args(&cmd.args);
    }
    #[cfg(not(windows))]
    c.args(&cmd.args);
    c.envs(cmd.env.iter().map(|(k, v)| (k, v)))
        .current_dir(&cmd.cwd)
        .stdin(Stdio::null());
    spawn_in_group(c)
}

#[cfg(test)]
mod tests;

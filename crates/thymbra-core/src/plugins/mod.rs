//! Plugins (ADR-005). Built in: [`shell`], [`http`], [`notify`] (with
//! [`webhook`], the workspace's webhook channel) and [`git`] (also
//! `git.auto_commit`).
//! External plugins are MCP servers in `plugins/<id>/` with a manifest
//! ([`manifest`]); [`mcp`] runs their steps, once a person trusted the plugin
//! ([`trust`]). Every plugin step writes its output through [`output`]: to
//! its file and, line by line, to the live view. An agent calls built-in
//! plugins during its step through `call_tool` ([`call`], ADR-018).

pub mod call;
pub mod git;
pub mod http;
pub mod manifest;
pub mod mcp;
pub mod notify;
pub mod output;
pub mod shell;
pub mod trust;
pub mod webhook;

use std::process::Stdio;

use serde_json::Value;

use crate::interp::{Reference, Template};
use shell::PrepareError;

/// Something wrong with a built-in plugin's `with`: the key it is about
/// (`None`: `with` as a whole) and the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithProblem {
    pub key: Option<String>,
    pub message: String,
}

impl WithProblem {
    fn new(key: Option<&str>, message: impl Into<String>) -> WithProblem {
        WithProblem {
            key: key.map(str::to_string),
            message: message.into(),
        }
    }
}

/// `text` with its `${{ … }}` references filled in by `lookup`.
pub(crate) fn fill(
    text: &str,
    lookup: &dyn Fn(&Reference) -> Option<String>,
) -> Result<String, PrepareError> {
    Template::parse(text)
        .map_err(|e| PrepareError::Template(e.to_string()))?
        .render(lookup)
        .map_err(PrepareError::Missing)
}

/// `v` with `${{ … }}` filled in every string, at any depth.
pub(crate) fn fill_value(
    v: &Value,
    lookup: &dyn Fn(&Reference) -> Option<String>,
) -> Result<Value, PrepareError> {
    Ok(match v {
        Value::String(s) => Value::String(fill(s, lookup)?),
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|x| fill_value(x, lookup))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| Ok((k.clone(), fill_value(x, lookup)?)))
                .collect::<Result<_, PrepareError>>()?,
        ),
        other => other.clone(),
    })
}

/// A string that holds no `${{ … }}` reference: its value is known before
/// the run, so the validator can check it.
pub(crate) fn is_literal(s: &str) -> bool {
    Template::parse(s).is_ok_and(|t| !t.has_refs())
}

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::mpsc;

/// Starts `c` in its own process group (Unix) or Job Object (Windows), so
/// that killing it reaches its children too (ADR-005). stdout and stderr are
/// piped; the caller sets stdin. The process is killed when the returned
/// child is dropped.
fn spawn_in_group(
    mut c: tokio::process::Command,
) -> std::io::Result<Box<dyn process_wrap::tokio::ChildWrapper>> {
    c.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut w = process_wrap::tokio::CommandWrap::from(c);
    #[cfg(unix)]
    w.wrap(process_wrap::tokio::ProcessGroup::leader());
    #[cfg(windows)]
    w.wrap(process_wrap::tokio::JobObject);
    w.spawn()
}

/// Sends each line of `stream` (without its line break, invalid UTF-8
/// replaced), tagged with `tag`, until the stream ends.
async fn read_lines<T: Copy>(
    stream: impl AsyncRead + Unpin,
    tag: T,
    tx: mpsc::Sender<(T, String)>,
) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                while matches!(buf.last(), Some(b'\n' | b'\r')) {
                    buf.pop();
                }
                let line = String::from_utf8_lossy(&buf).into_owned();
                if tx.send((tag, line)).await.is_err() {
                    return;
                }
            }
        }
    }
}

//! Plugins (ADR-005). Built in: `plugin:shell` (step 4); `http`, `notify` and
//! `git` follow with step 6. External plugins are MCP servers in
//! `plugins/<id>/` with a manifest ([`manifest`]); [`mcp`] runs their steps,
//! once a person trusted the plugin ([`trust`]).

pub mod manifest;
pub mod mcp;
pub mod shell;
pub mod trust;

use std::process::Stdio;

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

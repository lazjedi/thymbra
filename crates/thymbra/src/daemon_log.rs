//! `thymbra daemon log` (`docs/spec/interfaces.md`, *Daemon log*): the last
//! lines of `.thymbra/daemon.log`, or only those after an earlier answer's
//! cursor (`--json --after`, what the desktop app reads every 2 s); `--clear`
//! empties it and `--keep` sets the size limit, a user setting. It reads and
//! changes the files: no daemon is needed.

use anyhow::{Context, bail};
use serde_json::json;
use thymbra_core::settings::{MAX_LOG_MB, MIN_LOG_MB, UserSettings};
use thymbra_core::workspace::Workspace;
use thymbra_faces::logfile::{self, Cursor, LOG_FILE};

/// The lines as text, or as JSON for the app.
pub fn show(
    ws: &Workspace,
    lines: usize,
    json: bool,
    after: Option<&str>,
) -> anyhow::Result<String> {
    let dir = ws.state_dir();
    let path = dir.join(LOG_FILE);
    let read = || format!("cannot read {}", path.display());
    if !json {
        let tail = logfile::tail(&dir, lines).with_context(read)?;
        if tail.lines.is_empty() {
            return Ok(format!(
                "The daemon has written no log yet ({})\n",
                path.display()
            ));
        }
        return Ok(tail.lines.iter().map(|l| format!("{l}\n")).collect());
    }
    let keep_mb = settings().daemon_log_mb;
    let found = match after {
        Some(c) => {
            let cursor: Cursor = c.parse().map_err(anyhow::Error::msg)?;
            logfile::after(&dir, cursor).with_context(read)?
        }
        None => None,
    };
    // `lines` are oldest first; with `--after`, only the new ones, unless
    // `reset`: the log was turned over or emptied since, and they are the
    // last ones, as without it. `size` is both files' bytes.
    let out = match found {
        Some((new, cursor)) => json!({
            "path": path.display().to_string(),
            "size": logfile::tail(&dir, 0).with_context(read)?.size,
            "keep_mb": keep_mb,
            "lines": new,
            "more": false,
            "cursor": cursor.to_string(),
            "reset": false,
        }),
        None => {
            let tail = logfile::tail(&dir, lines).with_context(read)?;
            json!({
                "path": path.display().to_string(),
                "size": tail.size,
                "keep_mb": keep_mb,
                "lines": tail.lines,
                "more": tail.more,
                "cursor": tail.cursor.to_string(),
                "reset": after.is_some(),
            })
        }
    };
    Ok(format!("{}\n", serde_json::to_string(&out)?))
}

/// The user's settings; an invalid file gives the defaults, as the daemon
/// uses them then.
fn settings() -> UserSettings {
    UserSettings::default_path()
        .and_then(|p| UserSettings::load(&p).ok())
        .unwrap_or_default()
}

/// Empties the log and removes the older file.
pub fn clear(ws: &Workspace) -> anyhow::Result<String> {
    let dir = ws.state_dir();
    logfile::clear(&dir)
        .with_context(|| format!("cannot clear {}", dir.join(LOG_FILE).display()))?;
    Ok(format!("Cleared {}\n", dir.join(LOG_FILE).display()))
}

/// Sets `daemon_log_mb`, for every workspace of this user.
pub fn keep(mb: u32) -> anyhow::Result<String> {
    if !(MIN_LOG_MB..=MAX_LOG_MB).contains(&mb) {
        bail!("the log size must be from {MIN_LOG_MB} to {MAX_LOG_MB} MB");
    }
    let file = UserSettings::default_path().context("there is no user config folder")?;
    UserSettings::set_daemon_log_mb(&file, mb).map_err(anyhow::Error::msg)?;
    Ok(format!(
        "The daemon log keeps at most {mb} MB, and one older file of as much, in every workspace\n"
    ))
}

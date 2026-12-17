//! Where the workspace's daemon listens, and the token for it
//! (`docs/spec/ui.md`, *Data*). Read again at every (re)connect: a restarted
//! daemon has a new port, and the token may have changed.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// The workspace's state folder and the daemon's file in it
/// (`docs/spec/interfaces.md`).
pub const STATE_DIR: &str = ".thymbra";
pub const DAEMON_FILE: &str = "daemon.json";
/// The local HTTP token, in the user config folder (`docs/spec/workspace.md`).
pub const TOKEN_FILE: &str = "http-token";

/// The part of `daemon.json` the app needs; other fields are left alone.
#[derive(Debug, Deserialize)]
struct DaemonFile {
    pid: u32,
    version: String,
    http: Option<String>,
}

/// What JavaScript needs to reach the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Connection {
    /// `127.0.0.1:<port>`.
    pub http: String,
    pub token: String,
    /// The daemon's Thymbra version.
    pub version: String,
    pub pid: u32,
}

/// Why there is no connection. `kind` tells the UI what to do next:
/// `no_daemon` means "start it".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub kind: &'static str,
    pub message: String,
}

impl Problem {
    fn new(kind: &'static str, message: impl Into<String>) -> Problem {
        Problem {
            kind,
            message: message.into(),
        }
    }
}

/// Reads the daemon's address from the workspace and the token from the
/// user config folder.
pub fn read(workspace: &Path, config_dir: Option<&Path>) -> Result<Connection, Problem> {
    let file = workspace.join(STATE_DIR).join(DAEMON_FILE);
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Problem::new("no_daemon", "the daemon is not running"));
        }
        Err(e) => {
            return Err(Problem::new(
                "unreadable",
                format!("cannot read {}: {e}", file.display()),
            ));
        }
    };
    let daemon: DaemonFile = serde_json::from_str(&text).map_err(|e| {
        Problem::new(
            "unreadable",
            format!("{} is not valid: {e}", file.display()),
        )
    })?;
    let Some(http) = daemon.http else {
        return Err(Problem::new(
            "no_http",
            format!(
                "the daemon runs without local HTTP; see {}",
                workspace.join(STATE_DIR).join("daemon.log").display()
            ),
        ));
    };
    let Some(config_dir) = config_dir else {
        return Err(Problem::new(
            "no_token",
            "there is no user config folder: set THYMBRA_CONFIG_DIR",
        ));
    };
    let token_file = config_dir.join(TOKEN_FILE);
    let token = std::fs::read_to_string(&token_file)
        .map(|t| t.trim().to_owned())
        .unwrap_or_default();
    if token.is_empty() {
        return Err(Problem::new(
            "no_token",
            format!("there is no token in {}", token_file.display()),
        ));
    }
    Ok(Connection {
        http,
        token,
        version: daemon.version,
        pid: daemon.pid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daemon_json(ws: &Path, text: &str) {
        std::fs::create_dir_all(ws.join(STATE_DIR)).unwrap();
        std::fs::write(ws.join(STATE_DIR).join(DAEMON_FILE), text).unwrap();
    }

    #[test]
    fn address_from_daemon_json_and_token_from_the_config_folder() {
        let ws = tempfile::tempdir().unwrap();
        let config = tempfile::tempdir().unwrap();
        let kind = |c: Option<&Path>| read(ws.path(), c).unwrap_err().kind;
        assert_eq!(kind(Some(config.path())), "no_daemon");

        daemon_json(ws.path(), "{");
        assert_eq!(kind(Some(config.path())), "unreadable");

        daemon_json(
            ws.path(),
            r#"{"pid": 7, "version": "0.0.1", "endpoint": "x", "started": "2026-12-17T09:00:00Z"}"#,
        );
        assert_eq!(kind(Some(config.path())), "no_http");

        daemon_json(
            ws.path(),
            r#"{"pid": 7, "version": "0.0.1", "endpoint": "x", "http": "127.0.0.1:49152", "started": "2026-12-17T09:00:00Z"}"#,
        );
        assert_eq!(kind(None), "no_token");
        assert_eq!(kind(Some(config.path())), "no_token");
        std::fs::write(config.path().join(TOKEN_FILE), "\n").unwrap();
        assert_eq!(kind(Some(config.path())), "no_token");

        std::fs::write(config.path().join(TOKEN_FILE), "abc123\n").unwrap();
        assert_eq!(
            read(ws.path(), Some(config.path())),
            Ok(Connection {
                http: "127.0.0.1:49152".into(),
                token: "abc123".into(),
                version: "0.0.1".into(),
                pid: 7,
            })
        );
    }
}

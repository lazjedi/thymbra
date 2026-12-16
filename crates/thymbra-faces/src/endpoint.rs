//! Where a workspace's daemon listens (ADR-017).
//!
//! - Unix: the socket `.thymbra/daemon.sock`, mode `0600`, in the `0700`
//!   state folder. If that path is too long for the OS, the socket lives in
//!   `$XDG_RUNTIME_DIR/thymbra/` or `/tmp/thymbra-<uid>/`, named by a hash of
//!   the workspace path.
//! - Windows: the named pipe `\\.\pipe\thymbra-<hash of the workspace path>`,
//!   open to its owner only; remote clients are refused.
//!
//! The daemon writes `.thymbra/daemon.json` with its pid and endpoint; clients
//! read it, so they find a socket in a folder their own environment would not
//! name.

use std::io;
use std::path::PathBuf;

use interprocess::local_socket::tokio::{Listener, Stream};
use interprocess::local_socket::traits::tokio::Stream as _;
use interprocess::local_socket::{ListenerOptions, Name};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use thymbra_core::approvals::workspace_key;
use thymbra_core::workspace::Workspace;

/// The file in `.thymbra/` that says which daemon runs and where it listens.
pub const DAEMON_FILE: &str = "daemon.json";

/// The contents of `.thymbra/daemon.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonFile {
    pub pid: u32,
    pub version: String,
    /// The socket path (Unix) or pipe name (Windows).
    pub endpoint: String,
    /// Where local HTTP listens for the UI, e.g. `127.0.0.1:49152`; absent
    /// when it does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<String>,
    pub started: Timestamp,
}

impl DaemonFile {
    pub fn path(ws: &Workspace) -> PathBuf {
        ws.state_dir().join(DAEMON_FILE)
    }

    /// The file as the last daemon left it, if any. It may be stale: a daemon
    /// that was killed does not remove it.
    pub fn read(ws: &Workspace) -> Option<DaemonFile> {
        let src = std::fs::read_to_string(Self::path(ws)).ok()?;
        serde_json::from_str(&src).ok()
    }

    /// Written whole or not at all (a temporary file, then a rename).
    pub fn write(&self, ws: &Workspace) -> io::Result<()> {
        let path = Self::path(ws);
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        std::fs::write(&tmp, text + "\n")?;
        std::fs::rename(&tmp, &path)
    }

    pub fn remove(ws: &Workspace) {
        let _ = std::fs::remove_file(Self::path(ws));
    }
}

/// Where one workspace's daemon listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// The socket path (Unix) or pipe name without `\\.\pipe\` (Windows).
    name: String,
}

impl Endpoint {
    /// Where a daemon starting now for `ws` listens. On Unix this creates the
    /// fallback folder if it is needed.
    pub fn for_daemon(ws: &Workspace) -> io::Result<Endpoint> {
        os::endpoint(ws, true)
    }

    /// Where `ws`'s daemon listens: what `.thymbra/daemon.json` says, else
    /// where a daemon would listen.
    pub fn for_client(ws: &Workspace) -> io::Result<Endpoint> {
        match DaemonFile::read(ws) {
            Some(f) => Ok(Endpoint { name: f.endpoint }),
            None => os::endpoint(ws, false),
        }
    }

    /// The socket path or pipe name, as `daemon.json` stores it.
    pub fn as_str(&self) -> &str {
        &self.name
    }

    pub async fn connect(&self) -> io::Result<Stream> {
        Stream::connect(os::name(&self.name)?).await
    }

    /// Starts listening. The caller holds the workspace lock, so a socket file
    /// left by a daemon that was killed is stale and is removed first.
    pub fn listen(&self) -> io::Result<Listener> {
        os::listen(&self.name)
    }
}

/// A hash of the workspace path, for names outside the workspace.
fn workspace_hash(ws: &Workspace) -> String {
    workspace_key(ws.root())
}

#[cfg(unix)]
mod os {
    use super::*;
    use interprocess::local_socket::{GenericFilePath, ToFsName};
    use std::fs;
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
    use std::path::Path;

    /// The longest socket path the OS takes (`sun_path` less its final NUL).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const MAX_SOCKET_PATH: usize = 107;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const MAX_SOCKET_PATH: usize = 103;

    pub fn endpoint(ws: &Workspace, create: bool) -> io::Result<Endpoint> {
        let default = ws.state_dir().join("daemon.sock");
        let path = if default.as_os_str().len() <= MAX_SOCKET_PATH {
            default
        } else {
            let dir = fallback_dir();
            if create {
                private_dir(&dir)?;
            }
            dir.join(format!("{}.sock", workspace_hash(ws)))
        };
        if path.as_os_str().len() > MAX_SOCKET_PATH {
            return Err(io::Error::other(format!(
                "the socket path {} is too long for this OS",
                path.display()
            )));
        }
        Ok(Endpoint {
            name: path.to_string_lossy().into_owned(),
        })
    }

    /// `$XDG_RUNTIME_DIR/thymbra`, else `/tmp/thymbra-<uid>`.
    fn fallback_dir() -> PathBuf {
        match std::env::var_os("XDG_RUNTIME_DIR") {
            Some(d) if !d.is_empty() => PathBuf::from(d).join("thymbra"),
            _ => PathBuf::from(format!(
                "/tmp/thymbra-{}",
                rustix::process::geteuid().as_raw()
            )),
        }
    }

    /// Creates `dir` with mode `0700`, or checks that it is ours and private:
    /// someone else's folder in `/tmp` must not hold our socket.
    fn private_dir(dir: &Path) -> io::Result<()> {
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let m = fs::symlink_metadata(dir)?;
        let ours = m.uid() == rustix::process::geteuid().as_raw();
        if !m.is_dir() || !ours || m.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other(format!(
                "{} must be a folder of yours with mode 0700",
                dir.display()
            )));
        }
        Ok(())
    }

    pub fn name(path: &str) -> io::Result<Name<'static>> {
        Path::new(path)
            .to_fs_name::<GenericFilePath>()
            .map(|n| n.into_owned())
    }

    pub fn listen(path: &str) -> io::Result<Listener> {
        // A socket file here is stale: the caller holds the lock (ADR-017).
        if let Ok(m) = fs::symlink_metadata(path)
            && m.file_type().is_socket()
        {
            fs::remove_file(path)?;
        }
        let opts = ListenerOptions::new().name(name(path)?);
        // Linux sets the mode before bind, so the socket is never open to
        // others. macOS cannot; there the `0700` folder protects it until the
        // chmod below (`spikes/ipc/`).
        #[cfg(target_os = "linux")]
        let opts = {
            use interprocess::os::unix::local_socket::ListenerOptionsExt;
            opts.mode(0o600)
        };
        let listener = opts.create_tokio()?;
        #[cfg(not(target_os = "linux"))]
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use interprocess::local_socket::{GenericNamespaced, ToNsName};
    use interprocess::os::windows::local_socket::ListenerOptionsExt;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;

    pub fn endpoint(ws: &Workspace, _create: bool) -> io::Result<Endpoint> {
        Ok(Endpoint {
            name: format!("thymbra-{}", workspace_hash(ws)),
        })
    }

    pub fn name(pipe: &str) -> io::Result<Name<'static>> {
        pipe.to_string().to_ns_name::<GenericNamespaced>()
    }

    pub fn listen(pipe: &str) -> io::Result<Listener> {
        // A protected DACL with one entry: full access for the owner (ADR-017).
        let sddl = widestring::u16cstr!("D:P(A;;GA;;;OW)");
        let sd = SecurityDescriptor::deserialize(sddl)?;
        ListenerOptions::new()
            .name(name(pipe)?)
            .security_descriptor(sd)
            .create_tokio()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn workspace(root: &Path) -> Workspace {
        std::fs::write(root.join("thymbra.toml"), "").unwrap();
        Workspace::open(root).unwrap()
    }

    #[test]
    fn the_daemon_file_wins() {
        let dir = tempfile::tempdir().unwrap();
        let ws = workspace(dir.path());
        ws.create_state_dir().unwrap();
        let default = Endpoint::for_client(&ws).unwrap();
        assert_eq!(default, Endpoint::for_daemon(&ws).unwrap());
        let f = DaemonFile {
            pid: 1,
            version: "0".into(),
            endpoint: "elsewhere".into(),
            http: Some("127.0.0.1:4000".into()),
            started: Timestamp::UNIX_EPOCH,
        };
        f.write(&ws).unwrap();
        assert_eq!(DaemonFile::read(&ws), Some(f));
        assert_eq!(Endpoint::for_client(&ws).unwrap().as_str(), "elsewhere");
        DaemonFile::remove(&ws);
        assert_eq!(Endpoint::for_client(&ws).unwrap(), default);
    }

    #[cfg(unix)]
    #[test]
    fn a_long_path_moves_the_socket() {
        let dir = tempfile::tempdir().unwrap();
        let deep = dir.path().join("d".repeat(60)).join("e".repeat(60));
        std::fs::create_dir_all(&deep).unwrap();
        let ws = workspace(&deep);
        let e = Endpoint::for_daemon(&ws).unwrap();
        assert!(!e.as_str().starts_with(&*deep.to_string_lossy()), "{e:?}");
        assert!(
            e.as_str()
                .ends_with(&format!("{}.sock", workspace_hash(&ws)))
        );
        let short = workspace(dir.path());
        assert!(
            Endpoint::for_daemon(&short)
                .unwrap()
                .as_str()
                .ends_with(".thymbra/daemon.sock")
        );
    }

    #[cfg(windows)]
    #[test]
    fn pipe_names_come_from_the_path() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let ea = Endpoint::for_daemon(&workspace(a.path())).unwrap();
        let eb = Endpoint::for_daemon(&workspace(b.path())).unwrap();
        assert!(ea.as_str().starts_with("thymbra-"));
        assert_ne!(ea, eb);
    }
}

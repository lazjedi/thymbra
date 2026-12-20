//! The workspace: its folder layout, `thymbra.toml`, and loading every
//! procedure in `procedures/` (`docs/spec/workspace.md`, ADR-014, ADR-007).
//!
//! Nothing here writes to the workspace. Creating the layout (`thymbra init`)
//! and the workspace lock arrive with the CLI and daemon (step 4).

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::diagnostics::{Diagnostic, Diagnostics};
use crate::duration::Duration;
use crate::procedure::{self, Parsed, Procedure, ValidationContext};
use crate::text::LineIndex;

pub const CONFIG_FILE: &str = "thymbra.toml";
pub const PROCEDURES_DIR: &str = "procedures";
pub const RUNS_DIR: &str = "runs";
pub const PLUGINS_DIR: &str = "plugins";
/// Index, cache, lock and daemon socket; rebuildable and git-ignored.
pub const STATE_DIR: &str = ".thymbra";
pub const PLUGIN_MANIFEST: &str = "thymbra-plugin.toml";

// ---------------------------------------------------------------------------
// thymbra.toml

/// `thymbra.toml`. Every key is optional; `Default` gives the documented
/// defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceConfig {
    pub workspace: WorkspaceSection,
    pub runs: RunsSection,
    pub defaults: Defaults,
    pub agents: AgentsSection,
    pub git: GitSection,
    pub notify: NotifySection,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceSection {
    /// Display name; the folder name when absent.
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RunsSection {
    /// Days to keep finished run logs; 0 keeps them forever (ADR-014).
    pub retention_days: u32,
}

impl Default for RunsSection {
    fn default() -> Self {
        RunsSection {
            retention_days: 365,
        }
    }
}

/// Step defaults for the whole workspace.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Defaults {
    /// Plugin and shell steps.
    pub plugin_timeout: Duration,
    /// Counted from the claim.
    pub agent_timeout: Duration,
    /// Human steps have no timeout unless one is set.
    pub human_remind_after: Duration,
    /// Total attempts including the first; idempotent steps only.
    pub retry_attempts: NonZeroU32,
    /// Doubled after each attempt.
    pub retry_backoff: Duration,
}

impl Default for Defaults {
    fn default() -> Self {
        Defaults {
            plugin_timeout: Duration::from_secs(30 * 60),
            agent_timeout: Duration::from_secs(2 * 60 * 60),
            human_remind_after: Duration::from_secs(24 * 60 * 60),
            retry_attempts: NonZeroU32::new(3).expect("3 is not zero"),
            retry_backoff: Duration::from_secs(30),
        }
    }
}

impl Defaults {
    /// These defaults with a procedure's `defaults:` block applied.
    pub fn with_override(&self, o: &DefaultsOverride) -> Defaults {
        Defaults {
            plugin_timeout: o.plugin_timeout.unwrap_or(self.plugin_timeout),
            agent_timeout: o.agent_timeout.unwrap_or(self.agent_timeout),
            human_remind_after: o.human_remind_after.unwrap_or(self.human_remind_after),
            retry_attempts: o.retry_attempts.unwrap_or(self.retry_attempts),
            retry_backoff: o.retry_backoff.unwrap_or(self.retry_backoff),
        }
    }
}

/// A procedure's `defaults:` block: the same keys as [`Defaults`], each optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DefaultsOverride {
    pub plugin_timeout: Option<Duration>,
    pub agent_timeout: Option<Duration>,
    pub human_remind_after: Option<Duration>,
    pub retry_attempts: Option<NonZeroU32>,
    pub retry_backoff: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentsSection {
    /// A claim expires without a heartbeat (ADR-012).
    pub claim_lease: Duration,
    pub heartbeat: Duration,
}

impl Default for AgentsSection {
    fn default() -> Self {
        AgentsSection {
            claim_lease: Duration::from_secs(5 * 60),
            heartbeat: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GitSection {
    pub auto_commit: AutoCommit,
    /// After an auto-commit, push the branch to its upstream.
    pub push: bool,
}

/// ADR-009: git history is optional and off by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoCommit {
    #[default]
    Off,
    OnRunEnd,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NotifySection {
    /// Absent: the webhook channel is disabled.
    pub webhook: Option<Webhook>,
}

/// `[notify.webhook]`: exactly one of `url` and `url_secret`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Webhook {
    /// The URL, when it is no secret.
    pub url: Option<String>,
    /// The name of a secret that holds the whole URL, for services whose
    /// URL is the secret (Slack, Discord, Google Chat). `thymbra.toml` may
    /// go to git, so such a URL does not belong there.
    pub url_secret: Option<String>,
    /// Secret *name*, never the value (ADR-008); sent as
    /// `Authorization: Bearer <value>`.
    pub secret: Option<String>,
    #[serde(default = "default_webhook_events")]
    pub events: Vec<NotifyEvent>,
}

fn default_webhook_events() -> Vec<NotifyEvent> {
    vec![NotifyEvent::Waiting, NotifyEvent::Failed]
}

/// Run changes a notification can be sent for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyEvent {
    Waiting,
    Failed,
    Succeeded,
    Cancelled,
}

impl NotifyEvent {
    /// Every kind, in the order they are listed.
    pub const ALL: [NotifyEvent; 4] = [
        NotifyEvent::Waiting,
        NotifyEvent::Failed,
        NotifyEvent::Succeeded,
        NotifyEvent::Cancelled,
    ];

    /// The kind named `name`, as in `thymbra.toml` and `settings.toml`.
    pub fn parse(name: &str) -> Option<NotifyEvent> {
        NotifyEvent::ALL.into_iter().find(|e| e.as_str() == name)
    }

    /// The name used in `thymbra.toml` and `settings.toml`.
    pub fn as_str(self) -> &'static str {
        match self {
            NotifyEvent::Waiting => "waiting",
            NotifyEvent::Failed => "failed",
            NotifyEvent::Succeeded => "succeeded",
            NotifyEvent::Cancelled => "cancelled",
        }
    }
}

impl WorkspaceConfig {
    /// Parses `thymbra.toml`. `file` is only used in the message.
    pub fn parse(file: &Path, src: &str) -> Result<WorkspaceConfig, Box<Diagnostic>> {
        let error = |line: Option<u64>, field: &str, message: String| {
            let mut d = Diagnostics::new(file);
            d.error(line, field, message);
            Box::new(d.into_vec().remove(0))
        };
        let config: WorkspaceConfig = toml::from_str(src).map_err(|e| {
            let line = e.span().map(|s| LineIndex::new(src).line_of(s.start));
            error(line, "", e.message().to_string())
        })?;
        if let Some(hook) = &config.notify.webhook {
            let line = src
                .lines()
                .position(|l| l.trim_start().starts_with("[notify.webhook]"))
                .map(|i| i as u64 + 1);
            let field = "notify.webhook";
            match (&hook.url, &hook.url_secret) {
                (Some(_), Some(_)) | (None, None) => {
                    return Err(error(
                        line,
                        field,
                        "give the webhook either `url` or `url_secret` (the name of a secret that holds the URL)".into(),
                    ));
                }
                (Some(url), None) if !is_http_url(url) => {
                    return Err(error(
                        line,
                        field,
                        format!("`url` is not an http:// or https:// URL: {url}"),
                    ));
                }
                _ => {}
            }
            for name in [&hook.url_secret, &hook.secret].into_iter().flatten() {
                if !crate::interp::is_name(name) {
                    return Err(error(
                        line,
                        field,
                        format!("`{name}` is not a secret name: use letters, digits, `_` and `-`"),
                    ));
                }
            }
        }
        Ok(config)
    }
}

fn is_http_url(url: &str) -> bool {
    reqwest::Url::parse(url.trim()).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

// ---------------------------------------------------------------------------
// Workspace

/// Why a workspace could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error("{0} is not a Thymbra workspace: it has no {CONFIG_FILE}")]
    NotAWorkspace(PathBuf),
    #[error("no Thymbra workspace ({CONFIG_FILE}) in {0} or any folder above it")]
    NotFound(PathBuf),
    #[error("{0}")]
    Config(Box<Diagnostic>),
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// An opened workspace: its root folder and configuration.
#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
    pub config: WorkspaceConfig,
}

impl Workspace {
    /// Opens the workspace whose root is `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Workspace, WorkspaceError> {
        let root = root.into();
        let config_path = root.join(CONFIG_FILE);
        let src = match std::fs::read_to_string(&config_path) {
            Ok(src) => src,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(WorkspaceError::NotAWorkspace(root));
            }
            Err(source) => {
                return Err(WorkspaceError::Io {
                    path: config_path,
                    source,
                });
            }
        };
        let config =
            WorkspaceConfig::parse(Path::new(CONFIG_FILE), &src).map_err(WorkspaceError::Config)?;
        Ok(Workspace { root, config })
    }

    /// Opens the nearest workspace at or above `start`.
    pub fn find(start: &Path) -> Result<Workspace, WorkspaceError> {
        let found = start
            .ancestors()
            .find(|dir| dir.join(CONFIG_FILE).is_file());
        match found {
            Some(root) => Workspace::open(root),
            None => Err(WorkspaceError::NotFound(start.to_path_buf())),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The configured name, else the root folder's name.
    pub fn name(&self) -> String {
        self.config.workspace.name.clone().unwrap_or_else(|| {
            self.root
                .file_name()
                .map_or_else(|| "workspace".into(), |n| n.to_string_lossy().into_owned())
        })
    }

    pub fn procedures_dir(&self) -> PathBuf {
        self.root.join(PROCEDURES_DIR)
    }

    pub fn runs_dir(&self) -> PathBuf {
        self.root.join(RUNS_DIR)
    }

    pub fn plugins_dir(&self) -> PathBuf {
        self.root.join(PLUGINS_DIR)
    }

    pub fn state_dir(&self) -> PathBuf {
        self.root.join(STATE_DIR)
    }

    /// Ids of the plugin folders that have a manifest.
    pub fn installed_plugins(&self) -> BTreeSet<String> {
        let Ok(entries) = std::fs::read_dir(self.plugins_dir()) else {
            return BTreeSet::new();
        };
        entries
            .filter_map(Result::ok)
            .filter(|e| e.path().join(PLUGIN_MANIFEST).is_file())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect()
    }

    /// The validation context for this workspace: the installed plugins and
    /// what their manifests say.
    pub fn validation_context(&self) -> ValidationContext {
        let installed = self.installed_plugins();
        let mut ctx = ValidationContext::with_installed(installed.iter().cloned());
        // A folder named like a built-in plugin is never used.
        let external = installed
            .into_iter()
            .filter(|id| !crate::procedure::BUILTIN_PLUGINS.contains(&id.as_str()));
        for id in external {
            let m = crate::plugins::manifest::load(&self.plugins_dir(), &id)
                .map(|p| p.manifest.secrets);
            ctx.manifests.insert(id, m);
        }
        ctx
    }

    /// Reads and validates every procedure under `procedures/`.
    pub fn load_procedures(&self) -> Result<ProcedureSet, WorkspaceError> {
        let ctx = self.validation_context();
        let mut set = ProcedureSet::default();
        let mut files = Vec::new();
        collect_markdown(&self.procedures_dir(), &mut files)?;
        files.sort();

        for path in files {
            let rel = path.strip_prefix(&self.root).unwrap_or(&path).to_path_buf();
            if is_sync_conflict(&rel) {
                let mut d = Diagnostics::new(&rel);
                d.warning(None, "", "sync conflict copy, not loaded as a procedure; merge it into the original and delete it");
                set.ignored.extend(d.into_vec());
                continue;
            }
            let (src, parsed) = match std::fs::read(&path) {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(src) => {
                        let parsed = procedure::parse(&rel, &src, &ctx);
                        (src, parsed)
                    }
                    Err(_) => (
                        String::new(),
                        unreadable(&rel, "the file is not valid UTF-8"),
                    ),
                },
                Err(e) => (
                    String::new(),
                    unreadable(&rel, &format!("cannot read the file: {e}")),
                ),
            };
            set.entries.push(ProcedureEntry {
                path: rel,
                src,
                parsed,
            });
        }
        set.mark_duplicate_ids();
        Ok(set)
    }
}

fn unreadable(file: &Path, message: &str) -> Parsed {
    let mut d = Diagnostics::new(file);
    d.error(None, "", message);
    Parsed {
        declared_id: None,
        procedure: None,
        diagnostics: d.into_vec(),
    }
}

/// Collects `*.md` files below `dir`. Hidden entries (`.obsidian`, `.git`) and
/// symbolic links are skipped. A missing `procedures/` folder is empty.
fn collect_markdown(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), WorkspaceError> {
    let io = |source| WorkspaceError::Io {
        path: dir.to_path_buf(),
        source,
    };
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io(e)),
    };
    for entry in entries {
        let entry = entry.map_err(io)?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let kind = entry.file_type().map_err(io)?;
        let path = entry.path();
        if kind.is_dir() {
            collect_markdown(&path, out)?;
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("md"))
        {
            out.push(path);
        }
    }
    Ok(())
}

/// Copies made by sync tools when two devices changed a file (ADR-007):
/// Syncthing `x.sync-conflict-…`, Dropbox and Nextcloud `x (conflicted copy …)`.
fn is_sync_conflict(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.contains(".sync-conflict-") || name.contains("conflicted copy")
}

/// Every procedure file of a workspace.
#[derive(Debug, Clone, Default)]
pub struct ProcedureSet {
    /// One entry per procedure file, sorted by path.
    pub entries: Vec<ProcedureEntry>,
    /// Files that were not loaded (sync conflict copies), as warnings.
    pub ignored: Vec<Diagnostic>,
}

#[derive(Debug, Clone)]
pub struct ProcedureEntry {
    /// Relative to the workspace root, e.g. `procedures/hello.md`.
    pub path: PathBuf,
    /// The text that was parsed; a run's snapshot is exactly this (ADR-007).
    pub src: String,
    pub parsed: Parsed,
}

impl ProcedureEntry {
    /// The first error of the file, as one line.
    pub fn first_error(&self) -> String {
        self.parsed
            .diagnostics
            .iter()
            .find(|d| d.is_error())
            .map(|d| d.to_string().lines().next().unwrap_or_default().to_string())
            .unwrap_or_default()
    }
}

impl ProcedureSet {
    /// The valid procedures.
    pub fn valid(&self) -> impl Iterator<Item = &Procedure> {
        self.entries
            .iter()
            .filter_map(|e| e.parsed.procedure.as_ref())
    }

    /// The valid procedure with this id.
    pub fn get(&self, id: &str) -> Option<&Procedure> {
        self.valid().find(|p| p.id == id)
    }

    /// The files that could not be read as a valid procedure.
    pub fn invalid(&self) -> impl Iterator<Item = &ProcedureEntry> {
        self.entries.iter().filter(|e| e.parsed.procedure.is_none())
    }

    /// The entry of the valid procedure with this id.
    pub fn entry(&self, id: &str) -> Option<&ProcedureEntry> {
        self.entries
            .iter()
            .find(|e| e.parsed.procedure.as_ref().is_some_and(|p| p.id == id))
    }

    /// Every message of every file, ignored files included.
    pub fn diagnostics(&self) -> impl Iterator<Item = &Diagnostic> {
        self.entries
            .iter()
            .flat_map(|e| &e.parsed.diagnostics)
            .chain(&self.ignored)
    }

    pub fn has_errors(&self) -> bool {
        self.diagnostics().any(Diagnostic::is_error)
    }

    /// A procedure id must be unique in the workspace: every file that declares
    /// a shared id becomes invalid, since neither can be trusted to be "the" one.
    fn mark_duplicate_ids(&mut self) {
        let mut by_id: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, e) in self.entries.iter().enumerate() {
            if let Some(id) = &e.parsed.declared_id {
                by_id.entry(id.clone()).or_default().push(i);
            }
        }
        for (id, indexes) in by_id.into_iter().filter(|(_, v)| v.len() > 1) {
            for &i in &indexes {
                let others: Vec<String> = indexes
                    .iter()
                    .filter(|&&j| j != i)
                    .map(|&j| self.entries[j].path.display().to_string())
                    .collect();
                let entry = &mut self.entries[i];
                let mut d = Diagnostics::new(&entry.path);
                d.error(
                    None,
                    "id",
                    format!(
                        "duplicate procedure id `{id}`, also used by {}",
                        others.join(", ")
                    ),
                );
                entry.parsed.diagnostics.splice(0..0, d.into_vec());
                entry.parsed.procedure = None;
            }
        }
    }
}

/// The OS file lock on `.thymbra/lock`: one core per workspace (ADR-007).
/// Released when dropped, or by the OS when the process dies.
#[derive(Debug)]
pub struct WorkspaceLock {
    _file: std::fs::File,
}

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("another Thymbra core is running on this workspace (`{0}` is locked)")]
    Held(PathBuf),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl Workspace {
    /// Creates `.thymbra/` if needed: mode `0700` on Unix, so only this user
    /// reaches the daemon socket inside it (ADR-017).
    pub fn create_state_dir(&self) -> std::io::Result<PathBuf> {
        let dir = self.state_dir();
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(dir)
    }

    fn lock_path(&self) -> PathBuf {
        self.state_dir().join("lock")
    }

    /// Takes the workspace lock, or says who has it.
    pub fn lock(&self) -> Result<WorkspaceLock, LockError> {
        let path = self.lock_path();
        let io = |source| LockError::Io {
            path: path.clone(),
            source,
        };
        self.create_state_dir().map_err(io)?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(io)?;
        match file.try_lock() {
            Ok(()) => Ok(WorkspaceLock { _file: file }),
            Err(std::fs::TryLockError::WouldBlock) => Err(LockError::Held(path)),
            Err(std::fs::TryLockError::Error(e)) => Err(io(e)),
        }
    }

    /// Whether a core holds the lock right now. For clients, e.g. to tell a
    /// stale socket from a busy daemon (ADR-017); takes nothing.
    pub fn is_locked(&self) -> bool {
        let Ok(file) = std::fs::File::open(self.lock_path()) else {
            return false;
        };
        match file.try_lock_shared() {
            Ok(()) => {
                let _ = file.unlock();
                false
            }
            Err(_) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_config_gives_documented_defaults() {
        let c = WorkspaceConfig::parse(Path::new(CONFIG_FILE), "").unwrap();
        assert_eq!(c.runs.retention_days, 365);
        assert_eq!(c.defaults.plugin_timeout.to_string(), "30m");
        assert_eq!(c.defaults.agent_timeout.to_string(), "2h");
        assert_eq!(c.defaults.human_remind_after.to_string(), "1d");
        assert_eq!(c.defaults.retry_attempts.get(), 3);
        assert_eq!(c.defaults.retry_backoff.to_string(), "30s");
        assert_eq!(c.agents.claim_lease.to_string(), "5m");
        assert_eq!(c.agents.heartbeat.to_string(), "1m");
        assert_eq!(c.git.auto_commit, AutoCommit::Off);
        assert!(!c.git.push);
        assert_eq!(c.notify.webhook, None);
    }

    #[test]
    fn spec_example_config() {
        let src = r#"
[workspace]
name = "my-workspace"

[runs]
retention_days = 0

[defaults]
plugin_timeout = "10m"
retry_attempts = 1

[agents]
claim_lease = "5m"
heartbeat = "1m"

[git]
auto_commit = "on_run_end"
push = true

[notify.webhook]
url = "https://example.com/hook"
secret = "webhook_token"
events = ["waiting", "failed"]
"#;
        let c = WorkspaceConfig::parse(Path::new(CONFIG_FILE), src).unwrap();
        assert_eq!(c.workspace.name.as_deref(), Some("my-workspace"));
        assert_eq!(c.runs.retention_days, 0);
        assert_eq!(c.defaults.plugin_timeout.to_string(), "10m");
        assert_eq!(c.defaults.retry_attempts.get(), 1);
        // Keys not set keep their default.
        assert_eq!(c.defaults.retry_backoff.to_string(), "30s");
        assert_eq!(c.git.auto_commit, AutoCommit::OnRunEnd);
        assert!(c.git.push);
        let hook = c.notify.webhook.unwrap();
        assert_eq!(hook.url.as_deref(), Some("https://example.com/hook"));
        assert_eq!(hook.secret.as_deref(), Some("webhook_token"));
        assert_eq!(hook.events, [NotifyEvent::Waiting, NotifyEvent::Failed]);

        let src = "[notify.webhook]\nurl_secret = \"slack_hook\"\n";
        let hook = WorkspaceConfig::parse(Path::new(CONFIG_FILE), src)
            .unwrap()
            .notify
            .webhook
            .unwrap();
        assert_eq!(hook.url_secret.as_deref(), Some("slack_hook"));
        assert_eq!(hook.url, None);
    }

    #[test]
    fn config_errors_have_lines() {
        for (src, line) in [
            ("[defaults]\nplugin_timout = \"1m\"\n", 2),
            (
                "[runs]\nretention_days = 1\n\n[defaults]\nretry_attempts = 0\n",
                5,
            ),
            ("[defaults]\nagent_timeout = \"2 hours\"\n", 2),
            ("[git]\nauto_commit = \"yes\"\n", 2),
            ("[nope]\n", 1),
            ("[git]\n\n[notify.webhook]\nsecret = \"t\"\n", 3),
            (
                "[notify.webhook]\nurl = \"https://x\"\nurl_secret = \"h\"\n",
                1,
            ),
            ("[notify.webhook]\nurl = \"ftp://x\"\n", 1),
            ("[notify.webhook]\nurl_secret = \"a b\"\n", 1),
        ] {
            let d = WorkspaceConfig::parse(Path::new(CONFIG_FILE), src).unwrap_err();
            assert_eq!(d.line, Some(line), "{src:?}: {d}");
            assert!(d.is_error());
        }
    }

    #[test]
    fn override_applies_per_key() {
        let o = DefaultsOverride {
            agent_timeout: Some(Duration::from_secs(60)),
            ..Default::default()
        };
        let d = Defaults::default().with_override(&o);
        assert_eq!(d.agent_timeout, Duration::from_secs(60));
        assert_eq!(d.plugin_timeout, Defaults::default().plugin_timeout);
    }

    #[test]
    fn sync_conflicts() {
        assert!(is_sync_conflict(Path::new(
            "procedures/a.sync-conflict-20261213-1234-ABC.md"
        )));
        assert!(is_sync_conflict(Path::new(
            "procedures/a (Ada's conflicted copy 2026-12-13).md"
        )));
        assert!(!is_sync_conflict(Path::new(
            "procedures/conflict-resolution.md"
        )));
    }
}

//! Procedure approvals (ADR-004): a procedure with a `capabilities` block
//! runs only after a person approved that block.
//!
//! The approvals live in the user config folder (`approvals.toml`), never in
//! the workspace, so whoever can change the workspace (sync, git) cannot
//! approve. The key is a hash of the workspace path plus the procedure `id`;
//! the value the hash of its `capabilities` and the time. A changed block,
//! or a moved workspace, needs a new approval.
//!
//! The same entry keeps the plans approved last for the steps of a
//! `plan_approval: once` procedure (ADR-004): a new plan they cover passes
//! without asking.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::plugins::trust::{TRUST_FILE, TrustStore};
use crate::procedure::{Capabilities, Procedure};
use crate::run::Plan;
use crate::secrets::{Mode, SECRETS_FILE, SecretStore};

/// Overrides the user config folder: for tests, and for a portable setup.
pub const CONFIG_DIR_ENV: &str = "THYMBRA_CONFIG_DIR";

/// The user config folder (`docs/spec/workspace.md`, *User settings*):
/// Linux `~/.config/thymbra/` (or `$XDG_CONFIG_HOME/thymbra/`), macOS
/// `~/Library/Application Support/thymbra/`, Windows `%APPDATA%\thymbra\`.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(CONFIG_DIR_ENV) {
        return Some(PathBuf::from(dir));
    }
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else if cfg!(target_os = "macos") {
        std::env::home_dir()?
            .join("Library")
            .join("Application Support")
    } else {
        match std::env::var_os("XDG_CONFIG_HOME") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => std::env::home_dir()?.join(".config"),
        }
    };
    Some(base.join("thymbra"))
}

/// Short, stable name of a workspace folder: the first 16 hex digits of the
/// SHA-256 of its canonical path.
pub fn workspace_key(root: &Path) -> String {
    let path = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let digest = Sha256::digest(path.to_string_lossy().as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// `sha256:<hex>` of a `capabilities` block. The order of entries in a list
/// does not change it.
pub fn capabilities_hash(c: &Capabilities) -> String {
    let sorted = |v: &[String]| {
        let mut v = v.to_vec();
        v.sort();
        v.dedup();
        v
    };
    let canonical = serde_json::json!({
        "read": sorted(&c.read),
        "write": sorted(&c.write),
        "hosts": sorted(&c.hosts),
        "plugins": sorted(&c.plugins),
        "secrets": sorted(&c.secrets),
    });
    let digest = Sha256::digest(canonical.to_string().as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    /// Absent when only plans were approved (a procedure without
    /// capabilities needs no approval).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capabilities: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approved_at: Option<Timestamp>,
    /// By step id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    plans: BTreeMap<String, StoredPlan>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPlan {
    approved_at: Timestamp,
    plan: Plan,
}

/// One procedure's entry for this workspace, as `thymbra approvals` lists
/// it: its approval, if any, and its stored plans.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRecord {
    pub procedure_id: String,
    /// The hash of the `capabilities` block that was approved; `None`: only
    /// plans were stored.
    pub capabilities: Option<String>,
    pub approved_at: Option<Timestamp>,
    /// In step order of their ids.
    pub plans: Vec<PlanRecord>,
}

/// A stored `plan_approval: once` plan.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanRecord {
    pub step: String,
    pub approved_at: Timestamp,
    pub plan: Plan,
}

#[derive(Debug, thiserror::Error)]
pub enum ApprovalError {
    #[error("no user config folder (set {CONFIG_DIR_ENV})")]
    NoConfigDir,
    #[error("{path}: {message}")]
    File { path: PathBuf, message: String },
}

/// `approvals.toml` in the user config folder.
#[derive(Debug, Clone)]
pub struct ApprovalStore {
    path: PathBuf,
    workspace: String,
}

impl ApprovalStore {
    /// The approvals of the workspace at `root`, in the user config folder.
    pub fn for_workspace(root: &Path) -> Result<ApprovalStore, ApprovalError> {
        let dir = config_dir().ok_or(ApprovalError::NoConfigDir)?;
        Ok(ApprovalStore::at(dir.join("approvals.toml"), root))
    }

    /// The approvals in `file`, for the workspace at `root`.
    pub fn at(file: PathBuf, root: &Path) -> ApprovalStore {
        ApprovalStore {
            path: file,
            workspace: workspace_key(root),
        }
    }

    /// Plugin trust (ADR-014), next to the approvals: the records in
    /// `plugin-trust.toml`, this workspace's hash cache in `plugin-hashes/`.
    pub fn plugin_trust(&self) -> TrustStore {
        TrustStore::at(
            self.path.with_file_name(TRUST_FILE),
            self.path
                .with_file_name("plugin-hashes")
                .join(format!("{}.json", self.workspace)),
        )
    }

    /// The user's secrets (ADR-008), next to the approvals.
    pub fn secrets(&self) -> SecretStore {
        SecretStore::at(self.path.with_file_name(SECRETS_FILE), Mode::from_env())
    }

    fn key(&self, procedure_id: &str) -> String {
        format!("{}/{procedure_id}", self.workspace)
    }

    fn read(&self) -> Result<BTreeMap<String, Entry>, ApprovalError> {
        let err = |message: String| ApprovalError::File {
            path: self.path.clone(),
            message,
        };
        match std::fs::read_to_string(&self.path) {
            Ok(src) => toml::from_str(&src).map_err(|e| err(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(err(e.to_string())),
        }
    }

    /// Whether `procedure` may run without asking: its `capabilities` block
    /// is empty, or approved as it is now. An unreadable file approves
    /// nothing.
    pub fn is_approved(&self, procedure: &Procedure) -> bool {
        if procedure.capabilities.is_empty() {
            return true;
        }
        let hash = capabilities_hash(&procedure.capabilities);
        self.read()
            .ok()
            .and_then(|all| all.get(&self.key(&procedure.id)).cloned())
            .is_some_and(|e| e.capabilities == Some(hash))
    }

    /// Records the approval of `procedure`'s current `capabilities`.
    pub fn approve(&self, procedure: &Procedure, now: Timestamp) -> Result<(), ApprovalError> {
        let mut all = self.read()?;
        let entry = all.entry(self.key(&procedure.id)).or_default();
        entry.capabilities = Some(capabilities_hash(&procedure.capabilities));
        entry.approved_at = Some(now);
        self.write(&all)
    }

    /// The plan approved last for `step` of procedure `procedure_id`
    /// (`plan_approval: once`). An unreadable file has none.
    pub fn stored_plan(&self, procedure_id: &str, step: &str) -> Option<Plan> {
        let all = self.read().ok()?;
        let entry = all.get(&self.key(procedure_id))?;
        entry.plans.get(step).map(|p| p.plan.clone())
    }

    /// Keeps `plan` as the approved plan of `step`, in place of the one
    /// before (ADR-004).
    pub fn remember_plan(
        &self,
        procedure_id: &str,
        step: &str,
        plan: &Plan,
        now: Timestamp,
    ) -> Result<(), ApprovalError> {
        let mut all = self.read()?;
        let entry = all.entry(self.key(procedure_id)).or_default();
        let stored = StoredPlan {
            approved_at: now,
            plan: plan.clone(),
        };
        entry.plans.insert(step.to_string(), stored);
        self.write(&all)
    }

    /// This workspace's entries, by procedure id. An unreadable file is an
    /// error, not an empty list.
    pub fn records(&self) -> Result<Vec<ApprovalRecord>, ApprovalError> {
        let prefix = format!("{}/", self.workspace);
        Ok(self
            .read()?
            .into_iter()
            .filter_map(|(key, e)| {
                let id = key.strip_prefix(&prefix)?.to_string();
                Some(ApprovalRecord {
                    procedure_id: id,
                    capabilities: e.capabilities,
                    approved_at: e.approved_at,
                    plans: e
                        .plans
                        .into_iter()
                        .map(|(step, p)| PlanRecord {
                            step,
                            approved_at: p.approved_at,
                            plan: p.plan,
                        })
                        .collect(),
                })
            })
            .collect())
    }

    /// Takes back the approval of procedure `procedure_id`; its stored plans
    /// stay. Says whether there was one.
    pub fn revoke(&self, procedure_id: &str) -> Result<bool, ApprovalError> {
        let mut all = self.read()?;
        let key = self.key(procedure_id);
        let Some(entry) = all.get_mut(&key) else {
            return Ok(false);
        };
        if entry.capabilities.is_none() {
            return Ok(false);
        }
        entry.capabilities = None;
        entry.approved_at = None;
        if entry.plans.is_empty() {
            all.remove(&key);
        }
        self.write(&all)?;
        Ok(true)
    }

    /// Forgets the stored plan of `step`, so that its next plan asks a
    /// person again. Says whether there was one.
    pub fn forget_plan(&self, procedure_id: &str, step: &str) -> Result<bool, ApprovalError> {
        let mut all = self.read()?;
        let key = self.key(procedure_id);
        let Some(entry) = all.get_mut(&key) else {
            return Ok(false);
        };
        if entry.plans.remove(step).is_none() {
            return Ok(false);
        }
        if entry.plans.is_empty() && entry.capabilities.is_none() {
            all.remove(&key);
        }
        self.write(&all)?;
        Ok(true)
    }

    fn write(&self, all: &BTreeMap<String, Entry>) -> Result<(), ApprovalError> {
        let err = |message: String| ApprovalError::File {
            path: self.path.clone(),
            message,
        };
        let text = toml::to_string(all).map_err(|e| err(e.to_string()))?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| err(e.to_string()))?;
        }
        // Write a temporary file, then rename it, so a crash never leaves
        // half a file.
        let tmp = self.path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|e| err(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
                .map_err(|e| err(e.to_string()))?;
        }
        std::fs::rename(&tmp, &self.path).map_err(|e| err(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::procedure::{ValidationContext, parse};

    fn procedure(caps: &str) -> Procedure {
        let src = format!("---\nthymbra: 1\nid: p\n{caps}---\n# P\n");
        parse(Path::new("p.md"), &src, &ValidationContext::default())
            .procedure
            .unwrap()
    }

    #[test]
    fn approval_is_bound_to_the_capabilities_and_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let (ws_a, ws_b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(&ws_a).unwrap();
        std::fs::create_dir_all(&ws_b).unwrap();
        let file = dir.path().join("config").join("approvals.toml");
        let a = ApprovalStore::at(file.clone(), &ws_a);
        let b = ApprovalStore::at(file.clone(), &ws_b);

        let p = procedure("capabilities:\n  plugins: [shell]\n");
        assert!(!a.is_approved(&p));
        a.approve(&p, "2026-12-13T10:00:00Z".parse().unwrap())
            .unwrap();
        assert!(a.is_approved(&p));
        // Another workspace with the same procedure id is not approved.
        assert!(!b.is_approved(&p));
        // A wider block needs a new approval; the order of a list does not matter.
        assert!(!a.is_approved(&procedure("capabilities:\n  plugins: [shell, http]\n")));
        a.approve(
            &procedure("capabilities:\n  plugins: [http, shell]\n"),
            "2026-12-13T11:00:00Z".parse().unwrap(),
        )
        .unwrap();
        assert!(a.is_approved(&procedure("capabilities:\n  plugins: [shell, http]\n")));

        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("capabilities = \"sha256:"), "{text}");
    }

    #[test]
    fn a_stored_plan_is_kept_by_step_next_to_the_approval() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("approvals.toml");
        let store = ApprovalStore::at(file.clone(), dir.path());
        let p = procedure("capabilities:\n  plugins: [http]\n  hosts: [a.example.com]\n");
        let plan = Plan::from_value(serde_json::json!({
            "summary": "Fetch the weather",
            "calls": [{"plugin": "http", "tool": "request", "hosts": ["a.example.com"]}],
            "paths": {"read": ["~/notes"]}
        }))
        .unwrap();
        assert_eq!(store.stored_plan("p", "fetch"), None);

        // Before the procedure approval: the plan alone approves nothing else.
        store
            .remember_plan("p", "fetch", &plan, "2026-12-16T10:00:00Z".parse().unwrap())
            .unwrap();
        assert!(!store.is_approved(&p));
        assert_eq!(store.stored_plan("p", "fetch"), Some(plan.clone()));
        assert_eq!(store.stored_plan("p", "other"), None);

        // Approving the procedure keeps the plan, and a new plan replaces it.
        store
            .approve(&p, "2026-12-16T11:00:00Z".parse().unwrap())
            .unwrap();
        assert!(store.is_approved(&p));
        assert_eq!(store.stored_plan("p", "fetch"), Some(plan.clone()));
        let narrower = Plan::from_value(serde_json::json!({"summary": "Nothing"})).unwrap();
        store
            .remember_plan(
                "p",
                "fetch",
                &narrower,
                "2026-12-16T12:00:00Z".parse().unwrap(),
            )
            .unwrap();
        assert_eq!(store.stored_plan("p", "fetch"), Some(narrower));
        assert!(store.is_approved(&p));

        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains(".plans.fetch"), "{text}");
    }

    #[test]
    fn approvals_and_plans_are_listed_and_taken_back_one_by_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("approvals.toml");
        let (ws_a, ws_b) = (dir.path().join("a"), dir.path().join("b"));
        let a = ApprovalStore::at(file.clone(), &ws_a);
        let b = ApprovalStore::at(file.clone(), &ws_b);
        let p = procedure("capabilities:\n  plugins: [shell]\n");
        let plan = Plan::from_value(serde_json::json!({"summary": "Look"})).unwrap();
        let at: Timestamp = "2026-12-20T10:00:00Z".parse().unwrap();
        a.approve(&p, at).unwrap();
        a.remember_plan("p", "look", &plan, at).unwrap();
        a.remember_plan("q", "sum", &plan, at).unwrap();
        b.approve(&p, at).unwrap();

        let records = a.records().unwrap();
        assert_eq!(records.len(), 2, "only this workspace's: {records:?}");
        assert_eq!(records[0].procedure_id, "p");
        assert_eq!(records[0].approved_at, Some(at));
        assert_eq!(records[0].plans[0].step, "look");
        assert_eq!(records[1].procedure_id, "q");
        assert_eq!(records[1].capabilities, None);

        // Revoking keeps the plans; forgetting the last of them drops the entry.
        assert!(a.revoke("p").unwrap());
        assert!(!a.is_approved(&p));
        assert_eq!(a.stored_plan("p", "look"), Some(plan.clone()));
        assert!(!a.revoke("p").unwrap(), "nothing left to revoke");
        assert!(a.forget_plan("p", "look").unwrap());
        assert!(!a.forget_plan("p", "look").unwrap());
        assert!(a.forget_plan("q", "sum").unwrap());
        assert!(a.records().unwrap().is_empty());
        // The other workspace keeps its approval.
        assert!(b.is_approved(&p));
    }

    #[test]
    fn no_capabilities_needs_no_approval() {
        let dir = tempfile::tempdir().unwrap();
        let store = ApprovalStore::at(dir.path().join("approvals.toml"), dir.path());
        assert!(store.is_approved(&procedure("")));
    }

    #[test]
    fn a_broken_file_approves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("approvals.toml");
        std::fs::write(&file, "not = [valid").unwrap();
        let store = ApprovalStore::at(file, dir.path());
        let p = procedure("capabilities:\n  plugins: [shell]\n");
        assert!(!store.is_approved(&p));
        assert!(
            store.approve(&p, Timestamp::UNIX_EPOCH).is_err(),
            "never overwrites what it cannot read"
        );
    }
}

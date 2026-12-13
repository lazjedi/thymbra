//! The frontmatter and `step` blocks as written, before validation.
//!
//! Every struct uses `deny_unknown_fields`, so a typo is an error rather than a
//! silently ignored field (ADR-013). Values that later checks report on carry a
//! [`Spanned`] position; its line counts from the start of the YAML text it was
//! parsed from, and the validator adds the block's line in the file.

use std::num::NonZeroU32;

use indexmap::IndexMap;
use serde::Deserialize;
use serde_saphyr::Spanned;

use super::model::{Approval, Executor, InputType, Missed, OnFailure, Overlap, PlanApproval};
use crate::duration::Duration;
use crate::workspace::DefaultsOverride;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawFrontmatter {
    // Optional here so that a missing value gets our own message.
    pub thymbra: Option<Spanned<u32>>,
    pub id: Option<Spanned<String>>,
    pub title: Option<String>,
    pub schedule: Option<Spanned<String>>,
    pub tz: Option<Spanned<String>>,
    #[serde(default)]
    pub missed: Missed,
    #[serde(default)]
    pub overlap: Overlap,
    #[serde(default)]
    pub plan_approval: PlanApproval,
    #[serde(default)]
    pub inputs: IndexMap<String, Spanned<RawInput>>,
    #[serde(default)]
    pub capabilities: RawCapabilities,
    #[serde(default)]
    pub defaults: DefaultsOverride,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawInput {
    #[serde(rename = "type")]
    pub ty: InputType,
    pub default: Option<serde_json::Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawCapabilities {
    #[serde(default)]
    pub read: Vec<Spanned<String>>,
    #[serde(default)]
    pub write: Vec<Spanned<String>>,
    #[serde(default)]
    pub hosts: Vec<Spanned<String>>,
    #[serde(default)]
    pub plugins: Vec<Spanned<String>>,
    #[serde(default)]
    pub secrets: Vec<Spanned<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawStep {
    pub id: Option<Spanned<String>>,
    pub executor: Option<Spanned<Executor>>,
    #[serde(default)]
    pub approval: Approval,
    pub when: Option<Spanned<String>>,
    #[serde(default)]
    pub on_failure: OnFailure,
    pub timeout: Option<Duration>,
    pub idempotent: Option<bool>,
    pub retry: Option<NonZeroU32>,
    pub capabilities: Option<RawCapabilities>,
    #[serde(default)]
    pub secrets: Vec<Spanned<String>>,
    #[serde(default)]
    pub env: IndexMap<String, Spanned<String>>,
    pub choice: Option<Vec<Spanned<String>>>,
    pub remind_after: Option<Duration>,
    pub run: Option<Spanned<String>>,
    pub shell: Option<bool>,
    pub tool: Option<Spanned<String>>,
    #[serde(default)]
    pub with: IndexMap<String, Spanned<serde_json::Value>>,
}

impl RawStep {
    /// Names of the fields that are set, for the "applies to" checks.
    pub fn set_fields(&self) -> Vec<&'static str> {
        let mut f = Vec::new();
        let mut add = |set: bool, name| {
            if set {
                f.push(name)
            }
        };
        add(self.timeout.is_some(), "timeout");
        add(self.idempotent.is_some(), "idempotent");
        add(self.retry.is_some(), "retry");
        add(self.capabilities.is_some(), "capabilities");
        add(!self.secrets.is_empty(), "secrets");
        add(!self.env.is_empty(), "env");
        add(self.choice.is_some(), "choice");
        add(self.remind_after.is_some(), "remind_after");
        add(self.run.is_some(), "run");
        add(self.shell.is_some(), "shell");
        add(self.tool.is_some(), "tool");
        add(!self.with.is_empty(), "with");
        f
    }
}

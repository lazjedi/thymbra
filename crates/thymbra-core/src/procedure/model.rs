//! The validated procedure: what the rest of the core works with.
//!
//! Field meanings and defaults are in `docs/spec/procedure-format.md`. Values
//! here have their simple defaults applied (`executor: human`, `approval: none`,
//! …). Defaults that depend on workspace settings (timeouts, retry) stay
//! `None` and are resolved where the workspace config is known.

use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;

use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize, de};

use crate::duration::Duration;
use crate::schedule::Schedule;
use crate::workspace::DefaultsOverride;

/// The procedure format version this core reads (`thymbra: 1`).
pub const FORMAT_VERSION: u32 = 1;

/// Plugins built into the core (ADR-005).
pub const BUILTIN_PLUGINS: [&str; 4] = ["shell", "http", "notify", "git"];

#[derive(Debug, Clone, PartialEq)]
pub struct Procedure {
    pub id: String,
    /// `title:`, else the first `#` heading, else `id`.
    pub title: String,
    pub schedule: Option<Schedule>,
    /// IANA time zone id; always set when `schedule` is.
    pub tz: Option<String>,
    pub missed: Missed,
    pub overlap: Overlap,
    pub plan_approval: PlanApproval,
    pub inputs: IndexMap<String, InputDef>,
    pub capabilities: Capabilities,
    pub defaults: DefaultsOverride,
    /// In file order, which is run order (ADR-011).
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InputDef {
    pub ty: InputType,
    /// Matches `ty`. `None` means the input is required for manual runs.
    pub default: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputType {
    String,
    Number,
    Bool,
}

impl InputType {
    /// Does `v` have this type?
    pub fn accepts(self, v: &serde_json::Value) -> bool {
        match self {
            InputType::String => v.is_string(),
            InputType::Number => v.is_number(),
            InputType::Bool => v.is_boolean(),
        }
    }
}

impl fmt::Display for InputType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            InputType::String => "string",
            InputType::Number => "number",
            InputType::Bool => "bool",
        })
    }
}

/// What to do with occurrences missed while the computer was off (ADR-001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Missed {
    Skip,
    #[default]
    Once,
    All,
}

/// What to do when an occurrence is due while a run is still open (ADR-001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Overlap {
    #[default]
    Skip,
    Queue,
    Allow,
}

/// How often an agent plan must be approved (ADR-004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanApproval {
    #[default]
    PerRun,
    Once,
}

/// The capability ceiling of a procedure, or a step's narrower set (ADR-004).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub read: Vec<String>,
    pub write: Vec<String>,
    pub hosts: Vec<String>,
    pub plugins: Vec<String>,
    pub secrets: Vec<String>,
}

impl Capabilities {
    pub fn is_empty(&self) -> bool {
        self.read.is_empty()
            && self.write.is_empty()
            && self.hosts.is_empty()
            && self.plugins.is_empty()
            && self.secrets.is_empty()
    }
}

/// `path` is `ceiling` or inside it. Compared as text with `/` separators;
/// `~` is not expanded here (it is the same on both sides). Used where both
/// come from what a person wrote: a step's capabilities and the procedure's,
/// an agent's plan and the step's (which refuses `..` first).
pub fn path_within(path: &str, ceiling: &str) -> bool {
    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_string();
    let (path, ceiling) = (norm(path), norm(ceiling));
    path == ceiling || path.starts_with(&format!("{ceiling}/"))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub id: String,
    /// The `##` heading.
    pub title: String,
    /// 1-based line of the `##` heading.
    pub line: u64,
    /// The free Markdown around the step block. For agent steps this is the
    /// task text.
    pub description: String,
    pub executor: Executor,
    pub approval: Approval,
    /// CEL source; checked by the validator.
    pub when: Option<String>,
    pub on_failure: OnFailure,
    pub timeout: Option<Duration>,
    /// Explicit value only; see [`Step::idempotent_default`].
    pub idempotent: Option<bool>,
    pub retry: Option<NonZeroU32>,
    /// `None`: the procedure's ceiling applies.
    pub capabilities: Option<Capabilities>,
    pub secrets: Vec<String>,
    pub env: IndexMap<String, String>,
    pub choice: Option<Vec<String>>,
    pub remind_after: Option<Duration>,
    pub run: Option<String>,
    pub shell: bool,
    pub tool: Option<String>,
    pub with: IndexMap<String, serde_json::Value>,
}

impl Step {
    /// The `idempotent` default from the spec's table, when it can be known
    /// from the file alone. `None` means it depends on run-time facts: an
    /// external plugin's `readOnlyHint` or an agent's approved plan; human
    /// steps are never retried.
    pub fn idempotent_default(&self) -> Option<bool> {
        match &self.executor {
            Executor::Plugin(id) => match id.as_str() {
                "shell" | "notify" | "git" => Some(false),
                "http" => {
                    let method = self
                        .with
                        .get("method")
                        .and_then(|m| m.as_str())
                        .unwrap_or("GET");
                    Some(method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD"))
                }
                _ => None,
            },
            Executor::Agent | Executor::Human => None,
        }
    }

    /// The explicit value, else [`Step::idempotent_default`].
    pub fn idempotent_known(&self) -> Option<bool> {
        self.idempotent.or_else(|| self.idempotent_default())
    }
}

/// Who performs a step (ADR-003).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Executor {
    #[default]
    Human,
    Agent,
    /// `plugin:<id>`
    Plugin(String),
}

impl Executor {
    pub fn plugin_id(&self) -> Option<&str> {
        match self {
            Executor::Plugin(id) => Some(id),
            _ => None,
        }
    }

    pub fn is_plugin(&self, id: &str) -> bool {
        self.plugin_id() == Some(id)
    }

    /// A plugin that is not built into the core.
    pub fn is_external_plugin(&self) -> bool {
        self.plugin_id()
            .is_some_and(|id| !BUILTIN_PLUGINS.contains(&id))
    }
}

impl fmt::Display for Executor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Executor::Human => f.write_str("human"),
            Executor::Agent => f.write_str("agent"),
            Executor::Plugin(id) => write!(f, "plugin:{id}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid executor `{0}`: expected `human`, `agent` or `plugin:<id>`")]
pub struct ExecutorError(String);

impl FromStr for Executor {
    type Err = ExecutorError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "human" => Ok(Executor::Human),
            "agent" => Ok(Executor::Agent),
            _ => match s.strip_prefix("plugin:") {
                Some(id) if is_procedure_id(id) => Ok(Executor::Plugin(id.into())),
                _ => Err(ExecutorError(s.into())),
            },
        }
    }
}

impl<'de> Deserialize<'de> for Executor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(de::Error::custom)
    }
}

/// A human gate around a step (ADR-003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    #[default]
    None,
    Before,
    After,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnFailure {
    #[default]
    Stop,
    Continue,
}

/// `[a-z0-9][a-z0-9-]{0,63}`: procedure ids and plugin ids.
pub fn is_procedure_id(s: &str) -> bool {
    is_id(s, false)
}

/// `[a-z0-9][a-z0-9_-]{0,63}`: step ids.
pub fn is_step_id(s: &str) -> bool {
    is_id(s, true)
}

fn is_id(s: &str, underscore: bool) -> bool {
    let b = s.as_bytes();
    let ok = |c: u8, first: bool| {
        c.is_ascii_lowercase()
            || c.is_ascii_digit()
            || (!first && (c == b'-' || (underscore && c == b'_')))
    };
    (1..=64).contains(&b.len()) && ok(b[0], true) && b[1..].iter().all(|&c| ok(c, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        assert!(is_procedure_id("weekly-photo-backup"));
        assert!(is_procedure_id("2024"));
        assert!(!is_procedure_id("-a"));
        assert!(!is_procedure_id("a_b"));
        assert!(!is_procedure_id("Hello"));
        assert!(!is_procedure_id(""));
        assert!(is_procedure_id(&"a".repeat(64)));
        assert!(!is_procedure_id(&"a".repeat(65)));
        assert!(is_step_id("disk_check-2"));
        assert!(!is_step_id("_a"));
        assert!(!is_step_id("a.b"));
    }

    #[test]
    fn executor_parsing() {
        assert_eq!("human".parse(), Ok(Executor::Human));
        assert_eq!("agent".parse(), Ok(Executor::Agent));
        assert_eq!("plugin:shell".parse(), Ok(Executor::Plugin("shell".into())));
        for bad in ["Human", "plugin:", "plugin:Shell", "shell", "plugin: shell"] {
            assert!(bad.parse::<Executor>().is_err(), "accepted {bad:?}");
        }
        assert_eq!(Executor::Plugin("x".into()).to_string(), "plugin:x");
        assert!(Executor::Plugin("weather".into()).is_external_plugin());
        assert!(!Executor::Plugin("http".into()).is_external_plugin());
    }

    #[test]
    fn input_types() {
        use serde_json::json;
        assert!(InputType::String.accepts(&json!("x")));
        assert!(!InputType::String.accepts(&json!(1)));
        assert!(InputType::Number.accepts(&json!(1.5)));
        assert!(InputType::Bool.accepts(&json!(false)));
    }
}

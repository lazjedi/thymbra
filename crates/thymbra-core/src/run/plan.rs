//! An agent's plan (ADR-004, ADR-018; `docs/spec/interfaces.md`, *Plan
//! format*): the Thymbra calls an agent means to make and the paths it means
//! to use. Once a person approved it, it is the run's permission for that
//! step, and it can only narrow the step's `capabilities`.
//!
//! ```yaml
//! summary: Back up photos and report the size
//! calls:
//!   - plugin: shell
//!     tool: run
//!     command: restic
//!   - plugin: http
//!     tool: request
//!     hosts: [api.example.com]
//! paths:
//!   read: [~/Photos]
//!   write: [/mnt/backup]
//! ```

use serde::{Deserialize, Serialize};

use crate::plugins::http::same_host;
use crate::procedure::{BUILTIN_PLUGINS, Capabilities, path_within};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// What the agent will do, for the person who approves it.
    pub summary: String,
    /// Every Thymbra call it intends to make (`call_tool`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<PlannedCall>,
    #[serde(default, skip_serializing_if = "PlannedPaths::is_empty")]
    pub paths: PlannedPaths,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedCall {
    pub plugin: String,
    pub tool: String,
    /// `shell` only: the program it may run, without arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// `http` only: the hosts it may reach.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedPaths {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write: Vec<String>,
}

impl PlannedPaths {
    pub fn is_empty(&self) -> bool {
        self.read.is_empty() && self.write.is_empty()
    }
}

/// The tools of the built-in plugins, as `call_tool` offers them.
const BUILTIN_TOOLS: [(&str, &[&str]); 4] = [
    ("shell", &["run"]),
    ("http", &["request"]),
    ("notify", &["send"]),
    ("git", &["commit", "push"]),
];

fn builtin_tools(plugin: &str) -> Option<&'static [&'static str]> {
    BUILTIN_TOOLS
        .iter()
        .find(|(id, _)| *id == plugin)
        .map(|(_, tools)| *tools)
}

impl Plan {
    /// Reads a plan as an agent sends it; unknown fields are refused.
    pub fn from_value(v: serde_json::Value) -> Result<Plan, String> {
        serde_json::from_value(v).map_err(|e| format!("the plan cannot be read: {e}"))
    }

    /// The plan as the run log keeps it (`plan_submitted`).
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).expect("plain data")
    }

    /// What keeps this plan from fitting `caps`, the step's capabilities
    /// (its own, else the procedure's). Empty when it fits.
    pub fn problems(&self, caps: &Capabilities) -> Vec<String> {
        let mut out = Vec::new();
        if self.summary.trim().is_empty() {
            out.push("`summary` is empty: say what the agent will do".to_string());
        }
        for (i, c) in self.calls.iter().enumerate() {
            let at = format!("calls[{i}] ({}.{})", c.plugin, c.tool);
            if !caps.plugins.contains(&c.plugin) {
                out.push(format!(
                    "{at}: plugin `{}` is not in the capabilities' `plugins`",
                    c.plugin
                ));
            }
            match builtin_tools(&c.plugin) {
                Some(tools) if !tools.contains(&c.tool.as_str()) => out.push(format!(
                    "{at}: plugin:{} has the tools: {}",
                    c.plugin,
                    tools.join(", ")
                )),
                None if c.tool.trim().is_empty() => out.push(format!("{at}: `tool` is empty")),
                _ => {}
            }
            match (c.plugin == "shell", &c.command) {
                (true, None) => out.push(format!(
                    "{at}: a shell call needs `command`, the program it runs"
                )),
                (true, Some(cmd)) if cmd.trim().is_empty() || cmd.contains(char::is_whitespace) => {
                    out.push(format!(
                        "{at}: `command` is one program name, without arguments"
                    ))
                }
                (false, Some(_)) => out.push(format!("{at}: `command` is for shell calls only")),
                _ => {}
            }
            if c.plugin == "http" {
                if c.hosts.is_empty() {
                    out.push(format!("{at}: an http call needs `hosts`"));
                }
                for h in &c.hosts {
                    if !caps.hosts.iter().any(|x| same_host(x, h)) {
                        out.push(format!(
                            "{at}: host `{h}` is not in the capabilities' `hosts`"
                        ));
                    }
                }
            } else if !c.hosts.is_empty() {
                out.push(format!("{at}: `hosts` is for http calls only"));
            }
            if c.plugin == "git" && self.paths.write.is_empty() {
                out.push(format!(
                    "{at}: git works only inside the plan's `paths.write`, and there is none"
                ));
            }
        }
        let lists = [
            ("read", &self.paths.read, &caps.read),
            ("write", &self.paths.write, &caps.write),
        ];
        for (name, paths, allowed) in lists {
            for p in paths {
                if has_parent(p) {
                    out.push(format!("paths.{name}: `{p}` may not use `..`"));
                } else if !allowed.iter().any(|a| path_within(p, a)) {
                    out.push(format!(
                        "paths.{name}: `{p}` is not inside the capabilities' `{name}`"
                    ));
                }
            }
        }
        out
    }

    /// Whether `approved`, a plan approved before, covers every call, host
    /// and path of this one, so it may pass without asking
    /// (`plan_approval: once`, ADR-004). A call is covered by one with the
    /// same plugin, tool and command; a host by any host of `approved`; a
    /// path by a path it lies in.
    pub fn covered_by(&self, approved: &Plan) -> bool {
        let calls = self.calls.iter().all(|c| {
            approved
                .calls
                .iter()
                .any(|a| a.plugin == c.plugin && a.tool == c.tool && a.command == c.command)
        });
        let approved_hosts: Vec<&String> = approved.calls.iter().flat_map(|a| &a.hosts).collect();
        let hosts = self
            .calls
            .iter()
            .flat_map(|c| &c.hosts)
            .all(|h| approved_hosts.iter().any(|a| same_host(a, h)));
        let within = |mine: &[String], theirs: &[String]| {
            mine.iter()
                .all(|p| theirs.iter().any(|a| path_within(p, a)))
        };
        calls
            && hosts
            && within(&self.paths.read, &approved.paths.read)
            && within(&self.paths.write, &approved.paths.write)
    }

    /// This plan with the calls and paths of `extension` added, those it
    /// does not have yet (ADR-018: an approved plan extension). The summary
    /// stays.
    pub fn extended(&self, extension: &Plan) -> Plan {
        let mut out = self.clone();
        for c in &extension.calls {
            if !out.calls.contains(c) {
                out.calls.push(c.clone());
            }
        }
        let lists = [
            (&mut out.paths.read, &extension.paths.read),
            (&mut out.paths.write, &extension.paths.write),
        ];
        for (mine, theirs) in lists {
            for p in theirs {
                if !mine.contains(p) {
                    mine.push(p.clone());
                }
            }
        }
        out
    }

    /// Whether every planned call only reads, which makes `true` the
    /// step's `idempotent` default (ADR-018). No built-in tool counts:
    /// `http.request` may also send a `POST`. An external tool counts when
    /// `reads` says so: its server's `readOnlyHint`, once it was heard.
    pub fn read_only(&self, reads: impl Fn(&PlannedCall) -> bool) -> bool {
        self.calls
            .iter()
            .all(|c| !BUILTIN_PLUGINS.contains(&c.plugin.as_str()) && reads(c))
    }

    /// Whether the plan has a `plugin:shell` call, which approval screens
    /// must warn about (ADR-004).
    pub fn uses_shell(&self) -> bool {
        self.calls.iter().any(|c| c.plugin == "shell")
    }
}

/// A path with a `..` part: lexically inside a folder, it could still lead
/// out of it.
fn has_parent(path: &str) -> bool {
    path.split(['/', '\\']).any(|part| part == "..")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn caps() -> Capabilities {
        Capabilities {
            read: vec!["~/Photos".into()],
            write: vec!["/mnt/backup".into()],
            hosts: vec!["api.example.com".into()],
            plugins: vec![
                "shell".into(),
                "http".into(),
                "git".into(),
                "weather".into(),
            ],
            secrets: vec![],
        }
    }

    fn plan(v: serde_json::Value) -> Plan {
        Plan::from_value(v).unwrap()
    }

    /// The example of `docs/spec/interfaces.md`.
    fn example() -> Plan {
        plan(json!({
            "summary": "Back up photos and report the size",
            "calls": [
                {"plugin": "shell", "tool": "run", "command": "restic"},
                {"plugin": "http", "tool": "request", "hosts": ["api.example.com"]}
            ],
            "paths": {"read": ["~/Photos"], "write": ["/mnt/backup"]}
        }))
    }

    #[test]
    fn the_spec_example_fits_its_capabilities() {
        assert_eq!(example().problems(&caps()), Vec::<String>::new());
        assert!(example().uses_shell());
        assert!(!example().read_only(|_| true));
    }

    #[test]
    fn unknown_fields_are_refused() {
        let e = Plan::from_value(json!({"summary": "x", "steps": []})).unwrap_err();
        assert!(e.contains("unknown field `steps`"), "{e}");
        let e = Plan::from_value(json!({"calls": []})).unwrap_err();
        assert!(e.contains("summary"), "{e}");
    }

    #[test]
    fn a_plan_may_not_reach_past_the_capabilities() {
        let p = plan(json!({
            "summary": " ",
            "calls": [
                {"plugin": "notify", "tool": "send"},
                {"plugin": "shell", "tool": "exec", "command": "rm -rf"},
                {"plugin": "http", "tool": "request", "hosts": ["evil.example.com"]},
                {"plugin": "http", "tool": "request"},
                {"plugin": "weather", "tool": "forecast", "command": "x", "hosts": ["h"]},
                {"plugin": "git", "tool": "commit"}
            ],
            "paths": {"read": ["~/Photos/../.ssh", "~/Documents"], "write": []}
        }));
        let problems = p.problems(&caps());
        let expected = [
            "`summary` is empty",
            "calls[0] (notify.send): plugin `notify` is not in the capabilities' `plugins`",
            "calls[1] (shell.exec): plugin:shell has the tools: run",
            "calls[1] (shell.exec): `command` is one program name",
            "calls[2] (http.request): host `evil.example.com` is not in",
            "calls[3] (http.request): an http call needs `hosts`",
            "calls[4] (weather.forecast): `command` is for shell calls only",
            "calls[4] (weather.forecast): `hosts` is for http calls only",
            "calls[5] (git.commit): git works only inside the plan's `paths.write`",
            "paths.read: `~/Photos/../.ssh` may not use `..`",
            "paths.read: `~/Documents` is not inside the capabilities' `read`",
        ];
        assert_eq!(problems.len(), expected.len(), "{problems:#?}");
        for (got, want) in problems.iter().zip(expected) {
            assert!(got.starts_with(want), "{got:?} should start with {want:?}");
        }
    }

    #[test]
    fn hosts_and_sub_folders_fit() {
        let p = plan(json!({
            "summary": "s",
            "calls": [{"plugin": "http", "tool": "request", "hosts": ["API.example.com"]}],
            "paths": {"read": ["~/Photos/2026"], "write": ["/mnt/backup/photos"]}
        }));
        assert_eq!(p.problems(&caps()), Vec::<String>::new());
    }

    #[test]
    fn a_narrower_plan_is_covered_by_the_approved_one() {
        let approved = example();
        let narrower = plan(json!({
            "summary": "Only the size",
            "calls": [{"plugin": "http", "tool": "request", "hosts": ["api.example.com"]}],
            "paths": {"read": ["~/Photos/2026"]}
        }));
        assert!(narrower.covered_by(&approved));
        assert!(approved.covered_by(&approved));
        assert!(plan(json!({"summary": "nothing"})).covered_by(&approved));

        let wider = [
            // Another command.
            json!({"summary": "s", "calls": [{"plugin": "shell", "tool": "run", "command": "rm"}]}),
            // Another host.
            json!({"summary": "s", "calls": [{"plugin": "http", "tool": "request", "hosts": ["b.example.com"]}]}),
            // Another tool.
            json!({"summary": "s", "calls": [{"plugin": "git", "tool": "push"}], "paths": {"write": ["/mnt/backup"]}}),
            // A path outside, or a read path only approved for writing.
            json!({"summary": "s", "paths": {"read": ["~/Documents"]}}),
            json!({"summary": "s", "paths": {"read": ["/mnt/backup"]}}),
        ];
        for w in wider {
            assert!(!plan(w.clone()).covered_by(&approved), "{w}");
        }
    }

    #[test]
    fn a_plan_reads_only_without_calls_or_with_reading_external_tools() {
        assert!(plan(json!({"summary": "think"})).read_only(|_| false));
        let one =
            plan(json!({"summary": "s", "calls": [{"plugin": "weather", "tool": "forecast"}]}));
        assert!(!one.read_only(|_| false));
        assert!(one.read_only(|c| c.tool == "forecast"));
        // A built-in tool never counts.
        let http = plan(
            json!({"summary": "s", "calls": [{"plugin": "http", "tool": "request", "hosts": ["a.b"]}]}),
        );
        assert!(!http.read_only(|_| true));
    }

    #[test]
    fn the_log_keeps_what_was_given() {
        let p = example();
        assert_eq!(Plan::from_value(p.to_value()).unwrap(), p);
        // Empty lists are left out.
        assert_eq!(
            plan(json!({"summary": "s"})).to_value(),
            json!({"summary": "s"})
        );
    }
}

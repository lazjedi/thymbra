//! What the commands print. Each function returns the text, so tests can
//! check it without a terminal.

use std::fmt::Write;
use std::path::Path;

use jiff::Timestamp;
use serde_json::Value;
use thymbra_core::procedure::{Executor, Procedure};
use thymbra_core::run::Plan;
use thymbra_faces::protocol::{DaemonStatus, ProcedureInfo, RunInfo, RunPage, StepInfo};

/// Times are shown in UTC, to the second, as in the run logs.
pub fn time(t: Timestamp) -> String {
    t.strftime("%Y-%m-%d %H:%M:%SZ").to_string()
}

/// Rows padded into columns; the last column is not padded.
pub fn table(header: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let mut out = String::new();
    let all = std::iter::once(header.iter().map(|h| h.to_string()).collect::<Vec<_>>())
        .chain(rows.iter().cloned());
    for row in all {
        let last = row.len() - 1;
        for (i, cell) in row.iter().enumerate() {
            if i == last {
                out.push_str(cell);
            } else {
                let pad = widths[i] - cell.chars().count();
                let _ = write!(out, "{cell}{}  ", " ".repeat(pad));
            }
        }
        out = out.trim_end().to_string();
        out.push('\n');
    }
    out
}

pub fn procedures(list: &[ProcedureInfo]) -> String {
    if list.is_empty() {
        return "No procedures yet; create one with `thymbra new <id>`\n".into();
    }
    let rows: Vec<Vec<String>> = list
        .iter()
        .map(|p| {
            vec![
                p.id.clone().unwrap_or_else(|| p.path.display().to_string()),
                p.state.clone(),
                p.schedule.clone().unwrap_or_else(|| "-".into()),
                p.next_run.map(time).unwrap_or_else(|| "-".into()),
                p.title.clone().unwrap_or_default(),
            ]
        })
        .collect();
    let mut out = table(&["ID", "STATE", "SCHEDULE", "NEXT RUN", "TITLE"], &rows);
    if list.iter().any(|p| p.state == "invalid") {
        out.push_str("\nInvalid procedures do not run; `thymbra validate` shows why.\n");
    }
    if list.iter().any(|p| p.state == "needs_approval") {
        out.push_str(
            "Procedures that need approval do not run until `thymbra approve-procedure <id>`.\n",
        );
    }
    out
}

/// A page of runs, newest at the bottom, and how many older ones it leaves
/// out.
pub fn runs(page: &RunPage) -> String {
    if page.runs.is_empty() {
        return "No runs\n".into();
    }
    let rows: Vec<Vec<String>> = page
        .runs
        .iter()
        .rev()
        .map(|r| {
            vec![
                r.run_id.to_string(),
                r.procedure_id.clone(),
                r.status.clone().unwrap_or_else(|| "unreadable".into()),
                r.trigger.clone(),
                time(r.scheduled_for),
            ]
        })
        .collect();
    let mut out = table(
        &["RUN", "PROCEDURE", "STATUS", "TRIGGER", "SCHEDULED FOR"],
        &rows,
    );
    let older = page.total.saturating_sub(page.runs.len());
    if older > 0 {
        let s = if older == 1 { "" } else { "s" };
        out.push_str(&format!(
            "{older} older run{s} not shown: -n {} or --all\n",
            page.total
        ));
    }
    out
}

/// `path` relative to `root` if it is inside it.
fn relative(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// A value on one line: text as it is, anything else as JSON.
fn one_line(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max).collect();
        format!("{cut}…")
    }
}

pub fn run(info: &RunInfo, root: &Path) -> String {
    let s = &info.summary;
    let mut out = String::new();
    let status = s.status.as_deref().unwrap_or("unreadable");
    let _ = writeln!(out, "Run        {}", s.run_id);
    let _ = writeln!(out, "Procedure  {}", s.procedure_id);
    match &info.end_reason {
        Some(reason) => {
            let _ = writeln!(out, "Status     {status} ({reason})");
        }
        None => {
            let _ = writeln!(out, "Status     {status}");
        }
    }
    let _ = writeln!(
        out,
        "Trigger    {}, for {}",
        s.trigger,
        time(s.scheduled_for)
    );
    let _ = writeln!(out, "File       {}", relative(&s.path, root));

    if let Some(e) = &info.state_error {
        let _ = writeln!(out, "\nThe state cannot be shown: {e}");
    }
    if !info.steps.is_empty() {
        out.push_str("\nSteps\n");
        let id_w = info.steps.iter().map(|st| st.id.len()).max().unwrap_or(0);
        let ex_w = info
            .steps
            .iter()
            .map(|st| st.executor.len())
            .max()
            .unwrap_or(0);
        let indent = " ".repeat(2 + id_w + 2);
        for st in &info.steps {
            let attempt = if st.attempt > 1 {
                format!(", attempt {}", st.attempt)
            } else {
                String::new()
            };
            let _ = writeln!(
                out,
                "  {:id_w$}  {:ex_w$}  {}{attempt}",
                st.id, st.executor, st.status
            );
            for (k, v) in &st.outputs {
                let text = one_line(v);
                let mut lines = text.lines();
                let first = lines.next().unwrap_or("");
                let _ = writeln!(out, "{indent}{k}: {first}");
                for more in lines {
                    let _ = writeln!(out, "{indent}  {more}");
                }
            }
            if let Some(m) = &st.message {
                let _ = writeln!(out, "{indent}message: {m}");
            }
            if let Some(f) = &st.output_file {
                let _ = writeln!(out, "{indent}output: {f}");
            }
            if let Some(plan) = &st.plan {
                let state = if st.plan_approved {
                    "approved"
                } else {
                    "submitted"
                };
                let _ = writeln!(out, "{indent}plan ({state}):");
                out.push_str(&plan_lines(plan, &format!("{indent}  ")));
            }
            if let Some(ext) = &st.extension {
                let _ = writeln!(out, "{indent}plan extension (submitted):");
                out.push_str(&plan_lines(ext, &format!("{indent}  ")));
            }
        }
        for st in &info.steps {
            let (what, plan) = if waits_for_plan(st) {
                ("its plan", st.plan.as_ref())
            } else if waits_for_extension(st) {
                ("its plan extension", st.extension.as_ref())
            } else {
                continue;
            };
            let _ = writeln!(
                out,
                "\n`{}` waits for {what} to be approved: thymbra approve {} {}",
                st.id, s.run_id, st.id
            );
            out.push_str(&plan_notes(plan));
        }
    }
    if !info.warnings.is_empty() {
        out.push_str("\nWarnings\n");
        for w in &info.warnings {
            let _ = writeln!(out, "  {w}");
        }
    }
    if !info.events.is_empty() {
        out.push_str("\nEvents\n");
        let seq_w = info
            .events
            .last()
            .map(|e| e.seq.to_string().len())
            .unwrap_or(1);
        for e in &info.events {
            let kind = e.event["type"].as_str().unwrap_or("?");
            let mut line = format!("  {:>seq_w$}  {}  {kind}", e.seq, time(e.at));
            if let Value::Object(fields) = &e.event {
                for (k, v) in fields.iter().filter(|(k, _)| *k != "type") {
                    let _ = write!(line, " {k}={}", shorten(&one_line(v), 60));
                }
            }
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

pub fn status(s: &DaemonStatus) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "The daemon is running");
    let _ = writeln!(out, "  pid        {}", s.pid);
    let _ = writeln!(out, "  version    {}", s.version);
    let _ = writeln!(out, "  workspace  {}", s.workspace.display());
    let _ = writeln!(out, "  since      {}", time(s.started));
    let http = match &s.http {
        Some(addr) => format!("http://{addr} (for the UI)"),
        None => "off".into(),
    };
    let _ = writeln!(out, "  local HTTP {http}");
    let _ = writeln!(out, "  open runs  {}", s.open_runs);
    for p in &s.problems {
        let _ = writeln!(out, "  problem    {p}");
    }
    out
}

/// Whether the step waits for a person to approve its agent's plan.
fn waits_for_plan(st: &StepInfo) -> bool {
    st.what.as_deref() == Some("plan")
}

/// Whether the step waits for a person to approve more calls or paths for
/// its agent's plan (ADR-018).
fn waits_for_extension(st: &StepInfo) -> bool {
    st.what.as_deref() == Some("plan_extension")
}

/// An agent's plan, one line per part, each with `indent`.
pub fn plan_lines(plan: &Value, indent: &str) -> String {
    let Ok(p) = serde_json::from_value::<Plan>(plan.clone()) else {
        return format!("{indent}{}\n", one_line(plan));
    };
    let mut out = format!("{indent}{}\n", p.summary);
    if !p.calls.is_empty() {
        let calls: Vec<String> = p
            .calls
            .iter()
            .map(|c| {
                let mut limits: Vec<String> = c.command.iter().cloned().collect();
                limits.extend(c.hosts.iter().cloned());
                if limits.is_empty() {
                    format!("{}.{}", c.plugin, c.tool)
                } else {
                    format!("{}.{} ({})", c.plugin, c.tool, limits.join(", "))
                }
            })
            .collect();
        let _ = writeln!(out, "{indent}calls: {}", calls.join(", "));
    }
    if !p.paths.read.is_empty() {
        let _ = writeln!(out, "{indent}read: {}", p.paths.read.join(", "));
    }
    if !p.paths.write.is_empty() {
        let _ = writeln!(out, "{indent}write: {}", p.paths.write.join(", "));
    }
    out
}

/// What a plan approval does not cover (ADR-004, ADR-018).
fn plan_notes(plan: Option<&Value>) -> String {
    let mut out = String::from(
        "Note: the agent's own tools (files, web, …) are outside Thymbra's control; approving the plan covers only the calls it makes through Thymbra.\n",
    );
    let shell = plan
        .and_then(|v| serde_json::from_value::<Plan>(v.clone()).ok())
        .is_some_and(|p| p.uses_shell());
    if shell {
        out.push_str(
            "Note: plugin:shell calls run with your permissions; `read` and `write` are not enforced for them.\n",
        );
    }
    out
}

/// What `approve <run> <step>` approved: the step as it was before.
pub fn approved_step(before: Option<&StepInfo>, step: &str) -> String {
    let (what, plan) = match before {
        Some(st) if waits_for_plan(st) => ("plan", st.plan.as_ref()),
        Some(st) if waits_for_extension(st) => ("plan extension", st.extension.as_ref()),
        _ => return format!("Approved `{step}`\n"),
    };
    let mut out = format!("Approved the {what} of `{step}`:\n");
    if let Some(plan) = plan {
        out.push_str(&plan_lines(plan, "  "));
    }
    out.push_str(&plan_notes(plan));
    out
}

/// What `approve-procedure` approved (ADR-004).
pub fn approved(p: &Procedure) -> String {
    let c = &p.capabilities;
    let mut out = format!("Approved the capabilities of `{}`", p.id);
    let lists = [
        ("plugins", &c.plugins),
        ("read", &c.read),
        ("write", &c.write),
        ("hosts", &c.hosts),
        ("secrets", &c.secrets),
    ];
    if lists.iter().all(|(_, l)| l.is_empty()) {
        out.push_str(" (it asks for none)\n");
        return out;
    }
    out.push_str(":\n");
    for (name, list) in lists.iter().filter(|(_, l)| !l.is_empty()) {
        let _ = writeln!(out, "  {name}: {}", list.join(", "));
    }
    let shell = p
        .steps
        .iter()
        .any(|s| matches!(&s.executor, Executor::Plugin(id) if id == "shell"));
    if shell {
        out.push_str(
            "Note: plugin:shell steps run with your permissions; `read` and `write` are not enforced for them.\n",
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_line_up() {
        let t = table(
            &["A", "BB", "C"],
            &[
                vec!["xxx".into(), "y".into(), "z".into()],
                vec!["x".into(), "".into(), "zz".into()],
            ],
        );
        assert_eq!(t, "A    BB  C\nxxx  y   z\nx        zz\n");
    }

    /// An agent step that waits for the approval of `what`.
    fn agent_step(what: &str, plan: Value) -> StepInfo {
        StepInfo {
            id: "g".into(),
            title: "Back up".into(),
            executor: "agent".into(),
            status: format!("waiting (needs_approval: {what})"),
            state: "waiting".into(),
            reason: Some("needs_approval".into()),
            what: Some(what.into()),
            since: None,
            started_at: None,
            retry_at: None,
            attempt: 0,
            outputs: Default::default(),
            message: None,
            output_file: None,
            agent: Some("claude".into()),
            plan: Some(plan),
            plan_approved: false,
            extension: None,
            review: None,
            calls: Vec::new(),
            definition: Default::default(),
            filled: Default::default(),
        }
    }

    #[test]
    fn a_plan_is_shown_with_what_it_does_not_cover() {
        let plan = serde_json::json!({
            "summary": "Back up photos",
            "calls": [
                {"plugin": "shell", "tool": "run", "command": "restic"},
                {"plugin": "http", "tool": "request", "hosts": ["a.example.com", "b.example.com"]},
                {"plugin": "weather", "tool": "forecast"}
            ],
            "paths": {"read": ["~/Photos"], "write": ["/mnt/backup"]}
        });
        let st = agent_step("plan", plan);
        let text = approved_step(Some(&st), "g");
        assert_eq!(
            text,
            "Approved the plan of `g`:\n  Back up photos\n  calls: shell.run (restic), http.request (a.example.com, b.example.com), weather.forecast\n  read: ~/Photos\n  write: /mnt/backup\nNote: the agent's own tools (files, web, …) are outside Thymbra's control; approving the plan covers only the calls it makes through Thymbra.\nNote: plugin:shell calls run with your permissions; `read` and `write` are not enforced for them.\n"
        );
        // Another gate: just its name.
        let gate = agent_step("after", Value::Null);
        assert_eq!(approved_step(Some(&gate), "g"), "Approved `g`\n");
        assert_eq!(approved_step(None, "g"), "Approved `g`\n");
        // Without a shell call, only the first note.
        let calm = agent_step("plan", serde_json::json!({"summary": "Think"}));
        let text = approved_step(Some(&calm), "g");
        assert!(text.contains("own tools"), "{text}");
        assert!(!text.contains("plugin:shell"), "{text}");
    }

    #[test]
    fn a_plan_extension_is_shown_with_its_notes() {
        let mut st = agent_step("plan_extension", serde_json::json!({"summary": "Think"}));
        st.plan_approved = true;
        st.extension = Some(serde_json::json!({
            "summary": "One more call: shell.run (restic)",
            "calls": [{"plugin": "shell", "tool": "run", "command": "restic"}]
        }));
        let text = approved_step(Some(&st), "g");
        assert_eq!(
            text,
            "Approved the plan extension of `g`:\n  One more call: shell.run (restic)\n  calls: shell.run (restic)\nNote: the agent's own tools (files, web, …) are outside Thymbra's control; approving the plan covers only the calls it makes through Thymbra.\nNote: plugin:shell calls run with your permissions; `read` and `write` are not enforced for them.\n"
        );
    }

    #[test]
    fn long_values_are_cut() {
        assert_eq!(shorten("abcdef", 3), "abc…");
        assert_eq!(shorten("abc", 3), "abc");
    }
}

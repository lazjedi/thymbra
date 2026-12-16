//! What the commands print. Each function returns the text, so tests can
//! check it without a terminal.

use std::fmt::Write;
use std::path::Path;

use jiff::Timestamp;
use serde_json::Value;
use thymbra_core::procedure::{Executor, Procedure};
use thymbra_faces::protocol::{DaemonStatus, ProcedureInfo, RunInfo, RunSummary};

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

pub fn runs(list: &[RunSummary]) -> String {
    if list.is_empty() {
        return "No runs\n".into();
    }
    let rows: Vec<Vec<String>> = list
        .iter()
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
    table(
        &["RUN", "PROCEDURE", "STATUS", "TRIGGER", "SCHEDULED FOR"],
        &rows,
    )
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

    #[test]
    fn long_values_are_cut() {
        assert_eq!(shorten("abcdef", 3), "abc…");
        assert_eq!(shorten("abc", 3), "abc");
    }
}

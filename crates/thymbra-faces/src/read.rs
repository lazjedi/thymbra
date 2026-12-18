//! Answers to the read-only requests (`list`, `runs`, `show`, and a step's
//! output for the UI), from the files alone: no lock, no writes (ADR-017).
//! The daemon and a CLI without a daemon call the same functions, so both
//! print the same.

use std::io;
use std::path::PathBuf;

use jiff::Timestamp;
use serde::Serialize;
use thymbra_core::approvals::ApprovalStore;
use thymbra_core::diagnostics::Diagnostic;
use thymbra_core::interp::{Reference, Template};
use thymbra_core::procedure::{Procedure, Step};
use thymbra_core::run::{self, RunStatus, StepState, StepStatus};
use thymbra_core::runlog::store::{self, RunScan};
use thymbra_core::runlog::{Event, EventRecord, OccurrenceSkipReason, sidecar_dir};
use thymbra_core::views::{self, FindError, ProcedureView, RunView, Waiting};
use thymbra_core::workspace::{Workspace, WorkspaceError};

use crate::protocol::{
    CallInfo, CapabilitiesInfo, DiagnosticInfo, EventInfo, InputOutline, MissedInfo,
    ProcedureDetail, ProcedureInfo, ProcedureOutline, ReviewInfo, RunInfo, RunSummary,
    StepDefinition, StepInfo, StepOutline, WaitingInfo,
};

/// Every procedure file with its state and next scheduled run.
pub fn procedures(
    ws: &Workspace,
    approvals: &ApprovalStore,
    now: Timestamp,
) -> Result<Vec<ProcedureInfo>, WorkspaceError> {
    let set = ws.load_procedures()?;
    let scan = store::scan(&ws.runs_dir(), None);
    Ok(views::procedures(&set, &scan, approvals, now)
        .into_iter()
        .map(procedure_info)
        .collect())
}

#[derive(Debug, thiserror::Error)]
pub enum ProcedureError {
    #[error("no procedure `{0}`")]
    NotFound(String),
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
}

/// The procedure with `id`, valid or not, with its file as written and,
/// when it is valid, what it says.
pub fn procedure(
    ws: &Workspace,
    approvals: &ApprovalStore,
    now: Timestamp,
    id: &str,
) -> Result<ProcedureDetail, ProcedureError> {
    let set = ws.load_procedures()?;
    let scan = store::scan(&ws.runs_dir(), Some(id));
    // One view per entry, in the same order.
    let (entry, view) = set
        .entries
        .iter()
        .zip(views::procedures(&set, &scan, approvals, now))
        .find(|(_, v)| v.id.as_deref() == Some(id))
        .ok_or_else(|| ProcedureError::NotFound(id.into()))?;
    Ok(ProcedureDetail {
        info: procedure_info(view),
        source: entry.src.clone(),
        outline: entry.parsed.procedure.as_ref().map(outline),
    })
}

/// The runs, oldest first, optionally of one procedure or in one status.
pub fn runs(ws: &Workspace, procedure: Option<&str>, status: Option<RunStatus>) -> Vec<RunSummary> {
    let scan = scan(ws, procedure);
    views::runs(&scan, procedure, status)
        .into_iter()
        .map(run_summary)
        .collect()
}

/// One run by its id or the start of it.
pub fn run(ws: &Workspace, query: &str) -> Result<RunInfo, FindError> {
    let scan = scan(ws, None);
    let stored = views::find(&scan, query)?;
    let detail = views::run_detail(stored);
    let mut info = RunInfo {
        summary: run_summary(detail.view),
        steps: Vec::new(),
        warnings: Vec::new(),
        end_reason: None,
        state_error: None,
        skipped_occurrences: 0,
        missed: missed(&detail.events),
        events: detail
            .events
            .iter()
            .map(|e| EventInfo {
                seq: e.seq,
                at: e.at,
                event: serde_json::to_value(&e.event).unwrap_or_default(),
            })
            .collect(),
    };
    match detail.state {
        Ok((procedure, state)) => {
            info.steps = procedure
                .steps
                .iter()
                .filter_map(|step| {
                    let s = state.steps.get(&step.id)?;
                    let lookup = |r: &Reference| run::reference_text(&detail.header, &state, r);
                    Some(step_info(step, s, &detail.events, &lookup))
                })
                .collect();
            info.skipped_occurrences = state.skipped_occurrences;
            info.warnings = state
                .warnings
                .iter()
                .map(|w| match &w.step {
                    Some(step) => format!("{step}: {}", w.message),
                    None => w.message.clone(),
                })
                .collect();
            info.end_reason = state.end_reason.clone();
        }
        Err(e) => info.state_error = Some(e),
    }
    Ok(info)
}

#[derive(Debug, thiserror::Error)]
pub enum OutputError {
    #[error(transparent)]
    Find(#[from] FindError),
    #[error("the run has no step `{0}`")]
    NoStep(String),
    #[error("step `{step}` has no output file for attempt {attempt}")]
    NoOutput { step: String, attempt: u32 },
    #[error("step `{0}` has not started")]
    NotStarted(String),
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// The output file of a step's attempt, as text: `<step>.<attempt>.log` in
/// the run's sidecar folder. `attempt: None`: the latest attempt, also while
/// it runs. Human and `notify` steps have no output file.
pub fn output(
    ws: &Workspace,
    query: &str,
    step: &str,
    attempt: Option<u32>,
) -> Result<String, OutputError> {
    let info = run(ws, query)?;
    // Only a step of the run: its id never leaves the sidecar folder.
    let s = info
        .steps
        .iter()
        .find(|s| s.id == step)
        .ok_or_else(|| OutputError::NoStep(step.into()))?;
    let attempt = match attempt {
        Some(a) => a,
        None if s.attempt == 0 => return Err(OutputError::NotStarted(step.into())),
        None => s.attempt,
    };
    let path = sidecar_dir(&info.summary.path).join(format!("{}.{attempt}.log", s.id));
    match std::fs::read(&path) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(OutputError::NoOutput {
            step: step.into(),
            attempt,
        }),
        Err(source) => Err(OutputError::Read { path, source }),
    }
}

/// A run status by its name, e.g. `waiting`.
pub fn parse_status(s: &str) -> Option<RunStatus> {
    [
        RunStatus::Pending,
        RunStatus::Running,
        RunStatus::Waiting,
        RunStatus::Succeeded,
        RunStatus::Failed,
        RunStatus::Cancelled,
        RunStatus::Skipped,
    ]
    .into_iter()
    .find(|st| st.as_str() == s)
}

fn scan(ws: &Workspace, procedure: Option<&str>) -> RunScan {
    store::scan(&ws.runs_dir(), procedure)
}

fn procedure_info(v: ProcedureView) -> ProcedureInfo {
    ProcedureInfo {
        id: v.id,
        title: v.title,
        path: v.path,
        state: v.state.as_str().into(),
        schedule: v.schedule,
        tz: v.tz,
        next_run: v.next_run,
        diagnostics: v.diagnostics.iter().map(diagnostic_info).collect(),
    }
}

fn diagnostic_info(d: &Diagnostic) -> DiagnosticInfo {
    DiagnosticInfo {
        severity: if d.is_error() { "error" } else { "warning" }.into(),
        line: d.line,
        field: d.field.clone(),
        message: d.message.clone(),
        hint: d.hint.clone(),
    }
}

fn outline(p: &Procedure) -> ProcedureOutline {
    let c = &p.capabilities;
    ProcedureOutline {
        missed: snake(&p.missed),
        overlap: snake(&p.overlap),
        plan_approval: snake(&p.plan_approval),
        inputs: p
            .inputs
            .iter()
            .map(|(name, def)| InputOutline {
                name: name.clone(),
                ty: def.ty.to_string(),
                default: def.default.clone(),
            })
            .collect(),
        capabilities: CapabilitiesInfo {
            read: c.read.clone(),
            write: c.write.clone(),
            hosts: c.hosts.clone(),
            plugins: c.plugins.clone(),
            secrets: c.secrets.clone(),
        },
        steps: p
            .steps
            .iter()
            .map(|s| StepOutline {
                id: s.id.clone(),
                title: s.title.clone(),
                executor: s.executor.to_string(),
                definition: definition(s),
            })
            .collect(),
    }
}

/// The step's block as written; secrets stay `${{ secrets.x }}`.
fn definition(s: &Step) -> StepDefinition {
    StepDefinition {
        description: s.description.clone(),
        approval: snake(&s.approval),
        when: s.when.clone(),
        on_failure: snake(&s.on_failure),
        choice: s.choice.clone(),
        secrets: s.secrets.clone(),
        run: s.run.clone(),
        shell: s.shell,
        tool: s.tool.clone(),
        with: s.with.clone(),
        env: s.env.clone(),
    }
}

fn run_summary(v: RunView) -> RunSummary {
    RunSummary {
        run_id: v.run_id,
        procedure_id: v.procedure_id,
        trigger: snake(&v.trigger),
        scheduled_for: v.scheduled_for,
        created: v.created,
        status: v.status.map(|s| s.as_str().into()),
        path: v.path,
        title: v.title,
        started_at: v.started_at,
        ended_at: v.ended_at,
        waiting: v.waiting.iter().map(waiting_info).collect(),
    }
}

fn waiting_info(w: &Waiting) -> WaitingInfo {
    WaitingInfo {
        step: w.step.clone(),
        title: w.title.clone(),
        reason: snake(&w.reason),
        what: w.what.as_ref().map(snake),
        since: w.since,
    }
}

fn step_info(
    step: &Step,
    s: &StepState,
    events: &[EventRecord],
    lookup: &dyn Fn(&Reference) -> Option<String>,
) -> StepInfo {
    let (reason, what) = match &s.status {
        StepStatus::Waiting { reason, what } => (Some(snake(reason)), what.as_ref().map(snake)),
        StepStatus::Failed(reason) => (Some(snake(reason)), None),
        StepStatus::Skipped(reason) => (Some(snake(reason)), None),
        _ => (None, None),
    };
    StepInfo {
        id: step.id.clone(),
        title: step.title.clone(),
        executor: step.executor.to_string(),
        status: step_status(&s.status),
        state: state_name(&s.status).into(),
        reason,
        what,
        since: s.since,
        started_at: s.started_at,
        retry_at: match s.status {
            StepStatus::RetryScheduled { at } => Some(at),
            _ => None,
        },
        attempt: s.attempt,
        outputs: s.outputs.clone(),
        message: s.message.clone(),
        output_file: s.output_file.clone(),
        agent: s.agent.clone(),
        plan: s.plan.clone(),
        plan_approved: s.plan_approved,
        extension: s.extension.clone(),
        review: s.review.as_ref().map(|(outputs, output_file)| ReviewInfo {
            outputs: outputs.clone(),
            output_file: output_file.clone(),
        }),
        calls: calls(&step.id, events),
        definition: definition(step),
        filled: filled(definition(step), lookup),
    }
}

/// `d` with the values `lookup` knows in its `${{ … }}`: the description
/// and what the step runs (`run`, `tool`, `with`, `env`). A string that is
/// not a template is left as it is.
fn filled(mut d: StepDefinition, lookup: &dyn Fn(&Reference) -> Option<String>) -> StepDefinition {
    let text = |s: &str| match Template::parse(s) {
        Ok(t) => t.render_known(lookup),
        Err(_) => s.to_string(),
    };
    d.description = text(&d.description);
    d.run = d.run.as_deref().map(text);
    d.tool = d.tool.as_deref().map(text);
    for v in d.with.values_mut() {
        fill_strings(v, &text);
    }
    for v in d.env.values_mut() {
        *v = text(v);
    }
    d
}

/// Every string in `v`, at any depth, through `text`.
fn fill_strings(v: &mut serde_json::Value, text: &dyn Fn(&str) -> String) {
    match v {
        serde_json::Value::String(s) => *s = text(s),
        serde_json::Value::Array(a) => a.iter_mut().for_each(|x| fill_strings(x, text)),
        serde_json::Value::Object(o) => o.values_mut().for_each(|x| fill_strings(x, text)),
        _ => {}
    }
}

/// The missed occurrences a run notes: a `run_skipped` record's, or those
/// before a late run.
fn missed(events: &[EventRecord]) -> Option<MissedInfo> {
    events.iter().find_map(|e| match &e.event {
        Event::RunSkipped {
            count, first, last, ..
        } => Some(MissedInfo {
            count: *count,
            first: *first,
            last: *last,
        }),
        Event::OccurrenceSkipped {
            reason: OccurrenceSkipReason::Missed,
            count: Some(count),
            first: Some(first),
            last: Some(last),
            ..
        } => Some(MissedInfo {
            count: *count,
            first: *first,
            last: *last,
        }),
        _ => None,
    })
}

/// The `tool_called` events of a step, in order.
fn calls(step: &str, events: &[EventRecord]) -> Vec<CallInfo> {
    events
        .iter()
        .filter_map(|e| match &e.event {
            Event::ToolCalled {
                step: s,
                plugin,
                tool,
                args,
                status,
                duration_ms,
                message,
                output_file,
            } if s == step => Some(CallInfo {
                at: e.at,
                plugin: plugin.clone(),
                tool: tool.clone(),
                args: args.clone(),
                status: snake(status),
                duration_ms: *duration_ms,
                message: message.clone(),
                output_file: output_file.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// A step status's name, without its details.
fn state_name(s: &StepStatus) -> &'static str {
    match s {
        StepStatus::Pending => "pending",
        StepStatus::Running => "running",
        StepStatus::Waiting { .. } => "waiting",
        StepStatus::Claimed { .. } => "claimed",
        StepStatus::RetryScheduled { .. } => "retry_scheduled",
        StepStatus::Succeeded => "succeeded",
        StepStatus::Failed(_) => "failed",
        StepStatus::Skipped(_) => "skipped",
    }
}

/// A step's status in a few words, e.g. `waiting (approval: plan)`.
fn step_status(s: &StepStatus) -> String {
    match s {
        StepStatus::Pending => "pending".into(),
        StepStatus::Running => "running".into(),
        StepStatus::Waiting { reason, what } => match what {
            Some(what) => format!("waiting ({}: {})", snake(reason), snake(what)),
            None => format!("waiting ({})", snake(reason)),
        },
        // Not `lease_until`: heartbeats move it, and only the daemon knows.
        StepStatus::Claimed { agent, .. } => format!("claimed by {agent}"),
        StepStatus::RetryScheduled { at } => format!("retry at {at}"),
        StepStatus::Succeeded => "succeeded".into(),
        StepStatus::Failed(reason) => format!("failed ({})", snake(reason)),
        StepStatus::Skipped(reason) => format!("skipped ({})", snake(reason)),
    }
}

/// The name a value has in the run log, e.g. `tool_error`.
fn snake(v: &impl Serialize) -> String {
    match serde_json::to_value(v) {
        Ok(serde_json::Value::String(s)) => s,
        Ok(other) => other.to_string(),
        Err(_) => "?".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use thymbra_core::runlog::{FailReason, WaitReason};

    fn record(seq: u64, event: Event) -> EventRecord {
        EventRecord {
            seq,
            at: "2026-12-18T09:00:00Z".parse().unwrap(),
            event,
            line: 1,
        }
    }

    #[test]
    fn missed_occurrences_from_either_record() {
        let (first, last) = (
            "2026-12-15T09:00:00Z".parse().unwrap(),
            "2026-12-17T09:00:00Z".parse().unwrap(),
        );
        let want = Some(MissedInfo {
            count: 3,
            first,
            last,
        });
        // `missed: skip`: a record of its own.
        let skipped = [record(
            1,
            Event::RunSkipped {
                reason: thymbra_core::runlog::MissedReason::Missed,
                count: 3,
                first,
                last,
            },
        )];
        assert_eq!(missed(&skipped), want);
        // `missed: once`: the late run notes the ones before it.
        let late = [
            record(1, Event::RunStarted),
            record(
                2,
                Event::OccurrenceSkipped {
                    reason: OccurrenceSkipReason::Missed,
                    scheduled_for: None,
                    count: Some(3),
                    first: Some(first),
                    last: Some(last),
                },
            ),
        ];
        assert_eq!(missed(&late), want);
        // An overlap skip is not a missed occurrence.
        let overlap = [record(
            1,
            Event::OccurrenceSkipped {
                reason: OccurrenceSkipReason::Overlap,
                scheduled_for: Some(first),
                count: None,
                first: None,
                last: None,
            },
        )];
        assert_eq!(missed(&overlap), None);
    }

    #[test]
    fn statuses_by_name() {
        assert_eq!(parse_status("waiting"), Some(RunStatus::Waiting));
        assert_eq!(parse_status("nope"), None);
    }

    #[test]
    fn step_statuses_in_words() {
        assert_eq!(
            step_status(&StepStatus::Failed(FailReason::ToolError)),
            "failed (tool_error)"
        );
        assert_eq!(
            step_status(&StepStatus::Waiting {
                reason: WaitReason::Interrupted,
                what: None
            }),
            "waiting (interrupted)"
        );
    }
}

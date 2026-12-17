//! Answers to the read-only requests (`list`, `runs`, `show`, and a step's
//! output for the UI), from the files alone: no lock, no writes (ADR-017).
//! The daemon and a CLI without a daemon call the same functions, so both
//! print the same.

use std::io;
use std::path::PathBuf;

use jiff::Timestamp;
use serde::Serialize;
use thymbra_core::approvals::ApprovalStore;
use thymbra_core::run::{RunStatus, StepStatus};
use thymbra_core::runlog::sidecar_dir;
use thymbra_core::runlog::store::{self, RunScan};
use thymbra_core::views::{self, FindError, ProcedureView, RunView};
use thymbra_core::workspace::{Workspace, WorkspaceError};

use crate::protocol::{EventInfo, ProcedureDetail, ProcedureInfo, RunInfo, RunSummary, StepInfo};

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
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: io::Error },
}

/// The procedure with `id`, valid or not, with its file as written.
pub fn procedure(
    ws: &Workspace,
    approvals: &ApprovalStore,
    now: Timestamp,
    id: &str,
) -> Result<ProcedureDetail, ProcedureError> {
    let info = procedures(ws, approvals, now)?
        .into_iter()
        .find(|p| p.id.as_deref() == Some(id))
        .ok_or_else(|| ProcedureError::NotFound(id.into()))?;
    let path = ws.root().join(&info.path);
    let source =
        std::fs::read_to_string(&path).map_err(|source| ProcedureError::Read { path, source })?;
    Ok(ProcedureDetail { info, source })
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
                    Some(StepInfo {
                        id: step.id.clone(),
                        title: step.title.clone(),
                        executor: step.executor.to_string(),
                        status: step_status(&s.status),
                        attempt: s.attempt,
                        outputs: s.outputs.clone(),
                        message: s.message.clone(),
                        output_file: s.output_file.clone(),
                        agent: s.agent.clone(),
                        plan: s.plan.clone(),
                        plan_approved: s.plan_approved,
                        extension: s.extension.clone(),
                    })
                })
                .collect();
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
        next_run: v.next_run,
        diagnostics: v.diagnostics.iter().map(ToString::to_string).collect(),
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

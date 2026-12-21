//! What `list`, `runs` and `show` print, computed from the run logs and the
//! run index. The CLI uses these without a daemon (ADR-017: read-only, no
//! lock, no writes); the daemon answers the same requests with the same
//! functions.

use std::path::PathBuf;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use ulid::Ulid;

use crate::approvals::ApprovalStore;
use crate::diagnostics::Diagnostic;
use crate::index::RunIndex;
use crate::procedure::Procedure;
use crate::run::{RunState, RunStatus, StepStatus, parse_snapshot};
use crate::runlog::store::{RunScan, StoredRun};
use crate::runlog::{
    ApprovalSubject, EventRecord, PROCEDURE_SNAPSHOT, Trigger, WaitReason, parse_file_name,
    sidecar_dir,
};
use crate::scheduler::ProcedureSchedule;
use crate::workspace::ProcedureSet;

/// A procedure as `list` shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcedureState {
    Ok,
    /// Has errors; its schedule is paused (ADR-007).
    Invalid,
    /// Its `capabilities` are not approved (ADR-004).
    NeedsApproval,
}

impl ProcedureState {
    pub fn as_str(self) -> &'static str {
        match self {
            ProcedureState::Ok => "ok",
            ProcedureState::Invalid => "invalid",
            ProcedureState::NeedsApproval => "needs_approval",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProcedureView {
    /// `None` if even the id could not be read.
    pub id: Option<String>,
    pub title: Option<String>,
    /// Relative to the workspace root.
    pub path: PathBuf,
    pub state: ProcedureState,
    pub schedule: Option<String>,
    pub tz: Option<String>,
    pub next_run: Option<Timestamp>,
    /// Errors and warnings of the file.
    pub diagnostics: Vec<Diagnostic>,
}

/// Every procedure file with its state and next scheduled run, judging by
/// the runs in `index`.
pub fn procedures(
    set: &ProcedureSet,
    index: &RunIndex,
    approvals: &ApprovalStore,
    now: Timestamp,
) -> Vec<ProcedureView> {
    set.entries
        .iter()
        .map(|e| {
            let p = e.parsed.procedure.as_ref();
            let state = match p {
                None => ProcedureState::Invalid,
                Some(p) if !approvals.is_approved(p) => ProcedureState::NeedsApproval,
                Some(_) => ProcedureState::Ok,
            };
            ProcedureView {
                id: e.parsed.declared_id.clone(),
                title: p.map(|p| p.title.clone()),
                path: e.path.clone(),
                state,
                schedule: p.and_then(|p| p.schedule.as_ref()).map(ToString::to_string),
                tz: p.and_then(|p| p.tz.clone()),
                next_run: p.and_then(|p| next_run(p, index, now)),
                diagnostics: e.parsed.diagnostics.clone(),
            }
        })
        .collect()
}

/// When the scheduler would next start a run of `p`, judging by its logs.
fn next_run(p: &Procedure, index: &RunIndex, now: Timestamp) -> Option<Timestamp> {
    let infos = index.infos(&p.id).unwrap_or_default();
    ProcedureSchedule::new(p, &infos, now)?.next_wake()
}

/// A run as `runs` lists it.
#[derive(Debug, Clone)]
pub struct RunView {
    pub run_id: Ulid,
    pub procedure_id: String,
    pub trigger: Trigger,
    pub scheduled_for: Timestamp,
    /// When its file was created (from the file name).
    pub created: Option<Timestamp>,
    /// `None` if the procedure snapshot or the events cannot be read.
    pub status: Option<RunStatus>,
    pub path: PathBuf,
    /// The procedure's title in the run's snapshot; `None` as for `status`.
    pub title: Option<String>,
    pub started_at: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
    /// What waits for a person, in run order: steps that wait for input, an
    /// approval or a decision after an interruption, and the run itself
    /// while its procedure's `capabilities` wait for approval. Not steps
    /// that wait for an agent: no person can do that work.
    pub waiting: Vec<Waiting>,
}

/// Something in a run that waits for a person (the UI's *Needs you*).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    /// `None`: the run waits for its procedure's approval.
    pub step: Option<String>,
    /// The step's title, or the procedure's for a procedure approval.
    pub title: String,
    pub reason: WaitReason,
    pub what: Option<ApprovalSubject>,
    /// Since when; `None` for a procedure approval.
    pub since: Option<Timestamp>,
}

/// What in `state` waits for a person; see [`RunView::waiting`].
pub fn waiting(procedure: &Procedure, state: &RunState) -> Vec<Waiting> {
    // A cancelled run leaves its waiting steps as they were: nothing waits
    // in a run that has ended.
    if state.is_terminal() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if state.awaiting_procedure_approval {
        out.push(Waiting {
            step: None,
            title: procedure.title.clone(),
            reason: WaitReason::NeedsApproval,
            what: Some(ApprovalSubject::Procedure),
            since: None,
        });
    }
    for step in &procedure.steps {
        let Some(s) = state.steps.get(&step.id) else {
            continue;
        };
        if let StepStatus::Waiting { reason, what } = &s.status
            && *reason != WaitReason::NeedsAgent
        {
            out.push(Waiting {
                step: Some(step.id.clone()),
                title: step.title.clone(),
                reason: *reason,
                what: *what,
                since: s.since,
            });
        }
    }
    out
}

/// The procedure snapshot of a run and its state, replayed from the log.
pub fn run_state(run: &StoredRun) -> Result<(Procedure, RunState), String> {
    let snapshot = sidecar_dir(&run.path).join(PROCEDURE_SNAPSHOT);
    let src =
        std::fs::read_to_string(&snapshot).map_err(|e| format!("{}: {e}", snapshot.display()))?;
    let procedure = parse_snapshot(&src).map_err(|d| {
        let first = d
            .iter()
            .find(|d| d.is_error())
            .map(ToString::to_string)
            .unwrap_or_default();
        format!(
            "{}: the procedure snapshot is invalid: {first}",
            snapshot.display()
        )
    })?;
    let state = RunState::replay(&procedure, &run.log.events).map_err(|e| e.to_string())?;
    Ok((procedure, state))
}

pub fn run_view(run: &StoredRun) -> RunView {
    view_of(run, run_state(run).ok().as_ref())
}

/// The view of `run`, with its state already replayed.
fn view_of(run: &StoredRun, state: Option<&(Procedure, RunState)>) -> RunView {
    let h = &run.log.header;
    RunView {
        run_id: h.run_id,
        procedure_id: h.procedure_id.clone(),
        trigger: h.trigger,
        scheduled_for: h.scheduled_for,
        created: run
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(parse_file_name)
            .map(|(t, _)| t),
        status: state.map(|(_, s)| s.status()),
        path: run.path.clone(),
        title: state.map(|(p, _)| p.title.clone()),
        started_at: state.and_then(|(_, s)| s.started_at),
        ended_at: state.and_then(|(_, s)| s.ended_at),
        waiting: state.map(|(p, s)| waiting(p, s)).unwrap_or_default(),
    }
}

/// The runs, oldest first, optionally of one procedure or in one status.
pub fn runs(scan: &RunScan, procedure: Option<&str>, status: Option<RunStatus>) -> Vec<RunView> {
    let mut out: Vec<RunView> = scan
        .runs
        .iter()
        .filter(|r| procedure.is_none_or(|p| r.log.header.procedure_id == p))
        .map(run_view)
        .filter(|v| status.is_none_or(|s| v.status == Some(s)))
        .collect();
    out.sort_by_key(|v| (v.created, v.run_id));
    out
}

/// Everything `show` prints about one run.
#[derive(Debug, Clone)]
pub struct RunDetail {
    pub view: RunView,
    /// The run's header: its inputs, for filling in what a step shows.
    pub header: crate::runlog::RunHeader,
    /// `Err` says why the state could not be computed; the events are shown anyway.
    pub state: Result<(Procedure, RunState), String>,
    pub events: Vec<EventRecord>,
}

pub fn run_detail(run: &StoredRun) -> RunDetail {
    let state = run_state(run);
    RunDetail {
        view: view_of(run, state.as_ref().ok()),
        header: run.log.header.clone(),
        state,
        events: run.log.events.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FindError {
    #[error("no run `{0}`")]
    NotFound(String),
    #[error("`{0}` matches more than one run; give more of its id")]
    Ambiguous(String),
}

/// A run by its id or the start of it (case does not matter), like a short
/// git commit id.
pub fn find<'a>(scan: &'a RunScan, query: &str) -> Result<&'a StoredRun, FindError> {
    let q = query.trim().to_ascii_uppercase();
    if q.is_empty() {
        return Err(FindError::NotFound(query.into()));
    }
    let mut hits = scan
        .runs
        .iter()
        .filter(|r| r.log.header.run_id.to_string().starts_with(&q));
    match (hits.next(), hits.next()) {
        (Some(r), None) => Ok(r),
        (None, _) => Err(FindError::NotFound(query.into())),
        (Some(_), Some(_)) => Err(FindError::Ambiguous(query.into())),
    }
}

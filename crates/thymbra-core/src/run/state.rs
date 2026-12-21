//! Run and step state, derived by replaying a run's events in `seq` order
//! (`docs/spec/run-log.md`, *State derivation*; ADR-002). State is never stored
//! anywhere else: the same events always give the same state.

use indexmap::IndexMap;
use jiff::Timestamp;

use crate::procedure::Procedure;
use crate::run::plan::Plan;
use crate::runlog::{
    ApprovalSubject, Event, EventRecord, FailReason, SkipReason, Values, WaitReason,
};

/// The seven run states of ADR-002.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunStatus {
    /// Created, `run_started` not written yet.
    Pending,
    Running,
    /// Waiting for a person (input, approval, an interrupted step) or an agent.
    Waiting,
    Succeeded,
    Failed,
    Cancelled,
    /// Recorded only to say occurrences were skipped (`missed: skip`).
    Skipped,
}

impl RunStatus {
    /// Every status, in the order the lists and filters use.
    pub const ALL: [RunStatus; 7] = [
        RunStatus::Pending,
        RunStatus::Running,
        RunStatus::Waiting,
        RunStatus::Succeeded,
        RunStatus::Failed,
        RunStatus::Cancelled,
        RunStatus::Skipped,
    ];

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled | RunStatus::Skipped
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            RunStatus::Pending => "pending",
            RunStatus::Running => "running",
            RunStatus::Waiting => "waiting",
            RunStatus::Succeeded => "succeeded",
            RunStatus::Failed => "failed",
            RunStatus::Cancelled => "cancelled",
            RunStatus::Skipped => "skipped",
        }
    }
}

impl std::str::FromStr for RunStatus {
    type Err = ();
    /// A status by its name, such as `waiting`.
    fn from_str(s: &str) -> Result<RunStatus, ()> {
        RunStatus::ALL
            .into_iter()
            .find(|st| st.as_str() == s)
            .ok_or(())
    }
}

/// Where a step is.
#[derive(Debug, Clone, PartialEq)]
pub enum StepStatus {
    /// Not reached yet.
    Pending,
    /// An attempt has started and has no result yet.
    Running,
    Waiting {
        reason: WaitReason,
        what: Option<ApprovalSubject>,
    },
    /// An agent holds the step (ADR-012).
    Claimed {
        agent: String,
        lease_until: Timestamp,
    },
    /// A failed attempt of an idempotent step; the next one is due at `at`.
    RetryScheduled {
        at: Timestamp,
    },
    Succeeded,
    Failed(FailReason),
    Skipped(SkipReason),
}

impl StepStatus {
    /// Succeeded, failed or skipped: the run moves past this step.
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            StepStatus::Succeeded | StepStatus::Failed(_) | StepStatus::Skipped(_)
        )
    }

    /// The value `when:` conditions see as `steps.<id>.status`, for final
    /// states.
    pub fn condition_name(&self) -> Option<&'static str> {
        match self {
            StepStatus::Succeeded => Some("succeeded"),
            StepStatus::Failed(_) => Some("failed"),
            StepStatus::Skipped(_) => Some("skipped"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepState {
    pub status: StepStatus,
    /// The latest attempt (0: none yet).
    pub attempt: u32,
    /// Outputs of a succeeded step; for a human step, its input so far.
    pub outputs: Values,
    /// A result waiting for `approval: after` review: outputs and output file.
    pub review: Option<(Values, Option<String>)>,
    pub output_file: Option<String>,
    /// The latest failure message.
    pub message: Option<String>,
    /// The `approval: before` gate was approved.
    pub before_approved: bool,
    /// Its untrusted plugin was allowed for the next attempt (ADR-014).
    pub plugin_approved: bool,
    /// The plan the agent that holds the step submitted (ADR-004).
    pub plan: Option<serde_json::Value>,
    /// `plan` was approved: the step runs with it as its permission. An
    /// approved plan extension joins it.
    pub plan_approved: bool,
    /// A plan extension that waits for a person (ADR-018).
    pub extension: Option<serde_json::Value>,
    /// How many `tool_called` events the step has: its calls so far, each
    /// with its own output file.
    pub calls: u32,
    /// The agent that holds the step (ADR-012), from `step_claimed` until
    /// the step no longer waits on that agent's work: it ended, its result
    /// waits for review, or the claim expired.
    pub agent: Option<String>,
    /// When the status last changed.
    pub since: Option<Timestamp>,
    /// When its latest attempt started.
    pub started_at: Option<Timestamp>,
}

impl Default for StepState {
    fn default() -> Self {
        StepState {
            status: StepStatus::Pending,
            attempt: 0,
            outputs: Values::new(),
            review: None,
            output_file: None,
            message: None,
            before_approved: false,
            plugin_approved: false,
            plan: None,
            plan_approved: false,
            extension: None,
            calls: 0,
            agent: None,
            since: None,
            started_at: None,
        }
    }
}

/// A `warning` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub step: Option<String>,
    pub message: String,
}

/// The whole run, as of the last applied event.
#[derive(Debug, Clone, PartialEq)]
pub struct RunState {
    /// Every step of the procedure, in run order.
    pub steps: IndexMap<String, StepState>,
    /// `run_started` was written.
    pub started: bool,
    /// Waiting for the procedure's `capabilities` to be approved (ADR-004).
    pub awaiting_procedure_approval: bool,
    /// Occurrences skipped while this run was open, or missed and not caught up.
    pub skipped_occurrences: u64,
    pub warnings: Vec<Warning>,
    /// The `reason` of the run's last event, if it gave one.
    pub end_reason: Option<String>,
    pub started_at: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
    pub last_seq: u64,
    terminal: Option<RunStatus>,
}

/// An event that does not fit the run's state: the log is damaged, was
/// edited by hand, or belongs to another procedure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("event {seq} (line {line}): {message}")]
pub struct ReplayError {
    pub seq: u64,
    pub line: u64,
    pub message: String,
}

impl RunState {
    /// The state before any event: every step `Pending`.
    pub fn new(procedure: &Procedure) -> RunState {
        RunState {
            steps: procedure
                .steps
                .iter()
                .map(|s| (s.id.clone(), StepState::default()))
                .collect(),
            started: false,
            awaiting_procedure_approval: false,
            skipped_occurrences: 0,
            warnings: Vec::new(),
            end_reason: None,
            started_at: None,
            ended_at: None,
            last_seq: 0,
            terminal: None,
        }
    }

    /// Replays `events` from the start.
    pub fn replay(procedure: &Procedure, events: &[EventRecord]) -> Result<RunState, ReplayError> {
        let mut state = RunState::new(procedure);
        for e in events {
            state.apply(e)?;
        }
        Ok(state)
    }

    /// The run status, derived from the steps.
    pub fn status(&self) -> RunStatus {
        if let Some(t) = self.terminal {
            t
        } else if !self.started {
            RunStatus::Pending
        } else if self.awaiting_procedure_approval
            || self
                .steps
                .values()
                .any(|s| matches!(s.status, StepStatus::Waiting { .. }))
        {
            RunStatus::Waiting
        } else {
            RunStatus::Running
        }
    }

    pub fn is_terminal(&self) -> bool {
        self.terminal.is_some()
    }

    pub fn step(&self, id: &str) -> Option<&StepState> {
        self.steps.get(id)
    }

    /// Applies one event.
    pub fn apply(&mut self, rec: &EventRecord) -> Result<(), ReplayError> {
        let err = |message: String| ReplayError {
            seq: rec.seq,
            line: rec.line,
            message,
        };
        if rec.seq != self.last_seq + 1 {
            return Err(err(format!("expected seq {}", self.last_seq + 1)));
        }
        if let Some(t) = self.terminal {
            // Only a `warning` may follow the end: `git.auto_commit` reports
            // a commit or push that failed after the run ended (ADR-009).
            if let Event::Warning { step, message } = &rec.event {
                self.last_seq = rec.seq;
                self.warnings.push(Warning {
                    step: step.clone(),
                    message: message.clone(),
                });
                return Ok(());
            }
            return Err(err(format!("the run already ended `{}`", t.as_str())));
        }
        self.last_seq = rec.seq;
        let at = rec.at;

        let set = |st: &mut StepState, status: StepStatus| {
            if !holds_claim(&status) {
                st.agent = None;
            }
            st.status = status;
            st.since = Some(at);
        };

        match &rec.event {
            Event::RunStarted => {
                if self.started {
                    return Err(err("`run_started` appears twice".into()));
                }
                self.started = true;
                self.started_at = Some(at);
            }
            Event::RunSkipped { .. } => self.end(RunStatus::Skipped, None, at),
            Event::OccurrenceSkipped { count, .. } => {
                self.skipped_occurrences += count.unwrap_or(1);
            }
            Event::StepStarted { step: id, attempt } => {
                let st = step_mut(&mut self.steps, id, rec)?;
                if *attempt != st.attempt + 1 {
                    return Err(err(format!(
                        "step `{id}` attempt {attempt} after attempt {}",
                        st.attempt
                    )));
                }
                if st.status.is_final() {
                    return Err(err(format!("step `{id}` started again after it ended")));
                }
                st.attempt = *attempt;
                st.message = None;
                st.plugin_approved = false;
                st.started_at = Some(at);
                set(st, StepStatus::Running);
            }
            Event::StepWaiting { step: None, .. } => self.awaiting_procedure_approval = true,
            Event::StepWaiting {
                step: Some(id),
                reason,
                what,
                outputs,
                output_file,
                extension,
            } => {
                let st = step_mut(&mut self.steps, id, rec)?;
                if let Some(outputs) = outputs {
                    st.review = Some((outputs.clone(), output_file.clone()));
                }
                st.extension = extension.clone();
                set(
                    st,
                    StepStatus::Waiting {
                        reason: *reason,
                        what: *what,
                    },
                );
            }
            Event::StepClaimed {
                step: id,
                agent,
                lease_until,
            } => {
                let st = step_mut(&mut self.steps, id, rec)?;
                set(
                    st,
                    StepStatus::Claimed {
                        agent: agent.clone(),
                        lease_until: *lease_until,
                    },
                );
                // A new claim starts without a plan.
                st.agent = Some(agent.clone());
                st.plan = None;
                st.plan_approved = false;
            }
            Event::ClaimExpired { step: id, .. } => {
                // A `step_waiting` event follows with the rule's outcome
                // (ADR-012). Until then a person decides, so a log that ends
                // here never lets another agent take the step by mistake.
                let st = step_mut(&mut self.steps, id, rec)?;
                set(
                    st,
                    StepStatus::Waiting {
                        reason: WaitReason::Interrupted,
                        what: None,
                    },
                );
            }
            Event::PlanSubmitted { step: id, plan } => {
                let st = step_mut(&mut self.steps, id, rec)?;
                st.plan = Some(plan.clone());
                st.plan_approved = false;
            }
            Event::Approved { step: None, .. } | Event::Rejected { step: None, .. } => {
                self.awaiting_procedure_approval = false;
            }
            Event::Approved {
                step: Some(id),
                what,
                ..
            } => {
                let st = step_mut(&mut self.steps, id, rec)?;
                match what {
                    ApprovalSubject::Before => st.before_approved = true,
                    ApprovalSubject::Plugin => st.plugin_approved = true,
                    ApprovalSubject::Plan => st.plan_approved = true,
                    // The step runs on with the wider plan; no other event
                    // follows.
                    ApprovalSubject::PlanExtension => {
                        let extension = st.extension.take();
                        if let (Some(plan), Some(ext)) = (&st.plan, extension) {
                            st.plan = Some(extend(plan, &ext));
                        }
                        set(st, StepStatus::Running);
                    }
                    _ => {}
                }
            }
            // A rejected plan extension: the step runs on with its plan.
            Event::Rejected {
                step: Some(id),
                what: ApprovalSubject::PlanExtension,
                ..
            } => {
                let st = step_mut(&mut self.steps, id, rec)?;
                st.extension = None;
                set(st, StepStatus::Running);
            }
            // The outcome of any other rejection follows as its own event.
            Event::Rejected { step: Some(id), .. } => {
                step_mut(&mut self.steps, id, rec)?;
            }
            Event::ToolCalled { step: id, .. } => step_mut(&mut self.steps, id, rec)?.calls += 1,
            Event::InterruptionResolved { step: id, .. } => {
                step_mut(&mut self.steps, id, rec)?;
            }
            Event::HumanInput {
                step: id, outputs, ..
            } => step_mut(&mut self.steps, id, rec)?.outputs = outputs.clone(),
            Event::StepSucceeded {
                step: id,
                outputs,
                output_file,
                ..
            } => {
                let st = step_mut(&mut self.steps, id, rec)?;
                st.outputs = outputs.clone();
                st.output_file = output_file.clone();
                st.review = None;
                set(st, StepStatus::Succeeded);
            }
            Event::StepFailed {
                step: id,
                attempt,
                reason,
                message,
            } => {
                let st = step_mut(&mut self.steps, id, rec)?;
                // A step can fail before any attempt started (a condition or
                // a missing value); it then counts as attempt 1.
                st.attempt = st.attempt.max(*attempt);
                st.message = Some(message.clone());
                st.review = None;
                set(st, StepStatus::Failed(*reason));
            }
            Event::StepRetryScheduled {
                step: id,
                next_attempt,
                retry_at,
            } => {
                let st = step_mut(&mut self.steps, id, rec)?;
                if *next_attempt != st.attempt + 1 {
                    return Err(err(format!(
                        "step `{id}` retry {next_attempt} after attempt {}",
                        st.attempt
                    )));
                }
                set(st, StepStatus::RetryScheduled { at: *retry_at });
            }
            Event::StepSkipped { step: id, reason } => {
                let st = step_mut(&mut self.steps, id, rec)?;
                set(st, StepStatus::Skipped(*reason));
            }
            Event::Warning { step, message } => {
                self.warnings.push(Warning {
                    step: step.clone(),
                    message: message.clone(),
                });
            }
            Event::RunSucceeded { reason } => self.end(RunStatus::Succeeded, reason.clone(), at),
            Event::RunFailed { reason } => self.end(RunStatus::Failed, reason.clone(), at),
            Event::RunCancelled { reason } => self.end(RunStatus::Cancelled, reason.clone(), at),
        }
        Ok(())
    }

    fn end(&mut self, status: RunStatus, reason: Option<String>, at: Timestamp) {
        self.terminal = Some(status);
        self.end_reason = reason;
        self.ended_at = Some(at);
    }
}

/// `plan` with `extension` added, both in the plan format. A log edited
/// by hand may hold something else: then the plan stays as it was.
fn extend(plan: &serde_json::Value, extension: &serde_json::Value) -> serde_json::Value {
    match (
        Plan::from_value(plan.clone()),
        Plan::from_value(extension.clone()),
    ) {
        (Ok(p), Ok(e)) => p.extended(&e).to_value(),
        _ => plan.clone(),
    }
}

/// Whether an agent still holds a step in `status`: it plans, runs, or waits
/// for a person to decide about its plan.
fn holds_claim(status: &StepStatus) -> bool {
    matches!(
        status,
        StepStatus::Claimed { .. }
            | StepStatus::Running
            | StepStatus::Waiting {
                reason: WaitReason::NeedsApproval,
                what: Some(ApprovalSubject::Plan | ApprovalSubject::PlanExtension),
            }
    )
}

/// The step an event is about, which must be one of the procedure's.
fn step_mut<'a>(
    steps: &'a mut IndexMap<String, StepState>,
    id: &str,
    rec: &EventRecord,
) -> Result<&'a mut StepState, ReplayError> {
    steps.get_mut(id).ok_or_else(|| ReplayError {
        seq: rec.seq,
        line: rec.line,
        message: format!("unknown step `{id}`"),
    })
}

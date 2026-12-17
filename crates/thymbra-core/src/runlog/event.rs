//! Run log events (`docs/spec/run-log.md`, *Event types*).
//!
//! Each event is written as a fenced `event` YAML block:
//!
//! ```yaml
//! seq: 3
//! at: 2026-12-14T06:00:02Z
//! type: step_started
//! step: disk
//! attempt: 1
//! ```
//!
//! `seq` and `at` are common to all events; `type` selects the variant and the
//! remaining fields belong to it. Unknown fields are rejected, like everywhere
//! else in Thymbra's formats.

use indexmap::IndexMap;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// An event with its position in the log.
#[derive(Debug, Clone, PartialEq)]
pub struct EventRecord {
    /// Starts at 1 and increases by 1.
    pub seq: u64,
    /// When the core recorded the event.
    pub at: Timestamp,
    pub event: Event,
    /// 1-based line of the block's opening fence in the file.
    pub line: u64,
}

/// Step outputs and inputs are plain JSON-like values.
pub type Values = IndexMap<String, serde_json::Value>;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    RunStarted,
    /// The only event of a run file that records occurrences skipped under
    /// `missed: skip` on one wake (ADR-001).
    RunSkipped {
        reason: MissedReason,
        count: u64,
        first: Timestamp,
        last: Timestamp,
    },
    /// `reason: overlap` with `scheduled_for`, appended to the run that blocked
    /// the occurrence; or `reason: missed` with `count`, `first`, `last`,
    /// appended to a `missed: once` late run (ADR-001).
    OccurrenceSkipped {
        reason: OccurrenceSkipReason,
        #[serde(skip_serializing_if = "Option::is_none")]
        scheduled_for: Option<Timestamp>,
        #[serde(skip_serializing_if = "Option::is_none")]
        count: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        first: Option<Timestamp>,
        #[serde(skip_serializing_if = "Option::is_none")]
        last: Option<Timestamp>,
    },
    StepStarted {
        step: String,
        attempt: u32,
    },
    StepWaiting {
        /// Absent for `what: procedure`: the run waits before its first step.
        #[serde(skip_serializing_if = "Option::is_none")]
        step: Option<String>,
        reason: WaitReason,
        /// Set with `reason: needs_approval`.
        #[serde(skip_serializing_if = "Option::is_none")]
        what: Option<ApprovalSubject>,
        /// With `what: after`: the step's result under review. It becomes the
        /// `step_succeeded` outputs when approved.
        #[serde(skip_serializing_if = "Option::is_none")]
        outputs: Option<Values>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output_file: Option<String>,
        /// With `what: plan_extension`: what the agent's call needs beyond
        /// its plan, in the plan format (ADR-018). Approved, it joins the
        /// plan.
        #[serde(skip_serializing_if = "Option::is_none")]
        extension: Option<serde_json::Value>,
    },
    StepClaimed {
        step: String,
        /// The agent's client name.
        agent: String,
        lease_until: Timestamp,
    },
    ClaimExpired {
        step: String,
        agent: String,
    },
    PlanSubmitted {
        step: String,
        /// Actions, paths, hosts, tools (ADR-004, ADR-018). Kept as data here.
        plan: serde_json::Value,
    },
    Approved {
        #[serde(skip_serializing_if = "Option::is_none")]
        step: Option<String>,
        what: ApprovalSubject,
        by: Actor,
    },
    Rejected {
        #[serde(skip_serializing_if = "Option::is_none")]
        step: Option<String>,
        what: ApprovalSubject,
        by: Actor,
    },
    ToolCalled {
        step: String,
        plugin: String,
        tool: String,
        /// As the agent sent them, `${{ … }}` not filled in. Secrets are
        /// masked before writing.
        args: serde_json::Value,
        status: ToolCallStatus,
        duration_ms: u64,
        /// Why it failed or was denied.
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// The call's output, in the sidecar folder.
        #[serde(skip_serializing_if = "Option::is_none")]
        output_file: Option<String>,
    },
    HumanInput {
        step: String,
        outputs: Values,
        by: Actor,
    },
    InterruptionResolved {
        step: String,
        resolution: Resolution,
        by: Actor,
    },
    StepSucceeded {
        step: String,
        attempt: u32,
        #[serde(default)]
        outputs: Values,
        /// Sidecar file with the step's output, e.g. `greet.1.log`.
        #[serde(skip_serializing_if = "Option::is_none")]
        output_file: Option<String>,
    },
    StepFailed {
        step: String,
        attempt: u32,
        reason: FailReason,
        message: String,
    },
    StepRetryScheduled {
        step: String,
        next_attempt: u32,
        /// When the next attempt is due.
        retry_at: Timestamp,
    },
    StepSkipped {
        step: String,
        reason: SkipReason,
    },
    Warning {
        #[serde(skip_serializing_if = "Option::is_none")]
        step: Option<String>,
        message: String,
    },
    RunSucceeded {
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    RunFailed {
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    RunCancelled {
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

impl Event {
    /// The event's `type` value as written in the file.
    pub fn type_name(&self) -> &'static str {
        match self {
            Event::RunStarted => "run_started",
            Event::RunSkipped { .. } => "run_skipped",
            Event::OccurrenceSkipped { .. } => "occurrence_skipped",
            Event::StepStarted { .. } => "step_started",
            Event::StepWaiting { .. } => "step_waiting",
            Event::StepClaimed { .. } => "step_claimed",
            Event::ClaimExpired { .. } => "claim_expired",
            Event::PlanSubmitted { .. } => "plan_submitted",
            Event::Approved { .. } => "approved",
            Event::Rejected { .. } => "rejected",
            Event::ToolCalled { .. } => "tool_called",
            Event::HumanInput { .. } => "human_input",
            Event::InterruptionResolved { .. } => "interruption_resolved",
            Event::StepSucceeded { .. } => "step_succeeded",
            Event::StepFailed { .. } => "step_failed",
            Event::StepRetryScheduled { .. } => "step_retry_scheduled",
            Event::StepSkipped { .. } => "step_skipped",
            Event::Warning { .. } => "warning",
            Event::RunSucceeded { .. } => "run_succeeded",
            Event::RunFailed { .. } => "run_failed",
            Event::RunCancelled { .. } => "run_cancelled",
        }
    }

    /// Field combinations the YAML shape cannot express. Returns the problem.
    pub(crate) fn check(&self) -> Result<(), String> {
        match self {
            Event::OccurrenceSkipped {
                reason,
                scheduled_for,
                count,
                first,
                last,
            } => {
                let missed_fields = count.is_some() || first.is_some() || last.is_some();
                match reason {
                    OccurrenceSkipReason::Overlap if scheduled_for.is_none() || missed_fields => {
                        Err("`reason: overlap` needs `scheduled_for` and no `count`/`first`/`last`".into())
                    }
                    OccurrenceSkipReason::Missed
                        if scheduled_for.is_some() || count.is_none() || first.is_none() || last.is_none() =>
                    {
                        Err("`reason: missed` needs `count`, `first` and `last`, and no `scheduled_for`".into())
                    }
                    _ => Ok(()),
                }
            }
            Event::StepWaiting {
                what,
                outputs,
                output_file,
                ..
            } if (outputs.is_some() || output_file.is_some())
                && *what != Some(ApprovalSubject::After) =>
            {
                Err("`outputs` and `output_file` belong to `what: after` only".into())
            }
            Event::StepWaiting {
                what, extension, ..
            } if extension.is_some() != (*what == Some(ApprovalSubject::PlanExtension)) => {
                Err("`what: plan_extension` needs `extension`, and only it has one".into())
            }
            Event::StepWaiting {
                step, reason, what, ..
            } => match (reason, what) {
                (WaitReason::NeedsApproval, None) => {
                    Err("`reason: needs_approval` needs `what`".into())
                }
                (WaitReason::NeedsApproval, Some(_)) | (_, None) => {
                    let procedure = *what == Some(ApprovalSubject::Procedure);
                    if procedure == step.is_none() {
                        Ok(())
                    } else if procedure {
                        Err("`what: procedure` has no `step`".into())
                    } else {
                        Err("`step` is missing".into())
                    }
                }
                (_, Some(_)) => Err("`what` belongs to `reason: needs_approval` only".into()),
            },
            Event::Approved { step, what, .. } | Event::Rejected { step, what, .. } => {
                if (*what == ApprovalSubject::Procedure) == step.is_none() {
                    Ok(())
                } else if *what == ApprovalSubject::Procedure {
                    Err("`what: procedure` has no `step`".into())
                } else {
                    Err("`step` is missing".into())
                }
            }
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MissedReason {
    Missed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OccurrenceSkipReason {
    Overlap,
    Missed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    NeedsInput,
    NeedsApproval,
    NeedsAgent,
    Interrupted,
}

/// What an approval is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalSubject {
    Procedure,
    Plan,
    PlanExtension,
    Before,
    After,
    /// An external plugin that is not trusted yet (ADR-014). Approving lets
    /// this attempt run once; `thymbra plugin trust` trusts the plugin.
    Plugin,
}

/// Who acted. `stored`: a `plan_approval: once` plan or a procedure approval
/// already on record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Actor {
    Ui,
    Cli,
    Http,
    Stored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    Ok,
    Error,
    Denied,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Retry,
    MarkDone,
    CancelRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailReason {
    ToolError,
    Timeout,
    PluginCrashed,
    Rejected,
    MissingValue,
    ConditionError,
    /// The agent called `fail_step`.
    AgentFailed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    Condition,
    UpstreamFailed,
    Rejected,
}

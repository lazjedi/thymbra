//! The run state machine (ADR-002, ADR-003, ADR-011, ADR-015).
//!
//! [`RunMachine`] decides what happens next in one run. It does no IO of its
//! own: it appends events through an [`EventSink`] and returns [`Effect`]s —
//! "run this plugin step", "kill it", "notify" — for the caller to carry out.
//! Time comes in as a `now` argument. This keeps every rule testable with a
//! fake clock and an in-memory log.
//!
//! Each call writes its events first and applies them to the state only once
//! the write succeeded, so the state in memory always equals what a replay of
//! the log gives. After a write error the caller should reload the run from
//! its log.
//!
//! The order of a step (ADR-011, ADR-003):
//!
//! 1. `when:` — false or reading a missing value: `step_skipped`
//!    (`reason: condition`; a missing value also logs a `warning`); any other
//!    evaluation error fails the step (`condition_error`).
//! 2. `approval: before` — wait for a person; rejected: `step_skipped`
//!    (`reason: rejected`).
//! 3. A `${{ … }}` reference without a value fails the step (`missing_value`).
//! 4. The executor: a human step waits for input, an agent step waits for an
//!    agent, a plugin step becomes an [`Effect::Execute`].
//! 5. `approval: after` — the result waits for review; approved: succeeded,
//!    rejected: failed (`reason: rejected`).
//!
//! A failed attempt is retried only when the step is idempotent, the failure
//! is one a retry can fix (tool error, timeout, crash) and attempts are left
//! (ADR-002). Otherwise `on_failure: stop` skips the remaining steps
//! (`upstream_failed`); with `continue` the run goes on. Either way a run with
//! a failed step ends `failed`.
//!
//! An agent step (ADR-012, ADR-004) waits until an agent claims it
//! ([`RunMachine::claim`]). The claim is a lease that runs out without a
//! heartbeat; the agent submits a plan, which a person approves (or, with
//! `plan_approval: once`, the plan approved last time covers it); then the
//! step starts, and the agent finishes it with outputs or a failure. After a
//! rejected plan the claim goes on and the agent may submit another. While a
//! person decides about the plan, the lease and the agent timeout do not run.

use std::collections::HashMap;
use std::sync::Arc;

use jiff::Timestamp;

use super::plan::Plan;
use super::state::{ReplayError, RunState, RunStatus, StepStatus};
use crate::condition::{self, EvalError};
use crate::duration::Duration;
use crate::interp::{self, Reference, Template};
use crate::procedure::{
    Approval, BUILTIN_PLUGINS, Capabilities, Executor, OnFailure, PlanApproval, Procedure, Step,
};
use crate::runlog::{
    Actor, ApprovalSubject, Event, EventRecord, EventSink, FailReason, Resolution, RunHeader,
    SkipReason, ToolCallStatus, Values, WaitReason, WriteError,
};
use crate::workspace::{AgentsSection, Defaults};

/// A person's decision, from the UI, the CLI or HTTP. None of these are
/// offered over MCP (`docs/spec/interfaces.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// The procedure's `capabilities` were approved (ADR-004).
    ApproveProcedure {
        by: Actor,
    },
    /// Approve the gate a step waits at (`before` or `after`).
    Approve {
        step: String,
        by: Actor,
    },
    /// Reject the gate a step waits at.
    Reject {
        step: String,
        by: Actor,
    },
    /// Finish a human step; `choice` must be one of its options, if it has any.
    Complete {
        step: String,
        choice: Option<String>,
        by: Actor,
    },
    /// Decide about an interrupted step (ADR-002).
    Resolve {
        step: String,
        resolution: Resolution,
        by: Actor,
    },
    Cancel {
        by: Actor,
    },
}

/// How a plugin step's attempt ended, reported by whoever ran it.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Succeeded {
        outputs: Values,
        output_file: Option<String>,
    },
    Failed {
        reason: FailReason,
        message: String,
    },
}

/// Work for the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Run attempt `attempt` of plugin step `step`, then report with
    /// [`RunMachine::step_finished`].
    Execute {
        step: String,
        attempt: u32,
    },
    /// Stop the running plugin step (kill its process group, ADR-005).
    Kill {
        step: String,
    },
    Notify(Notice),
    /// A human step is still waiting for input (`remind_after`).
    Remind {
        step: String,
    },
    /// A person approved the plan of a `plan_approval: once` step: keep it
    /// in the user config folder, in place of the one before (ADR-004).
    RememberPlan {
        step: String,
        plan: Plan,
    },
}

/// Something a person may want to hear about (ADR-014: notifications).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// `step` is `None` when the run waits for its procedure approval.
    Waiting {
        step: Option<String>,
        reason: WaitReason,
        what: Option<ApprovalSubject>,
    },
    Finished {
        status: RunStatus,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Replay(#[from] ReplayError),
    /// The command does not fit the run's state; nothing was written.
    #[error("{0}")]
    NotAllowed(String),
    /// An agent's plan cannot be read or does not fit the step's
    /// capabilities; nothing was written.
    #[error("{0}")]
    BadPlan(String),
    /// A result for an attempt that is no longer running (e.g. after the run
    /// was cancelled). Nothing was written; the caller can drop it.
    #[error("no attempt {attempt} of step `{step}` is running")]
    Stale { step: String, attempt: u32 },
}

/// Whether an external plugin may run now (ADR-014). The engine asks the
/// trust store each time a step would start; tests give a fixed answer.
#[derive(Clone)]
pub struct TrustCheck(Arc<dyn Fn(&str) -> bool + Send + Sync>);

impl TrustCheck {
    pub fn new(trusted: impl Fn(&str) -> bool + Send + Sync + 'static) -> TrustCheck {
        TrustCheck(Arc::new(trusted))
    }

    /// Every plugin is trusted.
    pub fn all() -> TrustCheck {
        TrustCheck::new(|_| true)
    }

    /// No plugin is trusted.
    pub fn none() -> TrustCheck {
        TrustCheck::new(|_| false)
    }

    pub fn trusted(&self, plugin: &str) -> bool {
        (self.0)(plugin)
    }
}

impl std::fmt::Debug for TrustCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TrustCheck")
    }
}

/// What a run needs besides its log.
#[derive(Debug, Clone)]
pub struct RunSetup {
    /// The snapshot that runs (`procedure.md` in the sidecar folder), not the
    /// current file: edits apply to the next run (ADR-007).
    pub procedure: Procedure,
    /// The workspace `[defaults]`; the procedure's `defaults:` are applied on top.
    pub defaults: Defaults,
    pub header: RunHeader,
    /// Asked before an external plugin step starts; built-in plugins are
    /// always trusted.
    pub trust: TrustCheck,
    /// The workspace `[agents]`: how long a claim lasts without a heartbeat.
    pub agents: AgentsSection,
}

/// An agent's hold on a step (ADR-012). Kept in memory only: after a restart
/// no agent can show that it holds the step, so its claim expires.
#[derive(Debug, Clone)]
struct Lease {
    /// What the agent sends with each call, to show that it claimed the step.
    token: String,
    /// The attempt the claim works on; `step_started` gets it once the plan
    /// is approved.
    attempt: u32,
    /// Without a heartbeat the claim ends here.
    until: Timestamp,
    /// `agent_timeout`, counted from the claim; moved later by the time the
    /// step waited for a person.
    deadline: Timestamp,
    /// A `call_tool` call of the step runs (ADR-018). The agent waits for
    /// it and cannot send heartbeats meanwhile, so the lease does not run
    /// out; the timeout still counts.
    calling: bool,
}

/// What `list_plugin_tools` may use, once [`RunMachine::list_grant`] let
/// it through (ADR-018).
#[derive(Debug, Clone)]
pub struct ListGrant {
    pub attempt: u32,
    /// The approved plan, if there is one: its paths limit a new server.
    pub plan: Option<Plan>,
    pub capabilities: Capabilities,
}

/// What an agent's call may use, once [`RunMachine::call_grant`] let it
/// through (ADR-018).
#[derive(Debug, Clone)]
pub struct CallGrant {
    /// The claim's attempt: the call's output file is named after it.
    pub attempt: u32,
    /// The approved plan, extensions included.
    pub plan: Plan,
    /// The step's capabilities: no plan extension may go beyond them.
    pub capabilities: Capabilities,
    /// The step times out here; a call may not run longer.
    pub deadline: Timestamp,
    /// The call's number in the step, from 1.
    pub number: u32,
}

/// One `call_tool` call as the log keeps it (`tool_called`, ADR-018).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallRecord {
    pub plugin: String,
    pub tool: String,
    /// As the agent sent them.
    pub args: serde_json::Value,
    pub status: ToolCallStatus,
    pub duration_ms: u64,
    pub message: Option<String>,
    pub output_file: Option<String>,
}

/// The text of a `${{ … }}` reference in the run with `header` and `state`:
/// an input, an output of a step that succeeded, the run's id or time.
/// `None`: no value yet, or a secret, which only the secret store has
/// (ADR-008). The run machine fills steps with it; the read views fill what
/// they show a person.
pub fn reference_text(header: &RunHeader, state: &RunState, r: &Reference) -> Option<String> {
    match r {
        Reference::Input(name) => header.inputs.get(name).map(interp::value_text),
        Reference::StepOutput { step, key } => state
            .step(step)
            .filter(|s| s.status == StepStatus::Succeeded)
            .and_then(|s| s.outputs.get(key))
            .map(interp::value_text),
        Reference::Secret(_) => None,
        Reference::RunId => Some(header.run_id.to_string()),
        Reference::RunScheduledFor => Some(header.scheduled_for.to_string()),
    }
}

/// One run's state machine.
#[derive(Debug)]
pub struct RunMachine {
    procedure: Procedure,
    defaults: Defaults,
    header: RunHeader,
    state: RunState,
    /// Effects of the current call, handed out at its end.
    effects: Vec<Effect>,
    /// When each waiting human step is next reminded. Kept in memory only: a
    /// restart may repeat one reminder.
    reminders: HashMap<String, Timestamp>,
    /// External plugins' `readOnlyHint` for a step's tool, heard while the
    /// step ran ([`RunMachine::learn_read_only`]).
    read_only: HashMap<String, bool>,
    /// External plugins' `readOnlyHint` for each tool, by plugin and tool,
    /// as their servers listed them for agent steps
    /// ([`RunMachine::learn_tool_read_only`]).
    tool_read_only: HashMap<(String, String), bool>,
    trust: TrustCheck,
    agents: AgentsSection,
    /// The claimed agent steps' leases.
    leases: HashMap<String, Lease>,
}

type Result<T> = std::result::Result<T, EngineError>;

impl RunMachine {
    /// Starts a new run whose log file (header only) already exists.
    /// `procedure_approved`: its `capabilities` are approved (ADR-004).
    pub fn start(
        setup: RunSetup,
        sink: &mut dyn EventSink,
        now: Timestamp,
        procedure_approved: bool,
    ) -> Result<(RunMachine, Vec<Effect>)> {
        let state = RunState::new(&setup.procedure);
        let mut m = RunMachine::new(setup, state);
        m.begin_run(sink, now, procedure_approved)?;
        let effects = m.drain();
        Ok((m, effects))
    }

    /// Continues a run from its log, e.g. after the core restarted. Steps left
    /// running without a result follow the interrupted-step rule (ADR-002):
    /// an idempotent plugin step gets a new attempt, any other waits for a
    /// person. A claimed agent step's claim expires, and the same rule
    /// follows (ADR-012).
    pub fn resume(
        setup: RunSetup,
        events: &[EventRecord],
        sink: &mut dyn EventSink,
        now: Timestamp,
        procedure_approved: bool,
    ) -> Result<(RunMachine, Vec<Effect>)> {
        let state = RunState::replay(&setup.procedure, events)?;
        let mut m = RunMachine::new(setup, state);
        if m.state.is_terminal() {
            return Ok((m, Vec::new()));
        }
        if !m.state.started {
            m.begin_run(sink, now, procedure_approved)?;
        } else {
            if m.state.awaiting_procedure_approval && procedure_approved {
                // Approved while the core was not running (`approve-procedure`).
                m.emit(
                    sink,
                    now,
                    Event::Approved {
                        step: None,
                        what: ApprovalSubject::Procedure,
                        by: Actor::Stored,
                    },
                )?;
            }
            m.recover(sink, now)?;
            // Trusted while the core was not running (`plugin trust`).
            m.start_trusted(sink, now, Actor::Stored)?;
            m.advance(sink, now)?;
        }
        let mut effects = m.drain();
        effects.extend(m.tick(sink, now)?);
        Ok((m, effects))
    }

    fn new(setup: RunSetup, state: RunState) -> RunMachine {
        RunMachine {
            defaults: setup.defaults.with_override(&setup.procedure.defaults),
            procedure: setup.procedure,
            header: setup.header,
            state,
            effects: Vec::new(),
            reminders: HashMap::new(),
            read_only: HashMap::new(),
            tool_read_only: HashMap::new(),
            trust: setup.trust,
            agents: setup.agents,
            leases: HashMap::new(),
        }
    }

    pub fn state(&self) -> &RunState {
        &self.state
    }

    pub fn header(&self) -> &RunHeader {
        &self.header
    }

    pub fn procedure(&self) -> &Procedure {
        &self.procedure
    }

    /// How long one attempt of a plugin or agent step may take; whoever runs
    /// it enforces this and reports [`FailReason::Timeout`]. Human steps are
    /// timed by [`RunMachine::tick`] and only when `timeout` is set.
    pub fn attempt_timeout(&self, step: &str) -> Option<Duration> {
        let def = self.procedure.steps.iter().find(|s| s.id == step)?;
        match def.executor {
            Executor::Plugin(_) => Some(def.timeout.unwrap_or(self.defaults.plugin_timeout)),
            Executor::Agent => Some(def.timeout.unwrap_or(self.defaults.agent_timeout)),
            Executor::Human => None,
        }
    }

    /// The text of a `${{ … }}` reference in this run, for whoever renders a
    /// step's fields. `None`: no value (or a secret, which the caller takes
    /// from the secret store, ADR-008).
    pub fn lookup(&self, r: &Reference) -> Option<String> {
        reference_text(&self.header, &self.state, r)
    }

    /// Applies a person's decision.
    pub fn handle(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        command: Command,
    ) -> Result<Vec<Effect>> {
        if self.state.is_terminal() {
            return Err(EngineError::NotAllowed("the run has already ended".into()));
        }
        match command {
            Command::ApproveProcedure { by } => {
                if !self.state.awaiting_procedure_approval {
                    return Err(not_allowed(
                        "the run is not waiting for a procedure approval",
                    ));
                }
                self.emit(
                    sink,
                    now,
                    Event::Approved {
                        step: None,
                        what: ApprovalSubject::Procedure,
                        by,
                    },
                )?;
            }
            Command::Approve { step, by } => self.approve(sink, now, &step, by)?,
            Command::Reject { step, by } => self.reject(sink, now, &step, by)?,
            Command::Complete { step, choice, by } => {
                self.complete(sink, now, &step, choice, by)?
            }
            Command::Resolve {
                step,
                resolution,
                by,
            } => self.resolve(sink, now, &step, resolution, by)?,
            Command::Cancel { by } => self.cancel(sink, now, by)?,
        }
        self.advance(sink, now)?;
        Ok(self.drain())
    }

    /// Starts the steps that wait for their plugin's trust (ADR-014) if it is
    /// trusted now, e.g. after `thymbra plugin trust`; `by` is recorded as
    /// who approved.
    pub fn plugins_trusted(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        by: Actor,
    ) -> Result<Vec<Effect>> {
        self.start_trusted(sink, now, by)?;
        self.advance(sink, now)?;
        Ok(self.drain())
    }

    fn start_trusted(&mut self, sink: &mut dyn EventSink, now: Timestamp, by: Actor) -> Result<()> {
        let waiting: Vec<String> = self
            .state
            .steps
            .iter()
            .filter(|(_, s)| {
                s.status
                    == StepStatus::Waiting {
                        reason: WaitReason::NeedsApproval,
                        what: Some(ApprovalSubject::Plugin),
                    }
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in waiting {
            let trusted = match &self.step_def(&id).executor {
                Executor::Plugin(pid) => self.trust.trusted(pid),
                _ => false,
            };
            if trusted {
                self.approve(sink, now, &id, by)?;
            }
        }
        Ok(())
    }

    /// What an external plugin said about a step's tool: its `readOnlyHint`.
    /// It gives the `idempotent` default of a step without its own value
    /// (ADR-005). Call it before [`RunMachine::step_finished`]. It is kept in
    /// memory only: after a restart it is unknown, so a step interrupted then
    /// waits for a person (ADR-002).
    pub fn learn_read_only(&mut self, step: &str, read_only: bool) {
        self.read_only.insert(step.to_string(), read_only);
    }

    /// Records how a plugin step's attempt ended.
    pub fn step_finished(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        step: &str,
        attempt: u32,
        outcome: Outcome,
    ) -> Result<Vec<Effect>> {
        let stale = || EngineError::Stale {
            step: step.into(),
            attempt,
        };
        let running = self
            .state
            .step(step)
            .is_some_and(|s| s.status == StepStatus::Running && s.attempt == attempt);
        if self.state.is_terminal() || !running {
            return Err(stale());
        }
        let def = self.step_def(step).clone();
        if def.executor.plugin_id().is_none() {
            return Err(stale());
        }
        match outcome {
            Outcome::Succeeded {
                outputs,
                output_file,
            } => {
                if def.approval == Approval::After {
                    self.wait(
                        sink,
                        now,
                        step,
                        WaitReason::NeedsApproval,
                        Some(ApprovalSubject::After),
                        Some((outputs, output_file)),
                    )?;
                } else {
                    self.emit(
                        sink,
                        now,
                        Event::StepSucceeded {
                            step: step.into(),
                            attempt,
                            outputs,
                            output_file,
                        },
                    )?;
                }
            }
            Outcome::Failed { reason, message } => {
                self.record_failure(sink, now, &def, attempt, reason, message)?
            }
        }
        self.advance(sink, now)?;
        Ok(self.drain())
    }

    // -----------------------------------------------------------------------
    // Agents (ADR-012, ADR-004). Over MCP; none of these is a person's
    // decision.

    /// An agent claims step `id`, which waits for one. `agent` is its client
    /// name, for the log. `token` is the lease the agent sends with each
    /// later call: the caller makes it up (random) and gives it to that
    /// agent only. Returns when the lease ends without a heartbeat.
    pub fn claim(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        id: &str,
        agent: &str,
        token: String,
    ) -> Result<(Timestamp, Vec<Effect>)> {
        let agent = agent.trim();
        if agent.is_empty() {
            return Err(not_allowed("an agent claims a step with its client name"));
        }
        let st = self.agent_step(id)?;
        match (&st.status, &st.agent) {
            (
                StepStatus::Waiting {
                    reason: WaitReason::NeedsAgent,
                    ..
                },
                _,
            ) => {}
            (_, Some(holder)) => {
                return Err(not_allowed(&format!(
                    "step `{id}` is already claimed by {holder}"
                )));
            }
            _ => {
                return Err(not_allowed(&format!(
                    "step `{id}` is not waiting for an agent"
                )));
            }
        }
        let attempt = st.attempt + 1;
        let until = add(now, self.agents.claim_lease);
        let timeout = self
            .attempt_timeout(id)
            .unwrap_or(self.defaults.agent_timeout);
        self.emit(
            sink,
            now,
            Event::StepClaimed {
                step: id.into(),
                agent: agent.into(),
                lease_until: until,
            },
        )?;
        self.leases.insert(
            id.into(),
            Lease {
                token,
                attempt,
                until,
                deadline: add(now, timeout),
                calling: false,
            },
        );
        Ok((until, self.drain()))
    }

    /// Whether the agent that sends `token` holds `id` now, with a valid
    /// lease: for what it may do without changing the run, such as
    /// reporting progress.
    pub fn check_lease(&self, now: Timestamp, id: &str, token: &str) -> Result<()> {
        self.lease(id, token, now).map(|_| ())
    }

    /// The agent that holds `id` is still at work: its lease starts again.
    /// Returns when it ends now.
    pub fn heartbeat(&mut self, now: Timestamp, id: &str, token: &str) -> Result<Timestamp> {
        self.lease(id, token, now)?;
        let until = add(now, self.agents.claim_lease);
        if let Some(l) = self.leases.get_mut(id) {
            l.until = until;
        }
        Ok(until)
    }

    /// Whether the agent that sends `token` may make a `call_tool` call on
    /// `id` now (ADR-018): it holds the step, its plan is approved and no
    /// other call of the step runs. Changes nothing; the caller checks the
    /// call against the plan, then [`RunMachine::start_call`],
    /// [`RunMachine::deny_call`] or [`RunMachine::ask_extension`].
    pub fn call_grant(&self, now: Timestamp, id: &str, token: &str) -> Result<CallGrant> {
        let lease = self.lease(id, token, now)?;
        let st = &self.state.steps[id];
        match st.status {
            StepStatus::Running => {}
            StepStatus::Claimed { .. } => {
                return Err(not_allowed(&format!(
                    "step `{id}` has no approved plan yet: submit one first"
                )));
            }
            StepStatus::Waiting {
                what: Some(ApprovalSubject::PlanExtension),
                ..
            } => {
                return Err(not_allowed(&format!(
                    "a plan extension of step `{id}` waits for a person: call `get_run` until the step is `running` again"
                )));
            }
            _ => {
                return Err(not_allowed(&format!(
                    "the plan of step `{id}` waits for a person's approval"
                )));
            }
        }
        if lease.calling {
            return Err(not_allowed(&format!(
                "another call of step `{id}` is still running: wait for its result"
            )));
        }
        let plan = st
            .plan
            .clone()
            .and_then(|v| Plan::from_value(v).ok())
            .ok_or_else(|| not_allowed(&format!("internal: step `{id}` has no plan")))?;
        Ok(CallGrant {
            attempt: lease.attempt,
            plan,
            capabilities: self.step_capabilities(id).cloned().unwrap_or_default(),
            deadline: lease.deadline,
            number: st.calls + 1,
        })
    }

    /// Whether the agent that sends `token` may list a plugin's tools for
    /// `id` now: it holds the step and no call of it runs. The plan need not
    /// be approved yet: the agent lists tools to write it. Changes nothing;
    /// [`RunMachine::start_call`] and [`RunMachine::end_listing`] go around
    /// the listing.
    pub fn list_grant(&self, now: Timestamp, id: &str, token: &str) -> Result<ListGrant> {
        let lease = self.lease(id, token, now)?;
        if lease.calling {
            return Err(not_allowed(&format!(
                "another call of step `{id}` is still running: wait for its result"
            )));
        }
        let st = &self.state.steps[id];
        let plan = st
            .plan
            .clone()
            .filter(|_| st.plan_approved)
            .and_then(|v| Plan::from_value(v).ok());
        Ok(ListGrant {
            attempt: lease.attempt,
            plan,
            capabilities: self.step_capabilities(id).cloned().unwrap_or_default(),
        })
    }

    /// A listing ended: the lease starts again. Nothing is logged.
    pub fn end_listing(&mut self, now: Timestamp, id: &str) {
        let lease_time = self.agents.claim_lease;
        if let Some(l) = self.leases.get_mut(id) {
            l.calling = false;
            l.until = add(now, lease_time);
        }
    }

    /// Whether an agent holds step `id` now: an agent step's open plugin
    /// servers live as long as this.
    pub fn holds_lease(&self, id: &str) -> bool {
        self.leases.contains_key(id)
    }

    /// What an external plugin's server said about its tool for an agent
    /// step: its `readOnlyHint`, `None` when it gave none. A plan whose
    /// calls all go to tools that only read makes `true` an agent step's
    /// `idempotent` default (ADR-018). Kept in memory only, like
    /// [`RunMachine::learn_read_only`].
    pub fn learn_tool_read_only(&mut self, plugin: &str, tool: &str, read_only: Option<bool>) {
        let key = (plugin.to_string(), tool.to_string());
        self.tool_read_only.insert(key, read_only.unwrap_or(false));
    }

    /// A call that [`RunMachine::call_grant`] let through starts: until
    /// [`RunMachine::end_call`] the lease does not run out.
    pub fn start_call(&mut self, id: &str) {
        if let Some(l) = self.leases.get_mut(id) {
            l.calling = true;
        }
    }

    /// The call started with [`RunMachine::start_call`] ended: `tool_called`
    /// is written, unless the run ended meanwhile, and the lease starts
    /// again. The step may have ended too (a timeout, `fail_step`); the
    /// call is still logged with it.
    pub fn end_call(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        id: &str,
        call: ToolCallRecord,
    ) -> Result<()> {
        let lease_time = self.agents.claim_lease;
        if let Some(l) = self.leases.get_mut(id) {
            l.calling = false;
            l.until = add(now, lease_time);
        }
        if self.state.is_terminal() {
            return Err(not_allowed("the run has already ended"));
        }
        self.emit(sink, now, tool_called(id, call))
    }

    /// Writes a call that was not made because it does not fit the step's
    /// capabilities (`status: denied`). The step runs on.
    pub fn deny_call(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        id: &str,
        call: ToolCallRecord,
    ) -> Result<()> {
        self.emit(sink, now, tool_called(id, call))
    }

    /// The call fits the step's capabilities but not its plan: it is
    /// written as denied, and the step waits for a person to approve
    /// `extension`, what the call needs beyond the plan (ADR-018). Its
    /// lease and timeout wait too. Approved, the plan grows and the agent
    /// calls again; rejected, the plan stays as it is.
    pub fn ask_extension(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        id: &str,
        call: ToolCallRecord,
        extension: &Plan,
    ) -> Result<Vec<Effect>> {
        self.emit(sink, now, tool_called(id, call))?;
        self.emit(
            sink,
            now,
            Event::StepWaiting {
                step: Some(id.into()),
                reason: WaitReason::NeedsApproval,
                what: Some(ApprovalSubject::PlanExtension),
                outputs: None,
                output_file: None,
                extension: Some(extension.to_value()),
            },
        )?;
        self.effects.push(Effect::Notify(Notice::Waiting {
            step: Some(id.into()),
            reason: WaitReason::NeedsApproval,
            what: Some(ApprovalSubject::PlanExtension),
        }));
        Ok(self.drain())
    }

    /// Stops the call of `id` that runs, if one does: its step ended.
    fn kill_call(&mut self, id: &str) {
        if self.leases.get(id).is_some_and(|l| l.calling) {
            self.effects.push(Effect::Kill { step: id.into() });
        }
    }

    /// The agent that holds `id` submits its plan (ADR-004), one at a time:
    /// another only after this one was rejected. It must fit the step's
    /// capabilities. Then a person approves it; or, with
    /// `plan_approval: once`, `stored` (the plan approved last time) covers
    /// it, and the step starts at once (`approved` with `by: stored`).
    pub fn submit_plan(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        id: &str,
        token: &str,
        plan: &Plan,
        stored: Option<&Plan>,
    ) -> Result<Vec<Effect>> {
        let lease = self.lease(id, token, now)?;
        if !matches!(self.state.steps[id].status, StepStatus::Claimed { .. }) {
            return Err(not_allowed(&format!("step `{id}` already has a plan")));
        }
        let caps = self.step_capabilities(id).cloned().unwrap_or_default();
        let problems = plan.problems(&caps);
        if !problems.is_empty() {
            return Err(EngineError::BadPlan(format!(
                "the plan does not fit the step's capabilities: {}",
                problems.join("; ")
            )));
        }
        self.emit(
            sink,
            now,
            Event::PlanSubmitted {
                step: id.into(),
                plan: plan.to_value(),
            },
        )?;
        let once = self.procedure.plan_approval == PlanApproval::Once;
        if once && stored.is_some_and(|s| plan.covered_by(s)) {
            self.emit(
                sink,
                now,
                Event::Approved {
                    step: Some(id.into()),
                    what: ApprovalSubject::Plan,
                    by: Actor::Stored,
                },
            )?;
            self.emit(
                sink,
                now,
                Event::StepStarted {
                    step: id.into(),
                    attempt: lease.attempt,
                },
            )?;
        } else {
            self.wait(
                sink,
                now,
                id,
                WaitReason::NeedsApproval,
                Some(ApprovalSubject::Plan),
                None,
            )?;
        }
        self.advance(sink, now)?;
        Ok(self.drain())
    }

    /// The agent that holds `id` finished with `outputs`. With
    /// `approval: after` they wait for review first.
    pub fn agent_complete(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        id: &str,
        token: &str,
        outputs: Values,
    ) -> Result<Vec<Effect>> {
        let lease = self.lease(id, token, now)?;
        if lease.calling {
            return Err(not_allowed(&format!(
                "a call of step `{id}` is still running: wait for its result"
            )));
        }
        match self.state.steps[id].status {
            StepStatus::Running => {}
            StepStatus::Claimed { .. } => {
                return Err(not_allowed(&format!("submit a plan for step `{id}` first")));
            }
            _ => {
                return Err(not_allowed(&format!(
                    "the plan of step `{id}` waits for a person's approval"
                )));
            }
        }
        self.leases.remove(id);
        if self.step_def(id).approval == Approval::After {
            self.wait(
                sink,
                now,
                id,
                WaitReason::NeedsApproval,
                Some(ApprovalSubject::After),
                Some((outputs, None)),
            )?;
        } else {
            self.emit(
                sink,
                now,
                Event::StepSucceeded {
                    step: id.into(),
                    attempt: lease.attempt,
                    outputs,
                    output_file: None,
                },
            )?;
        }
        self.advance(sink, now)?;
        Ok(self.drain())
    }

    /// The agent that holds `id` gives up: the step fails with
    /// `reason: agent_failed`, which is not retried.
    pub fn agent_fail(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        id: &str,
        token: &str,
        message: String,
    ) -> Result<Vec<Effect>> {
        let lease = self.lease(id, token, now)?;
        self.kill_call(id);
        self.leases.remove(id);
        let def = self.step_def(id).clone();
        self.record_failure(
            sink,
            now,
            &def,
            lease.attempt,
            FailReason::AgentFailed,
            message,
        )?;
        self.advance(sink, now)?;
        Ok(self.drain())
    }

    /// The task text of agent step `id`: its description with `${{ … }}`
    /// filled in. If a value is missing it is left as written; the step
    /// failed with `missing_value` before it could wait for an agent then.
    pub fn agent_task(&self, id: &str) -> Option<String> {
        let def = self.procedure.steps.iter().find(|s| s.id == id)?;
        let text = Template::parse(&def.description)
            .ok()
            .and_then(|t| t.render(|r| self.lookup(r)).ok());
        Some(text.unwrap_or_else(|| def.description.clone()))
    }

    /// The capabilities step `id` works within: its own, else the
    /// procedure's. A plan must stay inside them.
    pub fn step_capabilities(&self, id: &str) -> Option<&Capabilities> {
        let def = self.procedure.steps.iter().find(|s| s.id == id)?;
        Some(
            def.capabilities
                .as_ref()
                .unwrap_or(&self.procedure.capabilities),
        )
    }

    /// Acts on time: retries that are due, human steps past their `timeout`,
    /// reminders, agents' leases that ran out and agent steps past their
    /// timeout. Call it at [`RunMachine::next_wake`].
    pub fn tick(&mut self, sink: &mut dyn EventSink, now: Timestamp) -> Result<Vec<Effect>> {
        if self.state.is_terminal() {
            return Ok(self.drain());
        }
        let leases: Vec<(String, Lease)> = self
            .leases
            .iter()
            .map(|(id, l)| (id.clone(), l.clone()))
            .collect();
        for (id, lease) in leases {
            if self.waiting_on_person(&id).is_some() {
                continue;
            }
            if lease.deadline <= now {
                self.kill_call(&id);
                self.leases.remove(&id);
                let timeout = self
                    .attempt_timeout(&id)
                    .map(|t| t.to_string())
                    .unwrap_or_default();
                let def = self.step_def(&id).clone();
                let message = format!("the agent did not finish within {timeout}");
                self.record_failure(sink, now, &def, lease.attempt, FailReason::Timeout, message)?;
            } else if lease.until <= now && !lease.calling {
                self.expire(sink, now, &id)?;
            }
        }
        let ids: Vec<String> = self.state.steps.keys().cloned().collect();
        for id in ids {
            let st = self.state.steps[&id].clone();
            let def = self.step_def(&id).clone();
            match st.status {
                StepStatus::RetryScheduled { at } if at <= now => {
                    self.start_attempt(sink, now, &def, st.attempt + 1)?;
                }
                StepStatus::Waiting {
                    reason: WaitReason::NeedsInput,
                    ..
                } => {
                    let since = st.since.unwrap_or(now);
                    if let Some(timeout) = def.timeout
                        && add(since, timeout) <= now
                    {
                        self.reminders.remove(&id);
                        let message = format!("no input within {timeout}");
                        self.record_failure(
                            sink,
                            now,
                            &def,
                            st.attempt,
                            FailReason::Timeout,
                            message,
                        )?;
                        continue;
                    }
                    if let Some(due) = self.reminder_due(&id, &def, since)
                        && due <= now
                    {
                        self.effects.push(Effect::Remind { step: id.clone() });
                        let every = self.remind_every(&def);
                        let mut next = due;
                        while next <= now {
                            next = add(next, every);
                        }
                        self.reminders.insert(id, next);
                    }
                }
                _ => {}
            }
        }
        self.advance(sink, now)?;
        Ok(self.drain())
    }

    /// The earliest time [`RunMachine::tick`] has something to do.
    pub fn next_wake(&self) -> Option<Timestamp> {
        if self.state.is_terminal() {
            return None;
        }
        let mut times = Vec::new();
        for (id, st) in &self.state.steps {
            let def = self.step_def(id);
            match st.status {
                StepStatus::RetryScheduled { at } => times.push(at),
                StepStatus::Waiting {
                    reason: WaitReason::NeedsInput,
                    ..
                } => {
                    let since = st.since.unwrap_or(Timestamp::UNIX_EPOCH);
                    times.extend(def.timeout.map(|t| add(since, t)));
                    times.extend(self.reminder_due(id, def, since));
                }
                _ => {}
            }
        }
        for (id, lease) in &self.leases {
            if self.waiting_on_person(id).is_some() {
                continue;
            }
            if lease.calling {
                times.push(lease.deadline);
            } else {
                times.push(lease.until.min(lease.deadline));
            }
        }
        times.into_iter().min()
    }

    // -----------------------------------------------------------------------
    // Moving forward

    fn begin_run(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        procedure_approved: bool,
    ) -> Result<()> {
        self.emit(sink, now, Event::RunStarted)?;
        if !self.procedure.capabilities.is_empty() && !procedure_approved {
            // ADR-004: the run waits before its first step.
            self.emit(
                sink,
                now,
                Event::StepWaiting {
                    step: None,
                    reason: WaitReason::NeedsApproval,
                    what: Some(ApprovalSubject::Procedure),
                    outputs: None,
                    output_file: None,
                    extension: None,
                },
            )?;
            self.effects.push(Effect::Notify(Notice::Waiting {
                step: None,
                reason: WaitReason::NeedsApproval,
                what: Some(ApprovalSubject::Procedure),
            }));
            return Ok(());
        }
        self.advance(sink, now)
    }

    /// Begins pending steps in order until one has to wait, or the run ends.
    fn advance(&mut self, sink: &mut dyn EventSink, now: Timestamp) -> Result<()> {
        loop {
            if self.state.is_terminal() || self.state.awaiting_procedure_approval {
                return Ok(());
            }
            let next = self
                .state
                .steps
                .iter()
                .find(|(_, s)| !s.status.is_final())
                .map(|(id, s)| (id.clone(), s.status.clone()));
            match next {
                None => return self.finish(sink, now),
                Some((id, StepStatus::Pending)) => {
                    let def = self.step_def(&id).clone();
                    self.begin(sink, now, &def)?;
                    // `begin` always moves the step out of `Pending`; this
                    // guards the loop against a bug that would not.
                    if self.state.steps[&id].status == StepStatus::Pending {
                        return Err(not_allowed(&format!("internal: step `{id}` did not begin")));
                    }
                }
                Some(_) => return Ok(()),
            }
        }
    }

    fn finish(&mut self, sink: &mut dyn EventSink, now: Timestamp) -> Result<()> {
        let failed = self
            .state
            .steps
            .iter()
            .find(|(_, s)| matches!(s.status, StepStatus::Failed(_)))
            .map(|(id, _)| id.clone());
        let (event, status) = match failed {
            Some(id) => (
                Event::RunFailed {
                    reason: Some(format!("step `{id}` failed")),
                },
                RunStatus::Failed,
            ),
            None => (Event::RunSucceeded { reason: None }, RunStatus::Succeeded),
        };
        self.emit(sink, now, event)?;
        self.effects
            .push(Effect::Notify(Notice::Finished { status }));
        Ok(())
    }

    /// Steps 1–2 of the order above, then the first attempt.
    fn begin(&mut self, sink: &mut dyn EventSink, now: Timestamp, step: &Step) -> Result<()> {
        let id = step.id.clone();
        if let Some(source) = &step.when {
            match condition::evaluate(source, &self.inputs_value(), &self.steps_value()) {
                Ok(true) => {}
                Ok(false) => {
                    return self.emit(
                        sink,
                        now,
                        Event::StepSkipped {
                            step: id,
                            reason: SkipReason::Condition,
                        },
                    );
                }
                Err(EvalError::Missing(key)) => {
                    let message = format!(
                        "the condition read a value that does not exist ({key}); it counts as false"
                    );
                    self.emit(
                        sink,
                        now,
                        Event::Warning {
                            step: Some(id.clone()),
                            message,
                        },
                    )?;
                    return self.emit(
                        sink,
                        now,
                        Event::StepSkipped {
                            step: id,
                            reason: SkipReason::Condition,
                        },
                    );
                }
                Err(EvalError::Failed(message)) => {
                    return self.record_failure(
                        sink,
                        now,
                        step,
                        1,
                        FailReason::ConditionError,
                        message,
                    );
                }
            }
        }
        if step.approval == Approval::Before && !self.state.steps[&id].before_approved {
            return self.wait(
                sink,
                now,
                &id,
                WaitReason::NeedsApproval,
                Some(ApprovalSubject::Before),
                None,
            );
        }
        let attempt = self.state.steps[&id].attempt + 1;
        self.start_attempt(sink, now, step, attempt)
    }

    /// Steps 3–4 of the order above.
    fn start_attempt(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        step: &Step,
        attempt: u32,
    ) -> Result<()> {
        let id = step.id.clone();
        if let Some(r) = self.missing_reference(step) {
            let message = format!("`${{{{ {r} }}}}` has no value in this run");
            return self.record_failure(
                sink,
                now,
                step,
                attempt,
                FailReason::MissingValue,
                message,
            );
        }
        match &step.executor {
            Executor::Human => {
                self.emit(
                    sink,
                    now,
                    Event::StepStarted {
                        step: id.clone(),
                        attempt,
                    },
                )?;
                self.wait(sink, now, &id, WaitReason::NeedsInput, None, None)
            }
            // The agent claims the step over MCP; `step_started` follows the
            // approval of its plan (ADR-012).
            Executor::Agent => self.wait(sink, now, &id, WaitReason::NeedsAgent, None, None),
            Executor::Plugin(pid) => {
                // An external plugin runs only when trusted, or allowed for
                // this attempt (ADR-014).
                let external = !BUILTIN_PLUGINS.contains(&pid.as_str());
                if external && !self.state.steps[&id].plugin_approved && !self.trust.trusted(pid) {
                    return self.wait(
                        sink,
                        now,
                        &id,
                        WaitReason::NeedsApproval,
                        Some(ApprovalSubject::Plugin),
                        None,
                    );
                }
                self.emit(
                    sink,
                    now,
                    Event::StepStarted {
                        step: id.clone(),
                        attempt,
                    },
                )?;
                self.effects.push(Effect::Execute { step: id, attempt });
                Ok(())
            }
        }
    }

    /// Records a failed attempt and decides what follows: a retry, skipping
    /// the rest (`on_failure: stop`), or nothing (`continue`).
    fn record_failure(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        step: &Step,
        attempt: u32,
        reason: FailReason,
        message: String,
    ) -> Result<()> {
        let id = step.id.clone();
        self.emit(
            sink,
            now,
            Event::StepFailed {
                step: id.clone(),
                attempt,
                reason,
                message,
            },
        )?;
        let fixable = matches!(
            reason,
            FailReason::ToolError | FailReason::Timeout | FailReason::PluginCrashed
        );
        if fixable && self.idempotent(step) && attempt < self.max_attempts(step) {
            let retry_at = add(now, self.backoff(attempt));
            return self.emit(
                sink,
                now,
                Event::StepRetryScheduled {
                    step: id,
                    next_attempt: attempt + 1,
                    retry_at,
                },
            );
        }
        if step.on_failure == OnFailure::Stop {
            let rest: Vec<String> = self
                .state
                .steps
                .iter()
                .filter(|(_, s)| s.status == StepStatus::Pending)
                .map(|(id, _)| id.clone())
                .collect();
            for later in rest {
                self.emit(
                    sink,
                    now,
                    Event::StepSkipped {
                        step: later,
                        reason: SkipReason::UpstreamFailed,
                    },
                )?;
            }
        }
        Ok(())
    }

    /// Steps left running by a crash (ADR-002), and claims: their leases
    /// were in memory only (ADR-012).
    fn recover(&mut self, sink: &mut dyn EventSink, now: Timestamp) -> Result<()> {
        let claimed: Vec<String> = self
            .state
            .steps
            .iter()
            .filter(|(_, s)| s.agent.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        for id in claimed {
            self.expire(sink, now, &id)?;
        }
        let running: Vec<(String, u32)> = self
            .state
            .steps
            .iter()
            .filter(|(_, s)| s.status == StepStatus::Running)
            .map(|(id, s)| (id.clone(), s.attempt))
            .collect();
        for (id, attempt) in running {
            let def = self.step_def(&id).clone();
            match def.executor {
                Executor::Plugin(_) if self.idempotent(&def) => {
                    if attempt < self.max_attempts(&def) {
                        self.emit(
                            sink,
                            now,
                            Event::StepRetryScheduled {
                                step: id,
                                next_attempt: attempt + 1,
                                retry_at: now,
                            },
                        )?;
                    } else {
                        let message = "interrupted, and no attempts are left".to_string();
                        self.record_failure(
                            sink,
                            now,
                            &def,
                            attempt,
                            FailReason::PluginCrashed,
                            message,
                        )?;
                    }
                }
                Executor::Plugin(_) => {
                    self.wait(sink, now, &id, WaitReason::Interrupted, None, None)?
                }
                // Crashed between `step_started` and `step_waiting`.
                Executor::Human => self.wait(sink, now, &id, WaitReason::NeedsInput, None, None)?,
                // Running without a claim: only a log edited by hand.
                Executor::Agent => {
                    self.wait(sink, now, &id, WaitReason::Interrupted, None, None)?
                }
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Commands

    fn approve(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        id: &str,
        by: Actor,
    ) -> Result<()> {
        let st = self.waiting_step(id)?;
        let def = self.step_def(id).clone();
        match st {
            (WaitReason::NeedsApproval, Some(ApprovalSubject::Before)) => {
                self.emit(
                    sink,
                    now,
                    Event::Approved {
                        step: Some(id.into()),
                        what: ApprovalSubject::Before,
                        by,
                    },
                )?;
                let attempt = self.state.steps[id].attempt + 1;
                self.start_attempt(sink, now, &def, attempt)
            }
            (WaitReason::NeedsApproval, Some(ApprovalSubject::Plugin)) => {
                self.emit(
                    sink,
                    now,
                    Event::Approved {
                        step: Some(id.into()),
                        what: ApprovalSubject::Plugin,
                        by,
                    },
                )?;
                let attempt = self.state.steps[id].attempt + 1;
                self.start_attempt(sink, now, &def, attempt)
            }
            (WaitReason::NeedsApproval, Some(ApprovalSubject::After)) => {
                self.emit(
                    sink,
                    now,
                    Event::Approved {
                        step: Some(id.into()),
                        what: ApprovalSubject::After,
                        by,
                    },
                )?;
                let st = &self.state.steps[id];
                let attempt = st.attempt.max(1);
                let (outputs, output_file) = st.review.clone().unwrap_or_default();
                self.emit(
                    sink,
                    now,
                    Event::StepSucceeded {
                        step: id.into(),
                        attempt,
                        outputs,
                        output_file,
                    },
                )
            }
            (WaitReason::NeedsApproval, Some(ApprovalSubject::Plan)) => {
                let attempt = self.held_attempt(id)?;
                self.restart_lease(id, now);
                self.emit(
                    sink,
                    now,
                    Event::Approved {
                        step: Some(id.into()),
                        what: ApprovalSubject::Plan,
                        by,
                    },
                )?;
                if self.procedure.plan_approval == PlanApproval::Once {
                    let plan = self.state.steps[id].plan.clone();
                    if let Some(plan) = plan.and_then(|v| Plan::from_value(v).ok()) {
                        self.effects.push(Effect::RememberPlan {
                            step: id.into(),
                            plan,
                        });
                    }
                }
                self.emit(
                    sink,
                    now,
                    Event::StepStarted {
                        step: id.into(),
                        attempt,
                    },
                )
            }
            // The plan grows by the extension and the step runs on; the
            // agent calls again.
            (WaitReason::NeedsApproval, Some(ApprovalSubject::PlanExtension)) => {
                self.held_attempt(id)?;
                self.restart_lease(id, now);
                self.emit(
                    sink,
                    now,
                    Event::Approved {
                        step: Some(id.into()),
                        what: ApprovalSubject::PlanExtension,
                        by,
                    },
                )?;
                if self.procedure.plan_approval == PlanApproval::Once {
                    let plan = self.state.steps[id].plan.clone();
                    if let Some(plan) = plan.and_then(|v| Plan::from_value(v).ok()) {
                        self.effects.push(Effect::RememberPlan {
                            step: id.into(),
                            plan,
                        });
                    }
                }
                Ok(())
            }
            _ => Err(not_allowed(&format!(
                "step `{id}` is not waiting for an approval"
            ))),
        }
    }

    fn reject(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        id: &str,
        by: Actor,
    ) -> Result<()> {
        let st = self.waiting_step(id)?;
        let def = self.step_def(id).clone();
        match st {
            (WaitReason::NeedsApproval, Some(ApprovalSubject::Before)) => {
                self.emit(
                    sink,
                    now,
                    Event::Rejected {
                        step: Some(id.into()),
                        what: ApprovalSubject::Before,
                        by,
                    },
                )?;
                self.emit(
                    sink,
                    now,
                    Event::StepSkipped {
                        step: id.into(),
                        reason: SkipReason::Rejected,
                    },
                )
            }
            (WaitReason::NeedsApproval, Some(ApprovalSubject::After)) => {
                self.emit(
                    sink,
                    now,
                    Event::Rejected {
                        step: Some(id.into()),
                        what: ApprovalSubject::After,
                        by,
                    },
                )?;
                let attempt = self.state.steps[id].attempt.max(1);
                let message = "the result was rejected in review".to_string();
                self.record_failure(sink, now, &def, attempt, FailReason::Rejected, message)
            }
            (WaitReason::NeedsApproval, Some(ApprovalSubject::Plugin)) => {
                self.emit(
                    sink,
                    now,
                    Event::Rejected {
                        step: Some(id.into()),
                        what: ApprovalSubject::Plugin,
                        by,
                    },
                )?;
                let attempt = self.state.steps[id].attempt + 1;
                let message = "its plugin is not trusted, and running it was rejected".to_string();
                self.record_failure(sink, now, &def, attempt, FailReason::Rejected, message)
            }
            // The claim goes on: the step is the agent's again, with a new
            // lease, and it may submit another plan. `step_claimed` says so
            // in the log.
            (WaitReason::NeedsApproval, Some(ApprovalSubject::Plan)) => {
                self.held_attempt(id)?;
                let agent = self.state.steps[id].agent.clone().unwrap_or_default();
                self.restart_lease(id, now);
                self.emit(
                    sink,
                    now,
                    Event::Rejected {
                        step: Some(id.into()),
                        what: ApprovalSubject::Plan,
                        by,
                    },
                )?;
                self.emit(
                    sink,
                    now,
                    Event::StepClaimed {
                        step: id.into(),
                        agent,
                        lease_until: add(now, self.agents.claim_lease),
                    },
                )
            }
            // The step runs on with the plan it had.
            (WaitReason::NeedsApproval, Some(ApprovalSubject::PlanExtension)) => {
                self.held_attempt(id)?;
                self.restart_lease(id, now);
                self.emit(
                    sink,
                    now,
                    Event::Rejected {
                        step: Some(id.into()),
                        what: ApprovalSubject::PlanExtension,
                        by,
                    },
                )
            }
            _ => Err(not_allowed(&format!(
                "step `{id}` is not waiting for an approval"
            ))),
        }
    }

    fn complete(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        id: &str,
        choice: Option<String>,
        by: Actor,
    ) -> Result<()> {
        if self.waiting_step(id)?.0 != WaitReason::NeedsInput {
            return Err(not_allowed(&format!(
                "step `{id}` is not waiting for input"
            )));
        }
        let def = self.step_def(id).clone();
        let mut outputs = Values::new();
        match (&def.choice, choice) {
            (Some(options), Some(c)) if options.contains(&c) => {
                outputs.insert("choice".into(), c.into());
            }
            (Some(options), _) => {
                return Err(not_allowed(&format!(
                    "choose one of: {}",
                    options.join(", ")
                )));
            }
            (None, Some(_)) => {
                return Err(not_allowed(&format!("step `{id}` has no `choice` options")));
            }
            (None, None) => {}
        }
        self.reminders.remove(id);
        self.emit(
            sink,
            now,
            Event::HumanInput {
                step: id.into(),
                outputs: outputs.clone(),
                by,
            },
        )?;
        if def.approval == Approval::After {
            return self.wait(
                sink,
                now,
                id,
                WaitReason::NeedsApproval,
                Some(ApprovalSubject::After),
                Some((outputs, None)),
            );
        }
        let attempt = self.state.steps[id].attempt.max(1);
        self.emit(
            sink,
            now,
            Event::StepSucceeded {
                step: id.into(),
                attempt,
                outputs,
                output_file: None,
            },
        )
    }

    fn resolve(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        id: &str,
        resolution: Resolution,
        by: Actor,
    ) -> Result<()> {
        if self.waiting_step(id)?.0 != WaitReason::Interrupted {
            return Err(not_allowed(&format!(
                "step `{id}` is not an interrupted step"
            )));
        }
        let def = self.step_def(id).clone();
        self.emit(
            sink,
            now,
            Event::InterruptionResolved {
                step: id.into(),
                resolution,
                by,
            },
        )?;
        let attempt = self.state.steps[id].attempt;
        match resolution {
            Resolution::Retry => self.start_attempt(sink, now, &def, attempt + 1),
            Resolution::MarkDone => self.emit(
                sink,
                now,
                Event::StepSucceeded {
                    step: id.into(),
                    attempt: attempt.max(1),
                    outputs: Values::new(),
                    output_file: None,
                },
            ),
            Resolution::CancelRun => {
                let reason = Some(format!(
                    "cancelled by {} at interrupted step `{id}`",
                    actor_name(by)
                ));
                self.emit(sink, now, Event::RunCancelled { reason })?;
                self.effects.push(Effect::Notify(Notice::Finished {
                    status: RunStatus::Cancelled,
                }));
                Ok(())
            }
        }
    }

    fn cancel(&mut self, sink: &mut dyn EventSink, now: Timestamp, by: Actor) -> Result<()> {
        // Plugin steps and agent steps whose plan was approved. An agent's
        // next call is refused: the run has ended.
        let running: Vec<(String, u32)> = self
            .state
            .steps
            .iter()
            .filter(|(id, s)| {
                s.status == StepStatus::Running && self.step_def(id).executor != Executor::Human
            })
            .map(|(id, s)| (id.clone(), s.attempt))
            .collect();
        let ids: Vec<String> = self.leases.keys().cloned().collect();
        for id in ids {
            self.kill_call(&id);
        }
        self.leases.clear();
        for (id, attempt) in running {
            if self.step_def(&id).executor.plugin_id().is_some() {
                self.effects.push(Effect::Kill { step: id.clone() });
            }
            let message = "the run was cancelled".to_string();
            self.emit(
                sink,
                now,
                Event::StepFailed {
                    step: id,
                    attempt,
                    reason: FailReason::Cancelled,
                    message,
                },
            )?;
        }
        self.emit(
            sink,
            now,
            Event::RunCancelled {
                reason: Some(format!("cancelled by {}", actor_name(by))),
            },
        )?;
        self.effects.push(Effect::Notify(Notice::Finished {
            status: RunStatus::Cancelled,
        }));
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Helpers

    /// Records an event that comes from outside the run's own rules: the
    /// scheduler's `occurrence_skipped` or a `warning`. Other events are
    /// refused, so the run's rules stay in one place.
    pub fn record(&mut self, sink: &mut dyn EventSink, now: Timestamp, event: Event) -> Result<()> {
        if !matches!(
            event,
            Event::OccurrenceSkipped { .. } | Event::Warning { .. }
        ) {
            return Err(not_allowed(
                "only `occurrence_skipped` and `warning` can be recorded from outside",
            ));
        }
        if self.state.is_terminal() {
            return Err(not_allowed("the run has already ended"));
        }
        self.emit(sink, now, event)
    }

    /// Appends `event`, then applies it to the state.
    fn emit(&mut self, sink: &mut dyn EventSink, now: Timestamp, event: Event) -> Result<()> {
        let record = sink.append(now, event)?;
        self.state.apply(&record)?;
        Ok(())
    }

    /// Puts a step into `waiting` and announces it.
    fn wait(
        &mut self,
        sink: &mut dyn EventSink,
        now: Timestamp,
        id: &str,
        reason: WaitReason,
        what: Option<ApprovalSubject>,
        review: Option<(Values, Option<String>)>,
    ) -> Result<()> {
        let (outputs, output_file) = match review {
            Some((o, f)) => (Some(o), f),
            None => (None, None),
        };
        self.emit(
            sink,
            now,
            Event::StepWaiting {
                step: Some(id.into()),
                reason,
                what,
                outputs,
                output_file,
                extension: None,
            },
        )?;
        self.effects.push(Effect::Notify(Notice::Waiting {
            step: Some(id.into()),
            reason,
            what,
        }));
        Ok(())
    }

    fn drain(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    fn step_def(&self, id: &str) -> &Step {
        self.procedure
            .steps
            .iter()
            .find(|s| s.id == id)
            .expect("state steps come from the procedure")
    }

    /// The reason and subject a step waits for, or an error if it does not.
    fn waiting_step(&self, id: &str) -> Result<(WaitReason, Option<ApprovalSubject>)> {
        match self.state.step(id).map(|s| &s.status) {
            None => Err(not_allowed(&format!("unknown step `{id}`"))),
            Some(StepStatus::Waiting { reason, what }) => Ok((*reason, *what)),
            Some(_) => Err(not_allowed(&format!("step `{id}` is not waiting"))),
        }
    }

    fn idempotent(&self, step: &Step) -> bool {
        step.idempotent_known()
            .or_else(|| self.read_only.get(&step.id).copied())
            .or_else(|| self.approved_plan_read_only(step))
            .unwrap_or(false)
    }

    /// An agent step's `idempotent` default: whether its approved plan only
    /// reads (ADR-018). Unknown without an approved plan.
    fn approved_plan_read_only(&self, step: &Step) -> Option<bool> {
        if step.executor != Executor::Agent {
            return None;
        }
        let st = self.state.step(&step.id)?;
        if !st.plan_approved {
            return None;
        }
        let plan = Plan::from_value(st.plan.clone()?).ok()?;
        Some(plan.read_only(|c| {
            self.tool_read_only
                .get(&(c.plugin.clone(), c.tool.clone()))
                .copied()
                .unwrap_or(false)
        }))
    }

    /// Step `id` of a run that has not ended, done by an agent.
    fn agent_step(&self, id: &str) -> Result<&super::state::StepState> {
        if self.state.is_terminal() {
            return Err(not_allowed("the run has already ended"));
        }
        let st = self
            .state
            .step(id)
            .ok_or_else(|| not_allowed(&format!("unknown step `{id}`")))?;
        if self.step_def(id).executor != Executor::Agent {
            return Err(not_allowed(&format!("step `{id}` is not an agent step")));
        }
        Ok(st)
    }

    /// The lease of the agent that sends `token` for step `id`, if it holds
    /// the step now.
    fn lease(&self, id: &str, token: &str, now: Timestamp) -> Result<Lease> {
        self.agent_step(id)?;
        let lease = self
            .leases
            .get(id)
            .filter(|l| l.token == token)
            .ok_or_else(|| {
                not_allowed(&format!(
                    "no valid lease on step `{id}`: it expired, or another agent holds it"
                ))
            })?;
        if self.waiting_on_person(id).is_none() {
            if lease.deadline <= now {
                return Err(not_allowed(&format!("step `{id}` is past its timeout")));
            }
            if lease.until <= now {
                return Err(not_allowed(&format!(
                    "the lease on step `{id}` has expired"
                )));
            }
        }
        Ok(lease.clone())
    }

    /// The attempt of the claim on `id`, which waits for a person now.
    fn held_attempt(&self, id: &str) -> Result<u32> {
        self.leases
            .get(id)
            .map(|l| l.attempt)
            .ok_or_else(|| not_allowed(&format!("internal: step `{id}` has no claim")))
    }

    /// When step `id` began to wait for a person to decide about its plan,
    /// if it does: its lease and timeout do not run meanwhile.
    fn waiting_on_person(&self, id: &str) -> Option<Timestamp> {
        let st = self.state.step(id)?;
        match st.status {
            StepStatus::Waiting {
                reason: WaitReason::NeedsApproval,
                what: Some(ApprovalSubject::Plan | ApprovalSubject::PlanExtension),
            } => st.since,
            _ => None,
        }
    }

    /// A person decided about the plan of `id`: its lease starts again, and
    /// the agent timeout moves by the time the step waited. Call it before
    /// the decision is written.
    fn restart_lease(&mut self, id: &str, now: Timestamp) {
        let since = self.waiting_on_person(id);
        let lease_time = self.agents.claim_lease;
        if let Some(l) = self.leases.get_mut(id) {
            l.until = add(now, lease_time);
            if let Some(since) = since {
                let waited = now.duration_since(since);
                if waited.is_positive() {
                    l.deadline = l.deadline.saturating_add(waited).unwrap_or(Timestamp::MAX);
                }
            }
        }
    }

    /// The claim on `id` ends without its agent (ADR-012, B-12): the lease
    /// ran out, or the core restarted. Then the interrupted-step rule: an
    /// idempotent step waits for an agent again, any other for a person.
    fn expire(&mut self, sink: &mut dyn EventSink, now: Timestamp, id: &str) -> Result<()> {
        self.leases.remove(id);
        let agent = self.state.steps[id].agent.clone().unwrap_or_default();
        self.emit(
            sink,
            now,
            Event::ClaimExpired {
                step: id.into(),
                agent,
            },
        )?;
        let def = self.step_def(id).clone();
        let reason = if self.idempotent(&def) {
            WaitReason::NeedsAgent
        } else {
            WaitReason::Interrupted
        };
        self.wait(sink, now, id, reason, None, None)
    }

    fn max_attempts(&self, step: &Step) -> u32 {
        step.retry.unwrap_or(self.defaults.retry_attempts).get()
    }

    /// `retry_backoff`, doubled after each attempt.
    fn backoff(&self, attempt: u32) -> Duration {
        let factor = 1u64 << attempt.saturating_sub(1).min(20);
        Duration::from_secs(self.defaults.retry_backoff.as_secs().saturating_mul(factor))
    }

    fn remind_every(&self, step: &Step) -> Duration {
        step.remind_after
            .unwrap_or(self.defaults.human_remind_after)
    }

    fn reminder_due(&self, id: &str, step: &Step, since: Timestamp) -> Option<Timestamp> {
        let every = self.remind_every(step);
        if every.is_zero() {
            return None;
        }
        Some(
            self.reminders
                .get(id)
                .copied()
                .unwrap_or_else(|| add(since, every)),
        )
    }

    /// The first `${{ … }}` reference of a step that has no value now.
    /// Secrets are left to the caller.
    fn missing_reference(&self, step: &Step) -> Option<Reference> {
        let mut texts: Vec<&str> = Vec::new();
        if let Some(run) = &step.run
            && !step.shell
        {
            texts.push(run);
        }
        texts.extend(step.env.values().map(String::as_str));
        texts.extend(step.with.values().flat_map(interp::strings_in));
        if step.executor == Executor::Agent {
            texts.push(&step.description);
        }
        texts
            .into_iter()
            .filter_map(|t| Template::parse(t).ok())
            .flat_map(|t| t.refs().cloned().collect::<Vec<_>>())
            .find(|r| !matches!(r, Reference::Secret(_)) && self.lookup(r).is_none())
    }

    /// `inputs` as conditions see it.
    fn inputs_value(&self) -> serde_json::Value {
        serde_json::Value::Object(self.header.inputs.clone().into_iter().collect())
    }

    /// `steps` as conditions see it: the finished steps' status and outputs.
    fn steps_value(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        for (id, st) in &self.state.steps {
            if let Some(status) = st.status.condition_name() {
                let outputs = serde_json::Value::Object(st.outputs.clone().into_iter().collect());
                map.insert(
                    id.clone(),
                    serde_json::json!({ "status": status, "outputs": outputs }),
                );
            }
        }
        serde_json::Value::Object(map)
    }
}

fn not_allowed(message: &str) -> EngineError {
    EngineError::NotAllowed(message.to_string())
}

fn add(t: Timestamp, d: Duration) -> Timestamp {
    t.saturating_add(d.as_std()).unwrap_or(Timestamp::MAX)
}

fn actor_name(by: Actor) -> &'static str {
    match by {
        Actor::Ui => "ui",
        Actor::Cli => "cli",
        Actor::Http => "http",
        Actor::Stored => "stored",
    }
}

/// The `tool_called` event of `call` on step `id`.
fn tool_called(id: &str, call: ToolCallRecord) -> Event {
    Event::ToolCalled {
        step: id.into(),
        plugin: call.plugin,
        tool: call.tool,
        args: call.args,
        status: call.status,
        duration_ms: call.duration_ms,
        message: call.message,
        output_file: call.output_file,
    }
}

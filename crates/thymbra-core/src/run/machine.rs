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

use std::collections::HashMap;
use std::sync::Arc;

use jiff::Timestamp;

use super::state::{ReplayError, RunState, RunStatus, StepStatus};
use crate::condition::{self, EvalError};
use crate::duration::Duration;
use crate::interp::{self, Reference, Template};
use crate::procedure::{Approval, BUILTIN_PLUGINS, Executor, OnFailure, Procedure, Step};
use crate::runlog::{
    Actor, ApprovalSubject, Event, EventRecord, EventSink, FailReason, Resolution, RunHeader,
    SkipReason, Values, WaitReason, WriteError,
};
use crate::workspace::Defaults;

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
    trust: TrustCheck,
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
    /// person.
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
            trust: setup.trust,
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
        match r {
            Reference::Input(name) => self.header.inputs.get(name).map(interp::value_text),
            Reference::StepOutput { step, key } => self
                .state
                .step(step)
                .filter(|s| s.status == StepStatus::Succeeded)
                .and_then(|s| s.outputs.get(key))
                .map(interp::value_text),
            Reference::Secret(_) => None,
            Reference::RunId => Some(self.header.run_id.to_string()),
            Reference::RunScheduledFor => Some(self.header.scheduled_for.to_string()),
        }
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

    /// Acts on time: retries that are due, human steps past their `timeout`,
    /// reminders. Call it at [`RunMachine::next_wake`].
    pub fn tick(&mut self, sink: &mut dyn EventSink, now: Timestamp) -> Result<Vec<Effect>> {
        if self.state.is_terminal() {
            return Ok(self.drain());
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

    /// Steps left running by a crash (ADR-002).
    fn recover(&mut self, sink: &mut dyn EventSink, now: Timestamp) -> Result<()> {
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
                // An agent works under a lease; its expiry decides (ADR-012).
                Executor::Agent => {}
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
            (
                WaitReason::NeedsApproval,
                Some(ApprovalSubject::Plan | ApprovalSubject::PlanExtension),
            ) => Err(not_allowed(
                "plan approvals arrive with the agent tools (MCP face)",
            )),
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
            (
                WaitReason::NeedsApproval,
                Some(ApprovalSubject::Plan | ApprovalSubject::PlanExtension),
            ) => Err(not_allowed(
                "plan approvals arrive with the agent tools (MCP face)",
            )),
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
        let running: Vec<(String, u32)> = self
            .state
            .steps
            .iter()
            .filter(|(id, s)| {
                s.status == StepStatus::Running && self.step_def(id).executor.plugin_id().is_some()
            })
            .map(|(id, s)| (id.clone(), s.attempt))
            .collect();
        for (id, attempt) in running {
            self.effects.push(Effect::Kill { step: id.clone() });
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
            .unwrap_or(false)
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

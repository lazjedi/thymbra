//! The engine: what the daemon runs (implementation step 4b).
//!
//! It owns the workspace lock and is the only writer of run logs (ADR-007).
//! It ties together what the earlier steps built without IO:
//!
//! - procedures, read from `procedures/` (and read again by [`Engine::reload`]);
//! - one [`ProcedureSchedule`] per scheduled procedure, whose [`Action`]s it
//!   carries out: creating run files, appending events, starting runs;
//! - one [`RunMachine`] per open run, whose [`Effect`]s it carries out:
//!   running plugin steps, killing them, announcing notices;
//! - procedure approvals, from the user config folder (ADR-004);
//! - agents' claims, plans and results ([`Engine::claim_step`] and the
//!   methods after it, ADR-012), which `thymbra mcp` forwards;
//! - `git.auto_commit`: a commit after each run (ADR-009).
//!
//! Subscribers hear every event written ([`Engine::subscribe`]) and, on a
//! channel of their own, every line of step output ([`Engine::subscribe_output`]):
//! a program that prints a lot cannot push events out of the first.
//!
//! It is one value used by one task at a time (an actor): the IPC layer sends
//! it [`Job`]s, [`Engine::serve`] runs them between timer ticks and finished
//! steps. Time comes from a [`Clock`], so tests drive it with a fake clock and
//! call [`Engine::tick`] themselves.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use jiff::Timestamp;
use serde_json::{Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, mpsc, oneshot};
use ulid::Ulid;

use crate::approvals::{ApprovalError, ApprovalStore};
use crate::clock::Clock;
use crate::diagnostics::Diagnostic;
use crate::duration::Duration;
use crate::index::{RunIndex, Synced, retention};
use crate::interp::Reference;
use crate::mask::Masker;
use crate::plugins::mcp::ToolInfo;
use crate::plugins::output::{LiveLines, Output};
use crate::plugins::shell::{self, PrepareError};
use crate::plugins::trust::{TrustError, Trusted};
use crate::plugins::{call, git, http, manifest, mcp, notify, webhook};
use crate::procedure::{BUILTIN_PLUGINS, Capabilities, PlanApproval, Step};
use crate::run::{
    self, Command, Effect, InputError, Notice, Outcome, Plan, PlannedPaths, RunMachine, RunSetup,
    StepStatus, ToolCallRecord, TrustCheck, new_header, resolve_inputs,
};
use crate::runlog::{
    Actor, ApprovalSubject, Event, EventRecord, EventSink, FailReason, RunLogWriter,
    ToolCallStatus, Trigger, Values, WaitReason, WriteError, store,
};
use crate::scheduler::{Action, ProcedureSchedule, RunInfo, RunPhase};
use crate::secrets::SecretError;
use crate::views::{self, FindError};
use crate::workspace::{
    AutoCommit, LockError, ProcedureSet, Workspace, WorkspaceError, WorkspaceLock,
};

/// How often [`Engine::serve`] reads the procedure files again. The longest
/// it sleeps is [`MAX_SLEEP`], so a clock that jumps (sleep, NTP) is noticed
/// within that time.
pub const RELOAD_EVERY: std::time::Duration = std::time::Duration::from_secs(10);
pub const MAX_SLEEP: std::time::Duration = std::time::Duration::from_secs(30);

/// Work sent to the engine, run with exclusive access to it.
pub type Job = Box<dyn FnOnce(&mut Engine) + Send>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    #[error(transparent)]
    Approval(#[from] ApprovalError),
    #[error(transparent)]
    Trust(#[from] TrustError),
    #[error(transparent)]
    Run(#[from] run::EngineError),
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Find(#[from] FindError),
    #[error(transparent)]
    Input(#[from] InputError),
    #[error("no valid procedure `{0}`")]
    UnknownProcedure(String),
    #[error("run {0} has already ended")]
    Ended(Ulid),
    #[error("run {0} has not started yet")]
    NotStarted(Ulid),
    #[error("`{0}` has no approval in this workspace")]
    NoApproval(String),
    #[error("step `{step}` of `{procedure}` has no stored plan")]
    NoStoredPlan { procedure: String, step: String },
    /// An agent's call was not made (ADR-018). The log has it as
    /// `tool_called`, with this reason.
    #[error("{0}")]
    CallRefused(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// A plugin step's attempt ended.
#[derive(Debug)]
pub struct Finished {
    pub run_id: Ulid,
    pub step: String,
    pub attempt: u32,
    pub outcome: Outcome,
    /// An external plugin's `readOnlyHint` for the step's tool.
    pub read_only: Option<bool>,
}

/// What a plugin does for a step or a call, once prepared: its outcome and,
/// from an external plugin, its tool's `readOnlyHint`.
type Work = std::pin::Pin<Box<dyn Future<Output = (Outcome, Option<bool>)> + Send>>;

/// A step's secrets, read when it starts or calls (ADR-008), and those that
/// could not be read, with why.
#[derive(Default)]
struct StepSecrets {
    values: BTreeMap<String, String>,
    unread: BTreeMap<String, (FailReason, String)>,
}

/// What an agent gets back from a call that ran (ADR-018).
#[derive(Debug, Clone, PartialEq)]
pub struct CallAnswer {
    /// The plugin did its work; else `message` says why not.
    pub ok: bool,
    /// The plugin's outputs, masked.
    pub outputs: Values,
    pub message: Option<String>,
    /// The call's output file, in the run's sidecar folder.
    pub output_file: Option<String>,
}

/// What `list_plugin_tools` answers: the plugin's tools, or why they could
/// not be listed.
pub type ToolList = std::result::Result<Vec<ToolInfo>, String>;

/// An agent's call, or listing of tools, that ended. Pass it to
/// [`Engine::on_call_ended`], which logs a call and answers the agent.
#[derive(Debug)]
pub struct CallEnded {
    run_id: Ulid,
    step: String,
    plugin: String,
    /// `None` for a listing, which is not logged.
    record: Option<ToolCallRecord>,
    outcome: Outcome,
    file_name: String,
    /// An external plugin's server, still open for the step's next calls.
    kept: Option<Kept>,
    /// The tools that server listed.
    tools: Vec<ToolInfo>,
    reply: Reply,
}

#[derive(Debug)]
enum Reply {
    Call(oneshot::Sender<CallAnswer>),
    Tools(oneshot::Sender<ToolList>),
}

/// An external plugin's server kept open for an agent step's calls
/// (ADR-018), with the plan's paths it was started with: when the plan's
/// paths change, the next call starts a new server.
#[derive(Debug)]
struct Kept {
    session: mcp::Session,
    paths: PlannedPaths,
}

/// A call to an external plugin, or a listing of its tools, before it is
/// prepared.
struct External<'a> {
    agent_step: &'a Step,
    plugin: &'a str,
    /// The call as a step of the plugin ([`call::as_step`]).
    as_step: &'a Step,
    /// The approved plan's paths: a new server's limits.
    paths: PlannedPaths,
    capabilities: &'a Capabilities,
    attempt: u32,
    file_name: &'a str,
    timeout: std::time::Duration,
}

/// Which kept server: run, step and plugin.
type SessionKey = (Ulid, String, String);

/// What a call's work gives back.
struct CallDone {
    outcome: Outcome,
    kept: Option<Kept>,
    tools: Vec<ToolInfo>,
}

type CallWork = std::pin::Pin<Box<dyn Future<Output = CallDone> + Send>>;

/// A step of an open run that waits for an agent (ADR-012).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentStep {
    pub run_id: Ulid,
    pub procedure_id: String,
    pub step: String,
    pub title: String,
}

/// What an agent gets when it claims a step (ADR-012).
#[derive(Debug, Clone, PartialEq)]
pub struct Claim {
    /// The lease: the agent sends it with each later call for the step.
    pub lease: String,
    /// The claim ends here without a heartbeat.
    pub lease_until: Timestamp,
    /// How often to send one (`[agents] heartbeat`).
    pub heartbeat: Duration,
    /// The step's description with its `${{ … }}` filled in.
    pub task: String,
    /// The step's capabilities: the plan must stay inside them.
    pub capabilities: Capabilities,
    pub plan_approval: PlanApproval,
}

/// A `git.auto_commit` after a run ended (ADR-009).
#[derive(Debug)]
pub struct Committed {
    pub run_id: Ulid,
    /// The new commit's id, `None` when nothing changed; or why it failed,
    /// which goes into the run's log as a `warning`.
    pub result: std::result::Result<Option<String>, String>,
}

/// One line a plugin step wrote to its output file, masked like the file
/// (ADR-008, ADR-010). Sent live only; the file has all of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputLine {
    pub run_id: Ulid,
    pub procedure_id: String,
    pub step: String,
    pub attempt: u32,
    /// Without its line break; at most
    /// [`LIVE_LINE_LIMIT`](crate::plugins::output::LIVE_LINE_LIMIT) bytes and `…`.
    pub line: String,
}

/// How many output lines a subscriber may fall behind before it misses some.
const OUTPUT_BACKLOG: usize = 4096;

/// Subscribes to the engine's channels from another task, later, e.g. for
/// each client of the live view. It does not keep them open: once the engine
/// is dropped, subscribers hear `Closed` and these give `None`.
#[derive(Debug, Clone)]
pub struct Subscriptions {
    events: broadcast::WeakSender<EngineEvent>,
    output: broadcast::WeakSender<OutputLine>,
}

impl Subscriptions {
    /// Like [`Engine::subscribe`].
    pub fn events(&self) -> Option<broadcast::Receiver<EngineEvent>> {
        self.events.upgrade().map(|s| s.subscribe())
    }

    /// Like [`Engine::subscribe_output`].
    pub fn output(&self) -> Option<broadcast::Receiver<OutputLine>> {
        self.output.upgrade().map(|s| s.subscribe())
    }
}

/// What subscribers hear: every event written, and notices for people.
#[derive(Debug, Clone)]
pub enum EngineEvent {
    Appended {
        run_id: Ulid,
        procedure_id: String,
        record: EventRecord,
    },
    Notice {
        run_id: Ulid,
        procedure_id: String,
        notice: EngineNotice,
    },
    /// Something went wrong that no request is waiting for, e.g. a log that
    /// could not be written. Also kept in [`Engine::problems`].
    Problem(String),
    /// A procedure file became invalid when the files were read again; its
    /// schedule is paused (ADR-007). Files invalid from the start are in
    /// [`Engine::procedures`].
    Invalid {
        /// Relative to the workspace root.
        path: PathBuf,
        id: Option<String>,
        /// The first error.
        error: String,
    },
    /// The procedures may look different now: a file was added, changed or
    /// removed when the files were read again, or a procedure was approved.
    /// The UI reads its list again.
    ProceduresChanged,
    /// The runs changed other than by their events: old ones were deleted
    /// (`runs.retention_days`) or the run index was built again. The UI
    /// reads its lists again; `note` says what happened, for the daemon log.
    RunsChanged { note: String },
    /// An external plugin step reported progress (ADR-005), or an agent
    /// did (`report_progress`): a ratio from 0 to 1 when there is a total,
    /// and a short message. Never written to the log; a plugin's come a few
    /// per second at most.
    Progress {
        run_id: Ulid,
        procedure_id: String,
        step: String,
        ratio: Option<f64>,
        message: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineNotice {
    Run(Notice),
    /// A human step is still waiting (`remind_after`).
    Remind {
        step: String,
    },
    /// An occurrence was skipped because this run had not ended (ADR-001).
    OverlapSkipped {
        scheduled_for: Timestamp,
    },
    /// A step waits because its plugin is not trusted, or changed since it
    /// was (ADR-014).
    PluginNotTrusted {
        step: String,
        plugin: String,
    },
    /// A `plugin:notify` step's message for an OS notification.
    Message {
        step: String,
        title: String,
        message: String,
    },
}

/// Writes a run's events, keeps its row in the run index up to date and
/// tells subscribers about each one, in that order: whoever hears of an
/// event finds the run in the index.
struct RunSink {
    run_id: Ulid,
    procedure_id: String,
    writer: RunLogWriter,
    index: SharedIndex,
    events: broadcast::Sender<EngineEvent>,
}

/// The run index, written by the engine and the runs' sinks.
type SharedIndex = Arc<Mutex<RunIndex>>;

/// How often old runs are deleted while the daemon runs.
const PRUNE_EVERY: jiff::SignedDuration = jiff::SignedDuration::from_hours(24);

fn update_index(index: &SharedIndex, path: &Path) {
    index
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .update(path);
}

impl EventSink for RunSink {
    fn append(
        &mut self,
        at: Timestamp,
        event: Event,
    ) -> std::result::Result<EventRecord, WriteError> {
        let record = self.writer.append(at, event)?;
        update_index(&self.index, self.writer.path());
        let _ = self.events.send(EngineEvent::Appended {
            run_id: self.run_id,
            procedure_id: self.procedure_id.clone(),
            record: record.clone(),
        });
        Ok(record)
    }
}

/// A run whose log is open for writing.
struct OpenRun {
    sink: RunSink,
    setup: RunSetup,
    /// `None` while the run is pending (created, not started).
    machine: Option<RunMachine>,
    /// Events written while pending; the machine starts from them.
    pending_events: Vec<EventRecord>,
    /// Running plugin steps: send to kill.
    kills: HashMap<String, oneshot::Sender<()>>,
}

pub struct Engine {
    ws: Workspace,
    clock: Arc<dyn Clock>,
    approvals: ApprovalStore,
    procedures: ProcedureSet,
    schedules: BTreeMap<String, ProcedureSchedule>,
    runs: BTreeMap<Ulid, OpenRun>,
    done_tx: mpsc::UnboundedSender<Finished>,
    done_rx: mpsc::UnboundedReceiver<Finished>,
    git_tx: mpsc::UnboundedSender<Committed>,
    git_rx: mpsc::UnboundedReceiver<Committed>,
    /// Agents' calls that ended (ADR-018).
    call_tx: mpsc::UnboundedSender<CallEnded>,
    call_rx: mpsc::UnboundedReceiver<CallEnded>,
    /// External plugins' servers kept open for agent steps, between their
    /// calls. Dropping one kills its process tree.
    sessions: HashMap<SessionKey, Kept>,
    /// Ended runs whose auto-commit is running: their log takes a warning
    /// when it fails.
    committing: HashMap<Ulid, RunSink>,
    /// One auto-commit at a time.
    git_turn: Arc<tokio::sync::Mutex<()>>,
    events: broadcast::Sender<EngineEvent>,
    /// Step output, line by line.
    output: broadcast::Sender<OutputLine>,
    home: Option<PathBuf>,
    /// The run's `tz` when the procedure has none (manual runs).
    fallback_tz: String,
    problems: Vec<String>,
    /// Events from `open`, before anyone could subscribe.
    early: Option<broadcast::Receiver<EngineEvent>>,
    /// The run index in `.thymbra/` (ADR-006).
    index: SharedIndex,
    /// When old runs are next deleted.
    next_prune: Timestamp,
    /// Last, so that it is released last: fields drop in this order, and
    /// once the lock is free another core may start and `daemon stop`
    /// returns, so every file in `.thymbra/` (the index above all) must be
    /// closed by then. On Windows an open file cannot be deleted.
    _lock: WorkspaceLock,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("workspace", &self.ws.root())
            .field("schedules", &self.schedules.len())
            .field("open_runs", &self.runs.len())
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Takes the workspace lock, reads procedures and run logs, and continues
    /// the runs that were open (ADR-002: interrupted steps follow their rule).
    /// Call it inside a tokio runtime: resumed steps start right away.
    pub fn open(ws: Workspace, clock: Arc<dyn Clock>, approvals: ApprovalStore) -> Result<Engine> {
        let lock = ws.lock()?;
        let procedures = ws.load_procedures()?;
        let (done_tx, done_rx) = mpsc::unbounded_channel();
        let (git_tx, git_rx) = mpsc::unbounded_channel();
        let (call_tx, call_rx) = mpsc::unbounded_channel();
        // Keeps what `open` itself announces until someone takes it.
        let (events, early) = broadcast::channel(1024);
        // The run index, up to date with the logs: only the files that changed
        // since the daemon last ran are read.
        let (index, rebuilt) = RunIndex::open(&ws.state_dir(), &ws.runs_dir());
        let fallback_tz = jiff::tz::TimeZone::system()
            .iana_name()
            .unwrap_or("UTC")
            .to_string();
        let mut engine = Engine {
            ws,
            _lock: lock,
            clock,
            approvals,
            procedures,
            schedules: BTreeMap::new(),
            runs: BTreeMap::new(),
            done_tx,
            done_rx,
            git_tx,
            git_rx,
            call_tx,
            call_rx,
            sessions: HashMap::new(),
            committing: HashMap::new(),
            git_turn: Arc::new(tokio::sync::Mutex::new(())),
            events,
            output: broadcast::channel(OUTPUT_BACKLOG).0,
            home: std::env::home_dir(),
            fallback_tz,
            problems: Vec::new(),
            early: Some(early),
            index: Arc::new(Mutex::new(index)),
            next_prune: Timestamp::MIN,
        };
        let now = engine.clock.now();
        if let Some(why) = rebuilt {
            engine.runs_changed(format!("the run index was rebuilt: {why}"));
        }

        let (unreadable, open) = {
            let index = engine.index();
            (
                index.unreadable().unwrap_or_default(),
                index.open_runs().unwrap_or_default(),
            )
        };
        for u in &unreadable {
            engine
                .problems
                .push(format!("{}: {}", u.path.display(), u.message));
        }

        // Open runs: reopen their logs; started ones resume, pending ones wait.
        let mut resumed = Vec::new();
        for path in open {
            let stored = match store::read(&path) {
                Ok(stored) => stored,
                Err(u) => {
                    engine
                        .problems
                        .push(format!("{}: {}", u.path.display(), u.message));
                    continue;
                }
            };
            let info = RunInfo::from_log(&stored.log);
            if let Err(e) = engine.reopen(&stored, &info) {
                engine
                    .problems
                    .push(format!("{}: {e}", stored.path.display()));
            } else if info.phase == RunPhase::Active {
                resumed.push(info.run_id);
            }
        }
        // Old runs go before the schedules read theirs; the newest of each
        // procedure stays.
        engine.prune(now);
        for p in engine.procedures.valid() {
            let own = engine.index().infos(&p.id).unwrap_or_default();
            if let Some(s) = ProcedureSchedule::new(p, &own, now) {
                engine.schedules.insert(p.id.clone(), s);
            }
        }
        for run_id in resumed {
            engine.start(run_id, now);
        }
        // A manual run left pending by a crash between create and start.
        let manual_pending: Vec<Ulid> = engine
            .runs
            .iter()
            .filter(|(_, r)| r.machine.is_none() && !is_scheduled(r.setup.header.trigger))
            .map(|(id, _)| *id)
            .collect();
        for run_id in manual_pending {
            engine.start(run_id, now);
        }
        // What came due while the core was not running (sleep, shutdown):
        // the `missed` rules, and pending runs whose turn it is.
        // Files invalid from the start: their schedules never start (ADR-007).
        let invalid: Vec<EngineEvent> = engine
            .procedures
            .invalid()
            .map(|e| EngineEvent::Invalid {
                path: e.path.clone(),
                id: e.parsed.declared_id.clone(),
                error: e.first_error(),
            })
            .collect();
        for e in invalid {
            let _ = engine.events.send(e);
        }
        engine.tick();
        Ok(engine)
    }

    fn reopen(
        &mut self,
        stored: &store::StoredRun,
        info: &RunInfo,
    ) -> std::result::Result<(), String> {
        let (procedure, _) = views::run_state(stored)?;
        let (writer, log) =
            RunLogWriter::open(&stored.path, Masker::default()).map_err(|e| e.to_string())?;
        let header = log.header.clone();
        let setup = RunSetup {
            procedure,
            defaults: self.ws.config.defaults.clone(),
            header,
            trust: self.trust_check(),
            agents: self.ws.config.agents.clone(),
        };
        let sink = RunSink {
            run_id: info.run_id,
            procedure_id: setup.header.procedure_id.clone(),
            writer,
            index: self.index.clone(),
            events: self.events.clone(),
        };
        self.runs.insert(
            info.run_id,
            OpenRun {
                sink,
                setup,
                machine: None,
                pending_events: log.events,
                kills: HashMap::new(),
            },
        );
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Reading

    pub fn workspace(&self) -> &Workspace {
        &self.ws
    }

    pub fn procedures(&self) -> &ProcedureSet {
        &self.procedures
    }

    pub fn approvals(&self) -> &ApprovalStore {
        &self.approvals
    }

    pub fn now(&self) -> Timestamp {
        self.clock.now()
    }

    /// Problems found while starting or running, oldest first.
    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    /// Every event written from now on, and every notice.
    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.events.subscribe()
    }

    /// Every line of step output from now on.
    pub fn subscribe_output(&self) -> broadcast::Receiver<OutputLine> {
        self.output.subscribe()
    }

    /// For subscribing later, from another task.
    pub fn subscriptions(&self) -> Subscriptions {
        Subscriptions {
            events: self.events.downgrade(),
            output: self.output.downgrade(),
        }
    }

    /// What [`Engine::open`] announced before anyone could subscribe: steps
    /// interrupted by the last stop, files invalid from the start, runs
    /// started for missed occurrences. Empty the second time.
    pub fn take_early_events(&mut self) -> Vec<EngineEvent> {
        let Some(mut rx) = self.early.take() else {
            return Vec::new();
        };
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    /// The open runs: pending, running or waiting.
    pub fn open_runs(&self) -> impl Iterator<Item = (Ulid, Option<&RunMachine>)> {
        self.runs.iter().map(|(id, r)| (*id, r.machine.as_ref()))
    }

    /// When [`Engine::tick`] next has something to do.
    pub fn next_wake(&self) -> Option<Timestamp> {
        let schedules = self
            .schedules
            .values()
            .filter_map(ProcedureSchedule::next_wake);
        let runs = self
            .runs
            .values()
            .filter_map(|r| r.machine.as_ref()?.next_wake());
        let prune = (self.ws.config.runs.retention_days > 0).then_some(self.next_prune);
        schedules.chain(runs).chain(prune).min()
    }

    // -----------------------------------------------------------------------
    // Requests (the CLI's commands, ADR-017)

    /// Starts a manual run of `procedure_id` with `inputs` given as text.
    pub fn start_run(
        &mut self,
        procedure_id: &str,
        inputs: &IndexMap<String, String>,
    ) -> Result<Ulid> {
        let now = self.clock.now();
        let p = self
            .procedures
            .get(procedure_id)
            .ok_or_else(|| Error::UnknownProcedure(procedure_id.into()))?;
        let values = resolve_inputs(p, inputs)?;
        let run_id = self.create(procedure_id, new_run_id(now), Trigger::Manual, now, values)?;
        if let Some(s) = self.schedules.get_mut(procedure_id) {
            let info = RunInfo {
                run_id,
                trigger: Trigger::Manual,
                scheduled_for: now,
                phase: RunPhase::Active,
                covers: None,
            };
            s.track(&info);
        }
        self.start(run_id, now);
        Ok(run_id)
    }

    /// A person's decision about run `run` (its id or the start of it).
    pub fn command(&mut self, run: &str, command: Command) -> Result<()> {
        let now = self.clock.now();
        let run_id = self.find_open(run)?;
        let r = self.runs.get_mut(&run_id).expect("found");
        let machine = r.machine.as_mut().ok_or(Error::NotStarted(run_id))?;
        let effects = machine.handle(&mut r.sink, now, command)?;
        self.apply_effects(run_id, effects);
        self.check_end(run_id);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Agents (ADR-012, ADR-004): what `thymbra mcp` forwards. None of these
    // is a person's decision.

    /// The steps of open runs that wait for an agent, oldest run first.
    pub fn agent_steps(&self) -> Vec<AgentStep> {
        let mut out = Vec::new();
        for (run_id, r) in &self.runs {
            let Some(m) = &r.machine else {
                continue;
            };
            for (id, st) in &m.state().steps {
                let StepStatus::Waiting {
                    reason: WaitReason::NeedsAgent,
                    ..
                } = st.status
                else {
                    continue;
                };
                let title = m
                    .procedure()
                    .steps
                    .iter()
                    .find(|s| &s.id == id)
                    .map(|s| s.title.clone())
                    .unwrap_or_default();
                out.push(AgentStep {
                    run_id: *run_id,
                    procedure_id: r.setup.header.procedure_id.clone(),
                    step: id.clone(),
                    title,
                });
            }
        }
        out
    }

    /// Agent `agent` (its client name) claims `step` of run `run`.
    pub fn claim_step(&mut self, run: &str, step: &str, agent: &str) -> Result<Claim> {
        let token = new_lease_token();
        let heartbeat = self.ws.config.agents.heartbeat;
        self.with_machine(run, |m, sink, now| {
            let (lease_until, effects) = m.claim(sink, now, step, agent, token.clone())?;
            let claim = Claim {
                lease: token,
                lease_until,
                heartbeat,
                task: m.agent_task(step).unwrap_or_default(),
                capabilities: m.step_capabilities(step).cloned().unwrap_or_default(),
                plan_approval: m.procedure().plan_approval,
            };
            Ok((claim, effects))
        })
    }

    /// The agent with `lease` is still at work on `step`. Returns when its
    /// lease ends now.
    pub fn heartbeat(&mut self, run: &str, step: &str, lease: &str) -> Result<Timestamp> {
        self.with_machine(run, |m, _, now| {
            Ok((m.heartbeat(now, step, lease)?, Vec::new()))
        })
    }

    /// The agent with `lease` submits its plan for `step`. Returns whether
    /// it was approved at once: `plan_approval: once` and the plan approved
    /// last time covers it. Otherwise it waits for a person.
    pub fn submit_plan(
        &mut self,
        run: &str,
        step: &str,
        lease: &str,
        plan: serde_json::Value,
    ) -> Result<bool> {
        let plan = Plan::from_value(plan).map_err(run::EngineError::BadPlan)?;
        let approvals = self.approvals.clone();
        self.with_machine(run, |m, sink, now| {
            let stored = match m.procedure().plan_approval {
                PlanApproval::Once => approvals.stored_plan(&m.header().procedure_id, step),
                PlanApproval::PerRun => None,
            };
            let effects = m.submit_plan(sink, now, step, lease, &plan, stored.as_ref())?;
            let started = m
                .state()
                .step(step)
                .is_some_and(|s| s.status == StepStatus::Running);
            Ok((started, effects))
        })
    }

    /// The agent with `lease` reports how far it got with `step`: a ratio
    /// from 0 to 1 and a short message. Sent live as [`EngineEvent::Progress`],
    /// masked, never written to the log (ADR-010).
    pub fn report_progress(
        &mut self,
        run: &str,
        step: &str,
        lease: &str,
        ratio: Option<f64>,
        message: Option<String>,
    ) -> Result<()> {
        self.with_machine(run, |m, sink, now| {
            m.check_lease(now, step, lease)?;
            let ratio = ratio.filter(|r| r.is_finite()).map(|r| r.clamp(0.0, 1.0));
            let message = message.map(|t| sink.writer.masker().mask_str(&t));
            let _ = sink.events.send(EngineEvent::Progress {
                run_id: sink.run_id,
                procedure_id: sink.procedure_id.clone(),
                step: step.to_string(),
                ratio,
                message,
            });
            Ok(((), Vec::new()))
        })
    }

    /// The agent with `lease` finished `step` with `outputs`.
    pub fn complete_step(
        &mut self,
        run: &str,
        step: &str,
        lease: &str,
        outputs: Values,
    ) -> Result<()> {
        self.with_machine(run, |m, sink, now| {
            Ok(((), m.agent_complete(sink, now, step, lease, outputs)?))
        })
    }

    /// The agent with `lease` gives up on `step`; `message` says why.
    pub fn fail_step(&mut self, run: &str, step: &str, lease: &str, message: String) -> Result<()> {
        self.with_machine(run, |m, sink, now| {
            Ok(((), m.agent_fail(sink, now, step, lease, message)?))
        })
    }

    /// The agent with `lease` calls `tool` of `plugin` with `args` during
    /// agent step `step` (ADR-018). The call is checked
    /// against the step's capabilities and its approved plan ([`call`]);
    /// one that the plan does not cover makes the step wait for a person to
    /// approve a plan extension. Every call past the lease is logged as
    /// `tool_called`. A call that runs answers on the returned receiver once
    /// it ended and was logged ([`Engine::on_call_ended`]).
    pub fn call_tool(
        &mut self,
        run: &str,
        step: &str,
        lease: &str,
        plugin: &str,
        tool: &str,
        args: Map<String, Value>,
    ) -> Result<oneshot::Receiver<CallAnswer>> {
        let now = self.clock.now();
        let run_id = self.find_open(run)?;
        let (grant, def) = {
            let r = self.runs.get(&run_id).expect("found");
            let m = r.machine.as_ref().ok_or(Error::NotStarted(run_id))?;
            let grant = m.call_grant(now, step, lease)?;
            let def = m.procedure().steps.iter().find(|s| s.id == step).cloned();
            (grant, def.expect("call_grant found the step"))
        };
        let record = |status, message: String| ToolCallRecord {
            plugin: plugin.into(),
            tool: tool.into(),
            args: Value::Object(args.clone()),
            status,
            duration_ms: 0,
            message: Some(message),
            output_file: None,
        };
        use ToolCallStatus::{Denied, Error as Invalid};
        if let Some(why) = call::denied_plugin(plugin, &grant.capabilities) {
            return self.refuse_call(run_id, step, record(Denied, why));
        }
        if let Err(why) = call::check(plugin, tool, &args) {
            return self.refuse_call(run_id, step, record(Invalid, why));
        }
        let secrets = self.read_secrets(run_id, &def);
        let workspace = self.ws.root().display().to_string();
        let needs = {
            let m = self.runs[&run_id].machine.as_ref().expect("started");
            let lookup = |r: &Reference| match r {
                Reference::Secret(name) => secrets.values.get(name).cloned(),
                other => m.lookup(other),
            };
            call::needs(plugin, tool, &args, &lookup, &workspace)
        };
        let needs = match needs {
            Ok(n) => n,
            Err(why) => return self.refuse_call(run_id, step, record(Invalid, why)),
        };
        if let Some(why) = call::outside(&needs, &grant.capabilities) {
            return self.refuse_call(run_id, step, record(Denied, why));
        }
        if !needs.covered_by(&grant.plan) {
            let why = format!(
                "this call is not in the approved plan ({}): step `{step}` waits for a person to approve the plan extension. Call `get_run` until the step is `running` again; if the extension was approved, call again",
                needs.summary.trim_start_matches("One more call: ")
            );
            let r = self.runs.get_mut(&run_id).expect("found");
            let m = r.machine.as_mut().expect("started");
            let effects =
                m.ask_extension(&mut r.sink, now, step, record(Denied, why.clone()), &needs)?;
            self.apply_effects(run_id, effects);
            return Err(Error::CallRefused(why));
        }
        let as_step = call::as_step(&def, plugin, tool, &args);
        let file_name = format!("{step}.{}.call-{}.log", grant.attempt, grant.number);
        let left =
            std::time::Duration::try_from(grant.deadline.duration_since(now)).unwrap_or_default();
        let timeout = self.ws.config.defaults.plugin_timeout.as_std().min(left);
        let (kill, cancel) = oneshot::channel();
        let work: CallWork = if BUILTIN_PLUGINS.contains(&plugin) {
            // Within the plan: its hosts and `write` paths are the call's limits.
            let limits = Capabilities {
                hosts: call::plan_hosts(&grant.plan),
                write: grant.plan.paths.write.clone(),
                ..grant.capabilities.clone()
            };
            let work = self.plugin_work(
                run_id,
                &as_step,
                grant.attempt,
                &file_name,
                &limits,
                timeout,
                &secrets,
                cancel,
            );
            match work {
                Ok(w) => Box::pin(async move {
                    let (outcome, _) = w.await;
                    CallDone {
                        outcome,
                        kept: None,
                        tools: Vec::new(),
                    }
                }),
                Err(Outcome::Failed { message, .. }) => {
                    return self.refuse_call(run_id, step, record(Invalid, message));
                }
                Err(Outcome::Succeeded { .. }) => unreachable!("an outcome at once is a failure"),
            }
        } else {
            let ext = External {
                agent_step: &def,
                plugin,
                as_step: &as_step,
                paths: grant.plan.paths.clone(),
                capabilities: &grant.capabilities,
                attempt: grant.attempt,
                file_name: &file_name,
                timeout,
            };
            match self.external_work(run_id, ext, &secrets, cancel, true) {
                Ok(w) => w,
                Err((status, message)) => {
                    return self.refuse_call(run_id, step, record(status, message));
                }
            }
        };
        let r = self.runs.get_mut(&run_id).expect("found");
        if let Some(m) = r.machine.as_mut() {
            m.start_call(step);
        }
        r.kills.insert(step.into(), kill);
        let (reply, answer) = oneshot::channel();
        let mut record = record(ToolCallStatus::Ok, String::new());
        record.message = None;
        self.spawn_call(
            run_id,
            step,
            plugin,
            Some(record),
            file_name,
            work,
            Reply::Call(reply),
        );
        Ok(answer)
    }

    /// Runs `work` and sends how it ended to [`Engine::on_call_ended`].
    #[allow(clippy::too_many_arguments)]
    fn spawn_call(
        &self,
        run_id: Ulid,
        step: &str,
        plugin: &str,
        mut record: Option<ToolCallRecord>,
        file_name: String,
        work: CallWork,
        reply: Reply,
    ) {
        let ended = self.call_tx.clone();
        let step = step.to_string();
        let plugin = plugin.to_string();
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            let done = work.await;
            if let Some(r) = record.as_mut() {
                r.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            }
            let _ = ended.send(CallEnded {
                run_id,
                step,
                plugin,
                record,
                outcome: done.outcome,
                file_name,
                kept: done.kept,
                tools: done.tools,
                reply,
            });
        });
    }

    /// The work of a call to an external plugin (ADR-018): on the server the
    /// step keeps open, or on a new one started with the plan's paths as its
    /// limits. With `call` false it only lists the server's tools. A call
    /// that cannot be made gives its `tool_called` status and why.
    fn external_work(
        &mut self,
        run_id: Ulid,
        ext: External<'_>,
        secrets: &StepSecrets,
        cancel: oneshot::Receiver<()>,
        call: bool,
    ) -> std::result::Result<CallWork, (ToolCallStatus, String)> {
        let External {
            agent_step,
            plugin,
            as_step,
            paths,
            capabilities,
            attempt,
            file_name,
            timeout,
        } = ext;
        let step = agent_step.id.clone();
        let found = manifest::load(&self.ws.plugins_dir(), plugin).map_err(|e| {
            let message = format!("plugin `{plugin}` cannot be used: {e}");
            (ToolCallStatus::Error, message)
        })?;
        // The server gets its secrets through `secret_env` (ADR-015): each
        // must be one the agent step may hand out.
        if let Some(missing) = found
            .manifest
            .secrets
            .iter()
            .find(|s| !agent_step.secrets.contains(s))
        {
            let message = format!(
                "plugin `{plugin}` needs secret `{missing}`, which is not in step `{step}`'s `secrets`"
            );
            return Err((ToolCallStatus::Denied, message));
        }
        // A server started with other paths (the plan was extended since)
        // is stopped; a new one starts with the plan's paths.
        let key = (run_id, step.clone(), plugin.to_string());
        let kept = self.sessions.remove(&key).filter(|k| k.paths == paths);
        if kept.is_none()
            && !self
                .approvals
                .plugin_trust()
                .status(&self.ws.plugins_dir(), plugin)
                .is_trusted()
        {
            let message = format!(
                "plugin `{plugin}` is not trusted as it is now (ADR-014): a person runs `thymbra plugin trust {plugin}`, then call again"
            );
            return Err((ToolCallStatus::Denied, message));
        }
        let limits = Capabilities {
            read: paths.read.clone(),
            write: paths.write.clone(),
            ..capabilities.clone()
        };
        let prepared = {
            let r = &self.runs[&run_id];
            let m = r.machine.as_ref().expect("started");
            let lookup = |r: &Reference| match r {
                Reference::Secret(name) => secrets.values.get(name).cloned(),
                other => m.lookup(other),
            };
            mcp::prepare(as_step, &found, &limits, &lookup, self.home.as_deref())
        };
        let server = prepared.map_err(|e| match prepare_failure(e, secrets) {
            Outcome::Failed { message, .. } => (ToolCallStatus::Error, message),
            Outcome::Succeeded { .. } => unreachable!("a failure"),
        })?;
        let output = self.live_output(run_id, &step, attempt, file_name);
        let masker = self.runs[&run_id].sink.writer.masker().clone();
        let progress = self.progress_of(run_id, &step, &masker);
        Ok(Box::pin(async move {
            let mut cancel = cancel;
            let failed = |message: String| CallDone {
                outcome: Outcome::Failed {
                    reason: FailReason::ToolError,
                    message,
                },
                kept: None,
                tools: Vec::new(),
            };
            let deadline = mcp::Deadline::after(timeout);
            let succeeded = || Outcome::Succeeded {
                outputs: Values::new(),
                output_file: None,
            };
            if !call && let Some(k) = kept {
                let tools = k.session.tools();
                return CallDone {
                    outcome: succeeded(),
                    kept: Some(k),
                    tools,
                };
            }
            let mut file = match output.create().await {
                Ok(f) => f,
                Err(e) => {
                    return failed(format!("cannot create {}: {e}", output.path().display()));
                }
            };
            let session = match kept {
                Some(k) => k.session,
                None => {
                    let started = mcp::Session::start(
                        &server,
                        &mut file,
                        &masker,
                        deadline,
                        &mut cancel,
                        progress,
                    )
                    .await;
                    match started {
                        Ok(s) => s,
                        Err(e) => {
                            let _ = file.flush().await;
                            return CallDone {
                                outcome: e.outcome,
                                kept: None,
                                tools: Vec::new(),
                            };
                        }
                    }
                }
            };
            let tools = session.tools();
            if !call {
                let _ = file.flush().await;
                return CallDone {
                    outcome: succeeded(),
                    kept: Some(Kept { session, paths }),
                    tools,
                };
            }
            let (ended, session) = session
                .call(
                    &server.tool,
                    server.arguments.clone(),
                    &mut file,
                    &masker,
                    deadline,
                    &mut cancel,
                )
                .await;
            let _ = file.flush().await;
            CallDone {
                outcome: ended.outcome,
                kept: session.map(|session| Kept { session, paths }),
                tools,
            }
        }))
    }

    /// The tools of `plugin` for the agent with `lease` on agent step `step`
    /// (ADR-018): a built-in plugin's from Thymbra, an external plugin's
    /// from its server, which then stays open for the step's calls. The
    /// plan need not be approved yet: the agent lists tools to write it. A
    /// new server starts with the approved plan's paths, or none. Nothing
    /// is logged. The answer comes on the returned receiver.
    pub fn list_plugin_tools(
        &mut self,
        run: &str,
        step: &str,
        lease: &str,
        plugin: &str,
    ) -> Result<oneshot::Receiver<ToolList>> {
        let now = self.clock.now();
        let run_id = self.find_open(run)?;
        let (grant, def) = {
            let r = self.runs.get(&run_id).expect("found");
            let m = r.machine.as_ref().ok_or(Error::NotStarted(run_id))?;
            let grant = m.list_grant(now, step, lease)?;
            let def = m.procedure().steps.iter().find(|s| s.id == step).cloned();
            (grant, def.expect("list_grant found the step"))
        };
        if let Some(why) = call::denied_plugin(plugin, &grant.capabilities) {
            return Err(Error::CallRefused(why));
        }
        let (reply, answer) = oneshot::channel();
        if let Some(tools) = call::builtin_tools(plugin) {
            let _ = reply.send(Ok(tools));
            return Ok(answer);
        }
        let secrets = self.read_secrets(run_id, &def);
        let as_step = call::as_step(&def, plugin, "", &Map::new());
        let file_name = format!("{step}.{}.tools-{plugin}.log", grant.attempt);
        let (kill, cancel) = oneshot::channel();
        let ext = External {
            agent_step: &def,
            plugin,
            as_step: &as_step,
            paths: grant.plan.map(|p| p.paths).unwrap_or_default(),
            capabilities: &grant.capabilities,
            attempt: grant.attempt,
            file_name: &file_name,
            timeout: self.ws.config.defaults.plugin_timeout.as_std(),
        };
        let work = self
            .external_work(run_id, ext, &secrets, cancel, false)
            .map_err(|(_, why)| Error::CallRefused(why))?;
        let r = self.runs.get_mut(&run_id).expect("found");
        if let Some(m) = r.machine.as_mut() {
            m.start_call(step);
        }
        r.kills.insert(step.into(), kill);
        self.spawn_call(
            run_id,
            step,
            plugin,
            None,
            file_name,
            work,
            Reply::Tools(reply),
        );
        Ok(answer)
    }

    /// Logs a call that was not made, and gives its reason as the error.
    fn refuse_call(
        &mut self,
        run_id: Ulid,
        step: &str,
        record: ToolCallRecord,
    ) -> Result<oneshot::Receiver<CallAnswer>> {
        let now = self.clock.now();
        let why = record.message.clone().unwrap_or_default();
        let r = self.runs.get_mut(&run_id).expect("found");
        let m = r.machine.as_mut().ok_or(Error::NotStarted(run_id))?;
        m.deny_call(&mut r.sink, now, step, record)?;
        Err(Error::CallRefused(why))
    }

    /// Waits for the next agent's call to end. Pass it to
    /// [`Engine::on_call_ended`].
    pub async fn next_call_ended(&mut self) -> CallEnded {
        self.call_rx
            .recv()
            .await
            .expect("the engine holds a sender")
    }

    /// Logs a call that ended (`tool_called`) and answers the agent, with
    /// secrets masked. A call that outlived its run is not logged: the run
    /// ended (it was cancelled, and the call with it). An external plugin's
    /// server stays open while the agent holds the step.
    pub fn on_call_ended(&mut self, c: CallEnded) {
        let now = self.clock.now();
        let CallEnded {
            run_id,
            step,
            plugin,
            record,
            outcome,
            file_name,
            kept,
            tools,
            reply,
        } = c;
        let Some(r) = self.runs.get_mut(&run_id) else {
            // The run ended: `kept` is dropped, which kills its server.
            let ended = "the run has ended".to_string();
            match reply {
                Reply::Call(tx) => {
                    let _ = tx.send(CallAnswer {
                        ok: false,
                        outputs: Values::new(),
                        message: Some(ended),
                        output_file: None,
                    });
                }
                Reply::Tools(tx) => {
                    let _ = tx.send(Err(ended));
                }
            }
            return;
        };
        r.kills.remove(&step);
        let masker = r.sink.writer.masker().clone();
        let mut holds = false;
        if let Some(m) = r.machine.as_mut() {
            for t in &tools {
                m.learn_tool_read_only(&plugin, &t.name, t.read_only);
            }
            holds = m.holds_lease(&step);
        }
        let (ok, outputs, message) = match outcome {
            Outcome::Succeeded { outputs, .. } => (true, outputs, None),
            Outcome::Failed { message, .. } => (false, Values::new(), Some(message)),
        };
        let message = message.as_deref().map(|m| masker.mask_str(m));
        let written = r.sink.writer.sidecar_dir().join(&file_name).exists();
        let problem = match (reply, record) {
            (Reply::Tools(tx), _) => {
                if let Some(m) = r.machine.as_mut() {
                    m.end_listing(now, &step);
                }
                let _ = tx.send(match message {
                    None => Ok(tools),
                    Some(why) => Err(why),
                });
                None
            }
            (Reply::Call(tx), Some(mut record)) => {
                record.status = if ok {
                    ToolCallStatus::Ok
                } else {
                    ToolCallStatus::Error
                };
                record.message = message;
                record.output_file = written.then_some(file_name);
                let answer = CallAnswer {
                    ok,
                    outputs: outputs
                        .into_iter()
                        .map(|(k, v)| (k, masker.mask_value(v)))
                        .collect(),
                    message: record.message.clone(),
                    output_file: record.output_file.clone(),
                };
                let mut problem = None;
                if let Some(m) = r.machine.as_mut()
                    && let Err(e) = m.end_call(&mut r.sink, now, &step, record)
                    && !m.state().is_terminal()
                {
                    problem = Some(format!(
                        "run {run_id}: the call of `{step}` was not logged: {e}"
                    ));
                }
                let _ = tx.send(answer);
                problem
            }
            (Reply::Call(_), None) => unreachable!("a call has its record"),
        };
        if let Some(p) = problem {
            self.problem(p);
        }
        if let Some(k) = kept
            && holds
        {
            self.sessions.insert((run_id, step, plugin), k);
        }
    }

    /// Calls `f` with the machine of open run `run` (its id or the start of
    /// it), then carries out the effects it returns.
    fn with_machine<T>(
        &mut self,
        run: &str,
        f: impl FnOnce(
            &mut RunMachine,
            &mut RunSink,
            Timestamp,
        ) -> std::result::Result<(T, Vec<Effect>), run::EngineError>,
    ) -> Result<T> {
        let now = self.clock.now();
        let run_id = self.find_open(run)?;
        let r = self.runs.get_mut(&run_id).expect("found");
        let machine = r.machine.as_mut().ok_or(Error::NotStarted(run_id))?;
        let (value, effects) = f(machine, &mut r.sink, now)?;
        self.apply_effects(run_id, effects);
        self.check_end(run_id);
        Ok(value)
    }

    /// Trusts plugin `id` as its folder is now (ADR-014); steps waiting for
    /// that continue.
    pub fn trust_plugin(&mut self, id: &str, by: Actor) -> Result<Trusted> {
        let now = self.clock.now();
        let trusted = self
            .approvals
            .plugin_trust()
            .trust(&self.ws.plugins_dir(), id, now)?;
        let open: Vec<Ulid> = self.runs.keys().copied().collect();
        for run_id in open {
            let Some(r) = self.runs.get_mut(&run_id) else {
                continue;
            };
            let Some(machine) = r.machine.as_mut() else {
                continue;
            };
            match machine.plugins_trusted(&mut r.sink, now, by) {
                Ok(effects) => self.apply_effects(run_id, effects),
                Err(e) => self.problem(format!("run {run_id}: {e}")),
            }
            self.check_end(run_id);
        }
        Ok(trusted)
    }

    /// Asks the trust store whether a plugin is trusted as it is now.
    fn trust_check(&self) -> TrustCheck {
        let store = self.approvals.plugin_trust();
        let plugins = self.ws.plugins_dir();
        TrustCheck::new(move |id| store.status(&plugins, id).is_trusted())
    }

    /// The plugin id of `step` in an open run.
    fn plugin_of(&self, run_id: Ulid, step: &str) -> Option<String> {
        let machine = self.runs.get(&run_id)?.machine.as_ref()?;
        let def = machine.procedure().steps.iter().find(|s| s.id == step)?;
        def.executor.plugin_id().map(str::to_string)
    }

    /// Approves `procedure_id`'s current `capabilities` (ADR-004); its runs
    /// that wait for this continue.
    pub fn approve_procedure(&mut self, procedure_id: &str, by: Actor) -> Result<()> {
        let now = self.clock.now();
        let p = self
            .procedures
            .get(procedure_id)
            .ok_or_else(|| Error::UnknownProcedure(procedure_id.into()))?;
        self.approvals.approve(p, now)?;
        let _ = self.events.send(EngineEvent::ProceduresChanged);
        let waiting: Vec<Ulid> = self
            .runs
            .iter()
            .filter(|(_, r)| {
                r.setup.header.procedure_id == procedure_id
                    && r.machine
                        .as_ref()
                        .is_some_and(|m| m.state().awaiting_procedure_approval)
            })
            .map(|(id, _)| *id)
            .collect();
        for run_id in waiting {
            self.command(&run_id.to_string(), Command::ApproveProcedure { by })?;
        }
        Ok(())
    }

    /// Takes back the approval of procedure `procedure_id` (ADR-004): its
    /// next runs wait for a new one, and its open runs are cancelled, by
    /// `by`. Its stored plans stay. Returns the cancelled runs. The
    /// procedure need not be valid, or still there.
    pub fn revoke_approval(&mut self, procedure_id: &str, by: Actor) -> Result<Vec<Ulid>> {
        if !self.approvals.revoke(procedure_id)? {
            return Err(Error::NoApproval(procedure_id.into()));
        }
        let _ = self.events.send(EngineEvent::ProceduresChanged);
        // The runs that run under the approval are cancelled. A pending run
        // has no machine yet: when it starts it finds no approval and waits
        // for one, like the runs that wait for a new approval already.
        let open: Vec<Ulid> = self
            .runs
            .iter()
            .filter(|(_, r)| {
                r.setup.header.procedure_id == procedure_id
                    && r.machine
                        .as_ref()
                        .is_some_and(|m| !m.state().awaiting_procedure_approval)
            })
            .map(|(id, _)| *id)
            .collect();
        for run_id in &open {
            self.command(&run_id.to_string(), Command::Cancel { by })?;
        }
        Ok(open)
    }

    /// Forgets the stored plan of `step` of procedure `procedure_id`: its
    /// next plan asks a person again (ADR-004). Runs are not touched.
    pub fn forget_plan(&mut self, procedure_id: &str, step: &str) -> Result<()> {
        if !self.approvals.forget_plan(procedure_id, step)? {
            return Err(Error::NoStoredPlan {
                procedure: procedure_id.into(),
                step: step.into(),
            });
        }
        Ok(())
    }

    /// Reads the procedure files again. A procedure that became invalid has
    /// its schedule paused; one that is valid again resumes, and what it
    /// missed follows `missed:` (ADR-001, ADR-007).
    pub fn reload(&mut self) -> Result<()> {
        let now = self.clock.now();
        let was_invalid: Vec<PathBuf> = self.procedures.invalid().map(|e| e.path.clone()).collect();
        let loaded = self.ws.load_procedures()?;
        if files(&loaded) != files(&self.procedures) {
            let _ = self.events.send(EngineEvent::ProceduresChanged);
        }
        self.procedures = loaded;
        for e in self.procedures.invalid() {
            if !was_invalid.contains(&e.path) {
                let _ = self.events.send(EngineEvent::Invalid {
                    path: e.path.clone(),
                    id: e.parsed.declared_id.clone(),
                    error: e.first_error(),
                });
            }
        }
        let invalid: Vec<String> = self
            .procedures
            .entries
            .iter()
            .filter(|e| e.parsed.procedure.is_none())
            .filter_map(|e| e.parsed.declared_id.clone())
            .collect();
        let mut keep = Vec::new();
        for p in self.procedures.valid() {
            keep.push(p.id.clone());
            match self.schedules.get_mut(&p.id) {
                Some(s) => {
                    if !s.update(p) {
                        self.schedules.remove(&p.id);
                    }
                }
                None => {
                    let infos = self.index().infos(&p.id).unwrap_or_default();
                    if let Some(s) = ProcedureSchedule::new(p, &infos, now) {
                        self.schedules.insert(p.id.clone(), s);
                    }
                }
            }
        }
        self.schedules.retain(|id, s| {
            if invalid.contains(id) {
                s.pause();
                true
            } else {
                keep.contains(id)
            }
        });
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Time and finished steps

    /// Acts on the time: due occurrences, retries, human timeouts, reminders.
    pub fn tick(&mut self) {
        let now = self.clock.now();
        if now >= self.next_prune {
            self.prune(now);
        }
        // A write to the index failed earlier: the files say what it missed.
        let behind = self.index().take_behind();
        let synced = if behind {
            self.index().sync().err()
        } else {
            None
        };
        if let Some(e) = synced {
            self.problem(format!(
                "the run index could not be brought up to date: {e}"
            ));
        }
        let ids: Vec<String> = self.schedules.keys().cloned().collect();
        for id in ids {
            let mut new_id = || new_run_id(now);
            let actions = self
                .schedules
                .get_mut(&id)
                .expect("listed")
                .poll(now, &mut new_id);
            self.apply_actions(&id, actions);
        }
        let runs: Vec<Ulid> = self.runs.keys().copied().collect();
        for run_id in runs {
            let Some(r) = self.runs.get_mut(&run_id) else {
                continue;
            };
            let Some(machine) = r.machine.as_mut() else {
                continue;
            };
            match machine.tick(&mut r.sink, now) {
                Ok(effects) => self.apply_effects(run_id, effects),
                Err(e) => self.problem(format!("run {run_id}: {e}")),
            }
            self.check_end(run_id);
        }
    }

    /// Waits for the next plugin step to end. Pass the result to
    /// [`Engine::on_finished`].
    pub async fn next_finished(&mut self) -> Finished {
        self.done_rx
            .recv()
            .await
            .expect("the engine holds a sender")
    }

    /// Records how a plugin step ended, and moves its run on.
    pub fn on_finished(&mut self, f: Finished) {
        let now = self.clock.now();
        let Some(r) = self.runs.get_mut(&f.run_id) else {
            return;
        };
        r.kills.remove(&f.step);
        let Some(machine) = r.machine.as_mut() else {
            return;
        };
        if let Some(read_only) = f.read_only {
            machine.learn_read_only(&f.step, read_only);
        }
        match machine.step_finished(&mut r.sink, now, &f.step, f.attempt, f.outcome) {
            Ok(effects) => self.apply_effects(f.run_id, effects),
            // The run moved on (cancelled): the late result is dropped.
            Err(run::EngineError::Stale { .. }) => {}
            Err(e) => self.problem(format!("run {}: {e}", f.run_id)),
        }
        self.check_end(f.run_id);
    }

    /// Waits for the next `git.auto_commit` to end. Pass the result to
    /// [`Engine::on_committed`].
    pub async fn next_committed(&mut self) -> Committed {
        self.git_rx.recv().await.expect("the engine holds a sender")
    }

    /// Records how an auto-commit ended: a failure becomes a `warning` at the
    /// end of the run's log (it already ended; the log replays the same).
    pub fn on_committed(&mut self, c: Committed) {
        let Some(mut sink) = self.committing.remove(&c.run_id) else {
            return;
        };
        if let Err(message) = c.result {
            let event = Event::Warning {
                step: None,
                message: format!("git.auto_commit: {message}"),
            };
            if let Err(e) = sink.append(self.clock.now(), event) {
                self.problem(format!("run {}: {e}", c.run_id));
            }
        }
    }

    /// The daemon's loop: runs jobs, records finished steps, ticks on time
    /// and reloads procedures, until `jobs` is closed.
    pub async fn serve(mut self, mut jobs: mpsc::Receiver<Job>) {
        let mut reload = tokio::time::interval(RELOAD_EVERY);
        reload.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let wait = self
                .next_wake()
                .map(|t| {
                    t.duration_since(self.clock.now())
                        .try_into()
                        .unwrap_or_default()
                })
                .unwrap_or(MAX_SLEEP)
                .min(MAX_SLEEP);
            tokio::select! {
                job = jobs.recv() => match job {
                    Some(job) => job(&mut self),
                    None => break,
                },
                Some(f) = self.done_rx.recv() => self.on_finished(f),
                Some(c) = self.git_rx.recv() => self.on_committed(c),
                Some(c) = self.call_rx.recv() => self.on_call_ended(c),
                _ = tokio::time::sleep(wait) => self.tick(),
                _ = reload.tick() => {
                    if let Err(e) = self.reload() {
                        self.problem(e.to_string());
                    }
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Carrying out actions and effects

    /// Creates the log file of a new run; it does not start yet.
    fn create(
        &mut self,
        procedure_id: &str,
        run_id: Ulid,
        trigger: Trigger,
        scheduled_for: Timestamp,
        inputs: crate::runlog::Values,
    ) -> Result<Ulid> {
        let now = self.clock.now();
        let entry = self
            .procedures
            .entry(procedure_id)
            .ok_or_else(|| Error::UnknownProcedure(procedure_id.into()))?;
        let procedure = entry
            .parsed
            .procedure
            .clone()
            .expect("entry() returns valid ones");
        let header = new_header(
            &procedure,
            &entry.src,
            run_id,
            trigger,
            scheduled_for,
            &self.fallback_tz,
            inputs,
        );
        let writer = RunLogWriter::create(
            &self.ws.runs_dir(),
            &header,
            now,
            &entry.src,
            Masker::default(),
        )?;
        update_index(&self.index, writer.path());
        let sink = RunSink {
            run_id,
            procedure_id: procedure_id.into(),
            writer,
            index: self.index.clone(),
            events: self.events.clone(),
        };
        let setup = RunSetup {
            procedure,
            defaults: self.ws.config.defaults.clone(),
            header,
            trust: self.trust_check(),
            agents: self.ws.config.agents.clone(),
        };
        self.runs.insert(
            run_id,
            OpenRun {
                sink,
                setup,
                machine: None,
                pending_events: Vec::new(),
                kills: HashMap::new(),
            },
        );
        Ok(run_id)
    }

    /// Starts a pending run, from the events it has so far.
    fn start(&mut self, run_id: Ulid, now: Timestamp) {
        let Some(r) = self.runs.get_mut(&run_id) else {
            return;
        };
        if r.machine.is_some() {
            return;
        }
        let approved = self.approvals.is_approved(&r.setup.procedure);
        let events = std::mem::take(&mut r.pending_events);
        match RunMachine::resume(r.setup.clone(), &events, &mut r.sink, now, approved) {
            Ok((machine, effects)) => {
                r.machine = Some(machine);
                self.apply_effects(run_id, effects);
            }
            Err(e) => self.problem(format!("run {run_id}: cannot start: {e}")),
        }
        self.check_end(run_id);
    }

    fn apply_actions(&mut self, procedure_id: &str, actions: Vec<Action>) {
        let now = self.clock.now();
        for action in actions {
            match action {
                Action::Create {
                    run_id,
                    trigger,
                    scheduled_for,
                } => {
                    // Scheduled runs get the defaults; the validator makes sure
                    // a scheduled procedure has one for every input.
                    let inputs = self
                        .procedures
                        .get(procedure_id)
                        .and_then(|p| resolve_inputs(p, &IndexMap::new()).ok())
                        .unwrap_or_default();
                    if let Err(e) =
                        self.create(procedure_id, run_id, trigger, scheduled_for, inputs)
                    {
                        self.problem(format!("{procedure_id}: cannot create a run: {e}"));
                    }
                }
                Action::Append { run_id, event } => self.append(run_id, now, event),
                Action::Start { run_id } => self.start(run_id, now),
                Action::NotifyOverlap {
                    run_id,
                    scheduled_for,
                } => {
                    self.notice(run_id, EngineNotice::OverlapSkipped { scheduled_for });
                }
            }
        }
    }

    /// Appends a scheduler event to an open run's log.
    fn append(&mut self, run_id: Ulid, now: Timestamp, event: Event) {
        let Some(r) = self.runs.get_mut(&run_id) else {
            self.problem(format!(
                "run {run_id} is not open; event not written: {event:?}"
            ));
            return;
        };
        let ends = matches!(event, Event::RunSkipped { .. });
        let written = match r.machine.as_mut() {
            Some(m) => m.record(&mut r.sink, now, event).map_err(|e| e.to_string()),
            None => r
                .sink
                .append(now, event)
                .map(|rec| r.pending_events.push(rec))
                .map_err(|e| e.to_string()),
        };
        if let Err(e) = written {
            self.problem(format!("run {run_id}: {e}"));
        }
        if ends {
            // A `run_skipped` file is complete with its one event.
            self.runs.remove(&run_id);
        }
    }

    fn apply_effects(&mut self, run_id: Ulid, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Execute { step, attempt } => self.execute(run_id, step, attempt),
                Effect::Kill { step } => {
                    if let Some(kill) = self
                        .runs
                        .get_mut(&run_id)
                        .and_then(|r| r.kills.remove(&step))
                    {
                        let _ = kill.send(());
                    }
                }
                Effect::Notify(Notice::Waiting {
                    step: Some(step),
                    what: Some(ApprovalSubject::Plugin),
                    ..
                }) => {
                    let plugin = self.plugin_of(run_id, &step).unwrap_or_default();
                    self.notice(run_id, EngineNotice::PluginNotTrusted { step, plugin });
                }
                Effect::Notify(n) => self.notice(run_id, EngineNotice::Run(n)),
                Effect::Remind { step } => self.notice(run_id, EngineNotice::Remind { step }),
                Effect::RememberPlan { step, plan } => {
                    let procedure_id = self
                        .runs
                        .get(&run_id)
                        .map(|r| r.setup.header.procedure_id.clone())
                        .unwrap_or_default();
                    let now = self.clock.now();
                    if let Err(e) = self
                        .approvals
                        .remember_plan(&procedure_id, &step, &plan, now)
                    {
                        self.problem(format!(
                            "run {run_id}: the approved plan of `{step}` was not kept: {e}"
                        ));
                    }
                }
            }
        }
    }

    /// Starts a plugin step. Its result arrives through [`Engine::next_finished`].
    fn execute(&mut self, run_id: Ulid, step_id: String, attempt: u32) {
        let done = self.done_tx.clone();
        let finish = {
            let step = step_id.clone();
            move |outcome: Outcome, read_only: Option<bool>| {
                let _ = done.send(Finished {
                    run_id,
                    step,
                    attempt,
                    outcome,
                    read_only,
                });
            }
        };
        let Some(machine) = self.runs.get(&run_id).and_then(|r| r.machine.as_ref()) else {
            return;
        };
        let Some(step) = machine
            .procedure()
            .steps
            .iter()
            .find(|s| s.id == step_id)
            .cloned()
        else {
            return;
        };
        let timeout = machine
            .attempt_timeout(&step.id)
            .unwrap_or(self.ws.config.defaults.plugin_timeout)
            .as_std();
        let caps = step
            .capabilities
            .clone()
            .unwrap_or_else(|| machine.procedure().capabilities.clone());
        let secrets = self.read_secrets(run_id, &step);
        let file = format!("{}.{attempt}.log", step.id);
        let (kill, cancel) = oneshot::channel();
        match self.plugin_work(
            run_id, &step, attempt, &file, &caps, timeout, &secrets, cancel,
        ) {
            Err(outcome) => finish(outcome, None),
            Ok(work) => {
                if let Some(r) = self.runs.get_mut(&run_id) {
                    r.kills.insert(step.id.clone(), kill);
                }
                tokio::spawn(async move {
                    let (outcome, read_only) = work.await;
                    finish(outcome, read_only);
                });
            }
        }
    }

    /// The values of `step`'s secrets (ADR-008), read now. From now on this
    /// run's log and output files show them as `***`.
    fn read_secrets(&mut self, run_id: Ulid, step: &Step) -> StepSecrets {
        let store = self.approvals.secrets();
        let mut secrets = StepSecrets::default();
        for name in &step.secrets {
            match store.get(name) {
                Ok(value) => {
                    secrets.values.insert(name.clone(), value);
                }
                Err(e) => {
                    let reason = match e {
                        SecretError::NotSet(_) => FailReason::MissingValue,
                        _ => FailReason::ToolError,
                    };
                    secrets.unread.insert(name.clone(), (reason, e.to_string()));
                }
            }
        }
        if let Some(r) = self.runs.get_mut(&run_id) {
            r.sink
                .writer
                .masker_mut()
                .extend(secrets.values.values().cloned());
        }
        secrets
    }

    /// What a plugin does for `step`, ready to run: a step of its own, or
    /// an agent's call (then `step` is made from the call's arguments,
    /// [`call::as_step`]). `limits` are the hosts and `write` paths it may
    /// use; its output goes to `file_name` in the run's sidecar folder and,
    /// line by line, to the live view. Sending on `cancel`'s sender, or
    /// dropping it, stops the work. A step that cannot even start gives its
    /// outcome at once.
    #[allow(clippy::too_many_arguments)]
    fn plugin_work(
        &mut self,
        run_id: Ulid,
        step: &Step,
        attempt: u32,
        file_name: &str,
        limits: &Capabilities,
        timeout: std::time::Duration,
        secrets: &StepSecrets,
        mut cancel: oneshot::Receiver<()>,
    ) -> std::result::Result<Work, Outcome> {
        let failed = |reason, message: String| Outcome::Failed { reason, message };
        let file = self.live_output(run_id, &step.id, attempt, file_name);
        let Some(r) = self.runs.get_mut(&run_id) else {
            return Err(failed(FailReason::Cancelled, "the run is not open".into()));
        };
        let Some(machine) = r.machine.as_ref() else {
            return Err(failed(FailReason::Cancelled, "the run is not open".into()));
        };
        let lookup = |r: &Reference| match r {
            Reference::Secret(name) => secrets.values.get(name).cloned(),
            other => machine.lookup(other),
        };
        let prepared = |e: PrepareError| prepare_failure(e, secrets);
        let masker = r.sink.writer.masker().clone();
        let work: Work = match step.executor.plugin_id() {
            Some("shell") => {
                let cmd = shell::prepare(step, &lookup, self.home.as_deref(), self.ws.root())
                    .map_err(prepared)?;
                Box::pin(async move {
                    let outcome = shell::execute(&cmd, &file, timeout, &masker, cancel).await;
                    (outcome, None)
                })
            }
            Some("http") => {
                let req = http::prepare(step, &limits.hosts, &lookup).map_err(prepared)?;
                Box::pin(async move {
                    let outcome = http::execute(&req, &file, timeout, &masker, cancel).await;
                    (outcome, None)
                })
            }
            Some("notify") => {
                let hook = self.ws.config.notify.webhook.as_ref();
                let title = &machine.procedure().title;
                let msg =
                    notify::prepare(step, title, &lookup, hook.is_some()).map_err(prepared)?;
                // The webhook's own secrets, read now and masked from now on.
                let store = self.approvals.secrets();
                let target = match hook.filter(|_| msg.webhook) {
                    None => None,
                    Some(hook) => {
                        let t = webhook::Target::resolve(hook, &store)
                            .map_err(|e| failed(FailReason::ToolError, e))?;
                        r.sink.writer.masker_mut().extend(t.secrets());
                        Some(t)
                    }
                };
                if msg.os {
                    let _ = self.events.send(EngineEvent::Notice {
                        run_id,
                        procedure_id: r.sink.procedure_id.clone(),
                        notice: EngineNotice::Message {
                            step: step.id.clone(),
                            title: msg.title.clone(),
                            message: msg.message.clone(),
                        },
                    });
                }
                let succeeded = Outcome::Succeeded {
                    outputs: Default::default(),
                    output_file: None,
                };
                let Some(target) = target else {
                    return Ok(Box::pin(async move { (succeeded, None) }));
                };
                let masker = r.sink.writer.masker().clone();
                let procedure = r.sink.procedure_id.clone();
                let step_id = step.id.clone();
                Box::pin(async move {
                    let m = webhook::Message {
                        event: "message",
                        title: &msg.title,
                        message: &msg.message,
                        procedure: Some(&procedure),
                        run: Some(run_id),
                        step: Some(&step_id),
                    };
                    let outcome = tokio::select! {
                        sent = webhook::post(&target, &m, timeout) => match sent {
                            Ok(()) => succeeded,
                            Err(e) => failed(FailReason::ToolError, masker.mask_str(&e)),
                        },
                        _ = &mut cancel => failed(
                            FailReason::Cancelled,
                            "the run was cancelled".into(),
                        ),
                    };
                    (outcome, None)
                })
            }
            Some("git") => {
                let call = git::prepare(
                    step,
                    &limits.write,
                    &lookup,
                    self.home.as_deref(),
                    self.ws.root(),
                )
                .map_err(prepared)?;
                Box::pin(async move {
                    let outcome = git::execute(&call, &file, timeout, &masker, cancel).await;
                    (outcome, None)
                })
            }
            Some(id) if BUILTIN_PLUGINS.contains(&id) => {
                return Err(failed(
                    FailReason::ToolError,
                    format!("plugin:{id} is not available in this version of Thymbra yet"),
                ));
            }
            Some(id) => {
                let plugin = manifest::load(&self.ws.plugins_dir(), id).map_err(|e| {
                    failed(
                        FailReason::ToolError,
                        format!("plugin `{id}` cannot be used: {e}"),
                    )
                })?;
                let call = mcp::prepare(step, &plugin, limits, &lookup, self.home.as_deref())
                    .map_err(prepared)?;
                let progress = self.progress_of(run_id, &step.id, &masker);
                Box::pin(async move {
                    let ended =
                        mcp::execute(&call, &file, timeout, &masker, cancel, progress).await;
                    (ended.outcome, ended.read_only)
                })
            }
            None => {
                return Err(failed(
                    FailReason::ToolError,
                    format!("step `{}` has no plugin", step.id),
                ));
            }
        };
        Ok(work)
    }

    /// The output file `file_name` in the run's sidecar folder, whose lines
    /// also go to the live view.
    fn live_output(&self, run_id: Ulid, step: &str, attempt: u32, file_name: &str) -> Output {
        let Some(r) = self.runs.get(&run_id) else {
            return Output::file(file_name);
        };
        let path = r.sink.writer.sidecar_dir().join(file_name);
        let output = self.output.clone();
        let procedure_id = r.sink.procedure_id.clone();
        let step = step.to_string();
        let live: LiveLines = Arc::new(move |line| {
            let _ = output.send(OutputLine {
                run_id,
                procedure_id: procedure_id.clone(),
                step: step.clone(),
                attempt,
                line,
            });
        });
        Output::live(path, live)
    }

    /// Where an external plugin's progress for `step` goes: the live view.
    /// The server has the step's secrets: its messages are masked like its
    /// output (ADR-008).
    fn progress_of(
        &self,
        run_id: Ulid,
        step: &str,
        masker: &Masker,
    ) -> Arc<dyn Fn(mcp::Progress) + Send + Sync> {
        let events = self.events.clone();
        let procedure_id = self
            .runs
            .get(&run_id)
            .map(|r| r.sink.procedure_id.clone())
            .unwrap_or_default();
        let step = step.to_string();
        let mask = masker.clone();
        Arc::new(move |p: mcp::Progress| {
            let _ = events.send(EngineEvent::Progress {
                run_id,
                procedure_id: procedure_id.clone(),
                step: step.clone(),
                ratio: p.ratio,
                message: p.message.map(|m| mask.mask_str(&m)),
            });
        })
    }

    /// Kills the kept servers of `run_id`'s steps that no agent holds any
    /// more (ADR-018): the step ended, its claim expired, or the run ended.
    fn close_sessions(&mut self, run_id: Ulid) {
        let runs = &self.runs;
        let held = |step: &str| {
            runs.get(&run_id)
                .and_then(|r| r.machine.as_ref())
                .is_some_and(|m| m.holds_lease(step))
        };
        self.sessions
            .retain(|(id, step, _), _| *id != run_id || held(step));
    }

    /// Removes a run that has ended, starts its auto-commit and lets its
    /// schedule go on.
    fn check_end(&mut self, run_id: Ulid) {
        self.close_sessions(run_id);
        let status = self
            .runs
            .get(&run_id)
            .and_then(|r| r.machine.as_ref())
            .map(|m| m.state().status());
        if !status.is_some_and(|s| s.is_terminal()) {
            return;
        }
        let r = self.runs.remove(&run_id).expect("checked");
        let procedure_id = r.setup.header.procedure_id.clone();
        if self.ws.config.git.auto_commit == AutoCommit::OnRunEnd {
            let status = status.expect("checked").as_str();
            let message = format!("Thymbra: {procedure_id} {status} (run {run_id})");
            self.auto_commit(run_id, message, r.sink);
        }
        if let Some(s) = self.schedules.get_mut(&procedure_id) {
            let actions = s.run_ended(run_id);
            self.apply_actions(&procedure_id, actions);
        }
    }

    /// Commits the workspace after `run_id` ended, in a task, one commit at a
    /// time; the result arrives through [`Engine::next_committed`]. `sink`
    /// stays open for a warning.
    fn auto_commit(&mut self, run_id: Ulid, message: String, sink: RunSink) {
        let root = self.ws.root().to_path_buf();
        let push = self.ws.config.git.push;
        let timeout = self.ws.config.defaults.plugin_timeout.as_std();
        let masker = sink.writer.masker().clone();
        let turn = self.git_turn.clone();
        let tx = self.git_tx.clone();
        self.committing.insert(run_id, sink);
        tokio::spawn(async move {
            let _turn = turn.lock().await;
            let result = git::auto_commit(&root, &message, push, timeout, &masker).await;
            let _ = tx.send(Committed { run_id, result });
        });
    }

    fn find_open(&self, query: &str) -> Result<Ulid> {
        let q = query.trim().to_ascii_uppercase();
        let mut hits = self
            .runs
            .keys()
            .filter(|id| !q.is_empty() && id.to_string().starts_with(&q));
        match (hits.next(), hits.next()) {
            (Some(id), None) => Ok(*id),
            (Some(_), Some(_)) => Err(FindError::Ambiguous(query.into()).into()),
            (None, _) => {
                // Not open: an ended run, or none at all.
                let run = self.index().read(query)?;
                Err(Error::Ended(run.log.header.run_id))
            }
        }
    }

    fn notice(&mut self, run_id: Ulid, notice: EngineNotice) {
        let procedure_id = self
            .runs
            .get(&run_id)
            .map(|r| r.setup.header.procedure_id.clone())
            .unwrap_or_default();
        let _ = self.events.send(EngineEvent::Notice {
            run_id,
            procedure_id,
            notice,
        });
    }

    fn problem(&mut self, message: String) {
        let _ = self.events.send(EngineEvent::Problem(message.clone()));
        self.problems.push(message);
    }

    // -----------------------------------------------------------------------
    // The run index and old runs

    fn index(&self) -> std::sync::MutexGuard<'_, RunIndex> {
        self.index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn runs_changed(&mut self, note: String) {
        let _ = self.events.send(EngineEvent::RunsChanged { note });
    }

    /// Deletes the runs older than `runs.retention_days`, and plans the next
    /// time to look, a day later.
    fn prune(&mut self, now: Timestamp) {
        self.next_prune = now + PRUNE_EVERY;
        let days = self.ws.config.runs.retention_days;
        let done = retention::prune(&mut self.index(), days, now);
        for p in done.problems {
            self.problem(format!("deleting an old run: {p}"));
        }
        if done.deleted > 0 {
            let s = if done.deleted == 1 { "" } else { "s" };
            self.runs_changed(format!(
                "deleted {} run{s} that ended more than {days} days ago (runs.retention_days)",
                done.deleted
            ));
        }
    }

    /// Empties the run index and reads every run log again
    /// (`thymbra daemon reindex`).
    pub fn reindex(&mut self) -> std::result::Result<Synced, crate::index::IndexError> {
        let (done, unreadable) = {
            let mut index = self.index();
            let done = index.rebuild()?;
            (done, index.unreadable()?)
        };
        // A log that cannot be read is one of the daemon's problems, as when
        // it starts; one it already reported is not added again.
        for u in unreadable {
            let problem = format!("{}: {}", u.path.display(), u.message);
            if !self.problems.contains(&problem) {
                self.problems.push(problem);
            }
        }
        self.runs_changed(format!(
            "the run index was rebuilt: {} runs, {} logs that cannot be read",
            done.runs, done.unreadable
        ));
        Ok(done)
    }
}

/// A new agent lease: 32 random bytes as hex. It is given to the agent only
/// and never written down.
fn new_lease_token() -> String {
    let mut bytes = [0u8; 32];
    // Without the OS's randomness the token is still unique (a new ULID's
    // random part each time), only easier to guess; it guards against a
    // mix-up between agents, not against the user.
    if getrandom::fill(&mut bytes).is_err() {
        bytes[..16].copy_from_slice(&Ulid::generate().random().to_be_bytes()[..16]);
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A new run id whose time part is `now` (ULIDs sort by time).
fn new_run_id(now: Timestamp) -> Ulid {
    Ulid::from_parts(
        now.as_millisecond().max(0) as u64,
        Ulid::generate().random(),
    )
}

fn is_scheduled(t: Trigger) -> bool {
    matches!(t, Trigger::Schedule | Trigger::Late)
}

/// Why a plugin could not be prepared, as a step's failure: a secret that
/// could not be read says why (ADR-008).
fn prepare_failure(e: PrepareError, secrets: &StepSecrets) -> Outcome {
    let (reason, message) = match e {
        PrepareError::Missing(Reference::Secret(name)) => {
            secrets.unread.get(&name).cloned().unwrap_or((
                FailReason::MissingValue,
                format!("secret `{name}` is not in the step's `secrets`"),
            ))
        }
        PrepareError::Missing(r) => (
            FailReason::MissingValue,
            format!("`${{{{ {r} }}}}` has no value in this run"),
        ),
        e => (FailReason::ToolError, e.to_string()),
    };
    Outcome::Failed { reason, message }
}

/// Each procedure file's path, text and problems: they differ after a
/// reload when a file was added, changed or removed, and when a file is
/// valid or not for another reason, such as a plugin's manifest.
fn files(set: &ProcedureSet) -> Vec<(&Path, &str, &[Diagnostic])> {
    set.entries
        .iter()
        .map(|e| {
            let p = &e.parsed;
            (e.path.as_path(), e.src.as_str(), p.diagnostics.as_slice())
        })
        .collect()
}

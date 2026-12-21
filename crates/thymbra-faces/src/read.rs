//! Answers to the read-only requests (`list`, `runs`, `show`, and a step's
//! output for the UI), from the files and the run index: no lock, no writes
//! (ADR-017). The daemon and a CLI without a daemon call the same functions,
//! so both print the same; they differ only in the index they pass
//! ([`daemon_index`], [`local_index`]).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::Serialize;
use thymbra_core::approvals::{ApprovalStore, capabilities_hash};
use thymbra_core::diagnostics::Diagnostic;
use thymbra_core::index::{Cursor, RunIndex, RunQuery};
use thymbra_core::interp::{Reference, Template};
use thymbra_core::plugins::manifest::{self, Manifest};
use thymbra_core::plugins::trust::TrustStatus;
use thymbra_core::procedure::{BUILTIN_PLUGINS, Executor, PlanApproval, Procedure, Step};
use thymbra_core::run::{self, RunStatus, StepState, StepStatus};
use thymbra_core::runlog::store;
use thymbra_core::runlog::{
    ApprovalSubject, Event, EventRecord, OccurrenceSkipReason, sidecar_dir,
};
use thymbra_core::settings::UserSettings;
use thymbra_core::views::{self, FindError, ProcedureView, RunView, Waiting};
use thymbra_core::workspace::{NotifyEvent, PLUGINS_DIR, Workspace, WorkspaceError};

use crate::protocol::{
    ApprovalList, ApprovalState, CallInfo, CapabilitiesInfo, DiagnosticInfo, EventInfo,
    InputOutline, ManifestInfo, MissedInfo, NotificationSettings, PassedCapabilities, PluginInfo,
    PluginList, PluginSecret, PluginUse, PluginWait, ProcedureApproval, ProcedureDetail,
    ProcedureInfo, ProcedureOutline, ReviewInfo, RunInfo, RunPage, RunProcedure, RunSummary,
    SecretList, SecretName, SecretNeed, SecretUse, StepDefinition, StepInfo, StepOutline,
    StoredPlanInfo, WaitingInfo, WebhookInfo,
};

/// The run index as the daemon reads it: the file it keeps up to date. If
/// that cannot be opened, a copy brought up to date here.
pub fn daemon_index(ws: &Workspace) -> RunIndex {
    RunIndex::read_only(&ws.state_dir(), &ws.runs_dir()).unwrap_or_else(|_| local_index(ws))
}

/// The run index for a CLI without a daemon: the file's rows in memory,
/// brought up to date with the logs; nothing is written.
pub fn local_index(ws: &Workspace) -> RunIndex {
    RunIndex::snapshot(&ws.state_dir(), &ws.runs_dir())
}

/// Every procedure file with its state and next scheduled run.
pub fn procedures(
    ws: &Workspace,
    index: &RunIndex,
    approvals: &ApprovalStore,
    now: Timestamp,
) -> Result<Vec<ProcedureInfo>, WorkspaceError> {
    let set = ws.load_procedures()?;
    Ok(views::procedures(&set, index, approvals, now)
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
    index: &RunIndex,
    approvals: &ApprovalStore,
    now: Timestamp,
    id: &str,
) -> Result<ProcedureDetail, ProcedureError> {
    let set = ws.load_procedures()?;
    // One view per entry, in the same order.
    let (entry, view) = set
        .entries
        .iter()
        .zip(views::procedures(&set, index, approvals, now))
        .find(|(_, v)| v.id.as_deref() == Some(id))
        .ok_or_else(|| ProcedureError::NotFound(id.into()))?;
    Ok(ProcedureDetail {
        info: procedure_info(view),
        source: entry.src.clone(),
        outline: entry.parsed.procedure.as_ref().map(outline),
    })
}

/// Runs a list gives when no `limit` is asked for.
pub const DEFAULT_LIMIT: usize = thymbra_core::index::DEFAULT_LIMIT;

/// A `list_runs` request as the index takes it: `status` comma-separated,
/// `limit` 0 for all, none for [`DEFAULT_LIMIT`].
pub fn run_query(
    procedure: Option<String>,
    status: Option<&str>,
    since: Option<Timestamp>,
    before: Option<&str>,
    limit: Option<usize>,
) -> Result<RunQuery, String> {
    let statuses = match status {
        None => Vec::new(),
        Some(list) => list
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| parse_status(s).ok_or_else(|| format!("unknown run status `{s}`")))
            .collect::<Result<_, _>>()?,
    };
    Ok(RunQuery {
        procedure,
        statuses,
        since,
        before: before.map(str::parse::<Cursor>).transpose()?,
        limit: match limit {
            Some(0) => None,
            Some(n) => Some(n),
            None => Some(DEFAULT_LIMIT),
        },
    })
}

/// One page of the runs `q` asks for, newest first.
pub fn runs(index: &RunIndex, q: &RunQuery) -> Result<RunPage, String> {
    let page = index.list(q).map_err(|e| e.to_string())?;
    let procedures = index.procedures().map_err(|e| e.to_string())?;
    Ok(RunPage {
        runs: page.runs.into_iter().map(run_summary).collect(),
        total: page.total,
        next: page.next.map(|c| c.to_string()),
        procedures: procedures
            .into_iter()
            .map(|(id, title)| RunProcedure { id, title })
            .collect(),
    })
}

/// One run by its id or the start of it.
pub fn run(index: &RunIndex, query: &str) -> Result<RunInfo, FindError> {
    let stored = index.read(query)?;
    let detail = views::run_detail(&stored);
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
    index: &RunIndex,
    query: &str,
    step: &str,
    attempt: Option<u32>,
) -> Result<String, OutputError> {
    let info = run(index, query)?;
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
    s.parse().ok()
}

/// The workspace's external plugins (ADR-014): each one's trust, what its
/// manifest says, the procedures that name it and the steps that wait for
/// it, for the UI's plugins page.
pub fn plugins(
    ws: &Workspace,
    index: &RunIndex,
    approvals: &ApprovalStore,
) -> Result<PluginList, WorkspaceError> {
    let trust = approvals.plugin_trust();
    let dir = ws.plugins_dir();
    let have = secret_names(approvals);
    let set = ws.load_procedures()?;
    let waits = plugin_waits(index);
    let plugins = ws
        .installed_plugins()
        .into_iter()
        .filter(|id| !BUILTIN_PLUGINS.contains(&id.as_str()))
        .map(|id| {
            let (trust, problem) = match trust.status(&dir, &id) {
                TrustStatus::Trusted => ("trusted", None),
                TrustStatus::New => ("not_trusted", None),
                TrustStatus::Changed => ("changed", None),
                TrustStatus::Broken(e) => ("broken", Some(e)),
            };
            let manifest = manifest::load(&dir, &id)
                .ok()
                .map(|p| manifest_info(&p.manifest, &have));
            let used_by = set
                .entries
                .iter()
                .filter_map(|e| Some((e, e.parsed.procedure.as_ref()?)))
                .filter_map(|(e, p)| plugin_use(&e.path, p, &id))
                .collect();
            let waiting = waits
                .iter()
                .filter(|(p, _)| *p == id)
                .map(|(_, w)| w.clone())
                .collect();
            PluginInfo {
                path: PathBuf::from(PLUGINS_DIR).join(&id),
                id,
                trust: trust.into(),
                problem,
                manifest,
                used_by,
                waiting,
            }
        })
        .collect();
    Ok(PluginList {
        plugins,
        built_in: BUILTIN_PLUGINS.iter().map(|s| s.to_string()).collect(),
    })
}

/// What `m` asks for; `have` are the names of the user's secrets.
pub fn manifest_info(m: &Manifest, have: &BTreeSet<String>) -> ManifestInfo {
    ManifestInfo {
        version: m.version.clone(),
        command: m.command.clone(),
        secrets: m
            .secrets
            .iter()
            .map(|name| PluginSecret {
                name: name.clone(),
                env: m.secret_env.get(name).cloned(),
                set: have.contains(name),
            })
            .collect(),
        passes: PassedCapabilities {
            read: m.capabilities.read_args.clone(),
            write: m.capabilities.write_args.clone(),
            hosts: m.capabilities.hosts_args.clone(),
        },
    }
}

/// The names of the user's secrets; none when they cannot be read.
pub fn secret_names(approvals: &ApprovalStore) -> BTreeSet<String> {
    approvals
        .secrets()
        .list()
        .map(|l| l.into_iter().map(|s| s.name).collect())
        .unwrap_or_default()
}

/// The user's notification settings from `settings` (`None`: the
/// defaults) and the webhook of `ws` as it was opened, without its URL.
pub fn notifications(ws: &Workspace, settings: Option<&Path>) -> NotificationSettings {
    let (s, problem) = match settings.map(UserSettings::load) {
        None => (UserSettings::default(), None),
        Some(Ok(s)) => (s, None),
        Some(Err(e)) => (UserSettings::default(), Some(e)),
    };
    let names = |events: &[NotifyEvent]| events.iter().map(|e| e.as_str().to_string()).collect();
    NotificationSettings {
        os_notifications: s.os_notifications,
        notify_on: names(&s.notify_on),
        problem,
        webhook: ws.config.notify.webhook.as_ref().map(|h| WebhookInfo {
            url_secret: h.url_secret.clone(),
            secret: h.secret.clone(),
            events: names(&h.events),
        }),
    }
}

/// `ws`'s procedure approvals and stored plans, each with whether it is in
/// use (`thymbra approvals`, ADR-004).
pub fn approvals(ws: &Workspace, approvals: &ApprovalStore) -> Result<ApprovalList, String> {
    let records = approvals.records().map_err(|e| e.to_string())?;
    let set = ws.load_procedures().map_err(|e| e.to_string())?;
    let invalid: BTreeSet<&str> = set
        .invalid()
        .filter_map(|e| e.parsed.declared_id.as_deref())
        .collect();
    let mut list = ApprovalList {
        procedures: Vec::new(),
        plans: Vec::new(),
    };
    for r in records {
        let p = set.get(&r.procedure_id);
        let title = p.map(|p| p.title.clone());
        if r.capabilities.is_some() {
            let state = match p {
                Some(p) if r.capabilities == Some(capabilities_hash(&p.capabilities)) => {
                    ApprovalState::Approved
                }
                Some(_) => ApprovalState::Outdated,
                None if invalid.contains(r.procedure_id.as_str()) => ApprovalState::Invalid,
                None => ApprovalState::Gone,
            };
            list.procedures.push(ProcedureApproval {
                procedure: r.procedure_id.clone(),
                title: title.clone(),
                approved_at: r.approved_at,
                state,
            });
        }
        for plan in r.plans {
            let step = p.and_then(|p| p.steps.iter().find(|s| s.id == plan.step));
            let in_use = p.is_some_and(|p| p.plan_approval == PlanApproval::Once)
                && step.is_some_and(|s| s.executor == Executor::Agent);
            list.plans.push(StoredPlanInfo {
                procedure: r.procedure_id.clone(),
                title: title.clone(),
                step_title: step.map(|s| s.title.clone()),
                step: plan.step,
                approved_at: plan.approved_at,
                plan: serde_json::to_value(&plan.plan).unwrap_or_default(),
                in_use,
            });
        }
    }
    Ok(list)
}

/// The user's secrets with who uses each in `ws`, and the names `ws` uses
/// that have no value (`docs/spec/ui.md`, *Secrets*). Never a value.
pub fn secrets(ws: &Workspace, approvals: &ApprovalStore) -> Result<SecretList, String> {
    let set = approvals.secrets().list().map_err(|e| e.to_string())?;
    let mut uses = secret_uses(ws).map_err(|e| e.to_string())?;
    let secrets = set
        .into_iter()
        .map(|s| SecretName {
            used_by: uses.remove(&s.name).unwrap_or_default(),
            name: s.name,
            place: s.place.as_str().into(),
            set_at: s.set_at,
        })
        .collect();
    // What is left has no value.
    let missing = uses
        .into_iter()
        .map(|(name, used_by)| SecretNeed { name, used_by })
        .collect();
    Ok(SecretList { secrets, missing })
}

/// Who names each secret in `ws`, by name: valid procedures in path order,
/// then plugin manifests in id order, then the webhook.
fn secret_uses(ws: &Workspace) -> Result<BTreeMap<String, Vec<SecretUse>>, WorkspaceError> {
    let mut uses: BTreeMap<String, Vec<SecretUse>> = BTreeMap::new();
    let mut add = |name: &str, u: SecretUse| uses.entry(name.to_string()).or_default().push(u);
    for e in ws.load_procedures()?.entries {
        let Some(p) = e.parsed.procedure.as_ref() else {
            continue;
        };
        // The capabilities name every secret a step may read; a step's
        // `secrets` is checked against them, but list both in case.
        let mut names: BTreeSet<&str> = p.capabilities.secrets.iter().map(String::as_str).collect();
        names.extend(
            p.steps
                .iter()
                .flat_map(|s| s.secrets.iter().map(String::as_str)),
        );
        for name in names {
            let steps = p
                .steps
                .iter()
                .filter(|s| s.secrets.iter().any(|x| x == name))
                .map(|s| s.id.clone())
                .collect();
            add(
                name,
                SecretUse {
                    kind: "procedure".into(),
                    id: p.id.clone(),
                    title: p.title.clone(),
                    path: e.path.clone(),
                    steps,
                },
            );
        }
    }
    let dir = ws.plugins_dir();
    for id in ws.installed_plugins() {
        if BUILTIN_PLUGINS.contains(&id.as_str()) {
            continue;
        }
        let Ok(plugin) = manifest::load(&dir, &id) else {
            continue;
        };
        for name in &plugin.manifest.secrets {
            add(
                name,
                SecretUse {
                    kind: "plugin".into(),
                    id: id.clone(),
                    title: id.clone(),
                    path: PathBuf::from(PLUGINS_DIR).join(&id),
                    steps: Vec::new(),
                },
            );
        }
    }
    if let Some(hook) = &ws.config.notify.webhook {
        let names: BTreeSet<&String> = [&hook.url_secret, &hook.secret]
            .into_iter()
            .flatten()
            .collect();
        for name in names {
            add(
                name,
                SecretUse {
                    kind: "webhook".into(),
                    id: String::new(),
                    title: String::new(),
                    path: PathBuf::from("thymbra.toml"),
                    steps: Vec::new(),
                },
            );
        }
    }
    Ok(uses)
}

/// How procedure `p` names plugin `id`: by its steps, or only in its
/// `capabilities.plugins`. `None`: it does not.
fn plugin_use(path: &Path, p: &Procedure, id: &str) -> Option<PluginUse> {
    let steps: Vec<String> = p
        .steps
        .iter()
        .filter(|s| matches!(&s.executor, Executor::Plugin(x) if x == id))
        .map(|s| s.id.clone())
        .collect();
    (!steps.is_empty() || p.capabilities.plugins.iter().any(|x| x == id)).then(|| PluginUse {
        id: p.id.clone(),
        title: p.title.clone(),
        path: path.to_path_buf(),
        steps,
    })
}

/// The steps of open runs that wait for their plugin's trust, with the
/// plugin's id, as the run's snapshot names it.
fn plugin_waits(index: &RunIndex) -> Vec<(String, PluginWait)> {
    let mut out = Vec::new();
    let open = index.open_runs().unwrap_or_default();
    for run in open.iter().filter_map(|p| store::read(p).ok()) {
        let Ok((procedure, state)) = views::run_state(&run) else {
            continue;
        };
        for w in views::waiting(&procedure, &state) {
            let Some(step) = w.step.filter(|_| w.what == Some(ApprovalSubject::Plugin)) else {
                continue;
            };
            let Some(Executor::Plugin(id)) = procedure
                .steps
                .iter()
                .find(|s| s.id == step)
                .map(|s| &s.executor)
            else {
                continue;
            };
            out.push((
                id.clone(),
                PluginWait {
                    run_id: run.log.header.run_id,
                    procedure_id: procedure.id.clone(),
                    step,
                    title: w.title,
                    since: w.since,
                },
            ));
        }
    }
    out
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

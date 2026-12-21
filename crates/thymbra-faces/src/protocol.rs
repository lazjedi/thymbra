//! The daemon protocol (ADR-017): JSON-RPC 2.0, one message per line.
//!
//! Every connection starts with `hello`. The method names and their `params`
//! are the [`Call`] enum; results are the plain data types below, so a client
//! needs nothing from the core to read them.

use std::path::PathBuf;

use indexmap::IndexMap;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thymbra_core::runlog::{Resolution, Values};
use ulid::Ulid;

/// Changes when a method or a result changes shape. `hello` and `shutdown`
/// never change, so any client can always stop any daemon.
pub const PROTOCOL: u32 = 15;

/// The Thymbra version; client and daemon must have the same one.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A method with its parameters. On the wire:
/// `{"jsonrpc":"2.0","id":1,"method":"start_run","params":{"procedure":"hello"}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Call {
    /// Must come first. The answer is a [`Hello`] even when the versions
    /// differ; the client decides what to do then.
    Hello {
        protocol: u32,
        version: String,
    },
    /// Stops the daemon. Accepted after any `hello`, whatever its version.
    Shutdown,
    /// Answer: [`DaemonStatus`].
    Status,
    /// Answer: `Vec<ProcedureInfo>`.
    ListProcedures,
    /// One procedure by its `id`. Answer: [`ProcedureDetail`].
    GetProcedure {
        id: String,
    },
    /// One page of runs, newest first, from the run index. Answer:
    /// [`RunPage`].
    ListRuns {
        #[serde(default)]
        procedure: Option<String>,
        /// Run statuses such as `waiting`, comma-separated: any of them.
        #[serde(default)]
        status: Option<String>,
        /// Only runs created at or after this.
        #[serde(default)]
        since: Option<Timestamp>,
        /// The `next` of the page before.
        #[serde(default)]
        before: Option<String>,
        /// At most this many; 0: all of them. Without it, 50.
        #[serde(default)]
        limit: Option<usize>,
    },
    /// `run` is a run id or the start of one. Answer: [`RunInfo`].
    GetRun {
        run: String,
    },
    /// Empties the run index and reads every run log again
    /// (`thymbra daemon reindex`). Answer: [`Reindexed`].
    Reindex,
    /// Answer: [`Started`].
    StartRun {
        procedure: String,
        #[serde(default)]
        inputs: IndexMap<String, String>,
    },
    Complete {
        run: String,
        step: String,
        #[serde(default)]
        choice: Option<String>,
    },
    Approve {
        run: String,
        step: String,
    },
    Reject {
        run: String,
        step: String,
    },
    Resolve {
        run: String,
        step: String,
        resolution: Resolution,
    },
    Cancel {
        run: String,
    },
    /// Approves a procedure's `capabilities` (ADR-004).
    ApproveProcedure {
        id: String,
    },
    /// Takes back a procedure's approval and cancels its open runs; with
    /// `plan`, forgets that step's stored plan instead, and no run changes
    /// (`thymbra approvals revoke`). Answer: [`Revoked`].
    RevokeApproval {
        procedure: String,
        #[serde(default)]
        plan: Option<String>,
    },
    /// Trusts an external plugin as its folder is now (ADR-014); steps
    /// waiting for it continue. Answer: [`TrustedPlugin`].
    TrustPlugin {
        id: String,
    },
    /// Reads `procedures/` now instead of within 10 seconds.
    Reload,
    /// The workspace's plugins, with their trust and who uses them.
    /// Answer: [`PluginList`].
    ListPlugins,
    /// The user's secrets by name, and those the workspace names that have
    /// no value. Answer: [`SecretList`].
    ListSecrets,
    /// The user's notification settings and the workspace's webhook.
    /// Answer: [`NotificationSettings`].
    GetNotifications,
    /// Sends a test message: an OS notification, refused while they are
    /// off, or a post to the workspace's webhook. Answer: `null`; a message
    /// that cannot be sent is an error that says why.
    TestNotification {
        channel: TestChannel,
    },

    // Agents (ADR-012), for `thymbra mcp`. None of these is a person's
    // decision; `lease` is what `claim_step` returned.
    /// Steps of open runs that wait for an agent. Answer:
    /// `Vec<AgentStepInfo>`, oldest run first.
    ListAgentSteps,
    /// `agent` is the agent's client name, for the log. Answer: [`ClaimInfo`].
    ClaimStep {
        run: String,
        step: String,
        agent: String,
    },
    /// Answer: [`LeaseInfo`].
    Heartbeat {
        run: String,
        step: String,
        lease: String,
    },
    /// `plan` in the plan format (`docs/spec/interfaces.md`). Answer:
    /// [`PlanInfo`].
    SubmitPlan {
        run: String,
        step: String,
        lease: String,
        plan: Value,
    },
    /// Live only (ADR-010): `progress` from 0 to 1, a short `message`.
    ReportProgress {
        run: String,
        step: String,
        lease: String,
        #[serde(default)]
        progress: Option<f64>,
        #[serde(default)]
        message: Option<String>,
    },
    CompleteStep {
        run: String,
        step: String,
        lease: String,
        #[serde(default)]
        outputs: Values,
    },
    FailStep {
        run: String,
        step: String,
        lease: String,
        message: String,
    },
    /// The tools of a plugin in the step's capabilities, for writing the
    /// plan (ADR-018): a built-in plugin's from Thymbra, an external
    /// plugin's from its server, which stays open for the step. Answer:
    /// [`PluginTools`].
    ListPluginTools {
        run: String,
        step: String,
        lease: String,
        plugin: String,
    },
    /// A plugin's tool, for the agent's step (ADR-018): `args` are those of
    /// a step of a built-in plugin (`docs/spec/interfaces.md`), or the
    /// tool's own arguments. Answer: [`ToolResult`]; a refused call is an
    /// error.
    CallTool {
        run: String,
        step: String,
        lease: String,
        plugin: String,
        tool: String,
        #[serde(default)]
        args: serde_json::Map<String, Value>,
    },
}

impl Call {
    /// Whether the call only reads files, so the daemon answers it without
    /// the engine.
    pub fn is_read_only(&self) -> bool {
        matches!(
            self,
            Call::ListProcedures
                | Call::GetProcedure { .. }
                | Call::ListRuns { .. }
                | Call::GetRun { .. }
                | Call::ListPlugins
                | Call::ListSecrets
                | Call::GetNotifications
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(flatten)]
    pub call: Call,
}

impl Request {
    pub fn new(id: u64, call: Call) -> Request {
        Request {
            jsonrpc: "2.0".into(),
            id,
            call,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    /// `None` if the request could not be read far enough to find its id.
    pub id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    pub fn ok(id: u64, result: Value) -> Response {
        Response {
            jsonrpc: "2.0".into(),
            id: Some(id),
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Option<u64>, code: i64, message: impl Into<String>) -> Response {
        Response {
            jsonrpc: "2.0".into(),
            id,
            result: None,
            error: Some(RpcError {
                code,
                message: message.into(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

/// JSON-RPC error codes. Below -32000 is ours.
pub mod code {
    /// The line is not JSON.
    pub const PARSE_ERROR: i64 = -32700;
    /// The method is unknown or its params do not fit.
    pub const INVALID_REQUEST: i64 = -32600;
    /// The request failed: no such run, a step that does not wait, … The
    /// message says why.
    pub const FAILED: i64 = -32000;
    /// `hello` was not sent first, or gave another version.
    pub const HANDSHAKE: i64 = -32001;
}

/// The answer to `hello`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub version: String,
    pub pid: u32,
}

/// The answer to `status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub pid: u32,
    pub version: String,
    pub workspace: PathBuf,
    pub started: Timestamp,
    /// Where local HTTP listens, e.g. `127.0.0.1:49152`; `None`: it does not.
    #[serde(default)]
    pub http: Option<String>,
    /// Runs that have not ended.
    pub open_runs: usize,
    /// The workspace's `runs.retention_days` (0: runs are kept for ever).
    pub retention_days: u32,
    /// Problems no request was waiting for, e.g. a log that could not be written.
    pub problems: Vec<String>,
}

/// Where `test_notification` sends its message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestChannel {
    Os,
    Webhook,
}

/// The answer to `get_notifications` (`GET /notifications`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationSettings {
    /// From the user's `settings.toml`, for every workspace.
    pub os_notifications: bool,
    /// The run changes that give one: `waiting`, `failed`, `succeeded`,
    /// `cancelled`.
    pub notify_on: Vec<String>,
    /// Why `settings.toml` cannot be read; the defaults apply meanwhile.
    pub problem: Option<String>,
    /// The workspace's `[notify.webhook]` as the daemon uses it, read from
    /// `thymbra.toml` when it started.
    pub webhook: Option<WebhookInfo>,
}

/// A webhook without its URL, which may be a secret itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookInfo {
    /// The secret that holds the URL; `None`: the URL is in `thymbra.toml`.
    pub url_secret: Option<String>,
    /// The secret sent as a bearer token.
    pub secret: Option<String>,
    pub events: Vec<String>,
}

/// The answer to `list_secrets` (`GET /secrets`). Never a value (ADR-008).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretList {
    /// The user's secrets, in name order. They belong to the user, so some
    /// may be used only in other workspaces.
    pub secrets: Vec<SecretName>,
    /// Names this workspace uses that have no value, in name order: a step
    /// that reads one fails with `missing_value`.
    pub missing: Vec<SecretNeed>,
}

/// A secret the user has set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretName {
    pub name: String,
    /// `keychain` or `file`.
    pub place: String,
    pub set_at: Timestamp,
    /// Who names it in this workspace.
    pub used_by: Vec<SecretUse>,
}

/// A secret this workspace names that has no value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretNeed {
    pub name: String,
    pub used_by: Vec<SecretUse>,
}

/// What names a secret: a valid procedure, a plugin's manifest or the
/// webhook in `thymbra.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretUse {
    /// `procedure`, `plugin` or `webhook`.
    pub kind: String,
    /// The procedure's or the plugin's id; empty for the webhook.
    pub id: String,
    /// The procedure's title; the plugin's id; empty for the webhook.
    pub title: String,
    /// The procedure file, `plugins/<id>` or `thymbra.toml`.
    pub path: PathBuf,
    /// A procedure's steps whose `secrets` name it. Empty: only its
    /// `capabilities.secrets` does, for an agent's calls.
    pub steps: Vec<String>,
}

/// `thymbra approvals --json`: this workspace's procedure approvals and
/// stored plans, read from the user config folder (not a daemon method).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalList {
    /// By procedure id.
    pub procedures: Vec<ProcedureApproval>,
    /// By procedure id, then step id.
    pub plans: Vec<StoredPlanInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcedureApproval {
    pub procedure: String,
    /// The procedure's title, if a file declares its id.
    pub title: Option<String>,
    pub approved_at: Option<Timestamp>,
    pub state: ApprovalState,
}

/// Whether an approval is in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalState {
    /// The procedure's `capabilities` are those that were approved: its runs
    /// start without asking.
    Approved,
    /// Its `capabilities` changed since: it needs a new approval anyway.
    Outdated,
    /// Its file has errors now; it is in use again once the file is fixed,
    /// if the block is the same.
    Invalid,
    /// No procedure file has its id.
    Gone,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredPlanInfo {
    pub procedure: String,
    pub title: Option<String>,
    pub step: String,
    pub step_title: Option<String>,
    pub approved_at: Timestamp,
    /// In the plan format (`docs/spec/interfaces.md`).
    pub plan: Value,
    /// The step is an agent step of a valid procedure with
    /// `plan_approval: once`: its next plan passes without asking when this
    /// one covers it.
    pub in_use: bool,
}

/// The answer to `revoke_approval`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revoked {
    /// The open runs that were cancelled; empty for a plan.
    pub cancelled: Vec<Ulid>,
}

/// The answer to `trust_plugin`: what was trusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPlugin {
    pub version: String,
    /// `sha256:<hex>` of the plugin folder.
    pub hash: String,
}

/// The answer to `list_plugins` (`GET /plugins`): the workspace's external
/// plugins and the built-in ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginList {
    /// In id order.
    pub plugins: Vec<PluginInfo>,
    /// `shell`, `http`, `notify`, `git`.
    pub built_in: Vec<String>,
}

/// An external plugin in `plugins/<id>/` (ADR-014).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInfo {
    /// The folder's name, which is the manifest's `id`.
    pub id: String,
    /// `plugins/<id>`, relative to the workspace.
    pub path: PathBuf,
    /// `trusted`, `not_trusted`, `changed` (trusted once, but another
    /// version or other files now) or `broken`.
    pub trust: String,
    /// Why a `broken` plugin cannot be used.
    #[serde(default)]
    pub problem: Option<String>,
    /// What its manifest says; `None` when the manifest cannot be read.
    #[serde(default)]
    pub manifest: Option<ManifestInfo>,
    /// The valid procedures that name it, in path order.
    pub used_by: Vec<PluginUse>,
    /// Steps of open runs that wait because it is not trusted.
    pub waiting: Vec<PluginWait>,
}

/// A plugin manifest, as a person deciding to trust it needs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestInfo {
    pub version: String,
    /// The program and its arguments, started in the plugin folder.
    pub command: Vec<String>,
    pub secrets: Vec<PluginSecret>,
    /// The launch arguments each capability is passed on as. An empty list:
    /// that capability is not passed on, so the server is not held to it.
    pub passes: PassedCapabilities,
}

/// A secret a plugin's manifest asks for. Never its value (ADR-008).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSecret {
    pub name: String,
    /// The environment variable the server gets it in (`secret_env`).
    #[serde(default)]
    pub env: Option<String>,
    /// The user has a value for it (`thymbra secret set`).
    pub set: bool,
}

/// A manifest's `[capabilities]`: `read_args`, `write_args`, `hosts_args`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassedCapabilities {
    pub read: Vec<String>,
    pub write: Vec<String>,
    pub hosts: Vec<String>,
}

/// A procedure that names a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginUse {
    pub id: String,
    pub title: String,
    /// The procedure file, relative to the workspace.
    pub path: PathBuf,
    /// Its steps with `executor: plugin:<id>`. Empty: only its
    /// `capabilities.plugins` names the plugin, for an agent's calls.
    pub steps: Vec<String>,
}

/// A step that waits for a plugin's trust (`what: plugin`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginWait {
    pub run_id: Ulid,
    pub procedure_id: String,
    pub step: String,
    pub title: String,
    #[serde(default)]
    pub since: Option<Timestamp>,
}

/// A step that waits for an agent (`list_agent_steps`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStepInfo {
    pub run_id: Ulid,
    pub procedure_id: String,
    pub step: String,
    pub title: String,
}

/// The answer to `claim_step` (ADR-012).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimInfo {
    /// Send it with each later call for the step. It is never written down.
    pub lease: String,
    /// The claim ends here without a heartbeat.
    pub lease_until: Timestamp,
    /// How often to send one.
    pub heartbeat_seconds: u64,
    /// The step's task: its description, `${{ … }}` filled in.
    pub task: String,
    /// The plan must stay inside them.
    pub capabilities: CapabilitiesInfo,
    /// `per_run` or `once` (ADR-004).
    pub plan_approval: String,
}

/// A step's capabilities, as an agent sees them. `secrets` are names only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilitiesInfo {
    pub read: Vec<String>,
    pub write: Vec<String>,
    pub hosts: Vec<String>,
    pub plugins: Vec<String>,
    pub secrets: Vec<String>,
}

/// The answer to `heartbeat`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseInfo {
    pub lease_until: Timestamp,
}

/// The answer to `submit_plan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanInfo {
    /// `true`: the step runs now (a stored `plan_approval: once` plan
    /// covered it). `false`: it waits for a person.
    pub approved: bool,
}

/// The answer to `list_plugin_tools`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginTools {
    pub tools: Vec<PluginTool>,
}

/// A plugin's tool, as its server lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginTool {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// A JSON Schema of its arguments.
    pub input_schema: Value,
    /// The server's `readOnlyHint`, if it gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
}

/// The answer to `call_tool`: the call ran.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    /// `ok`: the plugin did its work. `error`: it did not; `message` says
    /// why.
    pub status: String,
    /// The plugin's outputs, secrets masked.
    pub outputs: Values,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The call's output file, relative to the run's sidecar folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_file: Option<String>,
}

/// The answer to `start_run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub run_id: Ulid,
    /// The procedure's `capabilities` are not approved yet: the run waits
    /// for `approve-procedure` (ADR-004).
    pub awaiting_procedure_approval: bool,
}

/// A procedure file as `list` shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcedureInfo {
    /// `None` if even the id could not be read.
    pub id: Option<String>,
    pub title: Option<String>,
    /// Relative to the workspace root.
    pub path: PathBuf,
    /// `ok`, `invalid` (schedule paused) or `needs_approval`.
    pub state: String,
    pub schedule: Option<String>,
    /// The schedule's time zone, e.g. `Europe/Istanbul`.
    #[serde(default)]
    pub tz: Option<String>,
    pub next_run: Option<Timestamp>,
    /// The file's errors and warnings, in the order the validator found them.
    pub diagnostics: Vec<DiagnosticInfo>,
}

/// An error or warning in a procedure file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticInfo {
    /// `error` or `warning`.
    pub severity: String,
    /// 1-based, when the problem has a place in the file.
    #[serde(default)]
    pub line: Option<u64>,
    /// The field it is about, e.g. `steps.backup.timeout`.
    #[serde(default)]
    pub field: Option<String>,
    pub message: String,
    /// How to fix it, when the validator knows.
    #[serde(default)]
    pub hint: Option<String>,
}

/// A procedure as `list_procedures` gives it, and its file as written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcedureDetail {
    #[serde(flatten)]
    pub info: ProcedureInfo,
    pub source: String,
    /// What the file says; `None` when it is not valid.
    #[serde(default)]
    pub outline: Option<ProcedureOutline>,
}

/// What a valid procedure file says, for the UI's procedure view and its
/// approval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcedureOutline {
    /// `skip`, `once` or `all` (ADR-001).
    pub missed: String,
    /// `skip`, `queue` or `allow` (ADR-001).
    pub overlap: String,
    /// `per_run` or `once` (ADR-004).
    pub plan_approval: String,
    /// The run inputs, in file order: what "Run now" asks for.
    #[serde(default)]
    pub inputs: Vec<InputOutline>,
    /// The procedure's ceiling: approving the procedure approves these.
    pub capabilities: CapabilitiesInfo,
    pub steps: Vec<StepOutline>,
}

/// A run input of a procedure file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputOutline {
    pub name: String,
    /// `string`, `number` or `bool`.
    #[serde(rename = "type")]
    pub ty: String,
    /// `None`: a manual run must give it.
    #[serde(default)]
    pub default: Option<serde_json::Value>,
}

/// A step of a procedure file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepOutline {
    pub id: String,
    pub title: String,
    /// `human`, `agent` or `plugin:<id>`.
    pub executor: String,
    #[serde(flatten)]
    pub definition: StepDefinition,
}

/// What a step's block says, as written: `${{ … }}` is not filled in, so a
/// secret shows as its name, never its value (ADR-008).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StepDefinition {
    /// The Markdown around the block: a person's instructions, an agent's
    /// task.
    pub description: String,
    /// `none`, `before` or `after` (ADR-003).
    pub approval: String,
    /// The `when:` condition (ADR-011).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// `stop` or `continue`.
    pub on_failure: String,
    /// A human step's answers; none: the step is marked done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choice: Option<Vec<String>>,
    /// The secrets the step may read, by name.
    pub secrets: Vec<String>,
    /// A `plugin:shell` step's command; `shell: true` runs it in a shell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    pub shell: bool,
    /// An external plugin step's tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub with: IndexMap<String, Value>,
    pub env: IndexMap<String, String>,
}

/// A run as `runs` lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSummary {
    pub run_id: Ulid,
    pub procedure_id: String,
    /// `schedule`, `manual`, …
    pub trigger: String,
    pub scheduled_for: Timestamp,
    pub created: Option<Timestamp>,
    /// `None` if the log or its procedure snapshot cannot be read.
    pub status: Option<String>,
    pub path: PathBuf,
    /// The procedure's title in the run's snapshot; `None` as for `status`.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub started_at: Option<Timestamp>,
    #[serde(default)]
    pub ended_at: Option<Timestamp>,
    /// What waits for a person, in run order (the UI's *Needs you*).
    #[serde(default)]
    pub waiting: Vec<WaitingInfo>,
}

/// The answer to `list_runs` (`GET /runs`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunPage {
    /// Newest first.
    pub runs: Vec<RunSummary>,
    /// Runs the query matches on every page together.
    pub total: usize,
    /// Give it as `before` for the next page; `None`: this is the last one.
    pub next: Option<String>,
    /// Every procedure that has runs, also one whose file is gone, with the
    /// title in its newest run (`None` if that cannot be read); by id. The
    /// Runs page's filter offers them.
    pub procedures: Vec<RunProcedure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunProcedure {
    pub id: String,
    pub title: Option<String>,
}

/// The answer to `reindex`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reindexed {
    /// Runs in the index now.
    pub runs: usize,
    /// Logs that cannot be read.
    pub unreadable: usize,
}

/// Something in a run that waits for a person: a step that waits for input,
/// an approval or a decision after an interruption, or the run itself while
/// its procedure waits for approval. A step that waits for an agent is not
/// one: no person can do that work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingInfo {
    /// `None`: the run waits for its procedure's approval.
    pub step: Option<String>,
    /// The step's title, or the procedure's.
    pub title: String,
    /// `needs_input`, `needs_approval` or `interrupted`.
    pub reason: String,
    /// What a `needs_approval` wait is for: `procedure`, `plan`,
    /// `plan_extension`, `before`, `after` or `plugin`.
    pub what: Option<String>,
    /// `None` for a procedure approval.
    pub since: Option<Timestamp>,
}

/// Everything `show` prints about a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunInfo {
    #[serde(flatten)]
    pub summary: RunSummary,
    /// Empty if `state_error` is set.
    pub steps: Vec<StepInfo>,
    pub warnings: Vec<String>,
    /// The `reason` of the run's last event, if it gave one.
    pub end_reason: Option<String>,
    /// Why the state could not be computed; the events are shown anyway.
    pub state_error: Option<String>,
    /// Occurrences skipped while this run was open (`overlap: skip`).
    #[serde(default)]
    pub skipped_occurrences: u64,
    /// Occurrences missed while the daemon did not run: those a
    /// `run_skipped` record notes (`missed: skip`), or those before a late
    /// run (`missed: once`).
    #[serde(default)]
    pub missed: Option<MissedInfo>,
    pub events: Vec<EventInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepInfo {
    pub id: String,
    pub title: String,
    /// `human`, `agent` or `plugin:<id>`.
    pub executor: String,
    /// E.g. `succeeded`, `waiting (interrupted)`, `failed (tool_error)`.
    pub status: String,
    /// The status's name: `pending`, `running`, `waiting`, `claimed`,
    /// `retry_scheduled`, `succeeded`, `failed` or `skipped`.
    #[serde(default)]
    pub state: String,
    /// Why it waits, failed or was skipped, e.g. `needs_approval`,
    /// `tool_error`, `condition`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What a `needs_approval` wait is for, as in [`WaitingInfo::what`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub what: Option<String>,
    /// When the status last changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
    /// When its latest attempt started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<Timestamp>,
    /// When a scheduled retry starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<Timestamp>,
    /// The latest attempt (0: none yet).
    pub attempt: u32,
    pub outputs: Values,
    /// The latest failure message.
    pub message: Option<String>,
    /// The output file, relative to the run's sidecar folder.
    pub output_file: Option<String>,
    /// The agent that holds the step (ADR-012).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The plan its agent submitted, and whether it was approved (ADR-004).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Value>,
    #[serde(default)]
    pub plan_approved: bool,
    /// The calls and paths its agent asks to add to the approved plan,
    /// while the step waits for a person (`what: plan_extension`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<Value>,
    /// The result an `approval: after` gate waits on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewInfo>,
    /// Its agent's `call_tool` calls, in order (ADR-018).
    #[serde(default)]
    pub calls: Vec<CallInfo>,
    /// The step's block in the run's procedure snapshot.
    #[serde(default)]
    pub definition: StepDefinition,
    /// `definition` with the values known so far in its `${{ … }}`, for a
    /// person to read: inputs, outputs of steps that succeeded, the run's id
    /// and time. Secrets and values not known yet stay as written.
    #[serde(default)]
    pub filled: StepDefinition,
}

/// Missed occurrences (ADR-001).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissedInfo {
    pub count: u64,
    pub first: Timestamp,
    pub last: Timestamp,
}

/// A result that waits for review (`approval: after`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewInfo {
    pub outputs: Values,
    /// Relative to the run's sidecar folder.
    pub output_file: Option<String>,
}

/// A `call_tool` call, from its `tool_called` event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallInfo {
    pub at: Timestamp,
    pub plugin: String,
    pub tool: String,
    /// As the agent sent them, secrets masked.
    pub args: Value,
    /// `ok`, `error` or `denied`.
    pub status: String,
    pub duration_ms: u64,
    /// Why it failed or was denied.
    pub message: Option<String>,
    /// Relative to the run's sidecar folder.
    pub output_file: Option<String>,
}

/// An event of the log, as written there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventInfo {
    pub seq: u64,
    pub at: Timestamp,
    /// The event's fields, with its `type`.
    pub event: Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requests_look_like_json_rpc() {
        let r = Request::new(
            7,
            Call::Complete {
                run: "01J".into(),
                step: "confirm".into(),
                choice: Some("OK".into()),
            },
        );
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(
            v,
            json!({"jsonrpc": "2.0", "id": 7, "method": "complete",
                   "params": {"run": "01J", "step": "confirm", "choice": "OK"}})
        );
        assert_eq!(serde_json::from_value::<Request>(v).unwrap(), r);
    }

    #[test]
    fn methods_without_params() {
        let r = Request::new(1, Call::Shutdown);
        let s = serde_json::to_string(&r).unwrap();
        assert_eq!(s, r#"{"jsonrpc":"2.0","id":1,"method":"shutdown"}"#);
        assert_eq!(serde_json::from_str::<Request>(&s).unwrap(), r);
        // Optional params may be left out.
        let r: Request =
            serde_json::from_str(r#"{"jsonrpc":"2.0","id":2,"method":"list_runs","params":{}}"#)
                .unwrap();
        assert_eq!(
            r.call,
            Call::ListRuns {
                procedure: None,
                status: None,
                since: None,
                before: None,
                limit: None,
            }
        );
    }

    #[test]
    fn unknown_methods_are_errors() {
        let r = serde_json::from_str::<Request>(r#"{"jsonrpc":"2.0","id":1,"method":"nope"}"#);
        assert!(r.is_err());
    }

    #[test]
    fn errors_leave_out_the_result() {
        let s = serde_json::to_string(&Response::err(Some(3), code::FAILED, "no run `x`")).unwrap();
        assert_eq!(
            s,
            r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"no run `x`"}}"#
        );
    }
}

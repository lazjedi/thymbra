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
pub const PROTOCOL: u32 = 6;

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
    /// Answer: `Vec<RunSummary>`, oldest first.
    ListRuns {
        #[serde(default)]
        procedure: Option<String>,
        /// A run status such as `waiting`.
        #[serde(default)]
        status: Option<String>,
    },
    /// `run` is a run id or the start of one. Answer: [`RunInfo`].
    GetRun {
        run: String,
    },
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
    /// Trusts an external plugin as its folder is now (ADR-014); steps
    /// waiting for it continue. Answer: [`TrustedPlugin`].
    TrustPlugin {
        id: String,
    },
    /// Reads `procedures/` now instead of within 10 seconds.
    Reload,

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
    /// Problems no request was waiting for, e.g. a log that could not be written.
    pub problems: Vec<String>,
}

/// A secret as local HTTP lists it (`GET /secrets`): never its value
/// (ADR-008).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretName {
    pub name: String,
    /// `keychain` or `file`.
    pub place: String,
    pub set_at: Timestamp,
}

/// The answer to `trust_plugin`: what was trusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPlugin {
    pub version: String,
    /// `sha256:<hex>` of the plugin folder.
    pub hash: String,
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
    pub next_run: Option<Timestamp>,
    /// Errors and warnings, one line each (`file:line: error: field: …`).
    pub diagnostics: Vec<String>,
}

/// A procedure as `list_procedures` gives it, and its file as written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcedureDetail {
    #[serde(flatten)]
    pub info: ProcedureInfo,
    pub source: String,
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
                status: None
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

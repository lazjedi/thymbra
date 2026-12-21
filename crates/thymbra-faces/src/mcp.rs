//! `thymbra mcp`: the MCP face for agents (ADR-012, ADR-018;
//! `docs/spec/interfaces.md`, *MCP*).
//!
//! An MCP server on the standard streams of `thymbra mcp` that holds no
//! state of its own. Each tool is the daemon method with the same name, and
//! its arguments are that method's `params`: the server only checks the
//! argument names, adds the agent's name to `claim_step` and forwards the
//! call over IPC. The daemon checks everything else, as it does for the CLI.
//!
//! The tool list is all an agent can reach. A person's decisions (`approve`,
//! `reject`, `resolve`, `complete` for human steps, `cancel`, ...) have no
//! tool. `call_tool` is the only way to a Thymbra plugin (ADR-018): the
//! daemon checks each call against the lease, the plan and the
//! capabilities.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Mutex;

use crate::client::{CallError, Client};
use crate::protocol::{Call, VERSION};

/// Opens a connection to the daemon, after `hello`. `thymbra mcp` starts
/// the daemon if none runs; tests connect to their own.
pub type Connect =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Client, String>> + Send>> + Send + Sync>;

/// The agent's name in the log when its client gives none.
const NO_NAME: &str = "agent";

/// What an agent reads first: how an agent step goes.
const INSTRUCTIONS: &str = "\
Thymbra runs procedures written in Markdown. A step with `executor: agent` \
waits for an agent such as you. To do one:
1. `list_agent_steps`, then `claim_step` with its `run` and `step`. Keep the \
`lease` it gives: every later call on that step needs it. Send `heartbeat` \
every `heartbeat_seconds` until you finish, also while you wait; without it \
the claim ends.
2. Do nothing yet. Read the `task` and the `capabilities`; \
`list_plugin_tools` gives the tools of each plugin there and their \
arguments. Then send `submit_plan` with every Thymbra call you intend to \
make and the paths you will read and write.
3. Unless the answer says `approved`, a person decides about the plan: call \
`get_run` now and then until the step is `running`. A rejected plan shows the \
step as claimed by you again: you may send another plan.
4. Do the task, with `report_progress` now and then, and finish with \
`complete_step` (its `outputs`) or `fail_step` (why).
Make the plan's Thymbra calls with `call_tool`: `plugin`, `tool` and `args` \
as `list_plugin_tools` describes them. Write a secret as \
`${{ secrets.<name> }}`, only where a built-in plugin takes one (shell `env`, \
git `token`, anywhere in http); you never see its value. Other plugins get \
their secrets from Thymbra. One call at a time; while it runs, your lease holds. A \
call outside the capabilities is refused. A call the plan does not have \
makes the step wait for a person to approve it as a plan extension: call \
`get_run` until the step is `running` again, then call again if it was \
approved (the step's `plan` has it then).
Thymbra controls only the calls made through it. Your own tools are outside \
its control: keep to the plan with them too. A person's decisions (approving \
a plan, finishing a human step, cancelling a run) are not available here.";

/// The MCP server of one `thymbra mcp`: one agent client.
pub struct Server {
    connect: Connect,
    /// The connection to the daemon: opened on first use, and again on the
    /// call after it broke.
    daemon: Mutex<Option<Client>>,
    tools: Vec<Tool>,
}

impl fmt::Debug for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server")
            .field("tools", &self.tools.len())
            .finish_non_exhaustive()
    }
}

impl Server {
    pub fn new(connect: Connect) -> Server {
        Server {
            connect,
            daemon: Mutex::new(None),
            tools: tools(),
        }
    }

    /// Like [`Server::new`], with a connection already open.
    pub fn with_client(connect: Connect, client: Client) -> Server {
        Server {
            daemon: Mutex::new(Some(client)),
            ..Server::new(connect)
        }
    }

    /// Serves one MCP client on `read` and `write` until it closes them.
    pub async fn serve<R, W>(self, read: R, write: W) -> Result<(), String>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let running = ServiceExt::serve(self, (read, write))
            .await
            .map_err(|e| format!("the MCP handshake failed: {e}"))?;
        running.waiting().await.map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Sends `call` to the daemon. A broken connection is dropped, and the
    /// next call opens a new one; the failed call is not sent again, since
    /// the daemon may have done it already.
    async fn forward(&self, call: Call) -> Result<Value, String> {
        let mut daemon = self.daemon.lock().await;
        let client = match daemon.as_mut() {
            Some(c) => c,
            None => daemon.insert((self.connect)().await?),
        };
        match client.call::<Value>(call).await {
            Ok(v) => Ok(v),
            Err(CallError::Rpc(e)) => Err(e.message),
            Err(e) => {
                *daemon = None;
                Err(format!("{e}; the next call connects again"))
            }
        }
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("thymbra", VERSION))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.clone()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let Some(tool) = self.tools.iter().find(|t| t.name == request.name) else {
            let message = format!("no tool `{}`", request.name);
            return Err(ErrorData::invalid_params(message, None));
        };
        let agent = context
            .client_info()
            .map(|i| i.name)
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| NO_NAME.into());
        let args = request.arguments.unwrap_or_default();
        let result = match to_call(tool, args, &agent) {
            Ok(call) => self.forward(call).await,
            Err(e) => Err(e),
        };
        Ok(match result {
            Ok(answer) => to_result(&tool.name, answer),
            // An error the agent should read and act on: a tool error, not
            // a protocol error, which clients do not show.
            Err(message) => CallToolResult::error(vec![ContentBlock::text(message)]),
        }
        .into())
    }
}

/// The daemon call for `tool` with `args`. Only the argument names in the
/// tool's schema are allowed; the daemon reads the values as it reads the
/// CLI's.
fn to_call(tool: &Tool, mut args: JsonObject, agent: &str) -> Result<Call, String> {
    let names = tool
        .input_schema
        .get("properties")
        .and_then(Value::as_object);
    let known = |k: &String| names.is_some_and(|n| n.contains_key(k));
    if let Some(bad) = args.keys().find(|k| !known(k)) {
        return Err(format!("`{}` has no argument `{bad}`", tool.name));
    }
    if tool.name == "claim_step" {
        args.insert("agent".into(), agent.into());
    }
    let mut call = json!({ "method": tool.name });
    // A method without parameters has no `params` at all.
    if names.is_some_and(|n| !n.is_empty()) {
        call["params"] = Value::Object(args);
    }
    serde_json::from_value(call).map_err(|e| e.to_string())
}

/// The tool result for the daemon's `answer`. A plugin call that ran but
/// did not do its work (`status: error`) is a tool error too, with its
/// result.
fn to_result(tool: &str, answer: Value) -> CallToolResult {
    let value = shape(tool, answer);
    if tool == "call_tool" && value["status"] == "error" {
        CallToolResult::structured_error(value)
    } else {
        CallToolResult::structured(value)
    }
}

/// A tool's result must be a JSON object: a list gets a name, a call that
/// answers nothing gives `{"ok": true}`.
fn shape(tool: &str, answer: Value) -> Value {
    match answer {
        Value::Null => json!({ "ok": true }),
        Value::Array(items) => {
            let name = match tool {
                "list_procedures" => "procedures",
                _ => "steps",
            };
            json!({ name: items })
        }
        other => other,
    }
}

/// An object schema with these properties, nothing else allowed.
fn object(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn text(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

/// `run`, `step` and `lease`, which every call on a claimed step has, and
/// `more`.
fn on_lease(more: Value, required: &[&str]) -> Value {
    let mut properties = json!({
        "run": text("The run id"),
        "step": text("The step id"),
        "lease": text("The lease `claim_step` gave"),
    });
    if let (Some(p), Value::Object(more)) = (properties.as_object_mut(), more) {
        p.extend(more);
    }
    let all: Vec<&str> = ["run", "step", "lease"]
        .into_iter()
        .chain(required.iter().copied())
        .collect();
    object(properties, &all)
}

/// The plan format (`docs/spec/interfaces.md`, *Plan format*).
fn plan_schema() -> Value {
    let list = |description: &str| json!({ "type": "array", "items": { "type": "string" }, "description": description });
    let call = object(
        json!({
            "plugin": text("A plugin in the capabilities' `plugins`, e.g. `http`"),
            "tool": text("Its tool: shell `run`, http `request`, notify `send`, git `commit` or `push`"),
            "command": text("shell only: the one program it runs, without arguments"),
            "hosts": list("http only: the hosts it reaches, each in the capabilities' `hosts`"),
        }),
        &["plugin", "tool"],
    );
    let paths = object(
        json!({
            "read": list("Paths it reads, inside the capabilities' `read`"),
            "write": list("Paths it writes, inside the capabilities' `write`"),
        }),
        &[],
    );
    let mut plan = object(
        json!({
            "summary": text("What you will do, for the person who approves it"),
            "calls": { "type": "array", "items": call, "description": "Every Thymbra call you intend to make" },
            "paths": paths,
        }),
        &["summary"],
    );
    plan["description"] = "Your plan: it must fit the step's capabilities".into();
    plan
}

/// One tool: `name` is also the daemon method's name.
fn tool(name: &'static str, description: &'static str, read_only: bool, schema: Value) -> Tool {
    let Value::Object(schema) = schema else {
        unreachable!("a tool's schema is an object")
    };
    Tool::new(name, description, Arc::new(schema))
        .with_annotations(ToolAnnotations::new().read_only(read_only))
}

/// Every tool, in the order an agent meets them.
fn tools() -> Vec<Tool> {
    let none = || object(json!({}), &[]);
    vec![
        tool(
            "list_procedures",
            "The workspace's procedures: their state (ok, invalid, approval needed), errors and next run",
            true,
            none(),
        ),
        tool(
            "get_procedure",
            "One procedure by its id, with its file as written and, if valid, its steps",
            true,
            object(json!({ "id": text("The procedure id") }), &["id"]),
        ),
        tool(
            "list_runs",
            "Runs, newest first, 50 at a time: `total` says how many match, and `next`, given as `before`, gives the next page",
            true,
            object(
                json!({
                    "procedure": text("A procedure id"),
                    "status": text("One or more of pending, running, waiting, succeeded, failed, cancelled, skipped, comma-separated"),
                    "since": text("Only runs created at or after this time (RFC 3339)"),
                    "before": text("The `next` of the page before"),
                    "limit": { "type": "integer", "minimum": 0, "description": "Runs per page; 50 if not given, 0 for all" },
                }),
                &[],
            ),
        ),
        tool(
            "get_run",
            "A run: its status, its steps with their status, outputs and plan, and its events",
            true,
            object(
                json!({ "run": text("A run id, or the start of one") }),
                &["run"],
            ),
        ),
        tool(
            "start_run",
            "Starts a run of a procedure. A procedure whose capabilities a person has not approved yet waits for that",
            false,
            object(
                json!({
                    "procedure": text("The procedure id"),
                    "inputs": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "Input values by name, as text",
                    },
                }),
                &["procedure"],
            ),
        ),
        tool(
            "list_agent_steps",
            "Steps of open runs that wait for an agent, oldest run first",
            true,
            none(),
        ),
        tool(
            "claim_step",
            "Claims a step that waits for an agent. Gives the lease, when it ends, how often to send `heartbeat`, the task and the step's capabilities",
            false,
            object(
                json!({ "run": text("The run id"), "step": text("The step id") }),
                &["run", "step"],
            ),
        ),
        tool(
            "heartbeat",
            "Keeps the claim: the lease starts again. Gives when it ends now",
            false,
            on_lease(json!({}), &[]),
        ),
        tool(
            "submit_plan",
            "Submits the plan for the claimed step. One that does not fit the capabilities is refused with the reasons; then send another. The answer says whether it was approved at once",
            false,
            on_lease(json!({ "plan": plan_schema() }), &["plan"]),
        ),
        tool(
            "report_progress",
            "Shows how far the step is, live only: nothing is logged",
            false,
            on_lease(
                json!({
                    "progress": { "type": "number", "minimum": 0, "maximum": 1, "description": "From 0 to 1" },
                    "message": text("A short line on what you are doing"),
                }),
                &[],
            ),
        ),
        tool(
            "complete_step",
            "Finishes the claimed step with its outputs. Needs an approved plan",
            false,
            on_lease(
                json!({
                    "outputs": {
                        "type": "object",
                        "description": "Output values by name, for later steps",
                    },
                }),
                &[],
            ),
        ),
        tool(
            "fail_step",
            "Ends the claimed step as failed, with the reason. It is not tried again",
            false,
            on_lease(json!({ "message": text("Why it failed") }), &["message"]),
        ),
        tool(
            "list_plugin_tools",
            "The tools of a plugin in the claimed step's capabilities, with their arguments (a JSON Schema) and whether they only read. Use it to write the plan",
            true,
            on_lease(
                json!({ "plugin": text("A plugin in the capabilities' `plugins`") }),
                &["plugin"],
            ),
        ),
        tool(
            "call_tool",
            "Calls a plugin's tool for the claimed step, after its plan was approved. One the plan does not have makes the step wait for a person to approve it as a plan extension; one outside the capabilities is refused. Gives the plugin's outputs, secrets masked",
            false,
            on_lease(
                json!({
                    "plugin": text("A plugin in the capabilities' `plugins`"),
                    "tool": text("Its tool, as `list_plugin_tools` names it"),
                    "args": {
                        "type": "object",
                        "description": "The tool's arguments, as `list_plugin_tools` describes them. In a built-in plugin a secret as `${{ secrets.<name> }}`",
                    },
                }),
                &["plugin", "tool"],
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(name: &str) -> Tool {
        tools().into_iter().find(|t| t.name == name).unwrap()
    }

    fn args(v: Value) -> JsonObject {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn every_tool_is_a_daemon_method() {
        for t in tools() {
            let names = t.input_schema["properties"].as_object().unwrap();
            // Every argument given, with a value of the right kind.
            let mut all = JsonObject::new();
            for (k, schema) in names {
                let v = match schema["type"].as_str() {
                    Some("object") => json!({}),
                    Some("number") => json!(0.5),
                    Some("integer") => json!(3),
                    _ if k == "status" => json!("waiting"),
                    _ if k == "since" => json!("2026-12-01T00:00:00Z"),
                    _ => json!("x"),
                };
                all.insert(k.clone(), v);
            }
            if t.name == "submit_plan" {
                all.insert("plan".into(), json!({ "summary": "s" }));
            }
            assert!(to_call(&t, all, "a").is_ok(), "{}", t.name);
        }
    }

    #[test]
    fn no_tool_decides_for_a_person() {
        let names: Vec<_> = tools().iter().map(|t| t.name.to_string()).collect();
        for decision in [
            "approve",
            "reject",
            "resolve",
            "complete",
            "cancel",
            "approve_procedure",
            "trust_plugin",
            "shutdown",
        ] {
            assert!(!names.iter().any(|n| n == decision), "{decision}");
        }
    }

    #[test]
    fn only_reading_tools_say_they_only_read() {
        let read_only: Vec<_> = tools()
            .into_iter()
            .filter(|t| t.annotations.as_ref().unwrap().read_only_hint == Some(true))
            .map(|t| t.name.to_string())
            .collect();
        assert_eq!(
            read_only,
            [
                "list_procedures",
                "get_procedure",
                "list_runs",
                "get_run",
                "list_agent_steps",
                "list_plugin_tools"
            ]
        );
    }

    #[test]
    fn arguments_become_the_methods_params() {
        let call = to_call(&find("get_run"), args(json!({ "run": "01J" })), "a").unwrap();
        assert_eq!(call, Call::GetRun { run: "01J".into() });
        let call = to_call(&find("list_agent_steps"), JsonObject::new(), "a").unwrap();
        assert_eq!(call, Call::ListAgentSteps);
        let call = to_call(&find("list_runs"), JsonObject::new(), "a").unwrap();
        assert_eq!(
            call,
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
    fn the_agent_name_comes_from_the_client() {
        let a = args(json!({ "run": "r", "step": "s" }));
        let call = to_call(&find("claim_step"), a.clone(), "claude-code").unwrap();
        assert_eq!(
            call,
            Call::ClaimStep {
                run: "r".into(),
                step: "s".into(),
                agent: "claude-code".into()
            }
        );
        // An agent cannot name itself.
        let mut named = a;
        named.insert("agent".into(), "someone".into());
        let e = to_call(&find("claim_step"), named, "claude-code").unwrap_err();
        assert_eq!(e, "`claim_step` has no argument `agent`");
    }

    #[test]
    fn bad_arguments_are_refused() {
        let e = to_call(&find("get_run"), JsonObject::new(), "a").unwrap_err();
        assert!(e.contains("missing field `run`"), "{e}");
        let e = to_call(&find("get_run"), args(json!({ "run": 3 })), "a").unwrap_err();
        assert!(e.contains("invalid type"), "{e}");
        let e = to_call(&find("list_procedures"), args(json!({ "x": 1 })), "a").unwrap_err();
        assert_eq!(e, "`list_procedures` has no argument `x`");
    }

    #[test]
    fn results_are_objects() {
        assert_eq!(shape("heartbeat", Value::Null), json!({ "ok": true }));
        assert_eq!(
            shape("list_procedures", json!([1, 2])),
            json!({ "procedures": [1, 2] })
        );
        assert_eq!(shape("list_agent_steps", json!([])), json!({ "steps": [] }));
        assert_eq!(shape("get_run", json!({ "a": 1 })), json!({ "a": 1 }));
    }

    #[test]
    fn a_plugin_call_that_failed_is_a_tool_error() {
        let ok = json!({ "status": "ok", "outputs": {} });
        assert_eq!(to_result("call_tool", ok).is_error, Some(false));
        let failed = json!({ "status": "error", "outputs": {}, "message": "exit 1" });
        let r = to_result("call_tool", failed.clone());
        assert_eq!(r.is_error, Some(true));
        assert_eq!(r.structured_content, Some(failed));
    }

    #[test]
    fn a_call_gets_its_arguments_as_given() {
        let a = args(json!({
            "run": "r", "step": "s", "lease": "l", "plugin": "shell", "tool": "run",
            "args": { "run": "restic backup", "env": { "T": "${{ secrets.t }}" } },
        }));
        let call = to_call(&find("call_tool"), a, "a").unwrap();
        let Call::CallTool {
            plugin, tool, args, ..
        } = call
        else {
            panic!("{call:?}")
        };
        assert_eq!((plugin.as_str(), tool.as_str()), ("shell", "run"));
        assert_eq!(args["env"]["T"], "${{ secrets.t }}");
    }
}

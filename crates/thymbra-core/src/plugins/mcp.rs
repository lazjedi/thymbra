//! External plugins: each step attempt starts the plugin's MCP server, calls
//! one tool and stops the server (ADR-005). An agent step keeps a server
//! open for all its calls of the plugin ([`Session`], ADR-018).
//!
//! Two parts, like `plugin:shell`:
//!
//! - [`prepare`] turns a step and its plugin's manifest into an [`McpCall`]:
//!   the program, its arguments with the step's capabilities added, the
//!   environment (secrets only through the manifest's `secret_env`) and the
//!   tool call with `${{ … }}` values filled in.
//! - [`execute`] starts the server in its own process group (Unix) or Job
//!   Object (Windows), talks MCP with `rmcp` over its stdin and stdout, and
//!   kills the whole process tree when the call is over, on timeout or on
//!   cancel. MCP cancellation is not relied on. The server's stderr goes to
//!   the step's output file.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use std::process::ExitStatus;

use process_wrap::tokio::ChildWrapper;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, JsonObject, NumberOrString, ProgressNotificationParam,
    ProgressToken, ProtocolVersion, RequestMetaObject, Tool,
};
use rmcp::service::{
    ClientLifecycleMode, ClientServiceExt, NotificationContext, RunningService, ServiceError,
};
use rmcp::{ClientHandler, RoleClient};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};

use super::manifest::Plugin;
use super::output::{Output, OutputFile};
use super::shell::{PrepareError, STDOUT_OUTPUT_LIMIT};
use super::{read_lines, spawn_in_group};
use crate::interp::Reference;
use crate::mask::Masker;
use crate::procedure::{Capabilities, Step};
use crate::run::Outcome;
use crate::runlog::{FailReason, Values};

/// Progress is passed on at most this often (ADR-005: a few times a second).
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

/// A server, and the tool call to make once it runs.
#[derive(Debug, Clone, PartialEq)]
pub struct McpCall {
    pub program: String,
    pub args: Vec<String>,
    /// Added to the environment the core runs with.
    pub env: Vec<(String, String)>,
    /// The plugin folder.
    pub cwd: PathBuf,
    pub tool: String,
    pub arguments: JsonObject,
}

impl McpCall {
    /// The command line for people, as in the output file.
    pub fn display(&self) -> String {
        let quote =
            |a: &str| shlex::try_quote(a).map_or_else(|_| a.to_string(), |q| q.into_owned());
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .map(quote)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// A progress notification from the server: a ratio from 0 to 1 when the
/// server gave a total, and a short message if it sent one.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub ratio: Option<f64>,
    pub message: Option<String>,
}

/// How an attempt ended, and what the server said about its tool.
#[derive(Debug, Clone, PartialEq)]
pub struct Ended {
    pub outcome: Outcome,
    /// The tool's `readOnlyHint`, if the server listed the tool. Gives the
    /// `idempotent` default (ADR-002, ADR-005); it is a hint, not a promise.
    pub read_only: Option<bool>,
}

/// The call for `step`, run by `plugin` with the capabilities `caps` (the
/// step's own, else the procedure's). `lookup` gives each reference's value,
/// secrets included; `home` expands a leading `~` in capability paths.
pub fn prepare(
    step: &Step,
    plugin: &Plugin,
    caps: &Capabilities,
    lookup: &dyn Fn(&Reference) -> Option<String>,
    home: Option<&Path>,
) -> Result<McpCall, PrepareError> {
    let fill = |text: &str| super::fill(text, lookup);
    let m = &plugin.manifest;

    // A relative program with a folder in it (`bin/server`, `./run.sh`) is
    // inside the plugin folder; a bare name is looked up in PATH.
    let first = &m.command[0];
    let has_folder = first.contains('/') || (cfg!(windows) && first.contains('\\'));
    let program = if has_folder && Path::new(first).is_relative() {
        plugin.dir.join(first).display().to_string()
    } else {
        first.clone()
    };

    let mut args = m.command[1..].to_vec();
    let expand = |p: &str| match (home, p.strip_prefix('~')) {
        (Some(h), Some("")) => h.display().to_string(),
        (Some(h), Some(rest)) if rest.starts_with('/') => format!("{}{rest}", h.display()),
        _ => p.to_string(),
    };
    let mut add = |template: &[String], key: &str, values: Vec<String>| {
        for v in values {
            args.extend(template.iter().map(|a| a.replace(key, &v)));
        }
    };
    let ca = &m.capabilities;
    add(
        &ca.read_args,
        "{path}",
        caps.read.iter().map(|p| expand(p)).collect(),
    );
    add(
        &ca.write_args,
        "{path}",
        caps.write.iter().map(|p| expand(p)).collect(),
    );
    add(&ca.hosts_args, "{host}", caps.hosts.clone());

    let mut env: Vec<(String, String)> =
        m.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    for (k, v) in &step.env {
        env.push((k.clone(), fill(v)?));
    }
    for (secret, var) in &m.secret_env {
        let r = Reference::Secret(secret.clone());
        let value = lookup(&r).ok_or(PrepareError::Missing(r))?;
        env.push((var.clone(), value));
    }

    let mut arguments = JsonObject::new();
    for (k, v) in &step.with {
        arguments.insert(k.clone(), super::fill_value(v, lookup)?);
    }
    Ok(McpCall {
        program,
        args,
        env,
        cwd: plugin.dir.clone(),
        tool: step.tool.clone().unwrap_or_default(),
        arguments,
    })
}

/// When a call must be over, from its timeout.
#[derive(Debug, Clone, Copy)]
pub struct Deadline {
    at: tokio::time::Instant,
    timeout: Duration,
}

impl Deadline {
    /// `timeout` from now.
    pub fn after(timeout: Duration) -> Deadline {
        Deadline {
            at: tokio::time::Instant::now() + timeout,
            timeout,
        }
    }

    fn missed(&self) -> String {
        format!(
            "no result within {}s; the process tree was killed",
            self.timeout.as_secs()
        )
    }
}

/// A tool as the server listed it.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolInfo {
    pub name: String,
    pub description: Option<String>,
    /// Its `inputSchema`.
    pub input_schema: Value,
    /// Its `readOnlyHint`: a hint, not a promise.
    pub read_only: Option<bool>,
}

/// Runs `call` as one step attempt: starts the server, calls the tool and
/// kills the process tree. The output file gets the command line, the tool
/// and its arguments, the server's stderr and the text of the result, all
/// masked. `progress` hears the server's progress notifications. Sending on
/// `cancel`, or dropping its sender, kills the process tree.
///
/// - a result: `succeeded`; `structuredContent` becomes the outputs, else
///   the text of the result becomes `outputs.text` (at most
///   [`STDOUT_OUTPUT_LIMIT`] bytes);
/// - a result with `isError`, a JSON-RPC error, an unknown tool, or a server
///   that cannot be started: `failed`, `tool_error`;
/// - the server exits before it answers: `failed`, `plugin_crashed`;
/// - `timeout` passed: `failed`, `timeout`; cancelled: `failed`, `cancelled`.
pub async fn execute(
    call: &McpCall,
    output: &Output,
    timeout: Duration,
    masker: &Masker,
    cancel: oneshot::Receiver<()>,
    progress: Arc<dyn Fn(Progress) + Send + Sync>,
) -> Ended {
    let file_name = output.file_name();
    let mut file = match output.create().await {
        Ok(f) => f,
        Err(e) => {
            let message = format!("cannot create {}: {e}", output.path().display());
            return failed(masker, FailReason::ToolError, message, None);
        }
    };
    let deadline = Deadline::after(timeout);
    let mut cancel = cancel;
    let started = Session::start(call, &mut file, masker, deadline, &mut cancel, progress).await;
    let mut ended = match started {
        Err(ended) => ended,
        Ok(session) => {
            let arguments = call.arguments.clone();
            let (ended, session) = session
                .call(
                    &call.tool,
                    arguments,
                    &mut file,
                    masker,
                    deadline,
                    &mut cancel,
                )
                .await;
            // The server is not needed any more (ADR-005).
            if let Some(s) = session {
                s.stop(&mut file, masker).await;
            }
            ended
        }
    };
    // tokio writes in the background: make sure the file is complete
    // before anyone reads it.
    let _ = file.flush().await;
    if let Outcome::Succeeded { output_file, .. } = &mut ended.outcome {
        *output_file = file_name;
    }
    ended
}

/// `failed`, with the message masked.
fn failed(masker: &Masker, reason: FailReason, message: String, read_only: Option<bool>) -> Ended {
    Ended {
        outcome: Outcome::Failed {
            reason,
            message: masker.mask_str(&message),
        },
        read_only,
    }
}

/// A running server, after the MCP handshake and the list of its tools. An
/// agent step keeps one open for all its calls of the plugin (ADR-018); a
/// plugin step uses one for its attempt. Dropping it kills the process tree
/// (ADR-005).
pub struct Session {
    client: RunningService<RoleClient, Handler>,
    tools: Vec<Tool>,
    process: Process,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("tools", &self.tools.len())
            .finish_non_exhaustive()
    }
}

/// The server's process tree and its stderr lines.
struct Process {
    child: Box<dyn ChildWrapper>,
    stderr: mpsc::Receiver<((), String)>,
    reader: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        if let Some(r) = self.reader.take() {
            r.abort();
        }
    }
}

impl Process {
    /// Kills the process tree and writes the rest of its stderr. Gives how
    /// it had ended by itself, if it had.
    async fn stop(mut self, file: &mut OutputFile, masker: &Masker) -> Option<ExitStatus> {
        let exited = tokio::time::timeout(Duration::from_millis(200), self.child.wait())
            .await
            .ok()
            .and_then(Result::ok);
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
        // The rest of stderr, for a moment at most.
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(((), line)) = self.stderr.recv().await {
                write_line(file, masker, &line).await;
            }
        })
        .await;
        exited
    }
}

/// How the server ended by itself, in words.
fn gone(exited: Option<ExitStatus>, what: &str) -> String {
    match exited.and_then(|s| s.code()) {
        Some(code) => format!("the server {what} (exit code {code})"),
        None => format!("the server {what}"),
    }
}

async fn write_line(file: &mut OutputFile, masker: &Masker, line: &str) {
    let line = masker.mask_str(line) + "\n";
    let _ = file.write_all(line.as_bytes()).await;
}

/// How waiting for something of the server's ended.
enum Pumped<T> {
    Done(T),
    TimedOut,
    Cancelled,
}

/// Waits for `work`, and writes the server's stderr lines to `file`
/// meanwhile.
async fn pump<T>(
    work: impl Future<Output = T>,
    stderr: &mut mpsc::Receiver<((), String)>,
    file: &mut OutputFile,
    masker: &Masker,
    deadline: Deadline,
    cancel: &mut oneshot::Receiver<()>,
) -> Pumped<T> {
    tokio::pin!(work);
    let sleep = tokio::time::sleep_until(deadline.at);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            Some(((), line)) = stderr.recv() => write_line(file, masker, &line).await,
            t = &mut work => return Pumped::Done(t),
            _ = &mut sleep => return Pumped::TimedOut,
            _ = &mut *cancel => return Pumped::Cancelled,
        }
    }
}

impl Session {
    /// Starts the server of `call` (its program, arguments, environment and
    /// folder; not its tool), does the MCP handshake and lists the tools.
    /// Writes the command line and the server's stderr to `file`.
    pub async fn start(
        call: &McpCall,
        file: &mut OutputFile,
        masker: &Masker,
        deadline: Deadline,
        cancel: &mut oneshot::Receiver<()>,
        progress: Arc<dyn Fn(Progress) + Send + Sync>,
    ) -> Result<Session, Ended> {
        let fail = |reason, message| failed(masker, reason, message, None);
        write_line(file, masker, &format!("$ {}", call.display())).await;
        let mut c = tokio::process::Command::new(&call.program);
        c.args(&call.args)
            .envs(call.env.iter().map(|(k, v)| (k, v)))
            .current_dir(&call.cwd)
            .stdin(std::process::Stdio::piped());
        let mut child = match spawn_in_group(c) {
            Ok(c) => c,
            Err(e) => {
                let message = format!("cannot start `{}`: {e}", call.program);
                return Err(fail(FailReason::ToolError, message));
            }
        };
        let (Some(stdin), Some(stdout)) = (child.stdin().take(), child.stdout().take()) else {
            let _ = child.start_kill();
            let message = "the server's stdio is missing".to_string();
            return Err(fail(FailReason::ToolError, message));
        };
        let (tx, rx) = mpsc::channel::<((), String)>(256);
        let reader = child
            .stderr()
            .take()
            .map(|err| tokio::spawn(read_lines(err, (), tx)));
        let mut process = Process {
            child,
            stderr: rx,
            reader,
        };

        let handler = Handler {
            progress,
            last: Arc::new(Mutex::new(None)),
        };
        // Newer servers answer `server/discover`; older ones get `initialize`.
        let lifecycle = ClientLifecycleMode::Auto {
            preferred_versions: vec![ProtocolVersion::LATEST],
            legacy_version: None,
        };
        let handshake = async move {
            let client = handler
                .serve_with_lifecycle((stdout, stdin), lifecycle)
                .await
                .map_err(|e| e.to_string())?;
            let tools = client.list_all_tools().await.map_err(|e| e.to_string())?;
            Ok::<_, String>((client, tools))
        };
        let pumped = pump(
            handshake,
            &mut process.stderr,
            file,
            masker,
            deadline,
            cancel,
        )
        .await;
        let e = match pumped {
            Pumped::Done(Ok((client, tools))) => {
                return Ok(Session {
                    client,
                    tools,
                    process,
                });
            }
            Pumped::Done(Err(e)) => e,
            Pumped::TimedOut => {
                process.stop(file, masker).await;
                return Err(fail(FailReason::Timeout, deadline.missed()));
            }
            Pumped::Cancelled => {
                process.stop(file, masker).await;
                return Err(cancelled(masker));
            }
        };
        Err(match process.stop(file, masker).await {
            exited @ Some(_) => fail(
                FailReason::PluginCrashed,
                format!("{}: {e}", gone(exited, "ended during startup")),
            ),
            None => fail(FailReason::ToolError, format!("MCP startup failed: {e}")),
        })
    }

    /// The tools the server listed when it started.
    pub fn tools(&self) -> Vec<ToolInfo> {
        self.tools
            .iter()
            .map(|t| ToolInfo {
                name: t.name.to_string(),
                description: t.description.as_ref().map(|d| d.to_string()),
                input_schema: Value::Object((*t.input_schema).clone()),
                read_only: t.annotations.as_ref().and_then(|a| a.read_only_hint),
            })
            .collect()
    }

    /// Calls `tool`, writing the call, the server's stderr and the text of
    /// the result to `file`. Gives the session back unless the server is
    /// gone or was killed (timeout, cancel). The outcome's `output_file` is
    /// left out: the caller knows its file.
    pub async fn call(
        mut self,
        tool: &str,
        arguments: JsonObject,
        file: &mut OutputFile,
        masker: &Masker,
        deadline: Deadline,
        cancel: &mut oneshot::Receiver<()>,
    ) -> (Ended, Option<Session>) {
        // Lines from before this call, then the call.
        while let Ok(((), line)) = self.process.stderr.try_recv() {
            write_line(file, masker, &line).await;
        }
        let head = format!("> {tool} {}", Value::Object(arguments.clone()));
        write_line(file, masker, &head).await;
        let Some(found) = self.tools.iter().find(|t| t.name == tool) else {
            let names: Vec<&str> = self.tools.iter().map(|t| t.name.as_ref()).collect();
            let message = format!(
                "the plugin has no tool `{tool}`; its tools: {}",
                if names.is_empty() {
                    "none".into()
                } else {
                    names.join(", ")
                }
            );
            return (
                failed(masker, FailReason::ToolError, message, None),
                Some(self),
            );
        };
        let read_only = found.annotations.as_ref().and_then(|a| a.read_only_hint);
        let fail = |reason, message| failed(masker, reason, message, read_only);
        let mut params = CallToolRequestParams::new(tool.to_string()).with_arguments(arguments);
        params.meta = Some(RequestMetaObject::with_progress_token(ProgressToken(
            NumberOrString::String("thymbra".into()),
        )));
        let pumped = pump(
            self.client.call_tool(params),
            &mut self.process.stderr,
            file,
            masker,
            deadline,
            cancel,
        )
        .await;
        let result = match pumped {
            Pumped::Done(Ok(r)) => r,
            Pumped::Done(Err(ServiceError::McpError(e))) => {
                let message = format!(
                    "the tool call failed: {} (JSON-RPC error {})",
                    e.message, e.code.0
                );
                return (fail(FailReason::ToolError, message), Some(self));
            }
            Pumped::Done(Err(ServiceError::TransportClosed | ServiceError::TransportSend(_))) => {
                let exited = self.stop(file, masker).await;
                let message = gone(exited, "ended before it answered");
                return (fail(FailReason::PluginCrashed, message), None);
            }
            Pumped::Done(Err(e)) => {
                self.stop(file, masker).await;
                let message = format!("the tool call failed: {e}");
                return (fail(FailReason::ToolError, message), None);
            }
            Pumped::TimedOut => {
                self.stop(file, masker).await;
                return (fail(FailReason::Timeout, deadline.missed()), None);
            }
            Pumped::Cancelled => {
                self.stop(file, masker).await;
                let mut ended = cancelled(masker);
                ended.read_only = read_only;
                return (ended, None);
            }
        };
        // Lines the server wrote just before it answered.
        while let Ok(Some(((), line))) =
            tokio::time::timeout(Duration::from_millis(20), self.process.stderr.recv()).await
        {
            write_line(file, masker, &line).await;
        }

        let text = result_text(&result);
        if !text.is_empty() {
            let shown = format!("--- result\n{}\n", masker.mask_str(&text));
            let _ = file.write_all(shown.as_bytes()).await;
        }
        let _ = file.flush().await;
        if result.is_error == Some(true) {
            let message = if text.is_empty() {
                "the tool reported an error".to_string()
            } else {
                format!("the tool reported an error: {}", first_chars(&text, 500))
            };
            return (fail(FailReason::ToolError, message), Some(self));
        }
        let mut outputs = Values::new();
        match result.structured_content {
            Some(Value::Object(o)) => outputs.extend(o),
            Some(other) => {
                outputs.insert("value".into(), other);
            }
            None if !text.is_empty() && text.len() <= STDOUT_OUTPUT_LIMIT => {
                outputs.insert("text".into(), text.into());
            }
            None => {}
        }
        let outputs = outputs
            .into_iter()
            .map(|(k, v)| (k, masker.mask_value(v)))
            .collect();
        let ended = Ended {
            outcome: Outcome::Succeeded {
                outputs,
                output_file: None,
            },
            read_only,
        };
        (ended, Some(self))
    }

    /// Kills the process tree and writes the rest of its stderr to `file`.
    /// Gives how the server had ended by itself, if it had.
    pub async fn stop(self, file: &mut OutputFile, masker: &Masker) -> Option<ExitStatus> {
        let Session {
            client, process, ..
        } = self;
        // The core kills the tree itself; it does not wait for rmcp's
        // cleanup (ADR-005).
        drop(client);
        process.stop(file, masker).await
    }
}

fn cancelled(masker: &Masker) -> Ended {
    let message = "the run was cancelled; the process tree was killed".to_string();
    failed(masker, FailReason::Cancelled, message, None)
}

/// The text blocks of a result, one after another.
fn result_text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text())
        .map(|t| t.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn first_chars(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// Hears the server's notifications; passes progress on, not too often.
#[derive(Clone)]
struct Handler {
    progress: Arc<dyn Fn(Progress) + Send + Sync>,
    last: Arc<Mutex<Option<Instant>>>,
}

impl ClientHandler for Handler {
    async fn on_progress(&self, p: ProgressNotificationParam, _: NotificationContext<RoleClient>) {
        {
            let mut last = self.last.lock().expect("not poisoned");
            if last.is_some_and(|t| t.elapsed() < PROGRESS_EVERY) {
                return;
            }
            *last = Some(Instant::now());
        }
        let ratio = p
            .total
            .filter(|t| *t > 0.0)
            .map(|t| (p.progress / t).clamp(0.0, 1.0));
        (self.progress)(Progress {
            ratio,
            message: p.message,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::manifest;

    fn step(src: &str) -> Step {
        let doc = format!(
            "---\nthymbra: 1\nid: p\ninputs:\n  city: {{type: string}}\ncapabilities:\n  plugins: [weather]\n  secrets: [key]\n---\n\n## S\n\n```step\nid: s\nexecutor: plugin:weather\n{src}```\n"
        );
        let parsed = crate::procedure::parse(
            Path::new("p.md"),
            &doc,
            &crate::procedure::ValidationContext::with_installed(["weather"]),
        );
        let diagnostics = format!("{:?}", parsed.diagnostics);
        parsed.procedure.expect(&diagnostics).steps.remove(0)
    }

    fn plugin(src: &str) -> Plugin {
        Plugin {
            dir: PathBuf::from("/ws/plugins/weather"),
            manifest: manifest::parse(src, "weather").unwrap(),
        }
    }

    const MANIFEST: &str = "id = \"weather\"\nversion = \"1\"\ncommand = [\"node\", \"index.js\"]\nenv = { UNITS = \"metric\" }\n[capabilities]\nread_args = [\"--allow\", \"{path}\"]\nhosts_args = [\"--host={host}\"]\n";

    #[test]
    fn prepare_fills_arguments_and_adds_capabilities() {
        let s = step(
            "tool: forecast\nwith:\n  city: ${{ inputs.city }}\n  days: 3\n  opts: { lang: \"${{ inputs.city }}-x\" }\n",
        );
        let caps = Capabilities {
            read: vec!["~/a".into(), "/b".into()],
            hosts: vec!["api.example.com".into()],
            ..Default::default()
        };
        let lookup = |r: &Reference| match r {
            Reference::Input(n) if n == "city" => Some("Izmir".to_string()),
            _ => None,
        };
        let call = prepare(
            &s,
            &plugin(MANIFEST),
            &caps,
            &lookup,
            Some(Path::new("/home/u")),
        )
        .unwrap();
        assert_eq!(call.program, "node");
        assert_eq!(
            call.args,
            [
                "index.js",
                "--allow",
                "/home/u/a",
                "--allow",
                "/b",
                "--host=api.example.com"
            ]
        );
        assert_eq!(call.env, [("UNITS".to_string(), "metric".to_string())]);
        assert_eq!(call.cwd, PathBuf::from("/ws/plugins/weather"));
        assert_eq!(call.tool, "forecast");
        assert_eq!(
            Value::Object(call.arguments),
            serde_json::json!({"city": "Izmir", "days": 3, "opts": {"lang": "Izmir-x"}})
        );
    }

    #[test]
    fn prepare_finds_programs_in_the_plugin_folder() {
        let m = MANIFEST.replace("\"node\", \"index.js\"", "\"bin/server\"");
        let call = prepare(
            &step("tool: t\n"),
            &plugin(&m),
            &Capabilities::default(),
            &|_| None,
            None,
        )
        .unwrap();
        assert_eq!(
            PathBuf::from(call.program),
            PathBuf::from("/ws/plugins/weather").join("bin/server")
        );
    }

    #[test]
    fn prepare_needs_every_value() {
        let s = step("tool: t\nwith:\n  city: ${{ inputs.city }}\n");
        let e = prepare(
            &s,
            &plugin(MANIFEST),
            &Capabilities::default(),
            &|_| None,
            None,
        )
        .unwrap_err();
        assert_eq!(e, PrepareError::Missing(Reference::Input("city".into())));

        // A manifest secret is looked up like any value.
        let m = format!("secrets = [\"key\"]\nsecret_env = {{ key = \"KEY\" }}\n{MANIFEST}");
        let s = step("tool: t\nsecrets: [key]\n");
        let e = prepare(&s, &plugin(&m), &Capabilities::default(), &|_| None, None).unwrap_err();
        assert_eq!(e, PrepareError::Missing(Reference::Secret("key".into())));
        let lookup =
            |r: &Reference| matches!(r, Reference::Secret(_)).then(|| "s3cret".to_string());
        let call = prepare(&s, &plugin(&m), &Capabilities::default(), &lookup, None).unwrap();
        assert!(
            call.env
                .contains(&("KEY".to_string(), "s3cret".to_string()))
        );
    }
}

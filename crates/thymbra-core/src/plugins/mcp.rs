//! External plugins: each step attempt starts the plugin's MCP server, calls
//! one tool and stops the server (ADR-005).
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

use rmcp::model::{
    CallToolRequestParams, CallToolResult, JsonObject, NumberOrString, ProgressNotificationParam,
    ProgressToken, ProtocolVersion, RequestMetaObject,
};
use rmcp::service::{ClientLifecycleMode, ClientServiceExt, NotificationContext, ServiceError};
use rmcp::{ClientHandler, RoleClient};
use serde_json::Value;
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};

use super::manifest::Plugin;
use super::shell::{PrepareError, STDOUT_OUTPUT_LIMIT};
use super::{read_lines, spawn_in_group};
use crate::interp::{Reference, Template};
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
    let fill = |text: &str| -> Result<String, PrepareError> {
        Template::parse(text)
            .map_err(|e| PrepareError::Template(e.to_string()))?
            .render(lookup)
            .map_err(PrepareError::Missing)
    };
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
        arguments.insert(k.clone(), fill_value(v, &fill)?);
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

/// `v` with `${{ … }}` filled in every string, at any depth.
fn fill_value(
    v: &Value,
    fill: &dyn Fn(&str) -> Result<String, PrepareError>,
) -> Result<Value, PrepareError> {
    Ok(match v {
        Value::String(s) => Value::String(fill(s)?),
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|x| fill_value(x, fill))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| Ok((k.clone(), fill_value(x, fill)?)))
                .collect::<Result<_, PrepareError>>()?,
        ),
        other => other.clone(),
    })
}

/// Runs `call`. The output file gets the command line, the tool and its
/// arguments, the server's stderr and the text of the result, all masked.
/// `progress` hears the server's progress notifications. Sending on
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
    output_file: &Path,
    timeout: Duration,
    masker: &Masker,
    cancel: oneshot::Receiver<()>,
    progress: Arc<dyn Fn(Progress) + Send + Sync>,
) -> Ended {
    let failed = |reason, message: String| Ended {
        outcome: Outcome::Failed {
            reason,
            message: masker.mask_str(&message),
        },
        read_only: None,
    };
    let file_name = output_file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());
    let mut file = match File::create(output_file).await {
        Ok(f) => f,
        Err(e) => {
            return failed(
                FailReason::ToolError,
                format!("cannot create {}: {e}", output_file.display()),
            );
        }
    };
    let head = format!(
        "$ {}\n> {} {}\n",
        call.display(),
        call.tool,
        Value::Object(call.arguments.clone())
    );
    let _ = file.write_all(masker.mask_str(&head).as_bytes()).await;

    let mut c = tokio::process::Command::new(&call.program);
    c.args(&call.args)
        .envs(call.env.iter().map(|(k, v)| (k, v)))
        .current_dir(&call.cwd)
        .stdin(std::process::Stdio::piped());
    let mut child = match spawn_in_group(c) {
        Ok(c) => c,
        Err(e) => {
            let _ = file.flush().await;
            return failed(
                FailReason::ToolError,
                format!("cannot start `{}`: {e}", call.program),
            );
        }
    };
    let (Some(stdin), Some(stdout)) = (child.stdin().take(), child.stdout().take()) else {
        let _ = child.start_kill();
        return failed(
            FailReason::ToolError,
            "the server's stdio is missing".into(),
        );
    };
    let (tx, mut rx) = mpsc::channel::<((), String)>(256);
    let reader = child
        .stderr()
        .take()
        .map(|err| tokio::spawn(read_lines(err, (), tx)));

    let handler = Handler {
        progress,
        last: Arc::new(Mutex::new(None)),
    };
    let talk = talk(handler, stdout, stdin, &call.tool, call.arguments.clone());
    tokio::pin!(talk);
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut cancel = cancel;
    enum End {
        Talked(Box<Talked>),
        TimedOut,
        Cancelled,
    }
    let end = loop {
        tokio::select! {
            Some(((), line)) = rx.recv() => {
                let line = masker.mask_str(&line) + "\n";
                let _ = file.write_all(line.as_bytes()).await;
            }
            t = &mut talk => break End::Talked(Box::new(t)),
            _ = &mut deadline => break End::TimedOut,
            _ = &mut cancel => break End::Cancelled,
        }
    };

    // The server is not needed any more: kill it and whatever it started
    // (ADR-005). First note whether it had already ended by itself.
    let exited = tokio::time::timeout(Duration::from_millis(200), child.wait())
        .await
        .ok()
        .and_then(Result::ok);
    let _ = child.start_kill();
    let _ = child.wait().await;
    // The rest of stderr, for a moment at most.
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(((), line)) = rx.recv().await {
            let line = masker.mask_str(&line) + "\n";
            let _ = file.write_all(line.as_bytes()).await;
        }
    })
    .await;
    if let Some(r) = reader {
        r.abort();
    }
    // tokio writes in the background: make sure the file is complete
    // before anyone reads it, whichever way this returns.
    let _ = file.flush().await;

    let gone = |what: &str| match exited.and_then(|s| s.code()) {
        Some(code) => format!("the server {what} (exit code {code})"),
        None => format!("the server {what}"),
    };
    let talked = match end {
        End::TimedOut => {
            return failed(
                FailReason::Timeout,
                format!(
                    "no result within {}s; the process tree was killed",
                    timeout.as_secs()
                ),
            );
        }
        End::Cancelled => {
            return failed(
                FailReason::Cancelled,
                "the run was cancelled; the process tree was killed".into(),
            );
        }
        End::Talked(t) => *t,
    };
    let read_only = talked.read_only;
    let with_hint = |e: Ended| Ended { read_only, ..e };
    let result = match talked.result {
        Ok(r) => r,
        Err(Failure::Start(e)) if exited.is_some() => {
            return failed(
                FailReason::PluginCrashed,
                format!("{}: {e}", gone("ended during startup")),
            );
        }
        Err(Failure::Start(e)) => {
            return failed(FailReason::ToolError, format!("MCP startup failed: {e}"));
        }
        Err(Failure::NoTool(tools)) => {
            return failed(
                FailReason::ToolError,
                format!(
                    "the plugin has no tool `{}`; its tools: {}",
                    call.tool,
                    if tools.is_empty() {
                        "none".into()
                    } else {
                        tools.join(", ")
                    }
                ),
            );
        }
        Err(Failure::Call(ServiceError::McpError(e))) => {
            return with_hint(failed(
                FailReason::ToolError,
                format!(
                    "the tool call failed: {} (JSON-RPC error {})",
                    e.message, e.code.0
                ),
            ));
        }
        Err(Failure::Call(ServiceError::TransportClosed | ServiceError::TransportSend(_))) => {
            return with_hint(failed(
                FailReason::PluginCrashed,
                gone("ended before it answered"),
            ));
        }
        Err(Failure::Call(e)) => {
            return with_hint(failed(
                FailReason::ToolError,
                format!("the tool call failed: {e}"),
            ));
        }
    };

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
        return with_hint(failed(FailReason::ToolError, message));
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
    Ended {
        outcome: Outcome::Succeeded {
            outputs,
            output_file: file_name,
        },
        read_only,
    }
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

/// What the conversation with the server gave.
struct Talked {
    read_only: Option<bool>,
    result: Result<CallToolResult, Failure>,
}

enum Failure {
    /// The MCP handshake failed.
    Start(String),
    /// The server has no such tool; these are the tools it has.
    NoTool(Vec<String>),
    Call(ServiceError),
}

/// Handshake, list the tools (for the tool's annotations), call the tool.
async fn talk(
    handler: Handler,
    stdout: impl tokio::io::AsyncRead + Send + Unpin + 'static,
    stdin: impl tokio::io::AsyncWrite + Send + Unpin + 'static,
    tool: &str,
    arguments: JsonObject,
) -> Talked {
    let failed = |f| Talked {
        read_only: None,
        result: Err(f),
    };
    // Newer servers answer `server/discover`; older ones get `initialize`.
    let lifecycle = ClientLifecycleMode::Auto {
        preferred_versions: vec![ProtocolVersion::LATEST],
        legacy_version: None,
    };
    let client = match handler
        .serve_with_lifecycle((stdout, stdin), lifecycle)
        .await
    {
        Ok(c) => c,
        Err(e) => return failed(Failure::Start(e.to_string())),
    };
    let tools = match client.list_all_tools().await {
        Ok(t) => t,
        Err(e) => return failed(Failure::Call(e)),
    };
    let Some(found) = tools.iter().find(|t| t.name == tool) else {
        return failed(Failure::NoTool(
            tools.iter().map(|t| t.name.to_string()).collect(),
        ));
    };
    let read_only = found.annotations.as_ref().and_then(|a| a.read_only_hint);
    let mut params = CallToolRequestParams::new(tool.to_string()).with_arguments(arguments);
    params.meta = Some(RequestMetaObject::with_progress_token(ProgressToken(
        NumberOrString::String("thymbra".into()),
    )));
    let result = client.call_tool(params).await.map_err(Failure::Call);
    Talked { read_only, result }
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

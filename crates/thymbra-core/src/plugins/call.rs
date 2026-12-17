//! `call_tool` (ADR-018): an agent calls a plugin during its step.
//!
//! The engine checks a call in this order, and nothing runs unless all
//! pass:
//!
//! 1. the plugin is in the step's capabilities ([`denied_plugin`]);
//! 2. the tool is one of the plugin's, and the arguments have the plugin's
//!    shape, with secrets only where the plugin may use them ([`check`]);
//! 3. what the call needs from the plan ([`needs`]): it must fit the
//!    capabilities, else the call is denied; it must be covered by the
//!    approved plan, else the step waits for a person to extend the plan;
//! 4. the plugin's own preparation, with the plan as its limit
//!    ([`as_step`] gives it a step to prepare).
//!
//! The arguments are those of a step of the plugin: `run` and `env` for
//! `shell.run`; `with` for the others, without git's `action`, which is
//! the tool. `shell: true` is not available: its command could not be
//! checked against the plan. Thymbra does not read an external plugin's
//! arguments: the plan must name its tool, and the server is started with
//! the plan's paths as its limits (ADR-005).

use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use super::mcp::ToolInfo;
use super::{fill, git, http, notify};
use crate::interp::{Reference, Template};
use crate::procedure::{BUILTIN_PLUGINS, Capabilities, Executor, Step};
use crate::run::{Plan, PlannedCall, PlannedPaths};

/// Step 1: the plugin must be in the capabilities' `plugins`.
pub fn denied_plugin(plugin: &str, caps: &Capabilities) -> Option<String> {
    (!caps.plugins.iter().any(|p| p == plugin))
        .then(|| format!("plugin `{plugin}` is not in the step's capabilities' `plugins`"))
}

/// Step 2: the tool exists and the arguments have its shape. Secrets go
/// only where the plugin uses them itself (ADR-015): `shell` in `env`,
/// `git` in `token`, `http` anywhere, `notify` nowhere.
pub fn check(plugin: &str, tool: &str, args: &Map<String, Value>) -> Result<(), String> {
    let with = || -> IndexMap<String, Value> { args.clone().into_iter().collect() };
    let problems: Vec<String> = match (plugin, tool) {
        ("shell", "run") => shell_problems(args),
        // The host is checked against the plan later.
        ("http", "request") => http::check_shape(&with())
            .into_iter()
            .map(|p| p.message)
            .collect(),
        ("notify", "send") => notify::check_with(&with())
            .into_iter()
            .map(|p| p.message)
            .collect(),
        ("git", "commit" | "push") => {
            if args.contains_key("action") {
                vec!["`action` is the tool: call `commit` or `push`".into()]
            } else {
                let mut w = with();
                w.insert("action".into(), tool.into());
                // The `write` given only keeps away the problem "there is
                // none": the repository is checked against the plan later.
                git::check_with(&w, &["*".into()])
                    .into_iter()
                    .map(|p| p.message.replace("`action`, ", ""))
                    .collect()
            }
        }
        ("shell" | "http" | "notify" | "git", _) => {
            let tools = match plugin {
                "shell" => "`run`",
                "http" => "`request`",
                "notify" => "`send`",
                _ => "`commit` and `push`",
            };
            vec![format!(
                "plugin:{plugin} has the tools {tools}, not `{tool}`"
            )]
        }
        // An external plugin: its server checks its own arguments.
        _ if tool.trim().is_empty() => vec!["`tool` is empty".to_string()],
        _ => Vec::new(),
    };
    if let Some(p) = problems.into_iter().next() {
        return Err(p);
    }
    for (key, value) in args {
        secrets_in_place(plugin, key, value)?;
    }
    Ok(())
}

fn shell_problems(args: &Map<String, Value>) -> Vec<String> {
    let mut out = Vec::new();
    for k in args.keys().filter(|k| *k != "run" && *k != "env") {
        out.push(format!(
            "`{k}` is not an argument of shell.run; it takes `run` and `env`"
        ));
    }
    match args.get("run") {
        Some(Value::String(run)) => {
            if let Err(e) = super::shell::split_command(run) {
                out.push(e.to_string());
            }
        }
        Some(_) => out.push("`run` must be text".into()),
        None => out.push("shell.run needs `run`, the command line".into()),
    }
    match args.get("env") {
        None => {}
        Some(Value::Object(env)) if env.values().all(Value::is_string) => {}
        Some(_) => out.push("`env` is a map of names to text".into()),
    }
    out
}

/// `value`, the argument `key`, holds no secret where `plugin` may not use
/// one, and its `${{ … }}` can be read. An external plugin gets secrets
/// only through its manifest's `secret_env` (ADR-015).
fn secrets_in_place(plugin: &str, key: &str, value: &Value) -> Result<(), String> {
    let allowed = match plugin {
        "shell" => key == "env",
        "git" => key == "token",
        "http" => true,
        _ => false,
    };
    let mut texts = Vec::new();
    strings(value, &mut texts);
    for text in texts {
        let template = Template::parse(text).map_err(|e| format!("`{key}`: {e}"))?;
        for r in template.refs() {
            if let Reference::Secret(name) = r
                && !allowed
            {
                let place = match plugin {
                    "shell" => "a secret goes into `env`, never into `run`",
                    "git" => "in git only `token` may hold a secret",
                    "notify" => "a notification never holds a secret",
                    _ => {
                        "an external plugin gets its secrets from its manifest's `secret_env`, never in its arguments"
                    }
                };
                return Err(format!("`{key}`: `${{{{ secrets.{name} }}}}`: {place}"));
            }
        }
    }
    Ok(())
}

/// Every string in `v`, at any depth.
fn strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| strings(x, out)),
        _ => {}
    }
}

/// Step 3: what the call needs from the plan, as a small plan of its own:
/// for `shell` the program (the first word of `run`, `~` as written), for
/// `http` the URL's host, for `git` the repository folder (`workspace`
/// when `repo` is not given). References are filled in by `lookup`.
pub fn needs(
    plugin: &str,
    tool: &str,
    args: &Map<String, Value>,
    lookup: &dyn Fn(&Reference) -> Option<String>,
    workspace: &str,
) -> Result<Plan, String> {
    let text = |key: &str| -> Result<Option<String>, String> {
        match args.get(key) {
            Some(Value::String(s)) => fill(s, lookup).map(Some).map_err(|e| e.to_string()),
            _ => Ok(None),
        }
    };
    let mut call = PlannedCall {
        plugin: plugin.into(),
        tool: tool.into(),
        command: None,
        hosts: Vec::new(),
    };
    let mut paths = PlannedPaths::default();
    let summary = match plugin {
        "shell" => {
            let run = args.get("run").and_then(Value::as_str).unwrap_or_default();
            let words = super::shell::split_command(run).map_err(|e| e.to_string())?;
            let program = fill(&words[0], lookup).map_err(|e| e.to_string())?;
            let summary = format!("run `{program}`");
            call.command = Some(program);
            summary
        }
        "http" => {
            let url = text("url")?.unwrap_or_default();
            let parsed = http::parse_url_shape(&url)?;
            let host = parsed
                .host_str()
                .ok_or_else(|| format!("`{url}` has no host"))?
                .to_string();
            let summary = format!("reach `{host}`");
            call.hosts = vec![host];
            summary
        }
        "git" => {
            let repo = text("repo")?.unwrap_or_else(|| workspace.to_string());
            let summary = format!("git {tool} in `{repo}`");
            paths.write = vec![repo];
            summary
        }
        "notify" => "send a notification".to_string(),
        // Thymbra does not read an external plugin's arguments (ADR-018):
        // the plan names the tool, its paths limit the server.
        _ => format!("{plugin}.{tool}"),
    };
    Ok(Plan {
        summary: format!("One more call: {summary}"),
        calls: vec![call],
        paths,
    })
}

/// Why `needs` does not fit `caps`, without the plan's own numbering.
pub fn outside(needs: &Plan, caps: &Capabilities) -> Option<String> {
    let problems: Vec<String> = needs
        .problems(caps)
        .into_iter()
        .map(|p| match p.split_once("): ") {
            Some((_, rest)) if p.starts_with("calls[") => rest.to_string(),
            _ => p,
        })
        .collect();
    (!problems.is_empty()).then(|| problems.join("; "))
}

/// Step 4: a step of the plugin with the call's arguments, for the
/// plugin's own preparation. It keeps the agent step's id and `secrets`. An
/// external plugin's step names the tool.
pub fn as_step(agent_step: &Step, plugin: &str, tool: &str, args: &Map<String, Value>) -> Step {
    let mut step = agent_step.clone();
    step.executor = Executor::Plugin(plugin.into());
    step.capabilities = None;
    step.shell = false;
    step.tool = None;
    step.run = None;
    step.env = IndexMap::new();
    step.with = IndexMap::new();
    if plugin == "shell" {
        step.run = args.get("run").and_then(Value::as_str).map(str::to_string);
        if let Some(Value::Object(env)) = args.get("env") {
            step.env = env
                .iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect();
        }
    } else {
        step.with = args.clone().into_iter().collect();
        if plugin == "git" {
            step.with.insert("action".into(), tool.into());
        }
        if !BUILTIN_PLUGINS.contains(&plugin) {
            step.tool = Some(tool.into());
        }
    }
    step
}

/// A built-in plugin's tools, for `list_plugin_tools`: what an agent may
/// call and the arguments each takes. `None` for an external plugin, whose
/// server lists its own.
pub fn builtin_tools(plugin: &str) -> Option<Vec<ToolInfo>> {
    let text = |d: &str| json!({ "type": "string", "description": d });
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| ToolInfo {
        name: name.into(),
        description: Some(description.into()),
        input_schema: json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }),
        // None only reads: `http.request` may send a `POST`.
        read_only: Some(false),
    };
    let map = |d: &str| json!({ "type": "object", "additionalProperties": { "type": "string" }, "description": d });
    let tools = match plugin {
        "shell" => vec![tool(
            "run",
            "Runs one program, without a shell. Its program must be the plan's `command`",
            json!({
                "run": text("The command line, split into arguments"),
                "env": map("Environment variables; the only place for a secret"),
            }),
            &["run"],
        )],
        "http" => vec![tool(
            "request",
            "Sends one HTTP request to a host of the plan. A status other than 2xx is an error",
            json!({
                "url": text("The URL"),
                "method": text("GET (the default), HEAD, POST, PUT, PATCH, DELETE or OPTIONS"),
                "headers": map("Request headers"),
                "body": { "description": "Text, or JSON sent as JSON" },
            }),
            &["url"],
        )],
        "notify" => vec![tool(
            "send",
            "Shows a notification to the user, or sends it to the workspace's webhook",
            json!({
                "message": text("The message"),
                "title": text("The title; the procedure's by default"),
                "to": { "type": "array", "items": { "enum": ["os", "webhook"] } },
            }),
            &["message"],
        )],
        "git" => {
            let repo = || {
                text(
                    "The repository folder, inside the plan's `paths.write`; the workspace by default",
                )
            };
            vec![
                tool(
                    "commit",
                    "Commits the changes in a repository",
                    json!({
                        "repo": repo(),
                        "message": text("The commit message"),
                        "paths": { "description": "Only these paths: one path or a list" },
                    }),
                    &["message"],
                ),
                tool(
                    "push",
                    "Pushes a repository's branch",
                    json!({
                        "repo": repo(),
                        "remote": text("The remote; the branch's own, else `origin`, by default"),
                        "branch": text("The branch; the current one by default"),
                        "token": text("A token, as `${{ secrets.<name> }}`"),
                        "username": text("The user name for the token"),
                    }),
                    &[],
                ),
            ]
        }
        _ => return None,
    };
    Some(tools)
}

/// The hosts every `http` call of `plan` may reach: the limit of an http
/// call.
pub fn plan_hosts(plan: &Plan) -> Vec<String> {
    plan.calls
        .iter()
        .filter(|c| c.plugin == "http")
        .flat_map(|c| c.hosts.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn args(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn values(r: &Reference) -> Option<String> {
        match r {
            Reference::Input(n) if n == "host" => Some("api.example.com".into()),
            Reference::Secret(n) if n == "token" => Some("s3cret".into()),
            _ => None,
        }
    }

    fn caps() -> Capabilities {
        Capabilities {
            write: vec!["~/notes".into()],
            hosts: vec!["api.example.com".into()],
            plugins: vec!["shell".into(), "http".into(), "git".into()],
            ..Default::default()
        }
    }

    #[test]
    fn the_plugin_must_be_in_the_capabilities() {
        assert_eq!(denied_plugin("http", &caps()), None);
        assert!(
            denied_plugin("notify", &caps())
                .unwrap()
                .contains("`notify`")
        );
    }

    #[test]
    fn tools_and_arguments_are_checked() {
        assert!(check("shell", "run", &args(json!({"run": "ls -l"}))).is_ok());
        let e = check("shell", "exec", &args(json!({}))).unwrap_err();
        assert_eq!(e, "plugin:shell has the tools `run`, not `exec`");
        let e = check("shell", "run", &args(json!({"run": "ls", "shell": true}))).unwrap_err();
        assert!(e.contains("`shell` is not an argument"), "{e}");
        let e = check("shell", "run", &args(json!({"run": "echo 'x"}))).unwrap_err();
        assert!(e.contains("cannot be split"), "{e}");
        let e = check("http", "request", &args(json!({"method": "GET"}))).unwrap_err();
        assert!(e.contains("needs `with.url`"), "{e}");
        let e = check("git", "commit", &args(json!({"action": "push"}))).unwrap_err();
        assert!(e.contains("`action` is the tool"), "{e}");
        let e = check("git", "commit", &args(json!({}))).unwrap_err();
        assert!(e.contains("needs `with.message`"), "{e}");
        // An external plugin's server checks its own arguments.
        assert!(check("weather", "today", &args(json!({"any": [1]}))).is_ok());
        let e = check("weather", " ", &args(json!({}))).unwrap_err();
        assert_eq!(e, "`tool` is empty");
    }

    #[test]
    fn secrets_only_where_the_plugin_uses_them() {
        let token = "${{ secrets.token }}";
        let ok = [
            ("shell", "run", json!({"run": "ls", "env": {"T": token}})),
            (
                "http",
                "request",
                json!({"url": "https://a.b", "headers": {"x": token}}),
            ),
            ("git", "push", json!({"token": token})),
        ];
        for (p, t, a) in ok {
            assert!(check(p, t, &args(a)).is_ok(), "{p}");
        }
        let refused = [
            ("shell", "run", json!({"run": format!("curl {token}")})),
            ("git", "commit", json!({"message": token})),
            ("notify", "send", json!({"message": token})),
            ("weather", "today", json!({"key": {"deep": token}})),
        ];
        for (p, t, a) in refused {
            let e = check(p, t, &args(a)).unwrap_err();
            assert!(e.contains("secrets.token"), "{p}: {e}");
        }
    }

    #[test]
    fn what_a_call_needs_from_the_plan() {
        let shell = needs(
            "shell",
            "run",
            &args(json!({"run": "restic backup ~/Photos"})),
            &values,
            "/ws",
        )
        .unwrap();
        assert_eq!(shell.calls[0].command.as_deref(), Some("restic"));
        let http = needs(
            "http",
            "request",
            &args(json!({"url": "https://${{ inputs.host }}/v1"})),
            &values,
            "/ws",
        )
        .unwrap();
        assert_eq!(http.calls[0].hosts, ["api.example.com"]);
        let git = needs("git", "commit", &args(json!({})), &values, "/ws").unwrap();
        assert_eq!(git.paths.write, ["/ws"]);
        let e = needs(
            "http",
            "request",
            &args(json!({"url": "nope"})),
            &values,
            "/ws",
        );
        assert!(e.is_err());
        // An external plugin's call needs only its tool in the plan.
        let ext = needs(
            "weather",
            "today",
            &args(json!({"city": "x"})),
            &values,
            "/ws",
        )
        .unwrap();
        assert_eq!(ext.summary, "One more call: weather.today");
        assert_eq!(ext.calls[0].tool, "today");
        assert!(ext.paths.is_empty());
    }

    #[test]
    fn built_in_tools_are_listed() {
        let names = |p: &str| -> Vec<String> {
            builtin_tools(p)
                .unwrap()
                .into_iter()
                .map(|t| t.name)
                .collect()
        };
        assert_eq!(names("shell"), ["run"]);
        assert_eq!(names("http"), ["request"]);
        assert_eq!(names("notify"), ["send"]);
        assert_eq!(names("git"), ["commit", "push"]);
        assert_eq!(builtin_tools("weather"), None);
        // Each schema names exactly the arguments `check` takes.
        let push = &builtin_tools("git").unwrap()[1];
        let keys: Vec<&String> = push.input_schema["properties"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(keys, ["repo", "remote", "branch", "token", "username"]);
    }

    #[test]
    fn outside_the_capabilities_or_the_plan() {
        let to = |host: &str| {
            needs(
                "http",
                "request",
                &args(json!({ "url": format!("https://{host}/") })),
                &values,
                "/ws",
            )
            .unwrap()
        };
        assert_eq!(outside(&to("api.example.com"), &caps()), None);
        let e = outside(&to("evil.example.com"), &caps()).unwrap();
        assert_eq!(
            e,
            "host `evil.example.com` is not in the capabilities' `hosts`"
        );

        let plan = Plan::from_value(json!({
            "summary": "s",
            "calls": [{"plugin": "http", "tool": "request", "hosts": ["api.example.com"]}]
        }))
        .unwrap();
        assert!(to("api.example.com").covered_by(&plan));
        assert!(!to("API.example.com.").covered_by(&Plan {
            calls: vec![],
            ..plan.clone()
        }));
        assert_eq!(plan_hosts(&plan), ["api.example.com"]);
    }

    #[test]
    fn a_step_for_the_plugin() {
        let agent = Step {
            id: "sum".into(),
            title: "Sum".into(),
            line: 1,
            description: "Sum it up".into(),
            executor: Executor::Agent,
            approval: Default::default(),
            when: None,
            on_failure: Default::default(),
            timeout: None,
            idempotent: None,
            retry: None,
            capabilities: Some(caps()),
            secrets: vec!["token".into()],
            env: IndexMap::new(),
            choice: None,
            remind_after: None,
            run: None,
            shell: false,
            tool: None,
            with: IndexMap::new(),
        };
        let shell = as_step(
            &agent,
            "shell",
            "run",
            &args(json!({"run": "ls", "env": {"A": "1"}})),
        );
        assert_eq!(shell.executor, Executor::Plugin("shell".into()));
        assert_eq!(shell.run.as_deref(), Some("ls"));
        assert_eq!(shell.env["A"], "1");
        assert_eq!(shell.secrets, ["token"]);
        let git = as_step(&agent, "git", "push", &args(json!({"remote": "origin"})));
        assert_eq!(git.with["action"], "push");
        assert_eq!(git.with["remote"], "origin");
        assert_eq!(git.tool, None);
        let ext = as_step(&agent, "weather", "today", &args(json!({"city": "x"})));
        assert_eq!(ext.tool.as_deref(), Some("today"));
        assert_eq!(ext.with["city"], "x");
    }
}

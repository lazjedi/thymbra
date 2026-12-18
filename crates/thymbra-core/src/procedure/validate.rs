//! Turns a procedure file into a [`Procedure`], collecting every error and
//! warning on the way (`docs/spec/procedure-format.md`, *Validation errors*).
//!
//! The order is: frontmatter delimiters → frontmatter YAML → Markdown
//! structure → each step block's YAML → frontmatter rules → step rules. The
//! checks keep going after an error so that one run reports as much as it can.

use std::collections::BTreeSet;
use std::path::Path;

use indexmap::IndexMap;
use serde_saphyr::Spanned;

use super::markdown::{self, Problem, StepSection};
use super::model::*;
use super::raw::{RawCapabilities, RawFrontmatter, RawStep};
use super::{Parsed, ValidationContext};
use crate::condition;
use crate::diagnostics::Diagnostics;
use crate::interp::{self, Reference, Template};
use crate::schedule::Schedule;
use crate::text::{self, FRONTMATTER_FIRST_LINE, FrontmatterError, key_line};
use crate::workspace::DefaultsOverride;

pub(super) fn run(file: &Path, src: &str, ctx: &ValidationContext) -> Parsed {
    let mut d = Diagnostics::new(file);
    let src = text::strip_bom(src);

    let split = match text::split_frontmatter(src) {
        Ok(split) => split,
        Err(e) => {
            let msg = match e {
                FrontmatterError::Missing => {
                    "a procedure file must start with YAML frontmatter: a `---` line, `thymbra: 1`, `id: …`, and a closing `---` line"
                }
                FrontmatterError::Unclosed => "the frontmatter has no closing `---` line",
            };
            d.error(Some(1), "", msg);
            return Parsed {
                declared_id: None,
                procedure: None,
                diagnostics: d.into_vec(),
            };
        }
    };

    let front = if split.yaml.trim().is_empty() {
        d.error(
            Some(1),
            "",
            "the frontmatter is empty; it needs at least `thymbra: 1` and `id:`",
        );
        None
    } else {
        match serde_saphyr::from_str::<RawFrontmatter>(split.yaml) {
            Ok(raw) => Some(raw),
            Err(e) => {
                yaml_error(&mut d, &e, split.yaml, FRONTMATTER_FIRST_LINE, "");
                None
            }
        }
    };

    let structure = markdown::read(split.body, split.body_first_line);
    report_structure(&mut d, &structure.problems);

    // Parse every step block, so that YAML errors are reported even when the
    // frontmatter is broken.
    let blocks: Vec<(StepSection, Option<RawStep>)> = structure
        .steps
        .into_iter()
        .map(|section| {
            let first_line = section.block.fence_line + 1;
            let raw = if section.block.yaml.trim().is_empty() {
                d.error(
                    Some(section.block.fence_line),
                    "",
                    "the step block is empty; it needs at least `id:`",
                );
                None
            } else {
                match serde_saphyr::from_str::<RawStep>(&section.block.yaml) {
                    Ok(raw) => Some(raw),
                    Err(e) => {
                        let prefix = loose_id(&section.block.yaml)
                            .map_or_else(String::new, |id| format!("steps.{id}."));
                        yaml_error(&mut d, &e, &section.block.yaml, first_line, &prefix);
                        None
                    }
                }
            };
            (section, raw)
        })
        .collect();

    let declared_id = front
        .as_ref()
        .and_then(|f| f.id.as_ref())
        .map(|id| id.value.clone());
    let Some(front) = front else {
        return Parsed {
            declared_id,
            procedure: None,
            diagnostics: d.into_vec(),
        };
    };

    let front = check_frontmatter(&mut d, front);
    let steps = check_steps(&mut d, &front, blocks, ctx);

    let procedure = (!d.has_errors()).then(|| {
        let id = front.id.clone().unwrap_or_default();
        Procedure {
            title: front
                .title
                .or(structure.title)
                .unwrap_or_else(|| id.clone()),
            id,
            schedule: front.schedule,
            tz: front.tz,
            missed: front.missed,
            overlap: front.overlap,
            plan_approval: front.plan_approval,
            inputs: front.inputs,
            capabilities: front.capabilities,
            defaults: front.defaults,
            steps,
        }
    });
    Parsed {
        declared_id,
        procedure,
        diagnostics: d.into_vec(),
    }
}

// ---------------------------------------------------------------------------
// YAML errors

/// Reports a YAML error. `first_line` is the file line of the YAML's line 1.
/// The field is the key on the error's line, after `field_prefix` (e.g.
/// `steps.backup.`).
fn yaml_error(
    d: &mut Diagnostics,
    e: &serde_saphyr::Error,
    yaml: &str,
    first_line: u64,
    field_prefix: &str,
) {
    let yaml_line = e.location().map(|l| l.line()).filter(|&l| l > 0);
    let source_line = yaml_line.and_then(|l| yaml.lines().nth(l as usize - 1));
    let field = source_line
        .and_then(|l| l.split_once(':'))
        .map(|(key, _)| key.trim().trim_start_matches("- "))
        .filter(|key| {
            !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
        .map_or_else(String::new, |key| format!("{field_prefix}{key}"));
    let message = format!("YAML: {}", text::yaml_message(e));
    let diag = d.error(yaml_line.map(|l| l + first_line - 1), &field, message);
    if let Some(hint) = source_line.and_then(yaml_hint) {
        diag.hint(hint);
    }
}

/// Advice for the YAML pitfalls a procedure author is likely to hit
/// (`docs/spec/procedure-format.md`, *YAML note*).
fn yaml_hint(line: &str) -> Option<&'static str> {
    let (_, value) = line.split_once(':')?;
    let value = value.trim_start();
    // Quoted values and flow collections (`{…}`, `[…]`) may contain `: `.
    let quoted = value.starts_with(['"', '\'', '{', '[']);
    if value.starts_with('!') {
        Some("YAML reads a leading `!` as a tag; quote the value, e.g. `when: '!inputs.dry_run'`")
    } else if value.starts_with('*') {
        Some(
            "YAML reads a leading `*` as an alias; quote the value, e.g. `schedule: \"* * * * *\"`",
        )
    } else if !quoted && value.contains(": ") {
        Some("YAML reads `: ` inside a plain value as a mapping; quote the whole value")
    } else {
        None
    }
}

fn report_structure(d: &mut Diagnostics, problems: &[Problem]) {
    for p in problems {
        match p {
            Problem::BlockWithoutHeading { line } => {
                d.error(
                    Some(*line),
                    "",
                    "a `step` block needs a `##` heading above it",
                );
            }
            Problem::ExtraBlock { line, heading_line } => {
                d.error(
                    Some(*line),
                    "",
                    format!("more than one `step` block under the heading on line {heading_line}; each step needs its own `##` heading"),
                );
            }
            Problem::Unclosed { line } => {
                d.error(Some(*line), "", "the `step` block has no closing fence");
            }
            Problem::LookalikeTag { line, tag } => {
                d.warning(
                    Some(*line),
                    "",
                    format!("a code block tagged `{tag}` is not read as a step; write ```step for a step"),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Frontmatter

/// The frontmatter after its own checks. Invalid values are left out so the
/// step checks can still run.
struct Front {
    id: Option<String>,
    title: Option<String>,
    schedule: Option<Schedule>,
    tz: Option<String>,
    missed: Missed,
    overlap: Overlap,
    plan_approval: PlanApproval,
    inputs: IndexMap<String, InputDef>,
    capabilities: Capabilities,
    defaults: DefaultsOverride,
}

/// File line of a frontmatter value.
fn fm_line<T>(s: &Spanned<T>) -> u64 {
    s.referenced.line() + FRONTMATTER_FIRST_LINE - 1
}

fn check_frontmatter(d: &mut Diagnostics, raw: RawFrontmatter) -> Front {
    match &raw.thymbra {
        None => {
            d.error(
                Some(1),
                "thymbra",
                "missing format version; add `thymbra: 1`",
            );
        }
        Some(v) if v.value != FORMAT_VERSION => {
            d.error(
                Some(fm_line(v)),
                "thymbra",
                format!(
                    "unsupported format version {}; this core reads version {FORMAT_VERSION}",
                    v.value
                ),
            );
        }
        Some(_) => {}
    }

    let id = match &raw.id {
        None => {
            d.error(Some(1), "id", "missing `id:`; it names the procedure and links its run history (it is never taken from the file name)");
            None
        }
        Some(id) if !is_procedure_id(&id.value) => {
            d.error(
                Some(fm_line(id)),
                "id",
                format!("invalid id `{}`: use lowercase letters, digits and `-`, starting with a letter or digit, at most 64 characters", id.value),
            );
            None
        }
        Some(id) => Some(id.value.clone()),
    };

    let schedule = raw
        .schedule
        .as_ref()
        .and_then(|s| match s.value.parse::<Schedule>() {
            Ok(schedule) => {
                if let Schedule::Cron(c) = &schedule
                    && !c.can_fire()
                {
                    d.warning(
                        Some(fm_line(s)),
                        "schedule",
                        format!("`{}` can never fire: no date matches it", s.value),
                    );
                }
                Some(schedule)
            }
            Err(e) => {
                d.error(Some(fm_line(s)), "schedule", e.to_string());
                None
            }
        });

    let tz = raw
        .tz
        .as_ref()
        .and_then(|tz| match jiff::tz::TimeZone::get(&tz.value) {
            Ok(_) => Some(tz.value.clone()),
            Err(_) => {
                d.error(
                    Some(fm_line(tz)),
                    "tz",
                    format!(
                        "unknown time zone `{}`: use an IANA id such as `Europe/Istanbul` or `UTC`",
                        tz.value
                    ),
                );
                None
            }
        });
    if let (Some(s), None) = (&raw.schedule, &raw.tz) {
        d.error(
            Some(fm_line(s)),
            "tz",
            "`schedule` needs `tz`, an IANA time zone id such as `Europe/Istanbul`; there is no fallback to the system time zone",
        );
    }

    let scheduled = raw.schedule.is_some();
    let mut inputs = IndexMap::new();
    for (name, input) in raw.inputs {
        let line = Some(fm_line(&input));
        let field = format!("inputs.{name}");
        if !is_cel_identifier(&name) {
            d.warning(
                line,
                &field,
                format!("`{name}` is not a plain identifier; `when:` can only read it as `inputs[\"{name}\"]`"),
            );
        }
        let def = input.value;
        if let Some(value) = &def.default
            && !def.ty.accepts(value)
        {
            let diag = d.error(
                line,
                &format!("{field}.default"),
                format!("the default must be a {}", def.ty),
            );
            if def.ty == InputType::String {
                diag.hint("quote the value to make it a string, e.g. `default: \"2024\"`");
            }
        }
        if scheduled && def.default.is_none() {
            d.error(
                line,
                &field,
                "a procedure with `schedule` needs a `default` for every input: nobody supplies inputs to a scheduled run",
            );
        }
        inputs.insert(
            name,
            InputDef {
                ty: def.ty,
                default: def.default,
            },
        );
    }

    let capabilities =
        check_capabilities(d, &raw.capabilities, "capabilities", FRONTMATTER_FIRST_LINE);

    Front {
        id,
        title: raw.title,
        schedule,
        tz,
        missed: raw.missed,
        overlap: raw.overlap,
        plan_approval: raw.plan_approval,
        inputs,
        capabilities,
        defaults: raw.defaults,
    }
}

/// Checks the entries of a `capabilities` block and turns it into plain lists.
/// `first_line` is the file line of the YAML's line 1.
fn check_capabilities(
    d: &mut Diagnostics,
    raw: &RawCapabilities,
    field: &str,
    first_line: u64,
) -> Capabilities {
    let mut list = |name: &str, items: &[Spanned<String>]| -> Vec<String> {
        for item in items {
            let line = Some(item.referenced.line() + first_line - 1);
            let field = format!("{field}.{name}");
            if item.value.trim().is_empty() {
                d.error(line, &field, "empty entry");
            } else if name == "hosts" && (item.value.contains("://") || item.value.contains('/')) {
                d.error(
                    line,
                    &field,
                    format!(
                        "`{}` is not a host name; write only the host, e.g. `api.github.com`",
                        item.value
                    ),
                );
            }
        }
        items.iter().map(|s| s.value.clone()).collect()
    };
    Capabilities {
        read: list("read", &raw.read),
        write: list("write", &raw.write),
        hosts: list("hosts", &raw.hosts),
        plugins: list("plugins", &raw.plugins),
        secrets: list("secrets", &raw.secrets),
    }
}

/// CEL identifiers: `[A-Za-z_][A-Za-z0-9_]*`.
fn is_cel_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

// ---------------------------------------------------------------------------
// Steps

/// The procedure-wide facts every step is checked against.
struct StepScope<'a> {
    front: &'a Front,
    ctx: &'a ValidationContext,
    /// Every step id in file order, for "comes later" messages.
    all_ids: Vec<String>,
}

fn check_steps(
    d: &mut Diagnostics,
    front: &Front,
    blocks: Vec<(StepSection, Option<RawStep>)>,
    ctx: &ValidationContext,
) -> Vec<Step> {
    let all_ids = blocks
        .iter()
        .filter_map(|(section, raw)| match raw {
            Some(raw) => raw.id.as_ref().map(|id| id.value.clone()),
            // Unparsable block: find its id by hand, so later references to it
            // are not reported as unknown on top of the YAML error.
            None => loose_id(&section.block.yaml),
        })
        .collect();
    let scope = StepScope {
        front,
        ctx,
        all_ids,
    };

    let mut steps = Vec::new();
    // Ids above the current step, with the line where each was defined.
    let mut earlier: IndexMap<String, u64> = IndexMap::new();
    for (section, raw) in blocks {
        let Some(raw) = raw else {
            if let Some(id) = loose_id(&section.block.yaml) {
                earlier.entry(id).or_insert(section.block.fence_line);
            }
            continue;
        };
        if let Some(step) = check_step(d, &scope, &earlier, section, raw) {
            earlier.entry(step.id.clone()).or_insert(step.line);
            steps.push(step);
        }
    }
    steps
}

/// The value of a top-level `id:` line, read without a YAML parser.
fn loose_id(yaml: &str) -> Option<String> {
    let line = text::line_spans(yaml).find_map(|(_, l)| l.strip_prefix("id:"))?;
    let id = line.trim().trim_matches(['"', '\'']);
    (!id.is_empty()).then(|| id.to_string())
}

/// Checks one step; returns it when its id is usable (other errors are
/// recorded in `d` and make the whole procedure invalid anyway).
fn check_step(
    d: &mut Diagnostics,
    scope: &StepScope<'_>,
    earlier: &IndexMap<String, u64>,
    section: StepSection,
    raw: RawStep,
) -> Option<Step> {
    let yaml = &section.block.yaml;
    let first_line = section.block.fence_line + 1;
    let at = |l: u64| Some(l + first_line - 1);
    let line_of = |key: &str| {
        key_line(yaml, key)
            .and_then(at)
            .or(Some(section.block.fence_line))
    };

    // id
    let Some(id_spanned) = &raw.id else {
        d.error(
            Some(section.block.fence_line),
            "id",
            "the step block has no `id:`",
        );
        return None;
    };
    let id = id_spanned.value.clone();
    let id_line = at(id_spanned.referenced.line());
    let f = |name: &str| format!("steps.{id}.{name}");
    if !is_step_id(&id) {
        d.error(
            id_line,
            "id",
            format!("invalid step id `{id}`: use lowercase letters, digits, `-` and `_`, starting with a letter or digit, at most 64 characters"),
        );
    }
    if let Some(first) = earlier.get(&id) {
        d.error(
            id_line,
            &f("id"),
            format!("duplicate step id `{id}`; it is already used on line {first}"),
        );
        return None;
    }

    // executor
    let executor = raw
        .executor
        .as_ref()
        .map(|e| e.value.clone())
        .unwrap_or_default();
    let executor_line = raw
        .executor
        .as_ref()
        .map(|e| e.referenced.line())
        .and_then(at);
    if let Executor::Plugin(pid) = &executor {
        if scope.ctx.check_installed && !scope.ctx.plugins.contains(pid) {
            d.error(
                executor_line,
                &f("executor"),
                format!("plugin `{pid}` is not installed: it is not built in and there is no plugins/{pid}/thymbra-plugin.toml"),
            );
        }
        if !scope.front.capabilities.plugins.contains(pid) {
            d.error(
                executor_line,
                &f("executor"),
                format!("plugin `{pid}` is not in the procedure's `capabilities.plugins`"),
            )
            .hint(format!(
                "add it to the frontmatter: `capabilities: {{ plugins: [{pid}] }}`"
            ));
        }
    }

    // Fields that do not apply to this executor.
    for field in raw.set_fields() {
        if !applies(&executor, field) {
            d.error(
                line_of(field),
                &f(field),
                format!("`{field}` does not apply to {executor} steps"),
            );
        }
    }
    if executor.is_plugin("shell") && raw.run.is_none() {
        d.error(
            Some(section.block.fence_line),
            &f("run"),
            "a plugin:shell step needs `run`, the command line",
        );
    }
    if executor.is_external_plugin() && raw.tool.is_none() {
        d.error(
            Some(section.block.fence_line),
            &f("tool"),
            "a step with an external plugin needs `tool`, the MCP tool to call",
        );
    }
    for (name, value) in [("timeout", raw.timeout), ("remind_after", raw.remind_after)] {
        if value.is_some_and(|v| v.is_zero()) {
            d.error(line_of(name), &f(name), "must be greater than 0");
        }
    }
    if let Some(choice) = &raw.choice {
        if choice.is_empty() {
            d.error(
                line_of("choice"),
                &f("choice"),
                "`choice` needs at least one option",
            );
        }
        let mut seen = BTreeSet::new();
        for c in choice {
            if !seen.insert(&c.value) {
                d.error(
                    at(c.referenced.line()),
                    &f("choice"),
                    format!("option `{}` appears twice", c.value),
                );
            }
        }
    }

    // when
    if let Some(when) = &raw.when {
        check_when(
            d,
            scope,
            earlier,
            &id,
            &f("when"),
            at(when.referenced.line()),
            &when.value,
        );
    }

    // capabilities and secrets against the procedure ceiling
    let ceiling = &scope.front.capabilities;
    let capabilities = raw.capabilities.as_ref().map(|c| {
        let caps = check_capabilities(d, c, &f("capabilities"), first_line);
        check_narrower(d, c, ceiling, &f("capabilities"), first_line);
        caps
    });
    let allowed_secrets = capabilities
        .as_ref()
        .map_or(&ceiling.secrets, |c| &c.secrets);
    for s in &raw.secrets {
        if !allowed_secrets.contains(&s.value) {
            d.error(
                at(s.referenced.line()),
                &f("secrets"),
                format!("secret `{}` is not in the capabilities' `secrets`", s.value),
            );
        }
    }
    let step_secrets: Vec<String> = raw.secrets.iter().map(|s| s.value.clone()).collect();

    // An external plugin's manifest: readable, and its secrets granted.
    if let (true, Executor::Plugin(pid)) = (scope.ctx.check_installed, &executor) {
        match scope.ctx.manifests.get(pid) {
            Some(Err(e)) => {
                d.error(
                    executor_line,
                    &f("executor"),
                    format!("plugin `{pid}` cannot be used: {e}"),
                );
            }
            Some(Ok(needed)) => {
                for s in needed.iter().filter(|s| !step_secrets.contains(s)) {
                    d.error(
                        executor_line,
                        &f("secrets"),
                        format!("plugin `{pid}` needs secret `{s}`, which is not in the step's `secrets`"),
                    )
                    .hint(format!("its manifest lists it; add `secrets: [{s}]` to the step"));
                }
            }
            None => {}
        }
    }

    // ${{ … }} references
    let refs = RefScope {
        scope,
        earlier,
        step: &id,
        secrets: &step_secrets,
    };
    let shell = raw.shell.unwrap_or(false);
    if let Some(run) = &raw.run {
        let line = at(run.referenced.line());
        if shell {
            // With a shell nothing may be substituted into the command text.
            let t = Template::parse(&run.value);
            if t.as_ref().map_or(true, Template::has_refs) {
                d.error(line, &f("run"), "`${{ … }}` is not allowed in `run` with `shell: true`")
                    .hint("pass values through `env` and use `$NAME` in the command (`%NAME%` on Windows)");
            }
        } else {
            refs.template(d, line, &f("run"), &run.value, Some(NO_SECRETS_IN_RUN));
            if let Err(e) = crate::plugins::shell::split_command(&run.value) {
                d.error(line, &f("run"), e.to_string()).hint(
                    "quote with ' or \", and write Windows paths with `/` or in single quotes: backslashes escape",
                );
            }
        }
    }
    for (name, value) in &raw.env {
        refs.template(
            d,
            at(value.referenced.line()),
            &format!("{}.{name}", f("env")),
            &value.value,
            None,
        );
    }
    // Built-in plugins use secrets in `with` themselves; external plugins get
    // secrets only through their manifest's `secret_env` (ADR-015). A
    // notification is shown and sent away, so it never holds one; in a git
    // step only `token` may: anything else ends up in the repository.
    let with_secrets = |name: &str| {
        if executor.is_external_plugin() {
            Some(NO_SECRETS_IN_EXTERNAL_WITH)
        } else if executor.is_plugin("notify") {
            Some(NO_SECRETS_IN_NOTIFY)
        } else if executor.is_plugin("git") && name != "token" {
            Some(NO_SECRETS_IN_GIT)
        } else {
            None
        }
    };
    for (name, value) in &raw.with {
        let line = at(value.referenced.line());
        for s in interp::strings_in(&value.value) {
            refs.template(
                d,
                line,
                &format!("{}.{name}", f("with")),
                s,
                with_secrets(name),
            );
        }
    }
    // The built-in plugins' arguments.
    let with: IndexMap<String, serde_json::Value> = raw
        .with
        .iter()
        .map(|(k, v)| (k.clone(), v.value.clone()))
        .collect();
    let problems = match executor.plugin_id() {
        Some("http") => {
            let hosts = capabilities.as_ref().map_or(&ceiling.hosts, |c| &c.hosts);
            crate::plugins::http::check_with(&with, hosts)
        }
        Some("notify") => crate::plugins::notify::check_with(&with),
        Some("git") => {
            let write = capabilities.as_ref().map_or(&ceiling.write, |c| &c.write);
            crate::plugins::git::check_with(&with, write)
        }
        _ => Vec::new(),
    };
    for p in problems {
        let (line, field) = match &p.key {
            Some(k) => (
                raw.with
                    .get(k)
                    .map(|v| v.referenced.line())
                    .and_then(at)
                    .or_else(|| line_of("with")),
                format!("{}.{k}", f("with")),
            ),
            None => (line_of("with"), f("with")),
        };
        d.error(line, &field, p.message);
    }
    // Every description may use `${{ … }}`: the UI shows it filled in, and
    // an agent gets it as its task. Both are read by someone, so no secrets.
    refs.template(
        d,
        Some(section.heading_line),
        &f("description"),
        &section.description,
        Some(if executor == Executor::Agent {
            NO_SECRETS_FOR_AGENTS
        } else {
            NO_SECRETS_IN_DESCRIPTIONS
        }),
    );

    let step = Step {
        id,
        title: section.heading,
        line: section.heading_line,
        description: section.description,
        executor,
        approval: raw.approval,
        when: raw.when.map(|w| w.value),
        on_failure: raw.on_failure,
        timeout: raw.timeout,
        idempotent: raw.idempotent,
        retry: raw.retry,
        capabilities,
        secrets: step_secrets,
        env: raw.env.into_iter().map(|(k, v)| (k, v.value)).collect(),
        choice: raw.choice.map(|c| c.into_iter().map(|s| s.value).collect()),
        remind_after: raw.remind_after,
        run: raw.run.map(|r| r.value),
        shell,
        tool: raw.tool.map(|t| t.value),
        with,
    };
    if step.retry.is_some_and(|r| r.get() > 1) && step.idempotent_known() == Some(false) {
        d.warning(
            line_of("retry"),
            &format!("steps.{}.retry", step.id),
            "`retry` has no effect: the step is not idempotent, and only `idempotent: true` steps are retried automatically",
        );
    }
    Some(step)
}

/// Which fields apply to which executor (the *Applies to* column of the spec).
/// Fields not listed apply to every step.
fn applies(executor: &Executor, field: &str) -> bool {
    let plugin = executor.plugin_id().is_some();
    let shell = executor.is_plugin("shell");
    let external = executor.is_external_plugin();
    match field {
        "choice" | "remind_after" => *executor == Executor::Human,
        "idempotent" | "retry" | "capabilities" => plugin || *executor == Executor::Agent,
        // A notification never holds secrets. `http` and `notify` start no
        // program; `git` is started by the core, with its own environment.
        // An agent's calls of built-in plugins may use the step's secrets
        // (ADR-018), which the core fills in itself.
        "secrets" => (plugin && !executor.is_plugin("notify")) || *executor == Executor::Agent,
        "env" => shell || external,
        "run" | "shell" => shell,
        "tool" => external,
        "with" => plugin && !shell,
        _ => true,
    }
}

/// One capability list to compare: name, the step's entries, the ceiling's
/// entries, and whether entries are paths.
type CapList<'a> = (&'a str, &'a [Spanned<String>], &'a [String], bool);

/// A step's `capabilities` may narrow the procedure's, never widen them
/// (ADR-004). Paths may name a sub-folder of a ceiling path.
fn check_narrower(
    d: &mut Diagnostics,
    step: &RawCapabilities,
    ceiling: &Capabilities,
    field: &str,
    first_line: u64,
) {
    let lists: [CapList<'_>; 5] = [
        ("read", &step.read, &ceiling.read, true),
        ("write", &step.write, &ceiling.write, true),
        ("hosts", &step.hosts, &ceiling.hosts, false),
        ("plugins", &step.plugins, &ceiling.plugins, false),
        ("secrets", &step.secrets, &ceiling.secrets, false),
    ];
    for (name, items, allowed, is_path) in lists {
        for item in items {
            let ok = if is_path {
                allowed.iter().any(|c| path_within(&item.value, c))
            } else {
                allowed.contains(&item.value)
            };
            if !ok {
                d.error(
                    Some(item.referenced.line() + first_line - 1),
                    &format!("{field}.{name}"),
                    format!("`{}` is wider than the procedure's `capabilities.{name}`; a step may only narrow them", item.value),
                );
            }
        }
    }
}

fn check_when(
    d: &mut Diagnostics,
    scope: &StepScope<'_>,
    earlier: &IndexMap<String, u64>,
    step: &str,
    field: &str,
    line: Option<u64>,
    source: &str,
) {
    let refs = match condition::analyze(source) {
        Ok(refs) => refs,
        Err(e) => {
            d.error(line, field, e.to_string());
            return;
        }
    };
    for name in &refs.unknown {
        d.error(
            line,
            field,
            format!("unknown name `{name}`; a condition can read `inputs.<name>` and `steps.<id>`"),
        );
    }
    for name in &refs.inputs {
        if !scope.front.inputs.contains_key(name) {
            d.error(line, field, format!("unknown input `{name}`"));
        }
    }
    for id in &refs.steps {
        if let Some(msg) = step_ref_problem(scope, earlier, step, id) {
            d.error(line, field, msg);
        }
    }
    for (id, part) in &refs.step_fields {
        if part != "status" && part != "outputs" {
            d.error(
                line,
                field,
                format!("`steps.{id}.{part}`: a step has `status` and `outputs`"),
            );
        }
    }
}

/// Why `step` may not read step `id`, or `None` when it may.
fn step_ref_problem(
    scope: &StepScope<'_>,
    earlier: &IndexMap<String, u64>,
    step: &str,
    id: &str,
) -> Option<String> {
    if earlier.contains_key(id) {
        None
    } else if id == step {
        Some(format!(
            "step `{id}` cannot read itself; only steps above it"
        ))
    } else if scope.all_ids.iter().any(|s| s == id) {
        Some(format!(
            "step `{id}` comes later; only steps above this one can be read"
        ))
    } else {
        Some(format!("unknown step `{id}`"))
    }
}

const NO_SECRETS_IN_RUN: &str = "a secret cannot go into `run`: command-line arguments are visible in the process list; pass it through `env`";
const NO_SECRETS_IN_EXTERNAL_WITH: &str =
    "an external plugin gets secrets only through its manifest's `secret_env`, not through `with`";
const NO_SECRETS_FOR_AGENTS: &str = "an agent's task text never contains secrets";
const NO_SECRETS_IN_DESCRIPTIONS: &str =
    "a step's description is shown on screen, so it never holds a secret";
const NO_SECRETS_IN_NOTIFY: &str =
    "a notification is shown on screen, sent to the webhook and logged, so it never holds a secret";
const NO_SECRETS_IN_GIT: &str = "in a plugin:git step only `token` may hold a secret: the other arguments end up in the repository or its log";

/// Checks `${{ … }}` references in one field of one step.
struct RefScope<'a> {
    scope: &'a StepScope<'a>,
    earlier: &'a IndexMap<String, u64>,
    step: &'a str,
    /// The step's `secrets` list.
    secrets: &'a [String],
}

impl RefScope<'_> {
    /// Parses `value` and checks each reference. `secrets_denied` is the reason
    /// `secrets.*` may not appear in this field, or `None` when it may
    /// (ADR-015). Returns the template when it parses.
    fn template(
        &self,
        d: &mut Diagnostics,
        line: Option<u64>,
        field: &str,
        value: &str,
        secrets_denied: Option<&str>,
    ) -> Option<Template> {
        let template = match Template::parse(value) {
            Ok(t) => t,
            Err(e) => {
                d.error(line, field, e.to_string())
                    .hint("write `$${{` for a literal `${{`");
                return None;
            }
        };
        for r in template.refs() {
            match r {
                Reference::Input(name) if !self.scope.front.inputs.contains_key(name) => {
                    d.error(
                        line,
                        field,
                        format!("`${{{{ {r} }}}}`: unknown input `{name}`"),
                    );
                }
                Reference::StepOutput { step, .. } => {
                    if let Some(msg) = step_ref_problem(self.scope, self.earlier, self.step, step) {
                        d.error(line, field, format!("`${{{{ {r} }}}}`: {msg}"));
                    }
                }
                Reference::Secret(name) => {
                    if let Some(reason) = secrets_denied {
                        d.error(line, field, format!("`${{{{ {r} }}}}`: {reason}"));
                    } else if !self.secrets.contains(name) {
                        d.error(
                            line,
                            field,
                            format!(
                                "`${{{{ {r} }}}}`: secret `{name}` is not in this step's `secrets`"
                            ),
                        );
                    }
                }
                _ => {}
            }
        }
        Some(template)
    }
}

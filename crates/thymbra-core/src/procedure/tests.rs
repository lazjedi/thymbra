//! Procedure parsing and validation, case by case. Line numbers in the
//! assertions are lines of the test source, counted from 1.

use std::path::Path;

use super::*;
use crate::diagnostics::{Diagnostic, Severity};
use crate::duration::Duration;
use crate::schedule::Schedule;

fn parse_src(src: &str) -> Parsed {
    parse(
        Path::new("procedures/t.md"),
        src,
        &ValidationContext::default(),
    )
}

fn valid(src: &str) -> Procedure {
    let parsed = parse_src(src);
    let errors: Vec<String> = parsed
        .diagnostics
        .iter()
        .map(Diagnostic::to_string)
        .collect();
    parsed
        .procedure
        .unwrap_or_else(|| panic!("invalid:\n{}", errors.join("\n")))
}

fn errors(src: &str) -> Vec<Diagnostic> {
    let parsed = parse_src(src);
    assert!(
        parsed.procedure.is_none(),
        "expected errors, got a valid procedure"
    );
    parsed
        .diagnostics
        .into_iter()
        .filter(Diagnostic::is_error)
        .collect()
}

fn warnings(src: &str) -> Vec<Diagnostic> {
    parse_src(src)
        .diagnostics
        .into_iter()
        .filter(|d| d.severity == Severity::Warning)
        .collect()
}

/// Asserts there is an error on `line` for `field` whose message contains `text`.
#[track_caller]
fn assert_error(src: &str, line: u64, field: &str, text: &str) {
    let errs = errors(src);
    let found = errs.iter().any(|d| {
        d.line == Some(line)
            && d.field.as_deref().unwrap_or("") == field
            && d.message.contains(text)
    });
    let all: Vec<String> = errs.iter().map(Diagnostic::to_string).collect();
    assert!(
        found,
        "no error at line {line} for `{field}` containing {text:?}; got:\n{}",
        all.join("\n")
    );
}

/// A procedure with the given extra frontmatter lines and body.
fn doc(front: &str, body: &str) -> String {
    format!("---\nthymbra: 1\nid: t\n{front}---\n{body}")
}

/// One `##` step with the given block YAML. The block's YAML starts on
/// line 4 + (lines in `front`) + 3.
fn one_step(front: &str, yaml: &str) -> String {
    doc(front, &format!("## Step\n\n```step\n{yaml}```\n"))
}

// ---------------------------------------------------------------------------
// Whole files

const HELLO: &str = r#"---
thymbra: 1
id: hello
schedule: every 1m
tz: UTC
inputs:
  name: {type: string, default: world}
capabilities:
  plugins: [shell]
---
# Hello

## Say hello

```step
id: greet
executor: plugin:shell
run: echo "hello ${{ inputs.name }}"
```

## Confirm

```step
id: confirm
executor: human
choice: [OK, Not OK]
```
"#;

#[test]
fn walking_skeleton_procedure() {
    let p = valid(HELLO);
    assert_eq!(p.id, "hello");
    assert_eq!(p.title, "Hello");
    assert_eq!(p.schedule, Some(Schedule::Every(Duration::from_secs(60))));
    assert_eq!(p.tz.as_deref(), Some("UTC"));
    assert_eq!(p.missed, Missed::Once);
    assert_eq!(p.overlap, Overlap::Skip);
    assert_eq!(p.inputs["name"].ty, InputType::String);
    assert_eq!(p.inputs["name"].default, Some(serde_json::json!("world")));
    assert_eq!(p.capabilities.plugins, ["shell"]);

    let [greet, confirm] = &p.steps[..] else {
        panic!("{:?}", p.steps)
    };
    assert_eq!(greet.id, "greet");
    assert_eq!(greet.title, "Say hello");
    assert_eq!(greet.line, 13);
    assert_eq!(greet.executor, Executor::Plugin("shell".into()));
    assert_eq!(
        greet.run.as_deref(),
        Some(r#"echo "hello ${{ inputs.name }}""#)
    );
    assert!(!greet.shell);
    assert_eq!(greet.idempotent_known(), Some(false));
    assert_eq!(confirm.executor, Executor::Human);
    assert_eq!(
        confirm.choice.as_deref(),
        Some(&["OK".to_string(), "Not OK".to_string()][..])
    );
    assert_eq!(confirm.approval, Approval::None);
    assert_eq!(confirm.on_failure, OnFailure::Stop);
}

#[test]
fn walking_skeleton_without_tz() {
    let src = HELLO.replace("tz: UTC\n", "");
    assert_error(&src, 4, "tz", "`schedule` needs `tz`");
}

const SPEC_EXAMPLE: &str = r#"---
thymbra: 1
id: weekly-photo-backup
schedule: "0 9 * * MON"
tz: Europe/Istanbul
capabilities:
  read: [~/Photos]
  write: [/mnt/backup]
  plugins: [shell, notify]
---
# Weekly photo backup

## Check free space

```step
id: disk
executor: plugin:shell
run: df -h /mnt/backup
```

## Approve the backup

```step
id: approve
executor: human
choice: [Approve, Skip]
```

Approve if the disk is below 90%.

## Run the backup

```step
id: backup
when: steps.approve.outputs.choice == "Approve"
executor: plugin:shell
run: restic backup ~/Photos
timeout: 2h
```

## Notify

```step
id: done
executor: plugin:notify
with:
  message: Weekly backup finished
```
"#;

#[test]
fn spec_full_example() {
    let p = valid(SPEC_EXAMPLE);
    assert!(warnings(SPEC_EXAMPLE).is_empty());
    assert_eq!(p.title, "Weekly photo backup");
    assert!(matches!(p.schedule, Some(Schedule::Cron(_))));
    let ids: Vec<&str> = p.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["disk", "approve", "backup", "done"]);
    assert_eq!(p.steps[1].description, "Approve if the disk is below 90%.");
    assert_eq!(
        p.steps[2].when.as_deref(),
        Some(r#"steps.approve.outputs.choice == "Approve""#)
    );
    assert_eq!(p.steps[2].timeout, Some(Duration::from_secs(7_200)));
    assert_eq!(p.steps[3].with["message"], "Weekly backup finished");
}

#[test]
fn title_fallbacks() {
    assert_eq!(valid(&doc("title: Given\n", "# Heading\n")).title, "Given");
    assert_eq!(valid(&doc("", "# Heading\n")).title, "Heading");
    assert_eq!(valid(&doc("", "No heading.\n")).title, "t");
}

#[test]
fn free_markdown_sections_are_allowed() {
    let p = valid(&doc(
        "",
        "## Notes\n\nJust text.\n\n```bash\necho not a step\n```\n",
    ));
    assert!(p.steps.is_empty());
}

#[test]
fn crlf_and_bom() {
    let src = format!("\u{feff}{}", HELLO.replace('\n', "\r\n"));
    let p = valid(&src);
    assert_eq!(p.steps.len(), 2);
    assert_eq!(p.steps[0].line, 13);
}

// ---------------------------------------------------------------------------
// Frontmatter

#[test]
fn missing_or_broken_frontmatter() {
    assert_error(
        "# Just markdown\n",
        1,
        "",
        "must start with YAML frontmatter",
    );
    assert_error("---\nthymbra: 1\nid: t\n", 1, "", "no closing `---`");
    assert_error("---\n---\n", 1, "", "frontmatter is empty");
}

#[test]
fn format_version() {
    assert_error("---\nid: t\n---\n", 1, "thymbra", "missing format version");
    assert_error(
        "---\nthymbra: 2\nid: t\n---\n",
        2,
        "thymbra",
        "unsupported format version 2",
    );
}

#[test]
fn procedure_id() {
    assert_error("---\nthymbra: 1\n---\n", 1, "id", "missing `id:`");
    assert_error(
        "---\nthymbra: 1\nid: Weekly_Backup\n---\n",
        3,
        "id",
        "invalid id `Weekly_Backup`",
    );
    // A number is read as text.
    assert_eq!(valid("---\nthymbra: 1\nid: 2024\n---\n").id, "2024");
}

#[test]
fn declared_id_survives_errors() {
    let parsed = parse_src("---\nthymbra: 2\nid: dup\n---\n");
    assert!(!parsed.is_valid());
    assert_eq!(parsed.declared_id.as_deref(), Some("dup"));
}

#[test]
fn unknown_frontmatter_field() {
    assert_error(
        &doc("shedule: every 1h\n", ""),
        4,
        "shedule",
        "unknown field `shedule`",
    );
}

#[test]
fn wrong_enum_value() {
    assert_error(
        &doc("overlap: sometimes\n", ""),
        4,
        "overlap",
        "unknown variant `sometimes`",
    );
}

#[test]
fn schedule_and_tz() {
    assert_error(
        &doc("schedule: every soon\ntz: UTC\n", ""),
        4,
        "schedule",
        "`every`",
    );
    assert_error(
        &doc("schedule: \"0 25 * * *\"\ntz: UTC\n", ""),
        4,
        "schedule",
        "hour",
    );
    assert_error(
        &doc("schedule: every 1h\ntz: Mars/Olympus\n", ""),
        5,
        "tz",
        "unknown time zone",
    );
    // tz alone is fine (it is recorded on manual runs).
    valid(&doc("tz: Europe/Istanbul\n", ""));
}

#[test]
fn unquoted_cron_star_gets_a_hint() {
    let errs = errors(&doc("schedule: * * * * *\ntz: UTC\n", ""));
    let e = errs
        .iter()
        .find(|d| d.line == Some(4))
        .expect("error on line 4");
    assert!(e.hint.as_deref().unwrap_or("").contains("alias"), "{e}");
}

#[test]
fn never_firing_cron_is_a_warning() {
    let src = doc("schedule: \"0 0 30 2 *\"\ntz: UTC\n", "");
    valid(&src);
    let w = warnings(&src);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].line, Some(4));
    assert!(w[0].message.contains("can never fire"));
}

#[test]
fn inputs() {
    let src = doc("inputs:\n  count: {type: number, default: three}\n", "");
    assert_error(&src, 5, "inputs.count.default", "must be a number");
    let src = doc("inputs:\n  version: {type: string, default: 2024}\n", "");
    let errs = errors(&src);
    assert!(
        errs[0].hint.as_deref().unwrap_or("").contains("quote"),
        "{}",
        errs[0]
    );
    assert_error(
        &doc("inputs:\n  x: {type: text}\n", ""),
        5,
        "x",
        "unknown variant `text`",
    );
    assert_error(
        &doc("inputs:\n  x: {type: bool, defualt: true}\n", ""),
        5,
        "x",
        "defualt",
    );
    assert!(
        errors(&doc("inputs:\n  x: {type: text}\n", ""))[0]
            .hint
            .is_none()
    );
}

#[test]
fn scheduled_inputs_need_defaults() {
    let src = doc(
        "schedule: every 1h\ntz: UTC\ninputs:\n  name: {type: string}\n",
        "",
    );
    assert_error(&src, 7, "inputs.name", "needs a `default`");
    // Without a schedule an input without default is simply required.
    let p = valid(&doc("inputs:\n  name: {type: string}\n", ""));
    assert_eq!(p.inputs["name"].default, None);
}

#[test]
fn input_name_that_cel_cannot_select_is_a_warning() {
    let w = warnings(&doc(
        "inputs:\n  dry-run: {type: bool, default: false}\n",
        "",
    ));
    assert!(
        w.iter().any(|d| d.message.contains("inputs[\"dry-run\"]")),
        "{w:?}"
    );
}

#[test]
fn capabilities_entries() {
    assert_error(
        &doc("capabilities:\n  hosts: [https://api.github.com]\n", ""),
        5,
        "capabilities.hosts",
        "not a host name",
    );
    assert_error(
        &doc("capabilities:\n  network: [x]\n", ""),
        5,
        "network",
        "unknown field `network`",
    );
}

#[test]
fn defaults_block() {
    let p = valid(&doc(
        "defaults:\n  plugin_timeout: 10m\n  retry_attempts: 1\n",
        "",
    ));
    assert_eq!(p.defaults.plugin_timeout, Some(Duration::from_secs(600)));
    assert_eq!(p.defaults.retry_attempts.map(|n| n.get()), Some(1));
    assert_error(
        &doc("defaults:\n  retry_attempts: 0\n", ""),
        5,
        "retry_attempts",
        "at least 1",
    );
    assert_error(
        &doc("defaults:\n  agent_timeout: forever\n", ""),
        5,
        "agent_timeout",
        "invalid duration",
    );
}

// ---------------------------------------------------------------------------
// Structure

#[test]
fn structure_errors() {
    assert_error(
        &doc("", "```step\nid: a\n```\n"),
        5,
        "",
        "needs a `##` heading",
    );
    assert_error(
        &doc("", "## A\n\n```step\nid: a\n```\n\n```step\nid: b\n```\n"),
        11,
        "",
        "more than one `step` block",
    );
    assert_error(
        &doc("", "## A\n\n```step\nid: a\n"),
        7,
        "",
        "no closing fence",
    );
    assert_error(
        &doc("", "## A\n\n```step\n```\n"),
        7,
        "",
        "step block is empty",
    );
}

#[test]
fn lookalike_tag_is_a_warning() {
    let w = warnings(&doc("", "## A\n\n```Step\nid: a\n```\n"));
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].line, Some(7));
}

// ---------------------------------------------------------------------------
// Step fields

#[test]
fn step_yaml_errors_have_file_lines() {
    // Block YAML starts on line 8 in `one_step("", …)`.
    assert_error(
        &one_step("", "id: a\nexcutor: human\n"),
        9,
        "steps.a.excutor",
        "unknown field `excutor`",
    );
    assert_error(
        &one_step("", "id: a\nexecutor: robot\n"),
        9,
        "steps.a.executor",
        "invalid executor `robot`",
    );
    assert_error(
        &one_step("", "id: a\nretry: three\n"),
        9,
        "steps.a.retry",
        "expected a whole number",
    );
    assert_error(
        &one_step("", "id: a\nexecutor: human\nid: b\n"),
        10,
        "steps.a.id",
        "duplicate key `id`",
    );
    assert_error(
        &one_step("", "id: a\ntimeout: 2 hours\n"),
        9,
        "steps.a.timeout",
        "invalid duration",
    );
}

#[test]
fn when_starting_with_bang_gets_a_hint() {
    let src = one_step(
        "inputs:\n  dry_run: {type: bool, default: false}\n",
        "id: a\nwhen: !inputs.dry_run\n",
    );
    let errs = errors(&src);
    let e = errs
        .iter()
        .find(|d| d.line == Some(11))
        .expect("error on the when line");
    assert!(e.hint.as_deref().unwrap_or("").contains("tag"), "{e}");
    // Quoted, it is fine.
    valid(&src.replace("when: !inputs.dry_run", "when: '!inputs.dry_run'"));
}

#[test]
fn when_with_colon_space_gets_a_hint() {
    let src = one_step(
        "inputs:\n  name: {type: string, default: x}\n",
        "id: a\nwhen: inputs.name == 'a: b'\n",
    );
    let errs = errors(&src);
    let e = errs
        .iter()
        .find(|d| d.line == Some(11))
        .expect("error on the when line");
    assert!(e.hint.as_deref().unwrap_or("").contains("mapping"), "{e}");
}

#[test]
fn step_id_rules() {
    assert_error(&one_step("", "executor: human\n"), 7, "id", "no `id:`");
    assert_error(&one_step("", "id: Big\n"), 8, "id", "invalid step id");
    assert_error(
        &doc(
            "",
            "## A\n\n```step\nid: a\n```\n\n## B\n\n```step\nid: a\n```\n",
        ),
        14,
        "steps.a.id",
        "already used on line 5",
    );
}

#[test]
fn plugin_must_be_installed_and_allowed() {
    assert_error(
        &one_step("", "id: a\nexecutor: plugin:shell\nrun: ls\n"),
        9,
        "steps.a.executor",
        "not in the procedure's `capabilities.plugins`",
    );
    let src = one_step(
        "capabilities:\n  plugins: [weather]\n",
        "id: a\nexecutor: plugin:weather\ntool: forecast\n",
    );
    assert_error(&src, 11, "steps.a.executor", "not installed");
    // Installed in the workspace: fine.
    let ctx = ValidationContext::with_installed(["weather"]);
    assert!(parse(Path::new("t.md"), &src, &ctx).is_valid());
}

#[test]
fn an_external_plugin_needs_a_readable_manifest_and_its_secrets() {
    let errors_with = |src: &str, manifest: Result<Vec<String>, String>| {
        let mut ctx = ValidationContext::with_installed(["weather"]);
        ctx.manifests.insert("weather".into(), manifest);
        parse(Path::new("t.md"), src, &ctx)
            .diagnostics
            .iter()
            .filter(|d| d.is_error())
            .map(Diagnostic::to_string)
            .collect::<Vec<_>>()
    };
    let src = one_step(
        "capabilities:\n  plugins: [weather]\n  secrets: [key]\n",
        "id: a\nexecutor: plugin:weather\ntool: forecast\n",
    );
    let errs = errors_with(&src, Err("line 1: missing field `version`".into()));
    assert!(
        errs.iter().any(|e| e.contains("plugin `weather` cannot be used: line 1: missing field `version`")),
        "{errs:?}"
    );
    let errs = errors_with(&src, Ok(vec!["key".into()]));
    assert!(
        errs.iter()
            .any(|e| e.contains("steps.a.secrets") && e.contains("needs secret `key`")),
        "{errs:?}"
    );
    let granted = src.replace("tool: forecast\n", "tool: forecast\nsecrets: [key]\n");
    assert_eq!(
        errors_with(&granted, Ok(vec!["key".into()])),
        Vec::<String>::new()
    );
    // A run's snapshot is not checked against the plugins installed now.
    let mut ctx = ValidationContext::for_snapshot();
    ctx.manifests.insert("weather".into(), Err("gone".into()));
    assert!(parse(Path::new("t.md"), &src, &ctx).is_valid());
}

#[test]
fn fields_that_do_not_apply() {
    let shell = "capabilities:\n  plugins: [shell, http]\n";
    assert_error(
        &one_step("", "id: a\nrun: ls\n"),
        9,
        "steps.a.run",
        "does not apply to human steps",
    );
    assert_error(
        &one_step("", "id: a\nexecutor: agent\nchoice: [a]\n"),
        10,
        "steps.a.choice",
        "does not apply to agent steps",
    );
    assert_error(
        &one_step(
            shell,
            "id: a\nexecutor: plugin:shell\nrun: ls\nwith: {x: 1}\n",
        ),
        13,
        "steps.a.with",
        "plugin:shell",
    );
    assert_error(
        &one_step(shell, "id: a\nexecutor: plugin:http\nshell: true\n"),
        12,
        "steps.a.shell",
        "plugin:http",
    );
    // An agent step may have secrets for its calls (ADR-018), within the
    // ceiling.
    assert_error(
        &one_step("", "id: a\nexecutor: agent\nsecrets: [x]\n"),
        10,
        "steps.a.secrets",
        "not in the capabilities' `secrets`",
    );
    assert_error(
        &one_step("", "id: a\nidempotent: true\n"),
        9,
        "steps.a.idempotent",
        "human",
    );
}

#[test]
fn required_executor_fields() {
    let caps = "capabilities:\n  plugins: [shell, weather]\n";
    assert_error(
        &one_step(caps, "id: a\nexecutor: plugin:shell\n"),
        9,
        "steps.a.run",
        "needs `run`",
    );
    let src = one_step(caps, "id: a\nexecutor: plugin:weather\n");
    let ctx = ValidationContext::with_installed(["weather"]);
    let parsed = parse(Path::new("t.md"), &src, &ctx);
    assert!(
        parsed
            .diagnostics
            .iter()
            .any(|d| d.field.as_deref() == Some("steps.a.tool")),
        "{:?}",
        parsed.diagnostics
    );
}

#[test]
fn choice_and_durations() {
    assert_error(
        &one_step("", "id: a\nchoice: []\n"),
        9,
        "steps.a.choice",
        "at least one",
    );
    assert_error(
        &one_step("", "id: a\nchoice: [Yes, No, Yes]\n"),
        9,
        "steps.a.choice",
        "twice",
    );
    assert_error(
        &one_step("", "id: a\ntimeout: 0s\n"),
        9,
        "steps.a.timeout",
        "greater than 0",
    );
    // YAML 1.1 booleans stay text (no "Norway problem").
    let p = valid(&one_step("", "id: a\nchoice: [Yes, No, on, off]\n"));
    assert_eq!(
        p.steps[0].choice.as_deref().unwrap(),
        ["Yes", "No", "on", "off"]
    );
}

// ---------------------------------------------------------------------------
// Conditions

const TWO_STEPS: &str = "\
## First

```step
id: first
choice: [Go, Stop]
```

## Second

```step
id: second
when: WHEN
```

## Third

```step
id: third
```
";

/// `when:` of the second step is on line 18.
fn with_when(when: &str) -> String {
    doc(
        "inputs:\n  n: {type: number, default: 1}\n",
        &TWO_STEPS.replace("WHEN", when),
    )
}

#[test]
fn conditions_reading_earlier_steps_and_inputs() {
    let p = valid(&with_when(
        r#"'steps.first.outputs.choice == "Go" && inputs.n > 0'"#,
    ));
    assert!(p.steps[1].when.is_some());
    valid(&with_when(r#"'steps.first.status == "succeeded"'"#));
    valid(&with_when("'has(steps.first.outputs.choice)'"));
}

#[test]
fn condition_errors() {
    let line = 18;
    let field = "steps.second.when";
    assert_error(
        &with_when(r#"'steps.third.status == "ok"'"#),
        line,
        field,
        "comes later",
    );
    assert_error(
        &with_when(r#"'steps.second.status == "ok"'"#),
        line,
        field,
        "cannot read itself",
    );
    assert_error(
        &with_when(r#"'steps.nope.status == "ok"'"#),
        line,
        field,
        "unknown step `nope`",
    );
    assert_error(
        &with_when("'inputs.missing == 1'"),
        line,
        field,
        "unknown input `missing`",
    );
    assert_error(
        &with_when("'input.n == 1'"),
        line,
        field,
        "unknown name `input`",
    );
    assert_error(
        &with_when("'steps.first.result == 1'"),
        line,
        field,
        "`status` and `outputs`",
    );
    assert_error(
        &with_when("'inputs.n = 1'"),
        line,
        field,
        "invalid condition at column",
    );
    assert_error(
        &with_when("'inputs.n == 1 and true'"),
        line,
        field,
        "invalid condition",
    );
}

// ---------------------------------------------------------------------------
// Capabilities and secrets

#[test]
fn step_capabilities_only_narrow() {
    let front = "capabilities:\n  read: [~/Photos]\n  plugins: [shell]\n  secrets: [tok]\n";
    let ok = one_step(
        front,
        "id: a\nexecutor: plugin:shell\nrun: ls\ncapabilities:\n  read: [~/Photos/2024]\n",
    );
    assert_eq!(
        valid(&ok).steps[0].capabilities.as_ref().unwrap().read,
        ["~/Photos/2024"]
    );
    let wide = one_step(
        front,
        "id: a\nexecutor: plugin:shell\nrun: ls\ncapabilities:\n  read: [~/Documents]\n",
    );
    assert_error(&wide, 16, "steps.a.capabilities.read", "wider than");
    let sneaky = one_step(
        front,
        "id: a\nexecutor: plugin:shell\nrun: ls\ncapabilities:\n  read: [~/PhotosExtra]\n",
    );
    assert_error(&sneaky, 16, "steps.a.capabilities.read", "wider than");
    let secret = one_step(
        front,
        "id: a\nexecutor: plugin:shell\nrun: ls\nsecrets: [other]\n",
    );
    assert_error(&secret, 15, "steps.a.secrets", "secret `other`");
}

// ---------------------------------------------------------------------------
// Interpolation (ADR-015)

const SHELL_FRONT: &str = "inputs:\n  v: {type: string, default: x}\ncapabilities:\n  plugins: [shell, http, weather]\n  secrets: [tok]\n";

/// Block YAML starts on line 13 with `SHELL_FRONT`.
fn shell_step(yaml: &str) -> String {
    one_step(SHELL_FRONT, yaml)
}

fn with_weather(src: &str) -> Parsed {
    parse(
        Path::new("t.md"),
        src,
        &ValidationContext::with_installed(["weather"]),
    )
}

#[test]
fn interpolation_allowed_places() {
    valid(&shell_step(
        "id: a\nexecutor: plugin:shell\nrun: echo ${{ inputs.v }} ${{ run.id }}\n",
    ));
    valid(&shell_step(
        "id: a\nexecutor: plugin:shell\nsecrets: [tok]\nenv:\n  TOKEN: ${{ secrets.tok }}\nrun: deploy\n",
    ));
    valid(&one_step(
        "capabilities:\n  plugins: [http]\n  hosts: [x]\n  secrets: [tok]\n",
        "id: a\nexecutor: plugin:http\nsecrets: [tok]\nwith:\n  url: https://x\n  headers: {Authorization: 'Bearer ${{ secrets.tok }}'}\n",
    ));
    valid(&shell_step(
        "id: a\nexecutor: plugin:shell\nshell: true\nenv:\n  V: ${{ inputs.v }}\nrun: echo $V | tee out.txt\n",
    ));
    valid(&shell_step(
        "id: a\nexecutor: plugin:shell\nrun: echo $${{ not.a.ref }}\n",
    ));
}

#[test]
fn a_scheduled_procedure_needs_input_defaults() {
    // Line 7 is the `count` input: nobody supplies inputs to a scheduled run.
    assert_error(
        &doc(
            "schedule: every 1h\ntz: UTC\ninputs:\n  count: {type: number}\n",
            "# T\n",
        ),
        7,
        "inputs.count",
        "needs a `default` for every input",
    );
    valid(&doc(
        "schedule: every 1h\ntz: UTC\ninputs:\n  count: {type: number, default: 1}\n",
        "# T\n",
    ));
    // Without a schedule a required input is fine: manual runs supply it.
    valid(&doc("inputs:\n  count: {type: number}\n", "# T\n"));
}

#[test]
fn a_command_that_cannot_be_split() {
    assert_error(
        &shell_step("id: a\nexecutor: plugin:shell\nrun: echo 'not closed\n"),
        15,
        "steps.a.run",
        "cannot be split into arguments",
    );
    // With a shell the text is not split.
    valid(&shell_step(
        "id: a\nexecutor: plugin:shell\nshell: true\nrun: echo 'not closed\n",
    ));
}

#[test]
fn interpolation_errors() {
    assert_error(
        &shell_step(
            "id: a\nexecutor: plugin:shell\nsecrets: [tok]\nrun: curl -H ${{ secrets.tok }}\n",
        ),
        16,
        "steps.a.run",
        "process list",
    );
    assert_error(
        &shell_step("id: a\nexecutor: plugin:shell\nshell: true\nrun: echo ${{ inputs.v }}\n"),
        16,
        "steps.a.run",
        "`shell: true`",
    );
    assert_error(
        &shell_step("id: a\nexecutor: plugin:shell\nrun: echo ${{ inputs.nope }}\n"),
        15,
        "steps.a.run",
        "unknown input `nope`",
    );
    assert_error(
        &shell_step("id: a\nexecutor: plugin:shell\nrun: echo ${{ inputs.v\n"),
        15,
        "steps.a.run",
        "without a closing",
    );
    assert_error(
        &shell_step("id: a\nexecutor: plugin:shell\nrun: echo ${{ env.HOME }}\n"),
        15,
        "steps.a.run",
        "not a valid reference",
    );
    assert_error(
        &shell_step("id: a\nexecutor: plugin:shell\nenv:\n  T: ${{ secrets.tok }}\nrun: x\n"),
        16,
        "steps.a.env.T",
        "not in this step's `secrets`",
    );
    assert_error(
        &shell_step("id: a\nexecutor: plugin:shell\nrun: echo ${{ steps.a.outputs.x }}\n"),
        15,
        "steps.a.run",
        "cannot read itself",
    );
}

#[test]
fn external_plugin_with_gets_no_secrets() {
    let src = shell_step(
        "id: a\nexecutor: plugin:weather\ntool: forecast\nsecrets: [tok]\nwith:\n  key: ${{ secrets.tok }}\n",
    );
    let parsed = with_weather(&src);
    assert!(
        parsed
            .diagnostics
            .iter()
            .any(|d| d.field.as_deref() == Some("steps.a.with.key")
                && d.message.contains("secret_env")),
        "{:?}",
        parsed.diagnostics
    );
}

#[test]
fn agent_task_text() {
    let ok = one_step(
        "inputs:\n  v: {type: string, default: x}\n",
        "id: a\nexecutor: agent\n",
    );
    let ok = ok.replace("```\n", "```\n\nSummarise ${{ inputs.v }}.\n");
    let p = valid(&ok);
    assert_eq!(p.steps[0].description, "Summarise ${{ inputs.v }}.");
    let bad = ok.replace("${{ inputs.v }}", "${{ secrets.tok }}");
    let errs = errors(&bad);
    assert!(
        errs.iter()
            .any(|d| d.field.as_deref() == Some("steps.a.description")),
        "{errs:?}"
    );
}

#[test]
fn every_description_is_checked_like_a_template() {
    let ok = one_step(
        "inputs:\n  v: {type: string, default: x}\n",
        "id: a\nexecutor: human\n",
    );
    let ok = ok.replace("```\n", "```\n\nCheck ${{ inputs.v }} for ${{ run.id }}.\n");
    let p = valid(&ok);
    assert_eq!(
        p.steps[0].description,
        "Check ${{ inputs.v }} for ${{ run.id }}."
    );
    // `$${{` stays text.
    valid(&ok.replace("${{ run.id }}", "$${{ not a ref }}"));
    for (bad, says) in [
        ("${{ secrets.tok }}", "shown on screen"),
        ("${{ inputs.nope }}", "unknown input"),
        ("${{ steps.a.outputs.x }}", ""),
        ("${{ oops }}", "not a valid reference"),
    ] {
        let errs = errors(&ok.replace("${{ inputs.v }}", bad));
        assert!(
            errs.iter()
                .any(|d| d.field.as_deref() == Some("steps.a.description")
                    && d.message.contains(says)),
            "{bad}: {errs:?}"
        );
    }
}

#[test]
fn step_outputs_from_earlier_steps() {
    let body = "## A\n\n```step\nid: a\nexecutor: plugin:shell\nrun: ls\n```\n\n## B\n\n```step\nid: b\nexecutor: plugin:shell\nrun: echo ${{ steps.a.outputs.x }} ${{ steps.c.outputs.y }}\n```\n\n## C\n\n```step\nid: c\n```\n";
    let src = doc("capabilities:\n  plugins: [shell]\n", body);
    let errs = errors(&src);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(
        errs[0].message.contains("step `c` comes later"),
        "{}",
        errs[0]
    );
}

// ---------------------------------------------------------------------------
// Warnings and defaults

#[test]
fn retry_on_non_idempotent_step_warns() {
    let src = one_step(
        "capabilities:\n  plugins: [shell, http]\n",
        "id: a\nexecutor: plugin:shell\nrun: ls\nretry: 3\n",
    );
    let w = warnings(&src);
    assert!(
        w.iter()
            .any(|d| d.field.as_deref() == Some("steps.a.retry")),
        "{w:?}"
    );
    let src = src.replace("retry: 3", "retry: 3\nidempotent: true");
    assert!(warnings(&src).is_empty());
}

#[test]
fn idempotent_defaults() {
    let front = "capabilities:\n  plugins: [shell, http, notify]\n  hosts: [x]\n";
    let body = "## A\n\n```step\nid: get\nexecutor: plugin:http\nwith: {url: 'https://x'}\n```\n\n## B\n\n```step\nid: post\nexecutor: plugin:http\nwith: {method: POST, url: 'https://x'}\n```\n\n## C\n\n```step\nid: n\nexecutor: plugin:notify\nwith: {message: hi}\n```\n";
    let p = valid(&doc(front, body));
    let known: Vec<Option<bool>> = p.steps.iter().map(Step::idempotent_known).collect();
    assert_eq!(known, [Some(true), Some(false), Some(false)]);
}

#[test]
fn built_in_plugin_arguments() {
    // The block YAML starts on line 12.
    let front =
        "capabilities:\n  plugins: [http, notify]\n  hosts: [api.example.com]\n  secrets: [tok]\n";
    let src = one_step(
        front,
        "id: a\nexecutor: plugin:http\nwith:\n  url: https://other.example.com/x\n  verb: GET\n",
    );
    assert_error(
        &src,
        15,
        "steps.a.with.url",
        "host `other.example.com` is not in the capabilities' `hosts`",
    );
    assert_error(
        &src,
        16,
        "steps.a.with.verb",
        "`verb` is not an argument of plugin:http",
    );
    // No `with` at all: the error is on the block's fence.
    let src = one_step(front, "id: a\nexecutor: plugin:http\n");
    assert_error(&src, 11, "steps.a.with", "needs `with.url`");
    // A step whose own capabilities have no hosts reaches none.
    let src = one_step(
        front,
        "id: a\nexecutor: plugin:http\ncapabilities: {plugins: [http]}\nwith: {url: 'https://api.example.com/'}\n",
    );
    assert_error(&src, 15, "steps.a.with", "and there are none");
    // `tool` is for external plugins; `http` starts no program, so no `env`.
    let src = one_step(
        front,
        "id: a\nexecutor: plugin:http\ntool: get\nenv: {A: b}\nwith: {url: 'https://api.example.com/'}\n",
    );
    assert_error(&src, 14, "steps.a.tool", "does not apply");
    assert_error(&src, 15, "steps.a.env", "does not apply");

    // A notification never holds a secret.
    let src = one_step(
        front,
        "id: n\nexecutor: plugin:notify\nwith:\n  message: 'token ${{ secrets.tok }}'\n",
    );
    assert_error(&src, 15, "steps.n.with.message", "never holds a secret");
    let src = one_step(
        front,
        "id: n\nexecutor: plugin:notify\nsecrets: [tok]\nwith:\n  title: T\n",
    );
    assert_error(&src, 14, "steps.n.secrets", "does not apply");
    assert_error(&src, 15, "steps.n.with", "needs `with.message`");
    valid(&one_step(
        front,
        "id: n\nexecutor: plugin:notify\nwith:\n  message: 'Done: ${{ run.id }}'\n  to: [os, webhook]\n",
    ));
}

#[test]
fn git_step_arguments() {
    // The block YAML starts on line 12.
    let front = "capabilities:\n  plugins: [git]\n  write: [notes]\n  secrets: [tok]\n";
    valid(&one_step(
        front,
        "id: g\nexecutor: plugin:git\nwith:\n  action: commit\n  repo: notes\n  message: 'Notes of ${{ run.id }}'\n",
    ));
    // Only `token` may hold a secret.
    valid(&one_step(
        front,
        "id: g\nexecutor: plugin:git\nsecrets: [tok]\nwith:\n  action: push\n  token: '${{ secrets.tok }}'\n",
    ));
    let src = one_step(
        front,
        "id: g\nexecutor: plugin:git\nsecrets: [tok]\nwith:\n  action: commit\n  message: 'x ${{ secrets.tok }}'\n",
    );
    assert_error(
        &src,
        17,
        "steps.g.with.message",
        "only `token` may hold a secret",
    );
    // The core starts git itself: no `env`.
    let src = one_step(
        front,
        "id: g\nexecutor: plugin:git\nenv: {A: b}\nwith: {action: commit, message: m}\n",
    );
    assert_error(&src, 14, "steps.g.env", "does not apply");
    // Keys of the other action; no `write`, no git.
    let src = one_step(
        front,
        "id: g\nexecutor: plugin:git\ncapabilities: {plugins: [git]}\nwith: {action: push, message: m}\n",
    );
    assert_error(&src, 15, "steps.g.with.message", "is for `action: commit`");
    assert_error(&src, 15, "steps.g.with", "and there is none");
}

#[test]
fn errors_keep_going_after_the_first() {
    let src =
        "---\nthymbra: 2\nid: Bad\nschedule: every 1h\n---\n## A\n\n```step\nid: a\nrun: ls\n```\n";
    let errs = errors(src);
    let fields: Vec<&str> = errs.iter().filter_map(|d| d.field.as_deref()).collect();
    for f in ["thymbra", "id", "tz", "steps.a.run"] {
        assert!(fields.contains(&f), "missing {f} in {fields:?}");
    }
}

#[test]
fn broken_frontmatter_still_reports_step_yaml() {
    let src =
        "---\nthymbra: 1\nid: t\nbogus: 1\n---\n## A\n\n```step\nid: a\nexcutor: human\n```\n";
    let errs = errors(src);
    assert!(errs.iter().any(|d| d.line == Some(4)), "{errs:?}");
    assert!(errs.iter().any(|d| d.line == Some(10)), "{errs:?}");
}

#[test]
fn diagnostic_text_names_file_line_and_field() {
    let errs = errors(&HELLO.replace("tz: UTC\n", ""));
    assert_eq!(
        errs[0].to_string(),
        "procedures/t.md:4: error: tz: `schedule` needs `tz`, an IANA time zone id such as `Europe/Istanbul`; there is no fallback to the system time zone"
    );
}

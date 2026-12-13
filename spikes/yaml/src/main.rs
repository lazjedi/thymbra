//! YAML spike for step 1 (ADR-013). Throwaway code.
//!
//! Question: which YAML crate lets the validator report "file, line and field"
//! (procedure-format spec), not only for syntax errors but also for semantic ones
//! (e.g. `when:` references a later step), and which handles the YAML pitfalls
//! a procedure author will hit?
//!
//! Candidates (all serde): serde_norway (serde_yaml fork), serde-saphyr, marked-yaml.

use serde::Deserialize;

// The same `step` block shape for each crate; only the Spanned type differs.
macro_rules! step_struct {
    ($name:ident, $sp:ty) => {
        #[derive(Debug, Deserialize)]
        #[serde(deny_unknown_fields)]
        #[allow(dead_code)]
        struct $name {
            id: $sp,
            #[serde(default)]
            executor: Option<String>,
            #[serde(default)]
            when: Option<$sp>,
            #[serde(default)]
            retry: Option<u32>,
            #[serde(default)]
            choice: Option<Vec<String>>,
            #[serde(default)]
            schedule: Option<String>,
            #[serde(default)]
            run: Option<String>,
        }
    };
}
step_struct!(StepNorway, String);
step_struct!(StepSaphyr, serde_saphyr::Spanned<String>);
step_struct!(StepMarked, marked_yaml::Spanned<String>);

const CASES: &[(&str, &str)] = &[
    ("valid", "id: backup\nexecutor: plugin:shell\nwhen: steps.approve.outputs.choice == \"Approve\"\nrun: restic backup ~/Photos\n"),
    ("unknown field (typo) on line 2", "id: backup\nexcutor: human\n"),
    ("wrong type on line 3", "id: a\nexecutor: human\nretry: three\n"),
    ("when: starts with ! (YAML tag)", "id: a\nwhen: !inputs.dry_run\n"),
    ("when: contains ': '", "id: a\nwhen: inputs.name == 'a: b'\n"),
    ("choice: [Yes, No, on, off] (YAML 1.1 bools)", "id: a\nchoice: [Yes, No, on, off]\n"),
    ("duplicate key id", "id: a\nexecutor: human\nid: b\n"),
    ("schedule starting with * (alias)", "id: a\nschedule: * * * * *\n"),
    ("id: 2024 (number into string)", "id: 2024\n"),
    ("interpolation in run", "id: tag\nrun: git tag -a ${{ inputs.version }} -m \"Release ${{ inputs.version }}\"\n"),
];

fn line_of(msg: &str) -> String {
    // Pull the first "line N" / ":N:" style position out of an error message, for the table.
    let lower = msg.to_lowercase();
    if let Some(i) = lower.find("line ") {
        let n: String = lower[i + 5..].chars().take_while(|c| c.is_ascii_digit()).collect();
        if !n.is_empty() {
            return format!("line {n}");
        }
    }
    "no position".into()
}

fn main() {
    for (name, src) in CASES {
        println!("## {name}");
        // serde_norway
        match serde_norway::from_str::<StepNorway>(src) {
            Ok(s) => println!("  norway  OK   id={:?} when={:?} choice={:?}  (no spans)", s.id, s.when, s.choice),
            Err(e) => println!("  norway  ERR  [{}] {e}", e.location().map(|l| format!("line {}", l.line())).unwrap_or_else(|| line_of(&e.to_string()))),
        }
        // serde-saphyr
        match serde_saphyr::from_str::<StepSaphyr>(src) {
            Ok(s) => println!(
                "  saphyr  OK   id={:?}@{} when={:?} choice={:?}",
                s.id.value, s.id.referenced.line(),
                s.when.as_ref().map(|w| format!("{:?}@line {}", w.value, w.referenced.line())), s.choice
            ),
            Err(e) => {
                let first = e.to_string().lines().next().unwrap_or("").to_string();
                println!("  saphyr  ERR  [{}] {first}", e.location().map(|l| format!("line {}", l.line())).unwrap_or_else(|| line_of(&e.to_string())))
            }
        }
        // marked-yaml (duplicate keys are allowed by default; turn the error on)
        let opts = marked_yaml::LoaderOptions::default().error_on_duplicate_keys(true);
        let parsed = marked_yaml::parse_yaml_with_options(0, src, opts);
        match parsed {
            Err(e) => println!("  marked  ERR  [{}] {e}", line_of(&e.to_string())),
            Ok(node) => match marked_yaml::from_node::<StepMarked>(&node) {
                Ok(s) => println!(
                    "  marked  OK   id={:?}@{:?} when={:?} choice={:?}",
                    &*s.id, s.id.span().start().map(|m| m.line()),
                    s.when.as_ref().map(|w| format!("{:?}@line {:?}", &**w, w.span().start().map(|m| m.line()))), s.choice
                ),
                Err(e) => println!("  marked  ERR  [{}] {e}", line_of(&e.to_string())),
            },
        }
    }
}

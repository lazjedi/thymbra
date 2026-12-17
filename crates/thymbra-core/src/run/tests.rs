//! The run state machine, scenario by scenario, with a fake clock and an
//! in-memory log. Every test that ends checks that replaying the log gives
//! the same state as the live machine.

use std::path::Path;

use indexmap::IndexMap;
use jiff::Timestamp;
use serde_json::json;
use ulid::Ulid;

use super::*;
use crate::mask::Masker;
use crate::procedure::{ValidationContext, parse};
use crate::runlog::{
    self, Actor, ApprovalSubject, Event, EventSink, FailReason, MemoryLog, Resolution,
    RunLogWriter, SkipReason, Trigger, Values, WaitReason,
};
use crate::workspace::{AgentsSection, Defaults};

const T0: &str = "2026-03-01T09:00:00Z";

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

/// Seconds after `T0`.
fn at(secs: i64) -> Timestamp {
    ts(T0)
        .checked_add(jiff::SignedDuration::from_secs(secs))
        .unwrap()
}

/// A procedure from extra frontmatter lines and step blocks (YAML each).
fn procedure_src(front: &str, steps: &[&str]) -> String {
    let mut src =
        format!("---\nthymbra: 1\nid: t\ncapabilities:\n  plugins: [shell]\n{front}---\n# T\n");
    for (i, yaml) in steps.iter().enumerate() {
        src.push_str(&format!("\n## Step {i}\n\n```step\n{yaml}```\n"));
    }
    src
}

fn load(src: &str) -> crate::procedure::Procedure {
    let parsed = parse(
        Path::new("procedures/t.md"),
        src,
        &ValidationContext::with_installed(["weather"]),
    );
    match parsed.procedure {
        Some(p) => p,
        None => panic!("invalid procedure: {:?}", parsed.diagnostics),
    }
}

fn setup_for(src: &str, inputs: Values) -> RunSetup {
    let procedure = load(src);
    let header = new_header(
        &procedure,
        src,
        Ulid::nil(),
        Trigger::Manual,
        ts(T0),
        "UTC",
        inputs,
    );
    RunSetup {
        procedure,
        defaults: Defaults::default(),
        header,
        trust: TrustCheck::none(),
        agents: AgentsSection::default(),
    }
}

/// A started run with its log.
struct Run {
    m: RunMachine,
    log: MemoryLog,
    setup: RunSetup,
}

impl Run {
    fn start(src: &str) -> (Run, Vec<Effect>) {
        Run::start_with(setup_for(src, Values::new()), true)
    }

    fn start_with(setup: RunSetup, approved: bool) -> (Run, Vec<Effect>) {
        let mut log = MemoryLog::default();
        let (m, effects) = RunMachine::start(setup.clone(), &mut log, ts(T0), approved).unwrap();
        (Run { m, log, setup }, effects)
    }

    fn handle(&mut self, now: Timestamp, c: Command) -> Result<Vec<Effect>, EngineError> {
        self.m.handle(&mut self.log, now, c)
    }

    fn ok(&mut self, now: Timestamp, step: &str, attempt: u32, outputs: Values) -> Vec<Effect> {
        let outcome = Outcome::Succeeded {
            outputs,
            output_file: None,
        };
        self.m
            .step_finished(&mut self.log, now, step, attempt, outcome)
            .unwrap()
    }

    fn fail(&mut self, now: Timestamp, step: &str, attempt: u32) -> Vec<Effect> {
        let outcome = Outcome::Failed {
            reason: FailReason::ToolError,
            message: "exit code 1".into(),
        };
        self.m
            .step_finished(&mut self.log, now, step, attempt, outcome)
            .unwrap()
    }

    fn tick(&mut self, now: Timestamp) -> Vec<Effect> {
        self.m.tick(&mut self.log, now).unwrap()
    }

    fn status(&self) -> RunStatus {
        self.m.state().status()
    }

    fn step(&self, id: &str) -> &StepStatus {
        &self.m.state().step(id).unwrap().status
    }

    /// The event types written so far, in order.
    fn types(&self) -> Vec<String> {
        self.log
            .records
            .iter()
            .map(|r| event_type(&r.event))
            .collect()
    }

    /// Replaying the log gives the live state.
    #[track_caller]
    fn assert_replays(&self) {
        let replayed = RunState::replay(&self.setup.procedure, &self.log.records).unwrap();
        assert_eq!(&replayed, self.m.state());
    }
}

fn event_type(e: &Event) -> String {
    serde_json::to_value(e).unwrap()["type"]
        .as_str()
        .unwrap()
        .to_string()
}

fn values(v: serde_json::Value) -> Values {
    serde_json::from_value(v).unwrap()
}

fn execute(step: &str, attempt: u32) -> Effect {
    Effect::Execute {
        step: step.into(),
        attempt,
    }
}

fn waiting(step: &str, reason: WaitReason, what: Option<ApprovalSubject>) -> Effect {
    Effect::Notify(Notice::Waiting {
        step: Some(step.into()),
        reason,
        what,
    })
}

fn finished(status: RunStatus) -> Effect {
    Effect::Notify(Notice::Finished { status })
}

const SHELL: &str = "executor: plugin:shell\nrun: echo hi\n";

fn shell(id: &str, extra: &str) -> String {
    format!("id: {id}\n{SHELL}{extra}")
}

// ---------------------------------------------------------------------------
// The walking skeleton (docs/testing/walking-skeleton.md)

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

fn hello(name: Option<&str>) -> RunSetup {
    let procedure = load(HELLO);
    let given: IndexMap<String, String> = name
        .map(|n| ("name".to_string(), n.to_string()))
        .into_iter()
        .collect();
    let inputs = resolve_inputs(&procedure, &given).unwrap();
    let header = new_header(
        &procedure,
        HELLO,
        Ulid::nil(),
        Trigger::Manual,
        ts(T0),
        "UTC",
        inputs,
    );
    RunSetup {
        procedure,
        defaults: Defaults::default(),
        header,
        trust: TrustCheck::none(),
        agents: AgentsSection::default(),
    }
}

#[test]
fn walking_skeleton_run() {
    let (mut run, effects) = Run::start_with(hello(None), true);
    assert_eq!(effects, [execute("greet", 1)]);
    assert_eq!(run.status(), RunStatus::Running);

    // The caller renders `run` with the machine's values.
    let greet = &run.m.procedure().steps[0];
    let rendered = crate::interp::Template::parse(greet.run.as_deref().unwrap())
        .unwrap()
        .render(|r| run.m.lookup(r))
        .unwrap();
    assert_eq!(rendered, r#"echo "hello world""#);

    let effects = run.ok(at(1), "greet", 1, values(json!({"exit_code": 0})));
    assert_eq!(effects, [waiting("confirm", WaitReason::NeedsInput, None)]);
    assert_eq!(run.status(), RunStatus::Waiting);
    assert_eq!(
        run.m.state().step("greet").unwrap().outputs["exit_code"],
        json!(0)
    );

    // Not one of the options: refused, nothing written.
    let before = run.log.records.len();
    let bad = Command::Complete {
        step: "confirm".into(),
        choice: Some("Maybe".into()),
        by: Actor::Cli,
    };
    assert!(matches!(
        run.handle(at(2), bad),
        Err(EngineError::NotAllowed(_))
    ));
    assert_eq!(run.log.records.len(), before);

    let ok = Command::Complete {
        step: "confirm".into(),
        choice: Some("OK".into()),
        by: Actor::Cli,
    };
    let effects = run.handle(at(60), ok).unwrap();
    assert_eq!(effects, [finished(RunStatus::Succeeded)]);
    assert_eq!(run.status(), RunStatus::Succeeded);
    assert_eq!(
        run.m.state().step("confirm").unwrap().outputs["choice"],
        json!("OK")
    );
    assert_eq!(
        run.types(),
        [
            "run_started",
            "step_started",
            "step_succeeded",
            "step_started",
            "step_waiting",
            "human_input",
            "step_succeeded",
            "run_succeeded"
        ]
    );
    assert_eq!(run.m.next_wake(), None);
    assert!(
        run.handle(at(61), Command::Cancel { by: Actor::Cli })
            .is_err()
    );
    run.assert_replays();
}

#[test]
fn inputs_reach_the_step() {
    let (run, _) = Run::start_with(hello(Some("Laz")), true);
    let r = crate::interp::Reference::Input("name".into());
    assert_eq!(run.m.lookup(&r).as_deref(), Some("Laz"));
    assert_eq!(
        run.m.lookup(&crate::interp::Reference::RunId).as_deref(),
        Some("00000000000000000000000000")
    );
}

#[test]
fn procedure_approval_comes_first() {
    let (mut run, effects) = Run::start_with(hello(None), false);
    assert_eq!(
        effects,
        [Effect::Notify(Notice::Waiting {
            step: None,
            reason: WaitReason::NeedsApproval,
            what: Some(ApprovalSubject::Procedure)
        })]
    );
    assert_eq!(run.status(), RunStatus::Waiting);
    assert_eq!(*run.step("greet"), StepStatus::Pending);

    let effects = run
        .handle(at(5), Command::ApproveProcedure { by: Actor::Ui })
        .unwrap();
    assert_eq!(effects, [execute("greet", 1)]);
    let again = run.handle(at(6), Command::ApproveProcedure { by: Actor::Ui });
    assert!(matches!(again, Err(EngineError::NotAllowed(_))));
    run.assert_replays();
}

#[test]
fn procedure_approved_while_core_was_down() {
    let setup = hello(None);
    let (run, _) = Run::start_with(setup.clone(), false);
    let mut log = run.log;
    let events = log.records.clone();
    let (m, effects) = RunMachine::resume(setup, &events, &mut log, at(10), true).unwrap();
    assert_eq!(effects, [execute("greet", 1)]);
    assert!(matches!(
        &log.records[2].event,
        Event::Approved {
            what: ApprovalSubject::Procedure,
            by: Actor::Stored,
            ..
        }
    ));
    assert_eq!(m.state().status(), RunStatus::Running);
}

// ---------------------------------------------------------------------------
// Failures and retries (ADR-002)

#[test]
fn failure_stops_the_run() {
    let src = procedure_src("", &[&shell("a", ""), &shell("b", ""), &shell("c", "")]);
    let (mut run, _) = Run::start(&src);
    let effects = run.fail(at(1), "a", 1);
    // A shell step is not idempotent: no retry.
    assert_eq!(effects, [finished(RunStatus::Failed)]);
    assert_eq!(*run.step("a"), StepStatus::Failed(FailReason::ToolError));
    assert_eq!(
        *run.step("b"),
        StepStatus::Skipped(SkipReason::UpstreamFailed)
    );
    assert_eq!(
        *run.step("c"),
        StepStatus::Skipped(SkipReason::UpstreamFailed)
    );
    assert_eq!(run.status(), RunStatus::Failed);
    assert_eq!(run.m.state().end_reason.as_deref(), Some("step `a` failed"));
    run.assert_replays();
}

#[test]
fn on_failure_continue_still_fails_the_run() {
    let src = procedure_src(
        "",
        &[&shell("a", "on_failure: continue\n"), &shell("b", "")],
    );
    let (mut run, _) = Run::start(&src);
    assert_eq!(run.fail(at(1), "a", 1), [execute("b", 1)]);
    assert_eq!(
        run.ok(at(2), "b", 1, Values::new()),
        [finished(RunStatus::Failed)]
    );
    assert_eq!(*run.step("b"), StepStatus::Succeeded);
    run.assert_replays();
}

#[test]
fn idempotent_steps_retry_with_backoff() {
    let src = procedure_src(
        "",
        &[&shell("a", "idempotent: true\nretry: 3\n"), &shell("b", "")],
    );
    let (mut run, _) = Run::start(&src);

    assert_eq!(run.fail(at(0), "a", 1), []);
    assert_eq!(*run.step("a"), StepStatus::RetryScheduled { at: at(30) });
    assert_eq!(run.status(), RunStatus::Running);
    assert_eq!(run.m.next_wake(), Some(at(30)));
    assert_eq!(run.tick(at(29)), []);
    assert_eq!(run.tick(at(30)), [execute("a", 2)]);

    // The backoff doubles: 30 s, then 60 s.
    assert_eq!(run.fail(at(31), "a", 2), []);
    assert_eq!(run.m.next_wake(), Some(at(91)));
    assert_eq!(run.tick(at(100)), [execute("a", 3)]);

    // The third attempt was the last.
    assert_eq!(run.fail(at(101), "a", 3), [finished(RunStatus::Failed)]);
    assert_eq!(run.m.state().step("a").unwrap().attempt, 3);
    assert_eq!(
        *run.step("b"),
        StepStatus::Skipped(SkipReason::UpstreamFailed)
    );
    run.assert_replays();
}

#[test]
fn a_retry_can_succeed() {
    let src = procedure_src("", &[&shell("a", "idempotent: true\n")]);
    let (mut run, _) = Run::start(&src);
    run.fail(at(0), "a", 1);
    run.tick(at(30));
    assert_eq!(
        run.ok(at(31), "a", 2, Values::new()),
        [finished(RunStatus::Succeeded)]
    );
    run.assert_replays();
}

#[test]
fn a_result_for_another_attempt_is_stale() {
    let src = procedure_src("", &[&shell("a", "idempotent: true\n")]);
    let (mut run, _) = Run::start(&src);
    run.fail(at(0), "a", 1);
    let late = Outcome::Succeeded {
        outputs: Values::new(),
        output_file: None,
    };
    let err = run
        .m
        .step_finished(&mut run.log, at(1), "a", 1, late)
        .unwrap_err();
    assert!(
        matches!(err, EngineError::Stale { attempt: 1, .. }),
        "{err}"
    );
}

#[test]
fn rejected_and_cancelled_failures_are_not_retried() {
    let src = procedure_src("", &[&shell("a", "idempotent: true\napproval: after\n")]);
    let (mut run, _) = Run::start(&src);
    run.ok(at(0), "a", 1, Values::new());
    let effects = run
        .handle(
            at(1),
            Command::Reject {
                step: "a".into(),
                by: Actor::Ui,
            },
        )
        .unwrap();
    assert_eq!(effects, [finished(RunStatus::Failed)]);
    assert_eq!(*run.step("a"), StepStatus::Failed(FailReason::Rejected));
    run.assert_replays();
}

// ---------------------------------------------------------------------------
// Approval gates (ADR-003)

#[test]
fn before_gate_approved() {
    let src = procedure_src("", &[&shell("a", "approval: before\n")]);
    let (mut run, effects) = Run::start(&src);
    assert_eq!(
        effects,
        [waiting(
            "a",
            WaitReason::NeedsApproval,
            Some(ApprovalSubject::Before)
        )]
    );
    assert_eq!(run.m.state().step("a").unwrap().attempt, 0);
    let effects = run
        .handle(
            at(5),
            Command::Approve {
                step: "a".into(),
                by: Actor::Ui,
            },
        )
        .unwrap();
    assert_eq!(effects, [execute("a", 1)]);
    run.ok(at(6), "a", 1, Values::new());
    assert_eq!(run.status(), RunStatus::Succeeded);
    run.assert_replays();
}

#[test]
fn before_gate_rejected_skips_the_step() {
    let src = procedure_src("", &[&shell("a", "approval: before\n"), &shell("b", "")]);
    let (mut run, _) = Run::start(&src);
    let effects = run
        .handle(
            at(5),
            Command::Reject {
                step: "a".into(),
                by: Actor::Ui,
            },
        )
        .unwrap();
    assert_eq!(effects, [execute("b", 1)]);
    assert_eq!(*run.step("a"), StepStatus::Skipped(SkipReason::Rejected));
    run.ok(at(6), "b", 1, Values::new());
    // A skipped step does not fail the run.
    assert_eq!(run.status(), RunStatus::Succeeded);
    run.assert_replays();
}

#[test]
fn after_gate_holds_the_result() {
    let src = procedure_src("", &[&shell("a", "approval: after\n")]);
    let (mut run, _) = Run::start(&src);
    let effects = run.ok(at(1), "a", 1, values(json!({"n": 2})));
    assert_eq!(
        effects,
        [waiting(
            "a",
            WaitReason::NeedsApproval,
            Some(ApprovalSubject::After)
        )]
    );
    // The result is not an output before it is approved.
    assert!(run.m.state().step("a").unwrap().outputs.is_empty());
    let Event::StepWaiting {
        outputs: Some(held),
        ..
    } = &run.log.records.last().unwrap().event
    else {
        panic!("{:?}", run.log.records.last())
    };
    assert_eq!(held["n"], json!(2));

    let effects = run
        .handle(
            at(9),
            Command::Approve {
                step: "a".into(),
                by: Actor::Ui,
            },
        )
        .unwrap();
    assert_eq!(effects, [finished(RunStatus::Succeeded)]);
    assert_eq!(run.m.state().step("a").unwrap().outputs["n"], json!(2));
    run.assert_replays();
}

#[test]
fn human_step_with_after_gate() {
    let src = procedure_src("", &["id: h\nexecutor: human\napproval: after\n"]);
    let (mut run, _) = Run::start(&src);
    let done = Command::Complete {
        step: "h".into(),
        choice: None,
        by: Actor::Cli,
    };
    let effects = run.handle(at(1), done).unwrap();
    assert_eq!(
        effects,
        [waiting(
            "h",
            WaitReason::NeedsApproval,
            Some(ApprovalSubject::After)
        )]
    );
    run.handle(
        at(2),
        Command::Approve {
            step: "h".into(),
            by: Actor::Ui,
        },
    )
    .unwrap();
    assert_eq!(run.status(), RunStatus::Succeeded);
    run.assert_replays();
}

#[test]
fn commands_that_do_not_fit_are_refused() {
    let src = procedure_src("", &[&shell("a", "")]);
    let (mut run, _) = Run::start(&src);
    let cases = [
        Command::Approve {
            step: "a".into(),
            by: Actor::Ui,
        },
        Command::Reject {
            step: "nope".into(),
            by: Actor::Ui,
        },
        Command::Complete {
            step: "a".into(),
            choice: None,
            by: Actor::Ui,
        },
        Command::Resolve {
            step: "a".into(),
            resolution: Resolution::Retry,
            by: Actor::Ui,
        },
    ];
    for c in cases {
        assert!(matches!(
            run.handle(at(1), c),
            Err(EngineError::NotAllowed(_))
        ));
    }
    assert_eq!(run.types(), ["run_started", "step_started"]);
}

// ---------------------------------------------------------------------------
// Conditions and values (ADR-011, ADR-015)

#[test]
fn conditions_skip_steps() {
    let src = procedure_src(
        "inputs:\n  go: {type: bool, default: false}\n",
        &[
            &shell("a", "when: inputs.go\n"),
            &shell("b", "when: steps.a.status == 'skipped'\n"),
        ],
    );
    let (mut run, effects) = Run::start(&src);
    assert_eq!(effects, [execute("b", 1)]);
    assert_eq!(*run.step("a"), StepStatus::Skipped(SkipReason::Condition));
    run.ok(at(1), "b", 1, Values::new());
    assert_eq!(run.status(), RunStatus::Succeeded);
    run.assert_replays();
}

#[test]
fn a_missing_value_in_a_condition_is_false_with_a_warning() {
    let src = procedure_src(
        "",
        &[
            &shell("a", ""),
            &shell("b", "when: steps.a.outputs.changed == true\n"),
        ],
    );
    let (mut run, _) = Run::start(&src);
    let effects = run.ok(at(1), "a", 1, Values::new());
    assert_eq!(effects, [finished(RunStatus::Succeeded)]);
    assert_eq!(*run.step("b"), StepStatus::Skipped(SkipReason::Condition));
    let w = &run.m.state().warnings;
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0].step.as_deref(), Some("b"));
    run.assert_replays();
}

#[test]
fn a_failing_condition_fails_the_step() {
    let src = procedure_src(
        "",
        &[
            &shell("a", ""),
            &shell("b", "when: steps.a.outputs.n > 1\n"),
        ],
    );
    let (mut run, _) = Run::start(&src);
    // A string compared with a number: an evaluation error, not a missing value.
    let effects = run.ok(at(1), "a", 1, values(json!({"n": "many"})));
    assert_eq!(effects, [finished(RunStatus::Failed)]);
    assert_eq!(
        *run.step("b"),
        StepStatus::Failed(FailReason::ConditionError)
    );
    run.assert_replays();
}

#[test]
fn a_missing_reference_fails_the_step() {
    let src = procedure_src(
        "",
        &[
            &shell("a", "when: \"1 == 2\"\n"),
            "id: b\nexecutor: plugin:shell\nrun: echo ${{ steps.a.outputs.x }}\n",
        ],
    );
    let (run, effects) = Run::start(&src);
    assert_eq!(effects, [finished(RunStatus::Failed)]);
    assert_eq!(*run.step("b"), StepStatus::Failed(FailReason::MissingValue));
    let Event::StepFailed { message, .. } = &run.log.records[2].event else {
        panic!("{:?}", run.log.records[2])
    };
    assert!(message.contains("steps.a.outputs.x"), "{message}");
    run.assert_replays();
}

// ---------------------------------------------------------------------------
// Cancel, timeouts, reminders

#[test]
fn cancel_kills_running_steps() {
    let src = procedure_src("", &[&shell("a", ""), &shell("b", "")]);
    let (mut run, _) = Run::start(&src);
    let effects = run
        .handle(at(3), Command::Cancel { by: Actor::Cli })
        .unwrap();
    assert_eq!(
        effects,
        [
            Effect::Kill { step: "a".into() },
            finished(RunStatus::Cancelled)
        ]
    );
    assert_eq!(*run.step("a"), StepStatus::Failed(FailReason::Cancelled));
    assert_eq!(*run.step("b"), StepStatus::Pending);
    assert_eq!(run.status(), RunStatus::Cancelled);
    // The killed process reports late: dropped.
    let late = Outcome::Failed {
        reason: FailReason::PluginCrashed,
        message: "killed".into(),
    };
    assert!(matches!(
        run.m.step_finished(&mut run.log, at(4), "a", 1, late),
        Err(EngineError::Stale { .. })
    ));
    run.assert_replays();
}

#[test]
fn human_timeout_and_reminders() {
    let src = procedure_src(
        "",
        &["id: h\nexecutor: human\ntimeout: 2h\nremind_after: 30m\n"],
    );
    let (mut run, _) = Run::start(&src);
    assert_eq!(run.m.next_wake(), Some(at(30 * 60)));
    assert_eq!(run.tick(at(29 * 60)), []);
    assert_eq!(run.tick(at(30 * 60)), [Effect::Remind { step: "h".into() }]);
    // Reminded once per interval, even when the tick comes late.
    assert_eq!(run.tick(at(31 * 60)), []);
    assert_eq!(run.tick(at(95 * 60)), [Effect::Remind { step: "h".into() }]);
    assert_eq!(run.m.next_wake(), Some(at(120 * 60)));

    assert_eq!(run.tick(at(120 * 60)), [finished(RunStatus::Failed)]);
    assert_eq!(*run.step("h"), StepStatus::Failed(FailReason::Timeout));
    run.assert_replays();
}

#[test]
fn agent_steps_wait_for_an_agent() {
    let src = procedure_src("", &["id: g\nexecutor: agent\n"]);
    let (run, effects) = Run::start(&src);
    assert_eq!(effects, [waiting("g", WaitReason::NeedsAgent, None)]);
    assert_eq!(run.status(), RunStatus::Waiting);
}

// ---------------------------------------------------------------------------
// Resume after a crash (ADR-002)

/// Starts a run, stops "the core" while `a` runs, then resumes.
fn crash_and_resume(src: &str) -> (RunMachine, MemoryLog, Vec<Effect>) {
    let setup = setup_for(src, Values::new());
    let (run, effects) = Run::start_with(setup.clone(), true);
    assert_eq!(effects, [execute("a", 1)]);
    let mut log = run.log;
    let events = log.records.clone();
    let (m, effects) = RunMachine::resume(setup, &events, &mut log, at(60), true).unwrap();
    let replayed = RunState::replay(m.procedure(), &log.records).unwrap();
    assert_eq!(&replayed, m.state());
    (m, log, effects)
}

#[test]
fn an_interrupted_shell_step_waits_for_a_person() {
    let src = procedure_src("", &[&shell("a", ""), &shell("b", "")]);
    let (mut m, mut log, effects) = crash_and_resume(&src);
    assert_eq!(effects, [waiting("a", WaitReason::Interrupted, None)]);

    let retry = Command::Resolve {
        step: "a".into(),
        resolution: Resolution::Retry,
        by: Actor::Cli,
    };
    assert_eq!(
        m.handle(&mut log, at(70), retry).unwrap(),
        [execute("a", 2)]
    );
}

#[test]
fn an_interrupted_step_marked_done() {
    let src = procedure_src("", &[&shell("a", ""), &shell("b", "")]);
    let (mut m, mut log, _) = crash_and_resume(&src);
    let done = Command::Resolve {
        step: "a".into(),
        resolution: Resolution::MarkDone,
        by: Actor::Cli,
    };
    assert_eq!(m.handle(&mut log, at(70), done).unwrap(), [execute("b", 1)]);
}

#[test]
fn an_interrupted_step_cancels_the_run() {
    let src = procedure_src("", &[&shell("a", "")]);
    let (mut m, mut log, _) = crash_and_resume(&src);
    let cancel = Command::Resolve {
        step: "a".into(),
        resolution: Resolution::CancelRun,
        by: Actor::Cli,
    };
    assert_eq!(
        m.handle(&mut log, at(70), cancel).unwrap(),
        [finished(RunStatus::Cancelled)]
    );
    assert_eq!(m.state().status(), RunStatus::Cancelled);
}

#[test]
fn an_interrupted_idempotent_step_runs_again() {
    let src = procedure_src("", &[&shell("a", "idempotent: true\n")]);
    let (m, log, effects) = crash_and_resume(&src);
    assert_eq!(effects, [execute("a", 2)]);
    assert!(matches!(
        log.records[2].event,
        Event::StepRetryScheduled {
            next_attempt: 2,
            ..
        }
    ));
    assert_eq!(m.state().status(), RunStatus::Running);
}

#[test]
fn an_interrupted_idempotent_step_without_attempts_left_fails() {
    let src = procedure_src("", &[&shell("a", "idempotent: true\nretry: 1\n")]);
    let (m, _, effects) = crash_and_resume(&src);
    assert_eq!(effects, [finished(RunStatus::Failed)]);
    assert!(matches!(
        m.state().step("a").unwrap().status,
        StepStatus::Failed(FailReason::PluginCrashed)
    ));
}

#[test]
fn resuming_an_ended_run_does_nothing() {
    let src = procedure_src("", &[&shell("a", "")]);
    let setup = setup_for(&src, Values::new());
    let (mut run, _) = Run::start_with(setup.clone(), true);
    run.ok(at(1), "a", 1, Values::new());
    let events = run.log.records.clone();
    let (m, effects) = RunMachine::resume(setup, &events, &mut run.log, at(9), true).unwrap();
    assert_eq!(effects, []);
    assert_eq!(run.log.records.len(), events.len());
    assert_eq!(m.state().status(), RunStatus::Succeeded);
}

// ---------------------------------------------------------------------------
// The file writer

#[test]
fn procedure_hash_is_sha256() {
    assert_eq!(
        runlog::procedure_hash("abc"),
        "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

/// Runs the walking skeleton against a real file, reopens it and checks the
/// state read back.
#[test]
fn file_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let setup = hello(None);
    let mut writer =
        RunLogWriter::create(dir.path(), &setup.header, ts(T0), HELLO, Masker::default()).unwrap();
    let snapshot =
        std::fs::read_to_string(writer.sidecar_dir().join(runlog::PROCEDURE_SNAPSHOT)).unwrap();
    assert_eq!(snapshot, HELLO);
    assert_eq!(parse_snapshot(&snapshot).unwrap().id, "hello");

    let (mut m, _) = RunMachine::start(setup.clone(), &mut writer, ts(T0), true).unwrap();
    let outputs = values(
        json!({"stdout": "hello world\n", "tricky": ["123", "true", "~", "a: b", "```", "x\n```\ny"]}),
    );
    let outcome = Outcome::Succeeded {
        outputs,
        output_file: Some("greet.1.log".into()),
    };
    m.step_finished(&mut writer, at(1), "greet", 1, outcome)
        .unwrap();
    let path = writer.path().to_path_buf();
    drop(writer);

    // The core restarts: the waiting human step stays waiting.
    let (mut writer, log) = RunLogWriter::open(&path, Masker::default()).unwrap();
    assert_eq!(log.header, setup.header);
    assert!(log.torn.is_none());
    let (mut m2, effects) =
        RunMachine::resume(setup.clone(), &log.events, &mut writer, at(30), true).unwrap();
    assert_eq!(m2.state(), m.state());
    assert_eq!(effects, []);

    let ok = Command::Complete {
        step: "confirm".into(),
        choice: Some("OK".into()),
        by: Actor::Cli,
    };
    m2.handle(&mut writer, at(40), ok).unwrap();
    drop(writer);

    let src = std::fs::read_to_string(&path).unwrap();
    let log = runlog::parse(&src).unwrap();
    let state = RunState::replay(&setup.procedure, &log.events).unwrap();
    assert_eq!(&state, m2.state());
    assert_eq!(state.status(), RunStatus::Succeeded);
    let greet = &state.step("greet").unwrap();
    assert_eq!(
        greet.outputs["tricky"],
        json!(["123", "true", "~", "a: b", "```", "x\n```\ny"])
    );
    assert_eq!(greet.output_file.as_deref(), Some("greet.1.log"));
    // Every line of the file is read back as part of the header or a block.
    assert!(src.contains("```event\nseq: 1\n"), "{src}");
}

#[test]
fn secrets_are_masked_in_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let setup = setup_for(&procedure_src("", &[&shell("a", "")]), Values::new());
    let masker = Masker::new(["s3cr3t-value"]);
    let mut writer =
        RunLogWriter::create(dir.path(), &setup.header, ts(T0), "src", masker).unwrap();
    let (mut m, _) = RunMachine::start(setup, &mut writer, ts(T0), true).unwrap();
    let outcome = Outcome::Failed {
        reason: FailReason::ToolError,
        message: "bad token s3cr3t-value".into(),
    };
    m.step_finished(&mut writer, at(1), "a", 1, outcome)
        .unwrap();
    let src = std::fs::read_to_string(writer.path()).unwrap();
    assert!(!src.contains("s3cr3t-value"), "{src}");
    assert!(src.contains("bad token ***"), "{src}");
    // The state holds what the file holds.
    let Event::StepFailed { message, .. } = &runlog::parse(&src).unwrap().events[2].event else {
        panic!()
    };
    assert_eq!(message, "bad token ***");
    assert_eq!(
        m.state().step("a").unwrap().message.as_deref(),
        Some("bad token ***")
    );
}

#[test]
fn a_torn_block_is_cut_before_appending() {
    let dir = tempfile::tempdir().unwrap();
    let setup = setup_for(&procedure_src("", &[&shell("a", "")]), Values::new());
    let mut writer =
        RunLogWriter::create(dir.path(), &setup.header, ts(T0), "src", Masker::default()).unwrap();
    writer.append(ts(T0), Event::RunStarted).unwrap();
    let path = writer.path().to_path_buf();
    drop(writer);

    // A crash in the middle of writing the next block.
    let mut src = std::fs::read_to_string(&path).unwrap();
    let clean = src.clone();
    src.push_str("\n### 09:00:01 · a · started\n```event\nseq: 2\nat: 2026-");
    std::fs::write(&path, &src).unwrap();

    let (mut writer, log) = RunLogWriter::open(&path, Masker::default()).unwrap();
    assert!(log.torn.is_some());
    assert_eq!(log.events.len(), 1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), clean);

    let rec = writer
        .append(
            at(1),
            Event::StepStarted {
                step: "a".into(),
                attempt: 1,
            },
        )
        .unwrap();
    assert_eq!(rec.seq, 2);
    let log = runlog::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(log.torn.is_none());
    assert_eq!(log.events.len(), 2);
    assert_eq!(log.events[1].line, rec.line);
}

// ---------------------------------------------------------------------------
// Plugin trust (ADR-014)

/// One step with the external plugin `weather`, retried once when it fails.
fn weather(trust: TrustCheck) -> RunSetup {
    let src = "---\nthymbra: 1\nid: t\ncapabilities:\n  plugins: [weather]\n---\n# T\n\n## W\n\n```step\nid: w\nexecutor: plugin:weather\ntool: forecast\nidempotent: true\nretry: 2\n```\n";
    RunSetup {
        trust,
        ..setup_for(src, Values::new())
    }
}

fn approve(step: &str) -> Command {
    Command::Approve {
        step: step.into(),
        by: Actor::Cli,
    }
}

#[test]
fn a_trusted_plugin_runs_at_once() {
    let (run, effects) = Run::start_with(weather(TrustCheck::all()), true);
    assert_eq!(effects, [execute("w", 1)]);
    run.assert_replays();
}

#[test]
fn an_untrusted_plugin_waits_and_an_approval_lets_one_attempt_run() {
    let (mut run, effects) = Run::start_with(weather(TrustCheck::none()), true);
    let plugin = Some(ApprovalSubject::Plugin);
    assert_eq!(effects, [waiting("w", WaitReason::NeedsApproval, plugin)]);
    assert_eq!(
        run.types(),
        ["run_started", "step_waiting"],
        "nothing starts before the approval"
    );
    let effects = run.handle(at(1), approve("w")).unwrap();
    assert_eq!(effects, [execute("w", 1)]);
    run.assert_replays();

    // The approval was for that attempt only: the retry asks again.
    run.fail(at(2), "w", 1);
    let effects = run.tick(at(120));
    assert_eq!(effects, [waiting("w", WaitReason::NeedsApproval, plugin)]);
    let effects = run.handle(at(121), approve("w")).unwrap();
    assert_eq!(effects, [execute("w", 2)]);
    run.ok(at(122), "w", 2, Values::new());
    assert_eq!(run.status(), RunStatus::Succeeded);
    run.assert_replays();
}

#[test]
fn rejecting_an_untrusted_plugin_fails_the_step() {
    let (mut run, _) = Run::start_with(weather(TrustCheck::none()), true);
    let reject = Command::Reject {
        step: "w".into(),
        by: Actor::Cli,
    };
    run.handle(at(1), reject).unwrap();
    assert_eq!(run.step("w"), &StepStatus::Failed(FailReason::Rejected));
    assert_eq!(
        run.status(),
        RunStatus::Failed,
        "not retried: a person said no"
    );
    run.assert_replays();
}

#[test]
fn trusting_the_plugin_starts_the_waiting_step() {
    let trusted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let t = trusted.clone();
    let check =
        TrustCheck::new(move |id| id == "weather" && t.load(std::sync::atomic::Ordering::SeqCst));
    let (mut run, _) = Run::start_with(weather(check), true);
    // Nothing happens while it is still untrusted.
    let effects = run
        .m
        .plugins_trusted(&mut run.log, at(1), Actor::Cli)
        .unwrap();
    assert!(effects.is_empty(), "{effects:?}");
    trusted.store(true, std::sync::atomic::Ordering::SeqCst);
    let effects = run
        .m
        .plugins_trusted(&mut run.log, at(2), Actor::Cli)
        .unwrap();
    assert_eq!(effects, [execute("w", 1)]);
    assert!(run.log.records.iter().any(|r| matches!(
        &r.event,
        Event::Approved {
            what: ApprovalSubject::Plugin,
            by: Actor::Cli,
            ..
        }
    )));
    run.assert_replays();
}

#[test]
fn a_plugin_trusted_while_the_core_was_down_runs_on_resume() {
    let (run, _) = Run::start_with(weather(TrustCheck::none()), true);
    let mut log = run.log;
    let events = log.records.clone();
    let setup = weather(TrustCheck::all());
    let (m, effects) = RunMachine::resume(setup, &events, &mut log, at(10), true).unwrap();
    assert_eq!(effects, [execute("w", 1)]);
    assert!(log.records.iter().any(|r| matches!(
        &r.event,
        Event::Approved {
            what: ApprovalSubject::Plugin,
            by: Actor::Stored,
            ..
        }
    )));
    assert_eq!(m.state().step("w").unwrap().status, StepStatus::Running);
}

/// `git.auto_commit` reports a failure after the run ended (ADR-009); no
/// other event may follow the end.
#[test]
fn only_a_warning_may_follow_the_end() {
    let (mut run, _) = Run::start(&procedure_src("", &[&shell("a", "")]));
    run.ok(at(10), "a", 1, Values::new());
    assert_eq!(run.status(), RunStatus::Succeeded);
    let warning = Event::Warning {
        step: None,
        message: "git.auto_commit: no repository".into(),
    };
    run.log.append(at(20), warning).unwrap();
    let state = RunState::replay(&run.setup.procedure, &run.log.records).unwrap();
    assert_eq!(state.status(), RunStatus::Succeeded);
    assert_eq!(
        state.warnings.last().unwrap().message,
        "git.auto_commit: no repository"
    );
    run.log.append(at(30), Event::RunStarted).unwrap();
    let e = RunState::replay(&run.setup.procedure, &run.log.records).unwrap_err();
    assert!(e.message.contains("already ended"), "{e:?}");
}

// ---------------------------------------------------------------------------
// Agent steps (ADR-012, ADR-004, ADR-018)

const LEASE: &str = "lease-1";

/// An agent step `g` with `extra` lines, then a shell step `b`.
fn agent_src(front: &str, extra: &str) -> String {
    let g = format!("id: g\nexecutor: agent\n{extra}");
    procedure_src(front, &[&g, &shell("b", "")])
}

fn plan(v: serde_json::Value) -> Plan {
    Plan::from_value(v).unwrap()
}

/// A plan inside `procedure_src`'s capabilities (`plugins: [shell]`).
fn restic() -> Plan {
    plan(json!({
        "summary": "Back up",
        "calls": [{"plugin": "shell", "tool": "run", "command": "restic"}]
    }))
}

impl Run {
    /// Agent `claude` claims `g` with `token`.
    fn claim(&mut self, now: Timestamp, token: &str) -> Result<Timestamp, EngineError> {
        let (until, effects) = self
            .m
            .claim(&mut self.log, now, "g", "claude", token.into())?;
        assert_eq!(effects, []);
        Ok(until)
    }

    fn submit(
        &mut self,
        now: Timestamp,
        p: &Plan,
        stored: Option<&Plan>,
    ) -> Result<Vec<Effect>, EngineError> {
        self.m
            .submit_plan(&mut self.log, now, "g", LEASE, p, stored)
    }

    /// Claims `g`, submits `p` and approves it, all at `now`.
    fn started_with(&mut self, now: Timestamp, p: &Plan) {
        self.claim(now, LEASE).unwrap();
        self.submit(now, p, None).unwrap();
        self.handle(now, approve("g")).unwrap();
        assert_eq!(*self.step("g"), StepStatus::Running);
    }

    fn complete(&mut self, now: Timestamp, outputs: Values) -> Result<Vec<Effect>, EngineError> {
        self.m
            .agent_complete(&mut self.log, now, "g", LEASE, outputs)
    }
}

#[test]
fn an_agent_claims_plans_and_finishes_a_step() {
    let (mut run, effects) = Run::start(&agent_src("", ""));
    assert_eq!(effects, [waiting("g", WaitReason::NeedsAgent, None)]);

    assert_eq!(run.claim(at(10), LEASE).unwrap(), at(10 + 300));
    assert_eq!(
        *run.step("g"),
        StepStatus::Claimed {
            agent: "claude".into(),
            lease_until: at(310)
        }
    );
    assert_eq!(run.status(), RunStatus::Running);

    assert_eq!(
        run.submit(at(20), &restic(), None).unwrap(),
        [waiting(
            "g",
            WaitReason::NeedsApproval,
            Some(ApprovalSubject::Plan)
        )]
    );
    // `per_run`: the plan is not kept.
    assert_eq!(run.handle(at(30), approve("g")).unwrap(), []);
    assert_eq!(*run.step("g"), StepStatus::Running);

    let outputs = values(json!({"size": "2 GB"}));
    assert_eq!(
        run.complete(at(40), outputs.clone()).unwrap(),
        [execute("b", 1)]
    );
    assert_eq!(run.m.state().step("g").unwrap().outputs, outputs);
    assert_eq!(
        run.types(),
        [
            "run_started",
            "step_waiting",
            "step_claimed",
            "plan_submitted",
            "step_waiting",
            "approved",
            "step_started",
            "step_succeeded",
            "step_started"
        ]
    );
    run.assert_replays();
}

#[test]
fn a_claim_without_heartbeats_expires_and_a_person_decides() {
    let (mut run, _) = Run::start(&agent_src("", ""));
    run.claim(at(0), LEASE).unwrap();
    assert_eq!(run.m.next_wake(), Some(at(300)));
    assert_eq!(run.m.heartbeat(at(240), "g", LEASE).unwrap(), at(540));
    assert_eq!(run.m.next_wake(), Some(at(540)));
    assert_eq!(run.tick(at(539)), []);

    // No approved plan, so not idempotent: a person decides (ADR-012).
    assert_eq!(
        run.tick(at(540)),
        [waiting("g", WaitReason::Interrupted, None)]
    );
    assert_eq!(&run.types()[3..], ["claim_expired", "step_waiting"]);
    assert!(run.m.heartbeat(at(541), "g", LEASE).is_err());

    // Retry makes the step claimable again.
    let retry = Command::Resolve {
        step: "g".into(),
        resolution: Resolution::Retry,
        by: Actor::Cli,
    };
    assert_eq!(
        run.handle(at(600), retry).unwrap(),
        [waiting("g", WaitReason::NeedsAgent, None)]
    );
    run.claim(at(610), "lease-2").unwrap();
    run.assert_replays();
}

#[test]
fn an_idempotent_agent_step_waits_for_an_agent_again() {
    let (mut run, _) = Run::start(&agent_src("", "idempotent: true\n"));
    run.claim(at(0), LEASE).unwrap();
    assert_eq!(
        run.tick(at(300)),
        [waiting("g", WaitReason::NeedsAgent, None)]
    );
    // A log that ends at `claim_expired` (a crash before the outcome) lets
    // a person decide.
    let records = &run.log.records;
    let cut = RunState::replay(&run.setup.procedure, &records[..records.len() - 1]).unwrap();
    assert_eq!(
        cut.step("g").unwrap().status,
        StepStatus::Waiting {
            reason: WaitReason::Interrupted,
            what: None
        }
    );
    run.claim(at(310), "lease-2").unwrap();
    run.assert_replays();
}

#[test]
fn a_plan_without_calls_makes_the_step_idempotent() {
    let think = plan(json!({"summary": "Think"}));
    let (mut run, _) = Run::start(&agent_src("", ""));
    run.started_with(at(0), &think);
    assert_eq!(run.m.state().step("g").unwrap().attempt, 1);
    // ADR-018: every planned call reads only (there are none).
    assert_eq!(
        run.tick(at(300)),
        [waiting("g", WaitReason::NeedsAgent, None)]
    );
    // The next claim works on attempt 2.
    run.m
        .claim(&mut run.log, at(400), "g", "claude", LEASE.into())
        .unwrap();
    run.submit(at(400), &think, None).unwrap();
    run.handle(at(400), approve("g")).unwrap();
    assert_eq!(run.m.state().step("g").unwrap().attempt, 2);
    run.assert_replays();
}

#[test]
fn the_lease_and_the_timeout_wait_while_a_person_decides() {
    let (mut run, _) = Run::start(&agent_src("", "timeout: 1h\n"));
    run.claim(at(0), LEASE).unwrap();
    run.submit(at(60), &restic(), None).unwrap();
    // Nothing runs out while the plan waits, not even past the timeout.
    assert_eq!(run.m.next_wake(), None);
    assert_eq!(run.tick(at(3 * 3600)), []);
    assert!(run.m.heartbeat(at(3 * 3600), "g", LEASE).is_ok());

    run.handle(at(3 * 3600), approve("g")).unwrap();
    // The lease starts again.
    assert_eq!(run.m.next_wake(), Some(at(3 * 3600 + 300)));
    // The timeout: 1h after the claim, plus the 3h - 1m the plan waited.
    let deadline = 3600 + (3 * 3600 - 60);
    let mut t = 3 * 3600;
    while t + 240 < deadline {
        t += 240;
        run.m.heartbeat(at(t), "g", LEASE).unwrap();
        assert_eq!(run.tick(at(t)), []);
    }
    assert_eq!(run.m.next_wake(), Some(at(deadline)));
    assert_eq!(run.tick(at(deadline)), [finished(RunStatus::Failed)]);
    assert_eq!(*run.step("g"), StepStatus::Failed(FailReason::Timeout));
    let st = run.m.state().step("g").unwrap();
    assert_eq!(
        st.message.as_deref(),
        Some("the agent did not finish within 1h")
    );
    run.assert_replays();
}

#[test]
fn an_idempotent_agent_step_is_tried_again_after_its_timeout() {
    let (mut run, _) = Run::start(&agent_src("", "idempotent: true\nretry: 2\ntimeout: 10m\n"));
    run.started_with(at(0), &restic());
    run.m.heartbeat(at(240), "g", LEASE).unwrap();
    run.m.heartbeat(at(480), "g", LEASE).unwrap();
    assert_eq!(run.m.next_wake(), Some(at(600)));
    assert_eq!(run.tick(at(600)), []);
    assert_eq!(*run.step("g"), StepStatus::RetryScheduled { at: at(630) });
    assert_eq!(
        run.tick(at(630)),
        [waiting("g", WaitReason::NeedsAgent, None)]
    );
    run.m
        .claim(&mut run.log, at(640), "g", "claude", LEASE.into())
        .unwrap();
    run.submit(at(640), &restic(), None).unwrap();
    run.handle(at(640), approve("g")).unwrap();
    assert_eq!(run.m.state().step("g").unwrap().attempt, 2);
    run.assert_replays();
}

#[test]
fn after_a_rejected_plan_the_agent_may_submit_another() {
    let (mut run, _) = Run::start(&agent_src("", "timeout: 1h\n"));
    run.claim(at(0), LEASE).unwrap();
    run.submit(at(60), &restic(), None).unwrap();
    let reject = Command::Reject {
        step: "g".into(),
        by: Actor::Cli,
    };
    assert_eq!(run.handle(at(600), reject).unwrap(), []);
    // The step is the agent's again, with a new lease; the plan is gone.
    assert_eq!(
        *run.step("g"),
        StepStatus::Claimed {
            agent: "claude".into(),
            lease_until: at(900)
        }
    );
    assert_eq!(run.m.state().step("g").unwrap().plan, None);
    assert_eq!(&run.types()[5..], ["rejected", "step_claimed"]);
    // The timeout moved by the 9 minutes the plan waited.
    assert_eq!(run.m.next_wake(), Some(at(900)));
    assert_eq!(run.m.heartbeat(at(800), "g", LEASE).unwrap(), at(1100));

    let narrower = plan(json!({"summary": "Only look"}));
    run.submit(at(900), &narrower, None).unwrap();
    run.handle(at(960), approve("g")).unwrap();
    assert_eq!(*run.step("g"), StepStatus::Running);
    assert_eq!(run.m.state().step("g").unwrap().attempt, 1);
    // 1h from the claim, plus 9m and 1m of waiting.
    let mut t = 960;
    while t + 240 < 3600 + 600 {
        t += 240;
        run.m.heartbeat(at(t), "g", LEASE).unwrap();
    }
    assert_eq!(run.m.next_wake(), Some(at(3600 + 600)));
    run.assert_replays();
}

#[test]
fn a_plan_outside_the_capabilities_writes_nothing() {
    let (mut run, _) = Run::start(&agent_src("", ""));
    run.claim(at(0), LEASE).unwrap();
    let wide = plan(json!({
        "summary": "s",
        "calls": [{"plugin": "http", "tool": "request", "hosts": ["x.example.com"]}]
    }));
    let before = run.log.records.len();
    match run.submit(at(10), &wide, None) {
        Err(EngineError::BadPlan(m)) => {
            assert!(m.contains("plugin `http` is not in"), "{m}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(run.log.records.len(), before);
    // The agent may send a narrower one, but only one per claim.
    run.submit(at(20), &restic(), None).unwrap();
    let e = run.submit(at(30), &restic(), None).unwrap_err();
    assert!(e.to_string().contains("already has a plan"), "{e}");
    run.assert_replays();
}

#[test]
fn a_step_narrows_what_its_plan_may_ask() {
    let (mut run, _) = Run::start(&agent_src("", "capabilities:\n  plugins: []\n"));
    run.claim(at(0), LEASE).unwrap();
    assert!(matches!(
        run.submit(at(10), &restic(), None),
        Err(EngineError::BadPlan(_))
    ));
    assert_eq!(
        run.m.step_capabilities("g").unwrap().plugins,
        Vec::<String>::new()
    );
}

#[test]
fn a_once_plan_passes_when_the_stored_plan_covers_it() {
    let src = agent_src("plan_approval: once\n", "");
    let narrower = plan(json!({"summary": "Check only"}));

    // Nothing stored yet: a person approves, and the plan is to be kept.
    let (mut run, _) = Run::start(&src);
    run.claim(at(0), LEASE).unwrap();
    run.submit(at(10), &restic(), None).unwrap();
    assert_eq!(
        run.handle(at(20), approve("g")).unwrap(),
        [Effect::RememberPlan {
            step: "g".into(),
            plan: restic()
        }]
    );

    // Covered: approved at once, `by: stored`, and the stored plan stays.
    let (mut run, _) = Run::start(&src);
    run.claim(at(0), LEASE).unwrap();
    assert_eq!(run.submit(at(10), &narrower, Some(&restic())).unwrap(), []);
    assert_eq!(*run.step("g"), StepStatus::Running);
    let by = run.log.records.iter().find_map(|r| match &r.event {
        Event::Approved {
            what: ApprovalSubject::Plan,
            by,
            ..
        } => Some(*by),
        _ => None,
    });
    assert_eq!(by, Some(Actor::Stored));
    run.assert_replays();

    // Wider than the stored plan: a person decides.
    let (mut run, _) = Run::start(&src);
    run.claim(at(0), LEASE).unwrap();
    let wait_plan = waiting("g", WaitReason::NeedsApproval, Some(ApprovalSubject::Plan));
    assert_eq!(
        run.submit(at(10), &restic(), Some(&narrower)).unwrap(),
        std::slice::from_ref(&wait_plan)
    );

    // `per_run` never uses a stored plan.
    let (mut run, _) = Run::start(&agent_src("", ""));
    run.claim(at(0), LEASE).unwrap();
    assert_eq!(
        run.submit(at(10), &restic(), Some(&restic())).unwrap(),
        [wait_plan]
    );
}

#[test]
fn only_the_agent_with_the_lease_may_act() {
    let (mut run, _) = Run::start(&agent_src("", ""));
    assert!(run.m.heartbeat(at(0), "g", LEASE).is_err(), "not claimed");
    run.claim(at(0), LEASE).unwrap();
    let e = run
        .m
        .claim(&mut run.log, at(1), "g", "other", "lease-2".into())
        .unwrap_err();
    assert!(e.to_string().contains("already claimed by claude"), "{e}");
    assert!(run.m.heartbeat(at(2), "g", "lease-2").is_err());
    assert!(
        run.m
            .submit_plan(&mut run.log, at(2), "g", "lease-2", &restic(), None)
            .is_err()
    );
    assert!(
        run.m
            .agent_fail(&mut run.log, at(2), "g", "lease-2", "x".into())
            .is_err()
    );
    let e = run
        .m
        .claim(&mut run.log, at(3), "b", "claude", "l".into())
        .unwrap_err();
    assert!(e.to_string().contains("not an agent step"), "{e}");
    let e = run
        .m
        .claim(&mut run.log, at(3), "nope", "claude", "l".into())
        .unwrap_err();
    assert!(e.to_string().contains("unknown step"), "{e}");

    // Finishing needs an approved plan.
    let e = run.complete(at(4), Values::new()).unwrap_err();
    assert!(e.to_string().contains("submit a plan"), "{e}");
    run.submit(at(5), &restic(), None).unwrap();
    let e = run.complete(at(6), Values::new()).unwrap_err();
    assert!(e.to_string().contains("waits for a person"), "{e}");
    run.assert_replays();
}

#[test]
fn an_agent_that_gives_up_fails_the_step_without_a_retry() {
    let extra = "idempotent: true\nretry: 3\non_failure: continue\n";
    let (mut run, _) = Run::start(&agent_src("", extra));
    run.claim(at(0), LEASE).unwrap();
    let effects = run
        .m
        .agent_fail(&mut run.log, at(10), "g", LEASE, "the disk is full".into())
        .unwrap();
    assert_eq!(effects, [execute("b", 1)]);
    assert_eq!(*run.step("g"), StepStatus::Failed(FailReason::AgentFailed));
    let st = run.m.state().step("g").unwrap();
    assert_eq!(st.message.as_deref(), Some("the disk is full"));
    assert_eq!(st.attempt, 1);
    run.assert_replays();
}

#[test]
fn a_restart_ends_every_claim() {
    let src = agent_src("", "");
    let setup = setup_for(&src, Values::new());
    let resume = |run: Run| {
        let mut log = run.log;
        let events = log.records.clone();
        let (m, effects) =
            RunMachine::resume(setup.clone(), &events, &mut log, at(60), true).unwrap();
        let replayed = RunState::replay(m.procedure(), &log.records).unwrap();
        assert_eq!(&replayed, m.state());
        assert_eq!(m.state().step("g").unwrap().agent, None);
        effects
    };

    // The plan waits for a person, but the lease was in memory only. No
    // approved plan: a person decides.
    let (mut run, _) = Run::start_with(setup.clone(), true);
    run.claim(at(0), LEASE).unwrap();
    run.submit(at(10), &restic(), None).unwrap();
    assert_eq!(resume(run), [waiting("g", WaitReason::Interrupted, None)]);

    // Running with a plan that only reads: an agent may claim it again.
    let (mut run, _) = Run::start_with(setup.clone(), true);
    run.started_with(at(0), &plan(json!({"summary": "Think"})));
    assert_eq!(resume(run), [waiting("g", WaitReason::NeedsAgent, None)]);
}

#[test]
fn an_agent_result_can_wait_for_review() {
    let (mut run, _) = Run::start(&agent_src("", "approval: after\n"));
    run.started_with(at(0), &restic());
    let outputs = values(json!({"ok": true}));
    assert_eq!(
        run.complete(at(30), outputs.clone()).unwrap(),
        [waiting(
            "g",
            WaitReason::NeedsApproval,
            Some(ApprovalSubject::After)
        )]
    );
    assert_eq!(run.m.state().step("g").unwrap().agent, None, "claim ended");
    assert_eq!(run.m.next_wake(), None);
    assert_eq!(run.handle(at(40), approve("g")).unwrap(), [execute("b", 1)]);
    assert_eq!(run.m.state().step("g").unwrap().outputs, outputs);
    run.assert_replays();
}

#[test]
fn cancelling_ends_an_agent_step() {
    let (mut run, _) = Run::start(&agent_src("", ""));
    run.started_with(at(0), &restic());
    let cancel = Command::Cancel { by: Actor::Cli };
    assert_eq!(
        run.handle(at(30), cancel).unwrap(),
        [finished(RunStatus::Cancelled)]
    );
    assert_eq!(*run.step("g"), StepStatus::Failed(FailReason::Cancelled));
    let e = run.complete(at(31), Values::new()).unwrap_err();
    assert!(e.to_string().contains("ended"), "{e}");
    assert_eq!(run.m.next_wake(), None);
    run.assert_replays();
}

#[test]
fn the_task_text_gets_the_run_values() {
    let src = "---\nthymbra: 1\nid: t\ninputs:\n  folder: {type: string, default: photos}\n---\n# T\n\n## Back up\n\nBack up ${{ inputs.folder }} and report the size.\n\n```step\nid: g\nexecutor: agent\n```\n";
    let setup = setup_for(src, values(json!({"folder": "photos"})));
    let (run, effects) = Run::start_with(setup, true);
    assert_eq!(effects, [waiting("g", WaitReason::NeedsAgent, None)]);
    let task = run.m.agent_task("g").unwrap();
    assert!(
        task.contains("Back up photos and report the size."),
        "{task:?}"
    );
}

// ---------------------------------------------------------------------------
// Agents' calls (ADR-018)

/// A call of `restic snapshots` with `status`.
fn call(status: runlog::ToolCallStatus) -> ToolCallRecord {
    ToolCallRecord {
        plugin: "shell".into(),
        tool: "run".into(),
        args: json!({"run": "restic snapshots"}),
        status,
        duration_ms: 5,
        message: None,
        output_file: None,
    }
}

/// What a call of `rclone` needs beyond [`restic`].
fn rclone() -> Plan {
    plan(json!({
        "summary": "One more call: run `rclone`",
        "calls": [{"plugin": "shell", "tool": "run", "command": "rclone"}]
    }))
}

fn denied() -> ToolCallRecord {
    ToolCallRecord {
        message: Some("not in the plan".into()),
        ..call(runlog::ToolCallStatus::Denied)
    }
}

#[test]
fn a_call_holds_the_lease_while_it_runs() {
    let (mut run, _) = Run::start(&agent_src("", "timeout: 1h\n"));
    run.claim(at(0), LEASE).unwrap();
    let e = run.m.call_grant(at(1), "g", LEASE).unwrap_err();
    assert!(e.to_string().contains("no approved plan"), "{e}");
    run.submit(at(0), &restic(), None).unwrap();
    run.handle(at(0), approve("g")).unwrap();

    let grant = run.m.call_grant(at(10), "g", LEASE).unwrap();
    assert_eq!((grant.attempt, grant.number), (1, 1));
    assert_eq!(grant.plan, restic());
    assert_eq!(grant.deadline, at(3600));
    assert!(run.m.call_grant(at(10), "g", "someone-else").is_err());
    run.m.start_call("g");

    // One call at a time, and the step cannot end meanwhile.
    let e = run.m.call_grant(at(11), "g", LEASE).unwrap_err();
    assert!(e.to_string().contains("still running"), "{e}");
    let e = run.complete(at(11), Values::new()).unwrap_err();
    assert!(e.to_string().contains("still running"), "{e}");

    // The agent waits for the call and sends no heartbeat: the lease does
    // not run out, the timeout still counts.
    assert_eq!(run.m.next_wake(), Some(at(3600)));
    assert_eq!(run.tick(at(600)), []);
    assert_eq!(*run.step("g"), StepStatus::Running);
    let ok = call(runlog::ToolCallStatus::Ok);
    run.m.end_call(&mut run.log, at(600), "g", ok).unwrap();
    // The lease starts again when the call ends.
    assert_eq!(run.m.next_wake(), Some(at(900)));
    assert_eq!(run.m.state().step("g").unwrap().calls, 1);
    assert_eq!(run.m.call_grant(at(601), "g", LEASE).unwrap().number, 2);
    assert_eq!(run.types().last().unwrap(), "tool_called");

    run.complete(at(610), Values::new()).unwrap();
    assert_eq!(*run.step("g"), StepStatus::Succeeded);
    run.assert_replays();
}

#[test]
fn a_denied_call_is_logged_and_the_step_runs_on() {
    let (mut run, _) = Run::start(&agent_src("", ""));
    run.started_with(at(0), &restic());
    run.m.deny_call(&mut run.log, at(5), "g", denied()).unwrap();
    let last = &run.log.records.last().unwrap().event;
    assert!(
        matches!(last, Event::ToolCalled { status: runlog::ToolCallStatus::Denied, message: Some(m), .. } if m == "not in the plan"),
        "{last:?}"
    );
    assert_eq!(*run.step("g"), StepStatus::Running);
    assert_eq!(run.m.call_grant(at(6), "g", LEASE).unwrap().number, 2);
    run.assert_replays();
}

#[test]
fn an_approved_plan_extension_widens_the_plan() {
    let (mut run, _) = Run::start(&agent_src("plan_approval: once\n", "timeout: 1h\n"));
    run.claim(at(0), LEASE).unwrap();
    run.submit(at(0), &restic(), None).unwrap();
    // The plan's own approval is kept for the next runs.
    assert_eq!(run.handle(at(0), approve("g")).unwrap().len(), 1);

    let effects = run
        .m
        .ask_extension(&mut run.log, at(60), "g", denied(), &rclone())
        .unwrap();
    let what = Some(ApprovalSubject::PlanExtension);
    assert_eq!(effects, [waiting("g", WaitReason::NeedsApproval, what)]);
    assert_eq!(
        *run.step("g"),
        StepStatus::Waiting {
            reason: WaitReason::NeedsApproval,
            what
        }
    );
    let st = run.m.state().step("g").unwrap();
    assert_eq!(st.extension, Some(rclone().to_value()));
    assert_eq!(st.agent.as_deref(), Some("claude"));

    // Calls wait too; so do the lease and the timeout.
    let e = run.m.call_grant(at(61), "g", LEASE).unwrap_err();
    assert!(e.to_string().contains("plan extension"), "{e}");
    assert_eq!(run.m.next_wake(), None);
    assert_eq!(run.tick(at(900)), []);

    // Approved: the plan grows, and with `once` the wider plan is kept.
    let wider = restic().extended(&rclone());
    assert_eq!(wider.calls.len(), 2);
    assert_eq!(
        run.handle(at(1000), approve("g")).unwrap(),
        [Effect::RememberPlan {
            step: "g".into(),
            plan: wider.clone()
        }]
    );
    assert_eq!(*run.step("g"), StepStatus::Running);
    let st = run.m.state().step("g").unwrap();
    assert_eq!(st.plan, Some(wider.to_value()));
    assert_eq!(st.extension, None);
    assert_eq!(run.m.call_grant(at(1001), "g", LEASE).unwrap().plan, wider);
    let types = run.types();
    assert_eq!(
        &types[types.len() - 3..],
        ["tool_called", "step_waiting", "approved"]
    );
    // The lease starts again at the decision; the timeout moved by the wait.
    assert_eq!(run.m.next_wake(), Some(at(1300)));
    run.m.heartbeat(at(1200), "g", LEASE).unwrap();
    assert_eq!(run.m.next_wake(), Some(at(1500)));
    run.assert_replays();
}

#[test]
fn a_rejected_plan_extension_leaves_the_plan() {
    let (mut run, _) = Run::start(&agent_src("", ""));
    run.started_with(at(0), &restic());
    run.m
        .ask_extension(&mut run.log, at(10), "g", denied(), &rclone())
        .unwrap();
    let reject = Command::Reject {
        step: "g".into(),
        by: Actor::Cli,
    };
    assert_eq!(run.handle(at(20), reject).unwrap(), []);
    assert_eq!(*run.step("g"), StepStatus::Running);
    let st = run.m.state().step("g").unwrap();
    assert_eq!(st.plan, Some(restic().to_value()));
    assert_eq!(st.extension, None);
    assert_eq!(run.m.call_grant(at(21), "g", LEASE).unwrap().plan, restic());
    run.assert_replays();
}

#[test]
fn ending_the_step_stops_its_call() {
    let kill = Effect::Kill { step: "g".into() };

    // The agent gives up.
    let (mut run, _) = Run::start(&agent_src("", ""));
    run.started_with(at(0), &restic());
    run.m.call_grant(at(1), "g", LEASE).unwrap();
    run.m.start_call("g");
    let effects = run
        .m
        .agent_fail(&mut run.log, at(10), "g", LEASE, "no".into())
        .unwrap();
    assert!(effects.contains(&kill), "{effects:?}");

    // The run is cancelled; the call's late end is not logged.
    let (mut run, _) = Run::start(&agent_src("", ""));
    run.started_with(at(0), &restic());
    run.m.call_grant(at(1), "g", LEASE).unwrap();
    run.m.start_call("g");
    let cancel = Command::Cancel { by: Actor::Cli };
    assert!(run.handle(at(5), cancel).unwrap().contains(&kill));
    let late = call(runlog::ToolCallStatus::Error);
    assert!(run.m.end_call(&mut run.log, at(6), "g", late).is_err());
    assert_eq!(run.types().last().unwrap(), "run_cancelled");

    // The step times out; the killed call is still logged with it.
    let (mut run, _) = Run::start(&agent_src("", "timeout: 10m\non_failure: continue\n"));
    run.started_with(at(0), &restic());
    run.m.call_grant(at(1), "g", LEASE).unwrap();
    run.m.start_call("g");
    let effects = run.tick(at(600));
    assert!(effects.contains(&kill), "{effects:?}");
    assert_eq!(*run.step("g"), StepStatus::Failed(FailReason::Timeout));
    let late = call(runlog::ToolCallStatus::Error);
    run.m.end_call(&mut run.log, at(601), "g", late).unwrap();
    assert_eq!(run.types().last().unwrap(), "tool_called");
    run.assert_replays();
}

#[test]
fn a_restart_ends_a_claim_that_waits_for_an_extension() {
    let (mut run, _) = Run::start(&agent_src("", ""));
    run.started_with(at(0), &restic());
    run.m
        .ask_extension(&mut run.log, at(10), "g", denied(), &rclone())
        .unwrap();
    let events = run.log.records.clone();
    let (m, _) =
        RunMachine::resume(run.setup.clone(), &events, &mut run.log, at(60), true).unwrap();
    // Its plan has a shell call: not idempotent, so a person decides.
    assert_eq!(
        m.state().step("g").unwrap().status,
        StepStatus::Waiting {
            reason: WaitReason::Interrupted,
            what: None
        }
    );
    assert_eq!(m.state().step("g").unwrap().extension, None);
}

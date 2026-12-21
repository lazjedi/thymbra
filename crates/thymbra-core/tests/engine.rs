//! The engine with a real workspace folder, real shell steps (the helper
//! program in `test-helper/`) and a fake clock: the walking skeleton
//! (`docs/testing/walking-skeleton.md`) without the CLI and IPC, which come
//! with step 4c.

#[path = "support/git.rs"]
mod git_support;
mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use git_support::{git, repo};
use indexmap::IndexMap;
use jiff::Timestamp;
use serde_json::json;
use support::http_server::Server;
use thymbra_core::approvals::ApprovalStore;
use thymbra_core::clock::{Clock, FakeClock};
use thymbra_core::engine::{Engine, EngineEvent, EngineNotice, Error};
use thymbra_core::run::{Command, Notice, RunStatus, StepStatus};
use thymbra_core::runlog::{
    Actor, ApprovalSubject, Event, FailReason, OccurrenceSkipReason, Resolution, SkipReason,
    ToolCallStatus, Trigger, WaitReason, store,
};
use thymbra_core::secrets::{Mode, SecretStore};
use thymbra_core::views;
use thymbra_core::workspace::{LockError, Workspace};
use tokio::sync::broadcast;
use ulid::Ulid;

/// The helper program, as a path that needs no quoting in `run:`.
fn helper() -> String {
    let path = env!("CARGO_BIN_EXE_thymbra-test-helper").replace('\\', "/");
    assert!(
        !path.contains(' '),
        "the tests need a target folder without spaces: {path}"
    );
    path
}

struct World {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    clock: Arc<FakeClock>,
    approvals: ApprovalStore,
}

impl World {
    fn new(procedures: &[(&str, String)], start: &str) -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        std::fs::create_dir_all(root.join("procedures")).unwrap();
        std::fs::write(root.join("thymbra.toml"), "").unwrap();
        for (name, src) in procedures {
            std::fs::write(root.join("procedures").join(name), src).unwrap();
        }
        let approvals = ApprovalStore::at(dir.path().join("config").join("approvals.toml"), &root);
        World {
            root,
            clock: Arc::new(FakeClock::new(ts(start))),
            approvals,
            _dir: dir,
        }
    }

    fn engine(&self) -> Result<Engine, Error> {
        let ws = Workspace::open(&self.root).unwrap();
        Engine::open(ws, self.clock.clone(), self.approvals.clone())
    }

    /// Opens the engine again after the previous one was dropped. Tests in
    /// this binary run in parallel and spawn programs; a child forked by
    /// another thread holds a copy of every open file, the lock included,
    /// until it calls `exec` (seen on macOS). A real restart is a new process,
    /// so this wait is only needed here.
    fn reopen(&self) -> Engine {
        for _ in 0..200 {
            match self.engine() {
                Err(Error::Lock(LockError::Held(_))) => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                other => return other.unwrap(),
            }
        }
        panic!("the workspace lock was not released");
    }

    fn write(&self, name: &str, src: &str) {
        std::fs::write(self.root.join("procedures").join(name), src).unwrap();
    }

    /// The secrets the engine reads, in a file: never the real keychain.
    fn secrets(&self) -> SecretStore {
        SecretStore::at(
            self._dir.path().join("config").join("secrets.toml"),
            Mode::File,
        )
    }

    fn scan(&self) -> store::RunScan {
        store::scan(&self.root.join("runs"), None)
    }
}

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

/// Waits for the next plugin step to end and records it.
async fn finish_step(engine: &mut Engine) {
    let f = tokio::time::timeout(Duration::from_secs(20), engine.next_finished())
        .await
        .expect("a step ended");
    engine.on_finished(f);
}

fn notices(rx: &mut broadcast::Receiver<EngineEvent>) -> Vec<EngineNotice> {
    let mut out = Vec::new();
    while let Ok(e) = rx.try_recv() {
        if let EngineEvent::Notice { notice, .. } = e {
            out.push(notice);
        }
    }
    out
}

fn only_open_run(engine: &Engine) -> Ulid {
    let open: Vec<Ulid> = engine.open_runs().map(|(id, _)| id).collect();
    assert_eq!(open.len(), 1, "{open:?}");
    open[0]
}

fn step_status(engine: &Engine, run: Ulid, step: &str) -> StepStatus {
    let (_, m) = engine.open_runs().find(|(id, _)| *id == run).unwrap();
    m.unwrap().state().step(step).unwrap().status.clone()
}

fn hello() -> String {
    format!(
        r#"---
thymbra: 1
id: hello
schedule: every 1m
tz: UTC
inputs:
  name: {{type: string, default: world}}
capabilities:
  plugins: [shell]
---
# Hello

## Say hello

```step
id: greet
executor: plugin:shell
run: {} args "hello ${{{{ inputs.name }}}}"
```

## Confirm

```step
id: confirm
executor: human
choice: [OK, Not OK]
```
"#,
        helper()
    )
}

#[tokio::test]
async fn walking_skeleton() {
    let w = World::new(&[("hello.md", hello())], "2026-12-14T09:00:30Z");
    let mut engine = w.engine().unwrap();
    let mut events = engine.subscribe();
    assert!(engine.problems().is_empty(), "{:?}", engine.problems());
    assert_eq!(engine.next_wake(), Some(ts("2026-12-14T09:01:00Z")));

    // The next minute starts a run; it waits for the procedure approval (ADR-004).
    w.clock.set(ts("2026-12-14T09:01:00Z"));
    engine.tick();
    let run = only_open_run(&engine);
    assert_eq!(
        notices(&mut events),
        [EngineNotice::Run(Notice::Waiting {
            step: None,
            reason: WaitReason::NeedsApproval,
            what: Some(ApprovalSubject::Procedure)
        })]
    );
    // For the UI's *Needs you*: the run waits for its procedure's approval.
    let view = views::run_view(&w.scan().runs[0]);
    assert_eq!(view.title.as_deref(), Some("Hello"));
    assert_eq!(
        view.waiting,
        [views::Waiting {
            step: None,
            title: "Hello".into(),
            reason: WaitReason::NeedsApproval,
            what: Some(ApprovalSubject::Procedure),
            since: None,
        }]
    );

    // Approving changes the procedure list: the UI reads it again.
    engine.approve_procedure("hello", Actor::Cli).unwrap();
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|e| matches!(e, EngineEvent::ProceduresChanged))
    );
    assert_eq!(step_status(&engine, run, "greet"), StepStatus::Running);
    finish_step(&mut engine).await;
    assert_eq!(step_status(&engine, run, "greet"), StepStatus::Succeeded);
    assert!(matches!(
        step_status(&engine, run, "confirm"),
        StepStatus::Waiting {
            reason: WaitReason::NeedsInput,
            ..
        }
    ));

    // greet's stdout is in its output file, as one argument.
    let scan = w.scan();
    let stored = views::find(&scan, &run.to_string()).unwrap();
    let out = std::fs::read_to_string(stored.path.with_extension("d").join("greet.1.log")).unwrap();
    assert!(out.contains("[hello world]\n"), "{out}");
    let view = views::run_view(stored);
    assert_eq!(view.status, Some(RunStatus::Waiting));
    assert_eq!(view.started_at, Some(ts("2026-12-14T09:01:00Z")));
    assert_eq!(view.ended_at, None);
    assert_eq!(
        view.waiting,
        [views::Waiting {
            step: Some("confirm".into()),
            title: "Confirm".into(),
            reason: WaitReason::NeedsInput,
            what: None,
            since: Some(ts("2026-12-14T09:01:00Z")),
        }]
    );
    assert_eq!(views::runs(&scan, None, Some(RunStatus::Waiting)).len(), 1);

    // `overlap: skip`: the next minute is recorded in the waiting run, no new file.
    w.clock.set(ts("2026-12-14T09:02:00Z"));
    engine.tick();
    assert_eq!(w.scan().runs.len(), 1);
    assert!(
        notices(&mut events).contains(&EngineNotice::OverlapSkipped {
            scheduled_for: ts("2026-12-14T09:02:00Z")
        })
    );

    // Complete with a short id; the run ends `succeeded`.
    let short = &run.to_string()[..10];
    let done = Command::Complete {
        step: "confirm".into(),
        choice: Some("OK".into()),
        by: Actor::Cli,
    };
    engine.command(short, done).unwrap();
    assert_eq!(engine.open_runs().count(), 0);
    let scan = w.scan();
    let detail = views::run_detail(&scan.runs[0]);
    assert!(detail.view.waiting.is_empty());
    assert!(detail.view.ended_at.is_some());
    let (_, state) = detail.state.unwrap();
    assert_eq!(state.status(), RunStatus::Succeeded);
    assert_eq!(
        state.step("confirm").unwrap().outputs["choice"],
        json!("OK")
    );
    assert!(detail.events.iter().any(|e| matches!(
        e.event,
        Event::OccurrenceSkipped {
            reason: OccurrenceSkipReason::Overlap,
            ..
        }
    )));
    // A command for an ended run says so.
    let again = engine.command(short, Command::Cancel { by: Actor::Cli });
    assert!(
        matches!(again, Err(Error::Ended(id)) if id == run),
        "{again:?}"
    );

    // A manual run with an input.
    let inputs: IndexMap<String, String> = [("name".to_string(), "Laz O'Brien".to_string())]
        .into_iter()
        .collect();
    let manual = engine.start_run("hello", &inputs).unwrap();
    finish_step(&mut engine).await;
    let scan = w.scan();
    let stored = views::find(&scan, &manual.to_string()).unwrap();
    assert_eq!(stored.log.header.trigger, Trigger::Manual);
    let out = std::fs::read_to_string(stored.path.with_extension("d").join("greet.1.log")).unwrap();
    assert!(out.contains("[hello Laz O'Brien]\n"), "{out}");
    assert!(engine.problems().is_empty(), "{:?}", engine.problems());
}

#[tokio::test]
async fn a_second_engine_is_refused() {
    let w = World::new(&[("hello.md", hello())], "2026-12-14T09:00:30Z");
    let _first = w.engine().unwrap();
    let second = w.engine();
    assert!(
        matches!(second, Err(Error::Lock(LockError::Held(_)))),
        "{second:?}"
    );
}

fn slow() -> String {
    format!(
        "---\nthymbra: 1\nid: slow\ncapabilities:\n  plugins: [shell]\n---\n# Slow\n\n## Wait\n\n```step\nid: wait\nexecutor: plugin:shell\nrun: {} sleep 60000\n```\n",
        helper()
    )
}

#[tokio::test]
async fn a_crash_during_a_shell_step_waits_for_a_person() {
    let w = World::new(&[("slow.md", slow())], "2026-12-14T09:00:00Z");
    let mut engine = w.engine().unwrap();
    engine.approve_procedure("slow", Actor::Cli).unwrap();
    let run = engine.start_run("slow", &IndexMap::new()).unwrap();
    assert_eq!(step_status(&engine, run, "wait"), StepStatus::Running);

    // The core stops while the step runs; a new one starts.
    drop(engine);
    let mut engine = w.reopen();
    // It was announced while the engine opened (ADR-002).
    let early = engine.take_early_events();
    assert!(
        early.iter().any(|e| matches!(
            e,
            EngineEvent::Notice {
                notice: EngineNotice::Run(Notice::Waiting {
                    reason: WaitReason::Interrupted,
                    ..
                }),
                ..
            }
        )),
        "{early:?}"
    );
    assert!(engine.take_early_events().is_empty());
    // A shell step is not idempotent: it is not run again by itself (ADR-002).
    assert!(matches!(
        step_status(&engine, run, "wait"),
        StepStatus::Waiting {
            reason: WaitReason::Interrupted,
            ..
        }
    ));
    let retry = Command::Resolve {
        step: "wait".into(),
        resolution: Resolution::Retry,
        by: Actor::Cli,
    };
    engine.command(&run.to_string(), retry).unwrap();
    assert_eq!(step_status(&engine, run, "wait"), StepStatus::Running);

    // Cancel kills it; the killed process's result is dropped.
    engine
        .command(&run.to_string(), Command::Cancel { by: Actor::Cli })
        .unwrap();
    assert_eq!(engine.open_runs().count(), 0);
    let f = tokio::time::timeout(Duration::from_secs(20), engine.next_finished())
        .await
        .unwrap();
    assert!(matches!(
        f.outcome,
        thymbra_core::run::Outcome::Failed {
            reason: FailReason::Cancelled,
            ..
        }
    ));
    engine.on_finished(f);
    let scan = w.scan();
    let (_, state) = views::run_state(&scan.runs[0]).unwrap();
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert_eq!(state.step("wait").unwrap().attempt, 2);
    assert!(engine.problems().is_empty(), "{:?}", engine.problems());
}

#[tokio::test]
async fn a_failing_shell_step_fails_the_run() {
    let src = format!(
        "---\nthymbra: 1\nid: fail\ncapabilities:\n  plugins: [shell]\n---\n# Fail\n\n## Bad\n\n```step\nid: bad\nexecutor: plugin:shell\nrun: {} exit 3\n```\n\n## Never\n\n```step\nid: never\nexecutor: human\n```\n",
        helper()
    );
    let w = World::new(&[("fail.md", src)], "2026-12-14T09:00:00Z");
    let mut engine = w.engine().unwrap();
    engine.approve_procedure("fail", Actor::Cli).unwrap();
    engine.start_run("fail", &IndexMap::new()).unwrap();
    finish_step(&mut engine).await;
    let scan = w.scan();
    let (_, state) = views::run_state(&scan.runs[0]).unwrap();
    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(
        state.step("bad").unwrap().status,
        StepStatus::Failed(FailReason::ToolError)
    );
    assert_eq!(
        state.step("never").unwrap().status,
        StepStatus::Skipped(SkipReason::UpstreamFailed)
    );
}

#[tokio::test]
async fn step_output_is_sent_live_masked() {
    let src = format!(
        r#"---
thymbra: 1
id: talk
capabilities:
  plugins: [shell]
  secrets: [tok]
---
# Talk

## Say

```step
id: say
executor: plugin:shell
secrets: [tok]
env:
  TOK: ${{{{ secrets.tok }}}}
run: {h} env TOK
```

## Count

```step
id: count
executor: plugin:shell
run: {h} lines 3
```
"#,
        h = helper()
    );
    let w = World::new(&[("talk.md", src)], "2026-12-16T09:00:00Z");
    w.secrets()
        .set("tok", "s3cret-value", ts("2026-12-16T08:00:00Z"))
        .unwrap();
    let mut engine = w.engine().unwrap();
    let mut rx = engine.subscribe_output();
    engine.approve_procedure("talk", Actor::Cli).unwrap();
    let run = engine.start_run("talk", &IndexMap::new()).unwrap();
    finish_step(&mut engine).await;
    finish_step(&mut engine).await;

    let mut lines = Vec::new();
    while let Ok(l) = rx.try_recv() {
        assert_eq!(l.run_id, run);
        assert_eq!(l.procedure_id, "talk");
        assert_eq!(l.attempt, 1);
        lines.push((l.step, l.line));
    }
    let say: Vec<&str> = lines
        .iter()
        .filter(|(s, _)| s == "say")
        .map(|(_, l)| l.as_str())
        .collect();
    // The command line first, as in the file; the secret as `***`.
    assert_eq!(say.len(), 2, "{lines:?}");
    assert!(say[0].starts_with("$ "), "{say:?}");
    assert_eq!(say[1], "***");
    let count: Vec<&str> = lines
        .iter()
        .filter(|(s, _)| s == "count")
        .map(|(_, l)| l.as_str())
        .skip(1)
        .collect();
    assert_eq!(count, ["line 1", "line 2", "line 3"]);
    assert!(!lines.iter().any(|(_, l)| l.contains("s3cret")));
}

fn every_minute(tz_line: &str) -> String {
    format!(
        "---\nthymbra: 1\nid: check\nschedule: every 1m\n{tz_line}---\n# Check\n\n## Look\n\n```step\nid: look\nexecutor: human\n```\n"
    )
}

#[tokio::test]
async fn an_invalid_procedure_pauses_its_schedule() {
    let w = World::new(
        &[("check.md", every_minute("tz: UTC\n"))],
        "2026-12-14T09:00:30Z",
    );
    let mut engine = w.engine().unwrap();
    w.clock.set(ts("2026-12-14T09:01:00Z"));
    engine.tick();
    let run = only_open_run(&engine);
    let done = Command::Complete {
        step: "look".into(),
        choice: None,
        by: Actor::Cli,
    };
    engine.command(&run.to_string(), done).unwrap();

    // Broken: `schedule` without `tz`. Nothing runs, and subscribers hear
    // about it once (ADR-007).
    let mut events = engine.subscribe();
    w.write("check.md", &every_minute(""));
    engine.reload().unwrap();
    engine.reload().unwrap();
    let heard: Vec<EngineEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    // The list changed once; the UI reads it again then.
    let changed = heard
        .iter()
        .filter(|e| matches!(e, EngineEvent::ProceduresChanged))
        .count();
    assert_eq!(changed, 1, "{heard:?}");
    let invalid: Vec<&EngineEvent> = heard
        .iter()
        .filter(|e| matches!(e, EngineEvent::Invalid { .. }))
        .collect();
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    let EngineEvent::Invalid { path, id, error } = invalid[0] else {
        unreachable!()
    };
    assert_eq!(path, &Path::new("procedures").join("check.md"));
    assert_eq!(id.as_deref(), Some("check"));
    assert!(error.contains("tz"), "{error}");
    // A file invalid when an engine opens is announced then.
    drop(engine);
    let mut engine = w.reopen();
    let early = engine.take_early_events();
    assert!(
        early
            .iter()
            .any(|e| matches!(e, EngineEvent::Invalid { id: Some(id), .. } if id == "check")),
        "{early:?}"
    );
    w.clock.set(ts("2026-12-14T09:03:00Z"));
    engine.tick();
    assert_eq!(engine.open_runs().count(), 0);
    // Nothing but the daily look for old runs to delete, a day after the
    // engine opened.
    assert_eq!(engine.next_wake(), Some(ts("2026-12-15T09:01:00Z")));

    // Fixed again: 09:02 … 09:04 were missed, 09:05 is on time (`missed: once`).
    w.write("check.md", &every_minute("tz: UTC\n"));
    engine.reload().unwrap();
    w.clock.set(ts("2026-12-14T09:05:30Z"));
    engine.tick();
    let run = only_open_run(&engine);
    let scan = w.scan();
    let stored = views::find(&scan, &run.to_string()).unwrap();
    assert_eq!(stored.log.header.trigger, Trigger::Schedule);
    assert_eq!(stored.log.header.scheduled_for, ts("2026-12-14T09:05:00Z"));
    assert!(stored.log.events.iter().any(|e| matches!(
        e.event,
        Event::OccurrenceSkipped {
            reason: OccurrenceSkipReason::Missed,
            count: Some(3),
            ..
        }
    )));
}

#[tokio::test]
async fn views_work_without_an_engine() {
    let w = World::new(
        &[
            ("hello.md", hello()),
            (
                "broken.md",
                "---\nthymbra: 1\nid: broken\nschedule: every 1m\n---\n# B\n".into(),
            ),
        ],
        "2026-12-14T09:00:30Z",
    );
    let ws = Workspace::open(&w.root).unwrap();
    let set = ws.load_procedures().unwrap();
    let index = thymbra_core::index::RunIndex::snapshot(&ws.state_dir(), &ws.runs_dir());
    let list = views::procedures(&set, &index, &w.approvals, w.clock.now());
    let state = |id: &str| {
        list.iter()
            .find(|v| v.id.as_deref() == Some(id))
            .unwrap()
            .state
    };
    assert_eq!(state("hello"), views::ProcedureState::NeedsApproval);
    assert_eq!(state("broken"), views::ProcedureState::Invalid);
    let hello = list
        .iter()
        .find(|v| v.id.as_deref() == Some("hello"))
        .unwrap();
    assert_eq!(hello.next_run, Some(ts("2026-12-14T09:01:00Z")));
    assert_eq!(hello.schedule.as_deref(), Some("every 1m"));
    assert_eq!(hello.tz.as_deref(), Some("UTC"));
    // Reading takes no lock.
    assert!(!ws.is_locked());
}

/// The daemon's loop: jobs run one after another with the engine.
#[tokio::test]
async fn serve_runs_jobs() {
    let src = "---\nthymbra: 1\nid: note\n---\n# Note\n\n## Write\n\n```step\nid: write\nexecutor: human\n```\n";
    let w = World::new(&[("note.md", src.to_string())], "2026-12-14T09:00:00Z");
    let engine = w.engine().unwrap();
    let (jobs, rx) = tokio::sync::mpsc::channel::<thymbra_core::engine::Job>(8);
    let served = tokio::spawn(engine.serve(rx));

    let (reply, answer) = tokio::sync::oneshot::channel();
    jobs.send(Box::new(move |e: &mut Engine| {
        let _ = reply.send(
            e.start_run("note", &IndexMap::new())
                .map_err(|e| e.to_string()),
        );
    }))
    .await
    .unwrap();
    let run = answer.await.unwrap().unwrap();

    let (reply, answer) = tokio::sync::oneshot::channel();
    jobs.send(Box::new(move |e: &mut Engine| {
        let done = Command::Complete {
            step: "write".into(),
            choice: None,
            by: Actor::Cli,
        };
        let _ = reply.send(
            e.command(&run.to_string(), done)
                .map(|_| e.open_runs().count())
                .map_err(|e| e.to_string()),
        );
    }))
    .await
    .unwrap();
    assert_eq!(answer.await.unwrap(), Ok(0));

    // Closing the channel stops the loop and releases the lock. On Linux a
    // process another test starts meanwhile holds a copy of the lock's file
    // for a moment, between its fork and its exec (flock is per open file),
    // so the lock may look held a little longer.
    drop(jobs);
    served.await.unwrap();
    let ws = Workspace::open(&w.root).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while ws.is_locked() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(!ws.is_locked());
}

/// The core was down for nine minutes: on start, what was missed follows
/// `missed: once` right away (ADR-001).
#[tokio::test]
async fn missed_occurrences_are_handled_on_start() {
    let w = World::new(
        &[("check.md", every_minute("tz: UTC\n"))],
        "2026-12-14T09:00:30Z",
    );
    let mut engine = w.engine().unwrap();
    w.clock.set(ts("2026-12-14T09:01:00Z"));
    engine.tick();
    let first = only_open_run(&engine);
    let done = Command::Complete {
        step: "look".into(),
        choice: None,
        by: Actor::Cli,
    };
    engine.command(&first.to_string(), done).unwrap();
    drop(engine);

    w.clock.set(ts("2026-12-14T09:10:30Z"));
    let engine = w.reopen();
    let late = only_open_run(&engine);
    let scan = w.scan();
    let stored = views::find(&scan, &late.to_string()).unwrap();
    // 09:10 is less than a minute old: on time, and it covers 09:02 … 09:09.
    assert_eq!(stored.log.header.trigger, Trigger::Schedule);
    assert_eq!(stored.log.header.scheduled_for, ts("2026-12-14T09:10:00Z"));
    assert!(stored.log.events.iter().any(|e| matches!(
        e.event,
        Event::OccurrenceSkipped {
            reason: OccurrenceSkipReason::Missed,
            count: Some(8),
            ..
        }
    )));
}

/// `plugins/<id>/`: the helper program as an MCP server, with `read` paths
/// passed as `--read <path>`.
fn add_helper_plugin(w: &World, id: &str) {
    let dir = w.root.join("plugins").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = format!(
        "id = \"{id}\"\nversion = \"1.0.0\"\ncommand = [\"{}\", \"mcp\"]\n\n[capabilities]\nread_args = [\"--read\", \"{{path}}\"]\n",
        helper()
    );
    std::fs::write(dir.join("thymbra-plugin.toml"), manifest).unwrap();
}

const FORECAST: &str = r#"---
thymbra: 1
id: forecast
inputs:
  city: {type: string, default: Izmir}
capabilities:
  read: [/data]
  plugins: [helper]
---
# Forecast

## Ask

```step
id: ask
executor: plugin:helper
tool: echo
with:
  city: ${{ inputs.city }}
```

## Launch arguments

```step
id: again
executor: plugin:helper
tool: launch
```

## Flaky

```step
id: flaky
executor: plugin:helper
tool: flaky
retry: 2
```
"#;

#[tokio::test]
async fn an_external_plugin_step_runs_its_tool() {
    let w = World::new(
        &[("forecast.md", FORECAST.to_string())],
        "2026-12-14T09:00:00Z",
    );
    add_helper_plugin(&w, "helper");
    let mut engine = w.engine().unwrap();
    let invalid: Vec<_> = engine.procedures().invalid().collect();
    assert!(
        invalid.is_empty(),
        "{:?}",
        invalid.iter().map(|e| e.first_error()).collect::<Vec<_>>()
    );
    engine.approve_procedure("forecast", Actor::Cli).unwrap();
    engine.trust_plugin("helper", Actor::Cli).unwrap();
    let run = engine.start_run("forecast", &IndexMap::new()).unwrap();
    finish_step(&mut engine).await; // ask
    finish_step(&mut engine).await; // again
    finish_step(&mut engine).await; // flaky, attempt 1

    let scan = w.scan();
    let (_, state) = views::run_state(&scan.runs[0]).unwrap();
    let outputs = |step: &str| match &state.step(step).unwrap().status {
        StepStatus::Succeeded => state.step(step).unwrap().outputs.clone(),
        other => panic!("{step}: {other:?}"),
    };
    assert_eq!(outputs("ask")["city"], json!("Izmir"));
    assert_eq!(outputs("again")["args"], json!(["--read", "/data"]));
    // `flaky` is read-only, so it is idempotent by default and retried
    // (ADR-005): the hint came from the server while the step ran.
    let stored = views::find(&scan, &run.to_string()).unwrap();
    assert!(stored.log.events.iter().any(|e| matches!(
        &e.event,
        Event::StepRetryScheduled { step, next_attempt: 2, .. } if step == "flaky"
    )));
    w.clock.set(ts("2026-12-14T09:05:00Z"));
    engine.tick();
    finish_step(&mut engine).await; // flaky, attempt 2: no attempts left
    let scan = w.scan();
    let (_, state) = views::run_state(&scan.runs[0]).unwrap();
    assert_eq!(state.status(), RunStatus::Failed);
    let flaky = state.step("flaky").unwrap();
    assert_eq!(flaky.status, StepStatus::Failed(FailReason::ToolError));
    assert_eq!(flaky.attempt, 2);
    assert!(engine.problems().is_empty(), "{:?}", engine.problems());
}

#[tokio::test]
async fn a_broken_manifest_makes_the_procedure_invalid() {
    let w = World::new(
        &[("forecast.md", FORECAST.to_string())],
        "2026-12-14T09:00:00Z",
    );
    add_helper_plugin(&w, "helper");
    let file = w.root.join("plugins/helper/thymbra-plugin.toml");
    let src = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, src.replace("version = \"1.0.0\"\n", "")).unwrap();
    let mut engine = w.engine().unwrap();
    let invalid: Vec<_> = engine.procedures().invalid().collect();
    assert_eq!(invalid.len(), 1);
    let error = invalid[0].first_error();
    assert!(
        error.contains("plugin `helper` cannot be used") && error.contains("version"),
        "{error}"
    );
    // A fixed manifest: the procedure file is the same, its state is not.
    let mut events = engine.subscribe();
    std::fs::write(&file, src).unwrap();
    engine.reload().unwrap();
    assert_eq!(engine.procedures().invalid().count(), 0);
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|e| matches!(e, EngineEvent::ProceduresChanged))
    );
}

#[tokio::test]
async fn a_step_waits_until_its_plugin_is_trusted() {
    let w = World::new(
        &[("forecast.md", FORECAST.to_string())],
        "2026-12-14T09:00:00Z",
    );
    add_helper_plugin(&w, "helper");
    let mut engine = w.engine().unwrap();
    engine.approve_procedure("forecast", Actor::Cli).unwrap();
    let mut events = engine.subscribe();
    let run = engine.start_run("forecast", &IndexMap::new()).unwrap();
    let plugin_wait = StepStatus::Waiting {
        reason: WaitReason::NeedsApproval,
        what: Some(ApprovalSubject::Plugin),
    };
    assert_eq!(step_status(&engine, run, "ask"), plugin_wait);
    assert!(
        notices(&mut events).contains(&EngineNotice::PluginNotTrusted {
            step: "ask".into(),
            plugin: "helper".into(),
        }),
        "the person hears which plugin"
    );

    // Trusting it lets the waiting step go on.
    let t = engine.trust_plugin("helper", Actor::Cli).unwrap();
    assert_eq!(t.version, "1.0.0");
    assert_eq!(step_status(&engine, run, "ask"), StepStatus::Running);
    finish_step(&mut engine).await; // ask
    finish_step(&mut engine).await; // again
    finish_step(&mut engine).await; // flaky, attempt 1

    // A changed file needs trust again: the retry of `flaky` waits. Allowed
    // once, it runs.
    std::fs::write(w.root.join("plugins/helper/notes.txt"), "changed").unwrap();
    w.clock.set(ts("2026-12-14T09:05:00Z"));
    engine.tick();
    assert_eq!(step_status(&engine, run, "flaky"), plugin_wait);
    let once = Command::Approve {
        step: "flaky".into(),
        by: Actor::Cli,
    };
    engine.command(&run.to_string(), once).unwrap();
    assert_eq!(step_status(&engine, run, "flaky"), StepStatus::Running);
    finish_step(&mut engine).await;
    assert!(engine.problems().is_empty(), "{:?}", engine.problems());
}

#[tokio::test]
async fn a_step_gets_its_secrets_and_logs_them_masked() {
    let src = format!(
        r#"---
thymbra: 1
id: deploy
capabilities:
  plugins: [shell]
  secrets: [tok, gone]
---
# Deploy

## Use the token

```step
id: use
executor: plugin:shell
secrets: [tok]
env:
  TOK: ${{{{ secrets.tok }}}}
run: {h} env TOK
on_failure: continue
```

## A secret that is not set

```step
id: unset
executor: plugin:shell
secrets: [gone]
env:
  GONE: ${{{{ secrets.gone }}}}
run: {h} env GONE
```
"#,
        h = helper()
    );
    let w = World::new(&[("deploy.md", src)], "2026-12-15T09:00:00Z");
    w.secrets()
        .set("tok", "s3cret-value", ts("2026-12-15T08:00:00Z"))
        .unwrap();
    let mut engine = w.engine().unwrap();
    engine.approve_procedure("deploy", Actor::Cli).unwrap();
    engine.start_run("deploy", &IndexMap::new()).unwrap();
    finish_step(&mut engine).await;
    finish_step(&mut engine).await;

    let scan = w.scan();
    let stored = &scan.runs[0];
    let (_, state) = views::run_state(stored).unwrap();
    // The program got the value; the log and the output file show `***`.
    assert_eq!(state.step("use").unwrap().status, StepStatus::Succeeded);
    assert_eq!(state.step("use").unwrap().outputs["stdout"], "***");
    let log = std::fs::read_to_string(&stored.path).unwrap();
    let out = std::fs::read_to_string(stored.path.with_extension("d").join("use.1.log")).unwrap();
    assert!(!log.contains("s3cret-value"), "{log}");
    assert!(!out.contains("s3cret-value"), "{out}");
    assert!(out.contains("***"), "{out}");

    // A secret without a value: the step does not start the program.
    assert_eq!(
        state.step("unset").unwrap().status,
        StepStatus::Failed(FailReason::MissingValue)
    );
    assert!(
        log.contains("secret `gone` is not set; set it with `thymbra secret set gone`"),
        "{log}"
    );
    assert_eq!(state.status(), RunStatus::Failed);
}

/// An http step and a notify step: the request carries a secret that the
/// log masks, and the message goes to the OS and to the webhook, whose URL
/// and token are secrets too.
#[tokio::test]
async fn http_and_notify_steps() {
    let server = Server::start().await;
    let src = format!(
        r#"---
thymbra: 1
id: call
capabilities:
  hosts: [127.0.0.1]
  plugins: [http, notify]
  secrets: [tok]
---
# Call the API

## Get

```step
id: get
executor: plugin:http
secrets: [tok]
with:
  url: {url}
  headers:
    authorization: Bearer ${{{{ secrets.tok }}}}
```

## Tell

```step
id: tell
executor: plugin:notify
with:
  message: "status ${{{{ steps.get.outputs.status }}}}"
```
"#,
        url = server.url("/echo")
    );
    let w = World::new(&[("call.md", src)], "2026-12-15T09:00:00Z");
    std::fs::write(
        w.root.join("thymbra.toml"),
        "[notify.webhook]\nurl_secret = \"hook_url\"\nsecret = \"hook_tok\"\n",
    )
    .unwrap();
    let now = ts("2026-12-15T08:00:00Z");
    let secrets = w.secrets();
    secrets.set("tok", "s3cret-value", now).unwrap();
    secrets.set("hook_url", &server.url("/hook"), now).unwrap();
    secrets.set("hook_tok", "hook-s3cret", now).unwrap();
    let mut engine = w.engine().unwrap();
    let mut rx = engine.subscribe();
    engine.approve_procedure("call", Actor::Cli).unwrap();
    let run = engine.start_run("call", &IndexMap::new()).unwrap();
    finish_step(&mut engine).await;
    finish_step(&mut engine).await;

    let scan = w.scan();
    let stored = &scan.runs[0];
    let (_, state) = views::run_state(stored).unwrap();
    assert_eq!(state.status(), RunStatus::Succeeded);
    let get = state.step("get").unwrap();
    assert_eq!(get.outputs["status"], 200);
    assert_eq!(get.outputs["json"]["authorization"], "Bearer ***");
    let log = std::fs::read_to_string(&stored.path).unwrap();
    let out = std::fs::read_to_string(stored.path.with_extension("d").join("get.1.log")).unwrap();
    for text in [&log, &out] {
        assert!(!text.contains("s3cret"), "{text}");
    }

    assert!(
        notices(&mut rx).contains(&EngineNotice::Message {
            step: "tell".into(),
            title: "Call the API".into(),
            message: "status 200".into(),
        }),
        "the OS notification"
    );
    let got = server.wait_for(2).await;
    assert_eq!(got[0].header("authorization"), Some("Bearer s3cret-value"));
    let hook = &got[1];
    assert_eq!(hook.path, "/hook");
    assert_eq!(hook.header("authorization"), Some("Bearer hook-s3cret"));
    let body: serde_json::Value = serde_json::from_str(&hook.body).unwrap();
    assert_eq!(
        body,
        json!({
            "text": "Call the API\nstatus 200",
            "title": "Call the API",
            "message": "status 200",
            "event": "message",
            "procedure": "call",
            "run": run.to_string(),
            "step": "tell",
        })
    );
}

/// A webhook that does not answer 2xx fails the notify step; with
/// `to: [webhook]` no OS notification is shown.
#[tokio::test]
async fn a_notify_step_fails_with_its_webhook() {
    let server = Server::start().await;
    let src = r#"---
thymbra: 1
id: tell
capabilities:
  plugins: [notify]
---
# Tell

## Tell

```step
id: tell
executor: plugin:notify
with:
  message: hello
  to: [webhook]
```
"#;
    let w = World::new(&[("tell.md", src.into())], "2026-12-15T09:00:00Z");
    std::fs::write(
        w.root.join("thymbra.toml"),
        format!("[notify.webhook]\nurl = \"{}\"\n", server.url("/hook-fail")),
    )
    .unwrap();
    let mut engine = w.engine().unwrap();
    let mut rx = engine.subscribe();
    engine.approve_procedure("tell", Actor::Cli).unwrap();
    engine.start_run("tell", &IndexMap::new()).unwrap();
    finish_step(&mut engine).await;

    let scan = w.scan();
    let (_, state) = views::run_state(&scan.runs[0]).unwrap();
    assert_eq!(
        state.step("tell").unwrap().status,
        StepStatus::Failed(FailReason::ToolError)
    );
    let log = std::fs::read_to_string(&scan.runs[0].path).unwrap();
    assert!(
        log.contains("the webhook answered HTTP 500 Internal Server Error"),
        "{log}"
    );
    assert!(
        !notices(&mut rx)
            .iter()
            .any(|n| matches!(n, EngineNotice::Message { .. })),
        "no OS notification"
    );
}

/// Waits for the next auto-commit to end and records it.
async fn finish_commit(engine: &mut Engine) -> Result<Option<String>, String> {
    let c = tokio::time::timeout(Duration::from_secs(30), engine.next_committed())
        .await
        .expect("an auto-commit ended");
    let result = c.result.clone();
    engine.on_committed(c);
    result
}

const AUTO_COMMIT: &str = "[git]\nauto_commit = \"on_run_end\"\n";

#[tokio::test]
async fn a_git_step_and_the_auto_commit() {
    let src = r#"---
thymbra: 1
id: notes
inputs:
  day: {type: string, default: monday}
capabilities:
  plugins: [git]
  write: [notes]
---
# Notes

## Commit the notes

```step
id: save
executor: plugin:git
with:
  action: commit
  repo: notes
  message: "Notes of ${{ inputs.day }}"
```
"#;
    let w = World::new(&[("notes.md", src.to_string())], "2026-12-15T09:00:00Z");
    std::fs::write(w.root.join("thymbra.toml"), AUTO_COMMIT).unwrap();
    repo(&w.root);
    std::fs::create_dir_all(w.root.join("notes")).unwrap();
    std::fs::write(w.root.join("notes/today.md"), "hello\n").unwrap();
    let mut engine = w.engine().unwrap();
    engine.approve_procedure("notes", Actor::Cli).unwrap();
    let run = engine.start_run("notes", &IndexMap::new()).unwrap();
    finish_step(&mut engine).await;
    let head = finish_commit(&mut engine).await.unwrap().expect("a commit");

    // The step committed only its folder; the auto-commit the rest, but
    // `.thymbra/`.
    assert_eq!(head, git(&w.root, &["rev-parse", "HEAD"]));
    assert_eq!(
        git(&w.root, &["log", "--format=%s"]),
        format!("Thymbra: notes succeeded (run {run})\nNotes of monday")
    );
    assert_eq!(
        git(&w.root, &["show", "--format=", "--name-only", "HEAD~1"]),
        "notes/today.md"
    );
    assert_eq!(git(&w.root, &["status", "--porcelain"]), "?? .thymbra/");
    let scan = w.scan();
    let (_, state) = views::run_state(&scan.runs[0]).unwrap();
    let save = state.step("save").unwrap();
    assert_eq!(save.outputs["committed"], json!(true));
    assert_eq!(
        save.outputs["commit"],
        json!(git(&w.root, &["rev-parse", "HEAD~1"]))
    );
    assert!(state.warnings.is_empty(), "{:?}", state.warnings);
}

#[tokio::test]
async fn a_failed_auto_commit_is_a_warning_after_the_end() {
    // The step's repository folder is outside `write`; the workspace is not
    // a repository at all.
    let src = r#"---
thymbra: 1
id: outside
capabilities:
  plugins: [git]
  write: [notes]
---
# Outside

## Commit everything

```step
id: save
executor: plugin:git
with: {action: commit, message: m}
```
"#;
    let w = World::new(&[("outside.md", src.to_string())], "2026-12-15T09:00:00Z");
    std::fs::write(w.root.join("thymbra.toml"), AUTO_COMMIT).unwrap();
    std::fs::create_dir_all(w.root.join("notes")).unwrap();
    let mut engine = w.engine().unwrap();
    engine.approve_procedure("outside", Actor::Cli).unwrap();
    engine.start_run("outside", &IndexMap::new()).unwrap();
    finish_step(&mut engine).await;
    let err = finish_commit(&mut engine).await.unwrap_err();
    assert!(err.contains("not in a git repository"), "{err}");

    let scan = w.scan();
    let stored = &scan.runs[0];
    let (_, state) = views::run_state(stored).unwrap();
    assert_eq!(state.status(), RunStatus::Failed);
    let save = state.step("save").unwrap();
    assert_eq!(save.status, StepStatus::Failed(FailReason::ToolError));
    let message = save.message.as_deref().unwrap_or_default();
    assert!(
        message.ends_with("is not inside the capabilities' `write`"),
        "{message}"
    );
    // The warning comes after the run's end, and the log still replays.
    let events: Vec<&str> = stored
        .log
        .events
        .iter()
        .rev()
        .take(2)
        .map(|r| r.event.type_name())
        .collect();
    assert_eq!(events, ["warning", "run_failed"]);
    assert_eq!(
        state.warnings.last().unwrap().message,
        format!("git.auto_commit: {err}")
    );
}

// ---------------------------------------------------------------------------
// Agent steps (ADR-012, ADR-004)

fn notes() -> String {
    r#"---
thymbra: 1
id: notes
plan_approval: once
inputs:
  folder: {type: string, default: notes}
capabilities:
  read: [~/notes]
  plugins: [http]
  hosts: [api.example.com]
---
# Notes

## Summarize

Summarize the files in ${{ inputs.folder }}.

```step
id: sum
executor: agent
```
"#
    .to_string()
}

#[tokio::test]
async fn an_agent_step_and_its_once_plan() {
    let w = World::new(&[("notes.md", notes())], "2026-12-16T09:00:00Z");
    let mut engine = w.engine().unwrap();
    engine.approve_procedure("notes", Actor::Cli).unwrap();
    let run = engine.start_run("notes", &IndexMap::new()).unwrap();
    let r = run.to_string();
    // No person can do an agent's work: not in the UI's *Needs you*.
    assert!(views::run_view(&w.scan().runs[0]).waiting.is_empty());
    let waiting = engine.agent_steps();
    assert_eq!(waiting.len(), 1);
    assert_eq!(
        (waiting[0].step.as_str(), waiting[0].title.as_str()),
        ("sum", "Summarize")
    );

    let claim = engine.claim_step(&r, "sum", "claude-code").unwrap();
    assert_eq!(claim.lease.len(), 64);
    assert_eq!(claim.lease_until, ts("2026-12-16T09:05:00Z"));
    assert_eq!(claim.heartbeat.to_string(), "1m");
    assert_eq!(claim.task.trim(), "Summarize the files in notes.");
    assert_eq!(claim.capabilities.hosts, ["api.example.com"]);
    assert!(engine.agent_steps().is_empty());

    // A plan that cannot be read writes nothing; a good one waits for a person.
    let bad = engine.submit_plan(&r, "sum", &claim.lease, json!({"summary": "x", "extra": 1}));
    assert!(
        matches!(
            bad,
            Err(Error::Run(thymbra_core::run::EngineError::BadPlan(_)))
        ),
        "{bad:?}"
    );
    let plan = json!({
        "summary": "Read the notes",
        "calls": [{"plugin": "http", "tool": "request", "hosts": ["api.example.com"]}],
        "paths": {"read": ["~/notes"]}
    });
    assert!(!engine.submit_plan(&r, "sum", &claim.lease, plan).unwrap());
    assert!(engine.heartbeat(&r, "sum", "not-the-lease").is_err());
    let view = views::run_view(&w.scan().runs[0]);
    let [wait] = &view.waiting[..] else {
        panic!("{:?}", view.waiting)
    };
    assert_eq!(
        (wait.step.as_deref(), wait.reason, wait.what),
        (
            Some("sum"),
            WaitReason::NeedsApproval,
            Some(ApprovalSubject::Plan)
        )
    );

    // Approved by a person: kept for the next runs (`plan_approval: once`).
    let approve = Command::Approve {
        step: "sum".into(),
        by: Actor::Cli,
    };
    engine.command(&r, approve).unwrap();
    let kept = w.approvals.stored_plan("notes", "sum").unwrap();
    assert_eq!(kept.summary, "Read the notes");

    // Progress is live only: an event for the UI, nothing in the log.
    let mut events = engine.subscribe();
    engine
        .report_progress(&r, "sum", &claim.lease, Some(1.7), Some("half".into()))
        .unwrap();
    let heard: Vec<EngineEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert!(
        matches!(
            &heard[..],
            [EngineEvent::Progress { ratio: Some(1.0), message: Some(m), .. }] if m == "half"
        ),
        "{heard:?}"
    );
    let wrong = engine.report_progress(&r, "sum", "not-the-lease", None, None);
    assert!(wrong.is_err());

    w.clock.set(ts("2026-12-16T09:04:00Z"));
    let until = engine.heartbeat(&r, "sum", &claim.lease).unwrap();
    assert_eq!(until, ts("2026-12-16T09:09:00Z"));
    let outputs = [("summary".to_string(), json!("Three notes"))]
        .into_iter()
        .collect();
    engine
        .complete_step(&r, "sum", &claim.lease, outputs)
        .unwrap();
    assert_eq!(engine.open_runs().count(), 0);

    // The next run's plan is inside the kept one: it starts at once.
    let run2 = engine.start_run("notes", &IndexMap::new()).unwrap();
    let r2 = run2.to_string();
    let claim = engine.claim_step(&r2, "sum", "claude-code").unwrap();
    let narrower =
        json!({"summary": "Read this year's notes", "paths": {"read": ["~/notes/2026"]}});
    assert!(
        engine
            .submit_plan(&r2, "sum", &claim.lease, narrower)
            .unwrap()
    );
    assert_eq!(step_status(&engine, run2, "sum"), StepStatus::Running);

    // Its lease runs out. The plan has no calls, so it only reads, and another
    // agent may claim the step (ADR-012, ADR-018).
    w.clock.set(ts("2026-12-16T09:09:00Z"));
    assert_eq!(engine.next_wake(), Some(ts("2026-12-16T09:09:00Z")));
    engine.tick();
    assert!(matches!(
        step_status(&engine, run2, "sum"),
        StepStatus::Waiting {
            reason: WaitReason::NeedsAgent,
            ..
        }
    ));
    assert!(
        engine
            .fail_step(&r2, "sum", &claim.lease, "late".into())
            .is_err()
    );
    let claim = engine.claim_step(&r2, "sum", "another-agent").unwrap();
    engine
        .fail_step(&r2, "sum", &claim.lease, "the notes folder is empty".into())
        .unwrap();
    assert_eq!(engine.open_runs().count(), 0);

    let scan = w.scan();
    let stored = scan
        .runs
        .iter()
        .find(|s| s.log.header.run_id == run2)
        .unwrap();
    let (_, state) = views::run_state(stored).unwrap();
    assert_eq!(state.status(), RunStatus::Failed);
    let sum = state.step("sum").unwrap();
    assert_eq!(sum.status, StepStatus::Failed(FailReason::AgentFailed));
    assert_eq!(sum.attempt, 2);
    let types: Vec<&str> = stored
        .log
        .events
        .iter()
        .map(|r| r.event.type_name())
        .collect();
    assert_eq!(
        types,
        [
            "run_started",
            "step_waiting",
            "step_claimed",
            "plan_submitted",
            "approved",
            "step_started",
            "claim_expired",
            "step_waiting",
            "step_claimed",
            "step_failed",
            "run_failed"
        ]
    );
    let by_stored = stored.log.events.iter().any(|r| {
        matches!(
            r.event,
            Event::Approved {
                what: ApprovalSubject::Plan,
                by: Actor::Stored,
                ..
            }
        )
    });
    assert!(by_stored);
    assert!(engine.problems().is_empty(), "{:?}", engine.problems());
}

/// An agent step that may run the helper program and reach the local test
/// server, with secret `tok`.
fn calls(url: &str) -> String {
    format!(
        r#"---
thymbra: 1
id: calls
capabilities:
  hosts: [127.0.0.1]
  plugins: [http, shell]
  secrets: [tok]
---
# Calls

## Fetch

Fetch {url}.

```step
id: fetch
executor: agent
secrets: [tok]
```
"#
    )
}

/// Calls the tool and waits for its answer, as the daemon does.
async fn call(
    engine: &mut Engine,
    run: &str,
    lease: &str,
    plugin: &str,
    tool: &str,
    args: serde_json::Value,
) -> Result<thymbra_core::engine::CallAnswer, Error> {
    let serde_json::Value::Object(args) = args else {
        panic!("the arguments are an object")
    };
    let answer = engine.call_tool(run, "fetch", lease, plugin, tool, args)?;
    let ended = engine.next_call_ended().await;
    engine.on_call_ended(ended);
    Ok(answer.await.unwrap())
}

/// `call_tool` (ADR-018): the agent runs the helper and makes an http
/// request with a secret; a call outside the plan waits for a person to
/// extend it; one outside the capabilities is denied; each is logged as
/// `tool_called`, with the secret masked everywhere.
#[tokio::test]
async fn an_agent_calls_built_in_plugins() {
    let server = Server::start().await;
    let echo = server.url("/echo");
    let w = World::new(&[("calls.md", calls(&echo))], "2026-12-17T09:00:00Z");
    let now = ts("2026-12-17T08:00:00Z");
    w.secrets().set("tok", "s3cret-value", now).unwrap();
    let mut engine = w.engine().unwrap();
    engine.approve_procedure("calls", Actor::Cli).unwrap();
    let run = engine.start_run("calls", &IndexMap::new()).unwrap();
    let r = run.to_string();
    let claim = engine.claim_step(&r, "fetch", "claude-code").unwrap();
    let lease = claim.lease.clone();

    // Before a plan is approved, nothing can be called.
    let early = call(&mut engine, &r, &lease, "shell", "run", json!({"run": "x"})).await;
    assert!(early.is_err(), "{early:?}");
    let plan = json!({
        "summary": "Run the helper",
        "calls": [{"plugin": "shell", "tool": "run", "command": helper()}]
    });
    assert!(!engine.submit_plan(&r, "fetch", &lease, plan).unwrap());
    let approve = Command::Approve {
        step: "fetch".into(),
        by: Actor::Cli,
    };
    engine.command(&r, approve.clone()).unwrap();

    // A shell call in the plan: the secret reaches it through `env`.
    let args = json!({
        "run": format!("{} env TOK", helper()),
        "env": {"TOK": "${{ secrets.tok }}"}
    });
    let serde_json::Value::Object(map) = args.clone() else {
        unreachable!()
    };
    let pending = engine
        .call_tool(&r, "fetch", &lease, "shell", "run", map.clone())
        .unwrap();
    // One call at a time, and the step cannot end while it runs.
    let second = engine.call_tool(&r, "fetch", &lease, "shell", "run", map);
    assert!(
        matches!(&second, Err(e) if e.to_string().contains("still running")),
        "{second:?}"
    );
    let done = engine.complete_step(&r, "fetch", &lease, Default::default());
    assert!(done.is_err(), "{done:?}");
    let ended = engine.next_call_ended().await;
    engine.on_call_ended(ended);
    let answer = pending.await.unwrap();
    assert!(answer.ok, "{answer:?}");
    assert_eq!(answer.outputs["stdout"], "***");
    assert_eq!(answer.output_file.as_deref(), Some("fetch.1.call-1.log"));

    // An http call the plan does not have: the step waits for a person.
    let request = json!({
        "url": echo,
        "headers": {"authorization": "Bearer ${{ secrets.tok }}"}
    });
    let asked = call(&mut engine, &r, &lease, "http", "request", request.clone()).await;
    assert!(
        matches!(&asked, Err(Error::CallRefused(m)) if m.contains("waits for a person")),
        "{asked:?}"
    );
    assert!(matches!(
        step_status(&engine, run, "fetch"),
        StepStatus::Waiting {
            reason: WaitReason::NeedsApproval,
            ..
        }
    ));
    let waiting = call(&mut engine, &r, &lease, "http", "request", request.clone()).await;
    assert!(
        matches!(&waiting, Err(e) if e.to_string().contains("plan extension")),
        "{waiting:?}"
    );
    engine.command(&r, approve).unwrap();
    assert_eq!(step_status(&engine, run, "fetch"), StepStatus::Running);
    let answer = call(&mut engine, &r, &lease, "http", "request", request)
        .await
        .unwrap();
    assert!(answer.ok, "{answer:?}");
    assert_eq!(answer.outputs["json"]["authorization"], "Bearer ***");
    let got = server.wait_for(1).await;
    assert_eq!(got[0].header("authorization"), Some("Bearer s3cret-value"));

    // Outside the capabilities, or with wrong arguments: refused at once.
    let far = call(
        &mut engine,
        &r,
        &lease,
        "http",
        "request",
        json!({"url": "http://far.example/x"}),
    )
    .await;
    assert!(
        matches!(&far, Err(Error::CallRefused(m)) if m.contains("not in the capabilities' `hosts`")),
        "{far:?}"
    );
    let wrong = call(
        &mut engine,
        &r,
        &lease,
        "shell",
        "run",
        json!({"run": "x", "shell": true}),
    )
    .await;
    assert!(
        matches!(&wrong, Err(Error::CallRefused(m)) if m.contains("`shell` is not an argument")),
        "{wrong:?}"
    );
    let notify = call(&mut engine, &r, &lease, "notify", "send", json!({})).await;
    assert!(
        matches!(&notify, Err(Error::CallRefused(m)) if m.contains("not in the step's capabilities")),
        "{notify:?}"
    );
    assert_eq!(step_status(&engine, run, "fetch"), StepStatus::Running);
    engine
        .complete_step(&r, "fetch", &lease, Default::default())
        .unwrap();
    assert_eq!(engine.open_runs().count(), 0);

    let scan = w.scan();
    let stored = &scan.runs[0];
    let (_, state) = views::run_state(stored).unwrap();
    assert_eq!(state.status(), RunStatus::Succeeded);
    let plan = &state.step("fetch").unwrap().plan;
    assert_eq!(
        plan.as_ref().unwrap()["calls"][1],
        json!({"plugin": "http", "tool": "request", "hosts": ["127.0.0.1"]})
    );
    let types: Vec<&str> = stored
        .log
        .events
        .iter()
        .map(|r| r.event.type_name())
        .collect();
    assert_eq!(
        types,
        [
            "run_started",
            "step_waiting",
            "step_claimed",
            "plan_submitted",
            "step_waiting",
            "approved",
            "step_started",
            "tool_called",
            "tool_called",
            "step_waiting",
            "approved",
            "tool_called",
            "tool_called",
            "tool_called",
            "tool_called",
            "step_succeeded",
            "run_succeeded"
        ]
    );
    let called: Vec<(&str, ToolCallStatus, Option<&str>)> = stored
        .log
        .events
        .iter()
        .filter_map(|r| match &r.event {
            Event::ToolCalled {
                plugin,
                status,
                output_file,
                ..
            } => Some((plugin.as_str(), *status, output_file.as_deref())),
            _ => None,
        })
        .collect();
    assert_eq!(
        called,
        [
            ("shell", ToolCallStatus::Ok, Some("fetch.1.call-1.log")),
            ("http", ToolCallStatus::Denied, None),
            ("http", ToolCallStatus::Ok, Some("fetch.1.call-3.log")),
            ("http", ToolCallStatus::Denied, None),
            ("shell", ToolCallStatus::Error, None),
            ("notify", ToolCallStatus::Denied, None),
        ]
    );
    let log = std::fs::read_to_string(&stored.path).unwrap();
    assert!(log.contains("Bearer ${{ secrets.tok }}"), "{log}");
    let sidecar = stored.path.with_extension("d");
    for name in ["fetch.1.call-1.log", "fetch.1.call-3.log"] {
        let out = std::fs::read_to_string(sidecar.join(name)).unwrap();
        assert!(!out.contains("s3cret"), "{out}");
    }
    assert!(!log.contains("s3cret"), "{log}");
    assert!(engine.problems().is_empty(), "{:?}", engine.problems());
}

/// An agent step that may use the helper plugin on `/data`.
const LOOK: &str = r#"---
thymbra: 1
id: look
capabilities:
  read: [/data]
  plugins: [helper, http]
---
# Look

## Look around

Look at /data.

```step
id: look
executor: agent
```
"#;

/// Calls `tool` for step `look` and waits for its answer.
async fn call_look(
    engine: &mut Engine,
    run: &str,
    lease: &str,
    tool: &str,
) -> Result<thymbra_core::engine::CallAnswer, Error> {
    let answer = engine.call_tool(run, "look", lease, "helper", tool, Default::default())?;
    let ended = engine.next_call_ended().await;
    engine.on_call_ended(ended);
    Ok(answer.await.unwrap())
}

/// Lists `plugin`'s tools for step `look`: their names, or why not.
async fn tools_of(
    engine: &mut Engine,
    run: &str,
    lease: &str,
    plugin: &str,
) -> Result<Vec<(String, Option<bool>)>, String> {
    let answer = engine
        .list_plugin_tools(run, "look", lease, plugin)
        .map_err(|e| e.to_string())?;
    if !thymbra_core::procedure::BUILTIN_PLUGINS.contains(&plugin) {
        let ended = engine.next_call_ended().await;
        engine.on_call_ended(ended);
    }
    let tools = answer.await.unwrap()?;
    Ok(tools.into_iter().map(|t| (t.name, t.read_only)).collect())
}

/// `call_tool` with an external plugin (ADR-018): the agent lists its tools
/// before the plan; the server stays open between calls and starts again
/// when the plan's paths change; tools that only read make the step
/// re-claimable after its lease ran out; an untrusted plugin, or one that
/// needs a secret the step has not, is denied.
#[tokio::test]
async fn an_agent_calls_an_external_plugin() {
    let w = World::new(&[("look.md", LOOK.to_string())], "2026-12-17T09:00:00Z");
    add_helper_plugin(&w, "helper");
    let mut engine = w.engine().unwrap();
    engine.approve_procedure("look", Actor::Cli).unwrap();
    engine.trust_plugin("helper", Actor::Cli).unwrap();
    let run = engine.start_run("look", &IndexMap::new()).unwrap();
    let r = run.to_string();
    let lease = engine.claim_step(&r, "look", "claude-code").unwrap().lease;

    // Before a plan: the tools, from the server or from Thymbra.
    let tools = tools_of(&mut engine, &r, &lease, "helper").await.unwrap();
    assert!(tools.contains(&("count".into(), Some(true))), "{tools:?}");
    let http = tools_of(&mut engine, &r, &lease, "http").await.unwrap();
    assert_eq!(http, [("request".to_string(), Some(false))]);
    let shell = tools_of(&mut engine, &r, &lease, "shell")
        .await
        .unwrap_err();
    assert!(shell.contains("not in the step's capabilities"), "{shell}");

    let plan = json!({
        "summary": "Count and look",
        "calls": [
            {"plugin": "helper", "tool": "launch"},
            {"plugin": "helper", "tool": "count"}
        ],
        "paths": {"read": ["/data"]}
    });
    assert!(!engine.submit_plan(&r, "look", &lease, plan).unwrap());
    let approve = Command::Approve {
        step: "look".into(),
        by: Actor::Cli,
    };
    engine.command(&r, approve.clone()).unwrap();

    // The server listed before the plan had no paths: a new one starts with
    // the plan's. It stays for the next calls.
    let launch = call_look(&mut engine, &r, &lease, "launch").await.unwrap();
    assert_eq!(launch.outputs["args"], json!(["--read", "/data"]));
    for n in 1..=2 {
        let count = call_look(&mut engine, &r, &lease, "count").await.unwrap();
        assert_eq!(count.outputs["count"], n);
    }
    // A tool outside the plan: a person extends it. Its paths are the same,
    // so the server stays.
    let asked = call_look(&mut engine, &r, &lease, "echo").await;
    assert!(matches!(asked, Err(Error::CallRefused(_))), "{asked:?}");
    engine.command(&r, approve).unwrap();
    assert!(call_look(&mut engine, &r, &lease, "echo").await.unwrap().ok);
    let count = call_look(&mut engine, &r, &lease, "count").await.unwrap();
    assert_eq!(count.outputs["count"], 3);

    // The lease runs out. Every planned tool only reads (`readOnlyHint`),
    // so another agent may claim the step; the old server is gone.
    w.clock.set(ts("2026-12-17T09:06:00Z"));
    engine.tick();
    assert!(matches!(
        step_status(&engine, run, "look"),
        StepStatus::Waiting {
            reason: WaitReason::NeedsAgent,
            ..
        }
    ));
    let lease = engine.claim_step(&r, "look", "another").unwrap().lease;
    let plan = json!({
        "summary": "Count",
        "calls": [{"plugin": "helper", "tool": "count"}],
        "paths": {"read": ["/data"]}
    });
    engine.submit_plan(&r, "look", &lease, plan).unwrap();
    let approve = Command::Approve {
        step: "look".into(),
        by: Actor::Cli,
    };
    engine.command(&r, approve).unwrap();
    let count = call_look(&mut engine, &r, &lease, "count").await.unwrap();
    assert_eq!(count.outputs["count"], 1);

    // The plugin needs a secret the step has not.
    let file = w.root.join("plugins/helper/thymbra-plugin.toml");
    let src = std::fs::read_to_string(&file).unwrap();
    let with_secret = format!("secrets = [\"key\"]\nsecret_env = {{ key = \"KEY\" }}\n{src}");
    std::fs::write(&file, with_secret).unwrap();
    let e = call_look(&mut engine, &r, &lease, "count")
        .await
        .unwrap_err();
    assert!(e.to_string().contains("needs secret `key`"), "{e}");
    // A changed plugin is not trusted: a new server would not start. The
    // one the step keeps still answers.
    std::fs::write(&file, src).unwrap();
    std::fs::write(w.root.join("plugins/helper/extra.txt"), "x").unwrap();
    let count = call_look(&mut engine, &r, &lease, "count").await.unwrap();
    assert_eq!(count.outputs["count"], 2);
    w.clock.set(ts("2026-12-17T09:20:00Z"));
    engine.tick();
    let lease = engine.claim_step(&r, "look", "third").unwrap().lease;
    let e = tools_of(&mut engine, &r, &lease, "helper")
        .await
        .unwrap_err();
    assert!(e.contains("not trusted"), "{e}");
    engine.trust_plugin("helper", Actor::Cli).unwrap();
    assert!(tools_of(&mut engine, &r, &lease, "helper").await.is_ok());
    engine
        .fail_step(&r, "look", &lease, "enough".into())
        .unwrap();

    let scan = w.scan();
    let stored = &scan.runs[0];
    let sidecar = stored.path.with_extension("d");
    let first = std::fs::read_to_string(sidecar.join("look.1.call-1.log")).unwrap();
    assert!(first.starts_with("$ "), "{first}");
    assert!(first.contains("> launch {}"), "{first}");
    let second = std::fs::read_to_string(sidecar.join("look.1.call-2.log")).unwrap();
    assert!(!second.contains("$ "), "{second}");
    assert!(sidecar.join("look.1.tools-helper.log").exists());
    let called = stored
        .log
        .events
        .iter()
        .filter(|e| matches!(e.event, Event::ToolCalled { .. }))
        .count();
    assert_eq!(called, 9);
    assert!(engine.problems().is_empty(), "{:?}", engine.problems());
}

fn gate(plugins: &str) -> String {
    format!(
        "---\nthymbra: 1\nid: gate\ncapabilities:\n  plugins: [{plugins}]\n---\n# Gate\n\n## Look\n\n```step\nid: look\nexecutor: human\n```\n"
    )
}

#[tokio::test]
async fn revoking_an_approval_cancels_the_runs_under_it() {
    let w = World::new(&[("gate.md", gate("shell"))], "2026-12-20T09:00:00Z");
    let mut engine = w.engine().unwrap();
    engine.approve_procedure("gate", Actor::Cli).unwrap();
    let under = engine.start_run("gate", &IndexMap::new()).unwrap();
    engine.tick();
    assert!(matches!(
        step_status(&engine, under, "look"),
        StepStatus::Waiting { .. }
    ));

    // Its capabilities change: the approval is outdated, a new run waits for
    // a new one, and the run that started before keeps its snapshot.
    w.write("gate.md", &gate("shell, http"));
    engine.reload().unwrap();
    let waits = engine.start_run("gate", &IndexMap::new()).unwrap();
    engine.tick();
    let machine = |engine: &Engine, run| {
        engine
            .open_runs()
            .find(|(id, _)| *id == run)
            .and_then(|(_, m)| m.map(|m| m.state().awaiting_procedure_approval))
    };
    assert_eq!(machine(&engine, waits), Some(true));

    // Revoking cancels the run under the approval; the other one still waits.
    assert_eq!(engine.revoke_approval("gate", Actor::Cli).unwrap(), [under]);
    assert_eq!(machine(&engine, under), None);
    assert_eq!(machine(&engine, waits), Some(true));
    let view = |run: Ulid| {
        let scan = w.scan();
        views::run_view(views::find(&scan, &run.to_string()).unwrap()).status
    };
    assert_eq!(view(under), Some(RunStatus::Cancelled));
    assert_eq!(view(waits), Some(RunStatus::Waiting));
    assert!(matches!(
        engine.revoke_approval("gate", Actor::Cli),
        Err(Error::NoApproval(_))
    ));
}

const TIDY: &str = "---\nthymbra: 1\nid: tidy\n---\n# Tidy\n\n## Look\n\n```step\nid: look\nexecutor: human\n```\n";

#[tokio::test]
async fn the_run_index_follows_every_write_and_old_runs_are_deleted() {
    use thymbra_core::index::{RunIndex, RunQuery};
    let w = World::new(&[("tidy.md", TIDY.into())], "2026-12-01T09:00:00Z");
    std::fs::write(w.root.join("thymbra.toml"), "[runs]\nretention_days = 2\n").unwrap();
    let mut engine = w.engine().unwrap();
    let mut events = engine.subscribe();
    let ws = Workspace::open(&w.root).unwrap();
    let list = || {
        RunIndex::read_only(&ws.state_dir(), &ws.runs_dir())
            .unwrap()
            .list(&RunQuery::default())
            .unwrap()
            .runs
    };

    // Three runs a day apart. A reader finds each one as soon as it exists,
    // and sees it end.
    let mut ids = Vec::new();
    for day in ["01", "02", "03"] {
        w.clock.set(ts(&format!("2026-12-{day}T09:00:00Z")));
        let run = engine.start_run("tidy", &IndexMap::new()).unwrap();
        assert_eq!(list()[0].run_id, run);
        assert_eq!(list()[0].status, Some(RunStatus::Waiting));
        let done = Command::Complete {
            step: "look".into(),
            choice: None,
            by: Actor::Cli,
        };
        engine.command(&run.to_string(), done).unwrap();
        assert_eq!(list()[0].status, Some(RunStatus::Succeeded));
        ids.push(run);
    }

    // The engine looks a day after it opened: runs that ended more than two
    // days ago go, but not the newest.
    w.clock.set(ts("2026-12-04T10:00:00Z"));
    engine.tick();
    let left: Vec<Ulid> = list().iter().map(|r| r.run_id).collect();
    assert_eq!(left, [ids[2]]);
    assert_eq!(w.scan().runs.len(), 1);
    let notes: Vec<String> = std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|e| match e {
            EngineEvent::RunsChanged { note } => Some(note),
            _ => None,
        })
        .collect();
    assert_eq!(
        notes,
        ["deleted 2 runs that ended more than 2 days ago (runs.retention_days)"]
    );
    assert_eq!(
        engine.next_wake(),
        Some(ts("2026-12-05T10:00:00Z")),
        "the next look, a day later"
    );

    // Rebuilt from the logs, the index says the same.
    let done = engine.reindex().unwrap();
    assert_eq!((done.runs, done.unreadable), (1, 0));
    assert_eq!(list()[0].run_id, ids[2]);

    // A log that cannot be read becomes one of the daemon's problems, once.
    let broken = ws
        .runs_dir()
        .join("tidy/2026/2026-12-04T100000Z-01KCKX0000000000000000000B.md");
    std::fs::write(&broken, "not a run log\n").unwrap();
    for _ in 0..2 {
        let done = engine.reindex().unwrap();
        assert_eq!((done.runs, done.unreadable), (1, 1));
    }
    let named: Vec<&String> = engine
        .problems()
        .iter()
        .filter(|p| p.contains("01KCKX0000000000000000000B"))
        .collect();
    assert_eq!(named.len(), 1, "{:?}", engine.problems());
}

/// S17 and S24 (`docs/testing/scheduling-test-plan.md`): with old runs
/// deleted and the index gone, missed occurrences are counted from the log
/// that deleting kept, also when a manual run came after it.
#[tokio::test]
async fn missed_occurrences_count_from_the_log_that_retention_keeps() {
    const DAILY: &str = "---\nthymbra: 1\nid: daily\nschedule: every 24h\ntz: UTC\n---\n# Daily\n\n## Look\n\n```step\nid: look\nexecutor: human\n```\n";
    let w = World::new(&[("daily.md", DAILY.into())], "2026-12-01T12:00:00Z");
    std::fs::write(w.root.join("thymbra.toml"), "[runs]\nretention_days = 2\n").unwrap();
    let done = || Command::Complete {
        step: "look".into(),
        choice: None,
        by: Actor::Cli,
    };
    let mut engine = w.engine().unwrap();
    // Two scheduled runs, then a manual one: the newest, but it accounts
    // for no occurrence.
    for day in ["02", "03"] {
        w.clock.set(ts(&format!("2026-12-{day}T00:00:00Z")));
        engine.tick();
        let run = only_open_run(&engine);
        engine.command(&run.to_string(), done()).unwrap();
    }
    w.clock.set(ts("2026-12-03T12:00:00Z"));
    let manual = engine.start_run("daily", &IndexMap::new()).unwrap();
    engine.command(&manual.to_string(), done()).unwrap();
    drop(engine);

    // Down for a week, and the index deleted.
    let ws = Workspace::open(&w.root).unwrap();
    std::fs::remove_file(ws.state_dir().join("index.sqlite")).unwrap();
    w.clock.set(ts("2026-12-10T00:00:30Z"));
    let engine = w.reopen();

    // The 12-02 run is deleted; the 12-03 one is kept for the scheduler and
    // the manual one as the newest. 12-10 is on time and accounts for the
    // six days missed in between (`missed: once`).
    let runs: Vec<(Trigger, Timestamp)> = w
        .scan()
        .runs
        .iter()
        .map(|r| (r.log.header.trigger, r.log.header.scheduled_for))
        .collect();
    assert_eq!(
        runs,
        [
            (Trigger::Schedule, ts("2026-12-03T00:00:00Z")),
            (Trigger::Manual, ts("2026-12-03T12:00:00Z")),
            (Trigger::Schedule, ts("2026-12-10T00:00:00Z")),
        ]
    );
    let late = only_open_run(&engine);
    let scan = w.scan();
    let stored = views::find(&scan, &late.to_string()).unwrap();
    assert!(stored.log.events.iter().any(|e| matches!(
        e.event,
        Event::OccurrenceSkipped {
            reason: OccurrenceSkipReason::Missed,
            count: Some(6),
            ..
        }
    )));
}

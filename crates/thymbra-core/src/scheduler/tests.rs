//! The scheduling test plan (`docs/testing/scheduling-test-plan.md`), with a
//! fake clock and run logs in memory. `World` plays the daemon: it carries
//! out the scheduler's actions on the logs and can "restart", which rebuilds
//! the scheduler from the logs alone.

use std::path::Path;

use indexmap::IndexMap;
use jiff::{SignedDuration, Timestamp};
use ulid::Ulid;

use super::*;
use crate::clock::{Clock, FakeClock};
use crate::procedure::{ValidationContext, parse};
use crate::run::new_header;
use crate::runlog::{EventSink, MemoryLog, Values};

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn mins(n: i64) -> SignedDuration {
    SignedDuration::from_mins(n)
}

fn hours(n: i64) -> SignedDuration {
    SignedDuration::from_hours(n)
}

/// A scheduled procedure with one human step; `front` adds frontmatter lines.
fn procedure_src(schedule: &str, tz: &str, front: &str) -> String {
    format!(
        "---\nthymbra: 1\nid: p\nschedule: \"{schedule}\"\ntz: {tz}\n{front}---\n# P\n\n## Check\n\n```step\nid: check\nexecutor: human\n```\n"
    )
}

fn load(src: &str) -> Procedure {
    let parsed = parse(
        Path::new("procedures/p.md"),
        src,
        &ValidationContext::default(),
    );
    parsed
        .procedure
        .unwrap_or_else(|| panic!("{:?}", parsed.diagnostics))
}

struct Run {
    header: RunHeader,
    log: MemoryLog,
}

struct World {
    procedure: Procedure,
    src: String,
    clock: FakeClock,
    runs: IndexMap<Ulid, Run>,
    sched: ProcedureSchedule,
    ids: u128,
    notices: Vec<(Ulid, Timestamp)>,
}

impl World {
    fn new(schedule: &str, tz: &str, front: &str, start: &str) -> World {
        let src = procedure_src(schedule, tz, front);
        let procedure = load(&src);
        let clock = FakeClock::new(ts(start));
        let sched = ProcedureSchedule::new(&procedure, &[], clock.now()).unwrap();
        World {
            procedure,
            src,
            clock,
            runs: IndexMap::new(),
            sched,
            ids: 0,
            notices: Vec::new(),
        }
    }

    /// Polls at the clock's time and carries out the actions.
    fn poll(&mut self) -> Vec<Action> {
        let mut ids = self.ids;
        let actions = self.sched.poll(self.clock.now(), &mut || {
            ids += 1;
            Ulid(ids)
        });
        self.ids = ids;
        self.apply(&actions);
        actions
    }

    /// Moves the clock to `t` and polls.
    fn at(&mut self, t: &str) -> Vec<Action> {
        self.clock.set(ts(t));
        self.poll()
    }

    fn apply(&mut self, actions: &[Action]) {
        let now = self.clock.now();
        for a in actions {
            match a {
                Action::Create {
                    run_id,
                    trigger,
                    scheduled_for,
                } => {
                    let header = new_header(
                        &self.procedure,
                        &self.src,
                        *run_id,
                        *trigger,
                        *scheduled_for,
                        "UTC",
                        Values::new(),
                    );
                    self.runs.insert(
                        *run_id,
                        Run {
                            header,
                            log: MemoryLog::default(),
                        },
                    );
                }
                Action::Append { run_id, event } => {
                    self.runs[run_id].log.append(now, event.clone()).unwrap();
                }
                Action::Start { run_id } => {
                    self.runs[run_id]
                        .log
                        .append(now, Event::RunStarted)
                        .unwrap();
                }
                Action::NotifyOverlap {
                    run_id,
                    scheduled_for,
                } => self.notices.push((*run_id, *scheduled_for)),
            }
        }
    }

    /// The run ends; whatever it held back may start.
    fn finish(&mut self, run_id: Ulid) -> Vec<Action> {
        let now = self.clock.now();
        self.runs[&run_id]
            .log
            .append(now, Event::RunSucceeded { reason: None })
            .unwrap();
        let actions = self.sched.run_ended(run_id);
        self.apply(&actions);
        actions
    }

    fn infos(&self) -> Vec<RunInfo> {
        self.runs
            .values()
            .map(|r| RunInfo::new(&r.header, &r.log.records))
            .collect()
    }

    /// The core restarts: the scheduler is rebuilt from the logs only.
    fn restart(&mut self) {
        self.sched =
            ProcedureSchedule::new(&self.procedure, &self.infos(), self.clock.now()).unwrap();
    }

    fn phase(&self, id: Ulid) -> RunPhase {
        let r = &self.runs[&id];
        RunInfo::new(&r.header, &r.log.records).phase
    }

    /// `(trigger, scheduled_for)` of every run file, in creation order.
    fn files(&self) -> Vec<(Trigger, String)> {
        self.runs
            .values()
            .map(|r| (r.header.trigger, r.header.scheduled_for.to_string()))
            .collect()
    }

    fn events(&self, id: Ulid) -> Vec<&Event> {
        self.runs[&id]
            .log
            .records
            .iter()
            .map(|r| &r.event)
            .collect()
    }

    fn only_run(&self) -> Ulid {
        assert_eq!(self.runs.len(), 1, "{:?}", self.files());
        *self.runs.keys().next().unwrap()
    }
}

fn create(id: u128, trigger: Trigger, at: &str) -> Action {
    Action::Create {
        run_id: Ulid(id),
        trigger,
        scheduled_for: ts(at),
    }
}

fn start(id: u128) -> Action {
    Action::Start { run_id: Ulid(id) }
}

fn overlap_event(at: &str) -> Event {
    Event::OccurrenceSkipped {
        reason: OccurrenceSkipReason::Overlap,
        scheduled_for: Some(ts(at)),
        count: None,
        first: None,
        last: None,
    }
}

fn missed_event(count: u64, first: &str, last: &str) -> Event {
    Event::OccurrenceSkipped {
        reason: OccurrenceSkipReason::Missed,
        scheduled_for: None,
        count: Some(count),
        first: Some(ts(first)),
        last: Some(ts(last)),
    }
}

// ---------------------------------------------------------------------------
// On time

#[test]
fn s1_cron_in_its_time_zone() {
    let mut w = World::new("0 9 * * MON", "Europe/Istanbul", "", "2026-12-13T12:00:00Z");
    assert_eq!(w.sched.next_wake(), Some(ts("2026-12-14T06:00:00Z")));
    assert_eq!(w.at("2026-12-14T05:59:59Z"), []);
    let actions = w.at("2026-12-14T06:00:00.3Z");
    assert_eq!(
        actions,
        [
            create(1, Trigger::Schedule, "2026-12-14T06:00:00Z"),
            start(1)
        ]
    );
    assert_eq!(w.sched.next_wake(), Some(ts("2026-12-21T06:00:00Z")));
}

#[test]
fn s2_every_from_a_late_start() {
    let mut w = World::new("every 6h", "UTC", "", "2026-12-14T07:13:00Z");
    assert_eq!(w.sched.next_wake(), Some(ts("2026-12-14T12:00:00Z")));
    w.at("2026-12-14T12:00:00Z");
    w.finish(Ulid(1));
    assert_eq!(w.sched.next_wake(), Some(ts("2026-12-14T18:00:00Z")));
    w.at("2026-12-14T18:00:01Z");
    assert_eq!(
        w.files(),
        [
            (Trigger::Schedule, "2026-12-14T12:00:00Z".into()),
            (Trigger::Schedule, "2026-12-14T18:00:00Z".into())
        ]
    );
}

#[test]
fn s3_s4_dst_days_through_the_scheduler() {
    let w = World::new("30 2 * * *", "America/New_York", "", "2026-03-07T12:00:00Z");
    assert_eq!(w.sched.next_wake(), Some(ts("2026-03-08T07:00:00Z"))); // 03:00 EDT
    let mut w = World::new("30 1 * * *", "America/New_York", "", "2026-10-31T12:00:00Z");
    w.at("2026-11-01T05:30:00Z");
    w.finish(Ulid(1));
    // The second 01:30 (06:30Z) is not an occurrence.
    assert_eq!(w.at("2026-11-01T06:30:00Z"), []);
    assert_eq!(w.sched.next_wake(), Some(ts("2026-11-02T06:30:00Z")));
}

#[test]
fn s11_only_the_files_time_zone_counts() {
    // The scheduler takes no system time zone at all; without `tz` there is no schedule.
    let src = "---\nthymbra: 1\nid: p\n---\n# P\n";
    let mut p = load(src);
    p.schedule = Some("every 1h".parse().unwrap());
    assert!(ProcedureSchedule::new(&p, &[], ts("2026-01-01T00:00:00Z")).is_none());
}

// ---------------------------------------------------------------------------
// Missed occurrences

/// A daily 09:00 UTC procedure that ran on day 1, then the computer slept
/// until day 4 at 12:00: day 2, 3 and 4 were missed.
fn slept_three_days(missed: &str) -> World {
    let mut w = World::new(
        "0 9 * * *",
        "UTC",
        &format!("missed: {missed}\n"),
        "2026-12-01T08:00:00Z",
    );
    w.at("2026-12-01T09:00:00Z");
    w.finish(Ulid(1));
    w
}

#[test]
fn s6_missed_skip_writes_one_file() {
    let mut w = slept_three_days("skip");
    let actions = w.at("2026-12-04T12:00:00Z");
    assert_eq!(
        actions,
        [
            create(2, Trigger::Late, "2026-12-04T09:00:00Z"),
            Action::Append {
                run_id: Ulid(2),
                event: Event::RunSkipped {
                    reason: MissedReason::Missed,
                    count: 3,
                    first: ts("2026-12-02T09:00:00Z"),
                    last: ts("2026-12-04T09:00:00Z"),
                }
            }
        ]
    );
    assert_eq!(w.phase(Ulid(2)), RunPhase::Ended);
    assert_eq!(w.sched.next_wake(), Some(ts("2026-12-05T09:00:00Z")));
    // The next occurrence runs normally.
    assert_eq!(
        w.at("2026-12-05T09:00:00Z")[0],
        create(3, Trigger::Schedule, "2026-12-05T09:00:00Z")
    );
}

#[test]
fn s7_missed_once_runs_the_newest_late() {
    let mut w = slept_three_days("once");
    let actions = w.at("2026-12-04T12:00:00Z");
    assert_eq!(
        actions,
        [
            create(2, Trigger::Late, "2026-12-04T09:00:00Z"),
            Action::Append {
                run_id: Ulid(2),
                event: missed_event(2, "2026-12-02T09:00:00Z", "2026-12-03T09:00:00Z")
            },
            start(2),
        ]
    );
}

#[test]
fn missed_once_with_an_on_time_occurrence_runs_that_one() {
    // Waking right at day 4's occurrence: it is on time and covers the missed ones.
    let mut w = slept_three_days("once");
    let actions = w.at("2026-12-04T09:00:20Z");
    assert_eq!(
        actions,
        [
            create(2, Trigger::Schedule, "2026-12-04T09:00:00Z"),
            Action::Append {
                run_id: Ulid(2),
                event: missed_event(2, "2026-12-02T09:00:00Z", "2026-12-03T09:00:00Z")
            },
            start(2),
        ]
    );
}

#[test]
fn s8_missed_all_runs_each_in_order() {
    let mut w = slept_three_days("all");
    let actions = w.at("2026-12-04T12:00:00Z");
    assert_eq!(
        actions,
        [
            create(2, Trigger::Late, "2026-12-02T09:00:00Z"),
            start(2),
            create(3, Trigger::Late, "2026-12-03T09:00:00Z"),
            create(4, Trigger::Late, "2026-12-04T09:00:00Z"),
        ]
    );
    // One after another, even under the default `overlap: skip`.
    assert_eq!(w.phase(Ulid(3)), RunPhase::Pending);
    assert_eq!(w.finish(Ulid(2)), [start(3)]);
    // The pending run survives a restart in its place.
    w.restart();
    assert_eq!(w.finish(Ulid(3)), [start(4)]);
    assert_eq!(w.finish(Ulid(4)), []);
}

#[test]
fn s9_clock_back_does_not_repeat() {
    let mut w = World::new("0 9 * * *", "UTC", "", "2026-12-01T08:00:00Z");
    w.at("2026-12-01T09:00:00Z");
    w.finish(Ulid(1));
    w.clock.advance(hours(-2));
    assert_eq!(w.poll(), []);
    assert_eq!(w.at("2026-12-01T09:00:30Z"), []);
    // Also after a restart: the log says 09:00 was handled.
    w.restart();
    assert_eq!(w.at("2026-12-01T09:00:40Z"), []);
    assert_eq!(w.runs.len(), 1);
}

#[test]
fn s10_clock_forward_is_like_sleep() {
    let mut w = World::new("every 1h", "UTC", "", "2026-12-01T10:30:00Z");
    w.clock.advance(hours(2)); // 12:30: 11:00 and 12:00 missed
    let actions = w.poll();
    assert_eq!(actions[0], create(1, Trigger::Late, "2026-12-01T12:00:00Z"));
    assert_eq!(
        actions[1],
        Action::Append {
            run_id: Ulid(1),
            event: missed_event(1, "2026-12-01T11:00:00Z", "2026-12-01T11:00:00Z")
        }
    );
}

#[test]
fn s26_missed_skip_counts_each_wake_once() {
    let mut w = World::new("every 1m", "UTC", "missed: skip\n", "2026-12-01T00:00:30Z");
    // Asleep 8 h: 00:01 … 08:00 are missed; 08:01 is on time.
    let actions = w.at("2026-12-01T08:01:30Z");
    let Action::Append {
        event: Event::RunSkipped {
            count, first, last, ..
        },
        ..
    } = &actions[1]
    else {
        panic!("{actions:?}")
    };
    assert_eq!(
        (*count, first.to_string(), last.to_string()),
        (
            480,
            "2026-12-01T00:01:00Z".into(),
            "2026-12-01T08:00:00Z".into()
        )
    );
    assert_eq!(
        actions[2],
        create(2, Trigger::Schedule, "2026-12-01T08:01:00Z")
    );
    w.finish(Ulid(2));

    // Asleep again for 10 minutes, then a restart on wake.
    w.clock.set(ts("2026-12-01T08:11:30Z"));
    w.restart();
    let actions = w.poll();
    let Action::Append {
        event: Event::RunSkipped { count, first, .. },
        ..
    } = &actions[1]
    else {
        panic!("{actions:?}")
    };
    assert_eq!(
        (*count, first.to_string()),
        (9, "2026-12-01T08:02:00Z".into())
    );
}

#[test]
fn s18_no_catch_up_before_first_load() {
    let mut w = World::new("every 1h", "UTC", "missed: all\n", "2026-12-01T10:30:00Z");
    let actions = w.at("2026-12-01T13:30:00Z");
    let created: Vec<&Action> = actions
        .iter()
        .filter(|a| matches!(a, Action::Create { .. }))
        .collect();
    assert_eq!(
        created,
        [
            &create(1, Trigger::Late, "2026-12-01T11:00:00Z"),
            &create(2, Trigger::Late, "2026-12-01T12:00:00Z"),
            &create(3, Trigger::Late, "2026-12-01T13:00:00Z"),
        ]
    );
}

#[test]
fn s24_retention_keeps_the_newest_log_as_the_limit() {
    let mut w = World::new("0 9 * * *", "UTC", "missed: all\n", "2026-12-01T08:00:00Z");
    for day in 1..=5 {
        w.at(&format!("2026-12-0{day}T09:00:00Z"));
        let id = *w.runs.keys().last().unwrap();
        w.finish(id);
    }
    // Retention deleted all but the newest log, then the core was down 2 days.
    let newest = w.runs.pop().unwrap();
    w.runs.clear();
    w.runs.insert(newest.0, newest.1);
    w.clock.set(ts("2026-12-07T12:00:00Z"));
    w.restart();
    let actions = w.poll();
    let created: Vec<&Action> = actions
        .iter()
        .filter(|a| matches!(a, Action::Create { .. }))
        .collect();
    assert_eq!(
        created,
        [
            &create(6, Trigger::Late, "2026-12-06T09:00:00Z"),
            &create(7, Trigger::Late, "2026-12-07T09:00:00Z")
        ]
    );
}

// ---------------------------------------------------------------------------
// Overlap

#[test]
fn s12_overlap_skip_records_in_the_blocking_run() {
    let mut w = World::new("every 1h", "UTC", "", "2026-12-01T08:30:00Z");
    w.at("2026-12-01T09:00:00Z"); // run 1 waits for a person
    let actions = w.at("2026-12-01T10:00:00Z");
    assert_eq!(
        actions,
        [
            Action::Append {
                run_id: Ulid(1),
                event: overlap_event("2026-12-01T10:00:00Z")
            },
            Action::NotifyOverlap {
                run_id: Ulid(1),
                scheduled_for: ts("2026-12-01T10:00:00Z")
            },
        ]
    );
    // Announced once per blocking run.
    let actions = w.at("2026-12-01T11:00:00Z");
    assert_eq!(
        actions,
        [Action::Append {
            run_id: Ulid(1),
            event: overlap_event("2026-12-01T11:00:00Z")
        }]
    );
    assert_eq!(w.runs.len(), 1);
    // A run that ends no longer blocks.
    w.finish(Ulid(1));
    assert_eq!(
        w.at("2026-12-01T12:00:00Z")[0],
        create(2, Trigger::Schedule, "2026-12-01T12:00:00Z")
    );
}

#[test]
fn s12_a_missed_once_run_that_is_blocked() {
    let mut w = World::new("every 1h", "UTC", "", "2026-12-01T08:30:00Z");
    w.at("2026-12-01T09:00:00Z");
    // Asleep until 12:30: 10:00 and 11:00 missed, 12:00 wants a late run, run 1 blocks.
    let actions = w.at("2026-12-01T12:30:00Z");
    assert_eq!(
        actions,
        [
            Action::Append {
                run_id: Ulid(1),
                event: overlap_event("2026-12-01T12:00:00Z")
            },
            Action::NotifyOverlap {
                run_id: Ulid(1),
                scheduled_for: ts("2026-12-01T12:00:00Z")
            },
            Action::Append {
                run_id: Ulid(1),
                event: missed_event(2, "2026-12-01T10:00:00Z", "2026-12-01T11:00:00Z")
            },
        ]
    );
}

#[test]
fn s13_overlap_queue_keeps_one() {
    let mut w = World::new(
        "every 1h",
        "UTC",
        "overlap: queue\n",
        "2026-12-01T08:30:00Z",
    );
    w.at("2026-12-01T09:00:00Z");
    assert_eq!(
        w.at("2026-12-01T10:00:00Z"),
        [create(2, Trigger::Schedule, "2026-12-01T10:00:00Z")]
    );
    assert_eq!(w.phase(Ulid(2)), RunPhase::Pending);
    let actions = w.at("2026-12-01T11:00:00Z");
    assert_eq!(
        actions[0],
        Action::Append {
            run_id: Ulid(1),
            event: overlap_event("2026-12-01T11:00:00Z")
        }
    );
    assert_eq!(w.finish(Ulid(1)), [start(2)]);
    // Run 2 now blocks, and the queue is free again.
    assert_eq!(
        w.at("2026-12-01T12:00:00Z"),
        [create(3, Trigger::Schedule, "2026-12-01T12:00:00Z")]
    );
}

#[test]
fn s14_overlap_allow_runs_in_parallel() {
    let mut w = World::new(
        "every 1h",
        "UTC",
        "overlap: allow\n",
        "2026-12-01T08:30:00Z",
    );
    w.at("2026-12-01T09:00:00Z");
    let actions = w.at("2026-12-01T10:00:00Z");
    assert_eq!(
        actions,
        [
            create(2, Trigger::Schedule, "2026-12-01T10:00:00Z"),
            start(2)
        ]
    );
    assert_eq!(
        (w.phase(Ulid(1)), w.phase(Ulid(2))),
        (RunPhase::Active, RunPhase::Active)
    );
}

#[test]
fn a_manual_run_blocks_too() {
    let mut w = World::new("every 1h", "UTC", "", "2026-12-01T08:30:00Z");
    let header = new_header(
        &w.procedure,
        &w.src,
        Ulid(99),
        Trigger::Manual,
        w.clock.now(),
        "UTC",
        Values::new(),
    );
    let mut log = MemoryLog::default();
    log.append(w.clock.now(), Event::RunStarted).unwrap();
    w.sched.track(&RunInfo::new(&header, &log.records));
    w.runs.insert(Ulid(99), Run { header, log });
    let actions = w.at("2026-12-01T09:00:00Z");
    assert_eq!(
        actions[0],
        Action::Append {
            run_id: Ulid(99),
            event: overlap_event("2026-12-01T09:00:00Z")
        }
    );
}

#[test]
fn s25_one_file_for_a_day_of_skips() {
    let mut w = World::new("every 1m", "UTC", "", "2026-12-01T00:00:30Z");
    w.at("2026-12-01T00:01:00Z"); // run 1 waits 24 h
    let mut t = ts("2026-12-01T00:01:00Z");
    for i in 1..1440 {
        t += mins(1);
        w.clock.set(t);
        if i == 700 {
            w.restart(); // between two occurrences
        }
        w.poll();
    }
    let run = w.only_run();
    let skips = w
        .events(run)
        .iter()
        .filter(|e| matches!(e, Event::OccurrenceSkipped { .. }))
        .count();
    assert_eq!(skips, 1439);
    let mut seen: Vec<Timestamp> = w
        .events(run)
        .iter()
        .filter_map(|e| match e {
            Event::OccurrenceSkipped { scheduled_for, .. } => *scheduled_for,
            _ => None,
        })
        .collect();
    seen.dedup();
    assert_eq!(seen.len(), 1439);
    assert_eq!(w.notices.len(), 2, "once, and once more after the restart");
}

// ---------------------------------------------------------------------------
// Restarts and procedure changes

#[test]
fn s15_s17_restart_between_occurrences() {
    let mut w = World::new("every 6h", "UTC", "", "2026-12-01T05:00:00Z");
    w.at("2026-12-01T06:00:00Z");
    w.finish(Ulid(1));
    w.clock.set(ts("2026-12-01T08:00:00Z"));
    // A restart, or a deleted index: the logs give the same next occurrence.
    let before = w.sched.next_wake();
    w.restart();
    assert_eq!(w.sched.next_wake(), before);
    assert_eq!(w.poll(), []);
    w.at("2026-12-01T12:00:00Z");
    assert_eq!(w.runs.len(), 2);
}

#[test]
fn s16_a_run_left_open_by_a_crash_still_blocks() {
    let mut w = World::new("every 1h", "UTC", "", "2026-12-01T08:30:00Z");
    w.at("2026-12-01T09:00:00Z");
    w.restart(); // run 1 is resumed by its RunMachine (ADR-002); here it stays open
    let actions = w.at("2026-12-01T10:00:00Z");
    assert_eq!(
        actions[0],
        Action::Append {
            run_id: Ulid(1),
            event: overlap_event("2026-12-01T10:00:00Z")
        }
    );
    w.finish(Ulid(1));
    assert_eq!(
        w.at("2026-12-01T11:00:00Z")[0],
        create(2, Trigger::Schedule, "2026-12-01T11:00:00Z")
    );
}

#[test]
fn s19_invalid_pauses_and_missed_follows_on_return() {
    let mut w = World::new("every 1h", "UTC", "", "2026-12-01T08:30:00Z");
    w.sched.pause();
    assert_eq!(w.sched.next_wake(), None);
    assert_eq!(w.at("2026-12-01T11:30:00Z"), []);
    // Valid again: 09:00, 10:00, 11:00 were missed; `missed: once`.
    let p = w.procedure.clone();
    assert!(w.sched.update(&p));
    let actions = w.poll();
    assert_eq!(actions[0], create(1, Trigger::Late, "2026-12-01T11:00:00Z"));
    assert_eq!(
        actions[1],
        Action::Append {
            run_id: Ulid(1),
            event: missed_event(2, "2026-12-01T09:00:00Z", "2026-12-01T10:00:00Z")
        }
    );
}

#[test]
fn s20_an_edit_applies_to_the_next_occurrence() {
    let mut w = World::new("every 1h", "UTC", "", "2026-12-01T08:30:00Z");
    w.at("2026-12-01T09:00:00Z");
    let src = procedure_src("every 15m", "UTC", "overlap: allow\n");
    assert!(w.sched.update(&load(&src)));
    // Run 1 keeps going (its snapshot is in its sidecar folder).
    assert_eq!(w.phase(Ulid(1)), RunPhase::Active);
    assert_eq!(w.sched.next_wake(), Some(ts("2026-12-01T09:15:00Z")));
    assert_eq!(
        w.at("2026-12-01T09:15:00Z"),
        [
            create(2, Trigger::Schedule, "2026-12-01T09:15:00Z"),
            start(2)
        ]
    );
    // Without a schedule it is dropped.
    let src = "---\nthymbra: 1\nid: p\n---\n# P\n";
    assert!(!w.sched.update(&load(src)));
}

#[test]
fn run_info_reads_the_log() {
    let w = World::new("every 1h", "UTC", "", "2026-12-01T08:30:00Z");
    let header = new_header(
        &w.procedure,
        &w.src,
        Ulid(5),
        Trigger::Manual,
        ts("2026-12-01T08:00:00Z"),
        "UTC",
        Values::new(),
    );
    let mut log = MemoryLog::default();
    let info = |log: &MemoryLog| RunInfo::new(&header, &log.records);
    assert_eq!(
        (info(&log).phase, info(&log).covers),
        (RunPhase::Pending, None)
    );
    log.append(ts("2026-12-01T08:00:00Z"), Event::RunStarted)
        .unwrap();
    assert_eq!(info(&log).phase, RunPhase::Active);
    // A manual run accounts only for the occurrences skipped into it.
    log.append(
        ts("2026-12-01T09:00:00Z"),
        overlap_event("2026-12-01T09:00:00Z"),
    )
    .unwrap();
    assert_eq!(info(&log).covers, Some(ts("2026-12-01T09:00:00Z")));
    log.append(
        ts("2026-12-01T09:30:00Z"),
        Event::RunCancelled { reason: None },
    )
    .unwrap();
    assert_eq!(info(&log).phase, RunPhase::Ended);
}

// ---------------------------------------------------------------------------
// Property: random sleeps

/// With random gaps between polls, every occurrence is accounted for exactly
/// once: as a run, or in a skip record. `once` makes at most one run per wake;
/// `skip` runs only on-time occurrences.
#[test]
fn random_sleeps_account_for_every_occurrence() {
    let mut seed: u64 = 42;
    let mut rand = |n: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    for missed in ["skip", "once", "all"] {
        for _ in 0..5 {
            let start = ts("2026-12-01T00:00:00Z");
            let mut w = World::new(
                "every 10m",
                "UTC",
                &format!("missed: {missed}\noverlap: allow\n"),
                "2026-12-01T00:00:00Z",
            );
            let mut t = start;
            for _ in 0..60 {
                t += SignedDuration::from_secs(1 + rand(5 * 3600) as i64);
                w.clock.set(t);
                let actions = w.poll();
                let started = actions
                    .iter()
                    .filter(|a| matches!(a, Action::Start { .. }))
                    .count();
                if missed == "once" {
                    assert!(started <= 1);
                }
                for id in actions.iter().filter_map(|a| match a {
                    Action::Start { run_id } => Some(*run_id),
                    _ => None,
                }) {
                    if missed == "skip" {
                        assert_eq!(w.runs[&id].header.trigger, Trigger::Schedule);
                    }
                    w.finish(id);
                }
            }
            let total = Schedule::Every(crate::duration::Duration::from_secs(600))
                .between(start, t, &TimeZone::UTC)
                .count() as u64;
            let mut accounted = 0;
            for run in w.runs.values() {
                let mut ran = true;
                for rec in &run.log.records {
                    match &rec.event {
                        Event::RunSkipped { count, .. } => {
                            accounted += count;
                            ran = false;
                        }
                        Event::OccurrenceSkipped { count, .. } => accounted += count.unwrap_or(1),
                        _ => {}
                    }
                }
                accounted += u64::from(ran);
            }
            assert_eq!(accounted, total, "missed: {missed}");
        }
    }
}

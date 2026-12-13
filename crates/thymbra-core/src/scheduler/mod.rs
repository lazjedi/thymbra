//! The scheduler: which occurrences of a procedure's `schedule` become runs
//! (ADR-001, implementation step 3).
//!
//! Like the run machine it does no IO. [`ProcedureSchedule::poll`] gets the
//! time and returns [`Action`]s (create a run file, append an event, start a
//! run); the daemon carries them out. Everything it knows comes from the run
//! logs ([`RunInfo`]), so a restart, or a deleted index, gives the same
//! decisions (ADR-006).
//!
//! **Handled until.** The latest occurrence any run log accounts for: the
//! `scheduled_for` of `schedule`/`late` runs and the occurrences named in
//! `run_skipped` and `occurrence_skipped` events. Occurrences up to it are
//! never looked at again, so a clock that jumps back runs nothing twice. A
//! procedure without such logs starts from the time it was first loaded: no
//! catch-up for times before the core knew it.
//!
//! **Due occurrences** are those after "handled until" up to now. The newest
//! one is *on time* if it is less than [`ON_TIME_WINDOW`] old; the others are
//! *missed* (the computer slept, the core was down, the clock jumped forward)
//! and follow `missed:`
//!
//! - `skip`: none of them runs. One run file per wake records them, its only
//!   event `run_skipped` with `count`, `first`, `last`.
//! - `once`: one run. The on-time occurrence if there is one, else a `late`
//!   run for the newest missed one. The occurrences it does not run are one
//!   `occurrence_skipped` event (`reason: missed`) in its log.
//! - `all`: a `late` run for each missed occurrence, in order.
//!
//! **Overlap.** The runs that want to start then meet `overlap:`. A run of the
//! procedure that has not ended (of any trigger) blocks:
//!
//! - `allow`: every run starts at once.
//! - `skip`: with a blocking run, the occurrence becomes `occurrence_skipped`
//!   (`reason: overlap`) in the blocking run's log and a notification is
//!   raised (once per blocking run).
//! - `queue`: like `skip`, except that one run may wait: it is created
//!   without being started (`pending`) and starts when the blocking run ends.
//!
//! The runs of one wake are a batch: if nothing blocks, the first starts and
//! the rest wait as `pending` runs and start one after another. That is how
//! `missed: all` runs every missed occurrence under `overlap: skip`. A
//! pending run is a log file with only its header, so the order survives a
//! restart.

use std::collections::HashSet;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use ulid::Ulid;

use crate::procedure::{Missed, Overlap, Procedure};
use crate::runlog::{
    Event, EventRecord, MissedReason, OccurrenceSkipReason, RunHeader, RunLog, Trigger,
};
use crate::schedule::Schedule;

/// How old the newest due occurrence may be and still run as on time
/// (`trigger: schedule`) rather than missed.
pub const ON_TIME_WINDOW: SignedDuration = SignedDuration::from_secs(60);

/// Where a run is, as far as the scheduler cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunPhase {
    /// Created, `run_started` not written yet: waiting its turn.
    Pending,
    /// Started and not ended.
    Active,
    Ended,
}

/// What the scheduler reads from one run log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunInfo {
    pub run_id: Ulid,
    pub trigger: Trigger,
    pub scheduled_for: Timestamp,
    pub phase: RunPhase,
    /// The latest occurrence this log accounts for, if any.
    pub covers: Option<Timestamp>,
}

impl RunInfo {
    pub fn new(header: &RunHeader, events: &[EventRecord]) -> RunInfo {
        let mut phase = RunPhase::Pending;
        let mut covers = matches!(header.trigger, Trigger::Schedule | Trigger::Late)
            .then_some(header.scheduled_for);
        for rec in events {
            let covered = match &rec.event {
                Event::RunStarted => {
                    phase = RunPhase::Active;
                    None
                }
                Event::RunSucceeded { .. }
                | Event::RunFailed { .. }
                | Event::RunCancelled { .. } => {
                    phase = RunPhase::Ended;
                    None
                }
                Event::RunSkipped { last, .. } => {
                    phase = RunPhase::Ended;
                    Some(*last)
                }
                Event::OccurrenceSkipped {
                    scheduled_for,
                    last,
                    ..
                } => scheduled_for.or(*last),
                _ => None,
            };
            covers = covers.max(covered);
        }
        RunInfo {
            run_id: header.run_id,
            trigger: header.trigger,
            scheduled_for: header.scheduled_for,
            phase,
            covers,
        }
    }

    pub fn from_log(log: &RunLog) -> RunInfo {
        RunInfo::new(&log.header, &log.events)
    }
}

/// Work for the daemon, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Create the log file of a new run (header and procedure snapshot only).
    /// It does not start until a [`Action::Start`] names it.
    Create {
        run_id: Ulid,
        trigger: Trigger,
        scheduled_for: Timestamp,
    },
    /// Append an event to a run's log: `occurrence_skipped` or `run_skipped`.
    Append { run_id: Ulid, event: Event },
    /// Start a created run ([`crate::run::RunMachine::start`]).
    Start { run_id: Ulid },
    /// An occurrence was skipped because `run_id` had not ended (ADR-001).
    NotifyOverlap {
        run_id: Ulid,
        scheduled_for: Timestamp,
    },
}

/// The scheduling state of one procedure with a `schedule`.
#[derive(Debug)]
pub struct ProcedureSchedule {
    schedule: Schedule,
    tz: TimeZone,
    missed: Missed,
    overlap: Overlap,
    handled: Timestamp,
    /// Runs that have not ended, in the order they start.
    open: Vec<(Ulid, RunPhase)>,
    paused: bool,
    /// Blocking runs whose overlap was already announced.
    notified: HashSet<Ulid>,
}

/// Occurrences that were skipped, as `run_skipped` / `occurrence_skipped`
/// record them.
#[derive(Debug, Clone, Copy)]
struct Range {
    count: u64,
    first: Timestamp,
    last: Timestamp,
}

impl ProcedureSchedule {
    /// The schedule of `procedure` given its run logs. `None` if it has no
    /// `schedule`, or its `tz` is unknown (the validator reports both).
    pub fn new(
        procedure: &Procedure,
        runs: &[RunInfo],
        now: Timestamp,
    ) -> Option<ProcedureSchedule> {
        let mut s = ProcedureSchedule {
            schedule: procedure.schedule.clone()?,
            tz: TimeZone::get(procedure.tz.as_deref()?).ok()?,
            missed: procedure.missed,
            overlap: procedure.overlap,
            handled: runs.iter().filter_map(|r| r.covers).max().unwrap_or(now),
            open: Vec::new(),
            paused: false,
            notified: HashSet::new(),
        };
        let mut open: Vec<&RunInfo> = runs.iter().filter(|r| r.phase != RunPhase::Ended).collect();
        open.sort_by_key(|r| (r.phase == RunPhase::Pending, r.scheduled_for, r.run_id));
        s.open = open.into_iter().map(|r| (r.run_id, r.phase)).collect();
        Some(s)
    }

    /// The procedure file changed. Runs already created keep their snapshot;
    /// what happened so far stays handled. `false`: it has no valid schedule
    /// any more, drop this.
    pub fn update(&mut self, procedure: &Procedure) -> bool {
        let tz = procedure.tz.as_deref().and_then(|t| TimeZone::get(t).ok());
        let (Some(schedule), Some(tz)) = (procedure.schedule.clone(), tz) else {
            return false;
        };
        self.schedule = schedule;
        self.tz = tz;
        self.missed = procedure.missed;
        self.overlap = procedure.overlap;
        self.paused = false;
        true
    }

    /// While the procedure file is invalid nothing is scheduled. Occurrences
    /// in that time are due once it is valid again and follow `missed:`.
    pub fn pause(&mut self) {
        self.paused = true;
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Up to which occurrence everything is handled.
    pub fn handled_until(&self) -> Timestamp {
        self.handled
    }

    /// A run created outside the scheduler (manual, API, agent). It blocks
    /// occurrences until it ends.
    pub fn track(&mut self, run: &RunInfo) {
        self.handled = self.handled.max(run.covers.unwrap_or(self.handled));
        if run.phase != RunPhase::Ended && !self.open.iter().any(|(id, _)| *id == run.run_id) {
            self.open.push((run.run_id, run.phase));
        }
    }

    /// A run ended; the next pending one may start.
    pub fn run_ended(&mut self, run_id: Ulid) -> Vec<Action> {
        self.open.retain(|(id, _)| *id != run_id);
        self.notified.remove(&run_id);
        let mut actions = Vec::new();
        self.start_pending(&mut actions);
        actions
    }

    /// When [`ProcedureSchedule::poll`] next has something to do.
    pub fn next_wake(&self) -> Option<Timestamp> {
        if self.paused {
            return None;
        }
        self.schedule.next_after(self.handled, &self.tz)
    }

    /// Decides what the occurrences due by `now` become. `new_id` gives the
    /// id of each run file it creates.
    pub fn poll(&mut self, now: Timestamp, new_id: &mut dyn FnMut() -> Ulid) -> Vec<Action> {
        let mut actions = Vec::new();
        if self.paused {
            return actions;
        }
        // After a restart a pending run may wait for a run that has ended.
        self.start_pending(&mut actions);

        let Some(due) = Due::collect(
            &self.schedule,
            self.handled,
            now,
            &self.tz,
            self.missed == Missed::All,
        ) else {
            return actions;
        };
        self.handled = due.last;
        let on_time = now.duration_since(due.last) < ON_TIME_WINDOW;
        // The missed ones: all due ones, or all but the newest.
        let missed = if on_time {
            due.without_last()
        } else {
            Some(due.range())
        };

        // What wants to run, and what is recorded as skipped.
        let mut wanted: Vec<(Timestamp, Trigger)> = Vec::new();
        let mut not_caught_up: Option<Range> = None;
        match self.missed {
            Missed::Skip => {
                if let Some(range) = missed {
                    let run_id = new_id();
                    actions.push(Action::Create {
                        run_id,
                        trigger: Trigger::Late,
                        scheduled_for: range.last,
                    });
                    let event = Event::RunSkipped {
                        reason: MissedReason::Missed,
                        count: range.count,
                        first: range.first,
                        last: range.last,
                    };
                    actions.push(Action::Append { run_id, event });
                }
                if on_time {
                    wanted.push((due.last, Trigger::Schedule));
                }
            }
            Missed::Once => {
                if on_time {
                    wanted.push((due.last, Trigger::Schedule));
                    not_caught_up = missed;
                } else {
                    wanted.push((due.last, Trigger::Late));
                    not_caught_up = due.without_last();
                }
            }
            Missed::All => {
                let late = if on_time {
                    &due.all[..due.all.len() - 1]
                } else {
                    &due.all[..]
                };
                wanted.extend(late.iter().map(|t| (*t, Trigger::Late)));
                if on_time {
                    wanted.push((due.last, Trigger::Schedule));
                }
            }
        }

        let blocker = self
            .open
            .iter()
            .find(|(_, p)| *p == RunPhase::Active)
            .map(|(id, _)| *id);
        let mut may_queue = self.overlap == Overlap::Queue
            && !self.open.iter().any(|(_, p)| *p == RunPhase::Pending);
        let mut missed_record_target = None;
        for (i, (scheduled_for, trigger)) in wanted.into_iter().enumerate() {
            let target = match (self.overlap, blocker) {
                (Overlap::Allow, _) | (_, None) => {
                    // Not blocked: the first of the batch starts, the rest wait
                    // (all start under `allow`).
                    let start = self.overlap == Overlap::Allow || i == 0;
                    Some(self.create(&mut actions, new_id(), trigger, scheduled_for, start))
                }
                (_, Some(_)) if may_queue => {
                    may_queue = false;
                    Some(self.create(&mut actions, new_id(), trigger, scheduled_for, false))
                }
                (_, Some(b)) => {
                    let event = Event::OccurrenceSkipped {
                        reason: OccurrenceSkipReason::Overlap,
                        scheduled_for: Some(scheduled_for),
                        count: None,
                        first: None,
                        last: None,
                    };
                    actions.push(Action::Append { run_id: b, event });
                    if self.notified.insert(b) {
                        actions.push(Action::NotifyOverlap {
                            run_id: b,
                            scheduled_for,
                        });
                    }
                    None
                }
            };
            if i == 0 {
                missed_record_target = target.or(blocker);
            }
        }

        // `missed: once`: the occurrences it did not run go to the run it
        // made, or to the run that blocked it.
        if let (Some(range), Some(run_id)) = (not_caught_up, missed_record_target) {
            let event = Event::OccurrenceSkipped {
                reason: OccurrenceSkipReason::Missed,
                scheduled_for: None,
                count: Some(range.count),
                first: Some(range.first),
                last: Some(range.last),
            };
            // Right after the run's `Create`, before it starts.
            let at = actions
                .iter()
                .position(|a| matches!(a, Action::Create { run_id: id, .. } if *id == run_id))
                .map_or(actions.len(), |p| p + 1);
            actions.insert(at, Action::Append { run_id, event });
        }
        actions
    }

    /// Creates a run; starts it, or leaves it pending.
    fn create(
        &mut self,
        actions: &mut Vec<Action>,
        run_id: Ulid,
        trigger: Trigger,
        scheduled_for: Timestamp,
        start: bool,
    ) -> Ulid {
        actions.push(Action::Create {
            run_id,
            trigger,
            scheduled_for,
        });
        if start {
            actions.push(Action::Start { run_id });
            self.open.push((run_id, RunPhase::Active));
        } else {
            self.open.push((run_id, RunPhase::Pending));
        }
        run_id
    }

    /// Starts pending runs that no longer wait for anything.
    fn start_pending(&mut self, actions: &mut Vec<Action>) {
        let allow = self.overlap == Overlap::Allow;
        while allow || !self.open.iter().any(|(_, p)| *p == RunPhase::Active) {
            let Some(next) = self.open.iter_mut().find(|(_, p)| *p == RunPhase::Pending) else {
                return;
            };
            next.1 = RunPhase::Active;
            actions.push(Action::Start { run_id: next.0 });
        }
    }
}

/// The occurrences due in one poll. Only `missed: all` needs each of them;
/// the others need the count and the ends, which also works after a long
/// sleep over `every 1s`.
struct Due {
    count: u64,
    first: Timestamp,
    /// The one before `last`, if `count > 1`.
    before_last: Option<Timestamp>,
    last: Timestamp,
    /// Every one of them, if asked for.
    all: Vec<Timestamp>,
}

impl Due {
    fn collect(
        schedule: &Schedule,
        after: Timestamp,
        until: Timestamp,
        tz: &TimeZone,
        keep_all: bool,
    ) -> Option<Due> {
        let mut times = schedule.between(after, until, tz);
        let first = times.next()?;
        let mut due = Due {
            count: 1,
            first,
            before_last: None,
            last: first,
            all: Vec::new(),
        };
        if keep_all {
            due.all.push(first);
        }
        for t in times {
            due.count += 1;
            due.before_last = Some(due.last);
            due.last = t;
            if keep_all {
                due.all.push(t);
            }
        }
        Some(due)
    }

    fn range(&self) -> Range {
        Range {
            count: self.count,
            first: self.first,
            last: self.last,
        }
    }

    /// All but the newest; `None` if that leaves nothing.
    fn without_last(&self) -> Option<Range> {
        Some(Range {
            count: self.count - 1,
            first: self.first,
            last: self.before_last?,
        })
    }
}

#[cfg(test)]
mod tests;

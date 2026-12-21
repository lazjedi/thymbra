//! OS notifications (ADR-014): which engine events give one, and what it
//! says. Showing it is up to a [`Notifier`]: the `thymbra` program uses the
//! OS, tests record them.
//!
//! - A run that waits, fails, succeeds or is cancelled gives one if its kind
//!   is in `notify_on` (default: waiting and failed).
//! - An occurrence skipped behind a run that has not ended gives one, once
//!   per run (ADR-001); a procedure that became invalid gives one (ADR-007).
//! - A `plugin:notify` step's message gives one (`to: os`, the default).
//! - `os_notifications = false` turns them all off.
//!
//! The workspace's webhook (`[notify.webhook]`) hears the run changes in its
//! `events` ([`for_webhook`]); the daemon sends them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use thymbra_core::engine::{EngineEvent, EngineNotice};
use thymbra_core::run::{Notice, RunStatus};
use thymbra_core::runlog::{ApprovalSubject, WaitReason};
use thymbra_core::settings::UserSettings;
use thymbra_core::workspace::NotifyEvent;
use ulid::Ulid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub body: String,
}

/// Shows notifications. Called on a thread of its own, so a slow OS call
/// never holds the daemon up.
pub trait Notifier: Send + Sync + 'static {
    fn show(&self, n: &Notification) -> Result<(), String>;
}

/// What to do about an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Show(Notification),
    /// It would be shown, but `os_notifications` is `false`.
    Off(Notification),
}

/// Turns engine events into notifications, following the user's settings.
#[derive(Debug)]
pub struct Notifications {
    /// `settings.toml`, read for each notification, so a change applies at
    /// once. `None`: the defaults.
    settings: Option<PathBuf>,
    /// Runs whose skipped occurrences were already announced.
    overlap_told: HashSet<Ulid>,
    /// The last error reading the settings, until taken.
    problem: Option<String>,
    last_problem: Option<String>,
}

impl Notifications {
    pub fn new(settings: Option<PathBuf>) -> Notifications {
        Notifications {
            settings,
            overlap_told: HashSet::new(),
            problem: None,
            last_problem: None,
        }
    }

    /// A settings file that could not be read, once per new error. The
    /// defaults are used meanwhile.
    pub fn take_problem(&mut self) -> Option<String> {
        self.problem.take()
    }

    pub fn decide(&mut self, event: &EngineEvent) -> Option<Decision> {
        let (kind, n) = match event {
            EngineEvent::Notice {
                run_id,
                procedure_id,
                notice,
            } => {
                if matches!(notice, EngineNotice::OverlapSkipped { .. })
                    && !self.overlap_told.insert(*run_id)
                {
                    return None;
                }
                describe(procedure_id, *run_id, notice)?
            }
            EngineEvent::Invalid { path, id, error } => (None, invalid(path, id.as_deref(), error)),
            EngineEvent::Appended { .. }
            | EngineEvent::RunsChanged { .. }
            | EngineEvent::Problem(_)
            | EngineEvent::Progress { .. }
            | EngineEvent::ProceduresChanged => return None,
        };
        let settings = self.settings();
        if kind.is_some_and(|k| !settings.notify_on.contains(&k)) {
            return None;
        }
        Some(if settings.os_notifications {
            Decision::Show(n)
        } else {
            Decision::Off(n)
        })
    }

    fn settings(&mut self) -> UserSettings {
        let Some(path) = &self.settings else {
            return UserSettings::default();
        };
        match UserSettings::load(path) {
            Ok(s) => {
                self.last_problem = None;
                s
            }
            Err(e) => {
                if self.last_problem.as_ref() != Some(&e) {
                    self.last_problem = Some(e.clone());
                    self.problem = Some(e);
                }
                UserSettings::default()
            }
        }
    }
}

/// Enough of a run id to name it in a command (`thymbra show` takes a start).
fn short(run_id: Ulid) -> String {
    run_id.to_string()[..12].to_string()
}

/// The notification of a run notice, with the `notify_on` kind it belongs
/// to (`None`: always shown). `None` if it gives none.
fn describe(
    procedure: &str,
    run_id: Ulid,
    notice: &EngineNotice,
) -> Option<(Option<NotifyEvent>, Notification)> {
    let run = short(run_id);
    let n = |title: String, body: String| Notification { title, body };
    let waiting = Some(NotifyEvent::Waiting);
    Some(match notice {
        EngineNotice::Run(Notice::Waiting { step, reason, what }) => {
            let step = step.as_deref().unwrap_or("?");
            let text = match (reason, what) {
                (WaitReason::NeedsApproval, Some(ApprovalSubject::Procedure)) => n(
                    format!("{procedure} needs approval"),
                    format!(
                        "Its capabilities are not approved: thymbra approve-procedure {procedure}"
                    ),
                ),
                (WaitReason::NeedsApproval, what) => {
                    let of = match what {
                        Some(ApprovalSubject::Plan) => "its plan",
                        Some(ApprovalSubject::PlanExtension) => "a plan extension",
                        Some(ApprovalSubject::Before) => "a start",
                        Some(ApprovalSubject::After) => "its result",
                        Some(ApprovalSubject::Plugin) => "its plugin",
                        _ => "a decision",
                    };
                    n(
                        format!("{procedure} needs approval"),
                        format!("Step `{step}` waits for approval of {of} (run {run})."),
                    )
                }
                (WaitReason::NeedsInput, _) => n(
                    format!("{procedure} needs you"),
                    format!("Step `{step}` waits for you (run {run})."),
                ),
                (WaitReason::NeedsAgent, _) => n(
                    format!("{procedure} waits for an agent"),
                    format!("Step `{step}` waits for an agent to take it (run {run})."),
                ),
                (WaitReason::Interrupted, _) => n(
                    format!("{procedure}: a step was interrupted"),
                    format!(
                        "Step `{step}` stopped when Thymbra did. Decide: thymbra resolve {run} {step} retry | mark-done | cancel-run"
                    ),
                ),
            };
            (waiting, text)
        }
        EngineNotice::Run(Notice::Finished { status }) => {
            let (kind, what) = match status {
                RunStatus::Failed => (NotifyEvent::Failed, "failed"),
                RunStatus::Succeeded => (NotifyEvent::Succeeded, "succeeded"),
                RunStatus::Cancelled => (NotifyEvent::Cancelled, "was cancelled"),
                _ => return None,
            };
            (
                Some(kind),
                n(format!("{procedure} {what}"), format!("thymbra show {run}")),
            )
        }
        EngineNotice::Remind { step } => (
            waiting,
            n(
                format!("{procedure} still needs you"),
                format!("Step `{step}` is still waiting (run {run})."),
            ),
        ),
        EngineNotice::PluginNotTrusted { step, plugin } => (
            waiting,
            n(
                format!("{procedure} needs approval"),
                format!(
                    "Step `{step}` uses plugin `{plugin}`, which is not trusted yet or changed since it was. Trust it: thymbra plugin trust {plugin}, or allow it this once: thymbra approve {run} {step}"
                ),
            ),
        ),
        EngineNotice::Message { title, message, .. } => (None, n(title.clone(), message.clone())),
        EngineNotice::OverlapSkipped { .. } => (
            None,
            n(
                format!("{procedure}: a scheduled run was skipped"),
                format!("Run {run} has not ended, so later runs are skipped until it does."),
            ),
        ),
    })
}

/// A run change for the workspace's webhook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookNote {
    pub kind: NotifyEvent,
    pub procedure: String,
    pub run: Ulid,
    pub step: Option<String>,
    pub notification: Notification,
}

/// What the webhook hears about `event`: a run change whose kind is in
/// `events` (`[notify.webhook] events`), with the text of its notification.
/// `plugin:notify` messages are not here: the step posts them itself.
pub fn for_webhook(event: &EngineEvent, events: &[NotifyEvent]) -> Option<WebhookNote> {
    let EngineEvent::Notice {
        run_id,
        procedure_id,
        notice,
    } = event
    else {
        return None;
    };
    let (kind, notification) = describe(procedure_id, *run_id, notice)?;
    let kind = kind.filter(|k| events.contains(k))?;
    let step = match notice {
        EngineNotice::Run(Notice::Waiting { step, .. }) => step.clone(),
        EngineNotice::Remind { step } | EngineNotice::PluginNotTrusted { step, .. } => {
            Some(step.clone())
        }
        _ => None,
    };
    Some(WebhookNote {
        kind,
        procedure: procedure_id.clone(),
        run: *run_id,
        step,
        notification,
    })
}

fn invalid(path: &Path, id: Option<&str>, error: &str) -> Notification {
    let name = id.map_or_else(|| path.display().to_string(), str::to_string);
    Notification {
        title: format!("{name} is invalid"),
        body: format!("{error}\nIts schedule is paused until the file is fixed."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(n: EngineNotice) -> EngineEvent {
        EngineEvent::Notice {
            run_id: "01M9RDSB45GBNZWE1DDA8X0KR7".parse().unwrap(),
            procedure_id: "hello".into(),
            notice: n,
        }
    }

    fn waiting(reason: WaitReason) -> EngineEvent {
        notice(EngineNotice::Run(Notice::Waiting {
            step: Some("confirm".into()),
            reason,
            what: None,
        }))
    }

    fn finished(status: RunStatus) -> EngineEvent {
        notice(EngineNotice::Run(Notice::Finished { status }))
    }

    fn shown(d: Option<Decision>) -> Notification {
        match d {
            Some(Decision::Show(n)) => n,
            other => panic!("not shown: {other:?}"),
        }
    }

    #[test]
    fn defaults_tell_about_waiting_and_failed_runs() {
        let mut ns = Notifications::new(None);
        let n = shown(ns.decide(&waiting(WaitReason::NeedsInput)));
        assert_eq!(n.title, "hello needs you");
        assert_eq!(n.body, "Step `confirm` waits for you (run 01M9RDSB45GB).");
        assert_eq!(
            shown(ns.decide(&finished(RunStatus::Failed))).title,
            "hello failed"
        );
        assert_eq!(ns.decide(&finished(RunStatus::Succeeded)), None);
        assert_eq!(ns.decide(&finished(RunStatus::Skipped)), None);
    }

    #[test]
    fn an_untrusted_plugin_says_how_to_go_on() {
        let mut ns = Notifications::new(None);
        let n = shown(ns.decide(&notice(EngineNotice::PluginNotTrusted {
            step: "fetch".into(),
            plugin: "weather".into(),
        })));
        assert_eq!(n.title, "hello needs approval");
        assert!(
            n.body.contains("thymbra plugin trust weather"),
            "{}",
            n.body
        );
        assert!(
            n.body.contains("thymbra approve 01M9RDSB45GB fetch"),
            "{}",
            n.body
        );
    }

    #[test]
    fn skipped_occurrences_are_told_once_per_run() {
        let mut ns = Notifications::new(None);
        let skipped = notice(EngineNotice::OverlapSkipped {
            scheduled_for: "2026-12-14T09:01:00Z".parse().unwrap(),
        });
        assert!(shown(ns.decide(&skipped)).title.contains("skipped"));
        assert_eq!(ns.decide(&skipped), None);
    }

    #[test]
    fn invalid_procedures() {
        let mut ns = Notifications::new(None);
        let e = EngineEvent::Invalid {
            path: PathBuf::from("procedures/hello.md"),
            id: Some("hello".into()),
            error: "procedures/hello.md:4: error: tz: missing".into(),
        };
        let n = shown(ns.decide(&e));
        assert_eq!(n.title, "hello is invalid");
        assert!(n.body.starts_with("procedures/hello.md:4"), "{}", n.body);
    }

    #[test]
    fn a_notify_step_message_is_always_shown() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.toml");
        // `notify_on` is about run changes; a message was asked for.
        std::fs::write(&file, "notify_on = []\n").unwrap();
        let mut ns = Notifications::new(Some(file));
        let n = shown(ns.decide(&notice(EngineNotice::Message {
            step: "tell".into(),
            title: "Backup".into(),
            message: "Done".into(),
        })));
        assert_eq!(
            n,
            Notification {
                title: "Backup".into(),
                body: "Done".into()
            }
        );
    }

    #[test]
    fn the_webhook_hears_the_kinds_it_asks_for() {
        let events = [NotifyEvent::Waiting];
        let note = for_webhook(&waiting(WaitReason::NeedsInput), &events).unwrap();
        assert_eq!(note.kind, NotifyEvent::Waiting);
        assert_eq!(note.procedure, "hello");
        assert_eq!(note.step.as_deref(), Some("confirm"));
        assert_eq!(note.notification.title, "hello needs you");
        assert_eq!(for_webhook(&finished(RunStatus::Failed), &events), None);
        let note = for_webhook(&finished(RunStatus::Failed), &[NotifyEvent::Failed]).unwrap();
        assert_eq!((note.kind, note.step), (NotifyEvent::Failed, None));
        // Messages are posted by their step; other notices have no kind.
        let message = notice(EngineNotice::Message {
            step: "tell".into(),
            title: "T".into(),
            message: "M".into(),
        });
        assert_eq!(for_webhook(&message, &events), None);
        let overlap = notice(EngineNotice::OverlapSkipped {
            scheduled_for: "2026-12-15T09:00:00Z".parse().unwrap(),
        });
        assert_eq!(for_webhook(&overlap, &events), None);
    }

    #[test]
    fn settings_choose() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.toml");
        let mut ns = Notifications::new(Some(file.clone()));
        std::fs::write(&file, "notify_on = [\"succeeded\"]\n").unwrap();
        assert_eq!(ns.decide(&waiting(WaitReason::NeedsInput)), None);
        assert!(ns.decide(&finished(RunStatus::Succeeded)).is_some());

        std::fs::write(&file, "os_notifications = false\n").unwrap();
        assert!(matches!(
            ns.decide(&finished(RunStatus::Failed)),
            Some(Decision::Off(_))
        ));

        // A broken file: the defaults, and the problem once.
        std::fs::write(&file, "os_notifications = maybe\n").unwrap();
        assert!(matches!(
            ns.decide(&finished(RunStatus::Failed)),
            Some(Decision::Show(_))
        ));
        assert!(ns.take_problem().unwrap().contains("settings.toml"));
        ns.decide(&finished(RunStatus::Failed));
        assert_eq!(ns.take_problem(), None);
    }
}

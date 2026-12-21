//! `thymbra notifications [on | off | events <list> | test [--webhook]]`
//! (`docs/spec/interfaces.md`, *OS notifications*): the user's
//! notification settings and the workspace's webhook.
//!
//! The settings are the user's, in `settings.toml` in the user config
//! folder, so showing and changing them needs no daemon: the daemon reads
//! the file for each notification, and a change applies at once. A test
//! message comes from the daemon, which shows every notification.

use anyhow::{Context, bail};
use thymbra_core::settings::UserSettings;
use thymbra_core::workspace::{NotifyEvent, Workspace};
use thymbra_faces::protocol::{Call, NotificationSettings, TestChannel};
use thymbra_faces::read;

use crate::connect;

/// What happens whatever `notify_on` says.
const ALWAYS: &str = "skipped occurrences, invalid files, notify steps";

fn settings_file() -> anyhow::Result<std::path::PathBuf> {
    UserSettings::default_path().context("no user config folder; set THYMBRA_CONFIG_DIR")
}

/// The settings, and the webhook of `ws` when there is a workspace.
pub fn show(ws: Option<&Workspace>) -> anyhow::Result<String> {
    let file = settings_file()?;
    let settings = match ws {
        Some(ws) => read::notifications(ws, Some(&file)),
        None => {
            // No workspace: the same answer without a webhook.
            let s = UserSettings::load(&file);
            NotificationSettings {
                os_notifications: s.as_ref().map_or(true, |s| s.os_notifications),
                notify_on: s
                    .as_ref()
                    .map_or_else(
                        |_| UserSettings::default().notify_on,
                        |s| s.notify_on.clone(),
                    )
                    .iter()
                    .map(|e| e.as_str().to_string())
                    .collect(),
                problem: s.err(),
                webhook: None,
            }
        }
    };
    Ok(render(&settings, ws.is_some()))
}

/// Text for [`show`]. `with_webhook`: there is a workspace, so say whether
/// it has one.
fn render(s: &NotificationSettings, with_webhook: bool) -> String {
    let list = |events: &[String]| {
        if events.is_empty() {
            "none".to_string()
        } else {
            events.join(", ")
        }
    };
    let mut out = String::new();
    if let Some(p) = &s.problem {
        out.push_str(&format!("Problem: {p}; the defaults apply\n"));
    }
    let on = if s.os_notifications { "on" } else { "off" };
    out.push_str(&format!("OS notifications: {on}\n"));
    out.push_str(&format!("On: {}\n", list(&s.notify_on)));
    out.push_str(&format!("Always: {ALWAYS}\n"));
    if with_webhook {
        let hook = match &s.webhook {
            None => "none".to_string(),
            Some(h) => {
                let mut parts = vec![match &h.url_secret {
                    Some(name) => format!("URL from the secret `{name}`"),
                    None => "URL in thymbra.toml".to_string(),
                }];
                if let Some(name) = &h.secret {
                    parts.push(format!("Bearer token from the secret `{name}`"));
                }
                parts.push(format!("events {}", list(&h.events)));
                parts.join("; ")
            }
        };
        out.push_str(&format!("Webhook (this workspace): {hook}\n"));
    }
    out
}

/// `on` and `off`.
pub fn turn(on: bool) -> anyhow::Result<()> {
    UserSettings::set_notifications(&settings_file()?, Some(on), None)
        .map_err(anyhow::Error::msg)?;
    println!("OS notifications are {}", if on { "on" } else { "off" });
    Ok(())
}

/// `events waiting,failed`: which run changes give a notification; `none`
/// for none of them.
pub fn events(list: &str) -> anyhow::Result<()> {
    let events = parse_events(list)?;
    let s = UserSettings::set_notifications(&settings_file()?, None, Some(&events))
        .map_err(anyhow::Error::msg)?;
    let names: Vec<&str> = s.notify_on.iter().map(|e| e.as_str()).collect();
    if names.is_empty() {
        println!("No run changes give a notification now; these still do: {ALWAYS}");
    } else {
        println!("Notifications for: {}", names.join(", "));
    }
    Ok(())
}

fn parse_events(list: &str) -> anyhow::Result<Vec<NotifyEvent>> {
    if list.trim() == "none" {
        return Ok(Vec::new());
    }
    let mut events = Vec::new();
    for name in list.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        match NotifyEvent::parse(name) {
            Some(e) => events.push(e),
            None => {
                bail!("unknown event `{name}`; use waiting, failed, succeeded, cancelled, or none")
            }
        }
    }
    if events.is_empty() {
        bail!("name the events, e.g. `waiting,failed`, or `none`");
    }
    Ok(events)
}

/// `test [--webhook]`: the daemon sends it, so it starts the daemon if
/// needed.
pub async fn test(ws: &Workspace, webhook: bool) -> anyhow::Result<()> {
    let channel = if webhook {
        TestChannel::Webhook
    } else {
        TestChannel::Os
    };
    let mut c = connect::ensure(ws).await?;
    let () = c.call(Call::TestNotification { channel }).await?;
    println!(
        "{}",
        if webhook {
            "Sent a test message to the webhook"
        } else {
            "Showed a test notification"
        }
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use thymbra_faces::protocol::WebhookInfo;

    #[test]
    fn events_are_named() {
        assert_eq!(
            parse_events("failed, waiting").unwrap(),
            [NotifyEvent::Failed, NotifyEvent::Waiting]
        );
        assert!(parse_events("none").unwrap().is_empty());
        assert!(parse_events("sometimes").is_err());
        assert!(parse_events(",").is_err());
    }

    #[test]
    fn the_text() {
        let mut s = NotificationSettings {
            os_notifications: true,
            notify_on: vec!["waiting".into(), "failed".into()],
            problem: None,
            webhook: Some(WebhookInfo {
                url_secret: Some("slack_url".into()),
                secret: None,
                events: vec!["waiting".into(), "failed".into()],
            }),
        };
        assert_eq!(
            render(&s, true),
            "OS notifications: on\nOn: waiting, failed\n\
             Always: skipped occurrences, invalid files, notify steps\n\
             Webhook (this workspace): URL from the secret `slack_url`; events waiting, failed\n"
        );
        s.os_notifications = false;
        s.notify_on.clear();
        s.webhook = None;
        assert_eq!(
            render(&s, true),
            "OS notifications: off\nOn: none\n\
             Always: skipped occurrences, invalid files, notify steps\n\
             Webhook (this workspace): none\n"
        );
        assert!(!render(&s, false).contains("Webhook"));
    }
}

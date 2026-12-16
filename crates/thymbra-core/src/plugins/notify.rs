//! `plugin:notify`: a message for the user (ADR-014), as an OS notification
//! (the daemon shows it like its own) and on the workspace's webhook
//! ([`super::webhook`]).
//!
//! `with`: `message` (required), `title` (default: the procedure's title)
//! and `to`, a list of `os` and `webhook` (default: the OS, and the webhook
//! when `thymbra.toml` has one). A notification is shown on screen, sent
//! away and written to the daemon's log, so it never holds secrets: the
//! validator refuses `${{ secrets.… }}` here.

use indexmap::IndexMap;
use serde_json::Value;

use super::shell::PrepareError;
use super::{WithProblem, fill};
use crate::interp::Reference;
use crate::procedure::Step;

/// The keys of `with`.
const KEYS: [&str; 3] = ["message", "title", "to"];

/// What to send, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub title: String,
    pub message: String,
    /// Show an OS notification.
    pub os: bool,
    /// Post to the workspace's webhook.
    pub webhook: bool,
}

/// What is wrong with a notify step's `with`.
pub fn check_with(with: &IndexMap<String, Value>) -> Vec<WithProblem> {
    let mut out = Vec::new();
    let mut add = |key: Option<&str>, message: String| out.push(WithProblem::new(key, message));
    for k in with.keys().filter(|k| !KEYS.contains(&k.as_str())) {
        add(
            Some(k),
            format!(
                "`{k}` is not an argument of plugin:notify; it takes `message`, `title` and `to`"
            ),
        );
    }
    match with.get("message") {
        None => add(None, "a plugin:notify step needs `with.message`".into()),
        Some(Value::String(m)) if m.trim().is_empty() => {
            add(Some("message"), "`message` is empty".into());
        }
        Some(Value::String(_)) => {}
        Some(_) => add(Some("message"), "`message` must be text".into()),
    }
    if with.get("title").is_some_and(|t| !t.is_string()) {
        add(Some("title"), "`title` must be text".into());
    }
    if let Some(to) = with.get("to")
        && let Err(e) = channels(to)
    {
        add(Some("to"), e);
    }
    out
}

/// `to` as (os, webhook). One name or a list of them.
fn channels(to: &Value) -> Result<(bool, bool), String> {
    let names: Vec<&Value> = match to {
        Value::Array(a) => a.iter().collect(),
        one => vec![one],
    };
    if names.is_empty() {
        return Err("`to` needs at least one of `os` and `webhook`".into());
    }
    let (mut os, mut webhook) = (false, false);
    for n in names {
        match n.as_str() {
            Some("os") => os = true,
            Some("webhook") => webhook = true,
            _ => return Err(format!("`to` takes `os` and `webhook`, not {n}")),
        }
    }
    Ok((os, webhook))
}

/// The message of `step`. `title` is the procedure's, used without
/// `with.title`; `has_webhook` says whether `thymbra.toml` has a webhook.
pub fn prepare(
    step: &Step,
    title: &str,
    lookup: &dyn Fn(&Reference) -> Option<String>,
    has_webhook: bool,
) -> Result<Message, PrepareError> {
    let invalid = PrepareError::Invalid;
    let text = |key: &str| match step.with.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => fill(s, lookup).map(Some),
        Some(_) => Err(invalid(format!("`{key}` must be text"))),
    };
    let message = text("message")?
        .ok_or_else(|| invalid("a plugin:notify step needs `with.message`".into()))?;
    let title = text("title")?.unwrap_or_else(|| title.to_string());
    let (os, webhook) = match step.with.get("to") {
        Some(to) => channels(to).map_err(invalid)?,
        None => (true, has_webhook),
    };
    if webhook && !has_webhook {
        return Err(invalid(
            "`to` names `webhook`, but thymbra.toml has no `[notify.webhook]`".into(),
        ));
    }
    Ok(Message {
        title,
        message,
        os,
        webhook,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procedure::Executor;
    use serde_json::json;

    fn with(v: Value) -> IndexMap<String, Value> {
        serde_json::from_value(v).unwrap()
    }

    fn step(w: Value) -> Step {
        Step {
            id: "done".into(),
            title: "Done".into(),
            line: 1,
            description: String::new(),
            executor: Executor::Plugin("notify".into()),
            approval: Default::default(),
            when: None,
            on_failure: Default::default(),
            timeout: None,
            idempotent: None,
            retry: None,
            capabilities: None,
            secrets: vec![],
            env: IndexMap::new(),
            choice: None,
            remind_after: None,
            run: None,
            shell: false,
            tool: None,
            with: with(w),
        }
    }

    fn lookup(r: &Reference) -> Option<String> {
        match r {
            Reference::Input(n) if n == "who" => Some("Laz".into()),
            _ => None,
        }
    }

    #[test]
    fn checks() {
        assert_eq!(
            check_with(&with(json!({"message": "hi", "to": ["os"]}))),
            []
        );
        assert_eq!(
            check_with(&with(json!({"message": "hi", "to": "webhook"}))),
            []
        );
        let m: Vec<String> = check_with(&with(json!({"title": 1, "to": [], "level": "x"})))
            .into_iter()
            .map(|p| p.message)
            .collect();
        assert_eq!(
            m,
            [
                "`level` is not an argument of plugin:notify; it takes `message`, `title` and `to`",
                "a plugin:notify step needs `with.message`",
                "`title` must be text",
                "`to` needs at least one of `os` and `webhook`",
            ]
        );
        let p = check_with(&with(json!({"message": "hi", "to": ["os", "mail"]})));
        assert_eq!(p[0].message, "`to` takes `os` and `webhook`, not \"mail\"");
    }

    #[test]
    fn defaults_and_channels() {
        let s = step(json!({"message": "Hello ${{ inputs.who }}"}));
        let m = prepare(&s, "Backup", &lookup, false).unwrap();
        assert_eq!(
            m,
            Message {
                title: "Backup".into(),
                message: "Hello Laz".into(),
                os: true,
                webhook: false,
            }
        );
        assert!(prepare(&s, "Backup", &lookup, true).unwrap().webhook);

        let s = step(json!({"message": "x", "title": "T", "to": ["webhook"]}));
        let m = prepare(&s, "Backup", &lookup, true).unwrap();
        assert_eq!((m.title.as_str(), m.os, m.webhook), ("T", false, true));
        let e = prepare(&s, "Backup", &lookup, false).unwrap_err();
        assert_eq!(
            e.to_string(),
            "`to` names `webhook`, but thymbra.toml has no `[notify.webhook]`"
        );
    }
}

//! The workspace's webhook channel (`[notify.webhook]` in `thymbra.toml`,
//! ADR-014): one JSON `POST` per message. `plugin:notify` steps use it, and
//! the daemon sends it the run changes listed in its `events`.
//!
//! The body is a JSON object whose `text` (title and message on two lines)
//! chat services such as Slack, Mattermost and Google Chat show as it is:
//!
//! ```json
//! {"text": "Backup\nDone", "title": "Backup", "message": "Done",
//!  "event": "message", "procedure": "backup", "run": "01…", "step": "done"}
//! ```

use std::time::Duration;

use reqwest::Url;
use reqwest::header::CONTENT_TYPE;
use serde_json::{Value, json};
use ulid::Ulid;

use super::http::{USER_AGENT, describe, status_line};
use crate::secrets::SecretStore;
use crate::workspace::Webhook;

/// How long the daemon waits for the webhook to answer a run change.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// Where to post, with the webhook's secrets read.
#[derive(Clone)]
pub struct Target {
    url: Url,
    /// The value of `url_secret`, when the URL came from there: then the URL
    /// is a secret itself.
    url_secret: Option<String>,
    /// Sent as `Authorization: Bearer …`.
    bearer: Option<String>,
}

/// Never prints the URL or the token.
impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target").finish_non_exhaustive()
    }
}

impl Target {
    /// Reads `hook`'s secrets: the URL with `url_secret`, the token with
    /// `secret`. The message of an error names the secret, never its value.
    pub fn resolve(hook: &Webhook, secrets: &SecretStore) -> Result<Target, String> {
        let read = |name: &str| {
            secrets
                .get(name)
                .map_err(|e| format!("the webhook's secret cannot be read: {e}"))
        };
        let (text, url_secret) = match (&hook.url, &hook.url_secret) {
            (Some(url), _) => (url.clone(), None),
            (None, Some(name)) => {
                let value = read(name)?;
                (value.clone(), Some(value))
            }
            (None, None) => return Err("[notify.webhook] has no `url` or `url_secret`".into()),
        };
        let url = match Url::parse(text.trim()) {
            Ok(u) if matches!(u.scheme(), "http" | "https") => u,
            _ if url_secret.is_some() => {
                return Err("the webhook's `url_secret` does not hold an http(s) URL".into());
            }
            _ => return Err(format!("the webhook's `url` is not an http(s) URL: {text}")),
        };
        let bearer = hook.secret.as_deref().map(read).transpose()?;
        Ok(Target {
            url,
            url_secret,
            bearer,
        })
    }

    /// The secret values this target holds, to mask wherever they could show
    /// up (an error message names the URL).
    pub fn secrets(&self) -> Vec<String> {
        let mut out: Vec<String> = self.bearer.iter().cloned().collect();
        if let Some(value) = &self.url_secret {
            // As stored, and as the URL is written out (it may add a `/`).
            out.push(value.clone());
            out.push(self.url.to_string());
        }
        out
    }
}

/// One message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message<'a> {
    /// `message` for a `plugin:notify` step, `test` for a test message
    /// (`thymbra notifications test --webhook`), else the run change:
    /// `waiting`, `failed`, `succeeded`, `cancelled`.
    pub event: &'a str,
    pub title: &'a str,
    pub message: &'a str,
    /// The procedure and run it is about; `None` for a test message.
    pub procedure: Option<&'a str>,
    pub run: Option<Ulid>,
    pub step: Option<&'a str>,
}

impl Message<'_> {
    /// The JSON body.
    pub fn body(&self) -> Value {
        let mut v = json!({
            "text": format!("{}\n{}", self.title, self.message),
            "title": self.title,
            "message": self.message,
            "event": self.event,
        });
        if let Some(procedure) = self.procedure {
            v["procedure"] = procedure.into();
        }
        if let Some(run) = self.run {
            v["run"] = run.to_string().into();
        }
        if let Some(step) = self.step {
            v["step"] = step.into();
        }
        v
    }
}

/// Posts `message` to `target`. A 2xx answer is success; anything else, or
/// no answer within `timeout`, is an error. Its text may name the URL: mask
/// it with [`Target::secrets`].
pub async fn post(target: &Target, message: &Message<'_>, timeout: Duration) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(timeout)
        .build()
        .map_err(|e| describe(&e))?;
    let mut req = client
        .post(target.url.clone())
        .header(CONTENT_TYPE, "application/json")
        .body(message.body().to_string());
    if let Some(token) = &target.bearer {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.map_err(|e| describe(&e))?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!(
            "the webhook answered {}",
            status_line(resp.status())
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::Mode;

    fn hook(url: Option<&str>, url_secret: Option<&str>, secret: Option<&str>) -> Webhook {
        Webhook {
            url: url.map(Into::into),
            url_secret: url_secret.map(Into::into),
            secret: secret.map(Into::into),
            events: vec![],
        }
    }

    #[test]
    fn secrets_are_read_and_listed_for_masking() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::at(dir.path().join("secrets.toml"), Mode::File);
        let now = jiff::Timestamp::UNIX_EPOCH;
        store
            .set("hook", "https://hooks.example.com/T0/B0/xyz", now)
            .unwrap();
        store.set("tok", "s3cret", now).unwrap();

        let t = Target::resolve(&hook(None, Some("hook"), Some("tok")), &store).unwrap();
        let s = t.secrets();
        assert!(s.contains(&"s3cret".to_string()), "{s:?}");
        assert!(
            s.contains(&"https://hooks.example.com/T0/B0/xyz".to_string()),
            "{s:?}"
        );
        assert_eq!(format!("{t:?}"), "Target { .. }");

        let t = Target::resolve(&hook(Some("https://example.com/h"), None, None), &store).unwrap();
        assert!(t.secrets().is_empty());

        let e = Target::resolve(&hook(None, Some("gone"), None), &store).unwrap_err();
        assert!(e.contains("secret `gone` is not set"), "{e}");
        store.set("bad", "not a url", now).unwrap();
        let e = Target::resolve(&hook(None, Some("bad"), None), &store).unwrap_err();
        assert!(!e.contains("not a url"), "the value is not shown: {e}");
    }

    #[test]
    fn the_body() {
        let m = Message {
            event: "message",
            title: "Backup",
            message: "Done",
            procedure: Some("backup"),
            run: Some("01M9RDSB45GBNZWE1DDA8X0KR7".parse().unwrap()),
            step: Some("done"),
        };
        assert_eq!(
            m.body(),
            json!({
                "text": "Backup\nDone",
                "title": "Backup",
                "message": "Done",
                "event": "message",
                "procedure": "backup",
                "run": "01M9RDSB45GBNZWE1DDA8X0KR7",
                "step": "done",
            })
        );
        // A test message is about no run.
        let t = Message {
            event: "test",
            title: "Thymbra",
            message: "A test",
            procedure: None,
            run: None,
            step: None,
        };
        assert_eq!(
            t.body(),
            json!({"text": "Thymbra\nA test", "title": "Thymbra", "message": "A test", "event": "test"})
        );
    }
}

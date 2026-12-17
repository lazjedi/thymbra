//! `plugin:http`: one HTTP request per attempt (ADR-005, ADR-015,
//! `docs/spec/procedure-format.md`, *HTTP steps*).
//!
//! Three parts:
//!
//! - [`check_with`] is the validator's part: the shape of `with`, and what is
//!   known before the run. A URL written without `${{ … }}` must name a host
//!   in the capabilities' `hosts` (ADR-004).
//! - [`prepare`] fills in `${{ … }}`, secrets included (the core uses them
//!   itself, ADR-015), and checks the real values the same way.
//! - [`execute`] sends the request, follows redirects only to allowed hosts,
//!   writes request and response to the step's output file (masked) and
//!   turns the response into outputs. A status other than 2xx fails the step.

use std::time::Duration;

use indexmap::IndexMap;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, SET_COOKIE};
use reqwest::{Method, StatusCode, Url};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;

use super::output::Output;
use super::shell::{PrepareError, STDOUT_OUTPUT_LIMIT};
use super::{WithProblem, fill, fill_value, is_literal};
use crate::interp::Reference;
use crate::mask::Masker;
use crate::procedure::Step;
use crate::run::Outcome;
use crate::runlog::{FailReason, Values};

/// The methods a step may use.
pub const METHODS: [&str; 7] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];
/// The keys of `with`.
const KEYS: [&str; 4] = ["method", "url", "headers", "body"];
/// At most this much of a response body is read; it all goes to the output
/// file. Only a body of at most [`STDOUT_OUTPUT_LIMIT`] becomes an output.
pub const BODY_LIMIT: usize = 1024 * 1024;
/// Redirects followed at most.
const MAX_REDIRECTS: usize = 10;
pub(crate) const USER_AGENT: &str = concat!("thymbra/", env!("CARGO_PKG_VERSION"));

/// A request, ready to send.
#[derive(Clone, PartialEq)]
pub struct HttpRequest {
    pub method: Method,
    pub url: Url,
    /// In the order written; a JSON `body` adds `content-type`.
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Option<String>,
    /// The hosts the request and its redirects may reach.
    pub hosts: Vec<String>,
}

/// Leaves out the URL's path and query and the header values: they may hold
/// secrets.
impl std::fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(n, _)| n.as_str()).collect();
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("host", &self.url.host_str())
            .field("headers", &names)
            .finish_non_exhaustive()
    }
}

/// What is wrong with an http step's `with`, as far as it can be known
/// before the run. `hosts` are the step's capabilities' hosts.
pub fn check_with(with: &IndexMap<String, Value>, hosts: &[String]) -> Vec<WithProblem> {
    problems(with, Some(hosts))
}

/// [`check_with`] without the hosts: the arguments' shape, for an agent's
/// call, whose host is checked against its plan (ADR-018).
pub fn check_shape(with: &IndexMap<String, Value>) -> Vec<WithProblem> {
    problems(with, None)
}

fn problems(with: &IndexMap<String, Value>, hosts: Option<&[String]>) -> Vec<WithProblem> {
    let mut out = Vec::new();
    let mut add = |key: Option<&str>, message: String| out.push(WithProblem::new(key, message));
    for k in with.keys().filter(|k| !KEYS.contains(&k.as_str())) {
        add(
            Some(k),
            format!(
                "`{k}` is not an argument of plugin:http; it takes `method`, `url`, `headers` and `body`"
            ),
        );
    }
    if hosts.is_some_and(|h| h.is_empty()) {
        add(
            None,
            "plugin:http reaches only the hosts in the capabilities' `hosts`, and there are none"
                .into(),
        );
    }
    match with.get("url") {
        None => add(None, "a plugin:http step needs `with.url`".into()),
        Some(Value::String(u)) => {
            // With no hosts at all, that is the one problem to name.
            let checked = match hosts {
                _ if !is_literal(u) => Ok(()),
                Some([]) => Ok(()),
                Some(h) => parse_url(u, h).map(|_| ()),
                None => parse_url_shape(u).map(|_| ()),
            };
            if let Err(e) = checked {
                add(Some("url"), e);
            }
        }
        Some(_) => add(Some("url"), "`url` must be text".into()),
    }
    match with.get("method") {
        None => {}
        Some(Value::String(m)) => {
            if is_literal(m)
                && let Err(e) = parse_method(m)
            {
                add(Some("method"), e);
            }
        }
        Some(_) => add(Some("method"), "`method` must be text".into()),
    }
    match with.get("headers") {
        None => {}
        Some(Value::Object(headers)) => {
            for (name, v) in headers {
                let checked = match header_text(name, v) {
                    Ok(text) if is_literal(&text) => make_header(name, &text).map(|_| ()),
                    Ok(_) => header_name(name).map(|_| ()),
                    Err(e) => Err(e),
                };
                if let Err(e) = checked {
                    add(Some("headers"), e);
                }
            }
        }
        Some(_) => add(Some("headers"), HEADERS_SHAPE.into()),
    }
    out
}

const HEADERS_SHAPE: &str = "`headers` must be a map of header names to values";

/// The request for `step`. `hosts` are the step's capabilities' hosts;
/// `lookup` gives each reference's value, secrets included.
pub fn prepare(
    step: &Step,
    hosts: &[String],
    lookup: &dyn Fn(&Reference) -> Option<String>,
) -> Result<HttpRequest, PrepareError> {
    let invalid = PrepareError::Invalid;
    let text = |key: &str| match step.with.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => fill(s, lookup).map(Some),
        Some(_) => Err(invalid(format!("`{key}` must be text"))),
    };
    let url = text("url")?.ok_or_else(|| invalid("a plugin:http step needs `with.url`".into()))?;
    let url = parse_url(&url, hosts).map_err(invalid)?;
    let method = match text("method")? {
        Some(m) => parse_method(&m).map_err(invalid)?,
        None => Method::GET,
    };
    let mut headers = Vec::new();
    match step.with.get("headers") {
        None => {}
        Some(Value::Object(h)) => {
            for (name, v) in h {
                let value = fill(&header_text(name, v).map_err(invalid)?, lookup)?;
                headers.push(make_header(name, &value).map_err(invalid)?);
            }
        }
        Some(_) => return Err(invalid(HEADERS_SHAPE.into())),
    }
    let body = match step.with.get("body") {
        None => None,
        Some(Value::String(s)) => Some(fill(s, lookup)?),
        // A map, a list, a number or a bool is sent as JSON.
        Some(v) => {
            if !headers.iter().any(|(n, _)| n == CONTENT_TYPE) {
                headers.push((CONTENT_TYPE, HeaderValue::from_static("application/json")));
            }
            Some(fill_value(v, lookup)?.to_string())
        }
    };
    Ok(HttpRequest {
        method,
        url,
        headers,
        body,
        hosts: hosts.to_vec(),
    })
}

fn parse_method(m: &str) -> Result<Method, String> {
    let upper = m.trim().to_ascii_uppercase();
    if !METHODS.contains(&upper.as_str()) {
        return Err(format!(
            "`{m}` is not a method plugin:http sends: use {}",
            METHODS.join(", ")
        ));
    }
    Method::from_bytes(upper.as_bytes()).map_err(|e| e.to_string())
}

/// `u` as an http(s) URL with a host, whatever the host.
pub fn parse_url_shape(u: &str) -> Result<Url, String> {
    let url = Url::parse(u.trim()).map_err(|e| format!("`{u}` is not a URL: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("`{u}`: use an http:// or https:// URL"));
    }
    if url.host_str().is_none() {
        return Err(format!("`{u}` has no host"));
    }
    Ok(url)
}

fn parse_url(u: &str, hosts: &[String]) -> Result<Url, String> {
    let url = parse_url_shape(u)?;
    let host = url.host_str().unwrap_or_default();
    if !host_allowed(&url, hosts) {
        return Err(format!(
            "host `{host}` is not in the capabilities' `hosts`; add it there to allow it"
        ));
    }
    Ok(url)
}

/// `url`'s host is one of `hosts` ([`same_host`]).
pub fn host_allowed(url: &Url, hosts: &[String]) -> bool {
    url.host_str()
        .is_some_and(|h| hosts.iter().any(|x| same_host(x, h)))
}

/// Two host names are the same: in any case, without a port. IPv6
/// addresses may be written with or without brackets.
pub fn same_host(a: &str, b: &str) -> bool {
    let norm = |h: &str| {
        h.trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches('.')
            .to_ascii_lowercase()
    };
    norm(a) == norm(b)
}

/// A header's value as written: text, a number or a bool.
fn header_text(name: &str, v: &Value) -> Result<String, String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        _ => Err(format!(
            "header `{name}` must be text, a number or true/false"
        )),
    }
}

fn header_name(name: &str) -> Result<HeaderName, String> {
    HeaderName::from_bytes(name.as_bytes()).map_err(|_| format!("`{name}` is not a header name"))
}

fn make_header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue), String> {
    let value = HeaderValue::from_str(value).map_err(|_| {
        format!("the value of header `{name}` holds a line break or another control character")
    })?;
    Ok((header_name(name)?, value))
}

/// A response, read.
struct Response {
    status: StatusCode,
    headers: HeaderMap,
    /// At most [`BODY_LIMIT`] bytes.
    body: Vec<u8>,
    /// The whole body was read.
    complete: bool,
}

/// Sends `req`. The output file gets the request and the response, masked.
/// Sending on `cancel`, or dropping its sender, drops the request.
///
/// - a 2xx status: `succeeded`, with outputs `status`, `headers`, and `body`
///   and (for a JSON response) `json` if the body is at most
///   [`STDOUT_OUTPUT_LIMIT`] bytes of UTF-8;
/// - another status, or no response (a connection error, a redirect that is
///   not allowed): `failed`, `tool_error`;
/// - `timeout` passed: `failed`, `timeout`; cancelled: `failed`, `cancelled`.
pub async fn execute(
    req: &HttpRequest,
    output: &Output,
    timeout: Duration,
    masker: &Masker,
    cancel: oneshot::Receiver<()>,
) -> Outcome {
    let failed = |reason, message: String| Outcome::Failed {
        reason,
        message: masker.mask_str(&message),
    };
    let file_name = output.file_name();
    let mut file = match output.create().await {
        Ok(f) => f,
        Err(e) => {
            return failed(
                FailReason::ToolError,
                format!("cannot create {}: {e}", output.path().display()),
            );
        }
    };
    let _ = file
        .write_all(masker.mask_str(&request_text(req)).as_bytes())
        .await;

    let send = async {
        let mut builder = client(&req.hosts)?.request(req.method.clone(), req.url.clone());
        for (name, value) in &req.headers {
            builder = builder.header(name, value);
        }
        if let Some(body) = &req.body {
            builder = builder.body(body.clone());
        }
        let mut resp = builder.send().await?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let mut body = Vec::new();
        let mut complete = true;
        while let Some(chunk) = resp.chunk().await? {
            let room = BODY_LIMIT - body.len();
            if chunk.len() > room {
                body.extend_from_slice(&chunk[..room]);
                complete = false;
                break;
            }
            body.extend_from_slice(&chunk);
        }
        Ok::<_, reqwest::Error>(Response {
            status,
            headers,
            body,
            complete,
        })
    };
    let mut cancel = cancel;
    let ended = tokio::select! {
        r = send => r,
        _ = tokio::time::sleep(timeout) => {
            let _ = file.flush().await;
            return failed(
                FailReason::Timeout,
                format!("no response within {}s", timeout.as_secs()),
            );
        }
        _ = &mut cancel => {
            let _ = file.flush().await;
            return failed(FailReason::Cancelled, "the run was cancelled".into());
        }
    };
    let resp = match ended {
        Ok(r) => r,
        Err(e) => {
            let _ = file.flush().await;
            return failed(FailReason::ToolError, describe(&e));
        }
    };
    let _ = file
        .write_all(masker.mask_str(&response_text(&resp)).as_bytes())
        .await;
    let _ = file.flush().await;

    if !resp.status.is_success() {
        let mut message = status_line(resp.status);
        let start = snippet(&resp.body);
        if !start.is_empty() {
            message = format!("{message}: {start}");
        }
        return failed(FailReason::ToolError, message);
    }
    Outcome::Succeeded {
        outputs: outputs(&resp),
        output_file: file_name,
    }
}

/// A client that follows at most [`MAX_REDIRECTS`] redirects, each to a host
/// in `hosts`, and none from https to http.
fn client(hosts: &[String]) -> reqwest::Result<reqwest::Client> {
    let hosts = hosts.to_vec();
    let policy = reqwest::redirect::Policy::custom(move |a| {
        if a.previous().len() > MAX_REDIRECTS {
            return a.error(format!("stopped after {MAX_REDIRECTS} redirects"));
        }
        let from_https = a.previous().last().is_some_and(|u| u.scheme() == "https");
        if from_https && a.url().scheme() != "https" {
            return a.error("a redirect from https to http was not followed".to_string());
        }
        if !host_allowed(a.url(), &hosts) {
            let host = a.url().host_str().unwrap_or_default().to_string();
            return a.error(format!(
                "a redirect to host `{host}`, which is not in the capabilities' `hosts`, was not followed"
            ));
        }
        a.follow()
    });
    reqwest::Client::builder()
        .redirect(policy)
        .user_agent(USER_AGENT)
        .build()
}

/// An error with its causes, e.g. "error sending request for url (…):
/// client error (Connect): tcp connect error: Connection refused".
pub(crate) fn describe(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        let more = s.to_string();
        if !text.contains(&more) {
            text = format!("{text}: {more}");
        }
        source = s.source();
    }
    text
}

/// "HTTP 404 Not Found".
pub(crate) fn status_line(status: StatusCode) -> String {
    format!(
        "HTTP {} {}",
        status.as_u16(),
        status.canonical_reason().unwrap_or_default()
    )
    .trim_end()
    .to_string()
}

/// The start of a body for a message: one line, at most 200 characters.
fn snippet(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(200) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line,
    }
}

fn request_text(req: &HttpRequest) -> String {
    let mut out = format!("> {} {}\n", req.method, req.url);
    for (name, value) in &req.headers {
        out.push_str(&format!(
            "> {name}: {}\n",
            String::from_utf8_lossy(value.as_bytes())
        ));
    }
    if let Some(body) = &req.body {
        out.push_str(">\n");
        for line in body.lines() {
            out.push_str(&format!("> {line}\n"));
        }
    }
    out
}

fn response_text(r: &Response) -> String {
    let mut out = format!("< {}\n", status_line(r.status));
    for (name, value) in &r.headers {
        let value = if name == SET_COOKIE {
            "(left out)".into()
        } else {
            String::from_utf8_lossy(value.as_bytes())
        };
        out.push_str(&format!("< {name}: {value}\n"));
    }
    out.push_str("<\n");
    match std::str::from_utf8(&r.body) {
        Ok(text) => {
            out.push_str(text);
            if !text.is_empty() && !text.ends_with('\n') {
                out.push('\n');
            }
        }
        Err(_) => out.push_str(&format!(
            "({} bytes that are not UTF-8 text)\n",
            r.body.len()
        )),
    }
    if !r.complete {
        out.push_str(&format!(
            "[the body is longer than {} MiB; the rest was not read]\n",
            BODY_LIMIT / (1024 * 1024)
        ));
    }
    out
}

/// `status`, `headers` (names in lower case, repeated ones joined with
/// `, `, `set-cookie` left out), and for a short UTF-8 body `body` and, if
/// the response says it is JSON, `json`.
fn outputs(r: &Response) -> Values {
    let mut headers = serde_json::Map::new();
    for (name, value) in &r.headers {
        if name == SET_COOKIE {
            continue;
        }
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        match headers.get_mut(name.as_str()) {
            Some(Value::String(v)) => {
                v.push_str(", ");
                v.push_str(&value);
            }
            _ => {
                headers.insert(name.as_str().into(), value.into());
            }
        }
    }
    let mut outputs = Values::new();
    outputs.insert("status".into(), r.status.as_u16().into());
    outputs.insert("headers".into(), Value::Object(headers));
    if r.complete
        && r.body.len() <= STDOUT_OUTPUT_LIMIT
        && let Ok(text) = std::str::from_utf8(&r.body)
    {
        outputs.insert("body".into(), text.into());
        if is_json(&r.headers)
            && let Ok(v) = serde_json::from_str::<Value>(text)
        {
            outputs.insert("json".into(), v);
        }
    }
    outputs
}

/// `content-type` is `application/json` or `…+json`.
fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|m| m.trim().to_ascii_lowercase())
        .is_some_and(|m| m == "application/json" || m.ends_with("+json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn with(v: Value) -> IndexMap<String, Value> {
        serde_json::from_value(v).unwrap()
    }

    fn messages(problems: Vec<WithProblem>) -> Vec<String> {
        problems.into_iter().map(|p| p.message).collect()
    }

    fn hosts() -> Vec<String> {
        vec!["api.example.com".into()]
    }

    #[test]
    fn a_good_with_has_no_problems() {
        let w = with(json!({
            "method": "post",
            "url": "https://API.example.com/x?y=1",
            "headers": {"authorization": "Bearer ${{ secrets.tok }}", "x-count": 5},
            "body": {"a": 1},
        }));
        assert_eq!(check_with(&w, &hosts()), []);
        // A URL with a reference is checked when the run fills it in.
        let w = with(json!({"url": "${{ inputs.url }}", "method": "${{ inputs.m }}"}));
        assert_eq!(check_with(&w, &hosts()), []);
    }

    #[test]
    fn problems_are_found_before_the_run() {
        let w = with(json!({
            "url": "https://other.example.com/",
            "method": "FETCH",
            "headers": {"bad name": "x", "x-list": [1], "x-nl": "a\nb"},
            "query": "x",
        }));
        let m = messages(check_with(&w, &hosts()));
        assert_eq!(m.len(), 6, "{m:?}");
        assert!(m[0].contains("`query` is not an argument"));
        assert!(m[1].contains("host `other.example.com` is not in the capabilities' `hosts`"));
        assert!(m[2].contains("`FETCH` is not a method"));
        assert!(m[3].contains("`bad name` is not a header name"));
        assert!(m[4].contains("header `x-list` must be text"));
        assert!(m[5].contains("header `x-nl` holds a line break"));

        let m = messages(check_with(&with(json!({})), &[]));
        assert_eq!(
            m,
            [
                "plugin:http reaches only the hosts in the capabilities' `hosts`, and there are none",
                "a plugin:http step needs `with.url`",
            ]
        );
        let m = messages(check_with(
            &with(json!({"url": "ftp://api.example.com/"})),
            &hosts(),
        ));
        assert_eq!(
            m,
            ["`ftp://api.example.com/`: use an http:// or https:// URL"]
        );
        let m = messages(check_with(&with(json!({"url": 5})), &hosts()));
        assert_eq!(m, ["`url` must be text"]);
    }

    #[test]
    fn hosts_match_by_name_in_any_case() {
        let ok = |u: &str, h: &[&str]| {
            let hosts: Vec<String> = h.iter().map(|s| s.to_string()).collect();
            host_allowed(&Url::parse(u).unwrap(), &hosts)
        };
        assert!(ok("https://Api.Example.com:8443/x", &["api.example.com"]));
        assert!(ok("http://127.0.0.1:9/", &["127.0.0.1"]));
        assert!(ok("http://[::1]:9/", &["::1"]));
        assert!(ok("http://[::1]:9/", &["[::1]"]));
        assert!(!ok("https://example.com/", &["api.example.com"]));
        assert!(!ok(
            "https://api.example.com.evil.net/",
            &["api.example.com"]
        ));
    }

    #[test]
    fn the_snippet_is_one_short_line() {
        assert_eq!(
            snippet(b"  {\"error\":\n  \"no\"}\n"),
            "{\"error\": \"no\"}"
        );
        let long = "x".repeat(300);
        assert_eq!(snippet(long.as_bytes()).chars().count(), 201);
    }

    #[test]
    fn debug_leaves_out_what_may_be_secret() {
        let req = HttpRequest {
            method: Method::GET,
            url: Url::parse("https://api.example.com/x?token=s3cret").unwrap(),
            headers: vec![(
                HeaderName::from_static("authorization"),
                HeaderValue::from_static("Bearer s3cret"),
            )],
            body: Some("s3cret".into()),
            hosts: hosts(),
        };
        let text = format!("{req:?}");
        assert!(!text.contains("s3cret"), "{text}");
        assert!(text.contains("authorization"), "{text}");
    }
}

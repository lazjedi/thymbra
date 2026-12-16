//! A small HTTP/1.1 server on 127.0.0.1 for tests: it answers each request
//! by its path and records what it got. One request per connection.
//!
//! - `/echo`: 200, JSON with the request's method, `authorization` header
//!   and body; also sets a cookie.
//! - `/text`: 200, `hello` as text.
//! - `/missing`: 404 with a short text.
//! - `/redirect`: 302 to `/echo` on the same host.
//! - `/redirect-out`: 302 to `/echo` on `localhost`, another host name.
//! - `/slow`: answers after 60 seconds.
//! - `/big`: 200 with 2 MiB of text.
//! - `/hook`: 204 (a webhook); `/hook-fail`: 500.

#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub path: String,
    /// Names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

pub struct Server {
    pub addr: SocketAddr,
    requests: Arc<Mutex<Vec<Request>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    /// Starts the server on the current tokio runtime.
    pub async fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((conn, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(serve(conn, addr, seen.clone()));
            }
        });
        Server {
            addr,
            requests,
            task,
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.addr.port())
    }

    /// What arrived so far, oldest first.
    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    /// Waits until `n` requests arrived.
    pub async fn wait_for(&self, n: usize) -> Vec<Request> {
        for _ in 0..500 {
            let r = self.requests();
            if r.len() >= n {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{n} requests did not arrive: {:?}", self.requests());
    }
}

async fn serve(mut conn: TcpStream, addr: SocketAddr, seen: Arc<Mutex<Vec<Request>>>) {
    let Some(req) = read_request(&mut conn).await else {
        return;
    };
    seen.lock().unwrap().push(req.clone());
    let json = "content-type: application/json\r\n";
    let (status, headers, body) = match req.path.as_str() {
        "/echo" => {
            let body = serde_json::json!({
                "method": req.method,
                "authorization": req.header("authorization"),
                "body": req.body,
            })
            .to_string();
            (
                "200 OK",
                format!("{json}set-cookie: session=abc123\r\n"),
                body,
            )
        }
        "/text" => ("200 OK", String::new(), "hello".to_string()),
        "/missing" => ("404 Not Found", String::new(), "no such thing".into()),
        "/redirect" => (
            "302 Found",
            format!("location: http://127.0.0.1:{}/echo\r\n", addr.port()),
            String::new(),
        ),
        "/redirect-out" => (
            "302 Found",
            format!("location: http://localhost:{}/echo\r\n", addr.port()),
            String::new(),
        ),
        "/slow" => {
            tokio::time::sleep(Duration::from_secs(60)).await;
            ("200 OK", String::new(), String::new())
        }
        "/big" => ("200 OK", String::new(), "x".repeat(2 * 1024 * 1024)),
        "/hook" => ("204 No Content", String::new(), String::new()),
        "/hook-fail" => ("500 Internal Server Error", String::new(), "down".into()),
        _ => ("404 Not Found", String::new(), String::new()),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n",
        body.len()
    );
    let _ = conn.write_all(head.as_bytes()).await;
    let _ = conn.write_all(body.as_bytes()).await;
    let _ = conn.shutdown().await;
}

async fn read_request(conn: &mut TcpStream) -> Option<Request> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        let n = conn.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let len: usize = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        let n = conn.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Some(Request {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

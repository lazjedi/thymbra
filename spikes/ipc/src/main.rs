//! IPC spike for ADR-017. Throwaway code.
//!
//! Question: does `interprocess` give us one API for Unix sockets and Windows named
//! pipes, with the properties ADR-017 needs?
//!
//!   ipc_spike            run all checks (spawns itself as the "daemon")
//!   ipc_spike serve DIR  act as the daemon for workspace DIR
//!
//! The daemon takes the workspace lock (`.thymbra/lock`, std `File::try_lock`), then
//! listens and answers newline-delimited JSON-RPC 2.0: `hello` (version handshake) and
//! `echo`.

#![allow(deprecated)] // `split()` halves; see README

use interprocess::local_socket::{
    tokio::{prelude::*, Stream},
    ListenerOptions, Name,
};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Instant,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const PROTOCOL: u32 = 1;

// ---------- naming (the part that differs per OS) ----------

#[cfg(unix)]
fn sock_name(ws: &Path) -> io::Result<Name<'static>> {
    use interprocess::local_socket::{GenericFilePath, ToFsName};
    ws.join(".thymbra/daemon.sock").to_fs_name::<GenericFilePath>().map(|n| n.into_owned())
}

#[cfg(windows)]
fn sock_name(ws: &Path) -> io::Result<Name<'static>> {
    use interprocess::local_socket::{GenericNamespaced, ToNsName};
    // Pipe name from a hash of the workspace path: \\.\pipe\thymbra-<hash>
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    ws.canonicalize()?.hash(&mut h);
    format!("thymbra-{:016x}", h.finish()).to_ns_name::<GenericNamespaced>().map(|n| n.into_owned())
}

fn listener_options(name: Name<'static>) -> ListenerOptions<'static> {
    let o = ListenerOptions::new().name(name);
    // Linux: fchmod before bind, so the socket is never world-accessible.
    // macOS rejects this ("fchmod on sockets is not supported"); there the 0700
    // `.thymbra/` folder is the protection, plus a chmod after bind (see serve()).
    #[cfg(target_os = "linux")]
    let o = {
        use interprocess::os::unix::local_socket::ListenerOptionsExt;
        o.mode(0o600)
    };
    #[cfg(windows)]
    let o = {
        use interprocess::os::windows::{
            local_socket::ListenerOptionsExt, security_descriptor::SecurityDescriptor,
        };
        use widestring::u16cstr;
        // Protected DACL: full access for the owner (creator) only.
        let sd = SecurityDescriptor::deserialize(u16cstr!("D:P(A;;GA;;;OW)")).expect("sddl");
        o.security_descriptor(sd)
    };
    o
}

// ---------- daemon ----------

async fn serve(ws: PathBuf) -> io::Result<()> {
    fs::create_dir_all(ws.join(".thymbra"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(ws.join(".thymbra"), fs::Permissions::from_mode(0o700))?;
    }
    let lock = File::create(ws.join(".thymbra/lock"))?;
    if lock.try_lock().is_err() {
        eprintln!("serve: lock held, another core runs");
        std::process::exit(3);
    }
    // We hold the lock, so any socket file left behind is stale: remove it (ADR-017).
    #[cfg(unix)]
    let _ = fs::remove_file(ws.join(".thymbra/daemon.sock"));

    let listener = listener_options(sock_name(&ws)?).create_tokio()?;
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(ws.join(".thymbra/daemon.sock"), fs::Permissions::from_mode(0o600))?;
    }
    println!("READY");
    loop {
        let conn = listener.accept().await?;
        tokio::spawn(async move {
            #[cfg(unix)]
            {
                // Defence in depth: only our own user may talk to the daemon.
                let me = unsafe { libc::geteuid() };
                match conn.peer_creds().ok().and_then(|c| c.euid()) {
                    Some(uid) if uid == me => {}
                    _ => return,
                }
            }
            let (r, mut w) = conn.split();
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let req: Value = match serde_json::from_str(&line) {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let result = match req["method"].as_str() {
                    Some("hello") if req["params"]["protocol"] == PROTOCOL => json!({"protocol": PROTOCOL}),
                    Some("hello") => json!({"error": "version_mismatch", "daemon": PROTOCOL}),
                    Some("echo") => req["params"].clone(),
                    _ => json!({"error": "unknown_method"}),
                };
                let resp = json!({"jsonrpc": "2.0", "id": req["id"], "result": result});
                let mut s = resp.to_string();
                s.push('\n');
                if w.write_all(s.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
    }
}

// ---------- client helpers ----------

struct Client {
    r: tokio::io::Lines<BufReader<interprocess::local_socket::tokio::RecvHalf>>,
    w: interprocess::local_socket::tokio::SendHalf,
    id: u64,
}

impl Client {
    async fn connect(ws: &Path) -> io::Result<Self> {
        let s = Stream::connect(sock_name(ws)?).await?;
        let (r, w) = s.split();
        Ok(Self { r: BufReader::new(r).lines(), w, id: 0 })
    }
    async fn call(&mut self, method: &str, params: Value) -> io::Result<Value> {
        self.id += 1;
        let mut s = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params}).to_string();
        s.push('\n');
        self.w.write_all(s.as_bytes()).await?;
        let line = self.r.next_line().await?.ok_or(io::ErrorKind::UnexpectedEof)?;
        Ok(serde_json::from_str::<Value>(&line).unwrap()["result"].clone())
    }
}

fn spawn_daemon(ws: &Path) -> Child {
    let mut c = Command::new(std::env::current_exe().unwrap())
        .arg("serve")
        .arg(ws)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Wait for READY.
    use std::io::{BufRead, BufReader};
    let mut line = String::new();
    BufReader::new(c.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "READY", "daemon did not start");
    c
}

fn check(name: &str, ok: bool, detail: impl std::fmt::Display) {
    println!("{} {name:<42} {detail}", if ok { "PASS" } else { "FAIL" });
}

// ---------- checks ----------

async fn run_checks() {
    let base = std::env::temp_dir().join(format!("thymbra-ipc-{}", std::process::id()));
    let ws = base.join("ws");
    fs::create_dir_all(&ws).unwrap();
    println!("os={} workspace={}", std::env::consts::OS, ws.display());

    // 1. Start, handshake, permissions.
    let mut d = spawn_daemon(&ws);
    let t = Instant::now();
    let mut c = Client::connect(&ws).await.unwrap();
    let connect_us = t.elapsed().as_micros();
    let hello = c.call("hello", json!({"protocol": PROTOCOL})).await.unwrap();
    check("handshake", hello["protocol"] == PROTOCOL, format!("connect {connect_us} µs"));
    let bad = c.call("hello", json!({"protocol": 99})).await.unwrap();
    check("version mismatch reported", bad["error"] == "version_mismatch", &bad);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(ws.join(".thymbra/daemon.sock")).unwrap().permissions().mode() & 0o777;
        check("socket mode 0600", mode == 0o600, format!("{mode:o}"));
        let dmode = fs::metadata(ws.join(".thymbra")).unwrap().permissions().mode() & 0o777;
        check(".thymbra/ mode 0700", dmode == 0o700, format!("{dmode:o}"));
        // The handshake above only succeeds if the daemon read our euid.
        check("peer euid check works", hello["protocol"] == PROTOCOL, "");
    }

    // 2. Latency.
    let n = 2000;
    let t = Instant::now();
    for i in 0..n {
        c.call("echo", json!({"i": i})).await.unwrap();
    }
    let per = t.elapsed().as_micros() as f64 / n as f64;
    check("request round trip", per < 1000.0, format!("{per:.0} µs avg over {n}"));

    // 3. Large message (e.g. a long step log in one response).
    let big = "x".repeat(4 * 1024 * 1024);
    let r = c.call("echo", json!({"s": big})).await.unwrap();
    check("4 MiB message", r["s"].as_str().map(|s| s.len()) == Some(big.len()), "");

    // 4. Concurrency: 50 clients x 50 requests.
    let t = Instant::now();
    let mut tasks = vec![];
    for k in 0..50 {
        let ws = ws.clone();
        tasks.push(tokio::spawn(async move {
            let mut c = Client::connect(&ws).await?;
            for i in 0..50 {
                let r = c.call("echo", json!({"k": k, "i": i})).await?;
                assert_eq!(r["i"], i);
            }
            io::Result::Ok(())
        }));
    }
    let mut ok = true;
    for t in tasks {
        ok &= t.await.unwrap().is_ok();
    }
    check("50 concurrent clients", ok, format!("{} ms", t.elapsed().as_millis()));

    // 5. Second daemon on the same workspace is refused by the lock.
    let second = Command::new(std::env::current_exe().unwrap()).arg("serve").arg(&ws).output().unwrap();
    check("second daemon refused", second.status.code() == Some(3), format!("exit {:?}", second.status.code()));

    // 6. Hard kill: stale socket, then recovery.
    d.kill().unwrap();
    d.wait().unwrap();
    drop(c);
    let after_kill = Client::connect(&ws).await;
    #[cfg(unix)]
    let file_left = ws.join(".thymbra/daemon.sock").exists();
    #[cfg(windows)]
    let file_left = false;
    check("connect after kill fails", after_kill.is_err(),
          format!("{:?}, socket file left: {file_left}", after_kill.err().map(|e| e.kind())));
    let lock_free = File::open(ws.join(".thymbra/lock")).unwrap().try_lock().is_ok();
    check("lock released by OS after kill", lock_free, "");
    let mut d = spawn_daemon(&ws);
    let mut c = Client::connect(&ws).await.unwrap();
    let ok = c.call("hello", json!({"protocol": PROTOCOL})).await.is_ok();
    check("restart over stale socket", ok, "");
    d.kill().unwrap();
    d.wait().unwrap();

    // 7. Long workspace path.
    let deep = base.join("d".repeat(60)).join("e".repeat(60));
    fs::create_dir_all(&deep).unwrap();
    #[cfg(unix)]
    {
        let len = deep.join(".thymbra/daemon.sock").as_os_str().len();
        fs::create_dir_all(deep.join(".thymbra")).unwrap();
        let r = listener_options(sock_name(&deep).unwrap()).create_sync();
        check("long path is an error, not a crash", r.is_err(),
              format!("path {len} bytes -> {:?}", r.err().map(|e| e.to_string())));
    }
    #[cfg(windows)]
    {
        let mut d = spawn_daemon(&deep);
        let ok = Client::connect(&deep).await.is_ok();
        check("long path (pipe name is a hash)", ok, "");
        d.kill().unwrap();
    }

    let _ = fs::remove_dir_all(&base);
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("serve") {
        serve(PathBuf::from(&args[2])).await.unwrap();
    } else {
        run_checks().await;
    }
}

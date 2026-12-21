//! Reaching the workspace's daemon, and starting it in the background
//! (ADR-017).

use std::fs::OpenOptions;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use thymbra_core::workspace::Workspace;
use thymbra_faces::client::{Client, ConnectError};
use thymbra_faces::protocol::{Call, VERSION};

use crate::EXIT_LOCK_HELD;

/// How long a started daemon has to answer, and a stopped one to let go of
/// the lock.
const START_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a daemon this command started may go on opening the workspace
/// after [`START_TIMEOUT`], while it runs and holds the lock: a first start
/// builds the run index from every run log (`docs/spec/run-log.md`).
const OPEN_LIMIT: Duration = Duration::from_secs(300);
const POLL: Duration = Duration::from_millis(50);

/// The daemon's output when started in the background.
const DAEMON_LOG: &str = "daemon.log";

/// A connection to the running daemon of any version, or `None` if none runs.
pub async fn any(ws: &Workspace) -> anyhow::Result<Option<Client>> {
    match Client::connect(ws).await {
        Ok(c) => Ok(Some(c)),
        Err(ConnectError::NotRunning) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// A connection to the running daemon, or `None` if none runs. A daemon of
/// another version is an error: it must be restarted, never used quietly.
pub async fn existing(ws: &Workspace) -> anyhow::Result<Option<Client>> {
    any(ws).await?.map(compatible).transpose()
}

fn compatible(c: Client) -> anyhow::Result<Client> {
    if !c.compatible() {
        bail!(
            "the daemon runs Thymbra {} and this is {VERSION}; restart it with `thymbra daemon stop` and try again",
            c.daemon.version
        );
    }
    Ok(c)
}

/// A connection to the daemon, started in the background if none runs.
pub async fn ensure(ws: &Workspace) -> anyhow::Result<Client> {
    match existing(ws).await? {
        Some(c) => Ok(c),
        None => start(ws).await,
    }
}

/// Starts the daemon in the background and waits until it answers. When two
/// commands do this at once, the lock lets one daemon win; the other exits
/// with [`EXIT_LOCK_HELD`] and both commands connect to the winner.
pub async fn start(ws: &Workspace) -> anyhow::Result<Client> {
    let begun = Instant::now();
    let deadline = begun + START_TIMEOUT;
    let mut child: Option<Child> = None;
    let mut noted = false;
    loop {
        if let Some(c) = any(ws).await? {
            return compatible(c);
        }
        if let Some(status) = child.as_mut().map(Child::try_wait).transpose()?.flatten() {
            if status.code() != Some(EXIT_LOCK_HELD.into()) {
                bail!(
                    "the daemon stopped right away ({status}); its output:\n{}",
                    log_tail(ws)
                );
            }
            // Another daemon took the lock: wait for it to answer.
            child = None;
        }
        if child.is_none() && !ws.is_locked() {
            child = Some(spawn(ws)?);
        }
        if Instant::now() > deadline {
            // The daemon this command started still runs (it would have
            // exited above) and holds the lock: it is opening the workspace.
            let opening =
                child.is_some() && ws.is_locked() && begun.elapsed() < START_TIMEOUT + OPEN_LIMIT;
            if !opening {
                bail!(
                    "the daemon did not answer within {} s; see {}",
                    begun.elapsed().as_secs(),
                    ws.state_dir().join(DAEMON_LOG).display()
                );
            }
            if !noted {
                eprintln!(
                    "The daemon is still starting; a first start reads every run log, which takes a while with many runs"
                );
                noted = true;
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Asks the daemon to stop and waits until it has let go of the lock.
/// `false` if it was not running. Works with a daemon of any version.
pub async fn stop(ws: &Workspace) -> anyhow::Result<bool> {
    let Some(mut c) = any(ws).await? else {
        return Ok(false);
    };
    let () = c.call(Call::Shutdown).await?;
    let deadline = Instant::now() + STOP_TIMEOUT;
    while ws.is_locked() {
        if Instant::now() > deadline {
            bail!(
                "the daemon did not stop within {} s",
                STOP_TIMEOUT.as_secs()
            );
        }
        tokio::time::sleep(POLL).await;
    }
    Ok(true)
}

/// Runs `thymbra daemon run` for `ws` in the background, its output going to
/// `.thymbra/daemon.log`, detached from this terminal.
fn spawn(ws: &Workspace) -> anyhow::Result<Child> {
    let dir = ws.create_state_dir().context("cannot create .thymbra/")?;
    let log_path = dir.join(DAEMON_LOG);
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("cannot open {}", log_path.display()))?;
    let exe = std::env::current_exe().context("cannot find the thymbra program")?;
    let mut cmd = Command::new(exe);
    cmd.arg("--workspace")
        .arg(ws.root())
        .args(["daemon", "run"])
        .current_dir(ws.root())
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    detached(&mut cmd).context("cannot start the daemon")
}

/// Unix: its own process group, so the terminal's Ctrl-C and hang-up do not
/// reach it.
#[cfg(unix)]
fn detached(cmd: &mut Command) -> std::io::Result<Child> {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0).spawn()
}

/// Windows: no console window, its own process group (no Ctrl-C), and out
/// of the terminal's job if the job allows it, so closing the terminal does
/// not end it. It does not get this command's standard handles.
#[cfg(windows)]
fn detached(cmd: &mut Command) -> std::io::Result<Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    keep_standard_handles();
    let flags = CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
    match cmd
        .creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
    {
        Ok(child) => Ok(child),
        // The job does not allow breaking away.
        Err(_) => cmd.creation_flags(flags).spawn(),
    }
}

/// Windows gives a new process every handle marked inheritable, not only the
/// ones set as its stdin, stdout and stderr; stable Rust cannot start a
/// process without that yet (`CommandExt::inherit_handles` is unstable).
/// This command's own standard handles may be pipes to whoever started it:
/// an agent client talking to `thymbra mcp`, or `out=$(thymbra run x)`. A
/// daemon holding them would keep those pipes open until it stops, and the
/// reader would wait that long. So they stop being inheritable first. This
/// process starts no other program that needs them.
///
/// The only `unsafe` in Thymbra: the crate denies it, and allows it here.
#[cfg(windows)]
#[allow(unsafe_code)]
fn keep_standard_handles() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    let handles = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for handle in handles {
        // SAFETY: `handle` is one of this process's standard handles, which
        // stay open while it runs (or null when there is none: the call then
        // fails and changes nothing). Clearing its inherit flag neither
        // closes nor moves it, and only `CreateProcess` reads that flag.
        unsafe {
            SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
        }
    }
}

/// The last lines of the daemon's output, to explain why it stopped.
fn log_tail(ws: &Workspace) -> String {
    let text = std::fs::read_to_string(ws.state_dir().join(DAEMON_LOG)).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(10)..].join("\n")
}

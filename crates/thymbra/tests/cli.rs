//! The `thymbra` program end to end, with a real daemon in the background:
//! the walking skeleton (`docs/testing/walking-skeleton.md`) and the daemon
//! checks of ADR-017.
//!
//! Output goes to files, which is simpler to read back;
//! `a_daemon_started_from_a_pipe_does_not_hold_it` checks pipes.
//!
//! OS notifications are off (`settings.toml`), so tests show nothing on the
//! screen; the daemon still writes each one to `.thymbra/daemon.log`. The
//! home folder is a temporary one, so `daemon install --dry-run` points there.
//! Secrets go to a file in the temporary config folder, never to the OS
//! keychain (`THYMBRA_SECRET_STORE=file`).

use std::cell::Cell;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use thymbra_core::run::RunStatus;
use thymbra_core::runlog::store;
use thymbra_core::views;

const THYMBRA: &str = env!("CARGO_BIN_EXE_thymbra");
const LAUNCHER: &str = env!("CARGO_BIN_EXE_thymbra-daemon");

/// A command's result.
#[derive(Debug)]
struct Out {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Out {
    fn ok(self) -> Out {
        assert_eq!(self.code, Some(0), "{self:#?}");
        self
    }
}

/// A command still running.
struct Pending {
    child: Child,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl Pending {
    fn wait(mut self) -> Out {
        let status = self.child.wait().unwrap();
        Out {
            code: status.code(),
            stdout: std::fs::read_to_string(&self.stdout).unwrap(),
            stderr: std::fs::read_to_string(&self.stderr).unwrap(),
        }
    }
}

/// A workspace made with `thymbra init`, with its own user config folder.
struct Ws {
    dir: tempfile::TempDir,
    root: PathBuf,
    n: Cell<u32>,
}

impl Ws {
    fn new() -> Ws {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["out", "config", "home"] {
            std::fs::create_dir(dir.path().join(sub)).unwrap();
        }
        std::fs::write(
            dir.path().join("config/settings.toml"),
            "os_notifications = false\n",
        )
        .unwrap();
        let ws = Ws {
            root: dir.path().join("ws"),
            dir,
            n: Cell::new(0),
        };
        let out = ws.run_in(ws.dir.path(), &["init", "ws"]).ok();
        assert!(
            out.stdout.contains("Created a Thymbra workspace"),
            "{out:?}"
        );
        ws
    }

    fn spawn_in(&self, cwd: &Path, args: &[&str]) -> Pending {
        self.spawn_program(THYMBRA, cwd, args)
    }

    fn spawn_program(&self, program: &str, cwd: &Path, args: &[&str]) -> Pending {
        self.spawn_with(program, cwd, args, Stdio::null())
    }

    /// Runs a command with `input` on its stdin (from a file, like the output).
    fn thymbra_with_input(&self, args: &[&str], input: &str) -> Out {
        let file = self
            .dir
            .path()
            .join(format!("out/{}.stdin", self.n.get() + 1));
        std::fs::write(&file, input).unwrap();
        let stdin = Stdio::from(File::open(&file).unwrap());
        self.spawn_with(THYMBRA, &self.root, args, stdin).wait()
    }

    /// A command with the test's environment.
    fn command(&self, program: &str, cwd: &Path, args: &[&str]) -> Command {
        let home = self.dir.path().join("home");
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .env("THYMBRA_CONFIG_DIR", self.dir.path().join("config"))
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env_remove("THYMBRA_WORKSPACE")
            // Never the real OS keychain.
            .env("THYMBRA_SECRET_STORE", "file");
        cmd
    }

    fn spawn_with(&self, program: &str, cwd: &Path, args: &[&str], stdin: Stdio) -> Pending {
        let n = self.n.get() + 1;
        self.n.set(n);
        let stdout = self.dir.path().join(format!("out/{n}.stdout"));
        let stderr = self.dir.path().join(format!("out/{n}.stderr"));
        let child = self
            .command(program, cwd, args)
            .stdin(stdin)
            .stdout(File::create(&stdout).unwrap())
            .stderr(File::create(&stderr).unwrap())
            .spawn()
            .unwrap();
        Pending {
            child,
            stdout,
            stderr,
        }
    }

    fn run_in(&self, cwd: &Path, args: &[&str]) -> Out {
        self.spawn_in(cwd, args).wait()
    }

    fn spawn(&self, args: &[&str]) -> Pending {
        self.spawn_in(&self.root, args)
    }

    fn thymbra(&self, args: &[&str]) -> Out {
        self.run_in(&self.root, args)
    }

    fn write(&self, name: &str, src: &str) {
        std::fs::write(self.root.join("procedures").join(name), src).unwrap();
    }

    /// Waits until `show <run>` prints `text`.
    fn wait_for_show(&self, run: &str, text: &str) -> String {
        let mut last = String::new();
        let found = wait_until(Duration::from_secs(30), || {
            last = self.thymbra(&["show", run]).stdout;
            last.contains(text)
        });
        assert!(found, "`{text}` not in:\n{last}");
        last
    }

    /// Waits until the daemon's log has `text`.
    fn wait_for_log(&self, text: &str) {
        let path = self.root.join(".thymbra/daemon.log");
        let found = wait_until(Duration::from_secs(30), || {
            std::fs::read_to_string(&path).is_ok_and(|l| l.contains(text))
        });
        let log = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(found, "`{text}` not in the daemon log:\n{log}");
    }

    /// The output file of a step attempt.
    fn step_log(&self, run: &str, file: &str) -> String {
        let scan = store::scan(&self.root.join("runs"), None);
        let stored = views::find(&scan, run).unwrap();
        std::fs::read_to_string(stored.path.with_extension("d").join(file)).unwrap()
    }

    fn daemon_pid(&self) -> u32 {
        let src = std::fs::read_to_string(self.root.join(".thymbra/daemon.json")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&src).unwrap();
        v["pid"].as_u64().unwrap() as u32
    }
}

impl Drop for Ws {
    /// A failed test must not leave its daemon running.
    fn drop(&mut self) {
        if self.root.join("thymbra.toml").exists() {
            let _ = self.thymbra(&["daemon", "stop"]);
        }
    }
}

fn wait_until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

/// The run id in `Started run <id>`.
fn started(out: &Out) -> String {
    out.stdout
        .lines()
        .find_map(|l| l.strip_prefix("Started run "))
        .unwrap_or_else(|| panic!("no run id in {out:?}"))
        .trim()
        .to_string()
}

/// The walking skeleton's procedure, every few seconds instead of every
/// minute. `echo` is not a program on Windows, so there it runs in `cmd`.
fn hello(schedule: &str) -> String {
    let greet = if cfg!(windows) {
        "shell: true\nenv:\n  NAME: ${{ inputs.name }}\nrun: echo hello %NAME%"
    } else {
        "run: echo \"hello ${{ inputs.name }}\""
    };
    format!(
        "---
thymbra: 1
id: hello
schedule: {schedule}
tz: UTC
inputs:
  name: {{type: string, default: world}}
capabilities:
  plugins: [shell]
---
# Hello

## Say hello

```step
id: greet
executor: plugin:shell
{greet}
```

## Confirm

```step
id: confirm
executor: human
choice: [OK, Not OK]
```
"
    )
}

const WAIT: &str = "---\nthymbra: 1\nid: wait\n---\n# Wait\n\n## Look\n\n```step\nid: look\nexecutor: human\n```\n";

#[test]
fn walking_skeleton() {
    // 1. init made the layout.
    let w = Ws::new();
    for dir in ["procedures", "runs", "plugins"] {
        assert!(w.root.join(dir).is_dir(), "{dir}");
    }
    let ignore = std::fs::read_to_string(w.root.join(".gitignore")).unwrap();
    assert!(ignore.contains(".thymbra/"));

    // 2. new, then the steps are written in.
    w.thymbra(&["new", "hello"]).ok();
    let created = std::fs::read_to_string(w.root.join("procedures/hello.md")).unwrap();
    assert!(created.contains("id: hello"), "{created}");
    let src = hello("every 5s");
    w.write("hello.md", &src);

    // 3. validate; a broken field names file, line and field.
    let out = w.thymbra(&["validate"]).ok();
    assert!(out.stdout.contains("OK"), "{out:?}");
    w.write("hello.md", &src.replace("tz: UTC\n", ""));
    let out = w.thymbra(&["validate"]);
    assert_eq!(out.code, Some(1), "{out:?}");
    assert!(out.stdout.contains("hello.md:4: error: tz:"), "{out:?}");
    w.write("hello.md", &src);

    // The procedure asks for plugin:shell, so it needs approval (ADR-004).
    let out = w.thymbra(&["approve-procedure", "hello"]).ok();
    assert!(out.stdout.contains("plugins: shell"), "{out:?}");

    // 4. The daemon starts a run at the next occurrence.
    let out = w.thymbra(&["daemon", "start"]).ok();
    assert!(out.stdout.contains("Started the daemon"), "{out:?}");
    let mut waiting = String::new();
    let found = wait_until(Duration::from_secs(30), || {
        waiting = w.thymbra(&["runs", "--status", "waiting"]).stdout;
        waiting.contains("schedule")
    });
    assert!(found, "{waiting}");
    let run = waiting
        .lines()
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();

    // 5. greet's output is in its file; 6. confirm waits, and says so.
    assert!(w.step_log(&run, "greet.1.log").contains("hello world"));
    let shown = w.wait_for_show(&run, "waiting (needs_input)");
    assert!(shown.contains("stdout: hello world"), "{shown}");
    w.wait_for_log("notify (off): hello needs you: Step `confirm` waits for you");

    // 7. The next occurrence is skipped: the run has not ended.
    w.wait_for_show(&run, "occurrence_skipped reason=overlap");
    w.wait_for_log("notify (off): hello: a scheduled run was skipped");

    // 8. Completing the human step ends the run.
    w.thymbra(&["complete", &run[..12], "confirm", "--choice", "OK"])
        .ok();
    let shown = w.thymbra(&["show", &run]).ok().stdout;
    assert!(shown.contains("Status     succeeded"), "{shown}");
    assert!(shown.contains("choice: OK"), "{shown}");

    // 9. The log parses back to the same state.
    let scan = store::scan(&w.root.join("runs"), None);
    let (_, state) = views::run_state(views::find(&scan, &run).unwrap()).unwrap();
    assert_eq!(state.status(), RunStatus::Succeeded);

    // 10. Without a daemon, `run` starts one.
    w.thymbra(&["daemon", "stop"]).ok();
    let out = w.thymbra(&["run", "hello", "--input", "name=Laz"]).ok();
    let manual = started(&out);
    let shown = w.wait_for_show(&manual, "waiting (needs_input)");
    assert!(shown.contains("Trigger    manual"), "{shown}");
    assert!(w.step_log(&manual, "greet.1.log").contains("hello Laz"));
    w.thymbra(&["cancel", &manual]).ok();
    let out = w.thymbra(&["daemon", "stop"]).ok();
    assert!(out.stdout.contains("Stopped the daemon"), "{out:?}");
}

#[test]
fn reading_needs_no_daemon() {
    let w = Ws::new();
    w.write("wait.md", WAIT);
    let run = started(&w.thymbra(&["run", "wait"]).ok());
    w.thymbra(&["complete", &run, "look"]).ok();
    w.thymbra(&["daemon", "stop"]).ok();
    std::fs::remove_dir_all(w.root.join(".thymbra")).unwrap();

    let out = w.thymbra(&["list"]).ok();
    assert!(out.stdout.contains("wait"), "{out:?}");
    let out = w.thymbra(&["runs", "--status", "succeeded"]).ok();
    assert!(out.stdout.contains(&run), "{out:?}");
    let out = w.thymbra(&["show", &run[..8]]).ok();
    assert!(out.stdout.contains("look  human  succeeded"), "{out:?}");
    // No lock, no socket, no index: reading wrote nothing.
    assert!(!w.root.join(".thymbra").exists());
}

#[test]
fn two_commands_start_one_daemon() {
    let w = Ws::new();
    w.write("wait.md", WAIT);
    let a = w.spawn(&["run", "wait"]);
    let b = w.spawn(&["run", "wait"]);
    let (a, b) = (a.wait().ok(), b.wait().ok());
    assert_ne!(started(&a), started(&b));

    let status = w.thymbra(&["daemon", "status"]).ok().stdout;
    let pid = w.daemon_pid();
    assert!(status.contains(&format!("pid        {pid}")), "{status}");
    assert!(status.contains("open runs  2"), "{status}");
    assert!(status.contains("Does not start at login"), "{status}");
    // The desktop app's form of it.
    let json: Value =
        serde_json::from_str(&w.thymbra(&["daemon", "status", "--json"]).ok().stdout).unwrap();
    assert_eq!(json["daemon"]["pid"], pid, "{json}");
    assert_eq!(json["daemon"]["open_runs"], 2, "{json}");
    assert_eq!(json["problem"], Value::Null, "{json}");
    assert_eq!(json["starts_at_login"], Value::Null, "{json}");

    // A second core in the foreground is refused by the lock.
    let out = w.thymbra(&["daemon", "run"]);
    assert_eq!(out.code, Some(3), "{out:?}");
    assert!(out.stderr.contains("another Thymbra core"), "{out:?}");
    let out = w.thymbra(&["daemon", "start"]).ok();
    assert!(
        out.stdout.contains(&format!("already running (pid {pid})")),
        "{out:?}"
    );

    w.thymbra(&["daemon", "stop"]).ok();
    let out = w.thymbra(&["daemon", "status"]).ok();
    assert!(out.stdout.contains("not running"), "{out:?}");
    let json: Value =
        serde_json::from_str(&w.thymbra(&["daemon", "status", "--json"]).ok().stdout).unwrap();
    assert_eq!(json["daemon"], Value::Null, "{json}");
}

/// A command that starts the daemon ends when it is done, also when its
/// output goes to pipes (`out=$(thymbra run x)`, an agent client talking to
/// `thymbra mcp`): the daemon does not get the pipes, so the reader sees
/// their end at once. On Windows it would, without `keep_standard_handles`.
#[test]
fn a_daemon_started_from_a_pipe_does_not_hold_it() {
    let w = Ws::new();
    w.write("wait.md", WAIT);
    let mut child = w
        .command(THYMBRA, &w.root, &["run", "wait"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Read both pipes to their end on threads, so a pipe kept open shows as
    // a timeout and not as a test that never ends.
    let (tx, rx) = std::sync::mpsc::channel();
    for mut pipe in [
        Box::new(child.stdout.take().unwrap()) as Box<dyn Read + Send>,
        Box::new(child.stderr.take().unwrap()),
    ] {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = pipe.read_to_string(&mut text);
            let _ = tx.send(text);
        });
    }
    let started = Instant::now();
    let first = rx.recv_timeout(Duration::from_secs(30));
    let second = rx.recv_timeout(Duration::from_secs(5));
    let (Ok(a), Ok(b)) = (first, second) else {
        panic!("a pipe stayed open after {:?}", started.elapsed());
    };
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success(), "{a}\n{b}");
    assert!(
        a.contains("Started run ") || b.contains("Started run "),
        "{a}\n{b}"
    );
    // The daemon goes on.
    let status = w.thymbra(&["daemon", "status"]).ok().stdout;
    assert!(status.contains("The daemon is running"), "{status}");
    assert!(status.contains("open runs  1"), "{status}");
}

/// The skeleton's failure check: the core dies during a shell step. The
/// step is not idempotent, so it waits for a person (ADR-002); the stale
/// socket does not stop the next daemon (ADR-017).
#[test]
fn a_killed_daemon_is_replaced() {
    let w = Ws::new();
    let sleep = if cfg!(windows) {
        "shell: true\nrun: ping -n 30 127.0.0.1 >NUL"
    } else {
        "run: sleep 30"
    };
    w.write(
        "slow.md",
        &format!(
            "---\nthymbra: 1\nid: slow\ncapabilities:\n  plugins: [shell]\n---\n# Slow\n\n## Wait\n\n```step\nid: wait\nexecutor: plugin:shell\n{sleep}\n```\n"
        ),
    );
    w.thymbra(&["approve-procedure", "slow"]).ok();
    let run = started(&w.thymbra(&["run", "slow"]).ok());
    w.wait_for_show(&run, "plugin:shell  running");

    let pid = w.daemon_pid().to_string();
    let killed = if cfg!(windows) {
        Command::new("taskkill").args(["/F", "/PID", &pid]).output()
    } else {
        Command::new("kill").args(["-9", &pid]).output()
    };
    assert!(killed.unwrap().status.success());
    let stopped = wait_until(Duration::from_secs(10), || {
        w.thymbra(&["daemon", "status"])
            .stdout
            .contains("not running")
    });
    assert!(stopped);

    w.thymbra(&["daemon", "start"]).ok();
    w.wait_for_show(&run, "waiting (interrupted)");
    // Announced while the new daemon opened the workspace.
    w.wait_for_log("notify (off): slow: a step was interrupted");
    w.thymbra(&["resolve", &run, "wait", "cancel-run"]).ok();
    let shown = w.wait_for_show(&run, "Status     cancelled");
    assert!(
        shown.contains("interruption_resolved step=wait resolution=cancel_run"),
        "{shown}"
    );
}

/// `daemon install --dry-run` shows what it would register, and changes
/// nothing (ADR-017: real registration is tried by hand).
#[test]
fn install_dry_run() {
    let w = Ws::new();
    let out = w.thymbra(&["daemon", "install", "--dry-run"]).ok();
    let root = w.root.to_str().unwrap();
    let home = w.dir.path().join("home");
    assert!(out.stdout.starts_with("Would write "), "{out:?}");
    if cfg!(windows) {
        assert!(out.stdout.contains("<LogonTrigger>"), "{out:?}");
        assert!(
            out.stdout.contains("thymbra-daemon.exe</Command>"),
            "{out:?}"
        );
        assert!(
            out.stdout
                .contains("Would run: schtasks /Create /TN \\Thymbra\\daemon-"),
            "{out:?}"
        );
        assert!(!w.root.join(".thymbra/daemon-task.xml").exists());
    } else if cfg!(target_os = "macos") {
        let agents = home.join("Library/LaunchAgents");
        assert!(
            out.stdout.contains(&agents.display().to_string()),
            "{out:?}"
        );
        // The workspace path is the real one: on macOS the temp folder
        // under /var is reached through a link to /private/var.
        let real = w.root.canonicalize().unwrap();
        assert!(
            out.stdout
                .contains(&format!("<string>{}</string>", real.display())),
            "{out:?}"
        );
        assert!(out.stdout.contains("<key>RunAtLoad</key>"), "{out:?}");
        assert!(!agents.exists());
    } else {
        let units = home.join(".config/systemd/user");
        assert!(out.stdout.contains(&units.display().to_string()), "{out:?}");
        assert!(
            out.stdout
                .contains(&format!("--workspace \"{root}\" daemon run")),
            "{out:?}"
        );
        assert!(
            out.stdout
                .contains("Would run: systemctl --user enable thymbra-"),
            "{out:?}"
        );
        assert!(!units.exists());
    }
    let out = w.thymbra(&["daemon", "status"]).ok();
    assert!(out.stdout.contains("Does not start at login"), "{out:?}");
    let out = w.thymbra(&["daemon", "uninstall", "--dry-run"]).ok();
    assert!(out.stdout.contains("not registered"), "{out:?}");
}

/// What the Windows login task starts: the daemon, its output in the log.
#[test]
fn the_launcher_runs_the_daemon() {
    let w = Ws::new();
    let bad = w.spawn_program(LAUNCHER, &w.root, &["--nope"]).wait();
    assert_eq!(bad.code, Some(2), "{bad:?}");

    let root = w.root.to_str().unwrap().to_string();
    let launcher = w.spawn_program(LAUNCHER, &w.root, &["--workspace", &root]);
    let running = wait_until(Duration::from_secs(20), || {
        w.thymbra(&["daemon", "status"])
            .stdout
            .contains("The daemon is running")
    });
    assert!(running);
    w.thymbra(&["daemon", "stop"]).ok();
    let out = launcher.wait();
    assert_eq!(out.code, Some(0), "{out:?}");
    let log = std::fs::read_to_string(w.root.join(".thymbra/daemon.log")).unwrap();
    assert!(log.contains("listening at"), "{log}");
}

#[test]
fn plugins_are_added_listed_and_trusted() {
    let w = Ws::new();
    // A plugin folder outside the workspace, named unlike its id.
    let src = w.dir.path().join("downloads").join("weather-plugin");
    std::fs::create_dir_all(src.join("lib")).unwrap();
    std::fs::write(
        src.join("thymbra-plugin.toml"),
        "id = \"weather\"\nversion = \"0.1.0\"\ncommand = [\"node\", \"index.js\"]\n",
    )
    .unwrap();
    std::fs::write(src.join("index.js"), "main()").unwrap();
    std::fs::write(src.join("lib").join("a.js"), "a()").unwrap();
    let src = src.to_str().unwrap();

    // A dry run checks the folder and copies nothing; the app reads its JSON.
    let out = w.thymbra(&["plugin", "add", src, "--dry-run"]).ok();
    assert!(
        out.stdout
            .contains("Would install `weather` 0.1.0 in plugins/weather/"),
        "{out:?}"
    );
    assert!(out.stdout.contains("not sandboxed"), "{out:?}");
    let out = w
        .thymbra(&["plugin", "add", src, "--dry-run", "--json"])
        .ok();
    let v: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(v["id"], "weather");
    assert_eq!(
        v["manifest"]["command"],
        serde_json::json!(["node", "index.js"])
    );
    assert!(!w.root.join("plugins/weather").exists());
    let out = w.thymbra(&["plugin", "add", src, "--json"]);
    assert_eq!(out.code, Some(2), "--json needs --dry-run: {out:?}");

    // Not a terminal, no --trust: installed, warned, not trusted.
    let out = w.thymbra(&["plugin", "add", src]).ok();
    assert!(
        out.stdout
            .contains("Installed `weather` in plugins/weather/"),
        "{out:?}"
    );
    assert!(out.stdout.contains("not sandboxed"), "{out:?}");
    assert!(out.stdout.contains("Not trusted yet"), "{out:?}");
    assert!(w.root.join("plugins/weather/lib/a.js").is_file());
    let out = w.thymbra(&["plugin", "list"]).ok();
    assert!(
        out.stdout.contains("weather  0.1.0    not trusted"),
        "{out:?}"
    );

    let out = w.thymbra(&["plugin", "trust", "weather"]).ok();
    assert!(
        out.stdout.contains("Trusted `weather` 0.1.0 (sha256:"),
        "{out:?}"
    );
    let out = w.thymbra(&["plugin", "list"]).ok();
    assert!(out.stdout.contains("weather  0.1.0    trusted"), "{out:?}");
    // The record is in the user config folder, not in the workspace.
    assert!(w.dir.path().join("config/plugin-trust.toml").is_file());

    // Taking trust back, then giving it again.
    let out = w.thymbra(&["plugin", "untrust", "weather"]).ok();
    assert!(
        out.stdout.contains("No longer trusting `weather` 0.1.0"),
        "{out:?}"
    );
    let out = w.thymbra(&["plugin", "list"]).ok();
    assert!(
        out.stdout.contains("weather  0.1.0    not trusted"),
        "{out:?}"
    );
    let out = w.thymbra(&["plugin", "untrust", "weather"]).ok();
    assert!(out.stdout.contains("nothing changed"), "{out:?}");
    w.thymbra(&["plugin", "trust", "weather"]).ok();

    // Any changed file: trust again.
    std::fs::write(w.root.join("plugins/weather/lib/a.js"), "b()").unwrap();
    let out = w.thymbra(&["plugin", "list"]).ok();
    assert!(out.stdout.contains("changed since trusted"), "{out:?}");

    // Installing over it is refused; an unknown plugin cannot be trusted.
    let out = w.thymbra(&["plugin", "add", src]);
    assert_eq!(out.code, Some(1), "{out:?}");
    assert!(out.stderr.contains("already exists"), "{out:?}");
    let out = w.thymbra(&["plugin", "trust", "nothing"]);
    assert_eq!(out.code, Some(1), "{out:?}");
    assert!(
        out.stderr.contains("plugins/nothing/thymbra-plugin.toml"),
        "{out:?}"
    );

    // A folder that holds plugins/ is not copied into itself.
    std::fs::write(
        w.root.join("thymbra-plugin.toml"),
        "id = \"whole\"\nversion = \"1.0.0\"\ncommand = [\"x\"]\n",
    )
    .unwrap();
    let out = w.thymbra(&["plugin", "add", w.root.to_str().unwrap()]);
    assert_eq!(out.code, Some(1), "{out:?}");
    assert!(
        out.stderr.contains("holds the workspace's plugins/"),
        "{out:?}"
    );
    assert!(!w.root.join("plugins/whole").exists());

    // Removing: it says who uses it, asks (here: refuses without --yes, not
    // being a terminal), then removes the folder; the procedure becomes
    // invalid.
    std::fs::write(
        w.root.join("procedures/forecast.md"),
        "---\nthymbra: 1\nid: forecast\ncapabilities:\n  plugins: [weather]\n---\n# Forecast\n\n## Ask\n\n```step\nid: ask\nexecutor: plugin:weather\ntool: get\n```\n",
    )
    .unwrap();
    w.thymbra(&["validate"]).ok();
    let out = w.thymbra(&["plugin", "rm", "weather"]);
    assert_eq!(out.code, Some(1), "{out:?}");
    assert!(out.stdout.contains("forecast (steps: ask)"), "{out:?}");
    assert!(out.stderr.contains("add --yes"), "{out:?}");
    assert!(w.root.join("plugins/weather").is_dir());
    let out = w.thymbra(&["plugin", "rm", "weather", "--yes"]).ok();
    assert!(out.stdout.contains("Removed plugins/weather/"), "{out:?}");
    assert!(!w.root.join("plugins/weather").exists());
    let out = w.thymbra(&["validate"]);
    assert_eq!(out.code, Some(1), "{out:?}");
    assert!(out.stdout.contains("not installed"), "{out:?}");
    // Its trust records stay; built-in and unknown plugins are refused.
    assert!(
        std::fs::read_to_string(w.dir.path().join("config/plugin-trust.toml"))
            .unwrap()
            .contains("weather")
    );
    for (id, says) in [
        ("shell", "built in"),
        ("nothing", "no plugin"),
        ("..", "no plugin"),
    ] {
        let out = w.thymbra(&["plugin", "rm", id, "--yes"]);
        assert_eq!(out.code, Some(1), "{out:?}");
        assert!(out.stderr.contains(says), "{id}: {out:?}");
    }
}

/// `thymbra notifications`: the user's settings, changed in `settings.toml`
/// with the rest of the file kept; a test message goes through the daemon,
/// which follows `os_notifications`.
#[test]
fn notification_settings_are_shown_and_changed() {
    let w = Ws::new();
    // The test's settings turn them off, so that no test shows one.
    let out = w.thymbra(&["notifications"]).ok();
    assert_eq!(
        out.stdout,
        "OS notifications: off\nOn: waiting, failed\n\
         Always: skipped occurrences, invalid files, notify steps\n\
         Webhook (this workspace): none\n"
    );
    let file = w.dir.path().join("config/settings.toml");
    std::fs::write(&file, "# my settings\nlanguage = \"en\"\n").unwrap();
    w.thymbra(&["notifications", "events", "failed,cancelled"])
        .ok();
    let out = w.thymbra(&["notifications", "off"]).ok();
    assert!(out.stdout.contains("OS notifications are off"), "{out:?}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "# my settings\nlanguage = \"en\"\nnotify_on = [\"failed\", \"cancelled\"]\n\
         os_notifications = false\n"
    );
    let out = w.thymbra(&["notifications", "events", "often"]);
    assert_ne!(out.code, Some(0), "{out:?}");

    // Off: the daemon refuses the test, so nothing shows.
    let out = w.thymbra(&["notifications", "test"]);
    assert_ne!(out.code, Some(0), "{out:?}");
    assert!(out.stderr.contains("OS notifications are off"), "{out:?}");
    let out = w.thymbra(&["notifications", "test", "--webhook"]);
    assert!(out.stderr.contains("no [notify.webhook]"), "{out:?}");
}

#[test]
fn secrets_are_set_listed_used_and_removed() {
    let w = Ws::new();
    // Set from stdin: the last line break is not part of the value.
    let out = w
        .thymbra_with_input(&["secret", "set", "tok"], "s3cret-value\n")
        .ok();
    assert!(out.stdout.contains("Set `tok` in "), "{out:?}");
    assert!(out.stderr.contains("not in the OS keychain"), "{out:?}");
    let out = w
        .thymbra_with_input(&["secret", "set", "tok"], "s3cret-value\r\n")
        .ok();
    assert!(out.stdout.contains("Replaced `tok`"), "{out:?}");
    let file = std::fs::read_to_string(w.dir.path().join("config/secrets.toml")).unwrap();
    assert!(file.contains("value = \"s3cret-value\"\n"), "{file}");

    let out = w.thymbra(&["secret", "list"]).ok();
    assert!(
        out.stdout.contains("tok   file (not in the keychain)"),
        "{out:?}"
    );
    assert!(!out.stdout.contains("s3cret"), "{out:?}");

    // A run gets it and shows `***`.
    let echo = if cfg!(windows) {
        "echo %TOK%"
    } else {
        "echo \"$TOK\""
    };
    w.write(
        "deploy.md",
        &format!(
            "---\nthymbra: 1\nid: deploy\ncapabilities:\n  plugins: [shell]\n  secrets: [tok]\n---\n# Deploy\n\n## Use\n\n```step\nid: use\nexecutor: plugin:shell\nsecrets: [tok]\nenv:\n  TOK: ${{{{ secrets.tok }}}}\nshell: true\nrun: {echo}\n```\n"
        ),
    );
    w.thymbra(&["approve-procedure", "deploy"]).ok();
    let run = started(&w.thymbra(&["run", "deploy"]).ok());
    let shown = w.wait_for_show(&run, "Status     succeeded");
    assert!(shown.contains("***"), "{shown}");
    assert!(!shown.contains("s3cret"), "{shown}");
    w.thymbra(&["daemon", "stop"]).ok();

    // No value, a bad name, an unknown name.
    let out = w.thymbra_with_input(&["secret", "set", "empty"], "");
    assert_eq!(out.code, Some(1), "{out:?}");
    assert!(out.stderr.contains("no value given"), "{out:?}");
    let out = w.thymbra_with_input(&["secret", "set", "a.b"], "v");
    assert_eq!(out.code, Some(1), "{out:?}");
    assert!(out.stderr.contains("not a secret name"), "{out:?}");

    w.thymbra(&["secret", "rm", "tok"]).ok();
    let out = w.thymbra(&["secret", "rm", "tok"]);
    assert_eq!(out.code, Some(1), "{out:?}");
    assert!(out.stderr.contains("secret `tok` is not set"), "{out:?}");
    let out = w.thymbra(&["secret", "list"]).ok();
    assert!(out.stdout.contains("No secrets"), "{out:?}");
}

const THINK: &str = "---\nthymbra: 1\nid: think\n---\n# Think\n\n## Ponder\n\nThink it over.\n\n```step\nid: ponder\nexecutor: agent\n```\n";

/// An agent client's side of `thymbra mcp`: JSON-RPC lines on its pipes.
struct McpPipes {
    stdin: std::process::ChildStdin,
    lines: std::sync::mpsc::Receiver<String>,
    id: u64,
}

impl McpPipes {
    fn send(&mut self, msg: Value) {
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// Sends a request; its `result`.
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("no answer to `{method}`"));
        // Every line on standard output is an MCP message.
        let answer: Value =
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: not MCP: {line}"));
        assert_eq!(answer["id"], id, "{answer}");
        answer["result"].clone()
    }

    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        assert_eq!(result["isError"], false, "{result}");
        result["structuredContent"].clone()
    }
}

/// `thymbra mcp`, started by an agent client (ADR-018): it starts the
/// daemon, its standard output carries MCP only, and it ends when the
/// client closes its standard input. The daemon goes on.
#[test]
fn an_agent_client_runs_thymbra_mcp() {
    let w = Ws::new();
    w.write("think.md", THINK);
    let stderr = w.dir.path().join("out/mcp.stderr");
    let mut child = w
        .command(THYMBRA, &w.root, &["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(File::create(&stderr).unwrap())
        .spawn()
        .unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let (tx, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in stdout.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut mcp = McpPipes {
        stdin: child.stdin.take().unwrap(),
        lines,
        id: 0,
    };

    let hello = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": {"name": "test-agent", "version": "1.0"},
    });
    let server = mcp.request("initialize", hello);
    assert_eq!(server["serverInfo"]["name"], "thymbra", "{server}");
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let started = mcp.tool("start_run", json!({"procedure": "think"}));
    let run = started["run_id"].as_str().unwrap().to_string();
    let claim = mcp.tool("claim_step", json!({"run": run, "step": "ponder"}));
    assert!(claim["lease"].is_string(), "{claim}");

    drop(mcp);
    let end = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > end {
            let _ = child.kill();
            panic!("`thymbra mcp` did not end with its standard input");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let errors = std::fs::read_to_string(&stderr).unwrap();
    assert!(status.success(), "{errors}");
    assert_eq!(errors, "");
    w.wait_for_show(&run, "claimed by test-agent");
}

/// `thymbra approvals` lists the approvals and stored plans; `revoke` takes
/// a procedure's approval back and cancels its open runs, `--plan` forgets
/// one stored plan (ADR-004).
#[test]
fn approvals_are_listed_and_revoked() {
    let w = Ws::new();
    let gate = "---\nthymbra: 1\nid: gate\ncapabilities:\n  plugins: [shell]\n---\n# Gate\n\n## Look\n\n```step\nid: look\nexecutor: human\n```\n";
    w.write("gate.md", gate);
    let out = w.thymbra(&["approvals"]).ok();
    assert!(out.stdout.contains("no procedure approvals"), "{out:?}");
    w.thymbra(&["approve-procedure", "gate"]).ok();
    // A stored plan, as `plan_approval: once` keeps one; `look` is no agent step.
    let file = w.dir.path().join("config/approvals.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let key = text
        .lines()
        .next()
        .unwrap()
        .trim_matches(['[', ']'])
        .to_string();
    std::fs::write(
        &file,
        format!("{text}\n[{key}.plans.look]\napproved_at = \"2026-12-20T10:00:00Z\"\nplan = {{ summary = \"Look around\" }}\n"),
    )
    .unwrap();
    let out = w.thymbra(&["approvals"]).ok();
    assert!(
        out.stdout.contains("gate                 approved"),
        "{out:?}"
    );
    assert!(out.stdout.contains("gate › look"), "{out:?}");
    assert!(out.stdout.contains("(not in use)"), "{out:?}");
    assert!(out.stdout.contains("    Look around"), "{out:?}");
    let json: Value =
        serde_json::from_str(&w.thymbra(&["approvals", "--json"]).ok().stdout).unwrap();
    assert_eq!(json["procedures"][0]["state"], "approved", "{json}");
    assert_eq!(json["procedures"][0]["title"], "Gate", "{json}");
    assert_eq!(json["plans"][0]["step"], "look", "{json}");
    assert_eq!(json["plans"][0]["in_use"], false, "{json}");

    // A changed block makes the approval outdated.
    w.write("gate.md", &gate.replace("[shell]", "[shell, http]"));
    let json: Value =
        serde_json::from_str(&w.thymbra(&["approvals", "--json"]).ok().stdout).unwrap();
    assert_eq!(json["procedures"][0]["state"], "outdated", "{json}");
    w.write("gate.md", gate);

    // An open run is cancelled with the approval, but not without asking.
    let run = started(&w.thymbra(&["run", "gate"]).ok());
    w.wait_for_show(&run, "waiting (needs_input)");
    let out = w.thymbra(&["approvals", "revoke", "gate"]);
    assert_eq!(out.code, Some(1), "{out:?}");
    assert!(out.stderr.contains("add --yes"), "{out:?}");
    let out = w.thymbra(&["approvals", "revoke", "gate", "--yes"]).ok();
    assert!(
        out.stdout.contains("Revoked the approval of `gate`"),
        "{out:?}"
    );
    assert!(
        out.stdout.contains(&format!("Cancelled run {run}")),
        "{out:?}"
    );
    w.wait_for_show(&run, "Status     cancelled");
    let out = w.thymbra(&["approvals", "revoke", "gate"]);
    assert!(out.stderr.contains("`gate` has no approval"), "{out:?}");

    // The plan stays until it is forgotten.
    let out = w.thymbra(&["approvals"]).ok();
    assert!(!out.stdout.contains("Procedure approvals"), "{out:?}");
    assert!(out.stdout.contains("gate › look"), "{out:?}");
    let out = w
        .thymbra(&["approvals", "revoke", "gate", "--plan", "look"])
        .ok();
    assert!(
        out.stdout.contains("Forgot the stored plan of step `look`"),
        "{out:?}"
    );
    let out = w.thymbra(&["approvals", "revoke", "gate", "--plan", "look"]);
    assert!(out.stderr.contains("has no stored plan"), "{out:?}");
    let out = w.thymbra(&["approvals"]).ok();
    assert!(out.stdout.contains("no procedure approvals"), "{out:?}");

    // The next run waits for a new approval.
    let out = w.thymbra(&["run", "gate"]).ok();
    assert!(out.stdout.contains("approv"), "{out:?}");
}

#[test]
fn the_daemon_log_is_shown_kept_and_cleared() {
    let w = Ws::new();
    w.write("wait.md", WAIT);
    let out = w.thymbra(&["daemon", "log"]).ok();
    assert!(out.stdout.contains("no log yet"), "{out:?}");
    started(&w.thymbra(&["run", "wait"]).ok());
    w.wait_for_log("listening at");

    // Each line once: the daemon writes the file itself, and its standard
    // error, which goes to the same file, gets nothing more.
    let text = std::fs::read_to_string(w.root.join(".thymbra/daemon.log")).unwrap();
    assert_eq!(text.matches("listening at").count(), 1, "{text}");
    let out = w.thymbra(&["daemon", "log", "-n", "1"]).ok();
    assert_eq!(out.stdout.lines().count(), 1, "{out:?}");

    let json: Value =
        serde_json::from_str(&w.thymbra(&["daemon", "log", "--json"]).ok().stdout).unwrap();
    assert_eq!(json["keep_mb"], 1, "{json}");
    assert_eq!(json["more"], false, "{json}");
    assert_eq!(json["reset"], false, "{json}");
    assert!(json["size"].as_u64().unwrap() > 0, "{json}");
    assert!(
        json["path"].as_str().unwrap().ends_with("daemon.log"),
        "{json}"
    );
    let cursor = json["cursor"].as_str().unwrap().to_string();
    // Only what came after the cursor.
    let run = started(&w.thymbra(&["run", "wait"]).ok());
    let short = &run[..12];
    let mut new = Vec::new();
    for _ in 0..100 {
        let json: Value = serde_json::from_str(
            &w.thymbra(&["daemon", "log", "--json", "--after", &cursor])
                .ok()
                .stdout,
        )
        .unwrap();
        assert_eq!(json["reset"], false, "{json}");
        new = json["lines"].as_array().unwrap().clone();
        if new.iter().any(|l| l.as_str().unwrap().contains(short)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        new.iter().any(|l| l.as_str().unwrap().contains(short)),
        "{new:?}"
    );
    assert!(
        !new.iter()
            .any(|l| l.as_str().unwrap().contains("listening at")),
        "{new:?}"
    );
    let out = w.thymbra(&["daemon", "log", "--json", "--after", "nonsense"]);
    assert!(out.stderr.contains("is not a cursor"), "{out:?}");

    // The limit is the user's setting.
    let out = w.thymbra(&["daemon", "log", "--keep", "5"]).ok();
    assert!(out.stdout.contains("at most 5 MB"), "{out:?}");
    let settings = std::fs::read_to_string(w.dir.path().join("config/settings.toml")).unwrap();
    assert!(settings.ends_with("\ndaemon_log_mb = 5\n"), "{settings}");
    let out = w.thymbra(&["daemon", "log", "--keep", "0"]);
    assert!(out.stderr.contains("from 1 to 100"), "{out:?}");

    // Cleared, it starts again empty; an earlier cursor reads it again.
    let out = w.thymbra(&["daemon", "log", "--clear"]).ok();
    assert!(out.stdout.contains("Cleared"), "{out:?}");
    let json: Value = serde_json::from_str(
        &w.thymbra(&["daemon", "log", "--json", "--after", &cursor])
            .ok()
            .stdout,
    )
    .unwrap();
    assert_eq!(json["reset"], true, "{json}");
    assert_eq!(json["keep_mb"], 5, "{json}");
    w.thymbra(&["cancel", &run]).ok();
    w.wait_for_log("Cancelled");
    let text = std::fs::read_to_string(w.root.join(".thymbra/daemon.log")).unwrap();
    assert!(!text.contains("listening at"), "{text}");
}

#[test]
fn runs_shows_the_newest_and_the_index_can_be_rebuilt() {
    let w = Ws::new();
    w.write("wait.md", WAIT);
    let runs: Vec<String> = (0..3)
        .map(|_| started(&w.thymbra(&["run", "wait"]).ok()))
        .collect();

    // The two newest, the newest at the bottom, and what is left out.
    let out = w.thymbra(&["runs", "-n", "2"]).ok();
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert_eq!(lines.len(), 4, "{out:?}");
    assert!(
        lines[1].starts_with(&runs[1]) && lines[2].starts_with(&runs[2]),
        "{out:?}"
    );
    assert_eq!(lines[3], "1 older run not shown: -n 3 or --all");
    let out = w
        .thymbra(&["runs", "--all", "--status", "waiting,running"])
        .ok();
    assert_eq!(out.stdout.lines().count(), 4, "{out:?}");
    let out = w.thymbra(&["runs", "--status", "nope"]);
    assert_ne!(out.code, Some(0));
    assert!(out.stderr.contains("unknown run status `nope`"), "{out:?}");

    let out = w.thymbra(&["daemon", "reindex"]).ok();
    assert_eq!(out.stdout, "Rebuilt the run index: 3 runs\n");
    w.thymbra(&["daemon", "stop"]).ok();
    // The daemon wrote the index; it says the same without the daemon.
    assert!(w.root.join(".thymbra/index.sqlite").is_file());
    let out = w.thymbra(&["runs"]).ok();
    assert_eq!(out.stdout.lines().count(), 4, "{out:?}");
}

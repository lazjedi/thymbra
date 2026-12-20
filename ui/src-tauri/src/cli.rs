//! The `thymbra` CLI, the app's only way to write files (`init`, `new`,
//! `plugin`, `secret`) and to start the daemon (`daemon start`, which starts it in the background as
//! the CLI always does: ADR-017, `docs/spec/ui.md`).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Names the CLI to use, before any other place.
pub const CLI_ENV: &str = "THYMBRA_CLI";

const EXE: &str = if cfg!(windows) {
    "thymbra.exe"
} else {
    "thymbra"
};

/// Where the CLI is: `THYMBRA_CLI`, else next to the app (where a bundled
/// sidecar goes), else on `PATH`.
pub fn find() -> Result<PathBuf, String> {
    let explicit = std::env::var_os(CLI_ENV).map(PathBuf::from);
    let exe = std::env::current_exe().ok();
    let path = login_path().or_else(|| std::env::var_os("PATH"));
    find_in(
        explicit.as_deref(),
        exe.as_deref().and_then(Path::parent),
        path.as_deref(),
    )
}

/// [`find`] without the environment, for tests.
fn find_in(
    explicit: Option<&Path>,
    exe_dir: Option<&Path>,
    path: Option<&OsStr>,
) -> Result<PathBuf, String> {
    if let Some(cli) = explicit {
        // A wrong THYMBRA_CLI is an error, not a reason to look elsewhere.
        return if cli.is_file() {
            Ok(cli.to_path_buf())
        } else {
            Err(format!(
                "{CLI_ENV} is {}, which is not a file",
                cli.display()
            ))
        };
    }
    let dirs = exe_dir
        .map(Path::to_path_buf)
        .into_iter()
        .chain(path.into_iter().flat_map(std::env::split_paths));
    for dir in dirs {
        let cli = dir.join(EXE);
        if cli.is_file() {
            return Ok(cli);
        }
    }
    Err(format!(
        "the thymbra CLI was not found next to the app or on PATH; install it or set {CLI_ENV}"
    ))
}

/// What a finished CLI command said.
#[derive(Debug)]
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// The error to show when the command failed: its last line on stderr,
    /// which is where the CLI writes `error: …`.
    pub fn error(&self) -> String {
        let text = self.stderr.trim();
        let line = text.lines().last().unwrap_or("the command failed");
        line.strip_prefix("error: ").unwrap_or(line).to_owned()
    }
}

/// Runs the CLI and waits for it. Without a console window on Windows; with
/// the login shell's `PATH` on macOS and Linux, so that a daemon it starts
/// finds the user's programs.
pub fn run(cli: &Path, args: &[&OsStr]) -> std::io::Result<Output> {
    run_with_input(cli, args, None)
}

/// [`run`], with `input` on the CLI's stdin: how a secret's value reaches
/// `thymbra secret set`, never on the command line, where other programs
/// could see it (ADR-008).
pub fn run_with_input(cli: &Path, args: &[&OsStr], input: Option<&str>) -> std::io::Result<Output> {
    let mut cmd = Command::new(cli);
    cmd.args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(path) = login_path() {
        cmd.env("PATH", path);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    // `daemon start` does not hand its pipes to the daemon (see
    // `crates/thymbra/src/connect.rs`), so this returns when the CLI exits.
    let mut child = cmd.spawn()?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        use std::io::Write;
        // Dropping `stdin` at the end of this block closes it: the CLI
        // reads to its end.
        stdin.write_all(text.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    Ok(Output {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// `$SHELL -l -c 'printf %s "$PATH"'`, read once. An app started from the
/// desktop does not get the terminal's `PATH` (`docs/spec/ui.md`, *Daemon*).
/// `None` on Windows, where the app has the user's `PATH`, and when the shell
/// fails or takes longer than 5 s.
fn login_path() -> Option<OsString> {
    #[cfg(unix)]
    {
        static PATH: std::sync::OnceLock<Option<OsString>> = std::sync::OnceLock::new();
        PATH.get_or_init(unix::login_path).clone()
    }
    #[cfg(not(unix))]
    None
}

#[cfg(unix)]
mod unix {
    use std::ffi::OsString;
    use std::io::Read;
    use std::os::unix::ffi::OsStringExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    pub fn login_path() -> Option<OsString> {
        let shell = std::env::var_os("SHELL")?;
        // fish joins a quoted `$PATH` with `:` too.
        let mut child = Command::new(shell)
            .args(["-l", "-c", r#"printf %s "$PATH""#])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut stdout = child.stdout.take()?;
        // Read on a thread so that a shell that hangs cannot hang the app.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stdout.read_to_end(&mut bytes).map(|_| tx.send(bytes));
        });
        let bytes = rx.recv_timeout(Duration::from_secs(5));
        let _ = child.kill();
        let _ = child.wait();
        let path = OsString::from_vec(bytes.ok()?);
        (!path.is_empty()).then_some(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cli_is_found_in_order() {
        let app = tempfile::tempdir().unwrap();
        let on_path = tempfile::tempdir().unwrap();
        let path = std::env::join_paths([on_path.path()]).unwrap();
        let find = |explicit: Option<&Path>| find_in(explicit, Some(app.path()), Some(&path));

        assert!(find(None).unwrap_err().contains("not found"));

        std::fs::write(on_path.path().join(EXE), "").unwrap();
        assert_eq!(find(None).unwrap(), on_path.path().join(EXE));

        std::fs::write(app.path().join(EXE), "").unwrap();
        assert_eq!(find(None).unwrap(), app.path().join(EXE));

        let mine = app.path().join("my-thymbra");
        assert!(find(Some(&mine)).unwrap_err().contains("not a file"));
        std::fs::write(&mine, "").unwrap();
        assert_eq!(find(Some(&mine)).unwrap(), mine);
    }

    #[test]
    fn the_error_is_the_last_line_on_stderr() {
        let out = |stderr: &str| Output {
            ok: false,
            stdout: String::new(),
            stderr: stderr.into(),
        };
        assert_eq!(
            out("warning: x\nerror: procedures/a.md exists\n").error(),
            "procedures/a.md exists"
        );
        assert_eq!(out("").error(), "the command failed");
    }

    #[test]
    fn run_captures_the_output() {
        // The test binary itself is a program that is sure to exist.
        let me = std::env::current_exe().unwrap();
        assert!(run(&me, &[OsStr::new("--list")]).unwrap().ok);
        let out = run(&me, &[OsStr::new("--no-such-flag")]).unwrap();
        assert!(!out.ok);
        assert!(out.stderr.contains("no-such-flag"), "{}", out.stderr);
    }

    #[test]
    fn input_goes_to_stdin() {
        // Programs that print their stdin as it is: `findstr ^` matches
        // every line (Windows' `sort` would answer in UTF-16).
        let (program, args): (&str, &[&OsStr]) = if cfg!(windows) {
            ("findstr", &[OsStr::new("^")])
        } else {
            ("cat", &[])
        };
        let out = run_with_input(Path::new(program), args, Some("b\na\n")).unwrap();
        assert!(out.ok, "{}", out.stderr);
        assert_eq!(out.stdout.lines().collect::<Vec<_>>(), ["b", "a"]);
    }
}

//! `thymbra-daemon --workspace <dir>`: runs `thymbra daemon run` for a
//! workspace without a console window, its output going to
//! `.thymbra/daemon.log`, and waits for it.
//!
//! The Windows login task starts this (ADR-017): `thymbra.exe` is a console
//! program, so started at login it would keep a window open all day. This
//! program has none (`windows_subsystem`). It works on every OS.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use thymbra_core::workspace::Workspace;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let dir = match &args[..] {
        [flag, dir] if flag == "--workspace" => PathBuf::from(dir),
        _ => {
            eprintln!("usage: thymbra-daemon --workspace <dir>");
            return ExitCode::from(2);
        }
    };
    match run(&dir) {
        Ok(code) => code,
        Err(e) => {
            // There may be no console to tell: say it in the log if possible.
            let log = dir.join(".thymbra").join("daemon.log");
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log) {
                let _ = writeln!(f, "thymbra-daemon: {e}");
            }
            eprintln!("thymbra-daemon: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(dir: &Path) -> Result<ExitCode, String> {
    let ws = Workspace::open(dir).map_err(|e| e.to_string())?;
    let state = ws.create_state_dir().map_err(|e| e.to_string())?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(state.join("daemon.log"))
        .map_err(|e| e.to_string())?;
    let name = if cfg!(windows) {
        "thymbra.exe"
    } else {
        "thymbra"
    };
    let exe = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name(name);
    let mut cmd = Command::new(&exe);
    cmd.arg("--workspace")
        .arg(ws.root())
        .args(["daemon", "run"])
        .current_dir(ws.root())
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let status = cmd
        .status()
        .map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    Ok(match status.code() {
        Some(0) => ExitCode::SUCCESS,
        Some(c) => ExitCode::from(u8::try_from(c).unwrap_or(1)),
        None => ExitCode::FAILURE,
    })
}

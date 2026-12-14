//! `thymbra daemon install | uninstall`: start the workspace's daemon at
//! login, for this user only, without administrator rights (ADR-017).
//!
//! - macOS: a LaunchAgent, `~/Library/LaunchAgents/thymbra.daemon.<hash>.plist`.
//! - Linux: a systemd user unit, `~/.config/systemd/user/thymbra-<hash>.service`.
//! - Windows: a Task Scheduler task `\Thymbra\daemon-<hash>` that runs at
//!   logon. It starts `thymbra-daemon.exe`, which has no console window.
//!
//! `<hash>` names the workspace, so each workspace has its own entry.
//! Registering does not start the daemon now and removing does not stop it.
//!
//! The file contents come from plain functions ([`launchd_plist`],
//! [`systemd_unit`], [`task_xml`]), tested on every OS; `--dry-run` prints
//! them instead of writing anything.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use thymbra_core::approvals::{CONFIG_DIR_ENV, workspace_key};
use thymbra_core::workspace::Workspace;

/// The daemon's output file.
#[cfg_attr(windows, allow(dead_code))]
fn log_file(ws: &Workspace) -> PathBuf {
    ws.state_dir().join("daemon.log")
}

/// Environment the daemon gets at login that it would get from a terminal:
/// `PATH`, so shell steps find the same programs, and the config folder
/// override if one is set (approvals live there).
#[cfg_attr(windows, allow(dead_code))]
fn carried_env() -> Vec<(String, String)> {
    ["PATH", CONFIG_DIR_ENV]
        .into_iter()
        .filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?)))
        .collect()
}

fn text(p: &Path) -> anyhow::Result<String> {
    let s = p
        .to_str()
        .with_context(|| format!("{} is not valid Unicode", p.display()))?;
    if s.contains(['\n', '\r']) {
        bail!("{} contains a line break", p.display());
    }
    Ok(s.to_string())
}

// ---------------------------------------------------------------------------
// File contents

#[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// A launchd property list (macOS).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn launchd_plist(
    label: &str,
    exe: &str,
    root: &str,
    log: &str,
    env: &[(String, String)],
) -> String {
    let x = xml_escape;
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
"#,
    );
    let _ = writeln!(out, "  <key>Label</key>\n  <string>{}</string>", x(label));
    out.push_str("  <key>ProgramArguments</key>\n  <array>\n");
    for arg in [exe, "--workspace", root, "daemon", "run"] {
        let _ = writeln!(out, "    <string>{}</string>", x(arg));
    }
    out.push_str("  </array>\n");
    let _ = writeln!(
        out,
        "  <key>WorkingDirectory</key>\n  <string>{}</string>",
        x(root)
    );
    if !env.is_empty() {
        out.push_str("  <key>EnvironmentVariables</key>\n  <dict>\n");
        for (k, v) in env {
            let _ = writeln!(
                out,
                "    <key>{}</key>\n    <string>{}</string>",
                x(k),
                x(v)
            );
        }
        out.push_str("  </dict>\n");
    }
    out.push_str("  <key>RunAtLoad</key>\n  <true/>\n");
    for key in ["StandardOutPath", "StandardErrorPath"] {
        let _ = writeln!(out, "  <key>{key}</key>\n  <string>{}</string>", x(log));
    }
    out.push_str("</dict>\n</plist>\n");
    out
}

/// A value for a systemd unit file: `%` starts a specifier, so it is doubled.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn systemd_escape(s: &str) -> String {
    s.replace('%', "%%")
}

/// One word of `ExecStart=`: quoted, with `\`, `"` escaped, and `$` doubled
/// so it is not read as a variable.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn systemd_word(s: &str) -> String {
    let inner = systemd_escape(s)
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "$$");
    format!("\"{inner}\"")
}

/// A systemd user unit (Linux). A daemon that finds another core running
/// (exit code 3) is not restarted.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
pub fn systemd_unit(exe: &str, root: &str, log: &str, env: &[(String, String)]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "[Unit]\nDescription=Thymbra daemon for {}\n",
        systemd_escape(root)
    );
    out.push_str("[Service]\nType=simple\n");
    let _ = writeln!(
        out,
        "ExecStart={} --workspace {} daemon run",
        systemd_word(exe),
        systemd_word(root)
    );
    let _ = writeln!(out, "WorkingDirectory={}", systemd_escape(root));
    for (k, v) in env {
        let assignment = format!("{k}={v}")
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let _ = writeln!(out, "Environment=\"{}\"", systemd_escape(&assignment));
    }
    let _ = writeln!(out, "StandardOutput=append:{}", systemd_escape(log));
    let _ = writeln!(out, "StandardError=append:{}", systemd_escape(log));
    out.push_str("Restart=on-failure\nRestartSec=10\nRestartPreventExitStatus=3\n\n");
    out.push_str("[Install]\nWantedBy=default.target\n");
    out
}

/// A Task Scheduler task (Windows): at this user's logon, as this user,
/// without elevation and without a time limit.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn task_xml(user: &str, launcher: &str, root: &str) -> String {
    let x = xml_escape;
    // A trailing `\` would escape the closing quote (`C:\` → `"C:\\"`).
    let quoted_root = if root.ends_with('\\') {
        format!("\"{root}\\\"")
    } else {
        format!("\"{root}\"")
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Thymbra daemon for {desc}</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{launcher}</Command>
      <Arguments>--workspace {args}</Arguments>
      <WorkingDirectory>{dir}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"#,
        desc = x(root),
        user = x(user),
        launcher = x(launcher),
        args = x(&quoted_root),
        dir = x(root),
    )
}

// ---------------------------------------------------------------------------
// Installing

/// Registers the daemon of `ws` to start at login, or with `dry_run` says
/// what it would do. Returns what to print.
pub fn install(ws: &Workspace, dry_run: bool) -> anyhow::Result<String> {
    os::install(ws, dry_run)
}

/// Removes the registration, or with `dry_run` says what it would do.
pub fn uninstall(ws: &Workspace, dry_run: bool) -> anyhow::Result<String> {
    os::uninstall(ws, dry_run)
}

/// Where the daemon of `ws` is registered, if it is.
pub fn registered(ws: &Workspace) -> Option<String> {
    os::registered(ws)
}

/// Runs `cmd`; an error carries its output.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn run(cmd: &[&str]) -> anyhow::Result<()> {
    let out = Command::new(cmd[0])
        .args(&cmd[1..])
        .output()
        .with_context(|| format!("cannot run {}", cmd[0]))?;
    if !out.status.success() {
        bail!(
            "`{}` failed: {}{}",
            cmd.join(" "),
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

fn would_write(path: &Path, content: &str) -> String {
    format!("Would write {}:\n\n{content}\n", path.display())
}

#[cfg(target_os = "macos")]
mod os {
    use super::*;

    fn label(ws: &Workspace) -> String {
        format!("thymbra.daemon.{}", workspace_key(ws.root()))
    }

    fn plist_path(ws: &Workspace) -> anyhow::Result<PathBuf> {
        let home = std::env::home_dir().context("no home folder")?;
        Ok(home
            .join("Library/LaunchAgents")
            .join(format!("{}.plist", label(ws))))
    }

    pub fn install(ws: &Workspace, dry_run: bool) -> anyhow::Result<String> {
        let exe = text(&std::env::current_exe()?)?;
        let content = launchd_plist(
            &label(ws),
            &exe,
            &text(ws.root())?,
            &text(&log_file(ws))?,
            &carried_env(),
        );
        let path = plist_path(ws)?;
        if dry_run {
            return Ok(would_write(&path, &content));
        }
        std::fs::create_dir_all(path.parent().expect("has a parent"))?;
        std::fs::write(&path, content)
            .with_context(|| format!("cannot write {}", path.display()))?;
        Ok(format!(
            "Registered the daemon to start at login: {}\nIt starts at your next login; to start it now: thymbra daemon start\n",
            path.display()
        ))
    }

    pub fn uninstall(ws: &Workspace, dry_run: bool) -> anyhow::Result<String> {
        let path = plist_path(ws)?;
        if !path.exists() {
            return Ok("The daemon is not registered\n".into());
        }
        if dry_run {
            return Ok(format!("Would remove {}\n", path.display()));
        }
        std::fs::remove_file(&path)?;
        Ok(format!("Removed {}\n", path.display()))
    }

    pub fn registered(ws: &Workspace) -> Option<String> {
        let path = plist_path(ws).ok()?;
        path.exists().then(|| path.display().to_string())
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod os {
    use super::*;

    fn unit(ws: &Workspace) -> String {
        format!("thymbra-{}.service", workspace_key(ws.root()))
    }

    fn unit_path(ws: &Workspace) -> anyhow::Result<PathBuf> {
        let config = match std::env::var_os("XDG_CONFIG_HOME") {
            Some(d) if !d.is_empty() => PathBuf::from(d),
            _ => std::env::home_dir()
                .context("no home folder")?
                .join(".config"),
        };
        Ok(config.join("systemd/user").join(unit(ws)))
    }

    const LINGER: &str = "To run it also while you are logged out: loginctl enable-linger";

    pub fn install(ws: &Workspace, dry_run: bool) -> anyhow::Result<String> {
        let exe = text(&std::env::current_exe()?)?;
        let content = systemd_unit(
            &exe,
            &text(ws.root())?,
            &text(&log_file(ws))?,
            &carried_env(),
        );
        let path = unit_path(ws)?;
        let unit = unit(ws);
        if dry_run {
            return Ok(format!(
                "{}Would run: systemctl --user daemon-reload\nWould run: systemctl --user enable {unit}\n",
                would_write(&path, &content)
            ));
        }
        std::fs::create_dir_all(path.parent().expect("has a parent"))?;
        std::fs::write(&path, content)
            .with_context(|| format!("cannot write {}", path.display()))?;
        let enabled = run(&["systemctl", "--user", "daemon-reload"])
            .and_then(|()| run(&["systemctl", "--user", "enable", &unit]));
        if let Err(e) = enabled {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        Ok(format!(
            "Registered the daemon to start at login: {}\nIt starts at your next login; to start it now: thymbra daemon start\n{LINGER}\n",
            path.display()
        ))
    }

    pub fn uninstall(ws: &Workspace, dry_run: bool) -> anyhow::Result<String> {
        let path = unit_path(ws)?;
        let unit = unit(ws);
        if !path.exists() {
            return Ok("The daemon is not registered\n".into());
        }
        if dry_run {
            return Ok(format!(
                "Would run: systemctl --user disable {unit}\nWould remove {}\nWould run: systemctl --user daemon-reload\n",
                path.display()
            ));
        }
        let _ = run(&["systemctl", "--user", "disable", &unit]);
        std::fs::remove_file(&path)?;
        let _ = run(&["systemctl", "--user", "daemon-reload"]);
        Ok(format!("Removed {}\n", path.display()))
    }

    pub fn registered(ws: &Workspace) -> Option<String> {
        let path = unit_path(ws).ok()?;
        path.exists().then(|| path.display().to_string())
    }
}

#[cfg(windows)]
mod os {
    use super::*;

    fn task(ws: &Workspace) -> String {
        format!("\\Thymbra\\daemon-{}", workspace_key(ws.root()))
    }

    /// `thymbra-daemon.exe`, next to this program.
    fn launcher() -> anyhow::Result<PathBuf> {
        let path = std::env::current_exe()?.with_file_name("thymbra-daemon.exe");
        if !path.is_file() {
            bail!(
                "{} is missing; it starts the daemon without a window",
                path.display()
            );
        }
        Ok(path)
    }

    fn user() -> anyhow::Result<String> {
        let name = std::env::var("USERNAME").context("USERNAME is not set")?;
        Ok(match std::env::var("USERDOMAIN") {
            Ok(domain) if !domain.is_empty() => format!("{domain}\\{name}"),
            _ => name,
        })
    }

    pub fn install(ws: &Workspace, dry_run: bool) -> anyhow::Result<String> {
        let content = task_xml(&user()?, &text(&launcher()?)?, &text(ws.root())?);
        let task = task(ws);
        let file = ws.state_dir().join("daemon-task.xml");
        if dry_run {
            return Ok(format!(
                "{}Would run: schtasks /Create /TN {task} /XML {} /F\n",
                would_write(&file, &content),
                file.display()
            ));
        }
        ws.create_state_dir()?;
        // Task Scheduler reads UTF-16 with a byte order mark.
        let bytes: Vec<u8> = std::iter::once(0xFEFF_u16)
            .chain(content.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        std::fs::write(&file, bytes)?;
        let created = run(&[
            "schtasks",
            "/Create",
            "/TN",
            &task,
            "/XML",
            &text(&file)?,
            "/F",
        ]);
        let _ = std::fs::remove_file(&file);
        created?;
        Ok(format!(
            "Registered the daemon to start at login: Task Scheduler task {task}\nIt starts at your next login; to start it now: thymbra daemon start\n"
        ))
    }

    pub fn uninstall(ws: &Workspace, dry_run: bool) -> anyhow::Result<String> {
        let task = task(ws);
        if registered(ws).is_none() {
            return Ok("The daemon is not registered\n".into());
        }
        if dry_run {
            return Ok(format!("Would run: schtasks /Delete /TN {task} /F\n"));
        }
        run(&["schtasks", "/Delete", "/TN", &task, "/F"])?;
        Ok(format!("Removed the Task Scheduler task {task}\n"))
    }

    pub fn registered(ws: &Workspace) -> Option<String> {
        let task = task(ws);
        run(&["schtasks", "/Query", "/TN", &task])
            .ok()
            .map(|()| format!("Task Scheduler task {task}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Vec<(String, String)> {
        vec![("PATH".into(), "/usr/bin:/opt/%x/bin".into())]
    }

    #[test]
    fn plist() {
        let p = launchd_plist(
            "thymbra.daemon.abc",
            "/usr/local/bin/thymbra",
            "/Users/me/R&D <ws>",
            "/Users/me/R&D <ws>/.thymbra/daemon.log",
            &env(),
        );
        assert!(p.contains("<string>thymbra.daemon.abc</string>"));
        assert!(p.contains(
            "    <string>/usr/local/bin/thymbra</string>\n    <string>--workspace</string>\n    <string>/Users/me/R&amp;D &lt;ws&gt;</string>\n    <string>daemon</string>\n    <string>run</string>\n"
        ), "{p}");
        assert!(p.contains("<key>PATH</key>\n    <string>/usr/bin:/opt/%x/bin</string>"));
        assert!(p.contains("<key>RunAtLoad</key>\n  <true/>"));
        assert!(!p.contains("KeepAlive"));
    }

    #[test]
    fn unit() {
        let u = systemd_unit(
            "/home/me/bin/thymbra",
            "/home/me/my \"ws\" 100%",
            "/home/me/log",
            &env(),
        );
        assert!(
            u.contains(
                r#"ExecStart="/home/me/bin/thymbra" --workspace "/home/me/my \"ws\" 100%%" daemon run"#
            ),
            "{u}"
        );
        assert!(
            u.contains("Environment=\"PATH=/usr/bin:/opt/%%x/bin\"\n"),
            "{u}"
        );
        assert!(u.contains("RestartPreventExitStatus=3\n"));
        assert!(u.contains("WantedBy=default.target\n"));
        // `$` would be a variable in ExecStart.
        assert!(systemd_word("a$b").contains("a$$b"));
    }

    #[test]
    fn task() {
        let t = task_xml(
            "PC\\Laz",
            "C:\\Program Files\\Thymbra\\thymbra-daemon.exe",
            "C:\\Users\\Laz\\R&D",
        );
        assert!(t.contains("<UserId>PC\\Laz</UserId>"));
        assert!(t.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(t.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(t.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(
            t.contains("<Arguments>--workspace &quot;C:\\Users\\Laz\\R&amp;D&quot;</Arguments>"),
            "{t}"
        );
        // The root of a drive keeps its closing quote.
        let t = task_xml("Laz", "C:\\t.exe", "D:\\");
        assert!(t.contains("--workspace &quot;D:\\\\&quot;"), "{t}");
    }
}

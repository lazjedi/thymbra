//! `thymbra plugin add | list | trust | untrust | rm` (ADR-014): installing
//! external plugins from a local folder, trusting them, taking trust back
//! and removing them. The desktop app's plugins page runs these too.
//!
//! Like `approve-procedure`, these work without the daemon. `trust` goes
//! through the daemon when it runs, so that steps waiting for the plugin
//! continue at once; otherwise the record is written directly and a daemon
//! started later sees it. `untrust` needs no daemon: trust is checked when
//! an attempt starts, so a step running now finishes and later ones wait.

use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;

use anyhow::{Context, bail};
use jiff::Timestamp;
use serde_json::json;
use thymbra_core::approvals::ApprovalStore;
use thymbra_core::plugins::manifest::{self, Manifest, Plugin};
use thymbra_core::plugins::trust::{TrustStatus, TrustStore};
use thymbra_core::procedure::BUILTIN_PLUGINS;
use thymbra_core::workspace::{PLUGIN_MANIFEST, Workspace};
use thymbra_faces::protocol::{Call, PluginUse, TrustedPlugin};
use thymbra_faces::read;

use crate::connect;

fn store(ws: &Workspace) -> anyhow::Result<TrustStore> {
    Ok(ApprovalStore::for_workspace(ws.root())?.plugin_trust())
}

/// The security warning shown before a plugin is trusted.
pub fn warning(p: &Plugin) -> String {
    warning_for(&p.manifest)
}

fn warning_for(m: &Manifest) -> String {
    format!(
        "Plugin `{}` {} starts `{}` in plugins/{}/.\n\
         Plugins are not sandboxed: it runs with your permissions and can read, change or send \
         anything you can. A procedure's capabilities limit it only where the plugin maps them \
         to its launch arguments. Trust only plugins you know.\n",
        m.id,
        m.version,
        m.command.join(" "),
        m.id
    )
}

/// One line per installed external plugin, with its trust.
pub fn list(ws: &Workspace) -> anyhow::Result<String> {
    let store = store(ws)?;
    let dir = ws.plugins_dir();
    let ids: Vec<String> = ws
        .installed_plugins()
        .into_iter()
        .filter(|id| !BUILTIN_PLUGINS.contains(&id.as_str()))
        .collect();
    let mut out = String::new();
    if ids.is_empty() {
        out.push_str("No plugins in plugins/; install one with `thymbra plugin add <folder>`\n");
    } else {
        let rows: Vec<Vec<String>> = ids
            .iter()
            .map(|id| {
                let version = manifest::load(&dir, id)
                    .map(|p| p.manifest.version)
                    .unwrap_or_else(|_| "-".into());
                let status = match store.status(&dir, id) {
                    TrustStatus::Trusted => "trusted".to_string(),
                    TrustStatus::New => "not trusted".to_string(),
                    TrustStatus::Changed => "changed since trusted".to_string(),
                    TrustStatus::Broken(e) => format!("cannot be used: {e}"),
                };
                vec![id.clone(), version, status]
            })
            .collect();
        out.push_str(&crate::render::table(&["ID", "VERSION", "TRUST"], &rows));
        if rows.iter().any(|r| r[2] != "trusted") {
            out.push_str(
                "\nSteps with a plugin that is not trusted wait until `thymbra plugin trust <id>`.\n",
            );
        }
    }
    out.push_str(&format!("Built in: {}\n", BUILTIN_PLUGINS.join(", ")));
    Ok(out)
}

/// Trusts the plugin as its folder is now, after the warning.
pub async fn trust(ws: &Workspace, id: &str) -> anyhow::Result<()> {
    let plugin = manifest::load(&ws.plugins_dir(), id).map_err(anyhow::Error::msg)?;
    print!("{}", warning(&plugin));
    let t = match connect::existing(ws).await? {
        Some(mut c) => {
            c.call::<TrustedPlugin>(Call::TrustPlugin { id: id.into() })
                .await?
        }
        None => {
            let t = store(ws)?.trust(&ws.plugins_dir(), id, Timestamp::now())?;
            TrustedPlugin {
                version: t.version,
                hash: t.hash,
            }
        }
    };
    println!(
        "Trusted `{id}` {} ({}). Changing any file in plugins/{id}/ needs trust again.",
        t.version, t.hash
    );
    Ok(())
}

/// Takes back trust in the plugin as its folder is now. Its steps wait
/// again from their next attempt; a step running now finishes.
pub fn untrust(ws: &Workspace, id: &str) -> anyhow::Result<()> {
    match store(ws)?.untrust(&ws.plugins_dir(), id)? {
        Some(t) => println!(
            "No longer trusting `{id}` {} ({}). Steps that use it wait until `thymbra plugin trust {id}`; a step running now finishes.",
            t.version, t.hash
        ),
        None => println!("`{id}` is not trusted as its folder is now; nothing changed."),
    }
    Ok(())
}

/// Removes `plugins/<id>/`, after saying which procedures use it and, in a
/// terminal, asking; `--yes` does not ask. Its trust records stay: the same
/// folder may be in another workspace.
pub async fn remove(ws: &Workspace, id: &str, yes: bool) -> anyhow::Result<()> {
    if BUILTIN_PLUGINS.contains(&id) {
        bail!("`{id}` is built in; it cannot be removed");
    }
    // One plain folder name: never a path out of plugins/.
    let plain = matches!(
        Path::new(id).components().collect::<Vec<_>>()[..],
        [std::path::Component::Normal(_)]
    );
    let dir = ws.plugins_dir().join(id);
    if !plain || !dir.is_dir() {
        bail!("no plugin `{id}`: there is no plugins/{id}/ folder");
    }
    let approvals = ApprovalStore::for_workspace(ws.root())?;
    let used = read::plugins(ws, &read::local_index(ws), &approvals)?
        .plugins
        .into_iter()
        .find(|p| p.id == id)
        .map(|p| p.used_by)
        .unwrap_or_default();
    print!("{}", users(id, &used));
    if !yes {
        if !std::io::stdin().is_terminal() {
            bail!("not removing plugins/{id}/ without asking: add --yes");
        }
        print!("Remove plugins/{id}/? [y/N] ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            println!("Nothing removed");
            return Ok(());
        }
    }
    std::fs::remove_dir_all(&dir).with_context(|| format!("removing plugins/{id}/"))?;
    println!("Removed plugins/{id}/");
    // A running daemon reads the procedures that used it again.
    if let Ok(Some(mut c)) = connect::existing(ws).await {
        let _ = c.call::<()>(Call::Reload).await;
    }
    Ok(())
}

/// What removing plugin `id` does to the procedures in `used`.
fn users(id: &str, used: &[PluginUse]) -> String {
    if used.is_empty() {
        return format!("No procedure uses `{id}`.\n");
    }
    let mut out = String::new();
    let (steps, named): (Vec<_>, Vec<_>) = used.iter().partition(|u| !u.steps.is_empty());
    if !steps.is_empty() {
        out.push_str(&format!(
            "These procedures have steps of `{id}` and become invalid without it:\n"
        ));
        for u in steps {
            out.push_str(&format!("  {} (steps: {})\n", u.id, u.steps.join(", ")));
        }
    }
    if !named.is_empty() {
        out.push_str(&format!(
            "These name `{id}` in their capabilities, for an agent's calls, which then fail:\n"
        ));
        for u in named {
            out.push_str(&format!("  {}\n", u.id));
        }
    }
    out
}

/// The plugin in folder `src`, checked as `add` checks it: its manifest is
/// valid, `plugins/<id>/` does not exist yet, and `src` does not hold the
/// workspace's `plugins/`.
fn source(ws: &Workspace, src: &Path) -> anyhow::Result<Manifest> {
    let file = src.join(PLUGIN_MANIFEST);
    let text = std::fs::read_to_string(&file).with_context(|| {
        format!(
            "{} is not a plugin folder: no {PLUGIN_MANIFEST}",
            src.display()
        )
    })?;
    let id =
        manifest::declared_id(&text).with_context(|| format!("{}: no `id`", file.display()))?;
    let m = manifest::parse(&text, &id).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?;
    if ws.plugins_dir().join(&id).exists() {
        bail!("plugins/{id}/ already exists; remove it first to install it again");
    }
    // A copy into a folder inside the source would copy itself.
    let plugins = ws.root().canonicalize()?.join("plugins");
    if plugins.starts_with(src.canonicalize()?) {
        bail!(
            "{} holds the workspace's plugins/ folder; install from the plugin's own folder",
            src.display()
        );
    }
    Ok(m)
}

/// `add --dry-run`: what installing `src` would install, with the warning;
/// with `--json`, as `{"id", "manifest"}` for the desktop app, the manifest
/// as `GET /plugins` gives it. Nothing is copied.
pub fn check(ws: &Workspace, src: &Path, as_json: bool) -> anyhow::Result<String> {
    let m = source(ws, src)?;
    let approvals = ApprovalStore::for_workspace(ws.root())?;
    let info = read::manifest_info(&m, &read::secret_names(&approvals));
    if as_json {
        return Ok(format!("{}\n", json!({"id": m.id, "manifest": info})));
    }
    let mut out = format!(
        "Would install `{}` {} in plugins/{}/.\n",
        m.id, m.version, m.id
    );
    for s in &info.secrets {
        let set = if s.set { "set" } else { "not set" };
        out.push_str(&format!("Secret `{}`: {set}\n", s.name));
    }
    out.push_str(&warning_for(&m));
    out.push_str("Nothing was copied (--dry-run).\n");
    Ok(out)
}

/// Copies the plugin folder `src` to `plugins/<id>/`, shows the warning and
/// trusts it if asked: with `--trust`, or by answering `y` in a terminal.
pub async fn add(ws: &Workspace, src: &Path, trust_now: bool) -> anyhow::Result<()> {
    let id = source(ws, src)?.id;
    let target = ws.plugins_dir().join(&id);
    copy_dir(src, &target)
        .with_context(|| format!("copying {} to plugins/{id}/", src.display()))?;
    println!("Installed `{id}` in plugins/{id}/");

    let ask = !trust_now && std::io::stdin().is_terminal();
    if trust_now || (ask && confirm(&id)?) {
        trust(ws, &id).await?;
    } else {
        let plugin = manifest::load(&ws.plugins_dir(), &id).map_err(anyhow::Error::msg)?;
        print!("{}", warning(&plugin));
        println!("Not trusted yet: steps that use it wait until `thymbra plugin trust {id}`.");
    }
    // A running daemon reads the procedures that use it again.
    if let Ok(Some(mut c)) = connect::existing(ws).await {
        let _ = c.call::<()>(Call::Reload).await;
    }
    Ok(())
}

fn confirm(id: &str) -> anyhow::Result<bool> {
    print!("Trust `{id}` now? [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

/// Copies files and folders. A link is copied as a link on Unix; on
/// Windows, where making one needs extra rights, a link to a file is copied
/// as the file and a link to a folder is left out with a note.
fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let (from, to) = (entry.path(), dst.join(entry.file_name()));
        let kind = std::fs::symlink_metadata(&from)?.file_type();
        if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(&from)?, &to)?;
            #[cfg(not(unix))]
            if from.is_file() {
                std::fs::copy(&from, &to)?;
            } else {
                eprintln!("note: left out the link {}", from.display());
            }
        } else if kind.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

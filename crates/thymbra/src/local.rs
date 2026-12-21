//! Commands that work on the files alone: `init`, `new`, `validate`.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use thymbra_core::diagnostics::Diagnostic;
use thymbra_core::procedure::{self, is_procedure_id};
use thymbra_core::workspace::{
    CONFIG_FILE, PLUGINS_DIR, PROCEDURES_DIR, RUNS_DIR, STATE_DIR, Workspace,
};

const CONFIG_TEMPLATE: &str = "\
# Thymbra workspace settings. Every key is optional; the defaults are listed
# in docs/spec/workspace.md of the Thymbra repository.
";

/// Creates the workspace layout in `dir` (`docs/spec/workspace.md`). What
/// exists already is kept as it is.
pub fn init(dir: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let config = dir.join(CONFIG_FILE);
    let existed = config.exists();
    if !existed {
        std::fs::write(&config, CONFIG_TEMPLATE)
            .with_context(|| format!("cannot write {}", config.display()))?;
    }
    for sub in [PROCEDURES_DIR, RUNS_DIR, PLUGINS_DIR] {
        std::fs::create_dir_all(dir.join(sub))?;
    }
    ignore_state_dir(&dir.join(".gitignore"))?;
    if existed {
        println!(
            "{} is already a Thymbra workspace; added what was missing",
            dir.display()
        );
    } else {
        println!("Created a Thymbra workspace in {}", dir.display());
    }
    Ok(())
}

/// Makes sure `.gitignore` lists `.thymbra/`.
fn ignore_state_dir(path: &Path) -> anyhow::Result<()> {
    let entry = format!("{STATE_DIR}/");
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    if text
        .lines()
        .any(|l| l.trim() == entry || l.trim() == STATE_DIR)
    {
        return Ok(());
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    if !text.is_empty() && !text.ends_with('\n') {
        writeln!(f)?;
    }
    writeln!(f, "{entry}")?;
    Ok(())
}

/// The text of a new procedure: valid as it is, with one human step to
/// replace. Like an issue template it shows the common fields: in YAML
/// comments in the frontmatter, and as example steps inside an HTML comment,
/// which the parser leaves alone (it is CommonMark). Removing the `# ` before
/// the frontmatter fields and the comment's two lines gives a valid
/// procedure too (`the_template_is_valid`). Without a `title`, the title
/// comes from the id: `water-plants` gives "Water plants".
pub fn template(id: &str, title: Option<&str>) -> String {
    let title: String = match title {
        Some(t) => t.to_owned(),
        None => {
            let words = id.replace(['-', '_'], " ");
            let mut c = words.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    };
    format!(
        r##"---
thymbra: 1
id: {id}
# To run on a schedule, remove the "# " before the next two lines.
# Use a 5-field cron or `every <duration>` (e.g. every 6h), and an IANA time zone.
# schedule: "0 9 * * MON"
# tz: Europe/Istanbul
#
# What plugin and agent steps may use. Steps may narrow it, never widen it.
# A procedure with capabilities is approved once before its first run.
# capabilities:
#   read: [~/Documents]
#   write: [~/Backups]
#   hosts: [api.example.com]
#   plugins: [shell, http, notify]
---
# {title}

What this procedure is for. Everything outside the step blocks is free
Markdown: write notes, links and checklists here.

## First step

What to do in this step. A human step waits until you mark it done.

```step
id: first
executor: human
```

<!--
Steps run from top to bottom. Each one is a `##` heading with one step block
under it. Copy the examples you need out of this comment. Plugin steps need
the plugin in `capabilities.plugins`, and HTTP steps their host in `hosts`.

## Check free space

```step
id: disk
executor: plugin:shell
run: df -h
```

## Fetch the status page

```step
id: status
executor: plugin:http
approval: before
with:
  url: https://api.example.com/status
```

## Summarize

The text under the heading is the task of an agent connected through
`thymbra mcp`.

```step
id: summarize
executor: agent
```

## Notify

```step
id: done
executor: plugin:notify
with:
  message: Finished
```

More fields: `when` (a condition over earlier steps), `on_failure`
(stop or continue), `timeout`, `retry`, `secrets`. The guide is
"Writing procedures" in Thymbra's documentation, which is in site/ in
the Thymbra repository.
-->
"##
    )
}

/// Creates `procedures/<id>.md`: the one file the engine writes in
/// `procedures/` (ADR-007). `title` becomes its `# ` heading, as written.
/// Returns its path relative to the workspace.
pub fn new_procedure(ws: &Workspace, id: &str, title: Option<&str>) -> anyhow::Result<PathBuf> {
    if !is_procedure_id(id) {
        bail!(
            "invalid id `{id}`: use lowercase letters, digits and `-`, starting with a letter or digit, at most 64 characters"
        );
    }
    let title = title.map(str::trim);
    if title.is_some_and(str::is_empty) {
        bail!("the title is empty");
    }
    // The title is the file's `# ` heading, which is one line.
    if title.is_some_and(|t| t.contains(['\n', '\r'])) {
        bail!("a title is one line");
    }
    let set = ws.load_procedures()?;
    if let Some(e) = set
        .entries
        .iter()
        .find(|e| e.parsed.declared_id.as_deref() == Some(id))
    {
        bail!("{} already has the id `{id}`", e.path.display());
    }
    let rel = Path::new(PROCEDURES_DIR).join(format!("{id}.md"));
    let path = ws.root().join(&rel);
    std::fs::create_dir_all(ws.procedures_dir())?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .with_context(|| format!("cannot create {}", path.display()))?;
    f.write_all(template(id, title).as_bytes())?;
    Ok(rel)
}

/// Prints the errors and warnings of the procedures (all, or those at or
/// under `path`). `false` if there is an error.
pub fn validate(ws: &Workspace, path: Option<&Path>) -> anyhow::Result<bool> {
    let set = ws.load_procedures()?;
    let target = path.map(std::path::absolute).transpose()?;
    let in_target = |p: &Path| {
        target
            .as_ref()
            .is_none_or(|t| ws.root().join(p).starts_with(t))
    };

    let mut files = 0;
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    for e in set.entries.iter().filter(|e| in_target(&e.path)) {
        files += 1;
        diagnostics.extend(e.parsed.diagnostics.iter().cloned());
    }
    diagnostics.extend(set.ignored.iter().filter(|d| in_target(&d.file)).cloned());

    // A file outside `procedures/` is checked on its own.
    if files == 0
        && let Some(t) = target.as_ref().filter(|t| t.is_file())
    {
        let src =
            std::fs::read_to_string(t).with_context(|| format!("cannot read {}", t.display()))?;
        let rel = t.strip_prefix(ws.root()).unwrap_or(t);
        let parsed = procedure::parse(rel, &src, &ws.validation_context());
        files = 1;
        diagnostics = parsed.diagnostics;
    }
    if files == 0 {
        match &target {
            Some(t) => bail!("no procedure file at {}", t.display()),
            None => {
                println!("No procedures yet; create one with `thymbra new <id>`");
                return Ok(true);
            }
        }
    }

    for d in &diagnostics {
        println!("{d}");
    }
    let errors = diagnostics.iter().filter(|d| d.is_error()).count();
    let warnings = diagnostics.len() - errors;
    let noun = if files == 1 { "file" } else { "files" };
    if errors == 0 && warnings == 0 {
        println!("{files} procedure {noun}: OK");
    } else {
        let e = if errors == 1 { "error" } else { "errors" };
        let w = if warnings == 1 { "warning" } else { "warnings" };
        println!("{files} procedure {noun}: {errors} {e}, {warnings} {w}");
    }
    Ok(errors == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_template_is_valid() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        let ws = Workspace::open(dir.path()).unwrap();
        let rel = new_procedure(&ws, "water-plants", None).unwrap();
        assert_eq!(rel, Path::new("procedures").join("water-plants.md"));
        let set = ws.load_procedures().unwrap();
        assert!(!set.has_errors(), "{:?}", set.entries[0].parsed.diagnostics);
        let p = set.get("water-plants").unwrap();
        assert_eq!(p.title, "Water plants");
        // The examples in comments are not steps, and nothing needs approval.
        assert_eq!(p.steps.len(), 1);
        assert!(p.capabilities.is_empty());
        assert!(validate(&ws, None).unwrap());

        // With the comments taken away, the examples are valid too.
        let uncommented: String = template("everything", None)
            .lines()
            .filter(|l| *l != "<!--" && *l != "-->")
            .map(|l| match l.strip_prefix("# ") {
                Some(rest) if rest.starts_with(|c: char| c.is_ascii_lowercase() || c == ' ') => {
                    rest
                }
                _ => l,
            })
            .map(|l| format!("{l}\n"))
            .collect();
        std::fs::write(ws.procedures_dir().join("everything.md"), &uncommented).unwrap();
        let set = ws.load_procedures().unwrap();
        assert!(!set.has_errors(), "{uncommented}\n{:?}", set.entries);
        let p = set.get("everything").unwrap();
        let ids: Vec<_> = p.steps.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["first", "disk", "status", "summarize", "done"]);
        assert!(p.schedule.is_some());

        // The same id again, or a bad one, is refused.
        assert!(new_procedure(&ws, "water-plants", None).is_err());
        assert!(new_procedure(&ws, "Bad Id", None).is_err());
    }

    #[test]
    fn a_title_is_written_as_given() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        let ws = Workspace::open(dir.path()).unwrap();
        new_procedure(&ws, "photos", Some("  Backup of my photos, ÇĞÜ ")).unwrap();
        let set = ws.load_procedures().unwrap();
        assert_eq!(set.get("photos").unwrap().title, "Backup of my photos, ÇĞÜ");

        // Nothing is created for a title that cannot be the heading.
        for bad in ["", "  ", "two\nlines"] {
            let e = new_procedure(&ws, "other", Some(bad)).unwrap_err();
            assert!(e.to_string().contains("title"), "{e}");
        }
        assert!(!ws.procedures_dir().join("other.md").exists());
    }

    #[test]
    fn init_keeps_what_exists() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".gitignore"), "target").unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), "[runs]\nretention_days = 7\n").unwrap();
        init(dir.path()).unwrap();
        init(dir.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".gitignore")).unwrap(),
            "target\n.thymbra/\n"
        );
        let ws = Workspace::open(dir.path()).unwrap();
        assert_eq!(ws.config.runs.retention_days, 7);
        assert!(dir.path().join("procedures").is_dir());
        assert!(dir.path().join("runs").is_dir());
        assert!(dir.path().join("plugins").is_dir());
    }

    #[test]
    fn validate_one_file() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        let ws = Workspace::open(dir.path()).unwrap();
        new_procedure(&ws, "good", None).unwrap();
        std::fs::write(
            ws.procedures_dir().join("bad.md"),
            "---\nthymbra: 1\nid: bad\nschedule: every 1h\n---\n# Bad\n",
        )
        .unwrap();
        assert!(!validate(&ws, None).unwrap());
        assert!(validate(&ws, Some(&ws.procedures_dir().join("good.md"))).unwrap());
        assert!(!validate(&ws, Some(&ws.procedures_dir().join("bad.md"))).unwrap());
        assert!(validate(&ws, Some(&dir.path().join("nope.md"))).is_err());
    }
}

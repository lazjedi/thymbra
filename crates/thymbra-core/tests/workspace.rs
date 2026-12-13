//! Loading a real workspace folder: discovery, plugin folders and
//! workspace-wide checks (`docs/spec/workspace.md`).

use std::fs;
use std::path::{Path, PathBuf};

use thymbra_core::workspace::{Workspace, WorkspaceError};

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn procedure(id: &str) -> String {
    format!("---\nthymbra: 1\nid: {id}\n---\n# {id}\n")
}

fn rel(s: &str) -> PathBuf {
    s.split('/').collect()
}

#[test]
fn open_requires_config_file() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        Workspace::open(dir.path()),
        Err(WorkspaceError::NotAWorkspace(_))
    ));
    write(dir.path(), "thymbra.toml", "");
    let ws = Workspace::open(dir.path()).unwrap();
    assert_eq!(ws.config.runs.retention_days, 365);
    assert_eq!(ws.procedures_dir(), dir.path().join("procedures"));
    assert_eq!(ws.runs_dir(), dir.path().join("runs"));
    assert_eq!(ws.state_dir(), dir.path().join(".thymbra"));
}

#[test]
fn config_error_names_file_and_line() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "thymbra.toml",
        "[runs]\nretention_days = \"forever\"\n",
    );
    let err = Workspace::open(dir.path()).unwrap_err();
    let WorkspaceError::Config(d) = &err else {
        panic!("{err}")
    };
    assert_eq!(d.line, Some(2));
    assert!(
        err.to_string().starts_with("thymbra.toml:2: error:"),
        "{err}"
    );
}

#[test]
fn find_walks_up() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "thymbra.toml", "[workspace]\nname = \"home\"\n");
    fs::create_dir_all(dir.path().join("procedures/deep/er")).unwrap();
    let ws = Workspace::find(&dir.path().join("procedures/deep/er")).unwrap();
    assert_eq!(ws.root(), dir.path());
    assert_eq!(ws.name(), "home");
}

#[test]
fn missing_procedures_folder_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "thymbra.toml", "");
    let set = Workspace::open(dir.path())
        .unwrap()
        .load_procedures()
        .unwrap();
    assert!(set.entries.is_empty());
    assert!(!set.has_errors());
}

#[test]
fn loads_procedures_from_subfolders() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "thymbra.toml", "");
    write(root, "procedures/a.md", &procedure("alpha"));
    write(root, "procedures/home/b.md", &procedure("beta"));
    write(root, "procedures/home/notes.txt", "not markdown");
    write(root, "procedures/.obsidian/workspace.md", "hidden, skipped");
    write(root, "procedures/.draft.md", "hidden, skipped");

    let set = Workspace::open(root).unwrap().load_procedures().unwrap();
    let paths: Vec<&PathBuf> = set.entries.iter().map(|e| &e.path).collect();
    assert_eq!(
        paths,
        [&rel("procedures/a.md"), &rel("procedures/home/b.md")]
    );
    assert!(!set.has_errors());
    assert_eq!(set.get("beta").unwrap().title, "beta");
    assert!(set.get("gamma").is_none());
}

#[test]
fn duplicate_ids_make_both_files_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "thymbra.toml", "");
    write(root, "procedures/one.md", &procedure("same"));
    write(root, "procedures/two.md", &procedure("same"));
    write(root, "procedures/other.md", &procedure("other"));

    let set = Workspace::open(root).unwrap().load_procedures().unwrap();
    assert!(set.get("same").is_none());
    assert!(set.get("other").is_some());
    let errors: Vec<String> = set
        .diagnostics()
        .filter(|d| d.is_error())
        .map(|d| d.to_string())
        .collect();
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(
        errors[0].contains("duplicate procedure id `same`"),
        "{}",
        errors[0]
    );
    assert!(errors[0].contains("two.md"), "{}", errors[0]);
}

#[test]
fn sync_conflict_copies_are_reported_not_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "thymbra.toml", "");
    write(root, "procedures/backup.md", &procedure("backup"));
    write(
        root,
        "procedures/backup.sync-conflict-20261213-101500-ABCDEFG.md",
        &procedure("backup"),
    );

    let set = Workspace::open(root).unwrap().load_procedures().unwrap();
    assert_eq!(set.entries.len(), 1);
    assert!(
        set.get("backup").is_some(),
        "the copy must not cause a duplicate id"
    );
    assert_eq!(set.ignored.len(), 1);
    assert!(set.ignored[0].to_string().contains("sync conflict copy"));
}

#[test]
fn plugin_folders_with_manifest_are_installed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "thymbra.toml", "");
    write(
        root,
        "plugins/weather/thymbra-plugin.toml",
        "id = \"weather\"\n",
    );
    write(root, "plugins/broken/index.js", "// no manifest");
    let ws = Workspace::open(root).unwrap();
    assert_eq!(
        ws.installed_plugins().into_iter().collect::<Vec<_>>(),
        ["weather"]
    );

    write(
        root,
        "procedures/w.md",
        "---\nthymbra: 1\nid: w\ncapabilities:\n  plugins: [weather, broken]\n---\n## Forecast\n\n```step\nid: f\nexecutor: plugin:weather\ntool: forecast\n```\n\n## Broken\n\n```step\nid: b\nexecutor: plugin:broken\ntool: x\n```\n",
    );
    let set = ws.load_procedures().unwrap();
    let errors: Vec<String> = set
        .diagnostics()
        .filter(|d| d.is_error())
        .map(|d| d.to_string())
        .collect();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains("plugin `broken` is not installed"),
        "{}",
        errors[0]
    );
}

#[test]
fn non_utf8_file_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "thymbra.toml", "");
    fs::create_dir_all(root.join("procedures")).unwrap();
    fs::write(root.join("procedures/bad.md"), [0xff, 0xfe, 0x00]).unwrap();
    let set = Workspace::open(root).unwrap().load_procedures().unwrap();
    assert!(set.has_errors());
    assert!(set.diagnostics().any(|d| d.message.contains("UTF-8")));
}

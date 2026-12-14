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
        "id = \"weather\"\nversion = \"0.1.0\"\ncommand = [\"node\", \"index.js\"]\n",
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

#[test]
fn one_core_per_workspace() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "thymbra.toml", "");
    let ws = Workspace::open(dir.path()).unwrap();
    assert!(!ws.is_locked());
    let lock = ws.lock().unwrap();
    assert!(ws.is_locked());
    // A second core, even in the same process, is refused.
    let second = Workspace::open(dir.path()).unwrap();
    let err = second.lock().unwrap_err();
    assert!(
        matches!(err, thymbra_core::workspace::LockError::Held(_)),
        "{err}"
    );
    assert!(err.to_string().contains("another Thymbra core is running"));
    // Checking did not take the lock.
    assert!(ws.is_locked());
    drop(lock);
    assert!(!ws.is_locked());
    let _again = second.lock().unwrap();
}

#[cfg(unix)]
#[test]
fn state_dir_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "thymbra.toml", "");
    let ws = Workspace::open(dir.path()).unwrap();
    let _lock = ws.lock().unwrap();
    let mode = fs::metadata(ws.state_dir()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
}

#[test]
fn scan_reads_run_logs_and_reports_broken_ones() {
    use thymbra_core::mask::Masker;
    use thymbra_core::runlog::{Event, EventSink, RunHeader, RunLogWriter, SCHEMA, Trigger, store};

    let dir = tempfile::tempdir().unwrap();
    let runs = dir.path().join("runs");
    let header = |id: u128, procedure: &str, at: &str| RunHeader {
        schema: SCHEMA,
        run_id: ulid::Ulid(id),
        procedure_id: procedure.into(),
        procedure_hash: "sha256:x".into(),
        trigger: Trigger::Manual,
        scheduled_for: at.parse().unwrap(),
        tz: "UTC".into(),
        inputs: Default::default(),
    };
    for (id, procedure, at) in [
        (2, "b", "2026-12-02T00:00:00Z"),
        (1, "a", "2026-12-01T00:00:00Z"),
        (3, "a", "2025-01-01T00:00:00Z"),
    ] {
        let h = header(id, procedure, at);
        let mut w =
            RunLogWriter::create(&runs, &h, h.scheduled_for, "src", Masker::default()).unwrap();
        w.append(h.scheduled_for, Event::RunStarted).unwrap();
    }
    write(
        dir.path(),
        "runs/a/2026/2026-12-05T000000Z-01ARZ3NDEKTSV4RRFFQ69G5FAV.md",
        "not a log",
    );
    write(dir.path(), "runs/a/2026/notes.txt", "ignored");
    write(
        dir.path(),
        "runs/a/2026/2026-12-06T000000Z-01ARZ3NDEKTSV4RRFFQ69G5FAW.md.tmp",
        "ignored",
    );

    let scan = store::scan(&runs, None);
    let ids: Vec<u128> = scan.runs.iter().map(|r| r.log.header.run_id.0).collect();
    assert_eq!(ids, [3, 1, 2], "by procedure, then time");
    assert_eq!(scan.runs[0].log.events.len(), 1);
    assert_eq!(scan.unreadable.len(), 1);
    assert!(
        scan.unreadable[0]
            .path
            .ends_with("2026-12-05T000000Z-01ARZ3NDEKTSV4RRFFQ69G5FAV.md")
    );

    let only_b = store::scan(&runs, Some("b"));
    assert_eq!(only_b.runs.len(), 1);
    assert!(
        store::scan(&dir.path().join("nothing"), None)
            .runs
            .is_empty()
    );
}

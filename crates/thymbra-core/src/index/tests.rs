use super::*;
use crate::mask::Masker;
use crate::runlog::{Event, EventSink, RunHeader, RunLogWriter, SCHEMA, Trigger};

/// A workspace's `runs/` and `.thymbra/` in a temporary folder.
struct Logs {
    _dir: tempfile::TempDir,
    runs: PathBuf,
    state: PathBuf,
}

/// How a test run ends, if it does.
#[derive(Clone, Copy)]
enum End {
    Open,
    Succeeded,
    Failed,
}

fn procedure_file(id: &str) -> String {
    format!(
        "---\nthymbra: 1\nid: {id}\n---\n# Title of {id}\n\n## Look\n\n```step\nid: look\nexecutor: human\n```\n"
    )
}

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

impl Logs {
    fn new() -> Logs {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path().join("runs");
        let state = dir.path().join(".thymbra");
        fs::create_dir_all(&state).unwrap();
        Logs {
            _dir: dir,
            runs,
            state,
        }
    }

    /// A manual run of `procedure` created at `at`, ended an hour later.
    fn run(&self, id: u128, procedure: &str, at: &str, end: End) -> PathBuf {
        self.log(id, procedure, at, end, Trigger::Manual)
    }

    /// A scheduled run: it accounts for the occurrence at `at`.
    fn scheduled(&self, id: u128, procedure: &str, at: &str, end: End) -> PathBuf {
        self.log(id, procedure, at, end, Trigger::Schedule)
    }

    fn log(&self, id: u128, procedure: &str, at: &str, end: End, trigger: Trigger) -> PathBuf {
        let at = ts(at);
        let header = RunHeader {
            schema: SCHEMA,
            run_id: Ulid(id),
            procedure_id: procedure.into(),
            procedure_hash: "sha256:x".into(),
            trigger,
            scheduled_for: at,
            tz: "UTC".into(),
            inputs: Default::default(),
        };
        let mut w = RunLogWriter::create(
            &self.runs,
            &header,
            at,
            &procedure_file(procedure),
            Masker::default(),
        )
        .unwrap();
        w.append(at, Event::RunStarted).unwrap();
        let later = at + jiff::SignedDuration::from_hours(1);
        match end {
            End::Open => {}
            End::Succeeded => {
                w.append(later, Event::RunSucceeded { reason: None })
                    .unwrap();
            }
            End::Failed => {
                w.append(later, Event::RunFailed { reason: None }).unwrap();
            }
        }
        w.path().to_path_buf()
    }

    fn snapshot(&self) -> RunIndex {
        RunIndex::snapshot(&self.state, &self.runs)
    }
}

fn ids(page: &RunPage) -> Vec<u128> {
    page.runs.iter().map(|r| r.run_id.0).collect()
}

fn all() -> RunQuery {
    RunQuery::default()
}

#[test]
fn a_sync_reads_only_new_and_changed_logs() {
    let logs = Logs::new();
    logs.run(1, "a", "2026-12-01T09:00:00Z", End::Succeeded);
    let open = logs.run(2, "a", "2026-12-02T09:00:00Z", End::Open);
    let gone = logs.run(3, "b", "2026-12-03T09:00:00Z", End::Failed);

    let (mut index, why) = RunIndex::open(&logs.state, &logs.runs);
    assert_eq!(why, None);
    let again = index.sync().unwrap();
    assert_eq!((again.read, again.removed, again.runs), (0, 0, 3));

    // The run ends: only its log is read again.
    let (mut w, _) = RunLogWriter::open(&open, Masker::default()).unwrap();
    w.append(
        ts("2026-12-02T10:00:00Z"),
        Event::RunSucceeded { reason: None },
    )
    .unwrap();
    fs::remove_file(&gone).unwrap();
    let s = index.sync().unwrap();
    assert_eq!((s.read, s.removed, s.runs), (1, 1, 2));
    let page = index.list(&all()).unwrap();
    assert_eq!(ids(&page), [2, 1]);
    assert_eq!(page.runs[0].status, Some(RunStatus::Succeeded));
    assert_eq!(page.runs[0].title.as_deref(), Some("Title of a"));
}

#[test]
fn the_file_keeps_the_rows_between_opens() {
    let logs = Logs::new();
    logs.run(1, "a", "2026-12-01T09:00:00Z", End::Succeeded);
    drop(RunIndex::open(&logs.state, &logs.runs));
    assert!(logs.state.join(INDEX_FILE).is_file());

    let (mut index, why) = RunIndex::open(&logs.state, &logs.runs);
    assert_eq!(why, None);
    assert_eq!(index.sync().unwrap().read, 0);
    assert_eq!(index.list(&all()).unwrap().total, 1);
}

#[test]
fn an_index_of_another_version_or_not_sqlite_is_built_again() {
    let logs = Logs::new();
    logs.run(1, "a", "2026-12-01T09:00:00Z", End::Succeeded);
    let file = logs.state.join(INDEX_FILE);

    drop(RunIndex::open(&logs.state, &logs.runs));
    Connection::open(&file)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    let (index, why) = RunIndex::open(&logs.state, &logs.runs);
    assert!(why.unwrap().contains("version 99"));
    assert_eq!(index.list(&all()).unwrap().total, 1);
    drop(index);

    fs::write(
        &file,
        "not a database, just text that is long enough to have a header",
    )
    .unwrap();
    let (index, why) = RunIndex::open(&logs.state, &logs.runs);
    assert!(why.unwrap().contains("built again"));
    assert_eq!(index.list(&all()).unwrap().total, 1);
    drop(index);

    // The same version, but a column missing: written by an older build.
    Connection::open(&file)
        .unwrap()
        .execute_batch("ALTER TABLE runs DROP COLUMN covers_ms")
        .unwrap();
    assert!(RunIndex::read_only(&logs.state, &logs.runs).is_err());
    let (index, why) = RunIndex::open(&logs.state, &logs.runs);
    assert!(why.unwrap().contains("covers_ms"));
    assert_eq!(index.list(&all()).unwrap().total, 1);
}

#[test]
fn pages_go_newest_first_and_filters_narrow_them() {
    let logs = Logs::new();
    logs.run(1, "a", "2026-12-01T09:00:00Z", End::Succeeded);
    logs.run(2, "b", "2026-12-02T09:00:00Z", End::Failed);
    logs.run(3, "a", "2026-12-03T09:00:00Z", End::Failed);
    logs.run(4, "a", "2026-12-04T09:00:00Z", End::Open);
    logs.run(5, "b", "2026-12-05T09:00:00Z", End::Succeeded);
    let index = logs.snapshot();

    let first = index
        .list(&RunQuery {
            limit: Some(2),
            ..all()
        })
        .unwrap();
    assert_eq!((ids(&first), first.total), (vec![5, 4], 5));
    let second = index
        .list(&RunQuery {
            limit: Some(2),
            before: first.next,
            ..all()
        })
        .unwrap();
    assert_eq!(ids(&second), [3, 2]);
    let last = index
        .list(&RunQuery {
            limit: Some(2),
            before: second.next,
            ..all()
        })
        .unwrap();
    assert_eq!((ids(&last), last.next), (vec![1], None));
    // The cursor goes through text and back.
    let cursor: Cursor = first.next.unwrap().to_string().parse().unwrap();
    assert_eq!(Some(cursor), first.next);

    let failed_a = index
        .list(&RunQuery {
            procedure: Some("a".into()),
            statuses: vec![RunStatus::Failed, RunStatus::Running],
            ..all()
        })
        .unwrap();
    assert_eq!(ids(&failed_a), [4, 3]);
    let recent = index
        .list(&RunQuery {
            since: Some(ts("2026-12-04T00:00:00Z")),
            ..all()
        })
        .unwrap();
    assert_eq!((ids(&recent), recent.total), (vec![5, 4], 2));
}

#[test]
fn a_run_is_found_by_the_start_of_its_id() {
    let logs = Logs::new();
    let one = logs.run(1, "a", "2026-12-01T09:00:00Z", End::Succeeded);
    logs.run(2, "a", "2026-12-02T09:00:00Z", End::Succeeded);
    let index = logs.snapshot();
    let id = Ulid(1).to_string();
    assert_eq!(index.find(&id).unwrap(), one);
    assert_eq!(index.find(&id.to_lowercase()).unwrap(), one);
    assert_eq!(index.read(&id).unwrap().log.header.run_id, Ulid(1));
    assert!(matches!(index.find("0000"), Err(FindError::Ambiguous(_))));
    assert!(matches!(index.find("7ZZZ"), Err(FindError::NotFound(_))));
    assert!(matches!(index.find("00*"), Err(FindError::NotFound(_))));
    assert!(matches!(index.find(""), Err(FindError::NotFound(_))));
}

#[test]
fn a_log_that_cannot_be_read_is_reported_until_it_can() {
    let logs = Logs::new();
    let path = logs.run(1, "a", "2026-12-01T09:00:00Z", End::Succeeded);
    let good = fs::read_to_string(&path).unwrap();
    fs::write(&path, "not a log").unwrap();
    let mut index = logs.snapshot();
    assert_eq!(index.list(&all()).unwrap().total, 0);
    let bad = index.unreadable().unwrap();
    assert_eq!(bad.len(), 1);
    assert_eq!(bad[0].path, path);

    fs::write(&path, good).unwrap();
    let s = index.sync().unwrap();
    assert_eq!((s.runs, s.unreadable), (1, 0));
}

#[test]
fn a_run_whose_snapshot_is_gone_is_listed_without_a_status() {
    let logs = Logs::new();
    let path = logs.run(1, "a", "2026-12-01T09:00:00Z", End::Succeeded);
    fs::remove_dir_all(crate::runlog::sidecar_dir(&path)).unwrap();
    let index = logs.snapshot();
    let page = index.list(&all()).unwrap();
    assert_eq!(
        (page.runs[0].status, page.runs[0].title.clone()),
        (None, None)
    );
    // A status filter leaves it out.
    let succeeded = RunQuery {
        statuses: vec![RunStatus::Succeeded],
        ..all()
    };
    assert_eq!(index.list(&succeeded).unwrap().total, 0);
}

#[test]
fn the_daemons_writes_are_seen_by_readers_and_a_snapshot_writes_nothing() {
    let logs = Logs::new();
    logs.run(1, "a", "2026-12-01T09:00:00Z", End::Succeeded);
    let (mut index, _) = RunIndex::open(&logs.state, &logs.runs);
    let path = logs.run(2, "a", "2026-12-02T09:00:00Z", End::Open);
    index.update(&path);
    assert!(!index.take_behind());

    let reader = RunIndex::read_only(&logs.state, &logs.runs).unwrap();
    assert_eq!(ids(&reader.list(&all()).unwrap()), [2, 1]);
    drop(reader);
    drop(index);

    // Without a daemon: a new log is seen, the file stays as it was.
    let file = logs.state.join(INDEX_FILE);
    let before = fs::read(&file).unwrap();
    logs.run(3, "a", "2026-12-03T09:00:00Z", End::Succeeded);
    let snapshot = logs.snapshot();
    assert_eq!(ids(&snapshot.list(&all()).unwrap()), [3, 2, 1]);
    assert_eq!(fs::read(&file).unwrap(), before);
}

#[test]
fn an_update_of_a_deleted_log_removes_its_row() {
    let logs = Logs::new();
    let path = logs.run(1, "a", "2026-12-01T09:00:00Z", End::Succeeded);
    let mut index = logs.snapshot();
    fs::remove_file(&path).unwrap();
    index.update(&path);
    assert_eq!(index.list(&all()).unwrap().total, 0);
}

#[test]
fn infos_are_what_the_logs_say() {
    let logs = Logs::new();
    let a = logs.run(1, "a", "2026-12-01T09:00:00Z", End::Succeeded);
    let b = logs.run(2, "a", "2026-12-02T09:00:00Z", End::Open);
    logs.run(3, "b", "2026-12-03T09:00:00Z", End::Open);
    let index = logs.snapshot();
    let expected: Vec<RunInfo> = [a, b]
        .iter()
        .map(|p| RunInfo::from_log(&store::read(p).unwrap().log))
        .collect();
    assert_eq!(index.infos("a").unwrap(), expected);
    let open: Vec<u128> = index
        .open_runs()
        .unwrap()
        .iter()
        .map(|p| store::read(p).unwrap().log.header.run_id.0)
        .collect();
    assert_eq!(open, [2, 3]);
}

#[test]
fn expired_keeps_the_log_the_scheduler_counts_from() {
    let logs = Logs::new();
    let first = logs.scheduled(1, "a", "2025-01-01T09:00:00Z", End::Succeeded);
    logs.scheduled(2, "a", "2025-01-02T09:00:00Z", End::Succeeded);
    // A manual run after them is the newest; it accounts for no occurrence.
    logs.run(3, "a", "2025-01-03T09:00:00Z", End::Succeeded);
    let index = logs.snapshot();
    assert_eq!(index.expired(ts("2026-01-01T00:00:00Z")).unwrap(), [first]);
}

#[test]
fn expired_keeps_open_runs_and_each_procedures_newest_ended_run() {
    let logs = Logs::new();
    let old_a = logs.run(1, "a", "2025-01-01T09:00:00Z", End::Succeeded);
    logs.run(2, "a", "2025-02-01T09:00:00Z", End::Open);
    logs.run(3, "a", "2025-03-01T09:00:00Z", End::Failed);
    let old_b = logs.run(4, "b", "2025-01-01T09:00:00Z", End::Succeeded);
    logs.run(5, "b", "2026-12-01T09:00:00Z", End::Succeeded);
    logs.run(6, "c", "2025-01-01T09:00:00Z", End::Succeeded);
    let index = logs.snapshot();
    // Run 3 is old, but a's newest ended run; c has only one.
    assert_eq!(
        index.expired(ts("2026-01-01T00:00:00Z")).unwrap(),
        [old_a, old_b]
    );
    assert_eq!(
        index.procedures().unwrap(),
        [
            ("a".to_string(), Some("Title of a".to_string())),
            ("b".to_string(), Some("Title of b".to_string())),
            ("c".to_string(), Some("Title of c".to_string())),
        ]
    );
}

#[test]
fn prune_deletes_old_ended_runs_with_their_folders() {
    use super::retention::{Pruned, prune};
    let logs = Logs::new();
    let old = logs.run(1, "a", "2025-01-01T09:00:00Z", End::Succeeded);
    let open = logs.run(2, "a", "2025-02-01T09:00:00Z", End::Open);
    let newest = logs.run(3, "a", "2025-03-01T09:00:00Z", End::Failed);
    let only_b = logs.run(4, "b", "2025-01-01T09:00:00Z", End::Succeeded);
    let recent = logs.run(5, "c", "2026-11-30T09:00:00Z", End::Succeeded);
    let old_c = logs.run(6, "c", "2025-06-01T09:00:00Z", End::Succeeded);
    let (mut index, _) = RunIndex::open(&logs.state, &logs.runs);
    let now = ts("2026-12-01T00:00:00Z");

    assert_eq!(
        prune(&mut index, 0, now),
        Pruned::default(),
        "0 keeps every run"
    );
    let done = prune(&mut index, 365, now);
    assert_eq!(
        done,
        Pruned {
            deleted: 2,
            problems: vec![]
        }
    );
    for gone in [&old, &old_c] {
        assert!(!gone.exists() && !crate::runlog::sidecar_dir(gone).exists());
    }
    for kept in [&open, &newest, &only_b, &recent] {
        assert!(kept.is_file());
    }
    assert_eq!(index.list(&all()).unwrap().total, 4);
    // The index was kept up to date: a sync finds nothing to do.
    let s = index.sync().unwrap();
    assert_eq!((s.read, s.removed), (0, 0));

    // c's 2025 folder went with its last run; a's stays.
    assert!(!logs.runs.join("c").join("2025").exists());
    assert!(logs.runs.join("c").join("2026").is_dir());
    assert!(logs.runs.join("a").join("2025").is_dir());
}

//! The run index: one row per run log, in `.thymbra/index.sqlite` (ADR-006,
//! ADR-014). It is a cache: the run logs stay the truth, and the index is
//! rebuilt from them when it is missing, unreadable or of another version.
//!
//! Each row holds what a run list shows ([`RunView`]) and what the scheduler
//! needs ([`RunInfo`]), with the log file's size and modification time.
//! [`RunIndex::sync`] compares those with the files and reads only the logs
//! that changed, so a list of thousands of runs never reads thousands of
//! files.
//!
//! Only the daemon writes the file: it opens it with [`RunIndex::open`] and
//! updates a run's row after each write to its log ([`RunIndex::update`]).
//! Its read-only requests open the file with [`RunIndex::read_only`]. A CLI
//! without a daemon takes a copy in memory with [`RunIndex::snapshot`] and
//! brings that up to date, writing nothing (ADR-017).

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags, Row, params, params_from_iter};
use ulid::Ulid;

use crate::run::RunStatus;
use crate::runlog::parse_file_name;
use crate::runlog::store::{self, LogFile, StoredRun, Unreadable};
use crate::scheduler::{RunInfo, RunPhase};
use crate::views::{self, FindError, RunView, Waiting};

/// The index file, in the workspace's state folder (`.thymbra/`).
pub const INDEX_FILE: &str = "index.sqlite";

/// The layout of the tables. A file with another version is rebuilt.
const VERSION: i64 = 1;

/// Runs a list gives when no limit is asked for.
pub const DEFAULT_LIMIT: usize = 50;

const SCHEMA: &str = "
CREATE TABLE runs (
    path TEXT PRIMARY KEY,      -- below runs/, with '/'
    size INTEGER NOT NULL,
    mtime INTEGER NOT NULL,     -- ns since the Unix epoch
    run_id TEXT NOT NULL,
    procedure_id TEXT NOT NULL,
    created INTEGER NOT NULL,   -- ms, from the file name
    trigger TEXT NOT NULL,
    scheduled_for TEXT NOT NULL,
    phase TEXT NOT NULL,        -- pending, active or ended
    covers TEXT,
    covers_ms INTEGER,          -- ms of covers, for comparing them
    status TEXT,                -- NULL: the state cannot be computed
    title TEXT,
    started_at TEXT,
    ended_at TEXT,
    ended INTEGER,              -- ms of ended_at
    waiting TEXT NOT NULL       -- JSON
);
CREATE INDEX runs_by_time ON runs (created, run_id);
CREATE INDEX runs_by_procedure ON runs (procedure_id, created, run_id);
CREATE INDEX runs_by_status ON runs (status);
CREATE INDEX runs_by_id ON runs (run_id);
CREATE TABLE unreadable (
    path TEXT PRIMARY KEY,
    size INTEGER NOT NULL,
    mtime INTEGER NOT NULL,
    message TEXT NOT NULL
);
";

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("the run index: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("the run index has version {found}, not {VERSION}")]
    Version { found: i64 },
    #[error("the run index: a row cannot be read: {0}")]
    Row(String),
}

pub type Result<T> = std::result::Result<T, IndexError>;

/// What [`RunIndex::sync`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Synced {
    /// Logs read again: new or changed since the last sync.
    pub read: usize,
    /// Rows removed: their file is gone.
    pub removed: usize,
    /// Runs in the index afterwards, and files that cannot be read.
    pub runs: usize,
    pub unreadable: usize,
}

/// Which runs a list gives.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunQuery {
    pub procedure: Option<String>,
    /// Any of these; empty: any status, including runs whose state cannot
    /// be computed.
    pub statuses: Vec<RunStatus>,
    /// Only runs created at or after this.
    pub since: Option<Timestamp>,
    /// Only runs older than this (the `next` of the page before).
    pub before: Option<Cursor>,
    /// At most this many; `None`: all.
    pub limit: Option<usize>,
}

/// One page of runs, newest first.
#[derive(Debug, Clone)]
pub struct RunPage {
    pub runs: Vec<RunView>,
    /// Runs the query matches, on every page together.
    pub total: usize,
    /// Where the next page starts; `None`: this is the last one.
    pub next: Option<Cursor>,
}

/// A place in the newest-first order: the run a page ended with. Written as
/// `<created ms>.<run id>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    created: i64,
    run_id: Ulid,
}

impl std::fmt::Display for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.created, self.run_id)
    }
}

impl std::str::FromStr for Cursor {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Cursor, String> {
        let bad = || format!("`{s}` is not a page cursor");
        let (created, id) = s.split_once('.').ok_or_else(bad)?;
        Ok(Cursor {
            created: created.parse().map_err(|_| bad())?,
            run_id: Ulid::from_string(id).map_err(|_| bad())?,
        })
    }
}

/// The run index over the logs in `runs_dir`.
pub struct RunIndex {
    conn: Connection,
    runs_dir: PathBuf,
    /// A write failed: the index may be behind the files until the next
    /// [`RunIndex::sync`].
    behind: bool,
}

impl std::fmt::Debug for RunIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunIndex")
            .field("runs_dir", &self.runs_dir)
            .field("behind", &self.behind)
            .finish_non_exhaustive()
    }
}

impl RunIndex {
    /// The daemon's index: the file in `state_dir`, made up to date with the
    /// logs. A file that cannot be opened, has another version or fails
    /// while it is brought up to date is deleted and built again; the
    /// second value says why. If even that fails, the index lives in memory
    /// for this daemon only.
    pub fn open(state_dir: &Path, runs_dir: &Path) -> (RunIndex, Option<String>) {
        let file = state_dir.join(INDEX_FILE);
        let first = Self::open_file(&file, runs_dir).and_then(|mut index| {
            index.sync()?;
            Ok(index)
        });
        let why = match first {
            Ok(index) => return (index, None),
            Err(e) => e.to_string(),
        };
        remove_files(&file);
        let second = Self::open_file(&file, runs_dir).and_then(|mut index| {
            index.sync()?;
            Ok(index)
        });
        match second {
            Ok(index) => (index, Some(format!("{why}; it was built again"))),
            Err(e) => {
                let mut index = Self::in_memory(runs_dir);
                // The logs are read even so; a failure here leaves rows out.
                let _ = index.sync();
                let why = format!("{why}; {e}; it is kept in memory until the daemon stops");
                (index, Some(why))
            }
        }
    }

    /// The file, for reading only: the daemon keeps it up to date.
    pub fn read_only(state_dir: &Path, runs_dir: &Path) -> Result<RunIndex> {
        let conn = Connection::open_with_flags(
            state_dir.join(INDEX_FILE),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let found: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if found != VERSION {
            return Err(IndexError::Version { found });
        }
        check_tables(&conn)?;
        Ok(RunIndex {
            conn,
            runs_dir: runs_dir.to_path_buf(),
            behind: false,
        })
    }

    /// For a CLI without a daemon: a copy of the file in memory (none, if
    /// it cannot be read), brought up to date with the logs. Nothing is
    /// written to disk.
    pub fn snapshot(state_dir: &Path, runs_dir: &Path) -> RunIndex {
        let mut index = Self::copy(&state_dir.join(INDEX_FILE), runs_dir)
            .unwrap_or_else(|_| Self::in_memory(runs_dir));
        if index.sync().is_err() {
            index = Self::in_memory(runs_dir);
            let _ = index.sync();
        }
        index
    }

    fn open_file(file: &Path, runs_dir: &Path) -> Result<RunIndex> {
        let conn = Connection::open(file)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        // One writer and readers at the same time; a cache needs no sync to
        // disk on each write.
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let found: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        match found {
            0 => create_schema(&conn)?,
            VERSION => check_tables(&conn)?,
            found => return Err(IndexError::Version { found }),
        }
        Ok(RunIndex {
            conn,
            runs_dir: runs_dir.to_path_buf(),
            behind: false,
        })
    }

    fn copy(file: &Path, runs_dir: &Path) -> Result<RunIndex> {
        if !file.exists() {
            return Err(IndexError::Row("no index file".into()));
        }
        let src = Connection::open_with_flags(
            file,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let found: i64 = src.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if found != VERSION {
            return Err(IndexError::Version { found });
        }
        let mut conn = Connection::open_in_memory()?;
        rusqlite::backup::Backup::new(&src, &mut conn)?.run_to_completion(
            1000,
            Duration::ZERO,
            None,
        )?;
        check_tables(&conn)?;
        Ok(RunIndex {
            conn,
            runs_dir: runs_dir.to_path_buf(),
            behind: false,
        })
    }

    fn in_memory(runs_dir: &Path) -> RunIndex {
        let conn = Connection::open_in_memory().expect("SQLite opens a database in memory");
        create_schema(&conn).expect("the schema fits a new database");
        RunIndex {
            conn,
            runs_dir: runs_dir.to_path_buf(),
            behind: false,
        }
    }

    /// Brings the index up to date with the files: new and changed logs are
    /// read (several at a time), rows of files that are gone are removed.
    pub fn sync(&mut self) -> Result<Synced> {
        let files = store::files(&self.runs_dir, None);
        let mut known: HashMap<String, (i64, i64)> = HashMap::new();
        for table in ["runs", "unreadable"] {
            let mut st = self
                .conn
                .prepare(&format!("SELECT path, size, mtime FROM {table}"))?;
            let rows = st.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, (r.get::<_, i64>(1)?, r.get(2)?)))
            })?;
            for row in rows {
                let (path, stat) = row?;
                known.insert(path, stat);
            }
        }
        let mut changed = Vec::new();
        for f in files {
            let rel = self.relative(&f.path);
            match known.remove(&rel) {
                Some(stat) if stat == (size_of(&f), f.mtime) => {}
                _ => changed.push(f),
            }
        }
        let entries = read_all(&changed);
        let tx = self.conn.transaction()?;
        for path in known.keys() {
            tx.execute("DELETE FROM runs WHERE path = ?1", [path])?;
            tx.execute("DELETE FROM unreadable WHERE path = ?1", [path])?;
        }
        for (file, entry) in changed.iter().zip(&entries) {
            put(&tx, &relative(&self.runs_dir, &file.path), file, entry)?;
        }
        tx.commit()?;
        self.behind = false;
        let count = |table: &str| -> Result<usize> {
            Ok(self
                .conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
                    r.get::<_, i64>(0)
                })? as usize)
        };
        Ok(Synced {
            read: changed.len(),
            removed: known.len(),
            runs: count("runs")?,
            unreadable: count("unreadable")?,
        })
    }

    /// Empties the index and reads every log again.
    pub fn rebuild(&mut self) -> Result<Synced> {
        self.conn
            .execute_batch("DELETE FROM runs; DELETE FROM unreadable;")?;
        self.sync()
    }

    /// Reads one log again after a write to it, or removes its row if the
    /// file is gone. A failure is not returned: the index is marked as
    /// behind, and [`RunIndex::take_behind`] tells the daemon to sync.
    pub fn update(&mut self, path: &Path) {
        let rel = self.relative(path);
        let result = match store::stat(path) {
            Err(_) => self.remove_rel(&rel),
            Ok(file) => {
                let entry = read_entry(&file.path);
                put(&self.conn, &rel, &file, &entry)
            }
        };
        if result.is_err() {
            self.behind = true;
        }
    }

    /// Removes the row of a log that was deleted.
    pub fn remove(&mut self, path: &Path) {
        let rel = self.relative(path);
        if self.remove_rel(&rel).is_err() {
            self.behind = true;
        }
    }

    fn remove_rel(&self, rel: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM runs WHERE path = ?1", [rel])?;
        self.conn
            .execute("DELETE FROM unreadable WHERE path = ?1", [rel])?;
        Ok(())
    }

    /// Whether a write failed since the last sync; resets it.
    pub fn take_behind(&mut self) -> bool {
        std::mem::take(&mut self.behind)
    }

    /// The runs `q` asks for, newest first.
    pub fn list(&self, q: &RunQuery) -> Result<RunPage> {
        let mut filter = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        if let Some(p) = &q.procedure {
            filter.push("procedure_id = ?".to_string());
            values.push(Value::Text(p.clone()));
        }
        if !q.statuses.is_empty() {
            let marks = vec!["?"; q.statuses.len()].join(", ");
            filter.push(format!("status IN ({marks})"));
            values.extend(q.statuses.iter().map(|s| Value::Text(s.as_str().into())));
        }
        if let Some(since) = q.since {
            filter.push("created >= ?".into());
            values.push(Value::Integer(since.as_millisecond()));
        }
        let total: i64 = self.conn.query_row(
            &format!("SELECT COUNT(*) FROM runs{}", where_clause(&filter)),
            params_from_iter(&values),
            |r| r.get(0),
        )?;
        if let Some(c) = q.before {
            filter.push("(created, run_id) < (?, ?)".into());
            values.push(Value::Integer(c.created));
            values.push(Value::Text(c.run_id.to_string()));
        }
        // One more than asked for tells whether there is a next page.
        let limit = q.limit.map_or(-1, |n| n as i64 + 1);
        values.push(Value::Integer(limit));
        let sql = format!(
            "SELECT {COLUMNS} FROM runs{} ORDER BY created DESC, run_id DESC LIMIT ?",
            where_clause(&filter)
        );
        let mut st = self.conn.prepare(&sql)?;
        let mut runs = Vec::new();
        for row in st.query_map(params_from_iter(&values), |r| Ok(self.view(r)))? {
            runs.push(row??);
        }
        let next = match q.limit {
            Some(n) if runs.len() > n => {
                runs.truncate(n);
                runs.last().map(|v| Cursor {
                    created: v.created.map_or(0, |t| t.as_millisecond()),
                    run_id: v.run_id,
                })
            }
            _ => None,
        };
        Ok(RunPage {
            runs,
            total: total as usize,
            next,
        })
    }

    /// The log of the run whose id is `query` or starts with it (case does
    /// not matter), like a short git commit id.
    pub fn find(&self, query: &str) -> std::result::Result<PathBuf, FindError> {
        let q = query.trim().to_ascii_uppercase();
        if q.is_empty() || !q.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(FindError::NotFound(query.into()));
        }
        let hits: Vec<String> = self
            .conn
            .prepare("SELECT path FROM runs WHERE run_id GLOB ?1 LIMIT 2")
            .and_then(|mut st| {
                st.query_map([format!("{q}*")], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()
            })
            .map_err(|_| FindError::NotFound(query.into()))?;
        match hits.as_slice() {
            [one] => Ok(self.absolute(one)),
            [] => Err(FindError::NotFound(query.into())),
            _ => Err(FindError::Ambiguous(query.into())),
        }
    }

    /// One run log, read from its file, by the run's id or the start of it.
    pub fn read(&self, query: &str) -> std::result::Result<StoredRun, FindError> {
        let path = self.find(query)?;
        store::read(&path).map_err(|_| FindError::NotFound(query.into()))
    }

    /// What the scheduler needs of each run of `procedure`, oldest first.
    pub fn infos(&self, procedure: &str) -> Result<Vec<RunInfo>> {
        let mut st = self.conn.prepare(
            "SELECT run_id, trigger, scheduled_for, phase, covers FROM runs
             WHERE procedure_id = ?1 ORDER BY created, run_id",
        )?;
        let rows = st.query_map([procedure], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, trigger, scheduled_for, phase, covers) = row?;
            out.push(RunInfo {
                run_id: parse_id(&id)?,
                trigger: from_text(&trigger)?,
                scheduled_for: parse_time(&scheduled_for)?,
                phase: parse_phase(&phase)?,
                covers: covers.as_deref().map(parse_time).transpose()?,
            });
        }
        Ok(out)
    }

    /// The logs of runs that have not ended, oldest first.
    pub fn open_runs(&self) -> Result<Vec<PathBuf>> {
        self.paths(
            "SELECT path FROM runs WHERE phase != 'ended' ORDER BY created, run_id",
            [],
        )
    }

    /// The logs that cannot be read, and why.
    pub fn unreadable(&self) -> Result<Vec<Unreadable>> {
        let mut st = self
            .conn
            .prepare("SELECT path, message FROM unreadable ORDER BY path")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (path, message) = row?;
            out.push(Unreadable {
                path: self.absolute(&path),
                message,
            });
        }
        Ok(out)
    }

    /// The procedures that have runs, each with the title in its newest
    /// run's snapshot (`None` if that cannot be read), by id.
    pub fn procedures(&self) -> Result<Vec<(String, Option<String>)>> {
        let mut st = self.conn.prepare(
            "SELECT procedure_id, title FROM runs r
             WHERE NOT EXISTS (SELECT 1 FROM runs n WHERE n.procedure_id = r.procedure_id
                               AND (n.created, n.run_id) > (r.created, r.run_id))
             ORDER BY procedure_id",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The logs of ended runs that ended before `cutoff` (or, without an
    /// end time, were created before it), oldest first. Two logs of each
    /// procedure are kept, however old: its newest ended run, which shows
    /// when it last ran, and the log with the latest occurrence it accounts
    /// for (`covers`), from which the scheduler counts missed occurrences
    /// (ADR-001). That one is often the same log, but not after a manual run.
    pub fn expired(&self, cutoff: Timestamp) -> Result<Vec<PathBuf>> {
        self.paths(
            "SELECT path FROM runs r
             WHERE phase = 'ended' AND COALESCE(ended, created) < ?1
               AND EXISTS (SELECT 1 FROM runs n WHERE n.procedure_id = r.procedure_id
                           AND n.phase = 'ended'
                           AND (n.created, n.run_id) > (r.created, r.run_id))
               AND (r.covers_ms IS NULL
                    OR EXISTS (SELECT 1 FROM runs n WHERE n.procedure_id = r.procedure_id
                               AND (n.covers_ms, n.created, n.run_id)
                                   > (r.covers_ms, r.created, r.run_id)))
             ORDER BY created, run_id",
            [cutoff.as_millisecond()],
        )
    }

    fn paths(&self, sql: &str, p: impl rusqlite::Params) -> Result<Vec<PathBuf>> {
        let mut st = self.conn.prepare(sql)?;
        let rows = st.query_map(p, |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(self.absolute(&row?));
        }
        Ok(out)
    }

    /// A row of [`COLUMNS`] as a run list shows it.
    fn view(&self, r: &Row<'_>) -> Result<RunView> {
        let text = |i: usize| -> rusqlite::Result<Option<String>> { r.get(i) };
        let time = |i: usize| -> Result<Option<Timestamp>> {
            text(i)?.as_deref().map(parse_time).transpose()
        };
        let waiting: String = r.get(10)?;
        Ok(RunView {
            run_id: parse_id(&r.get::<_, String>(1)?)?,
            procedure_id: r.get(2)?,
            trigger: from_text(&r.get::<_, String>(4)?)?,
            scheduled_for: parse_time(&r.get::<_, String>(5)?)?,
            created: Timestamp::from_millisecond(r.get(3)?).ok(),
            status: text(6)?.as_deref().map(parse_status).transpose()?,
            path: self.absolute(&r.get::<_, String>(0)?),
            title: text(7)?,
            started_at: time(8)?,
            ended_at: time(9)?,
            waiting: serde_json::from_str::<Vec<Waiting>>(&waiting)
                .map_err(|e| IndexError::Row(e.to_string()))?,
        })
    }

    fn relative(&self, path: &Path) -> String {
        relative(&self.runs_dir, path)
    }

    fn absolute(&self, rel: &str) -> PathBuf {
        let mut path = self.runs_dir.clone();
        path.extend(rel.split('/'));
        path
    }
}

/// The columns [`RunIndex::view`] reads, in its order.
const COLUMNS: &str = "path, run_id, procedure_id, created, trigger, scheduled_for, status, title, started_at, ended_at, waiting";

fn create_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    conn.pragma_update(None, "user_version", VERSION)?;
    Ok(())
}

/// The tables have every column this version writes: an index of the same
/// version but written by a build before a change (while developing) is
/// built again rather than failing on each write.
fn check_tables(conn: &Connection) -> Result<()> {
    conn.prepare(
        "SELECT path, size, mtime, run_id, procedure_id, created, trigger, scheduled_for,
                phase, covers, covers_ms, status, title, started_at, ended_at, ended, waiting
         FROM runs LIMIT 0",
    )?;
    conn.prepare("SELECT path, size, mtime, message FROM unreadable LIMIT 0")?;
    Ok(())
}

fn where_clause(filter: &[String]) -> String {
    if filter.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", filter.join(" AND "))
    }
}

/// `path` below `runs_dir`, with `/` between its parts.
fn relative(runs_dir: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(runs_dir).unwrap_or(path);
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// The index file and SQLite's files beside it.
fn remove_files(file: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut name = file.as_os_str().to_owned();
        name.push(suffix);
        let _ = fs::remove_file(PathBuf::from(name));
    }
}

/// A log as the index keeps it.
enum Entry {
    Run(Box<(RunView, RunInfo)>),
    Unreadable(String),
}

fn read_entry(path: &Path) -> Entry {
    match store::read(path) {
        Err(u) => Entry::Unreadable(u.message),
        Ok(stored) => {
            let info = RunInfo::from_log(&stored.log);
            Entry::Run(Box::new((views::run_view(&stored), info)))
        }
    }
}

/// Reads `files`, a share of them on each of a few threads.
fn read_all(files: &[LogFile]) -> Vec<Entry> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    if files.len() < 16 || threads == 1 {
        return files.iter().map(|f| read_entry(&f.path)).collect();
    }
    let chunk = files.len().div_ceil(threads);
    std::thread::scope(|s| {
        let parts: Vec<_> = files
            .chunks(chunk)
            .map(|part| {
                s.spawn(move || part.iter().map(|f| read_entry(&f.path)).collect::<Vec<_>>())
            })
            .collect();
        parts
            .into_iter()
            .flat_map(|p| p.join().expect("reading a log does not panic"))
            .collect()
    })
}

/// Writes the row of one log, in whichever table fits it now.
fn put(conn: &Connection, rel: &str, file: &LogFile, entry: &Entry) -> Result<()> {
    conn.execute("DELETE FROM runs WHERE path = ?1", [rel])?;
    conn.execute("DELETE FROM unreadable WHERE path = ?1", [rel])?;
    let (view, info) = match entry {
        Entry::Unreadable(message) => {
            conn.execute(
                "INSERT INTO unreadable (path, size, mtime, message) VALUES (?1, ?2, ?3, ?4)",
                params![rel, size_of(file), file.mtime, message],
            )?;
            return Ok(());
        }
        Entry::Run(run) => (&run.0, &run.1),
    };
    // The file name's time; a log is only listed with a name that has one.
    let created = file
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(parse_file_name)
        .map_or(0, |(t, _)| t.as_millisecond());
    let waiting =
        serde_json::to_string(&view.waiting).map_err(|e| IndexError::Row(e.to_string()))?;
    conn.execute(
        "INSERT INTO runs (path, size, mtime, run_id, procedure_id, created, trigger,
             scheduled_for, phase, covers, covers_ms, status, title, started_at, ended_at,
             ended, waiting)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            rel,
            size_of(file),
            file.mtime,
            view.run_id.to_string(),
            view.procedure_id,
            created,
            to_text(&view.trigger),
            view.scheduled_for.to_string(),
            phase_text(info.phase),
            info.covers.map(|t| t.to_string()),
            info.covers.map(|t| t.as_millisecond()),
            view.status.map(RunStatus::as_str),
            view.title,
            view.started_at.map(|t| t.to_string()),
            view.ended_at.map(|t| t.to_string()),
            view.ended_at.map(|t| t.as_millisecond()),
            waiting,
        ],
    )?;
    Ok(())
}

/// A file's size as SQLite keeps integers.
fn size_of(file: &LogFile) -> i64 {
    i64::try_from(file.size).unwrap_or(i64::MAX)
}

/// A unit enum as its serde name, such as `schedule` or `active`.
fn to_text<T: serde::Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => s,
        other => format!("{other:?}"),
    }
}

fn from_text<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(s.into()))
        .map_err(|e| IndexError::Row(format!("`{s}`: {e}")))
}

fn parse_time(s: &str) -> Result<Timestamp> {
    s.parse()
        .map_err(|e| IndexError::Row(format!("`{s}`: {e}")))
}

fn parse_id(s: &str) -> Result<Ulid> {
    Ulid::from_string(s).map_err(|e| IndexError::Row(format!("`{s}`: {e}")))
}

/// A run's phase in the index.
fn phase_text(phase: RunPhase) -> &'static str {
    match phase {
        RunPhase::Pending => "pending",
        RunPhase::Active => "active",
        RunPhase::Ended => "ended",
    }
}

fn parse_phase(s: &str) -> Result<RunPhase> {
    match s {
        "pending" => Ok(RunPhase::Pending),
        "active" => Ok(RunPhase::Active),
        "ended" => Ok(RunPhase::Ended),
        _ => Err(IndexError::Row(format!("`{s}` is not a run phase"))),
    }
}

fn parse_status(s: &str) -> Result<RunStatus> {
    s.parse()
        .map_err(|_| IndexError::Row(format!("`{s}` is not a run status")))
}

pub mod retention;

#[cfg(test)]
mod tests;

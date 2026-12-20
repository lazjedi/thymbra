//! The daemon's log, `.thymbra/daemon.log` (`docs/spec/interfaces.md`,
//! *Daemon log*): the daemon writes it itself, one line per message with
//! its UTC time first, and keeps it under the user's size limit
//! (`daemon_log_mb` in `settings.toml`): a line that would take the file over
//! it first turns the file into `daemon.log.1`, in place of the older one. So
//! the log takes at most twice the limit on disk.
//!
//! The programs that start the daemon still send its standard error to
//! `daemon.log`, for what comes before the log is open. The daemon writes
//! each line to its standard error too, unless that is the log file itself,
//! so no line shows twice there.
//!
//! `thymbra daemon log` reads it with [`tail`] and [`after`], and empties it
//! with [`clear`]; nothing here needs the daemon.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use jiff::Timestamp;
use thymbra_core::settings::{MIN_LOG_MB, UserSettings};

pub const LOG_FILE: &str = "daemon.log";
pub const OLD_LOG_FILE: &str = "daemon.log.1";

const MB: u64 = 1024 * 1024;

/// The log file of a daemon, and where its size limit comes from.
#[derive(Debug)]
pub struct LogFile {
    path: PathBuf,
    old: PathBuf,
    /// The user's `settings.toml`; `None`: the default limit.
    settings: Option<PathBuf>,
    file: Option<File>,
}

impl LogFile {
    /// The log in `state_dir` (`.thymbra/`). Nothing is opened yet.
    pub fn new(state_dir: &Path, settings: Option<PathBuf>) -> LogFile {
        LogFile {
            path: state_dir.join(LOG_FILE),
            old: state_dir.join(OLD_LOG_FILE),
            settings,
            file: None,
        }
    }

    /// Appends `line` and a line break, turning the file into the older one
    /// first if `line` would take it over the limit. The file is opened
    /// again when it was moved away.
    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        let len = line.len() as u64 + 1;
        let size = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        // Below the smallest limit the settings need not be read.
        if size > 0 && size + len > MIN_LOG_MB as u64 * MB && size + len > self.limit() {
            self.file = None;
            rotate(&self.path, &self.old)?;
        }
        if self.file.is_none() || !self.path.exists() {
            self.file = Some(open_append(&self.path)?);
        }
        let file = self.file.as_mut().expect("opened above");
        file.write_all(format!("{line}\n").as_bytes())
    }

    /// The limit in bytes; an unreadable `settings.toml` gives the default,
    /// as for notifications.
    fn limit(&self) -> u64 {
        let settings = self
            .settings
            .as_deref()
            .and_then(|p| UserSettings::load(p).ok())
            .unwrap_or_default();
        settings.daemon_log_mb as u64 * MB
    }
}

/// Appends, creating the file. On Windows the file may be renamed or
/// emptied while it is open: Rust opens files with `FILE_SHARE_DELETE`.
fn open_append(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

/// `daemon.log` becomes `daemon.log.1`, in place of the older one, which
/// another program (the one that started the daemon) may hold open.
fn rotate(path: &Path, old: &Path) -> io::Result<()> {
    match std::fs::remove_file(old) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::rename(path, old)
}

/// The log this daemon process writes once [`start`] has run, and whether
/// its lines also go to the standard error.
static LOG: Mutex<Option<(LogFile, bool)>> = Mutex::new(None);

/// Makes [`write`] use `log` from now on, and logs a panic there too, as the
/// standard error may be a file that was moved away.
pub fn start(log: LogFile) {
    let echo = !stderr_is(&log.path) && !stderr_is(&log.old);
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some((log, echo));
    std::panic::set_hook(Box::new(|info| write(&format!("panic: {info}"))));
}

/// Whether the standard error is the file at `path`.
fn stderr_is(path: &Path) -> bool {
    match (
        same_file::Handle::stderr(),
        same_file::Handle::from_path(path),
    ) {
        (Ok(err), Ok(file)) => err == file,
        _ => false,
    }
}

/// Writes `message` with the time now: to the log once [`start`] has run,
/// and to the standard error unless that is the log. A message of several
/// lines keeps its line breaks.
pub fn write(message: &str) {
    let line = format!("{} {message}", Timestamp::now());
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let echo = match log.as_mut() {
        Some((f, echo)) => match f.write_line(&line) {
            Ok(()) => *echo,
            Err(e) => {
                eprintln!("cannot write the daemon log: {e}");
                true
            }
        },
        None => true,
    };
    if echo {
        eprintln!("{line}");
    }
}

/// The last lines of the log, for `thymbra daemon log`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tail {
    /// Oldest first; `daemon.log.1`'s before `daemon.log`'s.
    pub lines: Vec<String>,
    /// Whether older lines are left.
    pub more: bool,
    /// Where the log ends now, for [`after`].
    pub cursor: Cursor,
    /// Both files' bytes.
    pub size: u64,
}

/// Where a reader stopped: the end of the last whole line of `daemon.log`,
/// and what `daemon.log.1` was then. When `daemon.log.1` is no longer the
/// same, the log was turned over or emptied since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub offset: u64,
    old_len: u64,
    old_mtime: u128,
}

impl std::fmt::Display for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.offset, self.old_len, self.old_mtime)
    }
}

impl std::str::FromStr for Cursor {
    type Err = String;

    fn from_str(s: &str) -> Result<Cursor, String> {
        let bad = || format!("`{s}` is not a cursor from `thymbra daemon log --json`");
        let mut parts = s.split('.');
        let mut next = || parts.next().ok_or_else(bad);
        let offset = next()?.parse().map_err(|_| bad())?;
        let old_len = next()?.parse().map_err(|_| bad())?;
        let old_mtime = next()?.parse().map_err(|_| bad())?;
        if parts.next().is_some() {
            return Err(bad());
        }
        Ok(Cursor {
            offset,
            old_len,
            old_mtime,
        })
    }
}

/// `daemon.log.1`'s length and modification time, `0` when there is none.
fn old_marks(old: &Path) -> (u64, u128) {
    match std::fs::metadata(old) {
        Ok(m) => (
            m.len(),
            m.modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos()),
        ),
        Err(_) => (0, 0),
    }
}

fn len_of(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

/// The last `n` lines of the log in `state_dir`; none when there is no log.
pub fn tail(state_dir: &Path, n: usize) -> io::Result<Tail> {
    let path = state_dir.join(LOG_FILE);
    let old = state_dir.join(OLD_LOG_FILE);
    let (old_len, old_mtime) = old_marks(&old);
    let (mut lines, offset, mut more) = last_lines(&path, n)?;
    if lines.len() < n {
        let (mut older, _, older_more) = last_lines(&old, n - lines.len())?;
        older.append(&mut lines);
        lines = older;
        more = older_more;
    } else if !more {
        more = old_len > 0;
    }
    Ok(Tail {
        lines,
        more,
        cursor: Cursor {
            offset,
            old_len,
            old_mtime,
        },
        size: len_of(&path) + old_len,
    })
}

/// The whole lines written after `cursor`, and the cursor after them; `None`
/// when the log was turned over or emptied since, and should be read again
/// with [`tail`].
pub fn after(state_dir: &Path, cursor: Cursor) -> io::Result<Option<(Vec<String>, Cursor)>> {
    let path = state_dir.join(LOG_FILE);
    let (old_len, old_mtime) = old_marks(&state_dir.join(OLD_LOG_FILE));
    let len = len_of(&path);
    if (old_len, old_mtime) != (cursor.old_len, cursor.old_mtime) || len < cursor.offset {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    if len > cursor.offset {
        let mut f = File::open(&path)?;
        f.seek(SeekFrom::Start(cursor.offset))?;
        f.take(len - cursor.offset).read_to_end(&mut bytes)?;
    }
    // A line still being written waits for the next read.
    let whole = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let lines = split_lines(&bytes[..whole]);
    Ok(Some((
        lines,
        Cursor {
            offset: cursor.offset + whole as u64,
            ..cursor
        },
    )))
}

/// Empties `daemon.log` and removes `daemon.log.1`. A running daemon goes on
/// writing at the start of the empty file: it appends.
pub fn clear(state_dir: &Path) -> io::Result<()> {
    let path = state_dir.join(LOG_FILE);
    match OpenOptions::new().write(true).open(&path) {
        Ok(f) => f.set_len(0)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    match std::fs::remove_file(state_dir.join(OLD_LOG_FILE)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// The last `n` whole lines of `path`, where they end, and whether lines are
/// left before them. Reads from the end, a block at a time, so a large file
/// is not read whole.
fn last_lines(path: &Path, n: usize) -> io::Result<(Vec<String>, u64, bool)> {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), 0, false)),
        Err(e) => return Err(e),
    };
    let len = f.metadata()?.len();
    const BLOCK: u64 = 64 * 1024;
    // `buf` holds the file from `start` to `len`.
    let mut buf: Vec<u8> = Vec::new();
    let mut start = len;
    let end = loop {
        // The end of the last whole line; a line still being written waits.
        let end = buf.iter().rposition(|b| *b == b'\n').map(|i| i + 1);
        if let Some(end) = end {
            // Line breaks before `end`: n of them start the n lines, unless
            // the file's start does.
            let breaks = buf[..end - 1].iter().filter(|b| **b == b'\n').count();
            if breaks >= n || start == 0 {
                break end;
            }
        } else if start == 0 {
            break 0;
        }
        let from = start.saturating_sub(BLOCK);
        let mut block = vec![0; (start - from) as usize];
        f.seek(SeekFrom::Start(from))?;
        f.read_exact(&mut block)?;
        block.append(&mut buf);
        buf = block;
        start = from;
    };
    // When the file was not read from its start, the first line may be cut;
    // there are more than `n` lines then, so it is left out.
    let mut lines = split_lines(&buf[..end]);
    let skip = lines.len().saturating_sub(n);
    lines.drain(..skip);
    Ok((lines, start + end as u64, start > 0 || skip > 0))
}

/// Lines of `bytes`, each without its line break (and a Windows `\r`);
/// text that is not UTF-8 is replaced, not refused.
fn split_lines(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    text.lines().map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(dir: &Path, mb: u32) -> PathBuf {
        let p = dir.join("settings.toml");
        std::fs::write(&p, format!("daemon_log_mb = {mb}\n")).unwrap();
        p
    }

    #[test]
    fn lines_are_appended_and_read_back_from_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = LogFile::new(dir.path(), None);
        for i in 0..5 {
            log.write_line(&format!("line {i}")).unwrap();
        }
        let t = tail(dir.path(), 3).unwrap();
        assert_eq!(t.lines, ["line 2", "line 3", "line 4"]);
        assert!(t.more);
        assert_eq!(t.size, 35);
        let all = tail(dir.path(), 10).unwrap();
        assert_eq!(all.lines.len(), 5);
        assert!(!all.more);
        assert_eq!(all.cursor, t.cursor);
        // No log yet.
        let none = tail(&dir.path().join("nothing"), 10).unwrap();
        assert!(none.lines.is_empty() && !none.more && none.size == 0);
    }

    #[test]
    fn a_large_file_is_read_a_block_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let long = "x".repeat(1000);
        let text: String = (0..300).map(|i| format!("{i} {long}\n")).collect();
        std::fs::write(dir.path().join(LOG_FILE), &text).unwrap();
        let t = tail(dir.path(), 200).unwrap();
        assert_eq!(t.lines.len(), 200);
        assert!(t.lines[0].starts_with("100 "), "{}", &t.lines[0][..10]);
        assert!(t.lines[199].starts_with("299 "));
        assert!(t.more);
        assert_eq!(t.cursor.offset, text.len() as u64);
    }

    #[test]
    fn new_lines_are_read_after_a_cursor_whole_lines_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = LogFile::new(dir.path(), None);
        log.write_line("one").unwrap();
        let start = tail(dir.path(), 200).unwrap().cursor;
        let (lines, c) = after(dir.path(), start).unwrap().unwrap();
        assert!(lines.is_empty());
        assert_eq!(c, start);
        log.write_line("two\nand more").unwrap();
        // A line still being written is left for the next read.
        let mut f = open_append(&dir.path().join(LOG_FILE)).unwrap();
        f.write_all(b"half").unwrap();
        let (lines, c) = after(dir.path(), start).unwrap().unwrap();
        assert_eq!(lines, ["two", "and more"]);
        f.write_all(b" a line\n").unwrap();
        let (lines, _) = after(dir.path(), c).unwrap().unwrap();
        assert_eq!(lines, ["half a line"]);
        // The cursor goes through text.
        let text = c.to_string();
        assert_eq!(text.parse::<Cursor>().unwrap(), c);
        assert!("1.2".parse::<Cursor>().is_err());
        assert!("a.b.c".parse::<Cursor>().is_err());
    }

    #[test]
    fn over_the_limit_the_log_turns_over_and_keeps_one_older_file() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), 1);
        let mut log = LogFile::new(dir.path(), Some(s.clone()));
        // A reader that holds the older file open, as the program that
        // started the daemon holds its standard error.
        let held = open_append(&dir.path().join(LOG_FILE)).unwrap();
        let line = "y".repeat(1023);
        for _ in 0..1024 {
            log.write_line(&line).unwrap();
        }
        assert_eq!(len_of(&dir.path().join(LOG_FILE)), MB);
        assert!(!dir.path().join(OLD_LOG_FILE).exists());
        let before = tail(dir.path(), 1).unwrap().cursor;
        log.write_line("first of the new file").unwrap();
        assert_eq!(len_of(&dir.path().join(OLD_LOG_FILE)), MB);
        assert_eq!(len_of(&dir.path().join(LOG_FILE)), 22);
        // A reader is told to read again.
        assert_eq!(after(dir.path(), before).unwrap(), None);
        let t = tail(dir.path(), 2).unwrap();
        assert_eq!(t.lines, [line.clone(), "first of the new file".into()]);
        assert!(t.more);
        assert_eq!(t.size, MB + 22);
        // Once more: the older file goes, even while it is held open.
        for _ in 0..1024 {
            log.write_line(&line).unwrap();
        }
        assert_eq!(len_of(&dir.path().join(OLD_LOG_FILE)), MB + 22 - 1024);
        drop(held);
        // A larger limit lets it grow.
        std::fs::write(&s, "daemon_log_mb = 5\n").unwrap();
        for _ in 0..1024 {
            log.write_line(&line).unwrap();
        }
        assert_eq!(len_of(&dir.path().join(LOG_FILE)), MB + 1024);
    }

    #[test]
    fn clearing_empties_the_log_and_the_daemon_writes_on() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = LogFile::new(dir.path(), None);
        log.write_line("before").unwrap();
        std::fs::write(dir.path().join(OLD_LOG_FILE), "older\n").unwrap();
        clear(dir.path()).unwrap();
        assert!(!dir.path().join(OLD_LOG_FILE).exists());
        assert_eq!(len_of(&dir.path().join(LOG_FILE)), 0);
        log.write_line("after").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(LOG_FILE)).unwrap(),
            "after\n"
        );
        // Nothing to clear is fine.
        clear(&dir.path().join("nothing")).unwrap();
    }
}

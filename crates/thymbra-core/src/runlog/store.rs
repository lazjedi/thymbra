//! Reading the run logs below `runs/` (`runs/<procedure-id>/<YYYY>/…md`).
//! Read-only: the run index (`crate::index`) is built from these files, and
//! [`scan`] reads them all at once.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::{RunLog, parse, parse_file_name};

/// One run log, read.
#[derive(Debug, Clone)]
pub struct StoredRun {
    pub path: PathBuf,
    pub log: RunLog,
}

/// A file under `runs/` that looks like a run log but cannot be read: it is
/// reported, not skipped silently (ADR-007).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable {
    pub path: PathBuf,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct RunScan {
    /// In file-name order: by start time, per procedure.
    pub runs: Vec<StoredRun>,
    pub unreadable: Vec<Unreadable>,
}

/// A run log file as the folder lists it: enough to tell whether it changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFile {
    pub path: PathBuf,
    pub size: u64,
    /// Last modified, in nanoseconds since the Unix epoch.
    pub mtime: i64,
}

/// Reads every run log, or only those of `procedure`. A missing `runs/`
/// folder is an empty result.
pub fn scan(runs_dir: &Path, procedure: Option<&str>) -> RunScan {
    let mut out = RunScan::default();
    for file in files(runs_dir, procedure) {
        match read(&file.path) {
            Ok(run) => out.runs.push(run),
            Err(u) => out.unreadable.push(u),
        }
    }
    out
}

/// The run log files, or only those of `procedure`, in file-name order,
/// without reading them.
pub fn files(runs_dir: &Path, procedure: Option<&str>) -> Vec<LogFile> {
    let procedures = match procedure {
        Some(id) => vec![runs_dir.join(id)],
        None => sorted_dirs(runs_dir),
    };
    let mut out = Vec::new();
    for dir in procedures {
        for year in sorted_dirs(&dir) {
            let Ok(entries) = fs::read_dir(&year) else {
                continue;
            };
            let mut found: Vec<LogFile> = entries
                .flatten()
                .filter(|e| e.file_name().to_str().and_then(parse_file_name).is_some())
                .filter_map(|e| {
                    let meta = e.metadata().ok().filter(|m| m.is_file())?;
                    Some(LogFile {
                        path: e.path(),
                        size: meta.len(),
                        mtime: mtime(&meta),
                    })
                })
                .collect();
            found.sort_by(|a, b| a.path.cmp(&b.path));
            out.extend(found);
        }
    }
    out
}

/// The size and modification time of one log file, as [`files`] gives them.
pub fn stat(path: &Path) -> std::io::Result<LogFile> {
    let meta = fs::metadata(path)?;
    Ok(LogFile {
        path: path.to_path_buf(),
        size: meta.len(),
        mtime: mtime(&meta),
    })
}

/// One run log, read and parsed.
pub fn read(path: &Path) -> Result<StoredRun, Unreadable> {
    let unreadable = |message: String| Unreadable {
        path: path.to_path_buf(),
        message,
    };
    let src = fs::read_to_string(path).map_err(|e| unreadable(e.to_string()))?;
    let log = parse(&src).map_err(|e| unreadable(e.to_string()))?;
    Ok(StoredRun {
        path: path.to_path_buf(),
        log,
    })
}

fn mtime(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

/// Sub-folders of `dir`, sorted; none if it cannot be read.
fn sorted_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs
}

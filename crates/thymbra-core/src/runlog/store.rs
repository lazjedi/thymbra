//! Reading the run logs below `runs/` (`runs/<procedure-id>/<YYYY>/…md`).
//! Read-only: CLI commands use it without the daemon (ADR-017), the daemon
//! on start to rebuild what it knows (ADR-006).

use std::fs;
use std::path::{Path, PathBuf};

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

/// Reads every run log, or only those of `procedure`. A missing `runs/`
/// folder is an empty result.
pub fn scan(runs_dir: &Path, procedure: Option<&str>) -> RunScan {
    let mut out = RunScan::default();
    let procedures = match procedure {
        Some(id) => vec![runs_dir.join(id)],
        None => sorted_dirs(runs_dir),
    };
    for dir in procedures {
        for year in sorted_dirs(&dir) {
            let Ok(entries) = fs::read_dir(&year) else {
                continue;
            };
            let mut files: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .and_then(parse_file_name)
                            .is_some()
                })
                .collect();
            files.sort();
            for path in files {
                match fs::read_to_string(&path) {
                    Err(e) => out.unreadable.push(Unreadable {
                        path,
                        message: e.to_string(),
                    }),
                    Ok(src) => match parse(&src) {
                        Ok(log) => out.runs.push(StoredRun { path, log }),
                        Err(e) => out.unreadable.push(Unreadable {
                            path,
                            message: e.to_string(),
                        }),
                    },
                }
            }
        }
    }
    out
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

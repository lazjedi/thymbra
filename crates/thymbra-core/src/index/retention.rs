//! Deleting old run logs: `runs.retention_days` in `thymbra.toml` (ADR-014,
//! `docs/spec/run-log.md`). Only the core deletes them, as only it writes
//! them (ADR-007); the daemon does it when it starts and once a day.
//!
//! A run is deleted, its log and its sidecar folder, when it ended more than
//! that many days ago. Runs that have not ended stay, and so does the newest
//! ended run of each procedure, however old: the scheduler counts missed
//! occurrences from it (ADR-001). A log that cannot be read stays too.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use jiff::{SignedDuration, Timestamp};

use super::RunIndex;
use crate::runlog::sidecar_dir;

/// What [`prune`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pruned {
    /// Runs deleted.
    pub deleted: usize,
    /// What could not be deleted, and why.
    pub problems: Vec<String>,
}

/// Deletes the runs that ended more than `days` days before `now`; with
/// `days` 0, none.
pub fn prune(index: &mut RunIndex, days: u32, now: Timestamp) -> Pruned {
    let mut out = Pruned::default();
    if days == 0 {
        return out;
    }
    let cutoff = now - SignedDuration::from_hours(24 * i64::from(days));
    let paths = match index.expired(cutoff) {
        Ok(paths) => paths,
        Err(e) => {
            out.problems.push(e.to_string());
            return out;
        }
    };
    for path in paths {
        // The log first: without it the run is gone, whatever is left of its
        // sidecar folder.
        if let Err(e) = remove(&path, |p| fs::remove_file(p)) {
            out.problems.push(format!("{}: {e}", path.display()));
            continue;
        }
        index.remove(&path);
        out.deleted += 1;
        let sidecar = sidecar_dir(&path);
        if let Err(e) = remove(&sidecar, |p| fs::remove_dir_all(p)) {
            out.problems.push(format!("{}: {e}", sidecar.display()));
        }
        // The year's folder and the procedure's, once they are empty.
        let year = path.parent();
        for dir in [year, year.and_then(Path::parent)].into_iter().flatten() {
            if dir != index.runs_dir && fs::remove_dir(dir).is_err() {
                break;
            }
        }
    }
    out
}

/// `remove(path)`, where a path that is already gone is no failure.
fn remove(path: &Path, remove: fn(&Path) -> std::io::Result<()>) -> std::io::Result<()> {
    match remove(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

//! Where run logs live (`docs/spec/run-log.md`, *Location and naming*):
//!
//! ```text
//! runs/<procedure-id>/<YYYY>/<started-UTC>-<run_id>.md
//! runs/<procedure-id>/<YYYY>/<started-UTC>-<run_id>.d/   # sidecar folder
//! ```
//!
//! `started-UTC` is `YYYY-MM-DDTHHMMSSZ`, so file names sort by time.

use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use ulid::Ulid;

const STARTED_FORMAT: &str = "%Y-%m-%dT%H%M%SZ";

/// The log file of a run, below the workspace's `runs/` folder.
pub fn log_path(runs_dir: &Path, procedure_id: &str, started: Timestamp, run_id: Ulid) -> PathBuf {
    let utc = started.to_zoned_datetime(TimeZone::UTC);
    runs_dir
        .join(procedure_id)
        .join(utc.strftime("%Y").to_string())
        .join(format!("{}-{run_id}.md", utc.strftime(STARTED_FORMAT)))
}

/// The sidecar folder next to a log file: `….md` → `….d`. It holds
/// `procedure.md` (the snapshot that ran) and `<step>.<attempt>.log` files.
pub fn sidecar_dir(log_path: &Path) -> PathBuf {
    log_path.with_extension("d")
}

/// Reads `<started-UTC>-<run_id>.md` back. `None` for any other name.
pub fn parse_file_name(name: &str) -> Option<(Timestamp, Ulid)> {
    let stem = name.strip_suffix(".md")?;
    // "YYYY-MM-DDTHHMMSSZ" is 18 bytes, then "-", then a 26-character ULID.
    let (started, rest) = stem.split_at_checked(18)?;
    let id = rest.strip_prefix('-')?;
    let started = DateTime::strptime(STARTED_FORMAT, started)
        .ok()?
        .to_zoned_datetime(TimeZone::UTC)
        .ok()?
        .timestamp();
    let id = Ulid::from_string(id).ok()?;
    Some((started, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_and_name_round_trip() {
        let started: Timestamp = "2026-12-14T06:00:02Z".parse().unwrap();
        let id = Ulid::from_string("01JF8Z6Q3H7C2Y4B9K0M5N1P2R").unwrap();
        let path = log_path(Path::new("runs"), "weekly-photo-backup", started, id);
        let expected: PathBuf = [
            "runs",
            "weekly-photo-backup",
            "2026",
            "2026-12-14T060002Z-01JF8Z6Q3H7C2Y4B9K0M5N1P2R.md",
        ]
        .iter()
        .collect();
        assert_eq!(path, expected);
        assert_eq!(
            sidecar_dir(&path).file_name().unwrap(),
            "2026-12-14T060002Z-01JF8Z6Q3H7C2Y4B9K0M5N1P2R.d"
        );
        let name = path.file_name().unwrap().to_str().unwrap();
        assert_eq!(parse_file_name(name), Some((started, id)));
    }

    #[test]
    fn year_folder_is_utc() {
        // 00:30 on 1 January in Istanbul is still the previous year in UTC.
        let started: Timestamp = "2026-12-31T21:30:00Z".parse().unwrap();
        let path = log_path(Path::new("runs"), "p", started, Ulid::nil());
        assert!(path.starts_with(Path::new("runs/p/2026")), "{path:?}");
    }

    #[test]
    fn other_names_are_not_run_logs() {
        for name in [
            "notes.md",
            "2026-12-14T060002Z-01JF8Z6Q3H7C2Y4B9K0M5N1P2R.d",
            "2026-12-14T060002Z_01JF8Z6Q3H7C2Y4B9K0M5N1P2R.md",
            "2026-13-14T060002Z-01JF8Z6Q3H7C2Y4B9K0M5N1P2R.md",
            "2026-12-14T060002Z-NOTAULID.md",
            "2026-12-14T06:00:02Z-01JF8Z6Q3H7C2Y4B9K0M5N1P2R.md",
        ] {
            assert_eq!(parse_file_name(name), None, "{name}");
        }
    }
}

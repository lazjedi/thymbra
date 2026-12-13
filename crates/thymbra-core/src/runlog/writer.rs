//! Creating run log files and appending events to them (ADR-006, ADR-007).
//!
//! Only the core writes run logs. The rules this module keeps:
//!
//! - The frontmatter is written once: to a temporary file, synced, then
//!   renamed into place, so a run file never exists without its header.
//! - Each event is one block written with a single `write` and synced before
//!   it counts. A crash can at worst leave the last block torn; the parser
//!   ignores it, and [`RunLogWriter::open`] cuts it off before appending.
//! - Secret values are masked before anything is written (ADR-008). The
//!   record returned to the caller is the masked one, so the in-memory state
//!   is exactly what a later replay of the file gives.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{Event, EventRecord, RunHeader, RunLog, RunLogError, log_path, sidecar_dir};
use crate::mask::Masker;

/// File name of the procedure snapshot in the sidecar folder.
pub const PROCEDURE_SNAPSHOT: &str = "procedure.md";

/// Why writing a run log failed.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("cannot write {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: RunLogError,
    },
    /// An event could not be turned into YAML. A bug, not a user error.
    #[error("cannot encode event: {0}")]
    Encode(String),
}

/// Where the core appends events. [`RunLogWriter`] writes to the file;
/// [`MemoryLog`] keeps them in memory for tests.
pub trait EventSink {
    /// Appends `event` recorded at `at`; returns it as stored (masked, with
    /// its `seq`).
    fn append(&mut self, at: Timestamp, event: Event) -> Result<EventRecord, WriteError>;
}

/// `sha256:<hex>` of a procedure file, for the run header's `procedure_hash`.
pub fn procedure_hash(src: &str) -> String {
    let digest = Sha256::digest(src.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

/// Appends events to one run's log file.
#[derive(Debug)]
pub struct RunLogWriter {
    path: PathBuf,
    file: File,
    next_seq: u64,
    /// Lines in the file so far, for the records' `line`.
    lines: u64,
    tz: TimeZone,
    masker: Masker,
}

impl RunLogWriter {
    /// Creates the log file of a new run below `runs_dir`, its sidecar folder,
    /// and the snapshot of the procedure that runs (`procedure_src`).
    /// `created` names the file (`<started-UTC>-<run_id>.md`).
    pub fn create(
        runs_dir: &Path,
        header: &RunHeader,
        created: Timestamp,
        procedure_src: &str,
        masker: Masker,
    ) -> Result<RunLogWriter, WriteError> {
        let path = log_path(runs_dir, &header.procedure_id, created, header.run_id);
        let io = |p: &Path| {
            let p = p.to_path_buf();
            move |source| WriteError::Io { path: p, source }
        };

        let sidecar = sidecar_dir(&path);
        fs::create_dir_all(&sidecar).map_err(io(&sidecar))?;
        let snapshot = sidecar.join(PROCEDURE_SNAPSHOT);
        fs::write(&snapshot, procedure_src).map_err(io(&snapshot))?;

        let tz = TimeZone::get(&header.tz).unwrap_or(TimeZone::UTC);
        let header_value =
            serde_json::to_value(header).map_err(|e| WriteError::Encode(e.to_string()))?;
        let yaml = serde_saphyr::to_string(&masker.mask_value(header_value))
            .map_err(|e| WriteError::Encode(e.to_string()))?;
        let local = header.scheduled_for.to_zoned_datetime(tz.clone());
        let title = format!(
            "# {} · {} ({})",
            header.procedure_id,
            local.strftime("%Y-%m-%d %H:%M"),
            header.tz
        );
        let text = format!("---\n{yaml}---\n{}\n", masker.mask_str(&title));

        // Write the header to a temporary file, then rename it into place.
        let tmp = path.with_extension("md.tmp");
        {
            let mut f = File::create(&tmp).map_err(io(&tmp))?;
            f.write_all(text.as_bytes()).map_err(io(&tmp))?;
            f.sync_all().map_err(io(&tmp))?;
        }
        fs::rename(&tmp, &path).map_err(io(&path))?;

        let file = OpenOptions::new()
            .append(true)
            .open(&path)
            .map_err(io(&path))?;
        Ok(RunLogWriter {
            lines: text.matches('\n').count() as u64,
            path,
            file,
            next_seq: 1,
            tz,
            masker,
        })
    }

    /// Opens an existing log to append more events. A torn last block is cut
    /// off first. Returns the log as read.
    pub fn open(path: &Path, masker: Masker) -> Result<(RunLogWriter, RunLog), WriteError> {
        let io = |source| WriteError::Io {
            path: path.to_path_buf(),
            source,
        };
        let src = fs::read_to_string(path).map_err(io)?;
        let log = super::parse(&src).map_err(|source| WriteError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let mut kept = src.as_str();
        if let Some(torn) = log.torn {
            // The torn block was never an accepted event; drop its bytes.
            // A handle opened for appending may not truncate (Windows), so
            // this uses its own.
            let f = OpenOptions::new().write(true).open(path).map_err(io)?;
            f.set_len(torn.keep_bytes as u64).map_err(io)?;
            f.sync_all().map_err(io)?;
            kept = &src[..torn.keep_bytes];
        }
        let file = OpenOptions::new().append(true).open(path).map_err(io)?;
        let mut writer = RunLogWriter {
            path: path.to_path_buf(),
            file,
            next_seq: log.events.last().map_or(1, |e| e.seq + 1),
            lines: kept.matches('\n').count() as u64,
            tz: TimeZone::get(&log.header.tz).unwrap_or(TimeZone::UTC),
            masker,
        };
        if !kept.is_empty() && !kept.ends_with('\n') {
            writer.write(b"\n")?;
            writer.lines += 1;
        }
        Ok((writer, log))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The run's sidecar folder (`….d/`), for step output files.
    pub fn sidecar_dir(&self) -> PathBuf {
        sidecar_dir(&self.path)
    }

    pub fn masker(&self) -> &Masker {
        &self.masker
    }

    /// Adds secret values to mask from now on, e.g. when a step that uses
    /// them starts.
    pub fn masker_mut(&mut self) -> &mut Masker {
        &mut self.masker
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), WriteError> {
        let io = |source| WriteError::Io {
            path: self.path.clone(),
            source,
        };
        self.file.write_all(bytes).map_err(io)?;
        self.file.sync_data().map_err(io)
    }
}

impl EventSink for RunLogWriter {
    fn append(&mut self, at: Timestamp, event: Event) -> Result<EventRecord, WriteError> {
        let (mut record, yaml) = encode(self.next_seq, at, &event, &self.masker)?;
        let time = at
            .to_zoned_datetime(self.tz.clone())
            .strftime("%H:%M:%S")
            .to_string();
        let heading = self.masker.mask_str(&heading(&time, &record.event));
        let block = format!("\n{heading}\n```event\n{yaml}```\n");
        self.write(block.as_bytes())?;
        // Blank line, heading, then the fence.
        record.line = self.lines + 3;
        self.lines += block.matches('\n').count() as u64;
        self.next_seq += 1;
        Ok(record)
    }
}

/// Events kept in memory, masked like the file writer does. For tests and
/// for previews.
#[derive(Debug, Default)]
pub struct MemoryLog {
    pub records: Vec<EventRecord>,
    pub masker: Masker,
}

impl EventSink for MemoryLog {
    fn append(&mut self, at: Timestamp, event: Event) -> Result<EventRecord, WriteError> {
        let seq = self.records.last().map_or(1, |r| r.seq + 1);
        let (record, _) = encode(seq, at, &event, &self.masker)?;
        self.records.push(record.clone());
        Ok(record)
    }
}

/// The fields as written: `seq`, `at`, then the event's `type` and fields.
#[derive(Serialize)]
struct Out<'a> {
    seq: u64,
    at: Timestamp,
    #[serde(flatten)]
    event: &'a Event,
}

/// Masks `event` and turns it into the record and the YAML of its block.
fn encode(
    seq: u64,
    at: Timestamp,
    event: &Event,
    masker: &Masker,
) -> Result<(EventRecord, String), WriteError> {
    let encode_err = |e: &dyn std::fmt::Display| WriteError::Encode(e.to_string());
    let value = serde_json::to_value(Out { seq, at, event }).map_err(|e| encode_err(&e))?;
    let value = masker.mask_value(value);
    let yaml = serde_saphyr::to_string(&value).map_err(|e| encode_err(&e))?;
    // A line starting with ``` inside the block would read as a torn write.
    // serde-saphyr indents multi-line text, so this does not happen; refuse
    // rather than write a log that cannot be read back.
    if yaml.lines().any(|l| l.starts_with("```")) {
        return Err(WriteError::Encode(
            "a line of the event starts with ```".into(),
        ));
    }
    // The masked event, read back the way the parser reads it.
    let raw: super::RawEvent = serde_json::from_value(value).map_err(|e| encode_err(&e))?;
    let record = EventRecord {
        seq: raw.seq,
        at: raw.at,
        event: raw.event,
        line: 0,
    };
    Ok((record, yaml))
}

/// The heading line above an event block, for people reading the file:
/// `### 09:00:02 · disk · started`. The parser ignores it.
fn heading(time: &str, event: &Event) -> String {
    let (subject, label): (&str, String) = match event {
        Event::RunStarted => ("run", "started".into()),
        Event::RunSkipped { count, .. } => ("run", format!("skipped, {count} missed")),
        Event::OccurrenceSkipped { reason, .. } => {
            ("run", format!("occurrence skipped: {}", name(reason)))
        }
        Event::StepStarted { step, attempt } if *attempt > 1 => {
            (step, format!("started, attempt {attempt}"))
        }
        Event::StepStarted { step, .. } => (step, "started".into()),
        Event::StepWaiting {
            step, reason, what, ..
        } => {
            let what = what.map(|w| format!(" ({})", name(&w))).unwrap_or_default();
            (
                step.as_deref().unwrap_or("run"),
                format!("waiting: {}{what}", name(reason)),
            )
        }
        Event::StepClaimed { step, agent, .. } => (step, format!("claimed by {agent}")),
        Event::ClaimExpired { step, .. } => (step, "claim expired".into()),
        Event::PlanSubmitted { step, .. } => (step, "plan submitted".into()),
        Event::Approved { step, what, by } => (
            step.as_deref().unwrap_or("run"),
            format!("{} approved by {}", name(what), name(by)),
        ),
        Event::Rejected { step, what, by } => (
            step.as_deref().unwrap_or("run"),
            format!("{} rejected by {}", name(what), name(by)),
        ),
        Event::ToolCalled {
            step,
            plugin,
            tool,
            status,
            ..
        } => (step, format!("{plugin}.{tool}: {}", name(status))),
        Event::HumanInput { step, by, .. } => (step, format!("input from {}", name(by))),
        Event::InterruptionResolved {
            step, resolution, ..
        } => (step, format!("resolved: {}", name(resolution))),
        Event::StepSucceeded { step, .. } => (step, "succeeded".into()),
        Event::StepFailed { step, reason, .. } => (step, format!("failed: {}", name(reason))),
        Event::StepRetryScheduled {
            step, next_attempt, ..
        } => (step, format!("attempt {next_attempt} scheduled")),
        Event::StepSkipped { step, reason } => (step, format!("skipped: {}", name(reason))),
        Event::Warning { step, .. } => (step.as_deref().unwrap_or("run"), "warning".into()),
        Event::RunSucceeded { .. } => ("run", "succeeded".into()),
        Event::RunFailed { .. } => ("run", "failed".into()),
        Event::RunCancelled { .. } => ("run", "cancelled".into()),
    };
    format!("### {time} · {subject} · {label}")
}

/// The `snake_case` name of an enum value, as written in the file.
fn name<T: Serialize>(v: &T) -> String {
    match serde_json::to_value(v) {
        Ok(serde_json::Value::String(s)) => s,
        _ => String::new(),
    }
}

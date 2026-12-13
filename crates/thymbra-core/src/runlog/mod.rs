//! Run log files: one Markdown file per run, immutable frontmatter plus
//! append-only event blocks (`docs/spec/run-log.md`, ADR-006).
//!
//! [`parse`] reads a log; [`RunLogWriter`] creates and appends to one (only
//! the core writes, ADR-007). Run and step state are derived from the events
//! in [`crate::run`].

mod event;
mod path;
pub mod store;
mod writer;

pub use event::*;
pub use path::*;
pub use writer::*;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use ulid::Ulid;

use crate::text::{self, FRONTMATTER_FIRST_LINE, FrontmatterError, line_spans};

/// The schema this core writes.
pub const SCHEMA: u32 = 1;
/// The oldest schema this core reads: N and N-1 (ADR-006). Schema 1 is the
/// first, so for now both are 1.
pub const OLDEST_READABLE_SCHEMA: u32 = 1;

/// The frontmatter, written once when the run is created.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunHeader {
    pub schema: u32,
    pub run_id: Ulid,
    pub procedure_id: String,
    /// `sha256:<hex>` of the procedure file that ran.
    pub procedure_hash: String,
    pub trigger: Trigger,
    /// Manual, api and agent runs: when the run was requested.
    pub scheduled_for: Timestamp,
    pub tz: String,
    #[serde(default)]
    pub inputs: Values,
}

/// What started a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Schedule,
    /// A missed occurrence caught up (ADR-001).
    Late,
    Manual,
    Api,
    Agent,
}

/// A parsed run log.
#[derive(Debug, Clone, PartialEq)]
pub struct RunLog {
    pub header: RunHeader,
    /// In `seq` order, without gaps.
    pub events: Vec<EventRecord>,
    /// An event block whose closing fence is missing (a torn write). That
    /// block and anything after it are not read.
    pub torn: Option<TornTail>,
}

/// Where a torn write starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TornTail {
    /// Line of the torn block's opening fence.
    pub line: u64,
    /// Bytes of the file to keep: up to the end of the last accepted event
    /// (or, with none, up to the torn block). The writer cuts the rest off
    /// before it appends again.
    pub keep_bytes: usize,
}

/// Why a run log could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RunLogError {
    /// Frontmatter missing, unclosed or not matching the schema.
    #[error("line {line}: {message}")]
    Header { line: u64, message: String },
    /// Written by a newer core. Shown read-only with this explanation.
    #[error(
        "run log schema {found} is newer than this version of Thymbra reads (up to {SCHEMA}); update Thymbra to read it"
    )]
    NewerSchema { found: u32 },
    /// Older than N-1: needs `thymbra migrate`.
    #[error(
        "run log schema {found} is too old for this version of Thymbra; run `thymbra migrate` (it makes a backup first)"
    )]
    OlderSchema { found: u32 },
    /// The log is damaged or was edited by hand, which is not supported (ADR-007).
    #[error("line {line}: corrupt run log: {message}")]
    Corrupt { line: u64, message: String },
}

/// Only `schema`, read before the strict header so that a newer file gets a
/// clear message instead of "unknown field".
#[derive(Deserialize)]
struct SchemaProbe {
    schema: Option<u32>,
}

/// Parses a run log file.
pub fn parse(src: &str) -> Result<RunLog, RunLogError> {
    let bom = src.len() - text::strip_bom(src).len();
    let src = text::strip_bom(src);
    let split = text::split_frontmatter(src).map_err(|e| RunLogError::Header {
        line: 1,
        message: match e {
            FrontmatterError::Missing => "missing frontmatter".into(),
            FrontmatterError::Unclosed => "the frontmatter has no closing `---` line".into(),
        },
    })?;
    let header = parse_header(split.yaml)?;
    let (events, torn) = parse_events(split.body, split.body_first_line)?;
    // Offsets from parse_events count from the body; make them file offsets.
    let body_offset = bom + src.len() - split.body.len();
    let torn = torn.map(|t| TornTail {
        keep_bytes: body_offset + t.keep_bytes,
        ..t
    });
    Ok(RunLog {
        header,
        events,
        torn,
    })
}

fn parse_header(yaml: &str) -> Result<RunHeader, RunLogError> {
    let yaml_error = |e: serde_saphyr::Error| RunLogError::Header {
        line: e
            .location()
            .map_or(1, |l| l.line() + FRONTMATTER_FIRST_LINE - 1),
        message: text::yaml_message(&e),
    };
    let probe: SchemaProbe = serde_saphyr::from_str(yaml).map_err(yaml_error)?;
    match probe.schema {
        None => {
            return Err(RunLogError::Header {
                line: 1,
                message: "missing `schema`".into(),
            });
        }
        Some(found) if found > SCHEMA => return Err(RunLogError::NewerSchema { found }),
        Some(found) if found < OLDEST_READABLE_SCHEMA => {
            return Err(RunLogError::OlderSchema { found });
        }
        Some(_) => {}
    }
    serde_saphyr::from_str(yaml).map_err(yaml_error)
}

/// Reads the event blocks. Everything outside them — the title line and the
/// `### …` heading lines — is for humans and is skipped. A torn tail's
/// `keep_bytes` counts from the start of `body`.
fn parse_events(
    body: &str,
    first_line: u64,
) -> Result<(Vec<EventRecord>, Option<TornTail>), RunLogError> {
    let mut events: Vec<EventRecord> = Vec::new();
    // The block being read: its fence line, the fence's byte offset, its YAML.
    let mut open: Option<(u64, usize, String)> = None;
    // Byte offset just after the last accepted block.
    let mut accepted_end: Option<usize> = None;
    let torn = |fence: u64, fence_offset: usize, accepted_end: Option<usize>| TornTail {
        line: fence,
        keep_bytes: accepted_end.unwrap_or(fence_offset),
    };

    for (i, (start, line)) in line_spans(body).enumerate() {
        let number = first_line + i as u64;
        match &mut open {
            None => {
                if line == "```event" {
                    open = Some((number, start, String::new()));
                }
            }
            Some((fence, fence_offset, yaml)) => {
                if line == "```" {
                    let record = parse_event(*fence, yaml)?;
                    let expected = events.last().map_or(1, |e| e.seq + 1);
                    if record.seq != expected {
                        return Err(RunLogError::Corrupt {
                            line: *fence,
                            message: format!("event `seq` is {}, expected {expected}", record.seq),
                        });
                    }
                    events.push(record);
                    open = None;
                    accepted_end = Some(
                        body[start..]
                            .find('\n')
                            .map_or(body.len(), |n| start + n + 1),
                    );
                } else if line.starts_with("```") {
                    // A new block began before this one closed: torn write.
                    return Ok((events, Some(torn(*fence, *fence_offset, accepted_end))));
                } else {
                    yaml.push_str(line);
                    yaml.push('\n');
                }
            }
        }
    }
    let tail = open.map(|(fence, offset, _)| torn(fence, offset, accepted_end));
    Ok((events, tail))
}

/// The common fields, plus the variant flattened from the same mapping.
#[derive(Deserialize)]
pub(super) struct RawEvent {
    pub seq: u64,
    pub at: Timestamp,
    #[serde(flatten)]
    pub event: Event,
}

fn parse_event(fence: u64, yaml: &str) -> Result<EventRecord, RunLogError> {
    let corrupt = |message: String| RunLogError::Corrupt {
        line: fence,
        message,
    };
    let raw: RawEvent =
        serde_saphyr::from_str(yaml).map_err(|e| corrupt(text::yaml_message(&e)))?;
    raw.event
        .check()
        .map_err(|m| corrupt(format!("{} event: {m}", raw.event.type_name())))?;
    Ok(EventRecord {
        seq: raw.seq,
        at: raw.at,
        event: raw.event,
        line: fence,
    })
}

#[cfg(test)]
mod tests;

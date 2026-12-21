//! Thymbra core: file formats, validation, run state machine and scheduler.
//!
//! This crate knows no network face (ADR-016). Implementation step 1
//! (`docs/adr/README.md`) adds the parsers:
//!
//! - [`workspace`]: workspace layout, `thymbra.toml` and procedure discovery
//!   (`docs/spec/workspace.md`).
//! - [`procedure`]: procedure files and their validation
//!   (`docs/spec/procedure-format.md`, ADR-013).
//! - [`runlog`]: run log files, read only for now (`docs/spec/run-log.md`, ADR-006).
//!
//! Smaller building blocks used by those: [`duration`], [`schedule`] (cron and
//! `every`), [`condition`] (CEL `when:`), [`interp`] (`${{ … }}` references) and
//! [`diagnostics`] (file / line / field errors).

pub mod approvals;
pub mod clock;
pub mod condition;
pub mod diagnostics;
pub mod duration;
pub mod engine;
pub mod index;
pub mod interp;
pub mod mask;
pub mod plugins;
pub mod procedure;
pub mod run;
pub mod runlog;
pub mod schedule;
pub mod scheduler;
pub mod secrets;
pub mod settings;
pub mod views;
pub mod workspace;

mod fsutil;
mod text;

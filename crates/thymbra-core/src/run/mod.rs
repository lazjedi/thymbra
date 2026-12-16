//! Runs: their state, derived from the log, and the state machine that moves
//! them forward (ADR-002, implementation step 2).
//!
//! - [`RunState`] replays a run's events into run and step states.
//! - [`RunMachine`] decides what happens next and writes it to the log. It
//!   does no IO itself; executing plugin steps, the scheduler and the daemon
//!   come in later steps and drive it.
//! - [`resolve_inputs`] and [`new_header`] prepare a new run.
//! - [`Plan`] is what an agent asks to do in a step (ADR-004).

mod inputs;
mod machine;
mod plan;
mod state;

use crate::diagnostics::Diagnostic;
use crate::procedure::{self, Procedure, ValidationContext};

pub use inputs::*;
pub use machine::*;
pub use plan::*;
pub use state::*;

/// Reads a run's procedure snapshot (`procedure.md` in its sidecar folder).
/// Plugins are not checked against what is installed now: the run already
/// started with them.
pub fn parse_snapshot(src: &str) -> Result<Procedure, Vec<Diagnostic>> {
    let parsed = procedure::parse(
        std::path::Path::new(crate::runlog::PROCEDURE_SNAPSHOT),
        src,
        &ValidationContext::for_snapshot(),
    );
    parsed.procedure.ok_or(parsed.diagnostics)
}

#[cfg(test)]
mod tests;

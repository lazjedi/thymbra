//! Procedure files: parsing and validation (`docs/spec/procedure-format.md`,
//! ADR-013).
//!
//! [`parse`] reads one file and returns the validated [`Procedure`] together
//! with every message found, each with file, line and field. The engine only
//! reads procedure files; it never writes or reformats them (ADR-007).
//!
//! Checks that need the whole workspace (duplicate procedure ids) are done by
//! [`crate::workspace::Workspace::load_procedures`].

mod markdown;
mod model;
mod raw;
mod validate;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub use model::*;

use crate::diagnostics::Diagnostic;

/// What the validator needs to know about the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationContext {
    /// Plugin ids that can be used: the built-ins plus installed plugin folders.
    pub plugins: BTreeSet<String>,
    /// External plugins' manifests: the secrets each one needs, or why it
    /// cannot be read. A plugin missing here is not checked further.
    pub manifests: BTreeMap<String, Result<Vec<String>, String>>,
    /// `false` when reading a run's procedure snapshot: the run already
    /// started, so a plugin removed since then must not make it unreadable.
    pub check_installed: bool,
}

impl Default for ValidationContext {
    /// Only the built-in plugins.
    fn default() -> Self {
        ValidationContext {
            plugins: BUILTIN_PLUGINS.iter().map(|s| s.to_string()).collect(),
            manifests: BTreeMap::new(),
            check_installed: true,
        }
    }
}

impl ValidationContext {
    /// For a run's procedure snapshot (`procedure.md` in the sidecar folder):
    /// every check except "is the plugin installed".
    pub fn for_snapshot() -> Self {
        ValidationContext {
            check_installed: false,
            ..Self::default()
        }
    }

    /// The built-ins plus `installed` (plugin folder ids).
    pub fn with_installed<I, S>(installed: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut ctx = Self::default();
        ctx.plugins.extend(installed.into_iter().map(Into::into));
        ctx
    }
}

/// The result of reading one procedure file.
#[derive(Debug, Clone)]
pub struct Parsed {
    /// The `id:` written in the frontmatter, if it could be read — also when
    /// the procedure is invalid, so that duplicate ids can still be found.
    pub declared_id: Option<String>,
    /// `Some` exactly when there are no errors.
    pub procedure: Option<Procedure>,
    /// Errors and warnings, sorted by line.
    pub diagnostics: Vec<Diagnostic>,
}

impl Parsed {
    pub fn is_valid(&self) -> bool {
        self.procedure.is_some()
    }
}

/// Parses and validates the procedure file `src`. `file` is only used in
/// messages.
pub fn parse(file: &Path, src: &str, ctx: &ValidationContext) -> Parsed {
    validate::run(file, src, ctx)
}

#[cfg(test)]
mod tests;

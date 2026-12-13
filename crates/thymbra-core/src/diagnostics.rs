//! Validation messages with file, line and field (`docs/spec/procedure-format.md`,
//! *Validation errors*).

use std::fmt;
use std::path::{Path, PathBuf};

/// How serious a [`Diagnostic`] is. Any `Error` makes a procedure `invalid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warning,
}

/// One validation message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    /// The file the message is about, as given to the parser (usually relative
    /// to the workspace root, e.g. `procedures/hello.md`).
    pub file: PathBuf,
    /// 1-based line in `file`, when known.
    pub line: Option<u64>,
    /// Field path such as `schedule` or `steps.greet.when`; `None` for
    /// file-level messages.
    pub field: Option<String>,
    pub message: String,
    /// Extra advice, e.g. how to quote a YAML value.
    pub hint: Option<String>,
}

impl Diagnostic {
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }

    /// Adds a hint to this message.
    pub fn hint(&mut self, hint: impl Into<String>) -> &mut Self {
        self.hint = Some(hint.into());
        self
    }
}

/// Prints `file:line: error: field: message`, plus an indented hint line.
impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.file.display())?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
        }
        let level = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, ": {level}: ")?;
        if let Some(field) = &self.field {
            write!(f, "{field}: ")?;
        }
        write!(f, "{}", self.message)?;
        if let Some(hint) = &self.hint {
            write!(f, "\n  hint: {hint}")?;
        }
        Ok(())
    }
}

/// Collects the diagnostics for one file.
#[derive(Debug, Clone, Default)]
pub struct Diagnostics {
    file: PathBuf,
    items: Vec<Diagnostic>,
}

impl Diagnostics {
    pub fn new(file: impl AsRef<Path>) -> Self {
        Diagnostics {
            file: file.as_ref().to_path_buf(),
            items: Vec::new(),
        }
    }

    /// Records an error. An empty `field` means a file-level message.
    pub fn error(
        &mut self,
        line: Option<u64>,
        field: &str,
        message: impl Into<String>,
    ) -> &mut Diagnostic {
        self.push(Severity::Error, line, field, message.into())
    }

    /// Records a warning. Warnings never make a procedure invalid.
    pub fn warning(
        &mut self,
        line: Option<u64>,
        field: &str,
        message: impl Into<String>,
    ) -> &mut Diagnostic {
        self.push(Severity::Warning, line, field, message.into())
    }

    fn push(
        &mut self,
        severity: Severity,
        line: Option<u64>,
        field: &str,
        message: String,
    ) -> &mut Diagnostic {
        self.items.push(Diagnostic {
            severity,
            file: self.file.clone(),
            line,
            field: (!field.is_empty()).then(|| field.to_string()),
            message,
            hint: None,
        });
        self.items.last_mut().expect("just pushed")
    }

    pub fn has_errors(&self) -> bool {
        self.items.iter().any(Diagnostic::is_error)
    }

    /// The messages, sorted by line (file-level ones first), errors before
    /// warnings on the same line.
    pub fn into_vec(mut self) -> Vec<Diagnostic> {
        self.items
            .sort_by_key(|d| (d.line.unwrap_or(0), d.severity));
        self.items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_has_file_line_field_and_hint() {
        let mut diags = Diagnostics::new("procedures/a.md");
        diags.error(Some(4), "steps.x.when", "bad").hint("quote it");
        let d = &diags.into_vec()[0];
        assert_eq!(
            d.to_string(),
            "procedures/a.md:4: error: steps.x.when: bad\n  hint: quote it"
        );
    }

    #[test]
    fn display_without_line_or_field() {
        let mut diags = Diagnostics::new("a.md");
        diags.warning(None, "", "odd");
        assert_eq!(diags.into_vec()[0].to_string(), "a.md: warning: odd");
    }

    #[test]
    fn sorted_by_line_then_severity() {
        let mut diags = Diagnostics::new("a.md");
        diags.warning(Some(3), "", "w3");
        diags.error(Some(3), "", "e3");
        diags.error(Some(1), "", "e1");
        let msgs: Vec<_> = diags.into_vec().into_iter().map(|d| d.message).collect();
        assert_eq!(msgs, ["e1", "e3", "w3"]);
    }
}

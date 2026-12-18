//! `${{ … }}` value references (ADR-015).
//!
//! A reference is a path, not an expression: `inputs.<name>`,
//! `steps.<id>.outputs.<key>`, `secrets.<name>`, `run.id`, `run.scheduled_for`.
//! `$${{` stands for a literal `${{`.
//!
//! This module splits a string into literal text and references. Where a
//! reference may appear, and whether it names something that exists, is checked
//! by the procedure validator; substituting values happens at run time.

use std::fmt;

/// A string split into literal parts and references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Literal(String),
    Ref(Reference),
}

/// What a `${{ … }}` points to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Reference {
    Input(String),
    StepOutput { step: String, key: String },
    Secret(String),
    RunId,
    RunScheduledFor,
}

impl fmt::Display for Reference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reference::Input(n) => write!(f, "inputs.{n}"),
            Reference::StepOutput { step, key } => write!(f, "steps.{step}.outputs.{key}"),
            Reference::Secret(n) => write!(f, "secrets.{n}"),
            Reference::RunId => f.write_str("run.id"),
            Reference::RunScheduledFor => f.write_str("run.scheduled_for"),
        }
    }
}

/// Why a template was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TemplateError {
    #[error("`${{{{` without a closing `}}}}`")]
    Unclosed,
    #[error(
        "`${{{{ {0} }}}}` is not a valid reference; use inputs.<name>, steps.<id>.outputs.<key>, secrets.<name>, run.id or run.scheduled_for"
    )]
    BadPath(String),
}

impl Template {
    /// Splits `s` into literals and references.
    pub fn parse(s: &str) -> Result<Template, TemplateError> {
        let mut segments = Vec::new();
        let mut literal = String::new();
        let mut rest = s;
        while let Some(i) = rest.find("${{") {
            // `$${{` escapes: keep a literal `${{` and continue after it.
            if i > 0 && rest.as_bytes()[i - 1] == b'$' {
                literal.push_str(&rest[..i - 1]);
                literal.push_str("${{");
                rest = &rest[i + 3..];
                continue;
            }
            literal.push_str(&rest[..i]);
            let after = &rest[i + 3..];
            let end = after.find("}}").ok_or(TemplateError::Unclosed)?;
            let reference = parse_path(after[..end].trim())?;
            if !literal.is_empty() {
                segments.push(Segment::Literal(std::mem::take(&mut literal)));
            }
            segments.push(Segment::Ref(reference));
            rest = &after[end + 2..];
        }
        literal.push_str(rest);
        if !literal.is_empty() {
            segments.push(Segment::Literal(literal));
        }
        Ok(Template { segments })
    }

    /// The references in order of appearance.
    pub fn refs(&self) -> impl Iterator<Item = &Reference> {
        self.segments.iter().filter_map(|s| match s {
            Segment::Ref(r) => Some(r),
            Segment::Literal(_) => None,
        })
    }

    pub fn has_refs(&self) -> bool {
        self.refs().next().is_some()
    }

    /// Puts values in place of the references. `lookup` gives the text of a
    /// reference, or `None` when the value does not exist; the first missing
    /// reference is returned as the error (a step then fails with
    /// `reason: missing_value`, ADR-015).
    pub fn render(
        &self,
        lookup: impl Fn(&Reference) -> Option<String>,
    ) -> Result<String, Reference> {
        let mut out = String::new();
        for segment in &self.segments {
            match segment {
                Segment::Literal(s) => out.push_str(s),
                Segment::Ref(r) => out.push_str(&lookup(r).ok_or_else(|| r.clone())?),
            }
        }
        Ok(out)
    }

    /// Puts in the values `lookup` knows and leaves the other references as
    /// written, for showing a step to a person: a value of a step that has
    /// not run yet, or a secret, stays `${{ … }}`. Nothing is made up.
    pub fn render_known(&self, lookup: impl Fn(&Reference) -> Option<String>) -> String {
        let mut out = String::new();
        for segment in &self.segments {
            match segment {
                Segment::Literal(s) => out.push_str(s),
                Segment::Ref(r) => match lookup(r) {
                    Some(v) => out.push_str(&v),
                    None => out.push_str(&format!("${{{{ {r} }}}}")),
                },
            }
        }
        out
    }
}

/// Every string inside a JSON value, map keys excluded: where `${{ … }}` can
/// appear in a step's `with`.
pub fn strings_in(v: &serde_json::Value) -> Vec<&str> {
    match v {
        serde_json::Value::String(s) => vec![s],
        serde_json::Value::Array(a) => a.iter().flat_map(strings_in).collect(),
        serde_json::Value::Object(o) => o.values().flat_map(strings_in).collect(),
        _ => vec![],
    }
}

/// How a value is written into a field (ADR-015): text as it is, numbers and
/// bools as text, lists and maps as JSON.
pub fn value_text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn parse_path(path: &str) -> Result<Reference, TemplateError> {
    let bad = || TemplateError::BadPath(path.to_string());
    let parts: Vec<&str> = path.split('.').collect();
    if !parts.iter().all(|p| is_name(p)) {
        return Err(bad());
    }
    match parts[..] {
        ["inputs", name] => Ok(Reference::Input(name.into())),
        ["secrets", name] => Ok(Reference::Secret(name.into())),
        ["steps", step, "outputs", key] => Ok(Reference::StepOutput {
            step: step.into(),
            key: key.into(),
        }),
        ["run", "id"] => Ok(Reference::RunId),
        ["run", "scheduled_for"] => Ok(Reference::RunScheduledFor),
        _ => Err(bad()),
    }
}

/// A path part: letters, digits, `_` and `-`.
pub fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(s: &str) -> Segment {
        Segment::Literal(s.into())
    }

    #[test]
    fn render_known_keeps_what_it_does_not_know() {
        let t = Template::parse("ping -n ${{inputs.n}} ${{ secrets.tok }} $${{ x }}").unwrap();
        let known = t.render_known(|r| match r {
            Reference::Input(n) if n == "n" => Some("2".into()),
            _ => None,
        });
        assert_eq!(known, "ping -n 2 ${{ secrets.tok }} ${{ x }}");
    }

    #[test]
    fn plain_text_has_no_refs() {
        let t = Template::parse("echo hello").unwrap();
        assert_eq!(t.segments, [lit("echo hello")]);
        assert!(!t.has_refs());
        assert_eq!(Template::parse("").unwrap().segments, []);
    }

    #[test]
    fn splits_literals_and_refs() {
        let t =
            Template::parse(r#"git tag -a ${{ inputs.version }} -m "Release ${{inputs.version}}""#)
                .unwrap();
        let v = Segment::Ref(Reference::Input("version".into()));
        assert_eq!(
            t.segments,
            [
                lit("git tag -a "),
                v.clone(),
                lit(" -m \"Release "),
                v,
                lit("\"")
            ]
        );
    }

    #[test]
    fn all_reference_kinds() {
        let t = Template::parse(
            "${{ inputs.a }}${{ steps.disk-check.outputs.used_pct }}${{ secrets.tok }}${{ run.id }}${{ run.scheduled_for }}",
        )
        .unwrap();
        let refs: Vec<_> = t.refs().cloned().collect();
        assert_eq!(
            refs,
            [
                Reference::Input("a".into()),
                Reference::StepOutput {
                    step: "disk-check".into(),
                    key: "used_pct".into()
                },
                Reference::Secret("tok".into()),
                Reference::RunId,
                Reference::RunScheduledFor,
            ]
        );
    }

    #[test]
    fn double_dollar_escapes() {
        let t = Template::parse("a $${{ inputs.x }} b").unwrap();
        assert_eq!(t.segments, [lit("a ${{ inputs.x }} b")]);
        // An escape followed by a real reference.
        let t = Template::parse("$${{ ${{ inputs.x }}").unwrap();
        assert_eq!(
            t.segments,
            [lit("${{ "), Segment::Ref(Reference::Input("x".into()))]
        );
    }

    #[test]
    fn rejects_bad_paths() {
        for s in [
            "${{ inputs }}",
            "${{ inputs.a.b }}",
            "${{ steps.x.status }}",
            "${{ steps.x.outputs }}",
            "${{ env.HOME }}",
            "${{ inputs.a || 'x' }}",
            "${{ }}",
            "${{ run.other }}",
        ] {
            assert!(
                matches!(Template::parse(s), Err(TemplateError::BadPath(_))),
                "accepted {s:?}"
            );
        }
    }

    #[test]
    fn rejects_unclosed() {
        assert_eq!(
            Template::parse("echo ${{ inputs.a"),
            Err(TemplateError::Unclosed)
        );
    }

    #[test]
    fn single_braces_are_literal() {
        let t = Template::parse("echo ${HOME} {{x}}").unwrap();
        assert_eq!(t.segments, [lit("echo ${HOME} {{x}}")]);
    }

    #[test]
    fn render_puts_values_in() {
        let t = Template::parse("hello ${{ inputs.name }}, run ${{ run.id }}").unwrap();
        let out = t.render(|r| match r {
            Reference::Input(n) if n == "name" => Some("Ada".into()),
            Reference::RunId => Some("01X".into()),
            _ => None,
        });
        assert_eq!(out, Ok("hello Ada, run 01X".into()));
        let missing = t.render(|_| None);
        assert_eq!(missing, Err(Reference::Input("name".into())));
    }

    #[test]
    fn value_text_rules() {
        use serde_json::json;
        assert_eq!(value_text(&json!("a b")), "a b");
        assert_eq!(value_text(&json!(3)), "3");
        assert_eq!(value_text(&json!(1.5)), "1.5");
        assert_eq!(value_text(&json!(true)), "true");
        assert_eq!(value_text(&json!(["a", 1])), r#"["a",1]"#);
        assert_eq!(value_text(&json!({"k": "v"})), r#"{"k":"v"}"#);
    }

    #[test]
    fn display_round_trips_the_path() {
        let r = Reference::StepOutput {
            step: "a".into(),
            key: "b".into(),
        };
        assert_eq!(r.to_string(), "steps.a.outputs.b");
    }
}

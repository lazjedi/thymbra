//! Masking secret values before anything is written or shown (ADR-008).
//!
//! The core knows the values of the secrets a run uses. Every string that goes
//! into a run log passes through [`Masker`], which replaces each known value
//! with `***`. Masking works on parsed values, not on the YAML text, so that
//! quoting or escaping cannot let a value slip through.

use serde_json::Value;

/// The replacement text.
pub const MASK: &str = "***";

/// Replaces known secret values with [`MASK`].
#[derive(Clone, Default)]
pub struct Masker {
    /// Longest first, so that a secret containing another is masked whole.
    secrets: Vec<String>,
}

/// Never prints the values themselves.
impl std::fmt::Debug for Masker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Masker({} secrets)", self.secrets.len())
    }
}

impl Masker {
    /// A masker for these secret values. Empty values are ignored.
    pub fn new<I, S>(values: I) -> Masker
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut secrets: Vec<String> = values
            .into_iter()
            .map(Into::into)
            .filter(|s| !s.is_empty())
            .collect();
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        secrets.dedup();
        Masker { secrets }
    }

    /// Adds more values, e.g. when a step that uses other secrets starts.
    pub fn extend<I, S>(&mut self, values: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let all = std::mem::take(&mut self.secrets)
            .into_iter()
            .chain(values.into_iter().map(Into::into));
        *self = Masker::new(all);
    }

    pub fn is_empty(&self) -> bool {
        self.secrets.is_empty()
    }

    /// `s` with every known secret value replaced.
    pub fn mask_str(&self, s: &str) -> String {
        let mut out = s.to_string();
        for secret in &self.secrets {
            if out.contains(secret.as_str()) {
                out = out.replace(secret.as_str(), MASK);
            }
        }
        out
    }

    /// Masks every string inside `v`, map keys included.
    pub fn mask_value(&self, v: Value) -> Value {
        if self.is_empty() {
            return v;
        }
        match v {
            Value::String(s) => Value::String(self.mask_str(&s)),
            Value::Array(a) => Value::Array(a.into_iter().map(|x| self.mask_value(x)).collect()),
            Value::Object(o) => Value::Object(
                o.into_iter()
                    .map(|(k, x)| (self.mask_str(&k), self.mask_value(x)))
                    .collect(),
            ),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn masks_strings_keys_and_nested_values() {
        let m = Masker::new(["s3cret", "t0k"]);
        let v = json!({"msg": "token=s3cret!", "list": ["t0k", 1, true], "s3cret": {"deep": "xs3cretx"}});
        assert_eq!(
            m.mask_value(v),
            json!({"msg": "token=***!", "list": ["***", 1, true], "***": {"deep": "x***x"}})
        );
    }

    #[test]
    fn longer_secret_wins_over_its_prefix() {
        let m = Masker::new(["abc", "abcdef"]);
        assert_eq!(m.mask_str("abcdef abc"), "*** ***");
    }

    #[test]
    fn empty_values_are_ignored() {
        let m = Masker::new([""]);
        assert!(m.is_empty());
        assert_eq!(m.mask_str("anything"), "anything");
    }

    #[test]
    fn debug_hides_values() {
        assert_eq!(format!("{:?}", Masker::new(["pw"])), "Masker(1 secrets)");
    }

    #[test]
    fn extend_keeps_old_values() {
        let mut m = Masker::new(["one"]);
        m.extend(["two"]);
        assert_eq!(m.mask_str("one two"), "*** ***");
    }
}

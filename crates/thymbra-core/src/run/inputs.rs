//! Run inputs and the run header.
//!
//! A manual run gets inputs as text (`thymbra run hello --input name=Ada`);
//! they are turned into the types the procedure declares, and defaults fill
//! in the rest. The resolved values are stored in the run header, so a
//! replay never depends on the procedure's later defaults.

use indexmap::IndexMap;
use jiff::Timestamp;
use ulid::Ulid;

use crate::procedure::{InputType, Procedure};
use crate::runlog::{RunHeader, SCHEMA, Trigger, Values, procedure_hash};

/// Why the given inputs do not fit the procedure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InputError {
    #[error("unknown input `{0}`")]
    Unknown(String),
    #[error("input `{0}` is required: it has no default")]
    Missing(String),
    #[error("input `{name}` must be a {ty}, got `{value}`")]
    Invalid {
        name: String,
        ty: InputType,
        value: String,
    },
}

/// The run's inputs: `given` converted to the declared types, plus defaults,
/// in the procedure's order. A scheduled run passes no inputs at all.
pub fn resolve_inputs(
    procedure: &Procedure,
    given: &IndexMap<String, String>,
) -> Result<Values, InputError> {
    if let Some(name) = given.keys().find(|n| !procedure.inputs.contains_key(*n)) {
        return Err(InputError::Unknown(name.clone()));
    }
    let mut out = Values::new();
    for (name, def) in &procedure.inputs {
        let value = match (given.get(name), &def.default) {
            (Some(text), _) => convert(name, def.ty, text)?,
            (None, Some(default)) => default.clone(),
            (None, None) => return Err(InputError::Missing(name.clone())),
        };
        out.insert(name.clone(), value);
    }
    Ok(out)
}

/// Text to a value of type `ty`. Whole numbers stay integers (`3`, not `3.0`).
fn convert(name: &str, ty: InputType, text: &str) -> Result<serde_json::Value, InputError> {
    let invalid = || InputError::Invalid {
        name: name.into(),
        ty,
        value: text.into(),
    };
    match ty {
        InputType::String => Ok(serde_json::Value::String(text.into())),
        InputType::Bool => match text {
            "true" => Ok(true.into()),
            "false" => Ok(false.into()),
            _ => Err(invalid()),
        },
        InputType::Number => {
            if let Ok(i) = text.parse::<i64>() {
                return Ok(i.into());
            }
            text.parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(serde_json::Value::Number)
                .ok_or_else(invalid)
        }
    }
}

/// The header of a new run of `procedure`, whose file text is `procedure_src`.
/// `tz` is the procedure's `tz`, else the time zone of the computer.
pub fn new_header(
    procedure: &Procedure,
    procedure_src: &str,
    run_id: Ulid,
    trigger: Trigger,
    scheduled_for: Timestamp,
    fallback_tz: &str,
    inputs: Values,
) -> RunHeader {
    RunHeader {
        schema: SCHEMA,
        run_id,
        procedure_id: procedure.id.clone(),
        procedure_hash: procedure_hash(procedure_src),
        trigger,
        scheduled_for,
        tz: procedure
            .tz
            .clone()
            .unwrap_or_else(|| fallback_tz.to_string()),
        inputs,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::*;
    use crate::procedure::{ValidationContext, parse};

    fn procedure() -> Procedure {
        let src = "---\nthymbra: 1\nid: p\ninputs:\n  name: {type: string, default: world}\n  count: {type: number}\n  dry: {type: bool, default: false}\n---\n";
        parse(Path::new("p.md"), src, &ValidationContext::default())
            .procedure
            .unwrap()
    }

    fn given(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn converts_and_fills_defaults_in_order() {
        let v = resolve_inputs(&procedure(), &given(&[("count", "3"), ("name", "Ada")])).unwrap();
        assert_eq!(
            serde_json::to_value(&v).unwrap(),
            json!({"name": "Ada", "count": 3, "dry": false})
        );
        let keys: Vec<&String> = v.keys().collect();
        assert_eq!(keys, ["name", "count", "dry"]);
        let v = resolve_inputs(&procedure(), &given(&[("count", "2.5"), ("dry", "true")])).unwrap();
        assert_eq!(v["count"], json!(2.5));
        assert_eq!(v["dry"], json!(true));
    }

    #[test]
    fn errors() {
        let p = procedure();
        assert_eq!(
            resolve_inputs(&p, &given(&[])),
            Err(InputError::Missing("count".into()))
        );
        assert_eq!(
            resolve_inputs(&p, &given(&[("count", "1"), ("nmae", "x")])),
            Err(InputError::Unknown("nmae".into()))
        );
        for (name, value) in [("count", "three"), ("count", "NaN"), ("dry", "yes")] {
            let err = resolve_inputs(&p, &given(&[("count", "1"), (name, value)])).unwrap_err();
            assert!(
                matches!(err, InputError::Invalid { .. }),
                "{name}={value}: {err}"
            );
        }
    }

    #[test]
    fn header_fields() {
        let p = procedure();
        let at: Timestamp = "2026-12-14T06:00:00Z".parse().unwrap();
        let h = new_header(
            &p,
            "src",
            Ulid::nil(),
            Trigger::Manual,
            at,
            "Europe/Istanbul",
            Values::new(),
        );
        assert_eq!(h.schema, 1);
        assert_eq!(h.procedure_id, "p");
        assert_eq!(h.tz, "Europe/Istanbul");
        assert_eq!(h.procedure_hash, procedure_hash("src"));
    }
}

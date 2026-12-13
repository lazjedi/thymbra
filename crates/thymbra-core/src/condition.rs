//! `when:` conditions in CEL (ADR-011, `spikes/cel/`).
//!
//! The validator needs two things from a condition before any run: that it
//! parses, and which names it reads, so that it can reject references to
//! unknown inputs and to steps that are not above the current one
//! ([`analyze`]). The run state machine then evaluates it ([`evaluate`]).

use std::collections::BTreeSet;
use std::sync::Arc;

use cel::common::ast::{EntryExpr, Expr, IdedExpr};
use cel::{Context, Env, ExecutionError, Value};

/// The names a condition reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConditionRefs {
    /// `inputs.<name>`
    pub inputs: BTreeSet<String>,
    /// `steps.<id>`
    pub steps: BTreeSet<String>,
    /// `steps.<id>.<field>` as `(id, field)`; `field` must be `status` or `outputs`.
    pub step_fields: BTreeSet<(String, String)>,
    /// Identifiers other than `inputs`, `steps`, CEL type names and
    /// comprehension variables, e.g. a misspelt `input`.
    pub unknown: BTreeSet<String>,
}

/// A condition that does not parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid condition at column {column}: {message}")]
pub struct ConditionSyntaxError {
    /// 1-based line inside the condition text.
    pub line: u64,
    /// 1-based column inside that line.
    pub column: u64,
    pub message: String,
}

/// Parses `source` and lists the names it reads.
pub fn analyze(source: &str) -> Result<ConditionRefs, ConditionSyntaxError> {
    let program = Env::stdlib().compile(source).map_err(|errors| {
        let first = errors.errors.first();
        // cel reports (line, column) with a 1-based line and 0-based column.
        let (line, column) = first.map_or((1, 0), |e| e.pos);
        ConditionSyntaxError {
            line: line.max(1) as u64,
            column: column.max(0) as u64 + 1,
            message: first.map_or_else(|| errors.to_string(), |e| e.msg.clone()),
        }
    })?;
    let mut refs = ConditionRefs::default();
    walk(program.expression(), &mut Vec::new(), &mut refs);
    Ok(refs)
}

/// Why a condition did not give `true` or `false`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalError {
    /// It read a value that does not exist (a skipped step's output, a key the
    /// step did not produce). The rule: the condition is `false` and a
    /// warning is logged (ADR-011).
    Missing(String),
    /// Anything else: a function on the wrong type, a result that is not a
    /// bool, a syntax error. The step fails with `reason: condition_error`.
    Failed(String),
}

/// Evaluates `source` with `inputs` (an object of run inputs) and `steps` (an
/// object `{ <id>: { status, outputs } }` of the steps above).
pub fn evaluate(
    source: &str,
    inputs: &serde_json::Value,
    steps: &serde_json::Value,
) -> Result<bool, EvalError> {
    let env = Arc::new(Env::stdlib());
    let program = env
        .compile(source)
        .map_err(|e| EvalError::Failed(e.to_string()))?;
    let mut ctx = Context::with_env(Arc::clone(&env));
    let add = |ctx: &mut Context, name: &str, v: &serde_json::Value| {
        ctx.add_variable(name, v.clone())
            .map_err(|e| EvalError::Failed(e.to_string()))
    };
    add(&mut ctx, "inputs", inputs)?;
    add(&mut ctx, "steps", steps)?;
    match program.execute(&ctx) {
        Ok(Value::Bool(b)) => Ok(b),
        Ok(other) => Err(EvalError::Failed(format!(
            "the condition must give true or false, not {other:?}"
        ))),
        Err(ExecutionError::NoSuchKey(key)) => Err(EvalError::Missing(key.to_string())),
        Err(e) => Err(EvalError::Failed(e.to_string())),
    }
}

/// CEL type names that may appear as plain identifiers, e.g. `type(x) == int`.
const TYPE_NAMES: &[&str] = &[
    "bool",
    "bytes",
    "double",
    "int",
    "list",
    "map",
    "null_type",
    "string",
    "type",
    "uint",
];

/// Walks the AST. `bound` holds comprehension variables in scope (`x` in
/// `list.exists(x, x > 1)`), which are not references to the outside.
fn walk(e: &IdedExpr, bound: &mut Vec<String>, refs: &mut ConditionRefs) {
    let free = |name: &str, bound: &[String]| !bound.iter().any(|b| b == name);
    match &e.expr {
        Expr::Ident(name) => {
            if free(name, bound)
                && name != "inputs"
                && name != "steps"
                && !TYPE_NAMES.contains(&name.as_str())
            {
                refs.unknown.insert(name.clone());
            }
        }
        Expr::Select(s) => {
            match &s.operand.expr {
                // inputs.<name> / steps.<id>
                Expr::Ident(root) if free(root, bound) => {
                    if root == "inputs" {
                        refs.inputs.insert(s.field.clone());
                    } else if root == "steps" {
                        refs.steps.insert(s.field.clone());
                    }
                }
                // steps.<id>.<field>
                Expr::Select(inner) => {
                    if matches!(&inner.operand.expr, Expr::Ident(r) if r == "steps" && free(r, bound))
                    {
                        refs.step_fields
                            .insert((inner.field.clone(), s.field.clone()));
                    }
                }
                _ => {}
            }
            walk(&s.operand, bound, refs);
        }
        Expr::Call(c) => {
            if let Some(t) = &c.target {
                walk(t, bound, refs);
            }
            c.args.iter().for_each(|a| walk(a, bound, refs));
        }
        Expr::List(l) => l.elements.iter().for_each(|x| walk(x, bound, refs)),
        Expr::Map(m) => m
            .entries
            .iter()
            .for_each(|en| walk_entry(&en.expr, bound, refs)),
        Expr::Struct(s) => s
            .entries
            .iter()
            .for_each(|en| walk_entry(&en.expr, bound, refs)),
        Expr::Comprehension(c) => {
            walk(&c.iter_range, bound, refs);
            let depth = bound.len();
            bound.push(c.iter_var.clone());
            bound.extend(c.iter_var2.clone());
            bound.push(c.accu_var.clone());
            for x in [&c.accu_init, &c.loop_cond, &c.loop_step, &c.result] {
                walk(x, bound, refs);
            }
            bound.truncate(depth);
        }
        Expr::Literal(_) | Expr::Unspecified => {}
    }
}

fn walk_entry(entry: &EntryExpr, bound: &mut Vec<String>, refs: &mut ConditionRefs) {
    match entry {
        EntryExpr::MapEntry(me) => {
            walk(&me.key, bound, refs);
            walk(&me.value, bound, refs);
        }
        EntryExpr::StructField(sf) => walk(&sf.value, bound, refs),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(xs: &[&str]) -> BTreeSet<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn finds_inputs_and_steps() {
        let r = analyze(r#"steps.approve.outputs.choice == "Approve" && !inputs.dry_run"#).unwrap();
        assert_eq!(r.inputs, set(&["dry_run"]));
        assert_eq!(r.steps, set(&["approve"]));
        assert_eq!(
            r.step_fields,
            [("approve".to_string(), "outputs".to_string())]
                .into_iter()
                .collect()
        );
        assert!(r.unknown.is_empty());
    }

    #[test]
    fn has_and_functions() {
        let r = analyze("has(steps.lint.outputs.report) || size(inputs.name) > 2").unwrap();
        assert_eq!(r.steps, set(&["lint"]));
        assert_eq!(r.inputs, set(&["name"]));
    }

    #[test]
    fn status_field() {
        let r = analyze(r#"steps.fetch.status == "failed""#).unwrap();
        assert_eq!(
            r.step_fields,
            [("fetch".to_string(), "status".to_string())]
                .into_iter()
                .collect()
        );
    }

    #[test]
    fn unknown_identifiers() {
        let r = analyze(r#"input.x == 1 || step.a.status == "ok""#).unwrap();
        assert_eq!(r.unknown, set(&["input", "step"]));
    }

    #[test]
    fn comprehension_variables_are_not_unknown() {
        let r = analyze("[1, 2, 3].exists(x, x > inputs.min)").unwrap();
        assert!(r.unknown.is_empty(), "{:?}", r.unknown);
        assert_eq!(r.inputs, set(&["min"]));
    }

    #[test]
    fn type_names_are_allowed() {
        let r = analyze("type(inputs.n) == int").unwrap();
        assert!(r.unknown.is_empty(), "{:?}", r.unknown);
    }

    fn ctx() -> (serde_json::Value, serde_json::Value) {
        use serde_json::json;
        (
            json!({"name": "world", "count": 3, "dry_run": false}),
            json!({
                "approve": {"status": "succeeded", "outputs": {"choice": "Approve"}},
                "lint": {"status": "skipped", "outputs": {}},
            }),
        )
    }

    #[test]
    fn evaluates_conditions() {
        let (inputs, steps) = ctx();
        let eval = |s: &str| evaluate(s, &inputs, &steps);
        assert_eq!(
            eval(r#"steps.approve.outputs.choice == "Approve""#),
            Ok(true)
        );
        assert_eq!(eval("!inputs.dry_run && inputs.count > 2"), Ok(true));
        assert_eq!(eval(r#"steps.lint.status == "succeeded""#), Ok(false));
        assert_eq!(eval("has(steps.lint.outputs.report)"), Ok(false));
        // Different types compare as not equal, not as an error.
        assert_eq!(eval(r#"inputs.count == "3""#), Ok(false));
    }

    #[test]
    fn missing_values_and_errors() {
        let (inputs, steps) = ctx();
        let eval = |s: &str| evaluate(s, &inputs, &steps);
        assert!(matches!(
            eval(r#"steps.lint.outputs.report == "ok""#),
            Err(EvalError::Missing(_))
        ));
        assert!(matches!(
            eval(r#"steps.gone.status == "ok""#),
            Err(EvalError::Missing(_))
        ));
        assert!(matches!(eval("inputs.name"), Err(EvalError::Failed(_))));
        assert!(matches!(
            eval("size(inputs.count) > 1"),
            Err(EvalError::Failed(_))
        ));
    }

    #[test]
    fn syntax_error_has_position() {
        let e = analyze(r#"steps.a.outputs.choice = "x""#).unwrap_err();
        assert_eq!(e.line, 1);
        assert!(e.column > 1, "{e:?}");
        // Words instead of && are a syntax error in CEL.
        assert!(analyze(r#"inputs.a == 1 and inputs.b == 2"#).is_err());
    }
}

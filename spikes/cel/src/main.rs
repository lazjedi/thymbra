//! CEL spike for `when:` conditions (ADR-011). Throwaway code.
//!
//! Questions:
//!  1. Does the `cel` crate evaluate our condition shapes?
//!  2. Can we find which `steps.<id>` an expression references (validation: only earlier steps)?
//!  3. What happens with a missing value (skipped step, absent key)?
//!  4. Are parse errors reported with a position?
//!  5. Does YAML accept conditions as plain scalars inside a `step` block?
//!  6. How fast is compile + evaluate?

use cel::common::ast::{EntryExpr, Expr, IdedExpr};
use cel::{Context, Env, ExecutionError, Value};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

/// Collect `steps.<id>` references by walking the AST.
fn step_refs(e: &IdedExpr, out: &mut BTreeSet<String>) {
    match &e.expr {
        Expr::Select(s) => {
            if let Expr::Ident(name) = &s.operand.expr {
                if name == "steps" {
                    out.insert(s.field.clone());
                }
            }
            step_refs(&s.operand, out);
        }
        Expr::Call(c) => {
            if let Some(t) = &c.target {
                step_refs(t, out);
            }
            c.args.iter().for_each(|a| step_refs(a, out));
        }
        Expr::List(l) => l.elements.iter().for_each(|a| step_refs(a, out)),
        Expr::Map(m) => m.entries.iter().for_each(|en| {
            if let EntryExpr::MapEntry(me) = &en.expr {
                step_refs(&me.key, out);
                step_refs(&me.value, out);
            }
        }),
        Expr::Comprehension(c) => {
            for x in [&c.iter_range, &c.accu_init, &c.loop_cond, &c.loop_step, &c.result] {
                step_refs(x, out);
            }
        }
        _ => {}
    }
}

fn context(env: &Arc<Env>) -> Context<'static, 'static> {
    let mut ctx = Context::with_env(Arc::clone(env));
    // What the core would expose: inputs and the results of earlier steps.
    ctx.add_variable("inputs", json!({"name": "world", "count": 3, "dry_run": false}))
        .unwrap();
    ctx.add_variable(
        "steps",
        json!({
            "approve": {"status": "succeeded", "outputs": {"choice": "Approve"}},
            "disk":    {"status": "succeeded", "outputs": {"used_pct": 72}},
            "lint":    {"status": "skipped",   "outputs": {}},
            "fetch":   {"status": "failed",    "outputs": {}}
        }),
    )
    .unwrap();
    ctx
}

fn main() {
    let env = Arc::new(Env::stdlib());
    let ctx = context(&env);

    let cases = [
        // shape, expected
        r#"steps.approve.outputs.choice == "Approve""#,
        r#"steps.disk.outputs.used_pct < 90 && !inputs.dry_run"#,
        r#"steps.fetch.status == "failed" || inputs.count > 5"#,
        r#"steps.lint.status == "skipped""#,
        r#"steps.disk.outputs.used_pct < 90.0"#, // int vs double
        r#"inputs.count == "3""#,               // type mismatch
        r#"steps.lint.outputs.report == "ok""#,  // missing key
        r#"has(steps.lint.outputs.report)"#,     // CEL's own existence check
        r#"steps.nosuch.status == "succeeded""#, // unknown step at run time
        r#"steps.approve.outputs.choice in ["Approve", "Yes"]"#,
        r#"inputs.name.startsWith("wo")"#,
        r#"size(inputs.name) > 2"#,
        r#"steps.approve.outputs.choice == "Approve" and true"#, // words instead of &&
        r#"steps.approve.outputs.choice = "Approve""#,           // typo
    ];

    println!("## Evaluate\n");
    for src in cases {
        match env.compile(src) {
            Err(e) => {
                let pos: Vec<_> = e.errors.iter().map(|x| x.pos).collect();
                println!("PARSE ERR  {src}\n           -> {} at {:?}", e.to_string().lines().next().unwrap_or(""), pos);
            }
            Ok(p) => {
                let mut refs = BTreeSet::new();
                step_refs(p.expression(), &mut refs);
                let r = p.execute(&ctx);
                let kind = match &r {
                    Ok(Value::Bool(_)) => "ok",
                    Ok(_) => "NOT BOOL",
                    Err(ExecutionError::NoSuchKey(_)) => "missing",
                    Err(_) => "error",
                };
                println!("{kind:<10} {src}\n           -> {r:?}  refs={refs:?}");
            }
        }
    }

    println!("\n## Side effects\n");
    let vars = env.compile(r#"inputs.name == "x" && steps.a.status == "b""#).unwrap();
    let r = vars.references();
    println!("variables={:?} functions={:?}", r.variables(), r.functions());

    println!("\n## YAML\n");
    let docs = [
        "id: a\nwhen: steps.approve.outputs.choice == \"Approve\"\n",
        "id: a\nwhen: !inputs.dry_run\n",
        "id: a\nwhen: \"!inputs.dry_run\"\n",
        "id: a\nwhen: steps.disk.outputs.used_pct < 90 && !inputs.dry_run\n",
        "id: a\nwhen: inputs.name == 'a: b'\n",
        "id: a\nwhen: steps.x.status == \"ok\" # comment\n",
        "id: a\nwhen: '\"#\" in inputs.name'\n",
    ];
    for d in docs {
        let v: Result<serde_json::Value, _> = serde_norway::from_str(d);
        let shown = d.lines().nth(1).unwrap();
        match v {
            Ok(v) => println!("ok    {shown:<55} -> when={}", v["when"]),
            Err(e) => println!("ERR   {shown:<55} -> {e}"),
        }
    }

    println!("\n## Speed\n");
    let src = r#"steps.disk.outputs.used_pct < 90 && steps.approve.outputs.choice in ["Approve","Yes"]"#;
    let n = 10_000;
    let t = Instant::now();
    for _ in 0..n {
        let p = env.compile(src).unwrap();
        let _ = p.execute(&ctx);
    }
    println!("compile+eval: {:.1} µs per condition ({n} runs)", t.elapsed().as_secs_f64() * 1e6 / n as f64);
    let p = env.compile(src).unwrap();
    let t = Instant::now();
    for _ in 0..n {
        let _ = p.execute(&ctx);
    }
    println!("eval only:    {:.1} µs per condition", t.elapsed().as_secs_f64() * 1e6 / n as f64);
}

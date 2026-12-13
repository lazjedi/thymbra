# CEL spike (2026-12-13)

Throwaway code. Question: can the `cel` crate (cel-rust, formerly `cel-interpreter`) serve as the `when:` condition language (ADR-011)?
Results and the decision are in `docs/adr/011-kontrol-akisi-dogrusal-sira-ve-kosullu-adimlar.md`.

Checks: our condition shapes, finding `steps.<id>` references in the AST (validation of earlier-step rule), missing values, parse error positions, YAML plain scalars in a `step` block, speed.

## Run

```sh
cargo run --release
```

## Results (Linux, `cel` 0.16.1, `serde_norway` 0.9)

| Check | Result |
| --- | --- |
| Shapes: `==`, `<`, `&&`, `\|\|`, `!`, `in [..]`, `has()`, `size()`, `startsWith()` | All evaluate to `bool` |
| `and` / `or` / `not` words | Parse error: CEL uses `&&`, `\|\|`, `!` |
| `steps.<id>` references | Found by a ~30-line AST walk; `references()` alone only gives top-level names (`inputs`, `steps`) |
| Missing key (skipped step's output) | Distinct error `NoSuchKey` → can map to `false` + warning |
| `has(steps.x.outputs.k)` | `false` without error: explicit existence check |
| Type mismatch `inputs.count == "3"` | `false`, no error (CEL cross-type equality) |
| `90` vs `90.0` | Compare correctly |
| Parse error | Line and column, e.g. `1:43` |
| Speed | compile + eval ≈ 42 µs, eval only ≈ 1 µs |
| YAML `when: !inputs.dry_run` | **YAML error**: leading `!` is a YAML tag |
| YAML `when: inputs.name == 'a: b'` | **YAML error**: `: ` inside a plain scalar |
| YAML `when: '...'` / `"..."` | Fine |

Raw output: see `cargo run`.

# YAML spike (2026-12-13)

Throwaway code. Question: which YAML crate lets the validator report "file, line and field" (`docs/spec/procedure-format.md`) — for syntax errors *and* for semantic checks done after parsing (e.g. `when:` references a later step) — and how does each handle the pitfalls a procedure author will hit?
Results and the decision are in `docs/adr/013-procedure-file-format.md`.

Candidates, all serde-based: `serde_norway` 0.9 (fork of the unmaintained `serde_yaml`), `serde-saphyr` 3.0, `marked-yaml` 0.8. `saphyr` 0.4 is the lower-level parser family the last two build on. `serde_yml` was left out because of its known quality problems.

## Run

```sh
cargo run --release
```

## Results

| Case | serde_norway | serde-saphyr | marked-yaml |
| --- | --- | --- | --- |
| Value positions (`Spanned<T>`) for semantic checks | none | line + column | line + column |
| Unknown field (typo) | line 2 | line 2 | **no position** |
| Wrong type (`retry: three`) | line 3 | line 3 | **no position** |
| `when: !inputs.dry_run` (YAML tag) | **accepted silently as `""`** — the condition disappears | error, line 2 | error, line 3 (off by one) |
| `when: … 'a: b'` | line 2 | line 2 | line 2 |
| Duplicate key | error, line 1 (first occurrence) | error, line 3 | error, both positions (only with an option turned on) |
| `schedule: * * * * *` unquoted | error, line 2 | error, line 2 | error, line 2 |
| `choice: [Yes, No, on, off]` into strings | strings ✓ | strings ✓ | strings ✓ |
| `id: 2024` into a string | `"2024"` | `"2024"` | `"2024"` |
| `${{ … }}` in a plain scalar | ✓ | ✓ | ✓ |

`serde-saphyr` is the only one that gives positions for both values and serde errors, and it rejects the tag case instead of losing the condition. Its message for that case ("cannot deserialize null into string") is not helpful, so the validator adds its own hint when a value starts with `!` (procedure-format spec).

`serde-saphyr` 3.0: MIT OR Apache-2.0, MSRV 1.89, 20 crates in its dependency tree, repository `github.com/bourumir-wyngs/serde-saphyr`.

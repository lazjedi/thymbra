# Walking skeleton — v1

Status: Draft for implementation. Covers implementation order steps 1–4 (`docs/adr/README.md`).

The first end-to-end slice: the thinnest path through parser, state machine, scheduler, run log and CLI. It is done when the scenario below passes as an automated test on macOS, Windows and Linux CI (ADR-016), and once by hand.

## Procedure

`procedures/hello.md`:

````markdown
---
thymbra: 1
id: hello
schedule: every 1m
tz: UTC
inputs:
  name: {type: string, default: world}
capabilities:
  plugins: [shell]
---
# Hello

## Say hello

```step
id: greet
executor: plugin:shell
run: echo "hello ${{ inputs.name }}"
```

## Confirm

```step
id: confirm
executor: human
choice: [OK, Not OK]
```
````

## Scenario

1. `thymbra init ./ws` creates the layout from `docs/spec/workspace.md`.
2. `thymbra new hello` creates the file with `id: hello`; the steps above are added with an editor.
3. `thymbra validate` exits 0. Breaking a field (e.g. removing `tz`) exits non-zero with file, line and field. `thymbra approve-procedure hello` approves its `capabilities` (`plugins: [shell]`); without it a run waits with `what: procedure` (ADR-004).
4. `thymbra daemon start` starts the core (ADR-017). At the next minute a run starts with `trigger: schedule`. A variant without step 4: `thymbra run hello` starts the daemon itself.
5. `greet` succeeds; its stdout `hello world` is in `runs/hello/…/<run>.d/greet.1.log`.
6. `confirm` waits: the run is `waiting`, `thymbra runs --status waiting` lists it, an OS notification is raised.
7. Because `overlap: skip` is the default, the next minute's occurrence opens no new run file: an `occurrence_skipped` event (`reason: overlap`) is appended to the waiting run (ADR-001).
8. `thymbra complete <run> confirm --choice OK` finishes the step; the run ends `succeeded`.
9. `thymbra show <run>` prints the steps, outputs and events; the log file parses back to the same state.
10. `thymbra run hello --input name=Laz` starts a manual run with `trigger: manual`; `greet` prints `hello Laz` as a single argument.

On Windows `echo` is a `cmd` built-in, not a program, so there `greet` is:

```step
id: greet
executor: plugin:shell
shell: true
env:
  NAME: ${{ inputs.name }}
run: echo hello %NAME%
```

The automated test is `crates/thymbra/tests/cli.rs`. It uses `every 5s`, so it does not wait for minutes. It turns OS notifications off in `settings.toml` and finds the notifications of steps 6 and 7 in `.thymbra/daemon.log` instead; a real notification and a real `daemon install` are checked by hand.

## Failure checks

- Kill the core during `greet` (use `run: sleep 30` in a variant): on restart `greet` is not retried automatically. A shell step is not read-only, so it is `idempotent: false` by default (ADR-002) and goes to `waiting` with `reason: interrupted`. `thymbra resolve <run> greet retry` continues the run.
- A non-zero exit code gives `step_failed`, `reason: tool_error`; the remaining steps are `skipped` with `reason: upstream_failed`; the run is `failed`.
- `timeout: 1s` on `sleep 30` gives `reason: timeout` and the process tree is gone.

## Out of scope for the skeleton

Agents, MCP, external plugins, secrets, HTTP, Tauri UI, git.

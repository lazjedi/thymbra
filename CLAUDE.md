# Thymbra — project context for Claude

Thymbra is a local-first engine that turns Markdown files into scheduled, recurring
procedures run by a human, an agent or a plugin. Every run is logged as Markdown.
Earlier working name: "Rutin" / "Rutin.md" (only in quoted notes inside the ADRs).

## Status

Implementation started. Steps 1–3 are in `crates/thymbra-core`: workspace, procedure and run log parsers; the run state machine (`run/`, sans-IO: events through an `EventSink`, work returned as `Effect`s), the append-only log writer (`runlog/writer.rs`); step 3: occurrences (`schedule.rs`), the scheduler (`scheduler/`, sans-IO like the run machine: `poll(now)` returns `Action`s) and the clock (`clock.rs`, `FakeClock` in tests); step 4a: `plugin:shell` (`plugins/shell.rs`), the workspace lock and `runlog::store::scan`; step 4b: the engine (`engine.rs`, an actor: one task owns it, IPC sends it `Job`s), procedure approvals (`approvals.rs`) and read-only views without a daemon (`views.rs`); step 4c: daemon IPC in `thymbra-faces` (`protocol.rs`, `endpoint.rs`, `daemon.rs`, `client.rs`, `read.rs`) and the `thymbra` CLI (`crates/thymbra/src/`: clap commands, autostart in `connect.rs`), with the walking skeleton end to end in `crates/thymbra/tests/cli.rs`; step 4d: `daemon install | uninstall` (`crates/thymbra/src/install.rs`; on Windows the login task runs the windowless `thymbra-daemon.exe`), user settings (`settings.rs`) and OS notifications (`thymbra-faces/src/notify.rs` decides, `notify-rust` shows); step 5a: external plugins: the manifest (`plugins/manifest.rs`) and the MCP runner (`plugins/mcp.rs`, `rmcp` over the server's stdio, the process tree killed by the core), tested against a hand-written MCP server (`test-helper`, `mcp` command); step 5b: plugin trust (`plugins/trust.rs`: records in the user config folder, folder hash with a per-file cache; a step with an untrusted plugin waits with `what: plugin`) and `thymbra plugin add | list | trust` (`crates/thymbra/src/plugin.rs`); step 6a: secrets (`secrets.rs`: values in the OS keychain through `keyring`, names in `secrets.toml` in the user config folder, a `0600` file when there is no keychain; read when a step starts and masked from then on) and `thymbra secret set | list | rm` (`crates/thymbra/src/secret.rs`). Step 6b: the built-in `plugin:http` (`plugins/http.rs`, `reqwest` with rustls; hosts and redirects checked against `capabilities.hosts`) and `plugin:notify` (`plugins/notify.rs`: an OS notification through the daemon and/or the workspace's webhook), the webhook channel (`plugins/webhook.rs`, `[notify.webhook]` with `url` or `url_secret`; the daemon posts the run changes in its `events`). Step 6c: the built-in `plugin:git` (`plugins/git.rs`: the system `git`, started like shell steps through `shell::run_program`; `commit` and `push`, `repo` inside `capabilities.write`, an optional `token` through `GIT_CONFIG_*`) and `git.auto_commit` (the engine commits the workspace folder after each run, `[git] push` pushes; a failure is a `warning` after the run's end, the only event allowed there). Step 7: local HTTP for the UI (`thymbra-faces/src/http.rs`, axum on `127.0.0.1` at a port the OS picks, in `daemon.json` as `http`): the token in `http-token` in the user config folder (created by the daemon, read for each request), `Host` and `Origin` checks (Tauri's origins only), REST resources over the same `daemon::call` as IPC, and SSE `/events` with run events, progress and live output lines (`plugins/output.rs`: the output file and, line by line, its own broadcast channel).
Decisions live in `docs/adr/` (001–018, all Accepted); file formats and interfaces in `docs/spec/`; test plan and walking skeleton in `docs/testing/`.
Read `docs/adr/README.md` first; it has the index and the implementation order.

## Fixed decisions (summary — the ADRs are authoritative)

- Rust core runs as a daemon, independent of the UI. Three thin faces: MCP (stdio), CLI, local HTTP (loopback + token + Host/Origin check).
- CLI and `thymbra mcp` reach the daemon over local IPC (Unix socket `.thymbra/daemon.sock` / Windows named pipe, JSON-RPC 2.0 with a version handshake). Local HTTP is for the UI only. Without a daemon, read-only commands read files directly (no lock, no writes); commands that start or advance a run, and `thymbra mcp`, start the daemon. `thymbra daemon install` registers it at login (ADR-017).
- Desktop only, single runner device per workspace. No mobile, no multi-device scheduling, no full-file encryption in v1.
- Procedure files are written only by the user's editor; run logs only by the core (ADR-007). The one exception: `new` creates a procedure file once and writes its `id:`.
- Run logs: one Markdown file per run in a central `runs/` folder, immutable frontmatter + append-only event blocks; state is derived from events. SQLite is a rebuildable index only (ADR-006).
- Steps run strictly top to bottom. `when:` may skip a step; conditions read only earlier step outputs. `on_failure: stop | continue`. No loops, no jumps (ADR-011).
- Executors per step: `human`, `agent`, `plugin:<id>`. Approval per step: `approval: none | before | after` (ADR-003).
- Agents: plan-then-approve; the approved plan becomes a run-scoped permission that can only narrow the procedure's `capabilities` (ADR-004). In v1 the core never launches agents.
- Agents call Thymbra plugins through the MCP tool `call_tool`: lease, plan and capabilities are checked there, secrets injected by the core, each call logged as `tool_called`. The agent's own tools and `plugin:shell` are outside enforcement; approval screens say so (ADR-018, ADR-004).
- Procedure approvals, stored `once` plans and plugin trust live in the user config folder, never in the workspace. `plan_approval: once` auto-passes only a subset of the stored plan. Plugin trust hashes the whole plugin folder (ADR-004, ADR-014).
- An expired agent lease follows the interrupted-step rule: idempotent → re-claimable, otherwise a human decides (ADR-012).
- Plugins are MCP servers plus a thin manifest (command, env, secrets, capabilities mapping, version). One server process per step; on timeout kill the process group — MCP cancellation is not relied on. Client is `rmcp`; servers start via `process-wrap` (process group / Job Object); the core kills the tree itself, it does not wait for rmcp's ~3 s drop cleanup (ADR-005, `spikes/mcp/`, `spikes/rmcp/`). Built-ins in the core: `shell`, `http`, `notify`, `git`.
- `idempotent` default is derived from capabilities / MCP annotations: read-only → true, otherwise false. Auto-retry only when true; `retry` counts total attempts. An interrupted non-idempotent step waits for a human: retry, mark done or cancel the run (ADR-002).
- A run with any failed step ends `failed`, even with `on_failure: continue`. A rejected `before` gate skips the step, a rejected `after` gate fails it (ADR-002, ADR-003). A condition reading a missing value is `false` with a warning (ADR-011).
- Values reach steps through `${{ inputs.x }}`, `${{ steps.id.outputs.k }}`, `${{ secrets.n }}` — paths, not expressions. Shell steps run without a shell by default; `run` is split into arguments before substitution; secrets only via `env` or built-in plugins' `with` (ADR-015).
- `schedule` requires `tz`; `every <duration>` is aligned to the Unix epoch in UTC (ADR-001).
- A skipped occurrence never gets its own run file: overlap skips are `occurrence_skipped` events in the blocking run; `missed: skip` writes one `run_skipped` file per wake with `count`, `first`, `last` (ADR-001).
- YAML is parsed with `serde-saphyr` (`deny_unknown_fields`, `Spanned<T>` for line numbers in validation errors). Not `serde_yaml`/`serde_norway`: it silently reads `when: !x` as `""` (ADR-013, `spikes/yaml/`).
- `when:` is CEL via the `cel` crate, stdlib only. Missing value → `false` + warning; other evaluation errors → step `failed`, `reason: condition_error` (ADR-011, `spikes/cel/`).
- IPC uses `interprocess` 2.4; the workspace lock is `std::fs::File::try_lock`. `.thymbra/` is `0700`; the daemon checks the peer euid; Windows pipe DACL is owner-only (ADR-017, `spikes/ipc/`).
- `plugin:shell` steps are `idempotent: false` by default; per-executor defaults are in `docs/spec/procedure-format.md`.
- Repo: Cargo workspace with `thymbra-core`, `thymbra-faces`, `thymbra` (bin); CI on Linux, macOS, Windows (ADR-016).
- License: Apache-2.0 (`LICENSE`, `NOTICE`). Set `license = "Apache-2.0"` once in the workspace `Cargo.toml` and inherit it with `license.workspace = true` (ADR-016).
- Secrets: OS keychain; files reference secrets by name only; values are never returned over MCP/HTTP and are masked in logs and live output (ADR-008).
- Git: optional history/backup layer, `git.auto_commit` off by default (ADR-009).
- v1 UI (Tauri): read-only. Procedure list, validation errors, live run monitor fed by SSE; live step logs open by default. No editors in v1 (ADR-010).

## Conventions

- Code, identifiers, file formats and docs terminology in English. Conversation with Laz is in Turkish.
- Laz writes vanilla JavaScript; keep Rust code small, well commented and well tested so he can review it.
- Test scheduling with a fake clock (DST, sleep/wake, clock changes, overlap).
- Before pushing: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (what CI runs, `.github/workflows/ci.yml`).

## Implementation order

See the end of `docs/adr/README.md`.

## Open items

- Step 7 is done; next is 8: MCP and `call_tool` (ADR-012, ADR-018).
- To check by hand on macOS and Linux: `cargo test -p thymbra-core --test http -- --ignored` makes one real HTTPS request (to `example.com`) to check TLS against the OS's certificates; it passed on Windows. The CI tests only use plain HTTP on `127.0.0.1`.
- To check by hand on macOS and Linux: `cargo test -p thymbra-core secrets::tests::the_os_keychain -- --ignored` uses the real OS keychain (it writes and removes one `thymbra-test-…` entry); it passed on Windows. On macOS also check that a daemon reading a secret gets no Keychain prompt, also after the program was rebuilt: the engine reads secrets synchronously and would wait for the prompt.
- To check by hand on every OS: `cargo test -p thymbra-core --test git -- --ignored` pushes one commit over HTTPS with a token (`plugin:git`'s `with.token`), with no credential helper, to the repository in `THYMBRA_TEST_PUSH_URL` (e.g. `https://github.com/<you>/<repo>.git`), the token in `THYMBRA_TEST_PUSH_TOKEN` (allowed to write contents). It makes a new branch `thymbra-test-<time>`; delete it afterwards. The CI tests push only to a local bare repository.
- To check by hand (not possible in CI): a real `thymbra daemon install` (the unit or LaunchAgent starts the daemon at login) and a real OS notification on macOS and Linux. Windows was checked by hand: the task starts the daemon without a window, the notification shows.
- Known limitation, to solve before step 8 (`thymbra mcp`): on Windows a daemon started in the background inherits the starting command's handles, so a command whose output goes to a pipe waits until the daemon stops. Laz chose to document it for now (`docs/spec/interfaces.md`); stable Rust has no `inherit_handles` yet and the workspace forbids `unsafe`.
- CLI binary name is `thymbra` (ADR-014).

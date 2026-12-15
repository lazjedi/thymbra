# Interfaces: CLI, MCP, HTTP — v1

Status: Draft for implementation. Decisions: ADR-004 (auth, approvals), ADR-010 (SSE), ADR-012 (agent claims), ADR-014 (`thymbra`), ADR-017 (daemon IPC), ADR-018 (agent tool calls).

All three faces call the same core API. Rule that holds everywhere: **human decisions are never exposed over MCP.** An agent cannot approve or reject a plan or gate, and cannot resolve an interrupted step; these come only from the UI, CLI or HTTP.

## CLI — `thymbra`

| Command | Purpose |
| --- | --- |
| `init [dir]` | Create a workspace layout |
| `new <id>` | Create a procedure file (the only engine write to `procedures/`) |
| `validate [path]` | Validate procedures; exit non-zero on errors |
| `list` | List procedures with state (`ok`, `invalid` — schedule paused, `needs_approval`) and next run |
| `run <procedure> [--input k=v]` | Start a manual run |
| `runs [--procedure id] [--status s]` | List runs |
| `show <run>` | Show a run's steps, outputs and log |
| `approve <run> <step>` / `reject <run> <step>` | Approve or reject a plan, a plan extension, a `before`/`after` gate, or one attempt of a plugin that is not trusted |
| `approve-procedure <id>` | Approve a procedure's `capabilities` (stored in the user config folder, ADR-004); runs waiting with `what: procedure` continue |
| `complete <run> <step> [--choice x]` | Finish a human step |
| `resolve <run> <step> retry \| mark-done \| cancel-run` | Decide what happens to an interrupted non-idempotent step (ADR-002) |
| `cancel <run>` | Cancel a run |
| `secret set <name> \| list \| rm <name>` | Manage secrets; values are never printed (see *Secrets*) |
| `plugin add <folder> [--trust] \| list \| trust <id>` | Install a plugin from a local folder, list plugins with their trust, trust one (see *Plugins*) |
| `daemon start \| stop \| status \| run` | Control the background core; `run` keeps it in the foreground (what `start` runs in the background) |
| `daemon install \| uninstall [--dry-run]` | Register the daemon to start at login (launchd / systemd user unit / Task Scheduler) |
| `migrate` | Upgrade run log schema after a backup |
| `mcp` | Run the MCP server on stdio for an agent client (see below) |

`<run>` is a run id or a unique start of it, in any case (like a short git commit id); an ambiguous start is an error.

The daemon reads `procedures/` again every 10 seconds, so an edit takes effect within that time. A run in progress keeps its snapshot (ADR-007).

The CLI reaches a running daemon over local IPC: a Unix socket at `.thymbra/daemon.sock` or a Windows named pipe, JSON-RPC 2.0, one message per line, version handshake first (ADR-017). The workspace is `--workspace`, else `THYMBRA_WORKSPACE`, else the nearest `thymbra.toml` above the current folder.

When the daemon is not running (ADR-017):

- Read-only commands (`list`, `runs`, `show`) read the files directly, without the lock and without writing anything. `validate` always reads the files, daemon or not: it checks what is on disk.
- Commands that start or advance a run (`run`, `complete`, `approve`, `reject`, `resolve`, `cancel`) and `thymbra mcp` start the daemon in the background, wait for its socket, then go through IPC.
- Management commands (`init`, `new`, `approve-procedure`, `plugin`) do not touch run state and work without the daemon; when it runs they also notify it over IPC. `secret` needs neither a workspace nor the daemon: secrets belong to the user, and the core reads them when a step starts.
- `migrate` refuses to run while the daemon is running.

### Daemon protocol

- The first request on a connection is `hello` with the client's `protocol` and `version`; the answer gives the daemon's `protocol`, `version` and `pid`. If they differ, the client says so and asks for a restart, and the daemon accepts only `shutdown` on that connection. `hello` and `shutdown` never change shape, so any version can stop any daemon.
- Methods mirror the CLI: `status`, `list_procedures`, `list_runs`, `get_run`, `start_run`, `complete`, `approve`, `reject`, `resolve`, `cancel`, `approve_procedure`, `trust_plugin`, `reload`, `shutdown`. Error codes: `-32700` not JSON, `-32600` unknown method or bad `params`, `-32000` the request failed (the message says why), `-32001` no `hello` yet, or another version.
- `.thymbra/daemon.json` names the running daemon: `pid`, `version`, `endpoint` (socket path or pipe name) and `started`. Clients take the endpoint from it. The daemon removes it and its socket when it stops; after a crash both stay and the next daemon replaces them. Only a daemon that holds the lock removes a socket file; clients delete nothing.
- `thymbra daemon run` exits with code 3 when another core holds the lock. When two commands start a daemon at once, one daemon wins and both commands use it.
- `thymbra daemon stop` returns once the lock is free. Steps running at that moment are interrupted and follow ADR-002 on the next start.
- The CLI prints times in UTC.

**Known limitation (Windows, v1).** A daemon that a command starts in the background inherits that command's inheritable handles, its stdout and stderr included. If that output goes to a pipe (`out=$(thymbra run x)`, `thymbra run x | findstr …`), the pipe stays open until the daemon stops and the reader waits. Start the daemon first (`thymbra daemon start` without a pipe, or at login), or send the output to a file. Stable Rust cannot start a process without passing handles yet (`CommandExt::inherit_handles` is unstable). To be solved before `thymbra mcp` (step 8), which agent clients start with pipes.

### Starting at login

`thymbra daemon install` registers the workspace's daemon for the current user, without administrator rights (ADR-017). `<hash>` is the first 16 hex digits of the SHA-256 of the workspace path, so every workspace has its own entry. `--dry-run` prints what would be written and run, and changes nothing.

| OS | Registration | Runs |
| --- | --- | --- |
| macOS | LaunchAgent `~/Library/LaunchAgents/thymbra.daemon.<hash>.plist`, `RunAtLoad`, no `KeepAlive` | `thymbra --workspace <dir> daemon run` |
| Linux | systemd user unit `~/.config/systemd/user/thymbra-<hash>.service` (or under `$XDG_CONFIG_HOME`), then `systemctl --user enable`; `Restart=on-failure` except exit code 3 | `thymbra --workspace <dir> daemon run` |
| Windows | Task Scheduler task `\Thymbra\daemon-<hash>`: at this user's logon, interactive, least privilege, no time limit | `thymbra-daemon.exe --workspace <dir>`, which runs `thymbra daemon run` without a console window |

- The daemon's output is appended to `.thymbra/daemon.log`. On macOS and Linux the registration carries the `PATH` (and `THYMBRA_CONFIG_DIR`, if set) of the terminal that ran `install`, so shell steps find the same programs as with `daemon start`.
- Registering does not start the daemon (`thymbra daemon start` does), and `uninstall` does not stop it (`thymbra daemon stop` does). Installing again replaces the entry, e.g. after the program moved.
- Linux: the unit runs while the user is logged in; `loginctl enable-linger` keeps it running otherwise. It is suggested, never run.
- `thymbra daemon status` says whether the daemon is registered. `list` and `validate` add a note when scheduled procedures exist and the daemon is not running.

### OS notifications

The daemon shows them (ADR-014), so they appear in the session it runs in. Which events give one:

| Event | Kind in `notify_on` |
| --- | --- |
| A step waits: for input, an approval, an agent, a decision after an interruption, its plugin's trust (the text names `thymbra plugin trust` and `thymbra approve`); a run waits for its procedure approval; a reminder (`remind_after`) | `waiting` |
| A run ends `failed`, `succeeded` or `cancelled` | `failed`, `succeeded`, `cancelled` |
| An occurrence is skipped because a run has not ended: once per blocking run (ADR-001) | always |
| A procedure file is invalid when the daemon starts, or becomes invalid (ADR-007) | always |
| A `plugin:notify` step's message, with `to: os` (the default) | always |

`os_notifications = false` turns all of them off. `settings.toml` is read for each notification, so a change applies at once; an invalid file is reported in the log and the defaults apply. The daemon writes each one to its log, `notify: <title>: <body>`, or `notify (off): …` when they are turned off.

The workspace's webhook (`[notify.webhook]`, `docs/spec/workspace.md`) gets the run changes whose kind is in its `events`, with the same title and text. The daemon logs each one, `webhook: <title>: <body>`, or `cannot send to the webhook: …`.

### Secrets

Secret values are in the OS keychain (ADR-008); the user config folder keeps their names (`docs/spec/workspace.md`, `secrets.toml`). A secret belongs to the user: the same name has the same value in every workspace. A procedure gets one only through its approved `capabilities.secrets`.

- `secret set <name>` asks for the value without echo in a terminal; otherwise it reads all of stdin, without its last line break (`… | thymbra secret set tok`). The value is never taken from an argument, where other programs could see it. Setting a name again replaces its value. Names are reference names: letters, digits, `_` and `-`, at most 64.
- When the OS keychain cannot be opened (Linux without a Secret Service, e.g. headless), the value goes into `secrets.toml` (`0600`) and `set` prints a warning. `THYMBRA_SECRET_STORE=file` chooses the file on purpose (tests, portable setups).
- `secret list` prints each name, where its value is (`keychain`, or `file (not in the keychain)`) and when it was set. Never a value.
- `secret rm <name>` removes the name and its value.

### Plugins

`thymbra plugin` manages the external plugins in `plugins/` (ADR-014; the folder and the trust records: `docs/spec/workspace.md`).

- `plugin add <folder>` copies a local folder to `plugins/<id>/`, with the `id` from its `thymbra-plugin.toml`, which must be valid. It refuses when `plugins/<id>/` exists (remove it to install again) and when the folder holds the workspace's `plugins/`. On macOS and Linux links are copied as links; on Windows a link to a file is copied as the file and a link to a folder is left out with a note. Then it shows the security warning and trusts the plugin with `--trust`, or after `y` to a question in a terminal; otherwise the plugin is installed untrusted.
- `plugin list` prints each installed plugin's `id`, `version` and trust: `trusted`, `not trusted`, `changed since trusted`, or `cannot be used: <why>` (a broken manifest, an unreadable folder). Then the built-in plugins.
- `plugin trust <id>` shows the warning and records trust in the folder as it is now. It does not ask: running it is the answer. Steps of open runs that wait for the plugin continue at once.
- The warning says that the plugin is not sandboxed, runs with the user's permissions, and is held to a procedure's capabilities only where its manifest maps them onto launch arguments (ADR-005).
- A step whose plugin is not trusted, or changed since it was, waits (`docs/spec/run-log.md`, *Plugin trust*). `thymbra approve <run> <step>` runs that one attempt without trusting the plugin; `thymbra reject <run> <step>` fails the step.

## MCP — stdio server for agents

`thymbra mcp` speaks MCP on stdio and forwards each call to the daemon over the same IPC channel (ADR-017). It holds no state of its own.

| Tool | Purpose |
| --- | --- |
| `list_procedures`, `get_procedure` | Read procedures |
| `list_runs`, `get_run` | Read runs and step states |
| `start_run` | Start a run (subject to procedure approval) |
| `list_agent_steps` | Steps waiting with `needs_agent` |
| `claim_step` | Claim one step; returns a lease |
| `heartbeat` | Extend the lease (default every 1 min, lease 5 min) |
| `submit_plan` | Submit the plan for approval (ADR-004) |
| `call_tool` | `run`, `step`, `lease`, `plugin`, `tool`, `args`: call a Thymbra plugin within the approved plan. Checked against the lease, plan and capabilities; secrets injected by the core; logged as `tool_called` (ADR-018) |
| `report_progress` | Ratio + message (live only) |
| `complete_step` | Finish with `outputs` |
| `fail_step` | Finish with a reason (`step_failed`, `reason: agent_failed`) |

`submit_plan`, `call_tool`, `report_progress`, `complete_step` and `fail_step` work only on an agent step that this client has claimed and whose lease is valid. There is no MCP tool for human steps or human decisions.

Tools never return secret values. Tool annotations declare `readOnlyHint` accurately.

### Plan format (`submit_plan`)

```yaml
summary: Back up photos and report the size
calls:                      # every Thymbra call the agent intends to make
  - plugin: shell
    tool: run
    command: restic         # shell only: program name the agent may run
  - plugin: http
    tool: request
    hosts: [api.example.com]
paths:
  read: [~/Photos]
  write: [/mnt/backup]
```

Each entry must lie inside the procedure's and step's `capabilities` (ADR-004). For `plan_approval: once` a new plan passes without asking when every call, host and path is covered by the stored plan. `call_tool` checks each call against these entries (ADR-018).

## Local HTTP

For the UI only; the CLI and MCP do not use it (ADR-017).


- Binds to `127.0.0.1` only. Requires `Authorization: Bearer <token>` from the user config folder. Rejects requests whose `Host` is not `127.0.0.1:<port>` / `localhost:<port>` or whose `Origin` is not the Thymbra UI (ADR-004).
- REST resources mirror the CLI: `/procedures`, `/runs`, `/runs/{id}`, `/runs/{id}/steps/{step}/{approve|reject|complete|resolve}`, `/runs/{id}/cancel`, `/procedures/{id}/approve`, `/secrets` (names only).
- `GET /events` — Server-Sent Events stream of all run events, including live `progress` and step output lines. Clients rebuild state from `GET /runs/{id}` after reconnecting (ADR-010).

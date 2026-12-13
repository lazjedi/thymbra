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
| `approve <run> <step>` / `reject <run> <step>` | Approve or reject a plan, a plan extension or a `before`/`after` gate |
| `approve-procedure <id>` | Approve a procedure's `capabilities` (stored in the user config folder, ADR-004); runs waiting with `what: procedure` continue |
| `complete <run> <step> [--choice x]` | Finish a human step |
| `resolve <run> <step> retry \| mark-done \| cancel-run` | Decide what happens to an interrupted non-idempotent step (ADR-002) |
| `cancel <run>` | Cancel a run |
| `secret set \| list \| rm <name>` | Manage secrets (values never printed) |
| `plugin add <path> \| list \| trust <id>` | Install and trust local plugins |
| `daemon start \| stop \| status` | Control the background core |
| `daemon install \| uninstall [--dry-run]` | Register the daemon to start at login (launchd / systemd user unit / Task Scheduler) |
| `migrate` | Upgrade run log schema after a backup |
| `mcp` | Run the MCP server on stdio for an agent client (see below) |

`<run>` is a run id or a unique start of it, in any case (like a short git commit id); an ambiguous start is an error.

The daemon reads `procedures/` again every 10 seconds, so an edit takes effect within that time. A run in progress keeps its snapshot (ADR-007).

The CLI reaches a running daemon over local IPC: a Unix socket at `.thymbra/daemon.sock` or a Windows named pipe, JSON-RPC 2.0, one message per line, version handshake first (ADR-017). The workspace is `--workspace`, else `THYMBRA_WORKSPACE`, else the nearest `thymbra.toml` above the current folder.

When the daemon is not running (ADR-017):

- Read-only commands (`list`, `runs`, `show`, `validate`) read the files directly, without the lock and without writing anything.
- Commands that start or advance a run (`run`, `complete`, `approve`, `reject`, `resolve`, `cancel`) and `thymbra mcp` start the daemon in the background, wait for its socket, then go through IPC.
- Management commands (`init`, `new`, `approve-procedure`, `secret`, `plugin`) do not touch run state and work without the daemon; when it runs they also notify it over IPC.
- `migrate` refuses to run while the daemon is running.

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

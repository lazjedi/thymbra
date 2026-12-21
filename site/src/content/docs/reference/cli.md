---
title: CLI
description: "Every thymbra command, how commands find the workspace and the daemon, starting at login, notifications, the MCP server and the plan format."
---

The `thymbra` CLI, the MCP server and the desktop app call the same core. One rule holds in all of them: **human decisions are never made over MCP.** An agent cannot approve or reject a plan or a gate, and cannot decide about an interrupted step.

## Commands

| Command | Purpose |
| --- | --- |
| `init [dir]` | Create a workspace layout |
| `new <id> [--title <title>]` | Create a procedure file from the template. `--title` is its `# ` heading, as written (one line, not empty); without it, the title comes from the id (`water-plants` gives "Water plants") |
| `validate [path]` | Validate procedures; exit non-zero on errors |
| `list` | List procedures with state (`ok`, `invalid` — schedule paused, `needs_approval`) and next run |
| `run <procedure> [--input k=v]` | Start a manual run |
| `runs [--procedure id] [--status s,…] [-n N \| --all]` | List the newest 50 runs, newest at the bottom; `-n` lists the newest N, `--all` every one. `--status` takes several, comma-separated (`waiting,running`) |
| `show <run>` | Show a run's steps, outputs and log; an agent step's plan, and for a plan that waits, what approving it does not cover |
| `approve <run> <step>` / `reject <run> <step>` | Approve or reject a plan, a plan extension, a `before`/`after` gate, or one attempt of a plugin that is not trusted |
| `approve-procedure <id>` | Approve a procedure's `capabilities`; runs waiting for it continue |
| `approvals [--json] \| revoke <procedure> [--plan <step>] [--yes]` | List your procedure approvals and stored plans for this workspace; take one back (*Approvals*) |
| `complete <run> <step> [--choice x]` | Finish a human step |
| `resolve <run> <step> retry \| mark-done \| cancel-run` | Decide what happens to an interrupted step that is not idempotent |
| `cancel <run>` | Cancel a run |
| `secret set <name> \| list \| rm <name>` | Manage secrets; values are never printed (*Secrets*) |
| `notifications [on \| off \| events <list> \| test [--webhook]]` | Show and change your OS notifications; send a test message (*OS notifications*) |
| `plugin add <folder> [--trust \| --dry-run] \| list \| trust <id> \| untrust <id> \| rm <id> [--yes]` | Install a plugin from a local folder, list plugins with their trust, trust one, take the trust back, remove one (*Plugins*) |
| `daemon start \| stop \| status [--json] \| run` | Control the background core; `run` keeps it in the foreground; `status --json` is what the desktop app reads |
| `daemon install \| uninstall [--dry-run]` | Register the daemon to start at login (*Starting at login*) |
| `daemon reindex` | Build the run index again from the run logs ([Run index](/thymbra/reference/run-logs/#run-index)) |
| `daemon log [-n N] [--json] \| --clear \| --keep <MB>` | Show the daemon's log, empty it, or set how large it may grow (*The daemon log*) |
| `mcp` | Run the MCP server on stdio for an agent client (*MCP server*) |

- `<run>` is a run id or a unique start of it, in any case, like a short git commit id. An ambiguous start is an error.
- The CLI prints times in UTC.
- The daemon reads `procedures/` again every 10 seconds, so an edit takes effect within that time. A run in progress keeps the procedure as it was when the run started.

## The workspace

Every command works on one workspace: `--workspace <dir>`, else `THYMBRA_WORKSPACE`, else the nearest folder with a `thymbra.toml` above the current one.

## The daemon

The daemon runs the workspace's procedures; one daemon per workspace. The CLI reaches it over local IPC: a Unix socket in `.thymbra/` on macOS and Linux, a named pipe on Windows, both reachable only by your user.

When the daemon is not running:

- **Read-only commands** (`list`, `runs`, `show`, `approvals`) read the files directly, without writing anything; runs are listed from a copy of the [run index](/thymbra/reference/run-logs/#run-index) in memory. `validate` always reads the files: it checks what is on disk.
- **Commands that start or advance a run** (`run`, `complete`, `approve`, `reject`, `resolve`, `cancel`, `approvals revoke`) and `thymbra mcp` start the daemon in the background and wait for it.
- **Management commands** (`init`, `new`, `approve-procedure`, `plugin`) work without the daemon, and tell it when it runs. `secret` needs neither a workspace nor the daemon; nor does `notifications`, except `notifications test`, which starts the daemon.

More:

- `.thymbra/daemon.json` names the running daemon: its process id, version and where it listens. The daemon writes its log to `.thymbra/daemon.log` (*The daemon log*).
- `thymbra daemon stop` returns once the daemon has stopped. Steps running at that moment are interrupted, and follow the interrupted-step rule on the next start ([Approvals](/thymbra/guides/approvals/#interrupted-steps)).
- `thymbra daemon run` exits with code 3 when another daemon already runs the workspace.
- The first start of a daemon in a workspace builds its run index from every run log, which takes a while with many runs. A command that started it waits and says so.
- A CLI of another version than the daemon says so and asks you to restart the daemon; that daemon accepts only `stop`.

## The daemon log

The daemon writes what it does and what goes wrong to `.thymbra/daemon.log`: one line per message, its time in UTC first. A daemon in a terminal (`thymbra daemon run`) shows the lines there too.

- `thymbra daemon log` prints the last 200 lines; `-n 1000` prints more. It needs no running daemon, so it also helps when the daemon does not start. `--json` prints them as JSON, for the desktop app.
- **Size.** The log grows to at most 1 MB, then it starts a new file and keeps the older one as `daemon.log.1`; so it takes at most twice the limit on disk. `thymbra daemon log --keep 5` sets the limit to 5 MB (1 to 100), for every workspace: it is `daemon_log_mb` in your [settings](/thymbra/reference/workspace/#user-settings). A running daemon follows a change at once.
- `thymbra daemon log --clear` empties the log and removes the older file. A running daemon goes on writing to the empty log.

## Starting at login

`thymbra daemon install` registers the workspace's daemon for the current user, without administrator rights. Every workspace has its own entry, named with `<hash>`, the first 16 hex digits of the SHA-256 of the workspace path. `--dry-run` prints what would be written and run, and changes nothing.

| OS | Registration | Runs |
| --- | --- | --- |
| macOS | LaunchAgent `~/Library/LaunchAgents/thymbra.daemon.<hash>.plist`, `RunAtLoad` | `thymbra --workspace <dir> daemon run` |
| Linux | systemd user unit `~/.config/systemd/user/thymbra-<hash>.service`, enabled with `systemctl --user enable`; restarted on failure | `thymbra --workspace <dir> daemon run` |
| Windows | Task Scheduler task `\Thymbra\daemon-<hash>`, at your logon | `thymbra-daemon.exe --workspace <dir>`, without a console window |

- On macOS and Linux the registration keeps the `PATH` of the terminal that ran `install`, so shell steps find the same programs as with `daemon start`.
- Registering does not start the daemon (`thymbra daemon start` does), and `uninstall` does not stop it (`thymbra daemon stop` does). Installing again replaces the entry, for example after the program moved.
- On Linux the unit runs while you are logged in; `loginctl enable-linger` keeps it running otherwise.
- `thymbra daemon status` says whether the daemon is registered. The desktop app's **Daemon…** page has a switch for the same ([The desktop app](/thymbra/guides/desktop-app/#daemon)).

## OS notifications

The daemon shows them, so they appear also when the app is closed.

| Event | Kind in `notify_on` |
| --- | --- |
| A step waits for you: for input, an approval, a decision after an interruption, its plugin's trust; a run waits for its procedure's approval; a reminder (`remind_after`) | `waiting` |
| A run ends `failed`, `succeeded` or `cancelled` | `failed`, `succeeded`, `cancelled` |
| A scheduled run is skipped because the previous one has not ended (once per open run) | always |
| A procedure file is invalid when the daemon starts, or becomes invalid | always |
| A `plugin:notify` step's message, with `to: os` (the default) | always |

`notify_on` and `os_notifications = false`, which turns them all off, are in `settings.toml` ([User settings](/thymbra/reference/workspace/#user-settings)). It is read for each notification, so a change applies at once.

The workspace's webhook gets the run changes whose kind is in its `events`, with the same title and text ([`thymbra.toml`](/thymbra/reference/workspace/#thymbratoml)).

```sh
thymbra notifications                          # the settings, and this workspace's webhook
thymbra notifications off                      # none at all; `on` turns them on again
thymbra notifications events waiting,failed    # which run changes give one; or `none`
thymbra notifications test                     # a test notification from the daemon
thymbra notifications test --webhook           # a test message to the webhook
```

- `on`, `off` and `events` change only those lines of `settings.toml` and keep the rest, comments too. An invalid file is not written over: fix it first.
- `test` is refused while notifications are off. A webhook test has `event: test` and is about no run.
- On Windows and macOS, notifications show as Thymbra, with its icon, once the desktop app is installed. With only the CLI they show as PowerShell (Windows) or Finder (macOS).

## Secrets

Secret values are in the OS keychain; the user config folder keeps their names. A secret belongs to the user: the same name has the same value in every workspace. A procedure gets one only through its approved `capabilities.secrets`.

- `secret set <name>` asks for the value without echo in a terminal; otherwise it reads all of its input, without its last line break (`… | thymbra secret set tok`). The value is never taken from an argument. Setting a name again replaces its value. Names are letters, digits, `_` and `-`, at most 64.
- When the OS keychain cannot be opened (Linux without a Secret Service, for example headless), the value goes into `secrets.toml`, readable only by you, and `set` prints a warning. `THYMBRA_SECRET_STORE=file` chooses the file on purpose.
- `secret list` prints each name, where its value is (`keychain`, or `file (not in the keychain)`) and when it was set. Never a value.
- `secret rm <name>` removes the name and its value.

## Plugins

`thymbra plugin` manages the external plugins in `plugins/` ([Plugins](/thymbra/guides/plugins/)).

- `plugin add <folder>` copies a local folder to `plugins/<id>/`, with the `id` from its `thymbra-plugin.toml`, which must be valid. It refuses when `plugins/<id>/` exists (remove it to install again). Then it shows the security warning and trusts the plugin with `--trust`, or after `y` to its question in a terminal; otherwise the plugin is installed untrusted.
- `plugin list` prints each installed plugin's `id`, `version` and trust: `trusted`, `not trusted`, `changed since trusted`, or `cannot be used: <why>`. Then the built-in plugins.
- `plugin add <folder> --dry-run` makes the same checks and shows what would be installed, the secrets it asks for and the warning, without copying anything. `--json` prints that as JSON.
- `plugin trust <id>` shows the warning and trusts the plugin's folder as it is now. It does not ask: running it is the answer. Steps of open runs that wait for the plugin continue at once.
- `plugin untrust <id>` takes back the trust in the folder as it is now, in every workspace. A step attempt running now finishes; the next ones wait. When the folder as it is now is not trusted, nothing changes.
- `plugin rm <id>` deletes `plugins/<id>/`. It lists the procedures that use the plugin and asks in a terminal; `--yes` does not ask, and without a terminal it refuses without `--yes`. Its trust stays.
- The warning says that the plugin is not sandboxed, runs with your permissions, and is held to a procedure's capabilities only where its manifest maps them onto launch arguments.
- `thymbra approve <run> <step>` runs one attempt of a plugin that is not trusted, without trusting it; `thymbra reject <run> <step>` fails the step.

## Approvals

`thymbra approvals` shows what you approved for this workspace, and takes it back ([Approvals](/thymbra/guides/approvals/#taking-an-approval-back)). Approvals are kept in your [user config folder](/thymbra/reference/workspace/#user-settings).

- Without arguments it prints the procedure approvals, with when each was approved and a note when it is not in use: outdated (its `capabilities` changed since), its file has errors, or no procedure has its id now. Then the plans stored for `plan_approval: once` steps, with `(not in use)` when the step has no `plan_approval: once` now. `--json` prints the same as JSON, for the desktop app.
- `approvals revoke <procedure>` takes back the procedure approval. Its next runs wait for a new one, and its runs that are running or waiting now are cancelled; runs that have not started or wait for a new approval are not. With such runs it lists them and asks in a terminal; `--yes` does not ask, and without a terminal it refuses unless `--yes` is given. Its stored plans stay.
- `approvals revoke <procedure> --plan <step>` forgets that step's stored plan; its next plan asks again. No run changes.
- `revoke` goes through the daemon and starts it if none runs, as `cancel` does. An agent cannot take back an approval: it is no MCP tool.

## MCP server

`thymbra mcp` speaks [MCP](https://modelcontextprotocol.io) on stdio and passes each call on to the daemon. It holds no state of its own, starts the daemon if none runs, writes only MCP messages to its standard output (errors go to standard error) and ends when the client closes its input.

An agent client usually starts it from a folder of its own, so the client's configuration names the workspace: `{"command": "thymbra", "args": ["mcp", "--workspace", "/path/to/workspace"]}`, or sets `THYMBRA_WORKSPACE`. The flow is in [Agents and MCP](/thymbra/guides/agents/).

| Tool | Arguments | Purpose |
| --- | --- | --- |
| `list_procedures` | — | Procedures with state and next run |
| `get_procedure` | `id` | One procedure, its file as written and its outline |
| `list_runs` | `procedure`?, `status`?, `since`?, `before`?, `limit`? | Runs, newest first, 50 at a time; `total` says how many match, and `next`, given as `before`, reads the next page. `status` takes several, comma-separated; `limit: 0` gives all |
| `get_run` | `run` | A run's steps and state |
| `start_run` | `procedure`, `inputs` | Start a run (subject to procedure approval) |
| `list_agent_steps` | — | Steps waiting for an agent |
| `claim_step` | `run`, `step` | Claim one step; returns a lease, the task and the capabilities |
| `heartbeat` | `run`, `step`, `lease` | Keep the lease (every minute by default; the lease lasts 5 minutes) |
| `list_plugin_tools` | … `plugin` | A plugin's tools, their arguments and `readOnlyHint`, for writing the plan |
| `submit_plan` | … `plan` | Submit the plan for approval (*Plan format*) |
| `call_tool` | … `plugin`, `tool`, `args` | Call a Thymbra plugin within the approved plan (*`call_tool`*) |
| `report_progress` | … `progress`?, `message`? | A ratio from 0 to 1 and a message, shown live, not logged |
| `complete_step` | … `outputs` | Finish with outputs; needs an approved plan |
| `fail_step` | … `message` | Finish with a failure (`reason: agent_failed`) |

… stands for `run`, `step` and `lease`: these work only on a step this client claimed, with a lease that holds.

- Results are structured content, always an object. A refused call (bad arguments, a lease that ended, a plan that does not fit) is a tool result with `isError: true` and the reason as its text, so the agent can read it and try again.
- `agent` in the run log is the name in the client's `clientInfo`.
- Tools never return secret values.
- When the connection to the daemon breaks, that call fails and says so, and the next call connects again. The failed call is not sent again: the daemon may have done it.

### The lease

- `claim_step` gives the agent its own lease: a random token that is never written down, sent with each later call.
- A lease without a `heartbeat` within `claim_lease` (5 minutes by default) ends: the step's claim expires, and the interrupted-step rule applies. The lease does not run out while a person decides about the plan or a plan extension, nor while a `call_tool` call runs.
- One plan at a time. A plan that does not fit is refused with the reasons and nothing is written; the agent may send another. `submit_plan` answers whether it was approved at once (a stored `once` plan covered it); otherwise it waits for a person.
- After a rejected plan the claim goes on, with a new lease, and the agent may submit another plan.
- When the daemon restarts, every claim ends.

### Plan format

```yaml
summary: Back up photos and report the size
calls:                      # every Thymbra call the agent intends to make
  - plugin: shell
    tool: run
    command: restic         # shell only: the program the agent may run
  - plugin: http
    tool: request
    hosts: [api.example.com]
paths:
  read: [~/Photos]
  write: [/mnt/backup]
```

Each entry must lie inside the step's `capabilities` (its own block, else the procedure's). Checked when the plan is submitted:

- `summary` is required; unknown fields are refused.
- `plugin` is in the capabilities' `plugins`. A built-in plugin's `tool` is one of its tools: `shell`: `run`; `http`: `request`; `notify`: `send`; `git`: `commit`, `push`. An external plugin's tool is checked by its server when it is called.
- A `shell` call needs `command`, one program name without arguments. An `http` call needs `hosts`, each in the capabilities' `hosts`. A `git` call needs `paths.write`.
- `paths.read` lie inside the capabilities' `read`, `paths.write` inside `write`: the same folder or one below it, compared as written. A path with `..` is refused.

With `plan_approval: once` a new plan passes without asking when the stored plan covers it: each call by one with the same `plugin`, `tool` and `command`, each host by a host of the stored plan, each path by a stored path of the same kind it lies in. A person's approval of a `once` plan replaces the stored plan.

`show` and `approve` print the plan and say what approving it does not cover: the agent's own tools are outside Thymbra's control, and with a `shell` call, shell commands run with your permissions and `read` / `write` are not enforced for them.

### `call_tool`

For a built-in plugin, `args` are those of a step of the plugin ([Procedure format](/thymbra/reference/procedure-format/)):

| `plugin` | `tool` | `args` |
| --- | --- | --- |
| `shell` | `run` | `run`, the command line (split into arguments, no shell), and `env`. `shell: true` is not available: its command could not be checked against the plan |
| `http` | `request` | `method`, `url`, `headers`, `body` |
| `notify` | `send` | `message`, `title`, `to` |
| `git` | `commit`, `push` | `with` of a git step without `action`: the tool is the action |

For an external plugin, `args` are the tool's own arguments, as its server lists them.

`${{ inputs.… }}`, `${{ steps.… }}` and `${{ run.… }}` are filled in as in a step. `${{ secrets.<name> }}` only for a secret in the agent step's `secrets`, and only where a built-in plugin takes one: shell `env`, git `token`, anywhere in http, nowhere in notify. An external plugin gets its secrets only through its manifest's `secret_env`. The agent never sees a value.

A call is checked in this order; the first check that fails refuses it:

1. The lease holds the step, its plan is approved, the step is running and no other call of the step runs. Otherwise the call is refused and nothing is logged.
2. The plugin is in the step's capabilities. Otherwise `tool_called` with `status: denied`.
3. The tool is the plugin's, the arguments have its shape and secrets are only where it takes them. Otherwise `status: error`.
4. What the call needs fits the capabilities: for shell its program, for http the URL's host, for git the repository in `write`. Otherwise `status: denied`.
5. The approved plan covers it. Otherwise the call is logged with `status: denied` and the step waits for a person with a plan extension: what the call needs. An approved extension is added to the plan, and the agent calls again.
6. The plugin's own checks, with the plan as its limits: http reaches only the plan's hosts, redirects too; git's repository lies inside the plan's `paths.write`; an external plugin must be trusted when its server starts.

Then the call runs as a step of the plugin would, with the agent step's secrets and the plugin timeout, but not past the agent step's timeout. Its output file is `<step>.<attempt>.call-<n>.log` in the run's folder. When it ends it is logged as `tool_called`, and the agent gets `status`, `outputs` (masked), `message` and `output_file`.

An external plugin's server is kept open for the agent step: the first call starts it, the next ones use it. It is stopped when no agent holds the step any more.

## Local HTTP

The daemon also serves HTTP on `127.0.0.1`, at a port the OS picks, for the desktop app only; the CLI and MCP do not use it. Every request needs the token in `http-token` in the [user config folder](/thymbra/reference/workspace/#user-settings), and requests from web pages other than the app's are refused.

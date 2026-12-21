# Interfaces: CLI, MCP, HTTP — v1

Status: Draft for implementation. Decisions: ADR-004 (auth, approvals), ADR-010 (SSE), ADR-012 (agent claims), ADR-014 (`thymbra`), ADR-017 (daemon IPC), ADR-018 (agent tool calls).

All three faces call the same core API. Rule that holds everywhere: **human decisions are never exposed over MCP.** An agent cannot approve or reject a plan or gate, and cannot resolve an interrupted step; these come only from the UI, CLI or HTTP.

## CLI — `thymbra`

| Command | Purpose |
| --- | --- |
| `init [dir]` | Create a workspace layout |
| `new <id> [--title <title>]` | Create a procedure file (the only engine write to `procedures/`). The template is valid as it is: one human step, the common frontmatter fields as YAML comments, and example steps inside an HTML comment (the site's *Writing procedures*, `site/src/content/docs/guides/writing-procedures.md`). `--title` is its `# ` heading, as written (one line, not empty); without it, the title comes from the id (`water-plants` gives "Water plants") |
| `validate [path]` | Validate procedures; exit non-zero on errors |
| `list` | List procedures with state (`ok`, `invalid` — schedule paused, `needs_approval`) and next run |
| `run <procedure> [--input k=v]` | Start a manual run |
| `runs [--procedure id] [--status s,…] [-n N \| --all]` | List runs, the newest 50 unless `-n` or `--all` says otherwise (see *Runs and the run index*) |
| `show <run>` | Show a run's steps, outputs and log; an agent step's plan, and for a plan that waits, what approving it does not cover (*Plan format*) |
| `approve <run> <step>` / `reject <run> <step>` | Approve or reject a plan, a plan extension, a `before`/`after` gate, or one attempt of a plugin that is not trusted. After approving a plan, `approve` prints it with the same notes as `show` |
| `approve-procedure <id>` | Approve a procedure's `capabilities` (stored in the user config folder, ADR-004); runs waiting with `what: procedure` continue |
| `approvals [--json] \| revoke <procedure> [--plan <step>] [--yes]` | List this workspace's procedure approvals and stored plans; take one back (see *Approvals*) |
| `complete <run> <step> [--choice x]` | Finish a human step |
| `resolve <run> <step> retry \| mark-done \| cancel-run` | Decide what happens to an interrupted non-idempotent step (ADR-002) |
| `cancel <run>` | Cancel a run |
| `secret set <name> \| list \| rm <name>` | Manage secrets; values are never printed (see *Secrets*) |
| `notifications [on \| off \| events <list> \| test [--webhook]]` | Show and change the user's OS notifications; send a test message (see *OS notifications*) |
| `plugin add <folder> [--trust \| --dry-run [--json]] \| list \| trust <id> \| untrust <id> \| rm <id> [--yes]` | Install a plugin from a local folder, list plugins with their trust, trust one, take the trust back, remove one (see *Plugins*) |
| `daemon start \| stop \| status [--json] \| run` | Control the background core; `run` keeps it in the foreground (what `start` runs in the background); `status --json` is for the desktop app (see *Starting at login*) |
| `daemon install \| uninstall [--dry-run]` | Register the daemon to start at login (launchd / systemd user unit / Task Scheduler) |
| `daemon reindex` | Build the run index again from the run logs (see *Runs and the run index*) |
| `daemon log [-n N] [--json [--after <cursor>]] \| --clear \| --keep <MB>` | Show the daemon's log, empty it, or set how large it may grow (see *Daemon log*) |
| `mcp` | Run the MCP server on stdio for an agent client (see below) |

`<run>` is a run id or a unique start of it, in any case (like a short git commit id); an ambiguous start is an error.

The daemon reads `procedures/` again every 10 seconds, so an edit takes effect within that time. A run in progress keeps its snapshot (ADR-007).

The CLI reaches a running daemon over local IPC: a Unix socket at `.thymbra/daemon.sock` or a Windows named pipe, JSON-RPC 2.0, one message per line, version handshake first (ADR-017). The workspace is `--workspace`, else `THYMBRA_WORKSPACE`, else the nearest `thymbra.toml` above the current folder.

When the daemon is not running (ADR-017):

- Read-only commands (`list`, `runs`, `show`) read the files directly, without the lock and without writing anything: the run index as a copy in memory, brought up to date from the run logs (*Runs and the run index*). `validate` always reads the files, daemon or not: it checks what is on disk.
- Commands that start or advance a run (`run`, `complete`, `approve`, `reject`, `resolve`, `cancel`, `approvals revoke`) and `thymbra mcp` start the daemon in the background, wait for its socket, then go through IPC.
- `approvals` without `revoke` reads the files, like `list`.
- Management commands (`init`, `new`, `approve-procedure`, `plugin`) do not touch run state and work without the daemon; when it runs they also notify it over IPC. `secret` needs neither a workspace nor the daemon: secrets belong to the user, and the core reads them when a step starts. `notifications` changes the user's settings without either; only `notifications test` needs the workspace's daemon, and starts it.
- There is no `migrate` yet: schema 1 is the only run log schema. It comes with schema 2 (`run-log.md`, *Versioning*), and refuses to run while the daemon is running.

### Runs and the run index

- `thymbra runs` lists the newest 50 runs that match, newest at the bottom so that they stay in view in a terminal, and under them how many older ones it leaves out. `-n N` lists the newest N, `--all` every one. `--status` takes one status or several, comma-separated (`--status waiting,running`).
- Lists of runs come from the run index, `.thymbra/index.sqlite` (`docs/spec/run-log.md`, *Run index*), not from reading every log. The daemon keeps it up to date as it writes. Without a daemon the CLI copies the file into memory, reads the logs that changed since, and writes nothing; without the file it reads every log.
- `thymbra daemon reindex` builds the index again from the run logs, for an index that seems wrong. It needs the daemon, the index's only writer, and starts it if none runs. It prints how many runs it found and how many logs it cannot read; `thymbra daemon status` names those.
- A daemon opens the run index before it answers, and a first start builds it from every log, which takes a while with many runs. A command that started the daemon waits 10 seconds for an answer, then, while the daemon it started runs and holds the lock, up to 5 minutes more, and says on standard error that it is waiting.

### Daemon protocol

- The first request on a connection is `hello` with the client's `protocol` and `version`; the answer gives the daemon's `protocol`, `version` and `pid`. If they differ, the client says so and asks for a restart, and the daemon accepts only `shutdown` on that connection. `hello` and `shutdown` never change shape, so any version can stop any daemon.
- Methods mirror the CLI: `status`, `list_procedures`, `list_runs`, `get_run`, `start_run`, `complete`, `approve`, `reject`, `resolve`, `cancel`, `approve_procedure`, `revoke_approval`, `trust_plugin`, `reload`, `reindex`, `shutdown`; for the UI also `list_plugins` (`GET /plugins`), `list_secrets` (`GET /secrets`), `get_notifications` (`GET /notifications`) and `test_notification` (`POST /notifications/test`; also for `thymbra notifications test`). For `thymbra mcp` also `get_procedure` and the agent methods: `list_agent_steps`, `claim_step`, `heartbeat`, `submit_plan`, `report_progress`, `complete_step`, `fail_step`, `list_plugin_tools`, `call_tool` (*MCP*). Error codes: `-32700` not JSON, `-32600` unknown method or bad `params`, `-32000` the request failed (the message says why), `-32001` no `hello` yet, or another version.
- `.thymbra/daemon.json` names the running daemon: `pid`, `version`, `endpoint` (socket path or pipe name), `http` (where local HTTP listens, e.g. `127.0.0.1:49152`; absent when it does not) and `started`. Clients take the endpoint from it. The daemon removes it and its socket when it stops; after a crash both stay and the next daemon replaces them. Only a daemon that holds the lock removes a socket file; clients delete nothing.
- `thymbra daemon run` exits with code 3 when another core holds the lock. When two commands start a daemon at once, one daemon wins and both commands use it.
- `thymbra daemon stop` returns once the lock is free. Steps running at that moment are interrupted and follow ADR-002 on the next start.
- The CLI prints times in UTC.

A daemon that a command starts in the background gets none of that command's standard input, output or error, so a pipe the command writes to (`out=$(thymbra run x)`, an agent client that starts `thymbra mcp`) closes when the command exits. On Windows a new process gets every handle marked inheritable, and stable Rust cannot pass only some yet (`CommandExt::inherit_handles` is unstable): the command clears that mark on its three standard handles before it starts the daemon (ADR-017).

### Starting at login

`thymbra daemon install` registers the workspace's daemon for the current user, without administrator rights (ADR-017). `<hash>` is the first 16 hex digits of the SHA-256 of the workspace path, so every workspace has its own entry. `--dry-run` prints what would be written and run, and changes nothing.

| OS | Registration | Runs |
| --- | --- | --- |
| macOS | LaunchAgent `~/Library/LaunchAgents/thymbra.daemon.<hash>.plist`, `RunAtLoad`, no `KeepAlive` | `thymbra --workspace <dir> daemon run` |
| Linux | systemd user unit `~/.config/systemd/user/thymbra-<hash>.service` (or under `$XDG_CONFIG_HOME`), then `systemctl --user enable`; `Restart=on-failure` except exit code 3 | `thymbra --workspace <dir> daemon run` |
| Windows | Task Scheduler task `\Thymbra\daemon-<hash>`: at this user's logon, interactive, least privilege, no time limit | `thymbra-daemon.exe --workspace <dir>`, which runs `thymbra daemon run` without a console window |

- The daemon's output is appended to `.thymbra/daemon.log` (*Daemon log*). On macOS and Linux the registration carries the `PATH` (and `THYMBRA_CONFIG_DIR`, if set) of the terminal that ran `install`, so shell steps find the same programs as with `daemon start`.
- Registering does not start the daemon (`thymbra daemon start` does), and `uninstall` does not stop it (`thymbra daemon stop` does). Installing again replaces the entry, e.g. after the program moved.
- Linux: the unit runs while the user is logged in; `loginctl enable-linger` keeps it running otherwise. It is suggested, never run.
- `thymbra daemon status` says whether the daemon is registered. `list` and `validate` add a note when scheduled procedures exist and the daemon is not running.
- `thymbra daemon status --json` prints the same as one object, for the desktop app's Daemon page (`docs/spec/ui.md`): `daemon` (what `GET /status` gives, or `null` when no daemon of this version answers), `problem` (why there is none although something runs: a daemon of another version, or a core that holds the lock and does not answer; else `null`), `starts_at_login` (where it is registered, as `status` prints it, e.g. `Task Scheduler task \Thymbra\daemon-<hash>`, or `null`) and `linger` (`true` on Linux, where the entry runs only while the user is logged in).

### Daemon log

The daemon writes its log itself, to `.thymbra/daemon.log`: one line per message, its UTC time first (`2026-12-20T15:46:49.4622122Z invalid: …`); a message of several lines keeps its line breaks, and its next lines have no time. The lines are written as the daemon says them; the log is for finding out what happened, not a format to parse.

- **Size.** `daemon_log_mb` in the user's `settings.toml` (`docs/spec/workspace.md`, *User settings*; 1 to 100, default 1) is how large the file may grow. A line that would take it over the limit first turns it into `daemon.log.1`, in place of the older one, and the line starts a new `daemon.log`. So the log takes at most twice the limit on disk. The limit is read when the file is over 1 MB, so a change applies to a running daemon at once.
- **Standard error.** The programs that start the daemon (*Starting at login*, and `daemon start`) still send its standard error to `daemon.log`, for what comes before the log is open. The daemon writes each line to its standard error too, unless that is the log file itself (or its older file): so a daemon in a terminal (`daemon run`) shows its lines there, and none shows twice in the file. A panic is written to the log.
- `thymbra daemon log` prints the last 200 lines (`-n` changes it), from `daemon.log.1` too when `daemon.log` has fewer. It reads the files: no daemon is needed.
- `--json` prints `{"path", "size", "keep_mb", "lines", "more", "cursor", "reset"}`: the path of `daemon.log`, both files' bytes, the limit, the lines oldest first, whether older lines are left, and a cursor. `--after <cursor>` prints only the whole lines written since that answer (a line still being written waits for the next read); when the log was turned over or emptied since, `reset` is `true` and `lines` are the last ones, as without it. The desktop app reads it every 2 s this way (`docs/spec/ui.md`, *Daemon page*).
- `--clear` empties `daemon.log` and removes `daemon.log.1`; a running daemon goes on writing at the start of the empty file. It does not ask: running it is the answer.
- `--keep <MB>` sets `daemon_log_mb`, as `notifications` sets its keys (*OS notifications*): only that key changes, a missing file is made, an invalid one is refused. It is the user's: it applies to every workspace.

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

`thymbra notifications`:

- Without arguments it prints `os_notifications`, the kinds in `notify_on`, those that always show and, in a workspace, its webhook without its URL: whether the URL is in `thymbra.toml` or which secret holds it, the bearer token's secret and its `events`. It reads the files; an invalid `settings.toml` is named, and the defaults are shown.
- `on` and `off` set `os_notifications`; `events <list>` sets `notify_on`: kinds separated by commas (`waiting,failed`), or `none`. They change only these keys of `settings.toml` and keep the rest of the file, comments too; a missing file is made. An invalid file is refused, so that it is fixed by hand and not written over.
- `test` shows a notification from the daemon (title `Thymbra`, the workspace's name in the text). It is refused while `os_notifications` is `false`, so it shows what the setting does. `test --webhook` posts a test message to the webhook the daemon uses; a failure says why, masked. The daemon logs both like any other.

On Windows and macOS a notification names an app the OS knows. Without one, `notify-rust` borrows PowerShell's (Windows) or Finder's (macOS). The desktop app's installer makes the OS know its identifier, `io.github.lazjedi.thymbra`: on Windows its Start Menu shortcut `Thymbra.lnk` carries it, on macOS `Thymbra.app` has it. When the daemon starts and finds the app installed, its notifications name that identifier, so they show as Thymbra with the app's icon. Without the app (only the CLI, a development build) they keep the borrowed one: Windows may not show a toast under an identifier it does not know.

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
- `plugin add <folder> --dry-run` makes the same checks and shows what would be installed, the secrets the manifest asks for (set or not) and the warning; it copies nothing. With `--json` it prints `{"id", "manifest"}` instead, the manifest as `GET /plugins` gives it; the app uses it before asking. `--json` needs `--dry-run`; `--dry-run` and `--trust` exclude each other.
- `plugin trust <id>` shows the warning and records trust in the folder as it is now. It does not ask: running it is the answer. Steps of open runs that wait for the plugin continue at once.
- `plugin untrust <id>` removes the record that trusts the folder as it is now (its `id`, `version` and hash); records of other versions stay. The same files are then not trusted in any workspace. A step attempt that runs now finishes; the next attempts wait, as for a plugin never trusted. It needs no daemon: trust is read when an attempt starts. When the folder as it is now is not trusted, it says so and changes nothing.
- `plugin rm <id>` removes `plugins/<id>/`. It first lists the procedures that use the plugin: those with its steps become invalid, those that only name it in `capabilities.plugins` lose their agent's calls to it. In a terminal it then asks (`y` to remove); `--yes` does not ask, and without a terminal it refuses unless `--yes` is given. It refuses a built-in id and an id that is not one folder name. A running daemon reads `procedures/` again at once. Trust records stay: the same files installed again are trusted at once.
- The warning says that the plugin is not sandboxed, runs with the user's permissions, and is held to a procedure's capabilities only where its manifest maps them onto launch arguments (ADR-005).
- A step whose plugin is not trusted, or changed since it was, waits (`docs/spec/run-log.md`, *Plugin trust*). `thymbra approve <run> <step>` runs that one attempt without trusting the plugin; `thymbra reject <run> <step>` fails the step.

### Approvals

`thymbra approvals` shows what the user approved for this workspace (ADR-004; the file: `docs/spec/workspace.md`, `approvals.toml`), and takes it back.

- Without arguments it prints the procedure approvals, each with its id, when it was approved and a note when it is not in use: `outdated` (its `capabilities` changed since), its file has errors now (it applies again once the file is fixed, if the block stays), or no procedure has this id now. Then the stored plans of `plan_approval: once` steps, each with its procedure, step and time, the plan as `show` prints one, and `(not in use)` when the step is no agent step with `plan_approval: once` now.
- `--json` prints the same for the desktop app: `{"procedures": [...], "plans": [...]}`. A procedure entry has `procedure`, `title` (`null` when no valid file has the id), `approved_at` and `state`: `approved`, `outdated`, `invalid` or `gone`. A plan entry has `procedure`, `title`, `step`, `step_title`, `approved_at`, `plan` (as in `show`) and `in_use`.
- `revoke <procedure>` takes back the procedure approval: the next runs, scheduled ones too, wait for a new one (`what: procedure`), and the runs under it are cancelled: those running or waiting, not those pending or waiting for a new approval, which wait for one after it as well. With such runs it lists them and asks in a terminal (`y`); `--yes` does not ask, and without a terminal it refuses unless `--yes` is given. The stored plans stay.
- `revoke <procedure> --plan <step>` forgets that step's stored plan: its next plan asks a person again. No run changes.
- Both go through the daemon (`revoke_approval` with `procedure` and an optional `plan`; the answer has `cancelled`, the run ids), which they start, as the cancelling has to happen where the runs are. Taking back something that is not there is an error that names it.
- Neither is an MCP tool or a local HTTP resource: an agent cannot take back an approval, and the app runs the CLI.

## MCP — stdio server for agents

`thymbra mcp` speaks MCP on stdio and forwards each call to the daemon over the same IPC channel (ADR-017). It holds no state of its own. It starts the daemon if none runs, writes only MCP messages to its standard output (errors go to standard error) and ends when the client closes its standard input.

An agent client usually starts it from a folder of its own, so the client's configuration names the workspace, e.g. `{"command": "thymbra", "args": ["mcp", "--workspace", "/path/to/workspace"]}`, or sets `THYMBRA_WORKSPACE`.

| Tool | Purpose |
| --- | --- |
| `list_procedures`, `get_procedure` | Read procedures |
| `list_runs`, `get_run` | Read runs and step states |
| `start_run` | Start a run (subject to procedure approval) |
| `list_agent_steps` | Steps waiting with `needs_agent` |
| `claim_step` | Claim one step; returns a lease |
| `heartbeat` | Extend the lease (default every 1 min, lease 5 min) |
| `list_plugin_tools` | `run`, `step`, `lease`, `plugin`: a plugin's tools, their arguments and `readOnlyHint`, for writing the plan (*`call_tool`*) |
| `submit_plan` | Submit the plan for approval (ADR-004) |
| `call_tool` | `run`, `step`, `lease`, `plugin`, `tool`, `args`: call a built-in Thymbra plugin within the approved plan. Checked against the lease, plan and capabilities; secrets injected by the core; logged as `tool_called` (ADR-018; *`call_tool`*) |
| `report_progress` | Ratio + message (live only) |
| `complete_step` | Finish with `outputs` |
| `fail_step` | Finish with a reason (`step_failed`, `reason: agent_failed`) |

`submit_plan`, `list_plugin_tools`, `call_tool`, `report_progress`, `complete_step` and `fail_step` work only on an agent step that this client has claimed and whose lease is valid. There is no MCP tool for human steps or human decisions.

Each tool is the daemon method with the same name, and its arguments are that method's `params`:

- `list_procedures`; `get_procedure`: `id`, answered with the procedure as `list_procedures` gives it, `source`, its file as written, and `outline`, what a valid file says (*Local HTTP*, *What the answers hold*). `list_runs`: `procedure`, `status` (one or several, comma-separated), `since` (RFC 3339), `before` (a page's `next`) and `limit` (50 if not given, `0` for all), all optional, answered with a page of runs as `GET /runs` gives it. `get_run`: `run`. `start_run`: `procedure`, `inputs` (values as text).
- `list_agent_steps`; `claim_step`: `run`, `step`. The calls on a claimed step take `run`, `step` and `lease`, and: `submit_plan` `plan` (*Plan format*), `report_progress` `progress` (0 to 1) and `message`, both optional, `complete_step` `outputs`, `fail_step` `message`, `list_plugin_tools` `plugin`, `call_tool` `plugin`, `tool` and `args` (*`call_tool`*).
- An argument that is not in the tool's input schema is refused. `agent` in the log is the name in the client's `clientInfo` (from `initialize`, or from each request in protocol versions without it), `agent` when it gives none; `claim_step` has no argument for it.
- Results are structured content, always an object: a list comes as `procedures`, `runs` (with `total`, `next` and `procedures`) or `steps`, and a call that answers nothing gives `{"ok": true}`. The server's `instructions` describe the flow below.
- A call that is refused (bad arguments, a lease that ended, a plan that does not fit, a `call_tool` call that is not allowed) is a tool result with `isError: true` and the reason as its text, so the agent can read it and try again. A `call_tool` call that ran but failed is a tool result with `isError: true` too, with its result as structured content. An unknown tool is a protocol error.
- `report_progress` is live only, like an external plugin's progress: the `progress` event of local HTTP (*Live view*), with the message masked; nothing is logged.
- When the connection to the daemon breaks, that call fails and says so, and the next call connects again, starting the daemon if needed. The failed call is not sent again: the daemon may have done it.

The flow of an agent step (ADR-012, ADR-004):

- `claim_step` takes a step that waits with `needs_agent` and gives the agent its own lease: a random token that is never written down, sent with each later call. It also gives the time the lease ends, how often to send `heartbeat`, the task (the step's description with `${{ … }}` filled in) and the step's capabilities. `agent` in the log is the client's name.
- A lease that gets no `heartbeat` within `claim_lease` ends (`claim_expired`); then the interrupted-step rule applies (`docs/spec/run-log.md`). While a person decides about the plan or a plan extension, the lease does not run out; it starts again from the decision. Neither does it while a `call_tool` call runs; it starts again when the call ends.
- One plan at a time. It must fit the step's capabilities (*Plan format*); one that does not is refused with the reasons, nothing is written, and the agent may send another. `submit_plan` answers whether it was approved at once (a stored `once` plan covered it); otherwise it waits for `approve` / `reject`.
- After a rejected plan the claim goes on, with a new lease: the step shows as claimed again, and the agent may submit another plan. A person who wants none can cancel the run.
- `complete_step` needs an approved plan and no `call_tool` call running; `fail_step` works at any time.
- When the daemon restarts, every claim ends: the agent cannot show its lease to the new daemon.

Tools never return secret values. Tool annotations declare `readOnlyHint` accurately.

### `call_tool`

The agent's way to a Thymbra plugin during its step (ADR-018). For a built-in plugin `args` are those of a step of the plugin (`docs/spec/procedure-format.md`):

| `plugin` | `tool` | `args` |
| --- | --- | --- |
| `shell` | `run` | `run`, the command line (split into arguments, no shell), and `env`. `shell: true` is not available: its command could not be checked against the plan |
| `http` | `request` | `method`, `url`, `headers`, `body` |
| `notify` | `send` | `message`, `title`, `to` |
| `git` | `commit`, `push` | `with` of a git step without `action`: the tool is the action |

For an external plugin `args` are the tool's own arguments, as its server lists them; Thymbra does not read them (ADR-018).

`list_plugin_tools` gives a plugin's tools, each with `name`, `description`, `input_schema` (a JSON Schema of its arguments) and `read_only` (its `readOnlyHint`): a built-in plugin's from Thymbra (none of them counts as read-only), an external plugin's from its server. It works once the step is claimed, before the plan: the agent writes the plan with it. It needs a plugin in the step's capabilities and, for an external plugin, what a call needs before its server starts (step 6 below). Nothing is logged.

`${{ inputs.… }}`, `${{ steps.… }}` and `${{ run.… }}` are filled in as in a step. `${{ secrets.<name> }}` only for a secret in the agent step's `secrets`, and only where a built-in plugin takes one (ADR-015): shell `env`, git `token`, anywhere in http, nowhere in notify. An external plugin gets its secrets only through its manifest's `secret_env`, never in `args`. The agent never sees a value: secrets are read at each call and masked in its answer, the log and the call's output file.

A call is checked in this order; the first that fails refuses it:

1. The lease holds the step, its plan is approved, the step is `running` and no other call of the step runs. Otherwise the call is refused and nothing is logged.
2. The plugin is in the step's capabilities' `plugins`. Otherwise `tool_called` with `status: denied`.
3. The tool is the plugin's, the arguments have its shape and secrets are only where it takes them. Otherwise `tool_called` with `status: error`.
4. What the call needs from the plan: for shell its program, the first word of `run` with `${{ … }}` filled in, as `command`; for http the URL's host; for git the repository (`repo` as written, else the workspace folder) in `paths.write`; for notify and an external plugin only the call (its `plugin` and `tool`). That must fit the capabilities, as a plan must (*Plan format*); otherwise `status: denied`.
5. The approved plan must cover it, as a stored `once` plan covers a new one. Otherwise the call is logged with `status: denied` and the step waits with `what: plan_extension`, its `extension` a plan of what the call needs. A person decides with `approve` or `reject`, which `show` prints and explains as for a plan; either way the step is `running` again. An approved extension is added to the plan; with `plan_approval: once` the extended plan becomes the stored one. A rejected one leaves the plan as it was and is not remembered. The agent calls again: an approved call passes, a rejected one asks again. The lease does not run out while the step waits.
6. The plugin's own checks, with the plan as its limits: http reaches only the plan's hosts (redirects too); git's repository must lie inside the plan's `paths.write`. Otherwise `status: error`. For an external plugin: its manifest can be read (otherwise `error`); each of its manifest's `secrets` is in the agent step's `secrets` (otherwise `denied`); and when its server must start, the plugin is trusted as its folder is now (ADR-014; otherwise `denied`, and the message says to run `thymbra plugin trust <id>`).

An external plugin's server is kept open for the agent step (ADR-018): the step's first call or `list_plugin_tools` starts it, the next ones use it. It is started as for a step of the plugin (`docs/spec/procedure-format.md`, *External plugins*), but the manifest's `read_args` and `write_args` get the approved plan's `paths.read` and `paths.write`, not the capabilities' (`hosts_args` gets the capabilities' `hosts`: a plan has hosts only for http). When the plan's paths have changed since (an approved extension, a new claim's plan), the next call stops it and starts a new one. Its process tree is killed when no agent holds the step any more (the step ended, its claim expired, the run ended), when a call of it times out or is stopped, and when the daemon stops. A call that finds its server gone fails (`plugin_crashed`'s message), and the next call starts a new one. The trust check is made only when a server starts.

Then the call runs as a step of the plugin would, with the agent step's secrets and `defaults.plugin_timeout`, but not past the agent step's timeout. Its output file is `<step>.<attempt>.call-<n>.log` in the run's sidecar folder, `n` its number among the step's `tool_called` events, from 1 (refused calls that were logged count too). For an external plugin it has the server's command line when the call started the server, then the call (`> <tool> <arguments>`), the server's stderr meanwhile and the text of the result. A server that `list_plugin_tools` started writes its command line and stderr to `<step>.<attempt>.tools-<plugin>.log`. While it runs, the lease does not run out (the step's timeout still counts), and another call or `complete_step` is refused; `fail_step`, cancelling the run and the step's timeout stop it. When it ends it is logged as `tool_called` with `args` as the agent sent them (`${{ … }}` not filled in), `status` `ok` or `error`, `duration_ms`, `message` and `output_file`, and the agent gets `status`, `outputs` (the plugin's, masked), `message` and `output_file`.

As for a plan, approving an extension covers only what Thymbra does: a `shell` call runs with the user's permissions, and `read` / `write` are not enforced for it.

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

Each entry must lie inside the procedure's and step's `capabilities` (ADR-004): the step's own block, else the procedure's. `call_tool` checks each call against these entries (ADR-018). Checked when the plan is submitted:

- `summary` is required; unknown fields are refused.
- `plugin` is in the capabilities' `plugins`. A built-in plugin's `tool` is one of its tools: `shell`: `run`; `http`: `request`; `notify`: `send`; `git`: `commit`, `push`. An external plugin's tool is checked by its server when it is called (`list_plugin_tools` lists them).
- A `shell` call needs `command`, one program name without arguments; other calls have none. An `http` call needs `hosts`, each in the capabilities' `hosts` (in any case); other calls have none. A `git` call needs `paths.write`.
- `paths.read` lie inside the capabilities' `read`, `paths.write` inside `write`: the same folder or one below it, compared as written, with `~` as it is. A path with `..` is refused.

For `plan_approval: once` a new plan passes without asking when the stored plan covers it: each call by one with the same `plugin`, `tool` and `command`, each host by a host of the stored plan, each path by a stored path of the same kind it lies in. The log then has `approved` with `by: stored`. A person's approval of a `once` plan replaces the stored plan, which is kept per step in the user config folder (`docs/spec/workspace.md`).

`show` and `approve` print the plan and say what approving it does not cover (ADR-004, ADR-018): the agent's own tools (files, web, …) are outside Thymbra's control, and approving covers only the calls made through Thymbra; with a `shell` call also that shell calls run with the user's permissions and `read` / `write` are not enforced for them.

## Local HTTP

For the UI only; the CLI and MCP do not use it (ADR-017). The daemon serves it next to IPC, over HTTP/1.1.

- **Where.** `127.0.0.1` only, at a port the OS picks when the daemon starts: every workspace has its own daemon. The address is `http` in `.thymbra/daemon.json`, and `thymbra daemon status` prints it. If local HTTP cannot start, the daemon logs why and runs without it.
- **Token.** Every request needs `Authorization: Bearer <token>`, the token in `http-token` in the user config folder (`docs/spec/workspace.md`). The daemon creates the file when it starts and there is none, and reads it for each request: a new token applies at once. A missing or empty file lets nothing in.
- **Host and Origin** (ADR-004). A request whose `Host` is not `127.0.0.1:<port>` or `localhost:<port>` is refused (`403`): a web page cannot reach the daemon through a name of its own that points at 127.0.0.1. A request with an `Origin` other than the UI's is refused (`403`). The UI's origins are Tauri's: `tauri://localhost` (macOS, Linux), `http://tauri.localhost` and `https://tauri.localhost` (Windows). A request without `Origin` comes from a program, not a web page; it still needs the token.
- **CORS.** A preflight (`OPTIONS`) from the UI's origin is answered `204` without the token, which browsers do not send with it; it allows `GET`, `POST` and the headers `authorization`, `content-type`. Every answer to the UI's origin carries `Access-Control-Allow-Origin` with it.
- **Who decided.** Approvals, rejections, completions, resolutions and cancels that come with the UI's origin are logged `by: ui`, the others `by: http` (`docs/spec/run-log.md`).

### Resources

They mirror the CLI and answer what the daemon answers over IPC, as JSON (`docs/spec/interfaces.md`, *Daemon protocol*). A request body is JSON; an empty body counts as `{}`; unknown fields are refused. `{run}` is a run id or a unique start of it, as in the CLI.

| Method and path | Body | Answer |
| --- | --- | --- |
| `GET /status` | — | The daemon's status (`thymbra daemon status`) |
| `GET /procedures` | — | Procedures with state and next run (`thymbra list`) |
| `GET /procedures/{id}` | — | One procedure, valid or not, with its file as written and, when valid, its outline |
| `POST /procedures/{id}/approve` | — | `204`; approves the procedure's `capabilities` (`approve-procedure`) |
| `GET /runs?procedure=&status=&since=&before=&limit=` | — | Runs, newest first, a page at a time (`thymbra runs`) |
| `POST /runs` | `{"procedure": "…", "inputs": {"k": "v"}}` | `run_id`, `awaiting_procedure_approval` (`thymbra run`) |
| `GET /runs/{run}` | — | Steps, outputs and events (`thymbra show`) |
| `POST /runs/{run}/cancel` | — | `204` |
| `POST /runs/{run}/steps/{step}/approve` · `…/reject` | — | `204` |
| `POST /runs/{run}/steps/{step}/complete` | `{"choice": "…"}` or none | `204` |
| `POST /runs/{run}/steps/{step}/resolve` | `{"resolution": "retry" \| "mark_done" \| "cancel_run"}` | `204` |
| `GET /runs/{run}/steps/{step}/output?attempt=` | — | The step's output file as `text/plain` (masked); the latest attempt without `attempt`, also while it runs. `404` for a step without one (human, `notify`) |
| `GET /plugins` | — | The external plugins with their trust and users, and the built-in ones (`thymbra plugin list`) |
| `GET /notifications` | — | The user's notification settings and the workspace's webhook, without its URL (`thymbra notifications`) |
| `POST /notifications/test` | `{"channel": "os" \| "webhook"}` | `204` once it is sent; `409` while OS notifications are off or without a webhook (`thymbra notifications test`) |
| `GET /secrets` | — | The secrets that are set and the names this workspace uses that are not, with who uses each: names only, never a value (`thymbra secret list`) |
| `GET /events` | — | The live view, below |

### What the answers hold

The UI reads these fields as they are; it never parses text or replays events (`docs/spec/ui.md`, *Data*). New fields may appear; a client ignores the ones it does not know.

- **A procedure** (`GET /procedures`): `id`, `title`, `path`, `state` (`ok`, `invalid`, `needs_approval`), `schedule`, `tz`, `next_run` and `diagnostics`: `[{"severity": "error" | "warning", "line", "field", "message", "hint"}]`, in the order the validator found them. `GET /procedures/{id}` adds `source` and `outline`, `null` for an invalid file: `missed`, `overlap`, `plan_approval`, `inputs` (`[{"name", "type", "default"}]` in file order, `default: null` for one a manual run must give), `capabilities` (what approving the procedure approves) and `steps`, each with `id`, `title`, `executor` and its *block*.
- **The plugins** (`GET /plugins`): `{"plugins": […], "built_in": ["shell", "http", "notify", "git"]}`. Each plugin, in id order: `id`, `path` (`plugins/<id>`), `trust` (`trusted`, `not_trusted`, `changed`: trusted once, but another version or other files now; `broken`), `problem` (why a `broken` one cannot be used), `manifest` (`null` when it cannot be read: `version`, `command`, `secrets` as `[{"name", "env", "set"}]`, never a value, and `passes`: `read`, `write`, `hosts`, the launch arguments each capability is passed on as, empty when it is not), `used_by` (the valid procedures that name it, in path order: `id`, `title`, `path`, `steps`, its steps with `executor: plugin:<id>`; empty `steps`: only `capabilities.plugins` names it) and `waiting` (steps of open runs that wait for its trust: `run_id`, `procedure_id`, `step`, `title`, `since`).
- **The secrets** (`GET /secrets`): `{"secrets": […], "missing": […]}`. `secrets` are those that are set, in name order: `name`, `place` (`keychain` or `file`), `set_at` and `used_by`. `missing` are the names this workspace uses that have no value, in name order: `name` and `used_by`. A secret belongs to the user, so `secrets` also lists those no file here names (`used_by` empty). `used_by` says who in this workspace names it, in this order: the valid procedures in path order (`kind: "procedure"`, `id`, `title`, `path`, `steps`: its steps whose `secrets` read it; empty `steps`: only `capabilities.secrets` names it), the external plugins whose manifest can be read, in id order (`kind: "plugin"`, `id` and `title` the plugin's id, `path` `plugins/<id>`, `steps` empty), and the webhook when its `url_secret` or `secret` names it (`kind: "webhook"`, `id` and `title` empty, `path` `thymbra.toml`, `steps` empty). Never a value.
- **The notifications** (`GET /notifications`): `os_notifications`, `notify_on` (in the order `waiting`, `failed`, `succeeded`, `cancelled`) and `problem` (why `settings.toml` cannot be read, the defaults meanwhile; else `null`), from the user's `settings.toml`, read for each request; `webhook`: `null`, or the workspace's `[notify.webhook]` as the daemon read it when it started, without its URL: `url_secret` (the secret that holds the URL, `null` when it is in `thymbra.toml`), `secret` (the bearer token's) and `events`.
- **A step's block**: `description`, `approval`, `when`, `on_failure`, `choice`, `secrets`, `run`, `shell`, `tool`, `with`, `env`, as written: `${{ … }}` is not filled in, so a secret shows by its name, never its value.
- **The status** (`GET /status`): `pid`, `version`, `workspace`, `started`, `http`, `open_runs`, `retention_days` (the workspace's `runs.retention_days`; `0`: runs are kept) and `problems`: what went wrong that no request was waiting for, such as a log that cannot be written or read.
- **The runs** (`GET /runs`): `{"runs": […], "total", "next", "procedures"}`. `runs` are the newest that match, newest first, `limit` of them (50 if not given; `0`: all). `status` takes one status or several, comma-separated; `since`, an RFC 3339 time, keeps the runs created at or after it. `total` is how many match, on every page together. `next` is where the next page starts, given as `before` to read it; `null` on the last page. Clients pass it on as it is (today it is the run's creation time in Unix milliseconds and its id, `<ms>.<run_id>`); a page read with it goes on from where the one before ended, also when new runs came in between. `procedures` are the procedures that have runs, in id order, each with `id` and `title`, its newest run's title (`null` when that log cannot be read), so that a filter can name a procedure whose file is gone. A bad `status`, `since` or `before` is `400`.
- **A run** (in `GET /runs`): `run_id`, `procedure_id`, `title`, `trigger`, `scheduled_for`, `created`, `started_at`, `ended_at`, `status`, `path` and `waiting`: what waits for a person, in run order, `[{"step", "title", "reason", "what", "since"}]`. `step: null` is the run itself, waiting for its procedure's approval. A step that waits for an agent is not listed: no person can do that work.
- **One run** (`GET /runs/{run}`): the same fields and `steps`, `warnings`, `end_reason`, `state_error`, `skipped_occurrences`, `missed` and `events`. `missed` (`count`, `first`, `last`) holds the occurrences a `run_skipped` record notes, or those missed before a late run; else `null`. Each step has:
  - `state`: `pending`, `running`, `waiting`, `claimed`, `retry_scheduled`, `succeeded`, `failed` or `skipped`; `reason` (why it waits, failed or was skipped, as in the log), `what` (what a `needs_approval` wait is for), `since` (when the state last changed), `started_at` (when its latest attempt started), `retry_at`;
  - `attempt`, `outputs`, `message`, `output_file`;
  - for agent steps `agent`, `plan`, `plan_approved`, `extension` and `calls`, one per `tool_called` event: `at`, `plugin`, `tool`, `args`, `status`, `duration_ms`, `message`, `output_file`;
  - `review`: the `outputs` and `output_file` an `approval: after` gate waits on;
  - `definition`: its block in the run's procedure snapshot, which is what the run uses;
  - `filled`: `definition` with the values known so far in the `${{ … }}` of its `description`, `run`, `tool`, `with` and `env`, for a person to read. Secrets and values not known yet (an output of a step that has not run) stay as written. It shows the text; a step itself splits `run` into arguments before it fills them in (ADR-015);
  - `status`: the state in words, for the CLI (`waiting (needs_approval: plan)`).

An error is `{"error": "<why>"}` with `400` (a bad body, query, input or ambiguous run id), `401` (no or wrong token), `403` (`Host` or `Origin`), `404` (no such resource, run, procedure or step output), `405` (another method), `409` (it does not fit the run's state: a step that does not wait, a run that has ended), `500` (the daemon failed, e.g. a file it cannot write) or `503` (the daemon is stopping).

### Live view

`GET /events` is a Server-Sent Events stream (ADR-010). Each event's `data` is one line of JSON:

| `event` | `data` |
| --- | --- |
| `appended` | `run_id`, `procedure_id`, `seq`, `at`, `event`: an event just written to a run log, masked as in the log (the same as in `GET /runs/{run}`'s `events`) |
| `progress` | `run_id`, `procedure_id`, `step`, `ratio` (0–1 or `null`), `message` (masked): an external plugin's progress, never written to the log |
| `output` | `run_id`, `procedure_id`, `step`, `attempt`, `line`: one line of a step's output file, masked like it, as it is written; at most 4096 bytes, a longer line is cut and ends with `…` |
| `procedures` | `{}`: the procedure list may have changed (a file was added, changed or removed, or a procedure was approved); read `GET /procedures` again |
| `runs` | `{}`: runs were deleted (`runs.retention_days`, *Retention* in `docs/spec/run-log.md`) or the run index was rebuilt; read the lists of runs again |
| `lagged` | `stream` (`events` or `output`), `missed`: the client fell behind and missed that many; read the runs (and output files) again |

- A comment line every 15 seconds keeps the connection open. The stream ends when the daemon stops.
- There is no replay (`Last-Event-ID` is ignored): the stream sends nothing for events written before it connected. After connecting, and after reconnecting, the client reads `GET /runs` and the runs it shows; after an `appended` event it reads that run again with `GET /runs/{run}`, which also has the run's fields for `GET /runs`. The events say that a run changed; the answers say how.
- The daemon reads the procedure files again every 10 seconds and on `thymbra reload`; `procedures` follows a change it finds.
- A browser's `EventSource` cannot send the token; the UI reads the stream with `fetch`.

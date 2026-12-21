# Workspace layout and configuration — v1

Status: Draft for implementation. Decisions: ADR-014 (layout, defaults), ADR-006, ADR-007, ADR-009.

## Layout

```text
my-workspace/
├── thymbra.toml        # workspace configuration
├── procedures/         # procedure files (user-owned)
├── runs/               # run logs (core-owned)
├── plugins/            # local plugin folders
└── .thymbra/           # run index, lock, daemon socket and log — rebuildable, git-ignored
```

- One core per workspace, enforced by an OS file lock on `.thymbra/lock` (ADR-007).
- On macOS and Linux `.thymbra/` is created with mode `0700` and the running daemon listens on `.thymbra/daemon.sock` (`0600`). If that path is too long for the OS, the socket lives under `$XDG_RUNTIME_DIR/thymbra/` or `/tmp/thymbra-<uid>/` (mode `0700`), named by a hash of the workspace path. On Windows a named pipe is used instead (ADR-017).
- `.thymbra/index.sqlite` is the run index (with its `-wal` and `-shm` files); it is built again from `runs/` when it is missing (`docs/spec/run-log.md`, *Run index*).
- `.thymbra/daemon.json` names the running daemon and where it listens; `.thymbra/daemon.log` is the daemon's log, and `.thymbra/daemon.log.1` the older one once it was turned over (`docs/spec/interfaces.md`, *Daemon log*).
- `thymbra init` creates the layout and a `.gitignore` containing `.thymbra/`.

## `thymbra.toml`

All keys are optional; values shown are the defaults.

```toml
[workspace]
name = "my-workspace"

[runs]
retention_days = 365        # days a run is kept after it ends; 0 = keep forever (run-log.md, Retention)

[defaults]
plugin_timeout = "30m"      # plugin and shell steps
agent_timeout = "2h"        # counted from claim; waiting for a plan approval does not count
human_remind_after = "24h"  # human steps have no timeout unless set
retry_attempts = 3          # total attempts incl. the first; idempotent steps only
retry_backoff = "30s"       # doubled after each attempt

[agents]
claim_lease = "5m"          # claim expires without a heartbeat
heartbeat = "1m"

[git]
auto_commit = "off"         # "off" | "on_run_end" (ADR-009)
push = false                # after an auto-commit, push to the upstream

[notify.webhook]            # optional; absent = disabled
url = "https://example.com/hook"  # or url_secret = "<secret name>"
secret = "webhook_token"    # secret name, never the value (ADR-008)
events = ["waiting", "failed"]
```

The daemon reads `thymbra.toml` when it starts; a change applies once it is started again (`thymbra daemon stop`, then any command that starts it).

`[notify.webhook]` is a channel for messages to the user, next to OS notifications (ADR-014):

- It needs exactly one of `url` and `url_secret`. `url_secret` names a secret whose value is the whole URL, for services whose URL is the secret (Slack, Discord, Google Chat): `thymbra.toml` may go to git. `secret` names a secret sent as `Authorization: Bearer <value>`. These secrets belong to the workspace's channel; they are read for each message and need not be in a procedure's `capabilities`.
- `events`: the run changes the daemon posts, the same kinds as `notify_on` in the user settings (default `waiting`, `failed`). `plugin:notify` steps post their messages themselves (`docs/spec/procedure-format.md`, *Notify steps*).
- Each message is one `POST` with a JSON body. `text` holds the title and the message on two lines, which Slack, Mattermost and Google Chat show as they are; a run change has the same title and text as its OS notification, and `step` when it is about one:

  ```json
  {"text": "backup needs you\nStep `look` waits for you (run 01M9RDSB45GB).",
   "title": "backup needs you", "message": "Step `look` waits for you (run 01M9RDSB45GB).",
   "event": "waiting", "procedure": "backup", "run": "01M9RDSB45GBNZWE1DDA8X0KR7", "step": "look"}
  ```

- A test message (`thymbra notifications test --webhook`) has `event: test` and no `procedure`, `run` or `step`.
- The daemon posts run changes one after another and waits at most 30 seconds for each. A failure is written to its log, masked; it is not retried.

`[git]` keeps the workspace's history in git (ADR-009). With `auto_commit = "on_run_end"`, when a run ends the daemon:

- stages and commits everything in the workspace folder but `.thymbra/` (`.gitignore` applies), with the message `Thymbra: <procedure id> <status> (run <run id>)`. The workspace may be a folder inside a larger repository: only the workspace folder is committed, and what the user staged elsewhere stays staged. When nothing changed, there is no commit;
- with `push = true`, then runs `git push`: the current branch to its upstream, also when nothing changed (an earlier push may have failed). Credentials are git's own; git never asks (*Git steps* in `docs/spec/procedure-format.md`);
- commits one run at a time, with the `plugin_timeout` default for all its git commands;
- writes a failure (no git, not a repository, a failed commit or push) as a `warning` at the end of the run's log; the run's result stays as it was (`docs/spec/run-log.md`).

Only runs that end while the daemon runs are committed this way; other files under `runs/` (e.g. `run_skipped` ones) go into the next commit.

## User settings

Stored outside the workspace, in the OS config folder:
Linux `~/.config/thymbra/` (or `$XDG_CONFIG_HOME/thymbra/`), macOS `~/Library/Application Support/thymbra/`, Windows `%APPDATA%\thymbra\`. The environment variable `THYMBRA_CONFIG_DIR` replaces this folder (tests, portable setups).

```toml
# settings.toml
language = "en"             # "en" | "tr"; more via locales/<lang>.json
os_notifications = true
notify_on = ["waiting", "failed"]   # also "succeeded", "cancelled"
daemon_log_mb = 1                   # 1 to 100: how large .thymbra/daemon.log may grow
```

Which events give a notification: `docs/spec/interfaces.md`, *OS notifications*. `thymbra notifications on | off | events <list>` changes `os_notifications` and `notify_on` and keeps the rest of the file; so does the app's *Notifications* page (`docs/spec/ui.md`). `daemon_log_mb` is the daemon log's size limit, for every workspace (`docs/spec/interfaces.md`, *Daemon log*); `thymbra daemon log --keep <MB>` and the app's *Daemon page* change it the same way.

The same folder holds files that must not live in the workspace, so that whoever can edit the workspace (sync, git) cannot forge them:

- `http-token` (mode `0600`) — the local HTTP token (`docs/spec/interfaces.md`, *Local HTTP*): 64 hex digits (32 random bytes) and a line break. The daemon creates it when it starts and there is none; one token serves every workspace's daemon and the UI. Delete the file for a new token at the next daemon start.
- `approvals.toml` — procedure approvals: key = workspace path hash + procedure `id`, value = `capabilities` hash + time. Stored `plan_approval: once` plans live here too (ADR-004). Format:

  ```toml
  ["3f9a1c0d2b4e6a81/hello"]          # first 16 hex digits of SHA-256(canonical workspace path) / id
  capabilities = "sha256:…"           # of the block's lists, each sorted: order does not matter
  approved_at = "2026-12-14T09:00:00Z"

  ["3f9a1c0d2b4e6a81/hello".plans.summarize]   # a `plan_approval: once` step's last approved plan
  approved_at = "2026-12-16T09:00:00Z"
  plan = { summary = "…", calls = [{ plugin = "http", tool = "request", hosts = ["api.example.com"] }], paths = { read = ["~/notes"] } }
  ```

  A procedure with no capabilities has only `plans`. A changed `capabilities` block needs a new procedure approval, but keeps the plans: a new plan must fit the block as it is anyway. A file that cannot be read approves nothing and is never overwritten. `thymbra approvals revoke` removes `capabilities` and `approved_at`, or with `--plan` one plan; an entry left empty is removed (`docs/spec/interfaces.md`, *Approvals*).
- `plugin-trust.toml` — plugin trust, "don't ask again" (ADR-014). One record per trusted `id` + `version` + folder hash; trusting a changed plugin adds a record and keeps the older ones. Format:

  ```toml
  [[trusted]]
  id = "weather"
  version = "0.1.0"
  hash = "sha256:…"                   # of the whole plugin folder, below
  trusted_at = "2026-12-15T09:00:00Z"
  ```

  A plugin is trusted when a record has its `id`, `version` and current folder hash. The records are not tied to a workspace: the same folder is trusted in every workspace. `thymbra plugin untrust` removes the one record of the folder as it is now; `thymbra plugin rm` keeps the records. A file that cannot be read trusts nothing and is never overwritten.

  The folder hash is `sha256:` + the SHA-256 of one line per file under `plugins/<id>/`, at any depth, sorted by path (`/` between folders): `f`, the path and the hex SHA-256 of the file, separated by a NUL byte and ended by `\n`. A link is not followed: its line is `l`, its path and its target. Empty folders do not count. Any changed, added or removed file, the manifest too, changes the hash.
- `secrets.toml` (mode `0600`) — the names of the user's secrets, where each value is and when it was set (ADR-008). The OS keychain cannot list its entries, so the names are kept here; the values are in the keychain (service `thymbra`, account = the secret's name). Only when there is no keychain is the value here too. Format:

  ```toml
  [github_token]
  store = "keychain"                  # or "file"
  set_at = "2026-12-15T09:00:00Z"

  [webhook_token]
  store = "file"                      # no OS keychain on this machine
  set_at = "2026-12-15T09:05:00Z"
  value = "…"                         # only with store = "file"
  ```

  A file that cannot be read gives no secrets and is never overwritten.
- `plugin-hashes/<key>.json` — a cache of each plugin file's hash with its size and modification time, so that only changed files are read again; `<key>` is the workspace key as in `approvals.toml`. It is here, not in `.thymbra/`, so that whoever can change the workspace cannot also make the cache hide a change. A cached hash is used only if the file was last changed at least 2 seconds before it was hashed. Deleting the file is safe: the hashes are computed again.
- `ui.toml` — the desktop app's own settings: recent workspaces, theme, closing to the tray (`docs/spec/ui.md`, *App settings*). Only the app reads and writes it.

## Plugin folder

```text
plugins/<id>/
├── thymbra-plugin.toml     # manifest
└── …                       # the MCP server's files
```

```toml
id = "weather"
version = "0.1.0"
command = ["node", "index.js"]   # starts an MCP server on stdio
env = { UNITS = "metric" }
secrets = ["weather_api_key"]    # passed as env vars named in `secret_env`; each must be in the step's `secrets`
secret_env = { weather_api_key = "WEATHER_API_KEY" }

# Optional: map procedure capabilities onto server launch arguments
[capabilities]
read_args = ["{path}"]
```

- `id` must equal the folder name and must not be a built-in plugin (`shell`, `http`, `notify`, `git`); `version` and `command` are required. Unknown keys are errors.
- The server starts in the plugin folder. A relative program with a folder in it (`bin/server`, `./run.sh`) is taken from the plugin folder; a bare name (`node`) is looked up in `PATH`.
- Environment: the core's own, plus `env`, plus the step's `env`, plus each secret under the name `secret_env` gives it. Every manifest secret must be in the step's `secrets` (a validation error otherwise).
- `[capabilities]`: `read_args` is added once per path in the step's `read` (the step's own `capabilities`, else the procedure's), with `{path}` replaced; `write_args` the same for `write`; `hosts_args` once per host in `hosts`, with `{host}`. A leading `~` in a path is expanded. A capability without its list is not passed on, so the server is not held to it (ADR-005).
- A manifest that cannot be read makes every procedure using the plugin invalid.

A plugin runs only when trusted (ADR-014): plugins are not OS-sandboxed in v1. `thymbra plugin add` and `thymbra plugin trust` show a security warning and record trust (`docs/spec/interfaces.md`, *Plugins*). Trust is bound to `id` + `version` + the hash of the whole plugin folder (*User settings* above), so changing any file needs trust again. Until then, steps that use the plugin wait (`docs/spec/run-log.md`, *Plugin trust*).

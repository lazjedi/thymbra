---
title: Procedure format
description: "Every field of a procedure file: frontmatter, step blocks, the built-in plugins, values, conditions and validation."
---

This page lists every field of a procedure file. For a walk through the common parts, see [Writing procedures](/thymbra/guides/writing-procedures/).

## File

- Location: any `*.md` file under `procedures/` (subfolders allowed). One procedure per file.
- Encoding: UTF-8. Line endings: LF or CRLF.
- Structure: YAML frontmatter, an optional `#` title, then steps. Each step is a `##` heading followed by exactly one fenced ```` ```step ```` block. Everything outside frontmatter and step blocks is free Markdown.
- The engine never writes procedure files, except `thymbra new`, which creates a file once.

## Frontmatter

| Field | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `thymbra` | int | yes | — | Format version. v1 = `1`. |
| `id` | string | yes | — | `[a-z0-9][a-z0-9-]{0,63}`, unique in the workspace. Never derived from the file name. |
| `title` | string | no | first `#` heading, else `id` | Display name. |
| `schedule` | string | no | none (manual only) | 5-field cron, or `every <duration>` (e.g. `every 6h`; aligned to the Unix epoch in UTC). |
| `tz` | string | when `schedule` is set | — | IANA id, e.g. `Europe/Istanbul`. Required with `schedule`; there is no fallback to the system time zone. |
| `missed` | enum | no | `once` | `skip` \| `once` \| `all`. |
| `overlap` | enum | no | `skip` | `skip` \| `queue` \| `allow`. |
| `plan_approval` | enum | no | `per_run` | `per_run` \| `once`. |
| `inputs` | map | no | `{}` | Run inputs: `name: {type: string\|number\|bool, default: …}`. An input without `default` is required for manual runs; in a procedure with `schedule` every input must have a `default` (nobody supplies inputs to a scheduled run). |
| `capabilities` | map | no | `{}` | Ceiling for every step; see below. Deny by default. |
| `defaults` | map | no | workspace defaults | Per-procedure override of the workspace `[defaults]` keys: `plugin_timeout`, `agent_timeout`, `human_remind_after`, `retry_attempts`, `retry_backoff` ([`thymbra.toml`](/thymbra/reference/workspace/#thymbratoml)). |

### `capabilities`

```yaml
capabilities:
  read: [~/Photos]          # paths readable by plugins / agents
  write: [/mnt/backup]      # paths writable
  hosts: [api.github.com]   # network hosts
  plugins: [shell, http]    # plugin ids steps may use
  secrets: [github_token]   # secret names that may be handed to steps
```

A step may narrow these, never widen them. Changing this block (by hash) invalidates the stored procedure approval. A procedure with an empty `capabilities` block (human steps only) needs no approval.

## Step block

````markdown
## Human-readable step title

```step
id: backup
executor: plugin:shell
run: restic backup ~/Photos
```

Optional description in free Markdown.
````

| Field | Type | Applies to | Default | Notes |
| --- | --- | --- | --- | --- |
| `id` | string | all | — (required) | `[a-z0-9][a-z0-9_-]{0,63}`, unique in the procedure. |
| `executor` | string | all | `human` | `human` \| `agent` \| `plugin:<id>`. |
| `approval` | enum | all | `none` | `none` \| `before` \| `after`. |
| `when` | expr | all | always | Condition over earlier steps and inputs. |
| `on_failure` | enum | all | `stop` | `stop` \| `continue`. |
| `timeout` | duration | all | by executor, see workspace defaults | Not applied to `human` unless set. |
| `idempotent` | bool | plugin, agent | derived, see *Idempotent defaults* | Explicit value always wins. |
| `retry` | int | plugin, agent | workspace default (3) | Total attempts, the first one included; only when `idempotent: true`. |
| `capabilities` | map | plugin, agent | procedure's | Narrows the procedure ceiling. |
| `secrets` | list | plugins except `plugin:notify`, `agent` | `[]` | Secret names this step may use; must be in the ceiling. Their values are read when the step starts; an agent step's at each of its agent's `call_tool` calls, which use them as `${{ secrets.<name> }}`. The agent never sees them. A value that is used but not set fails the step with `reason: missing_value`; a keychain that cannot be read, with `reason: tool_error`. |
| `env` | map | `plugin:shell`, external plugins | `{}` | Environment variables for the step. Values may use `${{ … }}`, secrets included. |
| `choice` | list | human | none | Options shown to the user; chosen value becomes `outputs.choice`. |
| `remind_after` | duration | human | workspace default (24h) | |
| `run` | string | `plugin:shell` | — | Command line. See *Shell steps*. |
| `shell` | bool | `plugin:shell` | `false` | Run `run` through the system shell (`sh -c` / `cmd /C`). |
| `tool` | string | external plugins | — | MCP tool name. |
| `with` | map | plugins except `plugin:shell` | `{}` | Arguments: the MCP tool's for external plugins; see *HTTP steps*, *Notify steps* and *Git steps* for the built-ins. |

### Idempotent defaults

| Executor | Default |
| --- | --- |
| `plugin:shell` | `false` — capabilities cannot be enforced for shell, so they are not used to derive it |
| `plugin:http` | `true` for `GET` and `HEAD`, otherwise `false` |
| `plugin:notify`, `plugin:git` | `false` |
| External MCP plugin | `true` if the tool's `readOnlyHint` is `true`, otherwise `false` (a server's hints are not checked) |
| `agent` | `true` only if every tool in the approved plan is read-only: no built-in tool counts (`http.request` may also send a `POST`), an external tool when its server listed it with `readOnlyHint: true` during the run (`list_plugin_tools` or a call; kept in memory only, so unknown after a restart); a plan without calls reads only. `false` while no plan is approved |
| `human` | not applicable: human steps are never retried automatically |

Every step's description (the Markdown under the block) may use `${{ inputs.… }}`, `${{ steps.… }}` and `${{ run.… }}`, never secrets. For `executor: agent` it is the task text given to the agent; the desktop app shows every step's description with the values filled in. Write `$${{` for a literal `${{`.

### Shell steps

- With `shell: false` (default) the core splits `run` into arguments with POSIX shell-word rules (quotes and backslashes), on every OS, and starts the program directly. No pipes, redirections, globs or `$VAR`.
- A leading `~` or `~/` in an argument is expanded to the user's home folder by the core. The same holds for paths in `capabilities`.
- With `shell: true` the string goes unchanged to `sh -c` (macOS, Linux) or `cmd /C` (Windows). `${{ … }}` is not allowed in `run` then; pass values through `env` and use `$NAME` (`%NAME%` on Windows).
- Windows paths: backslashes escape the next character under these rules, so write `C:/tools/x.exe` or `'C:\tools\x.exe'` (single quotes keep them). A `run` that cannot be split (an unclosed quote) is a validation error.
- The program starts in the workspace folder, with no input on stdin, and with the core's environment plus `env`. It runs in its own process group (Unix) or Job Object (Windows). On timeout or cancel the core kills that whole tree.
- Output file `<step>.<attempt>.log` in the run's sidecar folder: the command line (`$ …`) on the first line, then stdout and stderr lines in arrival order, masked.
- Outputs: `exit_code` (always `0` on success) and `stdout`, the whole stdout without its last line break, if it is at most 16 KiB. Longer output is only in the output file.
- A non-zero exit code, or a program that cannot be started, fails the step with `reason: tool_error`; a timeout with `reason: timeout`.
- `plugin:shell` is not sandboxed: it runs with the user's permissions and `capabilities.read` / `write` cannot be enforced for it. The procedure approval screen says so when a procedure has a shell step.

### HTTP steps

`plugin:http` sends one request per attempt. `with`:

| Key | Default | Notes |
| --- | --- | --- |
| `url` | — (required) | `http://` or `https://`. Its host must be in the capabilities' `hosts` (the step's own, else the procedure's): a host name or IP address, in any case, without a port. A URL without `${{ … }}` is checked by the validator, any other when the step starts. |
| `method` | `GET` | `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE` or `OPTIONS`, in any case. |
| `headers` | none | A map of header names to values: text, a number or a bool. |
| `body` | none | Text is sent as it is. A map, a list, a number or a bool is sent as JSON, with `content-type: application/json` unless `headers` set one. |

- `${{ … }}` is filled in every string of `with`, secrets included: the core uses them itself and masks them.
- Redirects are followed, at most 10, only to hosts in `hosts` and never from `https` to `http`; any other redirect fails the step.
- TLS certificates are checked against the OS's certificate store. The OS's proxy settings and `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY` apply.
- Output file `<step>.<attempt>.log`: the request (`> ` lines: method and URL, headers, body), the response (`< ` lines: status, headers with `set-cookie` values left out), then the response body, all masked. At most 1 MiB of the body is read; the file says when there was more.
- Outputs: `status` (a number) and `headers` (names in lower case; a repeated header joined with `, `; `set-cookie` left out). When the body was read whole and is UTF-8 of at most 16 KiB, also `body`, and `json` when `content-type` is `application/json` or `…+json` and the body parses.
- A status other than 2xx fails the step with `reason: tool_error` and a message like `HTTP 404 Not Found: <the start of the body>`. So do a connection or TLS error and a refused redirect; a timeout gives `reason: timeout`.
- `idempotent` default: `true` for `GET` and `HEAD` (*Idempotent defaults*). A `method` with `${{ … }}` counts as neither.

### Notify steps

`plugin:notify` sends a message to the user. `with`:

| Key | Default | Notes |
| --- | --- | --- |
| `message` | — (required) | Text. |
| `title` | the procedure's title | |
| `to` | `os`, and `webhook` when `thymbra.toml` has `[notify.webhook]` | One or a list of: `os` (an OS notification, shown by the daemon) and `webhook` ([`thymbra.toml`](/thymbra/reference/workspace/#thymbratoml)). |

- `message` and `title` may use `${{ inputs.… }}`, `${{ steps.… }}` and `${{ run.… }}`, never secrets: a notification is shown on screen, sent away and written to the daemon's log. A notify step has no `secrets`.
- The OS notification is shown also when `notify_on` lists no run change; `os_notifications = false` turns it off ([OS notifications](/thymbra/reference/cli/#os-notifications)). Showing it never fails the step.
- The webhook gets the message with `event: message` and the step's id. An answer other than 2xx, or none within the step's timeout, fails the step with `reason: tool_error`, and so does `to: webhook` without `[notify.webhook]`. The webhook's own secrets are read when the step starts and masked from then on.
- No outputs and no output file. `idempotent` default: `false`.

### Git steps

`plugin:git` commits or pushes with the system's `git` program, so the user's git settings, hooks, SSH keys and credential helpers apply; git must be installed (2.31 or later). `with`:

| Key | Default | Notes |
| --- | --- | --- |
| `action` | — (required) | `commit` or `push`. |
| `repo` | the workspace folder | The folder git runs in: absolute, relative to the workspace, or with a leading `~`. It must be one of the capabilities' `write` folders or inside one, after links and `..` are resolved; a git step without `write` is a validation error. |
| `message` | — (required for `commit`) | The commit message. |
| `paths` | `.` | `commit`: one path or a list, relative to `repo`, without `..`. They are read literally: no patterns. |
| `remote` | the branch's remote, else `origin` | `push` only. |
| `branch` | the current branch | `push` only. A detached HEAD needs `branch`. |
| `token` | none | `push` only: for an `https://` remote, sent as HTTP basic auth. |
| `username` | `x-access-token` | `push` only, with `token`. |

- `commit` stages `paths` (`git add --all`, so deleted files count too) and commits only them: changes the user staged elsewhere stay staged. `.thymbra/` is never committed. When nothing changed, the step succeeds without a commit.
- `push` runs `git push <remote> <branch>`.
- Credentials: git's own (credential helper, SSH agent), or `token`, which reaches git through the environment, never the command line. git never asks: there is no terminal, and Git Credential Manager and SSH may not open a window. A push without credentials fails.
- `${{ … }}` is filled in every value. Secrets are allowed only in `token`: the other values end up in the repository, its history or the output file. A git step has no `env`.
- Output file `<step>.<attempt>.log`: each git command (`$ git …`) and its output, masked.
- Outputs: `commit`: `committed` (`true` or `false`) and, when it committed, `commit` (the commit's id). `push`: `remote` and `branch`.
- A git command that fails, or no git, fails the step with `reason: tool_error` and git's last line, e.g. `` `git push` exited with code 1: error: failed to push some refs ``; a timeout (for all of the step's git commands together) with `reason: timeout`. A git killed on timeout or cancel can leave `.git/index.lock` behind; git then refuses to commit until it is removed.
- `idempotent` default: `false`.

### External plugin steps

An external plugin is an MCP server in `plugins/<id>/` (manifest: [Plugin folder](/thymbra/reference/workspace/#plugin-folder)). Each attempt starts the server, calls `tool` once with `with` as arguments, and stops the server.

- An attempt starts only when the plugin is trusted, or a person allows that one attempt; until then the step waits with `what: plugin` ([Plugin trust](/thymbra/reference/run-logs/#plugin-trust)). Validation does not check trust: a procedure whose plugin is not trusted is valid.

- `${{ … }}` is filled in every string of `with`, at any depth; secrets are not allowed there and reach the server only through the manifest's `secret_env`.
- The server runs in its own process group (Unix) or Job Object (Windows). When the call is over, on timeout and on cancel the core kills that whole tree; MCP cancellation is not used.
- Handshake: `server/discover` first (MCP 2026-07-28); a server that does not know it gets `initialize`.
- Output file `<step>.<attempt>.log`: the command line (`$ …`), the call (`> <tool> <arguments>`), the server's stderr lines, then `--- result` and the text of the result, all masked.
- Outputs: the result's `structuredContent` (an object; another JSON value becomes `outputs.value`). Without it, the text of the result becomes `outputs.text` if it is at most 16 KiB.
- `isError`, a JSON-RPC error, a tool the server does not list, or a server that cannot be started fail the step with `reason: tool_error`; a server that exits before it answers with `reason: plugin_crashed`; a timeout with `reason: timeout`.
- `idempotent` default: the tool's `readOnlyHint` from `tools/list`, read while the step runs (*Idempotent defaults*). It is not stored: after a restart it is unknown, so an interrupted step without its own `idempotent` waits for a person.
- `notifications/progress` from the server become live progress: a ratio when the server gives a total, and its message; at most four a second, never written to the log.

### Interpolation

| Reference | Value |
| --- | --- |
| `${{ inputs.<name> }}` | A run input |
| `${{ steps.<id>.outputs.<key> }}` | An output of a step above this one |
| `${{ secrets.<name> }}` | A secret's value; the name must be in the step's `secrets` |
| `${{ run.id }}`, `${{ run.scheduled_for }}` | The run's id, and when it was due (UTC, RFC 3339) |

A reference is a path, not an expression. Where each may appear:

| Field | `inputs`, `steps`, `run` | `secrets` |
| --- | --- | --- |
| `run` (`shell: false`) | Yes. The command is split into arguments first; a value stays inside its argument whatever it contains | No: arguments show in the process list |
| `run` (`shell: true`) | No: pass values through `env` and use `$NAME` | No |
| `env` | Yes | Yes |
| `with` of `plugin:http` | Yes | Yes |
| `with` of `plugin:notify` | Yes | No |
| `with` of `plugin:git` | Yes | Only in `token` |
| `with` of an external plugin | Yes | No: the manifest's `secret_env` passes secrets |
| A step's description | Yes | No |

- A reference may only name steps above its own; an unknown name or a later step is a validation error.
- A value that does not exist at run time (a skipped step's output, a key the step did not produce) fails the step with `reason: missing_value`; the step does not run. The `false` rule of conditions does not apply here.
- Numbers and bools become text; lists and maps are written as JSON.
- `$${{` gives a literal `${{`.

````markdown
## Tag the release

```step
id: tag
executor: plugin:shell
run: git tag -a ${{ inputs.version }} -m "Release ${{ inputs.version }}"
```

## Publish

```step
id: publish
executor: plugin:shell
shell: true
secrets: [npm_token]
env:
  NPM_TOKEN: ${{ secrets.npm_token }}
run: npm publish --access public | tee publish.txt
```
````

### Durations

`<number><unit>` with unit `s`, `m`, `h`, `d`, e.g. `90s`, `30m`, `2h`, `1d`.

### Cron expressions

Five fields separated by spaces: minute (`0–59`), hour (`0–23`), day of month (`1–31`), month (`1–12` or `JAN–DEC`), day of week (`0–7` or `SUN–SAT`; `0` and `7` are Sunday). Names are case-insensitive. Each field is `*`, a value, a range `a-b`, a step `*/n`, `a-b/n` or `a/n` (from `a` to the end), or a comma list of these. Ranges must not run backwards. Shortcuts such as `@daily` are not supported.

Day of month and day of week follow classic cron: when both fields are restricted (neither starts with `*`), a day matches if **either** matches, so `0 0 1 * MON` fires on the 1st and on every Monday. Otherwise only the restricted field counts.

Quote the value in YAML: `schedule: "0 9 * * MON"` (a value starting with `*` is a YAML alias).

### Missed and overlapping occurrences

How the scheduler applies `missed` and `overlap`. It reads everything it needs from the run logs ([Run logs](/thymbra/reference/run-logs/)).

- **Handled.** An occurrence is handled once a run log accounts for it: the `scheduled_for` of a `schedule` or `late` run, or a `run_skipped` / `occurrence_skipped` record. The scheduler only looks at occurrences after the latest handled one. For a procedure without such logs it starts from the time the core loaded it. After a restart with still no logs, it starts from the restart time.
- **On time or missed.** When the scheduler wakes, every occurrence after the last handled one up to now is due. The newest is on time (`trigger: schedule`) if it is less than 60 seconds old. All other due occurrences are missed.
- `missed: skip`: no missed occurrence runs. Each wake writes one run file for them: `trigger: late`, `scheduled_for` = the newest missed occurrence, and `run_skipped` as its only event.
- `missed: once`: one run per wake. It is the on-time occurrence if there is one, otherwise a `late` run for the newest missed occurrence. The occurrences it does not run are one `occurrence_skipped` (`reason: missed`) in that run's log. If an overlap blocks that run, they go into the blocking run's log instead.
- `missed: all`: one `late` run for each missed occurrence, oldest first.
- **Blocking.** Any run of the procedure that has not ended blocks, whatever its trigger, so a manual run blocks too.
- **One wake is one batch.** If nothing blocks, the first run of the wake starts. The others are created as pending runs and start one after another as each ends. This is how `missed: all` runs every missed occurrence under `overlap: skip`. A pending run is a log file with only its header, so the order survives a restart.
- `overlap: skip`: an occurrence that is blocked becomes `occurrence_skipped` (`reason: overlap`) in the blocking run's log. A notification is raised once per blocking run.
- `overlap: queue`: like `skip`, except that one blocked run may wait as a pending run. It starts when the blocking run ends.
- `overlap: allow`: every run starts at once.

### Conditions (`when`)

Expression language: [CEL](https://cel.dev), its standard library only. Operators: `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `!`, `in`; functions from the CEL standard library such as `has()`, `size()`, `startsWith()`, `contains()`. No extensions. Available names:

- `inputs.<name>`
- `steps.<id>.status` — `succeeded` \| `failed` \| `skipped`
- `steps.<id>.outputs.<key>` — from MCP `structuredContent`, agent outputs, or human input (`choice`)

Only steps **above** the current one may be referenced. A reference to a value that does not exist at run time (a skipped step's output, a key the step did not produce) evaluates to `false` and logs a warning. Write `has(steps.x.outputs.k)` to test for a value explicitly. Any other evaluation error (e.g. a function applied to the wrong type) fails the step with `reason: condition_error`. The result must be a `bool`.

Comparing values of different types is `false`, not an error: `inputs.count == "3"` is `false` when `count` is a number.

YAML note: write the condition in quotes when it starts with `!` (YAML reads `!` as a tag) or contains `: ` (YAML reads it as a mapping), e.g. `when: '!inputs.dry_run'`. The validator reports these YAML errors with this hint.

## Validation errors

Reported with file, line and field. Each is an error unless marked as a warning.

- Missing or unknown `thymbra` version; missing or invalid `id`; duplicate procedure `id` in the workspace.
- Unknown field in frontmatter or a step block (no silent typos).
- A `##` heading with zero or more than one `step` block that is meant to be a step; a `step` block without a heading.
- Duplicate step `id`; `when` referencing an unknown or later step.
- `executor: plugin:<id>` not installed or not in `capabilities.plugins`.
- A field that does not apply to the step's executor (*Applies to* above), e.g. `tool` or `env` on `plugin:http`.
- A built-in plugin's `with`: an unknown key, a missing `url`, `message` or `action`, a value of the wrong type, an unknown `method`, `to` or `action`; a `plugin:http` step without `hosts`, or with a URL without `${{ … }}` whose host is not in them; a `plugin:git` step without `write`, with a key of the other action, or with a path that leaves `repo`.
- Step `capabilities` or `secrets` wider than the procedure ceiling.
- Invalid cron, duration, time zone, or condition syntax (CEL reports line and column).
- An input without `default` in a procedure with `schedule`.
- An external plugin's manifest `secrets` not all granted by the step's `secrets`.
- `schedule` set without `tz`.
- `${{ … }}` with an unknown name, a later step, or in a field where it is not allowed (*Interpolation*) (e.g. `secrets.*` in `run` or in a step's description, in `plugin:notify`'s `with` or in `plugin:git`'s `with` other than `token`, anything in `run` with `shell: true`).
- `${{ secrets.<name> }}` where `<name>` is not in the step's `secrets`.
- Warning: a cron expression that can never fire (e.g. `0 0 30 2 *`).

An invalid procedure is marked `invalid`, its schedule is paused, and a notification is raised; the last valid version is not run.

## Full example

````markdown
---
thymbra: 1
id: weekly-photo-backup
schedule: "0 9 * * MON"
tz: Europe/Istanbul
capabilities:
  read: [~/Photos]
  write: [/mnt/backup]
  plugins: [shell, notify]
---
# Weekly photo backup

## Check free space

```step
id: disk
executor: plugin:shell
run: df -h /mnt/backup
```

## Approve the backup

```step
id: approve
executor: human
choice: [Approve, Skip]
```

Approve if the disk is below 90%.

## Run the backup

```step
id: backup
when: steps.approve.outputs.choice == "Approve"
executor: plugin:shell
run: restic backup ~/Photos
timeout: 2h
```

## Notify

```step
id: done
executor: plugin:notify
with:
  message: Weekly backup finished
```
````

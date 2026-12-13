# Procedure file format — v1

Status: Draft for implementation. Decisions: ADR-011, ADR-013 (format), ADR-001 (scheduling), ADR-002/003/004 (steps, approval, agents), ADR-008 (secrets).

## File

- Location: any `*.md` file under `procedures/` (subfolders allowed). One procedure per file.
- Encoding: UTF-8. Line endings: LF or CRLF.
- Structure: YAML frontmatter, an optional `#` title, then steps. Each step is a `##` heading followed by exactly one fenced ```` ```step ```` block. Everything outside frontmatter and step blocks is free Markdown.
- The engine never writes procedure files, except `thymbra new`, which creates a file once (ADR-007).

## Frontmatter

| Field | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `thymbra` | int | yes | — | Format version. v1 = `1`. |
| `id` | string | yes | — | `[a-z0-9][a-z0-9-]{0,63}`, unique in the workspace. Never derived from the file name. |
| `title` | string | no | first `#` heading, else `id` | Display name. |
| `schedule` | string | no | none (manual only) | 5-field cron, or `every <duration>` (e.g. `every 6h`). |
| `tz` | string | no | system time zone at validation time | IANA id, e.g. `Europe/Istanbul`. Validation warns when missing and `schedule` is set. |
| `missed` | enum | no | `once` | `skip` \| `once` \| `all` (ADR-001). |
| `overlap` | enum | no | `skip` | `skip` \| `queue` \| `allow` (ADR-001). |
| `plan_approval` | enum | no | `per_run` | `per_run` \| `once` (ADR-004). |
| `inputs` | map | no | `{}` | Run inputs: `name: {type: string\|number\|bool, default: …}`. |
| `capabilities` | map | no | `{}` | Ceiling for every step; see below. Deny by default. |
| `defaults` | map | no | workspace defaults | Per-procedure override of `timeout`, `retry`. |

### `capabilities`

```yaml
capabilities:
  read: [~/Photos]          # paths readable by plugins / agents
  write: [/mnt/backup]      # paths writable
  hosts: [api.github.com]   # network hosts
  plugins: [shell, http]    # plugin ids steps may use
  secrets: [github_token]   # secret names that may be handed to steps
```

A step may narrow these, never widen them. Changing this block (by hash) invalidates the stored procedure approval (ADR-004).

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
| `approval` | enum | all | `none` | `none` \| `before` \| `after` (ADR-003). |
| `when` | expr | all | always | Condition over earlier steps and inputs (ADR-011). |
| `on_failure` | enum | all | `stop` | `stop` \| `continue`. |
| `timeout` | duration | all | by executor, see workspace defaults | Not applied to `human` unless set. |
| `idempotent` | bool | plugin, agent | derived | Read-only capabilities or MCP `readOnlyHint` → `true`; else `false` (ADR-002). |
| `retry` | int | plugin, agent | workspace default (3) | Max attempts; only when `idempotent: true`. |
| `capabilities` | map | plugin, agent | procedure's | Narrows the procedure ceiling. |
| `secrets` | list | plugin | `[]` | Secret names passed to the plugin; must be in the ceiling (ADR-008). |
| `choice` | list | human | none | Options shown to the user; chosen value becomes `outputs.choice`. |
| `remind_after` | duration | human | workspace default (24h) | |
| `run` | string | `plugin:shell` | — | Command line; run without a shell unless `shell: true`. |
| `tool` | string | MCP plugins | — | MCP tool name. |
| `with` | map | plugins | `{}` | Tool arguments (`plugin:http`: `method`, `url`, `headers`, `body`). |

For `executor: agent`, the step's description (the Markdown under the block) is the task text given to the agent.

### Durations

`<number><unit>` with unit `s`, `m`, `h`, `d`, e.g. `90s`, `30m`, `2h`, `1d`.

### Conditions (`when`)

Expression language: CEL subset (pending spike). Available names:

- `inputs.<name>`
- `steps.<id>.status` — `succeeded` \| `failed` \| `skipped`
- `steps.<id>.outputs.<key>` — from MCP `structuredContent`, agent outputs, or human input (`choice`)

Only steps **above** the current one may be referenced.

## Validation errors

Reported with file, line and field. Each is an error unless marked as a warning.

- Missing or unknown `thymbra` version; missing or invalid `id`; duplicate procedure `id` in the workspace.
- Unknown field in frontmatter or a step block (no silent typos).
- A `##` heading with zero or more than one `step` block that is meant to be a step; a `step` block without a heading.
- Duplicate step `id`; `when` referencing an unknown or later step.
- `executor: plugin:<id>` not installed or not in `capabilities.plugins`.
- Step `capabilities` or `secrets` wider than the procedure ceiling.
- Invalid cron, duration, time zone, or condition syntax.
- Warning: `schedule` set without `tz`.

An invalid procedure is marked `invalid`, its schedule is paused, and a notification is raised; the last valid version is not run (ADR-007).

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

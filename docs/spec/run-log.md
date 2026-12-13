# Run log format — v1

Status: Draft for implementation. Decisions: ADR-002 (states), ADR-006 (schema), ADR-007 (single writer), ADR-008 (masking), ADR-012 (agent claims).

## Location and naming

```text
runs/<procedure-id>/<YYYY>/<started-UTC>-<run_id>.md
runs/<procedure-id>/<YYYY>/<started-UTC>-<run_id>.d/   # sidecar folder
```

- `started-UTC`: `YYYY-MM-DDTHHMMSSZ`. File names sort by time.
- `run_id`: ULID (time-sortable, 26 chars).
- Sidecar folder: `procedure.md` (snapshot of the procedure that ran) and step output files `<step>.<attempt>.log`.

Only the core writes here. Files deleted after `runs.retention_days`, except runs not yet finished.

## Frontmatter (written once, never changed)

```yaml
---
schema: 1
run_id: 01JF8Z6Q3H7C2Y4B9K0M5N1P2R
procedure_id: weekly-photo-backup
procedure_hash: sha256:…
trigger: schedule        # schedule | late | manual | api | agent
scheduled_for: 2026-12-14T06:00:00Z
tz: Europe/Istanbul
inputs: {}
---
```

## Body: events

The body is a title line followed by append-only events. Each event is a readable heading line and a fenced `event` YAML block:

````markdown
# weekly-photo-backup · 2026-12-14 09:00 (Europe/Istanbul)

### 09:00:02 · disk · started
```event
seq: 3
at: 2026-12-14T06:00:02Z
type: step_started
step: disk
attempt: 1
```
````

- `seq` starts at 1 and increases by 1. A gap or duplicate marks the file `corrupt`.
- An event whose closing fence is missing (torn write) is ignored and later events are not accepted after it.
- The heading line is for humans only; the parser reads the block.
- Secret values are masked as `***` before writing (ADR-008).

## Event types

| `type` | Extra fields |
| --- | --- |
| `run_started` | — |
| `run_skipped` | `reason`: `overlap` \| `missed` |
| `step_started` | `step`, `attempt` |
| `step_waiting` | `step`, `reason`: `needs_input` \| `needs_approval` \| `needs_agent` \| `interrupted` |
| `step_claimed` | `step`, `agent` (client name), `lease_until` |
| `plan_submitted` | `step`, `plan` (actions, paths, hosts, tools) |
| `approved` / `rejected` | `step`, `what`: `plan` \| `before` \| `after`, `by`: `ui` \| `cli` \| `http` |
| `human_input` | `step`, `outputs` (e.g. `choice`), `by` |
| `step_succeeded` | `step`, `attempt`, `outputs`, `output_file`? |
| `step_failed` | `step`, `attempt`, `reason`: `tool_error` \| `timeout` \| `plugin_crashed` \| `interrupted` \| `rejected`, `message` |
| `step_retry_scheduled` | `step`, `next_attempt`, `at` |
| `step_skipped` | `step`, `reason`: `condition` \| `upstream_failed` |
| `run_succeeded` / `run_failed` / `run_cancelled` | `reason`? |

`progress` events are sent live over SSE only and are not written to the log.

## State derivation

Run and step states are computed by replaying events in `seq` order; they are never stored separately. On startup the core replays every unfinished run: a step left `started` without a result becomes `step_failed` with `reason: interrupted` if `idempotent: false`, or is retried if `idempotent: true` (ADR-002).

## Versioning

`schema` is an integer. The core reads N and N-1, writes N. Migration runs only via `thymbra migrate` after a backup. A newer schema is opened read-only with an explanatory error.

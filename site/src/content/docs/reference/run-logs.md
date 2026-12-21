---
title: Run logs
description: "The run log format: where runs are kept, the header, events and how states follow from them."
---

## Location and naming

```text
runs/<procedure-id>/<YYYY>/<started-UTC>-<run_id>.md
runs/<procedure-id>/<YYYY>/<started-UTC>-<run_id>.d/   # sidecar folder
```

- `started-UTC`: `YYYY-MM-DDTHHMMSSZ`. File names sort by time.
- `run_id`: ULID (time-sortable, 26 chars).
- Sidecar folder: `procedure.md` (snapshot of the procedure that ran), step output files `<step>.<attempt>.log`, the output files of an agent's calls, `<step>.<attempt>.call-<n>.log` (`n` from 1), and those of external plugin servers started to list their tools for an agent, `<step>.<attempt>.tools-<plugin>.log`.

The scheduler only looks at runs with `trigger: schedule` or `late`, and at `run_skipped` / `occurrence_skipped` records, when it decides what was missed or already handled. A skipped occurrence never gets a run file of its own. The rules are in [Missed and overlapping occurrences](/thymbra/reference/procedure-format/#missed-and-overlapping-occurrences). A run whose file has only its header is `pending`: it waits for an earlier run of the procedure to end.

Only the core writes here. Old runs are deleted after `runs.retention_days` ([Retention](#retention)).

## Frontmatter (written once, never changed)

```yaml
---
schema: 1
run_id: 01JF8Z6Q3H7C2Y4B9K0M5N1P2R
procedure_id: weekly-photo-backup
procedure_hash: sha256:…
trigger: schedule        # schedule | late | manual | api | agent
scheduled_for: 2026-12-14T06:00:00Z   # manual / api / agent runs: the time the run was requested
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
- Before the core appends to a log with a torn last block, it cuts that block off, so the file stays readable. The block never counted as an event.
- The heading line is for humans only; the parser reads the block.
- Secret values are masked as `***` before writing. A step's secrets are read when the step starts (for `plugin:notify` also the webhook's), an agent step's at each `call_tool` call; from then on the run masks them in every event and output file it writes.

## Event types

| `type` | Extra fields |
| --- | --- |
| `run_started` | — |
| `run_skipped` | `reason`: `missed`, `count`, `first`, `last` — the only event of a run file that records occurrences skipped under `missed: skip` on one wake |
| `occurrence_skipped` | `reason`: `overlap` with `scheduled_for`, appended to the run that blocked the occurrence; or `reason`: `missed` with `count`, `first`, `last`, appended to a `missed: once` late run for the occurrences it did not catch up |
| `step_started` | `step`, `attempt` |
| `step_waiting` | `step`?, `reason`: `needs_input` \| `needs_approval` \| `needs_agent` \| `interrupted`; with `needs_approval` also `what`: `procedure` \| `plan` \| `plan_extension` \| `before` \| `after` \| `plugin`. `step` is absent for `what: procedure` (the run waits before its first step). `what: plugin`: the step's external plugin is not trusted, or changed since it was; the step waits before `step_started`. With `what: after` also `outputs`? and `output_file`?: the result under review; it becomes the step's outputs only with `approved` (then `step_succeeded` repeats it). With `what: plan_extension` also `extension`: a plan ([Plan format](/thymbra/reference/cli/#plan-format)) with what an agent's call needs and its approved plan does not have |
| `step_claimed` | `step`, `agent` (client name), `lease_until` (as claimed; heartbeats move it and are not logged). Also after a rejected plan: the same agent's claim goes on with a new lease |
| `claim_expired` | `step`, `agent`. A `step_waiting` with the rule's outcome follows (*Agent steps*) |
| `plan_submitted` | `step`, `plan`: `summary`, `calls`, `paths`, as checked ([Plan format](/thymbra/reference/cli/#plan-format)) |
| `approved` / `rejected` | `step`?, `what`: `procedure` \| `plan` \| `plan_extension` \| `before` \| `after` \| `plugin`, `by`: `ui` \| `cli` \| `http` \| `stored` (`stored`: a `plan_approval: once` plan, a procedure approval or a plugin trust already on record) |
| `tool_called` | `step`, `plugin`, `tool`, `args` (as the agent sent them, `${{ … }}` not filled in; secrets masked), `status`: `ok` \| `error` \| `denied`, `duration_ms`, `message`? (why it failed or was not made), `output_file`? (`<step>.<attempt>.call-<n>.log`) |
| `human_input` | `step`, `outputs` (e.g. `choice`), `by` |
| `interruption_resolved` | `step`, `resolution`: `retry` \| `mark_done` \| `cancel_run`, `by` |
| `step_succeeded` | `step`, `attempt`, `outputs`, `output_file`? |
| `step_failed` | `step`, `attempt`, `reason`: `tool_error` \| `timeout` \| `plugin_crashed` \| `rejected` \| `missing_value` \| `condition_error` \| `agent_failed` (the agent called `fail_step`) \| `cancelled`, `message` |
| `step_retry_scheduled` | `step`, `next_attempt`, `retry_at` (when the next attempt is due; the event's own `at` is when it was recorded) |
| `step_skipped` | `step`, `reason`: `condition` \| `upstream_failed` \| `rejected` |
| `warning` | `step`?, `message` (e.g. a condition read a missing value). The only event that may follow the run's end: a failed `git.auto_commit` ([`thymbra.toml`](/thymbra/reference/workspace/#thymbratoml)) |
| `run_succeeded` / `run_failed` / `run_cancelled` | `reason`? |

Progress is sent live to the desktop app only and is not written to the log. Neither are the lines of step output as they are written: the app gets them one by one, and the output file has all of them.

## State derivation

Run and step states are computed by replaying events in `seq` order; they are never stored separately.

On startup the core replays every unfinished run. A step left `started` without a result:

- `idempotent: true` → `step_retry_scheduled`, then a new attempt (counts against `retry`). With no attempts left: `step_failed`, `reason: plugin_crashed`.
- `idempotent: false` → `step_waiting` with `reason: interrupted`. The run stays open until a human sends `interruption_resolved`: `retry` starts a new attempt, `mark_done` records `step_succeeded` with empty `outputs`, `cancel_run` ends the run with `run_cancelled`.
- A `human` step goes back to `step_waiting` with `reason: needs_input`.
- A claimed `agent` step's claim expires: its lease was in the old core's memory (*Agent steps*).

Rejections: a rejected `before` gate gives `step_skipped` with `reason: rejected`; a rejected `after` gate gives `step_failed` with `reason: rejected`. A rejected `what: plugin` also gives `step_failed` with `reason: rejected`, and is not retried.

### Agent steps


- The step waits with `needs_agent`; `step_claimed` when an agent claims it, then `plan_submitted`. The plan waits with `what: plan` for `approved` or `rejected`, unless a stored `plan_approval: once` plan covers it (`approved`, `by: stored`). `step_started` follows the approval; the attempt is the claim's.
- The agent ends the step: `step_succeeded` with its outputs (with `approval: after` they wait for review first), or `step_failed` with `reason: agent_failed`, which is not retried.
- A rejected plan gives `step_claimed` again, for the same agent and attempt: the claim goes on and the agent may submit another plan.
- Each `call_tool` call gives one `tool_called`: after it ran (`ok`, `error`), or when it was refused (`denied`: outside the capabilities or the plan; `error`: wrong arguments). A call the approved plan does not cover gives `tool_called` with `denied`, then `step_waiting` with `what: plan_extension`. `approved` adds the `extension` to the step's plan and `rejected` leaves the plan; after either the step is `running` again ([`call_tool`](/thymbra/reference/cli/#call_tool)).
- `agent_timeout` (or the step's `timeout`) is counted from the claim; the time the plan or a plan extension waited for a person does not count. Past it: `step_failed` with `reason: timeout`, retried as a new claim when the step is idempotent and attempts are left.
- A lease without a heartbeat, or a claim the core did not know after a restart, gives `claim_expired`, then the interrupted-step rule: an idempotent step waits with `needs_agent` again, any other with `interrupted` (`retry` lets an agent claim it again). The `idempotent` default of an agent step is `true` only when its approved plan's calls all only read: each goes to an external tool that its server listed with `readOnlyHint: true` during the run ([Idempotent defaults](/thymbra/reference/procedure-format/#idempotent-defaults)); without an approved plan it is `false`. A log that ends right after `claim_expired` counts as `interrupted`.

### Plugin trust

Before each attempt of an external plugin step the core checks the plugin's trust ([User settings](/thymbra/reference/workspace/#user-settings)). If it is not trusted, the step waits with `what: plugin`, and one of these ends the wait:

- `approved` from `thymbra approve <run> <step>`: this attempt runs. It does not trust the plugin, so a retry waits again.
- The plugin is trusted (`thymbra plugin trust <id>`): every step waiting for it gets `approved` with the `by` of that command. A plugin trusted while the core was not running is found on the next start: `by: stored`.
- `rejected` from `thymbra reject <run> <step>`: the step fails (above).

Run result: `run_succeeded` if every step is `succeeded` or `skipped`, otherwise `run_failed`, also when the failed step had `on_failure: continue`. With `on_failure: stop` the remaining steps are recorded as `step_skipped` with `reason: upstream_failed`.

After `run_succeeded`, `run_failed`, `run_cancelled` or `run_skipped` only a `warning` may follow; it adds to the run's warnings and does not change its result. Any other event after the end is an error: the run's state cannot be derived from the file.

## Run index

The run logs are the truth. `.thymbra/index.sqlite` (an SQLite file, with its `-wal` and `-shm` files) holds a row per log so that lists of runs come fast; it has nothing the logs do not have.

- The daemon keeps it up to date: when it starts it reads the logs that changed since, and then each log it writes. A command without a daemon reads a copy and writes nothing.
- An index of another Thymbra version, or one that cannot be read, is built again from the logs. So is a deleted one: deleting it loses nothing.
- `thymbra daemon reindex` builds it again by hand.
- Building it reads every log, so the first start of a daemon in a workspace with many runs takes a while.

## Retention

`runs.retention_days` in [`thymbra.toml`](/thymbra/reference/workspace/#thymbratoml) is how many days a run is kept after it ends: 365 by default, `0` to keep every run. The daemon deletes older runs when it starts and once a day:

- Runs that have not ended are never deleted.
- Each procedure keeps its last run, however old, and the log the scheduler counts missed times from (often the same one).
- A log that cannot be read is never deleted.
- A run's sidecar folder goes with it, and so do the year and procedure folders it leaves empty.

The app's Runs page says how long runs are kept.

## Versioning

`schema` is an integer. The core reads N and N-1, writes N. Migration runs only via `thymbra migrate` after a backup; that command comes with schema 2, as schema 1 is the only one so far. A newer schema is opened read-only with an explanatory error.

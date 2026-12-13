# Scheduling test plan — v1

Status: Draft for implementation. Decisions: ADR-001 (scheduling), ADR-002 (states), ADR-006 (state from logs), ADR-007 (lock).

All tests run against a **fake clock** and a temporary workspace; none sleeps in real time. The scheduler gets "now" and "the machine was asleep from A to B" only through the clock trait (ADR-016).

Time zones used: `America/New_York` and `Europe/Berlin` (both have DST), `Europe/Istanbul` (no DST since 2016) and `UTC`.

## Matrix

| ID | Scenario | Expected |
| --- | --- | --- |
| S1 | Cron `0 9 * * MON`, `tz: Europe/Istanbul`, clock passes Monday 09:00 | One run, `scheduled_for` = 06:00Z, `trigger: schedule` |
| S2 | `every 6h`, core starts at 07:13Z | Next occurrence 12:00Z (epoch-aligned), then 18:00Z |
| S3 | DST forward gap: cron `30 2 * * *`, `America/New_York`, spring-forward day | Runs once at 03:00 local (first valid instant after the gap) |
| S4 | DST backward: cron `30 1 * * *`, `America/New_York`, fall-back day | Runs once, at the first 01:30 |
| S5 | `every 1h` across both DST changes | Exactly 24 runs per UTC day, local times shift by an hour |
| S6 | Asleep 3 days over a daily cron, `missed: skip` | No catch-up; next run at the next occurrence |
| S7 | Same, `missed: once` | One run on wake, `trigger: late`, `scheduled_for` = latest missed occurrence |
| S8 | Same, `missed: all` | Three runs in order, all `trigger: late`, each with its own `scheduled_for` |
| S9 | Clock jumps back 2 h (NTP) right after a run | The same occurrence is not run again (dedupe by `procedure_id` + `scheduled_for`) |
| S10 | Clock jumps forward 2 h | Treated like sleep: `missed` rule applies |
| S11 | System time zone changes | No effect: schedules use the file's `tz` |
| S12 | `overlap: skip`, previous run still `waiting` on a human step | New occurrence logged as `run_skipped`, `reason: overlap`; a notification is raised |
| S13 | `overlap: queue` | At most one queued run; it starts when the previous one ends; further occurrences are skipped |
| S14 | `overlap: allow` | Runs proceed in parallel, separate log files |
| S15 | Core restarts between two occurrences | Next occurrence computed from run logs only; no double run, none lost |
| S16 | Core killed during a run | On restart the ADR-002 interrupted-step rule applies; the schedule continues |
| S17 | `.thymbra/` index deleted | Rebuilt from `runs/`; schedule unchanged |
| S18 | No run logs yet (new procedure) with `missed: all` | No catch-up for occurrences before the procedure was first loaded |
| S19 | Procedure becomes `invalid` | Schedule paused, notification raised; resumes when valid; missed occurrences while invalid follow `missed` |
| S20 | Procedure edited while a run is active | Active run keeps its snapshot; the next run uses the new file |
| S21 | Cron that never fires (`0 0 30 2 *`) | Validation warning; no runs |
| S22 | Month end and leap day (`0 0 29 2 *`) | Fires only in leap years |
| S23 | Second core on the same workspace | Fails to take the lock and exits with a clear error (ADR-007) |
| S24 | Retention deleted old logs | `missed` uses the newest remaining log; never runs occurrences older than it |

## Property tests

- For random cron expressions, time zones and time ranges: occurrences are strictly increasing in UTC and have no duplicates.
- For random sleep intervals: the number of runs matches the `missed` rule exactly.
- Replaying a run log always yields the same state (ADR-006).

---
title: Schedules
description: Cron and every, time zones, daylight saving time, and what happens to runs missed while the computer slept or overlapping runs.
---

A procedure with a `schedule` runs on its own while the daemon runs. Without one, it runs only when you start it: with `thymbra run`, the app's **Run now**, or an agent's `start_run`.

```yaml
schedule: "0 9 * * MON-FRI"
tz: Europe/Istanbul
```

## Two kinds of schedule

### Cron

Five fields: minute, hour, day of month, month, day of week.

| Schedule | Runs |
| --- | --- |
| `"0 9 * * *"` | Every day at 9:00 |
| `"30 8 * * MON-FRI"` | Weekdays at 8:30 |
| `"0 9,17 * * *"` | Every day at 9:00 and 17:00 |
| `"*/15 * * * *"` | Every 15 minutes |
| `"0 0 1 * *"` | The 1st of every month at midnight |

- Each field is `*`, a value, a range `a-b`, a step `*/n`, `a-b/n` or `a/n`, or a comma list of these.
- Months may be `JAN`–`DEC` and days `SUN`–`SAT`, in any case. Day `0` and `7` are both Sunday.
- **Quote the value.** A value that starts with `*` means something else in YAML.
- Shortcuts such as `@daily` are not supported.
- When both day fields are restricted, a day matches if **either** matches, as in classic cron: `0 0 1 * MON` runs on the 1st and on every Monday.

The full syntax is in the [procedure format](/thymbra/reference/procedure-format/#cron-expressions).

### `every`

```yaml
schedule: every 6h
```

`every <duration>` runs at fixed points in time, counted from the Unix epoch in UTC: `every 6h` runs at 00:00, 06:00, 12:00 and 18:00 UTC, whatever the time zone. Durations are `<number><unit>` with `s`, `m`, `h` or `d`: `90s`, `30m`, `6h`, `1d`.

A late run does not move the next one, and daylight saving time does not affect it. When you want a time on the clock, such as 9:00 every morning, use cron.

## Time zones

`tz` is required with `schedule`: an IANA name such as `Europe/Istanbul`, `America/New_York` or `UTC`. There is no fallback to your computer's time zone, so a procedure runs at the same time wherever the computer is.

Cron times are wall-clock times in `tz`. When daylight saving time changes the clock:

- **A time that does not exist** (the clock jumps from 02:00 to 03:00) runs at the first moment after the jump.
- **A time that happens twice** (the clock goes back from 03:00 to 02:00) runs once.

## The daemon must run

The daemon is what runs schedules. It starts when a command needs it, but not after a reboot unless you register it:

```sh
thymbra daemon install    # starts the workspace's daemon at every login
thymbra daemon start      # starts it now
```

`thymbra list` shows each procedure's next run, and notes when scheduled procedures exist but the daemon is not running. Scheduled runs cannot ask for inputs, so every input of a scheduled procedure needs a `default`.

## Missed runs

A run is missed when it was due while the computer slept, was off, or the daemon was not running. When the daemon wakes, `missed` decides what happens:

| `missed` | When the daemon wakes |
| --- | --- |
| `once` (default) | One run catches up, for the newest missed time. The others are noted in that run's log. |
| `skip` | Nothing runs. One run file notes how many were skipped, the first and the last. |
| `all` | Every missed time gets its own run, oldest first, one after another. |

A run that is due less than 60 seconds ago counts as on time, not as missed. Runs that catch up are marked `late` in their log.

## Overlapping runs

A run overlaps when the procedure's previous run has not ended yet, for example because it waits for you. Any open run counts, also one you started by hand. `overlap` decides:

| `overlap` | A new run that is due while one is open |
| --- | --- |
| `skip` (default) | Is skipped and noted in the open run's log. You get one notification per open run. |
| `queue` | Waits, and starts when the open run ends. Only one waits; more are skipped. |
| `allow` | Starts at once, next to the open one. |

## Examples

A reminder every weekday morning, which does not pile up if you ignore it:

```yaml
schedule: "0 9 * * MON-FRI"
tz: Europe/Istanbul
missed: skip
overlap: skip
```

A sync every hour that catches up once after a sleep:

```yaml
schedule: every 1h
tz: UTC
missed: once
```

A daily report for each day, even the days the computer was off:

```yaml
schedule: "0 18 * * *"
tz: Europe/Istanbul
missed: all
overlap: queue
```

`${{ run.scheduled_for }}` gives a step the time a run was due, also for a late run, so the report can name its day.

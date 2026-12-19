---
title: Your first procedure
description: Make a workspace, write a procedure, approve it and run it.
---

This page makes a workspace, writes a small procedure with a human step and a notification, and runs it from the CLI. It takes about five minutes.

## Make a workspace

A workspace is a folder that holds your procedures and their run logs. Each workspace has its own daemon.

```sh
thymbra init ~/routines
cd ~/routines
```

`init` makes this layout and changes nothing that exists:

```text
routines/
├── thymbra.toml    # the workspace's settings, all optional
├── procedures/     # your procedures: you write these
├── runs/           # run logs: only Thymbra writes these
├── plugins/        # external plugins
└── .gitignore      # with .thymbra/, Thymbra's own working folder
```

Commands find the workspace from the folder you are in, like git does. From anywhere else, give `--workspace ~/routines` or set `THYMBRA_WORKSPACE`.

## Write the procedure

```sh
thymbra new water-plants --title "Water the plants"
```

This writes `procedures/water-plants.md` from a template. The file is valid as it is: a procedure you start by hand, with one human step. Its comments show the fields you are likely to need.

Open it in your editor and make it this:

````markdown
---
thymbra: 1
id: water-plants
schedule: "0 9 * * MON,THU"
tz: Europe/Istanbul
capabilities:
  plugins: [notify]
---
# Water the plants

## Water them

Check the soil first. Skip the cactus.

```step
id: water
executor: human
choice: [Done, Skipped]
```

## Write it down

```step
id: note
executor: plugin:notify
with:
  message: "Plants: ${{ steps.water.outputs.choice }}"
```
````

What it says:

- **The frontmatter** names the procedure (`id`) and runs it at 9:00 on Mondays and Thursdays, Istanbul time. Use your own [time zone](https://en.wikipedia.org/wiki/List_of_tz_database_time_zones).
- **`capabilities`** lists what the procedure's plugin steps may use: here only the `notify` plugin.
- **Each step** is a `##` heading with one `step` block under it. The text around the block is free Markdown.
- **`water`** is a human step: it waits until you pick `Done` or `Skipped`.
- **`note`** sends an OS notification with your choice. `${{ steps.water.outputs.choice }}` is the value of an earlier step's output.

## Check it

```sh
thymbra validate
```

An error comes with its file, line and field. A procedure with errors does not run, and its schedule waits until you fix the file.

## Approve it

A procedure with `capabilities` must be approved before its first run, and again whenever its `capabilities` change. This is where you decide what it may use:

```sh
thymbra approve-procedure water-plants
```

The approval is kept in your [user config folder](/thymbra/reference/workspace/#user-settings), not in the workspace, so someone who can change your files cannot approve for you.

## Run it

```sh
thymbra run water-plants
```

This starts the daemon in the background if it is not running, and starts a run. The run stops at `water` and waits for you. You get an OS notification, and the run shows as waiting:

```sh
thymbra runs --status waiting
```

`runs` prints each run's id. Finish the step with your choice:

```sh
thymbra complete <run> water --choice Done
```

`<run>` is a run id or the start of one, in any case, like a short git commit id: `thymbra complete 01ma7h water --choice Done`.

`note` runs next and shows "Plants: Done". The run has succeeded:

```sh
thymbra show <run>
```

`show` prints the steps, their outputs and every event of the run.

## Read the run log

Every run is a Markdown file under `runs/<procedure id>/<year>/`. Its header is written once; events are added at the end as the run goes:

````markdown
# water-plants · 2026-12-19 19:10 (Europe/Istanbul)

### 19:10:31 · water · waiting: needs_input
```event
seq: 3
at: "2026-12-19T16:10:31.5440282Z"
type: step_waiting
step: water
reason: needs_input
```

### 19:10:33 · water · input from cli
```event
seq: 4
at: "2026-12-19T16:10:33.8369083Z"
type: human_input
step: water
outputs:
  choice: Done
by: cli
```
````

The format is in [Run logs](/thymbra/reference/run-logs/).

## Let the schedule run it

Scheduled runs happen while the daemon runs:

- `thymbra daemon start` starts it now;
- `thymbra daemon install` starts it at every login ([Install](/thymbra/getting-started/install/#start-the-daemon-at-login)).

`thymbra list` shows each procedure's state and its next run. The daemon reads `procedures/` again every 10 seconds, so a change you save takes effect within that time.

## Next

- [Writing procedures](/thymbra/guides/writing-procedures/): shell and HTTP steps, inputs, conditions and failures.
- [Schedules](/thymbra/guides/schedules/): cron, `every`, and what happens to a run missed while the computer slept.
- [The desktop app](/thymbra/guides/desktop-app/): the same, with live run views.

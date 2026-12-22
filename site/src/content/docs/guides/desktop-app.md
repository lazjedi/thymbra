---
title: The desktop app
description: What the desktop app shows and does, how to run it from source, and the tray.
---

The desktop app shows your procedures and their errors, and follows runs live: step by step, with their output as it is written. From it you approve, complete and cancel, start runs and create procedures.

It does not edit procedures: **Open in editor** hands the file to your Markdown editor. It talks to the same daemon as the CLI, so what you do in one shows in the other.

## Run it from source

There are no release builds yet. The app uses [Tauri](https://tauri.app) and needs the `thymbra` CLI, which it looks for in `THYMBRA_CLI`, next to its own program, then on `PATH`.

```sh
cargo install tauri-cli --locked
cargo install --path crates/thymbra --locked     # in the repository, if you have not yet
cd ui/src-tauri
cargo tauri dev --no-dev-server -- -- /path/to/workspace
```

- `--no-dev-server` matters: the daemon answers only the app's own origin, not a dev server's.
- The folder at the end is optional; without it the app opens the last workspace.
- On Linux, Tauri needs `libwebkit2gtk-4.1-dev`, `libxdo-dev`, `libayatana-appindicator3-dev` and `librsvg2-dev`.

## Workspaces

The app opens one workspace at a time; the chip in the top bar switches between recent ones and **Open folder…**. A folder that is not a workspace yet offers **Create workspace here**, which runs `thymbra init`.

When the workspace's daemon is not running, the app starts it, also when a daemon that crashed or was stopped by a restart left its `daemon.json` behind. If the connection is lost, a bar says so and tries again, with **Retry now** and **Start daemon**.

## The window

- **Needs you**, at the top of the sidebar: every step that waits for a person, longest wait first. A click opens the run at that step.
- **Procedures**: each with its schedule in words, and the number of errors of an invalid one. **+** makes a new procedure.
- **Recent runs**: the 20 newest runs and every one still open. **All runs** opens the whole history.

### A run

The run view shows the run's state, trigger, when it was due and how far it is, then its steps:

- running, waiting and failed steps are open, finished ones close on their own;
- each step shows its description with the values known so far, and its live output;
- a waiting step has its buttons in its row: a choice, **Approve** or **Reject**, **Retry**, **Mark done**, **Cancel run**; a step whose plugin is not trusted has **Review plugin**, which opens it on the Plugins page, and **Allow once**;
- before an `approval: before` gate you see what will run, with the values filled in and, faded, the text as written;
- an agent step shows its plan, each call it made, and its progress.

**Cancel run** is the only button that asks first.

### A procedure

The procedure view shows its file, schedule, next run and inputs, an outline of its steps, and its newest runs; with more than 20, **Show all N runs** opens them on the Runs page.

- **Errors** are listed with their line, in a red banner that says the schedule is paused.
- **Approve**: a procedure that needs approval shows its capabilities and what approving does not cover. A secret in them that is not set has **Set…**. An approved one says when it was approved, with **Revoke**.
- **Run now**: with inputs, a dialog asks for them first.

### All runs

**All runs** shows every run of the workspace, newest first, by day. Filter them by procedure, by status (tick as many as you like) and by time: today, the last 7 days (where it starts), the last 30 days or all time. 50 runs show at first; **Show more** adds the next ones. A run opened from here has **← Runs**, which brings you back to where you were. Under the list, the page says how long runs are kept ([Retention](/thymbra/reference/run-logs/#retention)).

## Plugins

**Plugins…** in the gear menu opens the workspace's [plugins](/thymbra/guides/plugins/). Each is a card: a plugin that is not trusted, changed, broken or waited for starts open. A card shows its manifest (command, folder, secrets set or not, how `read`, `write` and `hosts` are passed on), the steps waiting for it and the procedures that use it; a click opens them.

- **Install plugin…** asks for a folder, shows what its manifest says and the security warning, and installs it. **Trust it now** is off at first.
- **Trust**, **Stop trusting** and **Remove** ask first. Removing lists the procedures that become invalid.
- The built-in plugins are listed at the end; they are always trusted.

The app does these through the `thymbra plugin` commands, so a terminal gives the same result.

## Secrets

**Secrets…** in the gear menu lists your [secrets](/thymbra/guides/secrets/#in-the-app): first the names this workspace uses that are not set, then those that are, with who uses each. You can add, replace and remove them; values are never shown. A step that failed because a secret is not set has **Set `<name>`…**; run the procedure again after it.

## Approvals

**Approvals…** in the gear menu lists what you [approved](/thymbra/guides/approvals/#taking-an-approval-back) for this workspace: the procedures, then the plans `plan_approval: once` keeps, each shown as on its run. One no longer in use is marked: outdated, its file has errors, gone, or not in use.

- **Revoke** takes back a procedure approval. It asks first, and lists the runs it cancels: those running or waiting now. Its next runs wait until you approve it again.
- **Forget** removes a stored plan; the step's next plan asks you again. On an entry no longer in use it does not ask.

The app does these through `thymbra approvals`, so a terminal gives the same result.

## New procedure

**New procedure** asks for a name and suggests an id from it: "Weekly backup" gives `weekly-backup`. It runs `thymbra new` and opens the file in your default app for `.md` files. The file is valid as it is and never runs on its own until you give it a schedule. See [Writing procedures](/thymbra/guides/writing-procedures/).

## The tray

With **Keep running in the tray** on, closing the window keeps the app in the tray. It is on by default on macOS and Windows, and off on Linux, where GNOME shows no tray without an extension. The setting is in the gear menu of the top bar.

The tray icon shows a dot:

| Dot | When |
| --- | --- |
| Red | A run failed since you last looked at the window |
| Yellow | Something waits for you |
| Green | A run is running |

Its menu lists up to five waiting steps; a click opens one. **Quit** closes the app; the daemon keeps running and keeps your schedules.

## Notifications

The daemon sends OS notifications, not the app, so they come also when the app is closed: by default when a step waits for you and when a run fails.

**Notifications…** in the gear menu changes them for every workspace on this computer:

- **OS notifications** turns them all on or off. Under it, one switch per run change: a step waits, a run failed, succeeded or was cancelled. Some always show while they are on: skipped runs, invalid procedure files and notify steps' messages.
- **Send test notification** asks the daemon to show one.
- **Webhook**: this workspace's webhook, if `thymbra.toml` has one, with what it sends; never its URL. **Send test** posts a test message, and **Open thymbra.toml** opens the file to change it. A change applies once the daemon starts again.

The switches run `thymbra notifications`, so a terminal gives the same result ([OS notifications](/thymbra/reference/cli/#os-notifications)). On Windows and macOS, notifications show as Thymbra once the app is installed.

## Daemon

**Daemon…** in the gear menu, or a click on **Daemon running** in the top bar, shows this workspace's daemon: whether it runs, its process and version, since when, and how many runs have not ended.

- **Restart daemon** stops it and the app starts it again, for example after an update, when a bar says the daemon's version differs from the app's. It asks first: a step running at that moment is interrupted ([Approvals](/thymbra/guides/approvals/#interrupted-steps)).
- **Start the daemon at login** registers the daemon to start when you log in, so scheduled procedures run without the app. Turning it off asks first if procedures run on a schedule. Neither starts nor stops the daemon now. It is `thymbra daemon install` and `uninstall` ([Starting at login](/thymbra/reference/cli/#starting-at-login)).
- **Log** shows the daemon's [log](/thymbra/reference/cli/#the-daemon-log) as it grows: the last 200 lines, in your local time; **Show older lines** adds more. **Keep up to** sets how large it may grow (1, 5 or 20 MB, for every workspace), **Open log file** opens it in your default app, and **Clear log** empties it, after asking.

## About and feedback

**About…** in the gear menu shows the versions of the app and the daemon and your operating system, with links to this documentation, the source code and the license. **Copy details** copies the versions, to paste into a bug report.

**Feedback** opens the [issues page on GitHub](https://github.com/lazjedi/thymbra/issues) in your browser: report a problem or suggest something there.

## App settings

The app follows the OS's light or dark theme; the toggle in the top bar cycles system, light and dark. The gear menu has **Keep running in the tray**, **Plugins…**, **Secrets…**, **Notifications…**, **Approvals…** and **Daemon…**, then **About…** and **Feedback**.

The app keeps its own settings in `ui.toml` in the [user config folder](/thymbra/reference/workspace/#user-settings):

```toml
recent = ["/home/me/routines"]     # newest first, at most 10
theme = "system"                   # "system" | "light" | "dark"
close_to_tray = true               # default: true on macOS and Windows, false on Linux
tray_hint_shown = true
```

An invalid file is replaced by the defaults, and a bar says so.

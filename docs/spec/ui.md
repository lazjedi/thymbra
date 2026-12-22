# Desktop UI — v1

Status: Draft for implementation. Decisions: ADR-010 (scope, live monitor), ADR-014 (language), ADR-016 (layout, CI), ADR-017 (daemon), ADR-004 (local HTTP). The look is the prototype in `spikes/ui-m3/`.

## Scope

- The UI shows procedures, their validation errors, runs and their live progress. It approves, rejects, completes and cancels (ADR-010).
- It never writes a procedure file and never edits one; "Open in editor" hands the file to the user's editor (ADR-007).
- It writes files only through the bundled CLI: `thymbra init` (*Workspace*), `thymbra new` (*New procedure*), `thymbra plugin add | trust | untrust | rm` (*Plugins*), `thymbra secret set | rm` (*Secrets*), `thymbra notifications on | off | events` (*Notifications*), `thymbra daemon install | uninstall | stop` and `thymbra daemon log --keep | --clear` (*Daemon page*) and `thymbra approvals revoke` (*Approvals*).
- Everything else goes through the daemon's local HTTP (`docs/spec/interfaces.md`, *Local HTTP*).

## Code layout

- `ui/` holds the Tauri v2 app, outside the Cargo workspace (the root `Cargo.toml` excludes it, ADR-016):
  - `ui/src/`: the web files: HTML, CSS and JavaScript modules;
  - `ui/src-tauri/`: the Rust side.
- The Rust side does not depend on `thymbra-core`. It reads two small files, starts programs and opens files.
- The app's identifier is `io.github.lazjedi.thymbra`; its version is that of the Thymbra release it comes with.
- `thymbra` and `thymbra-daemon` are bundled with the app as sidecars (Tauri `externalBin`) in release builds. The app finds the CLI at run time, so a sidecar needs no code:
  1. `THYMBRA_CLI`, if set; a path that is not a file is an error;
  2. next to the app's own program, where a sidecar goes;
  3. on `PATH`, on macOS and Linux the login shell's (*Daemon*).
- JavaScript, with no framework and no build step:
  - ES modules, imported with their `.js` extension;
  - `// @ts-check` in every file, with types from JSDoc comments;
  - the daemon's JSON types in `.d.ts` files in `ui/types/`, which are not shipped;
  - `ui/tsconfig.json` sets `strict`, `checkJs` and `noEmit`. TypeScript only checks the code; the browser runs the files as they are.
  - Moving to `.ts` files later stays mechanical: the checker and its rules are the same.
- Text:
  - every UI string is in `ui/src/locales/en.json` (ADR-014);
  - the UI uses `language` from `settings.toml` (`docs/spec/workspace.md`) and falls back to `en` when that locale is missing;
  - v1 ships English only;
  - messages from the core (validation errors, `reason`s, output) are English and are shown as they are.

## Look

- **Design system.** Material 3 Expressive, with its own token layer of CSS variables under the M3 names: `--md-sys-color-*`, the corner sizes `--md-sys-shape-corner-*`, and the springs `--spring-<speed>-<spatial|effects>` turned into CSS `linear()` easings.
- **Custom colors.** `--tb-color-success` (green) and `--tb-color-attention` (yellow), each with a container and an on-container color. ADR-010 asks for green, yellow and red; M3 has `error` for red only.
- **Fonts and icons.** Roboto Flex, Roboto Mono and Material Symbols Rounded, bundled with the app as a subset of the icons it uses. The app loads nothing from the network.
- **Theme.** The theme follows the OS. A toggle in the top bar cycles system → light → dark; the app keeps the choice (*App settings*).
- **Reduced motion.** With "reduce motion" on, only colors and icons change (ADR-010).
- **Words.** Every string is in `locales/en.json`, in sentence case. A button or menu item that opens a dialog asking for something (a name, a value, a folder) ends with "…"; one whose dialog only asks to confirm does not ("Revoke", "Remove", "Cancel run"). The settings menu's items, which open pages, keep "…"; "Feedback", which opens the browser, has an "opens elsewhere" icon instead.
- **Contrast.** Text has a contrast of at least 4.5:1 in both themes, also in faded rows. Disabled controls may have less.
- **Scrollbars.** Thin, in the theme's color, without a track or arrows, and shown only while the pointer is over the part that scrolls. They stop before round corners.
- **No replayed animations.** A view drawn from the current state, for example a run opened later, starts without transitions (ADR-010).

| State | Look |
| --- | --- |
| `pending` | Outlined circle, faded row |
| `running` | Rotating "cookie" shape in `primary`. A wavy bar fills when the step reports progress; without progress, a piece of the wave slides through the bar like a snake: the wave stays put on the track and the piece moves along it, with a gap in the track on both sides. Also shows elapsed time and the last output line. |
| `waiting` | Yellow badge with a pulse, the row on `attention-container`, the buttons inside the row |
| `succeeded` | Check on `success-container`, one short "pop", then still |
| `failed` | Cross on `error-container`, a red row, open, with the message and `reason`; no motion |
| `skipped` | Faded, not struck through, with the reason: "condition not met" or "you rejected it" |
| `cancelled`, not run | Faded, with the reason |

## Window

- **Top bar.** The workspace chip shows the name and path. Its menu lists recent workspaces and "Open folder…". The bar also has the daemon state, the theme toggle and the settings menu (*App settings*).
- **Narrow windows.** The smallest window is 400 × 500. Nothing makes a page scroll sideways; only output boxes scroll inside themselves. Texts that explain a row wrap instead of ending in "…", and a step's condition goes under its executor.
- **Sidebar.** Three parts; below 760 px wide the sidebar is a drawer with a scrim. While it can scroll up or down, a blurred fog covers that edge of the list.
  - **Needs you:** every step that waits for a person, in every open run, as a yellow card: the runs' `waiting` from `GET /runs`, the longest wait first. A card names the step, its procedure, when the run started and what it waits for. A click opens the run at that step; a procedure approval opens the procedure.
  - **Procedures:** title and schedule in words (*Schedule in words*), with the next run in the item's tooltip; an invalid one shows its error count and "schedule paused". A "+" next to the heading is "New procedure…".
  - **Recent runs:** the 20 newest runs and every unfinished one, newest first. "All runs" next to the heading opens *Runs*.
- **Run view.**
  - The wave of a filling bar flows back, from the bar's head to its start.
  - The header shows the procedure title, run id, state chip, trigger, `scheduled_for`, elapsed time or duration, and the overall progress. A run opened from *Runs* has "← Runs" above it.
  - Overall progress is the finished steps out of the steps on the path the run took; skipped steps leave the count (ADR-010).
  - Actions: "Open in editor" and, while the run is open, "Cancel run". "Cancel run" asks first, with "Keep running" focused; it is the only action that asks (also the one after an interruption).
  - A run that waits for its procedure's approval says so under the header, with "Review procedure".
- **Steps.** A vertical list joined by a line that fills as steps finish.
  - Running, waiting and failed steps are open.
  - A step's description shows with the values known so far filled in (`filled`, ADR-015).
  - A finished step closes on its own, unless the user opened or closed it.
  - A step that an ended run never finished, such as one that waited when the run was cancelled, shows as *Not run*.
  - A step's row ends with how long it has run or waited, or how long it took (`started_at` to `since`).
  - Live output stays open by default and keeps the last 200 lines on screen; the whole output is in the output file (ADR-010).
  - A step that failed with `missing_value` has "Set `<name>`…" for each of its `secrets` that is not set (*Secrets*). The run is not started again: once it is set, the user runs it again.
- **Agent steps.** These show:
  - the plan;
  - one sub-row per `tool_called`;
  - the progress from `report_progress`, labelled with the agent's name.

  The agent's own tools do not appear (ADR-018).
- **Procedure view.** It shows:
  - the file path, schedule (words, the expression and `tz`), next run, "Run now" and "Open in editor";
  - for an approved procedure, "Approved <time>" with "Revoke", which asks as on *Approvals*;
  - the validation errors, each with its line and message, in a red banner that says the schedule is paused; warnings of a valid file in a yellow one;
  - its inputs: name, type, and the default or "Required";
  - an outline of the steps with their executor and flags (`approval`, `when`, `secrets`, `on_failure: continue`, `choice`); a file without steps says how to write one;
  - the procedure's 20 newest runs; with more, "Show all N runs" opens *Runs* filtered to the procedure, for all time.
- **Run now.** An invalid procedure has no "Run now".
  - Without inputs, the run starts at once.
  - With inputs, a dialog asks for them: a text field for `string` and `number`, a switch for `bool`, each filled with its default. "Run" stays off while a required input is empty or a number field holds no number (the core's syntax: `3`, `-2.5`, `1e3`). An empty number field with a default leaves the default to the core. A string with a default may be empty.
  - The values go to `POST /runs` as text. The core's refusal shows in the dialog.
  - The new run opens. A run of a procedure that needs approval starts waiting for it.
- **Procedure approval.** A procedure that needs approval (`needs_approval`) shows a yellow card with its `capabilities` (the kinds that list something) and an "Approve" button. It says that runs wait until it is approved, and that changed `capabilities` ask again. A secret in them that is not set has a "not set" badge and "Set…" (*Secrets*). With a shell step, the card also says that shell steps run with the user's permissions and that `read` / `write` are not enforced for them; with an agent step, that the agent's own tools are outside Thymbra's control (ADR-004, ADR-018).
- **Empty procedure list.** The sidebar says "No procedures yet", and the detail shows a card:

  > **No procedures yet**
  > A procedure is a Markdown file in `procedures/`. Write it in any Markdown editor, such as Obsidian or VS Code.

  With three buttons: "New procedure…", "Open procedures folder" and "How to write a procedure". The last opens the guide, *Writing procedures*, on the documentation site in the browser (<https://lazjedi.github.io/thymbra/guides/writing-procedures/>).

### Schedule in words

The UI's own small describer turns the common shapes into words; any other shape shows as written. The words never claim more than the expression says.

| Schedule | Words |
| --- | --- |
| `every 6h`, `every 30m`, `every 1d` | "Every 6 hours", "Every 30 minutes", "Every day" |
| `*/15 * * * *` (a step that divides the hour), `0 * * * *`, `30 * * * *` | "Every 15 minutes", "Every hour", "Every hour at :30" |
| `0 */6 * * *` (a step that divides the day), `5 */2 * * *` | "Every 6 hours", "Every 2 hours at :05" |
| Up to four times of day (lists of minutes and hours) | "Every day at 9:00 AM and 5:00 PM" |
| … with `MON-FRI`, `SAT,SUN`, or other days and ranges of days | "Weekdays at …", "Weekends at …", "Every Monday and Thursday at …" |
| … with days of the month | "Monthly on the 1st and 15th at …" |

Other shapes show the expression: a month field, both day fields (cron's "either" rule), hour ranges, steps that do not divide evenly (`*/7`), more than four times. The times are the procedure's wall-clock times, written with the OS's 12- or 24-hour clock; the view shows `tz` next to the expression.

### What a waiting step offers

| The step waits with | Buttons | Call |
| --- | --- | --- |
| `needs_input` (human step) | One per `choice` (the first filled), else "Mark done" | `POST …/steps/{step}/complete` |
| `needs_approval`, `what: plan` | "Approve plan", "Reject". The plan's summary, calls and paths, and what approving does not cover (`docs/spec/interfaces.md`, *Plan format*). | `…/approve`, `…/reject` |
| `needs_approval`, `what: plan_extension` | "Approve", "Reject", with the `extension` | `…/approve`, `…/reject` |
| `needs_approval`, `what: before` | "Approve", "Reject", with what will run: the values filled in (`filled`), and under a value that came from `${{ … }}`, faded, the text as written. A secret shows its name, never its value. | `…/approve`, `…/reject` |
| `needs_approval`, `what: after` | "Approve", "Reject", with the outputs under review | `…/approve`, `…/reject` |
| `needs_approval`, `what: plugin` | "Review plugin" opens the plugin's card on *Plugins*, open; "Allow once", "Reject" | `…/approve`, `…/reject` |
| `needs_approval`, `what: procedure` | "Review procedure" opens the procedure approval | `POST /procedures/{id}/approve` |
| `interrupted` | "Retry", "Mark done", "Cancel run" | `POST …/steps/{step}/resolve` |
| `needs_agent` | None; a hint that an agent connected through `thymbra mcp` can claim it | — |

Every wait except `needs_agent` is in *Needs you*. The buttons turn off while the call runs and stay off when it went through, until the run, read again, no longer waits there. A refusal shows in a snackbar and turns them on again; a `409` (the step no longer waits) also reads the run again.

## Data

- **Connection.**
  - The Rust side gives JavaScript the address and the token through a Tauri command: `http` from `.thymbra/daemon.json`, and the token from `http-token` in the user config folder (`docs/spec/workspace.md`).
  - It reads both again at every reconnect, because a restarted daemon has a new port and the token may have changed.
  - The token stays in memory; the app never stores it.
- **Requests.** JavaScript calls the daemon with `fetch` and `Authorization: Bearer <token>`. The UI's origin is Tauri's, which the daemon's `Origin` check allows.
- **Live view.**
  - `GET /events` is read with `fetch` and a stream reader, because `EventSource` cannot send the token.
  - After connecting, after reconnecting, and after `lagged`, the UI reads `GET /runs`, and `GET /runs/{run}` for the run on screen. For the sidebar and the tray it reads the 50 newest runs and every one that has not ended (`status=pending,running,waiting`, `limit=0`); the procedure view reads its procedure's 20 newest, and *Runs* its pages.
  - `runs` (runs deleted, the run index rebuilt) reads them all again.
  - The UI does not work out a run's state from events; the daemon does that, as the CLI's `show` does. After an `appended` event it reads that run again with `GET /runs/{run}`, which also updates the run in *Needs you* and *Recent runs*. Each run has at most one such request at a time; events that arrive during it lead to one more read after it.
  - `procedures` reads `GET /procedures` again; so does the window getting focus, for an editor that just saved a file.
  - `output` lines are added to the step's live output and `progress` to its progress as they come: neither is in the run's state.
  - A run opened later reads its output files with `GET /runs/{run}/steps/{step}/output`. Lines that arrive during that read follow the file's lines; those the file already ends with are not shown twice.
  - A run opened at a step keeps that step in view while outputs read after it make the steps above it taller, until the user scrolls or clicks.
- **Truth.** The screen never contradicts the run log. Progress comes only from steps and `progress` events; there are no timed progress bars (ADR-010).

## Daemon

- **On open.**
  - If the workspace has no `daemon.json`, or nothing answers at its `http` address (a daemon that crashed or was killed, for example at a restart, left its file behind), the app runs `thymbra --workspace <folder> daemon start`. The CLI checks whether a daemon really runs and leaves a running one alone. The CLI starts the daemon in the background, as it always does (ADR-017), and returns once the daemon answers, after at most 10 s. On Windows the CLI runs without a console window.
  - A daemon started at login (`thymbra daemon install`) is used as it is.
- **`PATH` on macOS and Linux.** An app started from the desktop does not get the terminal's `PATH`, so shell steps could miss programs. The app therefore runs the CLI, and so the daemon, with the `PATH` of the user's login shell: `$SHELL -l -c 'printf %s "$PATH"'`, read once, with the app's own `PATH` if that fails or takes more than 5 s.
- **Lost connection.**
  - The live stream ends, fails, or sends nothing for 45 s; the daemon's keep-alive comes every 15 s.
  - A "Connection lost" bar appears, and the app tries again after 1, 2, 4, 8, then every 15 s.
  - If `daemon.json` is gone, or nothing answers at its address, the daemon stopped, and the app starts it once. A daemon that answers with an error (a wrong token) is not started again.
  - While it is not connected, the bar shows the error with "Retry now" and "Start daemon".
- **Version.** If `version` in `daemon.json` differs from the app's, the bar says so ("The daemon is 0.2.0, this app is 0.3.0"), with "Restart daemon" (*Daemon page*). The app still connects.

## Workspace

- One workspace at a time.
- **First launch.** A screen asks to "Open workspace folder". Later launches open the last workspace.
- **Start argument.** The app also takes a folder as its argument, which wins over the last workspace.
- **Recent workspaces.** A folder joins `recent` when it opens as a workspace. A recent folder that is gone stays in the list, greyed out. If the last workspace is gone at launch, a screen says "This folder is not there" and offers "Open folder…" and the other recent workspaces.
- **Not a workspace.** A folder without `thymbra.toml` shows "This folder is not a Thymbra workspace" and a "Create workspace here" button.
  1. A dialog lists what `thymbra init` makes: `thymbra.toml`, `procedures/`, `runs/`, `plugins/`, and the `.thymbra/` line in `.gitignore`. Nothing that exists is changed.
  2. "Create" runs `thymbra init <folder>` and opens the workspace.

## New procedure

1. "New procedure…" asks for a name, for example "Weekly backup".
2. It suggests an `id`, here `weekly-backup`: the name's letters without accents, in lowercase, with `-` for the rest ("Günlük yedek" gives `gunluk-yedek`). The id follows the name until the user writes one of their own. It is checked as it is typed, with the CLI's rule and against the ids and file names of the procedures; "Create" stays off while the name is empty or the id cannot be used.
3. The app runs `thymbra --workspace <folder> new <id> --title <name>`. The file is created from the guiding template (*Writing procedures*) with the name as its `# ` heading, and the daemon reloads its procedures. The CLI's refusal shows in the dialog.
4. The app opens `procedures/<id>.md` with the OS's default app for `.md` (Tauri `opener`), and shows the new procedure.

The file exists before the user writes in it. A template left as it is stays a valid, manual-only procedure; it never runs on its own.

"Open in editor" also uses the default app for `.md`.

## Plugins

A page in the main area, opened with "Plugins…" in the settings menu (*App settings*) or with "Review plugin" on a step that waits for its plugin's trust.

- **Data.** `GET /plugins` (`docs/spec/interfaces.md`, *What the answers hold*). The page reads it when it opens, when the window gets focus (a terminal may have changed a plugin), after each of its changes, and after a `procedures` event, since who uses a plugin comes from the procedures. Steps that start or stop waiting show at the next of these.
- **Cards.** One per external plugin, in id order, each opening like a run's step. A plugin that is not trusted, changed, broken or waited for starts open; the others closed, and a card the user opened or closed stays so while the workspace is open. The head shows the id, the version, the trust as a badge (Trusted, Not trusted, Changed, Broken) and how many steps wait. Open, it shows:
  - for a plugin that is not trusted or changed, what that means for its steps; for a broken one, why it cannot be used;
  - the manifest: version, command, folder, secrets (each with its environment variable and whether it is set, never a value; one that is not set has "Set…", *Secrets*) and how `read`, `write` and `hosts` are passed on; a note names those not passed on, as the server is not held to them;
  - "Waiting for it": the steps of open runs that wait for its trust; a click opens the run at that step;
  - "Used by": the procedures that name it, with their steps, or "Agent calls only"; a click opens the procedure;
  - "Trust" (not trusted or changed), "Stop trusting" (trusted), "Open folder" (the OS's file manager) and "Remove".
- **Built in.** `shell`, `http`, `notify`, `git`, always there and always trusted.
- **No plugins.** A card says how to install one, with "Install plugin…".
- **Changes.** Each asks in a dialog, runs the CLI (`thymbra --workspace <folder> plugin …`) and shows its refusal in the dialog:
  - "Install plugin…": the OS's folder picker, then `plugin add <folder> --dry-run --json`, whose refusal (no valid manifest, already installed) shows in a snackbar. The dialog shows the manifest, the warning of `thymbra plugin trust` and "Trust it now", a switch that is off at first; "Install" runs `plugin add <folder>`, with `--trust` when the switch is on. The new plugin's card opens.
  - "Trust": the warning, and that the steps waiting for it go on; then `plugin trust <id>`.
  - "Stop trusting": steps that use it wait from their next attempt, a step running now finishes, and the same files are no longer trusted in other workspaces either; then `plugin untrust <id>`.
  - "Remove": the procedures that become invalid and those whose agents lose their calls to it, and that its trust stays; then `plugin rm <id> --yes`, the danger button.
- The page lists no server's tools; `thymbra mcp`'s `list_plugin_tools` is for agents.

## Secrets

A page in the main area, opened with "Secrets…" in the settings menu (*App settings*). Secrets belong to the user, not to a workspace (`docs/spec/interfaces.md`, *Secrets*): the page says so, and that values are kept in the OS keychain and never shown.

- **Data.** `GET /secrets` (`docs/spec/interfaces.md`, *What the answers hold*). The app reads it when a workspace opens, when the window gets focus (a terminal may have set one), after a `procedures` event, after a change on *Plugins* and after each of its own changes. The procedure view, the run view and the plugin cards learn from it whether a secret is set.
- **Rows.** "Add secret…" first, then two lists of rows:
  - "Needed here, not set": the names this workspace uses that have no value, as yellow rows, each with who uses it and "Set…";
  - "Set": each secret with when it was set, who in this workspace uses it, or "Not used in this workspace", "Replace…" and a delete button. A value in a file, as there was no OS keychain to use, has an "In a file" badge.
- **The value.** A dialog asks for it:
  - a name, only for "Add secret…": letters, digits, `_` and `-`, at most 64; for a name that is set it says to use "Replace" on its row;
  - the value: one hidden line, with a button that shows it. A value with several lines, such as a key file, is set with `thymbra secret set <name>` in a terminal, as the dialog says. "Replace" says that the value now is not shown and this one takes its place.
  - "Save" runs `thymbra secret set <name>` with the value on its standard input, never in an argument, where other programs could see it. The CLI's refusal shows in the dialog. The field is emptied when the dialog closes.
  - Then the list is read again. When the value went into a file, the dialog says so and why before it closes.
- **Remove.** The delete button asks first: the steps in this workspace that read the secret fail until it is set again, the others here that name it, and that procedures in other workspaces may use it too. "Remove", the danger button, runs `thymbra secret rm <name>`.
- **Shortcuts.** "Set…" opens the dialog for one name: on a plugin card's secret that is not set (*Plugins*), on the procedure approval card and on a step that failed with `missing_value` (*Window*).

## Tray

- **Closing the window.** With "Keep running in the tray" on, closing the window keeps the app in the tray.
  - The first time, a dialog says "Thymbra keeps running in the tray" and where the setting is; its "OK" hides the window.
  - The setting is on by default on macOS and Windows and off on Linux, where GNOME shows no tray icon without an extension. With it off, closing quits.
  - Closing also quits on a desktop without a tray, and before the tray has its menu: without "Quit" in the tray, a hidden app could not be brought back or quit.
- **The icon.** The app icon without its margin, the same on every OS. It shows no numbers; a dot at its bottom right says what goes on:

  | Dot | When |
  | --- | --- |
  | Red | A run failed since the window was last in front. It goes when the window comes to the front. A cancelled run is not red: a person cancelled it. |
  | Yellow | Something waits for you (*Needs you*). |
  | Green | A run is running. A run that waits for a person counts as yellow. |
  | None | Nothing of the above. |

  Red comes before yellow, yellow before green. The four icons are pre-drawn PNGs (`ui/src-tauri/icons/`, made by `tray.py`). The tooltip counts them, for example "Thymbra: 1 run failed, 2 steps wait for you, 1 run in progress".
- **Who decides.** JavaScript has the runs, so it works out what the tray shows and gives it to the Rust side (`set_tray`), with the labels from `locales/en.json`, whenever that changes. It keeps doing so while the window is hidden.
- **The menu.** "Open Thymbra", then up to five waiting steps, the longest wait first ("Confirm · Daily backup"; a click opens the step, or a procedure approval's procedure), then "Quit Thymbra (the daemon keeps running)". A left click on the icon opens the window on Windows and Linux; on macOS any click shows the menu, as menu bar items do, and the Dock icon also opens the window.
- **Notifications.** The app sends no notifications; the daemon sends them, also when the app is closed (`docs/spec/interfaces.md`, *OS notifications*). Opening the app from a notification is not in v1.
- **Start at login.** The app does not start at login in v1; the daemon does when installed (*Daemon page*).

## Notifications

A page in the main area, opened with "Notifications…" in the settings menu (*App settings*). The daemon shows the notifications, also while the app is closed, and the settings are the user's: the page says that they apply to every workspace on this computer.

- **Data.** `GET /notifications` (`docs/spec/interfaces.md`, *What the answers hold*). The page reads it when it opens, when the window gets focus (a terminal may have changed the settings) and after each of its changes.
- **OS notifications.** A list of switches:
  - "OS notifications" (`os_notifications`), with a line that says that off means none at all;
  - under it, one per run change in `notify_on`: "A step waits for you", "A run failed", "A run succeeded", "A run was cancelled". While OS notifications are off they are faded and do not change.
  - A note lists what always shows while they are on: skipped occurrences, procedure files that become invalid and notify steps' messages.
  - A switch runs `thymbra notifications on | off` or `events <list>` (`none` for an empty one); the switches wait while it runs, and the page reads the settings again. A refusal shows in a snackbar.
  - With an invalid `settings.toml` a yellow card names the problem and says that the defaults apply; the switches are off until the file is fixed by hand, as the CLI does not write over it.
  - "Send test notification": `POST /notifications/test` with `os`. It is off while OS notifications are off, with "OS notifications are off" next to it. Next to it the result: shown (and that the OS may be holding notifications back, as in Do Not Disturb or Focus), or the daemon's error.
- **Webhook.** The workspace's `[notify.webhook]`, read-only, as the daemon uses it; never its URL. It names where the URL comes from (`thymbra.toml`, or a secret), the bearer token's secret and the run changes it sends, and says that a change to `thymbra.toml` applies once the daemon starts again. "Send test" posts a test message (`POST /notifications/test` with `webhook`) and shows the result like the OS test; "Open thymbra.toml" opens the file in the user's editor (ADR-007). A workspace without one says what a webhook does, with "Open thymbra.toml".

## Runs

The workspace's run history, a page in the main area (ADR-010), opened with "All runs" in the sidebar or "Show all N runs" on a procedure.

- **Data.** The page reads its runs from the daemon, a page at a time: `GET /runs` with the filters as its query (`procedure`, `status`, `since` from the time filter), and `before` for the next page. A run the app reads again after its events (*Data*) is updated in place; one that comes into the filters or leaves them makes the page read its rows again, as many as it shows. The `runs` event reads them again too. A run's time is `created`, else `scheduled_for`, as in *Recent runs*.
- **Filters.** Three buttons over the list, each with a menu; a button that narrows the list is filled.
  - Procedure: "All procedures" or one, by name: the workspace's procedures and those that are gone but have runs (`procedures` in the answer of `GET /runs`, named by their newest run's title).
  - Status: "Any status", or any number of succeeded, failed, cancelled, waiting, running, pending and skipped, ticked in a menu that stays open. A run that cannot be read has no status, so only "Any status" shows it.
  - Time: today (from the local midnight), the last 7 days, the last 30 days, all time. The page starts with the last 7 days.
  - The filters stay while the workspace is open; "Show all N runs" sets the procedure and all time. Under the buttons, how many runs the filters keep; when none, "No run matches these filters" with "Clear filters".
- **Rows.** Newest first, under a heading per local day ("Today", "Yesterday", then the date, with the year when it is not this year). Each row has the run's state icon, the procedure's title when the run started, and the time of day, status, trigger and duration; a click opens the run.
- **Paging.** The first 50 rows, then "Show 50 more" (or fewer, as many as are left) with how many show out of how many (`total`). A filter change starts again at 50.
- **Retention.** Under the list, faded: how long runs are kept, from `retention_days` in `GET /status` ("Runs that ended more than 365 days ago are deleted; each procedure keeps its last one."), and that it is set in `thymbra.toml` as `runs.retention_days`; with `0`, that runs are kept for ever. The app does not change it (ADR-010).
- **Back.** A run opened from the page has "← Runs" (*Run view*), which brings back the page as it was: the filters, the rows shown and the scroll position. "All runs" keeps the filters but starts at the top.

## Daemon page

A page in the main area, opened with "Daemon…" in the settings menu (*App settings*) or with the daemon's chip in the top bar ("Daemon running"). It is about the open workspace's daemon: each workspace has its own.

- **Data.** `thymbra --workspace <folder> daemon status --json` (`docs/spec/interfaces.md`, *Starting at login*), not local HTTP, so the page also answers while the app is not connected. The page reads it when it opens, when the window gets focus (a terminal may have run `daemon install` or `stop`), after connecting, when the connection is lost, and after each of its changes.
- **State.** A card: "Running" with a green dot, the process id and version, since when it runs, where local HTTP listens and how many runs have not ended, and the problems the daemon reports; or the CLI's `problem` with a yellow dot; or "Not running" with a red one, and that the app starts it when it connects.
- **"Restart daemon"** (only while it runs). A dialog asks first: the daemon stops and the app starts it again; with open runs it warns, in the error color, that a running step is interrupted, that a step that can be repeated runs again and any other waits for a person to retry it, mark it done or cancel the run (ADR-002, ADR-012). Then the app runs `daemon stop` and its connection loop starts the daemon again at once ("Starting the daemon…"). The version bar (*Daemon*) has the same button and dialog.
- **Start at login.** A switch, "Start the daemon at login", for this workspace and this user only. On, its line says where it is registered (for example "Registered: Task Scheduler task \Thymbra\daemon-…"); off, that scheduled procedures run only while the app or a terminal has started the daemon. A note says that turning it on or off does not start or stop the daemon now. On Linux, while it is on, a note gives `loginctl enable-linger` for running also while logged out; the app never runs it.
  - On runs `daemon install`. Off runs `daemon uninstall`; if the workspace has procedures with a schedule that are not invalid, a dialog first lists them (with the schedule in words) and says that after the next login they run only once the app or a terminal starts the daemon, which keeps running now.
  - The switch waits while the CLI runs, then the page reads the state again. A refusal shows in a snackbar, or in the dialog.
  - The entry starts the programs of the CLI that registered it: in a release build those bundled with the app (`thymbra-daemon.exe` on Windows), which stay where the installer put them.
- **Log.** The daemon log (`docs/spec/interfaces.md`, *Daemon log*), read with `thymbra --workspace <folder> daemon log --json`, so it also shows while the daemon does not run.
  - Its head: "Log", the size on disk of the log and its older file ("36 KB on disk"), "Keep up to 1 MB" (a menu: 1, 5 or 20 MB, and the limit set if it is another; `daemon log --keep <MB>`), "Open log file" (the OS's default app for it) and "Clear log". Under the box, a note says that over the limit the log starts a new file and keeps one older file of as much, and that the limit is the user's, for every workspace.
  - The box is like a step's live output, taller: the last 200 lines, each with its local time (with its day when not today; none for a message's next lines) and its text as written. Over them, "Show older lines" adds 500 more, and the lines in view stay where they were.
  - The page reads it when it opens, when the window gets focus, and every 2 s while it shows and the window can be seen, in front or not: then only the lines after the last answer's cursor, added at the end. The box follows them unless the user scrolled up. A log that was turned over or cleared since is read again. The section keeps its lines and its scroll position while the page draws itself again.
  - "Clear log" asks first: the log and its older file are deleted, and the daemon goes on writing to the empty log. Then `daemon log --clear`, the danger button.
  - A log with no lines yet says that the daemon has written nothing yet; "Open log file" and "Clear log" are off.

## Approvals

A page in the main area, opened with "Approvals…" in the settings menu (*App settings*). It says that approvals are the user's, kept in the user config folder and not in the workspace (ADR-004).

- **Data.** `thymbra --workspace <folder> approvals --json` (`docs/spec/interfaces.md`, *Approvals*): the app reads them through the CLI, as it writes them. It reads them when a workspace opens, when the window gets focus (a terminal may have approved or revoked one), after a `procedures` event (an approval sends one) and after each of its changes. The procedure view learns from it whether a procedure is approved.
- **Procedures.** One row per procedure approval: its title (a click opens the procedure), when it was approved, and "Revoke". One not in use is faded, with a badge (Outdated, File has errors, Gone) and a line that says what it means; "File has errors" still counts as in use, as it applies again once the file is fixed. An unused one has "Forget".
- **Stored plans.** Under a line on what `plan_approval: once` does, one card per stored plan: "procedure › step", when it was approved, the plan as the run view shows one, and "Forget". One whose step is no agent step with `plan_approval: once` now has a "Not in use" badge.
- **Taking back.** "Revoke" asks first: the procedure's next runs, scheduled ones too, wait until it is approved again; the runs it cancels (running or waiting under it), listed with their time and status, in the error color; and, when it has stored plans, that they stay. Then `approvals revoke <procedure> --yes`, the danger button. "Forget" on a plan in use asks first that the step's next plan asks a person again and that no run changes; then `approvals revoke <procedure> --plan <step>`. "Forget" on an entry not in use, which cancels nothing, does not ask. A refusal shows in the dialog or in a snackbar.
- An empty page says that approving a procedure or a plan with `plan_approval: once` lists it here.

## About

A page in the main area, opened with "About…" in the settings menu (*App settings*).

- **Facts:** the app's version, the daemon's version ("Not connected" without one), and the operating system with its version and the app's architecture, such as `Windows 11 (10.0.26200) · x64`.
- **"Copy details"** copies the facts as text, for a bug report. They hold no path and no name.
- **Links,** opened in the browser: the documentation site, the source code, "Send feedback" (the repository's issues, as "Feedback" in the settings menu) and the license.

JavaScript names a link; the Rust side knows its URL (`open_link`), so the page cannot open any other address.

## App settings

The app keeps its own settings in `ui.toml` in the user config folder (`docs/spec/workspace.md`):

```toml
recent = ["/home/me/ops-notes"]     # newest first, at most 10
theme = "system"                   # "system" | "light" | "dark"
close_to_tray = true               # default: true on macOS and Windows, false on Linux
tray_hint_shown = true
```

An invalid file is replaced by the defaults, and a bar says so.

The settings menu in the top bar (a gear) changes `close_to_tray`: "Keep running in the tray", a switch. On a desktop without a tray it is off and greyed out. Under it, "Plugins…" opens *Plugins*, "Secrets…" opens *Secrets*, "Notifications…" opens *Notifications*, "Approvals…" opens *Approvals* and "Daemon…" opens *Daemon page*. Under those, "About…" opens *About* and "Feedback" opens the repository's issues in the browser. `theme` has its own toggle in the top bar.

## Security

- The webview loads only the app's own files, under a strict CSP (Tauri `security.csp`):
  - scripts, styles and fonts from the app;
  - connections only to `http://127.0.0.1:*`;
  - no remote content.
- The token: see *Data*. Masking of secrets is the core's work (ADR-008): the UI shows what it is given.

## Tests

- `tsc --noEmit` for the types.
- `node --test` for the modules without DOM: the event-stream parser, the reconnect loop, strings and plurals, springs; from step 9d the reading of runs after events (one request per run at a time), *Recent runs* and *Needs you*, overall progress, how steps of an ended run look, the output's file and live lines, and (9d-2) the wait table, the schedule in words and the "Run now" form; from step 9e id suggestion; then the plugins page's badges, which cards start open, what a manifest does not pass on and what removing does; the secrets page's name check, the names without a value and the steps that fail without a secret; the notifications page's list of run changes; the Daemon page's state and the scheduled procedures it names before "Start at login" goes off; the Runs page's filters, its days and its procedure choices; the Approvals page's runs that revoking cancels and which entries ask first; the daemon log's lines (their time, new lines after a cursor, a reset), its limits and its sizes; the text the About page copies. A test also checks that every string the code names is in `en.json`.
- `cargo test` and `cargo clippy` for `ui/src-tauri/`.
- CI runs the UI job on all five platforms (ADR-016). Node is used there for `tsc` and the tests only; the app itself needs no Node to build.
- By hand on each OS: the tray, closing to the tray, starting the daemon, the `PATH` of a daemon started from the desktop, opening a file in the default editor, "Start at login" (the entry made and removed, the daemon started at the next login).

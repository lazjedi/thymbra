# Writing procedures

<!-- The same text is the site's page, site/src/content/docs/guides/writing-procedures.md: change both. -->

A procedure is a Markdown file in your workspace's `procedures/` folder. It has three parts:

- a YAML header (the frontmatter) that names it and may give it a schedule;
- a title;
- steps. Each step is a `##` heading with one `step` block under it.

Thymbra runs the steps from top to bottom and writes each run into `runs/` as Markdown.

You write procedures in your own editor. Thymbra reads the file and never changes it; the only exception is `thymbra new`, which creates it.

Every field is in the [procedure format](../spec/procedure-format.md). This guide covers the common parts.

## Start from the template

Create a procedure in one of two ways:

- run `thymbra new <id>`, for example `thymbra new weekly-backup`, in the workspace. `--title "Weekly backup of my photos"` gives it a title; without it, the title comes from the id;
- click **New procedure** in the [desktop app](../../site/src/content/docs/guides/desktop-app.md). The app asks for a name, which becomes the title, suggests an id from it and opens the new file in your default Markdown editor.

The new file is valid as it is: a manual-only procedure with one human step. Like an issue template, it shows the fields you are most likely to need:

- **In the frontmatter:** `schedule`, `tz` and `capabilities`, as comment lines. Remove the `# ` at the start of a line to use it.
- **At the end:** example steps (a shell command, an HTTP request, an agent, a notification) inside an HTML comment (`<!-- … -->`). Copy the ones you need above the comment. The comment itself is ignored.

## A small example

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
````

- **`id`** names the procedure and never changes; the file name does not matter.
- **`schedule`** is a 5-field cron or `every <duration>`; it always needs `tz`. Without a schedule the procedure runs only when you start it. See [Schedules](../../site/src/content/docs/guides/schedules.md).
- **`capabilities`** is the most that plugin and agent steps may use: paths, hosts, plugins and secrets. A step may narrow it, never widen it.
  - A procedure with capabilities is approved once before its first run. Approve it with `thymbra approve-procedure <id>` or in the app.
  - Changing the block asks for approval again. See [Approvals](../../site/src/content/docs/guides/approvals.md).
- **`executor`** says who does the step:
  - `human`: you, through the app or `thymbra complete`;
  - `agent`: an AI agent connected through `thymbra mcp` ([Agents and MCP](../../site/src/content/docs/guides/agents.md));
  - `plugin:<id>`: a plugin, for example `plugin:shell`, `plugin:http`, `plugin:notify`, `plugin:git` ([Plugins](../../site/src/content/docs/guides/plugins.md)).
- **`approval: before`** or **`after`** makes a step wait for your yes.
- **`when`** skips a step unless its condition over earlier steps holds.
- **Free text.** Text under a heading is free Markdown. For an agent step, it is the agent's task.

## Inputs

A procedure can ask for values when it starts:

```yaml
inputs:
  folder: { type: string, default: photos }
  dry_run: { type: bool, default: false }
  keep: { type: number }
```

- `type` is `string`, `number` or `bool`.
- An input without `default` must be given for every manual run: `thymbra run backup --input keep=7`. The app asks for the inputs in a dialog.
- A scheduled procedure needs a `default` for every input: nobody is there to give one.

## Values between steps

`${{ … }}` puts a value into a step's fields:

| Reference | Value |
| --- | --- |
| `${{ inputs.<name> }}` | A run input |
| `${{ steps.<id>.outputs.<key> }}` | An output of a step above this one |
| `${{ secrets.<name> }}` | A secret's value, only in some fields ([Secrets](../../site/src/content/docs/guides/secrets.md)) |
| `${{ run.id }}`, `${{ run.scheduled_for }}` | The run's id, and when it was due (UTC) |

A reference is a path, not an expression: there is no arithmetic and no function in it.

```step
id: archive
executor: plugin:shell
run: tar -czf backup-${{ run.id }}.tgz ${{ inputs.folder }}
```

- **Shell commands are safe by default.** `run` is split into arguments first, and a value goes into its argument whatever it contains: a space or a `;` in `inputs.folder` cannot start another command.
- **Pipes need the shell.** With `shell: true`, `run` goes to `sh -c` (`cmd /C` on Windows) as it is, and `${{ … }}` is not allowed in it. Pass values through `env` and use them as `$NAME` (`%NAME%` on Windows):

  ```step
  id: count
  executor: plugin:shell
  shell: true
  env:
    FOLDER: ${{ inputs.folder }}
  run: ls "$FOLDER" | wc -l
  ```

- **A value that is missing fails the step** with `reason: missing_value`, for example the output of a step that was skipped: running with an empty argument would be a silent error.
- **Descriptions use them too.** The text under a step's heading may use `${{ inputs.… }}`, `${{ steps.… }}` and `${{ run.… }}`, never secrets. The app shows it with the values filled in.
- `$${{` gives a literal `${{`.

What each step type puts in its `outputs` is in the [procedure format](../spec/procedure-format.md): a shell step's `exit_code` and `stdout`, an HTTP step's `status`, `body` and `json`, a human step's `choice`.

## Conditions

`when` decides whether a step runs. It reads only inputs and the steps above it:

```yaml
when: steps.approve.outputs.choice == "Approve"
when: steps.disk.status == "succeeded" && !inputs.dry_run
when: has(steps.fetch.outputs.json)
```

- The language is [CEL](https://cel.dev): `==`, `!=`, `<`, `>`, `&&`, `||`, `!`, `in`, and functions such as `has()`, `size()`, `contains()` and `startsWith()`.
- `steps.<id>.status` is `succeeded`, `failed` or `skipped`.
- **A missing value is `false`**, with a warning in the run log: a condition on a skipped step's output skips this step too. `has()` tests for a value on purpose.
- Values of different types are not equal: `inputs.count == "3"` is `false` when `count` is a number.
- Quote a condition that starts with `!` or contains `: `, which YAML reads otherwise: `when: '!inputs.dry_run'`. The validator says so when it finds one.

There are no loops and no jumps: steps run from top to bottom, and `when` only skips.

## When a step fails

- **The run stops by default.** The steps below are skipped, and the run ends `failed`. With `on_failure: continue` on a step, the run goes on after it fails; the run still ends `failed`.
- **`timeout`** limits a plugin or agent step: by default 30 minutes for plugins, 2 hours for agents. A human step has none unless you set one; it reminds you after 24 hours (`remind_after`).
- **Retries are only for steps that can run twice.** A step is retried only when it is `idempotent`, and `retry` counts all attempts, the first one included (default 3). The default for `idempotent` comes from what the step does: an HTTP `GET` can run twice, a shell command is not assumed to. Set it yourself when you know better:

  ```step
  id: sync
  executor: plugin:shell
  run: rsync -a ~/notes/ /mnt/backup/notes/
  idempotent: true
  retry: 5
  ```

- **An interrupted step** (the computer slept, the daemon stopped mid-step) is retried if it is idempotent. Otherwise it waits for you to decide: run it again, mark it done, or cancel the run ([Approvals](../../site/src/content/docs/guides/approvals.md#interrupted-steps)).

The workspace's defaults for timeouts and retries are in `thymbra.toml` ([Workspace and settings](../spec/workspace.md)); a procedure can change them in its own `defaults`.

## Check your file

`thymbra validate` lists the errors with their file and line. The app shows them on the procedure's page.

An invalid procedure does not run, and its schedule is paused until the file is fixed.

## Editors

Any editor that saves plain text works. Two tips:

- **VS Code** and most code editors color the YAML frontmatter and the fenced blocks.
- **Obsidian**:
  - Open the workspace folder as a vault. Thymbra's own folder `.thymbra/` starts with a dot, and Obsidian leaves it out.
  - Step blocks show as code blocks. The template's HTML comment is hidden in reading view and visible while editing.
  - Edit the frontmatter as text (Source mode). Obsidian's Properties view handles flat values and may rewrite nested ones such as `capabilities`.

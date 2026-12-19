# Writing procedures

A procedure is a Markdown file in your workspace's `procedures/` folder. It has three parts:

- a YAML header (the frontmatter) that names it and may give it a schedule;
- a title;
- steps. Each step is a `##` heading with one `step` block under it.

Thymbra runs the steps from top to bottom and writes each run into `runs/` as Markdown.

You write procedures in your own editor. Thymbra reads the file and never changes it; the only exception is `thymbra new`, which creates it.

The full format is in [`docs/spec/procedure-format.md`](../spec/procedure-format.md). This guide covers the common parts.

## Start from the template

Create a procedure in one of two ways:

- run `thymbra new <id>`, for example `thymbra new weekly-backup`, in the workspace. `--title "Weekly backup of my photos"` gives it a title; without it, the title comes from the id;
- click **New procedure** in the app. The app asks for a name, which becomes the title, suggests an id from it and opens the new file in your default Markdown editor.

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
- **`schedule`** is a 5-field cron or `every <duration>`; it always needs `tz`. Without a schedule the procedure runs only when you start it.
- **`capabilities`** is the most that plugin and agent steps may use: paths, hosts, plugins and secrets. A step may narrow it, never widen it.
  - A procedure with capabilities is approved once before its first run. Approve it with `thymbra approve-procedure <id>` or in the app.
  - Changing the block asks for approval again.
- **`executor`** says who does the step:
  - `human`: you, through the app or `thymbra complete`;
  - `agent`: an AI agent connected through `thymbra mcp`;
  - `plugin:<id>`: a plugin, for example `plugin:shell`, `plugin:http`, `plugin:notify`, `plugin:git`.
- **`approval: before`** or **`after`** makes a step wait for your yes.
- **`when`** skips a step unless its condition over earlier steps holds.
- **Free text.** Text under a heading is free Markdown. For an agent step, it is the agent's task.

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

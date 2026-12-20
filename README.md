# Thymbra

> Local-first routines, written in Markdown.

Thymbra turns Markdown files into scheduled, recurring procedures. A person, an agent or a plugin runs each step, and every run is logged as Markdown next to your procedures.

**Status: early (0.0.1).** Everything below works and is tested on Linux, macOS and Windows. There are no release builds yet, so you build Thymbra from source. Expect rough edges.

## What it does

- **Procedures are Markdown files** that you write in your own editor: Obsidian, VS Code, anything. Thymbra reads them and never changes them.
- **Schedules** in cron or `every 6h`, always with a time zone. A missed run while your computer slept is caught up or skipped, as you choose.
- **Steps run from top to bottom**, done by:
  - **a person**: Thymbra waits for you to mark the step done or pick a choice;
  - **a plugin**: `shell`, `http`, `notify` and `git` are built in, and any MCP server can be one;
  - **an agent**: an AI agent connected through MCP.
- **Plan, then approve.** An agent first shows what it plans to do, and you approve it. A step can also wait for your approval before or after it runs. What a procedure may read, write and reach is listed in its `capabilities`, and you approve that once.
- **Every run is a Markdown file** in `runs/`, written only by Thymbra and appended to as the run goes. You can read it, keep it in git and grep it.
- **Secrets stay in your OS keychain.** Files name them, never hold them, and their values are masked in logs.
- **One core, three faces.** A background daemon runs the procedures. You reach it through:
  - the `thymbra` CLI;
  - an MCP server for agents;
  - a desktop app that shows runs as they happen.
- **Local-first.** No account, no server and no cloud: your files and data stay on your computer.

## Build it

You need [Rust](https://rustup.rs). The repository pins the version in `rust-toolchain.toml`, and `rustup` installs it for you.

```sh
git clone https://github.com/lazjedi/thymbra.git
cd thymbra
cargo install --path crates/thymbra --locked
```

This installs `thymbra` (the CLI) and `thymbra-daemon` (the same core, without a console window on Windows) into `~/.cargo/bin`.

## Get started

Make a workspace: a folder with `thymbra.toml`, `procedures/`, `runs/` and `plugins/`.

```sh
thymbra init ~/routines
cd ~/routines
thymbra new water-plants --title "Water the plants"
```

`new` writes `procedures/water-plants.md` from a template: it is valid as it is, and its comments show the fields you are likely to need. Edit it into this:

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

Then check it, approve what it may use, and run it:

```sh
thymbra validate                           # errors come with the file, line and field
thymbra approve-procedure water-plants     # once, and again when its capabilities change
thymbra run water-plants                   # starts the daemon if it is not running
thymbra runs --status waiting              # the run waits for you at `water`
thymbra complete <run> water --choice Done
thymbra show <run>                         # the steps, their outputs and every event
```

`<run>` is a run id or the start of one, like a short git commit id. The run's log is in `runs/water-plants/`.

Scheduled runs need the daemon to be running:

- `thymbra daemon start` starts it now;
- `thymbra daemon install` starts it at every login (launchd, systemd or Task Scheduler).

Thymbra shows an OS notification when a step waits for you or a run fails.

[Writing procedures](site/src/content/docs/guides/writing-procedures.md) goes further: shell steps, inputs, values between steps, conditions and failures. Every field is in the [procedure format](site/src/content/docs/reference/procedure-format.md).

## The desktop app

The app in [`ui/`](ui/) shows your procedures and their errors, and follows runs live: step by step, with their output as it is written. From it you approve, complete and cancel, start runs and create procedures. It does not edit procedures; it opens them in your editor. While it runs, a tray icon tells you when something waits for you or failed.

To run it from source, see [`ui/README.md`](ui/README.md). It uses [Tauri](https://tauri.app) and finds the `thymbra` you installed above.

## Agents

`thymbra mcp` is an MCP server on stdio. Add it to your MCP client's configuration, for example:

```json
{
  "mcpServers": {
    "thymbra": {
      "command": "thymbra",
      "args": ["mcp", "--workspace", "/path/to/routines"]
    }
  }
}
```

The agent claims a step that has `executor: agent` and submits a plan, which you approve with `thymbra approve` or in the app. It then calls Thymbra's plugins through `call_tool`, where the plan and the procedure's capabilities are enforced. Thymbra itself never starts an agent. No MCP tool approves anything: that is always yours to do.

## Documentation

- [`site/`](site/): the documentation site, with guides (start with [Writing procedures](site/src/content/docs/guides/writing-procedures.md)) and the reference. It is published at <https://lazjedi.github.io/thymbra/>; [`site/README.md`](site/README.md) says how to build and view it locally.
- [`docs/spec/`](docs/spec/): the specifications: file formats, the CLI, MCP and HTTP interfaces, and the app's design.
- [`docs/adr/`](docs/adr/README.md): the decisions behind Thymbra, and why.

## Development

The repository is a Cargo workspace:

- `crates/thymbra-core`: the engine;
- `crates/thymbra-faces`: IPC, local HTTP and MCP;
- `crates/thymbra`: the CLI and the daemon.

The app in `ui/` is outside the workspace. CI runs these on every pull request:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The app has its own checks; see [`ui/README.md`](ui/README.md). `cargo deny check` checks the dependencies' licenses and RustSec advisories (`deny.toml`).

To report a security issue, see [SECURITY.md](SECURITY.md).

## Why "Thymbra"?

*Thymbra* is the Latin name of an aromatic herb, and today the genus that includes *Thymbra spicata*, a thyme-like plant known in Turkey as *karakekik* or *zahter*.

Thyme is a small perennial that comes back season after season, grows in your own garden, and is always within reach in the kitchen. Routines should be the same: recurring, local and yours. And in English, thyme sounds like *time*.

## License

Licensed under the [Apache License, Version 2.0](LICENSE). See [NOTICE](NOTICE).

Unless you state otherwise, any contribution you submit is licensed under the same terms (Apache-2.0, section 5).

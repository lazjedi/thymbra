---
title: Install
description: Build the Thymbra CLI and daemon from source.
---

There are no release builds yet: you build Thymbra from its source. It runs on Linux, macOS and Windows, on x64 and ARM64.

## What you need

- **Rust**, installed with [rustup](https://rustup.rs). The repository pins its Rust version in `rust-toolchain.toml`, and `rustup` installs that version for you the first time you build.
- **git**, to get the source. `plugin:git` steps and `git.auto_commit` also need git 2.31 or later.

## Build and install

```sh
git clone https://github.com/lazjedi/thymbra.git
cd thymbra
cargo install --path crates/thymbra --locked
```

This installs two programs into `~/.cargo/bin` (on Windows `%USERPROFILE%\.cargo\bin`), which `rustup` puts on your `PATH`:

- `thymbra`: the CLI. It also runs the daemon and the MCP server.
- `thymbra-daemon`: the same core without a console window, for Windows. `thymbra daemon install` uses it there.

Check that it works:

```sh
thymbra --version
```

To update, pull the repository and run `cargo install` again. Stop a running daemon first (`thymbra daemon stop` in each workspace): a daemon of another version refuses every command but `stop`, and says so.

## Start the daemon at login

Scheduled runs happen only while the daemon runs. Commands that start or advance a run start it in the background on their own, but after a reboot nothing does, unless you register it:

```sh
cd ~/routines          # a workspace, see Your first procedure
thymbra daemon install
```

This registers the workspace's daemon for your user, without administrator rights:

- **macOS:** a LaunchAgent;
- **Linux:** a systemd user unit;
- **Windows:** a Task Scheduler task, which runs `thymbra-daemon` without a window.

`--dry-run` shows what it would write and changes nothing. Registering does not start the daemon now: `thymbra daemon start` does. `thymbra daemon uninstall` removes the entry. The details are in the [CLI reference](/thymbra/reference/cli/#starting-at-login).

## The desktop app

The desktop app is built separately, with [Tauri](https://tauri.app); see [The desktop app](/thymbra/guides/desktop-app/#run-it-from-source).

## Uninstall

```sh
thymbra daemon uninstall    # in each workspace you registered
thymbra daemon stop
cargo uninstall thymbra
```

Your workspaces are plain folders and stay as they are. Thymbra's own settings, approvals and the names of your secrets are in the [user config folder](/thymbra/reference/workspace/#user-settings); remove it too if you want, and the secrets with `thymbra secret rm` before that.

---
title: Plugins
description: The built-in shell, http, notify and git plugins, and external plugins as MCP servers with a manifest and trust.
---

A plugin step is done by a program: `executor: plugin:<id>`. Four plugins are built into Thymbra, and any [MCP](https://modelcontextprotocol.io) server can be one more. A step can use a plugin only when the procedure's `capabilities.plugins` lists it.

## Built-in plugins

### `shell`

Runs a command.

```step
id: backup
executor: plugin:shell
run: restic backup ~/Photos
timeout: 2h
```

- Without a shell by default: `run` is split into arguments with shell quoting rules on every OS, and the program starts directly. `shell: true` runs it through `sh -c` or `cmd /C`, for pipes and redirections.
- It starts in the workspace folder, with no input. A leading `~` is your home folder.
- Outputs: `exit_code` and `stdout`. A non-zero exit code fails the step.
- **Not sandboxed:** it runs with your permissions, and `read` and `write` cannot be held to it.

### `http`

Sends one request.

```step
id: status
executor: plugin:http
with:
  url: https://api.example.com/status
  method: GET
```

- The URL's host must be in `capabilities.hosts`, and so must every redirect.
- Outputs: `status`, `headers`, and `body` and `json` for a short answer. A status other than 2xx fails the step.

### `notify`

Sends you a message: an OS notification, and the workspace's webhook if it has one.

```step
id: done
executor: plugin:notify
with:
  message: Backup of ${{ inputs.folder }} finished
```

`to: os` or `to: webhook` picks one.

### `git`

Commits or pushes, with your own `git` and its settings.

```step
id: save
executor: plugin:git
with:
  action: commit
  message: Notes of ${{ run.scheduled_for }}
  paths: [notes]
```

- `repo` must be inside `capabilities.write`.
- `push` uses git's own credentials, or a `token` from a secret.

Every key of these four is in the [procedure format](/thymbra/reference/procedure-format/#shell-steps).

## External plugins

An external plugin is an MCP server in a folder under the workspace's `plugins/`, with a manifest, `thymbra-plugin.toml`:

```toml
id = "weather"
version = "0.1.0"
command = ["node", "index.js"]                 # starts the MCP server on stdio
secrets = ["weather_api_key"]
secret_env = { weather_api_key = "WEATHER_API_KEY" }

[capabilities]
read_args = ["--allow", "{path}"]              # once per path in `read`
```

A step names the server's tool and its arguments:

```step
id: forecast
executor: plugin:weather
tool: get_forecast
secrets: [weather_api_key]
with:
  city: Istanbul
```

- **One server per attempt.** Thymbra starts the server, calls the tool once, and stops it. On a timeout or a cancel it kills the server and everything it started.
- **Outputs** are the tool's structured result, or its text as `outputs.text`.
- **Secrets** reach the server only as the environment variables `secret_env` names, and each must be in the step's `secrets`.
- **Capabilities** reach the server only as launch arguments, where the manifest maps them: `read_args` and `write_args` with `{path}`, `hosts_args` with `{host}`. A server that does not take them is not held to them.
- **Progress** the server reports shows live in the app.
- **Idempotent:** a tool the server marks read-only (`readOnlyHint`) can be retried; others not, unless the step says `idempotent: true`.

The manifest's keys are in [Workspace and settings](/thymbra/reference/workspace/#plugin-folder).

## Install a plugin

```sh
thymbra plugin add ./weather-plugin
```

This copies the folder to `plugins/<id>/`, with the `id` from its manifest, shows a security warning and asks whether to trust it. `--trust` answers yes. `--dry-run` shows what would be installed and copies nothing.

```sh
thymbra plugin list
```

lists each plugin with its version and trust, then the built-in ones.

## Trust

Plugins are not sandboxed: a plugin runs with your permissions. So Thymbra runs one only after you trust it:

```sh
thymbra plugin trust weather
```

- **Trust is for the folder as it is now.** It is tied to the plugin's id, version and a hash of every file in its folder. Changing any file, the manifest too, needs trust again.
- **Until then, its steps wait.** `thymbra plugin trust` lets every waiting step go on; `thymbra approve <run> <step>` runs one attempt only; `thymbra reject <run> <step>` fails the step.
- Trust is kept in your [user config folder](/thymbra/reference/workspace/#user-settings), not in the workspace, so a plugin that arrives through sync or git is not trusted on its own.

## Stop trusting or remove a plugin

```sh
thymbra plugin untrust weather
```

takes back the trust in the folder as it is now. A step running now finishes; the next attempts wait until you trust it again. Trust belongs to the files, so the same files in another workspace are no longer trusted either.

```sh
thymbra plugin rm weather
```

deletes `plugins/weather/`. It first lists the procedures that use the plugin, which become invalid, and those that name it only for an agent's calls, then asks; `--yes` does not ask. Its trust stays: installing the same files again needs no new trust.

The desktop app does all of this on its [Plugins page](/thymbra/guides/desktop-app/#plugins).

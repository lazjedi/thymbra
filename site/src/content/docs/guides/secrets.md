---
title: Secrets
description: Keeping tokens and passwords in the OS keychain, giving them to steps, and how they are masked.
---

Secrets are tokens, passwords and keys. Their values are kept in your OS keychain; procedures name them and never hold them.

## Set a secret

```sh
thymbra secret set github_token
```

In a terminal it asks for the value without showing it. Otherwise it reads all of its input, so a password manager can pipe the value in:

```sh
pass show github | thymbra secret set github_token
```

The value is never an argument, where other programs could see it. Setting a name again replaces its value.

```sh
thymbra secret list           # names, where each is kept, when it was set
thymbra secret rm github_token
```

- **Names** are letters, digits, `_` and `-`, at most 64.
- **Secrets belong to you, not to a workspace**: the same name has the same value in every workspace. A procedure gets only the secrets its approved capabilities name.
- **Without a keychain**, for example Linux without a Secret Service, the value goes into `secrets.toml` in your [user config folder](/thymbra/reference/workspace/#user-settings), readable only by you, and `set` warns you.

## In the app

**Secrets…** in the gear menu of the [desktop app](/thymbra/guides/desktop-app/) lists your secrets; their values are never shown:

- **Needed here, not set**, on top: the names the open workspace uses that have no value yet, with who uses them: procedures and their steps, plugins, the webhook. **Set…** gives one a value.
- **Set**: every secret you have, with when it was set and who in this workspace uses it. **In a file** marks a value kept in `secrets.toml`, as there was no keychain.
- **Add secret…** asks for a name and a value, **Replace…** for a new value. The value is one hidden line; the eye button shows it while you type. Set a value with several lines, such as a key file, with `thymbra secret set` in a terminal.
- **Remove** asks first. It lists the steps here that fail without the secret; procedures in other workspaces may use it too.

The app runs `thymbra secret set` and `rm` and hands the value to the CLI on its input, never as an argument. Wherever a secret that is not set is named, the app offers **Set…** too: on a procedure's approval card, on a plugin's card and on a step that failed with `missing_value`.

## Give a secret to a step

A secret must be in the procedure's `capabilities.secrets` and in the step's own `secrets`:

````markdown
---
thymbra: 1
id: release-notes
capabilities:
  hosts: [api.github.com]
  plugins: [http]
  secrets: [github_token]
---
# Release notes

## Fetch the latest release

```step
id: release
executor: plugin:http
secrets: [github_token]
with:
  url: https://api.github.com/repos/owner/repo/releases/latest
  headers:
    Authorization: "Bearer ${{ secrets.github_token }}"
```
````

`${{ secrets.<name> }}` is allowed only where the value cannot leak into a command line or onto the screen:

| Where | Secrets |
| --- | --- |
| `env` of a shell step or an external plugin step | Yes |
| `with` of `plugin:http` | Yes, anywhere |
| `with` of `plugin:git` | Only in `token` |
| `run` of a shell step | No: a command's arguments show in the process list. Use `env` and `$NAME` |
| `with` of `plugin:notify` | No: a notification is shown and sent away |
| `with` of an external plugin | No: the plugin's manifest names the environment variable it gets the secret in |
| A step's description | No: it is shown on screen |

```step
id: upload
executor: plugin:shell
secrets: [backup_password]
env:
  RESTIC_PASSWORD: ${{ secrets.backup_password }}
run: restic backup ~/Photos
```

The validator checks all of this, so a secret in the wrong place is an error before anything runs.

## Masking

A step's secrets are read when the step starts. From then on, the run replaces their values with `***` in every event it writes and in every output file, and live output in the app is masked the same way.

- **Values never leave the daemon** through the CLI, MCP or local HTTP: `secret list` and the app show names only.
- **A secret that is used but not set** fails the step with `reason: missing_value`, and the message names it.

:::caution
Masking hides the exact value. A program that prints the secret changed, for example encoded or cut in pieces, can still show it. Give a secret only to commands you trust.
:::

## Agents

An agent step may have `secrets` too. The agent never sees them: it writes `${{ secrets.<name> }}` in a `call_tool` call, and Thymbra fills it in when it makes the call, in the same places as above. See [Agents and MCP](/thymbra/guides/agents/#secrets).

## The webhook

The workspace's webhook can take its URL from a secret (`url_secret`) and send another one as a bearer token (`secret`). These belong to the workspace's notification channel and need not be in a procedure's capabilities. See [Workspace and settings](/thymbra/reference/workspace/#thymbratoml).

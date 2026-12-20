---
title: Approvals
description: Approving a procedure's capabilities, step gates before and after, agent plans, and deciding about interrupted steps.
---

Thymbra asks a person before it does something that was not agreed yet. Only a person answers: from the CLI or the desktop app. No MCP tool approves anything, so an agent can never approve its own work.

Everything that waits for you shows in the app's **Needs you** list, in `thymbra runs --status waiting`, and as an OS notification.

## Procedures

A procedure's `capabilities` say the most its plugin and agent steps may use:

```yaml
capabilities:
  read: [~/Photos]            # folders that may be read
  write: [/mnt/backup]        # folders that may be written
  hosts: [api.github.com]     # network hosts
  plugins: [shell, http]      # plugins steps may use
  secrets: [github_token]     # secrets that may be given to steps
```

A procedure with capabilities is approved before its first run:

```sh
thymbra approve-procedure weekly-photo-backup
```

or with **Approve** on the procedure's page in the app, which lists the capabilities first.

- A run of a procedure that is not approved starts, and waits for the approval before its first step.
- **Changing `capabilities` asks again.** The approval is tied to the block's content; changing the steps alone does not ask.
- A procedure with no capabilities, only human steps, needs no approval.
- The approval is kept in your [user config folder](/thymbra/reference/workspace/#user-settings), not in the workspace: whoever can change the workspace's files, through sync or git, cannot approve for you.

:::caution[What Thymbra cannot hold to its capabilities]
`plugin:shell` runs commands with your own permissions: Thymbra cannot keep a shell command inside `read` and `write`. The same is true of an external plugin, except where its manifest maps the capabilities onto its arguments, and of an agent's own tools. The approval screen says so when a procedure has such steps. Approve a procedure with shell steps as you would run its commands yourself.
:::

## Step gates

`approval` makes one step wait for you:

```step
id: deploy
executor: plugin:shell
run: ./deploy.sh ${{ inputs.version }}
approval: before
```

| `approval` | The step waits | If you reject |
| --- | --- | --- |
| `before` | Before it runs. You see what will run, with the values filled in. | The step is skipped; the run goes on. |
| `after` | After it ran, with its outputs and output file. Its outputs count only once you approve. | The step fails. |

```sh
thymbra show <run>                # what the step waits for
thymbra approve <run> deploy
thymbra reject <run> deploy
```

A secret in what will run shows by its name, never its value.

## Agent plans

An agent step's agent first sends a plan: what it will call through Thymbra, which hosts it will reach and which paths it will read and write. The plan must fit the step's capabilities, and the step waits until you approve it:

```sh
thymbra show <run>              # the plan, and what approving it does not cover
thymbra approve <run> summarize
```

- **A rejected plan** goes back to the agent, which may send another. Cancel the run if you want none.
- **`plan_approval: once`** in the frontmatter remembers an approved plan. A later plan that asks for nothing more passes on its own; one that asks for more waits for you, and your approval replaces the stored plan.
- **A plan extension.** When the agent calls something its plan does not cover, the step waits again with what the call needs. Approving adds it to the plan.

Approving a plan covers only what the agent does through Thymbra. Its own tools, such as reading files or searching the web, are outside Thymbra's control. See [Agents and MCP](/thymbra/guides/agents/).

## Plugins that are not trusted

An external plugin runs only when you trust it, as its folder is now. Until then, its steps wait:

- `thymbra plugin trust <id>` trusts it, and every step that waits for it goes on;
- `thymbra approve <run> <step>` runs this one attempt without trusting the plugin;
- `thymbra reject <run> <step>` fails the step.

See [Plugins](/thymbra/guides/plugins/#trust).

## Interrupted steps

When a step was running and the daemon stopped, the computer slept through it or crashed, Thymbra does not know whether it finished. A step marked `idempotent` is simply run again. Any other step waits for you:

```sh
thymbra resolve <run> <step> retry        # run it again
thymbra resolve <run> <step> mark-done    # it did finish; go on
thymbra resolve <run> <step> cancel-run   # stop the run
```

The app offers the same three buttons. A human step that was waiting simply waits again.

## Taking an approval back

An approval stays until you take it back. To see what you approved for this workspace:

```sh
thymbra approvals
```

It lists the procedure approvals and the plans `plan_approval: once` keeps, with a note on those no longer in use: a procedure whose capabilities changed since, whose file has errors, or that is gone; a plan whose step no longer has `plan_approval: once`.

```sh
thymbra approvals revoke weekly-photo-backup                 # the procedure approval
thymbra approvals revoke morning-brief --plan summarize      # one stored plan
```

- **Revoking a procedure approval** makes its next runs, scheduled ones too, wait for a new one. Its runs that are running or waiting now are cancelled: the command lists them and asks first (`--yes` does not ask). Its stored plans stay; forget them one by one.
- **Forgetting a plan** makes the step's next plan ask you again. No run changes.

In the app, **Approvals…** in the gear menu does the same, and an approved procedure's page has **Revoke…** next to when it was approved.

## Who approved

Every decision is an event in the run log with who made it: `by: cli`, `by: ui` or `by: http`, and `by: stored` for a `once` plan or a trust that was already on record.

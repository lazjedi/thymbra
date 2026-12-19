---
title: Agents and MCP
description: Connecting an AI agent through thymbra mcp, the claim and plan flow, call_tool, and what Thymbra enforces.
---

An agent step is done by an AI agent: Claude, or any client that speaks [MCP](https://modelcontextprotocol.io). Thymbra never starts an agent itself. The agent connects, finds a step that waits for one, plans its work, waits for your approval, then does it.

## Connect an agent

`thymbra mcp` is an MCP server on stdio. Add it to your MCP client's configuration, with the workspace, because the client usually starts it from a folder of its own:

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

It starts the daemon if none runs, and holds no state of its own: every tool is passed on to the daemon. The agent's name in the run log is the name its client gives.

## Write an agent step

The text under the step's heading is the agent's task. It may use `${{ inputs.… }}`, `${{ steps.… }}` and `${{ run.… }}`, filled in when the agent claims the step.

````markdown
---
thymbra: 1
id: weekly-digest
schedule: "0 8 * * MON"
tz: Europe/Istanbul
capabilities:
  read: [~/notes]
  hosts: [api.github.com]
  plugins: [http, notify]
---
# Weekly digest

## Summarize the week

Read the notes in ~/notes changed in the last 7 days and the open issues of
owner/repo on GitHub. Write a summary of at most ten lines as `summary`.

```step
id: summarize
executor: agent
```

## Send it

```step
id: send
executor: plugin:notify
with:
  message: ${{ steps.summarize.outputs.summary }}
```
````

## The flow

1. **The step waits for an agent.** It is listed by `list_agent_steps`.
2. **The agent claims it** with `claim_step` and gets a lease, the task and the step's capabilities. It keeps the lease with `heartbeat`, every minute by default; a lease without a heartbeat for 5 minutes ends.
3. **It sends a plan** with `submit_plan`: every Thymbra call it intends to make, the hosts and the paths. A plan that does not fit the capabilities is refused with the reasons, and the agent may send another.
4. **You approve the plan**, with `thymbra approve` or in the app ([Approvals](/thymbra/guides/approvals/#agent-plans)). While it waits for you, the lease does not run out.
5. **It works**, calling Thymbra's plugins with `call_tool` and reporting progress with `report_progress`, which the app shows live.
6. **It finishes** with `complete_step` and its outputs, or `fail_step` with a reason.

A plan looks like this:

```yaml
summary: Read last week's notes and the open issues, then summarize them
calls:
  - plugin: http
    tool: request
    hosts: [api.github.com]
paths:
  read: [~/notes]
```

The [CLI reference](/thymbra/reference/cli/#plan-format) has every rule of the format.

## `call_tool`

The agent reaches Thymbra's plugins only through `call_tool`. Each call is checked against the lease, the approved plan and the capabilities, and logged as a `tool_called` event in the run log, with its output in a file of its own.

| `plugin` | `tool` | `args` |
| --- | --- | --- |
| `shell` | `run` | `run` (no shell: no pipes), `env` |
| `http` | `request` | `method`, `url`, `headers`, `body` |
| `notify` | `send` | `message`, `title`, `to` |
| `git` | `commit`, `push` | a git step's `with`, without `action` |
| An external plugin | its own tools | its tools' arguments; `list_plugin_tools` lists them |

- **A call outside the capabilities** is refused.
- **A call the plan does not cover** waits for you as a plan extension. Approve it and the agent calls again.
- **One call at a time** per step. While a call runs, the lease does not run out.

### Secrets

An agent step may have `secrets`. The agent writes `${{ secrets.<name> }}` in a call's arguments, where the plugin takes a secret (shell `env`, git `token`, anywhere in http), and Thymbra fills it in. The agent never sees the value: it is masked in the answer, the log and the output file. See [Secrets](/thymbra/guides/secrets/).

## What is enforced, and what is not

:::caution
Thymbra holds what the agent does **through Thymbra** to the plan and the capabilities. It does not see or limit the agent's own tools: an agent that can read files or browse the web on its own can still do so. The approval screen says this, and with a shell call also that shell commands run with your permissions.
:::

- No MCP tool approves, rejects or completes a human step: those are yours.
- An agent can start a run with `start_run`. A procedure that is not approved still waits for you.

## Time limits and restarts

- An agent step times out 2 hours after its claim by default (`agent_timeout`, or the step's `timeout`). Time spent waiting for your approval does not count.
- When a lease ends, or the daemon restarts (leases live in its memory only), the claim ends. An idempotent step waits for an agent again; any other waits for you to retry, mark it done or cancel.
- An agent step is idempotent by default only when every call in its approved plan only reads.

## The tools

| Tool | What it does |
| --- | --- |
| `list_procedures`, `get_procedure` | Read procedures |
| `list_runs`, `get_run` | Read runs and their steps |
| `start_run` | Start a run |
| `list_agent_steps` | Steps that wait for an agent |
| `claim_step` | Claim a step; returns a lease |
| `heartbeat` | Keep the lease |
| `list_plugin_tools` | A plugin's tools and their arguments, for the plan |
| `submit_plan` | Send the plan for approval |
| `call_tool` | Call a Thymbra plugin within the plan |
| `report_progress` | Progress and a message, shown live |
| `complete_step` | Finish with outputs |
| `fail_step` | Finish with a failure |

A refused call is a tool error with the reason, which the agent can read and act on.

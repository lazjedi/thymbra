# Security policy

## Reporting a vulnerability

Please report security issues privately, through GitHub:
**Security → Report a vulnerability** on this repository
(<https://github.com/lazjedi/thymbra/security/advisories/new>). Do not open
a public issue for them.

Say what you found, how to reproduce it, and which version or commit you used.
You will get an answer within a week. Once a fix is ready, it is released and
the advisory is published, with credit to you unless you would rather not.

Thymbra is in early development (version 0.0.x): fixes go into `main` and the
next release, not into older versions.

## What counts

Thymbra runs on one desktop, for one user. A vulnerability is a way for
someone else (another user on the machine, a web page, a procedure file, an
agent, a plugin) to do more than the design lets them. For example:

- **The daemon's local interfaces.** IPC that another OS user can reach (the
  socket's and pipe's permissions, the peer check); the local HTTP API answering
  without its token, or to a `Host` or `Origin` other than the app's.
- **Secrets.** A secret's value in a run log, live output, an MCP or HTTP
  answer, or anywhere outside the OS keychain (or the `0600` file without one).
- **Approvals.** A procedure that runs without its approval, or after it changed;
  an agent going beyond its approved plan or the procedure's `capabilities`
  through `call_tool`; a `plan_approval: once` plan auto-passing more than was
  stored.
- **Plugin trust.** A plugin that starts while untrusted, or after its folder
  changed.
- **The built-in plugins' checks.** `plugin:http` reaching a host outside
  `capabilities.hosts`, `plugin:git` writing outside `capabilities.write`.
- **Run logs.** A procedure or an input that can forge events in a run log.

## What does not count

These are known and stated in the design (`docs/adr/`):

- `plugin:shell` steps and external plugins run with the user's rights. What a
  shell command or a trusted plugin does is up to them: Thymbra checks before it
  starts them, not what they do.
- An agent's own tools (its shell, its file access) are outside Thymbra: only
  what it calls through `call_tool` is checked (ADR-018). Approval screens say so.
- Someone who already runs code as the same OS user, or can write to the user
  config folder, can do what that user can.
- Files in a workspace are not encrypted (ADR-008): only secrets are kept
  apart, in the keychain.

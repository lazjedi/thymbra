# MCP spike (2026-12-12)

Throwaway code. Question: can MCP servers act as Thymbra plugins (step executors)?
Results and the decision are in `docs/adr/005-plugin-boundary.md`.

A hand-rolled JSON-RPC client over stdio (no SDK) drives the reference servers
`@modelcontextprotocol/server-everything` and `@modelcontextprotocol/server-filesystem`
and checks: startup cost, tool annotations, result and error mapping, progress,
cancellation, process-group kill, crash detection, path restriction.

## Run

```sh
mkdir -p servers && cd servers && npm init -y && \
  npm i @modelcontextprotocol/server-everything @modelcontextprotocol/server-filesystem
cd .. && cargo run
```

`src/main.rs` reads the servers from a hard-coded path (`NM`); point it at your `servers/node_modules/@modelcontextprotocol`.
Unix only (uses process groups).

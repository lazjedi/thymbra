# rmcp client spike (2026-12-13)

Throwaway code. Question: can the official Rust MCP SDK (`rmcp`) be the plugin runner's client, with the guarantees ADR-005 needs?
The first spike (`spikes/mcp/`) measured the protocol with hand-rolled JSON-RPC; this one repeats the checks through `rmcp`.
Results and the decision are in `docs/adr/005-plugin-boundary.md`. CI runs it on all three OSes: `.github/workflows/spike-rmcp.yml` (temporary).

## Run

```sh
mkdir -p servers && cd servers && npm init -y && \
  npm i @modelcontextprotocol/server-everything @modelcontextprotocol/server-filesystem
cd .. && cargo run --release
```

Set `SERVERS` to use another `node_modules/@modelcontextprotocol` folder.

## Results (`rmcp` 3.13, `process-wrap` 11; server-everything 1.0.0, protocol 2025-11-25)

| Check | Linux | macOS | Windows |
| --- | --- | --- | --- |
| Spawn + initialize, 5 runs | 166–361 ms | 100–138 ms | 195–217 ms |
| Tool annotations | 13/13 (9 read-only) | same | same |
| `structuredContent` → step outputs | ✓ | ✓ | ✓ |
| Bad arguments, unknown tool | `isError: true` | same | same |
| Progress notifications | 0.25 → 1.0 | same | same |
| Our own timeout | ✓ | ✓ | ✓ |
| rmcp drops the client | server gone after **~3 s** | **~3 s** | not measured |
| Thymbra kills the process tree | 5 ms | 3 ms | `taskkill /T` returned in 78 ms |
| Grandchild killed with the group | ✓ | ✓ | not tested |
| Server crash during a call | `Transport closed` | same | same |
| server-filesystem path restriction from launch args | ✓ | ✓ | ✓ |

Notes for the real code:

- Start every server through `process-wrap`: `ProcessGroup::leader()` on Unix, `JobObject` on Windows.
- Do not rely on rmcp's drop for timeouts: it kills the child in a background task after its graceful-shutdown wait (~3 s). On timeout Thymbra kills the tree itself (`killpg` on Unix; on Windows terminate the job object, or `taskkill /T /F` as a fallback), then drops the client.
- `ClientHandler::on_progress` gives `progress` / `total`; map to the `progress` event (ADR-010).
- An unknown tool came back as `isError: true` from this server, not as a JSON-RPC error; map both to `tool_error`.

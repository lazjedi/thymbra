# IPC spike (2026-12-13)

Throwaway code. Question: does `interprocess` give one API for Unix sockets (macOS, Linux) and Windows named pipes with the properties ADR-017 needs?
Results and the decision are in `docs/adr/017-daemon-ipc.md`. CI runs it on all three OSes: `.github/workflows/spike-ipc.yml` (temporary).

The binary spawns itself as the "daemon": it takes `.thymbra/lock` with std `File::try_lock`, listens and answers newline-delimited JSON-RPC 2.0 (`hello` handshake, `echo`).

## Run

```sh
cargo run --release
```

## Results (`interprocess` 2.4.11, tokio; GitHub Actions runners + local Linux)

| Check | Linux | macOS | Windows |
| --- | --- | --- | --- |
| Handshake, connect time | 40 µs | 38 µs | 130–255 µs |
| Version mismatch reported | ✓ | ✓ | ✓ |
| Socket `0600` | ✓ (`fchmod` before bind) | ✓ (chmod after bind; `fchmod` before bind is **unsupported**) | n/a |
| `.thymbra/` `0700` | ✓ | ✓ | n/a |
| Peer euid check | ✓ | ✓ | n/a |
| Pipe DACL owner only (`D:P(A;;GA;;;OW)`) | n/a | n/a | accepted |
| Round trip, avg of 2000 | 39 µs | 29 µs | 23–48 µs |
| 4 MiB message | ✓ | ✓ | ✓ |
| 50 concurrent clients × 50 requests | 12–20 ms | 12 ms | 26–52 ms |
| Second daemon refused by the lock | ✓ | ✓ | ✓ |
| After kill -9: connect fails | `ConnectionRefused`, file left | `ConnectionRefused`, file left | `NotFound`, nothing left |
| Lock released by the OS after kill | ✓ | ✓ | ✓ |
| Restart over a stale socket | ✓ | ✓ | ✓ |
| Too-long socket path | clean error (limit 108 B) | clean error (limit 104 B) | n/a (pipe name is a hash) |

Not tested: a second OS user being refused (CI has one user).

Notes for the real code:

- The workspace lock needs no extra crate: `std::fs::File::try_lock` (stable since Rust 1.89) works on all three OSes.
- `Stream::split()` is deprecated in `interprocess`; use `&Stream` (it implements `AsyncRead` and `AsyncWrite`).
- On Windows a dead daemon leaves nothing behind; on Unix the socket file stays and is removed by the next daemon once it holds the lock.

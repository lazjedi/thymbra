# Thymbra desktop app

The Tauri v2 app (ADR-010, `docs/spec/ui.md`). It is outside the Cargo workspace:

- `src/`: the web files, run as they are, with no build step;
- `src-tauri/`: the Rust side, a crate of its own with its own `Cargo.lock`;
- `types/`: the types `tsc` checks the JavaScript against; they are not shipped;
- `tests/`: unit tests for the modules without DOM.

## Run it

The app needs the `thymbra` CLI. It looks for it in `THYMBRA_CLI`, next to its own program, then on `PATH`.

```sh
cargo install tauri-cli --locked
cargo build -p thymbra                          # in the repository root
cd ui/src-tauri
THYMBRA_CLI=../../target/debug/thymbra cargo tauri dev --no-dev-server -- -- /path/to/workspace
```

`--no-dev-server` matters: Tauri's dev server would serve the page from `http://localhost:1430`, and the daemon only answers Tauri's own origins. `cargo run` in `src-tauri/` works too. The folder at the end is optional; without it the app opens the last workspace.

To keep a test run away from your own settings, token and recent list, set `THYMBRA_CONFIG_DIR` to an empty folder.

The app embeds `src/` when it is built, so after changing a web file, stop `cargo tauri dev` and start it again; reloading the page shows the old files.

## Check it

What CI runs (`.github/workflows/ci.yml`, job `ui`):

```sh
cd ui
npm ci
npm run check    # tsc: the JSDoc types, strict
npm test         # node --test
cd src-tauri
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

Node is used only for these checks. On Linux, Tauri needs `libwebkit2gtk-4.1-dev`, `libxdo-dev`, `libayatana-appindicator3-dev` and `librsvg2-dev`.

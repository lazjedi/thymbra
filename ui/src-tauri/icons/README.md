# App icons

`icon.svg` is the source: Thymbra's mark (the five-lobed flower of the top bar) on a rounded square. To make the other files again:

1. Render `icon.svg` as a 1024 × 1024 PNG with a transparent background, for example with a headless Chromium browser (`--screenshot --window-size=1024,1024 --default-background-color=00000000`).
2. Run `cargo tauri icon <that PNG> -o icons` in `ui/src-tauri/`.
3. Keep the desktop files that `tauri.conf.json` names, and `icon.png`; delete `android/`, `ios/`, `64x64.png`, `StoreLogo.png` and the `Square*` files.

## Tray icons

The tray shows the app icon without its margin, and a dot for what goes on (`docs/spec/ui.md`, *Tray*): `tray.png` (nothing), `tray-red.png` (a run failed), `tray-yellow.png` (something waits for you) and `tray-green.png` (a run is running). To make them again:

1. Run `python tray.py` here. It writes `tray.svg` and `tray-<color>.svg` from `icon.svg`.
2. Render each SVG as a 64 × 64 PNG with a transparent background, as above (`--window-size=64,64`), under the same name.

The app embeds the PNGs (`src/tray.rs`).

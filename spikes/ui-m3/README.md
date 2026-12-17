# UI prototype: Material 3 Expressive in vanilla HTML, CSS and JS (2026-12-17)

Throwaway code. The question: can the desktop UI (ADR-010) get the Material 3 Expressive look without a framework? It is "option A" of step 9.

Laz chose this look and option A. The decisions it led to are in `docs/spec/ui.md`.

## Open

Open `index.html` in a browser; it needs no build and no server. Add `#light` or `#dark` to the address to pick a theme; without either, the OS decides.

The fonts and icons come from Google Fonts here. The app bundles them instead.

## What it shows

Mock data, and a small simulation of the daemon's events (what SSE would deliver):

- **Sidebar.** "Needs you", "Procedures" and "Recent runs"; below 760 px it becomes a drawer.
- **A live run:**
  - a shell step with live output and a moving wave;
  - an agent step that waits for an agent, is claimed, shows its plan for approval (Approve / Reject), then streams its `tool_called` rows with reported progress;
  - an `approval: before` gate, a skipped step (`when`), a notify step.
- **More runs and procedures:**
  - a human step with a choice (Approve / Skip), in a second run;
  - a failed run, a `run_skipped` record;
  - a procedure with validation errors.
- **Controls.** Cancel run, Replay demo (only in the prototype), the theme toggle.

## Results

| Check | Result |
| --- | --- |
| Tokens | M3 baseline colors as `--md-sys-color-*`, light and dark. Custom `--tb-color-success` and `--tb-color-attention` for green and yellow (ADR-010). |
| Motion | M3 Expressive springs (damping, stiffness) sampled into CSS `linear()` at load; `cubic-bezier` fallbacks |
| Wavy progress | A CSS mask with a repeating wave, animated by `mask-position`; the fill is a registered custom property `--p` (`@property`) |
| Shapes | The running "cookie" shape is an SVG path made in JS; buttons change their corner radius when pressed |
| Late view | Drawing a view from the current state turns transitions off for two frames, so nothing replays (ADR-010) |
| Reduced motion | Animations and transitions off; only colors and icons change |
| Widths | 1280, 700 and 400 px checked with headless Edge screenshots |
| Behaviour | An automatic scenario on a copy of the page clicked approve, reject, skip, cancel and replay: no JS errors, the expected states |
| Size | About 1200 lines: ~490 CSS, ~680 JS, half of the JS mock data and simulation |

Not checked: Safari / WKWebView (macOS) and WebKitGTK (Linux). `linear()`, `@property` and CSS masks are new enough that an old webview may lack them. The page still works then, with simpler motion.

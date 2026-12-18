// @ts-check
// The app's start: settings from the Rust side, the strings, the theme, the
// tray, then the workspace screen or the frame (docs/spec/ui.md).

import { messageOf } from "./connection.js";
import { snack } from "./dom.js";
import { loadStrings } from "./i18n.js";
import { applySprings } from "./springs.js";
import * as rust from "./tauri.js";
import { applyTheme } from "./theme.js";
import { TrayFeed } from "./tray.js";
import { trayNoteDialog } from "./views/dialogs.js";
import { missing, notWorkspace, welcome } from "./views/screens.js";
import { Shell } from "./views/shell.js";

async function boot() {
  applySprings(document.documentElement);
  const start = await rust.startup();
  await loadStrings(start.language);
  applyTheme(start.theme);

  const act = {
    pick: async () => {
      try {
        const dir = await rust.pickFolder();
        if (dir) show(await rust.openWorkspace(dir));
      } catch (e) {
        snack(messageOf(e));
      }
    },
    /** @param {string} dir */
    open: (dir) =>
      rust.openWorkspace(dir).then(show, (e) => snack(messageOf(e))),
    create: async () => show(await rust.initWorkspace()),
  };
  // The window in front: what fails now is seen, so the tray gets no red dot.
  const feed = new TrayFeed(rust.setTray, () => document.visibilityState === "visible" && document.hasFocus());
  window.addEventListener("focus", () => feed.update());
  window.addEventListener("blur", () => feed.update());
  document.addEventListener("visibilitychange", () => feed.update());
  // The tray's menu, with "Quit"; until it has one, closing the window quits.
  feed.update(null);

  const shell = new Shell({
    appVersion: start.app_version,
    theme: start.theme,
    closeToTray: start.close_to_tray,
    tray: start.tray,
    feed,
    note: start.problem,
    act,
  });
  rust.listen("tray-open", (/** @type {string} */ key) => shell.openFromTray(key));
  // The first close to the tray says so, then the window goes.
  rust.listen("close-hint", () => trayNoteDialog().then(() => rust.hideToTray()).catch((e) => snack(messageOf(e))));

  /** @param {Opened} opened */
  function show(opened) {
    if (opened.problem) snack(opened.problem);
    const ws = opened.workspace;
    if (ws.is_workspace) return shell.show(opened);
    shell.hide();
    if (!ws.exists) missing(ws, opened.recent, act);
    else notWorkspace(ws, opened.recent, act);
  }

  if (start.workspace) show({ workspace: start.workspace, recent: start.recent, problem: null });
  else welcome(start.recent, act);
  // Without the frame there is no bar for the note: a snackbar says it.
  if (start.problem && !start.workspace?.is_workspace) snack(start.problem);
}

boot().catch((e) => {
  // Not even the strings may have loaded: plain English.
  document.body.textContent = `Thymbra could not start: ${messageOf(e)}`;
});

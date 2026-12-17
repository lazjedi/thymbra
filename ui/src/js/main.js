// @ts-check
// The app's start: settings from the Rust side, the strings, the theme, then
// the workspace screen or the frame (docs/spec/ui.md).

import { messageOf } from "./connection.js";
import { snack } from "./dom.js";
import { loadStrings } from "./i18n.js";
import { applySprings } from "./springs.js";
import * as rust from "./tauri.js";
import { applyTheme } from "./theme.js";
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
  const shell = new Shell({ appVersion: start.app_version, theme: start.theme, note: start.problem, act });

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

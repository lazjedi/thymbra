// @ts-check
// The screens before a workspace is open (docs/spec/ui.md, Workspace):
// first launch, a folder that is not a workspace, and a folder that is gone.

import { $, brand, h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { messageOf } from "../connection.js";

/**
 * @typedef {object} ScreenActions
 * @property {() => void} pick "Open folder…"
 * @property {(dir: string) => void} open a recent workspace
 * @property {() => Promise<void>} create `thymbra init` for the open folder
 */

/**
 * Shows `card` instead of the app frame.
 * @param {HTMLElement} card
 */
function show(card) {
  $("#app").hidden = true;
  const screen = $("#screen");
  screen.replaceChildren(card);
  screen.hidden = false;
  const first = card.querySelector("button");
  if (first) first.focus();
}

/**
 * @param {WorkspaceInfo[]} recent
 * @param {ScreenActions} act
 * @param {string} [skip] a root to leave out
 */
function recentList(recent, act, skip) {
  const items = recent.filter((w) => w.root !== skip);
  if (!items.length) return null;
  return [
    h("h2", { class: "sec" }, t("screen.recent")),
    h(
      "ul",
      { class: "recent" },
      items.map((w) =>
        h(
          "li",
          {},
          h(
            "button",
            { class: "row-btn", disabled: !w.exists, onclick: () => act.open(w.root) },
            icon(w.exists ? "folder" : "folder_off"),
            h(
              "span",
              { class: "txt" },
              h("span", { class: "l1" }, w.name),
              h("span", { class: "l2" }, w.exists ? w.root : t("screen.recent_gone", { path: w.root })),
            ),
          ),
        ),
      ),
    ),
  ];
}

/** First launch. @param {WorkspaceInfo[]} recent @param {ScreenActions} act */
export function welcome(recent, act) {
  show(
    h(
      "main",
      { class: "screen-card" },
      brand(),
      h("h1", {}, t("welcome.title")),
      h("p", {}, t("welcome.text")),
      h(
        "div",
        { class: "actions" },
        h("button", { class: "btn filled", onclick: act.pick }, icon("folder_open"), t("action.open_folder")),
      ),
      recentList(recent, act),
    ),
  );
}

/** A folder that is gone. @param {WorkspaceInfo} ws @param {WorkspaceInfo[]} recent @param {ScreenActions} act */
export function missing(ws, recent, act) {
  show(
    h(
      "main",
      { class: "screen-card" },
      brand(),
      h("h1", {}, t("missing.title")),
      h("p", { class: "where" }, icon("folder_off"), ws.root),
      h("p", {}, t("missing.text")),
      h(
        "div",
        { class: "actions" },
        h("button", { class: "btn filled", onclick: act.pick }, icon("folder_open"), t("action.open_folder")),
      ),
      recentList(recent, act, ws.root),
    ),
  );
}

/** A folder without `thymbra.toml`. @param {WorkspaceInfo} ws @param {WorkspaceInfo[]} recent @param {ScreenActions} act */
export function notWorkspace(ws, recent, act) {
  show(
    h(
      "main",
      { class: "screen-card" },
      brand(),
      h("h1", {}, t("not_workspace.title")),
      h("p", { class: "where" }, icon("folder"), ws.root),
      h("p", {}, t("not_workspace.text")),
      h(
        "div",
        { class: "actions" },
        h(
          "button",
          { class: "btn filled", onclick: () => createDialog(ws, act.create) },
          icon("create_new_folder"),
          t("action.create_workspace"),
        ),
        h("button", { class: "btn outlined", onclick: act.pick }, icon("folder_open"), t("action.open_other")),
      ),
      recentList(recent, act, ws.root),
    ),
  );
}

/**
 * "Create workspace here": what `thymbra init` makes, then "Create".
 * @param {WorkspaceInfo} ws
 * @param {() => Promise<void>} create
 */
function createDialog(ws, create) {
  const dialog = /** @type {HTMLDialogElement} */ ($("#dialog"));
  const error = h("p", { class: "dialog-error", role: "alert", hidden: true });
  const cancel = h("button", { class: "btn text", onclick: () => dialog.close() }, t("action.cancel"));
  const ok = h("button", { class: "btn filled", onclick: run }, t("action.create"));
  async function run() {
    ok.disabled = cancel.disabled = true;
    error.hidden = true;
    try {
      await create();
      dialog.close();
    } catch (e) {
      error.replaceChildren(icon("error"), h("span", {}, messageOf(e)));
      error.hidden = false;
      ok.disabled = cancel.disabled = false;
    }
  }
  dialog.replaceChildren(
    h("h2", {}, t("create.title")),
    h("p", {}, t("create.text", { folder: ws.name })),
    h(
      "ul",
      {},
      h("li", {}, h("code", {}, "thymbra.toml"), " ", t("create.config")),
      h("li", {}, h("code", {}, "procedures/"), " ", t("create.procedures")),
      h("li", {}, h("code", {}, "runs/"), " ", t("create.runs")),
      h("li", {}, h("code", {}, "plugins/"), " ", t("create.plugins")),
      h("li", {}, h("code", {}, ".gitignore"), " ", t("create.gitignore", { line: ".thymbra/" })),
    ),
    h("p", {}, t("create.nothing_changed")),
    error,
    h("div", { class: "actions" }, cancel, ok),
  );
  dialog.showModal();
  ok.focus();
}

// @ts-check
// The plugins page (docs/spec/ui.md, Plugins), opened from the settings
// menu: the workspace's external plugins as cards that open, with their
// trust, manifest, who uses them and the steps waiting for them, and the
// built-in plugins. Its changes go through the CLI; it is drawn again
// whenever its data changes, and the focused button keeps its focus.

import { h, icon, inlineCode } from "../dom.js";
import { formatTime, t, tn } from "../i18n.js";
import { PASSED, canTrust, notPassed, startsOpen, trustLook } from "../plugins.js";

/**
 * @typedef {object} PluginsData
 * @property {PluginList | null} list `null` until the daemon answers
 * @property {string | null} error why it could not be read
 * @property {(id: string) => boolean | undefined} toggled whether the user opened (`true`) or closed (`false`) a card
 * @property {(id: string, open: boolean) => void} toggle
 * @property {() => void} install "Install plugin…"
 * @property {(p: PluginInfo) => void} trust
 * @property {(p: PluginInfo) => void} untrust
 * @property {(p: PluginInfo) => void} remove
 * @property {(p: PluginInfo) => void} openFolder
 * @property {(name: string) => void} setSecret a value for a secret the manifest asks for
 * @property {(path: string) => void} openProcedure
 * @property {(run: string, step: string) => void} openRun
 */

/**
 * Draws the plugins page into `root`.
 * @param {HTMLElement} root
 * @param {PluginsData} d
 */
export function paintPlugins(root, d) {
  const focused =
    document.activeElement instanceof HTMLElement && root.contains(document.activeElement)
      ? document.activeElement.dataset.key
      : undefined;
  const list = d.list;
  root.replaceChildren(
    h(
      "div",
      { class: "detail-inner plugins" },
      header(d),
      d.error && !list ? h("p", { class: "dialog-error", role: "alert" }, icon("error"), h("span", {}, d.error)) : null,
      list === null
        ? d.error
          ? null
          : h("p", { class: "muted" }, t("plugins.loading"))
        : list.plugins.length
          ? h("ul", { class: "plugin-list" }, list.plugins.map((p) => card(p, d)))
          : empty(d),
      list ? builtIn(list.built_in) : null,
    ),
  );
  if (focused) {
    const again = root.querySelector(`[data-key="${CSS.escape(focused)}"]`);
    if (again instanceof HTMLElement) again.focus({ preventScroll: true });
  }
}

/**
 * Scrolls the card of plugin `id` into view, after it was opened.
 * @param {HTMLElement} root
 * @param {string} id
 */
export function revealPlugin(root, id) {
  const li = root.querySelector(`li.plugin[data-id="${CSS.escape(id)}"]`);
  if (!(li instanceof HTMLElement)) return;
  li.scrollIntoView({ block: "start" });
  li.querySelector("button")?.focus({ preventScroll: true });
}

/** @param {PluginsData} d */
function header(d) {
  return h(
    "header",
    {},
    h("div", { class: "crumb" }, icon("settings"), h("span", {}, t("settings.heading"))),
    h("h1", {}, t("plugins.title")),
    h("p", { class: "lede" }, inlineCode(t("plugins.text"))),
    h(
      "div",
      { class: "actions" },
      h("button", { class: "btn filled", dataset: { key: "install" }, onclick: d.install }, icon("add"), t("action.install_plugin")),
    ),
  );
}

/** @param {PluginsData} d */
function empty(d) {
  return h(
    "div",
    { class: "note-card" },
    icon("extension"),
    h(
      "div",
      {},
      h("b", {}, t("plugins.empty")),
      h("p", {}, inlineCode(t("plugins.empty_text"))),
      h(
        "div",
        { class: "btn-row" },
        h("button", { class: "btn tonal", dataset: { key: "install-empty" }, onclick: d.install }, icon("add"), t("action.install_plugin")),
      ),
    ),
  );
}

/**
 * One plugin: a head that opens and closes it, and its panel.
 * @param {PluginInfo} p
 * @param {PluginsData} d
 */
function card(p, d) {
  const open = d.toggled(p.id) ?? startsOpen(p);
  const look = trustLook(p.trust);
  const panelId = `plugin-${p.id}`;
  const meta = [
    p.manifest ? h("span", { class: "mono" }, p.manifest.version) : null,
    h("span", { class: `badge-chip ${look.tone}` }, icon(look.sym), t(`plugins.trust.${p.trust}`)),
    p.waiting.length ? h("span", { class: "waits" }, icon("front_hand"), tn("plugins.waits", p.waiting.length)) : null,
  ];
  return h(
    "li",
    { class: `plugin${open ? " open" : ""}`, dataset: { id: p.id, trust: p.trust } },
    h(
      "button",
      {
        class: "head",
        "aria-controls": panelId,
        "aria-expanded": String(open),
        dataset: { key: `head-${p.id}` },
        // Opened in place, so the panel's spring plays; the page remembers it.
        onclick: (/** @type {MouseEvent} */ e) => {
          const head = /** @type {HTMLElement} */ (e.currentTarget);
          const li = /** @type {HTMLElement} */ (head.closest("li"));
          const now = !li.classList.contains("open");
          li.classList.toggle("open", now);
          head.setAttribute("aria-expanded", String(now));
          d.toggle(p.id, now);
        },
      },
      h("span", { class: "p-icon" }, icon("extension")),
      h("span", { class: "h-main" }, h("span", { class: "title mono" }, p.id), h("span", { class: "meta" }, meta)),
      icon("expand_more", "chev"),
    ),
    h(
      "div",
      { class: "panel", id: panelId, role: "region", "aria-label": p.id },
      h("div", {}, h("div", { class: "panel-in" }, panel(p, d))),
    ),
  );
}

/**
 * @param {PluginInfo} p
 * @param {PluginsData} d
 */
function panel(p, d) {
  const m = p.manifest;
  const missing = m ? notPassed(m) : [];
  return [
    p.trust === "broken"
      ? note("error", t("plugins.broken", { problem: p.problem ?? t("plugins.no_manifest") }), "error")
      : p.trust === "not_trusted"
        ? note("front_hand", t("plugins.not_trusted_text"), "wait")
        : p.trust === "changed"
          ? note("warning", t("plugins.changed_text"), "wait")
          : null,
    m ? manifestRows(p, m, d.setSecret) : null,
    missing.length ? note("info", t("plugins.not_passed", { list: missing.map((c) => `\`${c}\``).join(", ") })) : null,
    p.waiting.length ? waiting(p, d) : null,
    usedBy(p, d),
    h(
      "div",
      { class: "btn-row" },
      canTrust(p)
        ? h("button", { class: "btn filled", dataset: { key: `trust-${p.id}` }, onclick: () => d.trust(p) }, icon("check"), t("action.trust"))
        : null,
      p.trust === "trusted"
        ? h("button", { class: "btn outlined", dataset: { key: `untrust-${p.id}` }, onclick: () => d.untrust(p) }, icon("block"), t("action.untrust"))
        : null,
      h("button", { class: "btn text", dataset: { key: `folder-${p.id}` }, onclick: () => d.openFolder(p) }, icon("folder_open"), t("action.open_plugin_folder")),
      h("span", { class: "spacer" }),
      h("button", { class: "btn outlined danger", dataset: { key: `remove-${p.id}` }, onclick: () => d.remove(p) }, icon("delete"), t("action.remove")),
    ),
  ];
}

/**
 * What the manifest says: the command, the folder, the secrets and how the
 * capabilities are passed on. Also used by the install dialog.
 * @param {{path: string} | null} p `null` in the install dialog: not installed yet
 * @param {ManifestInfo} m
 * @param {(name: string) => void} [setSecret] offers "Set…" for a secret that is not set
 */
export function manifestRows(p, m, setSecret) {
  return h(
    "dl",
    { class: "kv" },
    h("dt", {}, t("plugins.version")),
    h("dd", {}, h("code", {}, m.version)),
    h("dt", {}, t("plugins.command")),
    h("dd", {}, h("code", {}, m.command.join(" "))),
    p ? [h("dt", {}, t("plugins.folder")), h("dd", {}, h("code", {}, p.path))] : null,
    h("dt", {}, t("plugins.secrets")),
    h(
      "dd",
      {},
      m.secrets.length
        ? h(
            "ul",
            { class: "plain" },
            m.secrets.map((s) =>
              h(
                "li",
                {},
                h("code", {}, s.name),
                s.env ? [" → ", h("code", {}, s.env)] : null,
                " ",
                h("span", { class: `badge-chip ${s.set ? "ok" : "wait"}` }, t(s.set ? "plugins.secret_set" : "plugins.secret_not_set")),
                !s.set && setSecret
                  ? h(
                      "button",
                      { class: "btn text small", dataset: { key: `secret-${s.name}` }, onclick: () => setSecret(s.name) },
                      t("action.set_secret"),
                    )
                  : null,
              ),
            ),
          )
        : h("span", { class: "muted" }, t("plugins.none")),
    ),
    h("dt", {}, t("plugins.passes")),
    h(
      "dd",
      {},
      h(
        "ul",
        { class: "plain" },
        PASSED.map((c) =>
          h(
            "li",
            {},
            h("span", { class: "cap" }, c),
            m.passes[c].length ? h("code", {}, m.passes[c].join(" ")) : h("span", { class: "muted" }, t("plugins.not_passed_short")),
          ),
        ),
      ),
    ),
  );
}

/**
 * Steps of open runs that wait for the plugin's trust: each opens its run.
 * @param {PluginInfo} p
 * @param {PluginsData} d
 */
function waiting(p, d) {
  return h(
    "div",
    { class: "p-sec" },
    h("h3", {}, t("plugins.waiting")),
    h(
      "div",
      { class: "rows" },
      p.waiting.map((w) =>
        h(
          "button",
          { class: "row-btn", dataset: { key: `wait-${w.run_id}-${w.step}` }, onclick: () => d.openRun(w.run_id, w.step) },
          icon("front_hand"),
          h(
            "span",
            { class: "txt" },
            h("span", { class: "l1" }, w.title),
            h("span", { class: "l2" }, w.since ? t("plugins.wait_line", { procedure: w.procedure_id, since: formatTime(w.since) }) : w.procedure_id),
          ),
        ),
      ),
    ),
  );
}

/**
 * The procedures that name the plugin: each opens its procedure.
 * @param {PluginInfo} p
 * @param {PluginsData} d
 */
function usedBy(p, d) {
  return h(
    "div",
    { class: "p-sec" },
    h("h3", {}, t("plugins.used_by")),
    p.used_by.length
      ? h(
          "div",
          { class: "rows" },
          p.used_by.map((u) =>
            h(
              "button",
              { class: "row-btn", dataset: { key: `use-${p.id}-${u.path}` }, onclick: () => d.openProcedure(u.path) },
              icon("description"),
              h("span", { class: "txt" }, h("span", { class: "l1" }, u.title), h("span", { class: "l2" }, useLine(u))),
            ),
          ),
        )
      : h("p", { class: "muted" }, t("plugins.unused")),
  );
}

/** "Steps: fetch, ask" or "Agent calls only". @param {PluginUse} u */
export function useLine(u) {
  return u.steps.length ? tn("plugins.steps", u.steps.length, { list: u.steps.join(", ") }) : t("plugins.calls_only");
}

/** @param {string[]} ids */
function builtIn(ids) {
  return [
    h("h2", { class: "sec" }, t("plugins.built_in")),
    h("p", { class: "muted" }, t("plugins.built_in_text")),
    h("div", { class: "chips" }, ids.map((id) => h("span", { class: "chip mono" }, id))),
  ];
}

/**
 * @param {string} sym
 * @param {string} text
 * @param {string} [tone] `wait` or `error`
 */
function note(sym, text, tone = "") {
  return h("p", { class: `hint ${tone}`.trim() }, icon(sym), h("span", {}, inlineCode(text)));
}

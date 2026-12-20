// @ts-check
// The secrets page (docs/spec/ui.md, Secrets), opened from the settings
// menu: the names this workspace uses without a value first, then the
// user's secrets, each with where its value is and who uses it here. Never a
// value. Its changes go through the CLI; it is drawn again whenever its data
// changes, and the focused button keeps its focus.

import { h, icon, inlineCode } from "../dom.js";
import { formatTime, t, tn } from "../i18n.js";

/**
 * @typedef {object} SecretsData
 * @property {SecretList | null} list `null` until the daemon answers
 * @property {string | null} error why it could not be read
 * @property {() => void} add "Add secret…"
 * @property {(name: string) => void} set a value for a name without one
 * @property {(s: SecretEntry) => void} replace
 * @property {(s: SecretEntry) => void} remove
 */

/**
 * Draws the secrets page into `root`.
 * @param {HTMLElement} root
 * @param {SecretsData} d
 */
export function paintSecrets(root, d) {
  const focused =
    document.activeElement instanceof HTMLElement && root.contains(document.activeElement)
      ? document.activeElement.dataset.key
      : undefined;
  const list = d.list;
  root.replaceChildren(
    h(
      "div",
      { class: "detail-inner secrets" },
      header(d),
      d.error && !list ? h("p", { class: "dialog-error", role: "alert" }, icon("error"), h("span", {}, d.error)) : null,
      list === null ? (d.error ? null : h("p", { class: "muted" }, t("secrets.loading"))) : body(list, d),
    ),
  );
  if (focused) {
    const again = root.querySelector(`[data-key="${CSS.escape(focused)}"]`);
    if (again instanceof HTMLElement) again.focus({ preventScroll: true });
  }
}

/** @param {SecretsData} d */
function header(d) {
  return h(
    "header",
    {},
    h("div", { class: "crumb" }, icon("settings"), h("span", {}, t("settings.heading"))),
    h("h1", {}, t("secrets.title")),
    h("p", { class: "lede" }, inlineCode(t("secrets.text"))),
    h(
      "div",
      { class: "actions" },
      h("button", { class: "btn filled", dataset: { key: "add" }, onclick: d.add }, icon("add"), t("action.add_secret")),
    ),
  );
}

/**
 * @param {SecretList} list
 * @param {SecretsData} d
 */
function body(list, d) {
  if (!list.secrets.length && !list.missing.length) {
    return h(
      "div",
      { class: "note-card" },
      icon("key"),
      h("div", {}, h("b", {}, t("secrets.empty")), h("p", {}, inlineCode(t("secrets.empty_text")))),
    );
  }
  return [
    list.missing.length
      ? [
          h("h2", { class: "sec" }, t("secrets.missing")),
          h("p", { class: "muted sec-note" }, t("secrets.missing_text")),
          h("ul", { class: "secret-list" }, list.missing.map((m) => missingRow(m, d))),
        ]
      : null,
    h("h2", { class: "sec" }, t("secrets.set")),
    list.secrets.length
      ? h("ul", { class: "secret-list" }, list.secrets.map((s) => setRow(s, d)))
      : h("p", { class: "muted" }, t("secrets.none_set")),
  ];
}

/**
 * A name the workspace uses that has no value.
 * @param {SecretNeed} m
 * @param {SecretsData} d
 */
function missingRow(m, d) {
  return h(
    "li",
    { class: "secret missing" },
    icon("key"),
    h("span", { class: "txt" }, h("span", { class: "l1 mono" }, m.name), h("span", { class: "l2" }, usesLine(m.used_by))),
    h(
      "span",
      { class: "row-actions" },
      h("button", { class: "btn tonal", dataset: { key: `set-${m.name}` }, onclick: () => d.set(m.name) }, t("action.set_secret")),
    ),
  );
}

/**
 * A secret that is set: where its value is, when it was set, who uses it.
 * @param {SecretEntry} s
 * @param {SecretsData} d
 */
function setRow(s, d) {
  const file = s.place === "file";
  return h(
    "li",
    { class: "secret" },
    icon("key"),
    h(
      "span",
      { class: "txt" },
      h(
        "span",
        { class: "l1" },
        h("span", { class: "mono" }, s.name),
        file ? h("span", { class: "badge-chip wait", title: t("secrets.file_hint") }, icon("warning"), t("secrets.in_file")) : null,
      ),
      h(
        "span",
        { class: "l2" },
        t("secrets.set_line", { when: formatTime(s.set_at) }),
        " · ",
        s.used_by.length ? usesLine(s.used_by) : t("secrets.unused"),
      ),
    ),
    h(
      "span",
      { class: "row-actions" },
      h("button", { class: "btn text", dataset: { key: `replace-${s.name}` }, onclick: () => d.replace(s) }, t("action.replace_secret")),
      h(
        "button",
        {
          class: "icon-btn danger",
          dataset: { key: `remove-${s.name}` },
          "aria-label": t("secrets.remove_label", { name: s.name }),
          title: t("action.remove"),
          onclick: () => d.remove(s),
        },
        icon("delete"),
      ),
    ),
  );
}

/**
 * "Deploy (step push) · plugin mailer · the webhook".
 * @param {SecretUse[]} uses
 */
export function usesLine(uses) {
  return uses.map(useText).join(" · ");
}

/** @param {SecretUse} u */
export function useText(u) {
  switch (u.kind) {
    case "procedure":
      return u.steps.length
        ? t("secrets.use_steps", { title: u.title, steps: tn("secrets.steps", u.steps.length, { list: u.steps.join(", ") }) })
        : t("secrets.use_calls", { title: u.title });
    case "plugin":
      return t("secrets.use_plugin", { id: u.id });
    case "webhook":
      return t("secrets.use_webhook");
  }
}

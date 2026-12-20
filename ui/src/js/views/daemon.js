// @ts-check
// The Daemon page (docs/spec/ui.md, Daemon page), opened from the settings
// menu or the daemon's chip in the top bar: whether this workspace's daemon
// runs, "Restart daemon", "Start at login" and its log (`views/daemonlog.js`,
// a section kept across draws). It reads
// `thymbra daemon status --json`, so it also works while the app is not
// connected; its changes go through the CLI. It is drawn again whenever its
// data changes, and the focused control keeps its focus.

import { daemonState } from "../daemon.js";
import { h, icon, inlineCode } from "../dom.js";
import { formatTime, t, tn } from "../i18n.js";

/**
 * @typedef {object} DaemonPageData
 * @property {DaemonReport | null} report `null` until the CLI answers
 * @property {string | null} error why it could not be read
 * @property {boolean} busy "Start at login" is being changed
 * @property {(on: boolean) => void} login "Start at login"
 * @property {(openRuns: number) => void} restart "Restart daemon"
 * @property {import("./daemonlog.js").LogView} log the Log section
 */

/**
 * Draws the Daemon page into `root`.
 * @param {HTMLElement} root
 * @param {DaemonPageData} d
 */
export function paintDaemonPage(root, d) {
  const focused =
    document.activeElement instanceof HTMLElement && root.contains(document.activeElement)
      ? document.activeElement.dataset.key
      : undefined;
  const r = d.report;
  d.log.save();
  root.replaceChildren(
    h(
      "div",
      { class: "detail-inner daemon-page" },
      h(
        "header",
        {},
        h("div", { class: "crumb" }, icon("settings"), h("span", {}, t("settings.heading"))),
        h("h1", {}, t("daemon_page.title")),
        h("p", { class: "lede" }, t("daemon_page.text")),
      ),
      d.error ? h("p", { class: "dialog-error", role: "alert" }, icon("error"), h("span", {}, d.error)) : null,
      r === null ? (d.error ? null : h("p", { class: "muted" }, t("daemon_page.loading"))) : [statePart(r, d), loginPart(r, d)],
      d.log.el,
    ),
  );
  d.log.restore();
  if (focused) {
    const again = root.querySelector(`[data-key="${CSS.escape(focused)}"]`);
    if (again instanceof HTMLElement) again.focus({ preventScroll: true });
  }
}

/**
 * Whether it runs, what it says about itself, and "Restart daemon".
 * @param {DaemonReport} r
 * @param {DaemonPageData} d
 */
function statePart(r, d) {
  const state = daemonState(r);
  const s = r.daemon;
  const facts = s
    ? [
        t("daemon_page.pid", { pid: String(s.pid), version: s.version }),
        t("daemon_page.since", { time: formatTime(s.started) }),
        s.http ? t("daemon_page.http", { http: s.http }) : t("daemon_page.no_http"),
        tn("daemon_page.open_runs", s.open_runs),
      ]
    : [];
  return h(
    "div",
    { class: "daemon-card" },
    h(
      "p",
      { class: "state" },
      h("span", { class: `dot ${state === "running" ? "" : state === "problem" ? "wait" : "off"}`.trim() }),
      h("span", {}, state === "problem" ? r.problem : t(`daemon_page.${state}`)),
    ),
    facts.length ? h("ul", { class: "facts" }, facts.map((f) => h("li", {}, f))) : null,
    s?.problems.length
      ? h(
          "ul",
          { class: "plain problems" },
          s.problems.map((p) => h("li", {}, icon("warning"), h("span", {}, p))),
        )
      : null,
    s
      ? h(
          "div",
          { class: "test-row" },
          h(
            "button",
            { class: "btn tonal", dataset: { key: "restart" }, onclick: () => d.restart(s.open_runs) },
            icon("restart_alt"),
            t("action.restart_daemon"),
          ),
        )
      : h("p", { class: "muted" }, t("daemon_page.not_running_note")),
  );
}

/**
 * The "Start at login" switch and where the daemon is registered.
 * @param {DaemonReport} r
 * @param {DaemonPageData} d
 */
function loginPart(r, d) {
  const on = r.starts_at_login !== null;
  const box = /** @type {HTMLInputElement} */ (
    h("input", {
      type: "checkbox",
      role: "switch",
      class: "switch",
      id: "daemon-login",
      dataset: { key: "login" },
      disabled: d.busy,
    })
  );
  box.checked = on;
  box.addEventListener("change", () => {
    // The page draws it again from what the CLI says once the change is done.
    box.checked = on;
    d.login(!on);
  });
  return [
    h("h2", { class: "sec" }, t("daemon_page.login")),
    h(
      "ul",
      { class: "secret-list notify-list" },
      h(
        "li",
        { class: "secret notify-row" },
        h(
          "label",
          { class: "txt", for: "daemon-login" },
          h("span", { class: "l1" }, t("daemon_page.login_switch")),
          h(
            "span",
            { class: "l2" },
            on ? t("daemon_page.login_on", { at: r.starts_at_login ?? "" }) : t("daemon_page.login_off"),
          ),
        ),
        box,
      ),
    ),
    h("p", { class: "muted sec-note always" }, icon("info"), h("span", {}, t("daemon_page.login_note"))),
    on && r.linger
      ? h("p", { class: "muted sec-note always" }, icon("info"), h("span", {}, inlineCode(t("daemon_page.linger"))))
      : null,
  ];
}

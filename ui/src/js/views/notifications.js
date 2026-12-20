// @ts-check
// The notifications page (docs/spec/ui.md, Notifications), opened from the
// settings menu: the user's OS notifications, for every workspace, and the
// workspace's webhook, read-only. The changes go through the CLI; the test
// messages through the daemon, which sends every notification. It is drawn
// again whenever its data changes, and the focused control keeps its focus.

import { EVENTS } from "../notifications.js";
import { h, icon, inlineCode } from "../dom.js";
import { t } from "../i18n.js";

/**
 * What a test message did: sent, or why not.
 * @typedef {{ ok: boolean, text: string }} TestResult
 */

/**
 * @typedef {object} NotificationsData
 * @property {NotificationSettings | null} settings `null` until the daemon answers
 * @property {string | null} error why they could not be read
 * @property {boolean} busy a change is running: the switches wait for it
 * @property {{ os: boolean, webhook: boolean }} testing a test message is on its way
 * @property {{ os: TestResult | null, webhook: TestResult | null }} tested the last test's result
 * @property {(on: boolean) => void} turn "OS notifications"
 * @property {(event: NotifyEvent, on: boolean) => void} setEvent
 * @property {(channel: "os" | "webhook") => void} test
 * @property {() => void} openConfig "Open thymbra.toml"
 */

/**
 * Draws the notifications page into `root`.
 * @param {HTMLElement} root
 * @param {NotificationsData} d
 */
export function paintNotifications(root, d) {
  const focused =
    document.activeElement instanceof HTMLElement && root.contains(document.activeElement)
      ? document.activeElement.dataset.key
      : undefined;
  const s = d.settings;
  root.replaceChildren(
    h(
      "div",
      { class: "detail-inner notifications" },
      h(
        "header",
        {},
        h("div", { class: "crumb" }, icon("settings"), h("span", {}, t("settings.heading"))),
        h("h1", {}, t("notifications.title")),
        h("p", { class: "lede" }, t("notifications.text")),
      ),
      d.error && !s ? h("p", { class: "dialog-error", role: "alert" }, icon("error"), h("span", {}, d.error)) : null,
      s === null ? (d.error ? null : h("p", { class: "muted" }, t("notifications.loading"))) : [osPart(s, d), webhookPart(s, d)],
    ),
  );
  if (focused) {
    const again = root.querySelector(`[data-key="${CSS.escape(focused)}"]`);
    if (again instanceof HTMLElement) again.focus({ preventScroll: true });
  }
}

/**
 * The main switch, one per run change, what always shows, and the test.
 * @param {NotificationSettings} s
 * @param {NotificationsData} d
 */
function osPart(s, d) {
  const on = s.os_notifications;
  // An invalid `settings.toml` is fixed by hand: the CLI does not write over it.
  const locked = d.busy || s.problem !== null;
  return [
    s.problem
      ? h("div", { class: "note-card wait problem" }, icon("warning"), h("p", {}, t("notifications.problem", { problem: s.problem })))
      : null,
    h(
      "ul",
      { class: "secret-list notify-list" },
      row("os", t("notifications.os"), t("notifications.os_hint"), on, locked, (v) => d.turn(v), "main"),
      EVENTS.map((e) =>
        row(
          `event-${e}`,
          t(`notifications.event.${e}`),
          null,
          s.notify_on.includes(e),
          locked || !on,
          (v) => d.setEvent(e, v),
          on ? "event" : "event faded",
        ),
      ),
    ),
    h("p", { class: "muted sec-note always" }, icon("info"), h("span", {}, t("notifications.always"))),
    h(
      "div",
      { class: "test-row" },
      h(
        "button",
        {
          class: "btn tonal",
          dataset: { key: "test-os" },
          disabled: !on || d.testing.os,
          onclick: () => d.test("os"),
        },
        icon("notifications"),
        t("action.test_notification"),
      ),
      on ? result(d.tested.os) : h("span", { class: "test-result" }, t("notifications.off_note")),
    ),
  ];
}

/**
 * One switch row. `key` keeps its focus when the page is drawn again.
 * @param {string} key
 * @param {string} label
 * @param {string | null} hint
 * @param {boolean} checked
 * @param {boolean} disabled
 * @param {(on: boolean) => void} change
 * @param {string} cls
 */
function row(key, label, hint, checked, disabled, change, cls) {
  const id = `notify-${key}`;
  const box = /** @type {HTMLInputElement} */ (
    h("input", { type: "checkbox", role: "switch", class: "switch", id, dataset: { key }, disabled })
  );
  box.checked = checked;
  box.addEventListener("change", () => change(box.checked));
  return h(
    "li",
    { class: `secret notify-row ${cls}` },
    h(
      "label",
      { class: "txt", for: id },
      h("span", { class: "l1" }, label),
      hint ? h("span", { class: "l2" }, hint) : null,
    ),
    box,
  );
}

/** @param {TestResult | null} r */
function result(r) {
  if (!r) return null;
  return h(
    "span",
    { class: `test-result${r.ok ? "" : " bad"}`, role: "status" },
    icon(r.ok ? "check" : "error"),
    h("span", {}, r.text),
  );
}

/**
 * The workspace's webhook, as the daemon uses it: never its URL.
 * @param {NotificationSettings} s
 * @param {NotificationsData} d
 */
function webhookPart(s, d) {
  const w = s.webhook;
  const open = h(
    "button",
    { class: "btn text", dataset: { key: "open-config" }, onclick: d.openConfig },
    icon("open_in_new"),
    t("action.open_config"),
  );
  if (!w) {
    return [
      h("h2", { class: "sec" }, t("notifications.webhook")),
      h("div", { class: "note-card" }, icon("info"), h("div", {}, h("p", {}, inlineCode(t("notifications.no_webhook"))), open)),
    ];
  }
  const facts = [
    w.url_secret
      ? inlineCode(t("notifications.webhook_url_secret", { name: w.url_secret }))
      : inlineCode(t("notifications.webhook_url_file")),
    w.secret ? inlineCode(t("notifications.webhook_token", { name: w.secret })) : null,
    w.events.length
      ? t("notifications.webhook_events", { events: w.events.map((e) => t(`notifications.short.${e}`)).join(", ") })
      : t("notifications.webhook_no_events"),
  ];
  return [
    h("h2", { class: "sec" }, t("notifications.webhook")),
    h(
      "div",
      { class: "webhook-card" },
      h("ul", { class: "facts" }, facts.filter((f) => f !== null).map((f) => h("li", {}, f))),
      h("p", { class: "muted" }, inlineCode(t("notifications.webhook_restart"))),
      h(
        "div",
        { class: "test-row" },
        h(
          "button",
          {
            class: "btn tonal",
            dataset: { key: "test-webhook" },
            disabled: d.testing.webhook,
            onclick: () => d.test("webhook"),
          },
          icon("notifications"),
          t("action.send_test"),
        ),
        open,
        result(d.tested.webhook),
      ),
    ),
  ];
}

// @ts-check
// The Daemon page's Log (docs/spec/ui.md, Daemon page): the daemon log's
// last lines in a box like a step's live output, the size on disk, "Keep up
// to" (the size limit), "Open log file" and "Clear log". The section is one
// element kept while the workspace is open: the page draws itself again
// often, and the box keeps its lines and where it was scrolled to. New
// lines are added at the end; the box follows them unless the user scrolled
// up.

import { keepChoices, sizeOf } from "../daemonlog.js";
import { h, icon } from "../dom.js";
import { formatLogTime, t } from "../i18n.js";
import { closeMenu, popup } from "./menu.js";

/** @typedef {import("../daemonlog.js").LogState} LogState */
/** @typedef {import("../daemonlog.js").LogLine} LogLine */

/**
 * @typedef {object} LogActions
 * @property {(mb: number) => void} keep "Keep up to"
 * @property {() => void} open "Open log file"
 * @property {() => void} clear "Clear log"
 * @property {() => void} more "Show more"
 */

export class LogView {
  /** @param {LogActions} actions */
  constructor(actions) {
    this.actions = actions;
    this.size = h("span", { class: "muted log-size" });
    this.keepButton = h(
      "button",
      {
        class: "filter",
        dataset: { key: "log-keep" },
        "aria-haspopup": "menu",
        "aria-expanded": "false",
        onclick: () => {
          if (closeMenu()) return;
          this.keepMenu();
        },
      },
      h("span", { class: "txt" }),
      icon("expand_more"),
    );
    this.openButton = h(
      "button",
      { class: "btn text small", dataset: { key: "log-open" }, onclick: () => actions.open() },
      icon("open_in_new"),
      t("action.open_log"),
    );
    this.clearButton = h(
      "button",
      { class: "btn text small danger", dataset: { key: "log-clear" }, onclick: () => actions.clear() },
      icon("delete"),
      t("action.clear_log"),
    );
    this.moreButton = h(
      "button",
      { class: "btn text small log-more", dataset: { key: "log-more" }, onclick: () => actions.more() },
      t("daemon_log.more"),
    );
    this.box = h("div", { class: "log daemon-lines", tabindex: "0", role: "log", "aria-label": t("daemon_log.title") });
    this.empty = h("p", { class: "muted" }, t("daemon_log.empty"));
    this.error = h("p", { class: "dialog-error", role: "alert", hidden: true });
    this.el = h(
      "section",
      { class: "daemon-log" },
      h(
        "div",
        { class: "log-top" },
        h("h2", { class: "sec" }, t("daemon_log.title")),
        this.size,
        h("div", { class: "log-actions" }, this.keepButton, this.openButton, this.clearButton),
      ),
      this.error,
      this.empty,
      this.box,
      h("p", { class: "muted sec-note always" }, icon("info"), h("span", {}, t("daemon_log.keep_note"))),
    );
    /** The `gen` and line count drawn. */
    this.drawn = { gen: -1, count: 0 };
    this.keepMb = 1;
    /** Where the box was scrolled to, while the page draws itself again. */
    this.saved = { atEnd: true, fromBottom: 0 };
  }

  /** Before the page takes the section out to draw itself again. */
  save() {
    this.saved = this.scroll();
  }

  /** After the page put it back: the box is scrolled as it was. */
  restore() {
    this.scrollTo(this.saved);
  }

  /**
   * Draws `state`, or `error` when the log could not be read.
   * @param {LogState} state
   * @param {string | null} error
   */
  paint(state, error) {
    this.error.hidden = !error;
    this.error.replaceChildren(icon("error"), h("span", {}, error ?? ""));
    const size = sizeOf(state.size);
    this.size.textContent = t("daemon_log.size", { n: size.n, unit: t(`unit.${size.unit}`) });
    this.keepMb = state.keepMb;
    const label = this.keepButton.querySelector(".txt");
    if (label) label.textContent = t("daemon_log.keep", { mb: state.keepMb });
    this.openButton.toggleAttribute("disabled", state.size === 0);
    this.clearButton.toggleAttribute("disabled", state.size === 0);
    this.empty.hidden = state.cursor === null || state.lines.length > 0;
    this.box.hidden = state.lines.length === 0;

    const where = this.scroll();
    const now = Date.now();
    if (this.drawn.gen !== state.gen) {
      // Replaced: drawn again, as far from the end as before ("Show more"
      // keeps the lines in view where they were).
      this.box.replaceChildren(
        ...(state.more ? [this.moreButton] : []),
        ...state.lines.map((l) => line(l, now, false)),
      );
      this.drawn = { gen: state.gen, count: state.lines.length };
      this.scrollTo(where);
      return;
    }
    const added = state.lines.slice(this.drawn.count);
    if (!added.length) return;
    for (const l of added) this.box.append(line(l, now, true));
    this.drawn.count = state.lines.length;
    if (where.atEnd) this.box.scrollTop = this.box.scrollHeight;
  }

  /** Whether the box shows its end, and how far from it it is scrolled. */
  scroll() {
    const b = this.box;
    const fromBottom = b.scrollHeight - b.scrollTop - b.clientHeight;
    return { atEnd: fromBottom < 24, fromBottom };
  }

  /** @param {{ atEnd: boolean, fromBottom: number }} where */
  scrollTo(where) {
    const b = this.box;
    b.scrollTop = where.atEnd ? b.scrollHeight : b.scrollHeight - b.clientHeight - where.fromBottom;
  }

  /** The menu of "Keep up to": the limits, one ticked. */
  keepMenu() {
    const items = keepChoices(this.keepMb).map((mb) =>
      h(
        "li",
        { role: "none" },
        h(
          "button",
          {
            class: "menu-item",
            role: "menuitemradio",
            "aria-checked": String(mb === this.keepMb),
            onclick: () => {
              closeMenu();
              if (mb !== this.keepMb) this.actions.keep(mb);
            },
          },
          mb === this.keepMb ? icon("check") : h("span", { class: "icon-space" }),
          h("span", { class: "txt" }, t("daemon_log.mb", { mb })),
        ),
      ),
    );
    popup(this.keepButton, h("ul", { class: "menu filter-menu", id: "menu", role: "menu" }, items));
  }
}

/**
 * One line: its local time (none for a message's next lines), then its
 * text as written.
 * @param {LogLine} l
 * @param {number} now
 * @param {boolean} fresh
 */
function line(l, now, fresh) {
  return h(
    "div",
    { class: `ln${fresh ? " new" : ""}` },
    h("span", { class: "lt" }, l.at === null ? "" : formatLogTime(l.at, now)),
    l.text,
  );
}

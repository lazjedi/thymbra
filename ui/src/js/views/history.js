// @ts-check
// The Runs page (docs/spec/ui.md, Runs): every run of the workspace, newest
// first, by day, with filters for the procedure, the status and the time.
// "All runs" in the sidebar opens it, and "Show all N runs" on a procedure
// page, filtered to that procedure. It reads the list the app already has
// from `GET /runs`, so it follows the runs live. It is drawn again whenever
// its data changes, and the focused control keeps its focus.

import { PAGE, RANGES, STATUSES, byDay, daysBefore, filterRuns, isClear, procedureChoices, withStatus } from "../history.js";
import { h, icon } from "../dom.js";
import { formatClock, formatDay, t, tn } from "../i18n.js";
import { made } from "../runs.js";
import { closeMenu, popup } from "./menu.js";
import { runLine } from "./procedure.js";
import { runButton } from "./sidebar.js";

/**
 * @typedef {object} HistoryData
 * @property {RunSummary[] | null} runs `null` until the daemon answers
 * @property {ProcedureInfo[]} procedures for the procedure filter's names
 * @property {import("../history.js").HistoryFilter} filter
 * @property {number} shown how many rows show
 * @property {number} now
 * @property {(f: import("../history.js").HistoryFilter) => void} setFilter
 * @property {() => void} more "Show more"
 * @property {(run: string) => void} openRun
 */

/**
 * Draws the Runs page into `root`.
 * @param {HTMLElement} root
 * @param {HistoryData} d
 */
export function paintHistory(root, d) {
  const focused =
    document.activeElement instanceof HTMLElement && root.contains(document.activeElement)
      ? document.activeElement.dataset.key
      : undefined;
  const kept = d.runs ? filterRuns(d.runs, d.filter, d.now) : null;
  root.replaceChildren(
    h(
      "div",
      { class: "detail-inner history" },
      h(
        "header",
        {},
        h("div", { class: "crumb" }, icon("history"), h("span", {}, t("history.crumb"))),
        h("h1", {}, t("history.title")),
        filters(d),
        kept ? h("p", { class: "muted total" }, tn("history.count", kept.length)) : null,
      ),
      kept === null ? h("p", { class: "muted" }, t("procedures.loading")) : body(kept, d),
    ),
  );
  if (focused) {
    const again = root.querySelector(`[data-key="${CSS.escape(focused)}"]`);
    if (again instanceof HTMLElement) again.focus({ preventScroll: true });
  }
}

/** The three filter buttons, each with its menu. @param {HistoryData} d */
function filters(d) {
  const f = d.filter;
  const choices = procedureChoices(d.procedures, d.runs ?? []);
  const procName = f.procedure === null ? t("history.any_procedure") : (choices.find((c) => c.id === f.procedure)?.name ?? f.procedure);
  const statusName =
    f.statuses.length === 0
      ? t("history.any_status")
      : f.statuses.length === 1
        ? t(`run.status.${f.statuses[0]}`)
        : tn("history.statuses", f.statuses.length);
  return h(
    "div",
    { class: "filters" },
    filterButton("procedure", procName, f.procedure !== null, (b) =>
      menu(b, [
        radio(t("history.any_procedure"), f.procedure === null, () => d.setFilter({ ...f, procedure: null })),
        choices.map((c) => radio(c.name, f.procedure === c.id, () => d.setFilter({ ...f, procedure: c.id }))),
      ]),
    ),
    filterButton("status", statusName, f.statuses.length > 0, (b) => statusMenu(b, d)),
    filterButton("range", t(`history.range.${f.range}`), f.range !== "all", (b) =>
      menu(
        b,
        RANGES.map((r) => radio(t(`history.range.${r}`), f.range === r, () => d.setFilter({ ...f, range: r }))),
      ),
    ),
  );
}

/**
 * @param {string} key
 * @param {string} label
 * @param {boolean} set the filter narrows the list
 * @param {(button: HTMLElement) => void} open
 */
function filterButton(key, label, set, open) {
  const b = h(
    "button",
    {
      class: `filter${set ? " set" : ""}`,
      dataset: { key: `filter-${key}` },
      "aria-haspopup": "menu",
      "aria-expanded": "false",
      onclick: () => {
        if (closeMenu()) return;
        open(b);
      },
    },
    h("span", { class: "txt" }, label),
    icon("expand_more"),
  );
  return b;
}

/**
 * @param {HTMLElement} anchor
 * @param {import("../dom.js").Child[]} items
 */
function menu(anchor, items) {
  popup(anchor, h("ul", { class: "menu filter-menu", id: "menu", role: "menu" }, items));
}

/**
 * One choice of a filter with one answer; a click closes the menu.
 * @param {string} label
 * @param {boolean} checked
 * @param {() => void} choose
 */
function radio(label, checked, choose) {
  return h(
    "li",
    { role: "none" },
    h(
      "button",
      {
        class: "menu-item",
        role: "menuitemradio",
        "aria-checked": String(checked),
        onclick: () => {
          closeMenu();
          choose();
        },
      },
      checked ? icon("check") : h("span", { class: "icon-space" }),
      h("span", { class: "txt" }, label),
    ),
  );
}

/**
 * The status filter: any status, or as many as the user ticks. The menu
 * stays open while they tick, and is drawn again for each change.
 * @param {HTMLElement} anchor
 * @param {HistoryData} d
 */
function statusMenu(anchor, d) {
  /** @type {RunStatus[]} */
  let chosen = d.filter.statuses;
  const list = h("ul", { class: "menu filter-menu", id: "menu", role: "menu" });
  const draw = () => {
    const any = h(
      "button",
      {
        class: "menu-item",
        role: "menuitemradio",
        "aria-checked": String(chosen.length === 0),
        onclick: () => {
          closeMenu();
          d.setFilter({ ...d.filter, statuses: [] });
        },
      },
      chosen.length === 0 ? icon("check") : h("span", { class: "icon-space" }),
      h("span", { class: "txt" }, t("history.any_status")),
    );
    list.replaceChildren(
      h("li", { role: "none" }, any),
      h("li", { class: "menu-sep", role: "separator" }),
      ...STATUSES.map((s) => {
        const on = chosen.includes(s);
        return h(
          "li",
          { role: "none" },
          h(
            "button",
            {
              class: "menu-item",
              role: "menuitemcheckbox",
              "aria-checked": String(on),
              dataset: { status: s },
              onclick: () => {
                chosen = withStatus(chosen, s, !on);
                d.setFilter({ ...d.filter, statuses: chosen });
                draw();
                const again = list.querySelector(`[data-status="${s}"]`);
                if (again instanceof HTMLElement) again.focus();
              },
            },
            h("span", { class: `box${on ? " on" : ""}`, "aria-hidden": "true" }, on ? icon("check") : null),
            h("span", { class: "txt" }, t(`run.status.${s}`)),
          ),
        );
      }),
    );
  };
  draw();
  popup(anchor, list);
}

/**
 * The rows, by day, and "Show more".
 * @param {RunSummary[]} kept
 * @param {HistoryData} d
 */
function body(kept, d) {
  if (!kept.length) {
    return h(
      "div",
      { class: "note-card" },
      icon("history"),
      h(
        "div",
        {},
        h("p", {}, t(d.runs?.length ? "history.none_kept" : "history.none")),
        isClear(d.filter)
          ? null
          : h(
              "button",
              {
                class: "btn text",
                dataset: { key: "clear" },
                onclick: () => d.setFilter({ procedure: null, statuses: [], range: "all" }),
              },
              t("action.clear_filters"),
            ),
      ),
    );
  }
  const shown = kept.slice(0, d.shown);
  return [
    byDay(shown).map(({ day, runs }) =>
      h(
        "section",
        { class: "day" },
        h("h2", { class: "sec" }, dayName(day, d.now)),
        h(
          "div",
          { class: "proc-runs" },
          runs.map((r) => {
            const at = new Date(made(r));
            return runButton(r, "row-btn", false, () => d.openRun(r.run_id), [
              r.title ?? r.procedure_id,
              `${formatClock(at.getHours(), at.getMinutes())} · ${runLine(r)}`,
            ]);
          }),
        ),
      ),
    ),
    kept.length > shown.length
      ? h(
          "div",
          { class: "more" },
          h(
            "button",
            { class: "btn tonal", dataset: { key: "more" }, onclick: d.more },
            tn("history.more", Math.min(kept.length - shown.length, PAGE)),
          ),
          h("span", { class: "muted" }, t("history.shown", { shown: String(shown.length), all: String(kept.length) })),
        )
      : null,
  ];
}

/** "Today", "Yesterday" or the date. @param {number} day @param {number} now */
function dayName(day, now) {
  const n = daysBefore(day, now);
  return n === 0 ? t("history.today") : n === 1 ? t("history.yesterday") : formatDay(day, now);
}

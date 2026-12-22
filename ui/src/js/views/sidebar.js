// @ts-check
// The sidebar (docs/spec/ui.md, Window): *Needs you*, *Procedures* (with
// the schedule in words) and *Recent runs*, with "All runs". It is drawn again whenever its data changes; the focused
// item keeps its focus.

import { h, icon } from "../dom.js";
import { formatTime, t, tn } from "../i18n.js";
import { needsYou, recentRuns, waitKey } from "../runs.js";
import { describe } from "../schedule.js";
import { stateIcon } from "./run.js";

/** @typedef {{ kind: "procedure", path: string } | { kind: "run", id: string } | { kind: "plugins" } | { kind: "secrets" } | { kind: "notifications" } | { kind: "daemon" } | { kind: "history" } | { kind: "approvals" } | { kind: "about" }} Selection */

/**
 * @typedef {object} SidebarData
 * @property {ProcedureInfo[] | null} procedures `null` until the first answer
 * @property {RunSummary[] | null} runs `null` until the first answer
 * @property {Selection | null} selected
 * @property {(path: string) => void} openProcedure
 * @property {(run: string, step: string | null) => void} openRun
 * @property {() => void} newProcedure
 * @property {() => void} openHistory "All runs": the Runs page
 */

/**
 * Draws the sidebar into `root`.
 * @param {HTMLElement} root
 * @param {SidebarData} d
 */
export function paintSidebar(root, d) {
  const focused = document.activeElement instanceof HTMLElement && root.contains(document.activeElement)
    ? document.activeElement.dataset.key
    : undefined;
  root.replaceChildren(needsSection(d), proceduresSection(d), runsSection(d));
  fog(root);
  if (focused) {
    const again = root.querySelector(`[data-key="${CSS.escape(focused)}"]`);
    if (again instanceof HTMLElement) again.focus({ preventScroll: true });
  }
}

/** @param {SidebarData} d */
function needsSection(d) {
  const needs = d.runs ? needsYou(d.runs) : [];
  const body = needs.length
    ? needs.map(({ run, wait }) => {
        const key = waitKey(wait.reason, wait.what);
        const sym = key === "needs_input" ? "front_hand" : key === "interrupted" ? "warning" : "pending";
        return h(
          "button",
          {
            class: "need",
            dataset: { key: `need:${run.run_id}:${wait.step ?? ""}` },
            onclick: () => {
              // A procedure approval opens the procedure, where its approval is.
              const path = d.procedures?.find((p) => p.id === run.procedure_id)?.path;
              if (wait.step === null && path) d.openProcedure(path);
              else d.openRun(run.run_id, wait.step);
            },
          },
          icon(sym, "fill"),
          h(
            "span",
            { class: "txt" },
            h("span", { class: "l1" }, wait.title),
            h(
              "span",
              { class: "l2" },
              // A procedure approval's title is the procedure's: not twice.
              wait.step === null
                ? `${formatTime(run.created ?? run.scheduled_for)} · ${t(`wait.${key}`)}`
                : `${run.title ?? run.procedure_id}, ${formatTime(run.created ?? run.scheduled_for)} · ${t(`wait.${key}`)}`,
            ),
          ),
        );
      })
    : h("p", { class: "empty" }, icon("check"), t(d.runs ? "needs.none" : "procedures.loading"));
  return h(
    "section",
    { class: "nav-sec" },
    h("h2", { class: "nav-h" }, t("needs.heading"), needs.length ? h("span", { class: "count" }, needs.length) : null),
    body,
  );
}

/** @param {SidebarData} d */
function proceduresSection(d) {
  const list = d.procedures;
  const body =
    list === null
      ? h("p", { class: "empty" }, t("procedures.loading"))
      : list.length === 0
        ? h("p", { class: "empty" }, icon("description"), t("procedures.none"))
        : list.map((p) => procedureItem(p, d));
  const add = h(
    "button",
    {
      class: "icon-btn small",
      dataset: { key: "new-procedure" },
      "aria-label": t("action.new_procedure"),
      title: t("action.new_procedure"),
      onclick: () => d.newProcedure(),
    },
    icon("add"),
  );
  return h("section", { class: "nav-sec" }, h("h2", { class: "nav-h" }, t("procedures.heading"), h("span", { class: "spacer" }), add), body);
}

/** @param {ProcedureInfo} p @param {SidebarData} d */
function procedureItem(p, d) {
  const errors = p.diagnostics.filter((x) => x.severity === "error").length;
  const [cls, sym, line2] =
    p.state === "invalid"
      ? ["invalid", "error", tn("procedures.invalid", errors)]
      : p.state === "needs_approval"
        ? ["waiting", "front_hand", t("procedures.needs_approval")]
        : p.schedule
          ? ["file", "schedule", describe(p.schedule) ?? p.schedule]
          : ["file", "description", t("procedures.manual")];
  const current = d.selected?.kind === "procedure" && d.selected.path === p.path;
  return h(
    "button",
    {
      class: "nav-item",
      dataset: { key: `procedure:${p.path}` },
      "aria-current": String(current),
      title: p.next_run && p.state === "ok" ? t("procedures.next", { when: formatTime(p.next_run) }) : null,
      onclick: () => d.openProcedure(p.path),
    },
    h("span", { class: `si ${cls}` }, icon(sym, cls === "invalid" || cls === "waiting" ? "fill" : "")),
    h("span", { class: "txt" }, h("span", { class: "l1" }, p.title ?? p.id ?? p.path), h("span", { class: "l2" }, line2)),
  );
}

/** @param {SidebarData} d */
function runsSection(d) {
  const runs = d.runs ? recentRuns(d.runs) : null;
  const body =
    runs === null
      ? h("p", { class: "empty" }, t("procedures.loading"))
      : runs.length === 0
        ? h("p", { class: "empty" }, icon("history"), t("runs.none"))
        : runs.map((r) => runItem(r, d));
  const all = h(
    "button",
    {
      class: "btn text small all-runs",
      dataset: { key: "all-runs" },
      "aria-current": String(d.selected?.kind === "history"),
      onclick: () => d.openHistory(),
    },
    t("action.all_runs"),
  );
  return h("section", { class: "nav-sec" }, h("h2", { class: "nav-h" }, t("runs.heading"), h("span", { class: "spacer" }), all), body);
}

/** @param {RunSummary} r @param {SidebarData} d */
function runItem(r, d) {
  return runButton(r, "nav-item", d.selected?.kind === "run" && d.selected.id === r.run_id, () => d.openRun(r.run_id, null), [
    r.title ?? r.procedure_id,
    `${formatTime(r.created ?? r.scheduled_for)} · ${t(`run.status.${r.status ?? "unreadable"}`)}`,
  ]);
}

/**
 * A run as a row: its state icon and two lines. The procedure view uses it too.
 * @param {RunSummary} r
 * @param {string} cls `nav-item` or `row-btn`
 * @param {boolean} current
 * @param {() => void} open
 * @param {[string, string]} text
 */
export function runButton(r, cls, current, open, [l1, l2]) {
  const status = r.status ?? "unreadable";
  const look = status === "pending" || status === "unreadable" ? "" : status;
  const wait = r.waiting.length ? "" : "needs_agent";
  return h(
    "button",
    { class: cls, dataset: { key: `run:${r.run_id}` }, "aria-current": String(current), onclick: open },
    h("span", { class: `si ${look || "file"}` }, stateIcon(look, wait) ?? icon("history")),
    h("span", { class: "txt" }, h("span", { class: "l1" }, l1), h("span", { class: "l2" }, l2)),
  );
}

/**
 * Shows the fog at the top or bottom of `root` while it can scroll that way.
 * @param {HTMLElement} root
 */
function fog(root) {
  root.classList.toggle("fog-top", root.scrollTop > 1);
  root.classList.toggle("fog-bottom", root.scrollTop + root.clientHeight < root.scrollHeight - 1);
}

/**
 * Keeps the fog of `root` right as it scrolls and changes size; a new list
 * sets it in `paintSidebar`.
 * @param {HTMLElement} root
 */
export function watchFog(root) {
  root.addEventListener("scroll", () => fog(root), { passive: true });
  new ResizeObserver(() => fog(root)).observe(root);
}

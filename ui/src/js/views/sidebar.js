// @ts-check
// The sidebar (docs/spec/ui.md, Window): *Needs you*, *Procedures* and
// *Recent runs*. It is drawn again whenever its data changes; the focused
// item keeps its focus.

import { h, icon } from "../dom.js";
import { formatTime, t, tn } from "../i18n.js";
import { needsYou, recentRuns, waitKey } from "../runs.js";
import { stateIcon } from "./run.js";

/** @typedef {{ kind: "procedure", path: string } | { kind: "run", id: string }} Selection */

/**
 * @typedef {object} SidebarData
 * @property {ProcedureInfo[] | null} procedures `null` until the first answer
 * @property {RunSummary[] | null} runs `null` until the first answer
 * @property {Selection | null} selected
 * @property {(path: string) => void} openProcedure
 * @property {(run: string, step: string | null) => void} openRun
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
              // A procedure approval opens the procedure (its approval comes with 9d-2).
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
              `${run.title ?? run.procedure_id}, ${formatTime(run.created ?? run.scheduled_for)} · ${t(`wait.${key}`)}`,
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
  return h("section", { class: "nav-sec" }, h("h2", { class: "nav-h" }, t("procedures.heading")), body);
}

/** @param {ProcedureInfo} p @param {SidebarData} d */
function procedureItem(p, d) {
  const errors = p.diagnostics.filter((x) => x.severity === "error").length;
  const [cls, sym, line2] =
    p.state === "invalid"
      ? ["invalid", "error", tn("procedures.invalid", errors)]
      : p.state === "needs_approval"
        ? ["waiting", "front_hand", t("procedures.needs_approval")]
        : p.next_run
          ? ["file", "schedule", t("procedures.next", { when: formatTime(p.next_run) })]
          : ["file", "description", t(p.schedule ? "procedures.scheduled" : "procedures.manual")];
  const current = d.selected?.kind === "procedure" && d.selected.path === p.path;
  return h(
    "button",
    { class: "nav-item", dataset: { key: `procedure:${p.path}` }, "aria-current": String(current), onclick: () => d.openProcedure(p.path) },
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
  return h("section", { class: "nav-sec" }, h("h2", { class: "nav-h" }, t("runs.heading")), body);
}

/** @param {RunSummary} r @param {SidebarData} d */
function runItem(r, d) {
  const status = r.status ?? "unreadable";
  const look = status === "pending" || status === "unreadable" ? "" : status;
  const current = d.selected?.kind === "run" && d.selected.id === r.run_id;
  const wait = r.waiting.length ? "" : "needs_agent";
  return h(
    "button",
    { class: "nav-item", dataset: { key: `run:${r.run_id}` }, "aria-current": String(current), onclick: () => d.openRun(r.run_id, null) },
    h("span", { class: `si ${look || "file"}` }, stateIcon(look, wait) ?? icon("history")),
    h(
      "span",
      { class: "txt" },
      h("span", { class: "l1" }, r.title ?? r.procedure_id),
      h("span", { class: "l2" }, `${formatTime(r.created ?? r.scheduled_for)} · ${t(`run.status.${status}`)}`),
    ),
  );
}

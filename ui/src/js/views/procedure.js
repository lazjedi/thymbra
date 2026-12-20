// @ts-check
// The procedure view (docs/spec/ui.md, Window): the file, its schedule in
// words, "Run now" and "Open in editor"; its approval, when it needs one;
// its errors; its inputs and the outline of its steps; and its runs. It is
// drawn again whenever its data changes; the focused button keeps its focus.

import { h, icon, inlineCode } from "../dom.js";
import { formatTime, t, tn } from "../i18n.js";
import { duration, newestFirst } from "../runs.js";
import { describe } from "../schedule.js";
import { execIcon, execName } from "./run.js";
import { runButton } from "./sidebar.js";

/** The view lists this many of the procedure's runs. */
const RUNS_SHOWN = 20;

/**
 * @typedef {object} ProcedureData
 * @property {ProcedureInfo} info from `GET /procedures`
 * @property {ProcedureDetail | null} detail from `GET /procedures/{id}`; `null` until it answers
 * @property {RunSummary[] | null} runs every run, as the sidebar has them
 * @property {boolean} starting "Run now" is on its way
 * @property {boolean} approving "Approve" is on its way
 * @property {() => void} openEditor
 * @property {() => void} runNow
 * @property {() => void} approve
 * @property {(run: string) => void} openRun
 * @property {() => void} showAll "Show all N runs": the Runs page, filtered to this procedure
 * @property {ProcedureApproval | null} approval its approval while it is in use (Approvals)
 * @property {(a: ProcedureApproval) => void} revoke "Revoke…"
 * @property {(names: string[]) => string[]} unsetSecrets those of `names` that have no value
 * @property {(name: string) => void} setSecret
 */

/**
 * Draws the procedure view into `root`.
 * @param {HTMLElement} root
 * @param {ProcedureData} d
 */
export function paintProcedure(root, d) {
  const focused =
    document.activeElement instanceof HTMLElement && root.contains(document.activeElement)
      ? document.activeElement.dataset.key
      : undefined;
  const p = d.info;
  const outline = d.detail?.outline ?? null;
  root.replaceChildren(
    h(
      "div",
      { class: "detail-inner proc" },
      header(d),
      p.state === "needs_approval" && outline ? approval(d, outline) : null,
      p.diagnostics.length ? diagnostics(p) : null,
      outline?.inputs.length ? inputs(outline.inputs) : null,
      outline ? steps(outline.steps) : null,
      runs(d),
    ),
  );
  if (focused) {
    const again = root.querySelector(`[data-key="${CSS.escape(focused)}"]`);
    if (again instanceof HTMLElement) again.focus({ preventScroll: true });
  }
}

/** @param {ProcedureData} d */
function header(d) {
  const p = d.info;
  const invalid = p.state === "invalid";
  // An invalid file's schedule is not known, so no chip claims one.
  const words = p.schedule ? describe(p.schedule) : null;
  const chips = invalid
    ? []
    : [
        h("span", { class: "chip" }, icon("schedule"), p.schedule ? (words ?? p.schedule) : t("detail.manual")),
        p.schedule && words
          ? h("span", { class: "chip mono", title: t("detail.expression") }, p.tz ? `${p.schedule} · ${p.tz}` : p.schedule)
          : p.tz
            ? h("span", { class: "chip mono" }, p.tz)
            : null,
        p.next_run ? h("span", { class: "chip" }, icon("event"), t("detail.next", { when: formatTime(p.next_run) })) : null,
      ];
  return h(
    "header",
    {},
    h("div", { class: "crumb" }, icon("description"), h("span", { class: "mono" }, p.path)),
    h("h1", {}, p.title ?? p.id ?? p.path),
    h("div", { class: "chips" }, chips),
    h(
      "div",
      { class: "actions" },
      // "Run now" needs the inputs, which come with the outline.
      invalid
        ? null
        : h(
            "button",
            {
              class: "btn filled",
              dataset: { key: "run-now" },
              disabled: d.starting || !d.detail?.outline,
              onclick: d.runNow,
            },
            icon("play_arrow"),
            t("action.run_now"),
          ),
      h("button", { class: "btn tonal", dataset: { key: "editor" }, onclick: d.openEditor }, icon("open_in_new"), t("action.open_in_editor")),
    ),
    approvedLine(d),
  );
}

/** "Approved Sun, Dec 14, 09:00 · Revoke…" (Approvals). @param {ProcedureData} d */
function approvedLine(d) {
  const a = d.approval;
  if (!a) return null;
  return h(
    "p",
    { class: "approved-line" },
    icon("verified_user"),
    h("span", {}, a.approved_at ? t("approvals.approved_at", { time: formatTime(a.approved_at) }) : t("approvals.approved")),
    h("button", { class: "btn text small", dataset: { key: "revoke" }, onclick: () => d.revoke(a) }, t("action.revoke_dots")),
  );
}

/**
 * What approving the procedure allows (ADR-004), and the button.
 * @param {ProcedureData} d
 * @param {ProcedureOutline} o
 */
function approval(d, o) {
  const c = o.capabilities;
  /** @type {[string, string[]][]} */
  const rows = [
    ["read", c.read],
    ["write", c.write],
    ["hosts", c.hosts],
    ["plugins", c.plugins],
    ["secrets", c.secrets],
  ];
  const unset = new Set(d.unsetSecrets(c.secrets));
  const shell = o.steps.some((s) => s.executor === "plugin:shell") || c.plugins.includes("shell");
  const agent = o.steps.some((s) => s.executor === "agent");
  return h(
    "section",
    { class: "card approve" },
    h("div", { class: "card-h" }, icon("pending", "fill"), h("span", {}, t("approve.title"))),
    h("p", {}, inlineCode(t("approve.text"))),
    h(
      "dl",
      { class: "kv" },
      rows
        .filter(([, list]) => list.length)
        .map(([k, list]) => [
          h("dt", {}, k),
          h(
            "dd",
            {},
            list.map((x, i) => [
              i ? " " : null,
              h("code", {}, x),
              // A secret without a value: its steps would fail.
              k === "secrets" && unset.has(x)
                ? [
                    " ",
                    h("span", { class: "badge-chip wait" }, t("plugins.secret_not_set")),
                    h("button", { class: "btn text small", dataset: { key: `secret-${x}` }, onclick: () => d.setSecret(x) }, t("action.set_secret")),
                  ]
                : null,
            ]),
          ),
        ]),
    ),
    shell ? note("warning", t("approve.shell")) : null,
    agent ? note("info", t("approve.agent")) : null,
    h(
      "div",
      { class: "btn-row" },
      h(
        "button",
        { class: "btn filled", dataset: { key: "approve" }, disabled: d.approving, onclick: d.approve },
        icon("check"),
        t("action.approve"),
      ),
    ),
  );
}

/** @param {string} sym @param {string} text */
function note(sym, text) {
  return h("p", { class: "hint" }, icon(sym), h("span", {}, inlineCode(text)));
}

/** @param {ProcedureInfo} p */
function diagnostics(p) {
  const invalid = p.state === "invalid";
  return [
    h(
      "div",
      { class: `banner ${invalid ? "" : "warn"}`.trim(), role: invalid ? "alert" : null },
      icon(invalid ? "error" : "warning", "fill"),
      h("div", {}, h("b", {}, t(invalid ? "detail.invalid" : "detail.warnings")), invalid ? h("p", {}, t("detail.paused")) : null),
    ),
    h("ul", { class: "errs" }, p.diagnostics.map(diagnostic)),
  ];
}

/**
 * One error or warning: its line, then what is wrong and how to fix it.
 * @param {DiagnosticInfo} d
 */
function diagnostic(d) {
  return h(
    "li",
    { class: d.severity },
    h("span", { class: "loc" }, d.line === null ? "" : t("detail.line", { line: d.line })),
    h("span", {}, d.field ? h("span", { class: "mono" }, `${d.field}: `) : null, inlineCode(d.message)),
    d.hint ? h("span", { class: "hint muted" }, inlineCode(d.hint)) : null,
  );
}

/** @param {InputOutline[]} list */
function inputs(list) {
  return [
    h("h2", { class: "sec" }, t("detail.inputs")),
    h(
      "dl",
      { class: "kv inputs" },
      list.map((i) => [
        h("dt", { class: "mono" }, i.name),
        h(
          "dd",
          {},
          h("span", { class: "muted" }, t(`start.type.${i.type}`)),
          " · ",
          i.default === null ? t("start.required") : [t("detail.default"), " ", h("code", {}, JSON.stringify(i.default))],
        ),
      ]),
    ),
  ];
}

/** The outline: each step with its executor and flags. @param {StepOutline[]} list */
function steps(list) {
  const body = list.length
    ? h("ol", { class: "outline" }, list.map(outlineStep))
    : h("p", { class: "muted" }, inlineCode(t("detail.no_steps")));
  return [h("h2", { class: "sec" }, t("detail.steps")), body];
}

/** @param {StepOutline} s @param {number} i */
function outlineStep(s, i) {
  return h(
    "li",
    {},
    h("span", { class: "idx" }, String(i + 1)),
    h(
      "span",
      {},
      h("span", { class: "l1" }, s.title),
      h(
        "span",
        { class: "tags" },
        h("code", {}, s.id),
        s.approval !== "none" ? h("code", {}, `approval: ${s.approval}`) : null,
        s.when ? h("code", {}, `when: ${s.when}`) : null,
        s.secrets.length ? h("code", {}, `secrets: ${s.secrets.join(", ")}`) : null,
        s.on_failure === "continue" ? h("code", {}, "on_failure: continue") : null,
        s.choice?.length ? h("code", {}, `choice: ${s.choice.join(", ")}`) : null,
      ),
    ),
    h("span", { class: "exec" }, icon(execIcon(s.executor)), execName(s.executor)),
  );
}

/** The procedure's runs, newest first. @param {ProcedureData} d */
function runs(d) {
  const id = d.info.id;
  const all = id && d.runs ? d.runs.filter((r) => r.procedure_id === id).sort(newestFirst) : [];
  const shown = all.slice(0, RUNS_SHOWN);
  return [
    h("h2", { class: "sec" }, t("detail.runs")),
    d.runs === null
      ? h("p", { class: "muted" }, t("procedures.loading"))
      : shown.length
        ? h(
            "div",
            { class: "proc-runs" },
            shown.map((r) => runButton(r, "row-btn", false, () => d.openRun(r.run_id), [formatTime(r.created ?? r.scheduled_for), runLine(r)])),
          )
        : h("p", { class: "muted" }, t("detail.no_runs")),
    all.length > shown.length
      ? h(
          "button",
          { class: "btn text all-runs", dataset: { key: "all-runs" }, onclick: d.showAll },
          icon("history"),
          tn("detail.all_runs", all.length),
        )
      : null,
  ];
}

/** "Succeeded · Manual · 12s"; the Runs page uses it too. @param {RunSummary} r */
export function runLine(r) {
  const parts = [t(`run.status.${r.status ?? "unreadable"}`), t(`run.trigger.${r.trigger}`)];
  if (r.started_at && r.ended_at) parts.push(duration(Date.parse(r.ended_at) - Date.parse(r.started_at)));
  return parts.join(" · ");
}

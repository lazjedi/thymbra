// @ts-check
// The Approvals page (docs/spec/ui.md, Approvals), opened from the settings
// menu: this workspace's procedure approvals and stored `plan_approval:
// once` plans (ADR-004), which live in the user config folder, each with
// whether it is in use. It reads `thymbra approvals --json` and takes one
// back with `thymbra approvals revoke`. It is drawn again whenever its data
// changes, and the focused button keeps its focus.

import { h, icon, inlineCode } from "../dom.js";
import { formatTime, t } from "../i18n.js";
import { planCard } from "./run.js";

/**
 * @typedef {object} ApprovalsData
 * @property {ApprovalList | null} list `null` until the CLI answers
 * @property {string | null} error why it could not be read
 * @property {(a: ProcedureApproval) => void} revoke
 * @property {(p: StoredPlan) => void} forget
 * @property {(procedure: string) => void} openProcedure
 */

/**
 * Draws the Approvals page into `root`.
 * @param {HTMLElement} root
 * @param {ApprovalsData} d
 */
export function paintApprovals(root, d) {
  const focused =
    document.activeElement instanceof HTMLElement && root.contains(document.activeElement)
      ? document.activeElement.dataset.key
      : undefined;
  const l = d.list;
  root.replaceChildren(
    h(
      "div",
      { class: "detail-inner approvals" },
      h(
        "header",
        {},
        h("div", { class: "crumb" }, icon("settings"), h("span", {}, t("settings.heading"))),
        h("h1", {}, t("approvals.title")),
        h("p", { class: "lede" }, t("approvals.text")),
      ),
      d.error ? h("p", { class: "dialog-error", role: "alert" }, icon("error"), h("span", {}, d.error)) : null,
      l === null ? (d.error ? null : h("p", { class: "muted" }, t("approvals.loading"))) : body(l, d),
    ),
  );
  if (focused) {
    const again = root.querySelector(`[data-key="${CSS.escape(focused)}"]`);
    if (again instanceof HTMLElement) again.focus({ preventScroll: true });
  }
}

/** @param {ApprovalList} l @param {ApprovalsData} d */
function body(l, d) {
  if (!l.procedures.length && !l.plans.length) {
    return h(
      "div",
      { class: "note-card" },
      icon("verified_user"),
      h("div", {}, h("b", {}, t("approvals.empty")), h("p", {}, inlineCode(t("approvals.empty_text")))),
    );
  }
  return [
    h("h2", { class: "sec" }, t("approvals.procedures")),
    l.procedures.length
      ? h("ul", { class: "secret-list" }, l.procedures.map((a) => procedureRow(a, d)))
      : h("p", { class: "muted" }, t("approvals.no_procedures")),
    h("h2", { class: "sec" }, t("approvals.plans")),
    h("p", { class: "muted sec-note" }, inlineCode(t("approvals.plans_text"))),
    l.plans.length
      ? h("ul", { class: "plan-list" }, l.plans.map((p) => planRow(p, d)))
      : h("p", { class: "muted" }, t("approvals.no_plans")),
  ];
}

/** @param {ProcedureApproval} a @param {ApprovalsData} d */
function procedureRow(a, d) {
  const used = a.state === "approved";
  const when = a.approved_at ? t("approvals.approved_at", { time: formatTime(a.approved_at) }) : "";
  const name = a.title ?? a.procedure;
  return h(
    "li",
    { class: `secret${used ? "" : " unused"}` },
    icon(used ? "verified_user" : "history"),
    h(
      "div",
      { class: "txt" },
      h(
        "span",
        { class: "l1" },
        a.title
          ? h(
              "button",
              { class: "link", dataset: { key: `open:${a.procedure}` }, onclick: () => d.openProcedure(a.procedure) },
              name,
            )
          : h("span", { class: "mono" }, name),
        used ? null : h("span", { class: "badge-chip wait" }, t(`approvals.state.${a.state}`)),
      ),
      h("span", { class: "l2" }, used ? when : `${when} · ${t(`approvals.state_note.${a.state}`)}`),
    ),
    h(
      "div",
      { class: "row-actions" },
      h(
        "button",
        { class: `btn ${used || a.state === "invalid" ? "outlined danger" : "text"}`, dataset: { key: `revoke:${a.procedure}` }, onclick: () => d.revoke(a) },
        used || a.state === "invalid" ? t("action.revoke") : t("action.forget"),
      ),
    ),
  );
}

/** @param {StoredPlan} p @param {ApprovalsData} d */
function planRow(p, d) {
  const where = `${p.title ?? p.procedure} › ${p.step_title ?? p.step}`;
  return h(
    "li",
    { class: `plan-row${p.in_use ? "" : " unused"}` },
    h(
      "div",
      { class: "plan-head" },
      h(
        "div",
        { class: "txt" },
        h("span", { class: "l1" }, where, p.in_use ? null : h("span", { class: "badge-chip wait" }, t("approvals.not_in_use"))),
        h(
          "span",
          { class: "l2" },
          t("approvals.approved_at", { time: formatTime(p.approved_at) }),
          p.in_use ? null : ` · ${t("approvals.not_in_use_note")}`,
        ),
      ),
      h(
        "button",
        { class: `btn ${p.in_use ? "outlined danger" : "text"}`, dataset: { key: `forget:${p.procedure}/${p.step}` }, onclick: () => d.forget(p) },
        t("action.forget"),
      ),
    ),
    planCard(p.plan, t("approvals.plan_heading", { step: p.step }), false),
  );
}

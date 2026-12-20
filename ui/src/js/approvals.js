// @ts-check
// The Approvals page's data logic, without the DOM (docs/spec/ui.md,
// Approvals): which entries are in use, so that taking them back asks
// first, and the runs revoking a procedure's approval cancels.

/**
 * The runs of `procedure` that revoking its approval cancels: those that run
 * or wait under it. A pending run, and one that waits for a new approval,
 * wait for one after it as well.
 * @param {RunSummary[]} runs
 * @param {string} procedure
 * @returns {RunSummary[]}
 */
export function openRunsOf(runs, procedure) {
  return runs.filter(
    (r) =>
      r.procedure_id === procedure &&
      (r.status === "running" || r.status === "waiting") &&
      !r.waiting.some((w) => w.step === null),
  );
}

/**
 * Whether taking `a` back asks first: while it approves runs (or will again,
 * once its file is fixed), or when it would cancel runs. An unused one with
 * no open runs goes without asking.
 * @param {ProcedureApproval} a
 * @param {RunSummary[]} runs
 */
export function revokeAsks(a, runs) {
  return a.state === "approved" || a.state === "invalid" || openRunsOf(runs, a.procedure).length > 0;
}

/**
 * The approval of procedure `id` while it is in use, for the procedure
 * page's "Approved … · Revoke…".
 * @param {ApprovalList | null} list
 * @param {string | null} id
 * @returns {ProcedureApproval | null}
 */
export function approvalOf(list, id) {
  return list?.procedures.find((a) => a.procedure === id && a.state === "approved") ?? null;
}

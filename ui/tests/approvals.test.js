// @ts-check
import { test } from "node:test";
import assert from "node:assert/strict";

import { approvalOf, openRunsOf, revokeAsks } from "../src/js/approvals.js";

/** @param {Partial<RunSummary>} o @returns {RunSummary} */
function run(o) {
  return {
    run_id: "01A",
    procedure_id: "gate",
    trigger: "manual",
    scheduled_for: "2026-12-20T09:00:00Z",
    created: null,
    status: "waiting",
    path: "runs/x.md",
    title: "Gate",
    started_at: null,
    ended_at: null,
    waiting: [],
    ...o,
  };
}

/** @param {ApprovalState} state @param {string} [procedure] @returns {ProcedureApproval} */
const approval = (state, procedure = "gate") => ({ procedure, title: null, approved_at: "2026-12-20T09:00:00Z", state });

test("revoking cancels the procedure's runs under the approval, only those", () => {
  const forApproval = { step: null, title: "Gate", reason: "needs_approval", what: "procedure", since: null };
  const runs = [
    run({ run_id: "01A" }),
    run({ run_id: "01B", status: "succeeded" }),
    run({ run_id: "01C", procedure_id: "other" }),
    run({ run_id: "01D", status: "running" }),
    // These wait for an approval after it as well.
    run({ run_id: "01E", status: "pending" }),
    run({ run_id: "01F", waiting: [/** @type {WaitingInfo} */ (forApproval)] }),
  ];
  assert.deepEqual(
    openRunsOf(runs, "gate").map((r) => r.run_id),
    ["01A", "01D"],
  );
});

test("an approval in use asks before it goes; an unused one only when it cancels runs", () => {
  assert.equal(revokeAsks(approval("approved"), []), true);
  assert.equal(revokeAsks(approval("invalid"), []), true);
  assert.equal(revokeAsks(approval("outdated"), []), false);
  assert.equal(revokeAsks(approval("gone"), []), false);
  assert.equal(revokeAsks(approval("gone"), [run({})]), true);
  assert.equal(revokeAsks(approval("gone"), [run({ status: "failed" })]), false);
});

test("the procedure page shows an approval only while it is in use", () => {
  /** @type {ApprovalList} */
  const list = { procedures: [approval("approved"), approval("outdated", "old")], plans: [] };
  assert.equal(approvalOf(list, "gate")?.state, "approved");
  assert.equal(approvalOf(list, "old"), null);
  assert.equal(approvalOf(list, null), null);
  assert.equal(approvalOf(null, "gate"), null);
});

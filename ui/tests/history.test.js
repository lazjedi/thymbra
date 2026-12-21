// @ts-check
import { test } from "node:test";
import assert from "node:assert/strict";

import { byDay, daysBefore, filterRuns, procedureChoices, queryOf, since, startFilter, startOfDay, withStatus } from "../src/js/history.js";

/** @param {Partial<RunSummary>} o @returns {RunSummary} */
function run(o) {
  return {
    run_id: "01A",
    procedure_id: "backup",
    trigger: "manual",
    scheduled_for: "2026-12-20T09:00:00Z",
    created: null,
    status: "succeeded",
    path: "runs/x.md",
    title: "Backup",
    started_at: null,
    ended_at: null,
    waiting: [],
    ...o,
  };
}

/** A local time, so the tests mean the same in every time zone. */
const at = (/** @type {number[]} */ ...p) => new Date(p[0], p[1] - 1, p[2], p[3] ?? 0, p[4] ?? 0).getTime();
const iso = (/** @type {number} */ ms) => new Date(ms).toISOString();

test("the page starts with the last 7 days of every procedure and status", () => {
  assert.deepEqual(startFilter(), { procedure: null, statuses: [], range: "7d" });
});

test("today starts at the local midnight; the others count back from now", () => {
  const now = at(2026, 12, 20, 15, 30);
  assert.equal(since("today", now), at(2026, 12, 20));
  assert.equal(since("7d", now), now - 7 * 864e5);
  assert.equal(since("30d", now), now - 30 * 864e5);
  assert.equal(since("all", now), null);
});

test("the filters keep the runs of a procedure, in the statuses, in the time, newest first", () => {
  const now = at(2026, 12, 20, 15, 0);
  const runs = [
    run({ run_id: "01A", created: iso(at(2026, 12, 20, 9, 0)) }),
    run({ run_id: "01B", created: iso(at(2026, 12, 20, 10, 0)), status: "failed" }),
    run({ run_id: "01C", created: iso(at(2026, 12, 1, 10, 0)), status: "failed" }),
    run({ run_id: "01D", created: iso(at(2026, 12, 20, 11, 0)), procedure_id: "digest" }),
    run({ run_id: "01E", created: iso(at(2026, 12, 20, 12, 0)), status: null }),
  ];
  const ids = (/** @type {RunSummary[]} */ l) => l.map((r) => r.run_id);
  assert.deepEqual(ids(filterRuns(runs, { procedure: null, statuses: [], range: "all" }, now)), ["01E", "01D", "01B", "01A", "01C"]);
  assert.deepEqual(ids(filterRuns(runs, { procedure: "backup", statuses: [], range: "7d" }, now)), ["01E", "01B", "01A"]);
  // A run that cannot be read has no status to match.
  assert.deepEqual(ids(filterRuns(runs, { procedure: null, statuses: ["failed", "succeeded"], range: "all" }, now)), ["01D", "01B", "01A", "01C"]);
  assert.deepEqual(ids(filterRuns(runs, { procedure: null, statuses: ["failed"], range: "today" }, now)), ["01B"]);
});

test("the filters become the query for GET /runs", () => {
  const now = at(2026, 12, 20, 15, 0);
  assert.deepEqual(queryOf({ procedure: null, statuses: [], range: "all" }, now), {
    procedure: undefined,
    statuses: undefined,
    since: undefined,
  });
  assert.deepEqual(queryOf({ procedure: "backup", statuses: ["failed"], range: "today" }, now), {
    procedure: "backup",
    statuses: ["failed"],
    since: new Date(at(2026, 12, 20, 0, 0)).toISOString(),
  });
});

test("a run without `created` counts from its scheduled time", () => {
  const now = at(2026, 12, 20, 15, 0);
  const runs = [run({ run_id: "01A", scheduled_for: iso(at(2026, 12, 1, 9, 0)) })];
  assert.equal(filterRuns(runs, { procedure: null, statuses: [], range: "7d" }, now).length, 0);
});

test("runs fall on local days, newest first", () => {
  const runs = [
    run({ run_id: "01C", created: iso(at(2026, 12, 20, 9, 0)) }),
    run({ run_id: "01B", created: iso(at(2026, 12, 20, 0, 5)) }),
    run({ run_id: "01A", created: iso(at(2026, 12, 19, 23, 55)) }),
  ];
  const days = byDay(runs);
  assert.deepEqual(
    days.map((d) => [d.day, d.runs.map((r) => r.run_id)]),
    [
      [at(2026, 12, 20), ["01C", "01B"]],
      [at(2026, 12, 19), ["01A"]],
    ],
  );
  const now = at(2026, 12, 20, 15, 0);
  assert.equal(daysBefore(days[0].day, now), 0);
  assert.equal(daysBefore(days[1].day, now), 1);
  assert.equal(daysBefore(startOfDay(at(2026, 3, 1)), at(2026, 4, 1, 12, 0)), 31);
});

test("statuses are turned on and off in their order", () => {
  assert.deepEqual(withStatus(["failed"], "succeeded", true), ["succeeded", "failed"]);
  assert.deepEqual(withStatus(["succeeded", "failed"], "succeeded", false), ["failed"]);
  assert.deepEqual(withStatus(["failed"], "failed", true), ["failed"]);
});

test("the procedure choices include procedures that are gone but have runs", () => {
  /** @type {ProcedureInfo[]} */
  const procedures = [
    { id: "backup", title: "Backup", path: "procedures/backup.md", state: "ok", schedule: null, tz: null, next_run: null, diagnostics: [] },
    { id: null, title: null, path: "procedures/broken.md", state: "invalid", schedule: null, tz: null, next_run: null, diagnostics: [] },
  ];
  const withRuns = [
    { id: "backup", title: "Backup then" },
    { id: "gone", title: null },
    { id: "old", title: "Archive" },
  ];
  assert.deepEqual(procedureChoices(procedures, withRuns), [
    { id: "old", name: "Archive" },
    { id: "backup", name: "Backup" },
    { id: "gone", name: "gone" },
  ]);
});

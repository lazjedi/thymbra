// @ts-check
import { test } from "node:test";
import assert from "node:assert/strict";

import { RunList, windowOf } from "../src/js/runlist.js";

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

/**
 * A daemon with `runs` (newest first) that answers when told to.
 * @param {RunSummary[]} runs
 */
function daemon(runs) {
  /** @type {{ q: any, answer: () => void }[]} */
  const asked = [];
  /** @type {import("../src/js/runlist.js").ReadRuns} */
  const read = (q) =>
    new Promise((resolve) => {
      asked.push({
        q,
        answer: () => {
          const kept = runs.filter((r) => q.procedure === undefined || r.procedure_id === q.procedure);
          const from = q.before ? kept.findIndex((r) => r.run_id === q.before) + 1 : 0;
          const page = kept.slice(from, from + q.limit);
          const last = page.at(-1);
          resolve({
            runs: page,
            total: kept.length,
            next: last && from + q.limit < kept.length ? last.run_id : null,
            procedures: [],
          });
        },
      });
    });
  return { read, asked, runs };
}

const settle = () => new Promise((r) => setTimeout(r, 0));
const ids = (/** @type {RunList} */ l) => (l.runs ?? []).map((r) => r.run_id);

test("a list reads its first page, then the next ones", async () => {
  const d = daemon([run({ run_id: "03" }), run({ run_id: "02" }), run({ run_id: "01" })]);
  let changes = 0;
  const list = new RunList(d.read, () => changes++);
  list.set({ procedure: "backup" }, 2);
  assert.equal(list.runs, null);
  d.asked[0].answer();
  await settle();
  assert.deepEqual(ids(list), ["03", "02"]);
  assert.equal(list.total, 3);
  assert.equal(changes, 1);
  list.more(2);
  assert.equal(d.asked[1].q.before, "02");
  d.asked[1].answer();
  await settle();
  assert.deepEqual(ids(list), ["03", "02", "01"]);
  assert.equal(list.next, null);
  // The same query again reads nothing.
  list.set({ procedure: "backup" }, 2);
  assert.equal(d.asked.length, 2);
});

test("an answer for an older query is dropped", async () => {
  const d = daemon([run({ run_id: "02", procedure_id: "a" }), run({ run_id: "01", procedure_id: "b" })]);
  const list = new RunList(d.read, () => {});
  list.set({ procedure: "a" }, 10);
  list.set({ procedure: "b" }, 10);
  d.asked[1].answer();
  await settle();
  d.asked[0].answer();
  await settle();
  assert.deepEqual(ids(list), ["01"]);
});

test("a run on the list is replaced in place; a new one reads the list again", async () => {
  const d = daemon([run({ run_id: "02" }), run({ run_id: "01" })]);
  const list = new RunList(d.read, () => {});
  list.set({}, 10);
  d.asked[0].answer();
  await settle();

  list.update(run({ run_id: "02", status: "failed" }), () => true);
  assert.equal(list.runs?.[0].status, "failed");
  assert.equal(d.asked.length, 1, "no read for a run in place");

  // A run that does not fit and is not on the list changes nothing.
  list.update(run({ run_id: "09" }), () => false);
  assert.equal(d.asked.length, 1);

  // A new run that fits: the list is read again, as many as it asked for.
  d.runs.unshift(run({ run_id: "03" }));
  list.update(run({ run_id: "03" }), () => true);
  assert.equal(d.asked[1].q.limit, 10);
  // Asked again while that read is on its way: once more after it.
  list.update(run({ run_id: "01", status: "cancelled" }), () => false);
  d.asked[1].answer();
  await settle();
  assert.deepEqual(ids(list), ["03", "02", "01"]);
  assert.equal(d.asked.length, 3);
  assert.equal(d.asked[2].q.limit, 10);
});

test("a list with no runs yet grows to the page it asked for", async () => {
  const d = daemon([]);
  const list = new RunList(d.read, () => {});
  list.set({ procedure: "backup" }, 3);
  d.asked[0].answer();
  await settle();
  assert.deepEqual(ids(list), []);
  for (const id of ["01", "02"]) {
    d.runs.unshift(run({ run_id: id }));
    list.update(run({ run_id: id }), () => true);
    d.asked.at(-1)?.answer();
    await settle();
  }
  assert.deepEqual(ids(list), ["02", "01"]);
});

test("the sidebar's runs: the newest and every open one, each once", () => {
  const recent = [run({ run_id: "05" }), run({ run_id: "04", status: "waiting" })];
  const open = [run({ run_id: "04", status: "waiting" }), run({ run_id: "01", status: "waiting" })];
  assert.deepEqual(
    windowOf(recent, open).map((r) => r.run_id),
    ["05", "04", "01"],
  );
});

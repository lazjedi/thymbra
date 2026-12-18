import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { setStrings } from "../src/js/i18n.js";
import { LiveLog, KEEP, lines, merge } from "../src/js/output.js";
import {
  Refresher,
  answersFor,
  clock,
  duration,
  isOpen,
  needsYou,
  overall,
  recentRuns,
  stepLook,
  summaryOf,
  upsert,
  waitKey,
} from "../src/js/runs.js";

/** A run as `GET /runs` gives it, with what a test needs. */
function run(id, created, status, waiting = []) {
  return {
    run_id: id,
    procedure_id: "p",
    trigger: "manual",
    scheduled_for: created,
    created,
    status,
    path: `runs/${id}.md`,
    title: "P",
    started_at: created,
    ended_at: null,
    waiting,
  };
}

const at = (minute) => `2026-12-18T09:${String(minute).padStart(2, "0")}:00Z`;

test("recent runs: the newest ones and every open one, newest first", () => {
  const runs = [
    run("A", at(1), "running"),
    run("B", at(2), "succeeded"),
    run("C", at(3), "failed"),
    run("D", at(4), "succeeded"),
  ];
  assert.deepEqual(recentRuns(runs, 2).map((r) => r.run_id), ["D", "C", "A"]);
  assert.deepEqual(recentRuns(runs).map((r) => r.run_id), ["D", "C", "B", "A"]);
  // Fractions of a second sort by time, not as text.
  const close = [run("E", "2026-12-18T09:00:00Z", "succeeded"), run("F", "2026-12-18T09:00:00.5Z", "succeeded")];
  assert.deepEqual(recentRuns(close).map((r) => r.run_id), ["F", "E"]);
  // A log that cannot be read is not open.
  assert.equal(isOpen(run("G", at(0), null)), false);
});

test("needs you: waits in open runs, the longest first", () => {
  const plan = { step: "sum", title: "Summarize", reason: "needs_approval", what: "plan", since: at(10) };
  const input = { step: "look", title: "Look", reason: "needs_input", what: null, since: at(5) };
  const approval = { step: null, title: "P", reason: "needs_approval", what: "procedure", since: null };
  const runs = [
    run("A", at(1), "waiting", [plan]),
    run("B", at(7), "waiting", [approval]),
    run("C", at(2), "waiting", [input]),
    run("D", at(0), "cancelled", [input]),
  ];
  // The procedure approval counts from its run (09:07).
  assert.deepEqual(
    needsYou(runs).map((n) => `${n.run.run_id}:${n.wait.step}`),
    ["C:look", "B:null", "A:sum"],
  );
});

test("a wait as one key", () => {
  assert.equal(waitKey("needs_approval", "plan_extension"), "plan_extension");
  assert.equal(waitKey("needs_input", null), "needs_input");
  assert.equal(waitKey("interrupted", undefined), "interrupted");
});

test("how a step looks, also in an ended run", () => {
  const s = (state) => ({ state });
  assert.equal(stepLook(s("claimed"), true), "running");
  assert.equal(stepLook(s("retry_scheduled"), true), "pending");
  assert.equal(stepLook(s("waiting"), true), "waiting");
  // A cancel leaves a waiting step as it was: it was not run.
  assert.equal(stepLook(s("waiting"), false), "notrun");
  assert.equal(stepLook(s("pending"), false), "notrun");
  assert.equal(stepLook(s("failed"), false), "failed");
});

test("overall progress leaves skipped steps out", () => {
  const steps = ["succeeded", "skipped", "failed", "running", "pending"].map((state) => ({ state }));
  assert.deepEqual(overall(steps), { done: 2, total: 4 });
  assert.deepEqual(overall([]), { done: 0, total: 0 });
});

test("a run read again updates the list", () => {
  const info = { ...run("B", at(2), "succeeded"), steps: [], events: [], warnings: [] };
  const list = [run("A", at(1), "running"), run("B", at(2), "running")];
  const updated = upsert(list, summaryOf(info));
  assert.deepEqual(updated.map((r) => r.status), ["running", "succeeded"]);
  assert.equal("steps" in updated[1], false);
  assert.equal(list[1].status, "running", "the old list stays as it was");
  assert.deepEqual(upsert(list, run("C", at(3), "pending")).map((r) => r.run_id), ["A", "B", "C"]);
});

test("times on a clock and durations", () => {
  setStrings("en", JSON.parse(readFileSync(new URL("../src/locales/en.json", import.meta.url), "utf8")));
  assert.equal(clock(42_900), "0:42");
  assert.equal(clock(12 * 60_000 + 3000), "12:03");
  assert.equal(clock(3_723_000), "1:02:03");
  assert.equal(duration(400), "0.4 s");
  assert.equal(duration(12_400), "12 s");
  assert.equal(duration(134_000), "2 min 14 s");
  assert.equal(duration(3_780_000), "1 h 3 min");
});

test("one read per run at a time; changes during it lead to one more", async () => {
  const reads = [];
  /** @type {Array<() => void>} */
  const waiting = [];
  const got = [];
  const r = new Refresher(
    (key) => {
      reads.push(key);
      const n = reads.length;
      return new Promise((done) => waiting.push(() => done(`${key}${n}`)));
    },
    (key, value) => got.push(value),
  );
  r.changed("A");
  r.changed("A");
  r.changed("A");
  r.changed("B");
  assert.deepEqual(reads, ["A", "B"]);
  waiting.shift()();
  await new Promise((ok) => setTimeout(ok));
  // Three changes of A while it was read: one more read.
  assert.deepEqual(reads, ["A", "B", "A"]);
  waiting.shift()();
  waiting.shift()();
  await new Promise((ok) => setTimeout(ok));
  assert.deepEqual(reads, ["A", "B", "A"]);
  assert.deepEqual(got, ["A1", "B2", "A3"]);
  // A failed read does not stop the next one.
  const failed = [];
  const broken = new Refresher(() => Promise.reject(new Error("gone")), () => {}, (key) => failed.push(key));
  broken.changed("A");
  await new Promise((ok) => setTimeout(ok));
  broken.changed("A");
  await new Promise((ok) => setTimeout(ok));
  assert.deepEqual(failed, ["A", "A"]);
});

test("output: the file's lines, then the live ones without repeats", () => {
  assert.deepEqual(lines("a\r\nb\n"), ["a", "b"]);
  assert.deepEqual(lines(""), []);
  assert.deepEqual(merge(["a", "b", "c"], ["b", "c", "d"]), ["a", "b", "c", "d"]);
  assert.deepEqual(merge(["a", "b"], ["c"]), ["a", "b", "c"]);
  assert.deepEqual(merge([], ["x"]), ["x"]);
  // Only an overlap at the end of the file counts.
  assert.deepEqual(merge(["a", "b", "a"], ["b"]), ["a", "b", "a", "b"]);

  const log = new LiveLog();
  log.reading();
  assert.equal(log.add("two"), false, "held while the file is read");
  assert.equal(log.add("three"), false);
  log.filled("one\ntwo\n");
  assert.deepEqual(log.lines, ["one", "two", "three"]);
  assert.equal(log.gen, 1);
  assert.equal(log.add("four"), true);
  assert.equal(log.total, 4);
  for (let i = 0; i < KEEP; i++) log.add(`line ${i}`);
  assert.equal(log.lines.length, KEEP);
  assert.equal(log.lines[0], "line 0");
  assert.equal(log.total, KEEP + 4);
});

test("the buttons of each wait", () => {
  const look = (/** @type {string} */ wait, choices = []) =>
    answersFor(wait, choices).map((a) => [a.label, a.answer === "procedure" ? a.answer : a.answer.kind, a.style]);
  assert.deepEqual(look("needs_input", ["OK", "Not OK"]), [
    ["OK", "complete", "filled"],
    ["Not OK", "complete", "outlined"],
  ]);
  assert.deepEqual(answersFor("needs_input", ["OK"])[0].answer, { kind: "complete", choice: "OK" });
  assert.deepEqual(look("needs_input"), [["Mark done", "complete", "filled"]]);
  assert.deepEqual(answersFor("needs_input", [])[0].answer, { kind: "complete" });
  assert.deepEqual(look("plan"), [["Approve plan", "approve", "filled"], ["Reject", "reject", "outlined"]]);
  for (const w of ["plan_extension", "before", "after", "approval"]) {
    assert.deepEqual(look(w), [["Approve", "approve", "filled"], ["Reject", "reject", "outlined"]], w);
  }
  assert.deepEqual(look("plugin"), [["Allow once", "approve", "filled"], ["Reject", "reject", "outlined"]]);
  assert.deepEqual(
    answersFor("interrupted", []).map((a) => a.answer),
    ["retry", "mark_done", "cancel_run"].map((resolution) => ({ kind: "resolve", resolution })),
  );
  assert.deepEqual(look("procedure"), [["Review procedure", "procedure", "filled"]]);
  assert.deepEqual(look("needs_agent"), []);
});

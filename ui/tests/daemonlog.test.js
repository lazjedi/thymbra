// @ts-check
import { test } from "node:test";
import assert from "node:assert/strict";

import { FIRST_LINES, LogState, keepChoices, parseLine, sizeOf } from "../src/js/daemonlog.js";

/** @param {Partial<DaemonLog>} o @returns {DaemonLog} */
function answer(o) {
  return { path: "/w/.thymbra/daemon.log", size: 100, keep_mb: 1, lines: [], more: false, cursor: "1.0.0", reset: false, ...o };
}

test("a line is split into its time and its text, a message's next line has no time", () => {
  assert.deepEqual(parseLine("2026-12-20T15:46:49.4622122Z invalid: procedures\\broken.md:5: error"), {
    at: Date.parse("2026-12-20T15:46:49.462Z"),
    text: "invalid: procedures\\broken.md:5: error",
  });
  assert.deepEqual(parseLine("2026-12-20T15:46:49Z local HTTP"), { at: Date.parse("2026-12-20T15:46:49Z"), text: "local HTTP" });
  assert.deepEqual(parseLine("Its schedule is paused until the file is fixed."), {
    at: null,
    text: "Its schedule is paused until the file is fixed.",
  });
  // Written by something else, such as a panic before the log opened.
  assert.deepEqual(parseLine("thymbra-daemon: cannot start"), { at: null, text: "thymbra-daemon: cannot start" });
  assert.deepEqual(parseLine("2026-13-99T99:99:99Z odd"), { at: null, text: "2026-13-99T99:99:99Z odd" });
});

test("new lines are added after the cursor; a reset or a full read replaces them", () => {
  const s = new LogState();
  assert.equal(s.cursor, null);
  assert.equal(s.wanted, FIRST_LINES);
  s.apply(answer({ lines: ["2026-12-20T15:00:00Z one", "two"], more: true, cursor: "10.0.0", keep_mb: 5 }), false);
  assert.deepEqual(
    s.lines.map((l) => l.text),
    ["one", "two"],
  );
  assert.equal(s.more, true);
  assert.equal(s.keepMb, 5);
  assert.equal(s.cursor, "10.0.0");
  const gen = s.gen;

  s.apply(answer({ lines: ["2026-12-20T15:00:01Z three"], cursor: "20.0.0", size: 200 }), true);
  assert.deepEqual(
    s.lines.map((l) => l.text),
    ["one", "two", "three"],
  );
  assert.equal(s.gen, gen, "added, not replaced");
  assert.equal(s.more, true, "an answer after the cursor says nothing of older lines");
  assert.equal(s.size, 200);
  assert.equal(s.cursor, "20.0.0");

  // Turned over or cleared since: the last lines in place of those shown.
  s.apply(answer({ lines: ["2026-12-20T15:00:02Z fresh"], cursor: "5.0.0", reset: true }), true);
  assert.deepEqual(
    s.lines.map((l) => l.text),
    ["fresh"],
  );
  assert.equal(s.gen, gen + 1);
  assert.equal(s.more, false);
});

test("the limits offered are the usual ones and the one set", () => {
  assert.deepEqual(keepChoices(1), [1, 5, 20]);
  assert.deepEqual(keepChoices(20), [1, 5, 20]);
  assert.deepEqual(keepChoices(50), [1, 5, 20, 50]);
  assert.deepEqual(keepChoices(3), [1, 3, 5, 20]);
});

test("sizes are shown in bytes, KB or MB", () => {
  assert.deepEqual(sizeOf(0), { n: "0", unit: "B" });
  assert.deepEqual(sizeOf(1023), { n: "1023", unit: "B" });
  assert.deepEqual(sizeOf(145_000), { n: "142", unit: "KB" });
  assert.deepEqual(sizeOf(1024 * 1024), { n: "1", unit: "MB" });
  assert.deepEqual(sizeOf(1.5 * 1024 * 1024), { n: "1.5", unit: "MB" });
  assert.deepEqual(sizeOf(25 * 1024 * 1024), { n: "25", unit: "MB" });
});

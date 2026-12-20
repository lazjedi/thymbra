// @ts-check
import { test } from "node:test";
import assert from "node:assert/strict";

import { daemonState, scheduled } from "../src/js/daemon.js";

/** @param {Partial<ProcedureInfo>} o @returns {ProcedureInfo} */
function proc(o) {
  return {
    id: "x",
    title: "X",
    path: "procedures/x.md",
    state: "ok",
    schedule: null,
    tz: null,
    next_run: null,
    diagnostics: [],
    ...o,
  };
}

test("the state line follows the CLI's answer", () => {
  const none = { daemon: null, problem: null, starts_at_login: null, linger: false };
  assert.equal(daemonState(none), "stopped");
  assert.equal(daemonState({ ...none, problem: "another version" }), "problem");
  const status = { pid: 1, version: "0.1.0", workspace: "/w", started: "2026-12-20T09:00:00Z", http: null, open_runs: 0, problems: [] };
  assert.equal(daemonState({ ...none, daemon: status }), "running");
});

test("scheduled procedures are the valid ones with a schedule, by name", () => {
  const list = [
    proc({ id: "b", title: "Backup", schedule: "daily at 09:00" }),
    proc({ id: "m", title: "Manual" }),
    proc({ id: "i", title: "Broken", schedule: "daily at 10:00", state: "invalid" }),
    proc({ id: "a", title: "Archive", schedule: "every 1h", state: "needs_approval" }),
  ];
  assert.deepEqual(
    scheduled(list).map((p) => p.id),
    ["a", "b"],
  );
});

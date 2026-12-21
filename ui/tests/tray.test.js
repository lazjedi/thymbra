import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { setStrings } from "../src/js/i18n.js";
import { idProblem, suggestId, takenIds } from "../src/js/ids.js";
import { TrayFeed, parseTrayKey, trayKey, trayView } from "../src/js/tray.js";

setStrings("en", JSON.parse(readFileSync(new URL("../src/locales/en.json", import.meta.url), "utf8")));

/** A run as `GET /runs` gives it, with what a test needs. */
function run(id, status, o = {}) {
  return {
    run_id: id,
    procedure_id: "p",
    trigger: "manual",
    scheduled_for: "2026-12-18T09:00:00Z",
    created: "2026-12-18T09:00:00Z",
    status,
    path: `runs/${id}.md`,
    title: "Daily",
    started_at: null,
    ended_at: null,
    waiting: [],
    ...o,
  };
}

const wait = (step, title, since = "2026-12-18T09:01:00Z") => ({ step, title, reason: "needs_input", what: null, since });
const at = (s) => Date.parse(s);

test("the dot: red for a failure not seen yet, then yellow, green, none", () => {
  const seen = at("2026-12-18T10:00:00Z");
  assert.equal(trayView(null, seen).dot, "none");
  assert.equal(trayView([run("a", "succeeded")], seen).dot, "none");
  assert.equal(trayView([run("a", "running")], seen).dot, "green");
  const waiting = run("b", "waiting", { waiting: [wait("ask", "Ask")] });
  assert.equal(trayView([run("a", "running"), waiting], seen).dot, "yellow");

  const failedLater = run("c", "failed", { ended_at: "2026-12-18T10:05:00Z" });
  const failedBefore = run("d", "failed", { ended_at: "2026-12-18T09:55:00Z" });
  assert.equal(trayView([waiting, failedLater], seen).dot, "red");
  assert.equal(trayView([failedBefore], seen).dot, "none");
  // A cancel is a person's own doing: no alarm.
  assert.equal(trayView([run("e", "cancelled", { ended_at: "2026-12-18T10:05:00Z" })], seen).dot, "none");
});

test("the tooltip counts, and a run that waits is not also running", () => {
  const seen = at("2026-12-18T10:00:00Z");
  assert.equal(trayView([], seen).tooltip, "Thymbra");
  const runs = [
    run("a", "running"),
    run("b", "waiting", { waiting: [wait("ask", "Ask"), wait("look", "Look")] }),
    run("c", "failed", { ended_at: "2026-12-18T10:05:00Z" }),
  ];
  assert.equal(trayView(runs, seen).tooltip, "Thymbra: 1 run failed, 2 steps wait for you, 1 run in progress");
});

test("the menu lists five waits, the longest first, with keys back to them", () => {
  const runs = [];
  for (let i = 0; i < 7; i++) {
    runs.push(run(`r${i}`, "waiting", { waiting: [wait(`s${i}`, `Step ${i}`, `2026-12-18T09:0${9 - i}:00Z`)] }));
  }
  runs.push(run("rp", "waiting", { title: "Weekly", waiting: [wait(null, "Weekly", null)] }));
  const view = trayView(runs, 0);
  assert.equal(view.items.length, 5);
  // The procedure approval counts from its run (09:00), so it comes first.
  assert.deepEqual(view.items[0], { key: "rp/", label: "Weekly · procedure approval" });
  assert.deepEqual(view.items[1], { key: "r6/s6", label: "Step 6 · Daily" });
  assert.deepEqual(parseTrayKey(view.items[1].key), { run: "r6", step: "s6" });
  assert.deepEqual(parseTrayKey(trayKey("rp", null)), { run: "rp", step: null });
  assert.equal(view.open, "Open Thymbra");

  const long = trayView([run("x", "waiting", { waiting: [wait("s", "A".repeat(80))] })], 0).items[0].label;
  assert.equal(long.length, 60);
  assert.ok(long.endsWith("…"));
});

test("the feed sends a change once, and sees failures while the window is in front", async () => {
  /** @type {any[]} */
  const sent = [];
  let now = at("2026-12-18T10:00:00Z");
  let looking = false;
  const feed = new TrayFeed(async (v) => void sent.push(v), () => looking, () => now);
  feed.update(null);
  feed.update(null);
  assert.equal(sent.length, 1);

  const failed = run("c", "failed", { ended_at: "2026-12-18T10:05:00Z" });
  now = at("2026-12-18T10:06:00Z");
  feed.update([failed]);
  assert.equal(sent.at(-1).dot, "red");
  // The window comes to the front: seen.
  looking = true;
  feed.update();
  assert.equal(sent.at(-1).dot, "none");
  assert.equal(sent.length, 3);

  // A tray that refused gets the same view again.
  const refusing = new TrayFeed(() => Promise.reject(new Error("no")), () => false, () => now);
  refusing.update(null);
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(refusing.last, "");
});

test("an id from a name", () => {
  assert.equal(suggestId("Weekly backup"), "weekly-backup");
  assert.equal(suggestId("  Günlük yedek: İstanbul ışıkları! "), "gunluk-yedek-istanbul-isiklari");
  assert.equal(suggestId("Crème brûlée"), "creme-brulee");
  assert.equal(suggestId("---"), "");
  assert.equal(suggestId("x".repeat(70)).length, 64);
  // A cut that ends in `-` loses it.
  assert.equal(suggestId(`${"a".repeat(63)} b`), "a".repeat(63));
});

test("the id rule is the CLI's, and a taken id is refused", () => {
  const taken = takenIds([
    { id: "daily", path: "procedures\\daily.md" },
    { id: null, path: "procedures/broken.md" },
  ].map((p) => /** @type {any} */ (p)));
  assert.deepEqual([...taken].sort(), ["broken", "daily"]);
  assert.equal(idProblem("", taken), "empty");
  assert.equal(idProblem("Bad", taken), "invalid");
  assert.equal(idProblem("-x", taken), "invalid");
  assert.equal(idProblem("a_b", taken), "invalid");
  assert.equal(idProblem("a".repeat(65), taken), "invalid");
  assert.equal(idProblem("daily", taken), "taken");
  assert.equal(idProblem("broken", taken), "taken");
  assert.equal(idProblem("weekly-2", taken), null);
});

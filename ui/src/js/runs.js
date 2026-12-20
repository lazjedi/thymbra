// @ts-check
// Runs as the UI shows them (docs/spec/ui.md, Window and Data): which runs
// the sidebar lists, what waits for you, how a step looks, a run's overall
// progress, and reading a run again after its events. No DOM, so
// `node --test` checks all of it.

import { t } from "./i18n.js";

/** Run statuses after which nothing more happens. */
const ENDED = new Set(["succeeded", "failed", "cancelled", "skipped"]);

/**
 * Whether the run may still change. A run whose log cannot be read
 * (`status: null`) counts as ended: nothing will move it.
 * @param {RunSummary} r
 */
export function isOpen(r) {
  return r.status !== null && !ENDED.has(r.status);
}

/** @param {string} at RFC 3339 */
const ms = (at) => Date.parse(at);

/** When the run was made: `created`, else its `scheduled_for`. @param {RunSummary} r */
export const made = (r) => ms(r.created ?? r.scheduled_for);

/**
 * Newest first; run ids break ties, since a ULID sorts by its time.
 * @param {RunSummary} a
 * @param {RunSummary} b
 */
export function newestFirst(a, b) {
  return made(b) - made(a) || (a.run_id < b.run_id ? 1 : a.run_id > b.run_id ? -1 : 0);
}

/**
 * The sidebar's *Recent runs*: the `n` newest and every unfinished one,
 * newest first.
 * @param {RunSummary[]} runs
 * @param {number} [n]
 */
export function recentRuns(runs, n = 20) {
  return [...runs].sort(newestFirst).filter((r, i) => i < n || isOpen(r));
}

/** @typedef {{ run: RunSummary, wait: WaitingInfo }} Need */

/**
 * *Needs you*: what waits for a person in the open runs, the longest wait
 * first. A procedure approval has no `since`; it counts from its run.
 * @param {RunSummary[]} runs
 * @returns {Need[]}
 */
export function needsYou(runs) {
  /** @type {Need[]} */
  const out = [];
  for (const run of runs) {
    if (!isOpen(run)) continue;
    for (const wait of run.waiting) out.push({ run, wait });
  }
  /** @param {Need} n */
  const since = (n) => (n.wait.since ? ms(n.wait.since) : made(n.run));
  return out.sort((a, b) => since(a) - since(b));
}

/**
 * What a wait is for, as one key: `needs_input`, `interrupted`,
 * `needs_agent`, or for an approval what it approves (`plan`, `before`, …).
 * @param {string | undefined} reason
 * @param {string | null | undefined} what
 */
export function waitKey(reason, what) {
  return reason === "needs_approval" ? (what ?? "approval") : (reason ?? "");
}

/**
 * How a step looks: its state, with `claimed` drawn as running, a scheduled
 * retry as pending, and `notrun` for a step an ended run never finished,
 * such as one that waited when the run was cancelled.
 * @param {StepInfo} s
 * @param {boolean} runOpen
 * @returns {"pending" | "running" | "waiting" | "succeeded" | "failed" | "skipped" | "notrun"}
 */
export function stepLook(s, runOpen) {
  if (s.state === "succeeded" || s.state === "failed" || s.state === "skipped") return s.state;
  if (!runOpen) return "notrun";
  if (s.state === "claimed") return "running";
  if (s.state === "retry_scheduled") return "pending";
  return s.state;
}

/**
 * Overall progress: the finished steps out of the steps on the path the run
 * took. Skipped steps leave the count (ADR-010).
 * @param {StepInfo[]} steps
 */
export function overall(steps) {
  const path = steps.filter((s) => s.state !== "skipped");
  const done = path.filter((s) => s.state === "succeeded" || s.state === "failed").length;
  return { done, total: path.length };
}

/**
 * The fields of `GET /runs` in a run read with `GET /runs/{run}`, which
 * has them too: the lists update from it.
 * @param {RunInfo} r
 * @returns {RunSummary}
 */
export function summaryOf(r) {
  return {
    run_id: r.run_id,
    procedure_id: r.procedure_id,
    trigger: r.trigger,
    scheduled_for: r.scheduled_for,
    created: r.created,
    status: r.status,
    path: r.path,
    title: r.title,
    started_at: r.started_at,
    ended_at: r.ended_at,
    waiting: r.waiting,
  };
}

/**
 * `runs` with `run` in place of the run with its id, or added.
 * @param {RunSummary[]} runs
 * @param {RunSummary} run
 */
export function upsert(runs, run) {
  const out = [...runs];
  const i = out.findIndex((r) => r.run_id === run.run_id);
  if (i < 0) out.push(run);
  else out[i] = run;
  return out;
}

/**
 * A running time on a clock: `0:42`, `12:03`, `1:02:03`.
 * @param {number} millis
 */
export function clock(millis) {
  const s = Math.max(0, Math.floor(millis / 1000));
  const two = (/** @type {number} */ n) => String(n).padStart(2, "0");
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return h ? `${h}:${two(m)}:${two(s % 60)}` : `${m}:${two(s % 60)}`;
}

/**
 * How long something took: `0.4 s`, `12 s`, `2 min 14 s`, `1 h 3 min`.
 * @param {number} millis
 */
export function duration(millis) {
  const ms_ = Math.max(0, millis);
  if (ms_ < 10_000) return t("duration.seconds", { s: (ms_ / 1000).toFixed(1) });
  const s = Math.round(ms_ / 1000);
  if (s < 60) return t("duration.seconds", { s });
  if (s < 3600) return t("duration.minutes", { m: Math.floor(s / 60), s: s % 60 });
  return t("duration.hours", { h: Math.floor(s / 3600), m: Math.floor((s % 3600) / 60) });
}

/**
 * A button of a waiting step: its label, what it sends, and its look.
 * `"procedure"` opens the procedure instead.
 * @typedef {object} Answer
 * @property {string} label
 * @property {import("./http.js").StepAnswer | "procedure"} answer
 * @property {"filled" | "outlined" | "text danger"} style
 * @property {string} [sym] an icon
 */

/**
 * The buttons of a wait (docs/spec/ui.md, What a waiting step offers), by
 * its `waitKey`; none for an agent's wait, which no person answers.
 * @param {string} wait
 * @param {string[]} choices a human step's `choice`
 * @returns {Answer[]}
 */
export function answersFor(wait, choices) {
  /** @type {Answer} */
  const reject = { label: t("action.reject"), answer: { kind: "reject" }, style: "outlined" };
  /** @param {string} label @returns {Answer} */
  const approve = (label) => ({ label, answer: { kind: "approve" }, style: "filled", sym: "check" });
  switch (wait) {
    case "needs_input":
      return choices.length
        ? choices.map((c, i) => ({ label: c, answer: { kind: "complete", choice: c }, style: i ? "outlined" : "filled" }))
        : [{ label: t("action.mark_done"), answer: { kind: "complete" }, style: "filled", sym: "check" }];
    case "plan":
      return [approve(t("action.approve_plan")), reject];
    case "plugin":
      return [approve(t("action.allow_once")), reject];
    case "interrupted":
      return [
        { label: t("action.retry"), answer: { kind: "resolve", resolution: "retry" }, style: "filled", sym: "refresh" },
        { label: t("action.mark_done"), answer: { kind: "resolve", resolution: "mark_done" }, style: "outlined", sym: "check" },
        { label: t("action.cancel_run"), answer: { kind: "resolve", resolution: "cancel_run" }, style: "text danger", sym: "stop" },
      ];
    case "procedure":
      return [{ label: t("action.review_procedure"), answer: "procedure", style: "filled" }];
    case "needs_agent":
      return [];
    default: // plan_extension, before, after, and an approval this UI does not know
      return [approve(t("action.approve")), reject];
  }
}

/**
 * Reads something again after it changed, with at most one request for
 * each key at a time: a change during a read leads to one more read after
 * it, however many changes came (docs/spec/ui.md, Data).
 * @template T
 */
export class Refresher {
  /**
   * @param {(key: string) => Promise<T>} read
   * @param {(key: string, value: T) => void} got
   * @param {(key: string, error: unknown) => void} [failed]
   */
  constructor(read, got, failed = () => {}) {
    this.read = read;
    this.got = got;
    this.failed = failed;
    /** @type {Map<string, boolean>} a key being read → it changed again since */
    this.busy = new Map();
  }

  /** Says that `key` changed. @param {string} key */
  changed(key) {
    if (this.busy.has(key)) {
      this.busy.set(key, true);
      return;
    }
    this.busy.set(key, false);
    void this.loop(key);
  }

  /** @param {string} key */
  async loop(key) {
    for (;;) {
      try {
        this.got(key, await this.read(key));
      } catch (e) {
        this.failed(key, e);
      }
      if (!this.busy.get(key)) break;
      this.busy.set(key, false);
    }
    this.busy.delete(key);
  }
}

// @ts-check
// What the tray shows (docs/spec/ui.md, Tray): a dot, a tooltip and up to
// five waiting steps. The Rust side draws it (ui/src-tauri/src/tray.rs);
// this side decides, from the runs the sidebar has. No DOM, so
// `node --test` checks it.

import { t, tn } from "./i18n.js";
import { isOpen, needsYou } from "./runs.js";

/** The menu lists at most this many waiting steps. */
const MAX_ITEMS = 5;
/** Longer menu labels are cut. */
const MAX_LABEL = 60;

/**
 * As `tray::TrayView` reads it.
 * @typedef {object} TrayView
 * @property {"none" | "red" | "yellow" | "green"} dot
 * @property {string} tooltip
 * @property {string} open "Open Thymbra"
 * @property {string} quit "Quit Thymbra"
 * @property {{key: string, label: string}[]} items
 */

/**
 * The tray for `runs`. The dot is red when a run failed after `seen`, the
 * last time the user had the window in front; else yellow when something
 * waits for a person, green when a run is running, and none.
 * @param {RunSummary[] | null} runs `null` before the first answer
 * @param {number} seen milliseconds since the epoch
 * @returns {TrayView}
 */
export function trayView(runs, seen) {
  const list = runs ?? [];
  const failed = list.filter((r) => r.status === "failed" && r.ended_at && Date.parse(r.ended_at) > seen).length;
  const needs = needsYou(list);
  // A run that waits for a person counts there, not here.
  const running = list.filter((r) => isOpen(r) && r.waiting.length === 0).length;
  const dot = failed ? "red" : needs.length ? "yellow" : running ? "green" : "none";
  const parts = [
    failed ? tn("tray.failed", failed) : "",
    needs.length ? tn("tray.waiting", needs.length) : "",
    running ? tn("tray.running", running) : "",
  ].filter(Boolean);
  return {
    dot,
    tooltip: parts.length ? t("tray.tooltip", { state: parts.join(", ") }) : t("tray.idle"),
    open: t("tray.open"),
    quit: t("tray.quit"),
    items: needs.slice(0, MAX_ITEMS).map(({ run, wait }) => ({
      key: trayKey(run.run_id, wait.step),
      // A procedure approval's title is the procedure's: not twice.
      label: cut(wait.step === null ? `${wait.title} · ${t("tray.approval")}` : `${wait.title} · ${run.title ?? run.procedure_id}`),
    })),
  };
}

/**
 * A menu item's key: the run and the step, none for a procedure approval.
 * Run ids are ULIDs, without `/`.
 * @param {string} run
 * @param {string | null} step
 */
export const trayKey = (run, step) => `${run}/${step ?? ""}`;

/**
 * @param {string} key from `trayKey`
 * @returns {{run: string, step: string | null}}
 */
export function parseTrayKey(key) {
  const i = key.indexOf("/");
  const run = i < 0 ? key : key.slice(0, i);
  const step = i < 0 ? "" : key.slice(i + 1);
  return { run, step: step || null };
}

/** @param {string} s */
const cut = (s) => (s.length > MAX_LABEL ? `${s.slice(0, MAX_LABEL - 1)}…` : s);

/**
 * Sends the tray what it should show when that changes. While the user has
 * the window in front, what failed is seen as it happens: no red dot.
 */
export class TrayFeed {
  /**
   * @param {(view: TrayView) => Promise<void>} send
   * @param {() => boolean} looking whether the window is in front now
   * @param {() => number} [now]
   */
  constructor(send, looking, now = Date.now) {
    this.send = send;
    this.looking = looking;
    this.now = now;
    this.seen = now();
    /** @type {RunSummary[] | null} */
    this.runs = null;
    this.last = "";
  }

  /**
   * After the runs changed, or the window came to the front or left it.
   * @param {RunSummary[] | null} [runs] the runs now; left out, the last ones
   */
  update(runs) {
    if (runs !== undefined) this.runs = runs;
    if (this.looking()) this.seen = this.now();
    const view = trayView(this.runs, this.seen);
    const text = JSON.stringify(view);
    if (text === this.last) return;
    this.last = text;
    // A tray that did not take it gets it again with the next change.
    this.send(view).catch(() => (this.last = ""));
  }
}

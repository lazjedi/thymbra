// @ts-check
// The Runs page's data logic, without the DOM (docs/spec/ui.md, Runs): the
// filters, the runs they keep, newest first, and the days they fall on. It
// works on the list the app already has from `GET /runs`.

import { made, newestFirst } from "./runs.js";

/** @type {RunStatus[]} the status filter's choices, in its order */
export const STATUSES = ["succeeded", "failed", "cancelled", "waiting", "running", "pending", "skipped"];

/** @typedef {"today" | "7d" | "30d" | "all"} Range */

/** @type {Range[]} the time filter's choices, in its order */
export const RANGES = ["today", "7d", "30d", "all"];

/** Rows shown at first, and added by "Show more". */
export const PAGE = 50;

/**
 * @typedef {object} HistoryFilter
 * @property {string | null} procedure a procedure id; `null`: every procedure
 * @property {RunStatus[]} statuses in the order of `STATUSES`; empty: any status
 * @property {Range} range
 */

/** @returns {HistoryFilter} what the page starts with */
export function startFilter() {
  return { procedure: null, statuses: [], range: "7d" };
}

/** @param {HistoryFilter} f whether it keeps every run */
export function isClear(f) {
  return f.procedure === null && f.statuses.length === 0 && f.range === "all";
}

const DAY = 24 * 60 * 60 * 1000;

/**
 * The earliest time `range` keeps, in ms; `null`: no limit. "Today" starts
 * at the local midnight.
 * @param {Range} range
 * @param {number} now
 * @returns {number | null}
 */
export function since(range, now) {
  switch (range) {
    case "today":
      return startOfDay(now);
    case "7d":
      return now - 7 * DAY;
    case "30d":
      return now - 30 * DAY;
    case "all":
      return null;
  }
}

/** The local midnight that starts the day of `at`. @param {number} at */
export function startOfDay(at) {
  const d = new Date(at);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
}

/**
 * The runs `f` keeps, newest first. A run that cannot be read has no status,
 * so only "any status" keeps it.
 * @param {RunSummary[]} runs
 * @param {HistoryFilter} f
 * @param {number} now
 * @returns {RunSummary[]}
 */
export function filterRuns(runs, f, now) {
  const from = since(f.range, now);
  const statuses = new Set(f.statuses);
  return runs
    .filter(
      (r) =>
        (f.procedure === null || r.procedure_id === f.procedure) &&
        (statuses.size === 0 || (r.status !== null && statuses.has(r.status))) &&
        (from === null || made(r) >= from),
    )
    .sort(newestFirst);
}

/**
 * `runs`, newest first, cut into local days, newest first.
 * @param {RunSummary[]} runs
 * @returns {{ day: number, runs: RunSummary[] }[]} `day`: its local midnight
 */
export function byDay(runs) {
  /** @type {{ day: number, runs: RunSummary[] }[]} */
  const days = [];
  for (const r of runs) {
    const day = startOfDay(made(r));
    const last = days.at(-1);
    if (last && last.day === day) last.runs.push(r);
    else days.push({ day, runs: [r] });
  }
  return days;
}

/**
 * How many days before the day of `now` the day starting at `day` is: 0 for
 * today, 1 for yesterday. Rounded, as a day around a DST change is not 24 h.
 * @param {number} day a local midnight
 * @param {number} now
 */
export function daysBefore(day, now) {
  return Math.round((startOfDay(now) - day) / DAY);
}

/**
 * `list` with `status` turned on or off, in the order of `STATUSES`.
 * @param {RunStatus[]} list
 * @param {RunStatus} status
 * @param {boolean} on
 * @returns {RunStatus[]}
 */
export function withStatus(list, status, on) {
  const set = new Set(list);
  if (on) set.add(status);
  else set.delete(status);
  return STATUSES.filter((s) => set.has(s));
}

/**
 * The procedure filter's choices: the procedures, and those that are gone
 * but have runs, by name. A gone one is named by its newest run's title.
 * @param {ProcedureInfo[]} procedures
 * @param {RunSummary[]} runs
 * @returns {{ id: string, name: string }[]}
 */
export function procedureChoices(procedures, runs) {
  /** @type {Map<string, string>} */
  const names = new Map();
  for (const p of procedures) if (p.id) names.set(p.id, p.title ?? p.id);
  for (const r of [...runs].sort(newestFirst)) {
    if (!names.has(r.procedure_id)) names.set(r.procedure_id, r.title ?? r.procedure_id);
  }
  return [...names].map(([id, name]) => ({ id, name })).sort((a, b) => a.name.localeCompare(b.name));
}

// @ts-check
// The daemon log's data logic, without the DOM (docs/spec/ui.md, Daemon
// page, Log): `thymbra daemon log --json` answers turned into the lines the
// page shows. The page first reads the last lines, then every 2 s only those
// after the answer's cursor; a `reset` answer (the log was turned over or
// cleared) replaces them, as "Show more" does.

/** How many of the last lines the log shows at first. */
export const FIRST_LINES = 200;
/** How many older lines "Show more" adds. */
export const MORE_LINES = 500;
/** The log is read again this often while it can be seen, in ms. */
export const POLL_MS = 2000;
/** The limits the page offers, in MB; the CLI takes any from 1 to 100. */
export const KEEP_CHOICES = [1, 5, 20];

/**
 * One line as the page shows it: its time, or `null` for the following lines
 * of a message of several, and the rest as it was written.
 * @typedef {{ at: number | null, text: string }} LogLine
 */

/** The UTC time a daemon writes first on a line, then a space. */
const STAMP = /^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z) (.*)$/s;

/**
 * Splits `raw` into its time and text. A line without a time, such as the
 * second line of a message, keeps all of its text.
 * @param {string} raw
 * @returns {LogLine}
 */
export function parseLine(raw) {
  const m = STAMP.exec(raw);
  if (!m) return { at: null, text: raw };
  const at = Date.parse(m[1]);
  return Number.isNaN(at) ? { at: null, text: raw } : { at, text: m[2] };
}

/**
 * What the page knows of the log. `gen` changes when the lines were
 * replaced, so the view draws them all again; otherwise it draws only the
 * lines after those it has.
 */
export class LogState {
  constructor() {
    /** @type {LogLine[]} */
    this.lines = [];
    /** @type {string | null} where the next read starts; `null` before the first */
    this.cursor = null;
    this.more = false;
    this.size = 0;
    this.keepMb = 1;
    /** How many of the last lines were asked for. */
    this.wanted = FIRST_LINES;
    this.gen = 0;
    /** Lines added since the log was replaced, for the view's count. */
    this.total = 0;
  }

  /**
   * Takes an answer of `daemon log --json`: with `after` the new lines, else
   * (or on `reset`) the last ones in place of those shown.
   * @param {DaemonLog} answer
   * @param {boolean} after whether it was asked with `--after`
   */
  apply(answer, after) {
    const lines = answer.lines.map(parseLine);
    if (after && !answer.reset) {
      this.lines.push(...lines);
      this.total += lines.length;
    } else {
      this.lines = lines;
      this.more = answer.more;
      this.gen += 1;
      this.total = lines.length;
    }
    this.cursor = answer.cursor;
    this.size = answer.size;
    this.keepMb = answer.keep_mb;
  }
}

/**
 * The limits the page offers: the usual ones, and the one set if it is
 * another (through the CLI).
 * @param {number} current
 * @returns {number[]}
 */
export function keepChoices(current) {
  return KEEP_CHOICES.includes(current) ? KEEP_CHOICES : [...KEEP_CHOICES, current].sort((a, b) => a - b);
}

/**
 * A size in the units the page shows: bytes below 1 KB, KB below 1 MB,
 * then MB with one decimal below 10.
 * @param {number} bytes
 * @returns {{ n: string, unit: "B" | "KB" | "MB" }}
 */
export function sizeOf(bytes) {
  if (bytes < 1024) return { n: String(bytes), unit: "B" };
  if (bytes < 1024 * 1024) return { n: String(Math.round(bytes / 1024)), unit: "KB" };
  const mb = bytes / (1024 * 1024);
  return { n: mb < 10 ? mb.toFixed(1).replace(/\.0$/, "") : String(Math.round(mb)), unit: "MB" };
}

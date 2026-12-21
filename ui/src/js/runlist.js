// @ts-check
// A list of runs read page by page from `GET /runs` (newest first), kept up
// to date while it is on screen: the procedure view's runs and the Runs page
// (docs/spec/ui.md). Without the DOM, so `node --test` can check it.
//
// One read at a time: a read asked for while one is on its way waits for it,
// and an answer for an older query is dropped.

/**
 * @typedef {object} RunQuery what `GET /runs` filters by
 * @property {string} [procedure]
 * @property {RunStatus[]} [statuses] any of them; none: any status
 * @property {string} [since] RFC 3339: runs created at or after this
 */

/** The statuses of a run that has not ended. @type {RunStatus[]} */
export const OPEN_STATUSES = ["pending", "running", "waiting"];

/**
 * @typedef {(q: RunQuery & { before?: string, limit: number }) => Promise<RunPage>} ReadRuns
 */

export class RunList {
  /**
   * @param {ReadRuns} read
   * @param {() => void} changed called after each answer
   */
  constructor(read, changed) {
    this.read = read;
    this.changed = changed;
    /** @type {RunQuery | null} */
    this.query = null;
    /** @type {RunSummary[] | null} newest first; `null` until the first answer */
    this.runs = null;
    /** runs the query matches on every page together */
    this.total = 0;
    /** @type {string | null} where the next page starts */
    this.next = null;
    /** how many runs the list asked for: the first page and each "more" */
    this.wanted = 0;
    /** @type {RunProcedure[]} every procedure that has runs */
    this.procedures = [];
    /** @type {string | null} why the last read failed */
    this.error = null;
    /** bumped by `set`: answers for an older query are dropped */
    this.gen = 0;
    /** @type {Promise<void> | null} */
    this.reading = null;
    /** a reload was asked for while a read was on its way */
    this.again = false;
  }

  /**
   * Shows `query`'s first `n` runs, if it is not the query already.
   * @param {RunQuery} query
   * @param {number} n
   */
  set(query, n) {
    if (this.query && sameQuery(this.query, query)) return;
    this.query = query;
    this.gen += 1;
    this.runs = null;
    this.total = 0;
    this.next = null;
    this.wanted = n;
    this.error = null;
    this.again = false;
    this.reading = null;
    this.fetch(n, false);
  }

  /** The next `n` runs, after those shown. @param {number} n */
  more(n) {
    if (!this.next || this.reading) return;
    this.wanted += n;
    this.fetch(n, true);
  }

  /**
   * Reads again as many runs as the list asked for: after missed events, or
   * a run that may now belong to the list.
   */
  reload() {
    if (!this.query) return;
    if (this.reading) {
      this.again = true;
      return;
    }
    this.fetch(this.wanted, false);
  }

  /**
   * A run read again after its events. A run on the list is replaced in
   * place; another one that `fits` the query, or one that no longer does,
   * makes the list read again, as the total changes.
   * @param {RunSummary} run
   * @param {(r: RunSummary) => boolean} fits
   */
  update(run, fits) {
    if (!this.query || !this.runs) return;
    const i = this.runs.findIndex((r) => r.run_id === run.run_id);
    if (i >= 0 && fits(run)) {
      this.runs = this.runs.map((r, j) => (j === i ? run : r));
      this.changed();
    } else if (i >= 0 || fits(run)) {
      this.reload();
    }
  }

  /**
   * @param {number} n
   * @param {boolean} append the next page, after those shown
   */
  fetch(n, append) {
    const query = this.query;
    if (!query) return;
    const gen = this.gen;
    const before = append ? (this.next ?? undefined) : undefined;
    const reading = this.read({ ...query, before, limit: n })
      .then((page) => {
        if (gen !== this.gen) return;
        this.runs = append && this.runs ? [...this.runs, ...page.runs] : page.runs;
        this.total = page.total;
        this.next = page.next;
        this.procedures = page.procedures;
        this.error = null;
      })
      .catch((e) => {
        if (gen !== this.gen) return;
        this.error = e instanceof Error ? e.message : String(e);
      })
      .finally(() => {
        if (gen !== this.gen) return;
        this.reading = null;
        this.changed();
        if (this.again) {
          this.again = false;
          this.reload();
        }
      });
    this.reading = reading;
  }
}

/**
 * @param {RunQuery} a
 * @param {RunQuery} b
 */
function sameQuery(a, b) {
  return (
    a.procedure === b.procedure &&
    a.since === b.since &&
    (a.statuses ?? []).join(",") === (b.statuses ?? []).join(",")
  );
}

/**
 * The runs the sidebar and the tray follow: the newest ones, and every run
 * that has not ended, however old; newest first, each once.
 * @param {RunSummary[]} recent
 * @param {RunSummary[]} open
 * @returns {RunSummary[]}
 */
export function windowOf(recent, open) {
  const seen = new Set(recent.map((r) => r.run_id));
  return [...recent, ...open.filter((r) => !seen.has(r.run_id))];
}

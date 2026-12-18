// @ts-check
// A step's output on screen (ADR-010): the last lines of its output file,
// then the lines of `output` events as they come. The whole output stays
// in the file.

/** Lines kept on screen. */
export const KEEP = 200;

/**
 * The lines of a file's text. A line break at the end ends the last line;
 * it does not start an empty one.
 * @param {string} text
 */
export function lines(text) {
  if (!text) return [];
  const out = text.split(/\r?\n/);
  if (out.at(-1) === "") out.pop();
  return out;
}

/**
 * The file's lines, then the live lines that came while it was read. The
 * first live lines may be in the file already: the longest run of them that
 * ends the file is not repeated.
 * @param {string[]} file
 * @param {string[]} live
 */
export function merge(file, live) {
  for (let k = Math.min(file.length, live.length); k > 0; k--) {
    let same = true;
    for (let i = 0; i < k && same; i++) same = file[file.length - k + i] === live[i];
    if (same) return [...file, ...live.slice(k)];
  }
  return [...file, ...live];
}

/** The output of one attempt of one step. */
export class LiveLog {
  constructor() {
    /** @type {string[]} at most `KEEP` */
    this.lines = [];
    /** How many lines were ever added, also those no longer kept. */
    this.total = 0;
    /** Changes when the lines are replaced, not added to. */
    this.gen = 0;
    /** @type {string[] | null} live lines held while the file is read */
    this.held = null;
  }

  /** The file is being read: hold the live lines until it is here. */
  reading() {
    this.held ??= [];
  }

  /**
   * The file's text is here; the held lines follow it.
   * @param {string} text
   */
  filled(text) {
    const all = merge(lines(text), this.held ?? []);
    this.held = null;
    this.lines = all.slice(-KEEP);
    this.total = all.length;
    this.gen++;
  }

  /**
   * A live line. Returns whether it is on screen now: not while the file is
   * read.
   * @param {string} line
   */
  add(line) {
    if (this.held) {
      this.held.push(line);
      return false;
    }
    this.lines.push(line);
    if (this.lines.length > KEEP) this.lines.shift();
    this.total++;
    return true;
  }
}

// @ts-check
// Keeping a connection to the workspace's daemon (docs/spec/ui.md, Daemon):
// read where it listens, start it once if it is not running or does not answer there, follow the live
// stream, and try again after 1, 2, 4, 8, then every 15 s when it is lost.
// No DOM here: the app passes in what touches the outside, so tests can too.

/**
 * How long to wait before try number `attempt` (counted from 0).
 * @param {number} attempt
 */
export function retryDelay(attempt) {
  return [1000, 2000, 4000, 8000][attempt] ?? 15000;
}

/**
 * What the bar shows.
 * - `connecting`: the first try is under way;
 * - `starting`: the app is starting the daemon;
 * - `connected`: `conn` and `status` are the daemon's;
 * - `retrying`: not connected; `message` says why, `lost` that it was
 *   connected before, `retryIn` when it tries again (ms).
 * @typedef {(
 *   | { state: "connecting" }
 *   | { state: "starting" }
 *   | { state: "connected", conn: Connection, status: DaemonStatus }
 *   | { state: "retrying", message: string, lost: boolean, retryIn: number }
 * )} LinkView
 */

/**
 * @typedef {object} LinkDeps
 * @property {() => Promise<Connection>} connection where the daemon listens; rejects with a `Problem`
 * @property {() => Promise<void>} startDaemon starts it and resolves once it answers
 * @property {(conn: Connection) => Promise<DaemonStatus>} status `GET /status`
 * @property {(conn: Connection, signal: AbortSignal) => Promise<void>} live follows the live stream; settles when it ends
 * @property {(view: LinkView) => void} onChange
 * @property {(f: () => void, ms: number) => unknown} [setTimer]
 * @property {(id: unknown) => void} [clearTimer]
 */

/** @param {unknown} e */
function problemKind(e) {
  return typeof e === "object" && e !== null && "kind" in e ? String(e.kind) : "";
}

/**
 * Nothing answered at the address in `daemon.json`, as an `HttpError` with
 * status 0 says: a daemon that crashed or was killed left its file behind.
 * @param {unknown} e
 */
function noAnswer(e) {
  return typeof e === "object" && e !== null && "status" in e && e.status === 0;
}

/** @param {unknown} e */
export function messageOf(e) {
  if (typeof e === "string") return e;
  if (typeof e === "object" && e !== null && "message" in e) return String(e.message);
  return String(e);
}

export class Link {
  /** @param {LinkDeps} deps */
  constructor(deps) {
    this.deps = deps;
    this.setTimer = deps.setTimer ?? ((f, ms) => setTimeout(f, ms));
    this.clearTimer = deps.clearTimer ?? ((id) => clearTimeout(/** @type {number} */ (id)));
    this.abort = new AbortController();
    /** Ends the current wait early. @type {(() => void) | null} */
    this.wakeUp = null;
    /** Start the daemon before the next try. */
    this.startNext = false;
  }

  /** Stops for good, for example when another workspace opens. */
  stop() {
    this.abort.abort();
    this.wakeUp?.();
  }

  /** "Retry now". */
  retryNow() {
    this.wakeUp?.();
  }

  /** "Start daemon". */
  startDaemon() {
    this.startNext = true;
    this.wakeUp?.();
  }

  /** @param {number} ms */
  sleep(ms) {
    return new Promise((resolve) => {
      const done = () => {
        this.wakeUp = null;
        resolve(undefined);
      };
      const timer = this.setTimer(done, ms);
      this.wakeUp = () => {
        this.clearTimer(timer);
        done();
      };
    });
  }

  /** Runs until `stop`. */
  async run() {
    const { deps } = this;
    const signal = this.abort.signal;
    let attempt = 0;
    let lost = false;
    // The app starts the daemon once by itself after each loss; after that,
    // only the button does.
    let startedOnce = false;
    /** @param {unknown} e */
    const retry = async (e) => {
      const retryIn = retryDelay(attempt++);
      deps.onChange({ state: "retrying", message: messageOf(e), lost, retryIn });
      await this.sleep(retryIn);
    };
    deps.onChange({ state: "connecting" });
    while (!signal.aborted) {
      if (this.startNext) {
        this.startNext = false;
        startedOnce = true;
        deps.onChange({ state: "starting" });
        try {
          await deps.startDaemon();
        } catch (e) {
          if (!signal.aborted) await retry(e);
          continue;
        }
      }
      /** @type {Connection} */
      let conn;
      try {
        conn = await deps.connection();
        const status = await deps.status(conn);
        if (signal.aborted) return;
        deps.onChange({ state: "connected", conn, status });
      } catch (e) {
        if (signal.aborted) return;
        // No daemon, or none at its file's address: start it. The CLI checks
        // whether one really runs, and leaves a running one alone.
        if ((problemKind(e) === "no_daemon" || noAnswer(e)) && !startedOnce) {
          this.startNext = true;
          continue;
        }
        await retry(e);
        continue;
      }
      if (signal.aborted) return;
      attempt = 0;
      startedOnce = false;
      let ended = /** @type {unknown} */ ("the live stream ended");
      await deps.live(conn, signal).catch((e) => (ended = e));
      if (signal.aborted) return;
      lost = true;
      await retry(ended);
    }
  }
}

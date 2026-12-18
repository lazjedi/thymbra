// @ts-check
// The daemon's local HTTP (docs/spec/interfaces.md, Local HTTP): `fetch`
// with the token from the app's Rust side. The token stays in memory.

/** A request that did not get the answer it wanted. */
export class HttpError extends Error {
  /**
   * @param {number} status the HTTP status; 0 when the daemon did not answer
   * @param {string} message the daemon's `error`, or why there was no answer
   */
  constructor(status, message) {
    super(message);
    this.name = "HttpError";
    this.status = status;
  }
}

export class Daemon {
  /** @param {Connection} conn */
  constructor(conn) {
    this.base = `http://${conn.http}`;
    this.token = conn.token;
  }

  /**
   * @param {string} path
   * @param {RequestInit} [init]
   * @returns {Promise<Response>}
   */
  async request(path, init = {}) {
    /** @type {Response} */
    let res;
    try {
      res = await fetch(this.base + path, {
        ...init,
        headers: { ...init.headers, Authorization: `Bearer ${this.token}` },
        cache: "no-store",
      });
    } catch (e) {
      if (e instanceof DOMException && e.name === "AbortError") throw e;
      throw new HttpError(0, e instanceof Error ? e.message : String(e));
    }
    if (!res.ok) {
      const body = await res.json().catch(() => ({}));
      throw new HttpError(res.status, typeof body.error === "string" ? body.error : res.statusText);
    }
    return res;
  }

  /**
   * @template T
   * @param {string} path
   * @param {AbortSignal} [signal]
   * @returns {Promise<T>}
   */
  async get(path, signal) {
    return (await this.request(path, { signal })).json();
  }

  /**
   * A change, such as an approval. `204 No Content` gives `null`.
   * @template T
   * @param {string} path
   * @param {unknown} [body]
   * @returns {Promise<T | null>}
   */
  async post(path, body = {}) {
    const res = await this.request(path, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    return res.status === 204 ? null : res.json();
  }

  /** @returns {Promise<DaemonStatus>} */
  status() {
    return this.get("/status");
  }

  /** @returns {Promise<ProcedureInfo[]>} */
  procedures() {
    return this.get("/procedures");
  }

  /**
   * @param {string} id
   * @returns {Promise<ProcedureDetail>}
   */
  procedure(id) {
    return this.get(`/procedures/${encodeURIComponent(id)}`);
  }

  /**
   * @param {{procedure?: string, status?: RunStatus}} [filter]
   * @returns {Promise<RunSummary[]>}
   */
  runs(filter = {}) {
    const q = new URLSearchParams(Object.entries(filter).filter(([, v]) => v !== undefined)).toString();
    return this.get(q ? `/runs?${q}` : "/runs");
  }

  /**
   * @param {string} run
   * @param {AbortSignal} [signal]
   * @returns {Promise<RunInfo>}
   */
  run(run, signal) {
    return this.get(`/runs/${encodeURIComponent(run)}`, signal);
  }

  /**
   * A step's output file, masked, as text: the latest attempt without
   * `attempt`, also while it runs.
   * @param {string} run
   * @param {string} step
   * @param {number} [attempt]
   * @returns {Promise<string>}
   */
  async output(run, step, attempt) {
    const q = attempt ? `?attempt=${attempt}` : "";
    const path = `/runs/${encodeURIComponent(run)}/steps/${encodeURIComponent(step)}/output${q}`;
    return (await this.request(path)).text();
  }

  /**
   * `GET /events`, the live stream.
   * @param {AbortSignal} signal
   * @returns {Promise<ReadableStream<Uint8Array>>}
   */
  async events(signal) {
    const res = await this.request("/events", { signal, headers: { Accept: "text/event-stream" } });
    if (!res.body) throw new HttpError(0, "the event stream has no body");
    return res.body;
  }
}

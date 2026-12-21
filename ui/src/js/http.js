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

/**
 * What a person does with a waiting step.
 * @typedef {{kind: "approve"} | {kind: "reject"} | {kind: "complete", choice?: string}
 *   | {kind: "resolve", resolution: "retry" | "mark_done" | "cancel_run"}} StepAnswer
 */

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

  /** The workspace's plugins, with their trust and who uses them. @returns {Promise<PluginList>} */
  plugins() {
    return this.get("/plugins");
  }

  /** The user's secrets by name, and those the workspace uses without a value. @returns {Promise<SecretList>} */
  secrets() {
    return this.get("/secrets");
  }

  /** @returns {Promise<NotificationSettings>} */
  notifications() {
    return this.get("/notifications");
  }

  /**
   * Sends a test message through the daemon; refused while OS
   * notifications are off, or without a webhook.
   * @param {"os" | "webhook"} channel
   */
  async testNotification(channel) {
    await this.post("/notifications/test", { channel });
  }

  /**
   * One page of runs, newest first. `limit` 0: all of them.
   * @param {import("./runlist.js").RunQuery & { before?: string, limit?: number }} [q]
   * @returns {Promise<RunPage>}
   */
  runs(q = {}) {
    const params = new URLSearchParams();
    if (q.procedure !== undefined) params.set("procedure", q.procedure);
    if (q.statuses?.length) params.set("status", q.statuses.join(","));
    if (q.since !== undefined) params.set("since", q.since);
    if (q.before !== undefined) params.set("before", q.before);
    if (q.limit !== undefined) params.set("limit", String(q.limit));
    const s = params.toString();
    return this.get(s ? `/runs?${s}` : "/runs");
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

  // ---------- Changes (docs/spec/ui.md, What a waiting step offers) ----------

  /**
   * Starts a manual run; `inputs` as text, as `thymbra run --input` takes them.
   * @param {string} procedure
   * @param {Record<string, string>} inputs
   * @returns {Promise<StartedRun>}
   */
  async startRun(procedure, inputs) {
    return /** @type {StartedRun} */ (await this.post("/runs", { procedure, inputs }));
  }

  /** @param {string} id */
  async approveProcedure(id) {
    await this.post(`/procedures/${encodeURIComponent(id)}/approve`);
  }

  /** @param {string} run */
  async cancel(run) {
    await this.post(`/runs/${encodeURIComponent(run)}/cancel`);
  }

  /**
   * Answers a waiting step: `approve`, `reject`, `complete` (with the
   * person's `choice`, if the step has choices) or `resolve` (with a
   * `resolution` after an interruption).
   * @param {string} run
   * @param {string} step
   * @param {StepAnswer} answer
   */
  async answer(run, step, answer) {
    const path = `/runs/${encodeURIComponent(run)}/steps/${encodeURIComponent(step)}/${answer.kind}`;
    const body =
      answer.kind === "complete"
        ? answer.choice === undefined
          ? {}
          : { choice: answer.choice }
        : answer.kind === "resolve"
          ? { resolution: answer.resolution }
          : {};
    await this.post(path, body);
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

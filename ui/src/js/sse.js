// @ts-check
// Server-sent events, read with `fetch` and a stream reader, because
// `EventSource` cannot send the token (docs/spec/ui.md, Data). The parser
// follows the HTML standard's rules for `text/event-stream`.

/** @typedef {{ event: string, data: string }} SseMessage */

export class SseParser {
  constructor() {
    this.buffer = "";
    this.event = "";
    /** @type {string[]} */
    this.data = [];
  }

  /**
   * Takes the next piece of the stream; returns the messages it completes.
   * A line may end with CRLF, LF or CR, and a piece may end anywhere.
   * @param {string} chunk
   * @returns {SseMessage[]}
   */
  push(chunk) {
    this.buffer += chunk;
    /** @type {SseMessage[]} */
    const out = [];
    let start = 0;
    for (let i = 0; i < this.buffer.length; i++) {
      const c = this.buffer[i];
      if (c !== "\n" && c !== "\r") continue;
      // A CR at the end may be the first half of a CRLF: wait for more.
      if (c === "\r" && i + 1 === this.buffer.length) break;
      const line = this.buffer.slice(start, i);
      if (c === "\r" && this.buffer[i + 1] === "\n") i++;
      start = i + 1;
      this.line(line, out);
    }
    this.buffer = this.buffer.slice(start);
    return out;
  }

  /** @param {string} line @param {SseMessage[]} out */
  line(line, out) {
    if (line === "") {
      if (this.data.length) out.push({ event: this.event || "message", data: this.data.join("\n") });
      this.event = "";
      this.data = [];
      return;
    }
    if (line.startsWith(":")) return; // a comment, such as the daemon's keep-alive
    const colon = line.indexOf(":");
    const field = colon < 0 ? line : line.slice(0, colon);
    let value = colon < 0 ? "" : line.slice(colon + 1);
    if (value.startsWith(" ")) value = value.slice(1);
    if (field === "event") this.event = value;
    else if (field === "data") this.data.push(value);
    // `id` and `retry` are not used: the daemon replays nothing.
  }
}

/**
 * Reads an event stream until it ends or `signal` aborts. Every piece read,
 * keep-alive comments included, calls `onAlive`.
 * @param {ReadableStream<Uint8Array>} body
 * @param {(m: SseMessage) => void} onMessage
 * @param {() => void} [onAlive]
 */
export async function readEvents(body, onMessage, onAlive = () => {}) {
  const reader = body.getReader();
  // `stream: true` keeps a character split between two pieces whole.
  const decoder = new TextDecoder();
  const parser = new SseParser();
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) return;
      onAlive();
      for (const m of parser.push(decoder.decode(value, { stream: true }))) onMessage(m);
    }
  } finally {
    reader.releaseLock();
  }
}

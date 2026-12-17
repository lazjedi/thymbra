import { test } from "node:test";
import assert from "node:assert/strict";
import { SseParser, readEvents } from "../src/js/sse.js";

test("events with names, data lines and comments", () => {
  const p = new SseParser();
  const got = p.push(': keep-alive\n\nevent: appended\ndata: {"seq":1}\n\ndata: a\ndata: b\n\n');
  assert.deepEqual(got, [
    { event: "appended", data: '{"seq":1}' },
    { event: "message", data: "a\nb" },
  ]);
});

test("a piece may end anywhere, a CRLF included", () => {
  const p = new SseParser();
  const text = "event: output\r\ndata: one\r\n\r\nevent: lagged\rdata: {}\r\r";
  const got = [];
  for (const c of text) got.push(...p.push(c));
  // The last CR may be half of a CRLF, so its line waits for the next piece.
  assert.deepEqual(got, [{ event: "output", data: "one" }]);
  assert.deepEqual(p.push(":"), [{ event: "lagged", data: "{}" }]);
});

test("one leading space is removed; fields without data send nothing", () => {
  const p = new SseParser();
  assert.deepEqual(p.push("event: x\n\ndata:  two\nid: 7\nretry: 10\n\n"), [{ event: "message", data: " two" }]);
  assert.deepEqual(p.push("data\n\n"), [{ event: "message", data: "" }]);
});

test("readEvents decodes the stream and reports every piece", async () => {
  const enc = new TextEncoder();
  // "é" split between two pieces stays one character.
  const bytes = enc.encode("event: output\ndata: café\n\n: ping\n\n");
  const cut = bytes.indexOf(0xc3) + 1;
  const body = new ReadableStream({
    start(c) {
      c.enqueue(bytes.slice(0, cut));
      c.enqueue(bytes.slice(cut));
      c.close();
    },
  });
  const got = [];
  let alive = 0;
  await readEvents(body, (m) => got.push(m), () => alive++);
  assert.deepEqual(got, [{ event: "output", data: "café" }]);
  assert.equal(alive, 2);
});

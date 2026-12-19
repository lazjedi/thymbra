import { test } from "node:test";
import assert from "node:assert/strict";
import { Link, retryDelay } from "../src/js/connection.js";

test("tries again after 1, 2, 4, 8, then every 15 s", () => {
  assert.deepEqual([0, 1, 2, 3, 4, 5, 9].map(retryDelay), [1000, 2000, 4000, 8000, 15000, 15000, 15000]);
});

const conn = { http: "127.0.0.1:1", token: "t", version: "0.0.1", pid: 1 };
const status = { pid: 1, version: "0.0.1", workspace: "/w", started: "", http: conn.http, open_runs: 0, problems: [] };
const noDaemon = { kind: "no_daemon", message: "the daemon is not running" };

/**
 * A link whose waits end at once; `script` answers each call in turn.
 * Stops after `views` views.
 */
function harness(script, views) {
  const log = [];
  const seen = [];
  let link;
  const next = (name) => {
    log.push(name);
    const answer = script[name].shift();
    if (answer instanceof Error || (answer && answer.kind)) return Promise.reject(answer);
    return Promise.resolve(answer);
  };
  const done = new Promise((resolve) => {
    link = new Link({
      connection: () => next("connection"),
      startDaemon: () => next("startDaemon"),
      status: () => next("status"),
      live: () => next("live"),
      onChange: (v) => {
        seen.push(v.state === "retrying" ? `retrying ${v.retryIn} ${v.lost ? "lost" : "first"}` : v.state);
        if (seen.length === views) {
          link.stop();
          resolve();
        }
      },
      setTimer: (f) => (queueMicrotask(f), 0),
      clearTimer: () => {},
    });
  });
  link.run();
  return done.then(() => ({ log, seen }));
}

test("a daemon that is not running is started once, then connected", async () => {
  const { log, seen } = await harness(
    { connection: [noDaemon, conn], startDaemon: [undefined], status: [status], live: [new Promise(() => {})] },
    3,
  );
  assert.deepEqual(seen, ["connecting", "starting", "connected"]);
  assert.deepEqual(log, ["connection", "startDaemon", "connection", "status"]);
});

test("a daemon.json left behind by a daemon that is gone: started once, then connected", async () => {
  const gone = Object.assign(new Error("Failed to fetch"), { status: 0 });
  const { log, seen } = await harness(
    { connection: [conn, conn], status: [gone, status], startDaemon: [undefined], live: [new Promise(() => {})] },
    3,
  );
  assert.deepEqual(seen, ["connecting", "starting", "connected"]);
  assert.deepEqual(log, ["connection", "status", "startDaemon", "connection", "status"]);
});

test("a daemon that answers with an error is not started again", async () => {
  const refused = Object.assign(new Error("wrong token"), { status: 401 });
  const { log, seen } = await harness({ connection: [conn, conn], status: [refused, refused] }, 3);
  assert.deepEqual(seen, ["connecting", "retrying 1000 first", "retrying 2000 first"]);
  assert.deepEqual(log, ["connection", "status", "connection", "status"]);
});

test("after a failed start the app does not start it again by itself", async () => {
  const { log, seen } = await harness(
    { connection: [noDaemon, noDaemon, noDaemon], startDaemon: ["refused"].map((m) => new Error(m)) },
    5,
  );
  assert.deepEqual(seen, ["connecting", "starting", "retrying 1000 first", "retrying 2000 first", "retrying 4000 first"]);
  assert.deepEqual(log, ["connection", "startDaemon", "connection", "connection"]);
});

test("a lost stream reconnects from 1 s again, and starts the daemon once more", async () => {
  const { log, seen } = await harness(
    {
      connection: [conn, noDaemon, conn],
      startDaemon: [undefined],
      status: [status, status],
      live: [new Error("stream ended"), new Promise(() => {})],
    },
    5,
  );
  assert.deepEqual(seen, ["connecting", "connected", "retrying 1000 lost", "starting", "connected"]);
  assert.deepEqual(log, ["connection", "status", "live", "connection", "startDaemon", "connection", "status"]);
});

import { test } from "node:test";
import assert from "node:assert/strict";
import { EVENTS, withEvent } from "../src/js/notifications.js";

test("an event turned on or off keeps the list's order, each once", () => {
  assert.deepEqual(withEvent(["failed"], "waiting", true), ["waiting", "failed"]);
  assert.deepEqual(withEvent(["waiting", "failed"], "failed", true), ["waiting", "failed"]);
  assert.deepEqual(withEvent(["waiting", "failed"], "waiting", false), ["failed"]);
  assert.deepEqual(withEvent([], "cancelled", false), []);
  assert.deepEqual(
    EVENTS.reduce((l, e) => withEvent(l, e, true), /** @type {NotifyEvent[]} */ ([])),
    ["waiting", "failed", "succeeded", "cancelled"],
  );
});

import { test } from "node:test";
import assert from "node:assert/strict";
import { body, initial, problem } from "../src/js/inputs.js";

const who = { name: "who", type: "string", default: null };
const note = { name: "note", type: "string", default: "hi" };
const times = { name: "times", type: "number", default: 2 };
const count = { name: "count", type: "number", default: null };
const dry = { name: "dry", type: "bool", default: true };
const loud = { name: "loud", type: "bool", default: null };

test("fields start with their defaults", () => {
  assert.equal(initial(who), "");
  assert.equal(initial(note), "hi");
  assert.equal(initial(times), "2");
  assert.equal(initial({ ...times, default: 2.5 }), "2.5");
  assert.equal(initial(dry), "true");
  assert.equal(initial(loud), "false");
});

test("what keeps Run off", () => {
  assert.equal(problem(who, ""), "missing");
  assert.equal(problem(who, " "), null);
  // A string with a default may be empty.
  assert.equal(problem(note, ""), null);
  assert.equal(problem(count, ""), "missing");
  assert.equal(problem(times, ""), null);
  for (const n of ["3", "-2.5", ".5", "5.", "+4", "1e3", " 7 "]) assert.equal(problem(count, n), null, n);
  // What the core would refuse.
  for (const n of ["abc", "0x10", "1,5", "Infinity", "NaN", "1 2"]) assert.equal(problem(count, n), "number", n);
  assert.equal(problem(dry, "false"), null);
});

test("the inputs sent, as text", () => {
  const all = [who, note, times, count, dry];
  assert.deepEqual(body(all, { who: "me", note: "", times: "", count: " 4 ", dry: "false" }), {
    who: "me",
    note: "",
    // An empty number with a default leaves it to the core.
    count: "4",
    dry: "false",
  });
  // A field not touched sends its default.
  assert.deepEqual(body([note, times, dry], {}), { note: "hi", times: "2", dry: "true" });
});

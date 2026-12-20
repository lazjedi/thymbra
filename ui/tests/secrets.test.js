import { test } from "node:test";
import assert from "node:assert/strict";
import { nameProblem, setNames, stepUses, unsetOf } from "../src/js/secrets.js";

/** @returns {SecretList} */
const list = (...names) => ({
  secrets: names.map((name) => ({ name, place: "keychain", set_at: "2026-12-20T09:00:00Z", used_by: [] })),
  missing: [],
});

test("a name follows the CLI's rule", () => {
  const taken = new Set(["github_token"]);
  assert.equal(nameProblem("", taken), "empty");
  assert.equal(nameProblem("api-key_2", taken), null);
  assert.equal(nameProblem("api key", taken), "invalid");
  assert.equal(nameProblem("ключ", taken), "invalid");
  assert.equal(nameProblem("a".repeat(64), taken), null);
  assert.equal(nameProblem("a".repeat(65), taken), "invalid");
  assert.equal(nameProblem("github_token", taken), "taken");
});

test("the names without a value, once the list is known", () => {
  assert.deepEqual(unsetOf(["a", "b", "a", "c"], list("b")), ["a", "c"]);
  assert.deepEqual(unsetOf(["a"], null), []);
  assert.deepEqual([...setNames(list("x", "y"))], ["x", "y"]);
  assert.equal(setNames(null).size, 0);
});

test("only procedures with steps that read it fail without it", () => {
  const p = (steps) => ({ kind: "procedure", id: "d", title: "D", path: "procedures/d.md", steps });
  const plugin = { kind: "plugin", id: "m", title: "m", path: "plugins/m", steps: [] };
  const reads = p(["push"]);
  assert.deepEqual(stepUses([p([]), reads, plugin]), [reads]);
});

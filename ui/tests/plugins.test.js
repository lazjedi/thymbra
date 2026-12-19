import { test } from "node:test";
import assert from "node:assert/strict";
import { canTrust, notPassed, pluginOf, removeEffects, startsOpen, trustLook } from "../src/js/plugins.js";

/** @returns {ManifestInfo} */
const manifest = (passes = {}) => ({
  version: "1.0.0",
  command: ["node", "server.js"],
  secrets: [],
  passes: { read: [], write: [], hosts: [], ...passes },
});

/** @returns {PluginInfo} */
const plugin = (o = {}) => ({
  id: "weather",
  path: "plugins/weather",
  trust: "trusted",
  problem: null,
  manifest: manifest(),
  used_by: [],
  waiting: [],
  ...o,
});

test("each trust state has its own look", () => {
  assert.deepEqual(trustLook("trusted"), { sym: "check", tone: "ok" });
  assert.equal(trustLook("not_trusted").tone, "wait");
  assert.equal(trustLook("changed").sym, "warning");
  assert.equal(trustLook("broken").tone, "error");
});

test("a card starts open when the plugin needs the person", () => {
  assert.equal(startsOpen(plugin()), false);
  assert.equal(startsOpen(plugin({ trust: "not_trusted" })), true);
  assert.equal(startsOpen(plugin({ trust: "changed" })), true);
  assert.equal(startsOpen(plugin({ trust: "broken", manifest: null })), true);
  // Trusted, but a step still waits: an earlier version's trust was taken back.
  const wait = { run_id: "01J", procedure_id: "forecast", step: "ask", title: "Ask", since: null };
  assert.equal(startsOpen(plugin({ waiting: [wait] })), true);
});

test("the capabilities a manifest does not pass on are named", () => {
  assert.deepEqual(notPassed(manifest()), ["read", "write", "hosts"]);
  assert.deepEqual(notPassed(manifest({ read: ["--allow"], hosts: ["--host"] })), ["write"]);
  assert.deepEqual(notPassed(manifest({ read: ["-r"], write: ["-w"], hosts: ["-h"] })), []);
});

test("removing splits procedures with steps from those with calls only", () => {
  const forecast = { id: "forecast", title: "Forecast", path: "procedures/forecast.md", steps: ["ask"] };
  const digest = { id: "digest", title: "Digest", path: "procedures/digest.md", steps: [] };
  const fx = removeEffects(plugin({ used_by: [digest, forecast] }));
  assert.deepEqual(fx.invalid, [forecast]);
  assert.deepEqual(fx.calls, [digest]);
});

test("only a readable plugin that is not trusted can be trusted", () => {
  assert.equal(canTrust(plugin()), false);
  assert.equal(canTrust(plugin({ trust: "not_trusted" })), true);
  assert.equal(canTrust(plugin({ trust: "changed" })), true);
  assert.equal(canTrust(plugin({ trust: "broken", manifest: null })), false);
});

test("a step's executor names its plugin", () => {
  assert.equal(pluginOf("plugin:weather"), "weather");
  assert.equal(pluginOf("plugin:shell"), "shell");
  assert.equal(pluginOf("agent"), null);
  assert.equal(pluginOf("human"), null);
});

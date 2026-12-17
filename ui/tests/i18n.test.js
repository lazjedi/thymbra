import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { format, formatTime, setStrings, t, tn } from "../src/js/i18n.js";

test("format fills the names it is given and keeps the others", () => {
  assert.equal(format("The daemon is {daemon}, this app is {app}.", { daemon: "0.2.0", app: 3 }), "The daemon is 0.2.0, this app is 3.");
  assert.equal(format("Hi {who}", {}), "Hi {who}");
});

test("a missing string falls back to English, then to the key", () => {
  setStrings("tr", { "a": "A tr" }, { "a": "A en", "b": "B en" });
  assert.equal(t("a"), "A tr");
  assert.equal(t("b"), "B en");
  assert.equal(t("c"), "c");
});

test("plural forms follow the language", () => {
  setStrings("en", { "n.one": "1 error", "n.other": "{count} errors" });
  assert.equal(tn("n", 1), "1 error");
  assert.equal(tn("n", 0), "0 errors");
  assert.equal(tn("n", 3), "3 errors");
});

test("en.json is flat and every value is a string", () => {
  const en = JSON.parse(readFileSync(new URL("../src/locales/en.json", import.meta.url), "utf8"));
  for (const [k, v] of Object.entries(en)) assert.equal(typeof v, "string", k);
});

test("times use the UI's language for names", () => {
  setStrings("en", {});
  // 06:00 UTC is 18 December in every time zone from UTC-6 to UTC+14.
  assert.match(formatTime("2026-12-18T06:00:00Z"), /Dec/);
});

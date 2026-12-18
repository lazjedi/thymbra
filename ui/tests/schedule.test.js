import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { setStrings } from "../src/js/i18n.js";
import { describe } from "../src/js/schedule.js";

setStrings("en", JSON.parse(readFileSync(new URL("../src/locales/en.json", import.meta.url), "utf8")));

/** A 24-hour clock, so the tests do not depend on the OS's. */
const clock = (/** @type {number} */ h, /** @type {number} */ m) => `${h}:${String(m).padStart(2, "0")}`;
const words = (/** @type {string} */ s) => describe(s, { clock });

test("every <duration>", () => {
  assert.equal(words("every 6h"), "Every 6 hours");
  assert.equal(words("every 1h"), "Every hour");
  assert.equal(words("every 30m"), "Every 30 minutes");
  assert.equal(words("every 90s"), "Every 90 seconds");
  assert.equal(words("every 1d"), "Every day");
  assert.equal(words("every 2d"), "Every 2 days");
});

test("more than once a day, every day", () => {
  assert.equal(words("* * * * *"), "Every minute");
  assert.equal(words("*/15 * * * *"), "Every 15 minutes");
  assert.equal(words("0 * * * *"), "Every hour");
  assert.equal(words("30 * * * *"), "Every hour at :30");
  assert.equal(words("0 */6 * * *"), "Every 6 hours");
  assert.equal(words("5 */2 * * *"), "Every 2 hours at :05");
});

test("steps with uneven gaps are not described", () => {
  // 0, 7, …, 56, then 0 again: four minutes later.
  assert.equal(words("*/7 * * * *"), null);
  assert.equal(words("0 */5 * * *"), null);
});

test("times of day on chosen days", () => {
  assert.equal(words("0 9 * * *"), "Every day at 9:00");
  assert.equal(words("0,30 9 * * *"), "Every day at 9:00 and 9:30");
  assert.equal(words("0 17,9 * * *"), "Every day at 9:00 and 17:00");
  assert.equal(words("0 9 * * MON-FRI"), "Weekdays at 9:00");
  assert.equal(words("0 9 * * 1-5"), "Weekdays at 9:00");
  assert.equal(words("0 10 * * SAT,SUN"), "Weekends at 10:00");
  assert.equal(words("0 10 * * 6,0"), "Weekends at 10:00");
  assert.equal(words("0 9 * * MON"), "Every Monday at 9:00");
  assert.equal(words("0 9 * * mon,thu"), "Every Monday and Thursday at 9:00");
  // Sunday last, as the week is said; 7 is Sunday too.
  assert.equal(words("0 9 * * 7,1,3"), "Every Monday, Wednesday, and Sunday at 9:00");
  assert.equal(words("0 9 * * 0-6"), "Every day at 9:00");
  assert.equal(words("0 0 1 * *"), "Monthly on the 1st at 0:00");
  assert.equal(words("0 8 2,3,22 * *"), "Monthly on the 2nd, 3rd, and 22nd at 8:00");
  assert.equal(words("0 8 11,12,13 * *"), "Monthly on the 11th, 12th, and 13th at 8:00");
});

test("other shapes keep the expression", () => {
  // Both day fields: a day matches either (classic cron).
  assert.equal(words("0 0 1 * MON"), null);
  assert.equal(words("0 9 * 1 *"), null);
  assert.equal(words("*/15 9-17 * * 1-5"), null);
  assert.equal(words("0 9 1-7 * *"), null);
  assert.equal(words("0 9 * * */2"), null);
  assert.equal(words("0,15,30,45 9,17 * * *"), null); // too many times for a sentence
  assert.equal(words("0 9 * *"), null);
  assert.equal(words("@daily"), null);
});

// @ts-check
// UI strings: every one is in locales/<lang>.json (ADR-014). v1 ships `en`;
// another language falls back to it, string by string.

/** @type {Record<string, string>} */
let strings = {};
/** @type {Record<string, string>} */
let fallback = {};
/** The language of `strings`, for plural rules. */
let lang = "en";

/**
 * Fills `{name}` in `template` from `vars`. A name `vars` lacks stays as it
 * is, so a missing value shows instead of vanishing.
 * @param {string} template
 * @param {Record<string, string | number>} [vars]
 */
export function format(template, vars = {}) {
  return template.replace(/\{(\w+)\}/g, (whole, name) =>
    Object.hasOwn(vars, name) ? String(vars[name]) : whole,
  );
}

/**
 * The string for `key`, in the chosen language, else in English, else the
 * key itself.
 * @param {string} key
 * @param {Record<string, string | number>} [vars]
 */
export function t(key, vars) {
  return format(strings[key] ?? fallback[key] ?? key, vars);
}

/**
 * A string that depends on a number: `<key>.one`, `<key>.other`, … as the
 * language's plural rules pick, with `{count}` filled in.
 * @param {string} key
 * @param {number} count
 * @param {Record<string, string | number>} [vars]
 * @param {Intl.PluralRuleType} [type] `ordinal` for "1st", "2nd"
 */
export function tn(key, count, vars = {}, type = "cardinal") {
  const exact = `${key}.${new Intl.PluralRules(lang, { type }).select(count)}`;
  const known = Object.hasOwn(strings, exact) || Object.hasOwn(fallback, exact);
  return t(known ? exact : `${key}.other`, { count, ...vars });
}

/** The language of the strings in use, e.g. `en`. */
export const language = () => lang;

/**
 * A time of day as the UI shows it, e.g. "9:05 AM" or "09:05": with the
 * 12- or 24-hour clock the OS uses. It is a wall-clock time, in no zone.
 * @param {number} hour 0 to 23
 * @param {number} minute 0 to 59
 */
export function formatClock(hour, minute) {
  const { hourCycle } = new Intl.DateTimeFormat(undefined, { hour: "numeric" }).resolvedOptions();
  return new Intl.DateTimeFormat(lang, { hour: "numeric", minute: "2-digit", hourCycle, timeZone: "UTC" }).format(
    new Date(Date.UTC(2000, 0, 1, hour, minute)),
  );
}

/**
 * A moment as the UI shows it, e.g. "Fri, Dec 18, 09:00": names in the UI's
 * language, with the 12- or 24-hour clock the OS uses.
 * @param {string} at RFC 3339
 */
export function formatTime(at) {
  const { hourCycle } = new Intl.DateTimeFormat(undefined, { hour: "numeric" }).resolvedOptions();
  return new Intl.DateTimeFormat(lang, {
    weekday: "short",
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
    hourCycle,
  }).format(new Date(at));
}

/**
 * A log line's time, with seconds: "18:46:49" on the day of `now`, else
 * with its day too, "Dec 19, 18:46:49".
 * @param {number} at ms
 * @param {number} now
 */
export function formatLogTime(at, now) {
  const { hourCycle } = new Intl.DateTimeFormat(undefined, { hour: "numeric" }).resolvedOptions();
  const d = new Date(at);
  const today = d.toDateString() === new Date(now).toDateString();
  return new Intl.DateTimeFormat(lang, {
    day: today ? undefined : "numeric",
    month: today ? undefined : "short",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hourCycle,
  }).format(d);
}

/**
 * A day as the UI shows it, e.g. "Fri, Dec 18", with the year when it is
 * not the year of `now`.
 * @param {number} day ms, a moment of that day
 * @param {number} now
 */
export function formatDay(day, now) {
  const d = new Date(day);
  return new Intl.DateTimeFormat(lang, {
    weekday: "short",
    day: "numeric",
    month: "short",
    year: d.getFullYear() === new Date(now).getFullYear() ? undefined : "numeric",
  }).format(d);
}

/**
 * Sets the strings, for the app and for tests.
 * @param {string} language
 * @param {Record<string, string>} chosen
 * @param {Record<string, string>} [english]
 */
export function setStrings(language, chosen, english = chosen) {
  lang = language;
  strings = chosen;
  fallback = english;
}

/**
 * Loads `locales/en.json` and, if `language` is another, its own file. A
 * locale that is missing or broken leaves English.
 * @param {string} language
 */
export async function loadStrings(language) {
  const english = await readLocale("en");
  if (language === "en") return setStrings("en", english);
  try {
    setStrings(language, await readLocale(language), english);
  } catch {
    setStrings("en", english);
  }
}

/** @param {string} language @returns {Promise<Record<string, string>>} */
async function readLocale(language) {
  if (!/^[a-z]{2,3}(-[A-Za-z0-9]+)?$/.test(language)) throw new Error(`not a language: ${language}`);
  const res = await fetch(`locales/${language}.json`);
  if (!res.ok) throw new Error(`locales/${language}.json: ${res.status}`);
  return res.json();
}

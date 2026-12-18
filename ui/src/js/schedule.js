// @ts-check
// A procedure's `schedule` in words (docs/spec/ui.md, Window): "Weekdays at
// 9:00 AM", "Every 6 hours". It knows the common shapes only; for any other
// it gives `null` and the UI shows the expression as written. Its words
// must never claim more than the expression says, so a step like `*/7`,
// which does not divide the hour evenly, is not "every 7 minutes".
// The expression is valid: the core checked it (docs/spec/procedure-format.md).

import { formatClock, language, t, tn } from "./i18n.js";

/** At most this many times of day in one sentence. */
const MAX_TIMES = 4;

const DAY_NAMES = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

/**
 * The schedule in words, or `null` when it is not one of the shapes this
 * knows.
 * @param {string} schedule `every <duration>` or a 5-field cron expression
 * @param {{clock?: (hour: number, minute: number) => string}} [o] how a time
 *   of day is written; tests give their own
 * @returns {string | null}
 */
export function describe(schedule, o = {}) {
  const clock = o.clock ?? formatClock;
  const text = schedule.trim();
  const every = /^every\s+(\d+)([smhd])$/i.exec(text);
  if (every) return tn(`sched.every.${every[2].toLowerCase()}`, Number(every[1]));
  const f = text.split(/\s+/);
  if (f.length !== 5) return null;
  const [min, hour, dom, mon, dow] = f;
  if (mon !== "*") return null;

  // More than once an hour or a day, on every day.
  if (dom === "*" && dow === "*") {
    const freq = frequency(min, hour);
    if (freq) return freq;
  }

  const minutes = values(min, 0, 59);
  const hours = values(hour, 0, 23);
  if (!minutes || !hours || minutes.length * hours.length > MAX_TIMES) return null;
  const times = list(
    hours.flatMap((h) => minutes.map((m) => [h, m])).map(([h, m]) => clock(h, m)),
  );

  // Classic cron: with both day fields restricted a day matches either; too
  // much for one sentence.
  if (dom !== "*" && dow !== "*") return null;
  if (dom === "*" && dow === "*") return t("sched.daily", { times });
  if (dom !== "*") {
    const days = values(dom, 1, 31);
    return days ? t("sched.monthly", { days: list(days.map(ordinal)), times }) : null;
  }
  const days = weekdays(dow);
  if (!days) return null;
  const key = days.join(",");
  if (key === "0,1,2,3,4,5,6") return t("sched.daily", { times });
  if (key === "1,2,3,4,5") return t("sched.weekdays", { times });
  if (key === "0,6") return t("sched.weekends", { times });
  // The week from Monday, as people say the days.
  const named = [...days.filter((d) => d > 0), ...days.filter((d) => d === 0)].map(dayName);
  return t("sched.weekly", { days: list(named), times });
}

/**
 * `* * …`, `*\/15 * …`, `30 * …`, `0 *\/6 …`: a frequency, or `null`.
 * @param {string} min
 * @param {string} hour
 */
function frequency(min, hour) {
  const minStep = step(min, 60);
  const minute = values(min, 0, 59);
  if (hour === "*") {
    if (min === "*") return t("sched.every_minute");
    if (minStep) return tn("sched.every.m", minStep);
    if (minute?.length === 1) {
      return minute[0] === 0 ? tn("sched.every.h", 1) : t("sched.hourly_at", { minute: pad(minute[0]) });
    }
    return null;
  }
  const hourStep = step(hour, 24);
  if (hourStep && minute?.length === 1) {
    return minute[0] === 0
      ? tn("sched.every.h", hourStep)
      : tn("sched.every_hours_at", hourStep, { minute: pad(minute[0]) });
  }
  return null;
}

/**
 * `*\/n` with `n` dividing `whole`, so the gaps are all the same: `n`, else `null`.
 * @param {string} field
 * @param {number} whole
 */
function step(field, whole) {
  const m = /^\*\/(\d+)$/.exec(field);
  if (!m) return null;
  const n = Number(m[1]);
  return n > 1 && whole % n === 0 ? n : null;
}

/**
 * A field of plain numbers, `5` or `0,30`: them, sorted, else `null`.
 * @param {string} field
 * @param {number} lo
 * @param {number} hi
 */
function values(field, lo, hi) {
  if (!/^\d+(,\d+)*$/.test(field)) return null;
  const out = [...new Set(field.split(",").map(Number))].sort((a, b) => a - b);
  return out.every((n) => n >= lo && n <= hi) ? out : null;
}

/**
 * A day-of-week field of days and ranges, `MON-FRI` or `1,4`: the days
 * from 0 (Sunday) to 6, else `null`.
 * @param {string} field
 */
function weekdays(field) {
  /** @param {string} s */
  const day = (s) => {
    const i = DAY_NAMES.indexOf(s.toUpperCase());
    const n = i >= 0 ? i : /^\d$/.test(s) ? Number(s) : -1;
    return n >= 0 && n <= 7 ? n : null;
  };
  const days = new Set();
  for (const part of field.split(",")) {
    const [a, b, ...rest] = part.split("-");
    const from = day(a);
    const to = b === undefined ? from : day(b);
    if (rest.length || from === null || to === null || to < from) return null;
    for (let d = from; d <= to; d++) days.add(d % 7);
  }
  return [...days].sort((x, y) => x - y);
}

/** "Monday", in the UI's language. @param {number} d 0 is Sunday */
function dayName(d) {
  // 2026-01-04 was a Sunday.
  return new Intl.DateTimeFormat(language(), { weekday: "long", timeZone: "UTC" }).format(
    new Date(Date.UTC(2026, 0, 4 + d)),
  );
}

/** "1st", "22nd". @param {number} n */
function ordinal(n) {
  return tn("sched.nth", n, {}, "ordinal");
}

/** "a, b and c", in the UI's language. @param {string[]} items */
function list(items) {
  return new Intl.ListFormat(language(), { type: "conjunction" }).format(items);
}

/** @param {number} n */
const pad = (n) => String(n).padStart(2, "0");

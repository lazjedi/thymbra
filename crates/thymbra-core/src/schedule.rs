//! The `schedule:` field: a 5-field cron expression or `every <duration>`
//! (ADR-001, `docs/spec/procedure-format.md`).
//!
//! Parsing and checking the expression, and computing its occurrences:
//!
//! - `every <duration>` fires at `k × duration` after the Unix epoch, in UTC.
//!   Time zones and DST do not touch it.
//! - Cron fires on local wall-clock times in the procedure's `tz`. A local
//!   time that does not exist (DST forward gap) moves to the first valid
//!   instant after the gap; a local time that occurs twice (DST backward) fires
//!   once, at its first instant (ADR-001).

use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::{AmbiguousOffset, TimeZone};

use crate::duration::Duration;

/// A parsed `schedule:` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Schedule {
    Cron(Cron),
    /// `every <duration>`: occurrences at `k × duration` after the Unix epoch, UTC.
    Every(Duration),
}

/// A 5-field cron expression: minute, hour, day of month, month, day of week.
///
/// Each field is stored as a bit set of allowed values.
///
/// Day of month and day of week follow classic (Vixie) cron: when *both* fields
/// are restricted (neither starts with `*`), a day matches if *either* matches.
/// Otherwise both must match, which means only the restricted one counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    source: String,
    /// Bits 0–59.
    pub minutes: u64,
    /// Bits 0–23.
    pub hours: u64,
    /// Bits 1–31.
    pub days_of_month: u64,
    /// Bits 1–12.
    pub months: u64,
    /// Bits 0–6, Sunday = 0 (`7` is folded into 0).
    pub days_of_week: u64,
    /// The day-of-month field does not start with `*`.
    pub dom_restricted: bool,
    /// The day-of-week field does not start with `*`.
    pub dow_restricted: bool,
}

/// Why a `schedule:` value was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScheduleError {
    #[error(
        "expected 5 cron fields (minute hour day-of-month month day-of-week) or `every <duration>`, found {0} field(s)"
    )]
    FieldCount(usize),
    #[error("cron {field}: {message}")]
    Field {
        field: &'static str,
        message: String,
    },
    #[error("`every` needs a duration greater than 0, e.g. `every 6h`: {0}")]
    Every(String),
    #[error("`{0}` shortcuts are not supported; write the 5 cron fields, e.g. `0 0 * * *`")]
    Shortcut(String),
}

impl FromStr for Schedule {
    type Err = ScheduleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if let Some(rest) = s.strip_prefix("every ") {
            let rest = rest.trim();
            let d: Duration = rest
                .parse()
                .map_err(|_| ScheduleError::Every(rest.into()))?;
            if d.is_zero() {
                return Err(ScheduleError::Every(rest.into()));
            }
            return Ok(Schedule::Every(d));
        }
        if s.starts_with('@') {
            return Err(ScheduleError::Shortcut(s.into()));
        }
        Cron::parse(s).map(Schedule::Cron)
    }
}

impl fmt::Display for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Schedule::Cron(c) => f.write_str(&c.source),
            Schedule::Every(d) => write!(f, "every {d}"),
        }
    }
}

impl Schedule {
    /// The first occurrence strictly after `after`, in `tz` (ignored by
    /// `every`). `None` if there is none (a cron that never fires, or the end
    /// of the supported time range).
    pub fn next_after(&self, after: Timestamp, tz: &TimeZone) -> Option<Timestamp> {
        match self {
            Schedule::Every(d) => {
                let step = i64::try_from(d.as_secs()).ok()?;
                let k = after.as_second().div_euclid(step) + 1;
                Timestamp::from_second(k.checked_mul(step)?).ok()
            }
            Schedule::Cron(c) => c.next_after(after, tz),
        }
    }

    /// Occurrences after `after` up to and including `until`, in order.
    pub fn between<'a>(
        &'a self,
        after: Timestamp,
        until: Timestamp,
        tz: &'a TimeZone,
    ) -> impl Iterator<Item = Timestamp> + 'a {
        let mut last = after;
        std::iter::from_fn(move || {
            let next = self.next_after(last, tz).filter(|t| *t <= until)?;
            last = next;
            Some(next)
        })
    }
}

/// How far ahead [`Cron::next_civil`] looks for a matching day: long enough
/// for `0 0 29 2 *` across a century year without a leap day (2100).
const SEARCH_DAYS: u32 = 366 * 9;

impl Cron {
    fn next_after(&self, after: Timestamp, tz: &TimeZone) -> Option<Timestamp> {
        if !self.can_fire() {
            return None;
        }
        // Local times map to instants in the same order (a gap's times all go
        // to its end, a fold's to their first instant), so the answer is the
        // first matching local time from `after`'s own local time on whose
        // instant is later than `after`. Inside a fold, some local times
        // after it still map before it; they are passed over.
        let mut from = after.to_zoned_datetime(tz.clone()).datetime();
        loop {
            let civil = self.next_civil(from)?;
            let instant = instant_of(civil, tz)?;
            if instant > after {
                return Some(instant);
            }
            from = civil.checked_add(jiff::SignedDuration::from_mins(1)).ok()?;
        }
    }

    /// The first whole minute at or after `from` that the expression matches,
    /// as a local (civil) time.
    fn next_civil(&self, from: DateTime) -> Option<DateTime> {
        let mut date = from.date();
        // Minutes into the day from which a match counts; 0 after the first day.
        let mut start = u32::from(from.hour() as u8) * 60
            + u32::from(from.minute() as u8)
            + u32::from(from.second() > 0 || from.subsec_nanosecond() > 0);
        for _ in 0..SEARCH_DAYS {
            if self.matches_day(date) {
                for h in (start / 60)..24 {
                    if self.hours & (1 << h) == 0 {
                        continue;
                    }
                    let first_minute = if h == start / 60 { start % 60 } else { 0 };
                    if let Some(m) = (first_minute..60).find(|m| self.minutes & (1 << m) != 0) {
                        return Some(date.at(h as i8, m as i8, 0, 0));
                    }
                }
            }
            date = date.tomorrow().ok()?;
            start = 0;
        }
        None
    }

    /// The month matches, and the day under the Vixie rule: day of month OR
    /// day of week when both fields are restricted, otherwise AND (a `*`
    /// field allows every day, `*/2` only its own days).
    fn matches_day(&self, date: Date) -> bool {
        let bit = |set: u64, v: i8| set & (1 << v) != 0;
        if !bit(self.months, date.month()) {
            return false;
        }
        let dom = bit(self.days_of_month, date.day());
        let dow = bit(self.days_of_week, date.weekday().to_sunday_zero_offset());
        if self.dom_restricted && self.dow_restricted {
            dom || dow
        } else {
            dom && dow
        }
    }
}

/// The instant a local time stands for, by the DST rules above.
fn instant_of(civil: DateTime, tz: &TimeZone) -> Option<Timestamp> {
    let ambiguous = tz.to_ambiguous_timestamp(civil);
    match ambiguous.offset() {
        // In a gap, `earlier` is the same wall-clock time read with the old
        // offset, an instant before the gap; the first transition after it is
        // where the gap ends.
        AmbiguousOffset::Gap { .. } => {
            let before = ambiguous.earlier().ok()?;
            tz.following(before).next().map(|t| t.timestamp())
        }
        AmbiguousOffset::Unambiguous { .. } | AmbiguousOffset::Fold { .. } => {
            ambiguous.earlier().ok()
        }
    }
}

/// Field name, smallest and largest value, and accepted names (index = value - min).
struct FieldSpec {
    name: &'static str,
    min: u32,
    max: u32,
    names: &'static [&'static str],
}

const MINUTE: FieldSpec = FieldSpec {
    name: "minute",
    min: 0,
    max: 59,
    names: &[],
};
const HOUR: FieldSpec = FieldSpec {
    name: "hour",
    min: 0,
    max: 23,
    names: &[],
};
const DOM: FieldSpec = FieldSpec {
    name: "day of month",
    min: 1,
    max: 31,
    names: &[],
};
const MONTH: FieldSpec = FieldSpec {
    name: "month",
    min: 1,
    max: 12,
    names: &[
        "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
    ],
};
// 0–7: both 0 and 7 are Sunday.
const DOW: FieldSpec = FieldSpec {
    name: "day of week",
    min: 0,
    max: 7,
    names: &["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"],
};

impl Cron {
    fn parse(s: &str) -> Result<Cron, ScheduleError> {
        let fields: Vec<&str> = s.split_whitespace().collect();
        let [minute, hour, dom, month, dow] = fields[..] else {
            return Err(ScheduleError::FieldCount(fields.len()));
        };
        let mut days_of_week = parse_field(dow, &DOW)?;
        if days_of_week & (1 << 7) != 0 {
            days_of_week = (days_of_week & !(1 << 7)) | 1; // 7 → Sunday (0)
        }
        Ok(Cron {
            source: fields.join(" "),
            minutes: parse_field(minute, &MINUTE)?,
            hours: parse_field(hour, &HOUR)?,
            days_of_month: parse_field(dom, &DOM)?,
            months: parse_field(month, &MONTH)?,
            days_of_week,
            dom_restricted: !dom.starts_with('*'),
            dow_restricted: !dow.starts_with('*'),
        })
    }

    /// `false` when no date can ever match, e.g. `0 0 30 2 *` (February 30th).
    /// The validator turns this into a warning.
    pub fn can_fire(&self) -> bool {
        if !self.dom_restricted || self.dow_restricted {
            // Either any day of the month is allowed, or the day-of-week field
            // also selects days (OR rule) and every weekday occurs in every month.
            return true;
        }
        // Longest month length, counting February as 29 days (leap years).
        const DAYS: [u32; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        (1..=12u32).any(|m| {
            self.months & (1 << m) != 0
                && (1..=DAYS[m as usize - 1]).any(|d| self.days_of_month & (1 << d) != 0)
        })
    }
}

/// Parses one cron field: `*`, `5`, `1-5`, `*/15`, `10-50/10`, `MON-FRI`, and
/// comma lists of these.
fn parse_field(field: &str, spec: &FieldSpec) -> Result<u64, ScheduleError> {
    let err = |message: String| ScheduleError::Field {
        field: spec.name,
        message,
    };
    let mut bits = 0u64;
    for item in field.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((r, s)) => {
                let step: u32 = s
                    .parse()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or_else(|| err(format!("invalid step `{s}` in `{item}`")))?;
                (r, step)
            }
            None => (item, 1),
        };
        let (lo, hi) = if range == "*" {
            (spec.min, spec.max)
        } else if let Some((a, b)) = range.split_once('-') {
            (value(a, spec).map_err(err)?, value(b, spec).map_err(err)?)
        } else {
            let v = value(range, spec).map_err(err)?;
            // `5/10` means "from 5 to the end, every 10th".
            if step > 1 { (v, spec.max) } else { (v, v) }
        };
        if lo > hi {
            return Err(err(format!(
                "range `{range}` runs backwards; write it as two ranges joined by `,`"
            )));
        }
        for v in (lo..=hi).step_by(step as usize) {
            bits |= 1 << v;
        }
    }
    Ok(bits)
}

/// A number or a name (`JAN`, `mon`) within the field's range.
fn value(s: &str, spec: &FieldSpec) -> Result<u32, String> {
    if let Some(i) = spec.names.iter().position(|n| n.eq_ignore_ascii_case(s)) {
        return Ok(spec.min + i as u32);
    }
    match s.parse::<u32>() {
        Ok(v) if (spec.min..=spec.max).contains(&v) => Ok(v),
        Ok(v) => Err(format!("{v} is outside {}–{}", spec.min, spec.max)),
        Err(_) => Err(format!("invalid value `{s}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cron(s: &str) -> Cron {
        match s.parse::<Schedule>().unwrap() {
            Schedule::Cron(c) => c,
            other => panic!("not cron: {other:?}"),
        }
    }

    fn bits(values: &[u32]) -> u64 {
        values.iter().fold(0, |b, v| b | 1 << v)
    }

    #[test]
    fn every_duration() {
        assert_eq!(
            "every 6h".parse(),
            Ok(Schedule::Every(Duration::from_secs(21_600)))
        );
        assert_eq!(
            "every  1m ".parse(),
            Ok(Schedule::Every(Duration::from_secs(60)))
        );
        assert!("every 0s".parse::<Schedule>().is_err());
        assert!("every six hours".parse::<Schedule>().is_err());
        assert_eq!(
            "every 90m".parse::<Schedule>().unwrap().to_string(),
            "every 90m"
        );
    }

    #[test]
    fn spec_example_monday_nine() {
        let c = cron("0 9 * * MON");
        assert_eq!(c.minutes, bits(&[0]));
        assert_eq!(c.hours, bits(&[9]));
        assert_eq!(c.days_of_week, bits(&[1]));
        assert!(!c.dom_restricted);
        assert!(c.dow_restricted);
    }

    #[test]
    fn lists_ranges_steps_and_names() {
        let c = cron("*/15 8-18/2 1,15 jan-mar,DEC mon-fri");
        assert_eq!(c.minutes, bits(&[0, 15, 30, 45]));
        assert_eq!(c.hours, bits(&[8, 10, 12, 14, 16, 18]));
        assert_eq!(c.days_of_month, bits(&[1, 15]));
        assert_eq!(c.months, bits(&[1, 2, 3, 12]));
        assert_eq!(c.days_of_week, bits(&[1, 2, 3, 4, 5]));
    }

    #[test]
    fn start_with_step_runs_to_end() {
        assert_eq!(cron("5/20 * * * *").minutes, bits(&[5, 25, 45]));
    }

    #[test]
    fn sunday_as_seven() {
        assert_eq!(cron("0 0 * * 7").days_of_week, bits(&[0]));
        assert_eq!(cron("0 0 * * 5-7").days_of_week, bits(&[0, 5, 6]));
    }

    #[test]
    fn star_step_counts_as_unrestricted_like_vixie_cron() {
        let c = cron("0 0 */2 * MON");
        assert!(!c.dom_restricted);
        assert!(c.dow_restricted);
    }

    #[test]
    fn rejects_bad_expressions() {
        for s in [
            "* * * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * * 13 *",
            "* * * * 8",
            "*/0 * * * *",
            "5-1 * * * *",
            "a * * * *",
            "* * * FOO *",
            "1,,2 * * * *",
            "@daily",
            "",
        ] {
            assert!(s.parse::<Schedule>().is_err(), "accepted {s:?}");
        }
    }

    #[test]
    fn error_names_the_field() {
        let e = "0 25 * * *".parse::<Schedule>().unwrap_err();
        assert_eq!(e.to_string(), "cron hour: 25 is outside 0–23");
    }

    #[test]
    fn never_firing_expressions() {
        assert!(!cron("0 0 30 2 *").can_fire());
        assert!(!cron("0 0 31 4,6,9,11 *").can_fire());
        assert!(cron("0 0 29 2 *").can_fire()); // leap years
        assert!(cron("0 0 31 1-3 *").can_fire());
        // Both day fields restricted: OR rule, Mondays in February exist.
        assert!(cron("0 0 30 2 MON").can_fire());
        assert!(cron("* * * * *").can_fire());
    }

    #[test]
    fn display_keeps_source_normalised() {
        assert_eq!(
            "0  9 * *   MON".parse::<Schedule>().unwrap().to_string(),
            "0 9 * * MON"
        );
    }

    // -----------------------------------------------------------------------
    // Occurrences (docs/testing/scheduling-test-plan.md)

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn tz(name: &str) -> TimeZone {
        TimeZone::get(name).unwrap()
    }

    fn sched(s: &str) -> Schedule {
        s.parse().unwrap()
    }

    /// Occurrences in `(after, until]`, as UTC strings.
    fn list(s: &str, zone: &str, after: &str, until: &str) -> Vec<String> {
        let (schedule, zone) = (sched(s), tz(zone));
        schedule
            .between(ts(after), ts(until), &zone)
            .map(|t| t.to_string())
            .collect()
    }

    #[test]
    fn s1_monday_nine_in_istanbul() {
        // 2026-12-14 is a Monday; Istanbul is UTC+3 all year.
        assert_eq!(
            list(
                "0 9 * * MON",
                "Europe/Istanbul",
                "2026-12-10T00:00:00Z",
                "2026-12-22T00:00:00Z"
            ),
            ["2026-12-14T06:00:00Z", "2026-12-21T06:00:00Z"]
        );
    }

    #[test]
    fn s2_every_is_aligned_to_the_epoch() {
        let s = sched("every 6h");
        let utc = TimeZone::UTC;
        let next = s.next_after(ts("2026-12-14T07:13:00Z"), &utc).unwrap();
        assert_eq!(next, ts("2026-12-14T12:00:00Z"));
        assert_eq!(s.next_after(next, &utc), Some(ts("2026-12-14T18:00:00Z")));
        // An occurrence itself is not "after" itself.
        assert_eq!(
            s.next_after(ts("2026-12-14T12:00:00Z"), &utc),
            Some(ts("2026-12-14T18:00:00Z"))
        );
        // The zone does not matter.
        assert_eq!(
            s.next_after(ts("2026-12-14T07:13:00Z"), &tz("Europe/Istanbul")),
            Some(next)
        );
    }

    #[test]
    fn s3_a_time_in_the_spring_gap_moves_to_the_gap_end() {
        // New York, 2026-03-08: 02:00 EST jumps to 03:00 EDT (07:00Z).
        assert_eq!(
            list(
                "30 2 * * *",
                "America/New_York",
                "2026-03-07T12:00:00Z",
                "2026-03-09T12:00:00Z"
            ),
            [
                "2026-03-08T07:00:00Z", // 03:00 EDT, the first instant after the gap
                "2026-03-09T06:30:00Z", // 02:30 EDT
            ]
        );
        // Several times inside the gap still give one occurrence.
        assert_eq!(
            list(
                "*/20 2 * * *",
                "America/New_York",
                "2026-03-08T05:00:00Z",
                "2026-03-08T08:00:00Z"
            ),
            ["2026-03-08T07:00:00Z"]
        );
    }

    #[test]
    fn s4_a_time_in_the_autumn_fold_runs_once() {
        // New York, 2026-11-01: 02:00 EDT falls back to 01:00 EST; 01:30 occurs
        // at 05:30Z and again at 06:30Z.
        assert_eq!(
            list(
                "30 1 * * *",
                "America/New_York",
                "2026-10-31T12:00:00Z",
                "2026-11-02T12:00:00Z"
            ),
            ["2026-11-01T05:30:00Z", "2026-11-02T06:30:00Z"]
        );
        // Asked from inside the second pass, the second 01:30 is not offered.
        assert_eq!(
            list(
                "30 1 * * *",
                "America/New_York",
                "2026-11-01T06:10:00Z",
                "2026-11-01T23:00:00Z"
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn s5_every_hour_ignores_dst() {
        for (zone, day) in [
            ("America/New_York", "2026-03-08"),
            ("America/New_York", "2026-11-01"),
            ("Europe/Berlin", "2026-03-29"),
            ("Europe/Berlin", "2026-10-25"),
        ] {
            let start = format!("{day}T00:00:00Z");
            let end = format!("{day}T23:59:59Z");
            let n = list("every 1h", zone, &start, &end).len() + 1; // + 00:00 itself
            assert_eq!(n, 24, "{zone} {day}");
        }
        // Local times shift by an hour: 12:00Z is 08:00 EDT, 07:00 EST.
        let ny = tz("America/New_York");
        let local = |s: &str| ts(s).to_zoned_datetime(ny.clone()).hour();
        assert_eq!(local("2026-10-31T12:00:00Z"), 8);
        assert_eq!(local("2026-11-02T12:00:00Z"), 7);
    }

    #[test]
    fn s21_never_firing_cron_has_no_occurrences() {
        let s = sched("0 0 30 2 *");
        assert_eq!(
            s.next_after(ts("2026-01-01T00:00:00Z"), &TimeZone::UTC),
            None
        );
    }

    #[test]
    fn s22_leap_day_only_in_leap_years() {
        assert_eq!(
            list(
                "0 0 29 2 *",
                "UTC",
                "2026-01-01T00:00:00Z",
                "2033-01-01T00:00:00Z"
            ),
            ["2028-02-29T00:00:00Z", "2032-02-29T00:00:00Z"]
        );
        // 2100 is not a leap year: the next one after 2096 is 2104.
        let s = sched("0 0 29 2 *");
        assert_eq!(
            s.next_after(ts("2096-03-01T00:00:00Z"), &TimeZone::UTC),
            Some(ts("2104-02-29T00:00:00Z"))
        );
        // Month ends: the 31st only in long months.
        assert_eq!(
            list(
                "0 12 31 * *",
                "UTC",
                "2026-01-01T00:00:00Z",
                "2026-06-01T00:00:00Z"
            )
            .len(),
            3 // January, March, May
        );
    }

    #[test]
    fn vixie_day_rules() {
        // Both day fields restricted: the 1st OR a Monday.
        // 2026-06-01 is a Monday, and excluded: occurrences are after `after`.
        assert_eq!(
            list(
                "0 0 1 * MON",
                "UTC",
                "2026-06-01T00:00:00Z",
                "2026-07-07T00:00:00Z"
            ),
            [
                "2026-06-08T00:00:00Z",
                "2026-06-15T00:00:00Z",
                "2026-06-22T00:00:00Z",
                "2026-06-29T00:00:00Z",
                "2026-07-01T00:00:00Z", // a Wednesday, the 1st
                "2026-07-06T00:00:00Z",
            ]
        );
        // `*/2` counts as unrestricted, so it is AND: odd days that are Mondays.
        assert_eq!(
            list(
                "0 0 */2 * MON",
                "UTC",
                "2026-06-01T00:00:00Z",
                "2026-07-01T00:00:00Z"
            ),
            ["2026-06-15T00:00:00Z", "2026-06-29T00:00:00Z"]
        );
    }

    #[test]
    fn cron_matches_minutes_and_skips_seconds() {
        assert_eq!(
            list(
                "*/15 * * * *",
                "UTC",
                "2026-01-01T00:07:30Z",
                "2026-01-01T01:00:00Z"
            ),
            [
                "2026-01-01T00:15:00Z",
                "2026-01-01T00:30:00Z",
                "2026-01-01T00:45:00Z",
                "2026-01-01T01:00:00Z"
            ]
        );
        // `after` with seconds inside a matching minute: that minute is past.
        assert_eq!(
            sched("* * * * *").next_after(ts("2026-01-01T00:00:00.5Z"), &TimeZone::UTC),
            Some(ts("2026-01-01T00:01:00Z"))
        );
    }

    /// For many expressions, zones and start times: occurrences strictly
    /// increase and agree with a minute-by-minute check.
    #[test]
    fn occurrences_increase_and_match_brute_force() {
        let exprs = [
            "* * * * *",
            "*/7 * * * *",
            "30 2 * * *",
            "0,30 1-3 * * *",
            "15 */5 * * MON-FRI",
            "0 0 1,15 * *",
            "45 23 * 3,10,11 SUN",
            "0 12 13 * FRI",
        ];
        let zones = [
            "UTC",
            "America/New_York",
            "Europe/Berlin",
            "Europe/Istanbul",
        ];
        // Spans the 2026 DST changes of both zones.
        let starts = [
            "2026-03-07T00:00:00Z",
            "2026-03-28T00:00:00Z",
            "2026-10-24T00:00:00Z",
            "2026-10-31T00:00:00Z",
        ];
        let mut seed: u64 = 0x5eed;
        for _ in 0..40 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let expr = exprs[(seed >> 33) as usize % exprs.len()];
            let zone = tz(zones[(seed >> 40) as usize % zones.len()]);
            let start = ts(starts[(seed >> 50) as usize % starts.len()]);
            let end = start + jiff::SignedDuration::from_hours(72);
            let s = sched(expr);
            let got: Vec<Timestamp> = s.between(start, end, &zone).collect();
            assert!(got.windows(2).all(|w| w[0] < w[1]), "{expr}: {got:?}");

            // Brute force: every UTC minute whose local time matches, mapped
            // through the same DST rules, deduplicated.
            let Schedule::Cron(c) = &s else {
                unreachable!()
            };
            let mut want: Vec<Timestamp> = Vec::new();
            let mut civil = start.to_zoned_datetime(zone.clone()).datetime()
                - jiff::SignedDuration::from_hours(3);
            let civil_end = end.to_zoned_datetime(zone.clone()).datetime()
                + jiff::SignedDuration::from_hours(3);
            while civil <= civil_end {
                let matches = c.matches_day(civil.date())
                    && c.hours & (1 << civil.hour()) != 0
                    && c.minutes & (1 << civil.minute()) != 0;
                if matches
                    && let Some(t) = instant_of(civil, &zone)
                    && t > start
                    && t <= end
                    && !want.contains(&t)
                {
                    want.push(t);
                }
                civil += jiff::SignedDuration::from_mins(1);
            }
            want.sort();
            assert_eq!(got, want, "{expr} in {zone:?} from {start}");
        }
    }
}

//! The `schedule:` field: a 5-field cron expression or `every <duration>`
//! (ADR-001, `docs/spec/procedure-format.md`).
//!
//! This module only parses and checks the expression. Computing occurrences
//! (time zones, DST, the `every` epoch alignment) is the scheduler's job and
//! comes with implementation step 3.

use std::fmt;
use std::str::FromStr;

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
}

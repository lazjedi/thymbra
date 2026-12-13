//! Durations in procedure files and `thymbra.toml`: `<number><unit>` with unit
//! `s`, `m`, `h` or `d`, e.g. `90s`, `30m`, `2h`, `1d`
//! (`docs/spec/procedure-format.md`, *Durations*).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, de};

/// A non-negative whole number of seconds, written as `90s`, `30m`, `2h`, `1d`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Duration(std::time::Duration);

impl Duration {
    pub const fn from_secs(secs: u64) -> Self {
        Duration(std::time::Duration::from_secs(secs))
    }

    pub const fn as_secs(self) -> u64 {
        self.0.as_secs()
    }

    pub const fn is_zero(self) -> bool {
        self.0.is_zero()
    }

    pub const fn as_std(self) -> std::time::Duration {
        self.0
    }
}

/// Why a duration string was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "invalid duration `{0}`: expected a whole number and a unit s, m, h or d, e.g. `90s`, `30m`, `2h`, `1d`"
)]
pub struct DurationError(String);

impl FromStr for Duration {
    type Err = DurationError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || DurationError(s.to_string());
        // The unit is the last character; everything before it must be digits.
        let unit = s.chars().last().ok_or_else(err)?;
        let digits = &s[..s.len() - unit.len_utf8()];
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(err());
        }
        let n: u64 = digits.parse().map_err(|_| err())?;
        let factor = match unit {
            's' => 1,
            'm' => 60,
            'h' => 60 * 60,
            'd' => 24 * 60 * 60,
            _ => return Err(err()),
        };
        n.checked_mul(factor)
            .map(Duration::from_secs)
            .ok_or_else(err)
    }
}

/// Writes the largest unit that divides the value evenly: `90s`, `30m`, `1d`.
impl fmt::Display for Duration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secs = self.as_secs();
        for (factor, unit) in [(86_400, 'd'), (3_600, 'h'), (60, 'm')] {
            if secs != 0 && secs.is_multiple_of(factor) {
                return write!(f, "{}{unit}", secs / factor);
            }
        }
        write!(f, "{secs}s")
    }
}

impl<'de> Deserialize<'de> for Duration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(de::Error::custom)
    }
}

impl serde::Serialize for Duration {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_unit() {
        assert_eq!("90s".parse(), Ok(Duration::from_secs(90)));
        assert_eq!("30m".parse(), Ok(Duration::from_secs(1_800)));
        assert_eq!("2h".parse(), Ok(Duration::from_secs(7_200)));
        assert_eq!("1d".parse(), Ok(Duration::from_secs(86_400)));
        assert_eq!("0s".parse(), Ok(Duration::from_secs(0)));
    }

    #[test]
    fn rejects_bad_forms() {
        for s in [
            "", "s", "10", "1.5h", "-1m", "10 m", "10M", "1w", "+5s", "1h30m", "５s",
        ] {
            assert!(s.parse::<Duration>().is_err(), "accepted {s:?}");
        }
    }

    #[test]
    fn rejects_overflow() {
        assert!("99999999999999999999d".parse::<Duration>().is_err());
        assert!(format!("{}d", u64::MAX / 2).parse::<Duration>().is_err());
    }

    #[test]
    fn display_uses_largest_even_unit() {
        for (s, shown) in [
            ("90s", "90s"),
            ("120s", "2m"),
            ("60m", "1h"),
            ("48h", "2d"),
            ("0s", "0s"),
        ] {
            assert_eq!(s.parse::<Duration>().unwrap().to_string(), shown);
        }
    }

    #[test]
    fn deserializes_from_yaml_with_error_message() {
        let d: Duration = serde_saphyr::from_str("2h").unwrap();
        assert_eq!(d, Duration::from_secs(7_200));
        let err = serde_saphyr::from_str::<Duration>("2 hours").unwrap_err();
        assert!(err.to_string().contains("invalid duration"), "{err}");
    }
}

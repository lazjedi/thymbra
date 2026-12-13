//! The time source (ADR-001, ADR-016). The core asks a [`Clock`] for "now";
//! tests use [`FakeClock`] and move it by hand, so no test sleeps.

use std::sync::Mutex;

use jiff::{SignedDuration, Timestamp};

pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

/// The computer's clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// A clock that only moves when told. Sleep and wake, or a clock change, are
/// both just a jump: the core cannot tell them apart and does not need to.
#[derive(Debug)]
pub struct FakeClock(Mutex<Timestamp>);

impl FakeClock {
    pub fn new(start: Timestamp) -> FakeClock {
        FakeClock(Mutex::new(start))
    }

    /// Sets the time, also backwards (an NTP correction).
    pub fn set(&self, t: Timestamp) {
        *self.0.lock().expect("clock lock") = t;
    }

    /// Moves the time by `d`, which may be negative.
    pub fn advance(&self, d: SignedDuration) {
        let mut t = self.0.lock().expect("clock lock");
        *t = t.checked_add(d).expect("time in range");
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().expect("clock lock")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_clock_moves_only_when_told() {
        let c = FakeClock::new("2026-01-01T00:00:00Z".parse().unwrap());
        assert_eq!(c.now().to_string(), "2026-01-01T00:00:00Z");
        c.advance(SignedDuration::from_hours(-2));
        assert_eq!(c.now().to_string(), "2025-12-31T22:00:00Z");
        c.set("2026-06-01T00:00:00Z".parse().unwrap());
        assert_eq!(c.now().to_string(), "2026-06-01T00:00:00Z");
    }
}

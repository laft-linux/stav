//! `caps/clock`: the clock as a capability.
//!
//! Time is input, and a host that reads it declares it as one. A program
//! reads the seconds since 1970-01-01T00:00:00Z through a [`Clock`] the call
//! received, and cannot ask for another clock. [`Clock::fixed`] gives a host
//! a clock that never moves, for a test that needs a known time.

use std::time::{SystemTime, UNIX_EPOCH};

use stav::{Capability, HostBuilder, HostFn};

/// A clock capability, in UTC seconds.
pub struct Clock {
    fixed: Option<i64>,
}

impl Clock {
    /// Returns a clock that reads the system clock.
    pub fn system() -> Self {
        Self { fixed: None }
    }

    /// Returns a clock that is always at `seconds`: it returns the same
    /// time on every call, so a test that passes it gets the same value on
    /// every run.
    pub fn fixed(seconds: i64) -> Self {
        Self {
            fixed: Some(seconds),
        }
    }

    /// Returns the seconds since 1970-01-01T00:00:00Z, negative before
    /// that moment.
    pub fn now(&self) -> i64 {
        if let Some(seconds) = self.fixed {
            return seconds;
        }
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
            Err(before) => -i64::try_from(before.duration().as_secs()).unwrap_or(i64::MAX),
        }
    }
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Clock").field("fixed", &self.fixed).finish()
    }
}

/// Registers the `caps/clock` module.
///
/// `now` is registered as non-deterministic: a host that caches a call must
/// not reuse the value of a clock read, and a fixed clock is recorded like
/// any other read.
pub fn register(host: &mut HostBuilder) {
    host.module("caps/clock")
        .version("1.0.0")
        .opaque::<Clock>("Clock")
        .method(
            "now",
            HostFn::new(|clock: Capability<Clock>| Ok(clock.now())).deterministic(false),
        );
}

#[cfg(test)]
#[path = "clock_tests.rs"]
mod tests;

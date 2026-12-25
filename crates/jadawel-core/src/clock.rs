// SPDX-License-Identifier: MPL-2.0
//! Injected monotonic and civil-date clocks for deterministic spreadsheet recalculation.
//!
//! Native callers default to [`SystemClock`], which reads `std::time::Instant` and
//! `chrono::Local`. Browser WASM workers inject a [`CalcClock`] backed by
//! `performance.now()` and local JS `Date` calendar components so deadlines and
//! `TODAY()`/`HIJRI.TODAY()` run cleanly without native clock traps.

use std::fmt;
use std::time::Duration;

use chrono::{Datelike, NaiveDate, NaiveDateTime};

/// Validated Gregorian civil calendar date (year, 1-based month, 1-based day).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CivilDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl CivilDate {
    /// Construct and validate a civil calendar date, rejecting invalid month/day
    /// combinations such as non-leap February 29.
    pub fn new(year: i32, month: u8, day: u8) -> Result<Self, ClockError> {
        if NaiveDate::from_ymd_opt(year, u32::from(month), u32::from(day)).is_none() {
            return Err(ClockError::InvalidDate);
        }
        Ok(Self { year, month, day })
    }

    /// Convert from a validated [`NaiveDate`].
    pub fn from_naive_date(date: NaiveDate) -> Self {
        Self {
            year: date.year(),
            month: date.month() as u8,
            day: date.day() as u8,
        }
    }

    /// Convert to a [`NaiveDate`], returning `None` if fields were constructed
    /// directly with out-of-range calendar values.
    pub fn to_naive_date(self) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(self.year, u32::from(self.month), u32::from(self.day))
    }

    /// Convert to local midnight (`00:00:00`) as a [`NaiveDateTime`].
    pub fn to_naive_datetime(self) -> Option<NaiveDateTime> {
        self.to_naive_date()?.and_hms_opt(0, 0, 0)
    }
}

/// Typed clock failure surfaced when a host clock reports invalid or unavailable readings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockError {
    /// Monotonic reading was `NaN`, infinite, or negative.
    InvalidMonotonic,
    /// Monotonic reading regressed below a previous reading in the same pass.
    MonotonicRegressed,
    /// Civil date components did not form a valid Gregorian calendar date.
    InvalidDate,
    /// No platform clock is available in the current environment.
    Unavailable,
}

impl fmt::Display for ClockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMonotonic => {
                f.write_str("invalid non-finite or negative monotonic reading")
            }
            Self::MonotonicRegressed => f.write_str("monotonic clock reading regressed"),
            Self::InvalidDate => f.write_str("invalid civil calendar date"),
            Self::Unavailable => f.write_str("platform clock unavailable"),
        }
    }
}

impl std::error::Error for ClockError {}

/// Monotonic + civil-date clock injected into graph construction, formula evaluation,
/// and editing recalculation passes.
pub trait CalcClock: Send + Sync {
    /// Monotonic elapsed milliseconds from an arbitrary session-local origin.
    fn monotonic_ms(&self) -> Result<f64, ClockError>;

    /// Local civil calendar date sampled for `TODAY()` and `HIJRI.TODAY()`.
    fn local_date(&self) -> Result<CivilDate, ClockError>;

    /// Local civil date and time for `NOW()`. Defaults to midnight of [`Self::local_date`].
    fn local_datetime(&self) -> Result<NaiveDateTime, ClockError> {
        self.local_date()?
            .to_naive_datetime()
            .ok_or(ClockError::InvalidDate)
    }

    /// Where the numbers of `RANDARRAY` start in the next recalculation. `None`, as by default,
    /// is another place each time. A host that repeats edits later, for example after a crash,
    /// returns the same number for the same edit, and the results are the same again.
    fn random_seed(&self) -> Option<u64> {
        None
    }
}

/// Captured calculation timing context for a single recalculation pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalcContext {
    pub date: Option<CivilDate>,
    pub start_ms: f64,
    pub deadline_ms: f64,
}

impl CalcContext {
    /// Sample the monotonic clock once and compute a bounded pass context.
    pub fn start(
        clock: &dyn CalcClock,
        max_duration: Duration,
        date: Option<CivilDate>,
    ) -> Result<Self, ClockError> {
        let start_ms = validate_monotonic(clock.monotonic_ms()?)?;
        let budget_ms = max_duration.as_secs_f64() * 1000.0;
        let sum = start_ms + budget_ms;
        let deadline_ms = if sum.is_finite() { sum } else { f64::MAX };
        Ok(Self {
            date,
            start_ms,
            deadline_ms,
        })
    }
}

/// Default platform clock.
///
/// On native targets this reads a process-wide monotonic `std::time::Instant` and
/// `chrono::Local::now()`. On `wasm32` targets without an injected host clock,
/// `local_date()` reports [`ClockError::Unavailable`] and `monotonic_ms()` stays at `0.0`
/// so step/depth/range budgets still bound legacy callers.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

#[cfg(not(target_arch = "wasm32"))]
static MONOTONIC_EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

impl CalcClock for SystemClock {
    fn monotonic_ms(&self) -> Result<f64, ClockError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let epoch = MONOTONIC_EPOCH.get_or_init(std::time::Instant::now);
            Ok(epoch.elapsed().as_secs_f64() * 1000.0)
        }
        #[cfg(target_arch = "wasm32")]
        {
            Ok(0.0)
        }
    }

    fn local_date(&self) -> Result<CivilDate, ClockError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Ok(CivilDate::from_naive_date(
                chrono::Local::now().naive_local().date(),
            ))
        }
        #[cfg(target_arch = "wasm32")]
        {
            Err(ClockError::Unavailable)
        }
    }

    fn local_datetime(&self) -> Result<NaiveDateTime, ClockError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Ok(chrono::Local::now().naive_local())
        }
        #[cfg(target_arch = "wasm32")]
        {
            Err(ClockError::Unavailable)
        }
    }
}

/// Stateful monotonic deadline guard for one calculation pass.
///
/// Tracks the last valid monotonic reading so any non-finite, negative, or backwards
/// jump fails closed with [`ClockError`].
pub(crate) struct MonotonicDeadline<'a> {
    clock: &'a dyn CalcClock,
    last_ms: f64,
    deadline_ms: f64,
    zero_budget: bool,
    error: Option<ClockError>,
}

impl<'a> MonotonicDeadline<'a> {
    pub(crate) fn start(
        clock: &'a dyn CalcClock,
        max_duration: Duration,
    ) -> Result<Self, ClockError> {
        let ctx = CalcContext::start(clock, max_duration, None)?;
        Ok(Self {
            clock,
            last_ms: ctx.start_ms,
            deadline_ms: ctx.deadline_ms,
            zero_budget: max_duration.is_zero(),
            error: None,
        })
    }

    /// Sample the monotonic clock and report whether the deadline has expired.
    ///
    /// Returns `Err(ClockError)` if the clock reading is non-finite, negative, or regressed.
    pub(crate) fn check_expired(&mut self) -> Result<bool, ClockError> {
        if let Some(err) = self.error {
            return Err(err);
        }
        if self.zero_budget {
            return Ok(true);
        }
        let now_ms = match self.clock.monotonic_ms().and_then(validate_monotonic) {
            Ok(ms) => ms,
            Err(err) => {
                self.error = Some(err);
                return Err(err);
            }
        };
        if now_ms < self.last_ms {
            self.error = Some(ClockError::MonotonicRegressed);
            return Err(ClockError::MonotonicRegressed);
        }
        self.last_ms = now_ms;
        Ok(now_ms >= self.deadline_ms)
    }

    pub(crate) fn clock_error(&self) -> Option<ClockError> {
        self.error
    }
}

fn validate_monotonic(ms: f64) -> Result<f64, ClockError> {
    if !ms.is_finite() || ms < 0.0 {
        return Err(ClockError::InvalidMonotonic);
    }
    Ok(ms)
}

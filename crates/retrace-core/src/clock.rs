use std::fmt;

use serde::{Deserialize, Serialize};

/// Monotonic presentation or decoding timestamp in microseconds.
///
/// Signed `i64` allows negative DTS values relative to PTS when B-frame reordering is
/// active before timestamp rebasing.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct ClockUs(pub i64);

impl ClockUs {
    /// Zero microseconds.
    pub const ZERO: Self = Self(0);

    /// Number of microseconds in one second.
    pub const MICROS_PER_SEC: i64 = 1_000_000;

    /// Converts seconds (as `f64`) to rounded microseconds.
    #[inline]
    pub fn from_secs_f64(secs: f64) -> Self {
        Self((secs * Self::MICROS_PER_SEC as f64).round() as i64)
    }

    /// Converts whole milliseconds to microseconds using saturating arithmetic.
    #[inline]
    pub const fn from_millis(ms: i64) -> Self {
        Self(ms.saturating_mul(1_000))
    }

    /// Returns this timestamp expressed in seconds as `f64`.
    #[inline]
    pub fn as_secs_f64(self) -> f64 {
        self.0 as f64 / Self::MICROS_PER_SEC as f64
    }

    /// Returns this timestamp truncated to whole milliseconds.
    #[inline]
    pub const fn as_millis(self) -> i64 {
        self.0 / 1_000
    }

    /// Computes `self - rhs`, returning `None` on signed integer overflow.
    #[inline]
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        match self.0.checked_sub(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    /// Computes `self + rhs`, returning `None` on signed integer overflow.
    #[inline]
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        match self.0.checked_add(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    /// Computes `self - rhs`, saturating at numeric bounds.
    #[inline]
    pub const fn saturating_sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }

    /// Computes `self + rhs`, saturating at numeric bounds.
    #[inline]
    pub const fn saturating_add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }
}

impl From<i64> for ClockUs {
    #[inline]
    fn from(value: i64) -> Self {
        Self(value)
    }
}

impl From<ClockUs> for i64 {
    #[inline]
    fn from(value: ClockUs) -> Self {
        value.0
    }
}

impl fmt::Display for ClockUs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}us", self.0)
    }
}

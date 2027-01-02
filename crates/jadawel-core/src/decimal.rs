// SPDX-License-Identifier: MPL-2.0
//! Rounding in decimal digits, the way Excel does it.
//!
//! Excel works with 15 significant decimal digits and rounds a half away from zero. The
//! binary value behind `1.005` is a little less than that, and Rust rounds what is exactly
//! a half to the even digit, so `format!("{:.2}")` gives another result for both. Whatever
//! rounds a number that people see goes through here.

use std::io::Write;

/// How many significant decimal digits Excel keeps.
const DIGITS: usize = 15;
/// From here on not every whole number has so few digits.
const WHOLE: f64 = 1e15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rounding {
    /// To the nearest, and a half away from zero.
    Nearest,
    AwayFromZero,
    TowardsZero,
}

/// A number without its sign: `0.d₁d₂d₃… × 10^point`. The last digit is never a zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Decimal {
    digits: [u8; DIGITS],
    len: usize,
    /// How many digits stand before the decimal point.
    point: i32,
}

impl Decimal {
    const ZERO: Self = Self {
        digits: [0; DIGITS],
        len: 0,
        point: 0,
    };

    /// The size of `value` in 15 digits. Zero for what is not a number.
    pub(crate) fn of(value: f64) -> Self {
        let value = value.abs();
        if value == 0.0 || !value.is_finite() {
            return Self::ZERO;
        }
        let mut this = Self::ZERO;
        if value < WHOLE && value.fract() == 0.0 {
            let mut rest = value as u64;
            let count = rest.ilog10() as usize + 1;
            for digit in this.digits[..count].iter_mut().rev() {
                *digit = (rest % 10) as u8;
                rest /= 10;
            }
            this.point = count as i32;
        } else {
            // `d.dddddddddddddde-123`
            let mut text = [0_u8; 24];
            let mut rest = &mut text[..];
            if write!(rest, "{value:.*e}", DIGITS - 1).is_err() {
                return Self::ZERO;
            }
            let free = rest.len();
            let text = &text[..text.len() - free];
            this.digits[0] = text[0] - b'0';
            for (digit, byte) in this.digits[1..].iter_mut().zip(&text[2..]) {
                *digit = byte - b'0';
            }
            let exponent = std::str::from_utf8(&text[DIGITS + 2..])
                .ok()
                .and_then(|text| text.parse::<i32>().ok());
            this.point = exponent.unwrap_or(0) + 1;
        }
        this.len = DIGITS;
        this.trimmed()
    }

    fn trimmed(mut self) -> Self {
        while self.len > 0 && self.digits[self.len - 1] == 0 {
            self.len -= 1;
        }
        if self.len == 0 {
            Self::ZERO
        } else {
            self
        }
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.len == 0
    }

    /// The exponent of the first digit: 3 for 1240.5.
    pub(crate) fn exponent(&self) -> i32 {
        self.point - 1
    }

    /// How many digits there are after the decimal point.
    pub(crate) fn places(&self) -> usize {
        (self.len as i32 - self.point).max(0) as usize
    }

    /// `self × 10^by`, exactly.
    pub(crate) fn shifted(mut self, by: i32) -> Self {
        if self.len > 0 {
            self.point += by;
        }
        self
    }

    /// Rounded to `places` digits after the decimal point, or before it if negative.
    pub(crate) fn rounded(mut self, places: i32, rounding: Rounding) -> Self {
        let kept = i64::from(self.point) + i64::from(places);
        if kept >= self.len as i64 {
            return self;
        }
        // The last digit is no zero, so what is cut off is more than nothing.
        let up = match rounding {
            Rounding::Nearest => kept >= 0 && self.digits[kept as usize] >= 5,
            Rounding::AwayFromZero => true,
            Rounding::TowardsZero => false,
        };
        self.len = kept.max(0) as usize;
        if !up {
            return self.trimmed();
        }
        while self.len > 0 && self.digits[self.len - 1] == 9 {
            self.len -= 1;
        }
        if self.len > 0 {
            self.digits[self.len - 1] += 1;
            return self;
        }
        // 999.5 became 1000, or 0.6 became 1.
        self.digits[0] = 1;
        self.len = 1;
        self.point = if kept > 0 { self.point + 1 } else { 1 - places };
        self
    }

    /// Rounded to so many significant digits.
    pub(crate) fn rounded_to(self, significant: usize) -> Self {
        self.rounded(significant as i32 - self.point, Rounding::Nearest)
    }

    fn digit(&self, at: i32) -> char {
        let known = usize::try_from(at).ok().filter(|&at| at < self.len);
        char::from(b'0' + known.map_or(0, |at| self.digits[at]))
    }

    /// Like `format!("{:.places$}")`.
    pub(crate) fn fixed(&self, places: usize) -> String {
        let this = self.rounded(places as i32, Rounding::Nearest);
        let mut text = String::with_capacity(this.point.max(1) as usize + places + 1);
        if this.point <= 0 {
            text.push('0');
        }
        text.extend((0..this.point).map(|at| this.digit(at)));
        if places > 0 {
            text.push('.');
            text.extend((0..places as i32).map(|at| this.digit(this.point + at)));
        }
        text
    }

    /// The first `count` digits without a decimal point. Digits after them are cut off.
    pub(crate) fn first_digits(&self, count: usize) -> String {
        (0..count as i32).map(|at| self.digit(at)).collect()
    }

    fn value(&self) -> f64 {
        let text = format!("0.{}e{}", self.first_digits(self.len), self.point);
        text.parse().unwrap_or(0.0)
    }

    /// The nearest number, with the sign of `sign`. Zero has none.
    fn signed_like(&self, sign: f64) -> f64 {
        let value = self.value();
        if sign < 0.0 && value != 0.0 {
            -value
        } else {
            value
        }
    }
}

/// `value` rounded to `places` digits after the decimal point, or before it if negative.
pub fn round(value: f64, places: i32, rounding: Rounding) -> f64 {
    if !value.is_finite() || (places >= 0 && value.fract() == 0.0) {
        // Without the sign of a zero.
        return value + 0.0;
    }
    round_digits(value, places, rounding)
}

/// The same with the 15 digits of `value`, also for a whole number that has more of them. Of two
/// numbers the larger one never gets a smaller result. [`round`] leaves whole numbers alone, so
/// for more than 15 digits that is not true of it.
pub(crate) fn round_digits(value: f64, places: i32, rounding: Rounding) -> f64 {
    let places = places.clamp(-400, 400);
    Decimal::of(value)
        .rounded(places, rounding)
        .signed_like(value)
}

/// `value` with the 15 significant digits that Excel keeps.
pub fn to_15_digits(value: f64) -> f64 {
    if !value.is_finite() || (value.fract() == 0.0 && value.abs() < WHOLE) {
        return value;
    }
    Decimal::of(value).signed_like(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_of_any_size() {
        for (value, places, text) in [
            (0.0, 2, "0.00"),
            (5e-324, 3, "0.000"),
            (f64::MAX, 0, &*format!("179769313486232{}", "0".repeat(294))),
            (123_456_789_012_345.0, 1, "123456789012345.0"),
            (1_234_567_890_123_456.0, 0, "1234567890123460"),
            (0.05, 1, "0.1"),
            (0.049, 1, "0.0"),
            (0.005, 1, "0.0"),
        ] {
            assert_eq!(Decimal::of(value).fixed(places), text, "{value:?}");
            assert_eq!(Decimal::of(-value).fixed(places), text, "{value:?}");
        }
    }

    #[test]
    fn rounding_agrees_with_whole_numbers() {
        // Every number of three decimals, rounded to one with whole numbers alone.
        for thousandths in 0..20_000_i64 {
            let value = thousandths as f64 / 1000.0;
            let nearest = (thousandths + 50) / 100;
            let up = (thousandths + 99) / 100;
            let down = thousandths / 100;
            for (rounding, tenths) in [
                (Rounding::Nearest, nearest),
                (Rounding::AwayFromZero, up),
                (Rounding::TowardsZero, down),
            ] {
                let expected = tenths as f64 / 10.0;
                assert_eq!(round(value, 1, rounding), expected, "{value} {rounding:?}");
                assert_eq!(
                    round(-value, 1, rounding),
                    -expected,
                    "{value} {rounding:?}"
                );
            }
            let text = format!("{}.{}", nearest / 10, nearest % 10);
            assert_eq!(Decimal::of(value).fixed(1), text);
        }
    }

    /// A screen of cells must not take noticeably longer than with Rust's own rounding.
    #[test]
    fn rounding_is_about_as_fast_as_rusts_own() {
        use std::hint::black_box;
        use std::time::Instant;
        let values: Vec<f64> = (1..20_000).map(|i| f64::from(i) * 1.2345).collect();
        let time = |show: &dyn Fn(f64) -> String| {
            let once = || {
                let start = Instant::now();
                for &value in &values {
                    black_box(show(black_box(value)));
                }
                start.elapsed().as_secs_f64()
            };
            (0..7).map(|_| once()).fold(f64::INFINITY, f64::min)
        };
        let before = time(&|value| format!("{value:.2}"));
        let now = time(&|value| Decimal::of(value).fixed(2));
        let each = (now - before) / values.len() as f64;
        println!("{before:.6} s before, {now:.6} s now");
        // 5,000 cells, more than a large screen shows, in less than 2 ms more. Without
        // optimizations everything is many times slower.
        let limit = if cfg!(debug_assertions) { 4e-6 } else { 4e-7 };
        assert!(each < limit, "{before} s before, {now} s now");
    }
}

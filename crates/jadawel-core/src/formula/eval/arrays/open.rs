// SPDX-License-Identifier: MPL-2.0
//! One number that stands for many different ones, such as the one that `ROW(A:A)` has after the
//! data. See [`unknown`]. What is made of it can be an error for some of them, as `1/(x-5000)` is,
//! and nothing times an error is no zero. So such a value says whether all that it stands for are
//! numbers, and how large they can be: one that is too large is an error as well. Where nothing is
//! said about it, it can be an error.
use super::*;

/// The bits of `f64::NAN`, and one more for a value that is certainly a number. The lowest ones say
/// how large it can be.
const NUMBER: u64 = 0x7ff8_0000_0001_0000;
const SIZE: u64 = 0xffff;
/// A number that is not known is less than two to the power of this, far from too large.
const MOST: i32 = 1_000;
/// `ROUND` and what is like it make no number longer than this with [`MOST_PLACES`].
const ROUNDED: i32 = 50;
const MOST_PLACES: f64 = 15.;

/// A value that can be anything, also an error.
pub(super) fn anything() -> CellValue {
    CellValue::Number(f64::NAN)
}

/// A value that is certainly a number, and less than two to the power of `size` without its sign.
/// Without a size, or with one that is too large, it can be anything.
pub(super) fn some_number(size: Option<i32>) -> CellValue {
    match size {
        Some(size) if size <= MOST => CellValue::Number(f64::from_bits(
            NUMBER | u64::from(size.max(0).unsigned_abs()),
        )),
        _ => anything(),
    }
}

/// How large a number can be, as a power of two that is more. Nothing for one that is not known and
/// can be an error.
fn size_of(number: f64) -> Option<i32> {
    let bits = number.to_bits();
    if number.is_nan() {
        return (bits & !SIZE == NUMBER).then_some((bits & SIZE) as i32);
    }
    number
        .is_finite()
        .then_some(((bits >> 52) & 0x7ff) as i32 - 1_022)
}

/// Whether this can be an error for some of the values that it stands for.
pub(super) fn can_be_error(value: &CellValue) -> bool {
    matches!(value, CellValue::Number(n) if n.is_nan() && size_of(*n).is_none())
}

/// What an operator makes of two numbers, at least one of which is not known.
pub(super) fn of_two(op: BinaryOp, a: Attempt<f64>, b: Attempt<f64>) -> CellValue {
    let (Ok(a), Ok(b)) = (a, b) else {
        // A text that is no number, unless the other one is another error.
        return anything();
    };
    let (Some(x), Some(y)) = (size_of(a), size_of(b)) else {
        return anything();
    };
    some_number(match op {
        // Nothing times any number is nothing.
        BinaryOp::Mul if a == 0. || b == 0. => return CellValue::Number(0.),
        BinaryOp::Mul => Some(x + y),
        BinaryOp::Add | BinaryOp::Sub => Some(x.max(y) + 1),
        // What is not known can be a zero.
        BinaryOp::Div if b.abs() >= f64::MIN_POSITIVE => Some(x - y + 1),
        BinaryOp::Pow if b.fract() == 0. && (1. ..=64.).contains(&b) => Some(x.max(0) * b as i32),
        _ => None,
    })
}

/// What a comparison of these is, at least one of which is not known.
pub(super) fn compared(a: &CellValue, b: &CellValue) -> CellValue {
    some_number((!can_be_error(a) && !can_be_error(b)).then_some(1))
}

/// What a function gives that is called once for each value, if one that it is told is not known.
pub(super) fn of_call(name: &str, args: &[Expr]) -> CellValue {
    let number = |index: usize| match args.get(index) {
        Some(Expr::Number(number)) => Some(*number),
        _ => None,
    };
    let size = |index: usize| number(index).and_then(size_of);
    some_number(match (name, args.len()) {
        ("ABS" | "INT" | "SIGN", 1) => size(0).map(|size| size.max(0) + 1),
        ("MOD", 2) => number(1)
            .filter(|by| by.abs() >= 1. && size(0).is_some_and(|size| size <= ROUNDED))
            .and_then(size_of)
            .map(|size| size + 1),
        ("ROUND" | "ROUNDUP" | "ROUNDDOWN" | "TRUNC", 2) => number(1)
            .filter(|places| places.abs() <= MOST_PLACES)
            .and(size(0))
            .map(|size| size.max(ROUNDED) + 1),
        // There is no error to put something else for.
        ("IFERROR" | "IFNA", 2) => size(0),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(value: &CellValue) -> Attempt<f64> {
        match value {
            CellValue::Number(number) => Ok(*number),
            _ => Err(CellError::Value),
        }
    }

    #[test]
    fn a_number_that_is_not_known_keeps_its_size() {
        for size in [-3, 0, 1, 21, MOST] {
            let value = some_number(Some(size));
            assert!(unknown(&value) && !can_be_error(&value), "{size}");
            assert_eq!(size_of(number(&value).unwrap()), Some(size.max(0)));
        }
        assert_eq!(size_of(SOME_ROW), Some(MAX_EXCEL_ROWS.ilog2() as i32 + 1));
        for value in [some_number(Some(MOST + 1)), some_number(None), anything()] {
            assert!(unknown(&value) && can_be_error(&value));
        }
        for (number, size) in [(1., 1), (-1., 1), (0.5, 0), (1023., 10), (1024., 11)] {
            assert_eq!(size_of(number), Some(size), "{number}");
        }
    }

    #[test]
    fn nothing_times_what_can_be_an_error_is_not_nothing() {
        let row = number(&some_number(Some(21)));
        let times_nothing = |value: &CellValue| of_two(BinaryOp::Mul, Ok(0.), number(value));
        let less = of_two(BinaryOp::Sub, row, Ok(5_000.));
        assert_eq!(times_nothing(&less), CellValue::Number(0.));
        for op in [BinaryOp::Div, BinaryOp::Pow] {
            let divided = of_two(op, Ok(1.), number(&less));
            assert!(can_be_error(&divided));
            assert!(can_be_error(&times_nothing(&divided)));
        }
        let by_nothing = of_two(BinaryOp::Div, row, Ok(0.));
        assert!(can_be_error(&by_nothing));
        let half = of_two(BinaryOp::Div, row, Ok(2.));
        assert_eq!(times_nothing(&half), CellValue::Number(0.));
        // Too large for a number.
        let mut power = some_number(Some(21));
        for _ in 0..2 {
            power = of_two(BinaryOp::Pow, number(&power), Ok(40.));
        }
        assert!(can_be_error(&power));
        assert!(can_be_error(&of_two(
            BinaryOp::Mul,
            row,
            Err(CellError::Value)
        )));
    }
}

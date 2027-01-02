// SPDX-License-Identifier: MPL-2.0
//! One number that stands for many different ones, such as the one that `ROW(A:A)` has after the
//! data. See [`unknown`]. What is made of it can be an error for some of them, as `1/(x-5000)` is,
//! and nothing times an error is no zero. So such a value says what is certain about it:
//!
//! - that it is a number for all of them, how large it can be, and how far it is from zero,
//! - that it is an error for all of them, where nobody knows which one. `1/(x-5000)+NA()` is one. A
//!   function that leaves out errors, or puts something else for them, does that here too.
//! - that it is there, as a number, a text or an error. `COUNTA` counts it.
//! - that it is TRUE or FALSE, as `x<5000` is. What is worked out with it has the size of a number,
//!   but it is none for a function that looks for numbers in a block, as `COUNT` does.
//!
//! Where nothing is said about it, it can be anything.
use super::*;

/// The bits of `f64::NAN`, and the ones below for what is certain about a value.
const OPEN: u64 = 0x7ff8_0000_0000_0000;
const NUMBER: u64 = 1 << 16;
const ERROR: u64 = 1 << 17;
const PRESENT: u64 = 1 << 18;
const NEGATIVE: u64 = 1 << 19;
const TRUTH: u64 = 1 << 32;
/// The lowest bits of a number say how large it can be.
const SIZE: u64 = 0xffff;
/// Those from here on say how far it is from zero, with so much added to it. None of them is set if
/// it can be a zero, or if it is not certain on which side of zero it is.
const LEAST: u32 = 20;
const LEAST_BITS: u64 = 0xfff;
const LEAST_ADDED: i32 = 2_048;
/// A number that is not known is less than two to the power of this, far from too large.
const MOST: i32 = 1_000;
/// `ROUND` and what is like it make no number longer than this with [`MOST_PLACES`].
const ROUNDED: i32 = 50;
const MOST_PLACES: f64 = 15.;
/// No logarithm of a number is as large as two to the power of this.
const LOGARITHM: i32 = 11;
/// The largest power for which the size of the result is looked at.
const MOST_POWER: f64 = 64.;

/// What is certain about a number, without its sign.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Size {
    /// It is less than two to the power of this.
    most: i32,
    /// It is two to the power of this or more, and always on the same side of zero.
    least: Option<i32>,
    /// It is less than zero. This only counts with `least`.
    negative: bool,
}

impl Size {
    fn up_to(most: i32) -> Self {
        Self {
            most,
            least: None,
            negative: false,
        }
    }

    /// Of a number that is known, or of one that is not but certainly is one.
    fn of(number: f64) -> Option<Self> {
        let bits = number.to_bits();
        if number.is_nan() {
            let least = ((bits >> LEAST) & LEAST_BITS) as i32;
            return (bits & NUMBER != 0).then_some(Self {
                most: (bits & SIZE) as i32,
                least: (least != 0).then_some(least - LEAST_ADDED),
                negative: bits & NEGATIVE != 0,
            });
        }
        let most = ((bits >> 52) & 0x7ff) as i32 - 1_022;
        number.is_finite().then_some(Self {
            most,
            least: (number.abs() >= f64::MIN_POSITIVE).then_some(most - 1),
            negative: number < 0.,
        })
    }

    fn is_positive(self) -> bool {
        self.least.is_some() && !self.negative
    }

    /// A number of which no more than this is known. One that can be too large can be an error.
    fn number(self) -> CellValue {
        if self.most > MOST {
            return perhaps_error();
        }
        let least = self.least.filter(|least| *least >= -MOST);
        let least_bits = least.map_or(0, |least| (least + LEAST_ADDED).unsigned_abs());
        let sign = if self.negative && least.is_some() {
            NEGATIVE
        } else {
            0
        };
        let most = self.most.max(0).unsigned_abs();
        CellValue::Number(f64::from_bits(
            OPEN | NUMBER | sign | (u64::from(least_bits) << LEAST) | u64::from(most),
        ))
    }
}

/// A value that can be anything, also an error or a blank one.
pub(super) fn anything() -> CellValue {
    CellValue::Number(f64::from_bits(OPEN))
}

/// A value that can be an error, but is not blank.
fn perhaps_error() -> CellValue {
    CellValue::Number(f64::from_bits(OPEN | PRESENT))
}

/// A value that is certainly an error, and nobody knows which one.
pub(super) fn some_error() -> CellValue {
    CellValue::Number(f64::from_bits(OPEN | ERROR))
}

fn says(value: &CellValue, what: u64) -> bool {
    matches!(value, CellValue::Number(n) if n.is_nan() && n.to_bits() & what != 0)
}

/// Whether this is not known and can be an error for some of the values that it stands for. It can
/// also be one for all of them. See [`is_error`].
pub(in crate::formula::eval) fn can_be_error(value: &CellValue) -> bool {
    unknown(value) && !says(value, NUMBER)
}

/// Whether this is certainly an error, also if nobody knows which one.
pub(in crate::formula::eval) fn is_error(value: &CellValue) -> bool {
    matches!(value, CellValue::Error(_)) || says(value, ERROR)
}

/// Whether this is certainly TRUE or FALSE, and nobody knows which one.
pub(in crate::formula::eval) fn is_open_truth(value: &CellValue) -> bool {
    says(value, TRUTH)
}

/// Whether this is not known and can be a blank value.
pub(in crate::formula::eval) fn can_be_blank(value: &CellValue) -> bool {
    unknown(value) && !says(value, NUMBER | ERROR | PRESENT)
}

/// The error that something is that passes on the first one of these, if one of them certainly is an
/// error. One before it that can be another error leaves open which one that is.
pub(super) fn first_error<'a>(
    values: impl IntoIterator<Item = &'a CellValue>,
) -> Option<CellValue> {
    first_failure(values.into_iter().map(Outcome::of))
}

/// What is certain about one of several steps, the first error of which is the result.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Outcome {
    Works,
    /// This error, which can be one that nobody knows.
    Fails(CellValue),
    Unclear,
}

impl Outcome {
    /// Of something that only an error stops.
    fn of(value: &CellValue) -> Self {
        match value {
            value if is_error(value) => Self::Fails(value.clone()),
            value if can_be_error(value) => Self::Unclear,
            _ => Self::Works,
        }
    }

    /// Of something that says itself whether it takes a value that is known.
    pub(super) fn with<T>(value: &CellValue, take: impl FnOnce(&CellValue) -> Attempt<T>) -> Self {
        if unknown(value) {
            return Self::of(value);
        }
        match take(value) {
            Ok(_) => Self::Works,
            Err(error) => Self::Fails(CellValue::Error(error)),
        }
    }

    /// Of a number that is not known as the place of a row or column, of which there are `count`.
    /// `INDEX` has an error for one below zero and for one after the last.
    pub(super) fn of_place(value: &CellValue, count: usize) -> Self {
        let size = match (Self::of(value), value) {
            (Self::Works, CellValue::Number(number)) => Size::of(*number),
            (outcome, _) => return outcome,
        };
        let Some(size) = size else {
            return Self::Unclear;
        };
        let count = count as f64;
        let least = size.least.map(|least| 2_f64.powi(least));
        // What comes after the point does not count.
        let is_past = least.is_some_and(|least| least >= count + 1.);
        let is_below = size.negative && least.is_some_and(|least| least >= 1.);
        let is_within =
            size.most <= 0 || (size.is_positive() && 2_f64.powi(size.most) <= count + 1.);
        if is_below {
            Self::Fails(CellValue::Error(CellError::Value))
        } else if is_past && size.is_positive() {
            Self::Fails(CellValue::Error(CellError::Ref))
        } else if is_within {
            Self::Works
        } else {
            Self::Unclear
        }
    }
}

/// The first of these errors, if there certainly is one. One before it that is unclear can be
/// another error.
pub(super) fn first_failure(outcomes: impl IntoIterator<Item = Outcome>) -> Option<CellValue> {
    let mut is_known = true;
    for outcome in outcomes {
        match outcome {
            Outcome::Works => {}
            Outcome::Unclear => is_known = false,
            Outcome::Fails(error) if is_known => return Some(error),
            Outcome::Fails(_) => return Some(some_error()),
        }
    }
    None
}

/// What an operator makes of a value that is not known.
pub(super) fn of_one(op: UnaryOp, value: &CellValue) -> CellValue {
    let CellValue::Number(n) = value else {
        return value.clone();
    };
    match (op, Size::of(*n)) {
        _ if is_error(value) => value.clone(),
        (_, None) => perhaps_error(),
        (UnaryOp::Pos, Some(size)) => size.number(),
        (UnaryOp::Neg, Some(size)) => Size {
            negative: !size.negative,
            ..size
        }
        .number(),
        (UnaryOp::Percent, _) => of_two(BinaryOp::Div, Ok(*n), Ok(100.)),
    }
}

/// What an operator makes of two numbers, at least one of which is not known. None of them is
/// certainly an error. See [`first_error`].
pub(super) fn of_two(op: BinaryOp, a: Attempt<f64>, b: Attempt<f64>) -> CellValue {
    // An error that is there for any number, if the one that is not known is a number.
    let error = |error: CellError, other: Option<Size>| match other {
        Some(_) => CellValue::Error(error),
        None => some_error(),
    };
    let (a, b) = match (a, b) {
        (Ok(a), Ok(b)) => (a, b),
        // A text that is no number.
        (Ok(a), Err(_)) => return error(CellError::Value, Size::of(a)),
        (Err(_), Ok(b)) => return error(CellError::Value, Size::of(b)),
        (Err(e), Err(_)) => return CellValue::Error(e),
    };
    if op == BinaryOp::Div && b == 0. {
        return error(CellError::Div0, Size::of(a));
    }
    let (Some(x), Some(y)) = (Size::of(a), Size::of(b)) else {
        return perhaps_error();
    };
    let is_negative = x.negative != y.negative;
    let found = match op {
        // Nothing times any number is nothing.
        BinaryOp::Mul if a == 0. || b == 0. => return CellValue::Number(0.),
        BinaryOp::Mul => Some(Size {
            most: x.most + y.most,
            least: x.least.zip(y.least).map(|(x, y)| x + y),
            negative: is_negative,
        }),
        BinaryOp::Add | BinaryOp::Sub => {
            let y = Size {
                negative: y.negative != (op == BinaryOp::Sub),
                ..y
            };
            let (least, negative) = match (x.least, y.least) {
                _ if a == 0. => (y.least, y.negative),
                _ if b == 0. => (x.least, x.negative),
                (Some(least), Some(other)) if x.negative == y.negative => {
                    (Some(least.max(other)), x.negative)
                }
                // One of them can take the other one away.
                _ => (None, false),
            };
            Some(Size {
                most: x.most.max(y.most) + 1,
                least,
                negative,
            })
        }
        // A divisor can only be used if it is certainly no zero.
        BinaryOp::Div if a == 0. && y.least.is_some() => return CellValue::Number(0.),
        BinaryOp::Div => y.least.map(|least| Size {
            most: x.most - least,
            least: x.least.map(|least| least - y.most),
            negative: is_negative,
        }),
        BinaryOp::Pow if x.is_positive() && b.abs() <= MOST_POWER => x.least.map(|least| {
            let ends = [least, x.most].map(|end| f64::from(end) * b);
            // One more on each side for what is rounded.
            Size {
                most: ends[0].max(ends[1]).ceil() as i32 + 1,
                least: Some(ends[0].min(ends[1]).floor() as i32 - 1),
                negative: false,
            }
        }),
        BinaryOp::Pow if b.fract() == 0. && (1. ..=MOST_POWER).contains(&b) => {
            Some(Size::up_to(x.most.max(0) * b as i32))
        }
        // No more than one, as often as it is taken.
        BinaryOp::Pow if a > 0. && a <= 1. && y.is_positive() => Some(Size::up_to(1)),
        _ => None,
    };
    found.map_or_else(perhaps_error, Size::number)
}

/// What a comparison of these is, at least one of which is not known, and none certainly an error.
pub(super) fn compared(a: &CellValue, b: &CellValue) -> CellValue {
    if can_be_error(a) || can_be_error(b) {
        return perhaps_error();
    }
    match Size::up_to(1).number() {
        CellValue::Number(n) => CellValue::Number(f64::from_bits(n.to_bits() | TRUTH)),
        value => value,
    }
}

/// What two values are as one text, at least one of which is not known, and none certainly an error.
pub(super) fn joined() -> CellValue {
    perhaps_error()
}

/// What a function gives that is called once for each value, if one that it is told is not known.
pub(super) fn of_call(name: &str, args: &[Expr]) -> CellValue {
    let values: Vec<CellValue> = args
        .iter()
        .map(|arg| match arg {
            Expr::Number(number) => CellValue::Number(*number),
            Expr::Error(error) => CellValue::Error(*error),
            // These say nothing here.
            _ => CellValue::Empty,
        })
        .collect();
    let number = |index: usize| match values.get(index) {
        Some(CellValue::Number(number)) => Some(*number),
        _ => None,
    };
    let size = |index: usize| number(index).and_then(Size::of);
    let passes_errors = matches!(
        (name, args.len()),
        ("ABS" | "INT" | "SIGN" | "SQRT" | "LN" | "LOG10" | "EXP", 1)
            | ("MOD" | "ROUND" | "ROUNDUP" | "ROUNDDOWN" | "TRUNC", 2)
    );
    if passes_errors {
        if let Some(error) = first_error(&values) {
            return error;
        }
    }
    // There is no error to put something else for.
    if let ("IFERROR" | "IFNA", [value, _]) = (name, values.as_slice()) {
        if size(0).is_some() {
            return value.clone();
        }
    }
    let found = match (name, args.len()) {
        ("ABS", 1) => size(0).map(|size| Size {
            negative: false,
            ..size
        }),
        // It goes down, so a part of one is a zero, and a number below zero gets no nearer to it.
        ("INT", 1) => size(0).map(|size| Size {
            most: size.most.max(0) + 1,
            least: size.least.filter(|least| size.negative || *least >= 0),
            ..size
        }),
        ("SIGN", 1) => size(0).map(|size| Size {
            most: 1,
            least: size.least.map(|_| 0),
            ..size
        }),
        ("SQRT", 1) => size(0).filter(|size| size.is_positive()).map(|size| Size {
            most: size.most.max(0) / 2 + 1,
            least: size.least.map(|least| least.div_euclid(2)),
            negative: false,
        }),
        ("LN" | "LOG10", 1) => size(0)
            .filter(|size| size.is_positive())
            .map(|_| Size::up_to(LOGARITHM)),
        ("MOD", 2) if number(1) == Some(0.) => {
            return of_two(BinaryOp::Div, number(0).ok_or(CellError::Value), Ok(0.));
        }
        ("MOD", 2) => number(1)
            .filter(|by| by.abs() >= 1. && size(0).is_some_and(|size| size.most <= ROUNDED))
            .and_then(Size::of)
            .map(|size| Size::up_to(size.most + 1)),
        ("ROUND" | "ROUNDUP" | "ROUNDDOWN" | "TRUNC", 2) => number(1)
            .filter(|places| places.abs() <= MOST_PLACES)
            .and_then(|places| {
                let size = size(0)?;
                // A whole number is no nearer to zero than one.
                let least = size.least.filter(|least| *least >= 0 && places >= 0.);
                Some(Size {
                    most: size.most.max(ROUNDED) + 1,
                    least: least.map(|_| 0),
                    ..size
                })
            }),
        _ => None,
    };
    match found {
        Some(size) => size.number(),
        None if passes_errors => perhaps_error(),
        None => anything(),
    }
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

    fn size_of(value: &CellValue) -> Option<Size> {
        number(value).ok().and_then(Size::of)
    }

    /// What is never a zero, and on which side of it.
    fn side(value: &CellValue) -> Option<bool> {
        let size = size_of(value)?;
        size.least.map(|_| size.negative)
    }

    const ROW: CellValue = CellValue::Number(SOME_ROW);

    fn with(op: BinaryOp, a: &CellValue, b: &CellValue) -> CellValue {
        of_two(op, number(a), number(b))
    }

    #[test]
    fn a_number_that_is_not_known_keeps_its_size() {
        for most in [-3, 0, 1, 21, MOST] {
            let value = Size::up_to(most).number();
            assert!(unknown(&value) && !can_be_error(&value), "{most}");
            assert_eq!(size_of(&value), Some(Size::up_to(most.max(0))));
        }
        for (least, negative) in [(-MOST, true), (-1, false), (0, true), (20, false)] {
            let size = Size {
                most: 21,
                least: Some(least),
                negative,
            };
            assert_eq!(size_of(&size.number()), Some(size));
        }
        let row = Size {
            most: MAX_EXCEL_ROWS.ilog2() as i32 + 1,
            least: Some(0),
            negative: false,
        };
        assert_eq!(size_of(&ROW), Some(row));
        for value in [Size::up_to(MOST + 1).number(), perhaps_error(), anything()] {
            assert!(unknown(&value) && can_be_error(&value) && !is_error(&value));
        }
        for (number, most) in [(1., 1), (-1., 1), (0.5, 0), (1023., 10), (1024., 11)] {
            let size = Size::of(number).unwrap();
            assert_eq!((size.most, size.least), (most, Some(most - 1)), "{number}");
            assert_eq!(size.negative, number < 0.);
        }
        assert_eq!(Size::of(0.).unwrap().least, None);
        assert_eq!(Size::of(f64::INFINITY), None);
    }

    /// A number, an error, what can be one and what can be anything are four things.
    #[test]
    fn a_value_says_what_is_certain_about_it() {
        let all = [ROW, some_error(), perhaps_error(), anything()];
        assert!(all.iter().all(unknown));
        let which = |test: fn(&CellValue) -> bool| all.each_ref().map(test);
        assert_eq!(which(can_be_error), [false, true, true, true]);
        assert_eq!(which(is_error), [false, true, false, false]);
        assert_eq!(which(can_be_blank), [false, false, false, true]);
        let known = CellValue::Error(CellError::Na);
        assert!(is_error(&known) && !can_be_error(&known));
        // The first one counts, and where that is not certain nobody knows which one it is.
        assert_eq!(first_error([&ROW, &known]), Some(known.clone()));
        for before in &all[1..] {
            let found = first_error([before, &known]).unwrap();
            assert!(is_error(&found) && unknown(&found));
        }
        assert_eq!(first_error([&known, &all[1]]), Some(known));
        assert_eq!(first_error([&all[0], &all[2], &all[3]]), None);
    }

    /// TRUE and FALSE count as a number only where something is worked out with them.
    #[test]
    fn what_is_true_or_false_stays_that() {
        let truth = compared(&ROW, &CellValue::Number(1.));
        assert!(is_open_truth(&truth) && unknown(&truth) && !can_be_error(&truth));
        assert_eq!(size_of(&truth), Some(Size::up_to(1)));
        let CellValue::Number(number) = truth else {
            panic!("{truth:?}");
        };
        let kept = of_call("IFERROR", &[Expr::Number(number), Expr::Number(1.)]);
        assert!(is_open_truth(&kept));
        for value in [
            of_one(UnaryOp::Neg, &truth),
            of_one(UnaryOp::Pos, &truth),
            with(BinaryOp::Add, &truth, &CellValue::Number(0.)),
            of_call("ABS", &[Expr::Number(number)]),
            compared(&perhaps_error(), &ROW),
            ROW,
            some_error(),
            anything(),
        ] {
            assert!(!is_open_truth(&value), "{value:?}");
        }
    }

    /// A row that is not known can be outside, which is an error before one that comes later.
    #[test]
    fn a_place_that_is_not_known_can_be_outside() {
        let of = |op, number| of_two(op, Ok(SOME_ROW), Ok(number));
        let outside = |error| Outcome::Fails(CellValue::Error(error));
        for (value, count, wanted) in [
            (ROW, 2, Outcome::Unclear),
            (ROW, 2_097_151, Outcome::Works),
            (ROW, 2_097_150, Outcome::Unclear),
            (of(BinaryOp::Add, 1_024.), 1_023, outside(CellError::Ref)),
            (of(BinaryOp::Add, 1_024.), 1_024, Outcome::Unclear),
            (of(BinaryOp::Mul, -1.), 2, outside(CellError::Value)),
            (of(BinaryOp::Sub, 1.), 2_097_151, Outcome::Unclear),
            (
                of_two(BinaryOp::Div, Ok(0.5), Ok(SOME_ROW)),
                1,
                Outcome::Works,
            ),
            (perhaps_error(), 2, Outcome::Unclear),
            (some_error(), 2, Outcome::Fails(some_error())),
        ] {
            let found = Outcome::of_place(&value, count);
            match (&found, &wanted) {
                // Two that are not known are never equal.
                (Outcome::Fails(found), Outcome::Fails(wanted)) if unknown(wanted) => {
                    assert!(unknown(found) && is_error(found));
                }
                _ => assert_eq!(found, wanted, "{value:?} of {count}"),
            }
        }
    }

    #[test]
    fn nothing_times_what_can_be_an_error_is_not_nothing() {
        let times_nothing = |value: &CellValue| with(BinaryOp::Mul, &CellValue::Number(0.), value);
        let less = of_two(BinaryOp::Sub, Ok(SOME_ROW), Ok(5_000.));
        assert_eq!(times_nothing(&less), CellValue::Number(0.));
        for (op, by) in [(BinaryOp::Div, 1.), (BinaryOp::Pow, 2.)] {
            let divided = of_two(op, Ok(by), number(&less));
            assert!(can_be_error(&divided) && !is_error(&divided));
            assert!(can_be_error(&times_nothing(&divided)));
        }
        let half = of_two(BinaryOp::Div, Ok(SOME_ROW), Ok(2.));
        assert_eq!(times_nothing(&half), CellValue::Number(0.));
        // Too large for a number.
        let mut power = Size::up_to(21).number();
        for _ in 0..2 {
            power = of_two(BinaryOp::Pow, number(&power), Ok(40.));
        }
        assert!(can_be_error(&power));
    }

    /// Nothing can be divided by zero, and a text is no number. Which error that is depends on what
    /// it is worked out with.
    #[test]
    fn an_error_for_every_number_is_certain() {
        let wrong = Err(CellError::Value);
        for (value, is_number) in [(ROW, true), (perhaps_error(), false), (anything(), false)] {
            let found = [
                of_two(BinaryOp::Div, number(&value), Ok(0.)),
                of_two(BinaryOp::Mul, number(&value), wrong),
                of_two(BinaryOp::Add, wrong, number(&value)),
            ];
            let errors = [CellError::Div0, CellError::Value, CellError::Value];
            for (found, error) in found.iter().zip(errors) {
                assert!(is_error(found));
                assert_eq!(*found == CellValue::Error(error), is_number);
            }
        }
    }

    /// Only what is certainly no zero can divide, so one over a row is a number, and one over the
    /// distance from a row is not.
    #[test]
    fn a_number_that_is_never_a_zero_can_divide() {
        let of = |op, number| of_two(op, Ok(SOME_ROW), Ok(number));
        let positive = [
            ROW,
            of(BinaryOp::Add, 1.),
            of(BinaryOp::Sub, -1.),
            of(BinaryOp::Add, 0.),
            of(BinaryOp::Mul, 2.),
            of(BinaryOp::Div, 7.),
            of(BinaryOp::Pow, 2.),
            of(BinaryOp::Pow, -1.),
            of(BinaryOp::Pow, 0.5),
            of_two(BinaryOp::Div, Ok(3.), Ok(SOME_ROW)),
            with(BinaryOp::Mul, &ROW, &ROW),
            of_one(UnaryOp::Percent, &ROW),
            of_one(UnaryOp::Neg, &of_one(UnaryOp::Neg, &ROW)),
            of_call("SQRT", &[Expr::Number(SOME_ROW)]),
            of_call("INT", &[Expr::Number(SOME_ROW)]),
        ];
        for (index, value) in positive.iter().enumerate() {
            assert_eq!(side(value), Some(false), "{index}");
            let divided = with(BinaryOp::Div, &CellValue::Number(1.), value);
            assert_eq!(side(&divided), Some(false), "{index}");
        }
        let negative = of_one(UnaryOp::Neg, &ROW);
        assert_eq!(side(&negative), Some(true));
        assert_eq!(side(&of(BinaryOp::Mul, -2.)), Some(true));
        let can_be_zero = [
            of(BinaryOp::Sub, 5_000.),
            of(BinaryOp::Add, -1.),
            with(BinaryOp::Add, &ROW, &negative),
            with(BinaryOp::Sub, &ROW, &ROW),
            compared(&ROW, &CellValue::Number(1.)),
            of_call("MOD", &[Expr::Number(SOME_ROW), Expr::Number(7.)]),
            of_call("LN", &[Expr::Number(SOME_ROW)]),
            of_call("ROUND", &[Expr::Number(SOME_ROW), Expr::Number(-1.)]),
        ];
        for (index, value) in can_be_zero.iter().enumerate() {
            assert!(!can_be_error(value), "{index}");
            assert_eq!(side(value), None, "{index}");
            let divided = with(BinaryOp::Div, &CellValue::Number(1.), value);
            assert!(can_be_error(&divided) && !is_error(&divided), "{index}");
        }
    }
}

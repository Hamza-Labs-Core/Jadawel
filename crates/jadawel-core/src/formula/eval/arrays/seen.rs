// SPDX-License-Identifier: MPL-2.0
//! What can be seen of a result without working it out: whether it has several rows or columns,
//! and whether it can be a zero, for which `INDEX` gives all of them. What is not certain counts
//! as both.
use super::extent::PARTS;
use super::lambda::{is_lambda, parts, plain, signature};
use super::*;
use crate::formula::eval::texts::regional_number;
use crate::formula::functions::built_in;
use std::rc::Rc;

/// How many parts of formulas are looked at for one result.
const MOST_SEEN: u64 = 100_000;
/// How many functions and names of the workbook are looked at inside one another.
const MAX_DEPTH: usize = 8;
/// The values of a block that are looked at, to see whether one of them can be a zero.
const MOST_VALUES: usize = 1_000;
/// What `IF` gives without a third argument.
const FALSE: &Expr = &Expr::Bool(false);

/// Whether this part of a formula can have more than one value.
pub(super) fn can_fill(wb: &Workbook, at: CellCoord, expr: &Expr) -> bool {
    let mut look = Look::new(wb);
    let mut left = MOST_SEEN;
    // [`block`] knows nothing about what a function is told. Without one, what it says stays.
    look.part(at, expr, 0).fills()
        || (look.adds_up && fills_without_texts(wb, at, expr, look.seen))
        || (!has_function(wb, at, expr, 0, &mut left)
            && block(wb, at, expr, &mut Vec::new(), 0, true))
}

/// The same with what is in the cells now, where `SUM` leaves out a text: `SUM(A1,1)-1` is as
/// ordinary as `A1` for a number, and a zero for any text. This only adds to what was seen before.
/// Both together look at no more than [`MOST_SEEN`] parts, of which `seen` were looked at already.
/// Without room for all of them, nothing is added.
fn fills_without_texts(wb: &Workbook, at: CellCoord, expr: &Expr, seen: u64) -> bool {
    let mut look = Look {
        leaves_out: true,
        seen,
        ..Look::new(wb)
    };
    look.part(at, expr, 0).fills() && look.seen <= MOST_SEEN
}

/// Whether the result is a block because an `INDEX` in it gets a zero that is worked out, as in
/// `INDEX(B2:B4,IFERROR(NA(),1)-1)`. The zero has to be certain, and a fallback only counts if it
/// is certainly used, so that a formula that shows one value without it keeps that.
pub(super) fn takes_all(wb: &Workbook, at: CellCoord, expr: &Expr) -> All {
    let mut look = Look::new(wb);
    let found = look.part(at, expr, 0);
    if found.fills() {
        found.takes_all
    } else {
        All::No
    }
}

/// Whether an `INDEX` in this can have a zero later, as in `INDEX(B2:B4,A1)`, so that the result
/// is a block for some values of the cells that it reads and one value for others. What would be
/// worked out twice for a block, or would have no certain result as one, does not count.
pub(super) fn may_fill(wb: &Workbook, at: CellCoord, expr: &Expr) -> bool {
    let mut look = Look {
        is_grid: has_blocks(expr),
        ..Look::new(wb)
    };
    let found = look.part(at, expr, 0);
    found.may_fill && !look.is_barred && look.seen <= MOST_SEEN
}

/// The same for a formula that fills cells which somebody chose. These are there for any number of
/// values, so whole rows and columns count as well, and so does what is worked out twice.
pub(in crate::formula::eval) fn may_fill_array(wb: &Workbook, at: CellCoord, expr: &Expr) -> bool {
    let mut look = Look {
        is_array: true,
        ..Look::new(wb)
    };
    look.part(at, expr, 0).may_fill && look.seen <= MOST_SEEN
}

/// Whether this part of a formula certainly has one value, whatever is in the cells that it reads.
/// Every number that is not known can be a zero for an `INDEX` in it, unless it is certain that it
/// is none. Something such as `SUM` still makes one value out of all rows. A function or a name
/// that is not known can give anything.
pub(crate) fn is_always_one(wb: &Workbook, at: CellCoord, expr: &Expr) -> bool {
    let mut look = Look {
        is_inside: true,
        is_strict: true,
        ..Look::new(wb)
    };
    !look.part(at, expr, 0).fills() && look.seen <= MOST_SEEN
}

/// Whether an `INDEX` gives all rows or columns for a zero that is worked out.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum All {
    No,
    /// Only if a test that is not known chooses that part.
    Maybe,
    Yes,
}

/// Whether there is a `LAMBDA` or a call of one, also behind names of the workbook. It counts as
/// one if there are more than `left` parts.
fn has_function(wb: &Workbook, at: CellCoord, expr: &Expr, depth: usize, left: &mut u64) -> bool {
    if *left == 0 {
        return true;
    }
    *left -= 1;
    match expr {
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => has_function(wb, at, expr, depth, left),
        Expr::Binary { left: first, rest } => {
            has_function(wb, at, first, depth, left)
                || rest
                    .iter()
                    .any(|(_, right)| has_function(wb, at, right, depth, left))
        }
        Expr::Call { name, args } => {
            matches!(name.as_str(), "LAMBDA" | "@APPLY")
                || named_lambda(wb, at, name).is_some()
                || args
                    .iter()
                    .any(|arg| has_function(wb, at, arg, depth, left))
        }
        Expr::Name(name) if depth < MAX_DEPTH => {
            lines::definition(wb, at, name).is_some_and(|(sheet, definition)| {
                has_function(wb, (sheet, at.1, at.2), &definition, depth + 1, left)
            })
        }
        _ => false,
    }
}

/// A result, as far as it can be seen.
#[derive(Clone, Copy)]
struct Seen {
    /// There can be more than one row, and more than one column.
    rows: bool,
    cols: bool,
    /// There is certainly more than one cell, if this is no error.
    is_many: bool,
    /// It counts as one value because nobody asks `INDEX` for a zero in a cell, and with one there
    /// it has several. What adds up gets each of them, so nothing is certain about their total.
    can_repeat: bool,
    /// An `INDEX` in it gives all rows or columns.
    takes_all: All,
    /// An `INDEX` in it gives all rows or columns if a number that is not known is a zero.
    may_fill: bool,
    /// There can be more than one cell, whatever is in the cells that it reads.
    is_fixed: bool,
    /// These are whole rows or columns of a sheet.
    is_line: bool,
    /// Its first value, which is the only one if there are no others. What is said about zeros
    /// is true for the others as well.
    number: Number,
}

impl Seen {
    fn one(number: Number) -> Self {
        Self {
            rows: false,
            cols: false,
            is_many: false,
            can_repeat: false,
            takes_all: All::No,
            may_fill: false,
            is_fixed: false,
            is_line: false,
            number,
        }
    }

    fn error() -> Self {
        Self::one(Number::error(Fault::Other))
    }

    fn block(rows: bool, cols: bool) -> Self {
        Self {
            rows,
            cols,
            is_many: false,
            can_repeat: false,
            takes_all: All::No,
            may_fill: false,
            is_fixed: rows || cols,
            is_line: false,
            number: Number::unknown(false),
        }
    }

    /// A block that is there as it is, in cells or values.
    fn sure(rows: bool, cols: bool) -> Self {
        Self {
            is_many: rows || cols,
            ..Self::block(rows, cols)
        }
    }

    /// One of these, and a test says which one.
    fn either(test: Self, values: &[Self]) -> Self {
        let numbers: Vec<Number> = values.iter().map(|value| value.number).collect();
        let takes_all = || values.iter().map(|value| value.takes_all);
        // Only what all of them do is certain.
        let chosen = match takes_all().min() {
            Some(All::Yes) => All::Yes,
            _ => takes_all().max().unwrap_or(All::No).min(All::Maybe),
        };
        let number = Number::either(&numbers, test.number.is_told || test.number.is_answer);
        Self {
            number: Number {
                has_cell: number.has_cell || test.number.has_cell,
                ..number
            },
            is_many: values.iter().all(|value| value.is_many),
            takes_all: test.takes_all.max(chosen),
            ..values.iter().copied().fold(test, Self::with)
        }
    }

    /// Nothing is certain about it.
    fn anything() -> Self {
        Self {
            number: Number::unknown(true),
            ..Self::block(true, true)
        }
    }

    fn fills(self) -> bool {
        self.rows || self.cols
    }

    /// The size of what is worked out with both, or of either one.
    fn with(self, other: Self) -> Self {
        Self {
            rows: self.rows || other.rows,
            cols: self.cols || other.cols,
            is_many: self.is_many || other.is_many,
            can_repeat: self.can_repeat || other.can_repeat,
            takes_all: self.takes_all.max(other.takes_all),
            may_fill: self.may_fill || other.may_fill,
            is_fixed: self.is_fixed || other.is_fixed,
            ..self
        }
    }

    /// What this is as a part of a sum, if it counts.
    fn total(self) -> Range {
        if self.fills() {
            Range::ANY
        } else {
            self.number.range()
        }
    }

    /// Whether the total changes if this one value is there more than once, and it can be. Nothing for a sum
    /// and a one for a product stay that, and the largest of some numbers is the same one.
    fn repeats(self, name: &str) -> bool {
        self.can_repeat
            && !self.fills()
            && !match name {
                "SUM" => self.fixed() == Some(0.),
                "PRODUCT" => matches!(self.fixed(), Some(0. | 1.)),
                "AVERAGE" => false,
                _ => true,
            }
    }

    /// Whether it counts for a sum wherever it is.
    fn counts(self) -> bool {
        let number = self.number;
        !self.fills()
            && match number.is {
                Some(_) => number.kind == Kind::Number,
                None => number.is_number,
            }
    }

    /// The number, if it is the only value.
    fn known(self) -> Option<f64> {
        self.number.is.filter(|_| !self.fills())
    }

    /// The number, if it is the only value and the same one whatever is in the cells. It can be an
    /// error all the same, as `i^0` is for a text, so it is not known.
    fn fixed(self) -> Option<f64> {
        self.number.fixed().filter(|_| !self.fills())
    }

    /// As a number that is written there, if it is a [`Self::fixed`] one. That has nothing of the
    /// values in it, so nothing can be taken away from it that is in another number. One that can
    /// be the same number for every value as well is another matter, see [`meets_fixed`].
    fn written(self) -> Self {
        match self.fixed() {
            Some(number) if self.number.is.is_none() => Self {
                number: Number {
                    is_told: self.number.is_told,
                    is_answer: self.number.is_answer,
                    ..Number::of(number)
                },
                ..self
            },
            _ => self,
        }
    }

    /// Whether `SWITCH` takes this for the other one.
    fn is_same(self, other: Self) -> Option<bool> {
        self.known().zip(other.known())?;
        let (a, b) = self.number.value().zip(other.number.value())?;
        Some(values_equal(&a, &b))
    }
}

/// What a known number is. Each of these counts as one where a number is wanted, but not for a
/// comparison, a test or a sum.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Number,
    Bool,
    Text,
    /// Nothing at all.
    Blank,
}

/// What a known error is. `IFNA` only puts something in the place of one of them.
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    /// `#N/A`.
    Missing,
    /// Certainly another one.
    Other,
    /// It can be either.
    Unclear,
}

impl Fault {
    fn of(error: CellError) -> Self {
        match error {
            CellError::Na => Self::Missing,
            CellError::Unknown => Self::Unclear,
            _ => Self::Other,
        }
    }

    /// The error that is found first when these are worked out in order, if one of them is
    /// certainly an error. One before it that is not known can be another error.
    fn first<'a>(numbers: impl IntoIterator<Item = &'a Number>) -> Option<Self> {
        let mut is_known = true;
        for number in numbers {
            if number.is_error() {
                return Some(if is_known {
                    number.fault
                } else {
                    Self::Unclear
                });
            }
            is_known &= number.is.is_some();
        }
        None
    }
}

/// The least and the most that a number can be. Both are only as good as what is certain about it.
#[derive(Clone, Copy)]
struct Range {
    least: f64,
    most: f64,
}

impl Range {
    const ANY: Self = Self {
        least: f64::NEG_INFINITY,
        most: f64::INFINITY,
    };
    /// There is no number, as for an error.
    const NONE: Self = Self {
        least: f64::INFINITY,
        most: f64::NEG_INFINITY,
    };
    /// FALSE or TRUE, which are numbers where something is worked out with them.
    const TRUTH: Self = Self {
        least: 0.,
        most: 1.,
    };

    /// Only this number.
    fn only(number: f64) -> Self {
        Self {
            least: number,
            most: number,
        }
    }

    /// This number or more.
    fn over(least: f64) -> Self {
        Self { least, ..Self::ANY }
    }

    /// As far from zero as this, on both sides.
    fn around(most: f64) -> Self {
        Self { least: -most, most }
    }

    /// Whether nothing is left of it without what comes after the point.
    fn is_all_zero(self) -> bool {
        self.least <= self.most && self.least > -1. && self.most < 1.
    }

    /// The line of it if there is only one number.
    fn constant(self) -> Option<Line> {
        let is_one = self.least == self.most && self.least.is_finite();
        is_one.then(|| Line::fixed(self.least))
    }

    /// What `SUM` or `AVERAGE` certainly gives for these, if that is no zero for `INDEX`. Rounding
    /// keeps the order of two numbers, so what the ends of them give in the same steps are the
    /// ends of the result. One that may be left out is nothing for a sum. `as_one` if what can be
    /// there several times is taken for one value. Otherwise it can be there any number of times,
    /// and nobody knows how many an average has.
    fn proven(name: &str, all: &[Seen], as_one: bool) -> Option<Self> {
        let repeats = |value: &Seen| !as_one && value.repeats(name);
        let parts = match name {
            "AVERAGE" if all.iter().any(repeats) => return None,
            "SUM" => 1.,
            "AVERAGE" if all.iter().all(|value| value.counts()) => all.len() as f64,
            _ => return None,
        };
        let total = all.iter().fold(Self::only(0.), |total, value| {
            let range = if repeats(value) {
                value.total().repeated()
            } else {
                value.total()
            };
            total.plus(if value.counts() {
                range
            } else {
                range.or(Self::only(0.))
            })
        });
        let found = Self {
            least: total.least / parts,
            most: total.most / parts,
        };
        (found.least >= 1. || found.most <= -1.).then_some(found)
    }

    /// What `SUM` gives for these, which it adds in this order, if all of them count.
    fn total(all: &[Seen]) -> Self {
        all.iter()
            .fold(Self::only(0.), |total, value| total.plus(value.total()))
    }

    /// What some of these add up to, and at least one.
    fn repeated(self) -> Self {
        Self {
            least: if self.least >= 0. {
                self.least
            } else {
                f64::NEG_INFINITY
            },
            most: if self.most <= 0. {
                self.most
            } else {
                f64::INFINITY
            },
        }
    }

    /// All numbers of both.
    fn or(self, other: Self) -> Self {
        Self {
            least: self.least.min(other.least),
            most: self.most.max(other.most),
        }
    }

    fn negated(self) -> Self {
        Self {
            least: -self.most,
            most: -self.least,
        }
    }

    /// The same without the sign.
    fn size(self) -> Self {
        let most = self.least.abs().max(self.most.abs());
        let least = if self.least > 0. {
            self.least
        } else if self.most < 0. {
            -self.most
        } else {
            0.
        };
        Self { least, most }
    }

    fn plus(self, other: Self) -> Self {
        let (least, most) = (self.least + other.least, self.most + other.most);
        Self {
            least: if least.is_nan() {
                f64::NEG_INFINITY
            } else {
                least
            },
            most: if most.is_nan() { f64::INFINITY } else { most },
        }
    }

    /// What is worked out with two numbers, if it only grows or only gets smaller with each of them.
    /// Then it is between what their ends give. Where that is no number it can be near zero.
    fn corners(self, other: Self, value: fn(f64, f64) -> f64) -> Self {
        let mut all = Self::NONE;
        for a in [self.least, self.most] {
            for b in [other.least, other.most] {
                let number = value(a, b);
                let number = if number.is_nan() { 0. } else { number };
                all = all.or(Self {
                    least: number,
                    most: number,
                });
            }
        }
        all
    }
}

/// The largest place that somebody can want. This is about places alone: a cell can have any number,
/// also where a place is made of it, so nothing else about its value is known from this.
const MOST_PLACES: f64 = MAX_EXCEL_ROWS as f64;
/// What can be lost of a number, as a part of it, where something is worked out with it: once for
/// the number itself, and for what is known about it once more for each of its two parts.
const ROUNDED: f64 = 2. * f64::EPSILON;

/// The last binary digit of a number. The number is a multiple of it, and zero is one of any.
fn last_digit(number: f64) -> f64 {
    let bits = number.to_bits();
    let (exponent, digits) = (((bits >> 52) & 0x7ff) as i32, bits & ((1 << 52) - 1));
    if number == 0. {
        return f64::INFINITY;
    }
    let digits = if exponent == 0 {
        digits
    } else {
        digits | (1 << 52)
    };
    2_f64.powi(exponent.max(1) - 1_075 + digits.trailing_zeros() as i32)
}

/// Whether nothing is rounded in a multiple of this digit that is no larger than `most`.
fn has_room(most: f64, last: f64) -> bool {
    most <= 2_f64.powi(53) * last
}

/// A number as a multiple of the value of one name or cell, and something added to that. A value
/// that is not known is the same one wherever it is used, so `i-i` is nothing whatever `i` is.
///
/// What is no such multiple, as `i*i` or `i+j`, is a value of its own from there on. So what is lost
/// of it afterwards is still seen, as in `i*i+1E17-1E17`. See [`Look::followed`].
///
/// This is how the formula is written, and what is worked out can be another number because of
/// rounding. [`Self::is_exact`] says that it is this one for any value.
///
/// How far away it can be is there twice. [`Self::slack`] and [`Self::drift`] are for a value that
/// is a place, a whole number up to [`MOST_PLACES`], for which many steps round nothing. The other
/// two are for any value: with 2^53 for `i` nothing is left of the 1 in `i+1-i`.
#[derive(Clone, Copy, PartialEq)]
struct Line {
    /// The value of a name or cell, each with a number of its own.
    of: u64,
    times: f64,
    plus: f64,
    /// Nothing was rounded on the way, whatever the value is.
    is_exact: bool,
    /// It is the value itself. What is worked out with TRUE or a text is a number, and that is not
    /// equal to them.
    is_itself: bool,
    /// How much of `times` can come from rounding, or can have been lost in it. Of a multiple that
    /// is no larger nobody knows whether there is anything.
    slack: f64,
    /// The same for what does not depend on the value.
    drift: f64,
    /// As `slack` and `drift`, for a value that can be any number.
    far_slack: f64,
    far_drift: f64,
    /// What is worked out for the first place, in the same steps and with the same rounding. It is
    /// the result itself if that does not depend on the value, and no number if nobody knows it.
    one: f64,
}

impl Line {
    /// A value of which nothing is left, and perhaps something that came from rounding.
    const NOTHING: Self = Self {
        is_exact: false,
        ..Self::fixed(0.)
    };

    /// Nothing is known about it.
    const LOST: Self = Self {
        is_exact: false,
        drift: f64::INFINITY,
        far_drift: f64::INFINITY,
        one: f64::NAN,
        ..Self::fixed(0.)
    };

    /// A number that depends on no value.
    const fn fixed(number: f64) -> Self {
        Self {
            of: 0,
            times: 0.,
            plus: number,
            is_exact: true,
            is_itself: false,
            slack: 0.,
            drift: 0.,
            far_slack: 0.,
            far_drift: 0.,
            one: number,
        }
    }

    /// The value of a name or cell.
    fn value(of: u64) -> Self {
        Self {
            of,
            times: 1.,
            is_itself: true,
            one: 1.,
            ..Self::fixed(0.)
        }
    }

    /// Whether both are certainly the same value.
    fn is_same(self, other: Self) -> bool {
        self.is_exact
            && other.is_exact
            && (self.of, self.times, self.plus) == (other.of, other.times, other.plus)
            && self.times != 0.
    }

    /// Whether it is the same number for every value, also after rounding.
    fn is_constant(self) -> bool {
        self.times == 0. && self.slack == 0. && self.far_slack == 0.
    }

    /// Whether it is certainly nothing, which changes no number that it is added to.
    fn is_empty(self) -> bool {
        self.is_constant() && self.plus == 0. && self.drift == 0. && self.far_drift == 0.
    }

    /// How far away from this the number can be for a place.
    fn off(self) -> f64 {
        self.slack * MOST_PLACES + self.drift
    }

    /// The most that it can be for a place, without its sign.
    fn most(self) -> f64 {
        self.times.abs() * MOST_PLACES + self.plus.abs()
    }

    fn last_digit(self) -> f64 {
        last_digit(self.times).min(last_digit(self.plus))
    }

    /// Whether so much of it was rounded that some of a place can be lost. What is made of it in
    /// another way than this one can say has lost that as well.
    fn is_rough(self) -> bool {
        let off = self.off();
        off.is_nan() || off >= 0.001
    }

    /// Whether perhaps no part of it depends on the value.
    fn is_loose(self) -> bool {
        let left = self.times.abs() - self.slack;
        left.is_nan() || left <= 0.
    }

    /// Whether it can be a zero for `INDEX` because nothing is left of the value, or because of
    /// rounding. A place such as `i-1` is none for the first row, but that is how it is written, so
    /// it is as ordinary as `i`.
    fn can_vanish(self) -> bool {
        let is_zero = |number: f64| number.is_nan() || number.abs() < 1.;
        let is_gone = |left: f64| left.is_nan() || left <= 0.;
        if self.is_constant() {
            return is_zero(self.one);
        }
        let size = self.times.abs();
        // The value can be larger than any place, and what was rounded grows with it.
        if is_gone(size - self.far_slack - self.far_drift / MOST_PLACES) {
            return true;
        }
        // This grows with each place. If it is no zero for the first one as it is written, rounding
        // can still make it one there, or for the next one.
        let first = size + self.plus * self.times.signum();
        let off = self.slack + self.drift;
        if first + off >= 1. {
            let second = first + size - off - self.slack;
            is_zero(self.one) || second.is_nan() || second < 1.
        } else {
            is_gone(size - off)
        }
    }

    /// This many times as much. `is_short` if nothing of `by` itself was rounded.
    fn scaled(self, by: f64, is_short: bool) -> Self {
        let is_sign = by.abs() == 1.;
        let last = self.last_digit() * last_digit(by);
        let is_clean = is_short && self.off() == 0. && has_room(self.most() * by.abs(), last);
        // Twice as much, or a half, has the same digits.
        let is_shift = is_short && last_digit(by) == by.abs();
        let is_always = is_shift || (is_clean && self.is_constant());
        let (times, plus) = (self.times * by, self.plus * by);
        let rounded = if is_always || is_clean { 0. } else { ROUNDED };
        let far = if is_always { 0. } else { ROUNDED };
        Self {
            times,
            plus,
            is_exact: self.is_exact && is_sign,
            is_itself: false,
            slack: self.slack * by.abs() + times.abs() * rounded,
            drift: self.drift * by.abs() + plus.abs() * rounded,
            far_slack: self.far_slack * by.abs() + times.abs() * far,
            far_drift: self.far_drift * by.abs() + plus.abs() * far,
            one: self.one * by,
            ..self
        }
    }

    fn sum(self, other: Self) -> Self {
        let times = self.times + other.times;
        let is_simple = self.plus == 0. && other.plus == 0.;
        let is_one = self.times == 0. || other.times == 0. || times == 0.;
        let is_exact = self.is_exact && other.is_exact && is_simple && is_one;
        let last = self.last_digit().min(other.last_digit());
        let is_clean =
            self.off() == 0. && other.off() == 0. && has_room(self.most() + other.most(), last);
        let is_always = is_exact
            || self.is_empty()
            || other.is_empty()
            || (is_clean && self.is_constant() && other.is_constant());
        let rounded = if is_always || is_clean { 0. } else { ROUNDED };
        let far = if is_always { 0. } else { ROUNDED };
        let (all_times, all_plus) = (
            self.times.abs() + other.times.abs(),
            self.plus.abs() + other.plus.abs(),
        );
        Self {
            of: if self.is_constant() {
                other.of
            } else {
                self.of
            },
            times,
            plus: self.plus + other.plus,
            is_exact,
            is_itself: false,
            slack: self.slack + other.slack + all_times * rounded,
            drift: self.drift + other.drift + all_plus * rounded,
            far_slack: self.far_slack + other.far_slack + all_times * far,
            far_drift: self.far_drift + other.far_drift + all_plus * far,
            one: self.one + other.one,
        }
    }

    /// This many times as much, where nothing of `by` is a multiple of a value.
    fn multiplied(self, by: Self) -> Self {
        let off = by.off();
        // What was rounded in it has no end for any value, if it depends on one.
        let far = if by.is_constant() {
            by.far_drift
        } else {
            f64::INFINITY
        };
        let found = self.scaled(by.plus, true);
        let more = |part: f64, off: f64| if off == 0. { 0. } else { part * off };
        Self {
            is_exact: found.is_exact && by.is_exact,
            slack: found.slack + more(self.times.abs() + self.slack, off),
            drift: found.drift + more(self.plus.abs() + self.drift, off),
            far_slack: found.far_slack + more(self.times.abs() + self.far_slack, far),
            far_drift: found.far_drift + more(self.plus.abs() + self.far_drift, far),
            one: self.one * by.one,
            ..found
        }
    }

    /// What is worked out with both, if it is such a number as well.
    fn with(self, op: BinaryOp, other: Self) -> Option<Self> {
        let (mut a, mut b) = (self, other);
        if a.of != b.of && !a.is_constant() && !b.is_constant() {
            // Only one of the values can be in it.
            if b.is_loose() {
                b = Self::LOST;
            } else if a.is_loose() {
                a = Self::LOST;
            } else {
                return None;
            }
        }
        match op {
            BinaryOp::Add => Some(a.sum(b)),
            BinaryOp::Sub => Some(a.sum(b.scaled(-1., true))),
            BinaryOp::Mul if b.times == 0. => Some(a.multiplied(b)),
            BinaryOp::Mul if a.times == 0. => Some(b.multiplied(a)),
            BinaryOp::Div
                if b.is_constant() && b.plus != 0. && b.drift == 0. && b.far_drift == 0. =>
            {
                let is_short = last_digit(b.plus) == b.plus.abs();
                let found = a.scaled(1. / b.plus, is_short);
                Some(Self {
                    is_exact: found.is_exact && b.is_exact,
                    one: a.one / b.one,
                    ..found
                })
            }
            // The first power of a number is that number.
            BinaryOp::Pow if b.is_exact && b.is_constant() && b.plus == 1. => {
                Some(a.scaled(1., true))
            }
            _ => None,
        }
    }
}

/// A number for a row or column, as far as it can be seen.
#[derive(Clone, Copy)]
struct Number {
    /// An error is not a number, or not a finite one.
    is: Option<f64>,
    kind: Kind,
    /// Which error it is, if [`Self::is_error`].
    fault: Fault,
    never_zero: bool,
    /// It is what is left of a number that was divided by a whole one. That is not less than zero,
    /// but for numbers that are too large to have all whole ones it can be -2 or less. So it is
    /// never -1, and one more than it is never a zero.
    is_rest: bool,
    /// What it can be, if it is not known. See [`Self::range`].
    range: Range,
    /// It comes from something that a function was told, known or not. Somebody who writes
    /// `INDEX(A1:A9,B1)` wants one of the cells, but a function can be called with anything.
    is_told: bool,
    /// It is there because of an error, as what `ISERROR` says about one, or a function made it out
    /// of something else, as `N` does. It can be certain, but what is made of it in a way that is
    /// not looked at can be a zero. What such a number chooses is no different. This is where it
    /// comes from, so nothing that is made of it loses that. See [`Self::settled`].
    is_answer: bool,
    /// It is not known, and that is only because of what is in cells. A number of the formula that
    /// a cell only chooses is not one. This says nothing about its size. See [`Self::is_small`].
    is_cell: bool,
    /// It is not known, and what is in cells has a part in it, also if something else has.
    has_cell: bool,
    /// It is not known, and certainly a number if it is no error: something was worked out. What
    /// only was chosen can be a text or TRUE, which a sum leaves out in some places.
    is_number: bool,
    /// It is what is in one of these cells, or in all of them. If they have a text, TRUE or FALSE
    /// now, and no number, what adds up leaves that out. See [`Look::leaves_out`].
    cells: Option<RangeKey>,
    /// How it is there.
    held: Held,
    /// It is not known, and can be less than one with cells that are good places, as a tenth of
    /// one is. `INDEX` leaves out what comes after the point, and then it is a zero. What is made
    /// of it stays that.
    is_small: bool,
    /// What it is of the value of a name or cell, if it is not known. See [`Line`].
    line: Option<Line>,
    /// The same for the last name that got it. That one has its value once, however it was worked
    /// out, so `j-j` is nothing for `LET(j,i+1,j-j)` as well, where `i+1` can have been rounded.
    own: Option<Line>,
    /// The values that are not known and have a part in it, each as one bit. Two numbers without
    /// one in common do not take anything away from each other that is in both.
    sources: u128,
    /// The least that it is if all of its cells are places. Two numbers that are not less than zero
    /// do not take anything away from each other when they are added.
    floor: f64,
    /// How it was worked out.
    work: Work,
    /// What its [`Self::line`] does not say about the values in it.
    traces: Traces,
}

/// How a function gets what is in some cells. It makes a difference for TRUE and a text, which only
/// count as a value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    /// The cells themselves, as from `IF`, `INDEX` or a name for them.
    Cells,
    /// What is in them, as a block. That is what a function of the formula is told.
    Block,
    /// The value of one of them, as if it was written there.
    Value,
}

/// How a number can be related to the values that it is made of, where no [`Line`] says it. What
/// `SUM(i,1)` or `i*i/i` gives can be `i` again, so taking `i` away from it can leave nothing, for
/// every `i` or for those where something is rounded. `i*i` is another matter: that is `i` for a
/// single place, as `i-1` is nothing for one.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Traces(u8);

impl Traces {
    const NONE: Self = Self(0);
    /// It can be one of its values as it was, or nearly so.
    const COPY: Self = Self(1);
    /// It is the largest number of a range, or the smallest. One of each is no copy of the other.
    const MOST: Self = Self(2);
    const LEAST: Self = Self(4);
    /// It can have the other sign than one of its values.
    const TURNED: Self = Self(8);
    /// Something was divided by a value.
    const DIVIDED: Self = Self(16);
    /// It was multiplied or divided by what is already in it, so it can be the same number for
    /// every value.
    const QUOTIENT: Self = Self(32);

    fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    fn has(self, any: Self) -> bool {
        self.0 & any.0 != 0
    }

    fn and_if(self, is_so: bool, other: Self) -> Self {
        if is_so {
            self.and(other)
        } else {
            self
        }
    }

    fn of(all: &[Number]) -> Self {
        all.iter()
            .fold(Self::NONE, |traces, number| traces.and(number.traces))
    }
}

/// How a number was worked out, as far as something can be rounded there. What only has its own
/// digits can be taken away from another such number, and the difference has the right size. That is
/// not so for two products, and not for a sum, where the smaller number can have been lost.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Work {
    Nothing,
    Product,
    Sum,
}

/// The bit of a value in [`Number::sources`]. Two of them can have the same one in a formula with
/// many, and then less is certain.
fn source(of: u64) -> u128 {
    1 << (of % 128)
}

impl Number {
    fn of(number: f64) -> Self {
        Self {
            is: Some(number),
            kind: Kind::Number,
            fault: Fault::Other,
            never_zero: false,
            is_rest: false,
            range: Range::ANY,
            is_told: false,
            is_answer: false,
            is_cell: false,
            has_cell: false,
            is_number: false,
            cells: None,
            held: Held::Cells,
            is_small: false,
            line: None,
            own: None,
            sources: 0,
            floor: f64::NEG_INFINITY,
            work: Work::Nothing,
            traces: Traces::NONE,
        }
    }

    fn truth(is_true: bool) -> Self {
        Self {
            kind: Kind::Bool,
            ..Self::of(f64::from(u8::from(is_true)))
        }
    }

    /// A text that is read as this number.
    fn text(number: f64) -> Self {
        Self {
            kind: Kind::Text,
            ..Self::of(number)
        }
    }

    fn blank() -> Self {
        Self {
            kind: Kind::Blank,
            ..Self::of(0.)
        }
    }

    fn error(fault: Fault) -> Self {
        Self {
            fault,
            ..Self::of(f64::NAN)
        }
    }

    fn unknown(is_told: bool) -> Self {
        Self {
            is: None,
            kind: Kind::Number,
            fault: Fault::Other,
            never_zero: false,
            is_rest: false,
            range: Range::ANY,
            is_told,
            is_answer: false,
            is_cell: false,
            has_cell: false,
            is_number: false,
            cells: None,
            held: Held::Cells,
            is_small: false,
            line: None,
            own: None,
            sources: 0,
            floor: f64::NEG_INFINITY,
            work: Work::Nothing,
            traces: Traces::NONE,
        }
    }

    /// A number in a cell. Somebody who asks `INDEX` for that one does not want all of them.
    fn cell() -> Self {
        Self {
            is_cell: true,
            has_cell: true,
            floor: 1.,
            ..Self::unknown(false)
        }
    }

    /// The same if the cells are places that somebody wants, which are no zeros.
    fn with_places(self) -> Self {
        Self {
            never_zero: self.never_zero || (self.is_cell && !self.is_small),
            ..self
        }
    }

    /// Whether it is known, or would be with the cells.
    fn is_of_cells(&self) -> bool {
        self.is.is_some() || self.is_cell
    }

    /// The same after it was worked out by itself: one value that came from a block is as if it was
    /// written there.
    fn as_value(self) -> Self {
        Self {
            held: match self.held {
                Held::Block => Held::Value,
                held => held,
            },
            ..self
        }
    }

    /// The same where it is used. One that is there because of an answer and was not looked at can
    /// be a zero, as if a function was told it. With a cell it is as ordinary as the cell, but not
    /// if it was made smaller, or is certainly less than one.
    fn settled(self) -> Self {
        let is_in_one = self.range.least > -1. && self.range.most < 1.;
        let is_small = self.is_small || is_in_one || self.is_nothing();
        let is_open = !self.is_of_cells() || (self.is.is_none() && is_small);
        Self {
            is_told: self.is_told || (self.is_answer && is_open),
            ..self
        }
    }

    /// See [`Self::floor`].
    fn floor(&self) -> f64 {
        self.is.unwrap_or(self.floor.max(self.range.least))
    }

    /// See [`Line::is_rough`].
    fn is_rough(&self) -> bool {
        self.is.is_none() && self.line.is_some_and(Line::is_rough)
    }

    /// The same for what is worked out with the other one.
    fn floor_of(&self, op: BinaryOp, other: &Self) -> f64 {
        let (a, b) = (self.floor(), other.floor());
        match op {
            BinaryOp::Add => a + b,
            BinaryOp::Sub => other.is.map_or(f64::NEG_INFINITY, |b| a - b),
            BinaryOp::Mul if a >= 0. && b >= 0. => a * b,
            BinaryOp::Div if a >= 0. && b >= 0. => 0.,
            BinaryOp::Pow if a >= 1. && b >= 0. => 1.,
            _ => f64::NEG_INFINITY,
        }
    }

    /// Whether these two can have something in common that is taken away here, so that only what was
    /// rounded says what is left.
    fn can_cancel(&self, op: BinaryOp, other: &Self) -> bool {
        let can_shrink = match op {
            BinaryOp::Add => !(self.floor() >= 0. && other.floor() >= 0.),
            BinaryOp::Sub => true,
            _ => false,
        };
        let is_rounded =
            self.work.max(other.work) == Work::Sum || self.work.min(other.work) == Work::Product;
        can_shrink && is_rounded && self.has_same(other)
    }

    /// Whether the same values have a part in both.
    fn has_same(&self, other: &Self) -> bool {
        self.sources & other.sources != 0
    }

    /// Whether any two of these have a value in common.
    fn have_same(all: &[Self]) -> bool {
        let mut seen = 0;
        all.iter().any(|number| {
            let has_same = seen & number.sources != 0;
            seen |= number.sources;
            has_same
        })
    }

    /// Whether nothing can be left here for many values, because one of these is made of the other
    /// one in a way that is not followed. See [`Traces`].
    fn can_undo(&self, op: BinaryOp, other: &Self) -> bool {
        if !matches!(op, BinaryOp::Add | BinaryOp::Sub) {
            return false;
        }
        let both = self.traces.and(other.traces);
        let is_turned = op == BinaryOp::Sub || both.has(Traces::TURNED);
        let ends = |number: &Self| {
            let all = Traces::COPY.and(Traces::MOST).and(Traces::LEAST);
            Traces(number.traces.0 & all.0)
        };
        let is_spread = matches!(
            (ends(self), ends(other)),
            (Traces::MOST, Traces::LEAST)
                | (Traces::LEAST, Traces::MOST)
                | (Traces::NONE, Traces::NONE)
        );
        is_turned && !is_spread && self.has_same(other)
    }

    /// The same where one of them can be one number for every value, as `i*i/i/i` is, and any number
    /// is taken away from it. A line only says that it is a value.
    fn can_be_fixed(&self, op: BinaryOp, other: &Self) -> bool {
        let both = self.traces.and(other.traces);
        let is_turned = op == BinaryOp::Sub
            || (op == BinaryOp::Add
                && (both.has(Traces::TURNED) || Self::has_negative(&[*self, *other])));
        both.has(Traces::QUOTIENT) && is_turned
    }

    fn has_negative(all: &[Self]) -> bool {
        all.iter()
            .any(|number| number.is.is_some_and(|number| number < 0.))
    }

    /// The traces of what is worked out with both, if no line says what it is.
    fn traces_of(&self, op: BinaryOp, other: &Self) -> Traces {
        let both = self.traces.and(other.traces);
        let is_open = |number: &Self| number.is.is_none();
        match op {
            BinaryOp::Add => both,
            BinaryOp::Sub => both.and_if(is_open(other), Traces::TURNED),
            BinaryOp::Mul | BinaryOp::Div => {
                let both = both
                    .and_if(Self::has_negative(&[*self, *other]), Traces::TURNED)
                    .and_if(op == BinaryOp::Div && is_open(other), Traces::DIVIDED);
                let is_quotient = both.has(Traces::DIVIDED) && self.has_same(other);
                both.and_if(is_quotient, Traces::QUOTIENT.and(Traces::COPY))
            }
            // A whole power is a product. Any other one can undo a power.
            BinaryOp::Pow => match other.is {
                Some(power) if power >= 0. && power.fract() == 0. => both,
                _ => both.and(Traces::COPY).and(Traces::DIVIDED),
            },
            // A test is a one, with which a product stays what it is, and a text can be the number.
            _ => both.and(Traces::COPY),
        }
    }

    /// Whether it is certainly an error.
    fn is_error(&self) -> bool {
        self.is.is_some_and(|number| !number.is_finite())
    }

    /// Whether `INDEX` can give all rows or columns for it.
    fn can_mean_all(self) -> bool {
        match self.is {
            Some(number) => number.trunc() == 0.,
            None => {
                let can_be_zero = self.is_told || self.is_nothing();
                self.range.is_all_zero() || (can_be_zero && !self.is_never_zero())
            }
        }
    }

    /// Whether it is not known, but would be a zero for `INDEX` if nothing was rounded. Then it
    /// can be one. That says nothing certain about what it is.
    fn is_nothing(self) -> bool {
        self.is.is_none() && self.line.is_some_and(Line::can_vanish)
    }

    fn is_never_zero(self) -> bool {
        match self.is {
            Some(number) => number.trunc() != 0.,
            None => self.never_zero,
        }
    }

    /// The least and the most that it can be, if it is no error.
    fn range(self) -> Range {
        match self.is {
            Some(number) if number.is_finite() => Range {
                least: number,
                most: number,
            },
            Some(_) => Range::NONE,
            None => self.range,
        }
    }

    /// The number, if it is the same one for every value. Its range says which one that is, and only
    /// a line says that it is a number: TRUE has such a range as well.
    fn fixed(self) -> Option<f64> {
        let Range { least, most } = self.range();
        if least != most || !least.is_finite() {
            return None;
        }
        let is_it = |line: Line| line.is_constant() && line.one == least;
        let is_number =
            self.is.is_some() || self.line.is_some_and(is_it) || self.own.is_some_and(is_it);
        is_number.then_some(least)
    }

    /// The same without its sign.
    fn size(self) -> Range {
        let size = self.range().size();
        Range {
            least: if self.is_never_zero() {
                size.least.max(1.)
            } else {
                size.least
            },
            ..size
        }
    }

    /// The same for a number that is not known, with what is certain about its size.
    fn sized(self, never_zero: bool, range: Range) -> Self {
        Self {
            never_zero: never_zero || range.least >= 1. || range.most <= -1.,
            range,
            ..self
        }
    }

    /// The one of its lines that `line` says, or a number that is known.
    fn as_line(self, line: fn(Self) -> Option<Line>) -> Option<Line> {
        match self.is {
            Some(number) => number.is_finite().then_some(Line::fixed(number)),
            None => line(self),
        }
    }

    /// What is worked out with both as such a line.
    fn lines(self, op: BinaryOp, other: Self, line: fn(Self) -> Option<Line>) -> Option<Line> {
        let (a, b) = self.as_line(line).zip(other.as_line(line))?;
        a.with(op, b)
    }

    /// What a value and the same one give, if that is always the same and no error. Only what has
    /// one value for certain counts: a name, or the same steps with it again if `is_repeated`.
    fn with_itself(self, op: BinaryOp, other: Self, is_repeated: bool) -> Option<f64> {
        let same = |line: fn(Self) -> Option<Line>| {
            let (a, b) = line(self).zip(line(other))?;
            // Both are numbers where something is worked out with them, but not where they are
            // compared.
            a.is_same(b).then_some(a.is_itself == b.is_itself)
        };
        let is_equal = if is_repeated {
            true
        } else {
            let (own, line) = (same(|number| number.own), same(|number| number.line));
            own.into_iter().chain(line).reduce(|a, b| a || b)?
        };
        match op {
            BinaryOp::Sub => Some(0.),
            BinaryOp::Div => Some(1.),
            BinaryOp::Neq | BinaryOp::Lt | BinaryOp::Gt if is_equal => Some(0.),
            BinaryOp::Eq | BinaryOp::Lte | BinaryOp::Gte if is_equal => Some(1.),
            _ => None,
        }
    }

    /// Whether what is worked out with these two is never a zero, and what it can be.
    fn size_of(self, op: BinaryOp, other: Self) -> (bool, Range) {
        let is_none = |number: Self| number.is == Some(0.);
        let (a, b) = (self.range(), other.range());
        let (size, other_size) = (self.size(), other.size());
        match op {
            BinaryOp::Add | BinaryOp::Sub => (
                // A number that is added to nothing stays what it is.
                (self.is_never_zero() && is_none(other))
                    || (other.is_never_zero() && is_none(self))
                    || (op == BinaryOp::Add && self.is_rest && other.is == Some(1.))
                    || (op == BinaryOp::Add && other.is_rest && self.is == Some(1.)),
                a.plus(if op == BinaryOp::Sub { b.negated() } else { b }),
            ),
            BinaryOp::Mul => (
                size.least * other_size.least >= 1.,
                a.corners(b, |a, b| a * b),
            ),
            BinaryOp::Div => (
                size.least / other_size.most >= 1.,
                // Nothing is divided by zero, so that is only where these numbers end.
                if b.least >= 0. {
                    a.corners(b.size(), |a, b| a / b)
                } else if b.most <= 0. {
                    a.negated().corners(b.size(), |a, b| a / b)
                } else {
                    let most = size.most / other_size.least;
                    Range::around(if most.is_nan() { 0. } else { most })
                },
            ),
            BinaryOp::Pow => {
                let power = size.corners(b, f64::powf);
                let is_even = other.is.is_some_and(|number| number % 2. == 0.);
                let range = if a.least >= 0. || is_even {
                    power
                } else {
                    Range::around(power.most)
                };
                (power.least >= 1., range)
            }
            BinaryOp::Concat => (false, Range::ANY),
            BinaryOp::Eq
            | BinaryOp::Neq
            | BinaryOp::Lt
            | BinaryOp::Lte
            | BinaryOp::Gt
            | BinaryOp::Gte => (false, Range::TRUTH),
        }
    }

    /// The value, if a comparison with it is certain.
    fn value(self) -> Option<CellValue> {
        let number = self.is.filter(|number| number.is_finite())?;
        match self.kind {
            Kind::Number => Some(CellValue::Number(number)),
            Kind::Bool => Some(CellValue::Bool(number != 0.)),
            Kind::Text | Kind::Blank => None,
        }
    }

    /// One of these, or an error, and nobody knows which one. `is_told` if something that a
    /// function was told says it.
    fn either(all: &[Self], is_told: bool) -> Self {
        let can_be_zero =
            |number: &Self| number.is_told || number.is_answer || number.can_mean_all();
        let is_told = is_told || all.iter().any(can_be_zero);
        if !all.is_empty() && all.iter().all(Self::is_error) {
            return Self {
                is_told,
                ..Self::error(Fault::Unclear)
            };
        }
        Self {
            is_cell: !all.is_empty() && all.iter().all(|number| number.is_cell),
            has_cell: all.iter().any(|number| number.has_cell),
            is_small: all.iter().any(|number| number.is_small),
            floor: all.iter().map(Self::floor).fold(f64::INFINITY, f64::min),
            work: Self::work_of(all),
            traces: Traces::of(all).and(Traces::COPY),
            line: all.iter().any(Self::is_rough).then_some(Line::LOST),
            ..Self::unknown(is_told)
        }
        .sized(
            all.iter().all(|number| number.is_never_zero()),
            all.iter()
                .fold(Range::NONE, |range, number| range.or(number.range())),
        )
    }

    fn work_of(all: &[Self]) -> Work {
        all.iter()
            .map(|number| number.work)
            .max()
            .unwrap_or(Work::Nothing)
    }

    /// What is worked out with these in a way that is not looked at.
    fn from(all: &[Self]) -> Self {
        Self {
            has_cell: all.iter().any(|number| number.has_cell),
            is_answer: all.iter().any(|number| number.is_answer),
            work: Self::work_of(all),
            traces: Traces::of(all).and(Traces::COPY),
            line: all.iter().any(Self::is_rough).then_some(Line::LOST),
            ..Self::unknown(
                all.iter()
                    .any(|number| number.is_told || number.is_nothing()),
            )
        }
    }

    /// What is worked out with two numbers. `is_repeated` if both are the same steps with the same
    /// values.
    fn binary(self, op: BinaryOp, other: Self, is_repeated: bool) -> Self {
        let is_told = self.is_told || other.is_told;
        let is_answer = self.is_answer || other.is_answer;
        let known = if let Some(fault) = Fault::first(&[self, other]) {
            Some(Self::error(fault))
        } else if op == BinaryOp::Div && other.is == Some(0.) {
            // What is divided can be another error, if it is not known.
            let is_known = self.is.is_some();
            Some(Self::error(if is_known {
                Fault::Other
            } else {
                Fault::Unclear
            }))
        } else {
            let all = self.is.zip(other.is);
            match op {
                BinaryOp::Add => all.map(|(a, b)| Self::of(a + b)),
                BinaryOp::Sub => all.map(|(a, b)| Self::of(a - b)),
                BinaryOp::Mul => all.map(|(a, b)| Self::of(a * b)),
                BinaryOp::Div => all.map(|(a, b)| Self::of(a / b)),
                BinaryOp::Pow => all.map(|(a, b)| Self::of(a.powf(b))),
                BinaryOp::Concat => None,
                BinaryOp::Eq
                | BinaryOp::Neq
                | BinaryOp::Lt
                | BinaryOp::Lte
                | BinaryOp::Gt
                | BinaryOp::Gte => self
                    .value()
                    .zip(other.value())
                    .map(|(a, b)| Self::truth(compare_binary(op, &a, &b) == CellValue::Bool(true))),
            }
        };
        // Nothing times any number is nothing, but it can be an error.
        let is_nothing = op == BinaryOp::Mul && (self.is == Some(0.) || other.is == Some(0.));
        // A comparison with a text is not looked at, and can be FALSE. See [`Self::settled`].
        let is_worked_out = matches!(
            op,
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Pow
        );
        let (never_zero, mut range) = self.size_of(op, other);
        let same = self.with_itself(op, other, is_repeated);
        let (line, own) = match (op, same) {
            // Nothing is rounded there, however the value was worked out.
            (BinaryOp::Sub | BinaryOp::Div, Some(number)) => {
                let fixed = Some(Line::fixed(number));
                (fixed, fixed)
            }
            _ => (
                self.lines(op, other, |number| number.line),
                self.lines(op, other, |number| number.own),
            ),
        };
        let power = range.constant().filter(|_| op == BinaryOp::Pow);
        let (line, own) = (line.or(power), own.or(power));
        // Without the value there is only what was added to it, which is a zero for `i-i` and none
        // for `i/i*1`.
        let fixed = |line: Option<Line>| {
            let line = line.filter(|line| line.is_exact && line.times == 0.)?;
            Some(line.plus)
        };
        if let Some(number) = same.or_else(|| fixed(line)).or_else(|| fixed(own)) {
            range = Range::only(number);
        }
        // What is made of nothing can be nothing as well. A line says that itself.
        let is_told = is_told || (line.is_none() && (self.is_nothing() || other.is_nothing()));
        let is_rough = is_worked_out && (self.is_rough() || other.is_rough());
        let is_lost = is_rough || self.can_cancel(op, &other) || self.can_undo(op, &other);
        let traces = match line {
            Some(line) => {
                let both = self.traces.and(other.traces);
                both.and_if(line.times < 0., Traces::TURNED)
            }
            None => self.traces_of(op, &other),
        };
        let is_fixed = self.can_be_fixed(op, &other) && !line.is_some_and(Line::is_constant);
        let line = line.filter(|_| !is_fixed);
        let line = line.or((is_lost || is_fixed).then_some(Line::LOST));
        let work = match op {
            BinaryOp::Add | BinaryOp::Sub if self.is != Some(0.) && other.is != Some(0.) => {
                Work::Sum
            }
            BinaryOp::Add | BinaryOp::Sub => self.work.max(other.work),
            _ => self.work.max(other.work).max(Work::Product),
        };
        // A sum with a place is as ordinary as the place, but a part of one can be too small.
        let is_scaled = matches!(op, BinaryOp::Mul | BinaryOp::Div | BinaryOp::Pow);
        // With a place above it, it is no place any more, also where it can be no zero.
        let (stays, _) = self.with_places().size_of(op, other.with_places());
        let stays = stays && (op != BinaryOp::Pow || other.is.is_some());
        match known {
            Some(number) => Self {
                is_told,
                is_answer,
                ..number
            },
            None => Self {
                is_answer,
                is_cell: is_worked_out && self.is_of_cells() && other.is_of_cells(),
                has_cell: self.has_cell || other.has_cell,
                is_number: is_worked_out,
                is_small: self.is_small || other.is_small || (is_scaled && !stays),
                line,
                own,
                sources: self.sources | other.sources,
                floor: self.floor_of(op, &other),
                work,
                traces,
                ..Self::unknown(is_told || is_nothing)
            }
            .sized(never_zero, range),
        }
    }
}

/// The names that are given around a part, the last one first. A function keeps those that were
/// there when it got its own name.
type Names = Option<Rc<Name>>;

struct Name {
    name: String,
    value: Given,
    before: Names,
}

/// What a name stands for. A value is much larger than a function, so it has a place of its own.
/// That is made once for each name, and whoever reads the value copies only that.
enum Given {
    Function(Rc<Function>),
    Value(Box<Seen>),
}

impl Given {
    fn value(value: Seen) -> Self {
        Self::Value(Box::new(value))
    }
}

struct Function {
    definition: Expr,
    /// The sheet where it is written, and the names that it knows there.
    sheet: usize,
    names: Names,
}

struct Look<'a> {
    wb: &'a Workbook,
    names: Names,
    /// This is in a function. There a number that is not looked at can always be a zero.
    is_inside: bool,
    /// Nothing is taken for granted. See [`is_always_one`].
    is_strict: bool,
    /// The whole formula is worked out with blocks, also where it gives one value.
    is_grid: bool,
    /// See [`may_fill`].
    is_barred: bool,
    /// See [`may_fill_array`].
    is_array: bool,
    /// The parts that were looked at.
    seen: u64,
    /// The values of names and cells that are not known. See [`Line`].
    lines: u64,
    /// The values that are made of those in another way than a [`Line`] can say.
    made: u64,
    /// What was read for the part that is looked at. See [`Number::sources`].
    read: u128,
    /// The values of cells and ranges. Each has the same one wherever the formula reads it.
    cells: HashMap<RangeKey, u64>,
    /// This is in a `LET`.
    is_named: bool,
    /// Something in it adds up. See [`adds_up`].
    adds_up: bool,
    /// What is in the cells now says what is left out there.
    leaves_out: bool,
}

impl<'a> Look<'a> {
    fn new(wb: &'a Workbook) -> Self {
        Self {
            wb,
            names: None,
            is_inside: false,
            is_strict: false,
            is_grid: false,
            is_barred: false,
            is_array: false,
            seen: 0,
            lines: 0,
            made: 0,
            read: 0,
            cells: HashMap::new(),
            is_named: false,
            adds_up: false,
            leaves_out: false,
        }
    }
}

impl Look<'_> {
    fn find(&self, name: &str) -> Option<&Given> {
        let mut next = self.names.as_deref();
        while let Some(given) = next {
            if same_name(&given.name, plain(name)) {
                return Some(&given.value);
            }
            next = given.before.as_deref();
        }
        None
    }

    fn give(&mut self, name: &str, mut value: Given) {
        if let Given::Value(value) = &mut value {
            let number = &mut value.number;
            // Another name for the same value has that one's.
            let is_new = !number.own.is_some_and(|own| own.is_itself);
            if number.is.is_none() && is_new {
                self.lines += 1;
                number.own = Some(Line::value(self.lines));
                number.line = number.line.or(number.own);
                number.sources |= source(self.lines);
            }
        }
        self.names = Some(Rc::new(Name {
            name: plain(name).to_owned(),
            value,
            before: self.names.take(),
        }));
    }

    /// The number in a cell. Without a function or a name, one of the cells is what somebody wants,
    /// and what is made of it is not looked at.
    fn cell(&mut self, at: CellCoord, sheet: Option<&str>, row: u32, col: u32) -> Number {
        let found = self.range(at, sheet, (row, col, row, col));
        Number {
            cells: self.placed(at, sheet, (row, col, row, col)),
            line: found.map(|(of, _)| Line::value(of)),
            sources: found.map_or(0, |(_, sources)| sources),
            ..Number::cell()
        }
    }

    /// See [`Number::cells`].
    fn placed(
        &self,
        at: CellCoord,
        sheet: Option<&str>,
        (r1, c1, r2, c2): (u32, u32, u32, u32),
    ) -> Option<RangeKey> {
        let sheet = match sheet {
            _ if !self.leaves_out => None,
            Some(name) => self.wb.sheet_index_by_name(name),
            None => Some(at.0),
        };
        sheet.map(|sheet| (sheet, r1.min(r2), c1.min(c2), r1.max(r2), c1.max(c2)))
    }

    /// Whether something that adds up leaves this argument out.
    fn is_left_out(&mut self, arg: &Expr, value: &Seen) -> bool {
        let Some(cells) = value.number.cells else {
            return false;
        };
        if !self.has_only_texts(cells) {
            return false;
        }
        // A name has the value itself. Anything else can still be a part of a block, and so can one
        // that is there several times for a zero in a cell.
        let is_value = value.number.held == Held::Value
            && !value.can_repeat
            && (matches!(arg, Expr::Name(_)) || self.is_literal(arg));
        !is_value
    }

    /// Whether there is a text, TRUE or FALSE in these cells, and no number. The values of a large
    /// range are not looked at.
    fn has_only_texts(&mut self, (sheet, r1, c1, r2, c2): RangeKey) -> bool {
        let Some(sheet) = self.wb.sheets.get(sheet) else {
            return false;
        };
        let (rows, cols) = (r1..=r2, c1..=c2);
        let count = (u64::from(r2 - r1) + 1) * (u64::from(c2 - c1) + 1);
        if count > MOST_VALUES as u64 {
            return false;
        }
        self.seen = self.seen.saturating_add(count / 16);
        let mut has_text = false;
        for row in rows {
            for col in cols.clone() {
                match sheet.get_cell(row, col).map(|cell| &cell.value) {
                    None | Some(CellValue::Empty) => {}
                    Some(CellValue::Text(_) | CellValue::RichText(_) | CellValue::Bool(_)) => {
                        has_text = true;
                    }
                    Some(CellValue::Number(_) | CellValue::Error(_)) => return false,
                }
            }
        }
        has_text
    }

    /// The number of the values in these cells and their [`Number::sources`], in a function or
    /// beside a name.
    fn range(
        &mut self,
        at: CellCoord,
        sheet: Option<&str>,
        (r1, c1, r2, c2): (u32, u32, u32, u32),
    ) -> Option<(u64, u128)> {
        let sheet = match sheet {
            Some(name) => self.wb.sheet_index_by_name(name),
            None => Some(at.0),
        };
        let sheet = sheet.filter(|_| self.is_followed())?;
        let next = self.lines + 1;
        let of = *self.cells.entry((sheet, r1, c1, r2, c2)).or_insert(next);
        self.lines = self.lines.max(of);
        // Other ranges that were read can have some of the same cells.
        let has_same = |(s, top, left, bottom, right): RangeKey| {
            s == sheet
                && r1.min(r2) <= top.max(bottom)
                && r1.max(r2) >= top.min(bottom)
                && c1.min(c2) <= left.max(right)
                && c1.max(c2) >= left.min(right)
        };
        self.seen = self.seen.saturating_add(self.cells.len() as u64 / 16);
        let same = self.cells.iter().filter(|(cells, _)| has_same(**cells));
        let sources = same.fold(0_u128, |sources, (_, of)| sources | source(*of));
        Some((of, sources))
    }

    fn is_followed(&self) -> bool {
        self.is_inside || self.is_named
    }

    /// The same as a value of its own if it is not known and no [`Line`] says what it is, so that
    /// what is lost of it from here on is seen.
    fn followed(&mut self, number: Number) -> Number {
        if number.is.is_some() || number.line.is_some() || !self.is_followed() {
            return number;
        }
        self.made += 1;
        Number {
            // None of the others has such a number.
            line: Some(Line::value(u64::MAX - self.made)),
            ..number
        }
    }

    /// What a name stands for that gets this.
    fn given(&mut self, at: CellCoord, expr: &Expr, depth: usize) -> Given {
        if is_lambda(expr) {
            return Given::Function(self.function(at, expr));
        }
        if let Expr::Name(name) = expr {
            if let Some(Given::Function(function)) = self.find(name) {
                return Given::Function(function.clone());
            }
        }
        Given::value(self.part(at, expr, depth))
    }

    fn function(&mut self, at: CellCoord, definition: &Expr) -> Rc<Function> {
        self.seen = self.seen.saturating_add(parts(definition));
        Rc::new(Function {
            definition: definition.clone(),
            sheet: at.0,
            names: self.names.clone(),
        })
    }

    /// The same for the parameter of a function.
    fn told(&mut self, at: CellCoord, expr: &Expr, depth: usize) -> Given {
        match self.given(at, expr, depth) {
            Given::Value(mut value) => {
                value.number.is_told = true;
                value.number.held = Held::Block;
                Given::Value(value)
            }
            function => function,
        }
    }

    /// What a function gives that gets these. It knows its own names, whatever has the same
    /// ones where it is called.
    fn called(
        &mut self,
        at: CellCoord,
        function: &Function,
        args: Vec<Given>,
        depth: usize,
    ) -> Seen {
        // One that calls itself has no end here.
        if depth >= MAX_DEPTH {
            return Seen::anything();
        }
        let Ok((body, params)) = signature(&function.definition, args.len()) else {
            return Seen::error();
        };
        self.seen = self.seen.saturating_add(params.len() as u64);
        let outside = std::mem::replace(&mut self.names, function.names.clone());
        let was_inside = std::mem::replace(&mut self.is_inside, true);
        let mut args = args.into_iter();
        for name in params {
            let nothing = || Given::value(Seen::one(Number::blank()));
            self.give(name, args.next().unwrap_or_else(nothing));
        }
        let mut found = self.part((function.sheet, at.1, at.2), body, depth + 1);
        self.names = outside;
        self.is_inside = was_inside;
        if !found.fills() {
            found.number = found.number.as_value();
        }
        found
    }

    fn part(&mut self, at: CellCoord, expr: &Expr, depth: usize) -> Seen {
        let before = std::mem::take(&mut self.read);
        let mut found = self.unsettled(at, expr, depth);
        let is_count = matches!(expr, Expr::Call { name, .. } if counts(name) || counts_some(name));
        if !is_count {
            found.number.sources |= self.read;
        }
        self.read = before | found.number.sources;
        found.number = self.followed(found.number);
        let mut number = found.number.settled();
        number.is_told |= self.is_strict && number.is.is_none();
        Seen { number, ..found }
    }

    fn unsettled(&mut self, at: CellCoord, expr: &Expr, depth: usize) -> Seen {
        self.seen = self.seen.saturating_add(1);
        if self.seen > MOST_SEEN {
            return Seen::anything();
        }
        match expr {
            // One number for many, and a value that nobody knows, are no errors.
            Expr::Number(number) if number.is_nan() => Seen::one(Number::unknown(self.is_inside)),
            Expr::Error(CellError::Unknown) => Seen::one(Number::unknown(self.is_inside)),
            Expr::Number(number) => Seen::one(Number::of(*number)),
            Expr::Bool(is_true) => Seen::one(Number::truth(*is_true)),
            Expr::Missing => Seen::one(Number::blank()),
            Expr::Error(error) => Seen::one(Number::error(Fault::of(*error))),
            Expr::Text(text) => {
                let number = match regional_number(self.wb, text) {
                    Some(Ok(number)) => Number::text(number),
                    _ => Number::unknown(self.is_inside),
                };
                Seen::one(number)
            }
            Expr::Array(grid) => match grid.cells.as_slice() {
                [CellValue::Empty] if grid.is_one() => Seen::one(Number::blank()),
                [CellValue::RichText(_)] if grid.is_one() => Seen::one(Number::unknown(false)),
                [value] if grid.is_one() => self.part(at, &literal(value), depth),
                values => {
                    let (rows, cols) = grid.size();
                    let all_are = |test: fn(f64) -> bool| {
                        values.len() <= MOST_VALUES
                            && values.iter().all(|value| match value {
                                CellValue::Number(number) => !number.is_nan() && test(*number),
                                CellValue::Bool(is_true) => *is_true,
                                CellValue::Error(CellError::Unknown) => false,
                                CellValue::Error(_) => true,
                                _ => false,
                            })
                    };
                    // One of these can be what `IFERROR` or `IFNA` puts something else for.
                    let has_error = values
                        .iter()
                        .take(MOST_VALUES)
                        .any(|value| matches!(value, CellValue::Error(_)));
                    self.seen = self
                        .seen
                        .saturating_add(values.len().min(MOST_VALUES) as u64);
                    // Which of them it is can change, so no more than that is said about them.
                    let range = if all_are(|n| n >= 1.) {
                        Range::over(1.)
                    } else if all_are(|n| n >= 0.) {
                        Range::over(0.)
                    } else {
                        Range::ANY
                    };
                    Seen {
                        number: Number::unknown(self.is_inside || has_error)
                            .sized(all_are(|n| n.trunc() != 0.), range),
                        ..Seen::sure(rows > 1, cols > 1)
                    }
                }
            },
            Expr::RangeRef {
                sheet,
                start_row,
                start_col,
                end_row,
                end_col,
            } => Seen {
                is_line: !self.is_array && is_whole_line(expr),
                number: if (start_row, start_col) == (end_row, end_col) {
                    self.cell(at, sheet.as_deref(), *start_row, *start_col)
                } else {
                    let cells = (*start_row, *start_col, *end_row, *end_col);
                    let found = self.range(at, sheet.as_deref(), cells);
                    Number {
                        cells: self.placed(at, sheet.as_deref(), cells),
                        sources: found.map_or(0, |(_, sources)| sources),
                        ..Number::cell()
                    }
                },
                ..Seen::sure(start_row != end_row, start_col != end_col)
            },
            Expr::CellRef { sheet, row, col } => {
                Seen::one(self.cell(at, sheet.as_deref(), *row, *col))
            }
            // How many cells they mean is not known before.
            Expr::Spilled(_) => Seen::anything(),
            _ if is_moving(expr) => Seen::anything(),
            Expr::Name(name) => match self.find(name) {
                Some(Given::Value(value)) => **value,
                // Without a call it is an error.
                Some(Given::Function(_)) => Seen::error(),
                None => match lines::definition(self.wb, at, name) {
                    Some(_) if depth >= MAX_DEPTH => Seen::anything(),
                    Some((sheet, definition)) => {
                        let outside = self.names.take();
                        let found = self.part((sheet, at.1, at.2), &definition, depth + 1);
                        self.names = outside;
                        found
                    }
                    None if self.is_strict => Seen::anything(),
                    None => Seen::one(Number::unknown(false)),
                },
            },
            Expr::Unary { op, expr } => {
                let mut value = self.part(at, expr, depth);
                let number = &mut value.number;
                number.is = number.is.map(|n| match op {
                    UnaryOp::Neg => -n,
                    UnaryOp::Pos => n,
                    UnaryOp::Percent => n / 100.,
                });
                number.kind = Kind::Number;
                number.is_number |= *op != UnaryOp::Pos;
                number.cells = None;
                number.is_small |= *op == UnaryOp::Percent && number.is.is_none();
                let by = match op {
                    UnaryOp::Neg => -1.,
                    UnaryOp::Pos => 1.,
                    UnaryOp::Percent => 0.01,
                };
                let scaled = |line: Line| match op {
                    UnaryOp::Percent => Line {
                        one: line.one / 100.,
                        ..line.scaled(by, false)
                    },
                    _ => line.scaled(by, true),
                };
                number.line = number.line.map(scaled);
                number.own = number.own.map(scaled);
                number.is_rest = false;
                if *op == UnaryOp::Neg {
                    number.traces = number.traces.and(Traces::TURNED);
                }
                if *op != UnaryOp::Pos {
                    number.floor = f64::NEG_INFINITY;
                }
                if *op == UnaryOp::Percent {
                    number.work = number.work.max(Work::Product);
                }
                let range = number.range;
                let never_zero = number.never_zero && *op != UnaryOp::Percent;
                *number = number.sized(
                    never_zero,
                    match op {
                        UnaryOp::Neg => range.negated(),
                        UnaryOp::Pos => range,
                        UnaryOp::Percent => Range {
                            least: range.least / 100.,
                            most: range.most / 100.,
                        },
                    },
                );
                value
            }
            Expr::Binary { left, rest } => {
                let first = &**left;
                let mut left = self.part(at, first, depth);
                for (index, (op, right)) in rest.iter().enumerate() {
                    let is_repeated = index == 0 && first == right && self.is_steady(first);
                    let right = self.part(at, right, depth);
                    let mut number = left.number.binary(*op, right.number, is_repeated);
                    let is_sum = matches!(
                        op,
                        BinaryOp::Add
                            | BinaryOp::Sub
                            | BinaryOp::Mul
                            | BinaryOp::Div
                            | BinaryOp::Pow
                    );
                    // A text, or whether one is more than another one, is not looked at.
                    number.is_told |= self.is_inside && !is_sum && number.is.is_none();
                    let number = self.followed(number);
                    left = Seen {
                        number,
                        ..left.with(right)
                    };
                }
                left
            }
            Expr::Call { name, args } => self.call(at, name, args, depth),
            // A table or another file.
            _ if self.is_strict => Seen::anything(),
            _ => Seen::one(Number::unknown(false)),
        }
    }

    /// Whether this has the same value each time that it is worked out here, which is only looked
    /// at for names that have one and what operators make of them.
    fn is_steady(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Number(_) | Expr::Bool(_) | Expr::Text(_) => true,
            Expr::Name(name) => matches!(self.find(name), Some(Given::Value(_))),
            Expr::Unary { expr, .. } => self.is_steady(expr),
            Expr::Binary { left, rest } => {
                self.is_steady(left) && rest.iter().all(|(_, right)| self.is_steady(right))
            }
            _ => false,
        }
    }

    fn call(&mut self, at: CellCoord, name: &str, args: &[Expr], depth: usize) -> Seen {
        match (name, args) {
            (BLOCK | PARTS, [expr]) => return self.part(at, expr, depth),
            ("LET", _) => return self.named(at, args, depth),
            // Without a call it is an error.
            ("LAMBDA", _) => return Seen::error(),
            ("ISOMITTED", _) => return Seen::one(Number::unknown(true).sized(false, Range::TRUTH)),
            ("@APPLY", [function, args @ ..]) => {
                let Given::Function(function) = self.given(at, function, depth) else {
                    return Seen::anything();
                };
                let args = args.iter().map(|arg| self.told(at, arg, depth)).collect();
                return self.called(at, &function, args, depth);
            }
            ("REDUCE", [initial, values, function]) => {
                // Here each step gives one value, but Excel can have a block.
                let Given::Function(function) = self.given(at, function, depth) else {
                    return Seen::anything();
                };
                let value = || Given::value(Seen::one(Number::unknown(true)));
                let mut step = self.called(at, &function, vec![value(), value()], depth);
                if *initial == Expr::Missing {
                    // The first value is there without a call, and can be the only one.
                    step.number = Number::unknown(true);
                }
                let found = step
                    .with(self.part(at, initial, depth))
                    .with(self.part(at, values, depth));
                return Seen {
                    is_many: false,
                    may_fill: false,
                    ..found
                };
            }
            ("REDUCE", _) => return Seen::error(),
            _ => {}
        }
        if let Some((_, definition)) = named_lambda(self.wb, at, name) {
            let args = args.iter().map(|arg| self.told(at, arg, depth)).collect();
            let function = Function {
                definition,
                // It is worked out for the sheet where it is called.
                sheet: at.0,
                names: None,
            };
            return self.called(at, &function, args, depth);
        }
        if self.is_strict && built_in(name).is_none() {
            return Seen::anything();
        }
        match (name, args) {
            ("IF", [test, rest @ ..]) if matches!(rest.len(), 1 | 2) => {
                let test = self.part(at, test, depth);
                let (yes, no) = (&rest[0], rest.get(1).unwrap_or(FALSE));
                if let Some(number) = test.known() {
                    // A text with a number is not true or false.
                    if !number.is_finite() || test.number.kind == Kind::Text {
                        let fault = Fault::first([&test.number]).unwrap_or(Fault::Other);
                        return Seen::one(Number {
                            is_told: test.number.is_told,
                            ..Number::error(fault)
                        });
                    }
                    let chosen = if number == 0. { no } else { yes };
                    let mut found = self.part(at, chosen, depth);
                    found.can_repeat |= test.can_repeat;
                    found.number.is_told |= test.number.is_told;
                    found.number.is_answer |= test.number.is_answer;
                    return found;
                }
                // For several tests each part is worked out, and the test once more.
                self.is_barred |= test.may_fill;
                let values = [self.part(at, yes, depth), self.part(at, no, depth)];
                Seen::either(test, &values)
            }
            ("CHOOSE", [which, rest @ ..]) if !rest.is_empty() => {
                let which = self.part(at, which, depth);
                if let Some(number) = which.known() {
                    if which.number.is_error() {
                        return which;
                    }
                    let is_one = number >= 1. && number < args.len() as f64;
                    let Some(arg) = args.get(number as usize).filter(|_| is_one) else {
                        return Seen::error();
                    };
                    let mut found = self.part(at, arg, depth);
                    found.can_repeat |= which.can_repeat;
                    found.number.is_told |= which.number.is_told;
                    found.number.is_answer |= which.number.is_answer;
                    return found;
                }
                self.is_barred |= which.may_fill;
                let rest: Vec<Seen> = rest.iter().map(|arg| self.part(at, arg, depth)).collect();
                Seen::either(which, &rest)
            }
            _ => {
                let seen = args.iter().map(|arg| self.part(at, arg, depth));
                let mut seen: Vec<Seen> = seen.collect();
                if adds_up(name) {
                    for (arg, value) in args.iter().zip(&mut seen) {
                        // With a zero in a cell it is a block, and then TRUE does not count.
                        let is_read = matches!(value.number.kind, Kind::Bool | Kind::Text)
                            && !value.can_repeat;
                        if is_read && value.known().is_some() && self.is_literal(arg) {
                            value.number.kind = Kind::Number;
                        }
                    }
                    self.adds_up = true;
                    let pairs = args.iter().zip(&seen);
                    let rest: Vec<Seen> = pairs
                        .filter(|(arg, value)| !self.is_left_out(arg, value))
                        .map(|(_, value)| *value)
                        .collect();
                    if rest.len() < seen.len() {
                        return self.without_texts(name, &rest);
                    }
                }
                self.is_barred |= match (name, seen.as_slice()) {
                    // With blocks all of their parts are worked out.
                    ("IFS" | "SWITCH", _) => true,
                    // Where blocks are worked out, one value with such a fallback is not certain,
                    // unless it is only one for what is in the cells now.
                    ("IFERROR" | "IFNA", [value, fallback]) => {
                        self.is_grid && fallback.is_fixed && value.known().is_none()
                    }
                    _ => false,
                };
                let mut found = result(name, args, &seen);
                // What is made of an error is not looked at. What was said about one stays that in
                // the number itself. See [`Number::settled`].
                let is_choice = matches!(name, "IFERROR" | "IFNA" | "IFS" | "SWITCH");
                let has_error = seen.iter().any(|value| value.number.is_error());
                // `INDEX` says more itself. The others here get a function that says anything.
                let is_open = self.is_inside && name != "INDEX"
                    || has_error && !is_choice
                    || matches!(name, "MAP" | "SCAN" | "BYROW" | "BYCOL");
                found.number.is_told |= is_open && found.number.is.is_none();
                // What a function makes of a value is known here, but not what comes of it outside.
                let is_made = matches!(name, "N" | "NOT") || name.starts_with("IS");
                found.number.is_answer |= self.is_inside && is_made && found.number.is.is_some();
                found
            }
        }
    }

    /// What is left for something that adds up without the cells that have no number now.
    fn without_texts(&self, name: &str, seen: &[Seen]) -> Seen {
        if seen.is_empty() {
            return Seen::one(match name {
                "AVERAGE" => Number::error(Fault::Other),
                _ => Number::of(0.),
            });
        }
        let numbers: Vec<Number> = seen.iter().map(|value| value.number).collect();
        let mut number = number(name, seen, &numbers);
        number.is_told |= self.is_inside && number.is.is_none();
        Seen::one(number)
    }

    /// Whether `SUM` gets the one value of this as if it was written there. Then TRUE and a text
    /// with a number count, and in a block they do not.
    fn is_literal(&mut self, arg: &Expr) -> bool {
        self.seen = self.seen.saturating_add(parts(arg));
        !from_block(arg) && self.has_no_blocks(arg)
    }

    /// Whether no name in this can stand for a block. All that a function is told is one.
    fn has_no_blocks(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Name(name) => match self.find(name) {
                Some(Given::Value(value)) => !self.is_inside && !value.fills(),
                Some(Given::Function(_)) => false,
                None => true,
            },
            Expr::Unary { expr, .. } => self.has_no_blocks(expr),
            Expr::Binary { left, rest } => {
                self.has_no_blocks(left) && rest.iter().all(|(_, right)| self.has_no_blocks(right))
            }
            // These have names of their own.
            Expr::Call { name, .. } if matches!(name.as_str(), "LET" | "LAMBDA" | "@APPLY") => {
                false
            }
            Expr::Call { args, .. } => args.iter().all(|arg| self.has_no_blocks(arg)),
            _ => true,
        }
    }

    /// The result of a `LET`.
    fn named(&mut self, at: CellCoord, args: &[Expr], depth: usize) -> Seen {
        let Some((result, names)) = args.split_last() else {
            return Seen::error();
        };
        let mut known = HashSet::new();
        let is_new = |pair: &[Expr; 2]| match &pair[0] {
            Expr::Name(name) => known.insert(name.to_lowercase()),
            _ => false,
        };
        let (pairs, rest) = names.as_chunks::<2>();
        if pairs.is_empty() || !rest.is_empty() || !pairs.iter().all(is_new) {
            return Seen::error();
        }
        let outside = self.names.clone();
        let was_named = std::mem::replace(&mut self.is_named, true);
        for [name, value] in pairs {
            // The value does not know its own name.
            let mut value = self.given(at, value, depth);
            if let Given::Value(value) = &mut value {
                if !value.fills() {
                    value.number = value.number.as_value();
                }
            }
            if let Expr::Name(name) = name {
                self.give(name, value);
            }
        }
        let found = self.part(at, result, depth);
        self.names = outside;
        self.is_named = was_named;
        found
    }
}

/// Functions that only count the numbers of a block.
fn adds_up(name: &str) -> bool {
    matches!(name, "SUM" | "AVERAGE" | "PRODUCT" | "MIN" | "MAX")
}

/// What a function of Excel gives for arguments that were looked at.
fn result(name: &str, args: &[Expr], seen: &[Seen]) -> Seen {
    let numbers: Vec<Number> = seen.iter().map(|value| value.number).collect();
    let all = || seen.iter().copied().reduce(Seen::with);
    let sized = |rows: bool, cols: bool| Seen {
        number: Number::from(&numbers),
        can_repeat: seen.iter().any(|value| value.can_repeat),
        ..Seen::block(rows, cols)
    };
    let like = |value: Option<Seen>| value.map_or(sized(true, true), |v| sized(v.rows, v.cols));
    // Whether a size that is asked for is not certain to be one.
    let is_more = |index: usize| {
        let size = seen.get(index).map(|size| size.known().map(f64::trunc));
        size.is_some_and(|size| size != Some(1.))
    };
    match (name, seen) {
        ("INDEX", [from, places @ ..]) if matches!(places.len(), 1 | 2) => {
            index(*from, places, args.first().and_then(size))
        }
        ("INDEX", _) => Seen::anything(),
        ("IFERROR" | "IFNA", [value, fallback]) => {
            let is_error = value.number.is_error();
            // Whether the fallback is used, if that is certain.
            let is_used = match value.number.fault {
                _ if value.known().is_none() => None,
                _ if !is_error => Some(false),
                _ if name == "IFERROR" => Some(true),
                Fault::Missing => Some(true),
                Fault::Other => Some(false),
                Fault::Unclear => None,
            };
            let number = match is_used {
                Some(false) => value.number,
                Some(true) => Number {
                    is_told: value.number.is_told || fallback.number.is_told,
                    is_answer: true,
                    ..fallback.number
                },
                // Which error it is decides between the two.
                // If there is a text in the cells, it is no error.
                None => Number {
                    cells: value.number.cells,
                    held: value.number.held,
                    ..Number::either(&[value.number, fallback.number], is_error)
                },
            };
            Seen {
                number,
                is_many: if is_used == Some(true) {
                    fallback.is_many
                } else {
                    value.is_many
                },
                takes_all: if is_used == Some(true) {
                    fallback.takes_all
                } else {
                    value.takes_all
                },
                may_fill: match is_used {
                    Some(true) => fallback.may_fill,
                    Some(false) => value.may_fill,
                    None => value.may_fill || fallback.may_fill,
                },
                ..value.with(*fallback)
            }
        }
        // All of them count for the size, also those that are not chosen.
        ("IFS" | "SWITCH", _) => {
            let is_switch = name == "SWITCH";
            let is_complete = if is_switch {
                seen.len() > 2
            } else {
                !seen.is_empty() && seen.len().is_multiple_of(2)
            };
            let size = like(all());
            // They are told values, whatever those come from, and give one of them.
            let held = if size.fills() {
                Held::Block
            } else {
                Held::Value
            };
            Seen {
                number: if is_complete {
                    Number {
                        held,
                        ..chosen(is_switch, seen)
                    }
                } else {
                    Number::error(Fault::Other)
                },
                ..size
            }
        }
        ("XLOOKUP", [value, list, from, rest @ ..]) => {
            // One cell to look at can go with a row or column, which is then the result.
            let is_line = (list.is_many || !from.fills()) && !(from.rows && from.cols);
            let found = if is_line { *value } else { value.with(*from) };
            like(Some(rest.first().map_or(found, |none| found.with(*none))))
        }
        ("XMATCH", [value, ..]) => Seen {
            number: number(name, seen, &numbers),
            ..like(Some(*value))
        },
        // The value of one cell is asked for.
        ("SINGLE", _) => Seen {
            can_repeat: false,
            ..sized(false, false)
        },
        ("TRANSPOSE", [value]) => Seen {
            is_many: value.is_many,
            ..sized(value.cols, value.rows)
        },
        ("SORT" | "SORTBY", [value, ..]) => Seen {
            is_many: value.is_many,
            ..like(Some(*value))
        },
        // What is left can be one cell.
        ("UNIQUE" | "TAKE" | "DROP", [value, ..]) => like(Some(*value)),
        ("FILTER", [value, _, rest @ ..]) => {
            like(Some(rest.first().map_or(*value, |none| value.with(*none))))
        }
        ("TOCOL", [value, ..]) => sized(value.fills(), false),
        ("TOROW", [value, ..]) => sized(false, value.fills()),
        ("CHOOSECOLS", [value, which]) => sized(value.rows, which.fills()),
        ("CHOOSEROWS", [value, which]) => sized(which.fills(), value.cols),
        ("SEQUENCE", [_, ..]) if !seen.iter().any(|value| value.fills()) => {
            sized(is_more(0), is_more(1))
        }
        ("MAP", [_, _, ..]) => like(all()),
        ("SCAN", [_, values, _]) => like(Some(*values)),
        ("BYROW", [values, _]) => sized(values.rows, false),
        ("BYCOL", [values, _]) => sized(false, values.cols),
        _ if is_spilling(name) => sized(true, true),
        _ => {
            let number = number(name, seen, &numbers);
            let mut found = Seen::one(number);
            let is_total = is_total(name);
            for (index, (arg, value)) in args.iter().zip(seen).enumerate() {
                let is_plain = is_moving(arg)
                    || matches!(
                        arg,
                        Expr::CellRef { .. }
                            | Expr::RangeRef { .. }
                            | Expr::Name(_)
                            | Expr::Array(_)
                    );
                // `MIRR` makes one value out of its first argument, but has one for each rate.
                let is_setting = name == "TEXTJOIN" && index < 2;
                let is_whole = takes_whole(name, index) && !is_setting;
                if !(is_whole && (is_plain || is_total)) && !is_one_number(name, arg) {
                    let takes_all = if is_whole {
                        found.takes_all
                    } else {
                        found.takes_all.max(value.takes_all)
                    };
                    found = Seen {
                        takes_all,
                        may_fill: found.may_fill
                            || (value.may_fill && !is_whole && takes_each(name)),
                        ..found.with(*value)
                    };
                }
            }
            // Not all of these have a value for each one that they get.
            found.is_many = false;
            found
        }
    }
}

/// How many rows and columns a range or a list that is written in the formula has.
fn size(from: &Expr) -> Option<(f64, f64)> {
    match from {
        Expr::RangeRef {
            start_row,
            start_col,
            end_row,
            end_col,
            ..
        } => Some((
            f64::from(start_row.abs_diff(*end_row)) + 1.,
            f64::from(start_col.abs_diff(*end_col)) + 1.,
        )),
        Expr::Array(grid) => {
            let (rows, cols) = grid.size();
            Some((rows as f64, cols as f64))
        }
        _ => None,
    }
}

/// The error that `INDEX` certainly gives: what it looks in is one, or a place is one or outside.
fn index_fault(from: Seen, places: &[Seen], size: Option<(f64, f64)>) -> Option<Fault> {
    if places.iter().any(|place| place.fills()) {
        return None;
    }
    let source = if from.number.is_error() && !from.fills() {
        from.number
    } else if size.is_some() {
        Number::of(1.)
    } else {
        Number::unknown(false)
    };
    let most = match (size, places) {
        (Some((1., cols)), [_]) => [Some(cols), None],
        (Some((rows, cols)), _) => [Some(rows), Some(cols)],
        (None, _) => [None, None],
    };
    let mut numbers = vec![source];
    for (place, most) in places.iter().zip(most) {
        let is_outside = place.number.is.is_some_and(|number| {
            number.trunc() < 0. || most.is_some_and(|most| number.trunc() > most)
        });
        numbers.push(if is_outside && !place.number.is_error() {
            Number::error(Fault::Other)
        } else {
            place.number
        });
    }
    Fault::first(&numbers)
}

/// What `INDEX` gives for a row, a column or both. The size of what it looks in is there if it is
/// certain.
fn index(from: Seen, places: &[Seen], size: Option<(f64, f64)>) -> Seen {
    let all = |place: &Seen| place.number.can_mean_all();
    let (rows, cols) = match places {
        [row, col] => (from.rows && all(row), from.cols && all(col)),
        // One number for a single row counts its columns, and otherwise it is a whole row.
        [place] if !from.rows => (false, from.cols && all(place)),
        [place] => (all(place), from.cols),
        _ => (true, true),
    };
    // Without a cell in it, a place that can mean all of them always can.
    let is_always = |place: &Seen| all(place) && !place.number.has_cell;
    let is_fixed = from.is_fixed
        && match places {
            [row, col] => (from.rows && is_always(row)) || (from.cols && is_always(col)),
            [place] => (from.rows && from.cols) || is_always(place),
            _ => true,
        };
    // A zero that is certain, in what certainly has more rows or columns.
    let is_zero = |place: &Seen| place.known().is_some_and(|number| number.trunc() == 0.);
    let has_zero = match places {
        [row, col] => (from.rows && is_zero(row)) || (from.cols && is_zero(col)),
        [place] => is_zero(place),
        _ => false,
    };
    let takes_all = match has_zero {
        true if from.is_many => All::Yes,
        true => from.takes_all,
        false => All::No,
    };
    // A cell can have a zero, if nothing says otherwise. Whole rows and columns of the sheet
    // stay one value, unless the formula asks for all of them.
    let can_be_zero = |place: &Seen| !place.number.is_never_zero();
    let (has_rows, has_cols) = (from.rows || from.may_fill, from.cols || from.may_fill);
    let may_fill = !from.is_line
        && match places {
            [row, col] => (has_rows && can_be_zero(row)) || (has_cols && can_be_zero(col)),
            [place] => (has_rows && has_cols) || ((has_rows || has_cols) && can_be_zero(place)),
            _ => false,
        };
    // Any other place can be a zero later, as a cell can.
    let is_open = |place: &Seen| !place.number.is_never_zero();
    // A row and a column that are never a zero give one cell of it, however many it has.
    let is_picked = matches!(places, [row, col] if !is_open(row) && !is_open(col));
    let can_repeat = (from.can_repeat && !is_picked)
        || match places {
            [row, col] => (from.rows && is_open(row)) || (from.cols && is_open(col)),
            [place] => from.fills() && is_open(place),
            _ => true,
        };
    // Which value it is depends on the places, also if they are known here.
    let is_told = from.number.is_told
        || from.number.can_mean_all()
        || places
            .iter()
            .any(|place| place.number.is_told || place.number.is_answer);
    if let Some(fault) = index_fault(from, places, size) {
        return Seen::one(Number {
            is_told,
            ..Number::error(fault)
        });
    }
    let found = Seen {
        number: if from.number.is_error() {
            // All values of this block are errors.
            Number {
                is_told,
                ..Number::error(Fault::Unclear)
            }
        } else {
            Number {
                is_answer: from.number.is_answer,
                is_cell: from.number.is_cell,
                has_cell: from.number.has_cell || places.iter().any(|place| place.number.has_cell),
                is_small: from.number.is_small,
                floor: from.number.floor,
                work: from.number.work,
                traces: from.number.traces.and(Traces::COPY),
                cells: from.number.cells.and_then(|cells| part_of(cells, places)),
                held: from.number.held,
                ..Number::unknown(is_told)
            }
            .sized(from.number.is_never_zero(), from.number.range())
        },
        takes_all,
        may_fill,
        is_fixed,
        can_repeat,
        ..Seen::block(rows, cols)
    };
    // Several numbers give a value for each of them.
    let found = places.iter().fold(found, |found, place| found.with(*place));
    Seen {
        is_many: false,
        ..found
    }
}

/// The ones of these cells that `INDEX` gives for these places, or all that it can be if a place is
/// not known.
fn part_of((sheet, r1, c1, r2, c2): RangeKey, places: &[Seen]) -> Option<RangeKey> {
    if places.iter().any(|place| place.fills()) {
        return None;
    }
    let (row, col) = match places {
        [row, col] => (Some(row), Some(col)),
        // One number for a single row counts its columns.
        [place] if r1 == r2 => (None, Some(place)),
        [place] => (Some(place), None),
        _ => return None,
    };
    let part = |place: Option<&Seen>, first: u32, last: u32| {
        let Some(number) = place.and_then(|place| place.known()) else {
            return Some((first, last));
        };
        let number = number.trunc();
        if number == 0. {
            return Some((first, last));
        }
        let is_there = number >= 1. && number <= f64::from(last - first) + 1.;
        let line = first + is_there.then_some(number as u32 - 1)?;
        Some((line, line))
    };
    let (r1, r2) = part(row, r1, r2)?;
    let (c1, c2) = part(col, c1, c2)?;
    Some((sheet, r1, c1, r2, c2))
}

/// The number that `IFS` or `SWITCH` gives. What comes after a test that is certain does not
/// count.
fn chosen(is_switch: bool, seen: &[Seen]) -> Number {
    let (which, rest) = match seen {
        [which, rest @ ..] if is_switch => (Some(which), rest),
        _ => (None, seen),
    };
    let (pairs, last) = rest.as_chunks::<2>();
    // `SWITCH` compares an error as well, and what comes of that is not looked at.
    let is_open = |value: &Seen| value.number.is_told || is_switch && value.number.is_error();
    let mut is_told = which.is_some_and(is_open);
    let mut is_answer = which.is_some_and(|which| which.number.is_answer);
    let mut values = Vec::new();
    // Without one for all other cases it is #N/A.
    let mut end = Number::error(Fault::Missing);
    if let (true, [other]) = (is_switch, last) {
        end = other.number;
    }
    for [case, value] in pairs {
        is_told |= is_open(case);
        is_answer |= case.number.is_answer;
        let test = match which {
            Some(which) => which
                .is_same(*case)
                .map(|is_same| f64::from(u8::from(is_same))),
            // `IFS` goes on after a text with a number, where `IF` has an error.
            None if case.number.kind == Kind::Text => case.known().map(|_| 0.),
            None => case.known(),
        };
        match test {
            Some(test) if !test.is_finite() => {
                end = Number::error(case.number.fault);
                break;
            }
            Some(test) if test != 0. => {
                end = value.number;
                break;
            }
            Some(_) => {}
            None => values.push(value.number),
        }
    }
    if values.is_empty() {
        end.is_told |= is_told;
        end.is_answer |= is_answer;
        return end;
    }
    values.push(end);
    Number::either(&values, is_told || is_answer)
}

/// What a function such as `ISERROR` says about one value, if that is certain.
fn is_kind(name: &str, value: &Seen) -> Option<bool> {
    value.known()?;
    let fault = value.number.is_error().then_some(value.number.fault);
    let kind = value.number.kind;
    Some(match (name, fault) {
        ("ISERROR", _) => fault.is_some(),
        ("ISNA" | "ISERR", Some(Fault::Unclear)) => return None,
        ("ISNA", _) => fault == Some(Fault::Missing),
        ("ISERR", _) => fault == Some(Fault::Other),
        // What these say about nothing at all depends on how it is written.
        (_, None) if kind == Kind::Blank => return None,
        ("ISNUMBER", _) => fault.is_none() && kind == Kind::Number,
        ("ISTEXT", _) => fault.is_none() && kind == Kind::Text,
        ("ISNONTEXT", _) => fault.is_some() || kind != Kind::Text,
        ("ISLOGICAL", _) => fault.is_none() && kind == Kind::Bool,
        ("ISBLANK", _) => false,
        _ => return None,
    })
}

/// What `NOT` and `N` make of one value that is known and no error.
fn converted(name: &str, value: &Seen) -> Option<Number> {
    let number = value.known().filter(|number| number.is_finite())?;
    match (name, value.number.kind) {
        ("NOT", Kind::Number | Kind::Bool) => Some(Number::truth(number == 0.)),
        ("N", Kind::Number | Kind::Bool) => Some(Number::of(number)),
        // Also for a text with a number.
        ("N", Kind::Text) => Some(Number::of(0.)),
        _ => None,
    }
}

/// How a function leaves out some of the digits. Of numbers with no more than 15 digits none of
/// them makes a smaller number out of a larger one.
fn rounding(name: &str) -> Option<Rounding> {
    Some(match name {
        "ROUND" => Rounding::Nearest,
        "ROUNDUP" => Rounding::AwayFromZero,
        "ROUNDDOWN" | "TRUNC" => Rounding::TowardsZero,
        _ => return None,
    })
}

/// Functions that say TRUE or FALSE, or give an error.
fn is_truth(name: &str) -> bool {
    matches!(
        name,
        "AND"
            | "OR"
            | "XOR"
            | "NOT"
            | "EXACT"
            | "ISBLANK"
            | "ISERR"
            | "ISERROR"
            | "ISEVEN"
            | "ISFORMULA"
            | "ISLOGICAL"
            | "ISNA"
            | "ISNONTEXT"
            | "ISNUMBER"
            | "ISODD"
            | "ISREF"
            | "ISTEXT"
    )
}

/// Functions that count from one, as the kinds of errors and values do. A sheet has no more rows
/// than that, so nothing is lost of such a number.
fn counts(name: &str) -> bool {
    matches!(
        name,
        "MATCH" | "XMATCH" | "ROW" | "ROWS" | "COLUMN" | "COLUMNS" | "TYPE" | "ERROR.TYPE"
    )
}

/// Others that count, where it can be a zero.
fn counts_some(name: &str) -> bool {
    matches!(
        name,
        "COUNT" | "COUNTA" | "COUNTBLANK" | "COUNTIF" | "COUNTIFS" | "LEN"
    )
}

/// Up to here there is room for every whole number, also for a few times as many.
const MOST_WHOLE: f64 = 1e15;

/// Whether this is a whole number with which nothing is rounded to the next one when a number is
/// divided by it. See [`Number::is_rest`].
fn is_divisor(by: f64) -> bool {
    (1. ..=MOST_WHOLE).contains(&by) && by.fract() == 0.
}

/// What a function makes of these numbers, as far as that is looked at.
fn worked_out(name: &str, numbers: &[f64]) -> Option<f64> {
    Some(match (name, numbers) {
        ("ABS", [n]) => n.abs(),
        ("COS", [n]) => n.cos(),
        ("EXP", [n]) => n.exp(),
        ("LN", [n]) => n.ln(),
        ("SIN", [n]) => n.sin(),
        ("SQRT", [n]) => n.sqrt(),
        ("INT", [n]) => n.floor(),
        ("SIGN", [n]) if *n == 0. => 0.,
        ("SIGN", [n]) => n.signum(),
        ("TRUNC", [n]) => decimal::round(*n, 0, Rounding::TowardsZero),
        ("ROUND" | "ROUNDUP" | "ROUNDDOWN" | "TRUNC", [n, digits]) => {
            decimal::round(*n, digits.trunc() as i32, rounding(name)?)
        }
        ("MOD", [_, 0.]) => f64::NAN,
        ("MOD", [n, by]) => n - by * (n / by).floor(),
        ("SUM", all @ [_, ..]) => all.iter().sum(),
        // Nothing has no average, which is an error.
        ("AVERAGE", []) => f64::NAN,
        ("AVERAGE", all) => all.iter().sum::<f64>() / all.len() as f64,
        ("PRODUCT", all @ [_, ..]) => all.iter().product(),
        ("MIN", all @ [_, ..]) => all.iter().copied().fold(f64::INFINITY, f64::min),
        ("MAX", all @ [_, ..]) => all.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        _ => return None,
    })
}

/// Whether one of these is the same number for every value, and another one that is made of the
/// same value perhaps is as well, in a way that no [`Line`] says. Then one can be all of the other,
/// as in `SUM(i^0,-MEDIAN(i^0))`. What certainly changes with the value, as `i` does, is none.
fn meets_fixed(seen: &[Seen]) -> bool {
    let can_be_fixed = Traces::COPY
        .and(Traces::MOST)
        .and(Traces::LEAST)
        .and(Traces::QUOTIENT);
    let (mut fixed, mut others) = (0, 0);
    for value in seen.iter().filter(|value| value.number.is.is_none()) {
        if value.fixed().is_some() {
            fixed |= value.number.sources;
        } else if value.number.traces.has(can_be_fixed) {
            others |= value.number.sources;
        }
    }
    fixed & others != 0
}

/// The number that a function gives, if its arguments say that.
fn number(name: &str, seen: &[Seen], numbers: &[Number]) -> Number {
    if (name, seen.len()) == ("NA", 0) {
        return Number::error(Fault::Missing);
    }
    let found = Number::from(numbers);
    let is_answer = numbers.iter().any(|number| number.is_answer);
    if let [value] = seen {
        if let Some(is_true) = is_kind(name, value) {
            return Number {
                is_told: found.is_told,
                is_answer: is_answer || value.number.is_error(),
                ..Number::truth(is_true)
            };
        }
        if let Some(number) = converted(name, value) {
            return Number {
                is_told: found.is_told,
                is_answer,
                ..number
            };
        }
        if name == "ERROR.TYPE" && value.known().is_some_and(f64::is_finite) {
            return Number::error(Fault::Missing);
        }
    }
    // None of these passes over an error.
    let keeps_errors = match seen.len() {
        1 => matches!(
            name,
            "ABS"
                | "COS"
                | "EXP"
                | "LN"
                | "SIN"
                | "SQRT"
                | "INT"
                | "SIGN"
                | "TRUNC"
                | "N"
                | "NOT"
                | "LEN"
                | "ISEVEN"
                | "ISODD"
        ),
        2 => matches!(
            name,
            "ROUND" | "ROUNDUP" | "ROUNDDOWN" | "TRUNC" | "MOD" | "POWER"
        ),
        _ => false,
    };
    // These have the first error that they get.
    let has_first = adds_up(name) || matches!(name, "AND" | "OR" | "XOR");
    if keeps_errors || has_first {
        if let Some(fault) = Fault::first(numbers) {
            // Those that want one number can have #VALUE! for #N/A.
            let is_other = |number: &Number| !number.is_error() || number.fault == Fault::Other;
            let is_same = has_first || numbers.iter().all(is_other);
            return Number {
                is_told: found.is_told,
                ..Number::error(if is_same { fault } else { Fault::Unclear })
            };
        }
    }
    let made_of = |one: fn(Seen) -> Option<f64>| {
        let numbers: Option<Vec<f64>> = seen.iter().map(|value| one(*value)).collect();
        numbers.and_then(|numbers| worked_out(name, &numbers))
    };
    // One that can be there several times is not known as a part of a total. Zeros are nothing
    // together, and the average of any number of them is one too.
    let is_zero = |value: &Seen| value.fixed() == Some(0.);
    let repeats = !seen.iter().all(is_zero) && seen.iter().any(|value| value.repeats(name));
    let known = made_of(Seen::known);
    let is = known.filter(|_| !repeats);
    // Whether TRUE or a text counts for a sum depends on where it is. Nothing adds nothing, but
    // whether it counts for an average is not described, see [`known_gaps`]. FALSE adds nothing
    // either, and without any number the others have a zero as well.
    let is_nothing_left = name != "AVERAGE" && seen.iter().all(|value| value.known() == Some(0.));
    let can_be_left_out = |value: &Seen| {
        let counts_as_zero = match value.number.kind {
            Kind::Number => true,
            Kind::Blank => name == "SUM",
            Kind::Bool | Kind::Text => {
                is_nothing_left || (name == "SUM" && value.known() == Some(0.))
            }
        };
        value.known().is_some_and(f64::is_finite) && !counts_as_zero
    };
    let is_unsure = adds_up(name) && seen.iter().any(can_be_left_out);
    if let Some(is) = is.filter(|is| !is_unsure || is.is_nan()) {
        return Number {
            is_told: found.is_told,
            is_answer,
            ..Number::of(is)
        };
    }
    // What is made of numbers that are the same for every value is such a number, however much of
    // one is in another one. It is worked out as it will be, so what is rounded there is rounded
    // here.
    let fixed = made_of(Seen::fixed).filter(|_| !is_unsure);
    let certain = fixed.filter(|_| !repeats).map(Range::only);
    if let Some((range, line)) = certain.and_then(|range| Some((range, range.constant()?))) {
        return Number {
            line: Some(line),
            own: Some(line),
            traces: Traces::NONE,
            ..found
        }
        .sized(false, range);
    }
    // It can also be certain that nothing is left where it is not certain that all of them count.
    let total = (matches!(name, "SUM" | "AVERAGE") && !seen.is_empty()).then(|| {
        let Range { least, most } = Range::total(seen);
        // An average is this part of what they add up to.
        let parts = match name {
            "AVERAGE" => seen.len() as f64,
            _ => 1.,
        };
        Range {
            least: least / parts,
            most: most / parts,
        }
    });
    let is_nothing = total.is_some_and(Range::is_all_zero);
    let proven = Range::proven(name, seen, false);
    // What is only certain for one of each can be a zero with more of them. So can a sum with
    // something that is not looked at, if that can be taken away from the others. One of cells alone
    // stays as ordinary as they are.
    let is_open = |value: &Seen| {
        value.repeats(name) && !value.number.is_of_cells() && value.number.range().least < 0.
    };
    let is_lost = repeats
        && proven.is_none()
        && (known.is_some()
            || fixed.is_some()
            || Range::proven(name, seen, true).is_some()
            || seen.iter().any(is_open));
    // Beside others, such a number is as one that is written there, but for those that can be one
    // of its kind.
    let meets_fixed = name == "SUM" && meets_fixed(seen);
    let written: Vec<Seen>;
    let written_numbers: Vec<Number>;
    let (seen, numbers) = if name == "SUM" {
        written = seen.iter().map(|value| value.written()).collect();
        written_numbers = written.iter().map(|value| value.number).collect();
        (written.as_slice(), written_numbers.as_slice())
    } else {
        (seen, numbers)
    };
    // `MAX` and `MIN` also have those that are not known, which may not count.
    let counted = || {
        let numbers = seen
            .iter()
            .filter(|value| value.number.kind == Kind::Number);
        numbers.filter_map(|value| value.known())
    };
    // These leave out the sign or some of the digits, so what they make of cells depends on the
    // cells alone. A number that is not too small stays one if only what comes after the point is
    // left out.
    let (is_digits, is_rounded) = match (name, numbers) {
        ("ABS" | "SIGN" | "INT" | "TRUNC", [_]) => (true, true),
        ("ROUND" | "ROUNDUP" | "ROUNDDOWN" | "TRUNC", [_, digits]) => {
            (true, digits.is.is_some_and(|digits| digits >= 0.))
        }
        _ => (false, false),
    };
    let (never_zero, range) = match (name, numbers) {
        (_, [number, ..]) if is_digits => {
            let Range { least, most } = number.range();
            let sign = |n: f64| if n == 0. { 0. } else { n.signum() };
            let range = match name {
                "ABS" => number.size(),
                "SIGN" => Range {
                    least: sign(least),
                    most: sign(most),
                },
                "INT" => Range {
                    least: least.floor(),
                    most: most.floor(),
                },
                _ => {
                    // What is rounded is between what its ends give, as far as all numbers have
                    // no more than 15 digits. From there on a whole number keeps all of them, and
                    // one with something after the point loses some, and can get smaller than a
                    // whole one below it.
                    let digits = match numbers {
                        [_, digits] => digits.is.filter(|digits| digits.is_finite()),
                        _ => Some(0.),
                    };
                    let ends = digits.zip(rounding(name)).map(|(digits, rounding)| {
                        let digits = digits.trunc() as i32;
                        let round = |n: f64, end: fn(f64, f64) -> f64| {
                            if !n.is_finite() {
                                return n;
                            }
                            let rounded = decimal::round_digits(n, digits, rounding);
                            if digits >= 0 && n.abs() >= MOST_WHOLE {
                                end(n, rounded)
                            } else {
                                rounded
                            }
                        };
                        Range {
                            least: round(least, f64::min),
                            most: round(most, f64::max),
                        }
                    });
                    // It stays on its side of zero, however many digits there are.
                    ends.unwrap_or(Range {
                        least: if least >= 0. { 0. } else { f64::NEG_INFINITY },
                        most: if most <= 0. { 0. } else { f64::INFINITY },
                    })
                }
            };
            (is_rounded && number.is_never_zero(), range)
        }
        ("POWER", [number, power]) => number.size_of(BinaryOp::Pow, *power),
        ("MAX", _) => (
            false,
            Range::over(counted().fold(f64::NEG_INFINITY, f64::max)),
        ),
        ("MIN", _) => (
            false,
            Range {
                most: counted().fold(f64::INFINITY, f64::min),
                ..Range::ANY
            },
        ),
        // What is rounded on the way can put it on the other side of zero, and far away from it if
        // the number is large. With a whole divisor and a number that is not too large it cannot, and
        // then it is only less than zero if it is too small to be divided.
        ("MOD", [number, by]) => {
            let Range { least, most } = number.range();
            let is_exact = least >= -MOST_WHOLE && most <= MOST_WHOLE;
            let range = match by.is {
                Some(by) if is_exact && is_divisor(by) => Range {
                    least: -f64::MIN_POSITIVE,
                    most: by,
                },
                _ => Range::ANY,
            };
            (false, range)
        }
        ("SUM" | "AVERAGE", _) => (false, proven.unwrap_or(Range::ANY)),
        _ if is_truth(name) => (false, Range::TRUTH),
        _ if counts(name) => (false, Range::over(1.)),
        _ => (false, Range::ANY),
    };
    let is_whole = seen.iter().all(|value| value.fills());
    let traces = match (name, numbers) {
        ("POWER", [number, power]) => number.traces_of(BinaryOp::Pow, power),
        ("MAX", _) if is_whole => Traces::of(numbers).and(Traces::MOST),
        ("MIN", _) if is_whole => Traces::of(numbers).and(Traces::LEAST),
        _ if counts(name) || counts_some(name) => Traces::NONE,
        _ => {
            let is_divided = match name {
                "PRODUCT" => found.traces.has(Traces::DIVIDED),
                "QUOTIENT" | "LOG" => true,
                _ => false,
            };
            found
                .traces
                .and_if(Number::has_negative(numbers), Traces::TURNED)
                .and_if(
                    is_divided && Number::have_same(numbers),
                    Traces::QUOTIENT.and(Traces::DIVIDED),
                )
        }
    };
    // Whether these take one thing away from another that it can be made of.
    let can_undo = match name {
        "SUM" | "AVERAGE" | "MEDIAN" => {
            (traces.has(Traces::TURNED) && (meets_fixed || Number::have_same(numbers)))
                || (traces.has(Traces::QUOTIENT) && traces.has(Traces::TURNED))
        }
        "MOD" | "SUMXMY2" | "SUMX2MY2" => Number::have_same(numbers),
        _ => false,
    };
    let power = |line: fn(Number) -> Option<Line>| match (name, numbers) {
        ("POWER", [number, power]) => {
            let found = number.lines(BinaryOp::Pow, *power, line);
            found.or_else(|| range.constant())
        }
        _ => None,
    };
    Number {
        is_told: found.is_told || is_unsure || is_nothing,
        is_cell: is_digits && numbers.iter().all(Number::is_of_cells),
        is_number: is_digits || adds_up(name) || matches!(name, "POWER" | "MOD"),
        is_small: is_digits && (!is_rounded || numbers.iter().any(|number| number.is_small)),
        is_rest: matches!((name, numbers), ("MOD", [_, by]) if by.is.is_some_and(is_divisor)),
        // A sign is no more than one, and the others keep a whole number that is less.
        floor: match numbers.first() {
            Some(number) if is_rounded && number.floor() >= 0. => number.floor().floor().min(1.),
            _ => f64::NEG_INFINITY,
        },
        // What is left after a part of one is a zero for `INDEX`.
        line: match (name, numbers) {
            ("MOD", [_, by]) if by.range().is_all_zero() => Some(Line::NOTHING),
            // The others can be too small for that one.
            ("SUM" | "AVERAGE", [_, _, ..])
                if counted().any(|number| number.abs() >= MOST_WHOLE) =>
            {
                Some(Line::LOST)
            }
            _ if can_undo || is_lost => Some(Line::LOST),
            _ => power(|number| number.line).or(found.line),
        },
        own: power(|number| number.own),
        traces,
        ..found
    }
    .sized(never_zero, range)
}

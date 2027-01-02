// SPDX-License-Identifier: MPL-2.0
//! Ranks, spread, percentiles and the line through some points: `LARGE`, `RANK`, `STDEV`,
//! `PERCENTILE`, `CORREL`, `FORECAST` and the like. What Microsoft does not describe keeps
//! the result of the file.
mod prediction;
mod probability;
use super::arrays::unknown;
use super::lookup::Attempt;
use super::*;
use crate::decimal::to_15_digits;

const FUNCTIONS: &[&str] = &[
    "AVEDEV",
    "AVERAGEA",
    "CORREL",
    "COVAR",
    "COVARIANCE.P",
    "COVARIANCE.S",
    "DEVSQ",
    "FORECAST",
    "FORECAST.LINEAR",
    "GEOMEAN",
    "HARMEAN",
    "INTERCEPT",
    "LARGE",
    "MAXA",
    "MINA",
    "MODE",
    "MODE.SNGL",
    "PEARSON",
    "PERCENTILE",
    "PERCENTILE.EXC",
    "PERCENTILE.INC",
    "PERCENTRANK",
    "PERCENTRANK.EXC",
    "PERCENTRANK.INC",
    "QUARTILE",
    "QUARTILE.EXC",
    "QUARTILE.INC",
    "RANK",
    "RANK.AVG",
    "RANK.EQ",
    "RSQ",
    "SLOPE",
    "SMALL",
    "STDEV",
    "STDEV.P",
    "STDEV.S",
    "STDEVA",
    "STDEVP",
    "STDEVPA",
    "TRIMMEAN",
    "VAR",
    "VAR.P",
    "VAR.S",
    "VARA",
    "VARP",
    "VARPA",
];

/// How many numbers may be kept for the formulas that come next.
const MAX_HELD: usize = 2_000_000;
/// Sums of squares below this have lost digits.
const SMALLEST: f64 = 1e-290;

pub(super) fn is_known(name: &str) -> bool {
    FUNCTIONS.binary_search(&name).is_ok() || probability::handles(name)
}

pub(super) fn elementwise(name: &str) -> bool {
    probability::handles(name)
        && !matches!(
            name,
            "LINEST" | "LOGEST" | "GROWTH" | "KURT" | "SKEW" | "SKEW.P"
        )
}

/// Whether a function takes this argument as a whole, not one cell of it at a time.
pub(super) fn takes_whole(name: &str, index: usize) -> bool {
    match name {
        "LARGE" | "SMALL" | "TRIMMEAN" | "PERCENTILE" | "PERCENTILE.EXC" | "PERCENTILE.INC"
        | "PERCENTRANK" | "PERCENTRANK.EXC" | "PERCENTRANK.INC" | "QUARTILE" | "QUARTILE.EXC"
        | "QUARTILE.INC" => index == 0,
        "RANK" | "RANK.AVG" | "RANK.EQ" => index == 1,
        "FORECAST" | "FORECAST.LINEAR" => index == 1 || index == 2,
        "CORREL" | "COVAR" | "COVARIANCE.P" | "COVARIANCE.S" | "INTERCEPT" | "PEARSON" | "RSQ"
        | "SLOPE" | "FREQUENCY" => index < 2,
        "TREND" => index < 3,
        "MODE.MULT" => true,
        "GROWTH" => index < 3,
        "LINEST"
        | "LOGEST"
        | "PROB"
        | "T.TEST"
        | "TTEST"
        | "F.TEST"
        | "FTEST"
        | "CHISQ.TEST"
        | "CHITEST"
        | "STEYX"
        | "FORECAST.ETS.STAT"
        | "FORECAST.ETS.SEASONALITY" => index < 2,
        "FORECAST.ETS" | "FORECAST.ETS.CONFINT" => index == 1 || index == 2,
        "Z.TEST" | "ZTEST" => index == 0,
        "KURT" | "SKEW" | "SKEW.P" => true,
        name => FUNCTIONS.binary_search(&name).is_ok(),
    }
}

/// Whether a function that takes its first argument as a whole can still have several
/// results, as in `LARGE(A1:A9,{1,2,3})`.
pub(super) fn has_several(name: &str) -> bool {
    matches!(
        name,
        "FREQUENCY" | "MODE.MULT" | "TREND" | "LINEST" | "LOGEST" | "GROWTH"
    ) || takes_whole(name, 0) && !takes_whole(name, 1)
}

/// Whether text and logical values in cells count as numbers.
pub(super) fn counts_text(name: &str) -> bool {
    matches!(
        name,
        "AVERAGEA" | "MAXA" | "MINA" | "STDEVA" | "STDEVPA" | "VARA" | "VARPA"
    )
}

/// The numbers of ranges from small to large, and what was worked out with ranges. Many
/// formulas ask for the same range, as `RANK` does in a column of a thousand rows.
#[derive(Default)]
pub(super) struct Ranks {
    by_range: HashMap<RangeKey, Ranked>,
    held: usize,
    /// By the ranges and the place of the function in [`FUNCTIONS`].
    results: HashMap<(Vec<RangeKey>, usize), Held<f64>>,
    lines: HashMap<Vec<RangeKey>, Held<Line>>,
}

#[derive(Clone, Copy)]
struct Held<T> {
    /// Whether there is a cell with no known result, or this is not described.
    unsure: bool,
    result: Attempt<T>,
}

#[derive(Clone)]
struct Ranked {
    /// Whether there is a cell with no known result.
    unsure: bool,
    numbers: Attempt<Arc<[f64]>>,
}

/// Whether two numbers look the same in 15 digits but are not. Which of them is larger
/// depends on how each one was worked out.
fn nearly(a: f64, b: f64) -> bool {
    a != b && (a - b).abs() <= a.abs() * 1e-13 && to_15_digits(a) == to_15_digits(b)
}

/// What the numbers add up to around their middle.
struct Spread {
    count: f64,
    mean: f64,
    squares: f64,
    is_lost: bool,
}

impl Spread {
    fn of(numbers: &[f64]) -> Self {
        let line = Line::of(numbers.iter().map(|&n| (n, n)));
        Self {
            count: line.count,
            mean: line.mean.0,
            squares: line.products,
            is_lost: line.is_lost,
        }
    }

    /// The square of the standard deviation. A sample has one less to divide by.
    fn variance(&self, is_sample: bool) -> Attempt<f64> {
        let count = self.count - f64::from(u8::from(is_sample));
        if count <= 0. {
            return Err(CellError::Div0);
        }
        Ok(self.squares / count)
    }
}

/// The sums that every straight line through some points needs.
#[derive(Clone, Copy)]
struct Line {
    count: f64,
    mean: (f64, f64),
    /// The squares of the distances from the mean, for both sides.
    squares: (f64, f64),
    products: f64,
    /// Whether there are distances whose squares are too small for a number.
    is_lost: bool,
}

impl Line {
    fn of(points: impl Iterator<Item = (f64, f64)> + Clone) -> Self {
        // Distances from the first point, so that the same number many times has no spread
        // at all, and large numbers keep their digits.
        let first = points.clone().next().unwrap_or_default();
        let points = points.map(move |(a, b)| (a - first.0, b - first.1));
        let (mut count, mut sums) = (0., (0., 0.));
        for (a, b) in points.clone() {
            count += 1.;
            sums = (sums.0 + a, sums.1 + b);
        }
        let mean = if count > 0. {
            (sums.0 / count, sums.1 / count)
        } else {
            (0., 0.)
        };
        let (mut squares, mut products) = ((0., 0.), 0.);
        let (mut far_a, mut far_b) = (false, false);
        for (a, b) in points {
            let (a, b) = (a - mean.0, b - mean.1);
            squares = (squares.0 + a * a, squares.1 + b * b);
            products += a * b;
            far_a |= a != 0.;
            far_b |= b != 0.;
        }
        Self {
            count,
            mean: (first.0 + mean.0, first.1 + mean.1),
            squares,
            products,
            is_lost: (far_a && squares.0 < SMALLEST) || (far_b && squares.1 < SMALLEST),
        }
    }

    /// How much the first side grows for one more on the second.
    fn slope(&self) -> Attempt<f64> {
        if self.squares.1 == 0. {
            return Err(CellError::Div0);
        }
        Ok(self.products / self.squares.1)
    }

    fn at(&self, x: f64) -> Attempt<f64> {
        Ok(self.mean.0 + self.slope()? * (x - self.mean.1))
    }

    fn correlation(&self) -> Attempt<f64> {
        let size = self.squares.0.sqrt() * self.squares.1.sqrt();
        if size == 0. {
            return Err(CellError::Div0);
        }
        Ok((self.products / size).clamp(-1., 1.))
    }
}

/// The value at a part of the list, from 0 to 1.
pub(super) fn percentile(list: &[f64], part: f64, is_exclusive: bool) -> Attempt<f64> {
    percentile_of(list.len(), |index| list[index], part, is_exclusive)
}

/// The same for `len` numbers in order, which do not have to be in a list.
pub(super) fn percentile_of(
    len: usize,
    at: impl Fn(usize) -> f64,
    part: f64,
    is_exclusive: bool,
) -> Attempt<f64> {
    if !part.is_finite() {
        // One that is not known passes every comparison below.
        return Err(CellError::Num);
    }
    let count = len as f64;
    let place = if is_exclusive {
        if part <= 0. || part >= 1. {
            return Err(CellError::Num);
        }
        part * (count + 1.)
    } else {
        if !(0. ..=1.).contains(&part) {
            return Err(CellError::Num);
        }
        part * (count - 1.) + 1.
    };
    // 0.07 times 100 is a little more than 7.
    let place = to_15_digits(place);
    if len == 0 || place < 1. || place > count {
        return Err(CellError::Num);
    }
    let index = place as usize - 1;
    let (low, rest) = (at(index), place.fract());
    Ok(if rest > 0. && index + 1 < len {
        low + rest * (at(index + 1) - low)
    } else {
        low
    })
}

/// How often each number is there, the first one first.
pub(super) fn tally(numbers: &[f64]) -> Vec<(f64, usize)> {
    tally_of(numbers.iter().map(|&number| (number, 1)))
}

/// The same for numbers that are there several times.
pub(super) fn tally_of(numbers: impl Iterator<Item = (f64, usize)>) -> Vec<(f64, usize)> {
    let mut found: Vec<(f64, usize)> = Vec::new();
    let mut places = HashMap::new();
    for (number, copies) in numbers {
        // Zero with and without a minus are one number.
        let place = *places.entry((number + 0.).to_bits()).or_insert(found.len());
        match found.get_mut(place) {
            Some((_, times)) => *times = times.saturating_add(copies),
            None => found.push((number, copies)),
        }
    }
    found
}

fn finite(number: f64) -> Attempt<f64> {
    number.is_finite().then_some(number).ok_or(CellError::Num)
}

impl EvalCtx<'_, '_> {
    #[tracing::instrument(level = "trace", skip_all, fields(function = name, arguments = args.len()))]
    pub(super) fn statistic(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> CellValue {
        match self.statistic_of(wb, at, name, args).and_then(finite) {
            Ok(number) => CellValue::Number(number),
            Err(error) => CellValue::Error(error),
        }
    }

    fn statistic_of(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Attempt<f64> {
        match (name, args) {
            (_, []) => self.not_described(),
            _ if probability::handles(name) => self.probability(wb, at, name, args),
            ("LARGE" | "SMALL", [list, place]) => {
                let list = self.ranked_numbers(wb, at, list)?;
                let place = self.single_number(wb, at, place)?;
                if place.fract() != 0. {
                    return self.not_described();
                }
                if place < 1. || place > list.len() as f64 {
                    return Err(CellError::Num);
                }
                let index = place as usize - 1;
                Ok(match name {
                    "SMALL" => list[index],
                    _ => list[list.len() - 1 - index],
                })
            }
            ("RANK" | "RANK.EQ" | "RANK.AVG", [number, list] | [number, list, _]) => {
                let number = self.single_number(wb, at, number)?;
                let is_up = match args.get(2) {
                    None => false,
                    Some(order) => self.single_number(wb, at, order)? != 0.,
                };
                if let Expr::Error(error) = list {
                    return Err(*error);
                }
                self.range_arg(wb, at, list).ok_or(CellError::Value)?;
                let list = self.ranked_numbers(wb, at, list)?;
                let (from, to) = self.place_in(&list, number);
                if from == to {
                    return Err(CellError::Na);
                }
                let before = if is_up { from } else { list.len() - to };
                let ties = if name == "RANK.AVG" { to - from - 1 } else { 0 };
                Ok(before as f64 + 1. + ties as f64 / 2.)
            }
            ("PERCENTILE" | "PERCENTILE.INC" | "PERCENTILE.EXC", [list, part]) => {
                let list = self.ranked_numbers(wb, at, list)?;
                let part = self.single_number(wb, at, part)?;
                percentile(&list, part, name == "PERCENTILE.EXC")
            }
            ("QUARTILE" | "QUARTILE.INC" | "QUARTILE.EXC", [list, quarter]) => {
                let list = self.ranked_numbers(wb, at, list)?;
                let told = self.single_number(wb, at, quarter)?;
                let quarter = told.trunc();
                percentile(&list, quarter / 4., name == "QUARTILE.EXC")
            }
            (
                "PERCENTRANK" | "PERCENTRANK.INC" | "PERCENTRANK.EXC",
                [list, number] | [list, number, _],
            ) => {
                let list = self.ranked_numbers(wb, at, list)?;
                let number = self.single_number(wb, at, number)?;
                let digits = match args.get(2) {
                    None => 3.,
                    Some(digits) => self.single_number(wb, at, digits)?.trunc(),
                };
                self.percent_rank(&list, number, digits, name == "PERCENTRANK.EXC")
            }
            ("TRIMMEAN", [list, part]) => {
                let list = self.ranked_numbers(wb, at, list)?;
                let part = self.single_number(wb, at, part)?;
                if !(0. ..=1.).contains(&part) || list.is_empty() {
                    return Err(CellError::Num);
                }

                // As many at each end.
                let count = list.len();
                let cut = (to_15_digits(count as f64 * part) / 2.) as usize;
                let kept = &list[cut..count - cut];
                if let Some(error) = self.charge_work(kept.len() as u64) {
                    return Err(error);
                }
                if kept.is_empty() {
                    return Err(CellError::Div0);
                }
                Ok(kept.iter().sum::<f64>() / kept.len() as f64)
            }
            ("FORECAST" | "FORECAST.LINEAR", [x, ys, xs]) => {
                let x = self.single_number(wb, at, x)?;
                self.line_through(wb, at, ys, xs)?.at(x)
            }
            ("SLOPE", [ys, xs]) => self.line_through(wb, at, ys, xs)?.slope(),
            ("INTERCEPT", [ys, xs]) => self.line_through(wb, at, ys, xs)?.at(0.),
            ("RSQ", [ys, xs]) => {
                let correlation = self.line_through(wb, at, ys, xs)?.correlation()?;
                Ok(correlation * correlation)
            }
            ("CORREL" | "PEARSON", [a, b]) => self.line_of(wb, at, a, b)?.correlation(),
            ("COVAR" | "COVARIANCE.P" | "COVARIANCE.S", [a, b]) => {
                let line = self.line_of(wb, at, a, b)?;
                let count = match name {
                    "COVARIANCE.S" => line.count - 1.,
                    _ => line.count,
                };
                if count <= 0. {
                    return Err(CellError::Div0);
                }
                Ok(line.products / count)
            }
            ("MODE" | "MODE.SNGL", args) => self.once(wb, at, name, args, |ctx| {
                let modes = ctx.most_frequent(wb, at, args)?;
                modes.first().copied().ok_or(CellError::Na)
            }),
            _ if takes_whole(name, 0) && takes_whole(name, 2) => {
                self.once(wb, at, name, args, |ctx| {
                    let numbers = if counts_text(name) {
                        ctx.counted_numbers(wb, at, args)?
                    } else {
                        ctx.numeric_args(wb, at.0, at.1, at.2, args)?
                    };
                    if numbers.is_empty() && matches!(name, "AVEDEV" | "GEOMEAN" | "HARMEAN") {
                        return Err(CellError::Div0);
                    }
                    let is_spread =
                        name == "DEVSQ" || name.starts_with("STDEV") || name.starts_with("VAR");
                    if is_spread && Spread::of(&numbers).is_lost {
                        return ctx.not_described();
                    }
                    of_numbers(name, &numbers)
                })
            }
            // Excel does not take such a formula.
            _ => self.not_described(),
        }
    }

    /// The ranges, if all arguments are such. Without totals the cells may have other values
    /// by now.
    fn ranges_of<'e>(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: impl IntoIterator<Item = &'e Expr>,
    ) -> Option<Vec<RangeKey>> {
        self.totals.as_ref()?;
        let range = |arg: &Expr| match arg {
            Expr::RangeRef { .. } | Expr::Name(_) => self.resolve_range_bounds(wb, at, arg),
            _ => None,
        };
        args.into_iter().map(range).collect()
    }

    /// Work something out, and say whether it is unsure.
    fn held<T>(&mut self, work: impl FnOnce(&mut Self) -> Attempt<T>) -> Held<T> {
        let before = std::mem::take(&mut self.unsupported);
        let result = work(self);
        let unsure = self.unsupported;
        self.unsupported |= before;
        Held { unsure, result }
    }

    /// The result of a function, which is only worked out once for the same ranges.
    fn once(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
        work: impl FnOnce(&mut Self) -> Attempt<f64>,
    ) -> Attempt<f64> {
        let ranges = self.ranges_of(wb, at, args);
        let key = ranges.zip(FUNCTIONS.binary_search(&name).ok());
        if let Some(&known) = key.as_ref().and_then(|key| self.ranks.results.get(key)) {
            self.unsupported |= known.unsure;
            return known.result;
        }
        let found = self.held(work);
        // A limit has to be met again by each formula that reads the ranges.
        if let Some(key) = key.filter(|_| !self.limit_hit) {
            self.ranks.results.insert(key, found);
        }
        found.result
    }

    /// The line through the points of two ranges or blocks.
    fn line_of(&mut self, wb: &Workbook, at: CellCoord, a: &Expr, b: &Expr) -> Attempt<Line> {
        let key = self.ranges_of(wb, at, [a, b]);
        if let Some(&known) = key.as_ref().and_then(|key| self.ranks.lines.get(key)) {
            self.unsupported |= known.unsure;
            return known.result;
        }
        let found = self.held(|ctx| {
            let line = Line::of(ctx.pairs_of(wb, at, a, b)?.into_iter());
            let sums = [line.squares.0, line.squares.1, line.products];
            if line.is_lost || sums.iter().any(|sum| !sum.is_finite()) {
                return ctx.not_described();
            }
            Ok(line)
        });
        if let Some(key) = key.filter(|_| !self.limit_hit) {
            self.ranks.lines.insert(key, found);
        }
        found.result
    }

    /// Keep the result that the file has.
    pub(super) fn not_described<T>(&mut self) -> Attempt<T> {
        self.unsupported = true;
        Err(CellError::Value)
    }

    pub(super) fn single_number(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        arg: &Expr,
    ) -> Attempt<f64> {
        let value = self.value(wb, at, arg)?;
        self.unsupported |= unknown(&value);
        self.coerce_number(wb, &value)
    }

    /// The numbers of one range or block. Text, logical values and blank cells do not count.
    fn list_of(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<Vec<f64>> {
        let (values, from_cells) = self.collect_arg_values_ex(wb, at.0, at.1, at.2, arg, false);
        let mut numbers = Vec::with_capacity(values.len());
        for value in &values {
            match value {
                CellValue::Error(error) => return Err(*error),
                CellValue::Number(number) => {
                    self.unsupported |= unknown(value);
                    numbers.push(*number);
                }
                _ if from_cells => {}
                _ => return self.not_described(),
            }
        }
        Ok(numbers)
    }

    /// The same from small to large.
    fn ranked_numbers(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<Arc<[f64]>> {
        // Without totals the cells may have other values by now.
        let key = match arg {
            Expr::RangeRef { .. } | Expr::Name(_) if self.totals.is_some() => {
                self.resolve_range_bounds(wb, at, arg)
            }
            _ => None,
        };
        if let Some(known) = key.and_then(|key| self.ranks.by_range.get(&key)) {
            let known = known.clone();
            self.unsupported |= known.unsure;
            return known.numbers;
        }
        let before = std::mem::take(&mut self.unsupported);
        let numbers = self.list_of(wb, at, arg);
        let unsure = self.unsupported;
        self.unsupported |= before;
        let numbers: Attempt<Arc<[f64]>> = match numbers {
            Ok(mut numbers) => {
                if let Some(error) = self.charge_work(numbers.len() as u64) {
                    return Err(error);
                }
                numbers.sort_by(f64::total_cmp);
                Ok(Arc::from(numbers))
            }
            Err(error) => Err(error),
        };
        let size = numbers.as_ref().map_or(0, |numbers| numbers.len());
        // A limit has to be met again by each formula that reads the range.
        if let Some(key) = key.filter(|_| !self.limit_hit && self.ranks.held + size <= MAX_HELD) {
            self.ranks.held += size;
            let numbers = numbers.clone();
            self.ranks.by_range.insert(key, Ranked { unsure, numbers });
        }
        numbers
    }

    /// Where a number is in a list from small to large: from the first one that is not
    /// smaller to the first one that is larger.
    fn place_in(&mut self, list: &[f64], number: f64) -> (usize, usize) {
        let from = list.partition_point(|n| *n < number);
        let to = list.partition_point(|n| *n <= number);
        let before = from.checked_sub(1).map(|index| list[index]);
        let after = list.get(to).copied();
        self.unsupported |= [before, after]
            .into_iter()
            .flatten()
            .any(|n| nearly(n, number));
        (from, to)
    }

    fn percent_rank(
        &mut self,
        list: &[f64],
        number: f64,
        digits: f64,
        is_exclusive: bool,
    ) -> Attempt<f64> {
        if list.is_empty() || digits < 1. {
            return Err(CellError::Num);
        }
        let (from, to) = self.place_in(list, number);
        if to == 0 || from == list.len() {
            return Err(CellError::Na);
        }
        if list.len() == 1 {
            return self.not_described();
        }
        let count = list.len() as f64;
        let rank = |smaller: usize| match is_exclusive {
            true => (smaller as f64 + 1.) / (count + 1.),
            false => smaller as f64 / (count - 1.),
        };
        let mut found = rank(from);
        if from == to {
            // Between the two next to it.
            let (low, high) = (list[from - 1], list[from]);
            let first = list.partition_point(|n| *n < low);
            if first + 1 != from {
                // The one below is there several times.
                return self.not_described();
            }
            found = rank(first) + (number - low) / (high - low) * (found - rank(first));
        }
        if digits > 15. {
            return Ok(found);
        }
        // The digits after that are cut off.
        let size = 10_f64.powi(digits as i32);
        Ok(to_15_digits(found * size).trunc() / size)
    }

    /// The numbers with text in cells as 0, TRUE as 1 and FALSE as 0.
    fn counted_numbers(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
    ) -> Attempt<Vec<f64>> {
        let mut numbers = Vec::new();
        for arg in args {
            let (values, from_cells) = self.collect_arg_values_ex(wb, at.0, at.1, at.2, arg, false);
            for value in &values {
                match value {
                    CellValue::Empty => {}
                    CellValue::Text(_) | CellValue::RichText(_) if from_cells => numbers.push(0.),
                    value => numbers.push(self.coerce_number(wb, value)?),
                }
            }
        }
        Ok(numbers)
    }

    /// The numbers that are in the same place of two ranges or blocks. A place where one
    /// of them has no number does not count.
    fn pairs_of(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        first: &Expr,
        second: &Expr,
    ) -> Attempt<Vec<(f64, f64)>> {
        let a = self.grid(wb, at, first);
        let b = self.grid(wb, at, second);
        if self.limit_hit {
            return Err(CellError::Limit);
        }
        for value in a.cells.iter().chain(&b.cells) {
            self.unsupported |= can_be_error(value);
            if let CellValue::Error(error) = value {
                return Err(*error);
            }
        }
        let count = |(rows, cols): (usize, usize)| rows.saturating_mul(cols);
        if count(a.size()) != count(b.size()) {
            return Err(CellError::Na);
        }
        if a.size() != b.size() {
            let is_line = |grid: &Grid| (grid.rows == 1 || grid.cols == 1) && !grid.is_cut();
            if !is_line(&a) || !is_line(&b) {
                return self.not_described();
            }
        }
        let mut pairs = Vec::new();
        for pair in self.beside_each_other(&a, &b)? {
            if let (CellValue::Number(a), CellValue::Number(b), is_many) = pair {
                // It would count once more for each one that is not kept.
                self.unsupported |= is_many || a.is_nan() || b.is_nan();
                pairs.push((a, b));
            }
        }
        Ok(pairs)
    }

    fn line_through(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        ys: &Expr,
        xs: &Expr,
    ) -> Attempt<Line> {
        let line = self.line_of(wb, at, ys, xs)?;
        if line.count == 0. {
            return Err(CellError::Na);
        }
        Ok(line)
    }

    /// Ties follow the order in which the numbers first appear.
    fn most_frequent(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Vec<f64>> {
        let mut numbers = self.numeric_args(wb, at.0, at.1, at.2, args)?;
        if let Some(error) = self.charge_work(numbers.len() as u64) {
            return Err(error);
        }
        let found = tally(&numbers);
        numbers.sort_by(f64::total_cmp);
        self.unsupported |= numbers.windows(2).any(|pair| nearly(pair[0], pair[1]));
        let most = found.iter().map(|&(_, times)| times).max().unwrap_or(0);
        if most < 2 {
            return Err(CellError::Na);
        }
        let modes = found.into_iter().filter(|&(_, times)| times == most);
        let modes: Vec<f64> = modes.map(|(number, _)| number).collect();
        Ok(modes)
    }

    /// `MODE.MULT`: all of them, below each other.
    #[tracing::instrument(level = "trace", skip_all, fields(arguments = args.len()))]
    pub(super) fn modes(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        let args: Vec<Expr> = args
            .iter()
            .map(|arg| self.whole(wb, at, "MODE.MULT", arg, false))
            .collect();
        let modes = self.most_frequent(wb, at, &args)?;
        let cells: Vec<_> = modes.into_iter().map(CellValue::Number).collect();
        Ok(Grid::new(cells.len(), 1, cells))
    }

    /// How many numbers there are up to each limit, and how many are above all of them.
    #[tracing::instrument(level = "trace", skip_all, fields(arguments = args.len()))]
    pub(super) fn frequency(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
    ) -> Attempt<Grid> {
        let [numbers, limits] = args else {
            return self.not_described();
        };
        let numbers = self.whole(wb, at, "FREQUENCY", numbers, false);
        let numbers = self.ranked_numbers(wb, at, &numbers)?;
        let limits = self.grid(wb, at, limits);
        let mut order = Vec::with_capacity(limits.cells.len());
        for limit in &limits.cells {
            match limit {
                CellValue::Number(limit) if limit.is_finite() => {
                    order.push((*limit, order.len()));
                }
                CellValue::Error(error) => return Err(*error),
                CellValue::Empty | CellValue::Text(_) | CellValue::RichText(_) => {}
                _ => return self.not_described(),
            }
        }
        if let Some(error) = self.charge_work(order.len() as u64) {
            return Err(error);
        }
        // Of two that are the same the first one counts, and the other one has none.
        order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut counts = vec![0; order.len() + 1];
        let mut before = 0;
        for (limit, index) in order {
            let (_, up_to) = self.place_in(&numbers, limit);
            counts[index] = up_to - before;
            before = up_to;
        }
        if let Some(rest) = counts.last_mut() {
            *rest = numbers.len() - before;
        }
        let cells: Vec<_> = counts
            .into_iter()
            .map(|count| CellValue::Number(count as f64))
            .collect();
        Ok(Grid::new(cells.len(), 1, cells))
    }

    /// A block that has nothing but numbers.
    fn block_of(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        arg: &Expr,
    ) -> Attempt<((usize, usize), Vec<f64>)> {
        let grid = self.grid(wb, at, arg);
        if grid.is_cut() {
            return self.not_described();
        }
        self.unsupported |= grid.cells.iter().any(unknown);
        let numbers = grid.cells.iter().map(|value| match value {
            CellValue::Number(number) => Ok(*number),
            CellValue::Error(error) => Err(*error),
            _ => Err(CellError::Value),
        });
        Ok((grid.size(), numbers.collect::<Attempt<_>>()?))
    }

    fn multiple_trend(
        &mut self,
        ys: &[f64],
        vertical: bool,
        known: ((usize, usize), &[f64]),
        target: ((usize, usize), &[f64]),
        has_constant: bool,
    ) -> Attempt<Grid> {
        let shape = |(rows, cols)| if vertical { (rows, cols) } else { (cols, rows) };
        let (n, width) = shape(known.0);
        if n != ys.len() || width == 0 {
            return Err(CellError::Na);
        }
        let (m, predictors) = shape(target.0);
        if predictors != width {
            return Err(CellError::Ref);
        }
        let (xs, new) = (known.1, target.1);

        let column = |values: &[f64], rows: usize, j: usize| {
            (0..rows)
                .map(|i| {
                    values[if vertical {
                        i * width + j
                    } else {
                        j * rows + i
                    }]
                })
                .collect::<Vec<_>>()
        };
        let mut basis = Vec::new();
        let mut predictions = vec![0.; m];
        if has_constant {
            project(ys, &mut predictions, &mut basis, vec![1.; n], vec![1.; m])?;
        }
        for j in 0..width {
            if let Some(error) =
                self.charge_work(((n + m) as u64).saturating_mul(1 + 2 * basis.len() as u64))
            {
                return Err(error);
            }
            project(
                ys,
                &mut predictions,
                &mut basis,
                column(xs, n, j),
                column(new, m, j),
            )?;
        }
        let cells = predictions
            .into_iter()
            .map(|y| finite(y).map_or_else(CellValue::Error, CellValue::Number))
            .collect();
        let (rows, cols) = if vertical { (m, 1) } else { (1, m) };
        Ok(Grid::new(rows, cols, cells))
    }

    /// Fit one or more predictors and return one result per observation.
    #[tracing::instrument(level = "trace", skip_all, fields(arguments = args.len()))]
    pub(super) fn trend(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if args.is_empty() || args.len() > 4 {
            return self.not_described();
        }
        let given = |index: usize| args.get(index).filter(|arg| **arg != Expr::Missing);
        let (size, ys) = self.block_of(wb, at, &args[0])?;
        let has_constant = self.setting(wb, at, args, 3, 1.)? != 0.;
        let xs = match given(1) {
            Some(arg) => {
                let (other, xs) = self.block_of(wb, at, arg)?;
                if other != size {
                    if size.0 != 1 && size.1 != 1 {
                        return Err(CellError::Na);
                    }
                    let target = given(2).map(|arg| self.block_of(wb, at, arg)).transpose()?;
                    let known = (other, xs.as_slice());
                    let target = target
                        .as_ref()
                        .map_or(known, |(shape, values)| (*shape, values.as_slice()));
                    return self.multiple_trend(&ys, size.1 == 1, known, target, has_constant);
                }
                xs
            }
            None => (1..=ys.len()).map(|n| n as f64).collect(),
        };
        let ((rows, cols), new) = match given(2) {
            Some(arg) => {
                let (other, new) = self.block_of(wb, at, arg)?;
                let is_like = (size.1 == 1 && other.1 == 1) || (size.0 == 1 && other.0 == 1);
                if !is_like {
                    return Err(CellError::Ref);
                }
                (other, new)
            }
            None => (size, xs.clone()),
        };
        if let Some(error) = self.charge_work((ys.len() + new.len()) as u64) {
            return Err(error);
        }
        let line = Line::of(ys.iter().copied().zip(xs.iter().copied()));
        let squares: f64 = xs.iter().map(|x| x * x).sum();
        let products: f64 = xs.iter().zip(&ys).map(|(x, y)| x * y).sum();
        if line.is_lost || (has_constant && line.squares.1 == 0.) || squares == 0. {
            // There is more than one such line.
            return self.not_described();
        }
        let cells = new.into_iter().map(|x| {
            let y = if has_constant {
                line.at(x)
            } else {
                Ok(products / squares * x)
            };
            y.and_then(finite)
                .map_or_else(CellValue::Error, CellValue::Number)
        });
        Ok(Grid::new(rows, cols, cells.collect()))
    }
}

/// Modified Gram-Schmidt with a second pass for nearly parallel predictors.
/// Apply each transformation to the prediction points too. This avoids forming
/// the normal equations or inverting a matrix.
fn project(
    ys: &[f64],
    predictions: &mut [f64],
    basis: &mut Vec<(Vec<f64>, Vec<f64>)>,
    mut x: Vec<f64>,
    mut new: Vec<f64>,
) -> Attempt<()> {
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(u, v)| u * v).sum::<f64>();
    let norm = |a: &[f64]| a.iter().fold(0_f64, |length, v| length.hypot(*v));
    let original = finite(norm(&x))?;
    for _ in 0..2 {
        for (q, target) in basis.iter() {
            let weight = dot(&x, q);
            for (v, u) in x.iter_mut().zip(q).chain(new.iter_mut().zip(target)) {
                *v -= weight * u;
            }
        }
    }
    let length = finite(norm(&x))?;
    // Redundant predictors add no independent information.
    if length <= original * f64::EPSILON * ys.len() as f64 {
        return Ok(());
    }
    for v in x.iter_mut().chain(&mut new) {
        *v /= length;
    }
    let coefficient = finite(dot(&x, ys))?;
    for (y, v) in predictions.iter_mut().zip(&new) {
        *y += coefficient * v;
    }
    basis.push((x, new));
    Ok(())
}

/// The functions that make one number out of many.
fn of_numbers(name: &str, numbers: &[f64]) -> Attempt<f64> {
    let count = numbers.len() as f64;
    let spread = Spread::of(numbers);
    match name {
        "AVERAGEA" if numbers.is_empty() => Err(CellError::Div0),
        "AVERAGEA" => Ok(numbers.iter().sum::<f64>() / count),
        "MAXA" => Ok(numbers.iter().copied().reduce(f64::max).unwrap_or(0.)),
        "MINA" => Ok(numbers.iter().copied().reduce(f64::min).unwrap_or(0.)),
        "STDEV" | "STDEV.S" | "STDEVA" => spread.variance(true).map(f64::sqrt),
        "STDEVP" | "STDEV.P" | "STDEVPA" => spread.variance(false).map(f64::sqrt),
        "VAR" | "VAR.S" | "VARA" => spread.variance(true),
        "VARP" | "VAR.P" | "VARPA" => spread.variance(false),
        "DEVSQ" => Ok(spread.squares),
        "AVEDEV" => {
            let distances = numbers.iter().map(|n| (n - spread.mean).abs());
            Ok(distances.sum::<f64>() / count)
        }
        _ if numbers.iter().any(|n| *n <= 0.) => Err(CellError::Num),
        "GEOMEAN" => Ok((numbers.iter().map(|n| n.ln()).sum::<f64>() / count).exp()),
        "HARMEAN" => Ok(count / numbers.iter().map(|n| n.recip()).sum::<f64>()),
        _ => Err(CellError::Value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_in_order() {
        assert!(FUNCTIONS.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn the_same_number_many_times_has_no_spread() {
        for number in [0.1, 1.1, 1e300, -7.3] {
            assert_eq!(Spread::of(&[number; 7]).squares, 0., "{number}");
        }
        // Large numbers that are close together.
        let near = [1e9 + 4., 1e9 + 7., 1e9 + 13., 1e9 + 16.];
        assert_eq!(Spread::of(&near).variance(true), Ok(30.));
    }
}

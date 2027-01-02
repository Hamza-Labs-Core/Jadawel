// SPDX-License-Identifier: MPL-2.0
//! SUBTOTAL and AGGREGATE share a sparse scan. Only order statistics need a list.
use super::{lookup::Attempt, *};

/// A product that can leave the range of a number on its way: `part` times two to the power of
/// `power`. `part` is from one up to two without its sign, or it is zero or no number.
#[derive(Clone, Copy)]
struct Product {
    part: f64,
    power: i64,
}

impl Product {
    fn of(number: f64) -> Self {
        if number == 0. || !number.is_finite() {
            return Self {
                part: number,
                power: 0,
            };
        }
        let (number, added) = if number.is_normal() {
            (number, 0)
        } else {
            (number * two_to(64), 64)
        };
        let bits = number.to_bits();
        Self {
            part: f64::from_bits((bits & !(0x7ff << 52)) | (1_023 << 52)),
            power: ((bits >> 52) & 0x7ff) as i64 - 1_023 - added,
        }
    }

    fn times(self, other: Self) -> Self {
        let found = Self::of(self.part * other.part);
        Self {
            power: found
                .power
                .saturating_add(self.power)
                .saturating_add(other.power),
            ..found
        }
    }

    /// `number` as often as it is there.
    fn repeated(number: f64, copies: usize) -> Self {
        if copies <= 1 {
            return Self::of(number);
        }
        let whole = number.powf(copies as f64);
        if whole.is_normal() {
            return Self::of(whole);
        }
        // Too large or too small by itself, which another factor can still make up for.
        let half = Self::repeated(number, copies / 2);
        let both = half.times(half);
        if copies % 2 == 1 {
            both.times(Self::of(number))
        } else {
            both
        }
    }

    fn value(self) -> f64 {
        if self.part == 0. || !self.part.is_finite() {
            return self.part;
        }
        match self.power {
            1_024.. => f64::INFINITY.copysign(self.part),
            -1_022..=1_023 => self.part * two_to(self.power),
            // Only the last step is rounded.
            -1_100..=-1_023 => self.part * two_to(self.power + 200) * two_to(-200),
            _ => 0.,
        }
    }
}

/// Two to the power of `power`, which is from -1022 to 1023.
fn two_to(power: i64) -> f64 {
    f64::from_bits(((power + 1_023) as u64) << 52)
}

/// The mean of numbers that can be there many times, and how far they are from it.
#[derive(Default)]
struct Moments {
    count: f64,
    first: f64,
    /// How far the mean is from the first number. Near large numbers the mean itself has no room
    /// for the digits that count.
    mean: f64,
    /// The squares of the distances from the mean.
    squares: f64,
    /// The mean and the mean square again, as parts of the whole. They have fewer digits, but are
    /// never larger than what goes into them. For when one of those above is too large.
    bounded: (f64, f64),
}

impl Moments {
    fn add(&mut self, number: f64, copies: usize) {
        let (before, times) = (self.count, copies as f64);
        self.count += times;
        if before == 0. {
            self.first = number;
            self.bounded.0 = number;
            return;
        }
        let (old, new) = (before / self.count, times / self.count);
        let distance = (number - self.first) - self.mean;
        let step = distance * times / self.count;
        self.mean += if step.is_finite() {
            step
        } else {
            distance * new
        };
        let square = distance * distance;
        self.squares += square * (before * new);
        self.bounded = (
            self.bounded.0 * old + number * new,
            self.bounded.1 * old + square * old * new,
        );
    }

    fn mean(&self) -> f64 {
        let mean = self.first + self.mean;
        if mean.is_finite() {
            mean
        } else {
            self.bounded.0
        }
    }

    /// The square of the standard deviation. A sample has one less to divide by.
    fn variance(&self, is_sample: bool) -> f64 {
        let count = self.count - f64::from(u8::from(is_sample));
        if self.squares.is_finite() {
            self.squares / count
        } else {
            self.bounded.1 * (self.count / count)
        }
    }
}

fn nested(expr: &Expr) -> bool {
    match expr {
        Expr::Call { name, args } => {
            matches!(name.as_str(), "SUBTOTAL" | "AGGREGATE") || args.iter().any(nested)
        }
        Expr::Unary { expr, .. } => nested(expr),
        Expr::Binary { left, rest } => nested(left) || rest.iter().any(|(_, term)| nested(term)),
        _ => false,
    }
}

impl EvalCtx<'_, '_> {
    pub(super) fn subtotal(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        aggregate: bool,
        args: &[Expr],
    ) -> Attempt<CellValue> {
        let Some((code, refs)) = args.split_first() else {
            return Err(CellError::Value);
        };
        let code = self.single_number(wb, at, code)?;
        let (op, options, refs) = if aggregate {
            let options = self.setting(wb, at, args, 1, 0.)?;
            if !(1. ..=19.).contains(&code)
                || code.fract() != 0.
                || !(0. ..=7.).contains(&options)
                || options.fract() != 0.
                || refs.len() < 2
            {
                return Err(CellError::Value);
            }
            (code as u32, options as u8, &refs[1..])
        } else {
            if refs.is_empty()
                || code.fract() != 0.
                || !((1. ..=11.).contains(&code) || (101. ..=111.).contains(&code))
            {
                return Err(CellError::Value);
            }
            (code as u32 % 100, u8::from(code > 100.), refs)
        };
        let (refs, k) = match (op, refs) {
            (14..=19, [array, k]) => {
                let k = self.value(wb, at, k)?;
                if is_error(&k) {
                    // It is an error for any value, and nobody knows which one.
                    return Ok(k);
                }
                self.unsupported |= unknown(&k);
                (std::slice::from_ref(array), self.coerce_number(wb, &k)?)
            }
            (14..=19, _) => return Err(CellError::Value),
            _ => (refs, 0.),
        };
        let skip_hidden = options & 1 != 0;
        let skip_errors = options & 2 != 0;
        let skip_nested = options < 4;
        let mut list = Vec::new();
        let mut n = 0usize;
        let mut nonempty = 0usize;
        let (mut sum, mut product) = (0_f64, Product::of(1.));
        let mut moments = Moments::default();
        let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
        // The last row of a whole column can stand for many. They are added at once, and a list has
        // the number once, with how often it is there.
        let mut add = |value: &CellValue, copies: usize| -> Attempt<()> {
            if let CellValue::Error(e) = value {
                if skip_errors {
                    return Ok(());
                }
                if op != 2 && op != 3 {
                    return Err(*e);
                }
            }
            if !value.is_empty() {
                nonempty = nonempty.saturating_add(copies);
            }
            if let CellValue::Number(v) = *value {
                n = n.saturating_add(copies);
                match op {
                    1 | 7 | 8 | 10 | 11 => moments.add(v, copies),
                    4 => max = max.max(v),
                    5 => min = min.min(v),
                    6 => product = product.times(Product::repeated(v, copies)),
                    // Rounded once, so that only the sum can be too large.
                    9 => sum = v.mul_add(copies as f64, sum),
                    12.. => list.push((v, copies)),
                    _ => {}
                }
            }
            Ok(())
        };
        let mut visited = 0usize;
        for arg in refs {
            let bounds = self.resolve_range_bounds(wb, at, arg);
            if bounds.is_none()
                && aggregate
                && !matches!(
                    arg,
                    Expr::CellRef { .. } | Expr::RangeRef { .. } | Expr::StructuredRef(_)
                )
            {
                // Arithmetic on an array discards the original rows and their hidden flags.
                let grid = self.grid(wb, at, arg);
                visited = visited.saturating_add(grid.cells.len());
                if visited > self.limits.max_range_elements {
                    return Err(self.hit_limit());
                }
                let (rows, cols) = (grid.rows, grid.cols);
                for (index, v) in grid.cells.iter().enumerate() {
                    let more = |is_last: bool, more: usize| if is_last { 1 + more } else { 1 };
                    let copies = more(index / cols + 1 == rows, grid.more_rows)
                        .saturating_mul(more(index % cols + 1 == cols, grid.more_cols));
                    if !unknown(v) {
                        add(v, copies)?;
                        continue;
                    }
                    if is_open_truth(v) {
                        // It is there, but it is no number, whichever of the two it is.
                        add(&CellValue::Bool(true), copies)?;
                        continue;
                    }
                    let counts = matches!(op, 2 | 3);
                    if is_error(v) {
                        // Which one it is only matters if it is the result.
                        self.unsupported |= !skip_errors && !counts;
                        add(&CellValue::Error(CellError::Value), copies)?;
                    } else {
                        self.unsupported |= !counts || can_be_error(v);
                        add(v, copies)?;
                    }
                }
                continue;
            }
            if matches!(arg, Expr::StructuredRef(_)) {
                self.unsupported = true;
            }
            if bounds.is_none()
                && !aggregate
                && !matches!(
                    arg,
                    Expr::CellRef { .. } | Expr::RangeRef { .. } | Expr::StructuredRef(_)
                )
            {
                self.unsupported = true;
                return Err(CellError::Value);
            }
            let Some((si, r1, c1, r2, c2)) = bounds else {
                return Err(CellError::Ref);
            };
            let sh = &wb.sheets[si];
            // Cells that look empty because nobody knows what fills them.
            let rows = (si, r1.min(r2), 0)..=(si, r1.max(r2), u32::MAX);
            let mut seen = 0;
            let mut doubtful = |coords: &BTreeSet<CellCoord>| {
                coords.range(rows.clone()).any(|&(_, r, c)| {
                    seen += 1;
                    let cell = sh.get_cell(r, c);
                    (c1.min(c2)..=c1.max(c2)).contains(&c)
                        && !sh.skip_row(r, skip_hidden)
                        && cell.is_none_or(|cell| cell.formula.is_none() && cell.value.is_empty())
                })
            };
            let (limited, unknown) = (doubtful(&self.limit_coords), doubtful(&self.unknown_coords));
            self.limit_hit |= limited;
            self.unsupported |= unknown;
            if let Some(e) = self.charge_work(seen) {
                return Err(e);
            }
            for (&(r, c), cell) in sh
                .cells
                .scan_range((r1.min(r2), 0)..=(r1.max(r2), u32::MAX))
            {
                if let Some(e) = self.tick() {
                    return Err(e);
                }
                if !(c1.min(c2)..=c1.max(c2)).contains(&c)
                    || sh.skip_row(r, skip_hidden)
                    || (skip_nested
                        && cell.formula.as_ref().is_some_and(|f| {
                            (f.as_bytes()
                                .windows(8)
                                .any(|chunk| chunk.eq_ignore_ascii_case(b"SUBTOTAL"))
                                || f.as_bytes()
                                    .windows(9)
                                    .any(|chunk| chunk.eq_ignore_ascii_case(b"AGGREGATE")))
                                && wb
                                    .parse_formula(f, self.limits.max_depth)
                                    .is_ok_and(|expr| nested(&expr))
                        }))
                {
                    continue;
                }
                self.reads((si, r, c));
                visited += 1;
                if visited > self.limits.max_range_elements {
                    return Err(self.hit_limit());
                }
                add(&cell.value, 1)?;
            }
        }

        if op >= 12 {
            let len = list.len();
            if let Some(e) = self.charge_work(len as u64 * u64::from(len.max(1).ilog2())) {
                return Err(e);
            }
            return math::number(order_statistic(op, list, n, k)?);
        }
        let value = match op {
            2 => n as f64,
            3 => nonempty as f64,
            9 => sum,
            1 | 7 | 8 | 10 | 11 if n == 0 => return Err(CellError::Div0),
            7 | 10 if n < 2 => return Err(CellError::Div0),
            _ if n == 0 => 0.,
            1 => moments.mean(),
            4 => max,
            5 => min,
            6 => product.value(),
            7 | 8 | 10 | 11 => {
                let v = moments.variance(op == 7 || op == 10);
                if op <= 8 {
                    v.sqrt()
                } else {
                    v
                }
            }
            _ => return Err(CellError::Value),
        };
        math::number(value)
    }
}

/// `list` has each number with how often it is there, which is `count` times for all of them.
fn order_statistic(op: u32, mut list: Vec<(f64, usize)>, count: usize, k: f64) -> Attempt<f64> {
    if op == 13 {
        let counts = statistics::tally_of(list.into_iter());
        return counts
            .into_iter()
            .rev()
            .max_by_key(|(_, count)| *count)
            .filter(|(_, count)| *count > 1)
            .map(|(v, _)| v)
            .ok_or(CellError::Na);
    }
    list.sort_unstable_by(|(a, _), (b, _)| a.total_cmp(b));
    // How many there are up to each of them.
    let mut ends: Vec<usize> = Vec::with_capacity(list.len());
    let mut end = 0_usize;
    for (_, copies) in &list {
        end = end.saturating_add(*copies);
        ends.push(end);
    }
    let at = |index: usize| list[ends.partition_point(|&end| end <= index)].0;
    let percentile =
        |part: f64, is_exclusive: bool| statistics::percentile_of(count, at, part, is_exclusive);
    match op {
        12 => percentile(0.5, false),
        14 | 15 => {
            let rank = k.ceil();
            if !(1. ..=count as f64).contains(&rank) {
                return Err(CellError::Num);
            }
            let rank = rank as usize;
            Ok(at(if op == 14 { count - rank } else { rank - 1 }))
        }
        16 | 18 => percentile(k, op == 18),
        17 | 19 => percentile(k.trunc() / 4., op == 19),
        _ => Err(CellError::Value),
    }
}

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

/// A sum without any rounding, as numbers that have no digit in common, from small to large. However
/// much is added, no more than about forty of them fit in the range of a number.
#[derive(Default)]
struct Exact {
    parts: Vec<f64>,
}

impl Exact {
    /// There has to be room for the sum.
    fn add(&mut self, number: f64) {
        let mut sum = number;
        let mut kept = 0;
        for index in 0..self.parts.len() {
            let part = self.parts[index];
            let both = sum + part;
            // What is rounded there is a number as well.
            let added = both - sum;
            let rest = (sum - (both - added)) + (part - added);
            if rest != 0. {
                self.parts[kept] = rest;
                kept += 1;
            }
            sum = both;
        }
        self.parts.truncate(kept);
        if sum != 0. {
            self.parts.push(sum);
        }
    }

    /// The number that is nearest to the sum, in whatever order it was added up.
    fn value(&self) -> f64 {
        let mut parts = self.parts.iter().rev().copied();
        let mut sum = parts.next().unwrap_or(0.);
        while let Some(part) = parts.next() {
            let both = sum + part;
            let rest = part - (both - sum);
            sum = both;
            if rest == 0. {
                continue;
            }
            // If this is just between two numbers, what is left says which one is nearer.
            if parts.next().is_some_and(|next| (next > 0.) == (rest > 0.)) {
                let other = sum + rest * 2.;
                if other - sum == rest * 2. {
                    sum = other;
                }
            }
            break;
        }
        sum
    }
}

/// A sum of numbers that can be there many times. Then it is the same one however they are put
/// together, and what is added and taken away again leaves nothing.
#[derive(Default)]
struct Total {
    /// Each number added to the others, which is the sum if each of them is there once. That one is
    /// rounded as `SUM` does it.
    plain: f64,
    has_copies: bool,
    /// Numbers from one on, in small, so that no step on the way is too large. Nothing is lost of
    /// them.
    large: Exact,
    /// The others, which have no room to get smaller.
    small: Exact,
    /// What is no finite number.
    odd: f64,
}

impl Total {
    /// There is room for 2^100 of the largest numbers.
    const POWER: i64 = 100;

    fn add(&mut self, number: f64, copies: usize) {
        if !number.is_finite() {
            self.odd += number;
            return;
        }
        let times = copies as f64;
        self.plain += number * times;
        self.has_copies |= copies > 1;
        let (sum, number) = if number.abs() >= 1. {
            (&mut self.large, number * two_to(-Self::POWER))
        } else {
            (&mut self.small, number)
        };
        let product = number * times;
        sum.add(product);
        if copies > 1 {
            // What the product has lost.
            sum.add(number.mul_add(times, -product));
        }
    }

    /// The sum divided by `count`.
    fn part(mut self, count: f64) -> f64 {
        if self.odd != 0. {
            return self.odd;
        }
        if !self.has_copies && self.plain.is_finite() {
            return self.plain / count;
        }
        if self.large.value().abs() >= two_to(900 - Self::POWER) {
            // Beside one of this size the small ones only count if it is just between two numbers.
            for part in self.small.parts.into_iter().rev() {
                let number = part * two_to(-Self::POWER);
                if number * two_to(Self::POWER) == part {
                    self.large.add(number);
                    continue;
                }
                // There is no room for this one, and for none of the others: their digits come after
                // its last one. All of them together are on the same side of zero as this one, and
                // that is enough. They are less than the smallest number in small, so if that is
                // left of the others already, it says more.
                let smallest = f64::from_bits(1);
                if self
                    .large
                    .parts
                    .first()
                    .is_none_or(|first| first.abs() != smallest)
                {
                    self.large.add(smallest.copysign(part));
                }
                break;
            }
            return self.large.value() / count * two_to(Self::POWER);
        }
        for part in self.large.parts {
            self.small.add(part * two_to(Self::POWER));
        }
        self.small.value() / count
    }
}

/// How far numbers that can be there many times are from their mean.
#[derive(Default)]
struct Moments {
    count: f64,
    first: f64,
    /// How far the mean is from the first number. Near large numbers the mean itself has no room
    /// for the digits that count. One that is far away can still take the digits of the others,
    /// which are nothing beside its distance, but not beside the mean. See [`Total`] for that.
    mean: f64,
    /// The squares of the distances from the mean.
    squares: f64,
}

impl Moments {
    fn add(&mut self, number: f64, copies: f64) {
        let before = self.count;
        self.count += copies;
        if before == 0. {
            self.first = number;
            return;
        }
        let distance = (number - self.first) - self.mean;
        self.mean += distance * copies / self.count;
        self.squares += distance * distance * (before * (copies / self.count));
    }
}

/// How far numbers are spread, also if the squares of their distances are too large.
#[derive(Default)]
struct Spread {
    plain: Moments,
    /// The same in small. It only counts if the other one is too large, and what is lost here of a
    /// small number is nothing beside that.
    small: Moments,
}

impl Spread {
    /// The square of the largest distance has room with this.
    const POWER: i64 = 600;

    fn add(&mut self, number: f64, copies: f64) {
        self.plain.add(number, copies);
        self.small.add(number * two_to(-Self::POWER), copies);
    }

    /// The variance, or the standard deviation if `is_root`. A sample has one less to divide by.
    fn value(&self, is_sample: bool, is_root: bool) -> f64 {
        let (found, size) = if self.plain.squares.is_finite() {
            (&self.plain, 1.)
        } else {
            (&self.small, two_to(Self::POWER))
        };
        let variance = found.squares / (found.count - f64::from(u8::from(is_sample)));
        if is_root {
            variance.sqrt() * size
        } else {
            variance * size * size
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

/// Whether a number that is not known is in this part of a formula.
fn is_open(expr: &Expr) -> bool {
    match expr {
        Expr::Number(number) => number.is_nan(),
        Expr::Array(grid) => grid.cells.iter().any(unknown),
        Expr::Call { args, .. } => args.iter().any(is_open),
        Expr::Unary { expr, .. } => is_open(expr),
        Expr::Binary { left, rest } => is_open(left) || rest.iter().any(|(_, term)| is_open(term)),
        _ => false,
    }
}

impl EvalCtx<'_, '_> {
    /// One of the numbers that say what to do. A function of one that is not known is not known
    /// either, and no error of that function.
    fn told_number(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<CellValue> {
        if !is_open(arg) {
            return self.value(wb, at, arg);
        }
        match self.grid(wb, at, arg).first() {
            CellValue::Error(error) => Err(error),
            value => Ok(value),
        }
    }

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
        let code = self.told_number(wb, at, code)?;
        self.unsupported |= unknown(&code);
        let code = self.coerce_number(wb, &code)?;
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
                let k = self.told_number(wb, at, k)?;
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
        let (mut total, mut product) = (Total::default(), Product::of(1.));
        let mut spread = Spread::default();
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
                    1 => {
                        total.add(v, copies);
                        (min, max) = (min.min(v), max.max(v));
                    }
                    7 | 8 | 10 | 11 => spread.add(v, copies as f64),
                    4 => max = max.max(v),
                    5 => min = min.min(v),
                    6 => product = product.times(Product::repeated(v, copies)),
                    9 => total.add(v, copies),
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
            let area = (si, r1.min(r2), c1.min(c2), r1.max(r2), c1.max(c2));
            self.limit_hit |= self.is_in_limit_area(area);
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
            9 => total.part(1.),
            1 | 7 | 8 | 10 | 11 if n == 0 => return Err(CellError::Div0),
            7 | 10 if n < 2 => return Err(CellError::Div0),
            _ if n == 0 => 0.,
            1 => {
                let mean = total.part(n as f64);
                // What is rounded cannot put it outside of the numbers.
                if min <= max {
                    mean.clamp(min, max)
                } else {
                    mean
                }
            }
            4 => max,
            5 => min,
            6 => product.value(),
            7 | 8 | 10 | 11 => spread.value(op == 7 || op == 10, op <= 8),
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

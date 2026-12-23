// SPDX-License-Identifier: MPL-2.0
//! `SUMIFS`, `COUNTIFS`, `AVERAGEIFS`, `MAXIFS` and `MINIFS`. The cells of each range are
//! put in order once, so that thousands of formulas can ask for them.
use super::dates::{plain_digits, read, Meant};
use super::lookup::Attempt;
use super::*;
use std::cell::OnceCell;
use std::rc::Rc;

/// The most conditions that Excel takes.
const MAX_CONDITIONS: usize = 127;

/// Row and column in a range, from its first cell.
type Place = (u32, u32);

/// The cells of a range that have something in them, row by row.
pub(super) struct Cells {
    cells: Vec<(Place, CellValue)>,
    /// How many columns of the range are used.
    width: u32,
    index: OnceCell<Index>,
}

#[derive(Default)]
struct Index {
    /// From small to large, with the text that is a number.
    numbers: Vec<(f64, u32)>,
    texts: HashMap<String, Vec<u32>>,
    /// Text that is a number only if Arabic digits count as digits.
    arabic: Vec<f64>,
}

struct Condition {
    range: RangeKey,
    cells: Rc<Cells>,
    test: Criteria,
    /// Whether a cell with nothing in it is one that is looked for.
    blank: bool,
}

impl Cells {
    fn at(&self, place: Place) -> Option<&CellValue> {
        // Where it is if no cell before it is blank.
        let guess = place.0 as usize * self.width as usize + place.1 as usize;
        if let Some((found, value)) = self.cells.get(guess) {
            if *found == place {
                return Some(value);
            }
        }
        let index = self.cells.binary_search_by_key(&place, |(p, _)| *p).ok()?;
        Some(&self.cells[index].1)
    }

    fn index(&self) -> &Index {
        self.index.get_or_init(|| {
            let mut index = Index::default();
            for (i, (_, value)) in self.cells.iter().enumerate() {
                match value {
                    CellValue::Number(n) => index.numbers.push((*n, i as u32)),
                    CellValue::Text(_) | CellValue::RichText(_) => {
                        let text = value.to_plain_string();
                        let number = |text: &str| text.trim().parse().ok();
                        if let Some(n) = number(&text) {
                            index.numbers.push((n, i as u32));
                        } else if let Some(n) = plain_digits(&text).and_then(|t| number(&t)) {
                            index.arabic.push(n);
                        }
                        let text = lower_chars(&text).into_iter().collect();
                        index.texts.entry(text).or_default().push(i as u32);
                    }
                    _ => {}
                }
            }
            index.numbers.retain(|(n, _)| !n.is_nan());
            index.numbers.sort_by(|a, b| a.0.total_cmp(&b.0));
            index
        })
    }

    /// The numbers from `low` to `high`, and those that count as equal to them.
    fn between(&self, low: f64, high: f64) -> &[(f64, u32)] {
        let near = |n: f64| {
            if n.is_finite() {
                n.abs() * 2e-14
            } else {
                0.
            }
        };
        let numbers = &self.index().numbers;
        let from = numbers.partition_point(|(n, _)| *n < low - near(low));
        let to = numbers.partition_point(|(n, _)| *n <= high + near(high));
        numbers.get(from..to).unwrap_or_default()
    }
}

/// The text that a condition asks for, if it asks for one text only.
fn one_text(test: &Criteria) -> Option<String> {
    let CriteriaTarget::Text { pattern, .. } = &test.target else {
        return None;
    };
    if test.op != CriteriaOp::Eq {
        return None;
    }
    pattern
        .iter()
        .map(|token| match token {
            PatternToken::Literal(c) => Some(*c),
            _ => None,
        })
        .collect()
}

impl EvalCtx<'_, '_> {
    pub(super) fn with_conditions(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> CellValue {
        let result = if name == "COUNTIFS" {
            self.count_ifs(wb, at, args)
        } else {
            self.total_ifs(wb, at, name, args)
        };
        result.map_or_else(CellValue::Error, CellValue::Number)
    }

    fn count_ifs(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<f64> {
        let conditions = self.conditions(wb, at, args, None)?;
        if conditions.iter().any(|condition| !condition.blank) {
            return Ok(self.places(&conditions, None)?.len() as f64);
        }
        // Blank cells count too, and nothing is known of them but how many there are.
        let mut filled: Vec<Place> = conditions
            .iter()
            .flat_map(|condition| condition.cells.cells.iter().map(|(place, _)| *place))
            .collect();
        if let Some(error) = self.charge_work(filled.len() as u64 * 8) {
            return Err(error);
        }
        filled.sort_unstable();
        filled.dedup();
        let (_, r1, c1, r2, c2) = conditions.first().ok_or(CellError::Value)?.range;
        let all = u64::from(r2 - r1 + 1) * u64::from(c2 - c1 + 1);
        let blank = all.saturating_sub(filled.len() as u64);
        let found = self.matching(&conditions, filled, None)?;
        Ok((blank + found.len() as u64) as f64)
    }

    fn total_ifs(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Attempt<f64> {
        let (first, rest) = args.split_first().ok_or(CellError::Value)?;
        let range = self.cells_arg(wb, at, first)?;
        let conditions = self.conditions(wb, at, rest, Some(range))?;
        let values = self.cells_of(wb, range)?;
        let places = self.places(&conditions, Some(&values))?;
        let (sheet, r1, c1, _, _) = range;
        let (mut sum, mut count) = (0., 0usize);
        let mut best: Option<f64> = None;
        for place in places {
            if !self.limit_coords.is_empty() {
                let cell = (sheet, r1 + place.0, c1 + place.1);
                self.limit_hit |= self.limit_coords.contains(&cell);
            }
            match values.at(place) {
                Some(CellValue::Error(error)) => return Err(*error),
                Some(CellValue::Number(n)) => {
                    sum += n;
                    count += 1;
                    best = Some(match best {
                        Some(best) if name == "MINIFS" => best.min(*n),
                        Some(best) => best.max(*n),
                        None => *n,
                    });
                }
                // The documentation says that TRUE counts as 1, and other sources that it
                // does not count.
                Some(CellValue::Bool(_)) => self.unsupported = true,
                _ => {}
            }
        }
        match name {
            "SUMIFS" => Ok(sum),
            "AVERAGEIFS" if count == 0 => Err(CellError::Div0),
            "AVERAGEIFS" => Ok(sum / count as f64),
            _ => Ok(best.unwrap_or(0.)),
        }
    }

    fn cells_arg(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<RangeKey> {
        if let Expr::Error(error) = arg {
            return Err(*error);
        }
        self.range_arg(wb, at.0, arg).ok_or(CellError::Value)
    }

    /// Ranges and what is asked of each. They all have to be as large as the first one.
    fn conditions(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
        like: Option<RangeKey>,
    ) -> Attempt<Vec<Condition>> {
        if args.is_empty() || !args.len().is_multiple_of(2) || args.len() > 2 * MAX_CONDITIONS {
            return Err(CellError::Value);
        }
        let size = |(_, r1, c1, r2, c2): RangeKey| (r2 - r1, c2 - c1);
        let mut like = like.map(size);
        let mut conditions = Vec::with_capacity(args.len() / 2);
        for [cells, asked] in args.as_chunks::<2>().0 {
            let range = self.cells_arg(wb, at, cells)?;
            if *like.get_or_insert(size(range)) != size(range) {
                return Err(CellError::Value);
            }
            let (sheet, r1, c1, r2, c2) = range;
            self.limit_hit |= self.range_has_limited(sheet, r1, c1, r2, c2);
            let asked = self.eval_expr(wb, at.0, at.1, at.2, asked);
            let cells = self.cells_of(wb, range)?;
            let test = self.test_of(wb, &asked, &cells)?;
            let blank = self.criteria_matches(&test, &CellValue::Empty)?;
            conditions.push(Condition {
                range,
                cells,
                test,
                blank,
            });
        }
        Ok(conditions)
    }

    /// What a condition asks for. Text can be a date or a percentage as well.
    fn test_of(&mut self, wb: &Workbook, asked: &CellValue, cells: &Cells) -> Attempt<Criteria> {
        // Excel finds errors with it, which is not done here.
        self.unsupported |= matches!(asked, CellValue::Error(_));
        let mut test = Criteria::parse(asked)?;
        if let CriteriaTarget::Text { lower, .. } = &test.target {
            let raw = asked.to_plain_string();
            let is_error = CellError::from_code(&lower.to_uppercase()).is_some();
            self.unsupported |= raw.trim() != raw || is_error;
            let index = cells.index();
            if let Some(n) = plain_digits(lower).and_then(|text| text.trim().parse::<f64>().ok()) {
                // Whether Arabic digits in text are a number is not documented. It makes no
                // difference unless there is such a number.
                let is_order = !matches!(test.op, CriteriaOp::Eq | CriteriaOp::Ne);
                self.unsupported |= is_order || !cells.between(n, n).is_empty();
            } else {
                match read(lower, wb.date_1904) {
                    Meant::Number(n) => {
                        self.unsupported |= index.texts.contains_key(lower);
                        test.target = CriteriaTarget::Number(n);
                    }
                    Meant::Unsure => self.unsupported = true,
                    Meant::Text => {}
                }
            }
        }
        if let CriteriaTarget::Number(n) = test.target {
            if matches!(test.op, CriteriaOp::Eq | CriteriaOp::Ne) {
                let arabic = &cells.index().arabic;
                self.unsupported |= arabic.iter().any(|x| numbers_equal(*x, n));
            }
        }
        Ok(test)
    }

    /// The places that all of the conditions are true for. If all of them are true for
    /// blank cells, only those where there is a value.
    fn places(&mut self, conditions: &[Condition], values: Option<&Cells>) -> Attempt<Vec<Place>> {
        // The condition that leaves the fewest cells comes first.
        let mut fewest: Option<(usize, usize)> = None;
        for (i, condition) in conditions.iter().enumerate().filter(|(_, c)| !c.blank) {
            let count = match (&condition.test.target, one_text(&condition.test)) {
                (_, Some(text)) => condition.cells.index().texts.get(&text).map_or(0, Vec::len),
                (CriteriaTarget::Number(_), _) => {
                    let (low, high) = bounds(conditions, condition.range);
                    condition.cells.between(low, high).len()
                }
                _ => condition.cells.cells.len(),
            };
            if fewest.is_none_or(|(least, _)| count < least) {
                fewest = Some((count, i));
            }
        }
        let Some((_, first)) = fewest else {
            let filled = values.map(|values| values.cells.iter().map(|(place, _)| *place));
            let filled = filled.map(Iterator::collect).unwrap_or_default();
            return self.matching(conditions, filled, None);
        };
        let condition = &conditions[first];
        let cells = &condition.cells;
        let (places, sure) = match (&condition.test.target, one_text(&condition.test)) {
            (_, Some(text)) => {
                let found = cells.index().texts.get(&text);
                let found = found.map(Vec::as_slice).unwrap_or_default();
                let places = found.iter().map(|i| cells.cells[*i as usize].0);
                (places.collect(), Some(first))
            }
            (CriteriaTarget::Number(_), _) => {
                let (low, high) = bounds(conditions, condition.range);
                let found = cells.between(low, high).iter();
                let mut places: Vec<_> = found.map(|(_, i)| cells.cells[*i as usize].0).collect();
                places.sort_unstable();
                (places, None)
            }
            _ => (cells.cells.iter().map(|(place, _)| *place).collect(), None),
        };
        self.matching(conditions, places, sure)
    }

    /// Those places that all conditions are true for. For `sure` this is known.
    fn matching(
        &mut self,
        conditions: &[Condition],
        mut places: Vec<Place>,
        sure: Option<usize>,
    ) -> Attempt<Vec<Place>> {
        for (i, condition) in conditions.iter().enumerate() {
            if let Some(error) = self.charge_work(places.len() as u64 * 4) {
                return Err(error);
            }
            if sure == Some(i) {
                continue;
            }
            let mut failed = None;
            places.retain(|place| {
                if failed.is_some() {
                    return false;
                }
                let value = condition.cells.at(*place).unwrap_or(&CellValue::Empty);
                self.criteria_matches(&condition.test, value)
                    .unwrap_or_else(|error| {
                        failed = Some(error);
                        false
                    })
            });
            if let Some(error) = failed {
                return Err(error);
            }
        }
        Ok(places)
    }

    /// The cells of a range, read once for all of the formulas that ask for them.
    fn cells_of(&mut self, wb: &Workbook, range: RangeKey) -> Attempt<Rc<Cells>> {
        if self.totals.is_some() {
            if let Some(cells) = self.cells.get(&range) {
                return Ok(cells.clone());
            }
        }
        let (sheet, r1, c1, r2, c2) = range;
        let mut cells = Vec::new();
        let stored = wb.sheets.get(sheet).ok_or(CellError::Ref)?;
        for (&(row, col), cell) in stored.cells.range((r1, 0)..=(r2, u32::MAX)) {
            if col < c1 || col > c2 {
                if let Some(error) = self.tick_skip() {
                    return Err(error);
                }
                continue;
            }
            if cells.len() >= self.limits.max_range_elements {
                return Err(self.hit_limit());
            }
            let text = match &cell.value {
                CellValue::Text(text) => text.len() as u64,
                _ => 0,
            };
            if let Some(error) = self.charge_work(64 + text) {
                return Err(error);
            }
            let value = if self.circular.contains(&(sheet, row, col)) {
                CellValue::Error(CellError::Circular)
            } else {
                cell.value.clone()
            };
            if !value.is_empty() {
                cells.push(((row - r1, col - c1), value));
            }
        }
        let cells = Rc::new(Cells {
            width: cells.iter().map(|((_, col), _)| col + 1).max().unwrap_or(0),
            cells,
            index: OnceCell::new(),
        });
        if self.totals.is_some() {
            self.cells.insert(range, cells.clone());
        }
        Ok(cells)
    }
}

/// The smallest and the largest number that all conditions on a range allow.
fn bounds(conditions: &[Condition], range: RangeKey) -> (f64, f64) {
    let (mut low, mut high) = (f64::NEG_INFINITY, f64::INFINITY);
    for condition in conditions.iter().filter(|c| c.range == range && !c.blank) {
        let CriteriaTarget::Number(n) = condition.test.target else {
            continue;
        };
        let op = condition.test.op;
        if matches!(op, CriteriaOp::Eq | CriteriaOp::Gt | CriteriaOp::Ge) {
            low = low.max(n);
        }
        if matches!(op, CriteriaOp::Eq | CriteriaOp::Lt | CriteriaOp::Le) {
            high = high.min(n);
        }
    }
    (low, high)
}

// SPDX-License-Identifier: MPL-2.0
//! `SUMIFS`, `COUNTIFS`, `AVERAGEIFS`, `MAXIFS` and `MINIFS`. The cells of each range are
//! put in order once, so that thousands of formulas can ask for them.
use super::dates::{
    can_be_date, date_bounds, date_numbers, names_month, numbers_of_date, plain_digits, read, Meant,
};
use super::lookup::Attempt;
use super::*;
use std::collections::{BTreeMap, VecDeque};

/// The most conditions that Excel takes.
const MAX_CONDITIONS: usize = 127;

/// Row and column, in the sheet or from the first cell of a range.
type Place = (u32, u32);
/// The first and the last row, both included.
type Rows = (u32, u32);
/// Places row by row. New rows come before the first or after the last one.
type Places = VecDeque<Place>;
/// Numbers from small to large.
type Numbers = BTreeMap<i64, Places>;

const BLANK: &CellValue = &CellValue::Empty;
const CIRCULAR: &CellValue = &CellValue::Error(CellError::Circular);

/// The blocks of the same columns, by their first row. No two of them touch.
pub(super) type Blocks = BTreeMap<u32, Arc<Block>>;

/// What there is in some rows of some columns. It grows when a formula asks for more
/// rows, so that a count that runs down a column reads each cell once. Rows that no
/// formula has asked for are not read: their own formulas may not be worked out yet.
pub(super) struct Block {
    first: u32,
    last: u32,
    /// The cells that have something in them.
    filled: Places,
    /// With the text that is a number.
    numbers: Numbers,
    /// Text that is another way to write a number: a date, a percentage, Arabic digits.
    written: Numbers,
    /// Text that is a number in some countries.
    unsure: Places,
    /// Text that can be a date in some language, by the numbers in it.
    dated: HashMap<Vec<u32>, Places>,
    /// In small letters.
    texts: HashMap<String, Places>,
    /// The cells that are numbers, without text, and the same from small to large.
    runs: Vec<Vec<f64>>,
}

struct Condition {
    range: RangeKey,
    block: Arc<Block>,
    test: Criteria,
    /// Whether a cell with nothing in it is one that is looked for.
    blank: bool,
}

/// A number as a key that is in the same order. There is only one zero.
fn key(n: f64) -> i64 {
    let bits = (n + 0.).to_bits() as i64;
    bits ^ (((bits >> 63) as u64) >> 1) as i64
}

/// The number of a key.
fn number(key: i64) -> f64 {
    f64::from_bits((key ^ (((key >> 63) as u64) >> 1) as i64) as u64)
}

/// Those of the places that are in these rows.
fn part(places: &Places, rows: Rows) -> impl ExactSizeIterator<Item = Place> + '_ {
    let from = places.partition_point(|(row, _)| *row < rows.0);
    let to = places.partition_point(|(row, _)| *row <= rows.1);
    places.range(from..to.max(from)).copied()
}

/// The places of the numbers from `low` to `high`, and of those that count as equal to them.
fn between(numbers: &Numbers, low: f64, high: f64) -> impl Iterator<Item = &Places> {
    let near = |n: f64| {
        if n.is_finite() {
            n.abs() * 2e-14
        } else {
            0.
        }
    };
    let (from, to) = (key(low - near(low)), key(high + near(high)));
    let keys = (from <= to).then(|| numbers.range(from..=to));
    keys.into_iter().flatten().map(|(_, places)| places)
}

impl Block {
    /// A block without rows, before `row`.
    fn new(row: u32) -> Self {
        Self {
            first: row,
            last: row,
            filled: Places::new(),
            numbers: Numbers::new(),
            written: Numbers::new(),
            unsure: Places::new(),
            dated: HashMap::new(),
            texts: HashMap::new(),
            runs: Vec::new(),
        }
    }

    // Like carrying a binary digit, merge equal-sized sorted runs. Each number
    // moves at most once per level, even when every prefix asks for a rank.
    fn add_number(&mut self, n: f64) {
        let mut run = vec![n];
        while self.runs.last().is_some_and(|last| last.len() == run.len()) {
            let mut left = self.runs.pop().unwrap().into_iter().peekable();
            let mut right = run.into_iter().peekable();
            let mut merged = Vec::with_capacity(left.len() + right.len());
            while let (Some(a), Some(b)) = (left.peek(), right.peek()) {
                merged.push(if a.total_cmp(b).is_le() {
                    left.next().unwrap()
                } else {
                    right.next().unwrap()
                });
            }
            merged.extend(left);
            merged.extend(right);
            run = merged;
        }
        self.runs.push(run);
    }

    fn has(&self, rows: Rows) -> bool {
        self.first <= rows.0 && rows.1 <= self.last
    }

    fn add(&mut self, place: Place, value: &CellValue, in_front: bool, date_1904: bool) {
        let add = |places: &mut Places| {
            if in_front {
                places.push_front(place);
            } else {
                places.push_back(place);
            }
        };
        add(&mut self.filled);
        match value {
            CellValue::Number(n) if !n.is_nan() => {
                add(self.numbers.entry(key(*n)).or_default());
                self.add_number(*n);
            }
            CellValue::Text(_) | CellValue::RichText(_) => {
                let text: String = lower_chars(&value.to_plain_string()).into_iter().collect();
                match text.trim().parse::<f64>() {
                    Ok(n) if n.is_finite() => add(self.numbers.entry(key(n)).or_default()),
                    Ok(_) => {}
                    Err(_) => match read(&text, date_1904) {
                        Meant::Number(n) => add(self.written.entry(key(n)).or_default()),
                        Meant::Unsure => add(&mut self.unsure),
                        Meant::Text => {
                            if let Some(numbers) = date_numbers(&text) {
                                add(self.dated.entry(numbers).or_default());
                            }
                        }
                    },
                }
                add(self.texts.entry(text).or_default());
            }
            _ => {}
        }
    }
}

impl Condition {
    fn rows(&self) -> Rows {
        (self.range.1, self.range.3)
    }

    /// A place in the sheet, counted from the first cell of the range.
    fn offset(&self, (row, col): Place) -> Place {
        (row - self.range.1, col - self.range.2)
    }

    /// The places that this condition can be true for, if they are fewer than `most`,
    /// and how many steps it took to find them.
    fn candidates(&self, conditions: &[Condition], most: usize) -> (Option<Vec<Place>>, usize) {
        let rows = self.rows();
        if let Some(text) = one_text(&self.test) {
            let found = self.block.texts.get(&text).map(|all| part(all, rows));
            let count = found.as_ref().map_or(0, ExactSizeIterator::len);
            if count > most {
                return (None, 1);
            }
            return (Some(found.into_iter().flatten().collect()), count + 1);
        }
        if !matches!(self.test.target, CriteriaTarget::Number(_)) {
            return (None, 1);
        }
        let (low, high) = bounds(conditions, self.range);
        let mut found = Vec::new();
        let mut steps = 1;
        for places in between(&self.block.numbers, low, high) {
            let places = part(places, rows);
            steps += 1;
            // It is not worth more than to go through the others.
            if found.len() + places.len() >= most || steps > 2 * most + 8 {
                return (None, steps);
            }
            steps += places.len();
            found.extend(places);
        }
        found.sort_unstable();
        (Some(found), steps)
    }
}

/// The text that a condition asks for, if it asks for one text only.
fn one_text(test: &Criteria) -> Option<String> {
    (test.op == CriteriaOp::Eq).then(|| plain_text(test))?
}

/// The text in a condition, if nothing in it stands for other text.
fn plain_text(test: &Criteria) -> Option<String> {
    let CriteriaTarget::Text { pattern, .. } = &test.target else {
        return None;
    };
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

    pub(super) fn ordered_count(
        &mut self,
        wb: &Workbook,
        range: RangeKey,
        test: Criteria,
    ) -> Attempt<f64> {
        self.reads_range(range);
        self.load(wb, range)?;
        let block = self.block(range).ok_or(CellError::Ref)?;
        let condition = Condition {
            range,
            block,
            test,
            blank: false,
        };
        if let Some(count) = self.count_at_once(&condition)? {
            return Ok(count as f64);
        }
        Ok(self.places(wb, &[condition], None)?.len() as f64)
    }

    fn count_ifs(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<f64> {
        let conditions = self.conditions(wb, at, args, None)?;
        if let [condition] = conditions.as_slice() {
            if let Some(count) = self.count_at_once(condition)? {
                return Ok(count as f64);
            }
        }
        if conditions.iter().any(|condition| !condition.blank) {
            return Ok(self.places(wb, &conditions, None)?.len() as f64);
        }
        // Blank cells count too, and nothing is known of them but how many there are.
        let mut filled: Vec<Place> = conditions
            .iter()
            .flat_map(|condition| {
                let places = part(&condition.block.filled, condition.rows());
                places.map(move |place| condition.offset(place))
            })
            .collect();
        if let Some(error) = self.charge_work(filled.len() as u64 * 8) {
            return Err(error);
        }
        filled.sort_unstable();
        filled.dedup();
        let (_, r1, c1, r2, c2) = conditions.first().ok_or(CellError::Value)?.range;
        let all = u64::from(r2 - r1 + 1) * u64::from(c2 - c1 + 1);
        let blank = all.saturating_sub(filled.len() as u64);
        let found = self.matching(wb, &conditions, filled, None)?;
        Ok((blank + found.len() as u64) as f64)
    }

    /// How many cells a single condition is true for, if it takes no look at each of them.
    /// That makes the rank of every row, or a count that runs down a column, fast.
    fn count_at_once(&mut self, condition: &Condition) -> Attempt<Option<usize>> {
        let (test, block, rows) = (&condition.test, &condition.block, condition.rows());
        if condition.blank {
            return Ok(None);
        }
        if let Some(text) = one_text(test) {
            let places = block.texts.get(&text);
            return Ok(Some(places.map_or(0, |places| part(places, rows).len())));
        }
        let CriteriaTarget::Number(n) = test.target else {
            return Ok(None);
        };
        let is_order = !matches!(test.op, CriteriaOp::Eq | CriteriaOp::Ne);
        if !is_order || part(&block.filled, rows).len() < block.filled.len() {
            return Ok(None);
        }
        if let Some(error) = self.charge_work(block.runs.len() as u64) {
            return Err(error);
        }
        Ok(Some(
            block
                .runs
                .iter()
                .map(|sorted| {
                    let up_to =
                        |most: i32| sorted.partition_point(|x| compare_numbers(*x, n) <= most);
                    match test.op {
                        CriteriaOp::Lt => up_to(-1),
                        CriteriaOp::Le => up_to(0),
                        CriteriaOp::Gt => sorted.len() - up_to(0),
                        _ => sorted.len() - up_to(-1),
                    }
                })
                .sum(),
        ))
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
        let places = self.places(wb, &conditions, Some(range))?;
        let (sheet, r1, c1, _, _) = range;
        let (mut sum, mut count) = (0., 0usize);
        let mut best: Option<f64> = None;
        for place in places {
            self.reads((sheet, r1 + place.0, c1 + place.1));
            match self.cell_at(wb, range, place) {
                CellValue::Error(error) => return Err(*error),
                CellValue::Number(n) => {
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
                CellValue::Bool(_) => self.unsupported = true,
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
        self.range_arg(wb, at, arg).ok_or(CellError::Value)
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
        let mut asked = Vec::with_capacity(args.len() / 2);
        for [cells, condition] in args.as_chunks::<2>().0 {
            let range = self.cells_arg(wb, at, cells)?;
            if *like.get_or_insert(size(range)) != size(range) {
                return Err(CellError::Value);
            }
            self.reads_range(range);
            asked.push((range, self.eval_expr(wb, at.0, at.1, at.2, condition)));
        }
        if self.totals.is_none() {
            // The cells may have other values by now.
            self.blocks.clear();
        }
        // Two conditions can ask for the same columns, so everything is read before the
        // first of them holds on to a block.
        for (range, _) in &asked {
            self.load(wb, *range)?;
        }
        let mut conditions = Vec::with_capacity(asked.len());
        for (range, asked) in asked {
            let block = self.block(range).ok_or(CellError::Ref)?;
            let test = self.test_of(wb, &asked, &block, (range.1, range.3))?;
            let blank = self.criteria_matches(&test, BLANK)?;
            conditions.push(Condition {
                range,
                block,
                test,
                blank,
            });
        }
        Ok(conditions)
    }

    /// What a condition asks for. Text can be a date or a percentage as well.
    fn test_of(
        &mut self,
        wb: &Workbook,
        asked: &CellValue,
        block: &Block,
        rows: Rows,
    ) -> Attempt<Criteria> {
        let has = |numbers: &Numbers, n: f64| {
            between(numbers, n, n).any(|places| part(places, rows).len() > 0)
        };
        // Excel finds errors with it, which is not done here.
        self.unsupported |= matches!(asked, CellValue::Error(_)) || unknown(asked);
        let mut test = Criteria::parse(asked)?;
        if let CriteriaTarget::Text { lower, .. } = &test.target {
            let raw = asked.to_plain_string();
            let is_error = CellError::from_code(&lower.to_uppercase()).is_some();
            self.unsupported |= raw.trim() != raw || is_error;
            if let Some(n) = plain_digits(lower).and_then(|text| text.trim().parse::<f64>().ok()) {
                // Whether Arabic digits in text are a number is not documented. It makes no
                // difference unless there is such a number.
                let is_order = !matches!(test.op, CriteriaOp::Eq | CriteriaOp::Ne);
                self.unsupported |= is_order || has(&block.numbers, n);
            } else {
                match read(lower, wb.date_1904) {
                    Meant::Number(n) => {
                        let same = block.texts.get(lower);
                        self.unsupported |= same.is_some_and(|same| part(same, rows).len() > 0);
                        test.target = CriteriaTarget::Number(n);
                    }
                    Meant::Unsure => self.unsupported = true,
                    Meant::Text => {
                        let numbers = plain_text(&test).and_then(|text| date_numbers(&text));
                        if let Some(numbers) = numbers {
                            self.look_for_date(wb, &numbers, test.op, block, rows)?;
                            if names_month(lower) {
                                self.look_for_text(wb, (lower, &numbers), test.op, block, rows);
                            }
                        }
                    }
                }
            }
        }
        if let CriteriaTarget::Number(n) = test.target {
            if matches!(test.op, CriteriaOp::Eq | CriteriaOp::Ne) {
                // Excel finds a date that was typed as text too, if it can read it.
                self.unsupported |= has(&block.written, n) || part(&block.unsure, rows).len() > 0;
                if !block.dated.is_empty() {
                    let dates = numbers_of_date(n, wb.date_1904);
                    let mut texts = dates.iter().filter_map(|date| block.dated.get(date));
                    self.unsupported |= texts.any(|places| part(places, rows).len() > 0);
                }
            }
        }
        Ok(test)
    }

    /// A condition such as `may 5` is a date of this year, which Excel also finds in a text
    /// that says it in another way.
    fn look_for_text(
        &mut self,
        wb: &Workbook,
        (text, numbers): (&str, &[u32]),
        op: CriteriaOp,
        block: &Block,
        rows: Rows,
    ) {
        let count = |places: Option<&Places>| places.map_or(0, |all| part(all, rows).len());
        let (low, high) = date_bounds(numbers, wb.date_1904);
        self.unsupported |= !matches!(op, CriteriaOp::Eq | CriteriaOp::Ne)
            || count(Some(&block.unsure)) > 0
            || count(block.dated.get(numbers)) > count(block.texts.get(text))
            || block.written.range(key(low)..=key(high)).any(|(&at, all)| {
                can_be_date(numbers, number(at), wb.date_1904) && count(Some(all)) > 0
            });
    }

    /// A condition may be a date with a month in a language that is not known here. It makes
    /// no difference unless there is such a date.
    fn look_for_date(
        &mut self,
        wb: &Workbook,
        numbers: &[u32],
        op: CriteriaOp,
        block: &Block,
        rows: Rows,
    ) -> Attempt<()> {
        let is_order = !matches!(op, CriteriaOp::Eq | CriteriaOp::Ne);
        let (low, high) = match is_order {
            true => (f64::NEG_INFINITY, f64::INFINITY),
            false => date_bounds(numbers, wb.date_1904),
        };
        for (&at, places) in block.numbers.range(key(low)..=key(high)) {
            if let Some(error) = self.charge_work(4) {
                return Err(error);
            }
            let is_date = is_order || can_be_date(numbers, number(at), wb.date_1904);
            if is_date && part(places, rows).len() > 0 {
                self.unsupported = true;
                break;
            }
        }
        Ok(())
    }

    /// The places that all of the conditions are true for. If all of them are true for
    /// blank cells, only those where there is a value.
    fn places(
        &mut self,
        wb: &Workbook,
        conditions: &[Condition],
        values: Option<RangeKey>,
    ) -> Attempt<Vec<Place>> {
        // The condition that leaves the fewest cells comes first.
        let mut fewest: Option<(Vec<Place>, Option<usize>)> = None;
        for (i, condition) in conditions.iter().enumerate().filter(|(_, c)| !c.blank) {
            let filled = part(&condition.block.filled, condition.rows());
            let most = fewest
                .as_ref()
                .map_or(filled.len(), |(places, _)| places.len());
            let (found, steps) = condition.candidates(conditions, most);
            if let Some(error) = self.charge_work(steps as u64) {
                return Err(error);
            }
            let (places, sure) = match found {
                Some(found) => (found, one_text(&condition.test).map(|_| i)),
                None if fewest.is_none() => (filled.collect(), None),
                None => continue,
            };
            let places = places.into_iter().map(|at| condition.offset(at));
            fewest = Some((places.collect(), sure));
        }
        if let Some((places, sure)) = fewest {
            return self.matching(wb, conditions, places, sure);
        }
        let Some(range) = values else {
            return Ok(Vec::new());
        };
        self.load(wb, range)?;
        let block = self.block(range).ok_or(CellError::Ref)?;
        let filled = part(&block.filled, (range.1, range.3));
        let filled = filled.map(|(row, col)| (row - range.1, col - range.2));
        self.matching(wb, conditions, filled.collect(), None)
    }

    /// Those places that all conditions are true for. For `sure` this is known.
    fn matching(
        &mut self,
        wb: &Workbook,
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
                let value = self.cell_at(wb, condition.range, *place);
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

    /// The value at a place that is counted from the first cell of the range.
    fn cell_at<'w>(&self, wb: &'w Workbook, range: RangeKey, place: Place) -> &'w CellValue {
        let (sheet, r1, c1, _, _) = range;
        let (row, col) = (r1 + place.0, c1 + place.1);
        if self.circular.contains(&(sheet, row, col)) {
            return CIRCULAR;
        }
        let sheet = wb.sheets.get(sheet);
        let cell = sheet.and_then(|sheet| sheet.cells.get(&(row, col)));
        cell.map_or(BLANK, |cell| &cell.value)
    }

    /// The block that has all rows of a range, after `load`.
    fn block(&self, (sheet, r1, c1, r2, c2): RangeKey) -> Option<Arc<Block>> {
        let blocks = self.blocks.get(&(sheet, c1, c2))?;
        let (_, block) = blocks.range(..=r1).next_back()?;
        block.has((r1, r2)).then(|| block.clone())
    }

    /// Read those cells of a range that no formula has asked for yet.
    fn load(&mut self, wb: &Workbook, range: RangeKey) -> Attempt<()> {
        if self.block(range).is_some() {
            return Ok(());
        }
        let (sheet, r1, c1, r2, c2) = range;
        let is_too_long = self.too_long.iter().any(|&(s, first, from, last, to)| {
            (s, from, to) == (sheet, c1, c2) && r1 <= first && last <= r2
        });
        if is_too_long {
            return Err(self.hit_limit());
        }
        let mut blocks = self.blocks.remove(&(sheet, c1, c2)).unwrap_or_default();
        // The blocks that touch the range become one.
        let (mut first, mut last) = (r1, r2);
        let mut largest: Option<Block> = None;
        loop {
            let mut before = blocks.range(..=last.saturating_add(1));
            let near = before.next_back().filter(|(_, block)| {
                // The others are further away.
                block.last.saturating_add(1) >= first
            });
            let Some(row) = near.map(|(row, _)| *row) else {
                break;
            };
            let Some(block) = blocks.remove(&row) else {
                break;
            };
            (first, last) = (first.min(block.first), last.max(block.last));
            // Nothing else holds on to it at this time.
            if let Ok(block) = Arc::try_unwrap(block) {
                if largest
                    .as_ref()
                    .is_none_or(|other| other.filled.len() < block.filled.len())
                {
                    largest = Some(block);
                }
            }
        }
        let (mut block, before, after) = match largest {
            Some(block) => {
                let before = (first < block.first).then(|| (first, block.first - 1));
                let after = (block.last < last).then(|| (block.last + 1, last));
                (block, before, after)
            }
            None => (Block::new(first), None, Some((first, last))),
        };
        let mut count = 0;
        if let Some(rows) = before {
            self.read_rows(
                wb,
                (sheet, rows.0, c1, rows.1, c2),
                true,
                &mut block,
                &mut count,
            )?;
        }
        if let Some(rows) = after {
            self.read_rows(
                wb,
                (sheet, rows.0, c1, rows.1, c2),
                false,
                &mut block,
                &mut count,
            )?;
        }
        (block.first, block.last) = (first, last);
        blocks.insert(first, Arc::new(block));
        self.blocks.insert((sheet, c1, c2), blocks);
        Ok(())
    }

    /// Add rows before the first or after the last one of a block. `count` is how many
    /// cells were read for this formula.
    fn read_rows(
        &mut self,
        wb: &Workbook,
        (sheet, r1, c1, r2, c2): RangeKey,
        in_front: bool,
        block: &mut Block,
        count: &mut usize,
    ) -> Attempt<()> {
        let stored = wb.sheets.get(sheet).ok_or(CellError::Ref)?;
        let mut rows = stored.cells.scan_range((r1, 0)..=(r2, u32::MAX));
        while let Some((&(row, col), cell)) = match in_front {
            true => rows.next_back(),
            false => rows.next(),
        } {
            if col < c1 || col > c2 {
                if let Some(error) = self.tick_skip() {
                    return Err(error);
                }
                continue;
            }
            *count += 1;
            if *count > self.limits.max_range_elements {
                self.too_long.push((sheet, r1, c1, r2, c2));
                return Err(self.hit_limit());
            }
            let text = match &cell.value {
                CellValue::Text(text) => text.len() as u64,
                _ => 0,
            };
            // To read the cell and to put it in order.
            if let Some(error) = self.charge_work(64 + text) {
                return Err(error);
            }
            let is_circular = self.circular.contains(&(sheet, row, col));
            let value = if is_circular { CIRCULAR } else { &cell.value };
            if !value.is_empty() {
                block.add((row, col), value, in_front, wb.date_1904);
            }
        }
        Ok(())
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

// SPDX-License-Identifier: MPL-2.0
//! What the filter of one column looks for, besides a list of values.
use crate::arabic_order::ArabicOrder;
use crate::formula::eval::{Pattern, MAX_CRITERIA_CHARS};
use crate::model::{CellValue, Workbook};
use crate::{JadawelError, Result};
use std::borrow::Cow;
use std::cmp::Ordering;

/// The most steps for reading and comparing texts in one look at the rows of a filter.
pub(super) const MAX_WORK: u64 = 100_000_000;

/// Shown for a condition that is too long for Excel.
pub const CONDITION_LENGTH_MESSAGE: &str = "A condition can have at most 255 characters.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterCompare {
    Equal,
    NotEqual,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

impl FilterCompare {
    const NAMES: [(Self, &'static str); 6] = [
        (Self::Equal, "equal"),
        (Self::NotEqual, "notEqual"),
        (Self::Greater, "greaterThan"),
        (Self::GreaterOrEqual, "greaterThanOrEqual"),
        (Self::Less, "lessThan"),
        (Self::LessOrEqual, "lessThanOrEqual"),
    ];

    pub(super) fn name(self) -> &'static str {
        let mut names = Self::NAMES.into_iter();
        names
            .find(|(one, _)| *one == self)
            .map_or("", |(_, name)| name)
    }

    pub(super) fn read(name: Option<&str>) -> Option<Self> {
        let Some(name) = name else {
            return Some(Self::Equal);
        };
        let mut names = Self::NAMES.into_iter();
        names.find(|(_, own)| *own == name).map(|(one, _)| one)
    }
}

/// What people choose for a condition. Those about a part of a text are patterns in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterTest {
    Is,
    IsNot,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
    Contains,
    NotContains,
    Begins,
    Ends,
}

impl FilterTest {
    pub const ALL: [Self; 10] = [
        Self::Is,
        Self::IsNot,
        Self::Greater,
        Self::GreaterOrEqual,
        Self::Less,
        Self::LessOrEqual,
        Self::Contains,
        Self::NotContains,
        Self::Begins,
        Self::Ends,
    ];
}

/// One comparison. The value is as in the file: a number with a point, or a text in which
/// `*` and `?` stand for other characters. An empty one stands for blank cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub compare: FilterCompare,
    pub value: String,
}

fn number(text: &str) -> Option<f64> {
    text.parse().ok().filter(|n: &f64| n.is_finite())
}

impl Condition {
    /// The condition for what somebody typed. Numbers and dates are read as in a rule for
    /// formats.
    pub fn typed(wb: &Workbook, test: FilterTest, text: &str) -> Result<Self> {
        use FilterCompare as C;
        let text = text.trim();
        let part = |compare, value| {
            let condition = Self { compare, value };
            match condition.is_short() {
                true => Ok(condition),
                false => Err(JadawelError::MalformedContent(
                    CONDITION_LENGTH_MESSAGE.into(),
                )),
            }
        };
        let compare = match test {
            FilterTest::Contains => return part(C::Equal, format!("*{text}*")),
            FilterTest::NotContains => return part(C::NotEqual, format!("*{text}*")),
            FilterTest::Begins => return part(C::Equal, format!("{text}*")),
            FilterTest::Ends => return part(C::Equal, format!("*{text}")),
            FilterTest::Is => C::Equal,
            FilterTest::IsNot => C::NotEqual,
            FilterTest::Greater => C::Greater,
            FilterTest::GreaterOrEqual => C::GreaterOrEqual,
            FilterTest::Less => C::Less,
            FilterTest::LessOrEqual => C::LessOrEqual,
        };
        let value = match crate::rules::typed::typed(wb, text)? {
            CellValue::Number(n) => n.to_string(),
            CellValue::Empty => String::new(),
            _ => text.to_owned(),
        };
        part(compare, value)
    }

    /// Whether Excel takes a condition of this length.
    pub(crate) fn is_short(&self) -> bool {
        self.value.chars().nth(MAX_CRITERIA_CHARS).is_none()
    }

    /// Whether it looks for blank cells.
    pub(super) fn is_for_blanks(&self) -> bool {
        self.compare == FilterCompare::Equal && self.value.trim().is_empty()
    }

    pub(crate) fn number(n: f64) -> Self {
        Self {
            compare: FilterCompare::Equal,
            value: n.to_string(),
        }
    }

    /// What to show for it. In a column of dates a number is a date.
    pub fn shown(&self, wb: &Workbook, is_date: bool) -> (FilterTest, String) {
        use FilterCompare as C;
        let text = self.value.as_str();
        let inner = |text: &str| !text.is_empty() && !text.contains(['*', '?', '~']);
        let is_not = self.compare == C::NotEqual;
        if is_not || self.compare == C::Equal {
            let start = text.strip_suffix('*');
            let end = text.strip_prefix('*');
            let middle = end.and_then(|text| text.strip_suffix('*'));
            if let Some(part) = middle.filter(|part| inner(part)) {
                let test = match is_not {
                    true => FilterTest::NotContains,
                    false => FilterTest::Contains,
                };
                return (test, part.to_owned());
            }
            let ends = [(FilterTest::Begins, start), (FilterTest::Ends, end)];
            for (test, part) in ends {
                if let Some(part) = part.filter(|part| !is_not && inner(part)) {
                    return (test, part.to_owned());
                }
            }
        }
        let test = match self.compare {
            C::Equal => FilterTest::Is,
            C::NotEqual => FilterTest::IsNot,
            C::Greater => FilterTest::Greater,
            C::GreaterOrEqual => FilterTest::GreaterOrEqual,
            C::Less => FilterTest::Less,
            C::LessOrEqual => FilterTest::LessOrEqual,
        };
        let text = match number(text) {
            Some(n) => is_date
                .then(|| crate::rules::typed::date_text(wb, n))
                .flatten()
                .unwrap_or_else(|| wb.region.signs().of_plain(n.to_string())),
            None => text.to_owned(),
        };
        (test, text)
    }
}

// Observed with Range.AutoFilter on Excel 16.0.20625 (en-US). The four
// precomposed alefs tie, and tatweel does not change the order. Keep this
// specific to relational filters. Equality and wildcards have their own rules.
fn filter_letters(text: &str) -> Cow<'_, str> {
    if !text.contains(['آ', 'أ', 'إ', 'ـ']) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .filter(|&c| c != 'ـ')
            .map(|c| match c {
                'آ' | 'أ' | 'إ' => 'ا',
                _ => c,
            })
            .collect(),
    )
}

fn compare_text(mut a: &str, mut b: &str) -> Ordering {
    thread_local! {
        static ORDER: Option<ArabicOrder> = ArabicOrder::for_filter();
    }
    // Excel compares harakat where they occur: م < مَ < مُ < ما, and
    // مُحَمَّد < محمد. ICU normally defers these marks until after all letters.
    fn split(text: &str) -> (&str, Option<char>, &str) {
        let mut parts = text.splitn(2, |c| matches!(c, '\u{64b}'..='\u{652}'));
        let letters = parts.next().unwrap_or_default();
        let mark = text[letters.len()..].chars().next();
        (letters, mark, parts.next().unwrap_or_default())
    }
    ORDER.with(|order| loop {
        let (left, lm, rest_a) = split(a);
        let (right, rm, rest_b) = split(b);
        let by_letters = match order {
            Some(order) => order.compare(left, right),
            None => left.to_lowercase().cmp(&right.to_lowercase()),
        };
        let result = by_letters.then_with(|| lm.cmp(&rm));
        if !result.is_eq() || lm.is_none() {
            break result;
        }
        (a, b) = (rest_a, rest_b);
    })
}

/// A condition that was read once for many cells.
#[derive(Debug, Clone)]
pub(crate) struct ReadyCondition {
    compare: FilterCompare,
    /// Without the spaces around it.
    wanted: String,
    ordered: String,
    number: Option<f64>,
    /// `None` for one that is too long.
    pattern: Option<Pattern>,
}

/// The text of a cell without a number. `None` when there was too much to read.
fn text_of<'a>(value: &'a CellValue, work: &mut u64) -> Option<Cow<'a, str>> {
    if *work > MAX_WORK {
        return None;
    }
    let size = match value {
        CellValue::Text(text) => text.len(),
        CellValue::RichText(runs) => runs.iter().map(|run| run.text.len() + 1).sum(),
        _ => 0,
    };
    // To read a text once costs much less than to try a pattern at each letter of it.
    *work = work.saturating_add(size as u64 / 4 + 1);
    (*work <= MAX_WORK).then(|| match value {
        CellValue::Text(text) => Cow::Borrowed(text.as_ref()),
        value => Cow::Owned(value.to_plain_string()),
    })
}

impl ReadyCondition {
    pub(crate) fn new(condition: &Condition) -> Self {
        let wanted = condition.value.trim();
        Self {
            compare: condition.compare,
            wanted: wanted.to_owned(),
            ordered: filter_letters(wanted).into_owned(),
            number: number(wanted),
            pattern: Pattern::new(&condition.value),
        }
    }

    /// `shown` gives the text that the cell shows. All cells share the work, and `None` says
    /// that there was too much of it.
    pub(crate) fn matches(
        &self,
        value: &CellValue,
        shown: impl Fn() -> String,
        work: &mut u64,
    ) -> Option<bool> {
        let pattern = self.pattern.as_ref()?;
        if let CellValue::Number(n) = value {
            return Some(self.matches_number(*n, shown));
        }
        if self.wanted.is_empty() {
            let is_blank = match value {
                CellValue::Text(text) => text.is_empty(),
                value => text_of(value, work)?.is_empty(),
            };
            return Some(self.is_right(is_blank, None));
        }
        let text = text_of(value, work)?;
        let is_text = matches!(value, CellValue::Text(_) | CellValue::RichText(_));
        let is_blank = text.is_empty();
        Some(match self.compare {
            FilterCompare::Equal | FilterCompare::NotEqual => {
                let is_equal = !is_blank && pattern.matches(&text, work, MAX_WORK)?;
                self.is_right(is_equal, None)
            }
            _ => {
                *work = work.saturating_add(text.len() as u64);
                let has_order = is_text && !is_blank && self.number.is_none();
                let order = has_order.then(|| compare_text(&filter_letters(&text), &self.ordered));
                self.is_right(false, order)
            }
        })
    }

    /// A number has no parts, so a pattern does not find it.
    fn matches_number(&self, n: f64, shown: impl Fn() -> String) -> bool {
        if self.wanted.is_empty() {
            return self.is_right(false, None);
        }
        let is_wanted = match self.compare {
            FilterCompare::Equal | FilterCompare::NotEqual => {
                self.number == Some(n) || shown() == self.wanted
            }
            _ => false,
        };
        let order = self.number.and_then(|wanted| n.partial_cmp(&wanted));
        self.is_right(is_wanted, order)
    }

    fn is_right(&self, is_equal: bool, order: Option<Ordering>) -> bool {
        use FilterCompare as C;
        match self.compare {
            C::Equal => is_equal,
            C::NotEqual => !is_equal,
            C::Greater => order.is_some_and(Ordering::is_gt),
            C::GreaterOrEqual => order.is_some_and(Ordering::is_ge),
            C::Less => order.is_some_and(Ordering::is_lt),
            C::LessOrEqual => order.is_some_and(Ordering::is_le),
        }
    }
}

/// The largest or the smallest numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct TopRule {
    pub count: f64,
    /// The count is a part of a hundred.
    pub percent: bool,
    pub smallest: bool,
    /// The last number that is shown, from when the filter was applied.
    pub limit: Option<f64>,
}

impl TopRule {
    pub(super) fn limit_of(&self, mut numbers: Vec<f64>) -> Option<f64> {
        numbers.sort_by(f64::total_cmp);
        if !self.smallest {
            numbers.reverse();
        }
        let count = match self.percent {
            true => (numbers.len() as f64 * self.count / 100.).floor(),
            false => self.count,
        };
        let count = (count.max(1.) as usize).min(numbers.len());
        numbers.get(count.checked_sub(1)?).copied()
    }

    pub(super) fn matches(&self, number: Option<f64>) -> Option<bool> {
        let limit = self.limit?;
        Some(number.is_some_and(|n| match self.smallest {
            true => n <= limit,
            false => n >= limit,
        }))
    }
}

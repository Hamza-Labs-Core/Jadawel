// SPDX-License-Identifier: MPL-2.0
//! What the filter of one column looks for, besides a list of values.
use crate::formula::eval::matches_pattern;
use crate::model::{CellValue, Workbook};
use crate::Result;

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
        let part = |compare, value| Ok(Self { compare, value });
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
        Ok(Self { compare, value })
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

    /// `shown` gives the text that the cell shows.
    pub(crate) fn matches(&self, value: &CellValue, shown: impl Fn() -> String) -> bool {
        use FilterCompare as C;
        let wanted = self.value.trim();
        let text = match value {
            CellValue::Number(_) => String::new(),
            value => value.to_plain_string(),
        };
        let is_blank = !matches!(value, CellValue::Number(_)) && text.is_empty();
        if wanted.is_empty() {
            return match self.compare {
                C::Equal => is_blank,
                C::NotEqual => !is_blank,
                _ => false,
            };
        }
        let is_equal = || match value {
            // A number has no parts, so a pattern does not find it.
            CellValue::Number(n) => number(wanted) == Some(*n) || shown() == wanted,
            _ => !is_blank && matches_pattern(&self.value, &text),
        };
        let order = || match (value, number(wanted)) {
            (CellValue::Number(n), Some(wanted)) => n.partial_cmp(&wanted),
            (CellValue::Text(_) | CellValue::RichText(_), None) if !is_blank => {
                Some(text.to_lowercase().cmp(&wanted.to_lowercase()))
            }
            _ => None,
        };
        match self.compare {
            C::Equal => is_equal(),
            C::NotEqual => !is_equal(),
            C::Greater => order().is_some_and(|o| o.is_gt()),
            C::GreaterOrEqual => order().is_some_and(|o| o.is_ge()),
            C::Less => order().is_some_and(|o| o.is_lt()),
            C::LessOrEqual => order().is_some_and(|o| o.is_le()),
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

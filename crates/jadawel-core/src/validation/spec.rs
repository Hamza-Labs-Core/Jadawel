// SPDX-License-Identifier: MPL-2.0
//! What a rule says about the values that may be typed, in the way that people pick it.
use crate::model::MergedRange;
use crate::rules::Compare;

pub const NO_VALUE_MESSAGE: &str = "Type a value for the limit.";
pub const NO_NUMBER_MESSAGE: &str = "Type a number such as 100, or a formula after an equals sign.";
pub const NO_DATE_MESSAGE: &str =
    "Type a date such as 2026-12-31, or a formula after an equals sign.";
pub const NO_TIME_MESSAGE: &str = "Type a time such as 08:30, or a formula after an equals sign.";
pub const ORDER_MESSAGE: &str = "The first value has to be the smaller one.";
pub const NO_ITEMS_MESSAGE: &str = "Type the items of the list, or the cells that have them.";
pub const ITEM_COMMA_MESSAGE: &str =
    "An item cannot have a comma. Write the items in cells, and give those cells here, such as =$A$1:$A$9.";
pub const FORMULA_LENGTH_MESSAGE: &str = "A formula in a rule can have up to 255 characters.";
pub const ITEMS_LENGTH_MESSAGE: &str =
    "The list is too long to be typed here. Write the items in cells, and give those cells here, such as =$A$1:$A$9.";
pub const LIST_CELLS_MESSAGE: &str =
    "A list needs cells, such as =$A$1:$A$9, or a name or formula that gives cells.";
pub const LIST_SHAPE_MESSAGE: &str = "The cells of a list have to be in one row or one column.";
pub const TITLE_LENGTH_MESSAGE: &str = "A title can have up to 32 characters.";
pub const HINT_LENGTH_MESSAGE: &str = "A hint can have up to 255 characters.";
pub const ERROR_LENGTH_MESSAGE: &str = "An error message can have up to 225 characters.";
pub const NOTHING_MESSAGE: &str = "Pick what may be typed, or write a hint.";
pub const OTHER_ENTRY_MESSAGE: &str =
    "This kind of rule can only be moved or deleted here. Change it in Excel.";
pub const TOO_MANY_ENTRIES_MESSAGE: &str = "This sheet has too many validation rules.";

/// What is compared with the limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Whole,
    Decimal,
    Date,
    Time,
    /// How many characters the value has.
    Length,
}

impl Kind {
    pub const ALL: [Self; 5] = [
        Self::Whole,
        Self::Decimal,
        Self::Date,
        Self::Time,
        Self::Length,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Whole => "whole",
            Self::Decimal => "decimal",
            Self::Date => "date",
            Self::Time => "time",
            Self::Length => "textLength",
        }
    }
}

/// Items as one text. One that has a sign of `needs` is written in quotes, so that
/// [`split_items`] finds it again.
pub fn items_text(items: &[String], between: &str, needs: &[char]) -> String {
    let items = items.iter().map(|item| {
        if item.contains(needs) || item.starts_with('"') {
            format!("\"{}\"", item.replace('"', "\"\""))
        } else {
            item.clone()
        }
    });
    items.collect::<Vec<_>>().join(between)
}

/// The items of a text with one of these marks between them. An item in quotes can have marks.
pub fn split_items(text: &str, marks: &[char]) -> Vec<String> {
    let mut items = Vec::new();
    let mut rest = text;
    loop {
        let (item, after) = next_item(rest, marks);
        let item = item.trim();
        if !item.is_empty() {
            items.push(item.to_owned());
        }
        let mut after = after.chars();
        if after.next().is_none() {
            return items;
        }
        rest = after.as_str();
    }
}

/// Whether this one of the marks is between two items, and not only in quotes.
pub fn has_mark(text: &str, mark: char, marks: &[char]) -> bool {
    let mut rest = text;
    loop {
        let mut after = next_item(rest, marks).1.chars();
        match after.next() {
            Some(found) if found == mark => return true,
            Some(_) => rest = after.as_str(),
            None => return false,
        }
    }
}

/// The first item, and the text from the mark after it.
fn next_item<'a>(text: &'a str, marks: &[char]) -> (String, &'a str) {
    let quoted = in_quotes(text.trim_start())
        .map(|(item, after)| (item, after.trim_start()))
        .filter(|(_, after)| after.is_empty() || after.starts_with(marks));
    quoted.unwrap_or_else(|| {
        let end = text.find(marks).unwrap_or(text.len());
        (text[..end].to_owned(), &text[end..])
    })
}

/// The text in the quotes that this begins with, and what comes after them.
fn in_quotes(text: &str) -> Option<(String, &str)> {
    let mut rest = text.strip_prefix('"')?;
    let mut inner = String::new();
    loop {
        let end = rest.find('"')?;
        inner.push_str(&rest[..end]);
        rest = &rest[end + 1..];
        match rest.strip_prefix('"') {
            Some(more) => {
                inner.push('"');
                rest = more;
            }
            None => return Some((inner, rest)),
        }
    }
}

/// Where the items of a list are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListSource {
    Items(Vec<String>),
    /// Cells, a name, or a formula that gives cells, after an equals sign.
    Cells(String),
}

/// What may be typed. Values are as people type them: a number, a date, or a formula after an
/// equals sign.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryTest {
    Any,
    Limit(Kind, Compare, String, String),
    List(ListSource),
    /// A formula that has to be true.
    Formula(String),
    /// Something else, which stays as it is and refuses nothing.
    Other,
}

/// What happens with a value that does not fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// It can be kept.
    Information,
    /// It can be kept after a question.
    Warning,
    Stop,
}

/// A title and a text, which may both be empty.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Note {
    pub title: String,
    pub text: String,
}

impl Note {
    pub fn is_empty(&self) -> bool {
        self.title.is_empty() && self.text.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRule {
    pub test: EntryTest,
    /// An empty cell is fine, and so is any value while a limit is empty.
    pub allows_blank: bool,
    /// For a list: the cell has a button that opens it.
    pub has_button: bool,
    pub shows_hint: bool,
    pub hint: Note,
    /// Without this, a value that does not fit is not refused.
    pub shows_error: bool,
    pub severity: Severity,
    pub error: Note,
}

impl Default for EntryRule {
    fn default() -> Self {
        Self {
            test: EntryTest::Any,
            allows_blank: true,
            has_button: true,
            shows_hint: true,
            hint: Note::default(),
            shows_error: true,
            severity: Severity::Stop,
            error: Note::default(),
        }
    }
}

/// A rule of a sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryInfo {
    pub id: usize,
    pub rule: EntryRule,
    pub areas: Vec<MergedRange>,
    /// The cell that its formulas are written for.
    pub anchor: Option<(u32, u32)>,
}

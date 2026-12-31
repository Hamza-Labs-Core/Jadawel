// SPDX-License-Identifier: MPL-2.0
//! Data validation: what may be typed in the cells of a sheet, and the lists to pick from.
//!
//! A value that is refused by mistake stops somebody's work. So a rule that is not known, or
//! that cannot be worked out for sure, refuses nothing.
use std::collections::HashSet;
use std::sync::Arc;

use chrono::NaiveDateTime;
use roxmltree::{Document, Node};

use crate::formula::ast::{BinaryOp, CellCoord};
use crate::formula::eval::{holds, Checks, Shared};
use crate::keep::{relative, Basis, Family};
use crate::model::{CellValue, MergedRange, Workbook};
use crate::rules::{Compare, Operand};
use crate::typing::typed;

mod ods;
mod spec;
mod xml;
pub(crate) use ods::{
    name as ods_name, read as read_ods, write as write_ods, Definitions as OdsDefinitions, Marks,
    Part, Places,
};
pub use spec::*;
pub(crate) use xml::{copied, is_long, Copied, Draft};

/// More items than this are not listed. They may still be typed.
pub const MAX_LISTED: usize = 10_000;
/// How long the cells of a sheet may be looked at.
const ROUNDS: usize = 6;

/// An item of a list.
#[derive(Debug, Clone, PartialEq)]
pub struct ListItem {
    /// As it is shown.
    pub text: String,
    /// What the cell gets.
    pub(crate) value: Picked,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Picked {
    /// As if it was typed.
    Typed,
    /// The value of a cell, and its format for numbers.
    Of(CellValue, Option<Arc<str>>),
}

/// The items of the list in a cell.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EntryList {
    pub items: Vec<ListItem>,
    /// How many there are after those.
    pub more: usize,
    /// Nobody knows yet what is in the list, because its formula has no result.
    pub is_unknown: bool,
}

/// A cell whose value does not fit its rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Misfit {
    pub row: u32,
    pub col: u32,
    /// `None` if the rule only marks such values, and never says anything.
    pub severity: Option<Severity>,
}

/// The cells of a sheet that do not fit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Misfits {
    pub cells: Vec<Misfit>,
    /// There was no time to look at all of them, or there are too many.
    pub is_cut: bool,
}

#[derive(Debug)]
enum Test {
    Unknown,
    Any,
    Limit(Kind, Compare, Operand, Option<Operand>),
    Items(Vec<String>),
    /// The formula that gives the cells of a list.
    Cells {
        formula: String,
        named: bool,
    },
    Formula(String),
}

#[derive(Debug)]
struct Entry {
    info: EntryInfo,
    test: Test,
    hides_hint: bool,
}

/// The rules of a sheet that say what may be typed.
#[derive(Debug)]
pub struct SheetEntries {
    sheet: usize,
    list: Vec<Entry>,
    basis: Basis,
    /// The number of rules, which can be more than are looked at.
    is_too_much: bool,
}

/// Whether a value fits. `None` if it is not known.
type Fits = Option<bool>;

impl SheetEntries {
    /// The rules of a sheet. `before` are those of an earlier state, which need not be read
    /// again if they are still the same.
    pub(crate) fn of(wb: &Workbook, sheet: usize, before: Option<Arc<Self>>) -> Option<Arc<Self>> {
        let basis = Basis::of(wb, sheet, Family::Entries)?;
        if let Some(before) = before {
            if before.sheet == sheet && before.basis.is_same(&basis) {
                return Some(before);
            }
        }
        let xml = crate::keep::sheet_with(wb, sheet, Family::Entries);
        let doc = xml.as_deref().and_then(|xml| Document::parse(xml).ok());
        let nodes = doc
            .as_ref()
            .map_or_else(Vec::new, |doc| xml::entries(doc.root_element()));
        let is_too_much = nodes.len() > xml::MAX_ENTRIES;
        let nodes = nodes.iter().take(xml::MAX_ENTRIES).enumerate();
        Some(Arc::new(Self {
            sheet,
            list: nodes.map(|(id, node)| entry(wb, id, *node)).collect(),
            basis,
            is_too_much,
        }))
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// All rules, in the order of the file.
    pub fn rules(&self) -> impl Iterator<Item = &EntryInfo> {
        self.list.iter().map(|entry| &entry.info)
    }

    fn entry(&self, (row, col): (u32, u32)) -> Option<&Entry> {
        let is_there = |entry: &&Entry| entry.info.areas.iter().any(|a| a.contains(row, col));
        self.list.iter().find(is_there)
    }

    /// The rule of a cell.
    pub fn at(&self, at: (u32, u32)) -> Option<&EntryInfo> {
        self.entry(at).map(|entry| &entry.info)
    }

    /// What is shown beside a cell while it is selected.
    pub fn hint(&self, at: (u32, u32)) -> Option<&Note> {
        let entry = self.entry(at)?;
        let rule = &entry.info.rule;
        (rule.shows_hint && !entry.hides_hint && !rule.hint.is_empty()).then_some(&rule.hint)
    }

    /// Whether a cell has a button that opens its list.
    pub fn has_button(&self, at: (u32, u32)) -> bool {
        self.has_list(at) && self.at(at).is_some_and(|info| info.rule.has_button)
    }

    pub fn has_list(&self, at: (u32, u32)) -> bool {
        let test = self.entry(at).map(|entry| &entry.test);
        matches!(test, Some(Test::Items(_) | Test::Cells { .. }))
    }

    pub(crate) fn touches(&self, areas: &[MergedRange]) -> bool {
        let mut own = self.rules().flat_map(|info| &info.areas);
        own.any(|own| {
            areas
                .iter()
                .any(|a| crate::edit::ranges_intersect(*own, *a))
        })
    }

    /// The items of the list in a cell.
    pub fn list(
        &self,
        wb: &Workbook,
        at: (u32, u32),
        now: Option<NaiveDateTime>,
    ) -> Option<EntryList> {
        let entry = self.entry(at)?;
        let formula = match &entry.test {
            Test::Items(items) => {
                let items = items.iter().map(|text| ListItem {
                    text: text.clone(),
                    value: Picked::Typed,
                });
                return Some(EntryList {
                    items: items.collect(),
                    ..EntryList::default()
                });
            }
            Test::Cells { formula, .. } => formula,
            _ => return None,
        };
        let mut list = EntryList::default();
        let mut shared = Shared::default();
        let grid = Checks::new(wb, &mut shared, now)
            .and_then(|mut checks| checks.grid(self.place(at), &entry.moved(formula, at)?));
        let Some(grid) = grid else {
            list.is_unknown = true;
            return Some(list);
        };
        for (index, value) in grid.cells.iter().enumerate() {
            if value.is_empty() {
                continue;
            }
            if list.items.len() == MAX_LISTED {
                list.more += 1;
                continue;
            }
            let cell = grid.place.and_then(|(sheet, row, col, ..)| {
                let (r, c) = (index / grid.cols, index % grid.cols);
                let cell = wb
                    .sheets
                    .get(sheet)?
                    .get_cell(row + r as u32, col + c as u32)?;
                (cell.value == *value).then_some(cell)
            });
            let style = cell.map_or(0, |cell| cell.style_id);
            let text = wb.format_cell_value(value, style);
            if text.trim().is_empty() {
                continue;
            }
            let code = wb.format_code_for(style).filter(|code| *code != "General");
            list.items.push(ListItem {
                text,
                value: Picked::Of(value.clone(), code.map(Into::into)),
            });
        }
        Some(list)
    }

    fn place(&self, at: (u32, u32)) -> CellCoord {
        (self.sheet, at.0, at.1)
    }

    /// The filled cells in these areas that do not fit, and the empty ones where a rule asks
    /// for a value. Those are looked for in the rows that have something in them. With a
    /// workbook `before`, only the filled cells that are not the same there count.
    pub fn misfits(
        &self,
        wb: &Workbook,
        areas: &[MergedRange],
        now: Option<NaiveDateTime>,
        most: usize,
        before: Option<&Workbook>,
    ) -> Misfits {
        let old = before.and_then(|wb| wb.sheets.get(self.sheet));
        let is_new = |at: (u32, u32), cell: &crate::model::Cell| {
            let old = old.and_then(|page| page.get_cell(at.0, at.1));
            old.is_none_or(|old| old.value != cell.value || old.formula != cell.formula)
        };
        self.matching_entries(wb, areas, now, most, before.is_none(), is_new)
    }

    pub(crate) fn matching_entries(
        &self,
        wb: &Workbook,
        areas: &[MergedRange],
        now: Option<NaiveDateTime>,
        most: usize,
        include_blanks: bool,
        is_new: impl Fn((u32, u32), &crate::model::Cell) -> bool,
    ) -> Misfits {
        let mut found = Misfits {
            is_cut: self.is_too_much,
            ..Misfits::default()
        };
        let Some(page) = wb.sheets.get(self.sheet) else {
            return found;
        };
        let last_row = page.cells.keys().next_back().map(|(row, _)| *row);
        let mut places: Vec<(u32, u32, usize)> = Vec::new();
        let mut seen: HashSet<(u32, u32)> = HashSet::new();
        for (index, entry) in self.list.iter().enumerate() {
            if matches!(entry.test, Test::Unknown | Test::Any) {
                continue;
            }
            for own in &entry.info.areas {
                for area in areas.iter().filter_map(|area| common(*own, *area)) {
                    let mut at = (area.start_row, area.start_col);
                    'rows: while at.0 <= area.end_row {
                        for (&(row, col), cell) in
                            page.cells.scan_range(at..=(area.end_row, area.end_col))
                        {
                            if col < area.start_col {
                                at = (row, area.start_col);
                                continue 'rows;
                            }
                            if col > area.end_col {
                                at = (row + 1, area.start_col);
                                continue 'rows;
                            }
                            if !cell.value.is_empty()
                                && is_new((row, col), &cell)
                                && seen.insert((row, col))
                            {
                                places.push((row, col, index));
                            }
                        }
                        break;
                    }
                    let Some(last_row) =
                        last_row.filter(|_| include_blanks && !entry.info.rule.allows_blank)
                    else {
                        continue;
                    };
                    for row in area.start_row..=area.end_row.min(last_row) {
                        for col in area.start_col..=area.end_col {
                            if found.cells.len() >= most {
                                found.is_cut = true;
                                break;
                            }
                            let is_blank = page
                                .get_cell(row, col)
                                .is_none_or(|cell| cell.value.is_empty());
                            let is_hidden = (page.merged_cells.iter())
                                .any(|m| m.contains(row, col) && !m.is_anchor(row, col));
                            if is_blank && !is_hidden && seen.insert((row, col)) {
                                found.cells.push(entry.misfit(row, col));
                            }
                        }
                    }
                }
            }
        }
        let mut shared = Shared::default();
        let mut left = places.as_slice();
        for _ in 0..ROUNDS {
            let Some(mut checks) = Checks::new(wb, &mut shared, now) else {
                break;
            };
            while let Some((&(row, col, index), rest)) = left.split_first() {
                let entry = &self.list[index];
                let fits = self.fits(entry, (row, col), &mut checks);
                if checks.is_late() || !checks.look() {
                    break;
                }
                left = rest;
                if fits == Some(false) {
                    let misfit = entry.misfit(row, col);
                    if found.cells.len() < most {
                        found.cells.push(misfit);
                        continue;
                    }
                    found.is_cut = true;
                    // An edit is refused for the first value that may not stay.
                    let stops = misfit.severity == Some(Severity::Stop);
                    if include_blanks || stops {
                        found.cells.extend(stops.then_some(misfit));
                        left = &[];
                        break;
                    }
                }
            }
            if left.is_empty() {
                break;
            }
        }
        found.is_cut |= !left.is_empty();
        found.cells.sort_by_key(|cell| (cell.row, cell.col));
        found
    }

    /// Whether the value that a cell has now fits its rule.
    fn fits(&self, entry: &Entry, at: (u32, u32), checks: &mut Checks<'_>) -> Fits {
        let place = self.place(at);
        if checks.is_unknown(place) {
            return None;
        }
        let wb = checks.workbook();
        let cell = wb.sheets[self.sheet].get_cell(at.0, at.1);
        let value = cell.map_or(CellValue::Empty, |cell| cell.value.clone());
        if value.is_empty() {
            return Some(entry.info.rule.allows_blank);
        }
        match &entry.test {
            Test::Unknown => None,
            Test::Any => Some(true),
            Test::Formula(formula) => match checks.value(place, &entry.moved(formula, at)?)? {
                CellValue::Number(n) => Some(n != 0.),
                CellValue::Bool(is) => Some(is),
                // As long as there is an error, nobody knows.
                _ => None,
            },
            Test::Items(items) => {
                let text = value.to_plain_string();
                Some(items.iter().any(|item| {
                    *item == text.trim() || {
                        let item = typed(wb, 0, item).0;
                        !matches!(item, CellValue::Text(_)) && holds(&value, BinaryOp::Eq, &item)
                    }
                }))
            }
            Test::Cells { formula, named } => {
                let grid = checks.grid(place, &entry.moved(formula, at)?)?;
                if *named
                    && entry.info.rule.allows_blank
                    && grid.cells.iter().any(CellValue::is_empty)
                {
                    tracing::trace!("named validation source contains a blank");
                    return Some(true);
                }
                let text = value.to_plain_string().to_lowercase();
                for item in grid.cells.iter().filter(|item| !item.is_empty()) {
                    if !checks.look() {
                        return None;
                    }
                    let is_same = match (&value, item) {
                        (CellValue::Number(_), CellValue::Number(_)) => {
                            holds(&value, BinaryOp::Eq, item)
                        }
                        _ => item.to_plain_string().to_lowercase() == text,
                    };
                    if is_same {
                        return Some(true);
                    }
                }
                Some(false)
            }
            Test::Limit(kind, compare, low, high) => {
                let mut limit = |operand: &Operand| match operand {
                    Operand::Fixed(value) => Some(value.clone()),
                    Operand::Formula(formula) => checks.value(place, &entry.moved(formula, at)?),
                };
                let low = limit(low)?;
                let high = match high {
                    Some(high) => limit(high)?,
                    None => CellValue::Number(0.),
                };
                let is_blank = low.is_empty() || high.is_empty();
                if is_blank && entry.info.rule.allows_blank {
                    return Some(true);
                }
                let is_known =
                    |limit: &CellValue| limit.is_empty() || matches!(limit, CellValue::Number(_));
                if !is_known(&low) || !is_known(&high) {
                    return None;
                }
                let number = match (kind, &value) {
                    (Kind::Length, CellValue::Error(_)) => return Some(false),
                    (Kind::Length, value) => value.to_plain_string().encode_utf16().count() as f64,
                    (Kind::Whole, CellValue::Number(n)) if n.fract() != 0. => return Some(false),
                    (_, CellValue::Number(n)) => *n,
                    _ => return Some(false),
                };
                let number = CellValue::Number(number);
                let is = |op, limit: &CellValue| holds(&number, op, limit);
                let is_inside = is(BinaryOp::Gte, &low) && is(BinaryOp::Lte, &high);
                Some(match compare {
                    Compare::Between => is_inside,
                    Compare::NotBetween => !is_inside,
                    Compare::Equal => is(BinaryOp::Eq, &low),
                    Compare::NotEqual => is(BinaryOp::Neq, &low),
                    Compare::Greater => is(BinaryOp::Gt, &low),
                    Compare::Less => is(BinaryOp::Lt, &low),
                    Compare::GreaterOrEqual => is(BinaryOp::Gte, &low),
                    Compare::LessOrEqual => is(BinaryOp::Lte, &low),
                })
            }
        }
    }
}

impl Entry {
    /// A formula of the rule as it is for another cell. `None` if nobody knows for which cell
    /// it is written.
    fn moved(&self, formula: &str, at: (u32, u32)) -> Option<String> {
        match self.info.anchor {
            Some(anchor) => Some(relative(formula, anchor, at)),
            None => relative(formula, (0, 0), (1, 1))
                .eq_ignore_ascii_case(formula)
                .then(|| formula.to_owned()),
        }
    }

    fn misfit(&self, row: u32, col: u32) -> Misfit {
        let rule = &self.info.rule;
        Misfit {
            row,
            col,
            severity: rule.shows_error.then_some(rule.severity),
        }
    }
}

fn entry(wb: &Workbook, id: usize, node: Node<'_, '_>) -> Entry {
    let rule = xml::read(wb, node);
    let one = || xml::formula(node, "formula1");
    let operand = |formula: Option<String>| formula.map(|formula| Operand::read(&formula));
    let test = match &rule.test {
        EntryTest::Any => Some(Test::Any),
        EntryTest::Other => None,
        EntryTest::Limit(kind, compare, ..) => operand(one()).map(|low| {
            let high = operand(xml::formula(node, "formula2"));
            let high = high.filter(|_| compare.needs_two());
            Test::Limit(*kind, *compare, low, high)
        }),
        EntryTest::List(ListSource::Items(items)) => Some(Test::Items(items.clone())),
        EntryTest::List(ListSource::Cells(_)) => one().map(|formula| {
            let named = matches!(
                wb.parse_formula(&formula, 32),
                Ok(crate::formula::ast::Expr::Name(_))
            );
            Test::Cells { formula, named }
        }),
        EntryTest::Formula(_) => one().map(Test::Formula),
    };
    let areas = xml::areas_of(node);
    Entry {
        test: test.unwrap_or(Test::Unknown),
        hides_hint: xml::hides_hints(node),
        info: EntryInfo {
            id,
            anchor: crate::keep::anchor(&areas),
            areas,
            rule,
        },
    }
}

fn common(a: MergedRange, b: MergedRange) -> Option<MergedRange> {
    crate::edit::ranges_intersect(a, b).then(|| MergedRange {
        start_row: a.start_row.max(b.start_row),
        start_col: a.start_col.max(b.start_col),
        end_row: a.end_row.min(b.end_row),
        end_col: a.end_col.min(b.end_col),
    })
}

/// Whether the formulas of a rule count from its first cell.
pub(crate) fn depends_on_place(rule: &EntryRule) -> bool {
    let is_relative = |typed: &String| {
        let formula = typed.trim_start().strip_prefix('=');
        formula.is_some_and(|f| !relative(f, (0, 0), (1, 1)).eq_ignore_ascii_case(f))
    };
    match &rule.test {
        EntryTest::Limit(_, _, one, two) => is_relative(one) || is_relative(two),
        EntryTest::List(ListSource::Cells(typed)) | EntryTest::Formula(typed) => is_relative(typed),
        _ => false,
    }
}

/// The same rule for another first cell. `None` if a formula would leave the sheet.
pub(crate) fn moved(rule: &EntryRule, from: (u32, u32), to: (u32, u32)) -> Option<EntryRule> {
    let moved = |typed: &String| {
        let Some(formula) = typed.trim_start().strip_prefix('=') else {
            return Some(typed.clone());
        };
        let new = relative(formula, from, to);
        let lost = |text: &str| text.matches("#REF!").count();
        (lost(&new) == lost(formula)).then(|| format!("={new}"))
    };
    let test = match &rule.test {
        EntryTest::Limit(kind, compare, one, two) => {
            EntryTest::Limit(*kind, *compare, moved(one)?, moved(two)?)
        }
        EntryTest::List(ListSource::Cells(typed)) => {
            EntryTest::List(ListSource::Cells(moved(typed)?))
        }
        EntryTest::Formula(typed) => EntryTest::Formula(moved(typed)?),
        test => test.clone(),
    };
    Some(EntryRule {
        test,
        ..rule.clone()
    })
}

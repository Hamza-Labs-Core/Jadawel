// SPDX-License-Identifier: MPL-2.0
//! A rule on its way through many inserted and deleted rows and columns.
//!
//! Most of them are in front of or behind everything that a rule is about. Then only
//! numbers change, so the formulas are read once and written once, not for every step.
use std::cell::{Cell, RefCell};

use super::steps::{anchor, spans_sheets, Rule, Step};
use crate::edit::{map_references, same_name, Moved};
use crate::model::{MergedRange, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};

/// The rows or the columns that something takes up.
#[derive(Debug, Clone, Copy)]
struct Span {
    low: i64,
    high: i64,
    limit: i64,
    /// All rows or columns of a sheet. That does not change.
    whole: bool,
    moved: i64,
}

impl Span {
    /// Rows or columns `low..=high` for the first cell of a rule, and up to `further` for
    /// its last one.
    fn new(low: u32, high: u32, further: u32, limit: u32) -> Self {
        Self {
            low: i64::from(low),
            high: i64::from(high) + i64::from(further),
            limit: i64::from(limit),
            whole: low == 0 && high == limit - 1,
            moved: 0,
        }
    }

    fn fits(&self) -> bool {
        self.whole || self.high < self.limit
    }

    /// How far it goes, if all of it goes the same way.
    fn way(&self, at: u32, delta: i64) -> Option<i64> {
        let at = i64::from(at);
        if self.whole || self.high < at {
            return Some(0);
        }
        let behind = self.low >= at - delta.min(0);
        (behind && self.high + delta < self.limit).then_some(delta)
    }

    fn shift(&mut self, distance: i64) {
        self.low += distance;
        self.high += distance;
        self.moved += distance;
    }
}

/// The cells of a rule, or all cells that they look at with one reference.
#[derive(Debug, Clone)]
struct Block {
    /// `None` for the sheet of the rule.
    sheet: Option<String>,
    rows: Span,
    cols: Span,
}

impl Block {
    fn at(&self, r: MergedRange) -> MergedRange {
        let to = |i: u32, span: &Span| (i64::from(i) + span.moved) as u32;
        MergedRange {
            start_row: to(r.start_row, &self.rows),
            start_col: to(r.start_col, &self.cols),
            end_row: to(r.end_row, &self.rows),
            end_col: to(r.end_col, &self.cols),
        }
    }
}

/// A rule as it was read, and how far its cells and references went since.
#[derive(Debug, Clone)]
pub(super) struct Carried {
    rule: Rule,
    home: String,
    cells: Block,
    /// In the order in which the formulas have them.
    references: Vec<Block>,
}

impl Carried {
    /// Gives the rule back if only a closer look can follow it.
    pub fn new(home: &str, rule: Rule) -> Result<Self, Rule> {
        let Some(from) = anchor(&rule.areas) else {
            return Err(rule);
        };
        if rule.formulas.iter().any(|f| spans_sheets(f)) {
            return Err(rule);
        }
        let last = |end: fn(&MergedRange) -> u32| rule.areas.iter().map(end).max().unwrap_or(0);
        let last = (last(|r| r.end_row), last(|r| r.end_col));
        let further = (last.0 - from.0, last.1 - from.1);
        let mut cells = Block {
            sheet: None,
            rows: Span::new(from.0, last.0, 0, MAX_EXCEL_ROWS),
            cols: Span::new(from.1, last.1, 0, MAX_EXCEL_COLS),
        };
        // Areas that only reach both ends together can still be pushed apart.
        let whole = |r: &MergedRange| (r.start_row, r.end_row) == (0, MAX_EXCEL_ROWS - 1);
        cells.rows.whole = rule.areas.iter().all(whole);
        let whole = |r: &MergedRange| (r.start_col, r.end_col) == (0, MAX_EXCEL_COLS - 1);
        cells.cols.whole = rule.areas.iter().all(whole);
        let found = RefCell::new(Vec::new());
        for formula in &rule.formulas {
            map_references(formula, [home, home], home, &|sheet, r| {
                found.borrow_mut().push(Block {
                    sheet: (!same_name(sheet, home)).then(|| sheet.to_owned()),
                    rows: Span::new(r.start_row, r.end_row, further.0, MAX_EXCEL_ROWS),
                    cols: Span::new(r.start_col, r.end_col, further.1, MAX_EXCEL_COLS),
                });
                Moved::Stays(r)
            });
        }
        let references = found.into_inner();
        if !references.iter().all(|b| b.rows.fits() && b.cols.fits()) {
            return Err(rule);
        }
        Ok(Self {
            rule,
            home: home.to_owned(),
            cells,
            references,
        })
    }

    /// Go along with a step. `false`, and nothing changes, if it takes a closer look.
    pub fn follow(&mut self, step: &Step) -> bool {
        let Step::Shift {
            sheet,
            at,
            delta,
            rows,
        } = step
        else {
            return false;
        };
        let at_home = same_name(sheet, &self.home);
        let goes = |block: &Block| match &block.sheet {
            None => at_home,
            Some(other) => same_name(sheet, other),
        };
        let way = |block: &Block| match goes(block) {
            true => match rows {
                true => block.rows.way(*at, *delta),
                false => block.cols.way(*at, *delta),
            },
            false => Some(0),
        };
        let blocks = || std::iter::once(&self.cells).chain(&self.references);
        if blocks().any(|block| way(block).is_none()) {
            return false;
        }
        for block in std::iter::once(&mut self.cells).chain(&mut self.references) {
            let distance = way(block).unwrap_or(0);
            match rows {
                true => block.rows.shift(distance),
                false => block.cols.shift(distance),
            }
        }
        true
    }

    /// The rule as it is now.
    pub fn finish(self) -> Rule {
        let home = self.home.as_str();
        let next = Cell::new(0);
        let formula = |text: &String| {
            map_references(text, [home, home], home, &|_, range| {
                let index = next.replace(next.get() + 1);
                Moved::Stays(self.references[index].at(range))
            })
        };
        Rule {
            areas: self.rule.areas.iter().map(|r| self.cells.at(*r)).collect(),
            formulas: self.rule.formulas.iter().map(formula).collect(),
        }
    }
}

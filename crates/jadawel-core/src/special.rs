// SPDX-License-Identifier: MPL-2.0
//! Go to special: all cells of one kind, as areas to select.
use crate::edit::ranges_intersect;
use crate::model::{Cell, CellValue, MergedRange, Sheet};

/// More areas than this are not selected together. Every command goes through all of them.
const MAX_AREAS: usize = 5000;

/// A kind of cells to select.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Special {
    /// Nothing is in them, up to the last filled row and column.
    Blanks,
    /// Typed, and not the result of a formula.
    Constants,
    Formulas,
    Errors,
    /// All cells that are not in a hidden row or column.
    Visible,
}

/// Why no cells are selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoSpecial {
    /// There are none.
    Missing,
    /// They are in too many places.
    TooMany,
}

type Lines = (u32, u32);

/// The cells of this kind that are in one of these areas. Hidden rows and columns are left
/// out, so that nobody changes cells that they do not see.
pub fn special_cells(
    sheet: &Sheet,
    within: &[MergedRange],
    kind: Special,
) -> Result<Vec<MergedRange>, NoSpecial> {
    let mut found = Vec::new();
    let filled = filled(sheet);
    // Looked up once, because there can be thousands of areas.
    let (hidden_rows, hidden_cols) = (hidden_rows(sheet), hidden_cols(sheet));
    let results = |cell: &Cell| cell.array_range.filter(|_| cell.formula.is_some());
    let arrays = Ranges::new(sheet.cells.busy().filter_map(|(_, cell)| results(cell)));
    let merges = Ranges::new(sheet.merged_cells.iter().copied());
    for area in within {
        let mut area = *area;
        if kind != Special::Visible {
            let Some((row, col)) = filled else {
                return Err(NoSpecial::Missing);
            };
            if area.start_row > row || area.start_col > col {
                continue;
            }
            (area.end_row, area.end_col) = (area.end_row.min(row), area.end_col.min(col));
        }
        let rows = without((area.start_row, area.end_row), &hidden_rows);
        let cols = without((area.start_col, area.end_col), &hidden_cols);
        if kind == Special::Visible {
            if found.len() + rows.len() * cols.len() > MAX_AREAS {
                return Err(NoSpecial::TooMany);
            }
            for (start_row, end_row) in rows {
                found.extend(cols.iter().map(|&(start_col, end_col)| MergedRange {
                    start_row,
                    start_col,
                    end_row,
                    end_col,
                }));
            }
        } else {
            let ranges = (&arrays, &merges);
            search(sheet, area, (&rows, &cols), ranges, kind, &mut found)?;
        }
    }
    found.sort_by_key(|a| (a.start_row, a.start_col));
    found.dedup();
    match found.is_empty() {
        true => Err(NoSpecial::Missing),
        false => Ok(found),
    }
}

/// Workbook metadata can cover empty cells far beyond the last value.
#[derive(Clone, Copy, Debug)]
pub enum SpecialMetadata {
    Comments,
    ConditionalFormats,
    DataValidation,
}

impl crate::EditSession {
    pub fn metadata_cells(
        &mut self,
        index: usize,
        within: &[MergedRange],
        kind: SpecialMetadata,
    ) -> Result<Vec<MergedRange>, NoSpecial> {
        let book = self.workbook();
        let sheet = book.sheets.get(index).ok_or(NoSpecial::Missing)?;
        let ranges = match kind {
            SpecialMetadata::Comments => book
                .annotations(sheet)
                .keys()
                .map(|&(r, c)| MergedRange::clamped(r, c, r, c))
                .collect(),
            SpecialMetadata::ConditionalFormats => self
                .format_rules(index)
                .into_iter()
                .flat_map(|rule| rule.areas)
                .collect(),
            SpecialMetadata::DataValidation => self
                .entry_rules(index)
                .iter()
                .flat_map(|rules| rules.rules())
                .flat_map(|rule| rule.areas.iter().copied())
                .collect(),
        };
        let clipped = intersections(within, ranges)?;
        special_cells(&self.workbook().sheets[index], &clipped, Special::Visible)
    }
}

// Overlapping rules must not cause an edit to be applied twice.
fn intersections(
    within: &[MergedRange],
    ranges: Vec<MergedRange>,
) -> Result<Vec<MergedRange>, NoSpecial> {
    let ranges = Ranges::new(ranges.into_iter());
    let mut found = Vec::new();
    for &area in within {
        for r in ranges.within(area) {
            let part = MergedRange::clamped(
                area.start_row.max(r.start_row),
                area.start_col.max(r.start_col),
                area.end_row.min(r.end_row),
                area.end_col.min(r.end_col),
            );
            let mut parts = vec![part];
            for hole in found.iter().filter(|&&other| ranges_intersect(part, other)) {
                parts = crate::keep::all_without(&parts, std::slice::from_ref(hole));
                if parts.is_empty() {
                    break;
                }
            }
            found.extend(parts);
            if found.len() > MAX_AREAS {
                return Err(NoSpecial::TooMany);
            }
        }
    }
    Ok(found)
}

fn is_filled(cell: &Cell) -> bool {
    !cell.value.is_empty() || cell.formula.is_some()
}

/// The last row and the last column with something in them.
fn filled(sheet: &Sheet) -> Option<(u32, u32)> {
    let cells = sheet.cells.iter().filter(|(_, cell)| is_filled(cell));
    cells.fold(None, |last, (&(row, col), _)| {
        let (r, c) = last.unwrap_or((0, 0));
        Some((row.max(r), col.max(c)))
    })
}

fn hidden_rows(sheet: &Sheet) -> Vec<Lines> {
    let rows = sheet.rows.iter().filter(|(_, row)| row.hidden);
    let rows = rows.map(|(&r, _)| (r, r));
    joined(
        rows.chain(sheet.hidden_row_ranges.iter().copied())
            .collect(),
    )
}

fn hidden_cols(sheet: &Sheet) -> Vec<Lines> {
    let cols = sheet.columns.iter().filter(|(_, col)| col.hidden);
    joined(cols.map(|(&c, _)| (c, c)).collect())
}

/// What is left of these lines without the others, which are in order.
fn without((first, last): Lines, gone: &[Lines]) -> Vec<Lines> {
    let (mut left, mut next) = (Vec::new(), first);
    let start = gone.partition_point(|lines| lines.1 < first);
    for &(from, to) in &gone[start..] {
        if from > last {
            break;
        }
        if from > next {
            left.push((next, from - 1));
        }
        next = next.max(to.saturating_add(1));
    }
    if next <= last {
        left.push((next, last));
    }
    left
}

/// The parts of these lines that are among the others too. Both are in order.
fn among(lines: &[Lines], others: &[Lines]) -> Vec<Lines> {
    let mut both = Vec::new();
    let mut first = 0;
    for &(from, to) in lines {
        while others.get(first).is_some_and(|other| other.1 < from) {
            first += 1;
        }
        let near = others[first..].iter().take_while(|other| other.0 <= to);
        both.extend(near.map(|other| (from.max(other.0), to.min(other.1))));
    }
    both
}

/// The same lines, in order and in as few parts as possible.
fn joined(mut lines: Vec<Lines>) -> Vec<Lines> {
    lines.sort_unstable();
    lines.dedup_by(|next, line| {
        let joins = next.0 <= line.1.saturating_add(1);
        if joins {
            line.1 = line.1.max(next.1);
        }
        joins
    });
    lines
}

/// Ranges of the whole sheet. Those in one area are found without going through all.
struct Ranges {
    /// In the order of their first rows.
    all: Vec<MergedRange>,
    /// For each of them the last row of it and of all before it.
    ends: Vec<u32>,
}

impl Ranges {
    fn new(ranges: impl Iterator<Item = MergedRange>) -> Self {
        let mut all: Vec<_> = ranges.collect();
        all.sort_by_key(|range| range.start_row);
        let ends = all.iter().scan(0, |last, range| {
            *last = range.end_row.max(*last);
            Some(*last)
        });
        let ends = ends.collect();
        Self { all, ends }
    }

    fn within(&self, area: MergedRange) -> impl Iterator<Item = MergedRange> + '_ {
        let first = self.ends.partition_point(|&end| end < area.start_row);
        let last = self.all.partition_point(|r| r.start_row <= area.end_row);
        let near = self.all.get(first..last).unwrap_or_default();
        near.iter()
            .copied()
            .filter(move |range| ranges_intersect(*range, area))
    }
}

/// Ranges that are gone through row by row.
struct ByRow {
    all: std::iter::Peekable<std::vec::IntoIter<MergedRange>>,
    now: Vec<MergedRange>,
}

impl ByRow {
    fn new(ranges: &Ranges, area: MergedRange) -> Self {
        let all: Vec<_> = ranges.within(area).collect();
        Self {
            all: all.into_iter().peekable(),
            now: Vec::new(),
        }
    }

    /// The columns of those in this row. Each call is for a later row.
    fn cols(&mut self, row: u32) -> Vec<Lines> {
        while let Some(range) = self.all.next_if(|range| range.start_row <= row) {
            self.now.push(range);
        }
        self.now.retain(|range| range.end_row >= row);
        let cols = self
            .now
            .iter()
            .map(|range| (range.start_col, range.end_col));
        joined(cols.collect())
    }
}

fn search(
    sheet: &Sheet,
    area: MergedRange,
    (rows, cols): (&[Lines], &[Lines]),
    (arrays, merges): (&Ranges, &Ranges),
    kind: Special,
    found: &mut Vec<MergedRange>,
) -> Result<(), NoSpecial> {
    let mut arrays = ByRow::new(arrays, area);
    let mut merged_in = ByRow::new(merges, area);
    let is_kind = |cell: &Cell, is_result: bool| {
        let is_formula = is_result || cell.formula.is_some();
        match kind {
            Special::Constants => !is_formula && !cell.value.is_empty(),
            Special::Formulas => is_formula,
            Special::Errors => matches!(cell.value, CellValue::Error(_)),
            // What is taken from the row.
            Special::Blanks => is_formula || !cell.value.is_empty(),
            Special::Visible => true,
        }
    };
    // The areas that go on in the next row, by their first column.
    let mut open: Vec<MergedRange> = Vec::new();
    for row in rows.iter().flat_map(|&(first, last)| first..=last) {
        let results = arrays.cols(row);
        let merged = merged_in.cols(row);
        let is_in = |lines: &[Lines], col: u32| {
            let at = lines.partition_point(|line| line.1 < col);
            lines.get(at).is_some_and(|line| line.0 <= col)
        };
        let cells = (sheet.cells).range((row, area.start_col)..=(row, area.end_col));
        let cells = cells.filter(|(&(_, col), cell)| is_kind(cell, is_in(&results, col)));
        let mut lines: Vec<Lines> = cells.map(|(&(_, col), _)| (col, col)).collect();
        // Not all results of a formula have a cell of their own.
        if matches!(kind, Special::Formulas | Special::Blanks) {
            lines.extend(&results);
        }
        let mut lines = joined(lines);
        if kind == Special::Blanks {
            lines = without((area.start_col, area.end_col), &lines);
        }
        // Merged cells are looked at as a whole, below.
        if !merged.is_empty() {
            let rest = without((area.start_col, area.end_col), &merged);
            lines = among(&lines, &rest);
        }
        let lines = among(&lines, cols);

        let mut next = Vec::with_capacity(lines.len());
        for (start_col, end_col) in lines {
            let above = open
                .binary_search_by_key(&start_col, |a| a.start_col)
                .ok()
                .filter(|&at| open[at].end_col == end_col && open[at].end_row + 1 == row);
            next.push(match above {
                Some(at) => MergedRange {
                    end_row: row,
                    ..open[at]
                },
                None => MergedRange {
                    start_row: row,
                    start_col,
                    end_row: row,
                    end_col,
                },
            });
        }
        // Both are in order, and one that goes on starts in the same cell.
        let first = |a: &MergedRange| (a.start_col, a.start_row);
        let goes_on = |a: &MergedRange| {
            let at = next.binary_search_by_key(&a.start_col, |n| n.start_col);
            at.is_ok_and(|at| first(&next[at]) == first(a))
        };
        found.extend(open.iter().filter(|a| !goes_on(a)));
        open = next;
        if found.len() + open.len() > MAX_AREAS {
            return Err(NoSpecial::TooMany);
        }
    }
    found.append(&mut open);

    for merge in merges.within(area) {
        let (row, col) = (merge.start_row, merge.start_col);
        let is_shown =
            |lines: &[Lines], line: u32| lines.iter().any(|l| l.0 <= line && line <= l.1);
        if !is_shown(rows, row) || !is_shown(cols, col) {
            continue;
        }
        // One that holds no cell is blank.
        let cell = sheet.get_cell(row, col);
        let is_it = cell.is_some_and(|cell| is_kind(cell, false));
        if is_it != (kind == Special::Blanks) {
            found.push(merge);
        }
    }
    match found.len() > MAX_AREAS {
        true => Err(NoSpecial::TooMany),
        false => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EditSession;

    const ALL: MergedRange = MergedRange {
        start_row: 0,
        start_col: 0,
        end_row: crate::model::MAX_EXCEL_ROWS - 1,
        end_col: crate::model::MAX_EXCEL_COLS - 1,
    };

    fn area(r1: u32, c1: u32, r2: u32, c2: u32) -> MergedRange {
        MergedRange::clamped(r1, c1, r2, c2)
    }

    /// ```text
    ///    A   B      C
    /// 1  1   =A1    x
    /// 2  2          #N/A
    /// 3             =1/0
    /// 4  4   =A4    y
    /// ```
    fn book() -> EditSession {
        let mut s = EditSession::new_blank(false);
        for (row, col, text) in [
            (0, 0, "1"),
            (0, 1, "=A1"),
            (0, 2, "x"),
            (1, 0, "2"),
            (1, 2, "#N/A"),
            (2, 2, "=1/0"),
            (3, 0, "4"),
            (3, 1, "=A4"),
            (3, 2, "y"),
        ] {
            s.set_cell_input(0, row, col, text).unwrap();
        }
        s
    }

    fn found(s: &EditSession, kind: Special) -> Result<Vec<MergedRange>, NoSpecial> {
        special_cells(&s.workbook().sheets[0], &[ALL], kind)
    }

    #[test]
    fn overlapping_rules_select_each_visible_cell_once() {
        let scope = [area(1, 1, 4, 4), area(7, 7, 8, 8)];
        let rules = vec![area(0, 0, 2, 2), area(1, 1, 3, 3), area(7, 8, 9, 10)];
        let parts = intersections(&scope, rules).unwrap();
        let mut selected = std::collections::BTreeSet::new();
        for part in parts {
            for row in part.start_row..=part.end_row {
                for col in part.start_col..=part.end_col {
                    assert!(selected.insert((row, col)));
                }
            }
        }
        assert_eq!(selected.len(), 11);
        assert!(selected.contains(&(8, 8)));
        assert!(!selected.contains(&(0, 0)));
    }

    #[test]
    fn rules_outside_the_data_do_not_change_the_workbook() {
        use crate::rules::{RuleSpec, RuleTest};
        use crate::validation::{EntryRule, EntryTest, ListSource};
        let mut s = book();
        let target = area(22, 3, 26, 3);
        let format = RuleSpec {
            test: RuleTest::Formula("=TRUE".into()),
            format: crate::table::DxfStyle {
                bold: Some(true),
                ..Default::default()
            },
            stop: false,
        };
        s.add_format_rule(0, &[target], &format).unwrap();
        let entry = EntryRule {
            test: EntryTest::List(ListSource::Items(vec!["one".into(), "two".into()])),
            ..Default::default()
        };
        s.add_entry_rule(0, &[target], &entry).unwrap();
        let revision = s.revision();
        for kind in [
            SpecialMetadata::ConditionalFormats,
            SpecialMetadata::DataValidation,
        ] {
            assert_eq!(s.metadata_cells(0, &[ALL], kind), Ok(vec![target]));
            assert_eq!(
                s.metadata_cells(0, &[area(25, 0, 30, 5)], kind),
                Ok(vec![area(25, 3, 26, 3)])
            );
            assert_eq!(
                s.metadata_cells(0, &[area(0, 0, 1, 1)], kind),
                Err(NoSpecial::Missing)
            );
        }
        assert_eq!(s.revision(), revision);
    }

    #[test]
    fn each_kind_of_cells_is_found() {
        let s = book();
        let blanks = vec![area(1, 1, 1, 1), area(2, 0, 2, 1)];
        assert_eq!(found(&s, Special::Blanks), Ok(blanks));
        let constants = vec![
            area(0, 0, 1, 0),
            area(0, 2, 1, 2),
            area(3, 0, 3, 0),
            area(3, 2, 3, 2),
        ];
        assert_eq!(found(&s, Special::Constants), Ok(constants));
        let formulas = vec![area(0, 1, 0, 1), area(2, 2, 2, 2), area(3, 1, 3, 1)];
        assert_eq!(found(&s, Special::Formulas), Ok(formulas));
        assert_eq!(found(&s, Special::Errors), Ok(vec![area(1, 2, 2, 2)]));
        assert_eq!(found(&s, Special::Visible), Ok(vec![ALL]));

        // Only in the selected cells.
        let sheet = &s.workbook().sheets[0];
        let within = [area(2, 0, 90, 0), area(0, 1, 1, 1)];
        let blanks = special_cells(sheet, &within, Special::Blanks);
        assert_eq!(blanks, Ok(vec![area(1, 1, 1, 1), area(2, 0, 2, 0)]));
        let none = special_cells(sheet, &[area(0, 0, 3, 0)], Special::Errors);
        assert_eq!(none, Err(NoSpecial::Missing));
        let below = special_cells(sheet, &[area(50, 0, 60, 9)], Special::Blanks);
        assert_eq!(below, Err(NoSpecial::Missing));
        let empty = EditSession::new_blank(false);
        assert_eq!(found(&empty, Special::Blanks), Err(NoSpecial::Missing));
    }

    #[test]
    fn hidden_rows_and_columns_are_left_out() {
        let mut s = book();
        s.hide_rows(0, 1..=2).unwrap();
        s.hide_cols(0, 1..=1).unwrap();
        assert_eq!(found(&s, Special::Blanks), Err(NoSpecial::Missing));
        assert_eq!(found(&s, Special::Errors), Err(NoSpecial::Missing));
        let sheet = &s.workbook().sheets[0];
        let visible = special_cells(sheet, &[area(0, 0, 3, 2)], Special::Visible);
        let corners = [(0, 0), (0, 2), (3, 0), (3, 2)];
        let corners = corners.map(|(r, c)| area(r, c, r, c)).to_vec();
        assert_eq!(visible, Ok(corners.clone()));
        // Rows on both sides of hidden ones are not one area.
        assert_eq!(found(&s, Special::Constants), Ok(corners));
    }

    #[test]
    fn merged_cells_and_results_are_taken_as_they_look() {
        let mut s = EditSession::new_blank(false);
        s.set_cell_input(0, 0, 0, "x").unwrap();
        s.set_cell_input(0, 5, 5, "y").unwrap();
        s.set_cell_input(0, 4, 0, "=SEQUENCE(2,2)").unwrap();
        s.merge_cells(0, 0, 0, 1, 1).unwrap();
        s.merge_cells(0, 2, 0, 3, 5).unwrap();
        let constants = vec![area(0, 0, 1, 1), area(5, 5, 5, 5)];
        assert_eq!(found(&s, Special::Constants), Ok(constants));
        assert_eq!(found(&s, Special::Formulas), Ok(vec![area(4, 0, 5, 1)]));
        let blanks = vec![
            area(0, 2, 1, 5),
            area(2, 0, 3, 5),
            area(4, 2, 4, 5),
            area(5, 2, 5, 4),
        ];
        assert_eq!(found(&s, Special::Blanks), Ok(blanks));
    }

    #[test]
    fn too_many_places_are_refused() {
        let mut wb = EditSession::new_blank(false).workbook().clone();
        for row in 0..=MAX_AREAS as u32 {
            let cell = Cell {
                value: CellValue::Number(1.0),
                ..Cell::default()
            };
            wb.sheets[0].set_cell(row * 2, 0, cell);
        }
        let s = EditSession::from_workbook(wb);
        assert_eq!(found(&s, Special::Constants), Err(NoSpecial::TooMany));
        assert_eq!(found(&s, Special::Blanks).unwrap().len(), MAX_AREAS);
    }
}

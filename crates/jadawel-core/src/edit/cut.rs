// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::keep::Step;
use crate::model::Cell;

/// Shown when cells that a filter hides would be moved or written over.
pub const MOVE_FILTER_MESSAGE: &str = "Clear the filter before moving cells across its rows.";
/// Shown when the headers or totals of a table, or the headers of a filter, would move.
pub const MOVE_HEADER_MESSAGE: &str =
    "The headers and totals of a table or filter cannot be moved or replaced.";
/// Shown when the cut cells reach past the last row or column.
pub const MOVE_SPACE_MESSAGE: &str = "The cut cells do not fit here.";

/// Cut cells on their way to another place.
pub(crate) struct Move<'a> {
    pub(crate) from: &'a str,
    pub(crate) to: &'a str,
    pub(crate) source: MergedRange,
    pub(crate) target: MergedRange,
    /// The cells go down by one row, to the end of the sheet, to make room for a new one.
    /// References change as they do when cells are inserted.
    pub(crate) makes_room: bool,
}

pub(crate) fn same_name(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

pub(crate) fn holds(outer: MergedRange, inner: MergedRange) -> bool {
    outer.contains(inner.start_row, inner.start_col) && outer.contains(inner.end_row, inner.end_col)
}

fn refuse<T>(message: &str) -> Result<T> {
    Err(JadawelError::MalformedContent(message.into()))
}

/// Where a reference points once the cells have moved.
pub(crate) enum Moved {
    Stays(MergedRange),
    Follows(MergedRange),
    /// Other cells took the place of all that it pointed to.
    Lost,
}

impl Move<'_> {
    fn within_sheet(&self) -> bool {
        same_name(self.from, self.to)
    }

    pub(crate) fn shifted(&self, r: MergedRange) -> MergedRange {
        let row = |row: u32| row - self.source.start_row + self.target.start_row;
        let col = |col: u32| col - self.source.start_col + self.target.start_col;
        MergedRange {
            start_row: row(r.start_row),
            start_col: col(r.start_col),
            end_row: row(r.end_row),
            end_col: col(r.end_col),
        }
    }

    pub(crate) fn range(&self, sheet: &str, range: MergedRange) -> Moved {
        let at_source = same_name(sheet, self.from);
        if self.makes_room {
            return if at_source {
                self.room_in(range).map_or(Moved::Lost, Moved::Stays)
            } else {
                Moved::Stays(range)
            };
        }
        if at_source && holds(self.source, range) {
            return Moved::Follows(self.shifted(range));
        }
        if same_name(sheet, self.to) && holds(self.target, range) {
            return Moved::Lost;
        }
        Moved::Stays(if at_source { self.edge(range) } else { range })
    }

    /// Where a range is after cells were inserted. One that also has other columns stays.
    /// `None` if it was the last row.
    pub(crate) fn room_in(&self, mut r: MergedRange) -> Option<MergedRange> {
        let at = self.source.start_row;
        let is_whole = (r.start_row, r.end_row) == (0, MAX_EXCEL_ROWS - 1);
        let is_inside = r.start_col >= self.source.start_col && r.end_col <= self.source.end_col;
        if is_whole || !is_inside {
            return Some(r);
        }
        if r.start_row >= at {
            r.start_row += 1;
        }
        if r.end_row >= at {
            r.end_row = (r.end_row + 1).min(MAX_EXCEL_ROWS - 1);
        }
        (r.start_row < MAX_EXCEL_ROWS).then_some(r)
    }

    /// A range that loses a whole edge, as in Excel: it grows with an edge that moves
    /// further out, and gives up one that goes to another sheet.
    fn edge(&self, mut r: MergedRange) -> MergedRange {
        let (s, t) = (self.source, self.target);
        let all_cols = s.start_col <= r.start_col && s.end_col >= r.end_col;
        let all_rows = s.start_row <= r.start_row && s.end_row >= r.end_row;
        if !ranges_intersect(s, r) || !(all_cols || all_rows) {
            return r;
        }
        let first =
            (all_cols && s.start_row <= r.start_row) || (all_rows && s.start_col <= r.start_col);
        let last = (all_cols && s.end_row >= r.end_row) || (all_rows && s.end_col >= r.end_col);
        if !self.within_sheet() {
            match (all_cols, first, last) {
                (true, true, _) => r.start_row = s.end_row + 1,
                (true, _, true) => r.end_row = s.start_row - 1,
                (false, true, _) => r.start_col = s.end_col + 1,
                (false, _, true) => r.end_col = s.start_col - 1,
                _ => {}
            }
            return r;
        }
        let moved = self.shifted(MergedRange {
            start_row: r.start_row.max(s.start_row),
            start_col: r.start_col.max(s.start_col),
            end_row: r.end_row.min(s.end_row),
            end_col: r.end_col.min(s.end_col),
        });
        if all_cols && s.start_col == t.start_col {
            if first {
                r.start_row = r.start_row.min(moved.start_row);
            } else if last {
                r.end_row = r.end_row.max(moved.end_row);
            }
        } else if all_rows && s.start_row == t.start_row {
            if first {
                r.start_col = r.start_col.min(moved.start_col);
            } else if last {
                r.end_col = r.end_col.max(moved.end_col);
            }
        }
        r
    }

    /// `formula` of a cell on `home` as it reads on `new_home` after the move. The two
    /// differ only for cells that move to another sheet.
    fn formula(&self, formula: &str, home: &str, new_home: &str) -> String {
        let change = |sheet: &str, range| self.range(sheet, range);
        map_references(formula, [home, new_home], self.to, &change)
    }
}

/// Rewrite the references in `formula`, which moves from the first of `homes` to the
/// second. `change` gets the sheet and the cells of each. What follows goes to the sheet `to`.
/// References that span several sheets stay as they are.
pub(crate) fn map_references(
    formula: &str,
    [home, new_home]: [&str; 2],
    to: &str,
    change: &dyn Fn(&str, MergedRange) -> Moved,
) -> String {
    let mut out = String::with_capacity(formula.len() + 8);
    let mut i = 0;
    while i < formula.len() {
        let kept = quoted_len(&formula[i..])
            .or_else(|| external_ref_len(formula, i))
            .or_else(|| skip_structured_ref_brackets(formula, i).map(|end| end - i));
        if let Some(len) = kept {
            out.push_str(&formula[i..i + len]);
            i += len;
            continue;
        }
        let before = formula[..i].chars().next_back();
        let starts =
            before.is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '_' | '!' | '.' | '$')));
        if starts {
            let prefix = parse_sheet_prefix(&formula[i..]);
            // `Jan:Mar!A1` spans several sheets, and stays as it is.
            let spans = prefix.is_some() && before == Some(':');
            let at = i + prefix.as_ref().map_or(0, |(len, _)| *len);
            if let Some((len, reference)) = Reference::read(&formula[at..]) {
                let sheet = prefix.as_ref().map_or(home, |(_, name)| name);
                if spans {
                    out.push_str(&formula[i..at + len]);
                } else {
                    let (range, now) = match change(sheet, reference.range()) {
                        Moved::Lost => {
                            out.push_str("#REF!");
                            i = at + len;
                            continue;
                        }
                        Moved::Follows(range) => (range, to),
                        Moved::Stays(range) => (range, sheet),
                    };
                    if prefix.is_some() && same_name(now, sheet) {
                        out.push_str(&formula[i..at]);
                    } else if prefix.is_some() || !same_name(now, new_home) {
                        out.push_str(&format_sheet_qualifier(now));
                    }
                    if range == reference.range() {
                        out.push_str(&formula[at..at + len]);
                    } else {
                        out.push_str(&reference.at(range));
                    }
                }
                i = at + len;
                continue;
            }
            if at > i {
                out.push_str(&formula[i..at]);
                i = at;
                continue;
            }
        }
        let ch = formula[i..].chars().next().expect("not at the end");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// The length of a text in double quotes at the start.
pub(super) fn quoted_len(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            if bytes.get(i + 1) != Some(&b'"') {
                return Some(i + 1);
            }
            i += 1;
        }
        i += 1;
    }
    Some(bytes.len())
}

/// A cell, a range, or whole rows or columns, as written in a formula.
enum Reference {
    Cells(ParsedA1, Option<ParsedA1>),
    Cols(AxisEndpoint, AxisEndpoint),
    Rows(AxisEndpoint, AxisEndpoint),
}

impl Reference {
    fn read(text: &str) -> Option<(usize, Self)> {
        if let Some((len, (a, b))) = parse_a1_cell_or_range(text) {
            return Some((len, Self::Cells(a, b)));
        }
        if let Some((len, a, b)) = parse_whole_col_range(text) {
            return Some((len, Self::Cols(a, b)));
        }
        parse_whole_row_range(text).map(|(len, a, b)| (len, Self::Rows(a, b)))
    }

    fn range(&self) -> MergedRange {
        let (r1, c1, r2, c2) = match self {
            Self::Cells(a, b) => {
                let b = b.unwrap_or(*a);
                (a.row, a.col, b.row, b.col)
            }
            Self::Cols(a, b) => (0, a.index, MAX_EXCEL_ROWS - 1, b.index),
            Self::Rows(a, b) => (a.index, 0, b.index, MAX_EXCEL_COLS - 1),
        };
        MergedRange {
            start_row: r1.min(r2),
            start_col: c1.min(c2),
            end_row: r1.max(r2),
            end_col: c1.max(c2),
        }
    }

    /// The same way of writing, for other cells.
    fn at(&self, r: MergedRange) -> String {
        let order =
            |a: u32, b: u32, low: u32, high: u32| if a <= b { (low, high) } else { (high, low) };
        match *self {
            Self::Cells(mut a, None) => {
                (a.row, a.col) = (r.start_row, r.start_col);
                a.format()
            }
            Self::Cells(mut a, Some(mut b)) => {
                (a.row, b.row) = order(a.row, b.row, r.start_row, r.end_row);
                (a.col, b.col) = order(a.col, b.col, r.start_col, r.end_col);
                format!("{}:{}", a.format(), b.format())
            }
            Self::Cols(a, b) => {
                let (low, high) = order(a.index, b.index, r.start_col, r.end_col);
                let name = |e: AxisEndpoint, col| {
                    let sign = if e.abs { "$" } else { "" };
                    format!("{sign}{}", crate::write::col_index_to_letters(col))
                };
                format!("{}:{}", name(a, low), name(b, high))
            }
            Self::Rows(a, b) => {
                let (low, high) = order(a.index, b.index, r.start_row, r.end_row);
                let name = |e: AxisEndpoint, row: u32| {
                    format!("{}{}", if e.abs { "$" } else { "" }, row + 1)
                };
                format!("{}:{}", name(a, low), name(b, high))
            }
        }
    }
}

impl EditSession {
    /// Move cells, as cutting and pasting them does, in one undo step. Their values,
    /// formulas, formats, links and merges go along, and so does every reference to
    /// them in formulas, names and charts. A reference to a cell that they replace
    /// becomes `#REF!`.
    ///
    /// Nothing changes at all if that would split a merged cell or an array formula,
    /// touch rows that a filter hides, or move the headers of a table or filter. Results
    /// that stay in their cells during an edit, because the workbook is only calculated on
    /// request or they are too many, move or go away only together with their formula.
    pub fn move_range(
        &mut self,
        from: usize,
        source: MergedRange,
        to: usize,
        at: (u32, u32),
    ) -> Result<MergedRange> {
        self.move_cells(from, source, to, at, false)
    }

    /// Insert one row of cells at `row` in these columns, and move what is there down. Like
    /// [`Self::move_range`], it changes nothing if something would be split.
    pub(super) fn insert_cells(
        &mut self,
        sheet: usize,
        row: u32,
        cols: std::ops::RangeInclusive<u32>,
    ) -> Result<()> {
        let last = MAX_EXCEL_ROWS - 1;
        let page = &self.wb.sheets[sheet];
        let source = MergedRange::clamped(row, *cols.start(), last - 1, *cols.end());
        let falls_out = page
            .cells
            .range((last, *cols.start())..=(last, *cols.end()))
            .any(|(_, cell)| {
                !cell.value.is_empty() || cell.formula.is_some() || cell.hyperlink.is_some()
            });
        let splits = |t: &Table| ranges_intersect(t.range, source);
        if row >= last || falls_out || page.tables.iter().any(splits) {
            return refuse(MOVE_SPACE_MESSAGE);
        }
        // Results without their formula would move as if somebody typed them, and come out of
        // it again in the new row.
        let splits = |area| ranges_intersect(area, source) && !holds(source, area);
        if spill::claims(page).iter().any(|(_, area)| splits(*area)) {
            return refuse(results::MOVE_RESULTS_MESSAGE);
        }
        self.move_cells(sheet, source, sheet, (row + 1, *cols.start()), true)?;
        Ok(())
    }

    fn move_cells(
        &mut self,
        from: usize,
        source: MergedRange,
        to: usize,
        at: (u32, u32),
        makes_room: bool,
    ) -> Result<MergedRange> {
        self.ensure_editable()?;
        self.check_coords(from, source.end_row, source.end_col)?;
        self.check_coords(to, at.0, at.1)?;
        let target = MergedRange {
            start_row: at.0,
            start_col: at.1,
            end_row: at.0 + (source.end_row - source.start_row),
            end_col: at.1 + (source.end_col - source.start_col),
        };
        if target.end_row >= MAX_EXCEL_ROWS || target.end_col >= MAX_EXCEL_COLS {
            return refuse(MOVE_SPACE_MESSAGE);
        }
        if (from, source) == (to, target) {
            return Ok(target);
        }
        let along = |range| from == to && holds(source, range);
        self.check_move(from, source, |_| false)?;
        self.check_move(to, target, along)?;
        let moving = self.results_that_move((from, source), (to, target))?;
        let landing: Vec<MergedRange> = self.wb.sheets[from]
            .merged_cells
            .iter()
            .filter(|&&m| holds(source, m))
            .copied()
            .collect();
        let (from_name, to_name) = (
            self.wb.sheets[from].name.clone(),
            self.wb.sheets[to].name.clone(),
        );
        let mv = Move {
            from: &from_name,
            to: &to_name,
            source,
            target,
            makes_room,
        };
        let tables = &self.wb.sheets[to].tables;
        if landing.iter().any(|&m| {
            let m = mv.shifted(m);
            tables.iter().any(|t| ranges_intersect(t.range, m))
        }) {
            return refuse(MERGE_IN_TABLE_MESSAGE);
        }

        let blocks = moving.iter().filter(|(_, area)| spill::size_of(*area) > 1);
        let arrays: Vec<MergedRange> = cells_in(&self.wb.sheets[from], source)
            .filter(|(_, cell)| cell.formula.is_some())
            .filter_map(|(_, cell)| Some(mv.shifted(cell.fixed_array()?)))
            .chain(blocks.map(|(_, area)| mv.shifted(*area)))
            .collect();
        paste::check_arrays_in_tables(&self.wb.sheets[to], &arrays)?;

        let moving: HashMap<(u32, u32), MergedRange> = moving.into_iter().collect();
        // The others come out of their formulas again at the new place.
        let taken_back: Vec<MergedRange> = spill::claims(&self.wb.sheets[from])
            .into_iter()
            .filter(|(at, _)| source.contains(at.0, at.1) && !moving.contains_key(at))
            .map(|(_, area)| area)
            .collect();
        let mut taken_back = results::Coverage::of(&taken_back);
        let mut cells = Vec::new();
        for (&(r, c), cell) in cells_in(&self.wb.sheets[from], source) {
            let mut cell = cell.clone();
            match moving.get(&(r, c)) {
                Some(&area) => cell.array_range = Some(area),
                None => cell = cell.alone(),
            }
            if cell.formula.is_none() && taken_back.has(r, c) {
                cell.value = CellValue::Empty;
                if cell == Cell::default() {
                    continue;
                }
            }
            let place = mv.shifted(MergedRange::clamped(r, c, r, c));
            if let Some(f) = &cell.formula {
                let mut text = mv.formula(f, &from_name, &to_name);
                let table_at = |sheet: usize, r, c| {
                    let mut tables = self.wb.sheets[sheet].tables.iter();
                    tables.find(|t| t.range.contains(r, c))
                };
                if let Some(table) = table_at(from, r, c) {
                    let now = table_at(to, place.start_row, place.start_col);
                    if now.is_none_or(|t| t.display_name != table.display_name) {
                        text = paste::name_table(&text, &table.display_name);
                    }
                }
                check_formula_length(&text)?;
                cell.formula = Some(text.into());
            }
            rewrite_link(&mut cell, |link| mv.formula(link, &from_name, &to_name));
            cell.array_range = cell.array_range.map(|a| mv.shifted(a));
            cells.push(((place.start_row, place.start_col), cell));
        }

        // The last row of the sheet has no other cells than these when they make room. Its
        // formats stay where no cell comes.
        let last_row = MergedRange {
            start_row: target.end_row,
            ..target
        };
        let formats: Vec<_> = cells_in(&self.wb.sheets[to], last_row)
            .filter(|_| makes_room)
            .map(|(&place, cell)| (place, cell.clone()))
            .collect();

        let step = Step::Move {
            from: from_name.clone(),
            to: to_name.clone(),
            source,
            target,
            makes_room,
        };
        let rules = (!makes_room).then(|| self.cut_rules(from, source, to, target, &step));
        self.edit_cells(ArrayBudgetProjection::None, |wb| {
            for (idx, range) in [(from, source), (to, target)] {
                let sheet = &mut wb.sheets[idx];
                let gone: Vec<_> = cells_in(sheet, range).map(|(&key, _)| key).collect();
                for key in gone {
                    sheet.cells.remove(&key);
                }
                sheet.merged_cells.retain(|&m| !ranges_intersect(m, range));
            }
            // The cells on their way have their new formulas already.
            rewrite_every_formula(wb, |f, home| mv.formula(f, home, home));
            let sheet = &mut wb.sheets[to];
            for ((r, c), cell) in cells {
                sheet.set_cell(r, c, cell);
            }
            for (place, cell) in formats {
                if !sheet.cells.contains_key(&place) {
                    sheet.cells.insert(place, cell);
                }
            }
            sheet
                .merged_cells
                .extend(landing.iter().map(|&m| mv.shifted(m)));
            for idx in [from, to] {
                recompute_sheet_extents(&mut wb.sheets[idx]);
                wb.sheets[idx].moved = true;
            }
            wb.record(step);
            if let Some(rules) = rules {
                rules.put(wb);
            }
        })?;
        Ok(target)
    }

    /// Whether all in `range` can go, except for what moves `along` with the cut cells.
    fn check_move(
        &self,
        idx: usize,
        range: MergedRange,
        along: impl Fn(MergedRange) -> bool,
    ) -> Result<()> {
        let sheet = &self.wb.sheets[idx];
        self.check_unlocked(sheet, range)?;
        if (range.start_row..=range.end_row).any(|r| sheet.filtered_out(r)) {
            return refuse(MOVE_FILTER_MESSAGE);
        }
        let torn = |r: MergedRange| ranges_intersect(r, range) && !holds(range, r) && !along(r);
        if sheet.merged_cells.iter().any(|&m| torn(m)) {
            return refuse(paste::PASTE_MERGE_MESSAGE);
        }
        let arrays =
            (sheet.cells.busy().map(|(_, cell)| cell)).filter(|cell| cell.formula.is_some());
        if arrays.filter_map(Cell::fixed_array).any(torn) {
            return refuse("Cannot change part of an array formula. Select the entire array.");
        }
        let row = |r: MergedRange, row| MergedRange {
            start_row: row,
            end_row: row,
            ..r
        };
        let headers = sheet
            .auto_filter
            .iter()
            .map(|f| row(f.range, f.range.start_row));
        let tables = sheet.tables.iter().flat_map(|t| {
            let first = t.header_row.then_some(t.range.start_row);
            let last = t.total_row.then_some(t.range.end_row);
            first.into_iter().chain(last).map(|r| row(t.range, r))
        });
        if headers.chain(tables).any(|r| ranges_intersect(r, range)) {
            return refuse(MOVE_HEADER_MESSAGE);
        }
        // A table without a header row would lose its place just the same.
        if sheet.tables.iter().any(|t| holds(range, t.range)) {
            return refuse(MOVE_HEADER_MESSAGE);
        }
        check_opaque_table_collision(sheet, |table| {
            table.range_hint.is_none_or(|r| ranges_intersect(r, range))
        })
    }
}

fn cells_in(sheet: &Sheet, range: MergedRange) -> impl Iterator<Item = (&(u32, u32), &Cell)> {
    sheet
        .cells
        .range((range.start_row, range.start_col)..=(range.end_row, range.end_col))
        .filter(move |((r, c), _)| range.contains(*r, *c))
}

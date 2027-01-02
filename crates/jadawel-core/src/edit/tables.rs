// SPDX-License-Identifier: MPL-2.0
//! Turning a range into a table, changing it, and back into a range. Each is one step of
//! the history, however much it takes.
use super::format::{too_many_formats, MAX_CELL_FORMATS};
use super::*;
use crate::formula::parse_formula;
use crate::formula::tables::{cells, let_names};
use crate::model::{col_index_to_name, RichTextRun};
use crate::table_looks::{install, paint, paint_again, painted, Painted};
use crate::table_xml::{
    column_name_needs_brackets, escape_sref_item, is_external_workbook_ref, is_ident_char,
    is_ident_start, scan_balanced_brackets,
};

/// Shown for a table that has only a header.
pub const TABLE_ROWS_MESSAGE: &str = "A table needs a row under its header.";
/// Shown when a header or total row would split the cells beside a table.
pub const TABLE_ROOM_MESSAGE: &str =
    "There is no room for this row. Make an empty row next to the table first.";
/// Shown when a table that ends in the last row of a sheet is to get a total row.
pub const SHEET_END_MESSAGE: &str =
    "The table ends in the last row of the sheet, so there is no room for a total row.";

/// Shown when a cell of a new header is more than its text says, such as a formula, a picture,
/// or a number that is shown with fewer digits.
pub const TABLE_HEADER_MESSAGE: &str =
    "A cell in the header row would lose its formula, picture or exact value. Change it to text first, or turn off the header row.";
/// Shown when a header is too long for the name of a column.
pub const TABLE_NAME_MESSAGE: &str =
    "A column name can have up to 255 characters. Shorten the header first.";

/// Shown when a header has a letter that a formula in a file cannot have, such as a vertical
/// tab. Without it, the formula could mean another column.
pub const TABLE_CHARACTER_MESSAGE: &str =
    "A header has a hidden character that formulas cannot keep in a file. Type that header again first.";

/// Shown when a picture is in the cells of a new total row.
pub const TABLE_PICTURE_MESSAGE: &str =
    "There is a picture in the total row. Move the picture first, or turn off the total row.";

/// The totals that a column can have, as files name them, with their code in `SUBTOTAL`.
const TOTALS: [(&str, u32); 8] = [
    ("sum", 109),
    ("average", 101),
    ("count", 103),
    ("countNums", 102),
    ("max", 104),
    ("min", 105),
    ("stdDev", 107),
    ("var", 110),
];

/// All that a person chooses about a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSetup {
    /// Empty for a name that is still free.
    pub name: String,
    pub header_row: bool,
    pub total_row: bool,
    pub banded_rows: bool,
    pub banded_columns: bool,
    pub first_column: bool,
    pub last_column: bool,
    pub style: Option<String>,
    /// What a new total row is called.
    pub total_label: String,
}

impl TableSetup {
    pub fn of(table: &Table) -> Self {
        Self {
            name: table.display_name.clone(),
            header_row: table.header_row,
            total_row: table.total_row,
            banded_rows: table.banded_rows,
            banded_columns: table.banded_columns,
            first_column: table.first_column,
            last_column: table.last_column,
            style: table.style_id.clone(),
            total_label: "Total".into(),
        }
    }
}

fn not_found() -> JadawelError {
    JadawelError::MalformedContent("Table not found.".into())
}

/// The formula of a total, as Excel saves it.
fn total_formula(table: &Table, column: &str, code: u32) -> String {
    let name = &table.display_name;
    let column = &column_text(column);
    let item = escape_sref_item(column);
    if column_name_needs_brackets(column) {
        format!("SUBTOTAL({code},{name}[[{item}]])")
    } else {
        format!("SUBTOTAL({code},{name}[{item}])")
    }
}

/// Whether exactly this value, which is no text, can be read from `shown` again. There is no
/// room for rounding: even the last digit of a time would be another value.
fn says(wb: &Workbook, value: &CellValue, shown: &str) -> bool {
    match (value, crate::typing::typed(wb, 0, shown).0) {
        (CellValue::Number(n), CellValue::Number(read)) => *n == read,
        (CellValue::Number(_), _) => false,
        (value, read) => *value == read || shown == value.to_plain_string(),
    }
}

/// These parts of a text with `\n` for every line break, also for one that two parts share.
fn with_plain_breaks(runs: &[RichTextRun]) -> Vec<RichTextRun> {
    let mut after_return = false;
    let plain = runs.iter().map(|run| {
        let mut text = String::with_capacity(run.text.len());
        for ch in run.text.chars() {
            match ch {
                '\n' if after_return => {}
                '\r' => text.push('\n'),
                _ => text.push(ch),
            }
            after_return = ch == '\r';
        }
        RichTextRun {
            text: text.into(),
            font: run.font.clone(),
        }
    });
    plain.filter(|run| !run.text.is_empty()).collect()
}

/// A picture in a new total row would become the total of its column, as an error.
pub(super) fn check_no_pictures(sheet: &Sheet, line: MergedRange) -> Result<()> {
    for row in line.start_row..=line.end_row {
        let mut cells = sheet
            .cells
            .range((row, line.start_col)..=(row, line.end_col));
        if cells.any(|(_, cell)| cell.picture().is_some()) {
            tracing::debug!("refused a total row over a picture");
            return Err(JadawelError::MalformedContent(TABLE_PICTURE_MESSAGE.into()));
        }
    }
    Ok(())
}

/// What a cell says as a header. An error if that is not all there is to it.
fn header_text(wb: &Workbook, cell: Option<&Cell>) -> Result<String> {
    let Some(cell) = cell else {
        return Ok(String::new());
    };
    let refused = || {
        tracing::debug!("refused a header that would lose its content");
        Err(JadawelError::MalformedContent(TABLE_HEADER_MESSAGE.into()))
    };
    if cell.formula.is_some() || cell.picture().is_some() {
        return refused();
    }
    match &cell.value {
        CellValue::Empty => Ok(String::new()),
        text @ (CellValue::Text(_) | CellValue::RichText(_)) => {
            let text = text.to_plain_string();
            check_letters(&text)?;
            Ok(text)
        }
        value => {
            let shown = wb.format_cell_value(value, cell.style_id);
            if says(wb, value, &shown) {
                Ok(shown)
            } else {
                refused()
            }
        }
    }
}

/// An error if the text of a header has a letter that formulas in a file cannot name.
pub(super) fn check_letters(text: &str) -> Result<()> {
    // A return becomes a line break.
    let is_lost = |c: char| c != '\r' && crate::xml_text::is_written(c);
    if !text.trim().is_empty() && text.contains(is_lost) {
        tracing::debug!("refused a header that formulas cannot name in a file");
        return Err(JadawelError::MalformedContent(
            TABLE_CHARACTER_MESSAGE.into(),
        ));
    }
    Ok(())
}

/// [`whole_column_names`] for these columns, or the error that says why there are none.
pub(super) fn whole_names(used: HashSet<String>, wanted: &[Wanted<'_>]) -> Result<Vec<String>> {
    whole_column_names(used, wanted).ok_or_else(|| {
        tracing::debug!("refused a header that is too long");
        JadawelError::MalformedContent(TABLE_NAME_MESSAGE.into())
    })
}

/// The value of a header that says `text`, when its column gets `name`: the same text, perhaps
/// with a number after it. The parts of the text keep their fonts. An error if the name is cut.
pub(super) fn named(old: Option<&CellValue>, text: &str, name: &str) -> Result<CellValue> {
    let shown = column_text(name);
    // As the names of columns have them.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let Some(added) = shown.strip_prefix(text.as_str()) else {
        tracing::debug!("refused a header that is too long");
        return Err(JadawelError::MalformedContent(TABLE_NAME_MESSAGE.into()));
    };
    let Some(CellValue::RichText(runs)) = old else {
        return Ok(CellValue::text(&*shown));
    };
    let mut runs = with_plain_breaks(runs);
    if let Some(last) = runs.last_mut().filter(|_| !added.is_empty()) {
        last.text = format!("{}{added}", last.text).into();
    }
    Ok(CellValue::RichText(runs.into()))
}

/// The cells of `row` as the header of a table, each with the name that its column gets. A blank
/// one gets the name in `names` or a new one. Where a name is there already, a number is added.
///
/// The cells keep their links, their formats and the fonts of their text. An error if anything
/// else would be lost.
pub(super) fn header_cells<'a>(
    wb: &Workbook,
    sheet: usize,
    row: u32,
    cols: std::ops::RangeInclusive<u32>,
    names: impl Fn(usize) -> Option<&'a str>,
) -> Result<Vec<(String, Cell)>> {
    let texts = cols.clone().map(|col| {
        let text = header_text(wb, wb.sheets[sheet].get_cell(row, col))?;
        let column = to_column(&text).into_owned();
        Ok((text, column))
    });
    let texts: Vec<(String, String)> = texts.collect::<Result<_>>()?;
    let wanted = texts.iter().enumerate().map(|(index, (text, column))| {
        if text.trim().is_empty() {
            Wanted::New(names(index))
        } else {
            Wanted::Own(column)
        }
    });
    let wanted: Vec<Wanted<'_>> = wanted.collect();
    let all = whole_names(HashSet::new(), &wanted)?;
    let mut out = Vec::new();
    for ((col, (text, _)), name) in cols.zip(&texts).zip(all) {
        let old = wb.sheets[sheet].get_cell(row, col);
        let is_blank = text.trim().is_empty();
        let value = if is_blank {
            CellValue::text(column_text(&name))
        } else {
            named(old.map(|cell| &cell.value), text, &name)?
        };
        let cell = Cell {
            value,
            style_id: old.map_or(0, |cell| cell.style_id),
            hyperlink: old.and_then(|cell| cell.hyperlink.clone()),
            ..Cell::default()
        };
        out.push((name, cell));
    }
    Ok(out)
}

/// The cells of a row that has just become part of this table look like those above them.
pub(super) fn dress_row(
    wb: &mut Workbook,
    sheet: usize,
    table: usize,
    row: u32,
    known: &mut Painted,
) {
    let page = &mut wb.sheets[sheet];
    let Some(own) = page.tables.get(table) else {
        return;
    };
    match own.data_row_bounds() {
        Some((top, last)) if top < row && row <= last => {}
        _ => return,
    }
    let cols = own.range.start_col..=own.range.end_col;
    let look = painted(own);
    for col in cols {
        let Some(above) = page.get_cell(row - 1, col).map(|cell| cell.style_id) else {
            continue;
        };
        if above == 0 {
            continue;
        }
        match page.get_cell_mut(row, col) {
            Some(cell) if cell.style_id == 0 => cell.style_id = above,
            Some(_) => {}
            None => page.set_cell(
                row,
                col,
                Cell {
                    style_id: above,
                    ..Cell::default()
                },
            ),
        }
    }
    if look.is_some() {
        // Painting only looks at cells. A copy of the table would take its file parts along.
        let tables = std::mem::take(&mut page.tables);
        paint_again(
            wb,
            sheet,
            &tables[table],
            look,
            row..=row,
            |_, _| true,
            known,
        );
        wb.sheets[sheet].tables = tables;
    }
}

/// Give columns and rows that came into painted tables their colours. Of the cells without
/// a fill only the `new` ones get one: somebody took it from the others.
pub(super) fn repaint(wb: &mut Workbook, sheet: usize, new: impl Fn(u32, u32) -> bool) {
    let tables: Vec<Table> = wb.sheets[sheet]
        .tables
        .iter()
        .filter(|table| painted(table).is_some() && paintable(table))
        .cloned()
        .collect();
    for table in tables {
        let rows = table.range.start_row..=table.range.end_row;
        paint(wb, sheet, &table, painted(&table), rows, &new);
    }
}

fn paintable(table: &Table) -> bool {
    let rows = u64::from(table.range.end_row - table.range.start_row) + 1;
    rows * u64::from(table.col_count()) <= MAX_RANGE_EDIT_CELLS as u64
}

/// `formula` with every reference to a table that `range` knows as cells instead.
fn without_table(formula: &str, range: impl Fn(&str, &str) -> Option<String>) -> String {
    let mut own = Vec::new();
    if formula.to_ascii_uppercase().contains("LET(") {
        if let Ok(expr) = parse_formula(formula, EvalLimits::default().max_depth) {
            let_names(&expr, &mut own);
        }
    }
    let is_own = |name: &str| own.iter().any(|n| cut::same_name(n, name));
    let mut out = String::with_capacity(formula.len());
    let mut i = 0;
    while let Some(ch) = formula[i..].chars().next() {
        if matches!(ch, '"' | '\'') {
            // A text or the name of a sheet. A doubled quote starts the next one.
            let end = formula[i + 1..]
                .find(ch)
                .map_or(formula.len(), |n| i + n + 2);
            out.push_str(&formula[i..end]);
            i = end;
            continue;
        }
        let before = formula[..i].chars().next_back();
        let free = !before.is_some_and(|c| is_ident_char(c) || c == '!' || c == ']');
        let name_end = if free && is_ident_start(ch) {
            formula[i..]
                .find(|c| !is_ident_char(c))
                .map_or(formula.len(), |n| i + n)
        } else {
            i
        };
        let name = &formula[i..name_end];
        if (free || !name.is_empty()) && formula[name_end..].starts_with('[') {
            if let Some(end) = scan_balanced_brackets(formula, name_end) {
                let known = (!name.is_empty() || !is_external_workbook_ref(formula, end))
                    .then(|| range(name, &formula[name_end..end]))
                    .flatten();
                match known {
                    Some(cells) => out.push_str(&cells),
                    None => out.push_str(&formula[i..end]),
                }
                i = end;
                continue;
            }
        }
        if name.is_empty() {
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let bare = !formula[name_end..].starts_with(['(', '!']) && !is_own(name);
        match bare.then(|| range(name, "[]")).flatten() {
            Some(cells) => out.push_str(&cells),
            None => out.push_str(name),
        }
        i = name_end;
    }
    out
}

/// Put cells in the place of every reference to a table that is about to go.
fn release(wb: &mut Workbook, home: usize, table: &Table) {
    let prefix = format!("'{}'!", wb.sheets[home].name.replace('\'', "''"));
    let ours = |name: &str| {
        name.to_lowercase() == table.name.to_lowercase()
            || name.to_lowercase() == table.display_name.to_lowercase()
    };
    // In the table itself a reference needs no name.
    let range = |sheet: Option<usize>, row: u32, inside: bool, name: &str, spec: &str| {
        if !(ours(name) || (inside && name.is_empty())) {
            return None;
        }
        let (r1, c1, r2, c2) = cells(table, row, spec)?;
        let this_row = r1 == r2 && r1 == row && spec.contains(['@', '#']);
        let at = |r: u32, c: u32| {
            let lock = if this_row { "" } else { "$" };
            format!("${}{lock}{}", col_index_to_name(c), r + 1)
        };
        let sheet = if sheet == Some(home) { "" } else { &prefix };
        Some(if (r1, c1) == (r2, c2) {
            format!("{sheet}{}", at(r1, c1))
        } else {
            format!("{sheet}{}:{}", at(r1, c1), at(r2, c2))
        })
    };
    let away = |f: &str| without_table(f, |name, spec| range(None, u32::MAX, false, name, spec));
    for expr in wb.defined_names.values_mut() {
        *expr = away(expr);
    }
    let mut drawings = crate::chart_parts::Rewriter::default();
    for (index, sheet) in wb.sheets.iter_mut().enumerate() {
        for expr in sheet.local_names.values_mut() {
            *expr = away(expr);
        }
        for (&(row, col), cell) in &mut sheet.cells {
            let Some(formula) = cell.formula.as_deref() else {
                continue;
            };
            let inside = index == home && table.range.contains(row, col);
            let next = without_table(formula, |name, spec| {
                range(Some(index), row, inside, name, spec)
            });
            if next != formula {
                cell.formula = Some(Arc::from(next));
            }
        }
        for other in &mut sheet.tables {
            if index == home && other.id == table.id {
                continue;
            }
            // The rows of a column have one formula, written as it is in the first of them.
            let first = other.data_row_bounds().map_or(u32::MAX, |(first, _)| first);
            for column in &mut other.columns {
                for formula in [
                    &mut column.calculated_column_formula,
                    &mut column.totals_row_formula,
                ] {
                    let Some(old) = formula.as_deref() else {
                        continue;
                    };
                    let lost = std::cell::Cell::new(false);
                    let next = without_table(old, |name, spec| {
                        let cells = range(Some(index), first, false, name, spec);
                        lost.set(lost.get() || (ours(name) && cells.is_none()));
                        cells
                    });
                    if lost.get() || next != old {
                        // Without a formula, new rows are left to be typed in.
                        *formula = (!lost.get()).then_some(next);
                        other.dirty = true;
                    }
                }
            }
        }
        drawings.sheet(sheet, away);
    }
    drawings.finish(wb);
}

impl EditSession {
    /// Run several edits as one step. Nothing changes when one of them fails, and an edit that
    /// waits for an answer still does.
    pub fn as_one_step<T>(&mut self, run: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let before = (self.wb.clone(), self.recalc.clone(), self.revision);
        let undo = std::mem::take(&mut self.undo_stack);
        let redo = std::mem::take(&mut self.redo_stack);
        let bytes = std::mem::take(&mut self.history_bytes);
        let watch = self.watch.clone();
        let pending = self.pending_range.take();
        let pending = pending.filter(|pending| pending.is_current(self));
        let result = run(self);
        let (wb, recalc, revision) = before;
        if result.is_err() || self.revision == revision {
            if result.is_err() {
                *self.wb = wb;
                self.recalc = recalc;
                self.revision = revision;
                self.watch = watch;
            }
            // Otherwise the question is about one of these edits.
            let asks = |error: &JadawelError| matches!(error, JadawelError::SecurityLimit(why) if why == UNDO_WARNING);
            if !result.as_ref().err().is_some_and(asks) {
                self.pending_range = pending.map(|mut pending| {
                    pending.follow(self);
                    pending
                });
            }
            self.undo_stack = undo;
            self.redo_stack = redo;
            self.history_bytes = bytes;
            return result;
        }
        self.undo_stack = undo;
        self.redo_stack = redo;
        self.history_bytes = bytes;
        self.remember(wb, recalc, revision);
        result
    }

    /// Do the same with each of these, such as the areas that are selected, as one step.
    /// Nothing changes when one of them fails.
    pub fn for_each<T: Clone>(
        &mut self,
        items: &[T],
        mut run: impl FnMut(&mut Self, T) -> Result<()>,
    ) -> Result<()> {
        if let [one] = items {
            return run(self, one.clone());
        }
        let before = self.wb.styles.len();
        self.as_one_step(|edit| {
            let outer = std::mem::replace(&mut edit.in_step, true);
            let result = items.iter().try_for_each(|item| run(edit, item.clone()));
            edit.in_step = outer;
            result?;
            edit.check_formats(before)
        })
    }

    fn table(&self, sheet: usize, id: u32) -> Result<&Table> {
        self.wb
            .sheets
            .get(sheet)
            .and_then(|sheet| sheet.table_by_id(id))
            .ok_or_else(not_found)
    }

    /// Make a table of a range, whichever of its corners come first. Its id comes back.
    pub fn format_as_table(
        &mut self,
        sheet: usize,
        range: MergedRange,
        setup: &TableSetup,
    ) -> Result<u32> {
        self.require_unprotected(sheet)?;
        self.ensure_editable()?;
        self.check_coords(sheet, range.start_row, range.start_col)?;
        self.check_coords(sheet, range.end_row, range.end_col)?;
        let range = MergedRange {
            start_row: range.start_row.min(range.end_row),
            start_col: range.start_col.min(range.end_col),
            end_row: range.start_row.max(range.end_row),
            end_col: range.start_col.max(range.end_col),
        };
        if setup.header_row && range.start_row == range.end_row {
            return Err(JadawelError::MalformedContent(TABLE_ROWS_MESSAGE.into()));
        }
        // Without the filter, a formula can have more results, which nobody selected.
        let before = self.snapshot();
        self.as_one_step(|edit| {
            let filter = edit.wb.sheets[sheet].auto_filter.as_ref();
            if filter.is_some_and(|f| ranges_intersect(f.range, range)) {
                // The table brings a filter of its own.
                edit.clear_filter(sheet)?;
            }
            let id = edit.create_table_since(
                Some(&before),
                sheet,
                range,
                TableCreateOptions {
                    name: (!setup.name.trim().is_empty()).then(|| setup.name.clone()),
                    header_row: setup.header_row,
                    total_row: false,
                    style_id: None,
                    ..TableCreateOptions::default()
                },
            )?;
            edit.set_up(sheet, id, setup, &[])?;
            Ok(id)
        })
    }

    /// Change what differs from `setup`.
    pub fn change_table(&mut self, sheet: usize, id: u32, setup: &TableSetup) -> Result<()> {
        self.require_unprotected(sheet)?;
        self.ensure_editable()?;
        self.table(sheet, id)?;
        self.as_one_step(|edit| edit.set_up(sheet, id, setup, &[]))
    }

    /// `sums` are the columns of the sheet that get a sum in a new total row.
    pub(super) fn set_up(
        &mut self,
        sheet: usize,
        id: u32,
        setup: &TableSetup,
        sums: &[u32],
    ) -> Result<()> {
        let now = TableSetup::of(self.table(sheet, id)?);
        let name = setup.name.trim();
        let same = TableSetup {
            name: now.name.clone(),
            total_label: now.total_label.clone(),
            ..setup.clone()
        } == now;
        if same && (name.is_empty() || name == now.name) {
            return Ok(());
        }
        let formats = self.wb.styles.len();
        if !name.is_empty() && name != now.name {
            self.rename_table(sheet, id, name)?;
        }
        if setup.header_row != now.header_row {
            self.set_header_row(sheet, id, setup.header_row)?;
        }
        if setup.total_row != now.total_row {
            self.set_total_row(sheet, id, setup.total_row, &setup.total_label, sums)?;
        }
        let options = |s: &TableSetup| {
            (
                s.banded_rows,
                s.banded_columns,
                s.first_column,
                s.last_column,
                s.style.clone(),
            )
        };
        let was_painted = painted(self.table(sheet, id)?);
        if options(setup) != options(&now) {
            self.update_table_options(
                sheet,
                id,
                &TableOptionsPatch {
                    banded_rows: Some(setup.banded_rows),
                    banded_columns: Some(setup.banded_columns),
                    first_column: Some(setup.first_column),
                    last_column: Some(setup.last_column),
                    style_id: Some(setup.style.clone()),
                    ..Default::default()
                },
            )?;
        }
        let table = self.table(sheet, id)?.clone();
        let look = painted(&table);
        if look.is_some() && !paintable(&table) {
            return Err(JadawelError::SecurityLimit(
                "styled range exceeds maximum cell count".into(),
            ));
        }
        // The edits above are the step of the history that this belongs to.
        install(&mut self.wb, setup.style.as_deref());
        if look.is_some() || (was_painted.is_some() && paintable(&table)) {
            let rows = table.range.start_row..=table.range.end_row;
            // In a painted table, a cell has no fill because somebody took it.
            let new = |row: u32, _| {
                was_painted.is_none()
                    || (table.is_header_row(row) && !now.header_row)
                    || (table.is_total_row(row) && !now.total_row)
            };
            paint(&mut self.wb, sheet, &table, look, rows, new);
        }
        if self.wb.styles.len() > formats && self.wb.styles.len() > MAX_CELL_FORMATS {
            return Err(too_many_formats());
        }
        if self.total_cells() > self.wb.max_cells() {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".into(),
            ));
        }
        Ok(())
    }

    /// Before a header or a total is written. One among results that stay would go away with
    /// them in a later calculation, and it would stand in the way of others. They can be there
    /// only since the row was made, which changes what formulas such as `ROW(A4)` give.
    fn check_line(&self, sheet: usize, row: u32, table: &Table) -> Result<()> {
        let line = MergedRange {
            start_row: row,
            end_row: row,
            ..table.range
        };
        results::check_no_results(&self.wb.sheets[sheet], line)
    }

    /// Before a header or a total goes away with its cells. An array formula goes as a whole or
    /// not at all. The results of another formula in the row, which stay during an edit, go
    /// together with it.
    fn results_of_line(
        &self,
        sheet: usize,
        row: u32,
        table: &Table,
    ) -> Result<results::OldResults> {
        let line = MergedRange {
            start_row: row,
            end_row: row,
            ..table.range
        };
        self.check_content_edit(sheet, line)?;
        let cols = line.start_col..=line.end_col;
        let cells: HashSet<(u32, u32)> = cols.map(|col| (row, col)).collect();
        self.old_results(sheet, &self.results_to_keep(sheet), &cells)
    }

    /// Whether a row above or under a table has room for a header or a total. Results of a
    /// formula take their room also where somebody cleared them, and so does a link without text.
    fn is_free(&self, index: usize, row: u32, table: &Table) -> bool {
        let sheet = &self.wb.sheets[index];
        let line = MergedRange {
            start_row: row,
            end_row: row,
            ..table.range
        };
        let filled = |(_, cell): (_, &Cell)| {
            !cell.value.is_empty() || cell.formula.is_some() || cell.hyperlink.is_some()
        };
        !sheet
            .cells
            .range((row, line.start_col)..=(row, line.end_col))
            .any(filled)
            && !self
                .wb
                .pivot_ranges(sheet)
                .any(|pivot| ranges_intersect(pivot, line))
            && !sheet.tables.iter().any(|t| ranges_intersect(t.range, line))
            && !sheet
                .merged_cells
                .iter()
                .any(|m| ranges_intersect(*m, line))
            && !sheet.filtered_out(row)
            && !sheet.is_row_hidden(row)
            && !results::filled_areas(sheet)
                .iter()
                .any(|area| ranges_intersect(*area, line))
    }

    /// After a header or a total is there, with a new row at `row` if that was `inserted` (see
    /// [`Self::insert_line`]). An error if a formula has no room for its results any more: the
    /// row, or what was written in it, can give it more of them.
    fn check_line_left_room(
        &self,
        sheet: usize,
        before: &Workbook,
        (row, inserted): (u32, Option<bool>),
        table: &Table,
    ) -> Result<()> {
        let cols = table.range.start_col..=table.range.end_col;
        self.check_room(sheet, before, &self.recalc, &HashSet::new(), |(r, c)| {
            let goes = inserted.is_some_and(|alone| r >= row && (!alone || cols.contains(&c)));
            (r + u32::from(goes), c)
        })
    }

    /// Make `row` free for a header or a total. Cells under the table move down alone when
    /// there are others beside them, and then `true` comes back. Nothing beside the table is
    /// split.
    fn insert_line(&mut self, sheet: usize, row: u32, table: &Table, under: bool) -> Result<bool> {
        // A new row among the results of a formula is one of them.
        let crosses = |area: MergedRange| {
            area.start_row < row
                && row <= area.end_row
                && area.start_col <= table.range.end_col
                && area.end_col >= table.range.start_col
        };
        let results = results::filled_areas(&self.wb.sheets[sheet]);
        if results.into_iter().any(crosses) {
            return Err(JadawelError::MalformedContent(INPUT_SPILL_MESSAGE.into()));
        }
        let page = &self.wb.sheets[sheet];
        let cols = table.range.start_col..=table.range.end_col;
        let filled = |cell: &Cell| !cell.value.is_empty() || cell.formula.is_some();
        let beside = |row: u32| {
            page.cells
                .range((row, 0)..=(row, u32::MAX))
                .filter(|((_, col), cell)| !cols.contains(col) && filled(cell))
                .map(|((_, col), _)| *col)
        };
        let split = row.checked_sub(1).is_some_and(|above| {
            beside(above).any(|col| page.get_cell(row, col).is_some_and(filled))
        });
        let shown = !page.filtered_out(row) && !page.is_row_hidden(row);
        if under && shown {
            let below = || page.cells.scan_range((row, 0)..);
            let others = below().any(|((_, col), cell)| !cols.contains(col) && filled(&cell));
            if others && self.insert_cells(sheet, row, cols).is_ok() {
                return Ok(true);
            }
        }
        if split {
            return Err(JadawelError::MalformedContent(TABLE_ROOM_MESSAGE.into()));
        }
        self.insert_rows(sheet, row, 1).map(|_| false)
    }

    /// Without its header a table keeps the names of its columns, so the header can come
    /// back. No row of data is taken for one.
    fn set_header_row(&mut self, sheet: usize, id: u32, on: bool) -> Result<()> {
        let table = self.table(sheet, id)?.clone();
        let before = self.snapshot();
        let mut inserted = None;
        if on {
            let above = table.range.start_row.checked_sub(1);
            if !above.is_some_and(|row| self.is_free(sheet, row, &table)) {
                inserted = Some(self.insert_line(sheet, table.range.start_row, &table, false)?);
            }
            let row = self.table(sheet, id)?.range.start_row - 1;
            self.check_line(sheet, row, &table)?;
        } else if table.data_row_bounds().is_none() {
            return Err(JadawelError::MalformedContent(TABLE_ROWS_MESSAGE.into()));
        }
        let old_results = if on {
            results::OldResults::default()
        } else {
            self.results_of_line(sheet, table.range.start_row, &table)?
        };
        let pass = self.filter_pass(Pass::AFTER_EDIT);
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            if !old_results.is_empty() {
                old_results.take_away(wb);
            }
            let page = &mut wb.sheets[sheet];
            let Some(at) = page.tables.iter().position(|t| t.id == id) else {
                return;
            };
            let table = &mut page.tables[at];
            table.dirty = true;
            table.header_row = on;
            table.sort_state_xml = None;
            if on {
                table.range.start_row -= 1;
                let end_row = table.data_row_bounds().map_or(table.range.end_row, |d| d.1);
                table.autofilter = Some(TableAutoFilter::simple(MergedRange {
                    end_row,
                    ..table.range
                }));
            } else {
                table.autofilter = None;
            }
            let (row, first) = (table.range.start_row, table.range.start_col);
            if !on {
                table.range.start_row += 1;
            }
            let names: Vec<String> = table.columns.iter().map(|c| c.name.clone()).collect();
            for (index, name) in names.into_iter().enumerate() {
                let col = first + index as u32;
                if on {
                    let style_id = page.get_cell(row, col).map_or(0, |cell| cell.style_id);
                    page.set_cell(
                        row,
                        col,
                        Cell {
                            value: CellValue::text(column_text(&name)),
                            style_id,
                            ..Cell::default()
                        },
                    );
                } else {
                    page.cells.remove(&(row, col));
                }
            }
            recompute_sheet_extents(page);
            sort_filter::refresh_visibility(wb, sheet, pass);
        })?;
        if on {
            let row = table.range.start_row;
            self.check_line_left_room(sheet, &before, (row, inserted), &table)?;
        }
        Ok(())
    }

    /// Off, the row is emptied and the table remembers its totals. On, they come back, or
    /// else the first column gets the label and the last one a sum or a count, as in Excel.
    /// With `sums` those columns get a sum instead of the last one.
    fn set_total_row(
        &mut self,
        sheet: usize,
        id: u32,
        on: bool,
        label: &str,
        sums: &[u32],
    ) -> Result<()> {
        let table = self.table(sheet, id)?.clone();
        let before = self.snapshot();
        let mut inserted = None;
        let mut old_results = results::OldResults::default();
        let row = if on {
            let row = table.range.end_row + 1;
            if row >= MAX_EXCEL_ROWS {
                return Err(JadawelError::MalformedContent(SHEET_END_MESSAGE.into()));
            }
            if !self.is_free(sheet, row, &table) {
                inserted = Some(self.insert_line(sheet, row, &table, true)?);
            }
            self.check_line(sheet, row, &table)?;
            row
        } else {
            old_results = self.results_of_line(sheet, table.range.end_row, &table)?;
            table.range.end_row
        };
        let total = TableOptionsPatch {
            total_row: Some(on),
            ..Default::default()
        };
        self.set_table_options(sheet, id, &total, false)?;
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            if !on {
                if !old_results.is_empty() {
                    old_results.take_away(wb);
                }
                let page = &mut wb.sheets[sheet];
                for col in table.range.start_col..=table.range.end_col {
                    page.cells.remove(&(row, col));
                }
                recompute_sheet_extents(page);
                return;
            }
            let remembered = table
                .columns
                .iter()
                .any(|c| c.totals_row_label.is_some() || c.totals_row_function.is_some());
            let last = table.columns.len() - 1;
            for (index, column) in table.columns.iter().enumerate() {
                let col = table.range.start_col + index as u32;
                let (text, function) = if sums.contains(&col) {
                    (None, Some("sum".to_string()))
                } else if remembered {
                    (
                        column.totals_row_label.clone(),
                        column.totals_row_function.clone(),
                    )
                } else if index == last && sums.is_empty() {
                    // Dates among the numbers would be added up too.
                    let (mut numbers, mut dates) = (false, false);
                    for row in table.data_row_bounds().into_iter().flat_map(|(a, b)| a..=b) {
                        let cell = wb.sheets[sheet].get_cell(row, col);
                        let number = |cell: &&Cell| matches!(cell.value, CellValue::Number(_));
                        if let Some(cell) = cell.filter(number) {
                            let code = wb.format_code_for(cell.style_id);
                            let is_date = code.is_some_and(crate::numfmt::is_calendar_date);
                            numbers |= !is_date;
                            dates |= is_date;
                        }
                    }
                    let numbers = numbers && !dates;
                    (
                        None,
                        Some(if numbers { "sum" } else { "count" }.to_string()),
                    )
                } else {
                    ((index == 0).then(|| label.to_string()), None)
                };
                let formula = match function.as_deref() {
                    Some("custom") => column.totals_row_formula.clone(),
                    Some(name) => TOTALS
                        .iter()
                        .find(|(known, _)| *known == name)
                        .map(|(_, code)| total_formula(&table, &column.name, *code)),
                    None => None,
                };
                if formula.is_none() && text.is_none() {
                    continue;
                }
                let style = |wb: &Workbook, row: u32| {
                    wb.sheets[sheet]
                        .get_cell(row, col)
                        .map_or(0, |cell| cell.style_id)
                };
                let mut style_id = style(wb, row);
                // A total is shown like the numbers above it. A count is not.
                let counts = matches!(function.as_deref(), Some("count" | "countNums"));
                if formula.is_some() && !counts {
                    let above = wb.style(style(wb, row - 1)).clone();
                    let mut next = wb.style(style_id).clone();
                    next.format_source = above.format_source;
                    next.num_fmt_id = above.num_fmt_id;
                    next.num_fmt_code = above.num_fmt_code;
                    style_id = intern_style_in(wb, next);
                }
                wb.sheets[sheet].set_cell(
                    row,
                    col,
                    Cell {
                        value: match (&formula, text) {
                            (None, Some(text)) => CellValue::text(column_text(&text)),
                            _ => CellValue::Empty,
                        },
                        formula: formula.map(Arc::from),
                        style_id,
                        ..Cell::default()
                    },
                );
            }
        })?;
        if on {
            self.check_line_left_room(sheet, &before, (row, inserted), &table)?;
        }
        Ok(())
    }

    /// Take the table away. Its cells keep how they look, and formulas that named the table
    /// name its cells.
    pub fn table_to_range(&mut self, sheet: usize, id: u32) -> Result<()> {
        self.require_unprotected(sheet)?;
        self.ensure_editable()?;
        let table = self.table(sheet, id)?.clone();
        if !paintable(&table) {
            return Err(JadawelError::SecurityLimit(
                "styled range exceeds maximum cell count".into(),
            ));
        }
        self.as_one_step(|edit| {
            edit.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
                let def = table
                    .style_id
                    .as_deref()
                    .and_then(|name| wb.resolve_table_style(name));
                let mut styled = Vec::new();
                let mut known: Vec<(CellStyle, usize)> = Vec::new();
                for row in table.range.start_row..=table.range.end_row {
                    for col in table.range.start_col..=table.range.end_col {
                        let look = crate::table::effective_cell_style_for_table(
                            wb,
                            &wb.sheets[sheet],
                            &table,
                            def.as_ref(),
                            row,
                            col,
                        );
                        let id = match known.iter().find(|(style, _)| *style == look) {
                            Some(&(_, id)) => id,
                            None => {
                                let id = intern_style_in(wb, look.clone());
                                known.push((look, id));
                                id
                            }
                        };
                        styled.push(((row, col), id));
                    }
                }
                for ((row, col), style_id) in styled {
                    let page = &mut wb.sheets[sheet];
                    match page.get_cell_mut(row, col) {
                        Some(cell) => cell.style_id = style_id,
                        None if style_id == 0 => {}
                        None => page.set_cell(
                            row,
                            col,
                            Cell {
                                style_id,
                                ..Cell::default()
                            },
                        ),
                    }
                }
                release(wb, sheet, &table);
            })?;
            edit.remove_table(sheet, id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_references_to_the_table_become_cells() {
        let range = |name: &str, spec: &str| {
            (name == "Sales" || (name.is_empty() && spec.starts_with("[@")))
                .then(|| format!("<{spec}>"))
        };
        for (formula, expected) in [
            ("SUM(Sales[Amount])", "SUM(<[Amount]>)"),
            ("SUM(Sales)+1", "SUM(<[]>)+1"),
            ("[@Price]*[@[Unit cost]]", "<[@Price]>*<[@[Unit cost]]>"),
            ("Sales[[#Totals],[Amount]]", "<[[#Totals],[Amount]]>"),
            // Other tables, sheets, functions and texts.
            ("SUM(Other[Amount])", "SUM(Other[Amount])"),
            ("Sales!A1", "Sales!A1"),
            ("Sales(1)", "Sales(1)"),
            ("'Sales'!A1&\"Sales[x]\"", "'Sales'!A1&\"Sales[x]\""),
            ("\"a\"\"Sales\"&A1", "\"a\"\"Sales\"&A1"),
            ("[1]Sheet1!A1", "[1]Sheet1!A1"),
            ("MySales+Sales2", "MySales+Sales2"),
            ("SUM(مبيعات[المبلغ])", "SUM(مبيعات[المبلغ])"),
        ] {
            assert_eq!(without_table(formula, range), expected);
        }
    }
}

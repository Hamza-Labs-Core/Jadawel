// SPDX-License-Identifier: MPL-2.0
//! Replace what a search finds: in one cell, a sheet or the whole workbook.
use super::results::Coverage;
use super::*;
use crate::formula::tables::column_named;
use crate::model::{FindMatcher, FindOptions, RichTextRun};
use crate::table_xml::{find_references, parse_sref_items, SrefItem};
use std::ops::Range;

/// The most text that one command writes.
const MAX_REPLACED_BYTES: usize = 64 * 1024 * 1024;

/// Where a command replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceIn {
    /// One cell of a sheet.
    Cell(usize, u32, u32),
    Sheet(usize),
    /// Every sheet that is not hidden.
    Workbook,
}

/// A column whose header a command replaces.
struct NamedColumn<'a> {
    sheet: usize,
    table: &'a Table,
    column: usize,
}

/// The places in the formula of a cell that name one of these columns. Such a reference follows
/// its column to the new name, which can have a number or be the old name of another column. The
/// name of its table is a part of it: with another one it would mean a column over there.
fn places_of(text: &str, at: (usize, u32, u32), columns: &[NamedColumn<'_>]) -> Vec<Range<usize>> {
    if columns.is_empty() {
        return Vec::new();
    }
    find_references(text, |table, brackets| {
        columns.iter().any(|column| {
            let own = column.table;
            let is_own = match table {
                Some(name) => [&own.display_name, &own.name]
                    .iter()
                    .any(|own| own.to_lowercase() == name.to_lowercase()),
                None => column.sheet == at.0 && own.range.contains(at.1, at.2),
            };
            let is_meant = |item: &SrefItem| {
                let names = own.columns.iter().map(|c| c.name.as_str());
                matches!(item, SrefItem::Column(name)
                    if column_named(names, name) == Some(column.column))
            };
            is_own && parse_sref_items(brackets).is_some_and(|items| items.iter().any(is_meant))
        })
    })
}

/// What a command did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReplaceReport {
    pub cells: usize,
    /// Cells that were found and left as they are: the text is in the result of a formula
    /// or only in the format of a number, or the formula would no longer be one.
    pub left: usize,
}

/// A cell with something else typed in it, and the format that it gets for it.
type Typed = (Cell, Option<String>);

pub(super) enum Change {
    Cell(Typed),
    /// The text of a table header, which names a column.
    Header(Cell),
}

/// The state before a command, and the steps before it.
pub(super) struct Kept {
    wb: Arc<Workbook>,
    recalc: RecalcReport,
    revision: u64,
    next_revision: u64,
    watch: Option<commits::Watch>,
    undo: VecDeque<UndoEntry>,
    redo: VecDeque<UndoEntry>,
    bytes: usize,
}

type Planned = ((usize, u32, u32), Change);

/// The cells of all formulas that fill more than their own.
fn result_areas(sheet: &Sheet) -> Vec<MergedRange> {
    let cells = sheet.cells.busy();
    let fixed = cells.filter(|(_, cell)| cell.formula.is_some());
    let fixed = fixed.filter_map(|(_, cell)| cell.fixed_array());
    let claims = spill::claims(sheet).into_iter().map(|(_, area)| area);
    let areas = fixed.chain(claims);
    let is_one =
        |area: &MergedRange| (area.start_row, area.start_col) == (area.end_row, area.end_col);
    areas.filter(|area| !is_one(area)).collect()
}

/// Whether the new text can be one of a cell. This is asked before it is built.
fn check_size(text: &str, found: &[Range<usize>], with: &str) -> Result<()> {
    let removed: usize = found.iter().map(|r| r.len()).sum();
    let bytes = found.len().saturating_mul(with.len());
    if bytes.saturating_add(text.len() - removed) > 4 * MAX_CELL_TEXT_CHARS {
        return Err(too_long());
    }
    Ok(())
}

fn too_long() -> JadawelError {
    JadawelError::SecurityLimit("cell text exceeds maximum character limit".to_string())
}

/// Whether a text is a phone number or a code, such as `007`, `+966 50 123 4567` or
/// `050-123-4567`. It stays a text, whatever is replaced in it. `0.5` and `05-12-2025` are not
/// codes: somebody may want to make a number or a date of them.
fn is_code(text: &str) -> bool {
    let is_digit = |c: char| c.is_ascii_digit() || matches!(c, '٠'..='٩' | '۰'..='۹');
    let text = text.trim();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if !digits.is_empty() && digits.chars().all(is_digit) {
        return true;
    }
    let is_part = |c: char| is_digit(c) || c.is_whitespace() || "-.()\u{2010}\u{2011}".contains(c);
    let starts =
        text.starts_with('+') || (digits.trim_start_matches('(')).starts_with(['0', '٠', '۰']);
    if !starts || !digits.chars().all(is_part) {
        return false;
    }
    let parts = digits
        .split(|c| !is_digit(c))
        .filter(|part| !part.is_empty());
    let lengths: Vec<usize> = parts.map(|part| part.chars().count()).collect();
    let is_decimal = lengths.len() == 2 && digits.contains('.');
    let is_date = matches!(lengths[..], [1 | 2, 1 | 2, 2 | 4] | [4, 1 | 2, 1 | 2]);
    lengths.len() > 1 && !is_decimal && !is_date
}

fn replaced(text: &str, found: &[Range<usize>], with: &str) -> String {
    let removed: usize = found.iter().map(|r| r.len()).sum();
    let mut out = String::with_capacity(text.len() - removed + found.len() * with.len());
    let mut from = 0;
    for range in found {
        out.push_str(&text[from..range.start]);
        out.push_str(with);
        from = range.end;
    }
    out.push_str(&text[from..]);
    out
}

/// Replace in a text of several fonts. The new text has the font where the old one began.
fn replaced_runs(runs: &[RichTextRun], found: &[Range<usize>], with: &str) -> Vec<RichTextRun> {
    let mut start = 0;
    let mut out = Vec::with_capacity(runs.len());
    for run in runs {
        let end = start + run.text.len();
        let mut text = String::new();
        let mut from = start;
        for range in found.iter().filter(|r| r.start < end && r.end > start) {
            let begins = range.start.max(start);
            text.push_str(&run.text[from - start..begins - start]);
            if range.start >= start {
                text.push_str(with);
            }
            from = range.end.min(end);
        }
        text.push_str(&run.text[from - start..]);
        if !text.is_empty() {
            out.push(RichTextRun {
                text: text.into(),
                font: run.font.clone(),
            });
        }
        start = end;
    }
    out
}

impl EditSession {
    /// Replace every place of `query` with `with`, in one undo step. Rows that a filter
    /// hides are not changed. If one text would become too long, nothing changes at all.
    pub fn replace(
        &mut self,
        query: &str,
        with: &str,
        options: FindOptions,
        place: ReplaceIn,
    ) -> Result<ReplaceReport> {
        self.ensure_editable()?;
        let mut matcher = FindMatcher::with(query, options);
        let mut report = ReplaceReport::default();
        let mut plan: Vec<Planned> = Vec::new();
        let mut old_results = Vec::new();
        let mut staying = spill::Staying::new(&self.wb, self.deferred());
        let mut written = 0;
        let sheets = match place {
            ReplaceIn::Cell(sheet, row, col) => {
                self.check_coords(sheet, row, col)?;
                sheet..sheet + 1
            }
            ReplaceIn::Sheet(sheet) => {
                self.check_coords(sheet, 0, 0)?;
                sheet..sheet + 1
            }
            ReplaceIn::Workbook => 0..self.wb.sheets.len(),
        };
        let named = if options.formulas {
            self.named_columns(sheets.clone(), place, &mut matcher, with, options)?
        } else {
            Vec::new()
        };
        for index in sheets {
            let sheet = &self.wb.sheets[index];
            if place == ReplaceIn::Workbook && !sheet.is_visible() {
                continue;
            }
            let cells = match place {
                ReplaceIn::Cell(_, row, col) => sheet.cells.scan_range((row, col)..=(row, col)),
                _ => sheet.cells.scan(),
            };
            let mut results = Coverage::of(&result_areas(sheet));
            let claims: Vec<_> = spill::claims(sheet).into_iter().map(|c| c.1).collect();
            let mut claims = Coverage::of(&claims);
            let first = plan.len();
            for (&(row, col), cell) in cells {
                if sheet.filtered_out(row)
                    || !matcher.matches_visible(
                        &cell,
                        &self.wb,
                        sheet.hides_formula(&self.wb, &cell),
                    )
                {
                    continue;
                }
                self.check_pivot(sheet, MergedRange::clamped(row, col, row, col))?;
                let is_result = cell.formula.is_none() && results.has(row, col);
                let style = self.wb.style(cell.style_id);
                let change = if is_result
                    || (sheet.protected && !style.unlocked)
                    || sheet.hides_formula(&self.wb, &cell)
                {
                    None
                } else {
                    self.replace_in(&cell, (index, row, col), &matcher, with, options, &named)?
                };
                // Typed content in place of a formula among the results of another one could
                // be lost with them.
                let has_own =
                    cell.formula.is_some() && cell.spill.is_some() && cell.array_range.is_some();
                let is_among = claims.count(row, col) > usize::from(has_own);
                let change = change.filter(|(new, _)| new.formula.is_some() || !is_among);
                let Some((mut change, format)) = change else {
                    report.left += 1;
                    continue;
                };
                if change.fixed_array().is_none() {
                    change.array_range = None;
                    change.spill = self.spill_of((index, row, col), change.formula.as_deref());
                }
                let text = match (&change.formula, &change.value) {
                    (Some(formula), _) => formula.len(),
                    (None, CellValue::Text(text)) => text.len(),
                    (None, value) => value.to_plain_string().len(),
                };
                written += text;
                if text > MAX_CELL_TEXT_CHARS
                    && self.wb.input_text(&change).chars().count() > MAX_CELL_TEXT_CHARS
                    || written > MAX_REPLACED_BYTES
                {
                    return Err(too_long());
                }
                check_length(&change)?;
                let header = sheet
                    .tables
                    .iter()
                    .any(|t| t.is_header_row(row) && t.column_index_for_col(col).is_some());
                let change = if header {
                    // A name of a column is a text, whatever it looks like.
                    let text = cell.value.to_plain_string();
                    let found = matcher.ranges(&text);
                    check_size(&text, &found, with)?;
                    Change::Header(Cell {
                        value: match &cell.value {
                            CellValue::RichText(runs) => {
                                CellValue::RichText(replaced_runs(runs, &found, with).into())
                            }
                            _ => CellValue::text(replaced(&text, &found, with)),
                        },
                        ..Cell::default()
                    })
                } else {
                    Change::Cell((change, format))
                };
                report.cells += 1;
                plan.push(((index, row, col), change));
            }
            let own = plan[first..].iter();
            let places: HashSet<_> = own.map(|&((_, row, col), _)| (row, col)).collect();
            if !places.is_empty() {
                let results = staying.on(&self.wb, index);
                old_results.push(self.old_results(index, &results, &places)?);
            }
        }
        let Some(&((sheet, row, col), _)) = plan.first() else {
            return Ok(report);
        };
        self.apply_replacements(
            plan,
            ArrayBudgetProjection::SetCell {
                sheet,
                row,
                col,
                removes_cell: false,
                adds_cell: false,
            },
            |wb| old_results.iter().for_each(|old| old.take_away(wb)),
        )?;
        Ok(report)
    }

    /// The columns whose header [`Self::replace`] changes.
    fn named_columns(
        &self,
        sheets: Range<usize>,
        place: ReplaceIn,
        matcher: &mut FindMatcher,
        with: &str,
        options: FindOptions,
    ) -> Result<Vec<NamedColumn<'_>>> {
        let mut named = Vec::new();
        for index in sheets {
            let sheet = &self.wb.sheets[index];
            if place == ReplaceIn::Workbook && !sheet.is_visible() {
                continue;
            }
            for table in sheet.tables.iter().filter(|table| table.header_row) {
                let row = table.range.start_row;
                if sheet.filtered_out(row) {
                    continue;
                }
                for (column, col) in (0..table.columns.len()).zip(table.range.start_col..) {
                    let is_there = match place {
                        ReplaceIn::Cell(_, r, c) => (r, c) == (row, col),
                        _ => true,
                    };
                    let Some(cell) = sheet.get_cell(row, col).filter(|_| is_there) else {
                        continue;
                    };
                    let is_hidden = sheet.hides_formula(&self.wb, cell);
                    let is_locked = sheet.protected && !self.wb.style(cell.style_id).unlocked;
                    if is_hidden || is_locked || !matcher.matches_visible(cell, &self.wb, is_hidden)
                    {
                        continue;
                    }
                    let at = (index, row, col);
                    let new = self.replace_in(cell, at, matcher, with, options, &[])?;
                    if new.is_some() {
                        named.push(NamedColumn {
                            sheet: index,
                            table,
                            column,
                        });
                    }
                }
            }
        }
        Ok(named)
    }

    pub(super) fn apply_replacements(
        &mut self,
        plan: Vec<Planned>,
        projection: ArrayBudgetProjection,
        other: impl FnOnce(&mut Workbook),
    ) -> Result<()> {
        let rows: BTreeSet<(usize, u32)> = plan.iter().map(|((s, r, _), _)| (*s, *r)).collect();
        let mut cells = Vec::new();
        let mut named: BTreeMap<usize, BTreeMap<(u32, u32), Cell>> = BTreeMap::new();
        for ((sheet, row, col), change) in plan {
            match change {
                Change::Cell(typed) => cells.push(((sheet, row, col), typed)),
                Change::Header(cell) => {
                    named.entry(sheet).or_default().insert((row, col), cell);
                }
            }
        }
        // One name that does not fit keeps all of the sheets as they are.
        let mut headers = Vec::new();
        for (sheet, named) in &named {
            let new = paste::NewHeaders::plan(&self.wb.sheets[*sheet], named, paste::Links::Kept)?;
            headers.push((*sheet, new));
        }
        let history = self.keep_history();
        let result = self.run_recalc_transaction(projection, |wb| {
            other(wb);
            // Many cells usually get the same few formats.
            let mut styles = BTreeMap::new();
            for ((sheet, row, col), (mut cell, format)) in cells {
                if let Some(format) = format {
                    let old = cell.style_id;
                    cell.style_id = *styles
                        .entry((old, format))
                        .or_insert_with_key(|(old, format)| with_format(wb, *old, format));
                }
                wb.sheets[sheet].set_cell(row, col, cell);
            }
            // The new names go to the formulas that were just replaced, too. Their references to
            // these columns still have the old ones, see [`places_of`].
            for (sheet, new) in headers {
                new.put_typed(wb, sheet);
            }
        });
        if let Err(error) = result {
            self.put_history_back(history);
            return Err(error);
        }
        for (sheet, row) in rows {
            let wraps = |cell: &Cell| self.wb.style(cell.style_id).alignment.wrap_text;
            let own = &self.wb.sheets[sheet];
            let cells = own.cells.range((row, 0)..=(row, u32::MAX));
            if own.rows.get(&row).is_some_and(|spec| spec.fitted)
                || cells.into_iter().any(|(_, cell)| wraps(cell))
            {
                self.refit_rows(sheet, row..=row);
            }
        }
        self.add_to_history(history)
    }

    /// The history before a command, when the workbook is too large to be kept whole.
    pub(super) fn keep_history(&mut self) -> Option<Kept> {
        if approx_workbook_bytes(&self.wb) <= MAX_HISTORY_BYTES {
            return None;
        }
        Some(Kept {
            wb: self.snapshot(),
            recalc: self.recalc.clone(),
            revision: self.revision,
            next_revision: self.next_revision,
            watch: self.watch.clone(),
            undo: std::mem::take(&mut self.undo_stack),
            redo: std::mem::take(&mut self.redo_stack),
            bytes: std::mem::take(&mut self.history_bytes),
        })
    }

    pub(super) fn put_history_back(&mut self, kept: Option<Kept>) {
        if let Some(kept) = kept {
            self.undo_stack = kept.undo;
            self.redo_stack = kept.redo;
            self.history_bytes = kept.bytes;
        }
    }

    /// Make the command one undo step, or take it back when that is not possible.
    pub(super) fn add_to_history(&mut self, kept: Option<Kept>) -> Result<()> {
        let Some(mut kept) = kept else {
            return Ok(());
        };
        let old = Workbook::clone(&kept.wb);
        let change = cell_change::CellChange::between(old, &self.wb);
        let approx_bytes = change.size();
        let parts = self.retained_parts(std::iter::once(&change.shell));
        if approx_bytes.saturating_add(parts) > MAX_HISTORY_BYTES {
            // An edit that waits for an answer is still for the same state.
            self.wb = CurrentBook(kept.wb.clone());
            self.recalc = kept.recalc.clone();
            self.revision = kept.revision;
            self.next_revision = kept.next_revision;
            self.watch = kept.watch.clone();
            self.put_history_back(Some(kept));
            return Err(JadawelError::MalformedContent(
                "This operation is too large to undo.".into(),
            ));
        }
        for entry in kept.redo.drain(..) {
            kept.bytes = kept.bytes.saturating_sub(entry.approx_bytes);
        }
        kept.undo.push_back(UndoEntry {
            state: UndoState::Cells(Box::new(change)),
            recalc: kept.recalc.clone(),
            revision: kept.revision,
            approx_bytes,
        });
        kept.bytes = kept.bytes.saturating_add(approx_bytes);
        self.put_history_back(Some(kept));
        self.trim_history();
        Ok(())
    }

    /// The cell with its text replaced, or `None` when the text is not one that is typed.
    /// References to the columns in `named` stay as they are, and get the new name later.
    fn replace_in(
        &self,
        cell: &Cell,
        at: (usize, u32, u32),
        matcher: &FindMatcher,
        with: &str,
        options: FindOptions,
        named: &[NamedColumn<'_>],
    ) -> Result<Option<Typed>> {
        if cell.formula.is_some() && !options.formulas {
            return Ok(None);
        }
        let old = self.wb.input_text(cell);
        let mut found = matcher.ranges(&old);
        if cell.formula.is_some() && !found.is_empty() {
            let places = places_of(&old, at, named);
            let is_in =
                |r: &Range<usize>| places.iter().any(|p| p.start <= r.start && r.end <= p.end);
            found.retain(|range| !is_in(range));
            if found.is_empty() {
                return Ok(Some((cell.clone(), None)));
            }
            let is_across =
                |r: &Range<usize>| places.iter().any(|p| p.start < r.end && r.start < p.end);
            if found.iter().any(is_across) {
                // Only a part of the reference would stay, and nobody could tell which column
                // it is for.
                tracing::debug!("left a formula with a place that is half in a reference");
                return Ok(None);
            }
        }
        check_size(&old, &found, with)?;
        let new = (!found.is_empty()).then(|| replaced(&old, &found, with));
        if options.formulas || !matches!(cell.value, CellValue::Number(_)) {
            return Ok(new.and_then(|new| self.typed_again(cell, &old, &found, &new, with)));
        }
        // A number is found by what it shows, which may be far from what is typed: 5% is
        // 0.05, and a Hijri date is typed as another one. It must show what was asked for.
        let shown = self.wb.format_cell_value(&cell.value, cell.style_id);
        let places = matcher.ranges(&shown);
        check_size(&shown, &places, with)?;
        let wanted = replaced(&shown, &places, with);
        let typed = new.and_then(|new| self.typed_again(cell, &old, &found, &new, with));
        let show = |(new, format): &Typed| {
            let wb = &self.wb;
            let code = format.as_deref().or(wb.format_code_for(new.style_id));
            let signs = wb.region.signs();
            crate::numfmt::format_value_with(&new.value, code, wb.date_1904, signs).text
        };
        // A chosen clock wraps at midnight. Accept the replacement only if
        // the requested hours reproduce the exact numeric value, including
        // any seconds that the cell's clock might hide.
        let elapsed = |(new, format): &Typed| {
            let CellValue::Number(days) = new.value else {
                return false;
            };
            if days < 1. || format.is_some() {
                return false;
            }
            let code = self.wb.format_code_for(new.style_id).unwrap_or_default();
            !crate::numfmt::is_calendar_date(code)
                && crate::typing::longer_than_a_day(code, days).is_some()
                && crate::typing::read_time(&wanted)
                    .is_some_and(|(seconds, _)| crate::typing::part_of_day(seconds) == days)
        };
        let fits = |new: &Typed| new.0.formula.is_some() || show(new) == wanted || elapsed(new);
        let percent = || {
            let cell = self.percent_again(cell, &shown, &wanted)?;
            Some((cell, None))
        };
        Ok(typed.filter(fits).or_else(|| percent().filter(fits)))
    }

    /// Excel types a percentage as it is shown. That is right here if nothing of the number
    /// is hidden.
    fn percent_again(&self, cell: &Cell, shown: &str, wanted: &str) -> Option<Cell> {
        let code = self.wb.format_code_for(cell.style_id)?;
        if !code.contains('%') {
            return None;
        }
        let id = self.wb.style(cell.style_id).num_fmt_id;
        let value = |text: &str| match crate::shown::through_format(text, code, id) {
            Some(crate::clipboard::ClipContent::Value(value)) => Some(value),
            _ => None,
        };
        if value(shown)? != cell.value {
            return None;
        }
        Some(Cell {
            value: value(wanted)?,
            ..cell.clone()
        })
    }

    /// The cell with `new` typed in it in place of `old`.
    fn typed_again(
        &self,
        cell: &Cell,
        old: &str,
        found: &[Range<usize>],
        new: &str,
        with: &str,
    ) -> Option<Typed> {
        let depth = self.eval_limits.max_depth;
        let valid = |formula: &str| self.wb.parse_formula(formula, depth).is_ok();
        let region = self.wb.region;
        let typed_formula = |text: &str| {
            let formula = region.typed_formula(text.trim()).ok();
            formula.map(|formula| formula.into_owned())
        };
        let formula = |text: &str| {
            let formula = typed_formula(text.strip_prefix('=')?)?;
            (!formula.is_empty()).then(|| Arc::<str>::from(&*formula))
        };
        let style = self.wb.style(cell.style_id);
        let is_text = matches!(cell.value, CellValue::Text(_) | CellValue::RichText(_));
        // Text that looks like something else, and was kept as text, stays text.
        let literal = cell.formula.is_none()
            && is_text
            && (style.quote_prefix
                || self.wb.format_code_for(cell.style_id) == Some("@")
                || is_code(old)
                || self.wb.text_needs_quote_prefix(old));
        if !literal {
            if new
                .strip_prefix('=')
                .is_some_and(|f| typed_formula(f).is_none())
            {
                return None;
            }
            if let Some(formula) = formula(new) {
                let was_valid = cell.formula.as_deref().is_none_or(valid);
                if was_valid && !valid(&formula) {
                    return None;
                }
                let cell = Cell {
                    value: CellValue::Empty,
                    formula: Some(formula),
                    ..cell.clone()
                };
                return Some((cell, None));
            }
            if cell.formula.is_some() && cell.fixed_array().is_some() {
                // The other cells of the array would be left without their formula.
                return None;
            }
        }
        // A number gets the format that it gets when it is typed: 30:00 in a cell with 10:00.
        let typed = || crate::typing::typed(&self.wb, cell.style_id, new);
        let (value, format) = match &cell.value {
            _ if new.is_empty() => (CellValue::Empty, None),
            CellValue::RichText(runs) if cell.formula.is_none() => {
                let runs = replaced_runs(runs, found, with);
                match typed() {
                    (CellValue::Text(_), _) => (CellValue::RichText(runs.into()), None),
                    _ if literal => (CellValue::RichText(runs.into()), None),
                    typed => typed,
                }
            }
            _ if literal => (CellValue::text(new), None),
            _ => typed(),
        };
        let cell = Cell {
            value,
            formula: None,
            ..cell.clone()
        };
        Some((cell, format))
    }
}

mod spelling;
pub use spelling::TextPlace;

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> RichTextRun {
        RichTextRun {
            text: text.into(),
            font: None,
        }
    }

    #[test]
    fn runs_keep_their_fonts() {
        let runs = [run("one "), run("two"), run(" three")];
        let text: String = runs.iter().map(|r| r.text.as_ref()).collect();
        let check = |query: &str, with: &str| {
            let found = FindMatcher::with(query, FindOptions::default()).ranges(&text);
            let out = replaced_runs(&runs, &found, with);
            let joined: String = out.iter().map(|r| r.text.as_ref()).collect();
            assert_eq!(joined, replaced(&text, &found, with));
            out.iter().map(|r| r.text.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(check("two", "2"), ["one ", "2", " three"]);
        assert_eq!(check("e two t", "-"), ["on-", "hree"]);
        assert_eq!(check("two", ""), ["one ", " three"]);
        assert_eq!(check("e", "E"), ["onE ", "two", " thrEE"]);
    }
}

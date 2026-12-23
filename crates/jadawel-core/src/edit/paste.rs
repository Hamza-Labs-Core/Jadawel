// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::clipboard::{shown_value, Clip, ClipCell, ClipContent, ClipFormula};
use crate::formula::{parse_formula, Expr};
use crate::model::Hyperlink;
use std::collections::{BTreeSet, HashMap};

/// Shown when a paste would change part of a merged cell. Same wording as Excel.
pub const PASTE_MERGE_MESSAGE: &str = "We can't do that to a merged cell.";
/// Shown when the copied cells reach past the last row or column.
pub const PASTE_SPACE_MESSAGE: &str = "The copied cells do not fit here.";
/// Shown when merged cells or an array formula would be torn by rows that a filter hides.
pub const PASTE_FILTER_MESSAGE: &str = "Clear the filter before pasting merged cells.";

/// What a paste takes from the copied cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteMode {
    /// Values, formulas and formats.
    All,
    /// Values only. Formulas become their results, and the cells keep their formats.
    Values,
}

/// What a paste did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteReport {
    /// From the first to the last cell that was pasted.
    pub range: MergedRange,
    /// Formulas of another app or workbook that were pasted as their results, because
    /// they need a sheet, a name or a table that is not here.
    pub formulas_as_values: usize,
}

/// The format of a pasted cell, before it has a number in this workbook.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Format {
    /// One of the copied formats.
    Copied(usize),
    /// The format that the cell had, perhaps with a number format that the text calls for.
    Kept {
        style: usize,
        content: bool,
        code: Option<&'static str>,
    },
}

type Planned = ((u32, u32), Option<(Cell, Format)>);

fn refuse<T>(message: &str) -> Result<T> {
    Err(JadawelError::MalformedContent(message.into()))
}

impl EditSession {
    /// Paste copied cells at the start of `selection`, in one undo step. As in Excel, a
    /// selection that is a whole number of times larger than the copy is filled with it.
    ///
    /// Rows that a filter hides are never changed: the copied rows go to the next visible
    /// ones. If anything stands in the way, such as part of a merged cell or of an array
    /// formula, nothing changes at all.
    pub fn paste(
        &mut self,
        sheet_idx: usize,
        selection: MergedRange,
        clip: &Clip,
        mode: PasteMode,
    ) -> Result<PasteReport> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, selection.end_row, selection.end_col)?;
        let trimmed;
        let clip = if u64::from(clip.rows) * u64::from(clip.cols) > MAX_RANGE_EDIT_CELLS as u64 {
            trimmed = clip.trimmed();
            &trimmed
        } else {
            clip
        };
        let sheet = &self.wb.sheets[sheet_idx];
        let (rows, cols) = paste_target(sheet, selection, clip)?;
        let target = MergedRange {
            start_row: rows[0],
            start_col: cols.start,
            end_row: rows[rows.len() - 1],
            end_col: cols.end - 1,
        };
        self.check_array_edit(sheet_idx, target)?;

        // A single cell pasted on a merged one takes its place and leaves it merged.
        let on_merge = (clip.rows, clip.cols, rows.len(), cols.len()) == (1, 1, 1, 1);
        let formatted = clip.formatted && mode == PasteMode::All;
        let merges = if formatted && !on_merge {
            Some(plan_merges(sheet, clip, &rows, &cols, target)?)
        } else {
            None
        };
        let covered = if merges.is_some() {
            BTreeSet::new()
        } else {
            covered_cells(sheet, target)
        };

        let mut as_values = 0;
        let mut usable: HashMap<Arc<str>, bool> = HashMap::new();
        let mut planned: Vec<Planned> = Vec::with_capacity(rows.len() * cols.len());
        let mut net_added = 0isize;
        for (i, &row) in rows.iter().enumerate() {
            for col in cols.clone() {
                let key = (i as u32 % clip.rows, (col - cols.start) % clip.cols);
                let copied = clip.cells.get(&key);
                let blank = copied.is_none_or(ClipCell::is_blank);
                if covered.contains(&(row, col)) {
                    if !blank {
                        return refuse(PASTE_MERGE_MESSAGE);
                    }
                    continue;
                }
                let old = sheet.get_cell(row, col);
                let next = match copied {
                    // A short line of text says nothing about the cells after it.
                    None if !clip.formatted => continue,
                    None if formatted => None,
                    None => kept_format(old),
                    Some(copied) => {
                        let formula = match &copied.formula {
                            Some(f) if mode == PasteMode::All => {
                                let ok = !clip.foreign
                                    || *usable.entry(f.text.clone()).or_insert_with(|| {
                                        self.understands_formula(sheet_idx, &f.text)
                                    });
                                as_values += usize::from(!ok);
                                ok.then(|| moved_formula(sheet, f, row, col)).transpose()?
                            }
                            _ => None,
                        };
                        let code = old.map_or(Some("General"), |cell| {
                            self.wb.format_code_for(cell.style_id)
                        });
                        let own_format = formatted.then_some(copied.style);
                        let pasted = Pasted::new(copied, formula, clip.foreign);
                        pasted.cell(own_format, old, code.unwrap_or("General"), &self.wb)
                    }
                };
                if next.as_ref().is_some_and(|(cell, _)| {
                    matches!(&cell.value, CellValue::Text(t) if t.chars().count() > MAX_CELL_TEXT_CHARS)
                }) {
                    return Err(JadawelError::SecurityLimit(
                        "cell text exceeds maximum character limit".to_string(),
                    ));
                }
                match (old.is_some(), next.is_some()) {
                    (false, true) => net_added += 1,
                    (true, false) => net_added -= 1,
                    _ => {}
                }
                planned.push(((row, col), next));
            }
        }
        if mode == PasteMode::All {
            plan_arrays(clip, &rows, &cols, &mut planned);
        }
        if self.total_cells().saturating_add_signed(net_added) > MAX_EDIT_WORKBOOK_CELLS {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".to_string(),
            ));
        }

        let projection = ArrayBudgetProjection::FillRange {
            sheet: sheet_idx,
            r_lo: target.start_row,
            r_hi: target.end_row,
            c_lo: target.start_col,
            c_hi: target.end_col,
            net_added,
        };
        self.run_recalc_transaction(projection, |wb| {
            let mut styles: HashMap<Format, usize> = HashMap::new();
            let mut written = Vec::with_capacity(planned.len());
            let mut last_content = None;
            for (key, next) in planned {
                written.push(key);
                let Some((mut cell, format)) = next else {
                    wb.sheets[sheet_idx].cells.remove(&key);
                    continue;
                };
                cell.style_id = match styles.get(&format) {
                    Some(&style) => style,
                    None => {
                        let style = format_style(wb, clip, &format);
                        styles.insert(format, style);
                        style
                    }
                };
                if !cell.value.is_empty() || cell.formula.is_some() {
                    last_content = Some(key.0);
                }
                wb.sheets[sheet_idx].set_cell(key.0, key.1, cell);
            }
            let sheet = &mut wb.sheets[sheet_idx];
            if let Some(merges) = merges {
                sheet.merged_cells.retain(|&m| !ranges_intersect(m, target));
                sheet.merged_cells.extend(merges);
            }
            rename_table_headers(wb, sheet_idx, &written);
            let sheet = &mut wb.sheets[sheet_idx];
            if let Some(last) = last_content {
                extend_tables(sheet, &rows, last, target);
            }
            recompute_sheet_extents(sheet);
        })?;
        Ok(PasteReport {
            range: target,
            formulas_as_values: as_values,
        })
    }

    /// Whether a formula from elsewhere means the same in this workbook. One that needs
    /// another sheet, a name or a table would silently read the wrong cells.
    fn understands_formula(&self, sheet: usize, formula: &str) -> bool {
        fn check(expr: &Expr, known: &impl Fn(&str) -> bool) -> bool {
            match expr {
                Expr::Number(_) | Expr::Text(_) | Expr::Bool(_) | Expr::Error(_) => true,
                Expr::CellRef { sheet, .. } | Expr::RangeRef { sheet, .. } => sheet.is_none(),
                Expr::Name(name) => known(name),
                Expr::ExternalInert(_) | Expr::StructuredRef(_) => false,
                Expr::Unary { expr, .. } => check(expr, known),
                Expr::Binary { left, right, .. } => check(left, known) && check(right, known),
                Expr::Call { args, .. } => args.iter().all(|arg| check(arg, known)),
            }
        }
        parse_formula(formula, self.eval_limits.max_depth)
            .is_ok_and(|expr| check(&expr, &|name| self.wb.resolve_name(sheet, name).is_some()))
    }
}

/// The rows and columns to paste on: as many visible rows as are needed, and the whole
/// selection if it holds the copy a whole number of times.
fn paste_target(
    sheet: &Sheet,
    selection: MergedRange,
    clip: &Clip,
) -> Result<(Vec<u32>, std::ops::Range<u32>)> {
    if clip.rows == 0 || clip.cols == 0 {
        return refuse("Nothing to paste.");
    }
    // A selected merged cell counts as one cell.
    let single = sheet.merged_cells.contains(&selection);
    let visible = (selection.start_row..=selection.end_row).filter(|&r| !sheet.filtered_out(r));
    let selected_rows = if single { 1 } else { visible.count() as u32 };
    if selected_rows == 0 {
        return refuse("Select a visible row.");
    }
    let selected_cols = if single {
        1
    } else {
        selection.end_col - selection.start_col + 1
    };
    let times = |selected: u32, copied: u32| match selected {
        1 => Some(1),
        _ if selected.is_multiple_of(copied) => Some(selected / copied),
        _ => None,
    };
    let (down, across) = times(selected_rows, clip.rows)
        .zip(times(selected_cols, clip.cols))
        .unwrap_or((1, 1));
    let (count, width) = (
        u64::from(clip.rows) * u64::from(down),
        u64::from(clip.cols) * u64::from(across),
    );
    if count * width > MAX_RANGE_EDIT_CELLS as u64 {
        return Err(JadawelError::SecurityLimit(
            "pasted range exceeds maximum cell count".to_string(),
        ));
    }
    let end_col = u64::from(selection.start_col) + width;
    let rows: Vec<u32> = (selection.start_row..MAX_EXCEL_ROWS)
        .filter(|&r| !sheet.filtered_out(r))
        .take(count as usize)
        .collect();
    if rows.len() < count as usize || end_col > u64::from(MAX_EXCEL_COLS) {
        return refuse(PASTE_SPACE_MESSAGE);
    }
    Ok((rows, selection.start_col..end_col as u32))
}

/// Whether nothing is hidden between two pasted rows, given by position.
fn unbroken(rows: &[u32], first: usize, last: usize) -> bool {
    (rows[last] - rows[first]) as usize == last - first
}

/// Merges of the copy at every place it is pasted, once those there can go.
fn plan_merges(
    sheet: &Sheet,
    clip: &Clip,
    rows: &[u32],
    cols: &std::ops::Range<u32>,
    target: MergedRange,
) -> Result<Vec<MergedRange>> {
    for m in &sheet.merged_cells {
        if !ranges_intersect(*m, target) {
            continue;
        }
        let inside =
            target.contains(m.start_row, m.start_col) && target.contains(m.end_row, m.end_col);
        if !inside || (m.start_row..=m.end_row).any(|r| sheet.filtered_out(r)) {
            return refuse(PASTE_MERGE_MESSAGE);
        }
    }
    let mut merges = Vec::new();
    for top in (0..rows.len()).step_by(clip.rows as usize) {
        for left in cols.clone().step_by(clip.cols as usize) {
            for m in &clip.merges {
                let (first, last) = (top + m.start_row as usize, top + m.end_row as usize);
                if !unbroken(rows, first, last) {
                    return refuse(PASTE_FILTER_MESSAGE);
                }
                merges.push(MergedRange {
                    start_row: rows[first],
                    start_col: left + m.start_col,
                    end_row: rows[last],
                    end_col: left + m.end_col,
                });
            }
        }
    }
    if merges.is_empty() {
        return Ok(merges);
    }
    check_opaque_table_collision(sheet, |table| {
        table.range_hint.is_none_or(|r| ranges_intersect(r, target))
    })?;
    if sheet
        .tables
        .iter()
        .any(|t| merges.iter().any(|&m| ranges_intersect(t.range, m)))
    {
        return refuse(MERGE_IN_TABLE_MESSAGE);
    }
    Ok(merges)
}

/// Cells of the target that a merged cell hides.
fn covered_cells(sheet: &Sheet, target: MergedRange) -> BTreeSet<(u32, u32)> {
    let mut covered = BTreeSet::new();
    for m in &sheet.merged_cells {
        if !ranges_intersect(*m, target) {
            continue;
        }
        for r in m.start_row.max(target.start_row)..=m.end_row.min(target.end_row) {
            for c in m.start_col.max(target.start_col)..=m.end_col.min(target.end_col) {
                if (r, c) != (m.start_row, m.start_col) {
                    covered.insert((r, c));
                }
            }
        }
    }
    covered
}

/// An emptied cell that keeps its format, or `None` if it has none.
fn kept_format(old: Option<&Cell>) -> Option<(Cell, Format)> {
    let style = old.map(|cell| cell.style_id).filter(|&style| style != 0)?;
    let format = Format::Kept {
        style,
        content: false,
        code: None,
    };
    Some((Cell::default(), format))
}

/// The formula as it reads in its new place.
fn moved_formula(sheet: &Sheet, f: &ClipFormula, row: u32, col: u32) -> Result<Arc<str>> {
    let (down, right) = (
        i64::from(row) - i64::from(f.row),
        i64::from(col) - i64::from(f.col),
    );
    let mut text = shift_formula_relative(&f.text, down, right);
    if let Some(name) = &f.table {
        let here = sheet.tables.iter().find(|t| t.range.contains(row, col));
        if here.is_none_or(|t| *t.display_name != **name) {
            text = name_table(&text, name);
        }
    }
    if text.chars().count() > MAX_CELL_TEXT_CHARS {
        return Err(JadawelError::SecurityLimit(
            "cell text exceeds maximum character limit".to_string(),
        ));
    }
    Ok(text.into())
}

/// Outside its table, `[@Price]` has to say which table it means.
pub(super) fn name_table(formula: &str, table: &str) -> String {
    let mut out = String::with_capacity(formula.len());
    let mut i = 0;
    let mut quoted = false;
    while let Some(ch) = formula[i..].chars().next() {
        quoted ^= ch == '"';
        if ch == '[' && !quoted {
            if let Some(end) = skip_structured_ref_brackets(formula, i) {
                let before = formula[..i].chars().next_back();
                if before.is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '\\'))) {
                    out.push_str(table);
                }
                out.push_str(&formula[i..end]);
                i = end;
                continue;
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// One copied cell on its way into the sheet.
struct Pasted<'a> {
    content: &'a ClipContent,
    formula: Option<Arc<str>>,
    hyperlink: Option<Arc<Hyperlink>>,
    /// Keep the result of the other app, in case the formula cannot be worked out here.
    keep_result: bool,
}

impl<'a> Pasted<'a> {
    fn new(copied: &'a ClipCell, formula: Option<Arc<str>>, foreign: bool) -> Self {
        Self {
            content: &copied.content,
            formula,
            hyperlink: copied.hyperlink.clone(),
            keep_result: foreign,
        }
    }

    /// The cell with its copied format, or with the one it had. `code` is the number
    /// format of the old one.
    fn cell(
        self,
        copied_style: Option<usize>,
        old: Option<&Cell>,
        code: &str,
        wb: &Workbook,
    ) -> Option<(Cell, Format)> {
        let mut formula = self.formula;
        let mut wanted = None;
        let code = if copied_style.is_some() {
            "General"
        } else {
            code
        };
        let value = match self.content {
            ClipContent::Value(value) => value.clone(),
            ClipContent::Date(iso) => {
                match crate::hijri::parse_iso_datetime_to_serial(iso, wb.date_1904) {
                    Some(serial) if serial >= 0.0 => {
                        wanted = Some("yyyy-mm-dd");
                        CellValue::Number(serial)
                    }
                    _ => CellValue::text(iso.as_str()),
                }
            }
            ClipContent::Shown(text) if text.is_empty() => CellValue::Empty,
            ClipContent::Shown(text) if code == "@" => CellValue::text(text.as_str()),
            ClipContent::Shown(text) => {
                let typed = text.strip_prefix('=').map(str::trim);
                if let Some(expr) = typed.filter(|e| parse_formula(e, 64).is_ok()) {
                    formula = Some(expr.into());
                    CellValue::Empty
                } else if let Some((number, shows)) = shown_value(text, wb.date_1904) {
                    wanted = Some(shows);
                    CellValue::Number(number)
                } else {
                    parse_literal_input(text)
                }
            }
        };
        let value = if formula.is_some() && !self.keep_result {
            CellValue::Empty
        } else {
            value
        };
        let blank = value.is_empty() && formula.is_none();
        if blank && copied_style.is_none() {
            return kept_format(old);
        }
        if blank && copied_style == Some(0) && self.hyperlink.is_none() {
            return None;
        }
        // Dates and grouped numbers from text are shown that way, unless the cell
        // already has a number format.
        let wanted = wanted.filter(|w| code == "General" && *w != "General");
        let format = match copied_style {
            Some(style) => Format::Copied(style),
            None => Format::Kept {
                style: old.map_or(0, |cell| cell.style_id),
                content: true,
                code: wanted,
            },
        };
        let cell = Cell {
            value,
            formula,
            hyperlink: match copied_style {
                Some(_) => self.hyperlink,
                None => old.and_then(|cell| cell.hyperlink.clone()),
            },
            ..Cell::default()
        };
        Some((cell, format))
    }
}

/// Array formulas that were copied whole are pasted as arrays. The results around the
/// first cell follow from the recalculation.
fn plan_arrays(clip: &Clip, rows: &[u32], cols: &std::ops::Range<u32>, planned: &mut [Planned]) {
    let arrays: Vec<_> = clip
        .cells
        .iter()
        .filter_map(|(&at, cell)| Some((at, cell.array?)))
        .collect();
    if arrays.is_empty() {
        return;
    }
    for top in (0..rows.len()).step_by(clip.rows as usize) {
        for left in cols.clone().step_by(clip.cols as usize) {
            for &((r, c), (down, across)) in &arrays {
                let (first, last) = (top + r as usize, top + (r + down) as usize - 1);
                if last >= rows.len() || !unbroken(rows, first, last) {
                    continue;
                }
                let at = (rows[first], left + c);
                let Ok(i) = planned.binary_search_by_key(&at, |(key, _)| *key) else {
                    continue;
                };
                if let Some((cell, _)) = &mut planned[i].1 {
                    if cell.formula.is_some() {
                        cell.array_range = Some(MergedRange {
                            start_row: at.0,
                            start_col: at.1,
                            end_row: rows[last],
                            end_col: at.1 + across - 1,
                        });
                    }
                }
            }
        }
    }
}

fn format_style(wb: &mut Workbook, clip: &Clip, format: &Format) -> usize {
    match *format {
        Format::Copied(style) => intern_style_in(wb, clip.styles[style].clone()),
        Format::Kept {
            style,
            content,
            code,
        } => {
            let old = wb.style(style);
            // The mark that keeps typed text from becoming a number ends with that text.
            if code.is_none() && !(content && old.quote_prefix) {
                return style;
            }
            let mut next = old.clone();
            next.quote_prefix &= !content;
            if let Some(code) = code {
                next.num_fmt_id = 0;
                next.num_fmt_code = Some(code.into());
            }
            intern_style_in(wb, next)
        }
    }
}

/// Header cells name the columns of their table: give each a text that no other column
/// has, and carry new names over to the formulas that use them.
fn rename_table_headers(wb: &mut Workbook, sheet_idx: usize, written: &[(u32, u32)]) {
    let sheet = &mut wb.sheets[sheet_idx];
    let mut renamed: Vec<(String, String, MergedRange, String, String)> = Vec::new();
    for t in 0..sheet.tables.len() {
        let range = sheet.tables[t].range;
        for col in range.start_col..=range.end_col {
            let at = (range.start_row, col);
            if !sheet.tables[t].header_row || written.binary_search(&at).is_err() {
                continue;
            }
            let table = &mut sheet.tables[t];
            let i = (col - range.start_col) as usize;
            let old = sheet.cells.get(&at);
            let text = old.map_or(String::new(), |cell| cell.value.to_plain_string());
            let style_id = old.map_or(0, |cell| cell.style_id);
            let wanted = (!text.trim().is_empty()).then_some(text.as_str());
            let name = table.unique_column_name(wanted, Some(i));
            if let Some(column) = table.columns.get_mut(i).filter(|c| c.name != name) {
                let before = std::mem::replace(&mut column.name, name.clone());
                table.dirty = true;
                renamed.push((
                    table.display_name.clone(),
                    table.name.clone(),
                    range,
                    before,
                    name.clone(),
                ));
            }
            let cell = Cell {
                value: CellValue::text(name),
                style_id,
                ..Cell::default()
            };
            sheet.set_cell(at.0, at.1, cell);
        }
    }
    for (display, internal, range, old_col, new_col) in &renamed {
        let rename = |table_name, rewrite_unqualified| StructuredRefRewrite::RenameColumn {
            table_name,
            old_col,
            new_col,
            rewrite_unqualified,
        };
        rewrite_workbook_structured_refs(wb, Some((sheet_idx, *range)), &rename(display, true));
        if !internal.eq_ignore_ascii_case(display) {
            rewrite_workbook_structured_refs(wb, None, &rename(internal, false));
        }
    }
}

/// A table grows over rows that are pasted right below it, as it does when typing there.
fn extend_tables(sheet: &mut Sheet, rows: &[u32], last: u32, target: MergedRange) {
    for t in 0..sheet.tables.len() {
        let table = &sheet.tables[t];
        let end = table.range.end_row;
        let starts = table.range.start_row..=end + 1;
        if table.total_row || last <= end || !starts.contains(&target.start_row) {
            continue;
        }
        let new = MergedRange {
            start_row: end + 1,
            end_row: last,
            ..table.range
        };
        let below = rows.partition_point(|&r| r <= end);
        let to = rows.partition_point(|&r| r <= last) - 1;
        if new.start_col > target.end_col
            || new.end_col < target.start_col
            || rows[below] != end + 1
            || !unbroken(rows, below, to)
        {
            continue;
        }
        let others = sheet.tables.iter().enumerate();
        let blocked = others
            .filter(|(i, _)| *i != t)
            .any(|(_, other)| ranges_intersect(other.range, new))
            || sheet.merged_cells.iter().any(|&m| ranges_intersect(m, new));
        if !blocked {
            extend_table(&mut sheet.tables[t], last);
        }
    }
}

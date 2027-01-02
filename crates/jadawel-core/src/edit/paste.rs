// SPDX-License-Identifier: MPL-2.0
mod snapshot;
use super::copy_rules::Landing;
use super::*;
use crate::clipboard::{
    shown_value, Clip, ClipCell, ClipContent, ClipFormula, Lost, StyleIndex, DAYS_1904, NO_DAY,
};
use crate::formula::{is_newer, parse_formula, Expr};
use crate::model::Hyperlink;
use crate::numfmt::format_value_with;
use std::collections::BTreeSet;

/// Shown when a paste would change part of a merged cell. Same wording as Excel.
pub const PASTE_MERGE_MESSAGE: &str = "We can't do that to a merged cell.";
/// Shown when the copied cells reach past the last row or column.
pub const PASTE_SPACE_MESSAGE: &str = "The copied cells do not fit here.";
/// Shown when merged cells or an array formula would be torn by rows that a filter hides.
pub const PASTE_FILTER_MESSAGE: &str = "Clear the filter before pasting merged cells.";

/// Shown when rows that a filter hides are between those of an array formula.
pub const PASTE_ARRAY_FILTER_MESSAGE: &str = "Clear the filter before pasting an array formula.";
/// Shown when an array formula would be in a table, where Excel does not open it.
pub const ARRAY_IN_TABLE_MESSAGE: &str = "This array formula cannot be placed in a table.";

/// Excel refuses a file with 250 custom number formats, and opens one with this many.
const MAX_NUMBER_FORMATS: usize = 200;
/// The most cell formats that Excel says it can have in a workbook.
/// Shown when pasted cells would bring the workbook over one of these.
pub const PASTE_NUMBER_FORMATS_MESSAGE: &str =
    "These cells have more number formats than Excel can keep in a workbook. Paste only their values.";
pub const PASTE_CELL_FORMATS_MESSAGE: &str =
    "These cells have more formats than Excel can keep in a workbook. Paste only their values.";

/// What a paste takes from the copied cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteMode {
    /// Values, formulas and formats.
    All,
    /// Values only. Formulas become their results, and the cells keep their formats.
    Values,
    Formulas,
    Formats,
    Notes,
    Rules,
    ColumnWidths,
    FormulasAndNumberFormats,
    ValuesAndNumberFormats,
    Link,
    Picture,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PasteOperation {
    #[default]
    None,
    Add,
    Subtract,
    Multiply,
    Divide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteOptions {
    pub mode: PasteMode,
    pub operation: PasteOperation,
    pub skip_blanks: bool,
    pub transpose: bool,
}
impl Default for PasteOptions {
    fn default() -> Self {
        Self {
            mode: PasteMode::All,
            operation: PasteOperation::None,
            skip_blanks: false,
            transpose: false,
        }
    }
}

pub(super) fn transpose_range(m: &mut MergedRange) {
    std::mem::swap(&mut m.start_row, &mut m.start_col);
    std::mem::swap(&mut m.end_row, &mut m.end_col);
}

fn transposed(source: &Clip) -> Clip {
    let mut clip = source.clone();
    std::mem::swap(&mut clip.rows, &mut clip.cols);
    clip.cells = clip
        .cells
        .into_iter()
        .map(|((r, c), mut cell)| {
            cell.array = cell.array.map(|(h, w)| (w, h));
            ((c, r), cell)
        })
        .collect();
    clip.notes = clip
        .notes
        .into_iter()
        .map(|((r, c), v)| ((c, r), v))
        .collect();
    for m in &mut clip.merges {
        transpose_range(m);
    }
    if let Some(rules) = &mut clip.rules {
        rules.transpose();
    }
    clip.entries.transpose();
    clip
}

fn combine(old: Option<&Cell>, new: &mut Cell, op: PasteOperation) {
    let left = old.map_or(&CellValue::Empty, |cell| &cell.value);
    let number = |v: &CellValue| match v {
        CellValue::Number(n) => Some(*n),
        CellValue::Empty => Some(0.),
        _ => None,
    };
    let (Some(a), Some(b)) = (number(left), number(&new.value)) else {
        return;
    };
    let (symbol, result) = match op {
        PasteOperation::None => return,
        PasteOperation::Add => ("+", a + b),
        PasteOperation::Subtract => ("-", a - b),
        PasteOperation::Multiply => ("*", a * b),
        PasteOperation::Divide => ("/", a / b),
    };
    let lhs = old.and_then(|c| c.formula.as_deref());
    if lhs.is_some() || new.formula.is_some() {
        let x = lhs.map_or_else(|| a.to_string(), str::to_owned);
        let y = new
            .formula
            .as_deref()
            .map_or_else(|| b.to_string(), str::to_owned);
        new.formula = Some(format!("({x}){symbol}({y})").into());
    }
    new.value = if op == PasteOperation::Divide && b == 0. {
        CellValue::Error(CellError::Div0)
    } else if result.is_finite() {
        CellValue::Number(result)
    } else {
        CellValue::Error(CellError::Num)
    };
}

/// What a paste did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteReport {
    /// From the first to the last cell that was pasted.
    pub range: MergedRange,
    /// Formulas that were pasted as their results: those of another app or workbook that
    /// need a sheet, a name or a table that is not here, and those on a table header.
    pub formulas_as_values: usize,
    /// Cells of an array formula that was not copied whole, pasted as their results.
    pub arrays_as_values: usize,
    /// Formatting rules that could not go along.
    pub rules_left: usize,
    /// The same for rules that say what may be typed.
    pub entries_left: usize,
    /// The cells keep the formatting rules they had, because these could not be changed.
    pub rules_kept: bool,
}

/// The format of a pasted cell, before it has a number in this workbook.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Format {
    /// One of the copied formats.
    Copied(usize),
    Number(usize, usize),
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

fn too_large<T>() -> Result<T> {
    Err(JadawelError::SecurityLimit(
        "pasted range exceeds maximum cell count".to_string(),
    ))
}

/// Header cells of the tables in a range. They only hold text, which names a column.
pub(super) struct Headers(Vec<MergedRange>);

impl Headers {
    pub fn of(sheet: &Sheet, target: MergedRange) -> Self {
        let headers = sheet.tables.iter().filter(|t| t.header_row);
        let headers = headers.map(|t| MergedRange {
            end_row: t.range.start_row,
            ..t.range
        });
        Self(headers.filter(|h| ranges_intersect(*h, target)).collect())
    }

    pub fn contain(&self, row: u32, col: u32) -> bool {
        self.0.iter().any(|h| h.contains(row, col))
    }
}

/// What a table header says for a value that is `shown` like this. A text keeps its fonts.
pub(super) fn as_header(value: &CellValue, shown: String) -> CellValue {
    match value {
        CellValue::RichText(_) if value.to_plain_string() == shown => value.clone(),
        _ => CellValue::text(shown),
    }
}

/// A copied cell as a table header takes it: the text that it shows.
fn header_text(copied: &ClipCell, style: &CellStyle, wb: &Workbook) -> ClipCell {
    let built_in = crate::numfmt::builtin_format_code(style.num_fmt_id);
    let code = style.num_fmt_code.as_deref().or(built_in);
    let signs = wb.region.signs();
    let show = |value: &CellValue| format_value_with(value, code, wb.date_1904, signs).text;
    let shown = match &copied.content {
        ClipContent::Shown(text) => text.clone(),
        ClipContent::Date(iso) => date_value(iso, wb).map_or(iso.clone(), |value| show(&value)),
        ClipContent::Serial(n) => show(&serial_value(*n, wb)),
        ClipContent::Value(value) => show(value),
    };
    ClipCell {
        content: ClipContent::Value(match &copied.content {
            _ if shown.is_empty() => CellValue::Empty,
            ClipContent::Value(value) => as_header(value, shown),
            _ => CellValue::text(shown),
        }),
        formula: None,
        array: None,
        spilled: false,
        ..copied.clone()
    }
}

/// An ISO date in the date system of the workbook. `None` for a day that it does not have.
fn date_value(iso: &str, wb: &Workbook) -> Option<CellValue> {
    // A time alone is the same in both.
    let date_1904 = wb.date_1904 && !iso.starts_with(NO_DAY);
    let serial = crate::hijri::parse_iso_datetime_to_serial(iso, date_1904)?;
    (serial >= 0.0).then_some(CellValue::Number(serial))
}

/// A date that counts from 1900, in the date system of the workbook.
fn serial_value(n: f64, wb: &Workbook) -> CellValue {
    if !wb.date_1904 || n < 1.0 {
        return CellValue::Number(n);
    }
    if n >= DAYS_1904 {
        return CellValue::Number(n - DAYS_1904);
    }
    match crate::shown::date_content(n, n.fract() != 0.0) {
        Some(ClipContent::Date(iso)) => CellValue::text(iso),
        _ => CellValue::Number(n),
    }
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
        self.paste_special(
            sheet_idx,
            selection,
            clip,
            PasteOptions {
                mode,
                ..Default::default()
            },
        )
    }

    /// Plan all changes before committing one undo step. In RTL sheets increasing
    /// column indices move left from the selection's logical start.
    pub fn paste_special(
        &mut self,
        sheet_idx: usize,
        selection: MergedRange,
        clip: &Clip,
        options: PasteOptions,
    ) -> Result<PasteReport> {
        self.ensure_editable()?;
        let PasteOptions {
            mode,
            operation,
            skip_blanks,
            transpose,
        } = options;
        let formulas = matches!(
            mode,
            PasteMode::All | PasteMode::Formulas | PasteMode::FormulasAndNumberFormats
        );
        let numbers = matches!(
            mode,
            PasteMode::FormulasAndNumberFormats | PasteMode::ValuesAndNumberFormats
        );
        if clip.too_large {
            return too_large();
        }
        if skip_blanks && u64::from(clip.rows) * u64::from(clip.cols) > MAX_RANGE_EDIT_CELLS as u64
        {
            let smaller = clip.trimmed();
            if (smaller.rows, smaller.cols) != (clip.rows, clip.cols) {
                return self.paste_special(sheet_idx, selection, &smaller, options);
            }
        }
        let rotated;
        let clip = if transpose {
            rotated = transposed(clip);
            &rotated
        } else {
            clip
        };
        self.check_coords(sheet_idx, selection.end_row, selection.end_col)?;
        // Whole rows and columns are mostly empty. What was copied but not filled only
        // clears the cells that it lands on.
        let trimmed;
        let (filled_rows, filled_cols) =
            if u64::from(clip.rows) * u64::from(clip.cols) > MAX_RANGE_EDIT_CELLS as u64 {
                trimmed = clip.trimmed();
                (trimmed.rows, trimmed.cols)
            } else {
                (clip.rows, clip.cols)
            };
        let sheet = &self.wb.sheets[sheet_idx];
        let (rows, cols) = paste_target(sheet, selection, clip, (filled_rows, filled_cols))?;
        let target = MergedRange {
            start_row: rows[0],
            start_col: cols.start,
            end_row: rows[rows.len() - 1],
            end_col: cols.end - 1,
        };
        let report = PasteReport {
            range: target,
            formulas_as_values: 0,
            arrays_as_values: 0,
            rules_left: 0,
            entries_left: 0,
            rules_kept: false,
        };
        if mode == PasteMode::ColumnWidths {
            self.check_cols(sheet_idx, &(cols.start..=target.end_col))?;
            if clip.widths.is_empty() || transpose {
                return refuse("Copy columns in this workbook first.");
            }
            // The journal keeps column metadata in its workbook shell. No cell inputs change.
            self.edit_cells(ArrayBudgetProjection::None, |wb| {
                for (i, col) in cols.enumerate() {
                    let spec = wb.sheets[sheet_idx].columns.entry(col).or_default();
                    spec.width_px = Some(clip.widths[i % clip.widths.len()]);
                    spec.excel_width = None;
                    spec.hidden = false;
                    spec.fitted = false;
                }
            })?;
            return Ok(report);
        }
        if matches!(mode, PasteMode::Picture | PasteMode::Notes) {
            self.check_permission(sheet_idx, SheetPermission::Objects)?;
        }
        if mode == PasteMode::Picture {
            self.paste_snapshot(sheet_idx, target, clip)?;
            return Ok(report);
        }
        if mode == PasteMode::Formats || numbers || mode == PasteMode::Rules {
            self.check_permission(sheet_idx, SheetPermission::FormatCells)?;
        }
        self.check_content_edit(sheet_idx, target)?;
        let arithmetic = operation != PasteOperation::None
            && (formulas || matches!(mode, PasteMode::Values | PasteMode::ValuesAndNumberFormats));
        let notes = mode == PasteMode::Notes
            || (mode == PasteMode::All && !sheet.protected && clip.source.is_some() && !arithmetic);
        let mut note_changes = Vec::new();
        if (mode == PasteMode::Link || arithmetic)
            && (filled_rows, filled_cols) != (clip.rows, clip.cols)
        {
            return too_large();
        }
        let metadata = matches!(mode, PasteMode::Notes | PasteMode::Rules);
        let mut skipped: Vec<MergedRange> = Vec::new();

        // A single cell pasted on a merged one takes its place and leaves it merged.
        let on_merge = (clip.rows, clip.cols, rows.len(), cols.len()) == (1, 1, 1, 1);
        let formatted = clip.formatted
            && matches!(mode, PasteMode::All | PasteMode::Formats)
            && !sheet.protected
            && !arithmetic;
        let merges = if formatted && !on_merge && (!skip_blanks || !clip.merges.is_empty()) {
            Some(plan_merges(sheet, clip, &rows, &cols, target)?)
        } else {
            None
        };
        let covered = if merges.is_some() {
            BTreeSet::new()
        } else {
            covered_cells(sheet, target)
        };

        let (mut as_values, mut arrays_as_values) = (0, 0);
        let headers = Headers::of(sheet, target);
        let mut usable: HashMap<Arc<str>, bool> = HashMap::new();
        let mut planned: Vec<Planned> = Vec::new();
        let mut net_added = 0isize;
        for (i, &row) in rows.iter().enumerate() {
            let from_row = i as u32 % clip.rows;
            if from_row >= filled_rows {
                continue;
            }
            for col in cols.clone() {
                let key = (from_row, (col - cols.start) % clip.cols);
                if key.1 >= filled_cols {
                    continue;
                }
                let copied = clip.cells.get(&key);
                if skip_blanks && copied.is_none_or(ClipCell::is_blank) {
                    match skipped.last_mut() {
                        Some(last) if last.end_row == row && last.end_col + 1 == col => {
                            last.end_col = col
                        }
                        _ => skipped.push(MergedRange::clamped(row, col, row, col)),
                    }
                    continue;
                }
                if notes
                    && (clip.notes.contains_key(&key) || sheet.comments.contains_key(&(row, col)))
                {
                    note_changes.push(((row, col), clip.notes.get(&key).cloned()));
                }
                if metadata {
                    continue;
                }
                let old = sheet.get_cell(row, col);
                let had = old
                    .map(|c| c.style_id)
                    .or_else(|| sheet.empty_style(row, col))
                    .unwrap_or(0);
                let src = copied.map_or(0, |c| c.style);
                let as_header = copied.filter(|_| headers.contain(row, col)).map(|copied| {
                    if copied.formula.is_some() && formulas {
                        as_values += 1;
                    }
                    header_text(copied, &clip.styles[copied.style], &self.wb)
                });
                let copied = as_header.as_ref().or(copied);
                let filled_again =
                    copied
                        .filter(|copied| copied.spilled && formulas)
                        .map(|copied| ClipCell {
                            content: ClipContent::Value(CellValue::Empty),
                            ..copied.clone()
                        });
                let copied = filled_again.as_ref().or(copied);
                let blank = copied.is_none_or(ClipCell::is_blank);
                if covered.contains(&(row, col)) {
                    if !blank {
                        return refuse(PASTE_MERGE_MESSAGE);
                    }
                    continue;
                }
                let mut next = match copied {
                    _ if mode == PasteMode::Formats => {
                        Some((old.cloned().unwrap_or_default(), Format::Copied(src)))
                    }
                    _ if mode == PasteMode::Link => {
                        let (r, c) = if transpose { (key.1, key.0) } else { key };
                        let source = clip.source.as_deref().filter(|name| {
                            !clip.foreign && self.wb.sheets.iter().any(|s| s.name == *name)
                        });
                        let (Some(name), Some(r), Some(c)) = (
                            source,
                            clip.source_rows.original(r),
                            clip.source_cols.original(c),
                        ) else {
                            return refuse("Copy cells in this workbook first.");
                        };
                        let name = name.replace(char::from(39), "''");
                        let col_name = crate::model::col_index_to_name(c);
                        let formula = format!("'{name}'!${col_name}${}", r + 1);
                        Some((
                            Cell {
                                formula: Some(formula.into()),
                                ..Default::default()
                            },
                            Format::Kept {
                                style: had,
                                content: true,
                                code: None,
                            },
                        ))
                    }
                    // A short line of text says nothing about the cells after it.
                    None if !clip.formatted => continue,
                    None if formatted => None,
                    None => kept_format(old),
                    Some(copied) => {
                        if formulas {
                            as_values += usize::from(copied.lost == Some(Lost::Formula));
                            arrays_as_values += usize::from(copied.lost == Some(Lost::Array));
                        }
                        let formula = match &copied.formula {
                            Some(f) if formulas => {
                                let ok = !clip.foreign
                                    || *usable.entry(f.text.clone()).or_insert_with(|| {
                                        self.understands_formula(sheet_idx, &f.text)
                                    });
                                as_values += usize::from(!ok);
                                ok.then(|| moved_formula(sheet, f, row, col, transpose))
                                    .transpose()?
                            }
                            _ => None,
                        };
                        // An empty cell has the format of its row or column.
                        let code = self.wb.format_code_for(had);
                        let own_format = formatted.then_some(copied.style);
                        let pasted = Pasted::new(copied, formula, clip.foreign);
                        let code = code.unwrap_or("General");
                        let mut next = pasted.cell(own_format, (old, had), code, &self.wb);
                        if let Some((cell, _)) = &mut next {
                            let picture = copied.picture.as_ref();
                            cell.picture = picture.filter(|own| self.wb.owns(own)).cloned();
                            let known = copied.formula.as_ref().and_then(|f| f.spills);
                            cell.spill = match known {
                                Some(spills) => {
                                    (spills && cell.formula.is_some()).then(Arc::default)
                                }
                                // Excel does not say which kind of block it is.
                                None if copied.array.is_some() => {
                                    let formula = cell.formula.as_deref();
                                    formula
                                        .is_some_and(|formula| is_newer(&self.wb, formula))
                                        .then(Arc::default)
                                }
                                None => {
                                    self.spill_of((sheet_idx, row, col), cell.formula.as_deref())
                                }
                            };
                        }
                        next
                    }
                };
                if numbers || arithmetic {
                    let (cell, format) = next.get_or_insert_with(|| {
                        (
                            Cell::default(),
                            Format::Kept {
                                style: had,
                                content: true,
                                code: None,
                            },
                        )
                    });
                    if numbers {
                        *format = Format::Number(had, src);
                    }
                    if arithmetic && !headers.contain(row, col) {
                        if matches!(
                            old.map(|c| &c.value),
                            Some(CellValue::Text(_) | CellValue::RichText(_) | CellValue::Error(_))
                        ) && matches!(cell.value, CellValue::Empty | CellValue::Number(_))
                        {
                            continue;
                        }
                        combine(old, cell, operation);
                    }
                }
                if let Some((cell, _)) = &next {
                    check_length(cell)?;
                }
                match (old.is_some(), next.is_some()) {
                    (false, true) => net_added += 1,
                    (true, false) => net_added -= 1,
                    _ => {}
                }
                planned.push(((row, col), next));
            }
        }
        if (filled_rows, filled_cols) != (clip.rows, clip.cols)
            && clip.formatted
            && !skip_blanks
            && !metadata
            && mode != PasteMode::Formats
        {
            for (&(row, col), old) in sheet
                .cells
                .scan_range((target.start_row, 0)..=(target.end_row, u32::MAX))
            {
                let Ok(i) = rows.binary_search(&row) else {
                    continue;
                };
                let filled = i as u32 % clip.rows < filled_rows
                    && (col.wrapping_sub(cols.start)) % clip.cols < filled_cols;
                if filled || !cols.contains(&col) || covered.contains(&(row, col)) {
                    continue;
                }
                let next = if formatted {
                    None
                } else {
                    kept_format(Some(&old))
                };
                net_added -= isize::from(next.is_none());
                planned.push(((row, col), next));
            }
            planned.sort_by_key(|(at, _)| *at);
        }
        if formulas {
            plan_arrays(sheet, clip, &rows, &cols, &mut planned)?;
        }
        let mut named = BTreeMap::new();
        if mode != PasteMode::Formats {
            for (at, next) in planned.iter().filter(|(at, _)| headers.contain(at.0, at.1)) {
                let cell = next.as_ref().map_or_else(Cell::default, |(c, _)| c.clone());
                named.insert(*at, cell);
            }
        }
        // Only whole cells bring their own link, or none.
        let links = if formatted {
            Links::Written
        } else {
            Links::Kept
        };
        let new_headers = NewHeaders::plan(sheet, &named, links)?;
        // All other plans write what a cell has in it, also if that looks the same now. Cells
        // that are skipped are not in them.
        let old_results = if mode == PasteMode::Formats {
            Default::default()
        } else {
            let places = || planned.iter().map(|(at, _)| *at).collect();
            self.check_results(sheet_idx, places)?
        };
        let (styles, all_styles) = plan_styles(&self.wb, clip, &planned)?;
        if self.total_cells().saturating_add_signed(net_added) > self.wb.max_cells() {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".to_string(),
            ));
        }

        // One cell on a merged one is all of it.
        let whole = self.wb.sheets[sheet_idx]
            .merged_cells
            .iter()
            .find(|m| on_merge && m.contains(target.start_row, target.start_col));
        let landing = match whole {
            Some(m) => Landing {
                skipped: if skipped.is_empty() {
                    Vec::new()
                } else {
                    vec![*m]
                },
                rows: (0..).zip(m.start_row..=m.end_row).collect(),
                cols: (0..).zip(m.start_col..=m.end_col).collect(),
                height: 1,
                width: 1,
            },
            None => Landing {
                skipped: super::copy_rules::compact(skipped),
                rows: (0..).zip(rows.iter().copied()).collect(),
                cols: (0..).zip(cols.clone()).collect(),
                height: clip.rows,
                width: clip.cols,
            },
        };
        let rules = clip
            .rules
            .as_ref()
            .filter(|_| formatted || mode == PasteMode::Rules);
        let rules = rules.map(|rules| self.plan_rules(sheet_idx, rules, &landing));
        let rules_left = rules.as_ref().map_or(0, |rules| rules.left);
        let rules_kept = rules.as_ref().is_some_and(|rules| rules.kept);
        let entries = (matches!(mode, PasteMode::All | PasteMode::Rules) && !arithmetic)
            .then(|| self.plan_entries(sheet_idx, &clip.entries, &landing));
        let entries_left = entries.as_ref().map_or(0, |entries| entries.left);
        let projection = ArrayBudgetProjection::FillRange {
            sheet: sheet_idx,
            r_lo: target.start_row,
            r_hi: target.end_row,
            c_lo: target.start_col,
            c_hi: target.end_col,
            net_added,
        };
        let mut numbers = Vec::new();
        self.run_recalc_transaction(projection, |wb| {
            old_results.take_away(wb);
            wb.styles = all_styles;
            if notes {
                let sheet = &mut wb.sheets[sheet_idx];
                for (at, note) in note_changes {
                    // A pasted note takes the place of a comment and its replies.
                    sheet.threads.insert(at, Arc::default());
                    if let Some(text) = note {
                        sheet.comments.insert(at, text);
                    } else {
                        sheet.comments.remove(&at);
                    }
                }
                sheet.has_comments = !sheet.comments.is_empty();
            }
            let mut last_content = None;
            for (key, next) in planned {
                let Some((mut cell, format)) = next else {
                    wb.sheets[sheet_idx].cells.remove(&key);
                    continue;
                };
                cell.style_id = styles[&format];
                if !metadata
                    && mode != PasteMode::Formats
                    && cell.formula.is_none()
                    && matches!(cell.value, CellValue::Number(_))
                {
                    numbers.push(key);
                }
                if mode != PasteMode::Formats && (!cell.value.is_empty() || cell.formula.is_some())
                {
                    last_content = Some(key.0);
                }
                wb.sheets[sheet_idx].set_cell(key.0, key.1, cell);
            }
            let sheet = &mut wb.sheets[sheet_idx];
            if let Some(merges) = merges {
                sheet.merged_cells.retain(|&m| !ranges_intersect(m, target));
                sheet.merged_cells.extend(merges);
            }
            new_headers.put(wb, sheet_idx);
            if let Some(last) = last_content {
                let ends = |sheet: &Sheet| -> Vec<u32> {
                    sheet.tables.iter().map(|t| t.range.end_row).collect()
                };
                let before = ends(&wb.sheets[sheet_idx]);
                extend_tables(wb, sheet_idx, &rows, last, target);
                let after = ends(&wb.sheets[sheet_idx]);
                let grown: Vec<_> = before.into_iter().zip(after).collect();
                if !formatted {
                    let mut known = Default::default();
                    for (table, (old, new)) in grown.into_iter().enumerate() {
                        for row in old + 1..=new {
                            tables::dress_row(wb, sheet_idx, table, row, &mut known);
                        }
                    }
                }
            }
            tables::repaint(wb, sheet_idx, |row, col| {
                formatted && target.contains(row, col)
            });
            recompute_sheet_extents(&mut wb.sheets[sheet_idx]);
            if let Some(rules) = rules {
                rules.put(wb, sheet_idx);
            }
            if let Some(entries) = entries {
                entries.put(wb, sheet_idx);
            }
        })?;
        if !numbers.is_empty() {
            self.widen_numbers(sheet_idx, numbers);
        }
        self.refit_rows(sheet_idx, target.start_row..=target.end_row);
        let last_row = (rows.len() as u32 - 1) / clip.rows * clip.rows + filled_rows - 1;
        let last_col = (cols.len() as u32 - 1) / clip.cols * clip.cols + filled_cols - 1;
        Ok(PasteReport {
            range: MergedRange {
                end_row: rows[last_row as usize],
                end_col: cols.start + last_col,
                ..target
            },
            formulas_as_values: as_values,
            arrays_as_values,
            rules_left,
            entries_left,
            rules_kept,
        })
    }

    /// Whether a formula from elsewhere means the same in this workbook. One that needs
    /// another sheet, a name or a table would silently read the wrong cells.
    fn understands_formula(&self, sheet: usize, formula: &str) -> bool {
        fn check(expr: &Expr, known: &dyn Fn(&str) -> bool) -> bool {
            match expr {
                Expr::Number(_)
                | Expr::Text(_)
                | Expr::Bool(_)
                | Expr::Error(_)
                | Expr::Array(_)
                | Expr::Missing => true,
                Expr::Spilled(cell) => check(cell, known),
                Expr::CellRef { sheet, .. } | Expr::RangeRef { sheet, .. } => sheet.is_none(),
                Expr::Name(name) => known(name),
                Expr::ExternalInert(_) | Expr::StructuredRef(_) => false,
                Expr::Unary { expr, .. } => check(expr, known),
                Expr::Binary { left, rest } => {
                    check(left, known) && rest.iter().all(|(_, right)| check(right, known))
                }
                Expr::Call { name, args } if name == "LET" => {
                    // Its names mean something in here only.
                    let own = |name: &str| {
                        let mut names = args.iter().step_by(2);
                        names.any(|n| matches!(n, Expr::Name(n) if n.eq_ignore_ascii_case(name)))
                    };
                    args.iter()
                        .all(|arg| check(arg, &|name: &str| own(name) || known(name)))
                }
                Expr::Call { args, .. } => args.iter().all(|arg| check(arg, known)),
            }
        }
        parse_formula(formula, self.eval_limits.max_depth)
            .is_ok_and(|expr| check(&expr, &|name| self.wb.resolve_name(sheet, name).is_some()))
    }
}

/// The rows and columns to paste on: as many visible rows as are needed, and the whole
/// selection if it holds the copy a whole number of times. Only the first `filled` rows
/// and columns of the copy have something in them, and only they need a place.
fn paste_target(
    sheet: &Sheet,
    selection: MergedRange,
    clip: &Clip,
    filled: (u32, u32),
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
    let filled_cells = u64::from(filled.0) * u64::from(filled.1);
    if filled_cells * u64::from(down) * u64::from(across) > MAX_RANGE_EDIT_CELLS as u64 {
        return too_large();
    }
    let first_col = u64::from(selection.start_col);
    let end_col = first_col + width - u64::from(clip.cols - filled.1);
    let rows: Vec<u32> = (selection.start_row..MAX_EXCEL_ROWS)
        .filter(|&r| !sheet.filtered_out(r))
        .take(count as usize)
        .collect();
    let needed = count - u64::from(clip.rows - filled.0);
    if (rows.len() as u64) < needed || end_col > u64::from(MAX_EXCEL_COLS) {
        return refuse(PASTE_SPACE_MESSAGE);
    }
    let end_col = (first_col + width).min(u64::from(MAX_EXCEL_COLS));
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
fn moved_formula(
    sheet: &Sheet,
    f: &ClipFormula,
    row: u32,
    col: u32,
    transpose: bool,
) -> Result<Arc<str>> {
    let (down, right) = (
        i64::from(row) - i64::from(f.row),
        i64::from(col) - i64::from(f.col),
    );
    let mut text = if transpose {
        remap_formula(
            &f.text,
            ReferenceShift {
                rows: down,
                cols: right,
                wrap: false,
            },
            |a| {
                let r = if a.abs_row {
                    a.row
                } else {
                    u32::try_from(i64::from(row) + i64::from(a.col) - i64::from(f.col)).ok()?
                };
                let c = if a.abs_col {
                    a.col
                } else {
                    u32::try_from(i64::from(col) + i64::from(a.row) - i64::from(f.row)).ok()?
                };
                (r < MAX_EXCEL_ROWS && c < MAX_EXCEL_COLS).then_some(ParsedA1 {
                    row: r,
                    col: c,
                    ..a
                })
            },
        )
    } else {
        shift_formula_relative(&f.text, down, right)
    };
    if let Some(name) = &f.table {
        let here = sheet.tables.iter().find(|t| t.range.contains(row, col));
        if here.is_none_or(|t| *t.display_name != **name) {
            text = name_table(&text, name);
        }
    }
    check_formula_length(&text)?;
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

    /// The cell with its copied format, or with the one it `had`. `code` is the number
    /// format of the old one.
    fn cell(
        self,
        copied_style: Option<usize>,
        (old, had): (Option<&Cell>, usize),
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
            // Without its formula nothing would ever come in its place.
            ClipContent::Value(CellValue::Error(error)) if error.is_ours() => match formula {
                Some(_) => CellValue::Empty,
                None => CellValue::Error(CellError::Value),
            },
            ClipContent::Value(value) => value.clone(),
            ClipContent::Serial(n) => serial_value(*n, wb),
            ClipContent::Date(iso) => match date_value(iso, wb) {
                Some(value) => {
                    wanted = Some("yyyy-mm-dd");
                    value
                }
                None => CellValue::text(iso.as_str()),
            },
            ClipContent::Shown(text) if text.is_empty() => CellValue::Empty,
            ClipContent::Shown(text) if code == "@" => CellValue::text(text.as_str()),
            ClipContent::Shown(text) => {
                let typed = text.strip_prefix('=').map(str::trim);
                let typed = typed.and_then(|e| wb.region.typed_formula(e).ok());
                // As it would be written in a file. `None` for what is not a number here.
                let standard = wb.region.shown_number(text);
                if let Some(expr) = typed.filter(|e| parse_formula(e, 64).is_ok()) {
                    formula = Some(expr.as_ref().into());
                    CellValue::Empty
                } else if let Some((number, shows)) =
                    (standard.as_deref()).and_then(|text| shown_value(text, wb.date_1904))
                {
                    wanted = Some(shows);
                    CellValue::Number(number)
                } else {
                    match standard.as_deref().map(parse_literal_input) {
                        None | Some(CellValue::Text(_)) => CellValue::text(text.as_str()),
                        Some(value) => value,
                    }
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
                style: had,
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

/// Array formulas that were copied whole are pasted as arrays, or not at all. The
/// results around the first cell follow from the recalculation.
fn plan_arrays(
    sheet: &Sheet,
    clip: &Clip,
    rows: &[u32],
    cols: &std::ops::Range<u32>,
    planned: &mut [Planned],
) -> Result<()> {
    let arrays: Vec<_> = clip
        .cells
        .iter()
        .filter_map(|(&at, cell)| Some((at, cell.array?)))
        .collect();
    let mut placed = Vec::new();
    if arrays.is_empty() {
        return Ok(());
    }
    for top in (0..rows.len()).step_by(clip.rows as usize) {
        for left in cols.clone().step_by(clip.cols as usize) {
            for &((r, c), (down, across)) in &arrays {
                let (first, last) = (top + r as usize, top + (r + down) as usize - 1);
                if last >= rows.len() || left + c + across > cols.end {
                    return refuse(PASTE_SPACE_MESSAGE);
                }
                let at = (rows[first], left + c);
                let Ok(i) = planned.binary_search_by_key(&at, |(key, _)| *key) else {
                    continue;
                };
                // Its results were pasted instead if the formula cannot be used here.
                let Some((cell, _)) = &mut planned[i].1 else {
                    continue;
                };
                if cell.formula.is_none() {
                    continue;
                }
                if !unbroken(rows, first, last) {
                    return refuse(PASTE_ARRAY_FILTER_MESSAGE);
                }
                let range = MergedRange {
                    start_row: at.0,
                    start_col: at.1,
                    end_row: rows[last],
                    end_col: at.1 + across - 1,
                };
                cell.array_range = Some(range);
                placed.push(range);
            }
        }
    }
    check_arrays_in_tables(sheet, &placed)
}

/// Excel refuses a file with an array formula of several cells in a table, or with one
/// that stands for a total.
pub(super) fn check_arrays_in_tables(sheet: &Sheet, arrays: &[MergedRange]) -> Result<()> {
    for &array in arrays {
        let single = (array.start_row, array.start_col) == (array.end_row, array.end_col);
        let inside = |t: &Table| {
            ranges_intersect(t.range, array) && (!single || t.is_total_row(array.start_row))
        };
        if sheet.tables.iter().any(inside) {
            return refuse(ARRAY_IN_TABLE_MESSAGE);
        }
        if !single {
            check_opaque_table_collision(sheet, |table| {
                table.range_hint.is_none_or(|r| ranges_intersect(r, array))
            })?;
        }
    }
    Ok(())
}

/// The number of each planned format in the workbook, and all of its formats with the new
/// ones. Refused if Excel could not open that many.
fn plan_styles(
    wb: &Workbook,
    clip: &Clip,
    planned: &[Planned],
) -> Result<(HashMap<Format, usize>, Vec<CellStyle>)> {
    let mut all = wb.styles.clone();
    let mut known = StyleIndex::of(&all);
    let mut styles = HashMap::new();
    for (_, format) in planned.iter().filter_map(|(_, next)| next.as_ref()) {
        if !styles.contains_key(format) {
            let style = format_style(wb, &mut all, &mut known, clip, format);
            styles.insert(format.clone(), style);
        }
    }
    // A workbook that has more than that already can still take cells like its own.
    let codes = |styles: &[CellStyle]| -> usize {
        let code = |style: &CellStyle| {
            let own = style.num_fmt_code.as_ref();
            own.or_else(|| wb.number_formats.get(&style.num_fmt_id))
                .cloned()
        };
        styles.iter().filter_map(code).collect::<HashSet<_>>().len()
    };
    let (before, after) = (codes(&wb.styles), codes(&all));
    if after > before && after > MAX_NUMBER_FORMATS {
        return refuse(PASTE_NUMBER_FORMATS_MESSAGE);
    }
    if all.len() > wb.styles.len() && all.len() > format::MAX_CELL_FORMATS {
        return refuse(PASTE_CELL_FORMATS_MESSAGE);
    }
    Ok((styles, all))
}

fn format_style(
    wb: &Workbook,
    all: &mut Vec<CellStyle>,
    known: &mut StyleIndex,
    clip: &Clip,
    format: &Format,
) -> usize {
    match *format {
        Format::Number(had, src) => {
            let mut style = wb.style(had).clone();
            style.num_fmt_id = clip.styles[src].num_fmt_id;
            style.num_fmt_code = clip.styles[src].num_fmt_code.clone();
            style.quote_prefix = false;
            known.intern(all, style)
        }
        Format::Copied(style) => known.intern(all, clip.styles[style].clone()),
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
                next.format_source = crate::model::FormatSource::inferred(code);
                next.num_fmt_id = 0;
                next.num_fmt_code = Some(code.into());
            }
            known.intern(all, next)
        }
    }
}

/// Some names that no column has and that no formula uses, in cells, names, charts or shapes.
/// They are short, whatever is in the workbook, because each can go into many formulas.
pub(super) fn unused_names<'a>(
    wb: &Workbook,
    gone: impl Iterator<Item = &'a str>,
    count: usize,
) -> Vec<String> {
    const MARK: char = '\u{E000}';
    // The numbers that are after a mark somewhere.
    let used = std::cell::RefCell::new(HashSet::<u64>::new());
    let see = |text: &str| {
        // An apostrophe in a reference goes away when it is read, so it parts nothing here.
        let mut rest = text.chars().filter(|&c| c != '\'').peekable();
        while let Some(c) = rest.next() {
            if c != MARK {
                continue;
            }
            let mut number = Some(0u64);
            while let Some(digit) = rest.peek().and_then(|c| c.to_digit(10)) {
                let longer = |n: u64| n.checked_mul(10)?.checked_add(digit.into());
                number = number.and_then(longer);
                rest.next();
            }
            // None of the new names has a longer one.
            used.borrow_mut().extend(number);
        }
    };
    for name in gone {
        see(&column_text(name));
    }
    for sheet in &wb.sheets {
        for column in sheet.tables.iter().flat_map(|table| &table.columns) {
            see(&column_text(&column.name));
        }
    }
    each_formula(wb, &|_, formula| see(formula));
    let used = used.into_inner();
    let free = (0..).filter(|number| !used.contains(number));
    free.take(count).map(|n| format!("{MARK}{n}")).collect()
}

/// Where a formula is, for what its names mean and for the form that it has in a file.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    /// In a cell or in a name of this sheet.
    Sheet(usize),
    /// In a name of the workbook.
    Workbook,
    /// In a table, a chart or a shape.
    Object,
}

/// Everything in a workbook that can name the columns of tables.
fn each_formula(wb: &Workbook, see: &dyn Fn(Place, &str)) {
    let in_object = |formula: &str| see(Place::Object, formula);
    for (index, sheet) in wb.sheets.iter().enumerate() {
        let on_sheet = |formula: &str| see(Place::Sheet(index), formula);
        for column in sheet.tables.iter().flat_map(|table| &table.columns) {
            let formulas = [
                &column.calculated_column_formula,
                &column.totals_row_formula,
            ];
            formulas.into_iter().flatten().for_each(|f| in_object(f));
        }
        let cells = sheet.cells.busy();
        let cells = cells.filter_map(|(_, cell)| cell.formula.as_deref());
        cells.for_each(on_sheet);
        sheet.local_names.values().for_each(|f| on_sheet(f));
        crate::chart_parts::each_reference(sheet, in_object);
    }
    let names = wb.defined_names.values();
    names.for_each(|f| see(Place::Workbook, f));
}

/// The names of all table columns, by the numbers of their table and of themselves.
fn column_names(wb: &Workbook) -> HashMap<(u32, u32), &str> {
    let tables = wb.sheets.iter().flat_map(|sheet| &sheet.tables);
    let columns = tables.flat_map(|table| table.columns.iter().map(move |c| (table.id, c)));
    columns
        .map(|(id, column)| ((id, column.id), column.name.as_str()))
        .collect()
}

/// [`check_renamed`] after any edit. Formulas are only read if a column has another name now.
pub(super) fn check_new_names(before: &Workbook, after: &Workbook) -> Result<()> {
    let old = column_names(before);
    let now = column_names(after);
    let mut names = now.iter();
    if names.any(|(id, name)| old.get(id).is_some_and(|old| old != name)) {
        return check_renamed(before, after);
    }
    Ok(())
}

/// After columns got new names, an error if a formula that uses them is longer than Excel
/// allows in a file. One that was too long `before` is not the fault of the names.
pub(super) fn check_renamed(before: &Workbook, after: &Workbook) -> Result<()> {
    let too_long = |wb: &Workbook| {
        let tables = wb.sheets.iter().flat_map(|sheet| &sheet.tables);
        let tables = tables.flat_map(|t| [t.name.as_str(), t.display_name.as_str()]);
        let tables = crate::write::bare_table_names(wb, tables);
        let found = std::cell::RefCell::new(HashSet::<(Place, String)>::new());
        each_formula(wb, &|place, formula| {
            let own = &wb.own_functions;
            if !formula.contains('[') {
                return;
            }
            let checked = check_written_length(formula, |formula| match place {
                Place::Sheet(index) => {
                    let sheet = Some(&wb.sheets[index]);
                    crate::write::encode_formula(formula, &tables, sheet, own)
                }
                Place::Workbook => crate::write::encode_formula(formula, &tables, None, own),
                Place::Object => crate::formula::excel_names::to_file(formula, own),
            });
            if checked.is_err() {
                found.borrow_mut().insert((place, formula.to_owned()));
            }
        });
        found.into_inner()
    };
    let now = too_long(after);
    if now.is_empty() || now.is_subset(&too_long(before)) {
        return Ok(());
    }
    tracing::debug!("refused names that make a formula too long");
    refuse(FORMULA_LENGTH_MESSAGE)
}

/// A column with a new name, and the names and the cells of its table.
pub(super) struct Renamed {
    pub display: String,
    pub internal: String,
    pub range: MergedRange,
    pub before: String,
    pub after: String,
}

struct NewHeader {
    at: (u32, u32),
    table: usize,
    column: usize,
    name: String,
    value: CellValue,
    hyperlink: Option<Arc<Hyperlink>>,
}

/// Where the links of new headers come from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Links {
    /// Only the text is new. Each cell keeps its own link.
    Kept,
    /// The cells that are written bring theirs, or none.
    Written,
}

/// Header cells name the columns of their table, so each needs a text that no other column
/// has. An edit works this out before it changes anything, because a name can be refused.
pub(super) struct NewHeaders(Vec<NewHeader>);

impl NewHeaders {
    /// What the headers among these cells become, when all of them are written at once. A
    /// blank one gets a new name, and a name that is taken gets a number. Fonts are those
    /// of `written`. An error if a name would be cut, also to make room for the number, or
    /// if formulas in a file cannot have it.
    pub fn plan(sheet: &Sheet, written: &BTreeMap<(u32, u32), Cell>, links: Links) -> Result<Self> {
        let mut out = Vec::new();
        for (t, table) in sheet.tables.iter().enumerate() {
            let MergedRange {
                start_row: row,
                start_col: first,
                end_col: last,
                ..
            } = table.range;
            let own = || written.range((row, first)..=(row, last.max(first)));
            if !table.header_row || own().next().is_none() {
                continue;
            }
            // Only names that stay are in the way. The others give theirs up.
            let mut used: HashSet<String> = (first..)
                .zip(&table.columns)
                .filter(|(col, _)| !written.contains_key(&(row, *col)))
                .map(|(_, column)| column.name.to_lowercase())
                .collect();
            for (&at, cell) in own() {
                let text = cell.value.to_plain_string();
                let (name, value) = if text.trim().is_empty() {
                    let name = unique_column_name_against(None, &used);
                    let value = CellValue::text(column_text(&name));
                    (name, value)
                } else {
                    tables::check_letters(&text)?;
                    let name = tables::whole_name(&text, &used)?;
                    let value = tables::named(Some(&cell.value), &text, &name)?;
                    (name, value)
                };
                used.insert(name.to_lowercase());
                let from = match links {
                    Links::Kept => sheet.get_cell(at.0, at.1),
                    Links::Written => Some(cell),
                };
                let mut hyperlink = from.and_then(|from| from.hyperlink.clone());
                if let Some((from, link)) = from.zip(hyperlink.as_mut()) {
                    // A link that says what its own cell says still does. Any other label stays,
                    // also if it happens to be the text of another header.
                    let said = from.value.to_plain_string();
                    let new = value.to_plain_string();
                    if new != said && link.display.as_deref() == Some(said.as_str()) {
                        Arc::make_mut(link).display = Some(new.into());
                    }
                }
                out.push(NewHeader {
                    at,
                    table: t,
                    column: (at.1 - first) as usize,
                    name,
                    value,
                    hyperlink,
                });
            }
        }
        Ok(Self(out))
    }

    /// Write the headers in cells that have their formats already, and carry new names over
    /// to the formulas that use the old ones.
    pub fn put(self, wb: &mut Workbook, sheet_idx: usize) {
        let sheet = &mut wb.sheets[sheet_idx];
        let mut renamed: Vec<Renamed> = Vec::new();
        for new in self.0 {
            let table = &mut sheet.tables[new.table];
            let column = table.columns.get_mut(new.column);
            if let Some(column) = column.filter(|column| column.name != new.name) {
                let before = std::mem::replace(&mut column.name, new.name.clone());
                table.dirty = true;
                if !before.is_empty() {
                    renamed.push(Renamed {
                        display: table.display_name.clone(),
                        internal: table.name.clone(),
                        range: table.range,
                        before,
                        after: new.name,
                    });
                }
            }
            let (row, col) = new.at;
            let cell = Cell {
                value: new.value,
                style_id: sheet.get_cell(row, col).map_or(0, |cell| cell.style_id),
                hyperlink: new.hyperlink,
                ..Cell::default()
            };
            sheet.set_cell(row, col, cell);
        }
        if !renamed.is_empty() {
            carry_names(wb, sheet_idx, &renamed);
        }
    }

    /// The same for headers that somebody typed or replaced. They keep their own formats, but
    /// need no apostrophe to be a text.
    pub fn put_typed(self, wb: &mut Workbook, sheet_idx: usize) {
        for &NewHeader { at: (row, col), .. } in &self.0 {
            let mut style_id = format::base_style(wb, &wb.sheets[sheet_idx], row, col);
            if wb.style(style_id).quote_prefix {
                let mut next = wb.style(style_id).clone();
                next.quote_prefix = false;
                style_id = intern_style_in(wb, next);
            }
            let cell = Cell {
                style_id,
                ..Cell::default()
            };
            wb.sheets[sheet_idx].set_cell(row, col, cell);
        }
        self.put(wb, sheet_idx);
    }
}

/// Put the new names of columns in the formulas that use the old ones. The tables, which are on
/// this sheet, have the new names already. Two columns can also swap theirs.
pub(super) fn carry_names(wb: &mut Workbook, sheet_idx: usize, renamed: &[Renamed]) {
    // Columns that swap their names need a name in between that nobody has.
    let taken: HashSet<String> = renamed.iter().map(|r| r.before.to_lowercase()).collect();
    let swaps = |r: &Renamed| taken.contains(&r.after.to_lowercase());
    let between = (renamed.iter().any(swaps)).then(|| {
        let gone = renamed.iter().map(|r| r.before.as_str());
        unused_names(wb, gone, renamed.len())
    });
    let mut rename = |r: &Renamed, old_col: &str, new_col: &str| {
        let rename = |table_name, rewrite_unqualified| StructuredRefRewrite::RenameColumn {
            table_name,
            old_col,
            new_col,
            rewrite_unqualified,
        };
        let home = Some((sheet_idx, r.range));
        rewrite_workbook_structured_refs(wb, home, &rename(&r.display, true));
        if !r.internal.eq_ignore_ascii_case(&r.display) {
            rewrite_workbook_structured_refs(wb, None, &rename(&r.internal, false));
        }
    };
    if let Some(between) = between {
        for (r, name) in renamed.iter().zip(&between) {
            rename(r, &r.before, name);
        }
        for (r, name) in renamed.iter().zip(&between) {
            rename(r, name, &r.after);
        }
    } else {
        for r in renamed {
            rename(r, &r.before, &r.after);
        }
    }
}

/// A table grows over rows that are pasted right below it, as it does when typing there.
fn extend_tables(
    wb: &mut Workbook,
    sheet_idx: usize,
    rows: &[u32],
    last: u32,
    target: MergedRange,
) {
    for t in 0..wb.sheets[sheet_idx].tables.len() {
        let sheet = &wb.sheets[sheet_idx];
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
            || sheet.merged_cells.iter().any(|&m| ranges_intersect(m, new))
            || touches_array(sheet, new)
            || check_unlocked(wb, sheet, new).is_err();
        if !blocked {
            extend_table(&mut wb.sheets[sheet_idx].tables[t], last);
        }
    }
}

// SPDX-License-Identifier: MPL-2.0
//! Cells on the clipboard: copied from a sheet, or read from what Excel, LibreOffice,
//! Google Sheets and other apps put there.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::ops::RangeInclusive;
use std::sync::Arc;

use crate::edit::copy_rules::CopiedRules;
use crate::edit::entries::CopiedEntries;
use crate::edit::MAX_RANGE_EDIT_CELLS;
use crate::model::{
    BorderEdge, BorderLineStyle, CellError, CellStyle, CellValue, Color, HorizontalAlign,
    Hyperlink, MergedRange, Sheet, VerticalAlign, Workbook, MAX_CELL_TEXT_CHARS, MAX_EXCEL_COLS,
    MAX_EXCEL_ROWS,
};
use crate::number_code::{self, Format};
use crate::numfmt::{date_pattern, is_calendar_date};
use crate::security::{parse_xml_safe, SecurityLimits};
use crate::table_xml::escape_xml_text;
use crate::write::col_index_to_letters;

/// Most cells that the merged cells of one copy cover together. A few bytes can ask for
/// a merged cell as large as the sheet.
const MAX_MERGED_CELLS: u64 = 250_000;
/// The day that times without a day have in `XML Spreadsheet`.
pub(crate) const NO_DAY: &str = "1899-12-31";
/// Where formulas from another app are placed before they are moved to their cell.
/// They use relative positions, which fit around the middle of a sheet.
const MIDDLE: (u32, u32) = (MAX_EXCEL_ROWS / 2, MAX_EXCEL_COLS / 2);

/// A block of copied cells, ready for [`crate::EditSession::paste`].
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    pub(crate) snapshot: Option<(Arc<[u8]>, u32, u32)>,
    pub(crate) source: Option<Arc<str>>,
    pub(crate) source_rows: Taken,
    pub(crate) source_cols: Taken,
    pub(crate) notes: BTreeMap<(u32, u32), Arc<str>>,
    pub(crate) widths: Vec<f32>,
    pub(crate) rows: u32,
    pub(crate) cols: u32,
    pub(crate) cells: BTreeMap<(u32, u32), ClipCell>,
    pub(crate) merges: Vec<MergedRange>,
    /// Formats that cells refer to by position. The first is the default one.
    pub(crate) styles: Vec<CellStyle>,
    /// The formats in the workbook that this was copied from.
    source_styles: Vec<usize>,
    /// Plain text has no formats, so the cells it lands on keep theirs.
    pub(crate) formatted: bool,
    /// The formatting rules of the cells. `None` if the copy does not say, and then the
    /// cells it lands on keep theirs.
    pub(crate) rules: Option<CopiedRules>,
    /// The rules that say what may be typed in them.
    pub(crate) entries: CopiedEntries,
    /// Not from this workbook: names, tables and other sheets are not the same here.
    pub(crate) foreign: bool,
    /// Reading stopped at the most cells that one paste can take.
    pub(crate) too_large: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct ClipCell {
    pub content: ClipContent,
    pub formula: Option<ClipFormula>,
    pub style: usize,
    pub hyperlink: Option<Arc<Hyperlink>>,
    /// Rows and columns of an array formula that was copied whole.
    pub array: Option<(u32, u32)>,
    /// The formula behind the value, if the copy could not keep it.
    pub lost: Option<Lost>,
    /// A result of a copied formula in another cell, which fills this one again.
    pub spilled: bool,
    pub picture: Option<Arc<crate::picture::CellPicture>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Lost {
    Formula,
    /// Only a part of an array formula was copied.
    Array,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ClipContent {
    Value(CellValue),
    /// An ISO date, which becomes a number in the date system of the workbook.
    Date(String),
    /// A date or time as a number that counts from 1900.
    Serial(f64),
    /// Text as displayed or typed, which may stand for a number or a date.
    Shown(String),
}

impl Default for ClipContent {
    fn default() -> Self {
        Self::Value(CellValue::Empty)
    }
}

impl ClipContent {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Value(value) => value.is_empty(),
            Self::Serial(_) => false,
            Self::Date(text) | Self::Shown(text) => text.is_empty(),
        }
    }
}

/// The rows or columns that are copied. In the copy they are close together.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Taken {
    /// The first and the last line of each run, and where it begins in the copy.
    runs: Vec<(u32, u32, u32)>,
    count: u32,
}

impl Taken {
    pub(crate) fn original(&self, offset: u32) -> Option<u32> {
        let i = self.runs.partition_point(|run| run.2 <= offset);
        let &(start, end, base) = self.runs.get(i.checked_sub(1)?)?;
        let line = start + (offset - base);
        (line <= end).then_some(line)
    }
    fn new(lines: impl Iterator<Item = u32>) -> Self {
        let mut runs: Vec<(u32, u32, u32)> = Vec::new();
        let mut count = 0;
        for line in lines {
            match runs.last_mut() {
                Some(run) if run.1 + 1 == line => run.1 = line,
                _ => runs.push((line, line, count)),
            }
            count += 1;
        }
        Self { runs, count }
    }

    /// Where the first and the last of these lines that are copied are in the copy.
    fn places(&self, first: u32, last: u32) -> Option<(u32, u32)> {
        let from = self.runs.partition_point(|run| run.1 < first);
        let to = self.runs.partition_point(|run| run.0 <= last);
        let runs = self.runs.get(from..to)?;
        let (start, end) = (runs.first()?, runs.last()?);
        Some((
            start.2 + first.saturating_sub(start.0),
            end.2 + last.min(end.1) - end.0,
        ))
    }

    fn place(&self, line: u32) -> Option<u32> {
        self.places(line, line).map(|(place, _)| place)
    }

    /// Whether all of these lines are copied.
    fn holds(&self, first: u32, last: u32) -> bool {
        let places = self.places(first, last);
        places.is_some_and(|(start, end)| end - start == last - first)
    }

    /// Whether a formula that fills these lines can fill them again in the copy: none is
    /// missing, or only the last ones and nothing comes after them.
    fn fits(&self, first: u32, last: u32) -> bool {
        self.places(first, last).is_some_and(|(start, end)| {
            let is_all = end - start == last - first;
            is_all || end + 1 == self.count && self.holds(first, first + (end - start))
        })
    }
}

/// A formula and the cell that its relative references count from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClipFormula {
    pub text: Arc<str>,
    pub row: u32,
    pub col: u32,
    /// The table around that cell, which references such as `[@Price]` leave out.
    pub table: Option<Arc<str>>,
    /// Whether it fills as many cells as it needs. Unknown for one from elsewhere.
    pub spills: Option<bool>,
}

impl Clip {
    /// Leave the values and the formats, without what refers to other cells.
    pub(crate) fn keep_values(&mut self) {
        for cell in self.cells.values_mut() {
            cell.formula = None;
            cell.array = None;
            cell.lost = None;
            cell.spilled = false;
        }
        self.merges.clear();
        self.rules = None;
        self.entries = CopiedEntries::default();
    }

    fn empty(formatted: bool, foreign: bool) -> Self {
        Self {
            snapshot: None,
            source: None,
            source_rows: Taken::default(),
            source_cols: Taken::default(),
            notes: BTreeMap::new(),
            widths: Vec::new(),
            rows: 0,
            cols: 0,
            cells: BTreeMap::new(),
            merges: Vec::new(),
            styles: vec![CellStyle::default()],
            source_styles: vec![0],
            formatted,
            rules: None,
            entries: CopiedEntries::default(),
            foreign,
            too_large: false,
        }
    }

    /// Add a cell, unless there are more than a paste can take. Then reading ends.
    fn add(&mut self, at: (u32, u32), cell: ClipCell) -> bool {
        self.cells.insert(at, cell);
        self.too_large |= self.cells.len() > MAX_RANGE_EDIT_CELLS;
        !self.too_large
    }

    /// Excel refuses a file with merged cells that overlap, and what is below a merged
    /// cell cannot be seen. Only merges that do neither are kept.
    fn settle_merges(&mut self) {
        let mut taken = HashSet::new();
        let cells = &self.cells;
        self.merges.retain(|m| {
            let area = || {
                (m.start_row..=m.end_row)
                    .flat_map(|r| (m.start_col..=m.end_col).map(move |c| (r, c)))
            };
            let hides = |at: (u32, u32)| {
                at != (m.start_row, m.start_col) && cells.get(&at).is_some_and(|c| !c.is_blank())
            };
            if area().any(|at| taken.contains(&at) || hides(at)) {
                return false;
            }
            taken.extend(area());
            true
        });
    }

    pub fn rows(&self) -> u32 {
        self.rows
    }

    pub fn cols(&self) -> u32 {
        self.cols
    }

    pub fn has_formulas(&self) -> bool {
        self.cells.values().any(|cell| cell.formula.is_some())
    }

    /// Whether a formatting rule of the cells has a formula.
    pub fn has_rule_formulas(&self) -> bool {
        self.rules.as_ref().is_some_and(CopiedRules::has_formulas)
    }

    /// Whether a formula names a table or its columns.
    pub fn has_table_references(&self) -> bool {
        let mut formulas = self.cells.values().filter_map(|cell| cell.formula.as_ref());
        formulas.any(|f| f.text.contains('['))
    }

    /// The cells of a part of the copy.
    fn part(
        &mut self,
        first: (u32, u32),
        last: (u32, u32),
    ) -> impl Iterator<Item = (&(u32, u32), &mut ClipCell)> + '_ {
        let cells = self.cells.range_mut(first..=last);
        cells.filter(move |((_, c), _)| (first.1..=last.1).contains(c))
    }

    /// The results of an array formula that is not all here stay as values.
    fn tear_array(&mut self, first: (u32, u32), last: (u32, u32)) {
        for (_, cell) in self.part(first, last) {
            (cell.array, cell.formula) = (None, None);
            cell.lost = Some(Lost::Array);
        }
    }

    /// Copy a range. Rows that a filter hides are left out, as in Excel.
    pub fn copy(wb: &Workbook, sheet: &Sheet, range: MergedRange) -> Self {
        let rows = range.start_row..=range.end_row;
        let cols = range.start_col..=range.end_col;
        let from_ref = std::slice::from_ref;
        Self::copy_areas(wb, sheet, from_ref(&rows), from_ref(&cols))
    }

    /// Copy the cells where these rows and columns meet, close together. Both are in order,
    /// and none of them is there twice. Rows that a filter hides are left out.
    pub fn copy_areas(
        wb: &Workbook,
        sheet: &Sheet,
        rows: &[RangeInclusive<u32>],
        cols: &[RangeInclusive<u32>],
    ) -> Self {
        let rows = rows.iter().cloned().flatten();
        let rows = Taken::new(rows.filter(|&r| !sheet.filtered_out(r)));
        Self::copy_taken(wb, sheet, rows, Taken::new(cols.iter().cloned().flatten()))
    }

    /// The same with just these rows, whether they are hidden or not.
    pub(crate) fn copy_rows(
        wb: &Workbook,
        sheet: &Sheet,
        rows: &[u32],
        cols: RangeInclusive<u32>,
    ) -> Self {
        Self::copy_taken(
            wb,
            sheet,
            Taken::new(rows.iter().copied()),
            Taken::new(cols),
        )
    }

    fn copy_taken(wb: &Workbook, sheet: &Sheet, rows: Taken, cols: Taken) -> Self {
        let mut clip = Self::empty(true, false);
        (clip.rows, clip.cols) = (rows.count, cols.count);
        clip.source = Some(sheet.name.as_str().into());
        clip.source_rows = rows.clone();
        clip.source_cols = cols.clone();
        clip.widths = (0..cols.count)
            .filter_map(|i| cols.original(i))
            .map(|col| sheet.col_width_px(col))
            .collect();
        // XLSX keeps the original discussion separately. Copy just the bodies,
        // without turning the display author and timestamp into note text.
        if let Some(kept) = &sheet.kept {
            let mut notes = BTreeMap::<_, String>::new();
            for body in &kept.comments.bodies {
                let Some((r, c)) = crate::keep::Comments::current(wb, sheet, body.at) else {
                    continue;
                };
                let (Some(row), Some(col)) = (rows.place(r), cols.place(c)) else {
                    continue;
                };
                let Some(content) = kept
                    .comments
                    .text
                    .get(&body.at)
                    .and_then(|s| s.get(body.range.clone()))
                else {
                    continue;
                };
                let text = notes.entry((row, col)).or_default();
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(content);
            }
            clip.notes.extend(
                notes
                    .into_iter()
                    .map(|(at, text)| (at, Arc::<str>::from(text))),
            );
        }
        // Locally edited notes take precedence, as in Workbook::cell_comment.
        clip.notes.extend(
            sheet.comments.iter().filter_map(|(&(r, c), text)| {
                Some(((rows.place(r)?, cols.place(c)?), text.clone()))
            }),
        );
        // Where the part of a range that is copied is in the copy.
        let place = |range: &MergedRange| {
            let (start_row, end_row) = rows.places(range.start_row, range.end_row)?;
            let (start_col, end_col) = cols.places(range.start_col, range.end_col)?;
            Some(MergedRange {
                start_row,
                start_col,
                end_row,
                end_col,
            })
        };
        let index = wb.sheets.iter().position(|page| std::ptr::eq(page, sheet));
        clip.rules = index.map(|index| CopiedRules::placed(wb, index, place));
        let entries = index.map(|index| CopiedEntries::placed(wb, index, place));
        clip.entries = entries.unwrap_or_default();
        // An array formula is copied as one only if all of it is.
        let whole = |array: &MergedRange| {
            rows.holds(array.start_row, array.end_row) && cols.holds(array.start_col, array.end_col)
        };
        let mut styles: HashMap<usize, usize> = HashMap::new();
        let left = cols.runs.first().map_or(0, |run| run.0);
        let right = cols.runs.last().map_or(0, |run| run.1);
        let filled = (rows.runs.iter())
            .flat_map(|&(first, last, _)| sheet.cells.scan_range((first, left)..=(last, right)));
        for (&(r, c), cell) in filled {
            let (Some(row), Some(col)) = (rows.place(r), cols.place(c)) else {
                continue;
            };
            let style = *styles.entry(cell.style_id).or_insert_with(|| {
                let mut style = wb.style(cell.style_id).clone();
                // Custom formats are numbered per workbook, so take the code along.
                if style.num_fmt_code.is_none() {
                    style.num_fmt_code = wb.number_formats.get(&style.num_fmt_id).cloned();
                }
                if style == CellStyle::default() {
                    return 0;
                }
                clip.styles.push(style);
                clip.source_styles.push(cell.style_id);
                clip.styles.len() - 1
            });
            let array = cell.fixed_array().filter(|_| cell.formula.is_some());
            let formula = cell
                .formula
                .as_ref()
                .filter(|_| !sheet.hides_formula(wb, &cell))
                .filter(|_| array.as_ref().is_none_or(whole))
                .map(|text| ClipFormula {
                    text: text.clone(),
                    row: r,
                    col: c,
                    table: sheet
                        .tables
                        .iter()
                        .find(|t| t.range.contains(r, c))
                        .map(|t| t.display_name.as_str().into()),
                    spills: Some(cell.spill.is_some()),
                });
            clip.cells.insert(
                (row, col),
                ClipCell {
                    content: ClipContent::Value(cell.value.clone()),
                    array: array
                        .filter(|_| formula.is_some())
                        .map(|a| (a.end_row - a.start_row + 1, a.end_col - a.start_col + 1)),
                    formula,
                    style,
                    hyperlink: cell.hyperlink.clone(),
                    lost: None,
                    spilled: false,
                    picture: cell.picture().cloned(),
                },
            );
        }
        for (&(row, col), cell) in sheet
            .cells
            .busy()
            .filter(|(_, cell)| cell.formula.is_some())
        {
            let Some(range) = cell.array_range else {
                continue;
            };
            let Some(part) = place(&range) else {
                continue;
            };
            let first = (part.start_row, part.start_col);
            let last = (part.end_row, part.end_col);
            if cell.spill.is_none() {
                if !whole(&range) {
                    clip.tear_array(first, last);
                }
                continue;
            }
            if sheet.hides_formula(wb, cell) {
                continue;
            }
            // The formula has to come along to fill the cells again.
            if rows.place(row).is_none() || cols.place(col).is_none() {
                continue;
            }
            // Without a line in the middle, its results would no longer be next to the
            // cells that they were next to.
            let fits = rows.fits(range.start_row, range.end_row)
                && cols.fits(range.start_col, range.end_col);
            if !fits {
                clip.tear_array(first, last);
                continue;
            }
            for (at, copied) in clip.part(first, last) {
                copied.spilled |= *at != first;
            }
        }
        for m in &sheet.merged_cells {
            // Its text is in the first cell, so without that nothing is merged.
            if rows.place(m.start_row).is_none() || cols.place(m.start_col).is_none() {
                continue;
            }
            // Nor if only a part of it was selected. Hidden lines do not count.
            let is_all = (m.start_row..=m.end_row)
                .all(|r| rows.place(r).is_some() || sheet.is_row_hidden(r))
                && (m.start_col..=m.end_col)
                    .all(|c| cols.place(c).is_some() || sheet.is_col_hidden(c));
            clip.merges.extend(place(m).filter(|_| is_all));
        }
        clip.merges
            .retain(|m| m.start_row != m.end_row || m.start_col != m.end_col);
        clip
    }

    /// Tab-separated text. Excel puts a cell with line breaks in quotes.
    pub fn from_text(text: &str) -> Option<Self> {
        let mut clip = Self::empty(false, true);
        for (at, field) in text_fields(text) {
            (clip.rows, clip.cols) = (at.0 + 1, clip.cols.max(at.1 + 1));
            let cell = ClipCell {
                content: ClipContent::Shown(field),
                ..Default::default()
            };
            if !clip.add(at, cell) {
                break;
            }
        }
        (!clip.cells.is_empty()).then_some(clip)
    }

    /// The one table in `html`. `None` if there is none, or if there is anything
    /// besides it that plain text would keep. `text` is the same copy as plain text.
    pub fn from_html(html: &str, text: Option<&str>) -> Option<Self> {
        HtmlTable::read(html, text)
    }

    /// The `XML Spreadsheet` that Excel for Windows offers, with formulas and formats.
    /// `text` is the same copy as plain text, which leaves out rows that a filter hides.
    pub fn from_xml_spreadsheet(xml: &str, text: Option<&str>) -> Option<Self> {
        read_xml_spreadsheet(xml, text)
    }

    /// Leave out empty rows and columns at the end, for a copy of whole columns.
    pub(crate) fn trimmed(&self) -> Self {
        let mut clip = self.clone();
        let last = |f: fn(&(u32, u32)) -> u32| self.cells.keys().map(f).max().unwrap_or(0);
        let merges = |f: fn(&MergedRange) -> u32| self.merges.iter().map(f).max().unwrap_or(0);
        clip.rows = (last(|k| k.0).max(merges(|m| m.end_row)) + 1).min(clip.rows);
        clip.cols = (last(|k| k.1).max(merges(|m| m.end_col)) + 1).min(clip.cols);
        clip
    }

    /// The copy as a table that other spreadsheet apps read with its formats. Only for
    /// a clip from [`Clip::copy`], together with the workbook it was copied from.
    pub fn to_html(&self, wb: &Workbook, marker: &str) -> String {
        let mut covered = BTreeSet::new();
        let mut spans = HashMap::new();
        for m in &self.merges {
            spans.insert((m.start_row, m.start_col), m);
            for r in m.start_row..=m.end_row {
                covered.extend((m.start_col..=m.end_col).map(|c| (r, c)));
            }
            covered.remove(&(m.start_row, m.start_col));
        }
        let css: Vec<String> = self
            .styles
            .iter()
            .zip(&self.source_styles)
            .map(|(style, &id)| css_of(style, wb.format_code_for(id)))
            .collect();
        // Excel reads the values only if the page itself names their namespace.
        let mut out = format!(
            r#"<html xmlns:x="urn:schemas-microsoft-com:office:excel"><body><table {MARKER}="{}" {DATES}="1900" style="border-collapse:collapse">"#,
            html_attr(marker)
        );
        for r in 0..self.rows {
            out.push_str("<tr>");
            for c in 0..self.cols {
                if covered.contains(&(r, c)) {
                    continue;
                }
                out.push_str("<td");
                if let Some(m) = spans.get(&(r, c)) {
                    let (down, across) = (m.end_row - m.start_row + 1, m.end_col - m.start_col + 1);
                    let _ = write!(out, r#" rowspan="{down}" colspan="{across}""#);
                }
                let Some(cell) = self.cells.get(&(r, c)) else {
                    out.push_str("></td>");
                    continue;
                };
                let ClipContent::Value(value) = &cell.content else {
                    out.push_str("></td>");
                    continue;
                };
                let css = &css[cell.style];
                if !css.is_empty() {
                    let _ = write!(out, r#" style="{}""#, html_attr(css));
                }
                match value {
                    CellValue::Number(n) => {
                        // Other apps count dates from 1900, unless their workbook does not.
                        let code = wb.format_code_for(self.source_styles[cell.style]);
                        let days = if wb.date_1904 && counts_days(*n, code.unwrap_or("General")) {
                            DAYS_1904
                        } else {
                            0.0
                        };
                        let _ = write!(out, r#" x:num="{}""#, n + days);
                    }
                    CellValue::Bool(b) => {
                        let _ = write!(out, r#" x:bool="{}""#, b.to_string().to_uppercase());
                    }
                    CellValue::Text(_) | CellValue::RichText(_) => out.push_str(" x:str"),
                    // Excel takes any error that is named here for #REF!, so the text says it.
                    CellValue::Error(_) | CellValue::Empty => {}
                }
                if let Some(f) = &cell.formula {
                    let _ = write!(
                        out,
                        r#" {FORMULA}="{}" {FORMULA_AT}="{},{}""#,
                        html_attr(&f.text),
                        f.row,
                        f.col
                    );
                }
                if cell.spilled {
                    let _ = write!(out, r#" {SPILLED}="1""#);
                }
                out.push('>');
                let shown = wb.format_cell_value(value, self.source_styles[cell.style]);
                let shown = escape_xml_text(&shown).replace('\n', LINE_BREAK);
                match cell.hyperlink.as_ref().filter(|l| l.is_external) {
                    Some(link) => {
                        let target = html_attr(&link.target);
                        let _ = write!(out, r#"<a href="{target}">{shown}</a>"#);
                    }
                    None => out.push_str(&shown),
                }
                out.push_str("</td>");
            }
            out.push_str("</tr>");
        }
        out.push_str("</table></body></html>");
        out
    }
}

/// HTML has no `&apos;`.
fn html_attr(value: &str) -> String {
    crate::table_xml::escape_xml_attr(value).replace("&apos;", "&#39;")
}

/// Without the rule, Excel starts a new row.
const LINE_BREAK: &str = r#"<br style="mso-data-placement:same-cell">"#;
/// Marks a table that Jadawel copied, and which copy it is.
const MARKER: &str = "data-jadawel";
const FORMULA: &str = "data-jadawel-formula";
const FORMULA_AT: &str = "data-jadawel-at";
/// On a cell that is filled by the formula in another one.
const SPILLED: &str = "data-jadawel-spilled";
/// The year that dates count from.
const DATES: &str = "data-jadawel-dates";
/// How much later dates begin to count in a workbook of old versions of Excel for Mac.
pub(crate) const DAYS_1904: f64 = 1462.0;

/// Whether a number with this format is a day, or a time of one, and not a duration.
fn counts_days(n: f64, code: &str) -> bool {
    match date_pattern(code) {
        Some((_, elapsed)) => !elapsed && (n >= 1.0 || is_calendar_date(code)),
        None => false,
    }
}

/// The fields of tab-separated text one by one, with their row and column. The line
/// break after the last row starts no new row.
fn text_fields(text: &str) -> impl Iterator<Item = ((u32, u32), String)> + '_ {
    let mut rest = text.trim_end_matches('\0');
    let (mut row, mut col) = (0u32, 0u32);
    std::iter::from_fn(move || {
        if rest.is_empty() && col == 0 {
            return None;
        }
        let (field, len) = quoted_field(rest).unwrap_or_else(|| {
            let len = rest.find(['\t', '\n', '\r']).unwrap_or(rest.len());
            (rest[..len].to_owned(), len)
        });
        let at = (row, col);
        rest = &rest[len..];
        if let Some(after) = rest.strip_prefix('\t') {
            rest = after;
            col += 1;
        } else {
            let end = rest.strip_prefix("\r\n");
            let end = end.or_else(|| rest.strip_prefix(['\r', '\n']));
            rest = end.unwrap_or(rest);
            (row, col) = (row + 1, 0);
        }
        Some((at, field))
    })
}

/// A field in quotes, and how much of `text` it takes. `None` if the quotes are
/// part of the text.
fn quoted_field(text: &str) -> Option<(String, usize)> {
    let inner = text.strip_prefix('"')?;
    let mut field = String::new();
    let mut chars = inner.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if ch != '"' {
            field.push(ch);
        } else if chars.next_if(|&(_, next)| next == '"').is_some() {
            field.push('"');
        } else {
            let after = &inner[i + 1..];
            let ends = after.is_empty() || after.starts_with(['\t', '\n', '\r']);
            // Line breaks inside a field are single characters in a cell.
            return ends.then(|| (field.replace("\r\n", "\n"), i + 2));
        }
    }
    None
}

// ---- Text that stands for a number or a date ----

/// A number or date as people and other apps write it, and the format that shows it so.
/// Plain numbers have no format of their own.
pub(crate) fn shown_value(raw: &str, date_1904: bool) -> Option<(f64, &'static str)> {
    if let Some((number, code)) = grouped_number(raw) {
        return Some((number, code));
    }
    let text = raw.trim();
    let b = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        b.get(range)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    };
    let date = digits(0..4) && digits(5..7) && digits(8..10) && b[4] == b'-' && b[7] == b'-';
    // Before 1900 there are no date numbers. 1447-09-01 is a Hijri date.
    if !date || &text[..4] < "1900" {
        return None;
    }
    let code = match &b[10..] {
        [] => "yyyy-mm-dd",
        [b' ' | b'T', time @ ..] if matches!(time.len(), 5 | 8) => "yyyy-mm-dd h:mm",
        _ => return None,
    };
    let serial = crate::hijri::parse_iso_datetime_to_serial(text, date_1904)?;
    (serial >= 0.0).then_some((serial, code))
}

/// `1,240.50`, `-12.5%`, `(300)` and `١٬٢٤٠٫٥`, but not `00123` or a long account number.
fn grouped_number(raw: &str) -> Option<(f64, &'static str)> {
    let mut text = String::with_capacity(raw.len());
    let mut special = false;
    for ch in raw.trim().chars() {
        let plain = match ch {
            '\u{660}'..='\u{669}' => (b'0' + (ch as u32 - 0x660) as u8) as char,
            '\u{6F0}'..='\u{6F9}' => (b'0' + (ch as u32 - 0x6F0) as u8) as char,
            '\u{66B}' => '.',
            '\u{66C}' => ',',
            '\u{66A}' => '%',
            '\u{2212}' => '-',
            // Direction marks that Arabic text has around a sign.
            '\u{200E}' | '\u{200F}' | '\u{61C}' => {
                special = true;
                continue;
            }
            _ => ch,
        };
        special |= plain != ch || matches!(plain, ',' | '%' | '(');
        text.push(plain);
    }
    // Leave the rest to the rules for typed text.
    if !special {
        return None;
    }
    let (body, percent) = match text.strip_suffix('%') {
        Some(body) => (body.trim_end(), true),
        None => (text.as_str(), false),
    };
    let (body, negative) = match body.strip_prefix('(').and_then(|b| b.strip_suffix(')')) {
        Some(body) => (body, true),
        None => match body.strip_prefix(['-', '+']) {
            Some(rest) => (rest, body.starts_with('-')),
            None => (body, false),
        },
    };
    let (whole, fraction) = match body.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (body, None),
    };
    let grouped = whole.contains(',');
    let mut groups = whole.split(',');
    let first = groups.next()?;
    let is_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if first.is_empty()
        || !is_digits(first)
        || (grouped && first.len() > 3)
        || !groups.all(|g| g.len() == 3 && is_digits(g))
        || fraction.is_some_and(|f| f.is_empty() || !is_digits(f))
        || (whole.len() > 1 && first.starts_with('0'))
    {
        return None;
    }
    let whole = whole.replace(',', "");
    if whole.len() > 15 {
        return None;
    }
    let number: f64 = format!("{whole}.{}", fraction.unwrap_or("0"))
        .parse()
        .ok()?;
    let number = if negative { -number } else { number };
    Some(match (percent, grouped, fraction.is_some()) {
        (true, _, false) => (number / 100.0, "0%"),
        (true, _, true) => (number / 100.0, "0.00%"),
        (_, true, false) => (number, "#,##0"),
        (_, true, true) => (number, "#,##0.00"),
        _ => (number, "General"),
    })
}

// ---- Formulas that count rows and columns: R[-1]C[2] ----

#[derive(Clone, Copy)]
enum Axis {
    Absolute(i64),
    Relative(i64),
}

impl Axis {
    /// The zero-based position seen from `at`, and whether it is fixed.
    fn resolve(self, at: u32, limit: u32) -> Option<(u32, bool)> {
        let (index, fixed) = match self {
            Self::Absolute(n) => (n - 1, true),
            Self::Relative(d) => (i64::from(at) + d, false),
        };
        (0..i64::from(limit))
            .contains(&index)
            .then_some((index as u32, fixed))
    }
}

/// `R1C1`, `RC[-2]`, `R[1]` or `C3` at the start of `text`, with its length.
fn r1c1_ref(text: &str) -> Option<(usize, Option<Axis>, Option<Axis>)> {
    let b = text.as_bytes();
    let mut i = 0;
    let mut axis = |letter: u8| -> Option<Axis> {
        if !b.get(i)?.eq_ignore_ascii_case(&letter) {
            return None;
        }
        i += 1;
        if b.get(i) == Some(&b'[') {
            let end = i + text[i..].find(']')?;
            let offset = text[i + 1..end].parse().ok()?;
            i = end + 1;
            return Some(Axis::Relative(offset));
        }
        let digits = b[i..].iter().take_while(|d| d.is_ascii_digit()).count();
        if digits == 0 {
            return Some(Axis::Relative(0));
        }
        let n = text[i..i + digits].parse().ok()?;
        i += digits;
        Some(Axis::Absolute(n))
    };
    let row = axis(b'R');
    let col = axis(b'C');
    if row.is_none() && col.is_none() {
        return None;
    }
    let ends = text[i..].chars().next().is_none_or(|c| {
        !(c.is_alphanumeric() || matches!(c, '_' | '.' | '(' | '[' | '!' | '\\' | '\''))
    });
    ends.then_some((i, row, col))
}

/// Rewrite a formula with row and column numbers as seen from a cell. `None` if a
/// reference leaves the sheet.
fn r1c1_to_a1(formula: &str, (row, col): (u32, u32)) -> Option<String> {
    let part = |r: Option<Axis>, c: Option<Axis>| -> Option<String> {
        let mut out = String::new();
        if let Some(c) = c {
            let (index, fixed) = c.resolve(col, MAX_EXCEL_COLS)?;
            out.push_str(if fixed { "$" } else { "" });
            out.push_str(&col_index_to_letters(index));
        }
        if let Some(r) = r {
            let (index, fixed) = r.resolve(row, MAX_EXCEL_ROWS)?;
            out.push_str(if fixed { "$" } else { "" });
            let _ = write!(out, "{}", index + 1);
        }
        Some(out)
    };
    let mut out = String::with_capacity(formula.len());
    let mut rest = formula;
    while let Some(ch) = rest.chars().next() {
        let len = if matches!(ch, '"' | '\'') {
            // A doubled quote inside reads as the start of another string.
            rest[1..].find(ch).map_or(rest.len(), |end| end + 2)
        } else if let Some((len, r, c)) = r1c1_ref(rest) {
            let first = part(r, c)?;
            let whole = r.is_none() || c.is_none();
            let second = rest[len..].strip_prefix(':').and_then(r1c1_ref);
            rest = &rest[len..];
            out.push_str(&first);
            match second {
                Some((len, r, c)) => {
                    out.push(':');
                    out.push_str(&part(r, c)?);
                    rest = &rest[1 + len..];
                }
                None if whole => {
                    out.push(':');
                    out.push_str(&first);
                }
                None => {}
            }
            continue;
        } else if ch.is_alphanumeric() || matches!(ch, '_' | '\\') {
            rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '\\')))
                .unwrap_or(rest.len())
        } else if ch == '[' {
            // Columns of a table, or another workbook.
            crate::table_xml::scan_balanced_brackets(rest, 0)?
        } else {
            ch.len_utf8()
        };
        out.push_str(&rest[..len]);
        rest = &rest[len..];
    }
    Some(out)
}

/// A formula from another app at position `(r, c)` of the copied block, or what was lost
/// if it reaches too far from there.
fn read_formula(raw: Option<&str>, r: u32, c: u32) -> (Option<ClipFormula>, Option<Lost>) {
    let formula = raw.and_then(|raw| foreign_formula(raw, r, c));
    let lost = (raw.is_some() && formula.is_none()).then_some(Lost::Formula);
    (formula, lost)
}

fn foreign_formula(raw: &str, r: u32, c: u32) -> Option<ClipFormula> {
    let at = (MIDDLE.0.checked_add(r)?, MIDDLE.1.checked_add(c)?);
    if at.0 >= MAX_EXCEL_ROWS || at.1 >= MAX_EXCEL_COLS {
        return None;
    }
    let raw = raw.trim();
    let text = r1c1_to_a1(raw.strip_prefix('=').unwrap_or(raw), at)?;
    Some(ClipFormula {
        text: text.into(),
        row: at.0,
        col: at.1,
        table: None,
        spills: None,
    })
}

// ---- XML Spreadsheet ----

fn set_format(style: &mut CellStyle, format: &Format) {
    (style.num_fmt_id, style.num_fmt_code) = match format {
        Format::BuiltIn(id) => (*id, None),
        Format::Code(code) => (0, Some(Arc::from(code.as_str()))),
        Format::Boolean | Format::Unknown => (0, None),
    };
}

/// Formats by what they say, to find one without looking at all of them.
#[derive(Default)]
pub(crate) struct StyleIndex(HashMap<u64, Vec<usize>>);

impl StyleIndex {
    pub fn of(styles: &[CellStyle]) -> Self {
        let mut index = Self::default();
        for (i, style) in styles.iter().enumerate() {
            index.0.entry(Self::key(style)).or_default().push(i);
        }
        index
    }

    fn key(style: &CellStyle) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        format!("{style:?}").hash(&mut hasher);
        hasher.finish()
    }

    /// The position of `style` in `styles`, at the end if it is new.
    pub fn intern(&mut self, styles: &mut Vec<CellStyle>, style: CellStyle) -> usize {
        let known = self.0.entry(Self::key(&style)).or_default();
        let same = |s: &CellStyle| s == &style && s.origin.is(style.origin);
        if let Some(&i) = known.iter().find(|&&i| styles.get(i).is_some_and(same)) {
            return i;
        }
        known.push(styles.len());
        styles.push(style);
        styles.len() - 1
    }
}

/// Rows that are not shown, as runs from top to bottom.
#[derive(Default)]
struct Hidden(Vec<std::ops::Range<u32>>);

impl Hidden {
    /// Rows come in order, each after the ones that are there.
    fn add(&mut self, rows: std::ops::Range<u32>) {
        match self.0.last_mut() {
            Some(last) if last.end == rows.start => last.end = rows.end,
            _ => self.0.push(rows),
        }
    }

    fn overlaps(&self, rows: std::ops::Range<u32>) -> bool {
        let next = self.0.partition_point(|run| run.end <= rows.start);
        self.0.get(next).is_some_and(|run| run.start < rows.end)
    }

    fn contains(&self, row: u32) -> bool {
        self.overlaps(row..row + 1)
    }

    /// How many rows before `end` are hidden.
    fn before(&self, end: u32) -> u32 {
        let runs = self.0.iter().take_while(|run| run.start < end);
        runs.map(|run| run.end.min(end) - run.start).sum()
    }
}

/// Excel refuses a file with a longer font name.
const MAX_FONT_NAME: usize = 31;

fn set_font_family(style: &mut CellStyle, name: &str) {
    let known = !name.is_empty() && !name.chars().any(char::is_control);
    if known && name.encode_utf16().count() <= MAX_FONT_NAME {
        style.font.family = name.into();
    }
}

/// An attribute by its local name, whatever its namespace.
fn xml_attr(node: roxmltree::Node<'_, '_>, name: &str) -> Option<String> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value().to_owned())
}

fn read_xml_spreadsheet(xml: &str, text: Option<&str>) -> Option<Clip> {
    let limits = SecurityLimits::default();
    let doc = parse_xml_safe("clipboard", xml.trim_end_matches('\0'), &limits).ok()?;
    type Node<'a> = roxmltree::Node<'a, 'a>;
    let number = |node: Node<'_>, name: &str| xml_attr(node, name)?.trim().parse::<u32>().ok();
    let child = |node: Node<'_>, name: &str| -> bool { node.tag_name().name() == name };
    let table = doc.descendants().find(|n| child(*n, "Table"))?;

    let mut clip = Clip::empty(true, true);
    let mut ids: HashMap<String, usize> = HashMap::new();
    let mut formats: HashMap<usize, Format> = HashMap::new();
    let styles = doc.descendants().find(|n| child(*n, "Styles"));
    for node in styles.iter().flat_map(|n| n.children()) {
        let Some(id) = xml_attr(node, "ID").filter(|_| child(node, "Style")) else {
            continue;
        };
        // The normal style of the other workbook becomes the normal style here.
        if id == "Default" {
            ids.insert(id, 0);
            continue;
        }
        let parent = xml_attr(node, "Parent").and_then(|p| ids.get(&p).copied());
        let mut style = clip.styles[parent.unwrap_or(0)].clone();
        let mut format = parent.and_then(|p| formats.get(&p).cloned());
        for part in node.children().filter(Node::is_element) {
            format = xml_style_part(&mut style, part).or(format);
        }
        clip.styles.push(style);
        let index = clip.styles.len() - 1;
        formats.extend(format.map(|format| (index, format)));
        ids.insert(id, index);
    }
    let style_of = |node: Node<'_>| xml_attr(node, "StyleID").and_then(|id| ids.get(&id).copied());

    let table_style = style_of(table);
    let mut column_styles: Vec<(u32, u32, usize)> = Vec::new();
    // Dates whose format means nothing here are still shown as dates.
    let mut dated: HashMap<usize, usize> = HashMap::new();
    // Numbers whose format means nothing here, and which would look different.
    let mut unclear: HashSet<(u32, u32)> = HashSet::new();
    let from_1904 = doc.descendants().any(|n| child(n, "Date1904"));
    let mut hidden = Hidden::default();
    let (mut merged, mut in_arrays) = (0u64, 0u64);
    let (mut next_row, mut next_col) = (0u32, 0u32);
    let (mut last_row, mut last_col) = (0u32, 0u32);
    'rows: for node in table.children().filter(Node::is_element) {
        let span = number(node, "Span").unwrap_or(0);
        if child(node, "Column") {
            let first = number(node, "Index").map_or(next_col, |i| i.saturating_sub(1));
            if first < next_col {
                return None;
            }
            next_col = first.saturating_add(span).saturating_add(1);
            if let Some(style) = style_of(node) {
                column_styles.push((first, next_col - 1, style));
            }
            continue;
        }
        if !child(node, "Row") {
            continue;
        }
        let row = number(node, "Index").map_or(next_row, |i| i.saturating_sub(1));
        // Excel writes rows and cells in order. Going back would take the same ones
        // again and again.
        if row < next_row {
            return None;
        }
        next_row = row.checked_add(span)?.checked_add(1)?;
        if next_row > MAX_EXCEL_ROWS {
            return None;
        }
        if xml_attr(node, "Hidden").as_deref() == Some("1") {
            hidden.add(row..next_row);
        }
        let row_style = style_of(node);
        let mut col = 0u32;
        for cell in node.children().filter(|n| child(*n, "Cell")) {
            if let Some(index) = number(cell, "Index") {
                if index.saturating_sub(1) < col {
                    return None;
                }
                col = index.saturating_sub(1);
            }
            let across = number(cell, "MergeAcross").unwrap_or(0);
            let down = number(cell, "MergeDown").unwrap_or(0);
            let (end_row, end_col) = (row.checked_add(down)?, col.checked_add(across)?);
            if end_row >= MAX_EXCEL_ROWS || end_col >= MAX_EXCEL_COLS {
                return None;
            }
            if across + down > 0 {
                merged += u64::from(across + 1) * u64::from(down + 1);
                if merged > MAX_MERGED_CELLS {
                    return None;
                }
            }
            let mut style = style_of(cell)
                .or(row_style)
                .or_else(|| {
                    let next = column_styles.partition_point(|(_, last, _)| *last < col);
                    let of = column_styles.get(next).filter(|(first, ..)| *first <= col);
                    of.map(|&(_, _, style)| style)
                })
                .or(table_style)
                .unwrap_or(0);
            let mut content = cell
                .children()
                .find(|n| child(*n, "Data"))
                .map(xml_value)
                .unwrap_or_default();
            match (formats.get(&style), &content) {
                (Some(Format::Boolean), ClipContent::Value(CellValue::Number(n)))
                    if *n == 0.0 || *n == 1.0 =>
                {
                    content = ClipContent::Value(CellValue::Bool(*n == 1.0));
                }
                (Some(Format::Unknown), ClipContent::Value(CellValue::Number(_))) => {
                    unclear.insert((row, col));
                }
                (Some(Format::Unknown), ClipContent::Date(_)) => {
                    style = *dated.entry(style).or_insert_with(|| {
                        let mut as_date = clip.styles[style].clone();
                        as_date.num_fmt_id = 22;
                        clip.styles.push(as_date);
                        clip.styles.len() - 1
                    });
                }
                _ => {}
            }
            // The first day of the other workbook is only there for its time.
            if let ClipContent::Date(iso) = &mut content {
                let time = iso.strip_prefix("1904-01-01T").filter(|_| from_1904);
                if let Some(time) = time.filter(|t| t.contains(|c| matches!(c, '1'..='9'))) {
                    *iso = format!("{NO_DAY}T{time}");
                }
            }
            let range = xml_attr(cell, "ArrayRange");
            let array = range.as_deref().and_then(|range| {
                let (a, b) = range.split_once(':').unwrap_or((range, range));
                let corner = |text: &str| {
                    let (_, r, c) = r1c1_ref(text)?;
                    let r = r?.resolve(row, MAX_EXCEL_ROWS)?.0;
                    Some((r, c?.resolve(col, MAX_EXCEL_COLS)?.0))
                };
                let ((r1, c1), (r2, c2)) = (corner(a)?, corner(b)?);
                (r1 == row && c1 == col && r2 >= r1 && c2 >= c1).then(|| (r2 - r1 + 1, c2 - c1 + 1))
            });
            // Arrays do not overlap, so together they are no larger than the copy.
            in_arrays += array.map_or(0, |(down, across)| u64::from(down) * u64::from(across));
            if in_arrays > MAX_MERGED_CELLS {
                return None;
            }
            let link = xml_attr(cell, "HRef");
            let raw = xml_attr(cell, "Formula");
            let (mut formula, mut lost) = read_formula(raw.as_deref(), row, col);
            if range.is_some() && array.is_none() {
                (formula, lost) = (None, Some(Lost::Array));
            }
            let room = clip.add(
                (row, col),
                ClipCell {
                    content,
                    array: array.filter(|_| formula.is_some()),
                    formula,
                    style,
                    hyperlink: link.and_then(|target| external_link(&target)),
                    lost,
                    spilled: false,
                    picture: None,
                },
            );
            if !room {
                break 'rows;
            }
            if across + down > 0 {
                clip.merges.push(MergedRange {
                    start_row: row,
                    start_col: col,
                    end_row,
                    end_col,
                });
                for r in row..=end_row {
                    for c in col..=end_col {
                        if (r, c) != (row, col) && style != 0 {
                            let cell = ClipCell {
                                style,
                                ..Default::default()
                            };
                            clip.cells.entry((r, c)).or_insert(cell);
                        }
                    }
                }
            }
            last_row = last_row.max(end_row + 1);
            last_col = last_col.max(end_col + 1);
            col = end_col + 1;
        }
    }
    let rows = number(table, "ExpandedRowCount").unwrap_or(0);
    let cols = number(table, "ExpandedColumnCount").unwrap_or(0);
    clip.rows = rows.max(last_row).min(MAX_EXCEL_ROWS);
    clip.cols = cols.max(last_col).min(MAX_EXCEL_COLS);
    if clip.rows == 0 || clip.cols == 0 {
        return None;
    }
    // An array formula that reaches past the copied cells was not copied whole.
    let torn = |at: (u32, u32), (down, across): (u32, u32)| {
        u64::from(at.0) + u64::from(down) > u64::from(clip.rows)
            || u64::from(at.1) + u64::from(across) > u64::from(clip.cols)
    };
    let arrays = clip.cells.iter();
    let arrays: Vec<_> = arrays
        .filter_map(|(&at, cell)| Some((at, cell.array.filter(|&size| torn(at, size))?)))
        .collect();
    let end = (clip.rows - 1, clip.cols - 1);
    for ((r, c), (down, across)) in arrays {
        let last = (
            r.saturating_add(down - 1).min(end.0),
            c.saturating_add(across - 1).min(end.1),
        );
        clip.tear_array((r, c), last);
    }
    clip.settle_merges();
    if !unclear.is_empty() {
        clip.take_shown(&unclear, &hidden, text.unwrap_or_default());
    }
    clip.leave_out_filtered(&hidden, text);
    Some(clip)
}

impl Clip {
    /// Excel lists rows that a filter hides, although it does not copy them. Rows that
    /// someone hid are part of the copy, and then the text has them too.
    fn leave_out_filtered(&mut self, hidden: &Hidden, text: Option<&str>) {
        let visible = self.rows - hidden.before(self.rows);
        if visible < self.rows && visible > 0 && text.map(count_rows) == Some(visible) {
            self.leave_out_rows(hidden);
        }
    }

    /// Numbers in `cells` become what the other app shows, if that is something else.
    fn take_shown(&mut self, cells: &HashSet<(u32, u32)>, hidden: &Hidden, text: &str) {
        let copied = count_rows(text);
        let all = copied == self.rows;
        if !all && copied != self.rows - hidden.before(self.rows) {
            return;
        }
        let mut rows = (0..self.rows).filter(|&r| all || !hidden.contains(r));
        let (mut at, mut row) = (None, None);
        for ((r, c), shown) in text_fields(text) {
            if at != Some(r) {
                (at, row) = (Some(r), rows.next());
            }
            let Some(key) = row.map(|row| (row, c)).filter(|key| cells.contains(key)) else {
                continue;
            };
            let Some(cell) = self.cells.get_mut(&key) else {
                continue;
            };
            if let ClipContent::Value(CellValue::Number(n)) = cell.content {
                cell.content = plain_or_shown(n, &shown);
            }
        }
    }

    fn leave_out_rows(&mut self, hidden: &Hidden) {
        // An array formula that loses a row is copied as its results.
        let arrays = self.cells.iter();
        let torn: Vec<_> = arrays
            .filter_map(|(&at, cell)| Some((at, cell.array?)))
            .filter(|((r, _), (down, _))| hidden.overlaps(*r..r + down))
            .collect();
        for ((r, c), (down, across)) in torn {
            self.tear_array((r, c), (r + down - 1, c + across - 1));
        }
        let rows: Vec<u32> = (0..self.rows).filter(|r| !hidden.contains(*r)).collect();
        let place = |row: u32| rows.partition_point(|&r| r < row) as u32;
        self.cells = std::mem::take(&mut self.cells)
            .into_iter()
            .filter(|((r, _), _)| !hidden.contains(*r))
            .map(|((r, c), cell)| ((place(r), c), cell))
            .collect();
        self.merges.retain_mut(|m| {
            let end = place(m.end_row + 1);
            if hidden.contains(m.start_row) || end == 0 {
                return false;
            }
            (m.start_row, m.end_row) = (place(m.start_row), end - 1);
            m.start_row != m.end_row || m.start_col != m.end_col
        });
        self.rows = rows.len() as u32;
    }
}

fn count_rows(text: &str) -> u32 {
    text_fields(text).filter(|((_, col), _)| *col == 0).count() as u32
}

/// The number, if it is shown as it is without a format, or what is shown.
fn plain_or_shown(n: f64, shown: &str) -> ClipContent {
    let value = CellValue::Number(n);
    // Nothing is shown of a number that is wider than its column.
    let hidden = shown.trim().chars().all(|c| c == '#');
    if hidden || crate::shown::looks_like(n, shown) {
        ClipContent::Value(value)
    } else {
        ClipContent::Value(CellValue::text(shown))
    }
}

fn xml_value(data: roxmltree::Node<'_, '_>) -> ClipContent {
    let text: String = data
        .descendants()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect();
    let kind = data.attributes().find(|a| a.name() == "Type");
    let trimmed = text.trim();
    ClipContent::Value(match kind.map_or("String", |a| a.value()) {
        "Number" => match trimmed.parse::<f64>() {
            Ok(n) if n.is_finite() => CellValue::Number(n),
            _ => CellValue::text(text),
        },
        "Boolean" => CellValue::Bool(trimmed == "1"),
        "Error" => CellError::from_code(trimmed)
            .map(CellValue::Error)
            .unwrap_or_else(|| CellValue::text(trimmed)),
        "DateTime" => return ClipContent::Date(trimmed.to_owned()),
        _ if text.is_empty() => CellValue::Empty,
        _ => CellValue::text(text.replace("\r\n", "\n")),
    })
}

/// Take over one part of a format. Returns the number format if it is that part.
fn xml_style_part(style: &mut CellStyle, part: roxmltree::Node<'_, '_>) -> Option<Format> {
    let on = |name: &str| xml_attr(part, name).is_some_and(|v| v == "1");
    let color = |name: &str| xml_attr(part, name).and_then(|v| Color::from_hex(&v));
    match part.tag_name().name() {
        "Alignment" => {
            let align = &mut style.alignment;
            align.horizontal = match xml_attr(part, "Horizontal").as_deref() {
                Some("Left") => HorizontalAlign::Left,
                Some("Center" | "CenterAcrossSelection") => HorizontalAlign::Center,
                Some("Right") => HorizontalAlign::Right,
                Some("Justify" | "Distributed") => HorizontalAlign::Justify,
                Some("Fill") => HorizontalAlign::Fill,
                _ => HorizontalAlign::General,
            };
            align.vertical = match xml_attr(part, "Vertical").as_deref() {
                Some("Top") => VerticalAlign::Top,
                Some("Center" | "Justify" | "Distributed") => VerticalAlign::Center,
                _ => VerticalAlign::Bottom,
            };
            align.wrap_text = on("WrapText");
            align.reading_order = match xml_attr(part, "ReadingOrder").as_deref() {
                Some("LeftToRight") => 1,
                Some("RightToLeft") => 2,
                _ => 0,
            };
            let number = |name| xml_attr(part, name).and_then(|v| v.parse::<f64>().ok());
            align.indent = number("Indent").unwrap_or(0.0).clamp(0.0, 250.0) as u8;
            align.text_rotation = if on("VerticalText") {
                255
            } else {
                number("Rotate").unwrap_or(0.0).clamp(-90.0, 90.0) as i16
            };
        }
        "Borders" => {
            for border in part.children().filter(|n| n.is_element()) {
                let weight = xml_attr(border, "Weight").unwrap_or_default();
                let edge = BorderEdge {
                    style: match (xml_attr(border, "LineStyle").as_deref(), weight.as_str()) {
                        (None | Some("None"), _) => BorderLineStyle::None,
                        (Some("Double"), _) => BorderLineStyle::Double,
                        (Some("Dot"), _) => BorderLineStyle::Dotted,
                        (Some("Continuous"), "0" | "") => BorderLineStyle::Hair,
                        (Some("Continuous"), "1") => BorderLineStyle::Thin,
                        (Some("Continuous"), "2") => BorderLineStyle::Medium,
                        (Some("Continuous"), _) => BorderLineStyle::Thick,
                        _ => BorderLineStyle::Dashed,
                    },
                    color: xml_attr(border, "Color").and_then(|v| Color::from_hex(&v)),
                };
                let borders = &mut style.borders;
                match xml_attr(border, "Position").as_deref() {
                    Some("Left") => borders.left = edge,
                    Some("Right") => borders.right = edge,
                    Some("Top") => borders.top = edge,
                    Some("Bottom") => borders.bottom = edge,
                    _ => {}
                }
            }
        }
        "Font" => {
            let font = &mut style.font;
            if let Some(size) = xml_attr(part, "Size").and_then(|s| s.parse::<f32>().ok()) {
                font.size_pt = size.clamp(1.0, 409.0);
            }
            font.bold = on("Bold");
            font.italic = on("Italic");
            font.underline = xml_attr(part, "Underline").is_some_and(|u| u != "None");
            font.strikethrough = on("StrikeThrough");
            font.color = color("Color").filter(|c| *c != Color::rgb(0, 0, 0));
            set_font_family(style, &xml_attr(part, "FontName").unwrap_or_default());
        }
        "Interior" => {
            let solid = xml_attr(part, "Pattern").is_none_or(|p| p != "None");
            style.fill.background = color("Color").filter(|_| solid);
        }
        "NumberFormat" => {
            let format = number_code::from_excel(&xml_attr(part, "Format").unwrap_or_default());
            set_format(style, &format);
            return Some(format);
        }
        _ => {}
    }
    None
}

/// Only links that open a page or a message are taken from other apps.
fn external_link(target: &str) -> Option<Arc<Hyperlink>> {
    let scheme = target.split(':').next()?.to_ascii_lowercase();
    matches!(scheme.as_str(), "http" | "https" | "mailto").then(|| {
        Arc::new(Hyperlink {
            target: target.into(),
            display: None,
            tooltip: None,
            is_external: true,
        })
    })
}

// ---- HTML ----

type Attributes = Vec<(String, String)>;

fn attribute<'a>(attrs: &'a Attributes, name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, value)| value.as_str())
}

/// Name in lower case, attributes, and what follows the tag that `html` starts with.
fn html_tag(html: &str) -> Option<(String, Attributes, &str)> {
    let rest = html.strip_prefix('<')?;
    let len = rest
        .find(|c: char| c.is_whitespace() || c == '>' || (c == '/' && !rest.starts_with('/')))
        .unwrap_or(rest.len());
    let name = rest[..len].to_ascii_lowercase();
    let mut rest = &rest[len..];
    let mut attrs = Attributes::new();
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        if let Some(after) = rest.strip_prefix('>') {
            return Some((name, attrs, after));
        }
        let len = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '=' | '>'))
            .unwrap_or(rest.len())
            .max(1);
        let key = rest.get(..len)?.to_ascii_lowercase();
        rest = rest[len..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            if let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                let end = after[1..].find(quote)?;
                value = &after[1..=end];
                rest = &after[end + 2..];
            } else {
                let end = after
                    .find(|c: char| c.is_whitespace() || c == '>')
                    .unwrap_or(after.len());
                (value, rest) = after.split_at(end);
            }
        }
        attrs.push((key, unescape(value)));
    }
}

const MAX_ENTITY: usize = 11;

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // The longest entity is `&#x10FFFF;`. Looking further for the end of each one
        // takes too long in a text with nothing but `&`.
        let end = rest.bytes().take(MAX_ENTITY).position(|b| b == b';');
        let entity = end.and_then(|end| Some((entity(&rest[1..end])?, end + 1)));
        let (ch, len) = entity.unwrap_or(('&', 1));
        out.push(ch);
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code).filter(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "euro" => '€',
        "pound" => '£',
        "yen" => '¥',
        "cent" => '¢',
        "copy" => '©',
        "reg" => '®',
        "deg" => '°',
        "middot" => '·',
        "times" => '×',
        "ndash" => '–',
        "mdash" => '—',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "hellip" => '…',
        "lrm" => '\u{200e}',
        "rlm" => '\u{200f}',
        _ => return None,
    })
}

/// `name: value` pairs. Values may have semicolons inside quotes.
fn declarations(css: &str) -> Vec<(String, &str)> {
    let mut out = Vec::new();
    let (mut start, mut quote, mut escaped) = (0, None, false);
    for (i, ch) in css.char_indices().chain([(css.len(), ';')]) {
        if std::mem::take(&mut escaped) && i < css.len() {
            continue;
        }
        match (ch, quote) {
            ('\\', _) => escaped = true,
            ('"' | '\'', None) => quote = Some(ch),
            (_, Some(q)) if ch == q => quote = None,
            (';', None) => {
                if let Some((name, value)) = css[start..i].split_once(':') {
                    out.push((name.trim().to_ascii_lowercase(), value.trim()));
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    out
}

fn css_color(value: &str) -> Option<Color> {
    let value = value.trim().to_ascii_lowercase();
    if let Some(args) = value.strip_prefix("rgb") {
        let args = args
            .trim_start_matches('a')
            .trim_start()
            .strip_prefix('(')?;
        let mut parts = args.split_once(')')?.0.split([',', ' ', '/']);
        let mut next = || {
            let part = parts.find(|p| !p.is_empty())?;
            part.parse::<f32>().ok()
        };
        let (r, g, b) = (next()?, next()?, next()?);
        return (next() != Some(0.0)).then(|| Color::rgb(r as u8, g as u8, b as u8));
    }
    if value.starts_with('#') && value.len() == 4 && value.is_ascii() {
        let long: String = value[1..].chars().flat_map(|c| [c, c]).collect();
        return Color::from_hex(&long);
    }
    if value.starts_with('#') {
        return Color::from_hex(&value);
    }
    Some(match value.as_str() {
        "black" => Color::rgb(0, 0, 0),
        "white" => Color::rgb(255, 255, 255),
        "red" => Color::rgb(255, 0, 0),
        "green" => Color::rgb(0, 128, 0),
        "lime" => Color::rgb(0, 255, 0),
        "blue" => Color::rgb(0, 0, 255),
        "navy" => Color::rgb(0, 0, 128),
        "yellow" => Color::rgb(255, 255, 0),
        "orange" => Color::rgb(255, 165, 0),
        "purple" => Color::rgb(128, 0, 128),
        "fuchsia" | "magenta" => Color::rgb(255, 0, 255),
        "aqua" | "cyan" => Color::rgb(0, 255, 255),
        "teal" => Color::rgb(0, 128, 128),
        "maroon" => Color::rgb(128, 0, 0),
        "olive" => Color::rgb(128, 128, 0),
        "gray" | "grey" => Color::rgb(128, 128, 128),
        "silver" => Color::rgb(192, 192, 192),
        _ => return None,
    })
}

/// A length in points, and whether it was given in points.
fn css_length(value: &str) -> Option<(f32, bool)> {
    let value = value.trim();
    let (number, points) = match value.strip_suffix("pt") {
        Some(number) => (number, true),
        None => (value.strip_suffix("px")?, false),
    };
    let number: f32 = number.trim().parse().ok()?;
    Some((if points { number } else { number * 0.75 }, points))
}

fn css_border(value: &str) -> BorderEdge {
    let mut edge = BorderEdge::default();
    let mut solid = None;
    // `rgb(1, 2, 3)` has spaces of its own.
    let value = value.replace(", ", ",");
    for token in value.split_whitespace() {
        if let Some((points, in_points)) = css_length(token) {
            // Excel writes .5pt, 1pt and 1.5pt, browsers 1px, 2px and 3px.
            let (thin, medium) = if in_points { (0.74, 1.24) } else { (1.0, 1.9) };
            solid = Some(if points <= 0.0 {
                BorderLineStyle::None
            } else if points <= thin {
                BorderLineStyle::Thin
            } else if points <= medium {
                BorderLineStyle::Medium
            } else {
                BorderLineStyle::Thick
            });
            continue;
        }
        match token.to_ascii_lowercase().as_str() {
            "solid" => edge.style = BorderLineStyle::Thin,
            "double" => edge.style = BorderLineStyle::Double,
            "dashed" => edge.style = BorderLineStyle::Dashed,
            "dotted" => edge.style = BorderLineStyle::Dotted,
            "hairline" => edge.style = BorderLineStyle::Hair,
            "none" | "hidden" => return BorderEdge::default(),
            other => edge.color = css_color(other).or(edge.color),
        }
    }
    match solid {
        Some(BorderLineStyle::None) => BorderEdge::default(),
        Some(width) if edge.style == BorderLineStyle::Thin => BorderEdge {
            style: width,
            ..edge
        },
        _ => edge,
    }
}

/// Undo CSS escapes such as `\#` and `\0022`, and drop the quotes around the value.
fn css_string(value: &str) -> String {
    let value = value.trim();
    let quoted = value
        .strip_prefix(['"', '\''])
        .and_then(|v| v.strip_suffix(['"', '\'']));
    let mut chars = quoted.unwrap_or(value).chars().peekable();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let mut hex = String::new();
        while hex.len() < 4 {
            let Some(digit) = chars.next_if(|c| c.is_ascii_hexdigit()) else {
                break;
            };
            hex.push(digit);
        }
        if hex.len() == 4 {
            let code = u32::from_str_radix(&hex, 16).ok();
            out.extend(code.and_then(char::from_u32));
        } else if hex.is_empty() {
            out.extend(chars.next());
        } else {
            // A digit of the format that was escaped for no reason.
            out.push_str(&hex);
        }
    }
    out
}

/// `look` is off for web pages, whose fonts and colours belong to the page.
/// Returns the number format, if there is one.
fn apply_css(style: &mut CellStyle, css: &str, look: bool) -> Option<Format> {
    let mut format = None;
    let visible = |c: Option<Color>| c.filter(|c| *c != Color::rgb(0, 0, 0));
    for (name, value) in declarations(css) {
        let word = value.to_ascii_lowercase();
        match name.as_str() {
            "font-weight" => {
                style.font.bold =
                    word.starts_with("bold") || word.parse::<f32>().is_ok_and(|w| w >= 600.0);
            }
            "font-style" => style.font.italic = word.starts_with("italic"),
            "text-decoration" | "text-decoration-line" => {
                style.font.underline |= word.contains("underline");
                style.font.strikethrough |= word.contains("line-through");
                if word.starts_with("none") {
                    (style.font.underline, style.font.strikethrough) = (false, false);
                }
            }
            "text-align" => {
                style.alignment.horizontal = match word.as_str() {
                    "left" => HorizontalAlign::Left,
                    "center" => HorizontalAlign::Center,
                    "right" => HorizontalAlign::Right,
                    "justify" => HorizontalAlign::Justify,
                    _ => HorizontalAlign::General,
                };
            }
            "vertical-align" => {
                style.alignment.vertical = match word.as_str() {
                    "top" => VerticalAlign::Top,
                    "middle" => VerticalAlign::Center,
                    _ => VerticalAlign::Bottom,
                };
            }
            "mso-number-format" => {
                let known = number_code::from_excel(&css_string(value));
                set_format(style, &known);
                format = Some(known);
            }
            _ if !look => {}
            "white-space" => style.alignment.wrap_text = matches!(&*word, "normal" | "pre-wrap"),
            "direction" => {
                style.alignment.reading_order = match word.as_str() {
                    "rtl" => 2,
                    "ltr" => 1,
                    _ => 0,
                };
            }
            "color" => style.font.color = visible(css_color(value)),
            "background" | "background-color" => {
                let whole = value.replace(", ", ",");
                style.fill.background = whole.split_whitespace().find_map(css_color);
            }
            "font-size" => {
                if let Some((points, _)) = css_length(&word) {
                    style.font.size_pt = points.clamp(1.0, 409.0);
                }
            }
            "font-family" => {
                let family = css_string(value.split(',').next().unwrap_or_default());
                let generic = matches!(&*family, "" | "sans-serif" | "serif" | "inherit");
                if !generic {
                    set_font_family(style, &family);
                }
            }
            "border" => {
                let edge = css_border(value);
                let b = &mut style.borders;
                (b.left, b.right, b.top, b.bottom) = (edge, edge, edge, edge);
            }
            "border-left" => style.borders.left = css_border(value),
            "border-right" => style.borders.right = css_border(value),
            "border-top" => style.borders.top = css_border(value),
            "border-bottom" => style.borders.bottom = css_border(value),
            _ => {}
        }
    }
    format
}

fn css_of(style: &CellStyle, code: Option<&str>) -> String {
    let mut css = String::new();
    let normal = CellStyle::default();
    let hex = |c: Color| format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b);
    if let Some(code) = code.filter(|code| *code != "General") {
        css.push_str("mso-number-format:\"");
        for ch in code.chars() {
            match ch {
                '"' | '\'' | '<' | '>' | '&' => {
                    let _ = write!(css, "\\{:04x}", ch as u32);
                }
                _ if ch.is_ascii() && !ch.is_ascii_alphanumeric() && ch != ' ' => {
                    css.push('\\');
                    css.push(ch);
                }
                _ => css.push(ch),
            }
        }
        css.push_str("\";");
    }
    let font = &style.font;
    if font.family != normal.font.family {
        let _ = write!(
            css,
            "font-family:\"{}\";",
            font.family.replace(['"', '\\'], "")
        );
    }
    if font.size_pt != normal.font.size_pt {
        let _ = write!(css, "font-size:{}pt;", font.size_pt);
    }
    for (on, rule) in [
        (font.bold, "font-weight:700;"),
        (font.italic, "font-style:italic;"),
        (style.alignment.wrap_text, "white-space:normal;"),
        (style.alignment.reading_order == 1, "direction:ltr;"),
        (style.alignment.reading_order == 2, "direction:rtl;"),
    ] {
        css.push_str(if on { rule } else { "" });
    }
    if font.underline || font.strikethrough {
        let line = [
            (font.underline, " underline"),
            (font.strikethrough, " line-through"),
        ];
        let line: String = line.iter().filter(|l| l.0).map(|l| l.1).collect();
        let _ = write!(css, "text-decoration:{};", line.trim_start());
    }
    if let Some(color) = font.color {
        let _ = write!(css, "color:{};", hex(color));
    }
    if let Some(color) = style.fill.background {
        let _ = write!(css, "background:{};", hex(color));
    }
    css.push_str(match style.alignment.horizontal {
        HorizontalAlign::Left => "text-align:left;",
        HorizontalAlign::Center | HorizontalAlign::CenterContinuous => "text-align:center;",
        HorizontalAlign::Right => "text-align:right;",
        HorizontalAlign::Distributed | HorizontalAlign::Justify => "text-align:justify;",
        HorizontalAlign::General | HorizontalAlign::Fill => "",
    });
    css.push_str(match style.alignment.vertical {
        VerticalAlign::Top => "vertical-align:top;",
        VerticalAlign::Center | VerticalAlign::Distributed | VerticalAlign::Justify => {
            "vertical-align:middle;"
        }
        VerticalAlign::Bottom => "",
    });
    for (side, edge) in [
        ("left", style.borders.left),
        ("right", style.borders.right),
        ("top", style.borders.top),
        ("bottom", style.borders.bottom),
    ] {
        let line = match edge.style {
            BorderLineStyle::None => continue,
            BorderLineStyle::Hair => ".5pt hairline",
            BorderLineStyle::Thin => ".5pt solid",
            BorderLineStyle::Medium => "1.0pt solid",
            BorderLineStyle::Thick => "1.5pt solid",
            BorderLineStyle::MediumDashed
            | BorderLineStyle::DashDot
            | BorderLineStyle::DashDotDot
            | BorderLineStyle::MediumDashDot
            | BorderLineStyle::MediumDashDotDot
            | BorderLineStyle::SlantDashDot
            | BorderLineStyle::Dashed => ".5pt dashed",
            BorderLineStyle::Dotted => ".5pt dotted",
            BorderLineStyle::Double => "2.0pt double",
        };
        let color = edge.color.map_or("windowtext".to_owned(), hex);
        let _ = write!(css, "border-{side}:{line} {color};");
    }
    css
}

/// The strings and numbers at the top level of a small JSON object, by key.
fn json_fields(json: &str) -> HashMap<String, String> {
    let mut fields = HashMap::new();
    let mut chars = json.trim().chars().peekable();
    let (mut depth, mut key, mut plain) = (0u32, None::<String>, String::new());
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                let mut text = String::new();
                while let Some(ch) = chars.next().filter(|&c| c != '"') {
                    if ch != '\\' {
                        text.push(ch);
                        continue;
                    }
                    match chars.next() {
                        Some('n') => text.push('\n'),
                        Some('t') => text.push('\t'),
                        Some('u') => {
                            let hex: String = chars.by_ref().take(4).collect();
                            let code = u32::from_str_radix(&hex, 16).ok();
                            text.extend(code.and_then(char::from_u32));
                        }
                        Some(other) => text.push(other),
                        None => {}
                    }
                }
                if depth == 1 {
                    if chars.peek() == Some(&':') && key.is_none() {
                        chars.next();
                        key = Some(text);
                    } else if let Some(key) = key.take() {
                        fields.insert(key, text);
                    }
                }
            }
            '{' | '[' => depth += 1,
            ',' | '}' | ']' => {
                if depth == 1 {
                    if let Some(key) = key.take().filter(|_| !plain.is_empty()) {
                        fields.insert(key, std::mem::take(&mut plain));
                    }
                    plain.clear();
                }
                if ch != ',' {
                    depth = depth.saturating_sub(1);
                }
            }
            _ if depth == 1 && !ch.is_whitespace() => plain.push(ch),
            _ => {}
        }
    }
    fields
}

#[derive(Default)]
struct HtmlCell {
    row: u32,
    col: u32,
    attrs: Attributes,
    /// Rules of formatting tags that enclose all the text.
    inline: String,
    text: String,
    /// Whether there is anything but white space in the text.
    started: bool,
    link: Option<Arc<Hyperlink>>,
}

/// Most bytes of rules that the classes of one element bring.
const MAX_RULES: usize = 4096;

struct HtmlTable {
    clip: Clip,
    /// The style sheets of the page, and where in them each selector, `td` or `.name`,
    /// has its rules.
    sheet: String,
    rules: HashMap<String, Vec<std::ops::Range<usize>>>,
    look: bool,
    /// What the row says about its cells, and a number for that.
    row: (String, usize),
    row_numbers: HashMap<String, usize>,
    /// Formats that were read already, by what the cell says.
    styles: HashMap<String, (usize, Format)>,
    known: StyleIndex,
    usual: Option<CellStyle>,
    /// Cells that a merged cell above or beside them takes.
    taken: HashSet<(u32, u32)>,
    cell: Option<HtmlCell>,
    dates: Dates,
}

/// How the numbers of dates are read. Apps do not say in which system they count, but
/// what the cells show tells.
#[derive(Default)]
struct Dates {
    /// The page says that they count from 1900.
    certain: bool,
    /// The page or another cell says that they count from 1904.
    from_1904: bool,
    /// The last cell shows nothing that would tell.
    open: bool,
    /// All such cells.
    unclear: Vec<(u32, u32)>,
}

impl Dates {
    /// The date as a number that counts from 1900, if the cell shows that date.
    fn read(&mut self, n: f64, shown: &str, code: &str) -> Option<f64> {
        if self.certain {
            return Some(n);
        }
        let as_1904 = n + DAYS_1904;
        match [n, as_1904].map(|n| crate::shown::shows_date(n, shown, code)) {
            [Some(true), _] if !self.from_1904 => Some(n),
            [_, Some(true)] => {
                self.from_1904 = true;
                Some(as_1904)
            }
            [Some(true), _] => Some(n),
            [None, _] => {
                self.open = true;
                Some(n)
            }
            _ => None,
        }
    }
}

impl HtmlTable {
    fn read(html: &str, plain: Option<&str>) -> Option<Clip> {
        // Fonts and colours of a web page would make the cells unreadable at night.
        let known = [
            MARKER,
            "office:excel",
            "google-sheets-html-origin",
            "LibreOffice",
            "sdnum=",
        ];
        let mut table = Self {
            clip: Clip::empty(true, true),
            sheet: String::new(),
            rules: HashMap::new(),
            look: known.iter().any(|name| html.contains(name)),
            row: Default::default(),
            row_numbers: HashMap::new(),
            styles: HashMap::new(),
            known: StyleIndex::of(&[CellStyle::default()]),
            usual: None,
            taken: HashSet::new(),
            cell: None,
            dates: Dates {
                certain: html.contains(&format!("{DATES}=\"1900\"")),
                from_1904: html.contains("<x:Date1904"),
                ..Default::default()
            },
        };
        let (mut row, mut col) = (None::<u32>, 0u32);
        let (mut tables, mut inside) = (0, false);
        let mut hidden = Hidden::default();
        let mut merged_cells = 0u64;
        let mut rest = html;
        while !rest.is_empty() {
            let at = rest.find('<').unwrap_or(rest.len());
            let (text, tail) = rest.split_at(at);
            match &mut table.cell {
                Some(cell) => cell.push_text(text),
                None if !unescape(text).trim().is_empty() => return None,
                None => {}
            }
            rest = tail;
            if rest.is_empty() || table.clip.too_large {
                break;
            }
            if rest.starts_with("<!--") {
                rest = rest.find("-->").map_or("", |end| &rest[end + 3..]);
                continue;
            }
            // Excel ends a table with a row that only sets the widths.
            if rest.starts_with("<![if supportMisalignedColumns]>") {
                rest = rest.find("<![endif]>").map_or("", |end| &rest[end..]);
                continue;
            }
            if rest.starts_with("<!") || rest.starts_with("<?") {
                rest = rest.find('>').map_or("", |end| &rest[end + 1..]);
                continue;
            }
            let Some((name, attrs, after)) = html_tag(rest) else {
                break;
            };
            rest = after;
            let css = attribute(&attrs, "style").unwrap_or_default();
            match name.as_str() {
                "style" | "script" | "title" | "xml" => {
                    let end = format!("</{name}");
                    let len = find_ignoring_case(rest, &end).unwrap_or(rest.len());
                    if name == "style" {
                        table.add_rules(&rest[..len]);
                    }
                    rest = &rest[len..];
                }
                "table" => {
                    tables += 1;
                    // Tables that lay out a page are better pasted as text.
                    if tables > 1 {
                        return None;
                    }
                    inside = true;
                }
                "/table" => {
                    table.close_cell();
                    inside = false;
                }
                "tr" if inside => {
                    table.close_cell();
                    let next = row.map_or(0, |r| r + 1);
                    row = Some(next);
                    col = 0;
                    let css_of_row = table.css_for(&attrs);
                    let number = table.row_numbers.len();
                    let number = *table
                        .row_numbers
                        .entry(css_of_row.clone())
                        .or_insert(number);
                    table.row = (css_of_row, number);
                    if css.replace(' ', "").contains("display:none") {
                        hidden.add(next..next + 1);
                    }
                }
                "/tr" => table.close_cell(),
                "td" | "th" if inside => {
                    table.close_cell();
                    let row = *row.get_or_insert(0);
                    while table.taken.contains(&(row, col)) {
                        col += 1;
                    }
                    let span = |name| {
                        attribute(&attrs, name)
                            .and_then(|v| v.trim().parse::<u32>().ok())
                            .unwrap_or(1)
                            .max(1)
                    };
                    let (down, across) = (span("rowspan"), span("colspan"));
                    let end_row = row.checked_add(down - 1)?;
                    let end_col = col.checked_add(across - 1)?;
                    if end_row >= MAX_EXCEL_ROWS || end_col >= MAX_EXCEL_COLS {
                        return None;
                    }
                    // Excel also joins empty cells that are not merged.
                    let merged = !css.contains("mso-ignore:colspan");
                    if merged && (down > 1 || across > 1) {
                        merged_cells += u64::from(down) * u64::from(across);
                        if merged_cells > MAX_MERGED_CELLS {
                            return None;
                        }
                        table.clip.merges.push(MergedRange {
                            start_row: row,
                            start_col: col,
                            end_row,
                            end_col,
                        });
                        for r in row..=end_row {
                            table.taken.extend((col..=end_col).map(|c| (r, c)));
                        }
                    }
                    table.clip.rows = table.clip.rows.max(end_row + 1);
                    table.clip.cols = table.clip.cols.max(end_col + 1);
                    table.cell = Some(HtmlCell {
                        row,
                        col,
                        attrs,
                        inline: if name == "th" {
                            "font-weight:bold;".into()
                        } else {
                            String::new()
                        },
                        ..Default::default()
                    });
                    col = end_col + 1;
                }
                "/td" | "/th" => table.close_cell(),
                _ => {
                    if let Some(cell) = &mut table.cell {
                        cell.inline_tag(&name, &attrs, css);
                    }
                }
            }
        }
        table.close_cell();
        let mut clip = table.clip;
        clip.rows = clip.rows.max(row.map_or(0, |r| r + 1));
        if table.dates.from_1904 {
            for at in &table.dates.unclear {
                if let Some(ClipContent::Serial(n)) =
                    clip.cells.get_mut(at).map(|cell| &mut cell.content)
                {
                    *n += DAYS_1904;
                }
            }
        }
        clip.settle_merges();
        clip.leave_out_filtered(&hidden, plain);
        (tables == 1 && clip.rows > 0 && clip.cols > 0).then_some(clip)
    }

    fn add_rules(&mut self, sheet: &str) {
        let start = self.sheet.len();
        self.sheet += &sheet.replace("<!--", "").replace("-->", "");
        self.sheet.push('}');
        let mut at = start;
        for rule in self.sheet[start..].split('}') {
            let next = at + rule.len() + 1;
            if let Some((selectors, css)) = rule.split_once('{') {
                let place = next - 1 - css.len()..next - 1;
                for selector in selectors.split(',') {
                    let selector = selector.trim().to_ascii_lowercase();
                    self.rules.entry(selector).or_default().push(place.clone());
                }
            }
            at = next;
        }
    }

    /// Append the rules for a selector. A cell of a spreadsheet has a few hundred bytes
    /// of them, and more would be read again for every cell.
    fn rules_for(&self, selector: &str, css: &mut String) {
        for place in self.rules.get(selector).into_iter().flatten() {
            if css.len() + place.len() > MAX_RULES {
                return;
            }
            css.push_str(self.sheet[place.clone()].trim());
            css.push(';');
        }
    }

    /// Rules for the classes, the old attributes and the style of an element.
    fn css_for(&self, attrs: &Attributes) -> String {
        let mut css = String::new();
        let classes = attribute(attrs, "class").unwrap_or_default().split(' ');
        for class in classes.filter(|class| !class.is_empty()).take(16) {
            self.rules_for(&format!(".{}", class.to_ascii_lowercase()), &mut css);
        }
        self.own_css(attrs, &mut css);
        css
    }

    fn own_css(&self, attrs: &Attributes, css: &mut String) {
        for (name, rule) in [
            ("bgcolor", "background"),
            ("align", "text-align"),
            ("valign", "vertical-align"),
        ] {
            // Excel writes where a number happens to be, not only what was chosen.
            let chosen = name != "align" || !self.rules.contains_key("td");
            if let Some(value) = attribute(attrs, name).filter(|_| chosen) {
                let _ = write!(css, "{rule}:{value};");
            }
        }
        css.push_str(attribute(attrs, "style").unwrap_or_default());
        css.push(';');
    }

    fn close_cell(&mut self) {
        let Some(cell) = self.cell.take() else { return };
        let sheet_format = sheets_format(&cell.attrs);
        // What decides the format, without the rules that the classes stand for.
        let mut key = format!(
            "{}\n{}\n",
            self.row.1,
            attribute(&cell.attrs, "class").unwrap_or_default()
        );
        self.own_css(&cell.attrs, &mut key);
        key.push_str(&cell.inline);
        if let Some(format) = &sheet_format {
            let _ = write!(key, "\n{format:?}");
        }
        let (style, format) = match self.styles.get(&key) {
            Some(known) => known.clone(),
            None => {
                let mut css = self.row.0.clone();
                css.push_str(&self.css_for(&cell.attrs));
                css.push_str(&cell.inline);
                let mut style = CellStyle::default();
                let from_css = apply_css(&mut style, &css, self.look);
                self.use_normal_font(&mut style);
                if let Some(format) = &sheet_format {
                    set_format(&mut style, format);
                }
                let format = sheet_format.or(from_css).unwrap_or(Format::BuiltIn(0));
                let index = self.known.intern(&mut self.clip.styles, style);
                self.styles.insert(key, (index, format.clone()));
                (index, format)
            }
        };
        let text = cell.text.trim_matches([' ', '\n']).replace('\u{a0}', " ");
        let (formula, lost) = html_formula(&cell);
        let content = html_value(&cell.attrs, &text, &format, &mut self.dates);
        if std::mem::take(&mut self.dates.open) {
            self.dates.unclear.push((cell.row, cell.col));
        }
        if style != 0 {
            // The rest of a merged cell has the same borders and colour.
            if let Some(m) = self.clip.merges.last() {
                if (m.start_row, m.start_col) == (cell.row, cell.col) {
                    for r in m.start_row..=m.end_row {
                        for c in m.start_col..=m.end_col {
                            let rest = ClipCell {
                                style,
                                ..Default::default()
                            };
                            self.clip.cells.insert((r, c), rest);
                        }
                    }
                }
            }
        }
        self.clip.add(
            (cell.row, cell.col),
            ClipCell {
                content,
                formula,
                style,
                hyperlink: cell.link,
                array: None,
                lost,
                spilled: attribute(&cell.attrs, SPILLED).is_some(),
                picture: None,
            },
        );
    }

    /// The font that Excel gives to every cell is its normal font, not a choice.
    fn use_normal_font(&mut self, style: &mut CellStyle) {
        if !self.rules.contains_key("td") {
            return;
        }
        if self.usual.is_none() {
            let (mut usual, mut css) = (CellStyle::default(), String::new());
            self.rules_for("td", &mut css);
            apply_css(&mut usual, &css, true);
            self.usual = Some(usual);
        }
        let Some(usual) = &self.usual else { return };
        let normal = CellStyle::default().font;
        if style.font.family == usual.font.family {
            style.font.family = normal.family;
        }
        if style.font.size_pt == usual.font.size_pt {
            style.font.size_pt = normal.size_pt;
        }
    }
}

/// The number format that LibreOffice or Google Sheets gives next to a value.
fn sheets_format(attrs: &Attributes) -> Option<Format> {
    if let Some(all) = attribute(attrs, "sdnum") {
        // The language of the app, that of the format, and the format.
        let mut parts = all.splitn(3, ';');
        let mut language = || parts.next().and_then(|n| n.trim().parse::<u32>().ok());
        let (app, own) = (language(), language());
        let language = own.filter(|&n| n != 0).or(app).unwrap_or(0);
        let code = parts.next().filter(|code| !code.is_empty())?;
        return Some(number_code::from_libreoffice(code, language));
    }
    let format = attribute(attrs, "data-sheets-numberformat")?;
    let code = json_fields(format).remove("2")?;
    (!code.is_empty()).then(|| number_code::from_excel(&code))
}

fn find_ignoring_case(text: &str, wanted: &str) -> Option<usize> {
    text.as_bytes()
        .windows(wanted.len())
        .position(|part| part.eq_ignore_ascii_case(wanted.as_bytes()))
}

impl HtmlCell {
    /// More text than a cell can have. The paste says so.
    fn is_full(&self) -> bool {
        self.text.len() > MAX_CELL_TEXT_CHARS * 4
    }

    /// Append text as a browser shows it, with one space for any run of white space.
    fn push_text(&mut self, raw: &str) {
        if self.is_full() {
            return;
        }
        let mut spaces = String::with_capacity(raw.len());
        for ch in raw.chars() {
            let ch = if ch.is_ascii_whitespace() { ' ' } else { ch };
            let last = spaces.chars().next_back();
            let last = last.or(self.text.chars().next_back());
            if ch != ' ' || !matches!(last, None | Some(' ' | '\n')) {
                spaces.push(ch);
            }
        }
        let text = unescape(&spaces);
        self.started |= !text.trim().is_empty();
        self.text.push_str(&text);
    }

    fn inline_tag(&mut self, name: &str, attrs: &Attributes, css: &str) {
        let started = self.started;
        match name {
            _ if self.is_full() => {}
            "br" => self.text.push('\n'),
            "p" | "div" | "li" if started && !self.text.ends_with('\n') => self.text.push('\n'),
            _ => {}
        }
        if started || name.starts_with('/') {
            return;
        }
        self.inline.push_str(match name {
            "b" | "strong" => "font-weight:bold;",
            "i" | "em" => "font-style:italic;",
            "u" => "text-decoration:underline;",
            "s" | "strike" | "del" => "text-decoration:line-through;",
            _ => "",
        });
        if matches!(name, "span" | "font" | "p" | "div") {
            self.inline.push_str(css);
            self.inline.push(';');
        }
        if name == "font" {
            for (from, to) in [("color", "color"), ("face", "font-family")] {
                if let Some(value) = attribute(attrs, from) {
                    let _ = write!(self.inline, "{to}:{value};");
                }
            }
        }
        if name == "a" {
            self.link = attribute(attrs, "href").and_then(external_link);
        }
    }
}

fn html_formula(cell: &HtmlCell) -> (Option<ClipFormula>, Option<Lost>) {
    if let Some(text) = attribute(&cell.attrs, FORMULA) {
        let at = || {
            let (row, col) = attribute(&cell.attrs, FORMULA_AT)?.split_once(',')?;
            let (row, col) = (row.parse().ok()?, col.parse().ok()?);
            (row < MAX_EXCEL_ROWS && col < MAX_EXCEL_COLS).then_some((row, col))
        };
        let formula = at().map(|(row, col)| ClipFormula {
            text: text.into(),
            row,
            col,
            table: None,
            spills: None,
        });
        let lost = formula.is_none().then_some(Lost::Formula);
        return (formula, lost);
    }
    let formula = attribute(&cell.attrs, "data-sheets-formula");
    read_formula(formula, cell.row, cell.col)
}

/// The value itself if the other app gives it, or else what its cell shows.
fn html_value(attrs: &Attributes, shown: &str, format: &Format, dates: &mut Dates) -> ClipContent {
    let (code, id) = match format {
        Format::BuiltIn(0) | Format::Boolean => ("General", 0),
        Format::BuiltIn(id) => (
            crate::numfmt::builtin_format_code(*id).unwrap_or("General"),
            *id,
        ),
        Format::Code(code) => (code.as_str(), 0),
        Format::Unknown => ("", 0),
    };
    let mut number = |raw: &str| -> Option<ClipContent> {
        let n = raw.trim().parse::<f64>().ok().filter(|n| n.is_finite())?;
        Some(match format {
            Format::Boolean if n == 0.0 || n == 1.0 => {
                ClipContent::Value(CellValue::Bool(n == 1.0))
            }
            Format::Unknown => plain_or_shown(n, shown),
            // The shown date counts if the number stands for another one.
            _ if counts_days(n, code) => ClipContent::Serial(dates.read(n, shown, code)?),
            _ => ClipContent::Value(CellValue::Number(n)),
        })
    };
    let text = |text: &str| {
        ClipContent::Value(if text.is_empty() {
            CellValue::Empty
        } else {
            CellValue::text(text)
        })
    };
    if let Some(raw) = attribute(attrs, "x:num").or(attribute(attrs, "sdval")) {
        if let Some(value) = number(if raw.is_empty() { shown } else { raw }) {
            return value;
        }
    }
    if let Some(raw) = attribute(attrs, "x:bool") {
        return ClipContent::Value(CellValue::Bool(raw.eq_ignore_ascii_case("true")));
    }
    if let Some(error) = attribute(attrs, "x:err").and_then(CellError::from_code) {
        return ClipContent::Value(CellValue::Error(error));
    }
    if attribute(attrs, "x:str").is_some() {
        return text(shown);
    }
    if let Some(json) = attribute(attrs, "data-sheets-value") {
        let fields = json_fields(json);
        let field = |name: &str| fields.get(name).map(String::as_str);
        match field("1") {
            Some("2") => return text(field("2").unwrap_or(shown)),
            Some("3") => {
                if let Some(value) = field("3").and_then(&mut number) {
                    return value;
                }
            }
            Some("4") => return ClipContent::Value(CellValue::Bool(field("4") == Some("1"))),
            _ => {}
        }
    }
    if code == "@" || shown.starts_with('=') {
        return text(shown);
    }
    let as_typed = code == "General"
        || matches!(&*shown.to_ascii_uppercase(), "TRUE" | "FALSE")
        || CellError::from_code(shown).is_some();
    if as_typed {
        return ClipContent::Shown(shown.to_owned());
    }
    let value = (!code.is_empty()).then(|| crate::shown::through_format(shown, code, id));
    value.flatten().unwrap_or_else(|| text(shown))
}

/// Which copy a table on the clipboard is, if Jadawel put it there.
pub fn marker_of(html: &str) -> Option<&str> {
    let (_, rest) = html.split_once(&format!("<table {MARKER}=\""))?;
    rest.split('"').next()
}

impl ClipCell {
    pub(crate) fn is_blank(&self) -> bool {
        self.content.is_empty() && self.formula.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::r1c1_to_a1;

    #[test]
    fn row_and_column_numbers_become_cell_names() {
        for (r1c1, a1) in [
            ("RC", "C5"),
            ("R[-1]C:R[1]C[2]", "C4:E6"),
            ("R2C[1]+RC1", "D$2+$A5"),
            ("SUM(C,R[-1])", "SUM(C:C,4:4)"),
            ("SUM(C1:C[1])", "SUM($A:D)"),
            ("SUM(R3)", "SUM($3:$3)"),
            ("'R1C1'!RC&\"RC \"\"RC\"", "'R1C1'!C5&\"RC \"\"RC\""),
            ("Sales[R1C1]+RATE(RC,2)", "Sales[R1C1]+RATE(C5,2)"),
            ("RC_x+ROW(R1C1)", "RC_x+ROW($A$1)"),
            ("مبلغ+R1C1", "مبلغ+$A$1"),
        ] {
            assert_eq!(r1c1_to_a1(r1c1, (4, 2)).as_deref(), Some(a1), "{r1c1}");
        }
        assert_eq!(r1c1_to_a1("R[-5]C", (4, 2)), None);
        assert_eq!(r1c1_to_a1("RC[16384]", (4, 2)), None);
    }
}

// SPDX-License-Identifier: MPL-2.0
//! Rectangular data edits. Plan every write before changing the workbook.
use super::replace::Change;
use super::*;

#[derive(Clone, Debug)]
pub enum Split {
    Delimited(char, bool, Option<char>),
    /// Character offsets, in increasing order.
    Fixed(Vec<usize>),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    General,
    Text,
    Dmy,
    Mdy,
    Ymd,
    Skip,
}

impl Split {
    pub fn fields(&self, text: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut field = String::new();
        match self {
            Self::Fixed(breaks) => {
                let mut next = breaks.iter().copied().peekable();
                for (i, ch) in text.chars().enumerate() {
                    if next.peek() == Some(&i) {
                        out.push(std::mem::take(&mut field));
                        next.next();
                    }
                    field.push(ch);
                }
                out.push(field);
                out.resize(breaks.len() + 1, String::new());
                return out;
            }
            Self::Delimited(sep, collapse, quote) => {
                let mut chars = text.chars().peekable();
                let mut quoted = false;
                while let Some(ch) = chars.next() {
                    if Some(ch) == *quote && (quoted || field.is_empty()) {
                        if quoted && chars.peek() == Some(&ch) {
                            field.push(ch);
                            chars.next();
                        } else {
                            quoted = !quoted;
                        }
                    } else if !quoted && ch == *sep {
                        out.push(std::mem::take(&mut field));
                        if *collapse {
                            while chars.peek() == Some(sep) {
                                chars.next();
                            }
                        }
                    } else {
                        field.push(ch);
                    }
                }
            }
        }
        out.push(field);
        out
    }
}
pub const BAD_RANGE: &str =
    "Select a contiguous data range without merged cells, table headers or array formulas.";
pub const NO_PATTERN: &str =
    "Enter a consistent example next to your data and leave cells to fill.";
fn bad() -> JadawelError {
    JadawelError::MalformedContent(BAD_RANGE.into())
}
type Writes = Vec<((usize, u32, u32), Change)>;

/// What a cell shows here.
fn shown_text(wb: &Workbook, sheet: usize, row: u32, col: u32) -> String {
    let cell = wb.sheets[sheet].get_cell(row, col);
    cell.map_or_else(String::new, |cell| {
        wb.format_cell_value(&cell.value, cell.style_id)
    })
}

impl EditSession {
    fn cleanup_range(&self, index: usize, a: MergedRange) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(index, a.end_row, a.end_col)?;
        if a.start_row > a.end_row
            || a.start_col > a.end_col
            || (a.end_row - a.start_row + 1) as usize
                > MAX_RANGE_EDIT_CELLS / (a.end_col - a.start_col + 1) as usize
        {
            return Err(bad());
        }
        Ok(())
    }
    fn cleanup_write(&mut self, index: usize, a: MergedRange, writes: Writes) -> Result<()> {
        self.cleanup_range(index, a)?;
        self.check_content_edit(index, a)?;
        let sheet = &self.wb.sheets[index];
        if sheet.merged_cells.iter().any(|m| ranges_intersect(*m, a))
            || touches_array(sheet, a)
            || sheet.tables.iter().any(|t| {
                t.header_row && t.range.start_row >= a.start_row && ranges_intersect(t.range, a)
            })
        {
            return Err(bad());
        }
        if writes.is_empty() {
            return Ok(());
        }
        let added = writes
            .iter()
            .filter(|((_, r, c), _)| sheet.get_cell(*r, *c).is_none())
            .count();
        if self.total_cells() + added > self.wb.max_cells() {
            return Err(bad());
        }
        self.apply_replacements(
            writes,
            ArrayBudgetProjection::FillRange {
                sheet: index,
                r_lo: a.start_row,
                r_hi: a.end_row,
                c_lo: a.start_col,
                c_hi: a.end_col,
                net_added: added as isize,
            },
            |_| {},
        )
    }

    /// Absolute key columns. The header is excluded from both counts.
    pub fn remove_duplicates(
        &mut self,
        index: usize,
        mut a: MergedRange,
        keys: &[u32],
        header: bool,
        normalize: bool,
    ) -> Result<(usize, usize)> {
        self.cleanup_range(index, a)?;
        if keys.is_empty()
            || keys.len() > (a.end_col - a.start_col + 1) as usize
            || keys.iter().any(|k| !(a.start_col..=a.end_col).contains(k))
        {
            return Err(bad());
        }
        a.start_row += u32::from(header);
        self.cleanup_range(index, a)?;
        let sheet = &self.wb.sheets[index];
        let mut seen = std::collections::HashSet::new();
        let mut writes = vec![];
        let mut dest = a.start_row;
        for r in a.start_row..=a.end_row {
            let key: Vec<_> = keys
                .iter()
                .map(|&c| {
                    let value = sheet
                        .get_cell(r, c)
                        .map(|cell| &cell.value)
                        .unwrap_or(&CellValue::Empty);
                    let mut text = value.to_plain_string();
                    if normalize {
                        text.retain(|ch| !crate::search::is_arabic_mark(ch));
                    }
                    (std::mem::discriminant(value), text)
                })
                .collect();
            if !seen.insert(key) {
                continue;
            }
            if dest != r {
                for c in a.start_col..=a.end_col {
                    let mut cell = sheet.get_cell(r, c).cloned().unwrap_or_default();
                    if let Some(f) = &cell.formula {
                        let shifted = shift_formula_relative(f, i64::from(dest) - i64::from(r), 0);
                        check_formula_length(&shifted)?;
                        cell.formula = Some(shifted.into());
                    }
                    writes.push(((index, dest, c), Change::Cell((cell, None))));
                }
            }
            dest += 1;
        }
        for r in dest..=a.end_row {
            for c in a.start_col..=a.end_col {
                if sheet.get_cell(r, c).is_some() {
                    writes.push(((index, r, c), Change::Cell((Cell::default(), None))));
                }
            }
        }
        self.cleanup_write(index, a, writes)?;
        Ok(((a.end_row + 1 - dest) as usize, seen.len()))
    }

    /// Return false without modifying anything when confirmation is required.
    pub fn split_columns(
        &mut self,
        index: usize,
        mut a: MergedRange,
        split: &Split,
        kinds: &[Kind],
        overwrite: bool,
    ) -> Result<bool> {
        self.cleanup_range(index, a)?;
        if a.start_col != a.end_col {
            return Err(bad());
        }
        let sheet = &self.wb.sheets[index];
        let mut rows = vec![];
        let mut width = 0;
        for r in a.start_row..=a.end_row {
            let fields = split.fields(&source(sheet, r, a.start_col));
            width = width.max(fields.len());
            if width > MAX_RANGE_EDIT_CELLS / (a.end_row - a.start_row + 1) as usize {
                return Err(bad());
            }
            rows.push(fields);
        }
        let columns: Vec<_> = (0..width)
            .map(|i| (i, kinds.get(i).copied().unwrap_or(Kind::General)))
            .filter(|(_, k)| *k != Kind::Skip)
            .collect();
        if columns.is_empty() {
            return Err(bad());
        }
        // The grid mirrors A, B, C in RTL. Storage order stays the same.
        a.end_col = a.start_col + columns.len() as u32 - 1;
        self.cleanup_range(index, a)?;
        let mut writes = vec![];
        for (r, fields) in (a.start_row..).zip(rows) {
            for (c, &(i, kind)) in (a.start_col..).zip(&columns) {
                if !overwrite && c != a.start_col && occupied(sheet, r, c) {
                    return Ok(false);
                }
                let raw = fields.get(i).map_or("", String::as_str);
                let style_id = format::base_style(&self.wb, sheet, r, c);
                let (value, fmt) = match kind {
                    _ if raw.is_empty() => (CellValue::Empty, None),
                    Kind::General => general(&self.wb, raw),
                    Kind::Text => (CellValue::text(raw), Some("@".into())),
                    _ => date(raw, kind)
                        .map(|d| crate::hijri::gregorian_to_excel_serial(d, self.wb.date_1904))
                        .map_or_else(
                            || (CellValue::text(raw), None),
                            |n| (CellValue::Number(n), Some("yyyy-mm-dd".into())),
                        ),
                };
                writes.push((
                    (index, r, c),
                    Change::Cell((
                        Cell {
                            value,
                            style_id,
                            ..Default::default()
                        },
                        fmt,
                    )),
                ));
            }
        }
        self.cleanup_write(index, a, writes)?;
        Ok(true)
    }

    /// A single example extends down the contiguous block. A selected range
    /// bounds the search and can contain additional examples.
    pub fn flash_fill(&mut self, index: usize, mut a: MergedRange) -> Result<usize> {
        self.cleanup_range(index, a)?;
        if a.start_col != a.end_col {
            return Err(bad());
        }
        let sheet = &self.wb.sheets[index];
        let c = a.start_col;
        let sources: Vec<_> = (1..=4)
            .flat_map(|n| [c.checked_sub(n), c.checked_add(n)])
            .flatten()
            .filter(|&k| k < MAX_EXCEL_COLS)
            .collect();
        let has_data = |r| sources.iter().any(|&k| occupied(sheet, r, k));
        if a.start_row == a.end_row {
            // Enter commonly leaves the cursor just below the typed example.
            if !occupied(sheet, a.start_row, c)
                && a.start_row > 0
                && occupied(sheet, a.start_row - 1, c)
                && has_data(a.start_row - 1)
            {
                a.start_row -= 1;
            }
            while a.end_row + 1 < MAX_EXCEL_ROWS && has_data(a.end_row + 1) {
                a.end_row += 1;
            }
        }
        self.cleanup_range(index, a)?;
        let fail = || JadawelError::MalformedContent(NO_PATTERN.into());
        let rows = a.start_row..=a.end_row;
        let examples: Vec<_> = rows
            .clone()
            .filter(|&r| occupied(sheet, r, c) && has_data(r))
            .collect();
        let &first = examples.first().ok_or_else(fail)?;
        let want = shown_text(&self.wb, index, first, c);
        let candidates = patterns(&self.wb, index, first, &sources, &want);
        let pattern = candidates
            .iter()
            .find(|p| {
                examples.iter().skip(1).all(|&r| {
                    p.render(&self.wb, index, r) == Some(shown_text(&self.wb, index, r, c))
                })
            })
            .ok_or_else(fail)?;
        let mut writes = vec![];
        for r in rows.filter(|&r| !occupied(sheet, r, c)) {
            if let Some(text) = pattern.render(&self.wb, index, r) {
                check_text_length(&text)?;
                let cell = Cell {
                    value: CellValue::text(text),
                    style_id: format::base_style(&self.wb, sheet, r, c),
                    ..Default::default()
                };
                writes.push(((index, r, c), Change::Cell((cell, None))));
            }
        }
        let count = writes.len();
        if count == 0 {
            return Err(fail());
        }
        let ((_, start, _), _) = &writes[0];
        a.start_row = *start;
        self.cleanup_write(index, a, writes)?;
        Ok(count)
    }
}

fn occupied(sheet: &Sheet, r: u32, c: u32) -> bool {
    sheet
        .get_cell(r, c)
        .is_some_and(|x| x.formula.is_some() || !x.value.is_empty())
}
fn source(sheet: &Sheet, r: u32, c: u32) -> String {
    sheet
        .get_cell(r, c)
        .map(|x| x.value.to_plain_string())
        .unwrap_or_default()
}
// General in Text to Columns converts padded integers. Ordinary typing
// preserves these identifiers. Keep the same 15-digit precision limit.
fn general(wb: &Workbook, raw: &str) -> (CellValue, Option<String>) {
    let text = raw.trim();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.len() > 15 && digits.bytes().all(|b| b.is_ascii_digit()) {
        return (CellValue::text(raw), None);
    }
    if digits.starts_with('0') {
        if let Ok(integer) = text.parse::<i64>() {
            return (CellValue::Number(integer as f64), None);
        }
    }
    crate::typing::typed(wb, 0, raw)
}

fn date(raw: &str, kind: Kind) -> Option<chrono::NaiveDate> {
    let format = match kind {
        Kind::Dmy => "%d-%m-%Y",
        Kind::Mdy => "%m-%d-%Y",
        _ => "%Y-%m-%d",
    };
    chrono::NaiveDate::parse_from_str(&raw.trim().replace(['/', '.'], "-"), format).ok()
}

#[derive(Clone, Copy)]
enum Part {
    Whole,
    First,
    Last,
    Digits,
    Letters,
    Code(usize),
    Date(Kind, &'static str),
}
#[derive(Clone, Copy)]
struct Term {
    column: u32,
    part: Part,
    case: u8,
}
impl Term {
    fn read(self, wb: &Workbook, index: usize, r: u32) -> Option<String> {
        let sheet = &wb.sheets[index];
        let raw = source(sheet, r, self.column);
        let text = match self.part {
            Part::Whole => raw,
            Part::First => raw.split_whitespace().next()?.to_owned(),
            Part::Last => raw.split_whitespace().next_back()?.to_owned(),
            Part::Digits => raw.chars().filter(|ch| ch.is_numeric()).collect(),
            Part::Code(i) => raw
                .split(|ch: char| !ch.is_alphanumeric())
                .filter(|s| !s.is_empty())
                .nth(i)?
                .to_owned(),
            Part::Letters => raw.chars().filter(|ch| ch.is_alphabetic()).collect(),
            Part::Date(kind, fmt) => {
                let day = match sheet.get_cell(r, self.column)?.value {
                    CellValue::Number(n) => {
                        crate::hijri::excel_serial_to_gregorian(n.floor(), wb.date_1904)?
                    }
                    _ => date(&raw, kind)?,
                };
                day.format(fmt).to_string()
            }
        };
        if text.is_empty() {
            return None;
        }
        Some(match self.case {
            1 => text.to_uppercase(),
            2 => text.to_lowercase(),
            _ => text,
        })
    }
}
struct Pattern<'a> {
    prefix: &'a str,
    first: Term,
    second: Option<(&'a str, Term)>,
    suffix: &'a str,
}
impl Pattern<'_> {
    fn render(&self, wb: &Workbook, index: usize, r: u32) -> Option<String> {
        let mut text = self.prefix.to_owned();
        text += &self.first.read(wb, index, r)?;
        if let Some((sep, term)) = &self.second {
            text += sep;
            text += &term.read(wb, index, r)?;
        }
        text += self.suffix;
        Some(text)
    }
}
// Prefer expressions that explain more of the example. Keep literals borrowed
// while checking additional examples, even for long strings with many matches.
fn patterns<'a>(
    wb: &Workbook,
    index: usize,
    r: u32,
    sources: &[u32],
    want: &'a str,
) -> Vec<Pattern<'a>> {
    let mut terms = vec![];
    for &column in sources {
        let mut parts = vec![
            Part::Whole,
            Part::First,
            Part::Last,
            Part::Digits,
            Part::Letters,
            Part::Code(0),
            Part::Code(1),
            Part::Code(2),
        ];
        for kind in [Kind::Ymd, Kind::Dmy, Kind::Mdy] {
            for fmt in [
                "%Y-%m-%d", "%d/%m/%Y", "%m/%d/%Y", "%Y/%m/%d", "%d-%m-%Y", "%m-%d-%Y", "%Y%m%d",
                "%d.%m.%Y",
            ] {
                parts.push(Part::Date(kind, fmt));
            }
        }
        for part in parts {
            for case in 0..=if matches!(part, Part::Date(..)) { 0 } else { 2 } {
                let term = Term { column, part, case };
                if let Some(text) = term.read(wb, index, r) {
                    if let Some(at) = want.find(&text) {
                        terms.push((at, at + text.len(), term));
                    }
                }
            }
        }
    }
    let mut matches = vec![];
    for &(start, end, first) in &terms {
        matches.push((
            end - start,
            Pattern {
                prefix: &want[..start],
                first,
                second: None,
                suffix: &want[end..],
            },
        ));
        for &(next, last, second) in &terms {
            if next >= end && first.column != second.column {
                matches.push((
                    end - start + last - next,
                    Pattern {
                        prefix: &want[..start],
                        first,
                        second: Some((&want[end..next], second)),
                        suffix: &want[last..],
                    },
                ));
            }
        }
    }
    matches.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    matches.into_iter().map(|(_, p)| p).collect()
}

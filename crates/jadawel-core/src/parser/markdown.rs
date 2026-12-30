// SPDX-License-Identifier: MPL-2.0
//! GitHub Flavored Markdown (GFM) pipe-table parser.

use std::sync::Arc;

use tracing::{debug, info};

use crate::error::{JadawelError, Result};
use crate::model::{
    Alignment, Cell, CellStyle, CellValue, HorizontalAlign, Sheet, SourceFormat, Workbook,
};
use crate::parser::csv::{decode_auto, Filled};
use crate::security::SecurityLimits;
use crate::text::strong_direction;

/// Returns `true` when extensionless bytes start with a GFM pipe table
/// (a piped header line immediately followed by a piped alignment delimiter line).
pub(crate) fn looks_like_markdown_table(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(8192)];
    let sample = sample.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(sample);
    let Ok(text) = std::str::from_utf8(sample) else {
        return false;
    };
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let Some(first) = lines.next() else {
        return false;
    };
    let Some(second) = lines.next() else {
        return false;
    };
    if let Some(aligns) = parse_delimiter_row(second) {
        first.starts_with('|')
            && second.starts_with('|')
            && split_table_row(first).len() == aligns.len()
    } else {
        false
    }
}

/// Parses one or more GitHub Flavored Markdown (GFM) tables into a [`Workbook`].
#[tracing::instrument(skip_all, fields(bytes_len = bytes.len(), format = "md"))]
pub fn parse_markdown(bytes: &[u8], title: &str, limits: &SecurityLimits) -> Result<Workbook> {
    if bytes.len() as u64 > limits.max_input_bytes {
        return Err(JadawelError::SecurityLimit(format!(
            "Markdown input {} bytes exceeds max {}",
            bytes.len(),
            limits.max_input_bytes
        )));
    }

    let (decoded, encoding_name) = decode_auto(bytes);
    debug!(
        encoding = encoding_name,
        format = "md",
        "decoded markdown input"
    );

    let lines: Vec<&str> = decoded.lines().collect();
    let mut wb = Workbook::new(title, SourceFormat::Markdown);

    let align_style = |wb: &mut Workbook, align: HorizontalAlign| -> usize {
        if align == HorizontalAlign::General {
            return 0;
        }
        wb.add_style(CellStyle {
            alignment: Alignment {
                horizontal: align,
                ..Default::default()
            },
            ..Default::default()
        })
    };
    let left_style = align_style(&mut wb, HorizontalAlign::Left);
    let center_style = align_style(&mut wb, HorizontalAlign::Center);
    let right_style = align_style(&mut wb, HorizontalAlign::Right);

    let base_name = title
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(title);
    let base_name = if base_name.trim().is_empty() {
        "Sheet1"
    } else {
        base_name.trim()
    };

    let mut filled = Filled::new("Markdown");
    let mut last_heading: Option<String> = None;
    let mut i = 0usize;

    while i < lines.len() {
        let trimmed = lines[i].trim();
        if let Some(heading) = parse_heading(trimmed) {
            last_heading = Some(heading);
            i += 1;
            continue;
        }
        if i + 1 < lines.len() && trimmed.contains('|') {
            let next_trimmed = lines[i + 1].trim();
            if let Some(alignments) = parse_delimiter_row(next_trimmed) {
                let header_cells = split_table_row(trimmed);
                if !header_cells.is_empty() && header_cells.len() == alignments.len() {
                    if wb.sheets.len() >= limits.max_sheets {
                        return Err(too_many_tables(limits));
                    }
                    let sheet_name = choose_sheet_name(
                        &wb,
                        if wb.sheets.is_empty() {
                            last_heading.as_deref().unwrap_or(base_name)
                        } else {
                            last_heading.as_deref().unwrap_or("")
                        },
                        wb.sheets.len() + 1,
                    );
                    last_heading = None;

                    let mut sheet = Sheet::new(sheet_name);
                    let mut rtl_chars: usize = 0;
                    let mut ltr_chars: usize = 0;
                    let mut row_idx: u32 = 0;

                    let col_styles: Vec<usize> = alignments
                        .iter()
                        .map(|a| match a {
                            HorizontalAlign::Left => left_style,
                            HorizontalAlign::Center => center_style,
                            HorizontalAlign::Right => right_style,
                            _ => 0,
                        })
                        .collect();

                    insert_row(
                        &mut sheet,
                        row_idx,
                        &header_cells,
                        &col_styles,
                        &mut filled,
                        &mut rtl_chars,
                        &mut ltr_chars,
                        limits,
                    )?;
                    row_idx = row_idx.saturating_add(1);
                    i += 2;

                    while i < lines.len() {
                        let line = lines[i].trim();
                        if line.is_empty() || !line.contains('|') {
                            break;
                        }
                        if parse_heading(line).is_some() {
                            break;
                        }
                        let row_cells = split_table_row(line);
                        insert_row(
                            &mut sheet,
                            row_idx,
                            &row_cells,
                            &col_styles,
                            &mut filled,
                            &mut rtl_chars,
                            &mut ltr_chars,
                            limits,
                        )?;
                        row_idx = row_idx.saturating_add(1);
                        i += 1;
                    }

                    if rtl_chars > ltr_chars && rtl_chars > 0 {
                        sheet.right_to_left = true;
                    }
                    wb.sheets.push(sheet);
                    continue;
                }
            }
        }
        i += 1;
    }

    if wb.sheets.is_empty() {
        return Err(no_table());
    }

    info!(
        format = "md",
        sheets = wb.sheets.len(),
        cells = filled.cells,
        "parsed markdown table workbook"
    );
    Ok(wb)
}

fn no_table() -> JadawelError {
    JadawelError::MalformedContent("Markdown file contains no GFM table".into())
}

fn too_many_tables(limits: &SecurityLimits) -> JadawelError {
    JadawelError::SecurityLimit(format!(
        "Markdown table count exceeds limit {}",
        limits.max_sheets
    ))
}

/// Check that [`parse_markdown`] would take this file. Only one row is in memory.
pub(super) fn check(bytes: &[u8], limits: &SecurityLimits) -> Result<()> {
    let (text, _) = decode_auto(bytes);
    let mut lines = text.lines().map(str::trim).peekable();
    let mut filled = Filled::new("Markdown");
    let mut add_row = |row: u32, line: &str| -> Result<()> {
        for (col, cell) in (0..).zip(split_table_row(line)) {
            filled.check_place(row, col, limits)?;
            if !cell.is_empty() {
                filled.add(cell.len(), limits)?;
            }
        }
        Ok(())
    };
    let is_row = |line: &str| line.contains('|') && parse_heading(line).is_none();
    let mut tables = 0;
    while let Some(header) = lines.next() {
        if !is_row(header) {
            continue;
        }
        let alignments = lines.peek().and_then(|line| parse_delimiter_row(line));
        let columns = split_table_row(header).len();
        if alignments.is_none_or(|alignments| alignments.len() != columns) {
            continue;
        }
        lines.next();
        if tables >= limits.max_sheets {
            return Err(too_many_tables(limits));
        }
        tables += 1;
        add_row(0, header)?;
        let mut row: u32 = 0;
        while let Some(line) = lines.next_if(|line| is_row(line)) {
            row = row.saturating_add(1);
            add_row(row, line)?;
        }
    }
    if tables == 0 {
        return Err(no_table());
    }
    debug!(
        bytes = bytes.len(),
        tables,
        cells = filled.cells,
        "counted the cells of a saved Markdown file"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn insert_row(
    sheet: &mut Sheet,
    row: u32,
    cells: &[String],
    col_styles: &[usize],
    filled: &mut Filled,
    rtl_chars: &mut usize,
    ltr_chars: &mut usize,
    limits: &SecurityLimits,
) -> Result<()> {
    for (col_idx, raw) in cells.iter().enumerate() {
        let col = col_idx as u32;
        filled.check_place(row, col, limits)?;
        if raw.is_empty() {
            continue;
        }
        filled.add(raw.len(), limits)?;
        if row < 20 {
            for ch in raw.chars() {
                match strong_direction(ch) {
                    Some(true) => *rtl_chars += 1,
                    Some(false) => *ltr_chars += 1,
                    None => {}
                }
            }
        }
        let style_id = col_styles.get(col_idx).copied().unwrap_or(0);
        sheet.set_cell(
            row,
            col,
            Cell {
                value: parse_markdown_scalar(raw),
                style_id,
                ..Default::default()
            },
        );
    }
    Ok(())
}

fn parse_heading(line: &str) -> Option<String> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = line.get(hashes..)?;
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let cleaned = rest.trim().trim_end_matches('#').trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

fn choose_sheet_name(wb: &Workbook, preferred: &str, number: usize) -> String {
    let cleaned: String = preferred
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':') && !c.is_control())
        .collect();
    let trimmed = cleaned.trim().trim_matches('\'');
    let candidate: String = trimmed.chars().take(31).collect();
    let base = if candidate.is_empty() {
        format!("Table {number}")
    } else {
        candidate
    };
    if wb.sheet_index_by_name(&base).is_none() {
        return base;
    }
    for suffix in 2..=9999 {
        let tail = format!(" {suffix}");
        let stem: String = base
            .chars()
            .take(31usize.saturating_sub(tail.len()))
            .collect();
        let next = format!("{stem}{tail}");
        if wb.sheet_index_by_name(&next).is_none() {
            return next;
        }
    }
    format!("Table {number}")
}

/// Parses a GFM delimiter row like `| :--- | :---: | ---: |` into per-column alignments.
fn parse_delimiter_row(line: &str) -> Option<Vec<HorizontalAlign>> {
    if !line.contains('|') {
        return None;
    }
    let parts = split_raw_cells(line);
    if parts.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(parts.len());
    for part in parts {
        let cell = part.trim();
        if cell.is_empty() {
            return None;
        }
        let left = cell.starts_with(':');
        let right = cell.ends_with(':');
        let without_left = cell.strip_prefix(':').unwrap_or(cell);
        let core = without_left.strip_suffix(':').unwrap_or(without_left);
        if core.is_empty() || !core.bytes().all(|b| b == b'-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => HorizontalAlign::Center,
            (true, false) => HorizontalAlign::Left,
            (false, true) => HorizontalAlign::Right,
            (false, false) => HorizontalAlign::General,
        });
    }
    Some(aligns)
}

fn split_table_row(line: &str) -> Vec<String> {
    split_raw_cells(line)
        .into_iter()
        .map(|raw| unescape_cell(raw.trim()))
        .collect()
}

fn split_raw_cells(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let stripped = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let stripped = strip_unescaped_trailing_pipe(stripped);
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = stripped.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            current.push('\\');
            current.push('|');
            chars.next();
        } else if ch == '|' {
            cells.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
    }
    cells.push(current);
    cells
}

fn strip_unescaped_trailing_pipe(s: &str) -> &str {
    let Some(without) = s.strip_suffix('|') else {
        return s;
    };
    let trailing_backslashes = without.bytes().rev().take_while(|&b| b == b'\\').count();
    if !trailing_backslashes.is_multiple_of(2) {
        s
    } else {
        without
    }
}

fn unescape_cell(raw: &str) -> String {
    let mut unpiped = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            unpiped.push('|');
            chars.next();
        } else {
            unpiped.push(ch);
        }
    }
    replace_br_tags(&unpiped)
}

fn replace_br_tags(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let rest = &text[i..];
            let matched = if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case("<br>") {
                Some(4)
            } else if rest.len() >= 5 && rest[..5].eq_ignore_ascii_case("<br/>") {
                Some(5)
            } else if rest.len() >= 6 && rest[..6].eq_ignore_ascii_case("<br />") {
                Some(6)
            } else {
                None
            };
            if let Some(len) = matched {
                out.push('\n');
                i += len;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn integer_survives_f64(text: &str, n: f64) -> bool {
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let canonical = digits.trim_start_matches('0');
    let canonical = if canonical.is_empty() { "0" } else { canonical };
    let printed = format!("{:.0}", n.abs());
    printed == canonical && (negative == (n < 0.0) || n == 0.0)
}

fn parse_markdown_scalar(raw: &str) -> CellValue {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return CellValue::Empty;
    }
    if trimmed.eq_ignore_ascii_case("true") {
        return CellValue::Bool(true);
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return CellValue::Bool(false);
    }
    let looks_like_leading_zero_id = trimmed.len() > 1
        && trimmed.starts_with('0')
        && !trimmed.starts_with("0.")
        && trimmed.bytes().all(|b| b.is_ascii_digit());
    if !looks_like_leading_zero_id {
        if let Ok(n) = trimmed.parse::<f64>() {
            if n.is_finite() && integer_survives_f64(trimmed, n) {
                return CellValue::Number(n);
            }
        }
    }
    CellValue::Text(Arc::from(raw))
}

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{UTF_16BE, UTF_16LE, UTF_8};
use tracing::debug;

use crate::error::{JadawelError, Result};
use crate::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use crate::security::SecurityLimits;
use crate::text::is_rtl_char;

/// Decodes raw bytes to UTF-8 text, supporting UTF-8 BOM, UTF-16 LE/BE BOM,
/// plain valid UTF-8, and legacy encodings (e.g. Windows-1256 Arabic,
/// Windows-1252, ISO-8859-6) via `chardetng` + `encoding_rs`.
pub fn decode_text_auto(bytes: &[u8]) -> (String, &'static str) {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        let (cow, _, _) = UTF_8.decode(rest);
        return (cow.into_owned(), "utf-8-bom");
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let (cow, _, _) = UTF_16LE.decode(rest);
        return (cow.into_owned(), "utf-16le");
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let (cow, _, _) = UTF_16BE.decode(rest);
        return (cow.into_owned(), "utf-16be");
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return (s.to_string(), "utf-8");
    }

    let mut detector = EncodingDetector::new(Iso2022JpDetection::Allow);
    detector.feed(bytes, true);
    let enc = detector.guess(None, Utf8Detection::Allow);
    let (cow, _, _) = enc.decode(bytes);
    (cow.into_owned(), enc.name())
}

/// Auto-detects the most consistent field delimiter among `,`, `\t`, `;`, `|`.
pub fn detect_delimiter(text: &str) -> char {
    let candidates = [',', '\t', ';', '|'];
    let sample_lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(20)
        .collect();

    if sample_lines.is_empty() {
        return ',';
    }

    let mut best_delim = ',';
    let mut best_score: i64 = -1;

    for &delim in &candidates {
        let counts: Vec<usize> = sample_lines
            .iter()
            .map(|line| count_unquoted(line, delim))
            .collect();
        let total: usize = counts.iter().sum();
        if total == 0 {
            continue;
        }
        let first = counts[0];
        let consistent = counts.iter().filter(|&&c| c == first && c > 0).count();
        // Reward consistent column counts across lines and total occurrences.
        let score = (consistent as i64) * 100 + (total as i64);
        if score > best_score {
            best_score = score;
            best_delim = delim;
        }
    }
    best_delim
}

fn count_unquoted(line: &str, delim: char) -> usize {
    let mut in_quotes = false;
    let mut count = 0usize;
    for ch in line.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == delim && !in_quotes {
            count += 1;
        }
    }
    count
}

/// Parses CSV or TSV bytes into a single-sheet [`Workbook`].
#[tracing::instrument(skip(bytes, limits), fields(title, bytes_len = bytes.len()))]
pub fn parse_delimited(
    bytes: &[u8],
    title: &str,
    forced_delimiter: Option<u8>,
    hint_format: SourceFormat,
    limits: &SecurityLimits,
) -> Result<Workbook> {
    if bytes.len() as u64 > limits.max_input_bytes {
        return Err(JadawelError::SecurityLimit(format!(
            "CSV/TSV input {} bytes exceeds max {}",
            bytes.len(),
            limits.max_input_bytes
        )));
    }

    let (text, encoding_name) = decode_text_auto(bytes);
    let delimiter = forced_delimiter
        .map(|b| b as char)
        .unwrap_or_else(|| detect_delimiter(&text));
    let actual_format = if delimiter == '\t' {
        SourceFormat::Tsv
    } else {
        hint_format
    };

    debug!(
        encoding = encoding_name,
        delimiter = ?delimiter,
        format = ?actual_format,
        "decoded delimited text"
    );

    let sheet_name = title
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(title);
    let mut sheet = Sheet::new(if sheet_name.is_empty() {
        "Sheet1"
    } else {
        sheet_name
    });

    let mut row: u32 = 0;
    let mut col: u32 = 0;
    let mut materialized: usize = 0;
    let mut rtl_chars: usize = 0;
    let mut ltr_chars: usize = 0;

    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    let mut row_has_fields = false;

    let flush_cell = |sheet: &mut Sheet,
                      row: u32,
                      col: u32,
                      raw: &mut String,
                      materialized: &mut usize,
                      rtl_chars: &mut usize,
                      ltr_chars: &mut usize|
     -> Result<()> {
        if raw.is_empty() {
            return Ok(());
        }
        if row > limits.max_row_index || col > limits.max_col_index {
            return Err(JadawelError::SecurityLimit(format!(
                "CSV coordinates ({row}, {col}) exceed limits"
            )));
        }
        *materialized += 1;
        if *materialized > limits.max_materialized_cells {
            return Err(JadawelError::SecurityLimit(format!(
                "CSV materialized cell count exceeds limit {}",
                limits.max_materialized_cells
            )));
        }
        if row < 20 {
            for ch in raw.chars() {
                if is_rtl_char(ch) {
                    *rtl_chars += 1;
                } else if ch.is_ascii_alphabetic() {
                    *ltr_chars += 1;
                }
            }
        }
        let value = parse_csv_scalar(raw);
        raw.clear();
        sheet.set_cell(
            row,
            col,
            Cell {
                value,
                formula: None,
                style_id: 0,
                hyperlink: None,
            },
        );
        Ok(())
    };

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
            continue;
        }

        if ch == '"' && field.is_empty() {
            in_quotes = true;
            row_has_fields = true;
        } else if ch == delimiter {
            row_has_fields = true;
            flush_cell(
                &mut sheet,
                row,
                col,
                &mut field,
                &mut materialized,
                &mut rtl_chars,
                &mut ltr_chars,
            )?;
            col = col.saturating_add(1);
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            if row_has_fields || !field.is_empty() {
                flush_cell(
                    &mut sheet,
                    row,
                    col,
                    &mut field,
                    &mut materialized,
                    &mut rtl_chars,
                    &mut ltr_chars,
                )?;
                row = row.saturating_add(1);
                col = 0;
                row_has_fields = false;
            }
        } else {
            row_has_fields = true;
            field.push(ch);
        }
    }

    if row_has_fields || !field.is_empty() {
        flush_cell(
            &mut sheet,
            row,
            col,
            &mut field,
            &mut materialized,
            &mut rtl_chars,
            &mut ltr_chars,
        )?;
    }

    if rtl_chars > ltr_chars && rtl_chars > 0 {
        sheet.right_to_left = true;
    }

    let mut wb = Workbook::new(title, actual_format);
    wb.sheets.push(sheet);
    Ok(wb)
}

fn parse_csv_scalar(raw: &str) -> CellValue {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return CellValue::Text(raw.to_string());
    }
    if trimmed.eq_ignore_ascii_case("true") {
        return CellValue::Bool(true);
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return CellValue::Bool(false);
    }
    // Preserve leading-zero identifiers (e.g. postal codes / phone numbers "0512345678") as text.
    let looks_like_leading_zero_id = trimmed.len() > 1
        && trimmed.starts_with('0')
        && !trimmed.starts_with("0.")
        && trimmed.bytes().all(|b| b.is_ascii_digit());
    if !looks_like_leading_zero_id {
        if let Ok(n) = trimmed.parse::<f64>() {
            if n.is_finite() {
                return CellValue::Number(n);
            }
        }
    }
    CellValue::Text(raw.to_string())
}

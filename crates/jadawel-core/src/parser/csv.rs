use std::sync::Arc;

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{UTF_16BE, UTF_16LE, UTF_8};
use tracing::debug;

use crate::error::{JadawelError, Result};
use crate::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use crate::security::SecurityLimits;
use crate::text::strong_direction;

/// Decodes raw bytes to UTF-8 text, supporting UTF-8 BOM, UTF-16 LE/BE with
/// or without BOM, plain valid UTF-8, and legacy encodings (e.g. Windows-1256
/// Arabic, Windows-1252, ISO-8859-6) via `chardetng` + `encoding_rs`.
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

    // Heuristic UTF-16 LE / BE detection without BOM:
    // CSV/TSV files never legitimately contain embedded NUL bytes in UTF-8.
    // Check paired 16-bit code units where ASCII control/printable characters
    // (commas, tabs, newlines, digits, Latin) appear with a NUL high byte.
    if let Some(endian) = detect_utf16_without_bom(bytes) {
        let (enc, label) = match endian {
            Utf16Endian::Le => (UTF_16LE, "utf-16le-nobom"),
            Utf16Endian::Be => (UTF_16BE, "utf-16be-nobom"),
        };
        let (cow, _, _) = enc.decode(bytes);
        return (cow.into_owned(), label);
    }

    if let Ok(s) = std::str::from_utf8(bytes) {
        return (s.to_string(), "utf-8");
    }

    // Short Arabic headers often give the statistical detector too little
    // context. An Arabic definite article at a field boundary followed by
    // Arabic letters is a strong hint, even with ASCII values below it.
    if bytes
        .split(|b| matches!(b, b',' | b';' | b'\t' | b'\n' | b'\r' | b'"' | b' '))
        .any(|word| {
            word.starts_with(&[0xc7, 0xe1])
                && word.len() >= 4
                && word[2..4]
                    .iter()
                    .all(|b| matches!(b,0xc1..=0xd6|0xd8..=0xdf|0xe1|0xe3..=0xe6|0xec|0xed))
        })
    {
        let (text, _, _) = encoding_rs::WINDOWS_1256.decode(bytes);
        return (text.into_owned(), "windows-1256");
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Allow);
    detector.feed(bytes, true);
    let enc = detector.guess(None, Utf8Detection::Allow);
    let (cow, _, _) = enc.decode(bytes);
    (cow.into_owned(), enc.name())
}

#[derive(Clone, Copy)]
enum Utf16Endian {
    Le,
    Be,
}

fn detect_utf16_without_bom(bytes: &[u8]) -> Option<Utf16Endian> {
    if bytes.len() < 4 || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let sample = &bytes[..bytes.len().min(4096)];
    let mut pairs = 0usize;
    // Code units in the Arabic block (U+0600..U+06FF). Short Arabic-only files contain
    // no NUL byte at all, so ASCII evidence alone would miss them.
    let mut le_arabic = 0usize;
    let mut be_arabic = 0usize;
    let mut le_ascii = 0usize;
    let mut be_ascii = 0usize;
    let mut le_non_nul = 0usize;
    let mut be_non_nul = 0usize;

    for pair in sample.as_chunks::<2>().0 {
        let a = pair[0];
        let b = pair[1];
        pairs += 1;
        if b == 0x06 {
            le_arabic += 1;
        }
        if a == 0x06 {
            be_arabic += 1;
        }
        if b == 0 && (a == b'\n' || a == b'\r' || a == b'\t' || (0x20..=0x7E).contains(&a)) {
            le_ascii += 1;
        }
        if a == 0 && (b == b'\n' || b == b'\r' || b == b'\t' || (0x20..=0x7E).contains(&b)) {
            be_ascii += 1;
        }
        if a != 0 {
            le_non_nul += 1;
        }
        if b != 0 {
            be_non_nul += 1;
        }
    }

    if le_ascii >= 2 && le_ascii > be_ascii.saturating_mul(2) && le_non_nul > 0 {
        return Some(Utf16Endian::Le);
    }
    if be_ascii >= 2 && be_ascii > le_ascii.saturating_mul(2) && be_non_nul > 0 {
        return Some(Utf16Endian::Be);
    }
    // Arabic text: 0x06 is the ACK control byte, which real UTF-8 or legacy-codepage text
    // never carries, so a file where nearly every 16-bit unit is Arabic or ASCII in one
    // byte order is UTF-16 in that order.
    let mostly = |arabic: usize, ascii: usize| (arabic + ascii) * 4 >= pairs * 3;
    if le_arabic >= 2 && le_arabic > be_arabic && mostly(le_arabic, le_ascii) {
        return Some(Utf16Endian::Le);
    }
    if be_arabic >= 2 && be_arabic > le_arabic && mostly(be_arabic, be_ascii) {
        return Some(Utf16Endian::Be);
    }
    None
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
#[tracing::instrument(skip(bytes, limits, title), fields(title_len = title.chars().count(), bytes_len = bytes.len()))]
pub fn parse_delimited(
    bytes: &[u8],
    title: &str,
    forced_delimiter: Option<u8>,
    hint_format: SourceFormat,
    limits: &SecurityLimits,
) -> Result<Workbook> {
    parse_with_region(bytes, title, forced_delimiter, hint_format, limits, None)
}

pub(super) fn parse_with_region(
    bytes: &[u8],
    title: &str,
    forced_delimiter: Option<u8>,
    hint_format: SourceFormat,
    limits: &SecurityLimits,
    region: Option<crate::typing::Region>,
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
        decimal_comma = region.is_some(),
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
    let mut materialized_bytes: usize = 0;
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
                      materialized_bytes: &mut usize,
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
        *materialized_bytes = materialized_bytes.saturating_add(raw.len());
        if *materialized_bytes > limits.max_materialized_bytes {
            return Err(JadawelError::SecurityLimit(format!(
                "CSV materialized bytes exceed limit {}",
                limits.max_materialized_bytes
            )));
        }
        if row < 20 {
            for ch in raw.chars() {
                // Only strong characters vote: Arabic-Indic digits, Arabic separators
                // and marks are not right-to-left text, and letters of any
                // left-to-right script (not just ASCII) count against it.
                match strong_direction(ch) {
                    Some(true) => *rtl_chars += 1,
                    Some(false) => *ltr_chars += 1,
                    None => {}
                }
            }
        }
        let value = match region {
            Some(region) => regional_number(raw, region)
                .map(CellValue::Number)
                .unwrap_or_else(|| parse_csv_scalar(raw, false)),
            None => parse_csv_scalar(raw, true),
        };
        raw.clear();
        sheet.set_cell(
            row,
            col,
            Cell {
                value,
                formula: None,
                style_id: 0,
                hyperlink: None,
                array_range: None,
                spill: None,
                worked_out: Default::default(),
                inputs: Default::default(),
                picture: None,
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
                &mut materialized_bytes,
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
                    &mut materialized_bytes,
                    &mut rtl_chars,
                    &mut ltr_chars,
                )?;
            }
            // Always advance the row counter on newline so blank lines are preserved!
            row = row.saturating_add(1);
            col = 0;
            row_has_fields = false;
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
            &mut materialized_bytes,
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

/// `false` when `text` is a plain integer that `n` (its `f64` parse) cannot represent
/// exactly. Such values are identifiers (order numbers, national IDs) far more often
/// than quantities, and two different ones must never collapse into the same number, so
/// they stay text. Anything that is not a plain integer is unaffected.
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

// Keep the original spelling of non-numbers, including identifiers. Never
// retry an invalid local number as a point decimal.
pub(crate) fn regional_number(raw: &str, region: crate::typing::Region) -> Option<f64> {
    let plain = region.plain(raw);
    let standard = region.standard(&plain)?;
    let percent = standard.strip_suffix('%');
    let digits = percent.map_or(standard.as_ref(), str::trim_end);
    if digits
        .split_once(['e', 'E'])
        .is_some_and(|(_, exponent)| exponent.contains(','))
    {
        return None;
    }
    let digits = digits.replace(',', "");
    if digits.starts_with('0') && digits.len() > 1 && digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = digits.parse::<f64>().ok()?;
    if !n.is_finite() || !integer_survives_f64(&digits, n) {
        return None;
    }
    Some(if percent.is_some() { n / 100. } else { n })
}

fn parse_csv_scalar(raw: &str, read_number: bool) -> CellValue {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return CellValue::Text(Arc::from(raw));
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
    if read_number && !looks_like_leading_zero_id {
        if let Ok(n) = trimmed.parse::<f64>() {
            if n.is_finite() && integer_survives_f64(trimmed, n) {
                return CellValue::Number(n);
            }
        }
    }
    CellValue::Text(Arc::from(raw))
}

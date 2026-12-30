mod binary;
pub mod csv;
pub mod markdown;
pub mod ods;
pub(crate) mod pieces;
pub mod xlsx;

use std::path::Path;
use std::sync::Arc;
use tracing::{debug, info};

use crate::error::{JadawelError, Result};
use crate::model::{SourceFormat, Workbook};
use crate::security::{SafeZip, SecurityLimits};

/// Parses a spreadsheet from raw bytes with automatic format detection
/// (`.xls`, `.xlsb`, `.xlsx`, `.ods`, `.ots`, `.fods`, `.csv`, `.tsv`, `.md`).
#[tracing::instrument(skip(bytes, filename_hint, limits), fields(bytes_len = bytes.len()))]
pub fn parse_bytes(
    bytes: &[u8],
    filename_hint: Option<&str>,
    limits: &SecurityLimits,
) -> Result<Workbook> {
    parse_bytes_with_csv_region(bytes, filename_hint, limits, None)
}

/// A region is an explicit choice of semicolon CSV (or tab-separated TSV)
/// with decimal commas. Package detection and file limits stay the same.
pub fn parse_bytes_with_csv_region(
    bytes: &[u8],
    filename_hint: Option<&str>,
    limits: &SecurityLimits,
    csv_region: Option<crate::typing::Region>,
) -> Result<Workbook> {
    let mut wb = read_bytes(bytes, filename_hint, limits, csv_region)?;
    wb.limits = Arc::new(limits.for_editing());
    wb.pack_cells();
    info!(
        bytes = bytes.len(),
        sheets = wb.sheets.len(),
        cells = wb
            .sheets
            .iter()
            .map(|sheet| sheet.cells.len())
            .sum::<usize>(),
        most_cells = limits.max_materialized_cells,
        "opened a workbook"
    );
    Ok(wb)
}

/// Up to these a saved file is opened again as a whole.
const CHECKED_BYTES: usize = 8 * 1024 * 1024;
const CHECKED_CELLS: usize = 500_000;

/// Check that what was just written for a workbook with `cells` cells opens again. A large
/// one does not become a second workbook, because that takes as much memory as opening it:
/// its cells and their text are only counted, a few rows at a time, by the same rules.
pub fn check_saved(
    bytes: &[u8],
    filename_hint: &str,
    cells: usize,
    limits: &SecurityLimits,
) -> Result<()> {
    let is_large = bytes.len() > CHECKED_BYTES || cells > CHECKED_CELLS;
    debug!(
        bytes = bytes.len(),
        cells, is_large, "checking a saved workbook"
    );
    if !is_large {
        return parse_bytes(bytes, Some(filename_hint), limits).map(drop);
    }
    check_large(bytes, filename_hint, limits)
}

/// The formats are told apart as in [`read_bytes`].
fn check_large(bytes: &[u8], filename_hint: &str, limits: &SecurityLimits) -> Result<()> {
    if matches!(bytes, [b'P', b'K', 3 | 5, _, ..]) {
        let mut zip = SafeZip::open(bytes, limits.clone())?;
        if zip.contains("xl/workbook.xml") {
            return crate::keep::again::check(&mut zip, limits);
        }
        if zip.contains("content.xml") {
            return ods::check_package(&mut zip, limits);
        }
        return Err(JadawelError::MalformedArchive(
            "the saved package has no workbook".into(),
        ));
    }
    if bytes.len() as u64 > limits.max_input_bytes {
        return Err(JadawelError::SecurityLimit(format!(
            "saved size {} exceeds max {} bytes",
            bytes.len(),
            limits.max_input_bytes
        )));
    }
    let extension = Path::new(filename_hint)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("xls" | "xlsb" | "xlsx" | "xlsm" | "xltx" | "xltm" | "ods" | "ots") => Err(
            JadawelError::MalformedArchive("the saved workbook is no package".into()),
        ),
        Some("fods") => ods::check_flat(bytes, limits),
        Some("md" | "markdown") => markdown::check(bytes, limits),
        Some("tsv" | "tab") => csv::check(bytes, Some(b'\t'), limits),
        _ if ods::looks_like_fods(bytes) => ods::check_flat(bytes, limits),
        None if markdown::looks_like_markdown_table(bytes) => markdown::check(bytes, limits),
        _ => csv::check(bytes, None, limits),
    }
}

fn read_bytes(
    bytes: &[u8],
    filename_hint: Option<&str>,
    limits: &SecurityLimits,
    csv_region: Option<crate::typing::Region>,
) -> Result<Workbook> {
    // ZIP magic bytes (`PK\x03\x04` or `PK\x05\x06` for empty zip).
    let is_zip = matches!(bytes, [b'P', b'K', 3 | 5, _, ..]);
    // Only a package can hold drawings, which have their own allowance.
    let max_bytes = if is_zip {
        limits.max_package_bytes()
    } else {
        limits.max_input_bytes
    };
    if bytes.len() as u64 > max_bytes {
        return Err(JadawelError::SecurityLimit(format!(
            "input size {} exceeds max {max_bytes} bytes",
            bytes.len()
        )));
    }

    let title = filename_hint
        .and_then(|name| Path::new(name).file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("Workbook")
        .to_string();

    if bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]) {
        return binary::read_xls(bytes, &title, limits);
    }
    if is_zip {
        let bytes: Arc<[u8]> = bytes.into();
        let mut zip = SafeZip::open_shared(Arc::clone(&bytes), limits.clone())?;
        if zip.contains("xl/workbook.bin") {
            if bytes.len() as u64 > limits.max_input_bytes {
                return Err(JadawelError::SecurityLimit(
                    "Binary package exceeds input limit".into(),
                ));
            }
            return binary::read_xlsb(&mut zip, &title, limits);
        }
        if zip.contains("xl/workbook.xml") {
            info!(title_len = title.chars().count(), "detected XLSX workbook");
            let mut wb = xlsx::parse_xlsx_from_zip(&mut zip, &title, limits)?;
            // The opened file is looked at again right away, and for every save.
            wb.limits = Arc::new(limits.for_editing());
            crate::keep::read_results(&mut wb, &mut zip, limits);
            crate::keep::remember(&mut wb, bytes);
            return Ok(wb);
        }
        if zip.contains("content.xml") {
            let ext_is_ots = filename_hint
                .and_then(|n| Path::new(n).extension())
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("ots"));
            let mime_is_ots = zip.read_utf8("mimetype").ok().flatten().is_some_and(|m| {
                m.trim() == "application/vnd.oasis.opendocument.spreadsheet-template"
            });
            let format = if ext_is_ots || mime_is_ots {
                SourceFormat::Ots
            } else {
                SourceFormat::Ods
            };
            info!(
                format = ?format,
                title_len = title.chars().count(),
                "detected OpenDocument spreadsheet package"
            );
            let mut wb = ods::parse_ods_from_zip_with_format(&mut zip, &title, format, limits)?;
            wb.ods_package = Some(bytes);
            return Ok(wb);
        }
        return Err(JadawelError::MalformedArchive(
            "ZIP archive is neither XLSX (missing xl/workbook.xml) nor ODS (missing content.xml)"
                .into(),
        ));
    }

    let ext_lower = filename_hint
        .and_then(|n| Path::new(n).extension())
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());

    if let (Some(region), Some(ext @ ("csv" | "tsv" | "tab"))) = (csv_region, ext_lower.as_deref())
    {
        let (delimiter, format) = if ext == "csv" {
            (b';', SourceFormat::Csv)
        } else {
            (b'\t', SourceFormat::Tsv)
        };
        return csv::parse_with_region(
            bytes,
            &title,
            Some(delimiter),
            format,
            limits,
            Some(region.for_decimal_csv()),
        );
    }
    match ext_lower.as_deref() {
        Some("xls" | "xlsb") => {
            return Err(JadawelError::MalformedArchive(
                "Invalid binary workbook".into(),
            ))
        }
        Some("xlsx" | "xlsm" | "xltx" | "xltm") => {
            return Err(JadawelError::MalformedArchive(
                "file has .xlsx extension but is not a valid ZIP archive".into(),
            ));
        }
        Some("ods") => {
            return Err(JadawelError::MalformedArchive(
                "file has .ods extension but is not a valid ZIP archive".into(),
            ));
        }
        Some("ots") => {
            return Err(JadawelError::MalformedArchive(
                "file has .ots extension but is not a valid ZIP archive".into(),
            ));
        }
        Some("fods") => {
            info!(
                format = "fods",
                title_len = title.chars().count(),
                "parsing as Flat XML OpenDocument spreadsheet based on extension"
            );
            return ods::parse_fods(bytes, &title, limits);
        }
        Some("md" | "markdown") => {
            info!(
                format = "md",
                title_len = title.chars().count(),
                "parsing as GFM Markdown table based on extension"
            );
            return markdown::parse_markdown(bytes, &title, limits);
        }
        Some("tsv" | "tab") => {
            debug!(
                format = "tsv",
                title_len = title.chars().count(),
                "parsing as TSV based on extension"
            );
            return csv::parse_delimited(bytes, &title, Some(b'\t'), SourceFormat::Tsv, limits);
        }
        _ => {}
    }

    if ods::looks_like_fods(bytes) {
        info!(
            format = "fods",
            title_len = title.chars().count(),
            "detected Flat XML OpenDocument spreadsheet"
        );
        return ods::parse_fods(bytes, &title, limits);
    }
    if ext_lower.is_none() && markdown::looks_like_markdown_table(bytes) {
        info!(
            format = "md",
            title_len = title.chars().count(),
            "detected GFM Markdown table"
        );
        return markdown::parse_markdown(bytes, &title, limits);
    }

    debug!(
        format = "csv",
        title_len = title.chars().count(),
        "parsing as CSV/TSV with auto-detected delimiter"
    );
    csv::parse_delimited(bytes, &title, None, SourceFormat::Csv, limits)
}

/// Parses a spreadsheet file from disk using [`SecurityLimits`].
#[cfg(not(target_arch = "wasm32"))]
pub fn parse_file(path: &Path, limits: &SecurityLimits) -> Result<Workbook> {
    parse_file_with_csv_region(path, limits, None)
}

/// File counterpart of [parse_bytes_with_csv_region].
#[cfg(not(target_arch = "wasm32"))]
pub fn parse_file_with_csv_region(
    path: &Path,
    limits: &SecurityLimits,
    csv_region: Option<crate::typing::Region>,
) -> Result<Workbook> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > limits.max_package_bytes() {
        return Err(JadawelError::SecurityLimit(format!(
            "file size {} exceeds max {} bytes",
            meta.len(),
            limits.max_package_bytes()
        )));
    }
    let bytes = std::fs::read(path)?;
    let hint = path.file_name().and_then(|s| s.to_str());
    parse_bytes_with_csv_region(&bytes, hint, limits, csv_region)
}

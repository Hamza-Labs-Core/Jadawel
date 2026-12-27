mod binary;
pub mod csv;
pub mod ods;
pub mod xlsx;

use std::path::Path;
use tracing::{debug, info};

use crate::error::{JadawelError, Result};
use crate::model::{SourceFormat, Workbook};
use crate::security::{SafeZip, SecurityLimits};

/// Parses a spreadsheet from raw bytes with automatic format detection
/// (`.xls`, `.xlsb`, `.xlsx`, `.ods`, `.csv`, `.tsv`).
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
        let mut zip = SafeZip::open(bytes, limits.clone())?;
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
            crate::keep::read_results(&mut wb, &mut zip, limits);
            crate::keep::remember(&mut wb, bytes);
            return Ok(wb);
        }
        if zip.contains("content.xml") {
            info!(title_len = title.chars().count(), "detected ODS workbook");
            let mut wb = ods::parse_ods_from_zip(&mut zip, &title, limits)?;
            wb.ods_package = Some(bytes.into());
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
        Some("tsv" | "tab") => {
            debug!(
                title_len = title.chars().count(),
                "parsing as TSV based on extension"
            );
            return csv::parse_delimited(bytes, &title, Some(b'\t'), SourceFormat::Tsv, limits);
        }
        _ => {}
    }

    debug!(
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

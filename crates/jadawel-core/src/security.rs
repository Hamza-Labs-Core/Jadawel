use std::collections::HashMap;
use std::io::{Cursor, Read};

use roxmltree::{Document, ParsingOptions};
use tracing::{debug, trace, warn};
use zip::ZipArchive;

use crate::error::{JadawelError, Result};

/// Hard security limits applied when opening untrusted email attachments.
#[derive(Debug, Clone)]
pub struct SecurityLimits {
    /// Maximum compressed input bytes accepted from disk or memory.
    pub max_input_bytes: u64,
    /// Maximum number of entries in a ZIP container (.xlsx / .ods).
    pub max_zip_entries: usize,
    /// Maximum uncompressed size of any single ZIP entry.
    pub max_entry_uncompressed_bytes: u64,
    /// Maximum total uncompressed size across all ZIP entries read.
    pub max_total_uncompressed_bytes: u64,
    /// Drawings, charts and pictures are optional: past these limits they are left
    /// out, and the workbook still opens. They come on top of the limits for the
    /// rest of the file, so a saved workbook always fits when it is opened again.
    ///
    /// Maximum decompressed bytes of all drawing parts.
    pub max_drawing_bytes: u64,
    /// Maximum compressed bytes of all drawing parts.
    pub max_drawing_input_bytes: u64,
    /// Maximum number of links followed from drawings to their parts.
    pub max_drawing_links: usize,
    /// Maximum allowed compression ratio (`uncompressed / compressed`) for
    /// entries larger than `min_bytes_for_ratio_check`.
    pub max_compression_ratio: f64,
    /// Entries smaller than this threshold skip the ratio check so small XML
    /// stubs (like `[Content_Types].xml`) are never false-positived.
    pub min_bytes_for_ratio_check: u64,
    /// Maximum XML element nesting depth.
    pub max_xml_depth: usize,
    /// Maximum XML nodes allowed in a single XML part that is read in one go, and in each
    /// piece of a part that is read in pieces.
    pub max_xml_nodes: usize,
    /// Maximum XML nodes of a whole part if its rows are read in pieces, so that only a few
    /// of them are in memory at a time.
    pub max_streamed_nodes: usize,
    /// Maximum number of non-empty cells materialized across a workbook.
    pub max_materialized_cells: usize,
    /// Maximum total unique string/payload bytes materialized across a workbook.
    pub max_materialized_bytes: usize,
    /// Maximum work units (`repeats * cell_nodes`) when expanding ODS repeated rows.
    pub max_ods_repeat_work: usize,
    /// Maximum number of merged ranges per sheet.
    pub max_merged_cells: usize,
    /// Maximum number of worksheets per workbook.
    pub max_sheets: usize,
    /// Maximum row index (0-based; Excel limit is 1,048,576 rows).
    pub max_row_index: u32,
    /// Maximum column index (0-based; Excel limit is 16,384 columns).
    pub max_col_index: u32,
    /// Maximum number of shared strings in `sharedStrings.xml`.
    pub max_shared_strings: usize,
    /// Maximum number of tables per worksheet (`xl/tables/*.xml` / ODS database ranges).
    pub max_tables_per_sheet: usize,
    /// Maximum number of columns in a single worksheet table.
    pub max_table_columns: usize,
    /// Maximum number of custom `<tableStyle>` definitions in `xl/styles.xml`.
    pub max_custom_table_styles: usize,
    /// Maximum number of `<dxf>` differential style records in `xl/styles.xml`.
    pub max_dxf_records: usize,
}

impl SecurityLimits {
    /// The strict limits for files that nobody chose to open, such as attachments that a
    /// mail program shows. They are the default.
    pub fn attachment() -> Self {
        Self::default()
    }

    /// Limits for the workbooks that people open to work with. Their sheets may have millions
    /// of cells, and the bytes that all this may take are limited too. Everything that says
    /// how a harmless file looks is as strict as in [`Self::attachment`].
    pub fn desktop() -> Self {
        Self {
            max_input_bytes: 256 * 1024 * 1024,
            max_entry_uncompressed_bytes: 256 * 1024 * 1024,
            max_total_uncompressed_bytes: 512 * 1024 * 1024,
            max_streamed_nodes: 64_000_000,
            max_materialized_cells: 4_000_000,
            max_materialized_bytes: 128 * 1024 * 1024,
            max_shared_strings: 4_000_000,
            ..Self::default()
        }
    }

    /// The limits for working with a workbook that was opened with these ones: never stricter
    /// than the default, because a workbook may grow, and never above [`Self::desktop`], so
    /// that what is saved opens again.
    pub(crate) fn for_editing(&self) -> Self {
        let (least, most) = (Self::default(), Self::desktop());
        macro_rules! between {
            ($($name:ident),*) => {
                Self { $($name: self.$name.clamp(least.$name, most.$name),)* ..least }
            };
        }
        between!(
            max_input_bytes,
            max_entry_uncompressed_bytes,
            max_total_uncompressed_bytes,
            max_streamed_nodes,
            max_materialized_cells,
            max_materialized_bytes,
            max_shared_strings
        )
    }

    /// Size limit of a compressed workbook, drawings included.
    pub fn max_package_bytes(&self) -> u64 {
        self.max_input_bytes
            .saturating_add(self.max_drawing_input_bytes)
    }
}

/// All drawing parts of a workbook. Saving keeps to the same limits, so that what
/// is saved opens again in full.
pub(crate) const MAX_DRAWING_BYTES: u64 = 128 * 1024 * 1024;
/// The same parts as stored in the file, mostly compressed.
pub(crate) const MAX_DRAWING_INPUT_BYTES: u64 = 64 * 1024 * 1024;

impl Default for SecurityLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: 64 * 1024 * 1024, // 64 MiB
            max_zip_entries: 4_096,
            max_entry_uncompressed_bytes: 32 * 1024 * 1024, // 32 MiB
            max_total_uncompressed_bytes: 128 * 1024 * 1024, // 128 MiB
            max_drawing_bytes: MAX_DRAWING_BYTES,
            max_drawing_input_bytes: MAX_DRAWING_INPUT_BYTES,
            max_drawing_links: 500_000,
            max_compression_ratio: 100.0,
            min_bytes_for_ratio_check: 64 * 1024, // 64 KiB
            max_xml_depth: 128,
            max_xml_nodes: 2_000_000,
            max_streamed_nodes: 2_000_000,
            max_materialized_cells: 500_000,
            max_materialized_bytes: 64 * 1024 * 1024, // 64 MiB
            max_ods_repeat_work: 2_000_000,
            max_merged_cells: 50_000,
            max_sheets: 256,
            max_row_index: 1_048_575,
            max_col_index: 16_383,
            max_shared_strings: 1_000_000,
            max_tables_per_sheet: crate::edit::MAX_TABLES_PER_SHEET,
            max_table_columns: 4_096,
            max_custom_table_styles: 512,
            max_dxf_records: 10_000,
        }
    }
}

/// Validates and normalizes a ZIP entry path, rejecting path traversal and
/// rooted/UNC/drive paths.
pub fn sanitize_zip_path(raw: &str) -> Result<String> {
    if raw.is_empty() {
        return Err(JadawelError::SecurityLimit("empty ZIP entry path".into()));
    }
    if raw.contains('\0') {
        return Err(JadawelError::SecurityLimit(
            "NUL byte in ZIP entry path".into(),
        ));
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') || normalized.starts_with("//") {
        return Err(JadawelError::SecurityLimit(format!(
            "absolute ZIP entry path rejected: {raw}"
        )));
    }
    // Reject Windows drive letters like C:...
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(JadawelError::SecurityLimit(format!(
            "drive-qualified ZIP entry path rejected: {raw}"
        )));
    }

    let mut clean_parts: Vec<&str> = Vec::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(JadawelError::SecurityLimit(format!(
                "path traversal rejected in ZIP entry: {raw}"
            )));
        }
        clean_parts.push(part);
    }

    Ok(clean_parts.join("/"))
}

/// Resolves a relative OOXML relationship target against a base directory inside
/// the ZIP archive, rejecting any path traversal that escapes the archive root.
pub fn resolve_ooxml_target(base_dir: &str, target: &str) -> Result<String> {
    let target = target.replace('\\', "/");
    if target.contains('\0') {
        return Err(JadawelError::SecurityLimit(
            "NUL byte in relation target".into(),
        ));
    }
    let mut stack: Vec<&str> = Vec::new();
    if let Some(stripped) = target.strip_prefix('/') {
        for seg in stripped.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                return Err(JadawelError::SecurityLimit(format!(
                    "path traversal in absolute relation target: {target}"
                )));
            }
            stack.push(seg);
        }
    } else {
        for seg in base_dir.split('/') {
            if !seg.is_empty() && seg != "." {
                stack.push(seg);
            }
        }
        for seg in target.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                if stack.pop().is_none() {
                    return Err(JadawelError::SecurityLimit(format!(
                        "relation target escapes archive root: {target}"
                    )));
                }
            } else {
                stack.push(seg);
            }
        }
    }
    Ok(stack.join("/"))
}

/// A part name without its `%20` and the like. `None` if it has none, or cannot be read.
/// Use it only to look for a part, because it may have any character.
pub(crate) fn percent_decoded(path: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let mut digit = || char::from(rest.next()?).to_digit(16);
        bytes.push((digit()? * 16 + digit()?) as u8);
    }
    let decoded = String::from_utf8(bytes).ok()?;
    (decoded != path).then_some(decoded)
}

/// Whether a drawing may bring this part along when the workbook is saved.
/// Parts that the workbook writes itself are not taken from a drawing.
pub(crate) fn is_drawing_part_name(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    sanitize_zip_path(path).is_ok_and(|clean| clean == path)
        && !matches!(
            lower.as_str(),
            "[content_types].xml" | "xl/workbook.xml" | "xl/styles.xml" | "xl/sharedstrings.xml"
        )
        && ![
            "_rels/",
            "docprops/",
            "xl/_rels/",
            "xl/worksheets/",
            "xl/tables/",
        ]
        .iter()
        .any(|own| lower.starts_with(own))
}

/// Safe in-memory view of a validated ZIP archive with zip-bomb and path
/// traversal protections already checked.
pub struct SafeZip {
    archive: ZipArchive<Cursor<Vec<u8>>>,
    index_by_path: HashMap<String, usize>,
    /// OPC part names are case-insensitive, so an exact match is only preferred.
    index_by_lower: HashMap<String, usize>,
    limits: SecurityLimits,
    total_read_bytes: u64,
    /// Names of active/dangerous payloads (macros, OLE, ActiveX) that were
    /// detected and deliberately skipped.
    pub ignored_active_parts: Vec<String>,
    /// The lists of results of Jadawel, once somebody looked for them.
    pub(crate) lists: Option<Vec<crate::keep::List>>,
}

impl SafeZip {
    #[tracing::instrument(skip(bytes, limits), fields(input_len = bytes.len()))]
    pub fn open(bytes: &[u8], limits: SecurityLimits) -> Result<Self> {
        if bytes.len() as u64 > limits.max_package_bytes() {
            return Err(JadawelError::SecurityLimit(format!(
                "input size {} exceeds max {} bytes",
                bytes.len(),
                limits.max_package_bytes()
            )));
        }

        let cursor = Cursor::new(bytes.to_vec());
        let mut archive =
            ZipArchive::new(cursor).map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;

        let count = archive.len();
        // Drawings may use as many again as the rest of the file.
        let max_entries = limits.max_zip_entries.saturating_mul(2);
        if count > max_entries {
            return Err(JadawelError::SecurityLimit(format!(
                "ZIP entry count {count} exceeds limit {max_entries}"
            )));
        }

        let mut index_by_path = HashMap::with_capacity(count);
        let mut index_by_lower = HashMap::with_capacity(count);
        let mut declared_total: u64 = 0;
        let mut ignored_active_parts = Vec::new();

        for i in 0..count {
            let entry = archive
                .by_index_raw(i)
                .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;

            let raw_name = entry
                .name()
                .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?
                .into_owned();
            let clean = sanitize_zip_path(&raw_name)?;
            if entry.is_dir() || clean.is_empty() {
                continue;
            }

            let uncomp = entry.size();
            let comp = entry.compressed_size();

            if uncomp > limits.max_entry_uncompressed_bytes {
                return Err(JadawelError::SecurityLimit(format!(
                    "ZIP entry '{clean}' declared size {uncomp} exceeds max {}",
                    limits.max_entry_uncompressed_bytes
                )));
            }
            declared_total = declared_total.saturating_add(uncomp);
            let max_total = limits
                .max_total_uncompressed_bytes
                .saturating_add(limits.max_drawing_bytes);
            if declared_total > max_total {
                return Err(JadawelError::SecurityLimit(format!(
                    "ZIP total declared uncompressed size {declared_total} exceeds max {max_total}"
                )));
            }

            if uncomp >= limits.min_bytes_for_ratio_check {
                let effective_comp = comp.max(1) as f64;
                let ratio = uncomp as f64 / effective_comp;
                if ratio > limits.max_compression_ratio {
                    return Err(JadawelError::SecurityLimit(format!(
                        "ZIP entry '{clean}' compression ratio {ratio:.1} exceeds max {:.1}",
                        limits.max_compression_ratio
                    )));
                }
            }

            let lower = clean.to_ascii_lowercase();
            if is_ignored_active_part(&lower) {
                warn!(part = %clean, "ignoring active/macro/OLE/ActiveX payload in archive");
                ignored_active_parts.push(clean);
                continue;
            }

            index_by_path.insert(clean, i);
            index_by_lower.entry(lower).or_insert(i);
        }

        debug!(
            entries = index_by_path.len(),
            ignored_active = ignored_active_parts.len(),
            declared_total,
            "validated ZIP container"
        );

        Ok(Self {
            archive,
            index_by_path,
            index_by_lower,
            limits,
            total_read_bytes: 0,
            ignored_active_parts,
            lists: None,
        })
    }

    fn find(&self, key: &str) -> Option<usize> {
        let find = |key: &str| {
            self.index_by_path
                .get(key)
                .or_else(|| self.index_by_lower.get(&key.to_ascii_lowercase()))
                .copied()
        };
        // Some programs write the names of links with `%20`, and those of parts without.
        find(key).or_else(|| find(&percent_decoded(key)?))
    }

    pub fn contains(&self, path: &str) -> bool {
        let key = path.trim_start_matches('/');
        self.find(key).is_some()
    }

    /// Whether there is a part with this name, as it is.
    pub(crate) fn has_exactly(&self, path: &str) -> bool {
        self.index_by_lower.contains_key(&path.to_ascii_lowercase())
    }

    /// A number that changes with every part but these, which have lower-case names.
    pub(crate) fn print(&mut self, without: &[String]) -> Option<String> {
        crate::keep::parts_print(&mut self.archive, without)
    }

    pub fn entry_names(&self) -> Vec<String> {
        self.index_by_path.keys().cloned().collect()
    }

    /// Reads an entry with strict streaming byte accounting so forged ZIP
    /// headers with tiny declared sizes cannot bypass uncompressed limits.
    pub fn read_bytes(&mut self, path: &str) -> Result<Option<Vec<u8>>> {
        let key = sanitize_zip_path(path)?;
        let Some(idx) = self.find(&key) else {
            return Ok(None);
        };
        let remaining = self
            .limits
            .max_total_uncompressed_bytes
            .saturating_sub(self.total_read_bytes);
        let buf = self.read_entry(idx, &key, remaining)?;
        self.total_read_bytes = self.total_read_bytes.saturating_add(buf.len() as u64);
        trace!(part = %key, bytes = buf.len(), total_read = self.total_read_bytes, "read ZIP entry");
        Ok(Some(buf))
    }

    /// Entry number of a part that a drawing refers to.
    pub(crate) fn drawing_part(&self, path: &str) -> Option<usize> {
        is_drawing_part_name(path)
            .then(|| self.find(path))
            .flatten()
    }

    /// Reads an entry that the workbook can do without. It does not count
    /// towards the total for the rest of the file; the caller keeps its own.
    /// Returns the bytes and their compressed size.
    pub(crate) fn read_optional(
        &mut self,
        idx: usize,
        path: &str,
        remaining: u64,
        remaining_input: u64,
    ) -> Result<(Vec<u8>, u64)> {
        let entry = self
            .archive
            .by_index_raw(idx)
            .map_err(|e| JadawelError::MalformedArchive(format!("{path}: {e}")))?;
        let (size, packed) = (entry.size(), entry.compressed_size());
        drop(entry);
        if size > remaining || packed > remaining_input {
            return Err(JadawelError::SecurityLimit(format!(
                "drawing part '{path}' exceeds the limits for drawings"
            )));
        }
        Ok((self.read_entry(idx, path, remaining)?, packed))
    }

    fn read_entry(&mut self, idx: usize, key: &str, remaining_total: u64) -> Result<Vec<u8>> {
        let entry = self
            .archive
            .by_index(idx)
            .map_err(|e| JadawelError::MalformedArchive(format!("{key}: {e}")))?;

        let comp = entry.compressed_size().max(1);
        let max_entry = self.limits.max_entry_uncompressed_bytes;
        let cap = max_entry.min(remaining_total);

        let mut buf = Vec::new();
        let mut limited = entry.take(cap.saturating_add(1));
        limited
            .read_to_end(&mut buf)
            .map_err(|e| JadawelError::MalformedArchive(format!("{key}: {e}")))?;

        let actual = buf.len() as u64;
        if actual > max_entry {
            return Err(JadawelError::SecurityLimit(format!(
                "ZIP entry '{key}' actual size exceeds max {max_entry}"
            )));
        }
        if actual > remaining_total {
            return Err(JadawelError::SecurityLimit(format!(
                "ZIP total decompressed bytes exceeds max {}",
                self.limits.max_total_uncompressed_bytes
            )));
        }
        if actual >= self.limits.min_bytes_for_ratio_check {
            let ratio = actual as f64 / comp as f64;
            if ratio > self.limits.max_compression_ratio {
                return Err(JadawelError::SecurityLimit(format!(
                    "ZIP entry '{key}' actual compression ratio {ratio:.1} exceeds max {:.1}",
                    self.limits.max_compression_ratio
                )));
            }
        }

        Ok(buf)
    }

    pub fn read_utf8(&mut self, path: &str) -> Result<Option<String>> {
        let Some(bytes) = self.read_bytes(path)? else {
            return Ok(None);
        };
        let text = String::from_utf8(bytes).map_err(|e| JadawelError::MalformedXml {
            part: path.to_string(),
            message: format!("invalid UTF-8: {e}"),
        })?;
        Ok(Some(text))
    }
}

/// Returns true for macro, OLE, and ActiveX payloads that must be ignored.
pub fn is_ignored_active_part(lower_path: &str) -> bool {
    lower_path.contains("vbaproject.bin")
        || lower_path.contains("/embeddings/")
        || lower_path.starts_with("xl/embeddings/")
        || lower_path.contains("/activex/")
        || lower_path.starts_with("xl/activex/")
        || lower_path.contains("/macros/")
        || lower_path.starts_with("xl/macrosheets/")
        || lower_path.starts_with("basic/")
        || lower_path.starts_with("scripts/")
        || lower_path.ends_with(".vba")
        || lower_path.ends_with(".ole")
}

/// Parses an XML string safely:
/// - `allow_dtd: false` prevents billion-laughs / entity expansion attacks.
/// - Validates element nesting depth <= `limits.max_xml_depth` and total node
///   count <= `limits.max_xml_nodes`.
#[tracing::instrument(skip(xml, limits), fields(part, xml_len = xml.len()))]
pub fn parse_xml_safe<'a>(
    part: &str,
    xml: &'a str,
    limits: &SecurityLimits,
) -> Result<Document<'a>> {
    // Strip UTF-8 BOM if present.
    let xml = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    check_xml(part, xml, limits)?;

    let opts = ParsingOptions {
        allow_dtd: false,
        nodes_limit: limits.max_xml_nodes as u32,
        ..ParsingOptions::default()
    };

    let doc = Document::parse_with_options(xml, opts).map_err(|e| JadawelError::MalformedXml {
        part: part.to_string(),
        message: e.to_string(),
    })?;

    Ok(doc)
}

/// What can be said about XML before anything is made of it: that it declares no entities,
/// and that its elements are not too deep and have not too many attributes.
pub(crate) fn check_xml(part: &str, xml: &str, limits: &SecurityLimits) -> Result<()> {
    // Reject DOCTYPE / ENTITY explicitly before parsing for clear diagnostics.
    if contains_dtd_or_entity(xml) {
        return Err(JadawelError::SecurityLimit(format!(
            "XML DTD/entity declarations forbidden in {part}"
        )));
    }

    // Fast linear pre-check of element nesting depth, per-tag attribute count, and
    // active xmlns declarations before building DOM so deeply nested XML or quadratic
    // attribute/namespace bombs never overwhelm roxmltree.
    check_xml_structure(part, xml, limits.max_xml_depth)
}

const MAX_XML_ATTRS_PER_TAG: usize = 4_096;
const MAX_XML_ACTIVE_NS: usize = 64;

fn contains_dtd_or_entity(xml: &str) -> bool {
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    while i + 8 < bytes.len() {
        if bytes[i] == b'<' && bytes[i + 1] == b'!' {
            let slice = &bytes[i + 2..bytes.len().min(i + 12)];
            if slice.starts_with(b"DOCTYPE") || slice.starts_with(b"ENTITY") {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn check_xml_structure(part: &str, xml: &str, max_depth: usize) -> Result<()> {
    let bytes = xml.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut depth: usize = 0;
    let mut active_ns: usize = 0;
    let mut ns_stack: Vec<usize> = Vec::new();

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if i + 1 >= len {
            break;
        }
        match bytes[i + 1] {
            b'?' => {
                // Processing instruction <? ... ?>
                if let Some(end) = find_bytes(&bytes[i + 2..], b"?>") {
                    i += 2 + end + 2;
                } else {
                    break;
                }
            }
            b'!' => {
                if bytes[i + 2..].starts_with(b"--") {
                    // Comment <!-- ... -->
                    if let Some(end) = find_bytes(&bytes[i + 4..], b"-->") {
                        i += 4 + end + 3;
                    } else {
                        break;
                    }
                } else if bytes[i + 2..].starts_with(b"[CDATA[") {
                    if let Some(end) = find_bytes(&bytes[i + 9..], b"]]>") {
                        i += 9 + end + 3;
                    } else {
                        break;
                    }
                } else {
                    i += 2;
                }
            }
            b'/' => {
                // Closing tag </...>
                depth = depth.saturating_sub(1);
                if let Some(popped) = ns_stack.pop() {
                    active_ns = active_ns.saturating_sub(popped);
                }
                i += 2;
                while i < len && bytes[i] != b'>' {
                    i += 1;
                }
                i += 1;
            }
            _ => {
                // Opening or self-closing tag. Skip tag name, then scan attributes until
                // unquoted '>' while skipping quoted attribute values (`"..."` / `'...'`).
                let mut j = i + 1;
                while j < len
                    && !bytes[j].is_ascii_whitespace()
                    && bytes[j] != b'>'
                    && bytes[j] != b'/'
                {
                    j += 1;
                }

                let mut attr_count: usize = 0;
                let mut tag_ns_count: usize = 0;
                while j < len {
                    while j < len && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j >= len || bytes[j] == b'>' {
                        break;
                    }
                    if bytes[j] == b'/' {
                        if j + 1 < len && bytes[j + 1] == b'>' {
                            j += 1;
                            break;
                        }
                        j += 1;
                        continue;
                    }
                    let name_start = j;
                    while j < len
                        && !bytes[j].is_ascii_whitespace()
                        && !matches!(bytes[j], b'=' | b'>' | b'/' | b'"' | b'\'')
                    {
                        j += 1;
                    }
                    let attr_name = &bytes[name_start..j];
                    while j < len && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < len && bytes[j] == b'=' {
                        j += 1;
                        attr_count += 1;
                        if attr_count > MAX_XML_ATTRS_PER_TAG {
                            return Err(JadawelError::SecurityLimit(format!(
                                "XML element attribute count exceeded {MAX_XML_ATTRS_PER_TAG} in {part}"
                            )));
                        }
                        if attr_name == b"xmlns" || attr_name.starts_with(b"xmlns:") {
                            tag_ns_count += 1;
                            if active_ns.saturating_add(tag_ns_count) > MAX_XML_ACTIVE_NS {
                                return Err(JadawelError::SecurityLimit(format!(
                                    "XML active namespace declarations exceeded {MAX_XML_ACTIVE_NS} in {part}"
                                )));
                            }
                        }
                        while j < len && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < len && (bytes[j] == b'"' || bytes[j] == b'\'') {
                            let quote = bytes[j];
                            j += 1;
                            while j < len && bytes[j] != quote {
                                j += 1;
                            }
                            if j < len {
                                j += 1;
                            }
                        }
                    } else if j < len && (bytes[j] == b'"' || bytes[j] == b'\'') {
                        let quote = bytes[j];
                        j += 1;
                        while j < len && bytes[j] != quote {
                            j += 1;
                        }
                        if j < len {
                            j += 1;
                        }
                    } else if j == name_start {
                        j += 1;
                    }
                }

                let self_closing = j > i + 1 && j < len && bytes[j - 1] == b'/';
                if !self_closing {
                    depth += 1;
                    if depth > max_depth {
                        return Err(JadawelError::SecurityLimit(format!(
                            "XML nesting depth exceeded {max_depth} in {part}"
                        )));
                    }
                    active_ns = active_ns.saturating_add(tag_ns_count);
                    ns_stack.push(tag_ns_count);
                }
                i = (j + 1).min(len);
            }
        }
    }
    Ok(())
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

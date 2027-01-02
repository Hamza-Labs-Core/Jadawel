// SPDX-License-Identifier: MPL-2.0
//! Deterministic OOXML `.xlsx` serializer and RFC 4180 `.csv`/`.tsv` exporter.

pub(crate) mod excel_format;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
#[cfg(not(target_arch = "wasm32"))]
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Write};
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

use crate::error::{JadawelError, Result};
use crate::excel_kind::ExcelKind;
use crate::formula::excel_names::{to_file, OwnFunctions};
use crate::model::{
    BorderLineStyle, CellError, CellValue, Color, HorizontalAlign, VerticalAlign, Workbook,
    MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use crate::security::SecurityLimits;
use crate::table::{
    column_key, column_text, unique_column_name_against, validate_table_name, DxfStyle,
    OpaqueTablePart, TableAutoFilter, TableColumn, TableRawPart,
};
use crate::table_xml::{
    patch_table_xml, raw_table_has_invalid_dxf_id, rewrite_structured_refs_in_formula,
    StructuredRefRewrite,
};

const SS_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CT_NS: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const WORKBOOK_REL_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
const WORKSHEET_REL_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
const STYLES_REL_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles";
const METADATA_REL_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sheetMetadata";
/// What `cm="1"` on a cell means: its formula fills as many cells as it needs. Excel
/// writes the same. Without it, Excel would show a fixed array formula in braces.
const SPILL_METADATA: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<metadata xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:xda="http://schemas.microsoft.com/office/spreadsheetml/2017/dynamicarray"><metadataTypes count="1"><metadataType name="XLDAPR" minSupportedVersion="120000" copy="1" pasteAll="1" pasteValues="1" merge="1" splitFirst="1" rowColShift="1" clearFormats="1" clearComments="1" assign="1" coerce="1" cellMeta="1"/></metadataTypes><futureMetadata name="XLDAPR" count="1"><bk><extLst><ext uri="{bdbb8cdc-fa1e-496e-a857-3c3f30c029c3}"><xda:dynamicArrayProperties fDynamic="1" fCollapsed="0"/></ext></extLst></bk></futureMetadata><cellMetadata count="1"><bk><rc t="1" v="0"/></bk></cellMetadata></metadata>"#;
const SST_REL_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings";
const TABLE_REL_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/table";

/// The names of these tables, in lower case, that formulas of a workbook can have without
/// brackets. A defined name goes before a table.
pub(crate) fn bare_table_names<'a>(
    wb: &Workbook,
    tables: impl Iterator<Item = &'a str>,
) -> HashSet<String> {
    let mut names: HashSet<String> = tables.map(str::to_lowercase).collect();
    for key in wb.defined_names.keys() {
        names.remove(&key.to_lowercase());
    }
    names
}

/// A formula of a cell or of a defined name as the file has it. `table_names` are those of
/// [`bare_table_names`], and `sheet` is where the formula is.
pub(crate) fn encode_formula<'a>(
    formula: &'a str,
    table_names: &HashSet<String>,
    sheet: Option<&crate::model::Sheet>,
    own: &OwnFunctions,
) -> Cow<'a, str> {
    let repaired = match excel_format::formula(formula) {
        Cow::Borrowed(same) => to_file(same, own),
        Cow::Owned(new) => to_file(&new, own).into_owned().into(),
    };
    if table_names.is_empty() {
        return repaired;
    }
    Cow::Owned(crate::table_xml::encode_table_references(
        &repaired,
        |ident| {
            let name = ident.to_lowercase();
            table_names.contains(&name)
                && !sheet.is_some_and(|s| s.local_names.keys().any(|k| k.to_lowercase() == name))
        },
    ))
}

/// Convert a 0-based column index (`0..16384`) into Excel A1 letters (`0 -> "A"`, `26 -> "AA"`).
pub fn col_index_to_letters(mut col: u32) -> String {
    let mut chars = Vec::new();
    loop {
        let rem = (col % 26) as u8;
        chars.push((b'A' + rem) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

/// What comes after the name of a defined name.
fn end_of_name(hidden: &std::collections::HashSet<String>, name: &str) -> &'static str {
    match hidden.contains(&name.to_lowercase()) {
        true => "\" hidden=\"1\">",
        false => "\">",
    }
}

/// The attributes of a row or column in an outline.
fn outline(level: u8, collapsed: bool) -> String {
    let mut attributes = String::new();
    if level > 0 {
        attributes = format!(" outlineLevel=\"{}\"", level.min(7));
    }
    if collapsed {
        attributes.push_str(" collapsed=\"1\"");
    }
    attributes
}

pub(crate) fn cell_ref_a1(row: u32, col: u32) -> String {
    format!("{}{}", col_index_to_letters(col), row + 1)
}

/// The error as Excel knows it. Excel refuses a file with an error of our own in it,
/// and works out the formula itself when it opens the file.
pub(crate) fn saved_error(error: CellError) -> &'static str {
    match error {
        CellError::Circular
        | CellError::Limit
        | CellError::Spill
        | CellError::Calc
        | CellError::Unknown => CellError::Value.as_str(),
        known => known.as_str(),
    }
}

/// A number as Excel reads it. It refuses a file with a very large or small one that is
/// written out digit by digit.
pub(crate) fn number(n: f64) -> String {
    if n != 0.0 && !(1e-7..1e21).contains(&n.abs()) {
        format!("{n:E}")
    } else {
        n.to_string()
    }
}

pub(crate) fn argb_hex(c: Color) -> String {
    format!("{:02X}{:02X}{:02X}{:02X}", c.a, c.r, c.g, c.b)
}

fn border_style_str(s: BorderLineStyle) -> Option<&'static str> {
    match s {
        BorderLineStyle::None => None,
        BorderLineStyle::Hair => Some("hair"),
        BorderLineStyle::Thin => Some("thin"),
        BorderLineStyle::Medium => Some("medium"),
        BorderLineStyle::Thick => Some("thick"),
        BorderLineStyle::Dashed => Some("dashed"),
        BorderLineStyle::Dotted => Some("dotted"),
        BorderLineStyle::Double => Some("double"),
        BorderLineStyle::MediumDashed => Some("mediumDashed"),
        BorderLineStyle::DashDot => Some("dashDot"),
        BorderLineStyle::DashDotDot => Some("dashDotDot"),
        BorderLineStyle::MediumDashDot => Some("mediumDashDot"),
        BorderLineStyle::MediumDashDotDot => Some("mediumDashDotDot"),
        BorderLineStyle::SlantDashDot => Some("slantDashDot"),
    }
}

/// Serialize `wb` into a valid, self-contained OOXML `.xlsx` ZIP package.
pub fn write_xlsx(wb: &Workbook) -> Result<Vec<u8>> {
    write_excel(wb, ExcelKind::Xlsx)
}

/// Serialize `wb` into an Excel file of this kind. Macros of the opened file stay as they
/// are if the new file may have them. They are never run or read.
#[tracing::instrument(skip_all, fields(sheets = wb.sheets.len(), format = kind.extension()))]
pub fn write_excel(wb: &Workbook, kind: ExcelKind) -> Result<Vec<u8>> {
    let rebuilt = rebuild(wb, kind, Budget::for_limits(&wb.limits))?;
    let saved = crate::keep::save(wb, kind, rebuilt)?;
    let saved = crate::keep::attach(wb, saved)?;
    let out = if crate::keep::is_opened(wb, &saved) {
        saved
    } else {
        crate::keep::add_results(wb, saved)
    };
    tracing::info!(
        format = kind.extension(),
        sheets = wb.sheets.len(),
        bytes = out.len(),
        "serialized Excel workbook"
    );
    Ok(out)
}

/// How large a new file may become, checked before anything is written.
#[derive(Clone, Copy)]
pub(crate) struct Budget {
    part_bytes: usize,
    total_bytes: usize,
    /// XML nodes of one part, in whole millions.
    nodes: usize,
}

impl Budget {
    /// What opens again with these limits, half of the bytes together. With the default ones
    /// that is 32 MiB for a part, 64 MiB together and 2M nodes.
    fn for_limits(limits: &SecurityLimits) -> Self {
        let bytes = |count: u64| usize::try_from(count).unwrap_or(usize::MAX);
        Self {
            part_bytes: bytes(limits.max_entry_uncompressed_bytes),
            total_bytes: bytes(limits.max_total_uncompressed_bytes / 2),
            nodes: limits.max_streamed_nodes,
        }
    }

    /// For a copy of unsaved work, which [`crate::recovery::open`] reads with limits to match.
    pub(crate) const COPY: Self = Self {
        part_bytes: 1 << 30,
        total_bytes: 1 << 30,
        nodes: 64_000_000,
    };
}

/// A new file with everything the model holds and nothing else.
pub(crate) fn rebuild(wb: &Workbook, kind: ExcelKind, budget: Budget) -> Result<Vec<u8>> {
    let converted = crate::chart_edit::worksheet_pictures::from_ods(wb)?;
    let wb = converted.as_ref().unwrap_or(wb);
    if !wb.truncation_warnings.is_empty() || wb.sheets.iter().any(|s| s.truncated) {
        return Err(JadawelError::SecurityLimit(
            "refusing to serialize truncated workbook".to_string(),
        ));
    }
    if wb.sheets.is_empty() {
        return Err(JadawelError::MalformedContent(
            "workbook must contain at least one sheet".to_string(),
        ));
    }

    // 1. Streaming budget writer into ZIP (enforces the budget BEFORE writing).
    struct Written {
        bytes: usize,
        budget: Budget,
    }

    struct BudgetZipWriter<'a> {
        zip: &'a mut ZipWriter<Cursor<Vec<u8>>>,
        part_written: usize,
        part_nodes: usize,
        total_written: &'a mut Written,
    }
    impl<'a> BudgetZipWriter<'a> {
        fn new(zip: &'a mut ZipWriter<Cursor<Vec<u8>>>, total_written: &'a mut Written) -> Self {
            Self {
                zip,
                part_written: 0,
                part_nodes: 0,
                total_written,
            }
        }
        fn effects(&mut self, f: &crate::model::FontStyle) -> Result<()> {
            use crate::model::{ScriptPosition, Underline};
            let e = &f.effects;
            for (key, on) in [
                ("outline", e.outline),
                ("shadow", e.shadow),
                ("condense", e.condense),
                ("extend", e.extend),
            ] {
                if on {
                    self.charge_nodes(1)?;
                    self.push_str(&format!("<{key}/>"))?;
                }
            }
            if f.underline {
                self.push_str(match e.underline {
                    Underline::Single => "<u/>",
                    Underline::Double => r#"<u val="double"/>"#,
                    Underline::SingleAccounting => r#"<u val="singleAccounting"/>"#,
                    Underline::DoubleAccounting => r#"<u val="doubleAccounting"/>"#,
                })?;
            }
            if e.position != ScriptPosition::Baseline {
                self.charge_nodes(1)?;
                self.push_str(if e.position == ScriptPosition::Superscript {
                    r#"<vertAlign val="superscript"/>"#
                } else {
                    r#"<vertAlign val="subscript"/>"#
                })?;
            }
            Ok(())
        }
        fn font_hints(&mut self, e: &crate::model::FontEffects) -> Result<()> {
            for (key, value) in [("family", e.family_class), ("charset", e.charset)] {
                if let Some(v) = value {
                    self.charge_nodes(1)?;
                    self.push_str(&format!(r#"<{key} val="{v}"/>"#))?;
                }
            }
            if let Some(s) = &e.scheme {
                self.charge_nodes(1)?;
                self.push_str("<scheme val=\"")?;
                self.write_escaped_attr(s)?;
                self.push_str("\"/>")?;
            }
            Ok(())
        }
        fn charge_nodes(&mut self, count: usize) -> Result<()> {
            let next_nodes = self.part_nodes.saturating_add(count);
            if next_nodes > self.total_written.budget.nodes {
                return Err(JadawelError::SecurityLimit(format!(
                    "serialized XML part exceeds {},000,000 reader node limit",
                    self.total_written.budget.nodes / 1_000_000
                )));
            }
            self.part_nodes = next_nodes;
            Ok(())
        }
        fn write_bytes(&mut self, data: &[u8]) -> Result<()> {
            let next_part = self.part_written.saturating_add(data.len());
            let next_total = self.total_written.bytes.saturating_add(data.len());
            let budget = self.total_written.budget;
            if next_part > budget.part_bytes || next_total > budget.total_bytes {
                tracing::warn!(
                    next_part,
                    next_total,
                    most_part = budget.part_bytes,
                    most_total = budget.total_bytes,
                    "a new file would be too large to open again"
                );
                return Err(JadawelError::SecurityLimit(format!(
                    "serialized workbook exceeds {} MiB part or {} MiB expanded budget",
                    budget.part_bytes >> 20,
                    budget.total_bytes >> 20
                )));
            }
            self.zip.write_all(data)?;
            self.part_written = next_part;
            self.total_written.bytes = next_total;
            Ok(())
        }
        fn push_str(&mut self, s: &str) -> Result<()> {
            self.write_bytes(s.as_bytes())
        }
        fn write_escaped_text(&mut self, text: &str) -> Result<()> {
            let mut buf = String::with_capacity(text.len().min(4096));
            for ch in text.chars() {
                match ch {
                    '&' => buf.push_str("&amp;"),
                    '<' => buf.push_str("&lt;"),
                    '>' => buf.push_str("&gt;"),
                    '\t' | '\n' | '\r' => buf.push(ch),
                    c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
                    c => buf.push(c),
                }
                if buf.len() >= 4096 {
                    self.push_str(&buf)?;
                    buf.clear();
                }
            }
            if !buf.is_empty() {
                self.push_str(&buf)?;
            }
            Ok(())
        }
        /// The text of a cell.
        fn write_cell_text(&mut self, text: &str) -> Result<()> {
            self.write_escaped_text(&crate::xml_text::to_file(text))
        }
        fn write_protection(&mut self, tag: &str, attrs: &[(String, String)]) -> Result<()> {
            self.charge_nodes(1)?;
            self.push_str(tag)?;
            for (key, value) in attrs {
                self.push_str(&format!(" {key}=\""))?;
                self.write_escaped_attr(value)?;
                self.push_str("\"")?;
            }
            self.push_str("/>")
        }

        fn write_namespaces(&mut self, raw: &crate::filter::PreservedRule) -> Result<()> {
            for (prefix, uri) in raw.namespaces.iter() {
                self.push_str(&format!(" xmlns:{prefix}=\""))?;
                self.write_escaped_attr(uri)?;
                self.push_str("\"")?;
            }
            Ok(())
        }
        fn attributes(&mut self, attrs: &crate::sheet_view::Attributes) -> Result<()> {
            for (name, value) in attrs {
                self.push_str(&format!(" {name}=\""))?;
                self.write_escaped_attr(value)?;
                self.push_str("\"")?;
            }
            Ok(())
        }
        fn write_escaped_attr(&mut self, text: &str) -> Result<()> {
            let mut buf = String::with_capacity(text.len().min(4096));
            for ch in text.chars() {
                match ch {
                    '&' => buf.push_str("&amp;"),
                    '<' => buf.push_str("&lt;"),
                    '>' => buf.push_str("&gt;"),
                    '"' => buf.push_str("&quot;"),
                    '\'' => buf.push_str("&apos;"),
                    '\t' | '\n' | '\r' => buf.push(' '),
                    c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
                    c => buf.push(c),
                }
                if buf.len() >= 4096 {
                    self.push_str(&buf)?;
                    buf.clear();
                }
            }
            if !buf.is_empty() {
                self.push_str(&buf)?;
            }
            Ok(())
        }
    }

    // Validate all sheet names before writing any archive entries.
    let mut seen_sheet_names: HashSet<String> = HashSet::new();
    for sheet in &wb.sheets {
        let trimmed = sheet.name.trim();
        if trimmed.is_empty()
            || trimmed.chars().count() > 31
            || trimmed.starts_with('\'')
            || trimmed.ends_with('\'')
            || trimmed
                .chars()
                .any(|c| matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':') || c.is_control())
            || !seen_sheet_names.insert(trimmed.to_lowercase())
        {
            return Err(JadawelError::MalformedContent(
                "invalid or duplicate worksheet name".to_string(),
            ));
        }
    }

    // Prepare normalized table definitions across all sheets so table IDs, names,
    // display names, column IDs/names, and header cell strings satisfy Excel's invariants,
    // while preserving existing table part paths (`xl/tables/table77.xml`) and worksheet
    // relationship IDs (`rId98`) whenever they do not collide.
    let is_valid_preserved_table_path = |raw: &str| -> bool {
        let p = raw.trim_start_matches('/');
        if p.is_empty()
            || p.contains("..")
            || p.contains('\\')
            || !p.to_ascii_lowercase().starts_with("xl/tables/")
            || !p.to_ascii_lowercase().ends_with(".xml")
        {
            return false;
        }
        let rest = &p["xl/tables/".len()..];
        !rest.is_empty() && !rest.contains('/')
    };
    let is_valid_preserved_rel_id = |rid: &str| -> bool {
        !rid.is_empty()
            && rid.len() <= 64
            && rid
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && rid
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    };
    let table_rels_path_for = |part_path: &str| -> String {
        let (dir, file) = part_path.rsplit_once('/').unwrap_or(("", part_path));
        if dir.is_empty() {
            format!("_rels/{file}.rels")
        } else {
            format!("{dir}/_rels/{file}.rels")
        }
    };
    let default_rel_target_for = |part_path: &str| -> String {
        if let Some(rest) = part_path.strip_prefix("xl/") {
            format!("../{rest}")
        } else {
            format!("/{part_path}")
        }
    };

    struct PreparedTable {
        source_idx: usize,
        part_path: String,
        rel_id: String,
        rel_target: String,
        id: u32,
        name: String,
        display_name: String,
        range: crate::model::MergedRange,
        header_row: bool,
        total_row: bool,
        totals_row_shown: bool,
        banded_rows: bool,
        banded_columns: bool,
        first_column: bool,
        last_column: bool,
        style_id: Option<String>,
        columns: Vec<TableColumn>,
        autofilter: Option<TableAutoFilter>,
        sort_state_xml: Option<String>,
        header_row_dxf_id: Option<usize>,
        data_dxf_id: Option<usize>,
        totals_row_dxf_id: Option<usize>,
        table_border_dxf_id: Option<usize>,
        header_row_border_dxf_id: Option<usize>,
        totals_row_border_dxf_id: Option<usize>,
        raw_part: Option<TableRawPart>,
        strip_uids: bool,
        exact_unmodified: bool,
    }
    struct PreparedOpaqueTable {
        part_path: String,
        rel_id: String,
        rel_target: String,
        part: OpaqueTablePart,
    }

    // Reserve existing valid table paths across all sheets so newly created or cloned tables
    // never collide with an untouched table's preserved part name (e.g. `xl/tables/table77.xml`).
    // The opened file may have tables that no sheet has.
    let mut reserved_table_paths: HashSet<String> = wb
        .source
        .iter()
        .flat_map(|source| source.part_names())
        .filter(|path| path.starts_with("xl/tables/"))
        .cloned()
        .collect();
    for s in &wb.sheets {
        for tbl in &s.tables {
            if let Some(raw) = &tbl.raw_part {
                reserved_table_paths.extend(
                    raw.related_parts
                        .iter()
                        .map(|(path, _)| path.trim_start_matches('/').to_ascii_lowercase()),
                );
            }
            if let Some(p) = tbl.raw_part.as_ref().and_then(|rp| rp.part_path.as_ref()) {
                let norm = p.trim_start_matches('/');
                if is_valid_preserved_table_path(norm) {
                    reserved_table_paths.insert(norm.to_ascii_lowercase());
                }
            }
        }
        for op in &s.opaque_tables {
            if let Some(ref p) = op.part_path {
                let norm = p.trim_start_matches('/');
                if is_valid_preserved_table_path(norm) {
                    reserved_table_paths.insert(norm.to_ascii_lowercase());
                }
            }
        }
    }
    let mut claimed_table_paths: HashSet<String> = HashSet::new();
    let mut all_table_part_paths: Vec<String> = Vec::new();
    let mut all_table_rels_paths: HashSet<String> = HashSet::new();
    let mut next_part_num: usize = 1;
    let mut alloc_fresh_table_path =
        |claimed: &mut HashSet<String>, reserved: &HashSet<String>| -> String {
            loop {
                let cand = format!("xl/tables/table{next_part_num}.xml");
                next_part_num = next_part_num.saturating_add(1);
                let lower = cand.to_ascii_lowercase();
                if !claimed.contains(&lower) && !reserved.contains(&lower) {
                    claimed.insert(lower);
                    return cand;
                }
            }
        };

    let mut prepared_tables_by_sheet: Vec<Vec<PreparedTable>> = Vec::with_capacity(wb.sheets.len());
    let mut prepared_opaque_by_sheet: Vec<Vec<PreparedOpaqueTable>> =
        Vec::with_capacity(wb.sheets.len());
    let mut sheet_table_renames: Vec<Vec<(String, String)>> = Vec::with_capacity(wb.sheets.len());
    let mut used_table_ids: HashSet<u32> = HashSet::new();
    // A sheet-local defined name may shadow a table without renaming the table.
    let mut used_table_names: HashSet<String> = HashSet::new();
    let mut next_table_id: u32 = 1;
    let mut next_table_name_num: u32 = 1;

    for sheet in &wb.sheets {
        let mut reserved_sheet_rids: HashSet<String> = HashSet::new();
        for tbl in &sheet.tables {
            if let Some(rid) = tbl.raw_part.as_ref().and_then(|rp| rp.rel_id.as_ref()) {
                if is_valid_preserved_rel_id(rid) {
                    reserved_sheet_rids.insert(rid.to_ascii_lowercase());
                }
            }
        }
        for op in &sheet.opaque_tables {
            if let Some(ref rid) = op.rel_id {
                if is_valid_preserved_rel_id(rid) {
                    reserved_sheet_rids.insert(rid.to_ascii_lowercase());
                }
            }
        }
        let mut claimed_sheet_rids: HashSet<String> = HashSet::new();
        let mut next_sheet_rid: usize = 1;
        let mut alloc_rel_id = |preferred: Option<&str>, allow_reuse: bool| -> String {
            if allow_reuse {
                if let Some(rid) = preferred {
                    if is_valid_preserved_rel_id(rid)
                        && claimed_sheet_rids.insert(rid.to_ascii_lowercase())
                    {
                        return rid.to_string();
                    }
                }
            }
            loop {
                let cand = format!("rId{next_sheet_rid}");
                next_sheet_rid = next_sheet_rid.saturating_add(1);
                let lower = cand.to_ascii_lowercase();
                if !claimed_sheet_rids.contains(&lower) && !reserved_sheet_rids.contains(&lower) {
                    claimed_sheet_rids.insert(lower);
                    return cand;
                }
            }
        };

        let mut sheet_tables = Vec::with_capacity(sheet.tables.len());
        let mut renames_for_sheet: Vec<(String, String)> = Vec::new();
        for (source_idx, tbl) in sheet.tables.iter().enumerate() {
            let range = crate::model::MergedRange::clamped(
                tbl.range.start_row,
                tbl.range.start_col,
                tbl.range.end_row,
                tbl.range.end_col,
            );
            let width = range
                .end_col
                .saturating_sub(range.start_col)
                .saturating_add(1) as usize;
            let id = if tbl.id >= 1 && used_table_ids.insert(tbl.id) {
                tbl.id
            } else {
                while used_table_ids.contains(&next_table_id) {
                    next_table_id = next_table_id.saturating_add(1);
                }
                let assigned = next_table_id;
                used_table_ids.insert(assigned);
                next_table_id = next_table_id.saturating_add(1);
                assigned
            };

            let raw_display = if !tbl.display_name.trim().is_empty() {
                tbl.display_name.trim()
            } else {
                tbl.name.trim()
            };
            let mut strip_uids = false;
            let (name, display_name) = if let Ok(valid_disp) = validate_table_name(raw_display) {
                if !used_table_names.contains(&valid_disp.to_lowercase()) {
                    used_table_names.insert(valid_disp.to_lowercase());
                    let nm = match validate_table_name(tbl.name.trim()) {
                        Ok(valid_name)
                            if valid_name.to_lowercase() == valid_disp.to_lowercase()
                                || used_table_names.insert(valid_name.to_lowercase()) =>
                        {
                            valid_name
                        }
                        _ => valid_disp.clone(),
                    };
                    (nm, valid_disp)
                } else {
                    // Excel-style copy suffix (`Sales` -> `Sales2`, `Sales3`, ...) when a sheet
                    // or table was duplicated directly in the workbook model.
                    let mut n = 2u32;
                    let cand = loop {
                        let c = format!("{valid_disp}{n}");
                        n = n.saturating_add(1);
                        if !used_table_names.contains(&c.to_lowercase())
                            && validate_table_name(&c).is_ok()
                        {
                            break c;
                        }
                        if n > 10_000 {
                            let fallback = loop {
                                let fc = format!("Table{next_table_name_num}");
                                next_table_name_num = next_table_name_num.saturating_add(1);
                                if !used_table_names.contains(&fc.to_lowercase()) {
                                    break fc;
                                }
                            };
                            break fallback;
                        }
                    };
                    used_table_names.insert(cand.to_lowercase());
                    strip_uids = true;
                    renames_for_sheet.push((valid_disp.clone(), cand.clone()));
                    let trimmed_internal = tbl.name.trim();
                    if !trimmed_internal.is_empty()
                        && !trimmed_internal.eq_ignore_ascii_case(&valid_disp)
                    {
                        renames_for_sheet.push((trimmed_internal.to_string(), cand.clone()));
                    }
                    (cand.clone(), cand)
                }
            } else {
                let cand = loop {
                    let c = format!("Table{next_table_name_num}");
                    next_table_name_num = next_table_name_num.saturating_add(1);
                    if !used_table_names.contains(&c.to_lowercase()) {
                        break c;
                    }
                };
                used_table_names.insert(cand.to_lowercase());
                (cand.clone(), cand)
            };

            let mut cols: Vec<TableColumn> = Vec::with_capacity(width);
            let mut used_col_ids: HashSet<u32> = HashSet::new();
            let mut used_col_names: HashSet<String> = HashSet::new();
            let mut next_cid = 1u32;
            for i in 0..width {
                let existing = tbl.columns.get(i);
                let cid = match existing.map(|c| c.id) {
                    Some(id_val) if id_val >= 1 && used_col_ids.insert(id_val) => id_val,
                    _ => {
                        while used_col_ids.contains(&next_cid) {
                            next_cid = next_cid.saturating_add(1);
                        }
                        let a = next_cid;
                        used_col_ids.insert(a);
                        next_cid = next_cid.saturating_add(1);
                        a
                    }
                };
                // Prefer existing column name (preserving spaces verbatim); when header_row is
                // true and column name is empty, read header cell text; ensure unique names.
                let preferred = existing
                    .map(|c| c.name.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from)
                    .or_else(|| {
                        if tbl.header_row {
                            let c_idx = range.start_col.saturating_add(i as u32);
                            let txt = sheet.formatted_cell_text(range.start_row, c_idx, wb);
                            (!txt.trim().is_empty())
                                .then(|| crate::xml_text::to_column(&txt).into_owned())
                        } else {
                            None
                        }
                    });
                let col_name = unique_column_name_against(preferred.as_deref(), &used_col_names);
                used_col_names.insert(column_key(&col_name));
                let mut col = existing
                    .cloned()
                    .unwrap_or_else(|| TableColumn::new(cid, col_name.clone()));
                col.id = cid;
                col.name = col_name;
                cols.push(col);
            }

            let eff_total_row =
                tbl.total_row && !(tbl.header_row && range.start_row == range.end_row);
            let exact_unmodified = !tbl.dirty
                && !strip_uids
                && tbl.raw_part.is_some()
                && id == tbl.id
                && name == tbl.name
                && display_name == tbl.display_name
                && range == tbl.range
                && eff_total_row == tbl.total_row
                && cols == tbl.columns;

            let preferred_path = tbl
                .raw_part
                .as_ref()
                .and_then(|rp| rp.part_path.as_deref())
                .map(|p| p.trim_start_matches('/'));
            let (part_path, kept_orig_path) = if !strip_uids {
                if let Some(p) = preferred_path {
                    if is_valid_preserved_table_path(p)
                        && claimed_table_paths.insert(p.to_ascii_lowercase())
                    {
                        (p.to_string(), true)
                    } else {
                        (
                            alloc_fresh_table_path(&mut claimed_table_paths, &reserved_table_paths),
                            false,
                        )
                    }
                } else {
                    (
                        alloc_fresh_table_path(&mut claimed_table_paths, &reserved_table_paths),
                        false,
                    )
                }
            } else {
                (
                    alloc_fresh_table_path(&mut claimed_table_paths, &reserved_table_paths),
                    false,
                )
            };
            let rel_id = alloc_rel_id(
                tbl.raw_part.as_ref().and_then(|rp| rp.rel_id.as_deref()),
                !strip_uids,
            );
            let rel_target = if kept_orig_path {
                tbl.raw_part
                    .as_ref()
                    .and_then(|rp| rp.rel_target.clone())
                    .filter(|t| !t.is_empty() && !t.contains('\\'))
                    .unwrap_or_else(|| default_rel_target_for(&part_path))
            } else {
                default_rel_target_for(&part_path)
            };
            all_table_part_paths.push(part_path.clone());
            all_table_rels_paths.insert(table_rels_path_for(&part_path).to_ascii_lowercase());

            sheet_tables.push(PreparedTable {
                source_idx,
                part_path,
                rel_id,
                rel_target,
                id,
                name,
                display_name,
                range,
                header_row: tbl.header_row,
                total_row: eff_total_row,
                totals_row_shown: tbl.totals_row_shown,
                banded_rows: tbl.banded_rows,
                banded_columns: tbl.banded_columns,
                first_column: tbl.first_column,
                last_column: tbl.last_column,
                style_id: tbl.style_id.clone(),
                columns: cols,
                autofilter: tbl.autofilter.clone(),
                sort_state_xml: tbl.sort_state_xml.clone(),
                header_row_dxf_id: tbl.header_row_dxf_id,
                data_dxf_id: tbl.data_dxf_id,
                totals_row_dxf_id: tbl.totals_row_dxf_id,
                table_border_dxf_id: tbl.table_border_dxf_id,
                header_row_border_dxf_id: tbl.header_row_border_dxf_id,
                totals_row_border_dxf_id: tbl.totals_row_border_dxf_id,
                raw_part: tbl.raw_part.clone(),
                strip_uids,
                exact_unmodified,
            });
        }
        // If duplicate table names on this sheet were auto-renamed (e.g. direct sheet clone),
        // also rewrite structured references in this sheet's table column formulas.
        if !renames_for_sheet.is_empty() {
            for pt in &mut sheet_tables {
                for col in &mut pt.columns {
                    for (old_t, new_t) in &renames_for_sheet {
                        let act = StructuredRefRewrite::RenameTable {
                            old_table: old_t,
                            new_table: new_t,
                        };
                        if let Some(ref f) = col.calculated_column_formula {
                            let updated = rewrite_structured_refs_in_formula(f, &act);
                            if updated != *f {
                                col.calculated_column_formula = Some(updated);
                                pt.exact_unmodified = false;
                            }
                        }
                        if let Some(ref f) = col.totals_row_formula {
                            let updated = rewrite_structured_refs_in_formula(f, &act);
                            if updated != *f {
                                col.totals_row_formula = Some(updated);
                                pt.exact_unmodified = false;
                            }
                        }
                    }
                }
            }
        }
        let mut sheet_opaque = Vec::with_capacity(sheet.opaque_tables.len());
        for op in &sheet.opaque_tables {
            let preferred_path = op.part_path.as_deref().map(|p| p.trim_start_matches('/'));
            let (part_path, kept_orig_path) = if let Some(p) = preferred_path {
                if is_valid_preserved_table_path(p)
                    && claimed_table_paths.insert(p.to_ascii_lowercase())
                {
                    (p.to_string(), true)
                } else {
                    (
                        alloc_fresh_table_path(&mut claimed_table_paths, &reserved_table_paths),
                        false,
                    )
                }
            } else {
                (
                    alloc_fresh_table_path(&mut claimed_table_paths, &reserved_table_paths),
                    false,
                )
            };
            let rel_id = alloc_rel_id(op.rel_id.as_deref(), true);
            let rel_target = if kept_orig_path {
                op.rel_target
                    .clone()
                    .filter(|t| !t.is_empty() && !t.contains('\\'))
                    .unwrap_or_else(|| default_rel_target_for(&part_path))
            } else {
                default_rel_target_for(&part_path)
            };
            all_table_part_paths.push(part_path.clone());
            all_table_rels_paths.insert(table_rels_path_for(&part_path).to_ascii_lowercase());
            sheet_opaque.push(PreparedOpaqueTable {
                part_path,
                rel_id,
                rel_target,
                part: op.clone(),
            });
        }
        prepared_tables_by_sheet.push(sheet_tables);
        prepared_opaque_by_sheet.push(sheet_opaque);
        sheet_table_renames.push(renames_for_sheet);
    }

    // 2. Deduplicated Shared Strings Table. It shares the texts of the cells.
    enum SstEntry {
        Plain(Arc<str>),
        Rich(Arc<[crate::model::RichTextRun]>),
    }
    #[derive(Hash, PartialEq, Eq)]
    struct RichFontKey {
        family: Arc<str>,
        size_bits: u32,
        bold: bool,
        italic: bool,
        underline: bool,
        effects: crate::model::FontEffects,
        strikethrough: bool,
        color: Option<(u8, u8, u8, u8)>,
    }
    #[derive(Hash, PartialEq, Eq)]
    struct RichRunKey {
        text: Arc<str>,
        font: Option<RichFontKey>,
    }
    struct SstBuilder {
        entries: Vec<SstEntry>,
        plain_map: HashMap<Arc<str>, usize>,
        rich_ptr_map: HashMap<(usize, usize), usize>,
        rich_key_map: HashMap<Vec<RichRunKey>, usize>,
        total_count: usize,
        estimated_xml_bytes: usize,
        most_bytes: usize,
    }
    impl SstBuilder {
        fn new(most_bytes: usize) -> Self {
            Self {
                entries: Vec::new(),
                plain_map: HashMap::new(),
                rich_ptr_map: HashMap::new(),
                rich_key_map: HashMap::new(),
                total_count: 0,
                estimated_xml_bytes: 256,
                most_bytes,
            }
        }
        fn intern_str(&mut self, text: &Arc<str>) -> Result<usize> {
            self.total_count = self.total_count.saturating_add(1);
            if let Some(&idx) = self.plain_map.get(text) {
                return Ok(idx);
            }
            let added = 40usize.saturating_add(text.len());
            self.estimated_xml_bytes = self.estimated_xml_bytes.saturating_add(added);
            if self.estimated_xml_bytes > self.most_bytes {
                return Err(JadawelError::SecurityLimit(format!(
                    "serialized sharedStrings.xml exceeds {} MiB budget",
                    self.most_bytes >> 20
                )));
            }
            let idx = self.entries.len();
            self.entries.push(SstEntry::Plain(Arc::clone(text)));
            self.plain_map.insert(Arc::clone(text), idx);
            Ok(idx)
        }
        fn intern_rich(&mut self, runs: &Arc<[crate::model::RichTextRun]>) -> Result<usize> {
            self.total_count = self.total_count.saturating_add(1);
            let ptr_key = (runs.as_ptr() as usize, runs.len());
            if let Some(&idx) = self.rich_ptr_map.get(&ptr_key) {
                return Ok(idx);
            }
            // Enforce byte budget (including font-family payloads) BEFORE allocating run-key vector.
            let added = 16usize.saturating_add(
                runs.iter()
                    .map(|rr| {
                        48usize.saturating_add(rr.text.len()).saturating_add(
                            rr.font
                                .as_ref()
                                .map_or(0, |f| 32usize.saturating_add(f.family.len())),
                        )
                    })
                    .fold(0usize, usize::saturating_add),
            );
            if self.estimated_xml_bytes.saturating_add(added) > self.most_bytes {
                return Err(JadawelError::SecurityLimit(format!(
                    "serialized sharedStrings.xml exceeds {} MiB budget",
                    self.most_bytes >> 20
                )));
            }
            let key: Vec<RichRunKey> = runs
                .iter()
                .map(|rr| RichRunKey {
                    text: Arc::clone(&rr.text),
                    font: rr.font.as_ref().map(|f| RichFontKey {
                        family: Arc::clone(&f.family),
                        size_bits: if f.size_pt.is_finite() && f.size_pt > 0.0 {
                            (f.size_pt * 10.0).round() as u32
                        } else {
                            0
                        },
                        bold: f.bold,
                        italic: f.italic,
                        underline: f.underline,
                        effects: f.effects.clone(),
                        strikethrough: f.strikethrough,
                        color: f.color.map(|c| (c.a, c.r, c.g, c.b)),
                    }),
                })
                .collect();
            if let Some(&idx) = self.rich_key_map.get(&key) {
                self.rich_ptr_map.insert(ptr_key, idx);
                return Ok(idx);
            }
            self.estimated_xml_bytes = self.estimated_xml_bytes.saturating_add(added);
            let idx = self.entries.len();
            self.entries.push(SstEntry::Rich(Arc::clone(runs)));
            self.rich_ptr_map.insert(ptr_key, idx);
            self.rich_key_map.insert(key, idx);
            Ok(idx)
        }
    }
    // Collect header cell text overrides so Excel always sees header cells matching `<tableColumn name="..."/>`.
    let header_overrides: Vec<BTreeMap<(u32, u32), Cow<'_, str>>> = wb
        .sheets
        .iter()
        .zip(&prepared_tables_by_sheet)
        .map(|(sheet, tables)| {
            let mut texts = BTreeMap::new();
            for tbl in tables.iter().filter(|tbl| tbl.header_row) {
                for (i, col) in tbl.columns.iter().enumerate() {
                    let r = tbl.range.start_row;
                    let c = tbl.range.start_col.saturating_add(i as u32);
                    let name = column_text(&col.name);
                    let already_matches = sheet.get_cell(r, c).is_some_and(|cell| {
                        cell.formula.is_none()
                            && match &cell.value {
                                CellValue::Text(text) => **text == *name,
                                // The same text with its fonts.
                                value @ CellValue::RichText(_) => value.to_plain_string() == *name,
                                _ => false,
                            }
                    });
                    if !already_matches {
                        texts.insert((r, c), name);
                    }
                }
            }
            texts
        })
        .collect();
    let mut sst = SstBuilder::new(budget.part_bytes);

    let formats: Vec<_> = wb
        .styles
        .iter()
        .chain(wb.named_styles.iter().map(|n| &n.style))
        .collect();
    let theme = wb.theme_part();
    // 3. Resolve custom number formats (consulting both inline `style.num_fmt_code` and `wb.number_formats`)
    //    using checked ID allocation starting at 164 (never loops infinitely even if `u32::MAX` is used).
    let mut custom_fmts: Vec<(u32, String)> = Vec::new();
    let mut used_ids: HashSet<u32> = wb
        .number_formats
        .keys()
        .copied()
        .filter(|&id| id >= 164)
        .collect();
    for st in &formats {
        if st.num_fmt_id >= 164 {
            used_ids.insert(st.num_fmt_id);
        }
    }
    let mut next_custom_fmt_id: u32 = 164;
    let mut alloc_custom_id = |used: &mut HashSet<u32>| -> Result<u32> {
        loop {
            if !used.contains(&next_custom_fmt_id) {
                let assigned = next_custom_fmt_id;
                used.insert(assigned);
                next_custom_fmt_id = next_custom_fmt_id.saturating_add(1);
                return Ok(assigned);
            }
            next_custom_fmt_id = next_custom_fmt_id.checked_add(1).ok_or_else(|| {
                JadawelError::SecurityLimit("custom number format ID space exhausted".to_string())
            })?;
        }
    };
    let mut style_num_fmt_ids: Vec<u32> = Vec::with_capacity(formats.len());
    for style in &formats {
        let resolved_code = style
            .num_fmt_code
            .as_deref()
            .or_else(|| wb.number_formats.get(&style.num_fmt_id).map(AsRef::as_ref));
        if let Some(code_str) = resolved_code {
            let id = if let Some(&(existing_id, _)) = custom_fmts
                .iter()
                .find(|(_, existing_code)| existing_code == code_str)
            {
                existing_id
            } else if style.num_fmt_id >= 164
                && !custom_fmts
                    .iter()
                    .any(|(existing_id, _)| *existing_id == style.num_fmt_id)
            {
                used_ids.insert(style.num_fmt_id);
                custom_fmts.push((style.num_fmt_id, code_str.to_string()));
                style.num_fmt_id
            } else {
                let assigned = alloc_custom_id(&mut used_ids)?;
                custom_fmts.push((assigned, code_str.to_string()));
                assigned
            };
            style_num_fmt_ids.push(id);
        } else {
            style_num_fmt_ids.push(style.num_fmt_id);
        }
    }

    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut zip = ZipWriter::new(Cursor::new(Vec::with_capacity(8192)));
    let mut total_uncompressed = Written { bytes: 0, budget };
    if let Some(xml) = &theme {
        zip.start_file(crate::styles::THEME, opts)
            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
        let mut w = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
        w.charge_nodes(xml.matches('<').count())?;
        w.push_str(xml)?;
    }
    let mut property_rels = String::new();
    let mut property_types = String::new();
    for (index, (path, content_type, rel)) in
        crate::parser::xlsx::PROPERTY_PARTS.into_iter().enumerate()
    {
        if let Some((_, xml)) = wb.properties.iter().find(|(p, _)| *p == path) {
            zip.start_file(path, opts)
                .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
            BudgetZipWriter::new(&mut zip, &mut total_uncompressed).push_str(xml)?;
            property_rels.push_str(&format!(
                r#"<Relationship Id="props{index}" Type="{rel}" Target="{path}"/>"#
            ));
            property_types.push_str(&format!(
                r#"<Override PartName="/{path}" ContentType="{content_type}"/>"#
            ));
        }
    }

    // Resolve `<dxfs>` and `<tableStyles>` indices before writing styles and tables so
    // table serialization knows the exact valid DXF index bound.
    let mut dxf_records: Vec<DxfStyle> = wb.dxf_styles.clone();
    let mut resolved_ts_dxf_ids: Vec<Vec<Option<usize>>> =
        Vec::with_capacity(wb.custom_table_styles.len());
    for ts in &wb.custom_table_styles {
        let mut ids = Vec::with_capacity(ts.elements.len());
        for el in &ts.elements {
            if el.style.is_empty() && el.dxf_id.is_none() {
                ids.push(None);
                continue;
            }
            if let Some(orig) = el.dxf_id {
                if dxf_records.get(orig).is_some_and(|d| d == &el.style) {
                    ids.push(Some(orig));
                    continue;
                }
            }
            if let Some(pos) = dxf_records.iter().position(|d| d == &el.style) {
                ids.push(Some(pos));
            } else {
                let pos = dxf_records.len();
                dxf_records.push(el.style.clone());
                ids.push(Some(pos));
            }
        }
        resolved_ts_dxf_ids.push(ids);
    }
    let dxf_count = dxf_records.len();

    // 4. Stream `xl/styles.xml` directly into ZIP under byte budget.
    {
        zip.start_file("xl/styles.xml", opts)
            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
        let mut w = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
        w.charge_nodes(2)?;
        w.push_str(&format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
             <styleSheet xmlns=\"{SS_NS}\">"
        ))?;
        if !custom_fmts.is_empty() {
            w.charge_nodes(1)?;
            w.push_str(&format!("<numFmts count=\"{}\">", custom_fmts.len()))?;
            for (id, code) in &custom_fmts {
                w.charge_nodes(1)?;
                w.push_str(&format!("<numFmt numFmtId=\"{id}\" formatCode=\""))?;
                w.write_escaped_attr(&excel_format::code(code))?;
                w.push_str("\"/>")?;
            }
            w.push_str("</numFmts>")?;
        }
        w.charge_nodes(1)?;
        w.push_str(&format!("<fonts count=\"{}\">", formats.len()))?;
        for st in &formats {
            w.charge_nodes(8)?;
            w.push_str("<font>")?;
            if st.font.bold {
                w.push_str("<b/>")?;
            }
            if st.font.italic {
                w.push_str("<i/>")?;
            }
            if st.font.strikethrough {
                w.push_str("<strike/>")?;
            }
            w.effects(&st.font)?;
            let sz = if st.font.size_pt.is_finite() {
                st.font.size_pt.clamp(
                    crate::model::MIN_FONT_SIZE_PT,
                    crate::model::MAX_FONT_SIZE_PT,
                )
            } else {
                11.0
            };
            w.push_str(&format!("<sz val=\"{sz}\"/>"))?;
            if let Some(link) = st.theme_ink {
                w.push_str(&format!("<color {}/>", link.attrs()))?;
            } else if let Some(c) = st.font.color {
                w.push_str(&format!("<color rgb=\"{}\"/>", argb_hex(c)))?;
            }
            w.push_str("<name val=\"")?;
            w.write_escaped_attr(&st.font.family)?;
            w.push_str("\"/>")?;
            w.font_hints(&st.font.effects)?;
            w.push_str("</font>")?;
        }
        w.push_str("</fonts>")?;

        let mut fill_ids: Vec<usize> = Vec::with_capacity(formats.len());
        // One record per shared imported fill or distinct solid colour.
        let mut custom_fills = Vec::new();
        let mut ids = std::collections::HashMap::new();
        for st in &formats {
            let fill = &st.fill;
            let imported = fill
                .imported
                .as_deref()
                .filter(|f| f.background == fill.background);
            if imported.is_none() && fill.background.is_none() {
                fill_ids.push(0);
                continue;
            }
            let key = (
                imported.map(std::ptr::from_ref),
                fill.background,
                st.theme_fill.map(|l| (l.slot, l.tint.to_bits())),
            );
            let id = ids.entry(key).or_insert_with(|| {
                custom_fills.push((imported, fill.background, st.theme_fill));
                custom_fills.len() + 1
            });
            fill_ids.push(*id);
        }
        tracing::trace!(
            formats = formats.len(),
            fills = custom_fills.len(),
            "writing cell formats"
        );
        w.charge_nodes(5)?;
        w.push_str(&format!("<fills count=\"{}\">", 2 + custom_fills.len()))?;
        w.push_str(r#"<fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>"#)?;
        for (imported, bg, link) in custom_fills {
            w.push_str("<fill>")?;
            if let Some(link) = link {
                w.charge_nodes(3)?;
                w.push_str(&format!(
                    r#"<patternFill patternType="solid"><fgColor {}/></patternFill>"#,
                    link.attrs()
                ))?;
            } else if let Some(fill) = imported {
                w.charge_nodes(1 + fill.nodes)?;
                w.push_str(&fill.xml)?;
            } else if let Some(bg) = bg {
                w.charge_nodes(3)?;
                w.push_str(&format!(
                    r#"<patternFill patternType="solid"><fgColor rgb="{}"/></patternFill>"#,
                    argb_hex(bg)
                ))?;
            }
            w.push_str("</fill>")?;
        }
        w.push_str("</fills>")?;

        w.charge_nodes(1)?;
        w.push_str(&format!("<borders count=\"{}\">", formats.len()))?;
        for st in &formats {
            w.charge_nodes(11)?;
            w.push_str("<border")?;
            if st.borders.diagonal_up {
                w.push_str(" diagonalUp=\"1\"")?;
            }
            if st.borders.diagonal_down {
                w.push_str(" diagonalDown=\"1\"")?;
            }
            if st.borders.no_outline {
                w.push_str(" outline=\"0\"")?;
            }
            w.push_str(">")?;
            for (tag, edge) in [
                ("left", st.borders.left),
                ("right", st.borders.right),
                ("top", st.borders.top),
                ("bottom", st.borders.bottom),
                ("diagonal", st.borders.diagonal),
                ("vertical", st.borders.vertical),
                ("horizontal", st.borders.horizontal),
            ] {
                if matches!(tag, "vertical" | "horizontal") {
                    if edge == Default::default() {
                        continue;
                    }
                    w.charge_nodes(2)?;
                }
                if let Some(name) = border_style_str(edge.style) {
                    w.push_str(&format!("<{tag} style=\"{name}\">"))?;
                    if let Some(col) = edge.color {
                        w.push_str(&format!("<color rgb=\"{}\"/>", argb_hex(col)))?;
                    }
                    w.push_str(&format!("</{tag}>"))?;
                } else if let Some(col) = edge.color {
                    w.push_str(&format!(
                        r#"<{tag}><color rgb="{}"/></{tag}>"#,
                        argb_hex(col)
                    ))?;
                } else {
                    w.push_str(&format!("<{tag}/>"))?;
                }
            }
            w.push_str("</border>")?;
        }
        w.push_str("</borders>")?;

        w.charge_nodes(1)?;
        let split = wb.styles.len();
        let parent_ids: std::collections::HashMap<_, _> = wb
            .named_styles
            .iter()
            .enumerate()
            .map(|(i, n)| (n.name.as_ref(), i))
            .collect();
        for (tag, range) in [
            ("cellStyleXfs", split..formats.len()),
            ("cellXfs", 0..split),
        ] {
            if range.is_empty() {
                continue;
            }
            w.push_str(&format!(r#"<{tag} count="{}">"#, range.len()))?;
            for idx in range {
                let st = formats[idx];
                let parent = if idx < split && !wb.named_styles.is_empty() {
                    format!(
                        r#" xfId="{}""#,
                        st.named
                            .as_deref()
                            .and_then(|name| parent_ids.get(name))
                            .copied()
                            .unwrap_or(0)
                    )
                } else {
                    String::new()
                };
                let nf = style_num_fmt_ids[idx];
                let fill_id = fill_ids[idx];
                let qp = if st.quote_prefix {
                    " quotePrefix=\"1\""
                } else {
                    ""
                };
                w.push_str(&format!(
                "<xf numFmtId=\"{nf}\" fontId=\"{idx}\" fillId=\"{fill_id}\" borderId=\"{idx}\" \
                 applyFont=\"1\" applyFill=\"1\" applyBorder=\"1\" applyNumberFormat=\"1\" applyAlignment=\"1\" applyProtection=\"1\"{qp}{parent}>"
            ))?;
                let h_str = match st.alignment.horizontal {
                    HorizontalAlign::General => "general",
                    HorizontalAlign::Left => "left",
                    HorizontalAlign::Center => "center",
                    HorizontalAlign::Right => "right",
                    HorizontalAlign::Justify => "justify",
                    HorizontalAlign::Fill => "fill",
                    HorizontalAlign::Distributed => "distributed",
                    HorizontalAlign::CenterContinuous => "centerContinuous",
                };
                let v_str = match st.alignment.vertical {
                    VerticalAlign::Top => "top",
                    VerticalAlign::Center => "center",
                    VerticalAlign::Bottom => "bottom",
                    VerticalAlign::Distributed => "distributed",
                    VerticalAlign::Justify => "justify",
                };
                w.push_str("<alignment")?;
                if st.alignment != Default::default() {
                    w.push_str(&format!(" horizontal=\"{h_str}\" vertical=\"{v_str}\""))?;
                }
                if st.alignment.text_rotation != 0 {
                    let raw_rot = if st.alignment.text_rotation < 0 {
                        90 + st.alignment.text_rotation.saturating_neg().min(90)
                    } else if st.alignment.text_rotation == 255 {
                        255
                    } else {
                        st.alignment.text_rotation.min(90)
                    };
                    w.push_str(&format!(" textRotation=\"{raw_rot}\""))?;
                }
                if st.alignment.wrap_text {
                    w.push_str(" wrapText=\"1\"")?;
                }
                if st.alignment.indent > 0 {
                    w.push_str(&format!(" indent=\"{}\"", st.alignment.indent))?;
                }
                for (name, enabled) in [
                    ("shrinkToFit", st.alignment.shrink_to_fit),
                    ("justifyLastLine", st.alignment.justify_last_line),
                    ("mergeCell", st.alignment.merge_cell),
                ] {
                    if enabled {
                        w.push_str(&format!(" {name}=\"1\""))?;
                    }
                }
                if st.alignment.relative_indent != 0 {
                    w.push_str(&format!(
                        " relativeIndent=\"{}\"",
                        st.alignment.relative_indent
                    ))?;
                }
                if st.alignment.reading_order > 0 {
                    w.push_str(&format!(" readingOrder=\"{}\"", st.alignment.reading_order))?;
                }
                w.charge_nodes(2)?;
                w.push_str("/>")?;
                if st.unlocked || st.hidden_formula {
                    w.charge_nodes(1)?;
                    w.push_str(&format!(
                        r#"<protection locked="{}" hidden="{}"/>"#,
                        u8::from(!st.unlocked),
                        u8::from(st.hidden_formula)
                    ))?;
                }
                if idx < split && st.checkbox {
                    w.charge_nodes(3)?;
                    w.push_str(crate::controls::EXT)?;
                }
                w.push_str("</xf>")?;
            }
            w.push_str(&format!("</{tag}>"))?;
        }
        if !wb.named_styles.is_empty() {
            w.charge_nodes(wb.named_styles.len() + 2)?;
            w.push_str(&format!(
                r#"<cellStyles count="{}">"#,
                wb.named_styles.len()
            ))?;
            for (idx, n) in wb.named_styles.iter().enumerate() {
                w.push_str(r#"<cellStyle name=""#)?;
                w.write_escaped_attr(&n.name)?;
                w.push_str(&format!(r#"" xfId="{idx}""#))?;
                if let Some(id) = n.builtin {
                    w.push_str(&format!(r#" builtinId="{id}""#))?;
                }
                w.push_str("/>")?;
            }
            w.push_str("</cellStyles>")?;
        }

        // Emit `<dxfs>` and `<tableStyles>` only when present so workbooks without
        // differential/custom table styles stay byte-identical to prior output.
        if !dxf_records.is_empty() {
            w.charge_nodes(1)?;
            w.push_str(&format!("<dxfs count=\"{}\">", dxf_records.len()))?;
            for dxf in &dxf_records {
                w.charge_nodes(16)?;
                w.push_str("<dxf>")?;
                let has_font = dxf.font_family.is_some()
                    || dxf.font_size_pt.is_some()
                    || dxf.bold.is_some()
                    || dxf.italic.is_some()
                    || dxf.underline.is_some()
                    || dxf.strikethrough.is_some()
                    || dxf.text_color.is_some();
                if has_font {
                    w.push_str("<font>")?;
                    if let Some(b) = dxf.bold {
                        if b {
                            w.push_str("<b/>")?;
                        } else {
                            w.push_str("<b val=\"0\"/>")?;
                        }
                    }
                    if let Some(i) = dxf.italic {
                        if i {
                            w.push_str("<i/>")?;
                        } else {
                            w.push_str("<i val=\"0\"/>")?;
                        }
                    }
                    if let Some(s) = dxf.strikethrough {
                        if s {
                            w.push_str("<strike/>")?;
                        } else {
                            w.push_str("<strike val=\"0\"/>")?;
                        }
                    }
                    if let Some(u) = dxf.underline {
                        if u {
                            w.push_str("<u/>")?;
                        } else {
                            w.push_str("<u val=\"none\"/>")?;
                        }
                    }
                    if let Some(sz) = dxf.font_size_pt.filter(|v| v.is_finite()) {
                        w.push_str(&format!(
                            "<sz val=\"{}\"/>",
                            sz.clamp(
                                crate::model::MIN_FONT_SIZE_PT,
                                crate::model::MAX_FONT_SIZE_PT
                            )
                        ))?;
                    }
                    if let Some(c) = dxf.text_color {
                        w.push_str(&format!("<color rgb=\"{}\"/>", argb_hex(c)))?;
                    }
                    if let Some(ref fam) = dxf.font_family {
                        w.push_str("<name val=\"")?;
                        w.write_escaped_attr(fam)?;
                        w.push_str("\"/>")?;
                    }
                    w.push_str("</font>")?;
                }
                if let Some(ref code) = dxf.num_fmt_code {
                    let nf_id = dxf.num_fmt_id.unwrap_or(164);
                    w.push_str(&format!("<numFmt numFmtId=\"{nf_id}\" formatCode=\""))?;
                    w.write_escaped_attr(&excel_format::code(code))?;
                    w.push_str("\"/>")?;
                } else if let Some(nf_id) = dxf.num_fmt_id {
                    w.push_str(&format!(
                        "<numFmt numFmtId=\"{nf_id}\" formatCode=\"General\"/>"
                    ))?;
                }
                if let Some(bg) = dxf.fill_color {
                    let hex = argb_hex(bg);
                    let front = argb_hex(dxf.front_color.unwrap_or(bg));
                    w.push_str(&format!(
                        "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"{front}\"/><bgColor rgb=\"{hex}\"/></patternFill></fill>"
                    ))?;
                }
                if !dxf.borders.is_empty() {
                    w.push_str("<border>")?;
                    for (tag, edge_opt) in [
                        ("left", dxf.borders.left),
                        ("right", dxf.borders.right),
                        ("top", dxf.borders.top),
                        ("bottom", dxf.borders.bottom),
                        ("vertical", dxf.borders.inside_v),
                        ("horizontal", dxf.borders.inside_h),
                    ] {
                        if let Some(edge) = edge_opt {
                            if let Some(style_name) = border_style_str(edge.style) {
                                w.push_str(&format!("<{tag} style=\"{style_name}\">"))?;
                                if let Some(col) = edge.color {
                                    w.push_str(&format!("<color rgb=\"{}\"/>", argb_hex(col)))?;
                                }
                                w.push_str(&format!("</{tag}>"))?;
                            } else {
                                w.push_str(&format!("<{tag} style=\"none\"/>"))?;
                            }
                        }
                    }
                    w.push_str("</border>")?;
                }
                w.push_str("</dxf>")?;
            }
            w.push_str("</dxfs>")?;
        }

        if !wb.custom_table_styles.is_empty() || wb.default_table_style.is_some() {
            w.charge_nodes(1)?;
            w.push_str(&format!(
                "<tableStyles count=\"{}\"",
                wb.custom_table_styles.len()
            ))?;
            if let Some(ref def_ts) = wb.default_table_style {
                w.push_str(" defaultTableStyle=\"")?;
                w.write_escaped_attr(def_ts)?;
                w.push_str("\"")?;
            }
            if wb.custom_table_styles.is_empty() {
                w.push_str("/>")?;
            } else {
                w.push_str(">")?;
                for (ts_idx, ts) in wb.custom_table_styles.iter().enumerate() {
                    w.charge_nodes(1)?;
                    w.push_str("<tableStyle name=\"")?;
                    w.write_escaped_attr(&ts.name)?;
                    w.push_str(&format!(
                        "\" pivot=\"{}\" table=\"{}\" count=\"{}\">",
                        u8::from(ts.pivot),
                        u8::from(ts.table),
                        ts.elements.len()
                    ))?;
                    for (el_idx, el) in ts.elements.iter().enumerate() {
                        w.charge_nodes(1)?;
                        w.push_str(&format!(
                            "<tableStyleElement type=\"{}\"",
                            el.element_type.as_ooxml()
                        ))?;
                        if el.size > 1 {
                            w.push_str(&format!(" size=\"{}\"", el.size))?;
                        }
                        if let Some(dxf_id) = resolved_ts_dxf_ids[ts_idx][el_idx] {
                            w.push_str(&format!(" dxfId=\"{dxf_id}\""))?;
                        }
                        w.push_str("/>")?;
                    }
                    w.push_str("</tableStyle>")?;
                }
                w.push_str("</tableStyles>")?;
            }
        }

        w.push_str("</styleSheet>")?;
    }

    let chart_paths = crate::chart_parts::paths(wb);
    let drawing_names = crate::chart_parts::drawing_names(wb);
    let mut picture_names = crate::chart_parts::reserved(wb);
    let mut next_picture = 1;
    // Part names are case-insensitive. Start with those that sheets own.
    let mut written_extra_parts: HashSet<String> = chart_paths
        .iter()
        .flatten()
        .map(|path| path.to_ascii_lowercase())
        .collect();
    let mut written_charts: HashSet<String> = HashSet::new();
    // Drawings have their own budget, the one they are opened with, so that every
    // workbook that opens can be saved, and opens again with all of them.
    let mut drawing_room = crate::chart_parts::SaveRoom::new(wb, &chart_paths);
    let mut extra_content_types: BTreeMap<String, String> = BTreeMap::new();
    use crate::controls::{BAG, MIME, PATH, REL};
    let checkboxes = wb.styles.iter().any(|s| s.checkbox);
    if checkboxes {
        zip.start_file(PATH, opts)
            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
        BudgetZipWriter::new(&mut zip, &mut total_uncompressed).push_str(BAG)?;
        extra_content_types.insert(format!("/{PATH}"), MIME.into());
    }
    for link in &wb.links {
        for (path, xml) in [(&link.path, &link.xml), (&link.rels_path, &link.rels)] {
            zip.start_file(path.as_str(), opts)
                .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
            BudgetZipWriter::new(&mut zip, &mut total_uncompressed).push_str(xml)?;
        }
        extra_content_types.insert(
            format!("/{}", link.path),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.externalLink+xml".into(),
        );
    }
    let is_safe_extra_part = |path: &str| -> bool {
        let p = path.trim_start_matches('/');
        if p.is_empty()
            || p.contains("..")
            || p.starts_with('/')
            || p.contains('\\')
            || p.eq_ignore_ascii_case("[Content_Types].xml")
            || p.eq_ignore_ascii_case("_rels/.rels")
            || p.eq_ignore_ascii_case("xl/workbook.xml")
            || p.eq_ignore_ascii_case("xl/_rels/workbook.xml.rels")
            || p.eq_ignore_ascii_case(crate::styles::THEME)
            || p.eq_ignore_ascii_case("xl/styles.xml")
            || p.eq_ignore_ascii_case("xl/sharedStrings.xml")
            || p.eq_ignore_ascii_case("xl/metadata.xml")
            || p.to_ascii_lowercase().starts_with("xl/worksheets/")
            || p.to_ascii_lowercase().starts_with("docprops/")
        {
            return false;
        }
        // Do not clobber any emitted table part or table-rels part.
        let lower = p.to_ascii_lowercase();
        !claimed_table_paths.contains(&lower) && !all_table_rels_paths.contains(&lower)
    };

    let tables = prepared_tables_by_sheet.iter().flatten();
    let tables = tables.flat_map(|t| [t.name.as_str(), t.display_name.as_str()]);
    let table_names = bare_table_names(wb, tables);

    // 5. Stream each worksheet directly into ZIP with O(1) extra memory (no secondary row index or String).
    // Imported packages retain their own pivot IDs, relationships and opaque extensions.
    let mut pivots = Vec::new();
    if wb
        .sheets
        .iter()
        .any(|s| s.summaries.values().any(|p| p.origin.is_none()))
    {
        let reserved = crate::keep::reserved_pivots(wb);
        let mut next = 1;
        // Those that one slicer filters have the same numbers, which are written once.
        let mut caches = crate::slicer::Caches::of(wb);
        for (index, target) in wb.sheets.iter().enumerate() {
            for (cell, pivot) in &target.summaries {
                let Some(source) = wb.sheets.iter().find(|s| s.name == pivot.source) else {
                    continue;
                };
                let Some(cache) = caches.find((index, *cell)) else {
                    continue;
                };
                while reserved.contains(&next) {
                    next += 1;
                }
                let id = next;
                next += 1;
                let is_first = cache.number.is_none();
                let cache_id = *cache.number.get_or_insert(id);
                let cache = &*cache;
                pivots.push((index, id, cache_id));
                let a = pivot.range;
                let width = a.end_col - a.start_col + 1;
                let count = a.end_row - a.start_row;
                let rect = |a: crate::model::MergedRange| {
                    format!(
                        "{}:{}",
                        cell_ref_a1(a.start_row, a.start_col),
                        cell_ref_a1(a.end_row, a.end_col)
                    )
                };
                let start = |zip: &mut ZipWriter<Cursor<Vec<u8>>>, path: String| {
                    zip.start_file(path, opts)
                        .map_err(|e| JadawelError::MalformedArchive(e.to_string()))
                };
                for (path, kind, destination) in [
                    (
                        format!("xl/pivotCache/_rels/pivotCacheDefinition{id}.xml.rels"),
                        "pivotCacheRecords",
                        format!("pivotCacheRecords{id}.xml"),
                    ),
                    (
                        format!("xl/pivotTables/_rels/pivotTable{id}.xml.rels"),
                        "pivotCacheDefinition",
                        format!("../pivotCache/pivotCacheDefinition{cache_id}.xml"),
                    ),
                ] {
                    if !is_first && kind == "pivotCacheRecords" {
                        continue;
                    }
                    start(&mut zip, path)?;
                    BudgetZipWriter::new(&mut zip,&mut total_uncompressed).push_str(&format!(r#"<Relationships xmlns="{REL_NS}"><Relationship Id="rId1" Type="{R_NS}/{kind}" Target="{destination}"/></Relationships>"#))?;
                }
                if is_first {
                    start(
                        &mut zip,
                        format!("xl/pivotCache/pivotCacheDefinition{id}.xml"),
                    )?;
                    let mut w = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
                    w.charge_nodes(4 + width as usize + cache.calculated.len())?;
                    w.push_str(&format!(r#"<pivotCacheDefinition xmlns="{SS_NS}" xmlns:r="{R_NS}" r:id="rId1" recordCount="{count}" refreshOnLoad="1"><cacheSource type="worksheet"><worksheetSource ref="{}" sheet=""#,rect(a)))?;
                    w.write_escaped_attr(&source.name)?;
                    let all_fields = width as usize + cache.calculated.len();
                    w.push_str(&format!(
                        r#""/></cacheSource><cacheFields count="{all_fields}">"#
                    ))?;
                    for c in a.start_col..=a.end_col {
                        w.push_str(r#"<cacheField name=""#)?;
                        w.write_escaped_attr(
                            &source
                                .get_cell(a.start_row, c)
                                .map(|cell| cell.value.to_plain_string())
                                .unwrap_or_default(),
                        )?;
                        if let Some((_, values)) = cache.shared.get(&c) {
                            w.charge_nodes(1 + values.len())?;
                            w.push_str(&format!(r#""><sharedItems count="{}">"#, values.len()))?;
                            for v in values {
                                match v {
                                    CellValue::Empty => w.push_str("<m/>")?,
                                    CellValue::Number(n) => {
                                        w.push_str(&format!(r#"<n v="{}"/>"#, number(*n)))?
                                    }
                                    CellValue::Bool(b) => {
                                        w.push_str(&format!(r#"<b v="{}"/>"#, u8::from(*b)))?
                                    }
                                    CellValue::Error(e) => {
                                        w.push_str(&format!(r#"<e v="{}"/>"#, saved_error(*e)))?
                                    }
                                    _ => {
                                        w.push_str(r#"<s v=""#)?;
                                        w.write_escaped_attr(&crate::xml_text::to_file(
                                            &v.to_plain_string(),
                                        ))?;
                                        w.push_str(r#""/>"#)?;
                                    }
                                }
                            }
                            w.push_str("</sharedItems></cacheField>")?;
                        } else {
                            w.push_str(r#""/>"#)?;
                        }
                    }
                    for own in &cache.calculated {
                        w.push_str(r#"<cacheField name=""#)?;
                        w.write_escaped_attr(&crate::xml_text::to_file(&own.name))?;
                        w.push_str(r#"" numFmtId="0" formula=""#)?;
                        w.write_escaped_attr(&crate::xml_text::to_file(&own.formula))?;
                        w.push_str(r#"" databaseField="0"/>"#)?;
                    }
                    w.push_str("</cacheFields></pivotCacheDefinition>")?;
                    start(&mut zip, format!("xl/pivotCache/pivotCacheRecords{id}.xml"))?;
                    let mut w = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
                    w.charge_nodes(1 + count as usize * (width as usize + 1))?;
                    w.push_str(&format!(
                        r#"<pivotCacheRecords xmlns="{SS_NS}" count="{count}">"#
                    ))?;
                    for r in a.start_row + 1..=a.end_row {
                        w.push_str("<r>")?;
                        for c in a.start_col..=a.end_col {
                            if let Some((ids, _)) = cache.shared.get(&c) {
                                let cell = source.get_cell(r, c);
                                let v = cell.map_or(&CellValue::Empty, |cell| &cell.value);
                                let id = ids[&crate::pivot_show::key(v)];
                                w.push_str(&format!(r#"<x v="{id}"/>"#))?;
                                continue;
                            }
                            match source.get_cell(r, c).map(|cell| &cell.value) {
                                None | Some(CellValue::Empty) => w.push_str("<m/>")?,
                                Some(CellValue::Number(n)) => {
                                    w.push_str(&format!(r#"<n v="{}"/>"#, number(*n)))?
                                }
                                Some(CellValue::Bool(b)) => {
                                    w.push_str(if *b { r#"<b v="1"/>"# } else { r#"<b v="0"/>"# })?
                                }
                                Some(CellValue::Error(e)) => {
                                    w.push_str(&format!(r#"<e v="{}"/>"#, saved_error(*e)))?
                                }
                                Some(v) => {
                                    w.push_str(r#"<s v=""#)?;
                                    w.write_escaped_attr(&crate::xml_text::to_file(
                                        &v.to_plain_string(),
                                    ))?;
                                    w.push_str(r#""/>"#)?;
                                }
                            }
                        }
                        w.push_str("</r>")?;
                    }
                    w.push_str("</pivotCacheRecords>")?;
                }
                start(&mut zip, format!("xl/pivotTables/pivotTable{id}.xml"))?;
                let mut w = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
                w.charge_nodes(
                    width as usize
                        + 8
                        + cache.calculated.len()
                        + pivot.rows.len()
                        + pivot.columns.len()
                        + pivot.measures.len(),
                )?;
                w.push_str(&format!(r#"<pivotTableDefinition xmlns="{SS_NS}" name="JadawelPivot{id}" cacheId="{cache_id}" dataCaption="Values"><location ref="{}" firstHeaderRow="1" firstDataRow="1" firstDataCol="1"/><pivotFields count="{}">"#,rect(pivot.output), width as usize + cache.calculated.len()))?;
                let mut pages = vec![];
                let mut lists = BTreeMap::new();
                for c in a.start_col..=a.end_col {
                    w.push_str("<pivotField")?;
                    if pivot.rows.contains(&c) {
                        w.push_str(r#" axis="axisRow""#)?;
                    } else if pivot.columns.contains(&c) {
                        w.push_str(r#" axis="axisCol""#)?;
                    } else if pivot.filters.has(c) && !pivot.is_sliced(c, wb) {
                        pages.push(c - a.start_col);
                        w.push_str(r#" axis="axisPage" multipleItemSelectionAllowed="1""#)?;
                    }
                    if pivot.measures.iter().any(|m| m.field == c) {
                        w.push_str(r#" dataField="1""#)?;
                    }
                    if let Some((_, values)) = cache.shared.get(&c) {
                        let list = crate::pivot_show::arranged(values, pivot.order_of(c));
                        let list: Vec<_> = list
                            .into_iter()
                            .map(|i| (i, crate::pivot_show::key(&values[i])))
                            .collect();
                        w.charge_nodes(1 + list.len())?;
                        if pivot.order_of(c).is_empty() {
                            w.push_str(r#" sortType="ascending""#)?;
                        }
                        w.push_str(&format!(r#"><items count="{}">"#, list.len()))?;
                        let selected = pivot.filters.get(c).into_iter().flatten();
                        let selected: HashSet<&str> = selected.map(String::as_str).collect();
                        for (i, key) in &list {
                            // A filter has names, which can be those of two kinds of values.
                            let shows = selected.is_empty() || selected.contains(key.2.as_str());
                            let hides = u8::from(!shows);
                            w.push_str(&format!(r#"<item x="{i}" h="{hides}"/>"#))?;
                        }
                        w.push_str("</items></pivotField>")?;
                        lists.insert(c, list);
                    } else {
                        w.push_str("/>")?;
                    }
                }
                // A formula works with the sums only, so its field has no other place.
                let number_of = |c: u32| cache.number_of(pivot, c);
                for at in 0..cache.calculated.len() as u32 {
                    let is_shown = pivot
                        .measures
                        .iter()
                        .any(|m| number_of(m.field) == width + at);
                    let data = if is_shown { r#" dataField="1""# } else { "" };
                    w.push_str(&format!(
                        r#"<pivotField{data} dragToRow="0" dragToCol="0" dragToPage="0" showAll="0" defaultSubtotal="0"/>"#
                    ))?;
                }
                w.push_str("</pivotFields>")?;
                for (tag, fields, values) in [
                    ("rowFields", &pivot.rows, false),
                    ("colFields", &pivot.columns, pivot.measures.len() > 1),
                ] {
                    let len = fields.len() + usize::from(values);
                    if len > 0 {
                        w.push_str(&format!(r#"<{tag} count="{len}">"#))?;
                        for c in fields {
                            w.push_str(&format!(r#"<field x="{}"/>"#, c - a.start_col))?;
                        }
                        if values {
                            w.push_str(r#"<field x="-2"/>"#)?;
                        }
                        w.push_str(&format!("</{tag}>"))?;
                    }
                }
                if !pages.is_empty() {
                    pages.sort_by_key(|fld| {
                        let field = a.start_col + *fld;
                        pivot.filters.iter().position(|(own, _)| *own == field)
                    });
                    w.charge_nodes(pages.len() + 1)?;
                    w.push_str(&format!(r#"<pageFields count="{}">"#, pages.len()))?;
                    for fld in pages {
                        w.push_str(&format!(r#"<pageField fld="{fld}" hier="-1"/>"#))?;
                    }
                    w.push_str("</pageFields>")?;
                }
                w.push_str(&format!(r#"<dataFields count="{}">"#, pivot.measures.len()))?;
                for measure in &pivot.measures {
                    w.push_str(&format!(
                        r#"<dataField fld="{}" subtotal="{}" name=""#,
                        number_of(measure.field),
                        measure.op
                    ))?;
                    w.write_escaped_attr(&measure.name)?;
                    let Some(show) = &measure.show else {
                        w.push_str(r#""/>"#)?;
                        continue;
                    };
                    let item = show.certain_item();
                    let item = item.and_then(|(c, item)| {
                        let list: &Vec<(usize, crate::pivot_show::Key)> = lists.get(&c)?;
                        item.place_in(list.iter().map(|(_, key)| Some(key)))
                    });
                    let field = show.field.map(|c| c - a.start_col);
                    let (attributes, inner) = show.xml(field, item);
                    w.charge_nodes(3)?;
                    w.push_str(&format!(r#""{attributes}>{inner}</dataField>"#))?;
                }
                w.push_str("</dataFields></pivotTableDefinition>")?;
            }
        }
    }
    for (idx, sheet) in wb.sheets.iter().enumerate() {
        // An empty text only hides a note of the opened file.
        let own_notes = || {
            let all = sheet.comments.iter();
            all.filter(|(_, text)| !text.is_empty())
        };
        let notes = crate::keep::ready(wb).is_none() && own_notes().next().is_some();
        let margin_images = !sheet.page_parts.pictures.is_empty();
        let links = crate::keep::ready(wb).is_none()
            && sheet.cells.busy().any(|(_, c)| c.hyperlink.is_some());
        let sheet_tables = &prepared_tables_by_sheet[idx];
        let sheet_opaque = &prepared_opaque_by_sheet[idx];
        let sheet_renames = &sheet_table_renames[idx];
        let total_sheet_table_parts = sheet_tables.len() + sheet_opaque.len();
        let mut drawing_id = sheet
            .drawing_parts
            .as_ref()
            .map(|p| p.rel_id.clone())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| "rDrawing".into());
        while sheet_tables.iter().any(|t| t.rel_id == drawing_id)
            || sheet_opaque.iter().any(|t| t.rel_id == drawing_id)
        {
            drawing_id.push('_');
        }
        let drawing_id = crate::table_xml::escape_xml_attr(&drawing_id);
        let header_overrides = &header_overrides[idx];

        let name = format!("xl/worksheets/sheet{}.xml", idx + 1);
        zip.start_file(name, opts)
            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
        let mut w = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
        w.push_str(&format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="{SS_NS}""#
        ))?;
        if total_sheet_table_parts > 0
            || sheet.drawing_parts.is_some()
            || !sheet.charts.is_empty()
            || notes
            || margin_images
            || links
            || sheet.filter_parts.headers.contains_key("xmlns:r")
        {
            w.push_str(&format!(r#" xmlns:r="{R_NS}""#))?;
        }
        for (name, value) in &sheet.filter_parts.headers {
            if name == "xmlns:r" {
                continue;
            }
            w.push_str(&format!(" {name}=\""))?;
            w.write_escaped_attr(value)?;
            w.push_str("\"")?;
        }
        w.push_str(">")?;
        let view = &sheet.excel_view;
        let page = sheet.page_parts.first();
        let original = view
            .color
            .as_ref()
            .filter(|(color, _)| *color == sheet.tab_color);
        if original.is_some()
            || sheet.tab_color.is_some()
            || !view.outline.is_empty()
            || !page.is_empty()
        {
            w.charge_nodes(4)?;
            w.push_str("<sheetPr>")?;
            if let Some((_, attrs)) = original {
                w.push_str("<tabColor")?;
                w.attributes(attrs)?;
                w.push_str("/>")?;
            } else if let Some(c) = sheet.tab_color {
                w.push_str(&format!(
                    "<tabColor rgb=\"{:02X}{:02X}{:02X}{:02X}\"/>",
                    c.a, c.r, c.g, c.b
                ))?;
            }
            if !view.outline.is_empty() {
                w.push_str("<outlinePr")?;
                w.attributes(&view.outline)?;
                w.push_str("/>")?;
            }
            w.push_str(&page)?;
            w.push_str("</sheetPr>")?;
        }
        w.push_str("<sheetViews><sheetView workbookViewId=\"0\"")?;
        w.attributes(&view.view)?;
        if sheet.right_to_left {
            w.push_str(" rightToLeft=\"1\"")?;
        }
        if !sheet.show_gridlines {
            w.push_str(" showGridLines=\"0\"")?;
        }
        w.push_str(">")?;
        let unchanged = view.freeze == sheet.freeze_panes;
        if let Some(pane) = view.pane.as_ref().filter(|_| unchanged) {
            w.push_str("<pane")?;
            w.attributes(pane)?;
            w.push_str("/>")?;
        } else if sheet.freeze_panes.frozen_rows > 0 || sheet.freeze_panes.frozen_cols > 0 {
            let fr = sheet.freeze_panes.frozen_rows;
            let fc = sheet.freeze_panes.frozen_cols;
            let top_left = cell_ref_a1(fr, fc);
            let active = match (fc > 0, fr > 0) {
                (true, true) => "bottomRight",
                (true, false) => "topRight",
                _ => "bottomLeft",
            };
            w.push_str(&format!("<pane state=\"frozen\" activePane=\"{active}\""))?;
            if fc > 0 {
                w.push_str(&format!(" xSplit=\"{fc}\""))?;
            }
            if fr > 0 {
                w.push_str(&format!(" ySplit=\"{fr}\""))?;
            }
            w.push_str(&format!(" topLeftCell=\"{top_left}\"/>"))?;
        }
        w.charge_nodes(16)?;
        for selection in view.selections.iter() {
            if !unchanged && selection.contains_key("pane") {
                continue;
            }
            w.charge_nodes(1)?;
            w.push_str("<selection")?;
            w.attributes(selection)?;
            w.push_str("/>")?;
        }
        tracing::debug!(
            pane = view.pane.is_some(),
            selections = view.selections.len(),
            columns = sheet.columns.len(),
            outline = !view.outline.is_empty(),
            "writing worksheet view"
        );
        w.push_str("</sheetView></sheetViews>")?;

        // Default row height & column width (`<sheetFormatPr>`).
        let def_rh_pt = (sheet.default_row_height_px * 0.75).clamp(9.0, 409.5);
        // Rows hidden to the end of the sheet are the default, and the ones above it are
        // written out. Whatever is shorter.
        let mut runs: Vec<(u32, u32)> = Vec::new();
        let mut ranges = sheet.hidden_row_ranges.clone();
        ranges.sort_unstable();
        for (start, end) in ranges {
            let end = end.min(MAX_EXCEL_ROWS - 1);
            match runs.last_mut() {
                Some(last) if start <= last.1.saturating_add(1) => last.1 = last.1.max(end),
                _ => runs.push((start, end)),
            }
        }
        let hidden_from = runs
            .last()
            .filter(|&&(start, end)| end == MAX_EXCEL_ROWS - 1 && start < end - start)
            .map(|&(start, _)| start);
        let mut row_marks: std::iter::Peekable<Box<dyn Iterator<Item = u32>>> = match hidden_from {
            Some(start) => (Box::new(0..start) as Box<dyn Iterator<Item = u32>>).peekable(),
            None => {
                let runs = runs.clone();
                let rows = runs.into_iter().flat_map(|(start, end)| start..=end);
                (Box::new(rows) as Box<dyn Iterator<Item = u32>>).peekable()
            }
        };
        let mut run = 0;
        let zero_height = if hidden_from.is_some() {
            " zeroHeight=\"1\""
        } else {
            ""
        };
        let custom_height = if sheet.custom_default_height {
            " customHeight=\"1\""
        } else {
            ""
        };
        let def_cw_chars = crate::columns::px_to_file_width(sheet.default_col_width_px);
        w.charge_nodes(1)?;
        w.push_str(&format!(
            "<sheetFormatPr defaultRowHeight=\"{def_rh_pt:.2}\" defaultColWidth=\"{def_cw_chars}\"{custom_height}{zero_height}"
        ))?;
        // Excel makes room for the outline according to these.
        let [row_levels, col_levels] = sheet.outline_depths();
        if row_levels > 0 {
            w.push_str(&format!(" outlineLevelRow=\"{row_levels}\""))?;
        }
        if col_levels > 0 {
            w.push_str(&format!(" outlineLevelCol=\"{col_levels}\""))?;
        }
        w.push_str("/>")?;

        if !sheet.columns.is_empty() {
            w.charge_nodes(1)?;
            w.push_str("<cols>")?;
            let mut specs = sheet.columns.iter().peekable();
            while let Some((&col, spec)) = specs.next() {
                w.charge_nodes(1)?;
                // Equal columns side by side are one entry.
                let mut last = col;
                while specs
                    .next_if(|&(&next, other)| next == last + 1 && other == spec)
                    .is_some()
                {
                    last += 1;
                }
                let (c1, c2) = (col + 1, last + 1);
                w.push_str(&format!("<col min=\"{c1}\" max=\"{c2}\""))?;
                if let Some(original) = spec.excel_width.filter(|o| {
                    o.width
                        .map(|width| crate::columns::file_width_to_px(width as f32))
                        == spec.width_px
                }) {
                    if let Some(width) = original.width {
                        w.push_str(&format!(" width=\"{width}\""))?;
                    }
                    w.push_str(if original.custom {
                        " customWidth=\"1\""
                    } else {
                        " customWidth=\"0\""
                    })?;
                    if original.best_fit {
                        w.push_str(" bestFit=\"1\"")?;
                    }
                } else if let Some(w_px) = spec.width_px.filter(|v| v.is_finite() && *v > 0.0) {
                    let width = crate::columns::px_to_file_width(w_px);
                    w.push_str(&format!(" width=\"{width}\" customWidth=\"1\""))?;
                }
                if spec.hidden {
                    w.push_str(" hidden=\"1\"")?;
                }
                if let Some(sid) = spec.default_style_id.filter(|&id| id < wb.styles.len()) {
                    w.push_str(&format!(" style=\"{sid}\""))?;
                }
                w.push_str(&outline(spec.outline, spec.collapsed))?;
                w.push_str("/>")?;
            }
            w.push_str("</cols>")?;
        }

        // Merge sorted `sheet.cells`, `header_overrides`, and `sheet.rows` iterators in O(1) memory!
        w.charge_nodes(1)?;
        w.push_str("<sheetData>")?;
        let mut cell_iter = sheet
            .cells
            .scan()
            .filter(|&(&(r, c), _)| r < MAX_EXCEL_ROWS && c < MAX_EXCEL_COLS)
            .peekable();
        let mut hdr_iter = header_overrides.iter().peekable();
        let mut row_iter = sheet
            .rows
            .iter()
            .filter(|&(&r, spec)| {
                r < MAX_EXCEL_ROWS
                    && (spec.height_px.is_some()
                        || spec.hidden
                        || spec.default_style_id.is_some()
                        || spec.outline > 0
                        || spec.collapsed)
            })
            .peekable();
        loop {
            let next_cell_row = cell_iter.peek().map(|&(&(r, _), _)| r);
            let next_hdr_row = hdr_iter.peek().map(|&(&(r, _), _)| r);
            let next_spec_row = row_iter.peek().map(|&(&r, _)| r);
            let next_mark = row_marks.peek().copied();
            let r = match [next_cell_row, next_hdr_row, next_spec_row, next_mark]
                .into_iter()
                .flatten()
                .min()
            {
                Some(row) => row,
                None => break,
            };
            let spec_opt = if next_spec_row == Some(r) {
                row_iter.next().map(|(_, s)| s)
            } else {
                None
            };
            if next_mark == Some(r) {
                row_marks.next();
            }
            while runs.get(run).is_some_and(|&(_, end)| end < r) {
                run += 1;
            }
            let mut hidden = runs.get(run).is_some_and(|&(start, _)| start <= r);
            w.charge_nodes(1)?;
            let r1 = r + 1;
            w.push_str(&format!("<row r=\"{r1}\""))?;
            if let Some(spec) = spec_opt {
                if let Some(h_px) = spec.height_px.filter(|v| v.is_finite() && *v > 0.0) {
                    let h_pt = (h_px * 0.75).clamp(2.25, 409.5);
                    let own = if spec.fitted {
                        ""
                    } else {
                        " customHeight=\"1\""
                    };
                    w.push_str(&format!(" ht=\"{h_pt:.2}\"{own}"))?;
                }
                hidden |= spec.hidden;
                if let Some(sid) = spec.default_style_id.filter(|&id| id < wb.styles.len()) {
                    w.push_str(&format!(" s=\"{sid}\" customFormat=\"1\""))?;
                }
                w.push_str(&outline(spec.outline, spec.collapsed))?;
            }
            if hidden {
                w.push_str(" hidden=\"1\"")?;
            }
            w.push_str(">")?;
            loop {
                let next_c = cell_iter
                    .peek()
                    .filter(|&&(&(cr, _), _)| cr == r)
                    .map(|&(&(_, c), _)| c);
                let next_hc = hdr_iter
                    .peek()
                    .filter(|&&(&(hr, _), _)| hr == r)
                    .map(|&(&(_, c), _)| c);
                let c = match (next_c, next_hc) {
                    (Some(a), Some(b)) => a.min(b),
                    (Some(a), None) => a,
                    (None, Some(b)) => b,
                    (None, None) => break,
                };
                let cell_opt = if next_c == Some(c) {
                    cell_iter.next().map(|(_, cell)| cell)
                } else {
                    None
                };
                let hdr_opt = if next_hc == Some(c) {
                    hdr_iter.next().map(|(_, text)| text)
                } else {
                    None
                };
                let aref = cell_ref_a1(r, c);
                let style_id = cell_opt.as_ref().map_or(0, |cell| cell.style_id);
                let style_attr = if (style_id > 0 || sheet.empty_style(r, c).is_some())
                    && style_id < wb.styles.len()
                {
                    format!(" s=\"{style_id}\"")
                } else {
                    String::new()
                };
                if let Some(hdr_text) = hdr_opt {
                    w.charge_nodes(3)?;
                    let idx = sst.intern_str(&Arc::from(&**hdr_text))?;
                    w.push_str(&format!(
                        "<c r=\"{aref}\"{style_attr} t=\"s\"><v>{idx}</v></c>"
                    ))?;
                    continue;
                }
                let cell = cell_opt.expect("cell_opt present when hdr_opt is None");
                if let Some(ref formula) = cell.formula {
                    w.charge_nodes(5)?;
                    let t_attr = match &cell.value {
                        CellValue::Text(_) | CellValue::RichText(_) => " t=\"str\"",
                        CellValue::Bool(_) => " t=\"b\"",
                        CellValue::Error(_) => " t=\"e\"",
                        CellValue::Number(_) | CellValue::Empty => "",
                    };
                    if let Some(table) = crate::what_if::DataTable::of(&cell) {
                        w.push_str(&format!(
                            r#"<c r="{aref}"{style_attr}{t_attr}>{}"#,
                            table.xml()
                        ))?;
                    } else {
                        let f_attrs = if let Some(ar) = cell.array_range {
                            let a = cell_ref_a1(ar.start_row, ar.start_col);
                            let b = cell_ref_a1(ar.end_row, ar.end_col);
                            format!(" t=\"array\" ref=\"{a}:{b}\"")
                        } else if cell.spill.is_some() {
                            format!(" t=\"array\" ref=\"{aref}\"")
                        } else {
                            String::new()
                        };
                        let cm = if cell.spill.is_some() {
                            " cm=\"1\""
                        } else {
                            ""
                        };
                        w.push_str(&format!(
                            "<c r=\"{aref}\"{style_attr}{t_attr}{cm}><f{f_attrs}>"
                        ))?;
                        if sheet_renames.is_empty() {
                            w.write_escaped_text(&encode_formula(
                                formula,
                                &table_names,
                                Some(sheet),
                                &wb.own_functions,
                            ))?;
                        } else {
                            let mut rewritten = formula.to_string();
                            for (old_t, new_t) in sheet_renames {
                                rewritten = rewrite_structured_refs_in_formula(
                                    &rewritten,
                                    &StructuredRefRewrite::RenameTable {
                                        old_table: old_t,
                                        new_table: new_t,
                                    },
                                );
                            }
                            w.write_escaped_text(&encode_formula(
                                &rewritten,
                                &table_names,
                                Some(sheet),
                                &wb.own_functions,
                            ))?;
                        }
                        w.push_str("</f>")?;
                    }
                    match &cell.value {
                        CellValue::Number(n) if n.is_finite() => {
                            w.push_str(&format!("<v>{}</v>", number(*n)))?;
                        }
                        CellValue::Bool(b) => {
                            w.push_str(if *b { "<v>1</v>" } else { "<v>0</v>" })?;
                        }
                        CellValue::Error(e) => {
                            w.push_str(&format!("<v>{}</v>", saved_error(*e)))?;
                        }
                        CellValue::Text(t) => {
                            w.push_str("<v>")?;
                            w.write_cell_text(t)?;
                            w.push_str("</v>")?;
                        }
                        CellValue::RichText(runs) => {
                            w.push_str("<v>")?;
                            for rr in runs.iter() {
                                w.write_cell_text(&rr.text)?;
                            }
                            w.push_str("</v>")?;
                        }
                        _ => {}
                    }
                    w.push_str("</c>")?;
                } else {
                    match &cell.value {
                        CellValue::Empty => {
                            if !style_attr.is_empty() {
                                w.charge_nodes(1)?;
                                w.push_str(&format!("<c r=\"{aref}\"{style_attr}/>"))?;
                            }
                        }
                        CellValue::Number(n) if n.is_finite() => {
                            w.charge_nodes(3)?;
                            w.push_str(&format!(
                                "<c r=\"{aref}\"{style_attr}><v>{}</v></c>",
                                number(*n)
                            ))?;
                        }
                        CellValue::Number(_) => {}
                        CellValue::Bool(b) => {
                            w.charge_nodes(3)?;
                            let bv = if *b { "1" } else { "0" };
                            w.push_str(&format!(
                                "<c r=\"{aref}\"{style_attr} t=\"b\"><v>{bv}</v></c>"
                            ))?;
                        }
                        CellValue::Error(e) => {
                            w.charge_nodes(3)?;
                            w.push_str(&format!(
                                "<c r=\"{aref}\"{style_attr} t=\"e\"><v>{}</v></c>",
                                saved_error(*e)
                            ))?;
                        }
                        CellValue::Text(t) => {
                            w.charge_nodes(3)?;
                            let idx = sst.intern_str(t)?;
                            w.push_str(&format!(
                                "<c r=\"{aref}\"{style_attr} t=\"s\"><v>{idx}</v></c>"
                            ))?;
                        }
                        CellValue::RichText(runs) => {
                            w.charge_nodes(3)?;
                            let idx = sst.intern_rich(runs)?;
                            w.push_str(&format!(
                                "<c r=\"{aref}\"{style_attr} t=\"s\"><v>{idx}</v></c>"
                            ))?;
                        }
                    }
                }
            }
            w.push_str("</row>")?;
        }
        w.push_str("</sheetData>")?;

        if let Some(attrs) = &sheet.protection {
            w.write_protection("<sheetProtection", attrs)?;
        } else if sheet.protected {
            w.charge_nodes(1)?;
            w.push_str("<sheetProtection sheet=\"1\"/>")?;
        }
        if let Some(raw) = &sheet.protected_ranges {
            w.charge_nodes(raw.matches('<').count())?;
            w.push_str(raw)?;
        }
        if !sheet.scenarios.is_empty() {
            w.charge_nodes(1)?;
            w.push_str("<scenarios>")?;
            for scenario in &sheet.scenarios {
                w.charge_nodes(1 + scenario.inputs.len())?;
                w.push_str(r#"<scenario name=""#)?;
                w.write_escaped_attr(&scenario.name)?;
                w.push_str(&format!(r#"" count="{}" comment=""#, scenario.inputs.len()))?;
                w.write_escaped_attr(&scenario.comment)?;
                w.push_str(r#"">"#)?;
                for &((r, c), ref val) in &scenario.inputs {
                    w.push_str(&format!(r#"<inputCells r="{}" val=""#, cell_ref_a1(r, c)))?;
                    w.write_escaped_attr(val)?;
                    w.push_str(r#""/>"#)?;
                }
                w.push_str("</scenario>")?;
            }
            w.push_str("</scenarios>")?;
        }
        if let Some(raw) = &sheet.filter_parts.filter {
            w.charge_nodes(raw.matches('<').count())?;
            w.push_str(raw)?;
        } else if let Some(filter) = &sheet.auto_filter {
            use crate::filter::FilterRule;
            let range = filter.range;
            let a = cell_ref_a1(range.start_row, range.start_col);
            let b = cell_ref_a1(range.end_row, range.end_col);
            w.charge_nodes(1)?;
            w.push_str(&format!("<autoFilter ref=\"{a}:{b}\""))?;
            if let Some(raw) = filter.columns.values().find_map(|r| {
                if let FilterRule::Preserved(raw) = r {
                    Some(raw)
                } else {
                    None
                }
            }) {
                w.write_namespaces(raw)?;
            }
            w.push_str(">")?;
            for (id, rule) in &filter.columns {
                if let FilterRule::Preserved(raw) = rule {
                    w.charge_nodes(raw.nodes)?;
                    w.push_str(raw.as_str())?;
                } else if let Some(xml) = rule.column_xml(*id) {
                    w.charge_nodes(xml.matches('<').count())?;
                    w.push_str(&xml)?;
                }
            }
            w.push_str("</autoFilter>")?;
        }
        if let Some(raw) = &sheet.filter_parts.sort {
            w.charge_nodes(raw.matches('<').count())?;
            w.push_str(raw)?;
        }
        if !sheet.merged_cells.is_empty() {
            w.charge_nodes(1)?;
            w.push_str(&format!(
                "<mergeCells count=\"{}\">",
                sheet.merged_cells.len()
            ))?;
            for m in &sheet.merged_cells {
                w.charge_nodes(1)?;
                let a = cell_ref_a1(m.start_row, m.start_col);
                let b = cell_ref_a1(m.end_row, m.end_col);
                w.push_str(&format!("<mergeCell ref=\"{a}:{b}\"/>"))?;
            }
            w.push_str("</mergeCells>")?;
        }
        let mut new_rules = if sheet.filter_parts.extensions.is_none() || sheet.sparks_changed {
            crate::sparkline::xml(sheet)
        } else {
            String::new()
        };
        for family in [crate::keep::Family::Formats, crate::keep::Family::Entries] {
            if let Some(rules) = crate::keep::written(wb, idx, true, family) {
                w.charge_nodes(rules.old.matches('<').count())?;
                w.push_str(&rules.old)?;
                new_rules += &rules.new;
            }
        }
        if links {
            w.charge_nodes(1)?;
            w.push_str("<hyperlinks>")?;
            for (&(row, col), cell) in sheet.cells.busy() {
                if let Some(link) = &cell.hyperlink {
                    w.charge_nodes(1)?;
                    let xml =
                        crate::keep::hyperlink(row, col, link, &mut |_| format!("link{row}_{col}"));
                    w.push_str(&xml)?;
                }
            }
            w.push_str("</hyperlinks>")?;
        }
        let page = sheet.page_parts.last();
        w.charge_nodes(page.matches('<').count())?;
        w.push_str(&page)?;
        if sheet.drawing_parts.is_some() || !sheet.charts.is_empty() {
            w.charge_nodes(1)?;
            w.push_str(&format!(r#"<drawing r:id="{drawing_id}"/>"#))?;
        }
        if notes {
            w.charge_nodes(1)?;
            w.push_str(r#"<legacyDrawing r:id="noteShapes"/>"#)?;
        }
        if margin_images {
            w.charge_nodes(1)?;
            w.push_str(r#"<legacyDrawingHF r:id="pageImages"/>"#)?;
        }
        if total_sheet_table_parts > 0 {
            w.charge_nodes(1)?;
            w.push_str(&format!("<tableParts count=\"{total_sheet_table_parts}\">"))?;
            for tbl in sheet_tables {
                w.charge_nodes(1)?;
                w.push_str("<tablePart r:id=\"")?;
                w.write_escaped_attr(&tbl.rel_id)?;
                w.push_str("\"/>")?;
            }
            for op in sheet_opaque {
                w.charge_nodes(1)?;
                w.push_str("<tablePart r:id=\"")?;
                w.write_escaped_attr(&op.rel_id)?;
                w.push_str("\"/>")?;
            }
            w.push_str("</tableParts>")?;
        }
        w.charge_nodes(new_rules.matches('<').count())?;
        if let Some(raw) = &sheet.filter_parts.extensions {
            w.charge_nodes(raw.matches('<').count())?;
            // Into the same list, in front of the others.
            let at = match raw.find("</").and_then(|_| raw.find('>')) {
                Some(end) if !new_rules.is_empty() => end + 1,
                _ => 0,
            };
            w.push_str(&raw[..at])?;
            w.push_str(if at > 0 { &new_rules } else { "" })?;
            w.push_str(&raw[at..])?;
        } else if !new_rules.is_empty() {
            w.push_str(&format!("<extLst>{new_rules}</extLst>"))?;
        }
        w.push_str("</worksheet>")?;

        let sid = idx + 1;
        if notes {
            let path = format!("xl/comments{sid}.xml");
            extra_content_types.insert(
                format!("/{path}"),
                "application/vnd.openxmlformats-officedocument.spreadsheetml.comments+xml".into(),
            );
            zip.start_file(path, opts)
                .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
            let mut cw = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
            cw.charge_nodes(5)?;
            cw.push_str(&format!(
                r#"<comments xmlns="{SS_NS}"><authors><author>Jadawel</author>"#
            ))?;
            let mut authors = std::collections::BTreeMap::new();
            authors.insert("Jadawel", 0usize);
            for name in sheet.note_authors.values() {
                let next = authors.len();
                if let std::collections::btree_map::Entry::Vacant(slot) =
                    authors.entry(name.as_ref())
                {
                    cw.charge_nodes(2)?;
                    slot.insert(next);
                    cw.push_str("<author>")?;
                    cw.write_escaped_text(name)?;
                    cw.push_str("</author>")?;
                }
            }
            cw.push_str("</authors><commentList>")?;
            for (&(row, col), text) in own_notes() {
                cw.charge_nodes(4)?;
                let cell = cell_ref_a1(row, col);
                let author = sheet
                    .note_authors
                    .get(&(row, col))
                    .map_or(0, |name| authors[name.as_ref()]);
                cw.push_str(&format!(
                    r#"<comment ref="{cell}" authorId="{author}"><text><t xml:space="preserve">"#
                ))?;
                cw.write_escaped_text(text)?;
                cw.push_str("</t></text></comment>")?;
            }
            cw.push_str("</commentList></comments>")?;
            let path = format!("xl/drawings/notes{sid}.vml");
            extra_content_types.insert(
                format!("/{path}"),
                "application/vnd.openxmlformats-officedocument.vmlDrawing".into(),
            );
            zip.start_file(path, opts)
                .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
            let mut vw = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
            vw.charge_nodes(4)?;
            vw.push_str(r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:x="urn:schemas-microsoft-com:office:excel"><v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" path="m,l,21600r21600,l21600,xe"><v:stroke joinstyle="miter"/><v:path gradientshapeok="t" o:connecttype="rect"/></v:shapetype>"#)?;
            for (i, (row, col)) in own_notes().map(|(at, _)| at).enumerate() {
                vw.charge_nodes(8)?;
                vw.push_str(&format!(r##"<v:shape id="_x0000_s{}" type="#_x0000_t202" style="position:absolute;width:108pt;height:59pt;visibility:hidden" fillcolor="#ffffe1"><v:textbox><div/></v:textbox><x:ClientData ObjectType="Note"><x:MoveWithCells/><x:SizeWithCells/><x:Row>{row}</x:Row><x:Column>{col}</x:Column></x:ClientData></v:shape>"##,1025+i))?;
            }
            vw.push_str("</xml>")?;
        }
        if margin_images {
            let mut shapes = String::from(
                r##"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office"><v:shapetype id="_x0000_t75" coordsize="21600,21600" o:spt="75" filled="f" stroked="f" path="m,l,21600r21600,l21600,xe"><v:path o:connecttype="rect"/></v:shapetype>"##,
            );
            let mut rels = format!(r#"<Relationships xmlns="{REL_NS}">"#);
            for (i, (slot, pic)) in sheet.page_parts.pictures.iter().enumerate() {
                let data = &pic.picture.bytes;
                let (ext, mime) = if data.starts_with(b"\xff\xd8") {
                    ("jpg", "image/jpeg")
                } else if data.starts_with(b"GIF") {
                    ("gif", "image/gif")
                } else if data.starts_with(b"BM") {
                    ("bmp", "image/bmp")
                } else {
                    ("png", "image/png")
                };
                let image = format!("jadawelPage{sid}_{i}.{ext}");
                let path = format!("xl/media/{image}");
                extra_content_types.insert(format!("/{path}"), mime.into());
                zip.start_file(path, opts)
                    .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
                BudgetZipWriter::new(&mut zip, &mut total_uncompressed).write_bytes(data)?;
                shapes.push_str(&format!(r##"<v:shape id="{slot}" o:spid="_x0000_s{}" type="#_x0000_t75" style="position:absolute;width:{}pt;height:{}pt"><v:imagedata o:relid="rId{i}" o:title=""/></v:shape>"##,1025+i,pic.width,pic.height));
                rels.push_str(&format!(
                    r#"<Relationship Id="rId{i}" Type="{R_NS}/image" Target="../media/{image}"/>"#
                ));
            }
            shapes.push_str("</xml>");
            rels.push_str("</Relationships>");
            let path = format!("xl/drawings/jadawelPage{sid}.vml");
            extra_content_types.insert(
                format!("/{path}"),
                "application/vnd.openxmlformats-officedocument.vmlDrawing".into(),
            );
            for (name, xml) in [
                (path, shapes),
                (format!("xl/drawings/_rels/jadawelPage{sid}.vml.rels"), rels),
            ] {
                zip.start_file(name, opts)
                    .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
                BudgetZipWriter::new(&mut zip, &mut total_uncompressed).push_str(&xml)?;
            }
        }
        if pivots.iter().any(|&(sheet_index, ..)| sheet_index == idx)
            || notes
            || margin_images
            || links
            || total_sheet_table_parts > 0
            || sheet.drawing_parts.is_some()
            || !sheet.charts.is_empty()
        {
            let rels_name = format!("xl/worksheets/_rels/sheet{}.xml.rels", idx + 1);
            zip.start_file(rels_name, opts)
                .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
            let mut rw = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
            rw.charge_nodes(2usize.saturating_add(total_sheet_table_parts))?;
            rw.push_str(&format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
                 <Relationships xmlns=\"{REL_NS}\">"
            ))?;
            if margin_images {
                rw.charge_nodes(1)?;
                rw.push_str(&format!(r#"<Relationship Id="pageImages" Type="{R_NS}/vmlDrawing" Target="../drawings/jadawelPage{sid}.vml"/>"#))?;
            }
            if notes {
                rw.charge_nodes(2)?;
                rw.push_str(&format!(r#"<Relationship Id="notes" Type="{R_NS}/comments" Target="../comments{sid}.xml"/><Relationship Id="noteShapes" Type="{R_NS}/vmlDrawing" Target="../drawings/notes{sid}.vml"/>"#))?;
            }
            if links {
                for (&(row, col), cell) in sheet.cells.busy() {
                    if let Some(link) = cell.hyperlink.as_ref().filter(|l| l.is_external) {
                        rw.charge_nodes(1)?;
                        rw.push_str(&format!(r#"<Relationship Id="link{row}_{col}" Type="{R_NS}/hyperlink" TargetMode="External" Target=""#))?;
                        let url = link
                            .target
                            .split_once('#')
                            .filter(|(a, _)| !a.is_empty())
                            .map_or(link.target.as_ref(), |(a, _)| a);
                        rw.write_escaped_attr(url)?;
                        rw.push_str(r#""/>"#)?;
                    }
                }
            }
            for tbl in sheet_tables {
                rw.push_str("<Relationship Id=\"")?;
                rw.write_escaped_attr(&tbl.rel_id)?;
                rw.push_str(&format!("\" Type=\"{TABLE_REL_TYPE}\" Target=\""))?;
                rw.write_escaped_attr(&tbl.rel_target)?;
                rw.push_str("\"/>")?;
            }
            for op in sheet_opaque {
                rw.push_str("<Relationship Id=\"")?;
                rw.write_escaped_attr(&op.rel_id)?;
                rw.push_str(&format!("\" Type=\"{TABLE_REL_TYPE}\" Target=\""))?;
                rw.write_escaped_attr(&op.rel_target)?;
                rw.push_str("\"/>")?;
            }
            if sheet.drawing_parts.is_some() || !sheet.charts.is_empty() {
                rw.charge_nodes(1)?;
                rw.push_str(&format!(r#"<Relationship Id="{drawing_id}" Type="{R_NS}/drawing" Target="../drawings/{}"/>"#, drawing_names[idx]))?;
            }
            for &(_, id, _) in pivots.iter().filter(|p| p.0 == idx) {
                rw.push_str(&format!(r#"<Relationship Id="pivot{id}" Type="{R_NS}/pivotTable" Target="../pivotTables/pivotTable{id}.xml"/>"#))?;
            }
            rw.push_str("</Relationships>")?;
            if sheet.drawing_parts.is_some() || !sheet.charts.is_empty() {
                let name = &drawing_names[idx];
                let (mut drawing, mut rels) =
                    crate::chart_parts::drawing(sheet, &chart_paths[idx])?;
                let pictures = crate::chart_picture::attach(
                    sheet,
                    &chart_paths[idx],
                    &mut drawing,
                    &mut rels,
                    &mut picture_names,
                    &mut next_picture,
                )?;
                for (at, path) in pictures {
                    if written_extra_parts.insert(path.to_ascii_lowercase()) {
                        let chart = sheet.charts[at].resolved(wb, sheet);
                        let png = crate::chart_picture::render(&chart, sheet.right_to_left)?;
                        let previous = sheet
                            .drawing_parts
                            .as_ref()
                            .and_then(|d| d.files.get(&path))
                            .map_or(0, |p| p.len());
                        drawing_room.picture(png.len().saturating_sub(previous))?;
                        write_drawing_part(&mut zip, &path, &png)?;
                        extra_content_types.insert(format!("/{path}"), "image/png".into());
                    }
                }
                write_drawing_part(&mut zip, &format!("xl/drawings/{name}"), drawing.as_bytes())?;
                if !rels.is_empty() {
                    let path = format!("xl/drawings/_rels/{name}.rels");
                    write_drawing_part(&mut zip, &path, rels.as_bytes())?;
                }
                for (i, path) in chart_paths[idx].iter().enumerate() {
                    if written_charts.insert(path.to_ascii_lowercase()) {
                        let xml = crate::chart_parts::part(wb, sheet, i, path, &mut drawing_room)?;
                        write_drawing_part(&mut zip, path, xml.as_bytes())?;
                    }
                }
                if let Some(parts) = &sheet.drawing_parts {
                    for (path, data) in &parts.files {
                        let lower = path.to_ascii_lowercase();
                        if crate::security::is_drawing_part_name(path)
                            && !claimed_table_paths.contains(&lower)
                            && !all_table_rels_paths.contains(&lower)
                            && written_extra_parts.insert(lower)
                        {
                            write_drawing_part(&mut zip, path, data)?;
                            if let Some(ct) = parts.types.get(&format!("/{path}")) {
                                extra_content_types.insert(format!("/{path}"), ct.clone());
                            }
                        }
                    }
                }
            }

            for tbl in sheet_tables {
                zip.start_file(&tbl.part_path, opts)
                    .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
                let mut tw = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);

                // Design rule: untouched tables are written back byte-for-byte from their
                // original part; edited tables patch only affected attributes/children in place.
                let mut wrote_from_raw = false;
                if let Some(ref rp) = tbl.raw_part {
                    if tbl.exact_unmodified && !raw_table_has_invalid_dxf_id(&rp.xml, dxf_count) {
                        tw.write_bytes(rp.xml.as_bytes())?;
                        wrote_from_raw = true;
                    } else {
                        let src_tbl = &sheet.tables[tbl.source_idx];
                        let patched_opt =
                            if src_tbl.range == tbl.range && src_tbl.total_row == tbl.total_row {
                                patch_table_xml(
                                    &rp.xml,
                                    src_tbl,
                                    tbl.id,
                                    &tbl.name,
                                    &tbl.display_name,
                                    &tbl.columns,
                                    dxf_count,
                                    tbl.strip_uids,
                                    &wb.own_functions,
                                )
                            } else {
                                let mut adjusted = src_tbl.clone();
                                adjusted.range = tbl.range;
                                adjusted.total_row = tbl.total_row;
                                patch_table_xml(
                                    &rp.xml,
                                    &adjusted,
                                    tbl.id,
                                    &tbl.name,
                                    &tbl.display_name,
                                    &tbl.columns,
                                    dxf_count,
                                    tbl.strip_uids,
                                    &wb.own_functions,
                                )
                            };
                        if let Some(patched) = patched_opt {
                            tw.write_bytes(patched.as_bytes())?;
                            wrote_from_raw = true;
                        }
                    }
                }

                if !wrote_from_raw {
                    tw.charge_nodes(8)?;
                    let a = cell_ref_a1(tbl.range.start_row, tbl.range.start_col);
                    let b = cell_ref_a1(tbl.range.end_row, tbl.range.end_col);
                    tw.push_str(&format!(
                        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
                         <table xmlns=\"{SS_NS}\""
                    ))?;
                    if let Some(ref af) = tbl.autofilter {
                        for (prefix, uri) in &af.inherited_namespaces {
                            if !prefix.is_empty() {
                                tw.push_str(&format!(" xmlns:{prefix}=\""))?;
                                tw.write_escaped_attr(uri)?;
                                tw.push_str("\"")?;
                            }
                        }
                    }
                    tw.push_str(&format!(" id=\"{}\" name=\"", tbl.id))?;
                    tw.write_escaped_attr(&tbl.name)?;
                    tw.push_str("\" displayName=\"")?;
                    tw.write_escaped_attr(&tbl.display_name)?;
                    tw.push_str(&format!("\" ref=\"{a}:{b}\""))?;
                    if !tbl.header_row {
                        tw.push_str(" headerRowCount=\"0\"")?;
                    }
                    if tbl.total_row {
                        tw.push_str(" totalsRowCount=\"1\"")?;
                    }
                    if !tbl.totals_row_shown {
                        tw.push_str(" totalsRowShown=\"0\"")?;
                    }
                    if let Some(d) = tbl.header_row_dxf_id.filter(|&d| d < dxf_count) {
                        tw.push_str(&format!(" headerRowDxfId=\"{d}\""))?;
                    }
                    if let Some(d) = tbl.data_dxf_id.filter(|&d| d < dxf_count) {
                        tw.push_str(&format!(" dataDxfId=\"{d}\""))?;
                    }
                    if let Some(d) = tbl.totals_row_dxf_id.filter(|&d| d < dxf_count) {
                        tw.push_str(&format!(" totalsRowDxfId=\"{d}\""))?;
                    }
                    if let Some(d) = tbl.table_border_dxf_id.filter(|&d| d < dxf_count) {
                        tw.push_str(&format!(" tableBorderDxfId=\"{d}\""))?;
                    }
                    if let Some(d) = tbl.header_row_border_dxf_id.filter(|&d| d < dxf_count) {
                        tw.push_str(&format!(" headerRowBorderDxfId=\"{d}\""))?;
                    }
                    if let Some(d) = tbl.totals_row_border_dxf_id.filter(|&d| d < dxf_count) {
                        tw.push_str(&format!(" totalsRowBorderDxfId=\"{d}\""))?;
                    }
                    tw.push_str(">")?;

                    if let Some(ref af) = tbl.autofilter {
                        tw.charge_nodes(2)?;
                        if let Some(ref raw_el) = af.raw_element_xml {
                            tw.push_str(raw_el)?;
                        } else {
                            let af_a = cell_ref_a1(af.range.start_row, af.range.start_col);
                            let af_b = cell_ref_a1(af.range.end_row, af.range.end_col);
                            if let Some(ref inner) = af.raw_inner_xml {
                                tw.push_str(&format!("<autoFilter ref=\"{af_a}:{af_b}\">"))?;
                                tw.push_str(inner)?;
                                tw.push_str("</autoFilter>")?;
                            } else {
                                tw.push_str(&format!("<autoFilter ref=\"{af_a}:{af_b}\"/>"))?;
                            }
                        }
                    }

                    if let Some(ref sort_xml) = tbl.sort_state_xml {
                        tw.charge_nodes(2)?;
                        tw.push_str(sort_xml)?;
                    }

                    tw.charge_nodes(1)?;
                    tw.push_str(&format!("<tableColumns count=\"{}\">", tbl.columns.len()))?;
                    for col in &tbl.columns {
                        tw.charge_nodes(4)?;
                        tw.push_str(&format!("<tableColumn id=\"{}\" name=\"", col.id))?;
                        tw.write_escaped_attr(&col.name)?;
                        tw.push_str("\"")?;
                        if let Some(ref lbl) = col.totals_row_label {
                            tw.push_str(" totalsRowLabel=\"")?;
                            tw.write_escaped_attr(lbl)?;
                            tw.push_str("\"")?;
                        }
                        if let Some(ref func) = col.totals_row_function {
                            tw.push_str(" totalsRowFunction=\"")?;
                            tw.write_escaped_attr(func)?;
                            tw.push_str("\"")?;
                        }
                        if let Some(d) = col.header_row_dxf_id.filter(|&d| d < dxf_count) {
                            tw.push_str(&format!(" headerRowDxfId=\"{d}\""))?;
                        }
                        if let Some(d) = col.data_dxf_id.filter(|&d| d < dxf_count) {
                            tw.push_str(&format!(" dataDxfId=\"{d}\""))?;
                        }
                        if let Some(d) = col.totals_row_dxf_id.filter(|&d| d < dxf_count) {
                            tw.push_str(&format!(" totalsRowDxfId=\"{d}\""))?;
                        }
                        if col.calculated_column_formula.is_some()
                            || col.totals_row_formula.is_some()
                        {
                            tw.push_str(">")?;
                            if let Some(ref f) = col.calculated_column_formula {
                                tw.push_str("<calculatedColumnFormula>")?;
                                tw.write_escaped_text(&to_file(f, &wb.own_functions))?;
                                tw.push_str("</calculatedColumnFormula>")?;
                            }
                            if let Some(ref f) = col.totals_row_formula {
                                tw.push_str("<totalsRowFormula>")?;
                                tw.write_escaped_text(&to_file(f, &wb.own_functions))?;
                                tw.push_str("</totalsRowFormula>")?;
                            }
                            tw.push_str("</tableColumn>")?;
                        } else {
                            tw.push_str("/>")?;
                        }
                    }
                    tw.push_str("</tableColumns>")?;

                    tw.charge_nodes(1)?;
                    tw.push_str("<tableStyleInfo")?;
                    if let Some(ref sid) = tbl.style_id {
                        tw.push_str(" name=\"")?;
                        tw.write_escaped_attr(sid)?;
                        tw.push_str("\"")?;
                    }
                    tw.push_str(&format!(
                        " showFirstColumn=\"{}\" showLastColumn=\"{}\" showRowStripes=\"{}\" showColumnStripes=\"{}\"/>",
                        u8::from(tbl.first_column),
                        u8::from(tbl.last_column),
                        u8::from(tbl.banded_rows),
                        u8::from(tbl.banded_columns),
                    ))?;
                    tw.push_str("</table>")?;
                }

                // Preserve table-part relationships and related parts (e.g. `xl/tables/meta.xml`).
                if let Some(ref rp) = tbl.raw_part {
                    if let Some(ref rels_xml) = rp.rels_xml {
                        let rels_path = table_rels_path_for(&tbl.part_path);
                        zip.start_file(rels_path, opts)
                            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
                        BudgetZipWriter::new(&mut zip, &mut total_uncompressed)
                            .write_bytes(rels_xml.as_bytes())?;
                    }
                    for (rel_path, bytes) in &rp.related_parts {
                        let clean = rel_path.trim_start_matches('/');
                        if is_safe_extra_part(clean)
                            && written_extra_parts.insert(clean.to_string())
                        {
                            zip.start_file(clean, opts)
                                .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
                            BudgetZipWriter::new(&mut zip, &mut total_uncompressed)
                                .write_bytes(bytes)?;
                        }
                    }
                    for (part_name, ct) in &rp.related_content_types {
                        let norm = if part_name.starts_with('/') {
                            part_name.clone()
                        } else {
                            format!("/{part_name}")
                        };
                        if is_safe_extra_part(&norm) {
                            extra_content_types
                                .entry(norm)
                                .or_insert_with(|| ct.clone());
                        }
                    }
                }
            }

            // Emit unreadable / out-of-bounds / overlapping table parts verbatim so nothing is lost.
            for op in sheet_opaque {
                zip.start_file(&op.part_path, opts)
                    .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
                BudgetZipWriter::new(&mut zip, &mut total_uncompressed)
                    .write_bytes(&op.part.raw_bytes)?;
                if let Some(ref rels_xml) = op.part.rels_xml {
                    let rels_path = table_rels_path_for(&op.part_path);
                    zip.start_file(rels_path, opts)
                        .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
                    BudgetZipWriter::new(&mut zip, &mut total_uncompressed)
                        .write_bytes(rels_xml.as_bytes())?;
                }
                for (rel_path, bytes) in &op.part.related_parts {
                    let clean = rel_path.trim_start_matches('/');
                    if is_safe_extra_part(clean) && written_extra_parts.insert(clean.to_string()) {
                        zip.start_file(clean, opts)
                            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
                        BudgetZipWriter::new(&mut zip, &mut total_uncompressed)
                            .write_bytes(bytes)?;
                    }
                }
                for (part_name, ct) in &op.part.related_content_types {
                    let norm = if part_name.starts_with('/') {
                        part_name.clone()
                    } else {
                        format!("/{part_name}")
                    };
                    if is_safe_extra_part(&norm) {
                        extra_content_types
                            .entry(norm)
                            .or_insert_with(|| ct.clone());
                    }
                }
            }
        }
    }

    let cells = wb.sheets.iter().flat_map(|sheet| sheet.cells.busy());
    let spills = cells
        .into_iter()
        .any(|(_, cell)| cell.spill.is_some() && cell.formula.is_some());
    if spills {
        zip.start_file("xl/metadata.xml", opts)
            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
        let mut w = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
        w.push_str(SPILL_METADATA)?;
    }

    // 6. Stream `xl/sharedStrings.xml` directly into ZIP under byte budget.
    {
        zip.start_file("xl/sharedStrings.xml", opts)
            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
        let mut w = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
        w.charge_nodes(2)?;
        w.push_str(&format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
             <sst xmlns=\"{SS_NS}\" count=\"{}\" uniqueCount=\"{}\">",
            sst.total_count,
            sst.entries.len()
        ))?;
        for entry in &sst.entries {
            match entry {
                SstEntry::Plain(s) => {
                    w.charge_nodes(3)?;
                    w.push_str("<si><t xml:space=\"preserve\">")?;
                    w.write_cell_text(s)?;
                    w.push_str("</t></si>")?;
                }
                SstEntry::Rich(runs) => {
                    w.charge_nodes(1)?;
                    w.push_str("<si>")?;
                    for rr in runs.iter() {
                        w.charge_nodes(12)?;
                        w.push_str("<r>")?;
                        if let Some(ref f) = rr.font {
                            w.push_str("<rPr>")?;
                            if f.bold {
                                w.push_str("<b/>")?;
                            }
                            if f.italic {
                                w.push_str("<i/>")?;
                            }
                            if f.strikethrough {
                                w.push_str("<strike/>")?;
                            }
                            w.effects(f)?;
                            if f.size_pt.is_finite() && f.size_pt > 0.0 {
                                w.push_str(&format!("<sz val=\"{:.1}\"/>", f.size_pt))?;
                            }
                            if let Some(col) = f.color {
                                w.push_str(&format!(
                                    "<color rgb=\"{:02X}{:02X}{:02X}{:02X}\"/>",
                                    col.a, col.r, col.g, col.b
                                ))?;
                            }
                            if !f.family.is_empty() {
                                w.push_str("<rFont val=\"")?;
                                w.write_escaped_attr(&f.family)?;
                                w.push_str("\"/>")?;
                            }
                            w.font_hints(&f.effects)?;
                            w.push_str("</rPr>")?;
                        }
                        w.push_str("<t xml:space=\"preserve\">")?;
                        w.write_cell_text(&rr.text)?;
                        w.push_str("</t></r>")?;
                    }
                    w.push_str("</si>")?;
                }
            }
        }
        w.push_str("</sst>")?;
    }

    // 7. Stream workbook, relationships, and content types directly into ZIP under byte budget.
    {
        zip.start_file("xl/workbook.xml", opts)
            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
        let mut w = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
        w.charge_nodes(4)?;
        w.push_str(&format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
             <workbook xmlns=\"{SS_NS}\" xmlns:r=\"{R_NS}\">"
        ))?;
        if wb.date_1904 {
            w.push_str("<workbookPr date1904=\"1\"/>")?;
        }
        if let Some(attrs) = &wb.workbook_protection {
            w.write_protection("<workbookProtection", attrs)?;
        }
        let active = wb
            .sheets
            .iter()
            .position(|s| s.is_visible())
            .ok_or_else(|| {
                JadawelError::MalformedContent("A workbook needs a visible sheet.".into())
            })?;
        if active != 0 {
            w.charge_nodes(2)?;
            w.push_str(&format!(r#"<bookViews><workbookView activeTab="{active}" firstSheet="{active}"/></bookViews>"#))?;
        }
        w.push_str("<sheets>")?;
        for (idx, sheet) in wb.sheets.iter().enumerate() {
            w.charge_nodes(1)?;
            let sid = idx + 1;
            let rid = idx + 3;
            w.push_str("<sheet name=\"")?;
            w.write_escaped_attr(&sheet.name)?;
            if let Some(state) = &sheet.visibility {
                w.push_str("\" state=\"")?;
                w.write_escaped_attr(state)?;
            }
            w.push_str(&format!("\" sheetId=\"{sid}\" r:id=\"rId{rid}\"/>"))?;
        }
        w.push_str("</sheets>")?;
        if !wb.links.is_empty() {
            w.charge_nodes(1 + wb.links.len())?;
            w.push_str("<externalReferences>")?;
            for index in 0..wb.links.len() {
                w.push_str(&format!(r#"<externalReference r:id="link{index}"/>"#))?;
            }
            w.push_str("</externalReferences>")?;
        }
        if !wb.defined_names.is_empty() || wb.sheets.iter().any(|s| !s.local_names.is_empty()) {
            w.charge_nodes(1)?;
            w.push_str("<definedNames>")?;
            let mut sorted: Vec<(&String, &String)> = wb.defined_names.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(b.0));
            for (name, expr) in sorted {
                w.charge_nodes(2)?;
                w.push_str("<definedName name=\"")?;
                w.write_escaped_attr(name)?;
                if let Some(attrs) = wb.name_attributes.get(name) {
                    for (key, value) in attrs {
                        w.push_str("\" ")?;
                        w.push_str(key)?;
                        w.push_str("=\"")?;
                        w.write_escaped_attr(value)?;
                    }
                }
                w.push_str(end_of_name(&wb.hidden_names, name))?;
                w.write_escaped_text(&encode_formula(expr, &table_names, None, &wb.own_functions))?;
                w.push_str("</definedName>")?;
            }
            for (index, sheet) in wb.sheets.iter().enumerate() {
                let renames = &sheet_table_renames[index];
                for (name, expr) in &sheet.local_names {
                    w.charge_nodes(2)?;
                    w.push_str(&format!("<definedName localSheetId=\"{index}\" name=\""))?;
                    w.write_escaped_attr(name)?;
                    if let Some(attrs) = sheet.name_attributes.get(name) {
                        for (key, value) in attrs {
                            w.push_str("\" ")?;
                            w.push_str(key)?;
                            w.push_str("=\"")?;
                            w.write_escaped_attr(value)?;
                        }
                    }
                    w.push_str(end_of_name(&sheet.hidden_names, name))?;
                    if renames.is_empty() {
                        w.write_escaped_text(&encode_formula(
                            expr,
                            &table_names,
                            Some(sheet),
                            &wb.own_functions,
                        ))?;
                    } else {
                        let mut rewritten = expr.clone();
                        for (old_t, new_t) in renames {
                            rewritten = rewrite_structured_refs_in_formula(
                                &rewritten,
                                &StructuredRefRewrite::RenameTable {
                                    old_table: old_t,
                                    new_table: new_t,
                                },
                            );
                        }
                        w.write_escaped_text(&encode_formula(
                            &rewritten,
                            &table_names,
                            Some(sheet),
                            &wb.own_functions,
                        ))?;
                    }
                    w.push_str("</definedName>")?;
                }
            }
            w.push_str("</definedNames>")?;
        }
        // Excel works out what Jadawel could not.
        w.charge_nodes(1)?;
        w.push_str(&wb.calculation.xml())?;
        if !pivots.is_empty() {
            w.push_str("<pivotCaches>")?;
            for &(_, id, _) in pivots.iter().filter(|p| p.1 == p.2) {
                w.push_str(&format!(r#"<pivotCache cacheId="{id}" r:id="cache{id}"/>"#))?;
            }
            w.push_str("</pivotCaches>")?;
        }
        w.push_str("</workbook>")?;
    }
    {
        zip.start_file("xl/_rels/workbook.xml.rels", opts)
            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
        let mut w = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
        w.charge_nodes(4usize.saturating_add(wb.sheets.len()))?;
        w.push_str(&format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
             <Relationships xmlns=\"{REL_NS}\">\
             <Relationship Id=\"rId1\" Type=\"{STYLES_REL_TYPE}\" Target=\"styles.xml\"/>\
             <Relationship Id=\"rId2\" Type=\"{SST_REL_TYPE}\" Target=\"sharedStrings.xml\"/>"
        ))?;
        if theme.is_some() {
            w.push_str(r#"<Relationship Id="rIdTheme" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/>"#)?;
        }
        for idx in 0..wb.sheets.len() {
            let sid = idx + 1;
            let rid = idx + 3;
            w.push_str(&format!(
                "<Relationship Id=\"rId{rid}\" Type=\"{WORKSHEET_REL_TYPE}\" Target=\"worksheets/sheet{sid}.xml\"/>"
            ))?;
        }
        if checkboxes {
            w.push_str(&format!(
                r#"<Relationship Id="checkboxes" Type="{REL}" Target="/{PATH}"/>"#
            ))?;
        }
        w.charge_nodes(wb.links.len())?;
        for (index, link) in wb.links.iter().enumerate() {
            w.push_str(&format!(
                r#"<Relationship Id="link{index}" Type="{R_NS}/externalLink" Target=""#
            ))?;
            w.write_escaped_attr(&link.path[3..])?;
            w.push_str("\"/>")?;
        }
        if spills {
            let rid = wb.sheets.len() + 3;
            w.push_str(&format!(
                "<Relationship Id=\"rId{rid}\" Type=\"{METADATA_REL_TYPE}\" Target=\"metadata.xml\"/>"
            ))?;
        }
        for &(_, id, _) in pivots.iter().filter(|p| p.1 == p.2) {
            w.push_str(&format!(r#"<Relationship Id="cache{id}" Type="{R_NS}/pivotCacheDefinition" Target="pivotCache/pivotCacheDefinition{id}.xml"/>"#))?;
        }
        w.push_str("</Relationships>")?;
    }
    {
        zip.start_file("[Content_Types].xml", opts)
            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
        let mut w = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
        w.charge_nodes(
            7usize
                .saturating_add(wb.sheets.len())
                .saturating_add(all_table_part_paths.len())
                .saturating_add(extra_content_types.len()),
        )?;
        w.push_str(&format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
             <Types xmlns=\"{CT_NS}\">\
             <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
             <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
             <Override PartName=\"/xl/workbook.xml\" ContentType=\"{}\"/>\
             <Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>\
             <Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml\"/>",
            kind.content_type()
        ))?;
        if theme.is_some() {
            w.push_str(&format!(
                r#"<Override PartName="/{}" ContentType="{}"/>"#,
                crate::styles::THEME,
                crate::styles::MIME
            ))?;
        }
        if spills {
            w.push_str(r#"<Override PartName="/xl/metadata.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheetMetadata+xml"/>"#)?;
        }
        for idx in 0..wb.sheets.len() {
            let sid = idx + 1;
            w.push_str(&format!(
                "<Override PartName=\"/xl/worksheets/sheet{sid}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
            ))?;
        }
        for (idx, sheet) in wb
            .sheets
            .iter()
            .enumerate()
            .filter(|(_, s)| s.drawing_parts.is_some() || !s.charts.is_empty())
        {
            let name = &drawing_names[idx];
            w.charge_nodes(1 + sheet.charts.len())?;
            w.push_str(&format!(r#"<Override PartName="/xl/drawings/{name}" ContentType="application/vnd.openxmlformats-officedocument.drawing+xml"/>"#))?;
            for (i, path) in chart_paths[idx].iter().enumerate() {
                if !written_charts.remove(&path.to_ascii_lowercase()) {
                    continue;
                }
                let chart_path = crate::table_xml::escape_xml_attr(path);
                let extended = sheet.charts[i].kind.modern()
                    || (sheet.charts[i].kind == crate::model::ChartKind::Unknown
                        && sheet
                            .chart_parts
                            .get(i)
                            .is_some_and(|s| crate::chart_ex::is_extended(s)));
                let mime = if extended {
                    crate::chart_ex::MIME
                } else {
                    "application/vnd.openxmlformats-officedocument.drawingml.chart+xml"
                };
                w.push_str(&format!(
                    r#"<Override PartName="/{chart_path}" ContentType="{mime}"/>"#
                ))?;
            }
        }
        for part_path in &all_table_part_paths {
            w.push_str("<Override PartName=\"/")?;
            w.write_escaped_attr(part_path)?;
            w.push_str("\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml\"/>")?;
        }
        for (part_name, ct) in &extra_content_types {
            w.push_str("<Override PartName=\"")?;
            w.write_escaped_attr(part_name)?;
            w.push_str("\" ContentType=\"")?;
            w.write_escaped_attr(ct)?;
            w.push_str("\"/>")?;
        }
        w.push_str(&property_types)?;
        for &(_, id, cache) in &pivots {
            for (dir, part) in [
                ("pivotTables", "pivotTable"),
                ("pivotCache", "pivotCacheDefinition"),
                ("pivotCache", "pivotCacheRecords"),
            ] {
                if id != cache && dir == "pivotCache" {
                    continue;
                }
                w.push_str(&format!(r#"<Override PartName="/xl/{dir}/{part}{id}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.{part}+xml"/>"#))?;
            }
        }
        w.push_str("</Types>")?;
    }
    {
        zip.start_file("_rels/.rels", opts)
            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
        let mut w = BudgetZipWriter::new(&mut zip, &mut total_uncompressed);
        w.charge_nodes(3)?;
        w.push_str(&format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
             <Relationships xmlns=\"{REL_NS}\">\
             <Relationship Id=\"rId1\" Type=\"{WORKBOOK_REL_TYPE}\" Target=\"xl/workbook.xml\"/>\
             {property_rels}</Relationships>"
        ))?;
    }
    let cursor = zip
        .finish()
        .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
    Ok(cursor.into_inner())
}

/// Options controlling RFC 4180 CSV / TSV serialization.
#[derive(Debug, Clone, Copy)]
pub struct CsvExportOptions {
    /// Field delimiter (`b','` for CSV, `b'\t'` for TSV).
    pub delimiter: u8,
    /// Format numbers with a decimal comma and the workbook's grouping sign.
    /// Use a semicolon delimiter for CSV and a tab for TSV.
    pub decimal_comma: bool,
    /// Prepend UTF-8 BOM (`0xEF 0xBB 0xBF`) so Excel auto-detects Arabic UTF-8 CSV files.
    pub utf8_bom: bool,
    /// Prefix cells starting with `=`, `+`, `-`, `@`, `\t`, or `\r` with `'` to neutralize CSV
    /// formula injection when opened in legacy spreadsheet apps.
    pub neutralize_formula_injection: bool,
    /// Hard cap on exported cells (`max_rows * max_cols`).
    pub max_cells: usize,
    /// Hard cap on serialized delimited output bytes (default 32 MiB).
    pub max_output_bytes: usize,
    /// Explicitly permit exporting a truncated workbook (default `false`, fail-closed).
    pub allow_partial: bool,
}

impl CsvExportOptions {
    /// The default, with room for all that this workbook may hold by the limits that it was
    /// opened with.
    pub fn for_workbook(wb: &Workbook) -> Self {
        let usual = Self::default();
        let bytes = usize::try_from(wb.limits.max_entry_uncompressed_bytes);
        Self {
            max_cells: usual.max_cells.max(wb.limits.max_materialized_cells),
            max_output_bytes: usual.max_output_bytes.max(bytes.unwrap_or(usize::MAX)),
            ..usual
        }
    }
}

impl Default for CsvExportOptions {
    fn default() -> Self {
        Self {
            delimiter: b',',
            decimal_comma: false,
            utf8_bom: true,
            neutralize_formula_injection: false,
            max_cells: 1_000_000,
            max_output_bytes: 32 * 1024 * 1024,
            allow_partial: false,
        }
    }
}

/// Write a chart, picture or other drawing part. Opening refuses a part that is
/// compressed more than 100 times, so such a part is compressed less.
pub(crate) fn write_drawing_part(
    zip: &mut ZipWriter<Cursor<Vec<u8>>>,
    path: &str,
    data: &[u8],
) -> Result<()> {
    let failed = |e: zip::result::ZipError| JadawelError::MalformedArchive(e.to_string());
    let limits = crate::security::SecurityLimits::default();
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    if (data.len() as u64) < limits.min_bytes_for_ratio_check {
        zip.start_file(path, deflated).map_err(failed)?;
        zip.write_all(data)?;
        return Ok(());
    }
    for options in [deflated, deflated.compression_level(Some(1))] {
        let mut single = ZipWriter::new(Cursor::new(Vec::new()));
        single.start_file(path, options).map_err(failed)?;
        single.write_all(data)?;
        let mut single = single.finish_into_readable().map_err(failed)?;
        let entry = single.by_index_raw(0).map_err(failed)?;
        let ratio = data.len() as f64 / entry.compressed_size().max(1) as f64;
        if ratio <= limits.max_compression_ratio {
            return zip.raw_copy_file(entry).map_err(failed);
        }
    }
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file(path, stored).map_err(failed)?;
    zip.write_all(data)?;
    Ok(())
}

/// How many bytes go through a writer.
struct Counted<W> {
    out: W,
    bytes: u64,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let count = self.out.write(data)?;
        self.bytes += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// Make a large part without having its text as a whole. The result is a package with only
/// this part, for [`add_packed_part`]. Like [`write_drawing_part`] it compresses less what
/// would be refused, so `write` may be called more than once, and does the same each time.
pub(crate) fn packed_part(write: &mut dyn FnMut(&mut dyn Write) -> Result<()>) -> Result<Vec<u8>> {
    let failed = |e: zip::result::ZipError| JadawelError::MalformedArchive(e.to_string());
    let limits = SecurityLimits::default();
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut packed = Vec::new();
    for options in [deflated, deflated.compression_level(Some(1)), stored] {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("part", options).map_err(failed)?;
        let counted = Counted {
            out: &mut zip,
            bytes: 0,
        };
        let mut out = std::io::BufWriter::with_capacity(64 * 1024, counted);
        write(&mut out)?;
        out.flush()?;
        let bytes = out.get_ref().bytes;
        drop(out);
        packed = zip.finish().map_err(failed)?.into_inner();
        let mut single = ZipArchive::new(Cursor::new(&packed[..])).map_err(failed)?;
        let size = single.by_index_raw(0).map_err(failed)?.compressed_size();
        let ratio = bytes as f64 / size.max(1) as f64;
        tracing::debug!(bytes, size, "compressed a part while it was made");
        if bytes < limits.min_bytes_for_ratio_check || ratio <= limits.max_compression_ratio {
            break;
        }
    }
    Ok(packed)
}

/// Put a part from [`packed_part`] into a package.
pub(crate) fn add_packed_part(
    zip: &mut ZipWriter<Cursor<Vec<u8>>>,
    path: &str,
    packed: &[u8],
) -> Result<()> {
    let failed = |e: zip::result::ZipError| JadawelError::MalformedArchive(e.to_string());
    let mut single = ZipArchive::new(Cursor::new(packed)).map_err(failed)?;
    let part = single.by_index_raw(0).map_err(failed)?;
    zip.raw_copy_file_rename(part, path).map_err(failed)
}

/// Options controlling GitHub Flavored Markdown (GFM) table export.
#[derive(Debug, Clone, Copy)]
pub struct MarkdownExportOptions {
    /// Hard cap on exported cells (`rows * cols`).
    pub max_cells: usize,
    /// Hard cap on serialized UTF-8 output bytes (default 32 MiB).
    pub max_output_bytes: usize,
    /// Explicitly permit exporting a truncated workbook (default `false`, fail-closed).
    pub allow_partial: bool,
}

impl MarkdownExportOptions {
    /// See [`CsvExportOptions::for_workbook`].
    pub fn for_workbook(wb: &Workbook) -> Self {
        let sizes = CsvExportOptions::for_workbook(wb);
        Self {
            max_cells: sizes.max_cells,
            max_output_bytes: sizes.max_output_bytes,
            ..Self::default()
        }
    }
}

impl Default for MarkdownExportOptions {
    fn default() -> Self {
        Self {
            max_cells: 1_000_000,
            max_output_bytes: 32 * 1024 * 1024,
            allow_partial: false,
        }
    }
}

fn escape_markdown_cell(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len());
    for ch in normalized.chars() {
        match ch {
            '|' => out.push_str(r"\|"),
            '\n' => out.push_str("<br>"),
            _ => out.push(ch),
        }
    }
    out
}

fn markdown_column_marker(
    wb: &Workbook,
    sheet: &crate::model::Sheet,
    col: u32,
    rows: u32,
) -> &'static str {
    let mut left_votes = 0usize;
    let mut center_votes = 0usize;
    let mut right_votes = 0usize;
    let mut num_count = 0usize;
    let mut non_empty_data = 0usize;

    let data_start = if rows > 1 { 1 } else { 0 };
    for r in data_start..rows {
        let Some(cell) = sheet.get_cell(r, col) else {
            continue;
        };
        if !cell.value.is_empty() {
            non_empty_data += 1;
            if matches!(cell.value, CellValue::Number(_)) {
                num_count += 1;
            }
        }
        match wb.style(cell.style_id).alignment.horizontal {
            HorizontalAlign::Left => left_votes += 1,
            HorizontalAlign::Center | HorizontalAlign::CenterContinuous => center_votes += 1,
            HorizontalAlign::Right => right_votes += 1,
            _ => {}
        }
    }

    if center_votes > 0 && center_votes >= left_votes && center_votes >= right_votes {
        return ":---:";
    }
    if right_votes > 0 && right_votes >= left_votes {
        return "---:";
    }
    if left_votes > 0 {
        return ":---";
    }
    if rows > 1 {
        if let Some(header) = sheet.get_cell(0, col) {
            match wb.style(header.style_id).alignment.horizontal {
                HorizontalAlign::Center | HorizontalAlign::CenterContinuous => return ":---:",
                HorizontalAlign::Right => return "---:",
                HorizontalAlign::Left => return ":---",
                _ => {}
            }
        }
    }
    if num_count > 0 && num_count == non_empty_data {
        "---:"
    } else {
        ":---"
    }
}

/// Export worksheet `sheet_idx` as a GitHub Flavored Markdown (GFM) pipe table.
#[tracing::instrument(skip_all, fields(sheet_idx, format = "md"))]
pub fn write_markdown(
    wb: &Workbook,
    sheet_idx: usize,
    opts: MarkdownExportOptions,
) -> Result<Vec<u8>> {
    if !opts.allow_partial
        && (!wb.truncation_warnings.is_empty() || wb.sheets.iter().any(|s| s.truncated))
    {
        return Err(JadawelError::SecurityLimit(
            "refusing to export truncated workbook to Markdown".to_string(),
        ));
    }
    let sheet = wb
        .sheets
        .get(sheet_idx)
        .ok_or_else(|| JadawelError::MalformedContent("sheet index out of bounds".to_string()))?;
    if !sheet.is_visible() {
        return Err(JadawelError::MalformedContent(
            "Show the sheet before exporting it.".into(),
        ));
    }
    if sheet.cells.is_empty() {
        tracing::info!(
            format = "md",
            rows = 0,
            cols = 0,
            bytes = 0,
            "exported markdown table"
        );
        return Ok(Vec::new());
    }
    let rows = sheet.max_row + 1;
    let cols = sheet.max_col + 1;
    if u64::from(rows).saturating_mul(u64::from(cols)) > opts.max_cells as u64 {
        return Err(JadawelError::SecurityLimit(
            "markdown export cell count exceeds cap".to_string(),
        ));
    }

    let mut out = String::new();
    let push_row = |out: &mut String, r: u32| -> Result<()> {
        out.push('|');
        for c in 0..cols {
            let text = sheet.formatted_cell_text(r, c, wb);
            out.push(' ');
            out.push_str(&escape_markdown_cell(&text));
            out.push_str(" |");
            if out.len() > opts.max_output_bytes {
                return Err(JadawelError::SecurityLimit(
                    "markdown export output exceeds byte budget".to_string(),
                ));
            }
        }
        out.push('\n');
        Ok(())
    };

    // Header row (row 0).
    push_row(&mut out, 0)?;

    // Alignment delimiter row.
    out.push('|');
    for c in 0..cols {
        out.push(' ');
        out.push_str(markdown_column_marker(wb, sheet, c, rows));
        out.push_str(" |");
    }
    out.push('\n');
    if out.len() > opts.max_output_bytes {
        return Err(JadawelError::SecurityLimit(
            "markdown export output exceeds byte budget".to_string(),
        ));
    }

    // Body rows (1..rows).
    for r in 1..rows {
        push_row(&mut out, r)?;
    }

    tracing::info!(
        format = "md",
        rows,
        cols,
        bytes = out.len(),
        "exported markdown table"
    );
    Ok(out.into_bytes())
}

/// Export worksheet `sheet_idx` as RFC 4180 CSV or TSV bytes.
#[tracing::instrument(skip_all, fields(sheet_idx, format = if opts.delimiter == b'\t' { "tsv" } else { "csv" }))]
pub fn write_delimited(wb: &Workbook, sheet_idx: usize, opts: CsvExportOptions) -> Result<Vec<u8>> {
    write_text(
        wb,
        sheet_idx,
        opts.delimiter as char,
        if opts.utf8_bom {
            crate::parser::csv::Coding::Utf8Bom
        } else {
            crate::parser::csv::Coding::Utf8
        },
        opts,
    )
}

/// Export the active sheet. Refuse lossy conversions before replacing a file.
pub fn write_text(
    wb: &Workbook,
    sheet_idx: usize,
    delim_ch: char,
    coding: crate::parser::csv::Coding,
    opts: CsvExportOptions,
) -> Result<Vec<u8>> {
    use crate::parser::csv::Coding;
    if !crate::parser::csv::valid_separator(delim_ch) {
        return Err(JadawelError::MalformedContent("Invalid separator".into()));
    }
    let finish = |out: Vec<u8>| -> Result<Vec<u8>> {
        let bytes = match coding {
            Coding::Utf8 | Coding::Utf8Bom | Coding::Auto => out,
            _ => {
                let text = std::str::from_utf8(&out)
                    .map_err(|_| JadawelError::MalformedContent("Invalid UTF-8".into()))?;
                match coding {
                    Coding::Utf16Le | Coding::Utf16Be => std::iter::once(0xfeff)
                        .chain(text.encode_utf16())
                        .flat_map(|unit| {
                            if coding == Coding::Utf16Le {
                                unit.to_le_bytes()
                            } else {
                                unit.to_be_bytes()
                            }
                        })
                        .collect(),
                    Coding::Windows1256 => {
                        let (encoded, _, loss) = encoding_rs::WINDOWS_1256.encode(text);
                        if loss {
                            return Err(JadawelError::MalformedContent(
                                "Cannot encode as Windows-1256".into(),
                            ));
                        }
                        encoded.into_owned()
                    }
                    _ => return Err(JadawelError::UnsupportedFormat),
                }
            }
        };
        if bytes.len() > opts.max_output_bytes {
            return Err(JadawelError::SecurityLimit(
                "delimited export output exceeds byte budget".into(),
            ));
        }
        Ok(bytes)
    };
    if !opts.allow_partial
        && (!wb.truncation_warnings.is_empty() || wb.sheets.iter().any(|s| s.truncated))
    {
        return Err(JadawelError::SecurityLimit(
            "refusing to export truncated workbook to CSV/TSV".to_string(),
        ));
    }
    let sheet = wb
        .sheets
        .get(sheet_idx)
        .ok_or_else(|| JadawelError::MalformedContent("sheet index out of bounds".to_string()))?;
    if !sheet.is_visible() {
        return Err(JadawelError::MalformedContent(
            "Show the sheet before exporting it.".into(),
        ));
    }
    let mut out: Vec<u8> = Vec::new();
    if coding == Coding::Utf8Bom {
        out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    if out.len() > opts.max_output_bytes {
        return Err(JadawelError::SecurityLimit(
            "delimited export output exceeds byte budget".to_string(),
        ));
    }
    if sheet.cells.is_empty() {
        return finish(out);
    }
    let rows = sheet.max_row + 1;
    let cols = sheet.max_col + 1;
    if u64::from(rows).saturating_mul(u64::from(cols)) > opts.max_cells as u64 {
        return Err(JadawelError::SecurityLimit(
            "delimited export cell count exceeds cap".to_string(),
        ));
    }
    tracing::debug!(
        decimal_comma = opts.decimal_comma,
        "exporting delimited text"
    );
    let signs = wb.region.for_decimal_csv().signs();
    let mut buffer = [0; 4];
    let separator = delim_ch.encode_utf8(&mut buffer).as_bytes();
    for r in 0..rows {
        if r > 0 {
            out.extend_from_slice(b"\r\n");
        }
        for c in 0..cols {
            if c > 0 {
                out.extend_from_slice(separator);
            }
            let raw = if opts.decimal_comma {
                sheet
                    .get_cell(r, c)
                    .map(|cell| {
                        crate::numfmt::format_value_with(
                            &cell.value,
                            wb.format_code_for(cell.style_id),
                            wb.date_1904,
                            signs,
                        )
                        .text
                    })
                    .unwrap_or_default()
            } else {
                sheet.formatted_cell_text(r, c, wb)
            };
            let is_plain_numeric = matches!(
                sheet.get_cell(r, c).map(|cell| &cell.value),
                Some(CellValue::Number(_))
            ) && if opts.decimal_comma {
                crate::parser::csv::regional_number(&raw, wb.region.for_decimal_csv()).is_some()
            } else {
                raw.trim().parse::<f64>().is_ok_and(f64::is_finite)
            };
            let dangerous_prefix = !is_plain_numeric
                && raw
                    .chars()
                    .next()
                    .is_some_and(|ch| matches!(ch, '=' | '+' | '-' | '@' | '\t' | '\r' | '\n'));
            let field = if opts.neutralize_formula_injection && dangerous_prefix {
                format!("'{raw}")
            } else {
                raw
            };
            let id = field.len() >= 16
                && field.bytes().all(|b| b.is_ascii_digit())
                && matches!(
                    sheet.get_cell(r, c).map(|cell| &cell.value),
                    Some(CellValue::Text(_))
                );
            let needs_quote = id
                || field.contains(delim_ch)
                || field.contains('"')
                || field.contains('\n')
                || field.contains('\r');
            if needs_quote {
                out.push(b'"');
                for b in field.as_bytes() {
                    if *b == b'"' {
                        out.extend_from_slice(b"\"\"");
                    } else {
                        out.push(*b);
                    }
                }
                out.push(b'"');
            } else {
                out.extend_from_slice(field.as_bytes());
            }
            if out.len() > opts.max_output_bytes {
                return Err(JadawelError::SecurityLimit(
                    "delimited export output exceeds byte budget".to_string(),
                ));
            }
        }
    }
    let result = finish(out)?;
    tracing::info!(
        format = if delim_ch == '\t' { "tsv" } else { "csv" },
        rows,
        cols,
        bytes = result.len(),
        "exported delimited text"
    );
    Ok(result)
}

/// Atomically write raw bytes to `target` using exclusive temporary-file creation (`create_new`),
/// fsync, rename, and source-file identity protection.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_bytes_atomic(
    bytes: &[u8],
    target: &Path,
    protected_input: Option<&Path>,
    allow_overwrite: bool,
) -> Result<()> {
    if protected_input.is_some_and(|src| same_file_identity(src, target)) {
        return Err(JadawelError::SecurityLimit(
            "refusing to overwrite protected input workbook".to_string(),
        ));
    }
    if !allow_overwrite && target.exists() {
        return Err(JadawelError::SecurityLimit(
            "destination file already exists (pass --force to overwrite)".to_string(),
        ));
    }
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("workbook.xlsx");
    let pid = std::process::id();
    let existing_perms = if allow_overwrite {
        fs::metadata(target).ok().map(|m| m.permissions())
    } else {
        None
    };
    let mut created: Option<(PathBuf, fs::File)> = None;
    for attempt in 0u32..64 {
        let candidate = parent.join(format!(".{stem}.tmp.{pid}.{attempt}"));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(file) => {
                created = Some((candidate, file));
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }
    let Some((temp, mut file)) = created else {
        return Err(JadawelError::SecurityLimit(
            "failed to allocate unique temporary file".to_string(),
        ));
    };
    let write_res = file
        .write_all(bytes)
        .and_then(|_| {
            if let Some(perms) = existing_perms {
                file.set_permissions(perms)?;
            }
            Ok(())
        })
        .and_then(|_| file.sync_all());
    if let Err(err) = write_res {
        drop(file);
        let _ = fs::remove_file(&temp);
        return Err(err.into());
    }
    drop(file);
    #[cfg(windows)]
    if let Some(source) = protected_input.filter(|_| ExcelKind::of(target).is_some()) {
        copy_download_mark(source, &temp);
    }
    if allow_overwrite {
        if let Err(err) = fs::rename(&temp, target) {
            let _ = fs::remove_file(&temp);
            return Err(err.into());
        }
    } else {
        let published = crate::new_name::publish(&temp, target);
        if published.is_err() {
            let _ = fs::remove_file(&temp);
        }
        match published {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(JadawelError::SecurityLimit(
                    "destination file already exists (pass --force to overwrite)".to_string(),
                ));
            }
            Err(err) => return Err(err.into()),
        }
    }
    #[cfg(unix)]
    {
        // The file is there, also on a drive that cannot flush a folder.
        let _ = fs::File::open(parent).and_then(|dir| dir.sync_all());
    }
    Ok(())
}

/// Windows marks files from the internet, and Excel does not run the macros of those. A copy
/// must not get around that. Some disks have no marks, so this may have nothing to do.
#[cfg(windows)]
fn copy_download_mark(source: &Path, copy: &Path) {
    use std::io::Read;
    let mark = |path: &Path| {
        let mut name = path.as_os_str().to_owned();
        name.push(":Zone.Identifier");
        name
    };
    let mut text = Vec::new();
    let read = fs::File::open(mark(source)).and_then(|file| {
        // It has a few lines.
        file.take(64 * 1024).read_to_end(&mut text)
    });
    if read.is_ok() {
        if let Err(error) = fs::write(mark(copy), &text) {
            tracing::warn!(kind = ?error.kind(), "the download mark was not copied");
        }
    }
}

/// Atomically save a [`Workbook`] to `target`, as the kind of Excel file that its extension
/// names and otherwise as `.xlsx`, refusing to silently clobber
/// `protected_input` when provided and refusing to overwrite an existing file unless
/// `allow_overwrite` is `true`.
#[cfg(not(target_arch = "wasm32"))]
pub fn save_xlsx_atomic(
    wb: &Workbook,
    target: &Path,
    protected_input: Option<&Path>,
    allow_overwrite: bool,
) -> Result<()> {
    if target
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("xls") || e.eq_ignore_ascii_case("xlsb"))
    {
        return Err(JadawelError::MalformedContent(
            "Save a copy as .xlsx".into(),
        ));
    }
    let bytes = write_excel(wb, ExcelKind::of(target).unwrap_or_default())?;
    write_bytes_atomic(&bytes, target, protected_input, allow_overwrite)
}

/// Whether both are one file. Only to refuse something, never to permit a write.
#[cfg(not(target_arch = "wasm32"))]
pub fn same_file_identity(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if fs::canonicalize(a)
        .ok()
        .zip(fs::canonicalize(b).ok())
        .is_some_and(|(ca, cb)| ca == cb)
    {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fs::metadata(a)
            .ok()
            .zip(fs::metadata(b).ok())
            .is_some_and(|(ma, mb)| ma.dev() == mb.dev() && ma.ino() == mb.ino())
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{EditSession, StylePatch};
    #[cfg(not(target_arch = "wasm32"))]
    use crate::new_name::stick;
    use crate::parser::parse_bytes;
    use crate::security::SecurityLimits;

    /// USB sticks with exFAT or FAT32 refuse every hard link.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_new_file_is_saved_without_hard_links() {
        let folder = std::env::temp_dir().join(format!("jadawel-stick-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        let count = || fs::read_dir(&folder).unwrap().count();
        let session = EditSession::new_blank(false);
        let (book, text) = (folder.join("مصنف.xlsx"), folder.join("مصنف.csv"));
        stick::pretend(|| save_xlsx_atomic(session.workbook(), &book, None, false)).unwrap();
        stick::pretend(|| write_bytes_atomic(b"1,2", &text, None, false)).unwrap();
        let limits = SecurityLimits::default();
        parse_bytes(&fs::read(&book).unwrap(), Some("a.xlsx"), &limits).unwrap();
        // One that is there stays, and nothing is left beside it.
        assert!(write_bytes_atomic(b"late", &text, None, false).is_err());
        // Not even one that came after the look at the name.
        let late = folder.join("late");
        fs::write(&late, b"late").unwrap();
        assert!(stick::pretend(|| crate::new_name::publish(&late, &text)).is_err());
        fs::remove_file(&late).unwrap();
        assert_eq!(fs::read(&text).unwrap(), b"1,2");
        assert_eq!(count(), 2);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_new_file_is_saved_in_a_folder_with_a_long_path() {
        let root = std::env::temp_dir().join(format!("jadawel-long-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let folder = (0..6).fold(root.clone(), |path, _| {
            path.join("long name ".repeat(5) + "x")
        });
        assert!(folder.as_os_str().len() > 300);
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("new.csv");
        write_bytes_atomic(b"whole", &file, None, false).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"whole");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn xlsx_round_trip_preserves_arabic_rtl_formulas_styles_merges_and_freeze_panes() {
        let mut s = EditSession::new_blank(true);
        s.rename_sheet(0, "الميزانية").unwrap();
        s.set_freeze_panes(0, 1, 1).unwrap();
        s.set_cell_input(0, 0, 0, "البند & <ملاحظات>").unwrap();
        s.set_cell_input(0, 0, 1, "القيمة").unwrap();
        s.set_cell_input(0, 1, 0, "رواتب").unwrap();
        s.set_cell_input(0, 1, 1, "1500").unwrap();
        s.set_cell_input(0, 2, 0, "إيجار").unwrap();
        s.set_cell_input(0, 2, 1, "500").unwrap();
        s.set_cell_input(0, 3, 0, "الإجمالي").unwrap();
        s.set_cell_input(0, 3, 1, "=SUM(B2:B3)").unwrap();
        s.set_range_style(
            0,
            0,
            0,
            0,
            1,
            &StylePatch {
                bold: Some(true),
                fill_color: Some(Some(Color::rgb(230, 240, 255))),
                ..Default::default()
            },
        )
        .unwrap();
        s.merge_cells(0, 4, 0, 4, 1).unwrap();
        s.set_col_width(0, 0, 140.0).unwrap();

        let xlsx = write_xlsx(s.workbook()).expect("write_xlsx succeeds");
        let reopened = parse_bytes(&xlsx, Some("budget.xlsx"), &SecurityLimits::default())
            .expect("reopen xlsx");
        assert_eq!(reopened.sheets.len(), 1);
        let sh = &reopened.sheets[0];
        assert_eq!(sh.name, "الميزانية");
        assert!(sh.right_to_left);
        assert_eq!(sh.freeze_panes.frozen_rows, 1);
        assert_eq!(sh.freeze_panes.frozen_cols, 1);
        assert_eq!(
            sh.get_cell(0, 0).unwrap().value,
            CellValue::text("البند & <ملاحظات>")
        );
        let total = sh.get_cell(3, 1).unwrap();
        assert_eq!(total.formula.as_deref(), Some("SUM(B2:B3)"));
        assert_eq!(total.value, CellValue::Number(2000.0));
        assert!(
            reopened
                .style(sh.get_cell(0, 0).unwrap().style_id)
                .font
                .bold
        );
        assert_eq!(
            reopened
                .style(sh.get_cell(0, 0).unwrap().style_id)
                .fill
                .background,
            Some(Color::rgb(230, 240, 255))
        );
        assert_eq!(sh.merged_cells.len(), 1);

        // CSV export with formula injection neutralization + UTF-8 BOM (preserving negative numbers).
        s.set_cell_input(0, 5, 0, "+cmd|' /C calc'!A0").unwrap();
        s.set_cell_input(0, 5, 1, "-42.5").unwrap();
        let csv_bytes = write_delimited(
            s.workbook(),
            0,
            CsvExportOptions {
                delimiter: b',',
                utf8_bom: true,
                neutralize_formula_injection: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(csv_bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        let csv_str = std::str::from_utf8(&csv_bytes[3..]).unwrap();
        assert!(csv_str.contains("الميزانية") || csv_str.contains("البند & <ملاحظات>"));
        assert!(csv_str.contains("2000"));
        assert!(csv_str.contains("'+cmd|' /C calc'!A0"));
        assert!(csv_str.contains(",-42.5"));
        assert!(!csv_str.contains("'-42.5"));

        // Column width 140px round-trips back to exact 140px without drift.
        assert_eq!(sh.columns.get(&0).and_then(|c| c.width_px), Some(140.0));

        // Truncated workbook refuses delimited export unless allow_partial is set.
        let mut trunc_wb = s.workbook().clone();
        trunc_wb.truncation_warnings.push("truncated".to_string());
        assert!(write_delimited(&trunc_wb, 0, CsvExportOptions::default()).is_err());
        assert!(write_delimited(
            &trunc_wb,
            0,
            CsvExportOptions {
                allow_partial: true,
                ..Default::default()
            }
        )
        .is_ok());

        #[cfg(not(target_arch = "wasm32"))]
        {
            // Atomic save protects source input and existing files unless allow_overwrite is true.
            let dir =
                std::env::temp_dir().join(format!("jadawel-save-test-{}", std::process::id()));
            let _ = fs::create_dir_all(&dir);
            let src = dir.join("orig.xlsx");
            let dst = dir.join("copy.xlsx");
            let _ = fs::remove_file(&src);
            let _ = fs::remove_file(&dst);
            save_xlsx_atomic(s.workbook(), &src, None, false).unwrap();
            assert!(save_xlsx_atomic(s.workbook(), &src, None, false).is_err());
            assert!(save_xlsx_atomic(s.workbook(), &src, Some(&src), true).is_err());
            save_xlsx_atomic(s.workbook(), &dst, Some(&src), false).unwrap();
            let disk_wb = parse_bytes(
                &fs::read(&dst).unwrap(),
                Some("copy.xlsx"),
                &SecurityLimits::default(),
            )
            .unwrap();
            assert_eq!(disk_wb.sheets[0].name, "الميزانية");
            let _ = fs::remove_file(&src);
            let _ = fs::remove_file(&dst);
            let _ = fs::remove_dir(&dir);
        }

        // Cross-sheet formula shifting, range shrinking, sheet rename, and branching dirty state.
        let mut cs = EditSession::new_blank(false);
        cs.set_cell_input(0, 0, 0, "10").unwrap();
        cs.set_cell_input(0, 1, 0, "20").unwrap();
        cs.set_cell_input(0, 2, 0, "30").unwrap();
        cs.set_cell_input(0, 3, 0, "=SUM(A1:A3)").unwrap();
        let s2 = cs.add_sheet("Summary", false).unwrap();
        cs.set_cell_input(s2, 0, 0, "=Sheet1!A2*2").unwrap();
        cs.mark_saved();
        assert!(!cs.is_dirty());
        // Delete row 0 of Sheet1 -> SUM(A1:A3) shrinks to SUM(A1:A2) (50) and Summary!A1 shifts to Sheet1!A1*2 (40)!
        cs.delete_rows(0, 0, 1).unwrap();
        assert_eq!(
            cs.workbook().sheets[0]
                .get_cell(2, 0)
                .unwrap()
                .formula
                .as_deref(),
            Some("SUM(A1:A2)")
        );
        assert_eq!(
            cs.workbook().sheets[0].get_cell(2, 0).unwrap().value,
            CellValue::Number(50.0)
        );
        assert_eq!(
            cs.workbook().sheets[1]
                .get_cell(0, 0)
                .unwrap()
                .formula
                .as_deref(),
            Some("Sheet1!A1*2")
        );
        assert_eq!(
            cs.workbook().sheets[1].get_cell(0, 0).unwrap().value,
            CellValue::Number(40.0)
        );
        // Rename Sheet1 -> Data updates Summary!A1 formula.
        cs.rename_sheet(0, "Data").unwrap();
        assert_eq!(
            cs.workbook().sheets[1]
                .get_cell(0, 0)
                .unwrap()
                .formula
                .as_deref(),
            Some("Data!A1*2")
        );
        // Branching dirty state: save -> undo -> different edit stays dirty.
        cs.mark_saved();
        assert!(cs.undo());
        assert!(cs.is_dirty());
        cs.set_cell_input(0, 5, 0, "00123").unwrap();
        assert!(cs.is_dirty());
        assert_eq!(
            cs.workbook().sheets[0].get_cell(5, 0).unwrap().value,
            CellValue::text("00123")
        );
    }

    #[test]
    fn round3_regressions_numfmt_max_richtext_dedup_defined_names_and_csv_guards() {
        // 1. Custom numFmtId == u32::MAX + wb.number_formats resolution never loops infinitely.
        let mut wb = Workbook::new("numfmt", crate::model::SourceFormat::Xlsx);
        wb.sheets.push(crate::model::Sheet::new("Sheet1"));
        wb.number_formats
            .insert(164, std::sync::Arc::from("#,##0.00"));
        let st1 = crate::model::CellStyle {
            num_fmt_id: u32::MAX,
            num_fmt_code: Some(std::sync::Arc::from("0.000")),
            ..Default::default()
        };
        wb.styles.push(st1);
        let st2 = crate::model::CellStyle {
            num_fmt_id: u32::MAX, // collides with st1's ID -> must allocate lower free ID!
            num_fmt_code: Some(std::sync::Arc::from("0.0000")),
            ..Default::default()
        };
        wb.styles.push(st2);
        let st3 = crate::model::CellStyle {
            num_fmt_id: 164, // resolved via wb.number_formats!
            ..Default::default()
        };
        wb.styles.push(st3);
        let bytes = write_xlsx(&wb).expect("u32::MAX numFmtId must allocate cleanly");
        let parsed = parse_bytes(&bytes, Some("nf.xlsx"), &SecurityLimits::default()).unwrap();
        assert!(parsed.styles.len() >= 4);

        // 2. Identical RichText cells deduplicate in SST (count=2, uniqueCount=1).
        let mut rwb = Workbook::new("rich", crate::model::SourceFormat::Xlsx);
        let mut sh = crate::model::Sheet::new("Sheet1");
        let runs: std::sync::Arc<[crate::model::RichTextRun]> =
            std::sync::Arc::from(vec![crate::model::RichTextRun {
                text: std::sync::Arc::from("Bold"),
                font: None,
            }]);
        sh.set_cell(
            0,
            0,
            crate::model::Cell {
                value: CellValue::RichText(runs.clone()),
                ..Default::default()
            },
        );
        sh.set_cell(
            1,
            0,
            crate::model::Cell {
                value: CellValue::RichText(runs),
                ..Default::default()
            },
        );
        rwb.sheets.push(sh);
        let rbytes = write_xlsx(&rwb).unwrap();
        let mut rz = zip::ZipArchive::new(Cursor::new(&rbytes)).unwrap();
        let mut sst_str = String::new();
        std::io::Read::read_to_string(
            &mut rz.by_name("xl/sharedStrings.xml").unwrap(),
            &mut sst_str,
        )
        .unwrap();
        assert!(
            sst_str.contains("count=\"2\" uniqueCount=\"1\""),
            "got: {sst_str}"
        );

        // 3. Defined names update on row insert & sheet rename, and spaced ranges `A1 : A3` rewrite!
        let mut ds = EditSession::new_blank(false);
        ds.set_cell_input(0, 0, 0, "10").unwrap();
        ds.set_cell_input(0, 1, 0, "20").unwrap();
        ds.set_cell_input(0, 2, 0, "30").unwrap();
        ds.set_cell_input(0, 3, 0, "=SUM(Sheet1!A1 : A3)").unwrap();
        // Seed a defined name pointing to Sheet1!$A$2.
        let mut wb_dn = ds.workbook().clone();
        wb_dn
            .defined_names
            .insert("MyRate".to_string(), "Sheet1!$A$2".to_string());
        let mut ds = EditSession::from_workbook(wb_dn);
        ds.insert_rows(0, 0, 1).unwrap();
        assert_eq!(
            ds.workbook()
                .defined_names
                .get("MyRate")
                .map(String::as_str),
            Some("Sheet1!$A$3")
        );
        assert_eq!(
            ds.workbook().sheets[0]
                .get_cell(4, 0)
                .unwrap()
                .formula
                .as_deref(),
            Some("SUM(Sheet1!A2:A4)")
        );
        ds.rename_sheet(0, "Rates").unwrap();
        assert_eq!(
            ds.workbook()
                .defined_names
                .get("MyRate")
                .map(String::as_str),
            Some("Rates!$A$3")
        );

        // 4. Deleting sole rightmost row recomputes max_col too.
        let mut ex = EditSession::new_blank(false);
        ex.set_cell_input(0, 0, 0, "a").unwrap();
        ex.set_cell_input(0, 1, 5, "far").unwrap();
        assert_eq!(ex.workbook().sheets[0].max_col, 5);
        ex.delete_rows(0, 1, 1).unwrap();
        assert_eq!(ex.workbook().sheets[0].max_col, 0);

        // 5. Numeric cell formatted with dangerous literal prefix is neutralized in CSV,
        //    and empty CSV respects max_output_bytes even with UTF-8 BOM.
        let mut cwb = Workbook::new("csv", crate::model::SourceFormat::Xlsx);
        let mut csh = crate::model::Sheet::new("Sheet1");
        let bad_fmt = crate::model::CellStyle {
            num_fmt_id: 165,
            num_fmt_code: Some(std::sync::Arc::from("\"=CMD|\"0")),
            ..Default::default()
        };
        let sid = cwb.add_style(bad_fmt);
        let mut num_cell = crate::model::Cell {
            value: CellValue::Number(5.0),
            ..Default::default()
        };
        num_cell.style_id = sid;
        csh.set_cell(0, 0, num_cell);
        cwb.sheets.push(csh);
        let csv_out = write_delimited(
            &cwb,
            0,
            CsvExportOptions {
                neutralize_formula_injection: true,
                ..Default::default()
            },
        )
        .unwrap();
        let csv_txt = String::from_utf8(csv_out).unwrap();
        assert!(
            csv_txt.contains("'=CMD|5"),
            "formatted numeric formula prefix must be neutralized, got: {csv_txt:?}"
        );

        let empty_wb = EditSession::new_blank(false);
        assert!(write_delimited(
            empty_wb.workbook(),
            0,
            CsvExportOptions {
                max_output_bytes: 2,
                ..Default::default()
            }
        )
        .is_err());

        // 6. Leading/trailing apostrophe sheet names rejected.
        let mut ns = EditSession::new_blank(false);
        assert!(ns.add_sheet("'Bad", false).is_err());
        assert!(ns.add_sheet("Bad'", false).is_err());

        // 7. Unqualified defined names shift on sheet 0 insert, and textRotation/sheetFormatPr/row+col default style round-trip!
        let mut uwb = Workbook::new("round4", crate::model::SourceFormat::Xlsx);
        let mut ush = crate::model::Sheet::new("Sheet1");
        ush.default_row_height_px = 36.0;
        ush.default_col_width_px = 140.0;
        let mut rot_style = crate::model::CellStyle::default();
        rot_style.alignment.text_rotation = -45;
        let rot_sid = uwb.add_style(rot_style);
        ush.rows.insert(
            0,
            crate::model::RowSpec {
                height_px: Some(40.0),
                hidden: false,
                default_style_id: Some(rot_sid),
                ..Default::default()
            },
        );
        ush.columns.insert(
            0,
            crate::model::ColumnSpec {
                width_px: Some(120.0),
                hidden: false,
                default_style_id: Some(rot_sid),
                ..Default::default()
            },
        );
        uwb.sheets.push(ush);
        uwb.defined_names.insert("LocalRef".into(), "$A$2".into());
        let mut us = EditSession::from_workbook(uwb);
        us.insert_rows(0, 0, 1).unwrap();
        assert_eq!(
            us.workbook()
                .defined_names
                .get("LocalRef")
                .map(String::as_str),
            Some("$A$3")
        );
        let fmt_bytes = write_xlsx(us.workbook()).unwrap();
        let fmt_reopened =
            parse_bytes(&fmt_bytes, Some("fmt.xlsx"), &SecurityLimits::default()).unwrap();
        assert_eq!(fmt_reopened.styles[rot_sid].alignment.text_rotation, -45);
        assert!((fmt_reopened.sheets[0].default_row_height_px - 36.0).abs() < 0.5);
        assert!((fmt_reopened.sheets[0].default_col_width_px - 140.0).abs() < 1.0);
        assert_eq!(
            fmt_reopened.sheets[0]
                .rows
                .get(&1)
                .and_then(|r| r.default_style_id),
            Some(rot_sid)
        );
        assert_eq!(
            fmt_reopened.sheets[0]
                .columns
                .get(&0)
                .and_then(|c| c.default_style_id),
            Some(rot_sid)
        );
    }

    #[test]
    fn round5_regressions_atomic_recalc_unicode_defined_names_array_dependents_and_merge_nodes() {
        // 1. Failed recalculation (array cell budget exceeded) rolls back destructive edits atomically
        //    leaving workbook, revision, and undo/redo history untouched.
        let mut big_wb = Workbook::new("atomic", crate::model::SourceFormat::Xlsx);
        let mut s0 = crate::model::Sheet::new("Main");
        // Populate 499,990 cells + an array anchor spanning 20 cells (499,990 + 19 > 500,000).
        for r in 0..499_990u32 {
            s0.cells.insert(
                (r, 0),
                crate::model::Cell {
                    value: CellValue::Number(1.0),
                    ..Default::default()
                },
            );
        }
        s0.cells.insert(
            (0, 1),
            crate::model::Cell {
                value: CellValue::Empty,
                formula: Some(std::sync::Arc::from("A1:A20*2")),
                array_range: Some(crate::model::MergedRange::clamped(0, 1, 19, 1)),
                ..Default::default()
            },
        );
        let mut s1 = crate::model::Sheet::new("DropMe");
        s1.set_cell(
            0,
            0,
            crate::model::Cell {
                value: CellValue::Number(99.0),
                ..Default::default()
            },
        );
        big_wb.sheets.push(s0);
        big_wb.sheets.push(s1);
        let mut big_sess = EditSession::from_workbook(big_wb);
        // Push one harmless non-recalc edit so undo_stack is non-empty, then verify failed delete_sheet
        // leaves sheet count, revision, and undo stack intact (and also works when workbook > 16 MiB!).
        big_sess.set_sheet_rtl(1, true).unwrap();
        let rev_before = big_sess.revision();
        let sheets_before = big_sess.workbook().sheets.len();
        let can_undo_before = big_sess.can_undo();
        assert!(
            big_sess.delete_sheet(1).is_err(),
            "delete_sheet triggering array cell-budget overflow must fail"
        );
        assert_eq!(big_sess.workbook().sheets.len(), sheets_before);
        assert_eq!(big_sess.workbook().sheets[1].name, "DropMe");
        assert_eq!(big_sess.revision(), rev_before);
        assert_eq!(big_sess.can_undo(), can_undo_before);

        // 2. Array preflight respects EvalLimits.max_steps and times out cleanly without mutating cells.
        let mut lim_wb = Workbook::new("lim", crate::model::SourceFormat::Xlsx);
        let mut lim_s = crate::model::Sheet::new("S1");
        lim_s.set_cell(
            0,
            0,
            crate::model::Cell {
                value: CellValue::Number(7.0),
                formula: Some(std::sync::Arc::from("B1:B100*2")),
                array_range: Some(crate::model::MergedRange::clamped(0, 0, 99, 0)),
                ..Default::default()
            },
        );
        lim_wb.sheets.push(lim_s);
        let tiny_limits = crate::formula::EvalLimits {
            max_steps: 5,
            ..Default::default()
        };
        let rep = crate::formula::recalculate_workbook(&mut lim_wb, &tiny_limits).unwrap();
        assert!(
            rep.timed_out,
            "array preflight must respect EvalLimits.max_steps"
        );
        assert_eq!(
            lim_wb.sheets[0].cells.len(),
            1,
            "timed-out preflight must not insert followers"
        );

        // 3. Unicode case-insensitive sheet matching in formulas (`'équipe'!A1` -> `Équipe`)
        //    and workbook-scoped unqualified defined names evaluate/rewrite consistently on sheet 1.
        let mut uni = EditSession::new_blank(false);
        uni.rename_sheet(0, "Équipe").unwrap();
        uni.add_sheet("Summary", false).unwrap();
        uni.set_cell_input(0, 0, 0, "42").unwrap(); // Équipe!A1 = 42
        uni.set_cell_input(0, 1, 0, "100").unwrap(); // Équipe!A2 = 100
        uni.set_cell_input(1, 0, 0, "='équipe'!A1").unwrap();
        assert_eq!(
            uni.workbook().sheets[1].get_cell(0, 0).unwrap().value,
            CellValue::Number(42.0),
            "Unicode case-folded sheet ref must resolve in evaluator"
        );
        let mut d_wb = uni.workbook().clone();
        d_wb.defined_names
            .insert("FirstSheetCell".into(), "$A$2".into());
        let mut ds = EditSession::from_workbook(d_wb);
        ds.set_cell_input(1, 1, 0, "=FirstSheetCell").unwrap();
        assert_eq!(
            ds.workbook().sheets[1].get_cell(1, 0).unwrap().value,
            CellValue::Number(100.0),
            "unqualified workbook-scoped defined name must resolve against sheet 0 even from sheet 1"
        );
        // Inserting a row on sheet 0 shifts `$A$2` -> `$A$3`, and sheet 1 formula still reads 100!
        ds.insert_rows(0, 0, 1).unwrap();
        assert_eq!(
            ds.workbook()
                .defined_names
                .get("FirstSheetCell")
                .map(String::as_str),
            Some("$A$3")
        );
        assert_eq!(
            ds.workbook().sheets[1].get_cell(1, 0).unwrap().value,
            CellValue::Number(100.0)
        );

        // 4. Live recalculation updates ordinary formulas depending on array-formula follower cells!
        let mut arr_wb = Workbook::new("arr_dep", crate::model::SourceFormat::Xlsx);
        let mut arr_s = crate::model::Sheet::new("S1");
        arr_s.set_cell(
            0,
            0,
            crate::model::Cell {
                value: CellValue::Number(3.0),
                ..Default::default()
            },
        );
        arr_s.set_cell(
            1,
            0,
            crate::model::Cell {
                value: CellValue::Number(5.0),
                ..Default::default()
            },
        );
        // B1:B2 = A1:A2*2 (B1 = 6, B2 follower = 10)
        arr_s.set_cell(
            0,
            1,
            crate::model::Cell {
                value: CellValue::Empty,
                formula: Some(std::sync::Arc::from("A1:A2*2")),
                array_range: Some(crate::model::MergedRange::clamped(0, 1, 1, 1)),
                ..Default::default()
            },
        );
        // C2 = B2*10 (depends on follower B2), D2 = C2+1 (transitive dependent)
        arr_s.set_cell(
            1,
            2,
            crate::model::Cell {
                value: CellValue::Empty,
                formula: Some(std::sync::Arc::from("B2*10")),
                ..Default::default()
            },
        );
        arr_s.set_cell(
            1,
            3,
            crate::model::Cell {
                value: CellValue::Empty,
                formula: Some(std::sync::Arc::from("C2+1")),
                ..Default::default()
            },
        );
        arr_wb.sheets.push(arr_s);
        let mut arr_sess = EditSession::from_workbook(arr_wb);
        // Trigger recalculation by updating A2 from 5 -> 9 (B2 = 18, C2 = 180, D2 = 181).
        arr_sess.set_cell_input(0, 1, 0, "9").unwrap();
        assert_eq!(
            arr_sess.workbook().sheets[0].get_cell(1, 1).unwrap().value,
            CellValue::Number(18.0)
        );
        assert_eq!(
            arr_sess.workbook().sheets[0].get_cell(1, 2).unwrap().value,
            CellValue::Number(180.0),
            "formula depending on array follower must update immediately"
        );
        assert_eq!(
            arr_sess.workbook().sheets[0].get_cell(1, 3).unwrap().value,
            CellValue::Number(181.0),
            "transitive dependent of array follower must update immediately"
        );

        // 5. Merge cells count toward the 2,000,000 XML node limit per worksheet (below the 32 MiB byte cap).
        let mut mwb = Workbook::new("merges", crate::model::SourceFormat::Xlsx);
        let mut msh = crate::model::Sheet::new("S1");
        // 499,990 single-cell rows = 1,999,960 cell/row nodes + 18 header nodes = 1,999,978 nodes (~18 MiB XML).
        for r in 0..499_990u32 {
            msh.cells.insert(
                (r, 0),
                crate::model::Cell {
                    value: CellValue::Number(1.0),
                    ..Default::default()
                },
            );
        }
        for i in 0..50u32 {
            msh.merged_cells
                .push(crate::model::MergedRange::clamped(i, 1, i, 2));
        }
        mwb.sheets.push(msh);
        let err = write_xlsx(&mwb)
            .expect_err("worksheet exceeding 2,000,000 XML nodes via mergeCells must be rejected");
        assert!(
            err.to_string().contains("2,000,000"),
            "expected 2,000,000 XML node limit error, got: {err}"
        );
    }

    #[test]
    fn round6_regressions_insert_projection_populated_history_deadline_identifiers_and_chained_arrays(
    ) {
        // 1. Small workbook (<= 16 MiB) with POPULATED undo history preserves workbook, revision,
        //    AND populated undo stack on failed recalculation.
        let mut small_wb = Workbook::new("small_atomic", crate::model::SourceFormat::Xlsx);
        let mut sm0 = crate::model::Sheet::new("Main");
        // 100,000 numeric cells (~8.8 MiB << 16 MiB) + 98 non-overlapping 64x64 (4096-cell)
        // array anchors = 501,408 total cells > 500,000 while staying below 500,000 preflight steps!
        for r in 0..100_000u32 {
            sm0.cells.insert(
                (r, 100),
                crate::model::Cell {
                    value: CellValue::Number(1.0),
                    ..Default::default()
                },
            );
        }
        for idx in 0..98u32 {
            let r0 = idx * 64;
            sm0.cells.insert(
                (r0, 0),
                crate::model::Cell {
                    value: CellValue::Empty,
                    formula: Some(std::sync::Arc::from("1")),
                    array_range: Some(crate::model::MergedRange::clamped(r0, 0, r0 + 63, 63)),
                    ..Default::default()
                },
            );
        }
        let sm1 = crate::model::Sheet::new("KeepMe");
        small_wb.sheets.push(sm0);
        small_wb.sheets.push(sm1);
        let mut small_sess = EditSession::from_workbook(small_wb);
        small_sess.set_sheet_rtl(1, true).unwrap();
        assert!(
            small_sess.can_undo(),
            "small workbook must retain populated undo history"
        );
        let rev_before = small_sess.revision();
        assert!(
            small_sess.delete_sheet(1).is_err(),
            "delete_sheet triggering array cell-budget overflow must fail"
        );
        assert_eq!(small_sess.workbook().sheets.len(), 2);
        assert_eq!(small_sess.workbook().sheets[1].name, "KeepMe");
        assert_eq!(small_sess.revision(), rev_before);
        assert!(
            small_sess.can_undo(),
            "populated undo history must remain intact after failed recalculation"
        );
        assert!(small_sess.undo());
        assert!(!small_sess.workbook().sheets[1].right_to_left);

        // 2. Large (> 16 MiB) 500,000-cell workbook with fully populated B1:B2 array:
        //    inserting a row inside B1:B2 expands it to B1:B3 (cell 500,001) and must fail atomically!
        let mut ins_wb = Workbook::new("ins_atomic", crate::model::SourceFormat::Xlsx);
        let mut ish = crate::model::Sheet::new("Main");
        for r in 0..499_998u32 {
            ish.cells.insert(
                (r, 0),
                crate::model::Cell {
                    value: CellValue::Number(1.0),
                    ..Default::default()
                },
            );
        }
        ish.cells.insert(
            (0, 1),
            crate::model::Cell {
                value: CellValue::Number(2.0),
                formula: Some(std::sync::Arc::from("A1:A2*2")),
                array_range: Some(crate::model::MergedRange::clamped(0, 1, 1, 1)),
                ..Default::default()
            },
        );
        ish.cells.insert(
            (1, 1),
            crate::model::Cell {
                value: CellValue::Number(2.0),
                ..Default::default()
            },
        );
        assert_eq!(ish.cells.len(), 500_000);
        ins_wb.sheets.push(ish);
        let mut ins_sess = EditSession::from_workbook(ins_wb);
        let ins_rev = ins_sess.revision();
        assert!(
            ins_sess.insert_rows(0, 1, 1).is_err(),
            "insert_rows expanding array past 500,000 cells must fail atomically"
        );
        assert_eq!(ins_sess.revision(), ins_rev);
        assert_eq!(ins_sess.workbook().sheets[0].cells.len(), 500_000);
        assert_eq!(
            ins_sess.workbook().sheets[0]
                .get_cell(0, 1)
                .unwrap()
                .array_range,
            Some(crate::model::MergedRange::clamped(0, 1, 1, 1)),
            "failed insert_rows must not mutate array_range or shift rows"
        );

        // 3. Array preflight catches Duration::ZERO deadline immediately even for a 2-cell array.
        let mut zero_wb = Workbook::new("zero_dur", crate::model::SourceFormat::Xlsx);
        let mut zsh = crate::model::Sheet::new("S1");
        zsh.set_cell(
            0,
            0,
            crate::model::Cell {
                value: CellValue::Number(7.0),
                formula: Some(std::sync::Arc::from("B1:B2*2")),
                array_range: Some(crate::model::MergedRange::clamped(0, 0, 1, 0)),
                ..Default::default()
            },
        );
        zero_wb.sheets.push(zsh);
        let zero_limits = crate::formula::EvalLimits {
            max_duration: std::time::Duration::ZERO,
            ..Default::default()
        };
        let zrep = crate::formula::recalculate_workbook(&mut zero_wb, &zero_limits).unwrap();
        assert!(
            zrep.timed_out,
            "Duration::ZERO must time out preflight immediately"
        );
        assert_eq!(zero_wb.sheets[0].cells.len(), 1);
        assert_eq!(
            zero_wb.sheets[0].get_cell(0, 0).unwrap().value,
            CellValue::Number(7.0)
        );

        // 4. Deleting sheet 0 invalidates unqualified defined-name refs while preserving qualified
        //    surviving-sheet refs and lexer-valid dotted identifiers containing A1-like prefixes.
        let mut dn_wb = Workbook::new("dn_del0", crate::model::SourceFormat::Xlsx);
        dn_wb.sheets.push(crate::model::Sheet::new("First"));
        dn_wb.sheets.push(crate::model::Sheet::new("Second"));
        dn_wb.defined_names.insert("Unqual".into(), "$A$2".into());
        dn_wb
            .defined_names
            .insert("QualSecond".into(), "Second!$B$3".into());
        dn_wb
            .defined_names
            .insert("Alias".into(), "A1.Total+1".into());
        let mut dn_sess = EditSession::from_workbook(dn_wb);
        dn_sess.delete_sheet(0).unwrap();
        assert_eq!(
            dn_sess
                .workbook()
                .defined_names
                .get("Unqual")
                .map(String::as_str),
            Some("#REF!")
        );
        assert_eq!(
            dn_sess
                .workbook()
                .defined_names
                .get("QualSecond")
                .map(String::as_str),
            Some("Second!$B$3")
        );
        assert_eq!(
            dn_sess
                .workbook()
                .defined_names
                .get("Alias")
                .map(String::as_str),
            Some("A1.Total+1"),
            "dotted identifier A1.Total must not be corrupted into #REF!.Total"
        );

        // 5. Chained arrays (B1:B2 depends on C1:C2 which depends on A1:A2, and D2 = B2+1):
        //    updating A2 from 5 -> 9 converges C2=18, B2=180, D2=181 regardless of column order!
        let mut ch_wb = Workbook::new("chained_arr", crate::model::SourceFormat::Xlsx);
        let mut csh = crate::model::Sheet::new("S1");
        csh.set_cell(
            0,
            0,
            crate::model::Cell {
                value: CellValue::Number(3.0),
                ..Default::default()
            },
        );
        csh.set_cell(
            1,
            0,
            crate::model::Cell {
                value: CellValue::Number(5.0),
                ..Default::default()
            },
        );
        // B1:B2 = C1:C2*10 (placed at lower column index than C1:C2!)
        csh.set_cell(
            0,
            1,
            crate::model::Cell {
                value: CellValue::Number(60.0),
                formula: Some(std::sync::Arc::from("C1:C2*10")),
                array_range: Some(crate::model::MergedRange::clamped(0, 1, 1, 1)),
                ..Default::default()
            },
        );
        csh.set_cell(
            1,
            1,
            crate::model::Cell {
                value: CellValue::Number(100.0),
                ..Default::default()
            },
        );
        // C1:C2 = A1:A2*2
        csh.set_cell(
            0,
            2,
            crate::model::Cell {
                value: CellValue::Number(6.0),
                formula: Some(std::sync::Arc::from("A1:A2*2")),
                array_range: Some(crate::model::MergedRange::clamped(0, 2, 1, 2)),
                ..Default::default()
            },
        );
        csh.set_cell(
            1,
            2,
            crate::model::Cell {
                value: CellValue::Number(10.0),
                ..Default::default()
            },
        );
        // D2 = B2+1
        csh.set_cell(
            1,
            3,
            crate::model::Cell {
                value: CellValue::Number(101.0),
                formula: Some(std::sync::Arc::from("B2+1")),
                ..Default::default()
            },
        );
        ch_wb.sheets.push(csh);
        let mut ch_sess = EditSession::from_workbook(ch_wb);
        let ch_rep = ch_sess.set_cell_input(0, 1, 0, "9").unwrap();
        assert!(!ch_rep.timed_out, "2-array chain must converge cleanly");
        assert_eq!(
            ch_sess.workbook().sheets[0].get_cell(1, 2).unwrap().value,
            CellValue::Number(18.0)
        );
        assert_eq!(
            ch_sess.workbook().sheets[0].get_cell(1, 1).unwrap().value,
            CellValue::Number(180.0)
        );
        assert_eq!(
            ch_sess.workbook().sheets[0].get_cell(1, 3).unwrap().value,
            CellValue::Number(181.0)
        );

        // 6. Deep alternating array-ordinary chain exceeding the pass bound reports timed_out = true
        //    explicitly instead of silently returning incomplete convergence as success.
        let mut deep_wb = Workbook::new("deep_arr", crate::model::SourceFormat::Xlsx);
        let mut dsh = crate::model::Sheet::new("S1");
        dsh.set_cell(
            0,
            0,
            crate::model::Cell {
                value: CellValue::Number(1.0),
                ..Default::default()
            },
        );
        dsh.set_cell(
            1,
            0,
            crate::model::Cell {
                value: CellValue::Number(1.0),
                ..Default::default()
            },
        );
        // 35 alternating stages: even col = 2-cell array reading previous odd col, odd col = ordinary cell reading prev follower.
        for stage in 0..35u32 {
            let arr_col = stage * 2 + 1;
            let ord_col = stage * 2 + 2;
            let src_col = if stage == 0 { 0 } else { stage * 2 };
            let src_letters = col_index_to_letters(src_col);
            dsh.set_cell(
                0,
                arr_col,
                crate::model::Cell {
                    value: CellValue::Number(0.0),
                    formula: Some(std::sync::Arc::from(format!(
                        "{src_letters}1:{src_letters}2+1"
                    ))),
                    array_range: Some(crate::model::MergedRange::clamped(0, arr_col, 1, arr_col)),
                    ..Default::default()
                },
            );
            dsh.set_cell(
                1,
                arr_col,
                crate::model::Cell {
                    value: CellValue::Number(0.0),
                    ..Default::default()
                },
            );
            let arr_letters = col_index_to_letters(arr_col);
            dsh.set_cell(
                1,
                ord_col,
                crate::model::Cell {
                    value: CellValue::Number(0.0),
                    formula: Some(std::sync::Arc::from(format!("{arr_letters}2+1"))),
                    ..Default::default()
                },
            );
        }
        deep_wb.sheets.push(dsh);
        let mut deep_sess = EditSession::from_workbook(deep_wb);
        let deep_rep = deep_sess.set_cell_input(0, 1, 0, "2").unwrap();
        assert!(
            deep_rep.timed_out,
            "35-stage alternating array-ordinary chain exceeding pass bound must report timed_out = true"
        );
    }
}

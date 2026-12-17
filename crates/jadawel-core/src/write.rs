// SPDX-License-Identifier: MPL-2.0
//! Deterministic OOXML `.xlsx` serializer and RFC 4180 `.csv`/`.tsv` exporter.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

use crate::error::{JadawelError, Result};
use crate::model::{
    BorderLineStyle, CellValue, Color, HorizontalAlign, VerticalAlign, Workbook, MAX_EXCEL_COLS,
    MAX_EXCEL_ROWS,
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
const SST_REL_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings";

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

fn cell_ref_a1(row: u32, col: u32) -> String {
    format!("{}{}", col_index_to_letters(col), row + 1)
}

fn escape_xml_text(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' | '\r' => out.push(ch),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
}

fn escape_xml_attr(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
}

fn argb_hex(c: Color) -> String {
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
    }
}

/// Serialize `wb` into a valid, self-contained OOXML `.xlsx` ZIP package.
pub fn write_xlsx(wb: &Workbook) -> Result<Vec<u8>> {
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

    // 1. Shared Strings Table (supports both plain text and rich-text runs).
    enum SstEntry {
        Plain(String),
        Rich(Vec<crate::model::RichTextRun>),
    }
    struct SstBuilder {
        entries: Vec<SstEntry>,
        map: HashMap<String, usize>,
        total_count: usize,
    }
    impl SstBuilder {
        fn new() -> Self {
            Self {
                entries: Vec::new(),
                map: HashMap::new(),
                total_count: 0,
            }
        }
        fn intern_str(&mut self, text: &str) -> usize {
            self.total_count = self.total_count.saturating_add(1);
            if let Some(&idx) = self.map.get(text) {
                idx
            } else {
                let idx = self.entries.len();
                self.entries.push(SstEntry::Plain(text.to_string()));
                self.map.insert(text.to_string(), idx);
                idx
            }
        }
        fn intern_rich(&mut self, runs: &[crate::model::RichTextRun]) -> usize {
            self.total_count = self.total_count.saturating_add(1);
            let idx = self.entries.len();
            self.entries.push(SstEntry::Rich(runs.to_vec()));
            idx
        }
    }
    let mut sst = SstBuilder::new();

    // 2. Build `xl/styles.xml` preserving every `CellStyle` in `wb.styles` without custom-ID collisions.
    let mut custom_fmts: Vec<(u32, String)> = Vec::new();
    let mut used_ids: HashSet<u32> = wb
        .styles
        .iter()
        .filter(|s| s.num_fmt_code.is_some() && s.num_fmt_id >= 164)
        .map(|s| s.num_fmt_id)
        .collect();
    let mut next_custom_fmt_id = used_ids.iter().copied().max().map_or(164, |m| m.saturating_add(1));
    let mut style_num_fmt_ids: Vec<u32> = Vec::with_capacity(wb.styles.len());
    for style in &wb.styles {
        if let Some(ref code) = style.num_fmt_code {
            let code_str = code.as_ref();
            let id = if let Some(&(existing_id, _)) =
                custom_fmts.iter().find(|(_, existing_code)| existing_code == code_str)
            {
                existing_id
            } else if style.num_fmt_id >= 164
                && !custom_fmts.iter().any(|(existing_id, _)| *existing_id == style.num_fmt_id)
            {
                used_ids.insert(style.num_fmt_id);
                custom_fmts.push((style.num_fmt_id, code_str.to_string()));
                style.num_fmt_id
            } else {
                while used_ids.contains(&next_custom_fmt_id) {
                    next_custom_fmt_id = next_custom_fmt_id.saturating_add(1);
                }
                let assigned = next_custom_fmt_id;
                used_ids.insert(assigned);
                next_custom_fmt_id = next_custom_fmt_id.saturating_add(1);
                custom_fmts.push((assigned, code_str.to_string()));
                assigned
            };
            style_num_fmt_ids.push(id);
        } else {
            style_num_fmt_ids.push(style.num_fmt_id);
        }
    }

    let mut styles_xml = String::with_capacity(2048);
    styles_xml.push_str(&format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <styleSheet xmlns=\"{SS_NS}\">"
    ));
    if !custom_fmts.is_empty() {
        styles_xml.push_str(&format!("<numFmts count=\"{}\">", custom_fmts.len()));
        for (id, code) in &custom_fmts {
            styles_xml.push_str(&format!("<numFmt numFmtId=\"{id}\" formatCode=\""));
            escape_xml_attr(code, &mut styles_xml);
            styles_xml.push_str("\"/>");
        }
        styles_xml.push_str("</numFmts>");
    }
    // Fonts (1:1 with styles for simplicity & exactness).
    styles_xml.push_str(&format!("<fonts count=\"{}\">", wb.styles.len()));
    for st in &wb.styles {
        styles_xml.push_str("<font>");
        if st.font.bold {
            styles_xml.push_str("<b/>");
        }
        if st.font.italic {
            styles_xml.push_str("<i/>");
        }
        if st.font.underline {
            styles_xml.push_str("<u/>");
        }
        if st.font.strikethrough {
            styles_xml.push_str("<strike/>");
        }
        let sz = if st.font.size_pt.is_finite() {
            st.font.size_pt.clamp(4.0, 144.0)
        } else {
            11.0
        };
        styles_xml.push_str(&format!("<sz val=\"{sz}\"/>"));
        if let Some(c) = st.font.color {
            styles_xml.push_str(&format!("<color rgb=\"{}\"/>", argb_hex(c)));
        }
        styles_xml.push_str("<name val=\"");
        escape_xml_attr(&st.font.family, &mut styles_xml);
        styles_xml.push_str("\"/></font>");
    }
    styles_xml.push_str("</fonts>");

    // Fills (index 0 = none, index 1 = gray125 per ECMA-376 requirement, then custom solid fills).
    let mut fill_ids: Vec<usize> = Vec::with_capacity(wb.styles.len());
    let mut custom_fills: Vec<Color> = Vec::new();
    for st in &wb.styles {
        if let Some(bg) = st.fill.background {
            let pos = match custom_fills.iter().position(|&c| c == bg) {
                Some(i) => i,
                None => {
                    custom_fills.push(bg);
                    custom_fills.len() - 1
                }
            };
            fill_ids.push(pos + 2);
        } else {
            fill_ids.push(0);
        }
    }
    styles_xml.push_str(&format!("<fills count=\"{}\">", 2 + custom_fills.len()));
    styles_xml.push_str("<fill><patternFill patternType=\"none\"/></fill>");
    styles_xml.push_str("<fill><patternFill patternType=\"gray125\"/></fill>");
    for bg in &custom_fills {
        styles_xml.push_str(&format!(
            "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"{}\"/></patternFill></fill>",
            argb_hex(*bg)
        ));
    }
    styles_xml.push_str("</fills>");

    // Borders (1:1 with styles).
    styles_xml.push_str(&format!("<borders count=\"{}\">", wb.styles.len()));
    for st in &wb.styles {
        styles_xml.push_str("<border>");
        for (tag, edge) in [
            ("left", st.borders.left),
            ("right", st.borders.right),
            ("top", st.borders.top),
            ("bottom", st.borders.bottom),
        ] {
            if let Some(name) = border_style_str(edge.style) {
                styles_xml.push_str(&format!("<{tag} style=\"{name}\">"));
                if let Some(col) = edge.color {
                    styles_xml.push_str(&format!("<color rgb=\"{}\"/>", argb_hex(col)));
                }
                styles_xml.push_str(&format!("</{tag}>"));
            } else {
                styles_xml.push_str(&format!("<{tag}/>"));
            }
        }
        styles_xml.push_str("<diagonal/></border>");
    }
    styles_xml.push_str("</borders>");

    // CellXfs.
    styles_xml.push_str(&format!("<cellXfs count=\"{}\">", wb.styles.len()));
    for (idx, st) in wb.styles.iter().enumerate() {
        let nf = style_num_fmt_ids[idx];
        let fill_id = fill_ids[idx];
        styles_xml.push_str(&format!(
            "<xf numFmtId=\"{nf}\" fontId=\"{idx}\" fillId=\"{fill_id}\" borderId=\"{idx}\" \
             applyFont=\"1\" applyFill=\"1\" applyBorder=\"1\" applyNumberFormat=\"1\" applyAlignment=\"1\">"
        ));
        let h_str = match st.alignment.horizontal {
            HorizontalAlign::General => "general",
            HorizontalAlign::Left => "left",
            HorizontalAlign::Center => "center",
            HorizontalAlign::Right => "right",
            HorizontalAlign::Justify => "justify",
            HorizontalAlign::Fill => "fill",
        };
        let v_str = match st.alignment.vertical {
            VerticalAlign::Top => "top",
            VerticalAlign::Center => "center",
            VerticalAlign::Bottom => "bottom",
        };
        styles_xml.push_str(&format!(
            "<alignment horizontal=\"{h_str}\" vertical=\"{v_str}\""
        ));
        if st.alignment.wrap_text {
            styles_xml.push_str(" wrapText=\"1\"");
        }
        if st.alignment.reading_order > 0 {
            styles_xml.push_str(&format!(" readingOrder=\"{}\"", st.alignment.reading_order));
        }
        if st.alignment.indent > 0 {
            styles_xml.push_str(&format!(" indent=\"{}\"", st.alignment.indent));
        }
        styles_xml.push_str("/></xf>");
    }
    styles_xml.push_str("</cellXfs></styleSheet>");

    // 3. Serialize each worksheet XML.
    // 3. Stream worksheets one at a time directly into the ZIP archive (bounded memory).
    const MAX_XLSX_PART_BYTES: usize = 32 * 1024 * 1024;
    const MAX_XLSX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut zip = ZipWriter::new(Cursor::new(Vec::with_capacity(8192)));
    let mut total_uncompressed = 0usize;

    // Validate all sheet names before writing any archive entries.
    let mut seen_sheet_names: HashSet<String> = HashSet::new();
    for sheet in &wb.sheets {
        let trimmed = sheet.name.trim();
        if trimmed.is_empty()
            || trimmed.chars().count() > 31
            || trimmed
                .chars()
                .any(|c| matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':') || c.is_control())
            || !seen_sheet_names.insert(trimmed.to_ascii_lowercase())
        {
            return Err(JadawelError::MalformedContent(
                "invalid or duplicate worksheet name".to_string(),
            ));
        }
    }

    for (idx, sheet) in wb.sheets.iter().enumerate() {
        let mut sxml = String::with_capacity(2048);
        sxml.push_str(&format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
             <worksheet xmlns=\"{SS_NS}\">"
        ));
        // Sheet view (RTL, gridlines, freeze panes).
        sxml.push_str("<sheetViews><sheetView workbookViewId=\"0\"");
        if sheet.right_to_left {
            sxml.push_str(" rightToLeft=\"1\"");
        }
        if !sheet.show_gridlines {
            sxml.push_str(" showGridLines=\"0\"");
        }
        sxml.push('>');
        if sheet.freeze_panes.frozen_rows > 0 || sheet.freeze_panes.frozen_cols > 0 {
            let fr = sheet.freeze_panes.frozen_rows;
            let fc = sheet.freeze_panes.frozen_cols;
            let top_left = cell_ref_a1(fr, fc);
            sxml.push_str("<pane state=\"frozen\"");
            if fc > 0 {
                sxml.push_str(&format!(" xSplit=\"{fc}\""));
            }
            if fr > 0 {
                sxml.push_str(&format!(" ySplit=\"{fr}\""));
            }
            sxml.push_str(&format!(" topLeftCell=\"{top_left}\"/>"));
        }
        sxml.push_str("</sheetView></sheetViews>");

        // Custom column widths / hidden columns (exact inverse of `excel_col_chars_to_px`).
        if !sheet.columns.is_empty() {
            sxml.push_str("<cols>");
            for (&col, spec) in &sheet.columns {
                let c1 = col + 1;
                sxml.push_str(&format!("<col min=\"{c1}\" max=\"{c1}\""));
                if let Some(w_px) = spec.width_px.filter(|v| v.is_finite() && *v > 0.0) {
                    let width_chars = if w_px < 12.0 {
                        (w_px / 12.0).clamp(0.1, 0.99)
                    } else {
                        ((w_px - 5.0) / 7.0 + 0.005).clamp(1.0, 255.0)
                    };
                    sxml.push_str(&format!(" width=\"{width_chars:.2}\" customWidth=\"1\""));
                }
                if spec.hidden {
                    sxml.push_str(" hidden=\"1\"");
                }
                sxml.push_str("/>");
            }
            sxml.push_str("</cols>");
        }

        // Sparse `<sheetData>` grouped by row index.
        sxml.push_str("<sheetData>");
        let mut by_row: std::collections::BTreeMap<u32, Vec<(u32, &crate::model::Cell)>> =
            std::collections::BTreeMap::new();
        for (&(r, c), cell) in &sheet.cells {
            if r < MAX_EXCEL_ROWS && c < MAX_EXCEL_COLS {
                by_row.entry(r).or_default().push((c, cell));
            }
        }
        for (&r, spec) in &sheet.rows {
            if (spec.height_px.is_some() || spec.hidden) && r < MAX_EXCEL_ROWS {
                by_row.entry(r).or_default();
            }
        }
        for (r, row_cells) in by_row {
            let r1 = r + 1;
            sxml.push_str(&format!("<row r=\"{r1}\""));
            if let Some(spec) = sheet.rows.get(&r) {
                if let Some(h_px) = spec.height_px.filter(|v| v.is_finite() && *v > 0.0) {
                    let h_pt = (h_px * 0.75).clamp(2.25, 409.5);
                    sxml.push_str(&format!(" ht=\"{h_pt:.2}\" customHeight=\"1\""));
                }
                if spec.hidden {
                    sxml.push_str(" hidden=\"1\"");
                }
            }
            sxml.push('>');
            for (c, cell) in row_cells {
                let aref = cell_ref_a1(r, c);
                let style_attr = if cell.style_id > 0 && cell.style_id < wb.styles.len() {
                    format!(" s=\"{}\"", cell.style_id)
                } else {
                    String::new()
                };
                if let Some(ref formula) = cell.formula {
                    let t_attr = match &cell.value {
                        CellValue::Text(_) | CellValue::RichText(_) => " t=\"str\"",
                        CellValue::Bool(_) => " t=\"b\"",
                        CellValue::Error(_) => " t=\"e\"",
                        CellValue::Number(_) | CellValue::Empty => "",
                    };
                    let f_attrs = if let Some(ar) = cell.array_range {
                        let a = cell_ref_a1(ar.start_row, ar.start_col);
                        let b = cell_ref_a1(ar.end_row, ar.end_col);
                        format!(" t=\"array\" ref=\"{a}:{b}\"")
                    } else {
                        String::new()
                    };
                    sxml.push_str(&format!("<c r=\"{aref}\"{style_attr}{t_attr}><f{f_attrs}>"));
                    escape_xml_text(formula, &mut sxml);
                    sxml.push_str("</f>");
                    match &cell.value {
                        CellValue::Number(n) if n.is_finite() => {
                            sxml.push_str(&format!("<v>{n}</v>"));
                        }
                        CellValue::Bool(b) => {
                            sxml.push_str(if *b { "<v>1</v>" } else { "<v>0</v>" });
                        }
                        CellValue::Error(e) => {
                            sxml.push_str(&format!("<v>{}</v>", e.as_str()));
                        }
                        CellValue::Text(t) => {
                            sxml.push_str("<v>");
                            escape_xml_text(t, &mut sxml);
                            sxml.push_str("</v>");
                        }
                        CellValue::RichText(runs) => {
                            let plain: String = runs.iter().map(|rr| rr.text.as_ref()).collect();
                            sxml.push_str("<v>");
                            escape_xml_text(&plain, &mut sxml);
                            sxml.push_str("</v>");
                        }
                        _ => {}
                    }
                    sxml.push_str("</c>");
                } else {
                    match &cell.value {
                        CellValue::Empty => {
                            if !style_attr.is_empty() {
                                sxml.push_str(&format!("<c r=\"{aref}\"{style_attr}/>"));
                            }
                        }
                        CellValue::Number(n) if n.is_finite() => {
                            sxml.push_str(&format!("<c r=\"{aref}\"{style_attr}><v>{n}</v></c>"));
                        }
                        CellValue::Number(_) => {}
                        CellValue::Bool(b) => {
                            let bv = if *b { "1" } else { "0" };
                            sxml.push_str(&format!(
                                "<c r=\"{aref}\"{style_attr} t=\"b\"><v>{bv}</v></c>"
                            ));
                        }
                        CellValue::Error(e) => {
                            sxml.push_str(&format!(
                                "<c r=\"{aref}\"{style_attr} t=\"e\"><v>{}</v></c>",
                                e.as_str()
                            ));
                        }
                        CellValue::Text(t) => {
                            let idx = sst.intern_str(t);
                            sxml.push_str(&format!(
                                "<c r=\"{aref}\"{style_attr} t=\"s\"><v>{idx}</v></c>"
                            ));
                        }
                        CellValue::RichText(runs) => {
                            let idx = sst.intern_rich(runs);
                            sxml.push_str(&format!(
                                "<c r=\"{aref}\"{style_attr} t=\"s\"><v>{idx}</v></c>"
                            ));
                        }
                    }
                }
            }
            sxml.push_str("</row>");
            if sxml.len() > MAX_XLSX_PART_BYTES {
                return Err(JadawelError::SecurityLimit(
                    "serialized worksheet XML exceeds 32 MiB budget".to_string(),
                ));
            }
        }
        sxml.push_str("</sheetData>");

        if sheet.protected {
            sxml.push_str("<sheetProtection sheet=\"1\"/>");
        }

        // Merged cells.
        if !sheet.merged_cells.is_empty() {
            sxml.push_str(&format!(
                "<mergeCells count=\"{}\">",
                sheet.merged_cells.len()
            ));
            for m in &sheet.merged_cells {
                let a = cell_ref_a1(m.start_row, m.start_col);
                let b = cell_ref_a1(m.end_row, m.end_col);
                sxml.push_str(&format!("<mergeCell ref=\"{a}:{b}\"/>"));
            }
            sxml.push_str("</mergeCells>");
        }
        sxml.push_str("</worksheet>");

        total_uncompressed = total_uncompressed.saturating_add(sxml.len());
        if sxml.len() > MAX_XLSX_PART_BYTES || total_uncompressed > MAX_XLSX_TOTAL_BYTES {
            return Err(JadawelError::SecurityLimit(
                "serialized workbook exceeds 64 MiB expanded budget".to_string(),
            ));
        }
        let name = format!("xl/worksheets/sheet{}.xml", idx + 1);
        zip.start_file(name, opts)
            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
        zip.write_all(sxml.as_bytes())?;
    }

    // 4. Shared Strings XML (preserving both plain strings and rich-text runs).
    let mut sst_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <sst xmlns=\"{SS_NS}\" count=\"{}\" uniqueCount=\"{}\">",
        sst.total_count,
        sst.entries.len()
    );
    for entry in &sst.entries {
        match entry {
            SstEntry::Plain(s) => {
                sst_xml.push_str("<si><t xml:space=\"preserve\">");
                escape_xml_text(s, &mut sst_xml);
                sst_xml.push_str("</t></si>");
            }
            SstEntry::Rich(runs) => {
                sst_xml.push_str("<si>");
                for rr in runs {
                    sst_xml.push_str("<r>");
                    if let Some(ref f) = rr.font {
                        sst_xml.push_str("<rPr>");
                        if f.bold {
                            sst_xml.push_str("<b/>");
                        }
                        if f.italic {
                            sst_xml.push_str("<i/>");
                        }
                        if f.underline {
                            sst_xml.push_str("<u/>");
                        }
                        if f.strikethrough {
                            sst_xml.push_str("<strike/>");
                        }
                        if f.size_pt.is_finite() && f.size_pt > 0.0 {
                            sst_xml.push_str(&format!("<sz val=\"{:.1}\"/>", f.size_pt));
                        }
                        if let Some(col) = f.color {
                            sst_xml.push_str(&format!(
                                "<color rgb=\"{:02X}{:02X}{:02X}{:02X}\"/>",
                                col.a, col.r, col.g, col.b
                            ));
                        }
                        if !f.family.is_empty() {
                            sst_xml.push_str("<rFont val=\"");
                            escape_xml_attr(&f.family, &mut sst_xml);
                            sst_xml.push_str("\"/>");
                        }
                        sst_xml.push_str("</rPr>");
                    }
                    sst_xml.push_str("<t xml:space=\"preserve\">");
                    escape_xml_text(&rr.text, &mut sst_xml);
                    sst_xml.push_str("</t></r>");
                }
                sst_xml.push_str("</si>");
            }
        }
        if sst_xml.len() > MAX_XLSX_PART_BYTES {
            return Err(JadawelError::SecurityLimit(
                "serialized sharedStrings.xml exceeds 32 MiB budget".to_string(),
            ));
        }
    }
    sst_xml.push_str("</sst>");

    // 5. Workbook XML (including definedNames) & relationships.
    let mut wb_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <workbook xmlns=\"{SS_NS}\" xmlns:r=\"{R_NS}\">"
    );
    if wb.date_1904 {
        wb_xml.push_str("<workbookPr date1904=\"1\"/>");
    }
    wb_xml.push_str("<sheets>");
    let mut wb_rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"{REL_NS}\">\
         <Relationship Id=\"rId1\" Type=\"{STYLES_REL_TYPE}\" Target=\"styles.xml\"/>\
         <Relationship Id=\"rId2\" Type=\"{SST_REL_TYPE}\" Target=\"sharedStrings.xml\"/>"
    );
    let mut ct_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Types xmlns=\"{CT_NS}\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
         <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
         <Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>\
         <Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml\"/>"
    );
    for (idx, sheet) in wb.sheets.iter().enumerate() {
        let sid = idx + 1;
        let rid = idx + 3;
        wb_xml.push_str("<sheet name=\"");
        escape_xml_attr(&sheet.name, &mut wb_xml);
        wb_xml.push_str(&format!("\" sheetId=\"{sid}\" r:id=\"rId{rid}\"/>"));
        wb_rels.push_str(&format!(
            "<Relationship Id=\"rId{rid}\" Type=\"{WORKSHEET_REL_TYPE}\" Target=\"worksheets/sheet{sid}.xml\"/>"
        ));
        ct_xml.push_str(&format!(
            "<Override PartName=\"/xl/worksheets/sheet{sid}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
        ));
    }
    wb_xml.push_str("</sheets>");
    if !wb.defined_names.is_empty() {
        wb_xml.push_str("<definedNames>");
        let mut sorted: Vec<(&String, &String)> = wb.defined_names.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        for (name, expr) in sorted {
            wb_xml.push_str("<definedName name=\"");
            escape_xml_attr(name, &mut wb_xml);
            wb_xml.push_str("\">");
            escape_xml_text(expr, &mut wb_xml);
            wb_xml.push_str("</definedName>");
        }
        wb_xml.push_str("</definedNames>");
    }
    wb_xml.push_str("</workbook>");
    wb_rels.push_str("</Relationships>");
    ct_xml.push_str("</Types>");

    let root_rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"{REL_NS}\">\
         <Relationship Id=\"rId1\" Type=\"{WORKBOOK_REL_TYPE}\" Target=\"xl/workbook.xml\"/>\
         </Relationships>"
    );

    for (name, data) in [
        ("[Content_Types].xml", ct_xml.as_bytes()),
        ("_rels/.rels", root_rels.as_bytes()),
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        ("xl/styles.xml", styles_xml.as_bytes()),
        ("xl/sharedStrings.xml", sst_xml.as_bytes()),
    ] {
        total_uncompressed = total_uncompressed.saturating_add(data.len());
        if data.len() > MAX_XLSX_PART_BYTES || total_uncompressed > MAX_XLSX_TOTAL_BYTES {
            return Err(JadawelError::SecurityLimit(
                "serialized workbook exceeds 64 MiB expanded budget".to_string(),
            ));
        }
        zip.start_file(name, opts)
            .map_err(|e| JadawelError::MalformedArchive(e.to_string()))?;
        zip.write_all(data)?;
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

impl Default for CsvExportOptions {
    fn default() -> Self {
        Self {
            delimiter: b',',
            utf8_bom: true,
            neutralize_formula_injection: false,
            max_cells: 1_000_000,
            max_output_bytes: 32 * 1024 * 1024,
            allow_partial: false,
        }
    }
}

/// Export worksheet `sheet_idx` as RFC 4180 CSV or TSV bytes.
pub fn write_delimited(
    wb: &Workbook,
    sheet_idx: usize,
    opts: CsvExportOptions,
) -> Result<Vec<u8>> {
    if !opts.allow_partial
        && (!wb.truncation_warnings.is_empty() || wb.sheets.iter().any(|s| s.truncated))
    {
        return Err(JadawelError::SecurityLimit(
            "refusing to export truncated workbook to CSV/TSV".to_string(),
        ));
    }
    let sheet = wb.sheets.get(sheet_idx).ok_or_else(|| {
        JadawelError::MalformedContent("sheet index out of bounds".to_string())
    })?;
    let mut out: Vec<u8> = Vec::new();
    if opts.utf8_bom {
        out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    if sheet.cells.is_empty() {
        return Ok(out);
    }
    let rows = sheet.max_row + 1;
    let cols = sheet.max_col + 1;
    if u64::from(rows).saturating_mul(u64::from(cols)) > opts.max_cells as u64 {
        return Err(JadawelError::SecurityLimit(
            "delimited export cell count exceeds cap".to_string(),
        ));
    }
    let delim_ch = opts.delimiter as char;
    for r in 0..rows {
        if r > 0 {
            out.extend_from_slice(b"\r\n");
        }
        for c in 0..cols {
            if c > 0 {
                out.push(opts.delimiter);
            }
            let raw = sheet.formatted_cell_text(r, c, wb);
            let is_numeric_cell = matches!(
                sheet.get_cell(r, c).map(|cell| &cell.value),
                Some(CellValue::Number(_))
            );
            let dangerous_prefix = !is_numeric_cell
                && raw
                    .chars()
                    .next()
                    .is_some_and(|ch| matches!(ch, '=' | '+' | '-' | '@' | '\t' | '\r' | '\n'));
            let field = if opts.neutralize_formula_injection && dangerous_prefix {
                format!("'{raw}")
            } else {
                raw
            };
            let needs_quote = field.contains(delim_ch)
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
    Ok(out)
}

/// Atomically write raw bytes to `target` using exclusive temporary-file creation (`create_new`),
/// fsync, rename, and source-file identity protection.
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
    if allow_overwrite {
        if let Err(err) = fs::rename(&temp, target) {
            let _ = fs::remove_file(&temp);
            return Err(err.into());
        }
    } else {
        let link_res = fs::hard_link(&temp, target);
        let _ = fs::remove_file(&temp);
        match link_res {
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
        fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

/// Atomically save a [`Workbook`] as `.xlsx` to `target`, refusing to silently clobber
/// `protected_input` when provided and refusing to overwrite an existing file unless
/// `allow_overwrite` is `true`.
pub fn save_xlsx_atomic(
    wb: &Workbook,
    target: &Path,
    protected_input: Option<&Path>,
    allow_overwrite: bool,
) -> Result<()> {
    let bytes = write_xlsx(wb)?;
    write_bytes_atomic(&bytes, target, protected_input, allow_overwrite)
}

fn same_file_identity(a: &Path, b: &Path) -> bool {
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
    use crate::parser::parse_bytes;
    use crate::security::SecurityLimits;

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
        let reopened =
            parse_bytes(&xlsx, Some("budget.xlsx"), &SecurityLimits::default()).expect("reopen xlsx");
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
        assert!(reopened.style(sh.get_cell(0, 0).unwrap().style_id).font.bold);
        assert_eq!(
            reopened.style(sh.get_cell(0, 0).unwrap().style_id).fill.background,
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

        // Atomic save protects source input and existing files unless allow_overwrite is true.
        let dir = std::env::temp_dir().join(format!("jadawel-save-test-{}", std::process::id()));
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
            cs.workbook().sheets[0].get_cell(2, 0).unwrap().formula.as_deref(),
            Some("SUM(A1:A2)")
        );
        assert_eq!(
            cs.workbook().sheets[0].get_cell(2, 0).unwrap().value,
            CellValue::Number(50.0)
        );
        assert_eq!(
            cs.workbook().sheets[1].get_cell(0, 0).unwrap().formula.as_deref(),
            Some("Sheet1!A1*2")
        );
        assert_eq!(
            cs.workbook().sheets[1].get_cell(0, 0).unwrap().value,
            CellValue::Number(40.0)
        );
        // Rename Sheet1 -> Data updates Summary!A1 formula.
        cs.rename_sheet(0, "Data").unwrap();
        assert_eq!(
            cs.workbook().sheets[1].get_cell(0, 0).unwrap().formula.as_deref(),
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
}

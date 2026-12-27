// SPDX-License-Identifier: MPL-2.0
//! OpenDocument spreadsheet package writer.
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

use crate::model::{Cell, CellValue, Workbook};
use crate::security::{SafeZip, SecurityLimits};
use crate::{JadawelError, Result};

const MIME: &str = "application/vnd.oasis.opendocument.spreadsheet";
const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const MANIFEST: &str = "META-INF/manifest.xml";

fn escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {
                out.push('\u{fffd}')
            }
            _ => out.push(c),
        }
    }
    out
}

fn formula(text: &str) -> String {
    let input = format!("={text}");
    let mut out = String::from("of:=");
    let mut at = 1;
    let operators = |part: &str, out: &mut String| {
        let mut quoted = false;
        for c in part.chars() {
            if c == '"' {
                quoted = !quoted;
            }
            out.push(if c == ',' && !quoted { ';' } else { c });
        }
    };
    for reference in crate::formula::references(&input) {
        let range = reference.range;
        operators(&input[at..range.start], &mut out);
        at = range.end;
        let address = &input[range];
        out.push('[');
        let cells = if let Some((sheet, cells)) = address.rsplit_once('!') {
            out.push_str(sheet);
            cells
        } else {
            address
        };
        out.push('.');
        out.push_str(&cells.replace(':', ":."));
        out.push(']');
    }
    operators(&input[at..], &mut out);
    out
}

fn iso_date(wb: &Workbook, cell: &Cell, n: f64) -> Option<String> {
    if !crate::numfmt::is_calendar_date(wb.format_code_for(cell.style_id)?) {
        return None;
    }
    let date = crate::hijri::excel_serial_to_gregorian(n, wb.date_1904)?;
    let micros = ((n - n.floor()) * 86_400_000_000.).round() as u64;
    if micros == 0 {
        return Some(date.to_string());
    }
    if micros == 86_400_000_000 {
        return Some(date.succ_opt()?.to_string());
    }
    let secs = micros / 1_000_000;
    Some(format!(
        "{date}T{:02}:{:02}:{:02}.{:06}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60,
        micros % 1_000_000
    ))
}

fn cell_xml(out: &mut String, wb: &Workbook, cell: &Cell) {
    out.push_str("<table:table-cell");
    if let Some(f) = &cell.formula {
        write!(out, " table:formula=\"{}\"", escape(&formula(f))).unwrap();
    }
    match &cell.value {
        CellValue::Empty => out.push_str("/>"),
        CellValue::Bool(b) => write!(
            out,
            " office:value-type=\"boolean\" office:boolean-value=\"{b}\"/>"
        )
        .unwrap(),
        CellValue::Number(n) => {
            if let Some(date) = iso_date(wb, cell, *n) {
                write!(out, " table:style-name=\"date\" office:value-type=\"date\" office:date-value=\"{date}\"/>").unwrap();
            } else {
                write!(
                    out,
                    " office:value-type=\"float\" office:value=\"{}\"/>",
                    crate::write::number(*n)
                )
                .unwrap();
            }
        }
        _ => {
            out.push_str(" office:value-type=\"string\"><text:p>");
            let text = cell.value.to_plain_string();
            for part in text.split_inclusive([' ', '\n', '\t']) {
                let body = part.trim_end_matches([' ', '\n', '\t']);
                out.push_str(&escape(body));
                out.push_str(match &part[body.len()..] {
                    " " => "<text:s/>",
                    "\n" => "<text:line-break/>",
                    "\t" => "<text:tab/>",
                    _ => "",
                });
            }
            out.push_str("</text:p></table:table-cell>");
        }
    }
}

/// Open and close nested groups at sparse row and column boundaries.
struct Groups {
    kind: &'static str,
    depth: u8,
    folded: std::collections::BTreeSet<(u32, u8)>,
}
impl Groups {
    fn new(sheet: &crate::Sheet, cols: bool) -> Self {
        let folded = sheet
            .groups(cols)
            .into_iter()
            .filter_map(|(a, _, s, d)| sheet.outline_line(cols, s).1.then_some((a, d)))
            .collect();
        Self {
            kind: if cols { "column" } else { "row" },
            depth: 0,
            folded,
        }
    }
    fn change(&mut self, out: &mut String, index: u32, depth: u8) {
        while self.depth > depth {
            write!(out, "</table:table-{}-group>", self.kind).unwrap();
            self.depth -= 1;
        }
        while self.depth < depth {
            let display = if self.folded.contains(&(index, self.depth)) {
                r#" table:display="false""#
            } else {
                ""
            };
            write!(out, "<table:table-{}-group{display}>", self.kind).unwrap();
            self.depth += 1;
        }
    }
}
fn content(wb: &Workbook) -> Result<String> {
    let mut out = format!(
        r#"<office:document-content office:version="1.3" xmlns:office="{OFFICE}"
xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0"
xmlns:of="urn:oasis:names:tc:opendocument:xmlns:of:1.2">
<office:automatic-styles>
<style:style style:name="rtl" style:family="table"><style:table-properties style:writing-mode="rl-tb"/></style:style>
<style:style style:name="ltr" style:family="table"><style:table-properties style:writing-mode="lr-tb"/></style:style>
<number:date-style style:name="iso"><number:year number:style="long"/><number:text>-</number:text><number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/></number:date-style>
<style:style style:name="date" style:family="table-cell" style:data-style-name="iso"/>
</office:automatic-styles><office:body><office:spreadsheet>"#
    );
    let c = wb.calculation;
    write!(out,r#"<table:calculation-settings table:precision-as-shown="{}"><table:iteration table:status="{}" table:steps="{}" table:maximum-difference="{}"/></table:calculation-settings>"#,!c.full_precision,if c.iterate{"enable"}else{"disable"},c.count,c.delta).unwrap();
    let limit = SecurityLimits::default().max_entry_uncompressed_bytes;
    for sheet in &wb.sheets {
        let direction = if sheet.right_to_left { "rtl" } else { "ltr" };
        let width = sheet.cells.keys().map(|&(_, c)| c + 1).max().unwrap_or(1);
        write!(
            out,
            r#"<table:table table:name="{}" table:style-name="{direction}">"#,
            escape(&sheet.name)
        )
        .unwrap();
        let mut columns = Groups::new(sheet, true);
        if sheet.columns.values().any(|s| s.outline > 0) {
            for c in 0..width.max(sheet.columns.keys().next_back().map_or(0, |c| c + 1)) {
                columns.change(&mut out, c, sheet.outline_line(true, c).0);
                out.push_str("<table:table-column/>");
            }
            columns.change(&mut out, 0, 0);
        } else {
            write!(
                out,
                r#"<table:table-column table:number-columns-repeated="{width}"/>"#
            )
            .unwrap();
        }
        let mut rows = Groups::new(sheet, false);
        let mut next_row = 0;
        let mut used: std::collections::BTreeSet<_> = sheet.cells.keys().map(|k| k.0).collect();
        used.extend(
            sheet
                .rows
                .iter()
                .filter_map(|(&i, s)| (s.outline > 0).then_some(i)),
        );
        if used.is_empty() {
            used.insert(0);
        }
        for row in used {
            if row > next_row {
                rows.change(&mut out, next_row, 0);
                write!(out,r#"<table:table-row table:number-rows-repeated="{}"><table:table-cell/></table:table-row>"#,row-next_row).unwrap();
            }
            rows.change(&mut out, row, sheet.outline_line(false, row).0);
            out.push_str("<table:table-row>");
            next_row = row + 1;
            let mut next_col = 0;
            for (&(_, col), cell) in sheet.cells.range((row, 0)..=(row, u32::MAX)) {
                if col > next_col {
                    write!(
                        out,
                        r#"<table:table-cell table:number-columns-repeated="{}"/>"#,
                        col - next_col
                    )
                    .unwrap();
                }
                cell_xml(&mut out, wb, cell);
                next_col = col + 1;
                if out.len() as u64 > limit {
                    return Err(JadawelError::SecurityLimit("ODS content too large".into()));
                }
            }
            if next_col == 0 {
                out.push_str("<table:table-cell/>");
            }
            out.push_str("</table:table-row>");
        }
        rows.change(&mut out, 0, 0);
        out.push_str("</table:table>");
    }
    out.push_str("</office:spreadsheet></office:body></office:document-content>");
    Ok(out)
}

fn failed(e: zip::result::ZipError) -> JadawelError {
    JadawelError::MalformedArchive(e.to_string())
}

/// Write an ODS file, retaining the original package's unrelated parts.
#[tracing::instrument(skip_all, fields(sheets = wb.sheets.len(), preserving = wb.ods_package.is_some()))]
pub fn write_ods(wb: &Workbook) -> Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(
        "mimetype",
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
    )
    .map_err(failed)?;
    zip.write_all(MIME.as_bytes())?;
    let mut manifest = format!(
        r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:media-type="{MIME}" manifest:version="1.3"/>"#
    );
    let mut extra = std::collections::BTreeMap::new();
    let mut has_styles = false;
    let mut has_meta = false;
    if let Some(bytes) = &wb.ods_package {
        let mut old = ZipArchive::new(Cursor::new(bytes.as_ref())).map_err(failed)?;
        let mut safe = SafeZip::open(bytes, SecurityLimits::default())?;
        if let Some(xml) = safe.read_utf8(MANIFEST)? {
            let doc = crate::security::parse_xml_safe(MANIFEST, &xml, &SecurityLimits::default())?;
            for entry in doc.root_element().children().filter(|n| n.is_element()) {
                let attr = |name: &str| {
                    entry
                        .attributes()
                        .find(|a| a.name() == name)
                        .map(|a| a.value())
                };
                if let Some(path) = attr("full-path") {
                    if !matches!(path, "/" | "content.xml" | "styles.xml" | "meta.xml") {
                        extra.insert(path.to_owned(), attr("media-type").unwrap_or("").to_owned());
                    }
                }
            }
        }
        for i in 0..old.len() {
            let entry = old.by_index_raw(i).map_err(failed)?;
            let Ok(name) = entry.name() else { continue };
            match name.as_ref() {
                "mimetype" | "content.xml" | MANIFEST => continue,
                "styles.xml" => has_styles = true,
                "meta.xml" => has_meta = true,
                path if !path.starts_with("META-INF/") && !path.ends_with('/') => {
                    extra.entry(path.to_owned()).or_default();
                }
                _ => {}
            }
            zip.raw_copy_file(entry).map_err(failed)?;
        }
    }
    for (path, media) in extra {
        write!(
            manifest,
            r#"<manifest:file-entry manifest:full-path="{}" manifest:media-type="{}"/>"#,
            escape(&path),
            escape(&media)
        )
        .unwrap();
    }
    for (name, kind, present) in [
        ("styles.xml", "styles", has_styles),
        ("meta.xml", "meta", has_meta),
        ("content.xml", "content", false),
    ] {
        write!(
            manifest,
            r#"<manifest:file-entry manifest:full-path="{name}" manifest:media-type="text/xml"/>"#
        )
        .unwrap();
        if !present {
            let xml = if kind == "content" {
                content(wb)?
            } else {
                format!(
                    r#"<office:document-{kind} xmlns:office="{OFFICE}" office:version="1.3"><office:{kind}/></office:document-{kind}>"#
                )
            };
            crate::write::write_drawing_part(&mut zip, name, xml.as_bytes())?;
        }
    }
    manifest.push_str("</manifest:manifest>");
    crate::write::write_drawing_part(&mut zip, MANIFEST, manifest.as_bytes())?;
    Ok(zip.finish().map_err(failed)?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::formula;

    #[test]
    fn references_and_argument_separators_leave_string_literals_alone() {
        assert_eq!(
            formula(r#"IF($A1>0,"B1,C1",'مبيعات 1'!B$2)"#),
            r#"of:=IF([.$A1]>0;"B1,C1";['مبيعات 1'.B$2])"#
        );
    }
}

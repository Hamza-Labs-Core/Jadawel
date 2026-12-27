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
    let direction = match wb.style(cell.style_id).alignment.reading_order {
        1 => "Left",
        2 => "Right",
        _ => "",
    };
    let date = match &cell.value {
        CellValue::Number(n) => iso_date(wb, cell, *n),
        _ => None,
    };
    let prefix = if date.is_some() { "date" } else { "cell" };
    if date.is_none() && cell.style_id > 0 && cell.style_id < wb.styles.len() {
        write!(out, r#" table:style-name="cell{}""#, cell.style_id).unwrap();
    } else if date.is_some() || !direction.is_empty() {
        write!(out, r#" table:style-name="{prefix}{direction}""#).unwrap();
    }
    match &cell.value {
        CellValue::Empty => out.push_str("/>"),
        CellValue::Bool(b) => write!(
            out,
            " office:value-type=\"boolean\" office:boolean-value=\"{b}\"/>"
        )
        .unwrap(),
        CellValue::Number(n) => {
            if let Some(date) = date {
                write!(
                    out,
                    " office:value-type=\"date\" office:date-value=\"{date}\"/>"
                )
                .unwrap();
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

fn content(
    wb: &Workbook,
    pictures: &std::collections::BTreeMap<(usize, usize), String>,
) -> Result<String> {
    let mut out = format!(
        r#"<office:document-content office:version="1.3" xmlns:office="{OFFICE}"
xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"
xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"
xmlns:xlink="http://www.w3.org/1999/xlink"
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
"#
    );
    for (id, style) in wb.styles.iter().enumerate().skip(1) {
        let weight = if style.font.bold { "bold" } else { "normal" };
        let slope = if style.font.italic {
            "italic"
        } else {
            "normal"
        };
        write!(out,r#"<style:style style:name="cell{id}" style:family="table-cell"><style:text-properties fo:font-weight="{weight}" fo:font-style="{slope}" fo:font-size="{}pt""#,style.font.size_pt).unwrap();
        if let Some(color) = style.font.color {
            write!(out, r##" fo:color="#{}""##, crate::chart_parts::rgb(color)).unwrap();
        }
        out.push_str("/>");
        if let Some(color) = style.fill.background {
            write!(
                out,
                r##"<style:table-cell-properties fo:background-color="#{}"/>"##,
                crate::chart_parts::rgb(color)
            )
            .unwrap();
        }
        if let Some(mode) = match style.alignment.reading_order {
            1 => Some("lr-tb"),
            2 => Some("rl-tb"),
            _ => None,
        } {
            write!(
                out,
                r#"<style:paragraph-properties style:writing-mode="{mode}"/>"#
            )
            .unwrap();
        }
        out.push_str("</style:style>");
    }
    for (index, sheet) in wb.sheets.iter().enumerate() {
        for (&col, spec) in sheet.columns.iter() {
            if let Some(px) = spec.width_px {
                write!(out,r#"<style:style style:name="col{index}_{col}" style:family="table-column"><style:table-column-properties style:column-width="{}in"/></style:style>"#,px/96.).unwrap();
            }
        }
    }
    for (suffix, mode) in [("Left", "lr-tb"), ("Right", "rl-tb")] {
        for (prefix, extra) in [("cell", ""), ("date", r#" style:data-style-name="iso""#)] {
            write!(out,r#"<style:style style:name="{prefix}{suffix}" style:family="table-cell"{extra}><style:paragraph-properties style:writing-mode="{mode}"/></style:style>"#).unwrap();
        }
    }
    out.push_str("</office:automatic-styles><office:body><office:spreadsheet>");
    let c = wb.calculation;
    write!(out,r#"<table:calculation-settings table:precision-as-shown="{}"><table:iteration table:status="{}" table:steps="{}" table:maximum-difference="{}"/></table:calculation-settings>"#,!c.full_precision,if c.iterate{"enable"}else{"disable"},c.count,c.delta).unwrap();
    let limit = SecurityLimits::default().max_entry_uncompressed_bytes;
    for (index, sheet) in wb.sheets.iter().enumerate() {
        let mut extras = std::collections::BTreeMap::<(u32, u32), String>::new();
        for (&at, text) in &sheet.comments {
            extras.insert(
                at,
                format!(
                    "<office:annotation><text:p>{}</text:p></office:annotation>",
                    escape(text)
                ),
            );
        }
        for (i, image) in sheet.images.iter().enumerate() {
            let Some(path) = pictures.get(&(index, i)) else {
                continue;
            };
            let a = &image.anchor;
            let (w, h) = (
                a.width_px.unwrap_or(112.) / 96.,
                a.height_px.unwrap_or(26.) / 96.,
            );
            write!(extras.entry((a.from_row,a.from_col)).or_default(),r#"<draw:frame draw:name="{}" svg:width="{w}in" svg:height="{h}in"><draw:image xlink:href="{}" xlink:type="simple" xlink:show="embed" xlink:actuate="onLoad"/></draw:frame>"#,escape(&image.name),escape(path)).unwrap();
        }
        let direction = if sheet.right_to_left { "rtl" } else { "ltr" };
        let width = sheet
            .cells
            .keys()
            .chain(extras.keys())
            .map(|&(_, c)| c + 1)
            .max()
            .unwrap_or(1);
        write!(
            out,
            r#"<table:table table:name="{}" table:style-name="{direction}">"#,
            escape(&sheet.name)
        )
        .unwrap();
        let mut start = 0;
        for (&col, spec) in sheet.columns.iter() {
            if spec.width_px.is_none() {
                continue;
            }
            if col > start {
                write!(
                    out,
                    r#"<table:table-column table:number-columns-repeated="{}"/>"#,
                    col - start
                )
                .unwrap();
            }
            write!(
                out,
                r#"<table:table-column table:style-name="col{index}_{col}"/>"#
            )
            .unwrap();
            start = col + 1;
        }
        if width > start {
            write!(
                out,
                r#"<table:table-column table:number-columns-repeated="{}"/>"#,
                width - start
            )
            .unwrap();
        }
        let mut next_row = 0;
        let mut next_col = 0;
        let empty = Cell::default();
        let mut extra = extras.iter().peekable();
        let mut cells = sheet.cells.iter().peekable();
        while let Some(&(row, col)) = cells
            .peek()
            .map(|p| p.0)
            .into_iter()
            .chain(extra.peek().map(|p| p.0))
            .min()
        {
            let cell = if cells.peek().is_some_and(|p| *p.0 == (row, col)) {
                cells.next().unwrap().1
            } else {
                &empty
            };
            if row >= next_row {
                if next_row != 0 {
                    out.push_str("</table:table-row>");
                }
                if row > next_row {
                    write!(out,r#"<table:table-row table:number-rows-repeated="{}"><table:table-cell/></table:table-row>"#,row-next_row).unwrap();
                }
                out.push_str("<table:table-row>");
                next_row = row + 1;
                next_col = 0;
            }
            if col > next_col {
                write!(
                    out,
                    r#"<table:table-cell table:number-columns-repeated="{}"/>"#,
                    col - next_col
                )
                .unwrap();
            }
            cell_xml(&mut out, wb, cell);
            if extra.peek().is_some_and(|p| *p.0 == (row, col)) {
                if out.ends_with("/>") {
                    out.truncate(out.len() - 2);
                    out.push('>');
                } else {
                    out.truncate(out.len() - "</table:table-cell>".len());
                }
                out.push_str(extra.next().unwrap().1);
                out.push_str("</table:table-cell>");
            }
            next_col = col + 1;
            if out.len() as u64 > limit {
                return Err(JadawelError::SecurityLimit("ODS content too large".into()));
            }
        }
        if next_row == 0 {
            out.push_str("<table:table-row><table:table-cell/>");
        }
        out.push_str("</table:table-row></table:table>");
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
    let mut settings = None;
    let mut has_styles = false;
    let mut has_meta = false;
    if let Some(bytes) = &wb.ods_package {
        let mut old = ZipArchive::new(Cursor::new(bytes.as_ref())).map_err(failed)?;
        let mut safe = SafeZip::open(bytes, SecurityLimits::default())?;
        settings = safe.read_utf8("settings.xml")?;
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
                "mimetype" | "content.xml" | "settings.xml" | MANIFEST => continue,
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
    let mut pictures = std::collections::BTreeMap::new();
    for (index, sheet) in wb.sheets.iter().enumerate() {
        for (i, image) in sheet.images.iter().enumerate() {
            let Some(pic) = &image.picture else { continue };
            let (ext, mime) = if pic.bytes.starts_with(b"<svg ") {
                ("svg", "image/svg+xml")
            } else if pic.bytes.starts_with(b"\x89PNG") {
                ("png", "image/png")
            } else {
                continue;
            };
            let mut path = format!("Pictures/Jadawel-{index}-{i}.{ext}");
            if let Some(existing) = image
                .target_part
                .as_ref()
                .filter(|p| p.starts_with("Pictures/") && extra.contains_key(*p))
            {
                path = existing.clone();
            } else {
                while extra.contains_key(&path) {
                    path.insert(9, '_');
                }
                crate::write::write_drawing_part(&mut zip, &path, &pic.bytes)?;
                extra.insert(path.clone(), mime.into());
            }
            pictures.insert((index, i), path);
        }
    }
    extra.insert("settings.xml".into(), "text/xml".into());
    let settings = view_settings(wb, settings.as_deref())?;
    crate::write::write_drawing_part(&mut zip, "settings.xml", settings.as_bytes())?;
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
                content(wb, &pictures)?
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

fn view_settings(wb: &Workbook, old: Option<&str>) -> Result<String> {
    const CONFIG: &str = "urn:oasis:names:tc:opendocument:xmlns:config:1.0";
    let mut tables = String::new();
    let original = old
        .map(|s| crate::security::parse_xml_safe("settings.xml", s, &SecurityLimits::default()))
        .transpose()?;
    let existing = original.as_ref().and_then(|d| {
        d.descendants().find(|n| {
            n.tag_name().name() == "config-item-map-named"
                && n.attribute((CONFIG, "name")) == Some("Tables")
        })
    });
    let entries: std::collections::HashMap<_, _> = existing
        .into_iter()
        .flat_map(|n| n.children())
        .filter_map(|n| Some((n.attribute((CONFIG, "name"))?, n)))
        .collect();
    for sheet in &wb.sheets {
        let split = sheet.split();
        let freeze = sheet.freeze_panes;
        let mode = |n, px| {
            if n > 0 {
                2
            } else if px > 0. {
                1
            } else {
                0
            }
        };
        let pos = |n, px: f32| if n > 0 { n } else { px.round() as u32 };
        let page = match sheet.sheet_mode() {
            crate::SheetMode::Normal => "normal",
            crate::SheetMode::PageLayout => "pageLayout",
            crate::SheetMode::PageBreakPreview => "pageBreakPreview",
        };
        let values = [
            ("ShowGrid", "boolean", sheet.show_gridlines.to_string()),
            (
                "HasColumnRowHeaders",
                "boolean",
                sheet.show_headings().to_string(),
            ),
            ("ShowZeroValues", "boolean", sheet.show_zeros().to_string()),
            ("ShowFormulas", "boolean", sheet.show_formulas().to_string()),
            (
                "ShowPageBreakPreview",
                "boolean",
                (page == "pageBreakPreview").to_string(),
            ),
            ("JadawelPageView", "string", page.to_owned()),
            (
                "HorizontalSplitMode",
                "short",
                mode(freeze.frozen_cols, split.x).to_string(),
            ),
            (
                "VerticalSplitMode",
                "short",
                mode(freeze.frozen_rows, split.y).to_string(),
            ),
            (
                "HorizontalSplitPosition",
                "int",
                pos(freeze.frozen_cols, split.x).to_string(),
            ),
            (
                "VerticalSplitPosition",
                "int",
                pos(freeze.frozen_rows, split.y).to_string(),
            ),
            (
                "ActiveSplitRange",
                "short",
                (u8::from(!split.bottom) * 2 + u8::from(split.trailing)).to_string(),
            ),
            ("PositionRight", "int", split.leading.1.to_string()),
            ("PositionBottom", "int", split.leading.0.to_string()),
        ];
        write!(
            tables,
            r#"<config:config-item-map-entry config:name="{}">"#,
            escape(&sheet.name)
        )
        .unwrap();
        if let Some(entry) = entries.get(sheet.name.as_str()) {
            for node in entry.children().filter(|n| n.is_element()) {
                if !values
                    .iter()
                    .any(|(k, _, _)| node.attribute((CONFIG, "name")) == Some(*k))
                {
                    tables.push_str(&node.document().input_text()[node.range()]);
                }
            }
        }
        for (key, kind, value) in values {
            write!(tables,r#"<config:config-item config:name="{key}" config:type="{kind}">{value}</config:config-item>"#).unwrap();
        }
        tables.push_str("</config:config-item-map-entry>");
    }
    let map = format!(
        r#"<config:config-item-map-named xmlns:config="{CONFIG}" config:name="Tables">{tables}</config:config-item-map-named>"#
    );
    if let Some(node) = existing {
        let mut out = node.document().input_text().to_owned();
        out.replace_range(node.range(), &map);
        return Ok(out);
    }
    let view = format!(
        r#"<config:config-item-set xmlns:config="{CONFIG}" config:name="ooo:view-settings"><config:config-item-map-indexed config:name="Views"><config:config-item-map-entry>{map}</config:config-item-map-entry></config:config-item-map-indexed></config:config-item-set>"#
    );
    // Keep the root namespaces (including any application-specific prefixes).
    if let Some(doc) = original.as_ref() {
        if let Some(settings) = doc
            .descendants()
            .find(|n| n.tag_name().name() == "settings")
        {
            let xml = doc.input_text();
            let range = settings.range();
            if let Some(end) = xml[range.clone()].rfind("</") {
                let mut out = xml.to_owned();
                out.insert_str(range.start + end, &view);
                return Ok(out);
            }
        }
    }
    Ok(format!(
        r#"<office:document-settings xmlns:office="{OFFICE}" xmlns:config="{CONFIG}" office:version="1.3"><office:settings>{view}</office:settings></office:document-settings>"#
    ))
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

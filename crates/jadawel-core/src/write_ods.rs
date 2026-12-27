// SPDX-License-Identifier: MPL-2.0
//! OpenDocument spreadsheet package writer.
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

use crate::chart_edit::worksheet_pictures::media;
use crate::model::{Cell, CellValue, ImagePlaceholder, Workbook};
use crate::security::{SafeZip, SecurityLimits};
use crate::{JadawelError, Result};
use std::collections::{BTreeMap, HashMap};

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
    expression(text, false)
}

fn expression(text: &str, in_name: bool) -> String {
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
    for reference in crate::formula::reference_spans(&input, true) {
        let range = reference.range;
        operators(&input[at..range.start], &mut out);
        at = range.end;
        let address = &input[range];
        out.push('[');
        let cells = if let Some((sheet, cells)) = address.rsplit_once('!') {
            if let Some((start, end)) = reference.sheet.as_deref().and_then(|s| s.split_once(':')) {
                let (first, last) = cells.split_once(':').unwrap_or((cells, cells));
                write!(
                    out,
                    "${}.{}:${}.{}]",
                    ods_sheet(start),
                    first,
                    ods_sheet(end),
                    last
                )
                .unwrap();
                continue;
            }
            if in_name {
                out.push('$');
            }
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

fn ods_sheet(sheet: &str) -> String {
    format!("'{}'", sheet.replace('\'', "''"))
}

/// The model is normalized to A1. An explicit base keeps offsets and mixed
/// references intact when another application opens the file.
fn write_names<'a>(
    out: &mut String,
    sheet: &str,
    names: impl Iterator<Item = (&'a String, &'a String)>,
    limit: u64,
) -> Result<()> {
    let mut names: Vec<_> = names.collect();
    if names.is_empty() {
        return Ok(());
    }
    names.sort_unstable();
    let base = escape(&format!("${}.$A$1", ods_sheet(sheet)));
    out.push_str("<table:named-expressions>");
    for (name, value) in names {
        let formula = expression(value.trim().trim_start_matches('='), true);
        // OpenFormula uses a dot for the inherited sheet on the second
        // endpoint. A named range uses the unbracketed address syntax.
        let address = formula
            .strip_prefix("of:=[")
            .and_then(|s| s.strip_suffix(']'))
            .filter(|s| s.starts_with('$') && !s.contains(['[', ']']))
            .map(|s| s.replace(":.", ":"));
        let (tag, attr, text) = match address.as_deref() {
            Some(address) => ("named-range", "cell-range-address", address),
            None => ("named-expression", "expression", formula.as_str()),
        };
        write!(
            out,
            r#"<table:{tag} table:name="{}" table:base-cell-address="{base}" table:{attr}="{}"/>"#,
            escape(name),
            escape(text)
        )
        .unwrap();
        if out.len() as u64 > limit {
            return Err(JadawelError::SecurityLimit("ODS content too large".into()));
        }
    }
    out.push_str("</table:named-expressions>");
    Ok(())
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

fn cell_xml(out: &mut String, wb: &Workbook, cell: &Cell, operation: Option<&str>) {
    out.push_str("<table:table-cell");
    if let Some(operation) = operation {
        write!(out, r#" table:formula="{operation}""#).unwrap();
    } else if let Some(f) = &cell.formula {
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

const SVG: &str = "urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0";

fn dimensions(image: &ImagePlaceholder) -> [(&'static str, String); 4] {
    let a = &image.anchor;
    let (x, y) = a.from_offset;
    [
        ("x", x),
        ("y", y),
        ("width", a.width_px.unwrap_or(160.)),
        ("height", a.height_px.unwrap_or(96.)),
    ]
    .map(|(key, n)| (key, format!("{:.8}in", n / 96.)))
}

/// Change only the geometry or accessible text, keeping fallbacks, styles and metadata.
pub(crate) fn edit_frame(xml: &str, image: &ImagePlaceholder, place: bool) -> Result<String> {
    let doc = crate::security::parse_xml_safe("draw:frame", xml, &SecurityLimits::default())?;
    let frame = doc.root_element();
    let mut edits = crate::keep::Edits::new(xml);
    if place {
        let mut prefix = "jdsvg".to_owned();
        while frame.lookup_namespace_uri(Some(&prefix)).is_some() {
            prefix.push('_');
        }
        let mut add = String::new();
        for (name, value) in dimensions(image) {
            if let Some(attr) = frame.attributes().find(|a| a.name() == name) {
                edits.replace(attr.range_value(), value);
            } else {
                write!(add, r#" {prefix}:{name}="{value}""#).unwrap();
            }
        }
        if !add.is_empty() {
            let at = 1 + crate::keep::tag_name(&xml[1..]).len();
            edits.replace(at..at, format!(r#" xmlns:{prefix}="{SVG}"{add}"#));
        }
        for attr in frame.attributes().filter(|a| {
            matches!(
                a.name(),
                "transform" | "end-cell-address" | "end-x" | "end-y"
            )
        }) {
            edits.replace(attr.range(), "");
        }
    } else {
        for node in frame.children().filter(|n| n.has_tag_name("desc")) {
            edits.remove(node);
        }
        if let Some(desc) = &image.description {
            edits.append(
                frame,
                &format!(r#"<svg:desc xmlns:svg="{SVG}">{}</svg:desc>"#, escape(desc)),
            );
        }
    }
    let out = edits.finish();
    crate::security::parse_xml_safe("draw:frame", &out, &SecurityLimits::default())?;
    Ok(out)
}

type MediaPaths = HashMap<*const u8, String>;
type CellFrames = BTreeMap<(u32, u32), String>;

fn frames(sheet: &crate::model::Sheet, paths: &MediaPaths) -> Result<(String, CellFrames)> {
    let mut cells = CellFrames::new();
    let mut absolute = String::new();
    let mut bytes = 0u64;
    let layout = crate::layout::GridLayout::for_sheet(sheet);
    for image in &sheet.images {
        let anchor = &image.anchor;
        let out = if anchor.is_absolute {
            &mut absolute
        } else {
            cells.entry((anchor.from_row, anchor.from_col)).or_default()
        };
        let start = out.len();
        if let Some(path) = image
            .picture
            .as_ref()
            .and_then(|p| paths.get(&p.bytes.as_ptr()))
        {
            let mut image = image.clone();
            let [_, _, w, h] = layout.place_of(anchor);
            image.anchor.width_px = Some(w as f32);
            image.anchor.height_px = Some(h as f32);
            write!(out, r#"<draw:frame draw:name="{}""#, escape(&image.name)).unwrap();
            for (name, value) in dimensions(&image) {
                write!(out, r#" svg:{name}="{value}""#).unwrap();
            }
            write!(out,r#"><draw:image xlink:href="{path}" xlink:type="simple" xlink:show="embed" xlink:actuate="onLoad"/>"#).unwrap();
            if let Some(desc) = &image.description {
                write!(out, "<svg:desc>{}</svg:desc>", escape(desc)).unwrap();
            }
            out.push_str("</draw:frame>");
        } else if let Some(raw) = &image.ods_frame {
            out.push_str(raw);
        }
        bytes += (out.len() - start) as u64;
        if bytes > SecurityLimits::default().max_entry_uncompressed_bytes {
            return Err(JadawelError::SecurityLimit("ODS pictures too large".into()));
        }
    }
    Ok((absolute, cells))
}

fn content(wb: &Workbook, paths: &MediaPaths) -> Result<String> {
    let mut out = format!(
        r#"<office:document-content office:version="1.3" xmlns:office="{OFFICE}"
xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"
xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
xmlns:svg="{SVG}" xmlns:xlink="http://www.w3.org/1999/xlink"
xmlns:dc="http://purl.org/dc/elements/1.1/"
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
        let notes = wb.annotations(sheet);
        let direction = if sheet.right_to_left { "rtl" } else { "ltr" };
        let (absolute, pictures) = frames(sheet, paths)?;
        let width = sheet
            .cells
            .keys()
            .chain(pictures.keys())
            .chain(notes.keys())
            .map(|&(_, c)| c + 1)
            .max()
            .unwrap_or(1);
        write!(
            out,
            r#"<table:table table:name="{}" table:style-name="{direction}">"#,
            escape(&sheet.name)
        )
        .unwrap();
        if !absolute.is_empty() {
            write!(out, "<table:shapes>{absolute}</table:shapes>").unwrap();
        }
        // Columns carry a width, an outline level or both. The rest need no style.
        let mut columns = Groups::new(sheet, true);
        let mut start = 0;
        for (&col, spec) in sheet.columns.iter() {
            if spec.width_px.is_none() && spec.outline == 0 {
                continue;
            }
            if col > start {
                columns.change(&mut out, start, 0);
                write!(
                    out,
                    r#"<table:table-column table:number-columns-repeated="{}"/>"#,
                    col - start
                )
                .unwrap();
            }
            columns.change(&mut out, col, spec.outline);
            if spec.width_px.is_some() {
                write!(
                    out,
                    r#"<table:table-column table:style-name="col{index}_{col}"/>"#
                )
                .unwrap();
            } else {
                out.push_str("<table:table-column/>");
            }
            start = col + 1;
        }
        columns.change(&mut out, start, 0);
        if width > start {
            write!(
                out,
                r#"<table:table-column table:number-columns-repeated="{}"/>"#,
                width - start
            )
            .unwrap();
        }
        let mut rows = Groups::new(sheet, false);
        let operations = crate::what_if::operations(sheet);
        let mut next_row = 0;
        let mut next_col = 0;
        // A note or picture can be the only content at a coordinate.
        let mut notes = notes.into_iter().peekable();
        // Pictures and outlined rows can exist without any populated cells.
        let mut details = sheet
            .rows
            .iter()
            .filter_map(|(&row, spec)| (spec.outline > 0).then_some((row, 0)))
            .peekable();
        let mut cells = sheet.cells.iter().peekable();
        let mut frames = pictures.into_iter().peekable();
        let empty = Cell::default();
        loop {
            let cell_at = cells.peek().map(|(pos, _)| **pos);
            let frame_at = frames.peek().map(|(pos, _)| *pos);
            let note_at = notes.peek().map(|(pos, _)| *pos);
            let Some(pos @ (row, col)) = cell_at
                .into_iter()
                .chain(frame_at)
                .chain(note_at)
                .chain(details.peek().copied())
                .min()
            else {
                break;
            };
            let _ = details.next_if_eq(&pos);
            let cell = if cell_at == Some(pos) {
                cells.next().unwrap().1
            } else {
                &empty
            };
            if row >= next_row {
                if next_row != 0 {
                    out.push_str("</table:table-row>");
                }
                if row > next_row {
                    rows.change(&mut out, next_row, 0);
                    write!(out,r#"<table:table-row table:number-rows-repeated="{}"><table:table-cell/></table:table-row>"#,row-next_row).unwrap();
                }
                rows.change(&mut out, row, sheet.outline_line(false, row).0);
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
            let start = out.len();
            cell_xml(&mut out, wb, cell, operations.get(&pos).map(String::as_str));
            let note = (note_at == Some(pos)).then(|| notes.next().unwrap().1);
            if note.is_some() || cell.hyperlink.is_some() {
                let tag = start + out[start..].find('>').unwrap();
                let inside = if out.as_bytes()[tag - 1] == b'/' {
                    out.truncate(tag - 1);
                    out.push('>');
                    let inside = out.len();
                    out.push_str("</table:table-cell>");
                    inside
                } else {
                    tag + 1
                };
                if let Some(link) = &cell.hyperlink {
                    let href = if link.is_external {
                        link.target.to_string()
                    } else {
                        let target = link.target.trim_start_matches('#');
                        target.rsplit_once('!').map_or_else(
                            || format!("#{target}"),
                            |(sheet, at)| format!("#{sheet}.{at}"),
                        )
                    };
                    let open = format!(
                        r#"<text:a xlink:type="simple" xlink:href="{}">"#,
                        escape(&href)
                    );
                    if out[inside..].starts_with("<text:p>") {
                        let end = inside + out[inside..].find("</text:p>").unwrap();
                        out.insert_str(end, "</text:a>");
                        out.insert_str(inside + "<text:p>".len(), &open);
                    } else {
                        out.insert_str(
                            inside,
                            &format!(
                                "<text:p>{open}{}</text:a></text:p>",
                                escape(&cell.value.to_plain_string())
                            ),
                        );
                    }
                }
                if let Some(note) = note {
                    let author = sheet
                        .note_authors
                        .get(&(row, col))
                        .map_or("Jadawel", |a| a.as_ref());
                    let body = note
                        .split('\n')
                        .map(|line| format!("<text:p>{}</text:p>", escape(line)))
                        .collect::<String>();
                    out.insert_str(inside,&format!("<office:annotation><dc:creator>{}</dc:creator>{body}</office:annotation>",escape(author)));
                }
            }
            if frame_at == Some(pos) {
                let picture = frames.next().unwrap().1;
                if out.ends_with("/>") {
                    out.truncate(out.len() - 2);
                    out.push('>');
                } else {
                    out.truncate(out.len() - "</table:table-cell>".len());
                }
                out.push_str(&picture);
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
        out.push_str("</table:table-row>");
        rows.change(&mut out, 0, 0);
        write_names(&mut out, &sheet.name, sheet.local_names.iter(), limit)?;
        out.push_str("</table:table>");
    }
    if let Some(sheet) = wb.sheets.first() {
        write_names(&mut out, &sheet.name, wb.defined_names.iter(), limit)?;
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
    // The original package was copied above, including every alternate file of its
    // frames. Only new pictures and pictures from an Excel workbook need new names.
    let mut paths = MediaPaths::new();
    let mut next = 0usize;
    for image in wb
        .sheets
        .iter()
        .flat_map(|s| &s.images)
        .filter(|i| i.ods_frame.is_none() || !wb.has_ods_package())
    {
        let (Some(picture), Some((ext, kind))) = (&image.picture, media(image)) else {
            continue;
        };
        if paths.contains_key(&picture.bytes.as_ptr()) {
            continue;
        }
        let path = loop {
            next += 1;
            let path = format!("Pictures/jadawel-{next}.{ext}");
            if !extra.contains_key(&path) {
                break path;
            }
        };
        crate::write::write_drawing_part(&mut zip, &path, &picture.bytes)?;
        paths.insert(picture.bytes.as_ptr(), path.clone());
        extra.insert(path, kind.into());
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
                content(wb, &paths)?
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

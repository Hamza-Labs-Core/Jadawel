// SPDX-License-Identifier: MPL-2.0
//! OpenDocument spreadsheet package (`.ods`, `.ots`) and Flat XML (`.fods`) writer.
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

use crate::chart_edit::worksheet_pictures::media;
use crate::model::{
    BorderEdge, BorderLineStyle, Cell, CellValue, HorizontalAlign, Hyperlink, ImagePlaceholder,
    VerticalAlign, Workbook,
};
use crate::security::{SafeZip, SecurityLimits};
use crate::validation::{Marks, Part};
use crate::{JadawelError, Result};

const MIME_ODS: &str = "application/vnd.oasis.opendocument.spreadsheet";
const MIME_OTS: &str = "application/vnd.oasis.opendocument.spreadsheet-template";
const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const CONFIG: &str = "urn:oasis:names:tc:opendocument:xmlns:config:1.0";
/// What no other program has a name for.
pub(crate) const EXTRA: &str = "https://github.com/Hamza-Labs-Core/Jadawel/open-document";
/// The names that LibreOffice has for what the format does not say, and our own.
const OWN_NAMES: &str = r#"xmlns:calcext="urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0"
xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0"
xmlns:jadawel="https://github.com/Hamza-Labs-Core/Jadawel/open-document""#;
const MANIFEST: &str = "META-INF/manifest.xml";
/// How many rows of merged cells, after the first of each, are marked as covered.
pub(crate) const MAX_COVERED_MERGE_ROWS: usize = 100_000;

pub(crate) fn escape(s: &str) -> String {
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
            _ if is_lost(c) => out.push('\u{fffd}'),
            _ => out.push(c),
        }
    }
    out
}

/// Whether XML has no way to write this.
fn is_lost(c: char) -> bool {
    matches!(
        c,
        '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}'
    )
}

/// A text as it comes back after [`escape`].
pub(crate) fn without_lost(text: &str) -> Cow<'_, str> {
    if text.contains(is_lost) {
        text.replace(is_lost, "\u{fffd}").into()
    } else {
        text.into()
    }
}

fn formula(text: &str) -> String {
    expression(text, false)
}

/// Where a link goes, as a file has it.
pub(crate) fn link_address(link: &Hyperlink) -> String {
    if link.is_external {
        return link.target.to_string();
    }
    let target = link.target.trim_start_matches('#');
    target.rsplit_once('!').map_or_else(
        || format!("#{target}"),
        |(sheet, at)| format!("#{sheet}.{at}"),
    )
}

pub(crate) fn expression(text: &str, in_name: bool) -> String {
    let input = format!("={text}");
    let mut out = String::from("of:=");
    let mut at = 1;
    let (mut in_list, mut brackets) = (false, 0_usize);
    let mut operators = |part: &str, out: &mut String| {
        let mut quoted = false;
        for c in part.chars() {
            match c {
                '"' => quoted = !quoted,
                _ if quoted => {}
                // The names of a table can have braces.
                '[' => brackets += 1,
                ']' => brackets = brackets.saturating_sub(1),
                '{' | '}' if brackets == 0 => in_list = c == '{',
                _ => {}
            }
            out.push(match c {
                ',' if !quoted => ';',
                // The rows of `{1,2;3,4}`.
                ';' if in_list && !quoted => '|',
                _ => c,
            });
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

pub(crate) fn ods_sheet(sheet: &str) -> String {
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

pub(crate) fn iso_date(wb: &Workbook, cell: &Cell, n: f64) -> Option<String> {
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

fn write_data_style(out: &mut String, id: usize, code: &str) -> Option<String> {
    let trimmed = code.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("General") || trimmed == "@" {
        return None;
    }
    if crate::numfmt::is_calendar_date(trimmed) {
        return Some("iso".to_owned());
    }
    let section = first_format_section(trimmed);
    let (decimals, grouping, has_percent, currency) = analyze_number_section(section);
    if has_percent {
        write!(
            out,
            r#"<number:percentage-style style:name="nf{id}"><number:number number:decimal-places="{decimals}"/><number:text>%</number:text></number:percentage-style>"#
        )
        .unwrap();
        return Some(format!("nf{id}"));
    }
    if let Some(symbol) = currency {
        write!(
            out,
            r#"<number:currency-style style:name="nf{id}"><number:currency-symbol>{}</number:currency-symbol><number:number number:decimal-places="{decimals}" number:grouping="{grouping}"/></number:currency-style>"#,
            escape(&symbol)
        )
        .unwrap();
        return Some(format!("nf{id}"));
    }
    if decimals > 0 || grouping {
        write!(
            out,
            r#"<number:number-style style:name="nf{id}"><number:number number:decimal-places="{decimals}" number:grouping="{grouping}"/></number:number-style>"#
        )
        .unwrap();
        return Some(format!("nf{id}"));
    }
    None
}

/// Whether numbers look the same after [`write_data_style`]. It has one section with an
/// optional currency in front, grouping, decimals or a percent sign.
fn keeps_number_format(code: &str) -> bool {
    let code = code.trim();
    if code.is_empty()
        || code.eq_ignore_ascii_case("General")
        // Every other date and time becomes this one.
        || code.eq_ignore_ascii_case("yyyy-mm-dd")
    {
        return true;
    }
    let is_symbol = |text: &str| !text.is_empty() && text.trim() == text;
    let after_symbol = if let Some(rest) = code.strip_prefix('"') {
        rest.split_once('"')
            .filter(|(symbol, _)| is_symbol(symbol))
            .map(|(_, digits)| digits)
    } else if let Some(rest) = code.strip_prefix("[$") {
        rest.split_once(']')
            .filter(|(symbol, _)| symbol.split('-').next().is_some_and(is_symbol))
            .map(|(_, digits)| digits)
    } else {
        code.strip_prefix(['$', '€', '£', '¥', '﷼'])
    };
    let digits = after_symbol.unwrap_or(code);
    let (digits, percent) = match digits.strip_suffix('%') {
        Some(digits) => (digits, true),
        None => (digits, false),
    };
    let (whole, decimals) = match digits.split_once('.') {
        Some((_, "")) => return false,
        Some(parts) => parts,
        None => (digits, ""),
    };
    let grouping = whole == "#,##0";
    if !(grouping || whole == "0") || decimals.len() > 8 || decimals.contains(|c: char| c != '0') {
        return false;
    }
    match (after_symbol.is_some(), percent) {
        (true, percent) => !percent,
        (false, true) => !grouping,
        (false, false) => grouping || !decimals.is_empty(),
    }
}

/// Whether a cell looks the same with what [`write_automatic_styles`] writes of its format.
/// Change the two together: a warning before saving depends on this.
pub(crate) fn keeps_style(wb: &Workbook, id: usize) -> bool {
    let Some(style) = wb.styles.get(id) else {
        return true;
    };
    let effects = &style.font.effects;
    let font = !style.font.underline
        && !style.font.strikethrough
        && !effects.outline
        && !effects.shadow
        && effects.underline == Default::default()
        && effects.position == Default::default();
    let edges = &style.borders;
    let borders = edges.diagonal.style == BorderLineStyle::None
        && [edges.left, edges.right, edges.top, edges.bottom]
            .iter()
            .all(|edge| {
                matches!(
                    edge.style,
                    BorderLineStyle::None
                        | BorderLineStyle::Thin
                        | BorderLineStyle::Medium
                        | BorderLineStyle::Thick
                        | BorderLineStyle::Dashed
                        | BorderLineStyle::MediumDashed
                        | BorderLineStyle::Dotted
                        | BorderLineStyle::Double
                )
            });
    let place = &style.alignment;
    let alignment = !place.shrink_to_fit
        && !place.justify_last_line
        && place.relative_indent == 0
        && place.indent == 0
        && place.text_rotation == 0
        && matches!(
            place.horizontal,
            HorizontalAlign::General
                | HorizontalAlign::Left
                | HorizontalAlign::Center
                | HorizontalAlign::Right
                | HorizontalAlign::Justify
        )
        && matches!(
            place.vertical,
            VerticalAlign::Top | VerticalAlign::Center | VerticalAlign::Bottom
        );
    font && borders
        && alignment
        && !style.fill.has_other_fill
        && wb.format_code_for(id).is_none_or(keeps_number_format)
}

fn first_format_section(code: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in code.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_quotes {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == ';' && !in_quotes {
            return &code[..idx];
        }
    }
    code
}

fn analyze_number_section(section: &str) -> (usize, bool, bool, Option<String>) {
    let mut in_quotes = false;
    let mut in_brackets = false;
    let mut after_dot = false;
    let mut decimals = 0usize;
    let mut grouping = false;
    let mut has_percent = false;
    let mut quoted_literal = String::new();
    let mut bracket_literal = String::new();
    let mut currency: Option<String> = None;

    for ch in section.chars() {
        if in_quotes {
            if ch == '"' {
                in_quotes = false;
                let sym = quoted_literal.trim();
                if !sym.is_empty() && currency.is_none() {
                    currency = Some(sym.to_owned());
                }
                quoted_literal.clear();
            } else {
                quoted_literal.push(ch);
            }
            continue;
        }
        if in_brackets {
            if ch == ']' {
                in_brackets = false;
                if let Some(rest) = bracket_literal.strip_prefix('$') {
                    let sym = rest.split('-').next().unwrap_or("").trim();
                    if !sym.is_empty() && currency.is_none() {
                        currency = Some(sym.to_owned());
                    }
                }
                bracket_literal.clear();
            } else {
                bracket_literal.push(ch);
            }
            continue;
        }
        match ch {
            '"' => in_quotes = true,
            '[' => in_brackets = true,
            '%' => has_percent = true,
            '.' => after_dot = true,
            ',' if !after_dot => grouping = true,
            '0' | '#' if after_dot => decimals = (decimals + 1).min(8),
            '$' | '€' | '£' | '¥' | '﷼' if currency.is_none() => {
                currency = Some(ch.to_string());
            }
            _ => {}
        }
    }
    (decimals, grouping, has_percent, currency)
}

fn write_border_attr(out: &mut String, attr: &str, edge: BorderEdge) {
    if edge.style == BorderLineStyle::None {
        return;
    }
    let kind = match edge.style {
        BorderLineStyle::Dashed
        | BorderLineStyle::MediumDashed
        | BorderLineStyle::DashDot
        | BorderLineStyle::DashDotDot
        | BorderLineStyle::MediumDashDot
        | BorderLineStyle::MediumDashDotDot
        | BorderLineStyle::SlantDashDot => "dashed",
        BorderLineStyle::Dotted => "dotted",
        BorderLineStyle::Double => "double",
        _ => "solid",
    };
    let width = match edge.style {
        BorderLineStyle::Medium
        | BorderLineStyle::MediumDashed
        | BorderLineStyle::MediumDashDot
        | BorderLineStyle::MediumDashDotDot
        | BorderLineStyle::SlantDashDot => "1.5pt",
        BorderLineStyle::Thick => "2.25pt",
        BorderLineStyle::Double => "2pt",
        BorderLineStyle::Hair => "0.5pt",
        _ => "0.75pt",
    };
    let color = edge
        .color
        .map(crate::chart_parts::rgb)
        .unwrap_or_else(|| "000000".to_owned());
    write!(out, r##" fo:{attr}="{width} {kind} #{color}""##).unwrap();
}

/// The text of a paragraph. Programs only keep one of several spaces that are not marked.
pub(crate) fn push_text(out: &mut String, text: &str) {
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
}

/// The attribute of a cell that has this validation rule.
fn entry_mark(rule: Option<usize>) -> String {
    rule.map_or(String::new(), |rule| {
        let name = crate::validation::ods_name(rule);
        format!(r#" table:content-validation-name="{name}""#)
    })
}

fn cell_xml(
    out: &mut String,
    wb: &Workbook,
    cell: &Cell,
    operation: Option<&str>,
    span: Option<(u32, u32)>,
    entry: Option<usize>,
    array: &str,
) {
    out.push_str("<table:table-cell");
    out.push_str(&entry_mark(entry));
    if let Some((rows, cols)) = span {
        if cols > 1 {
            write!(out, r#" table:number-columns-spanned="{cols}""#).unwrap();
        }
        if rows > 1 {
            write!(out, r#" table:number-rows-spanned="{rows}""#).unwrap();
        }
    }
    if let Some(operation) = operation {
        write!(out, r#" table:formula="{operation}""#).unwrap();
    } else if let Some(f) = &cell.formula {
        write!(out, " table:formula=\"{}\"", escape(&formula(f))).unwrap();
        out.push_str(array);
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
    if cell.style_id > 0 && cell.style_id < wb.styles.len() {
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
            push_text(out, &text);
            out.push_str("</text:p></table:table-cell>");
        }
    }
}

fn is_col_covered(intervals: &[(u32, u32)], col: u32) -> bool {
    intervals
        .iter()
        .any(|&(start, end)| col >= start && col <= end)
}

/// Cells without any content, up to `to_col`. Some of them can have validation rules.
fn emit_gap(
    out: &mut String,
    from_col: u32,
    to_col: u32,
    covered: &[(u32, u32)],
    entries: &[Part],
) {
    let mut at = from_col;
    for &(first, last, rule) in entries {
        let (first, end) = (first.max(at), (last + 1).min(to_col));
        if first < end {
            emit_gap_with_covered(out, at, first, covered, None);
            emit_gap_with_covered(out, first, end, covered, Some(rule));
            at = end;
        }
    }
    emit_gap_with_covered(out, at, to_col, covered, None);
}

fn emit_gap_with_covered(
    out: &mut String,
    from_col: u32,
    to_col: u32,
    covered: &[(u32, u32)],
    entry: Option<usize>,
) {
    if from_col >= to_col {
        return;
    }
    let mark = entry_mark(entry);
    let mut cur = from_col;
    for &(start, end) in covered {
        if end < cur {
            continue;
        }
        if start >= to_col {
            break;
        }
        if start > cur {
            write!(
                out,
                r#"<table:table-cell{mark} table:number-columns-repeated="{}"/>"#,
                start - cur
            )
            .unwrap();
            cur = start;
        }
        let cov_end = end.min(to_col.saturating_sub(1));
        let count = cov_end - cur + 1;
        if count == 1 {
            write!(out, "<table:covered-table-cell{mark}/>").unwrap();
        } else {
            write!(
                out,
                r#"<table:covered-table-cell{mark} table:number-columns-repeated="{count}"/>"#
            )
            .unwrap();
        }
        cur = cov_end + 1;
    }
    if cur < to_col {
        write!(
            out,
            r#"<table:table-cell{mark} table:number-columns-repeated="{}"/>"#,
            to_col - cur
        )
        .unwrap();
    }
}

/// The rest of a row after its last cell with content.
fn emit_trailing(out: &mut String, from_col: u32, covered: &[(u32, u32)], entries: &[Part]) {
    let covered_to = covered.last().map_or(0, |last| last.1.saturating_add(1));
    let entries_to = entries.last().map_or(0, |last| last.1 + 1);
    emit_gap(out, from_col, covered_to.max(entries_to), covered, entries);
}

/// Rows without any content, up to `to`. The cells of some can have validation rules.
fn empty_rows(out: &mut String, from: u32, to: u32, entries: &Marks) {
    let mut at = from;
    while at < to {
        let end = entries.until(at, to);
        write!(
            out,
            r#"<table:table-row table:number-rows-repeated="{}">"#,
            end - at
        )
        .unwrap();
        match entries.row(at) {
            [] => out.push_str("<table:table-cell/>"),
            parts => emit_trailing(out, 0, &[], parts),
        }
        out.push_str("</table:table-row>");
        at = end;
    }
}

/// Open and close nested groups at sparse row and column boundaries.
struct Groups {
    kind: &'static str,
    depth: u8,
    folded: BTreeSet<(u32, u8)>,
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

fn frames(
    sheet: &crate::model::Sheet,
    paths: &MediaPaths,
    embed_binary: bool,
) -> Result<(String, CellFrames)> {
    use base64::Engine as _;

    let mut cells = CellFrames::new();
    let mut absolute = String::new();
    let mut bytes = 0u64;
    let layout = crate::layout::GridLayout::for_sheet(sheet);
    let max_frame_bytes = if embed_binary {
        SecurityLimits::default().max_input_bytes
    } else {
        SecurityLimits::default().max_entry_uncompressed_bytes
    };
    for image in &sheet.images {
        let anchor = &image.anchor;
        let out = if anchor.is_absolute {
            &mut absolute
        } else {
            cells.entry((anchor.from_row, anchor.from_col)).or_default()
        };
        let start = out.len();
        if embed_binary {
            if let Some(picture) = &image.picture {
                let mut image = image.clone();
                let [_, _, w, h] = layout.place_of(anchor);
                image.anchor.width_px = Some(w as f32);
                image.anchor.height_px = Some(h as f32);
                write!(out, r#"<draw:frame draw:name="{}""#, escape(&image.name)).unwrap();
                for (name, value) in dimensions(&image) {
                    write!(out, r#" svg:{name}="{value}""#).unwrap();
                }
                out.push('>');
                if let Some(svg) = &picture.svg {
                    let encoded = base64::engine::general_purpose::STANDARD.encode(svg);
                    write!(
                        out,
                        r#"<draw:image draw:mime-type="image/svg+xml"><office:binary-data>{encoded}</office:binary-data></draw:image>"#
                    )
                    .unwrap();
                }
                if !picture.bytes.is_empty()
                    && picture.svg.as_deref() != Some(picture.bytes.as_ref())
                {
                    let mime = media(&image)
                        .map(|(_, kind)| kind)
                        .unwrap_or("application/octet-stream");
                    let encoded = base64::engine::general_purpose::STANDARD.encode(&picture.bytes);
                    write!(
                        out,
                        r#"<draw:image draw:mime-type="{}"><office:binary-data>{encoded}</office:binary-data></draw:image>"#,
                        escape(mime)
                    )
                    .unwrap();
                }
                if let Some(desc) = &image.description {
                    write!(out, "<svg:desc>{}</svg:desc>", escape(desc)).unwrap();
                }
                out.push_str("</draw:frame>");
            } else if let Some(raw) = image
                .ods_frame
                .as_deref()
                .filter(|r| r.contains("binary-data"))
            {
                out.push_str(raw);
            }
        } else if let Some(path) = image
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
        if bytes > max_frame_bytes {
            return Err(JadawelError::SecurityLimit("ODS pictures too large".into()));
        }
    }
    Ok((absolute, cells))
}

fn write_automatic_styles(out: &mut String, wb: &Workbook) {
    out.push_str(
        r#"<office:automatic-styles>
<style:style style:name="rtl" style:family="table"><style:table-properties style:writing-mode="rl-tb"/></style:style>
<style:style style:name="ltr" style:family="table"><style:table-properties style:writing-mode="lr-tb"/></style:style>
<number:date-style style:name="iso"><number:year number:style="long"/><number:text>-</number:text><number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/></number:date-style>
<style:style style:name="date" style:family="table-cell" style:data-style-name="iso"/>
"#,
    );
    for (id, style) in wb.styles.iter().enumerate().skip(1) {
        let data_style = wb
            .format_code_for(id)
            .and_then(|code| write_data_style(out, id, code));
        let weight = if style.font.bold { "bold" } else { "normal" };
        let slope = if style.font.italic {
            "italic"
        } else {
            "normal"
        };
        write!(
            out,
            r#"<style:style style:name="cell{id}" style:family="table-cell""#
        )
        .unwrap();
        if let Some(ds) = &data_style {
            write!(out, r#" style:data-style-name="{ds}""#).unwrap();
        }
        write!(
            out,
            r#"><style:text-properties fo:font-weight="{weight}" fo:font-style="{slope}" fo:font-size="{}pt""#,
            style.font.size_pt
        )
        .unwrap();
        if !style.font.family.is_empty() {
            write!(out, r#" fo:font-family="{}""#, escape(&style.font.family)).unwrap();
        }
        if let Some(color) = style.font.color {
            write!(out, r##" fo:color="#{}""##, crate::chart_parts::rgb(color)).unwrap();
        }
        out.push_str("/>");

        let has_borders = style.borders.left.style != BorderLineStyle::None
            || style.borders.right.style != BorderLineStyle::None
            || style.borders.top.style != BorderLineStyle::None
            || style.borders.bottom.style != BorderLineStyle::None;
        let lock = match (style.unlocked, style.hidden_formula) {
            (false, false) => None,
            (true, false) => Some("none"),
            (true, true) => Some("formula-hidden"),
            (false, true) => Some("protected formula-hidden"),
        };
        let has_cell_props = style.fill.background.is_some()
            || has_borders
            || lock.is_some()
            || style.alignment.wrap_text
            || matches!(
                style.alignment.vertical,
                VerticalAlign::Top | VerticalAlign::Center
            );
        if has_cell_props {
            out.push_str("<style:table-cell-properties");
            if let Some(color) = style.fill.background {
                write!(
                    out,
                    r##" fo:background-color="#{}""##,
                    crate::chart_parts::rgb(color)
                )
                .unwrap();
            }
            if let Some(lock) = lock {
                write!(out, r#" style:cell-protect="{lock}""#).unwrap();
            }
            write_border_attr(out, "border-left", style.borders.left);
            write_border_attr(out, "border-right", style.borders.right);
            write_border_attr(out, "border-top", style.borders.top);
            write_border_attr(out, "border-bottom", style.borders.bottom);
            if style.alignment.wrap_text {
                out.push_str(r#" fo:wrap-option="wrap""#);
            }
            match style.alignment.vertical {
                VerticalAlign::Top => out.push_str(r#" style:vertical-align="top""#),
                VerticalAlign::Center => out.push_str(r#" style:vertical-align="middle""#),
                _ => {}
            }
            out.push_str("/>");
        }

        let mode = match style.alignment.reading_order {
            1 => Some("lr-tb"),
            2 => Some("rl-tb"),
            _ => None,
        };
        let text_align = match style.alignment.horizontal {
            HorizontalAlign::Left => Some("left"),
            HorizontalAlign::Center => Some("center"),
            HorizontalAlign::Right => Some("right"),
            HorizontalAlign::Justify => Some("justify"),
            _ => None,
        };
        if mode.is_some() || text_align.is_some() {
            out.push_str("<style:paragraph-properties");
            if let Some(m) = mode {
                write!(out, r#" style:writing-mode="{m}""#).unwrap();
            }
            if let Some(ta) = text_align {
                write!(out, r#" fo:text-align="{ta}""#).unwrap();
            }
            out.push_str("/>");
        }
        out.push_str("</style:style>");
    }
    for (index, sheet) in wb.sheets.iter().enumerate() {
        for (&col, spec) in sheet.columns.iter() {
            if let Some(px) = spec.width_px {
                write!(
                    out,
                    r#"<style:style style:name="col{index}_{col}" style:family="table-column"><style:table-column-properties style:column-width="{}in"/></style:style>"#,
                    px / 96.
                )
                .unwrap();
            }
        }
        for (&row, spec) in sheet.rows.iter() {
            if let Some(px) = spec.height_px {
                write!(
                    out,
                    r#"<style:style style:name="row{index}_{row}" style:family="table-row"><style:table-row-properties style:row-height="{}in"/></style:style>"#,
                    px / 96.
                )
                .unwrap();
            }
        }
    }
    for (suffix, mode) in [("Left", "lr-tb"), ("Right", "rl-tb")] {
        for (prefix, extra) in [("cell", ""), ("date", r#" style:data-style-name="iso""#)] {
            write!(
                out,
                r#"<style:style style:name="{prefix}{suffix}" style:family="table-cell"{extra}><style:paragraph-properties style:writing-mode="{mode}"/></style:style>"#
            )
            .unwrap();
        }
    }
    out.push_str("</office:automatic-styles>");
}

/// Where the text of the cells goes while it is made, so that it is never there as a whole.
struct Drain<'a> {
    /// Without one, the text stays where it is.
    sink: Option<&'a mut dyn std::io::Write>,
    written: u64,
    /// The most bytes of all together.
    limit: u64,
}

impl Drain<'_> {
    /// Pass on what is there, if it is worth it. Nobody changes that any more.
    fn pass(&mut self, out: &mut String) -> Result<()> {
        if out.len() as u64 > self.left() {
            return Err(JadawelError::SecurityLimit("ODS content too large".into()));
        }
        if let Some(sink) = self.sink.as_mut().filter(|_| out.len() >= 64 * 1024) {
            sink.write_all(out.as_bytes())?;
            self.written += out.len() as u64;
            out.clear();
        }
        Ok(())
    }

    fn left(&self) -> u64 {
        self.limit.saturating_sub(self.written)
    }
}

/// The password of a protected sheet or structure, as the file had it.
fn push_keys(out: &mut String, keys: &[(String, String)]) {
    for (name, value) in keys {
        write!(out, r#" {name}="{}""#, escape(value)).unwrap();
    }
}

fn write_spreadsheet_body(
    out: &mut String,
    wb: &Workbook,
    paths: &MediaPaths,
    embed_binary: bool,
    drain: &mut Drain<'_>,
) -> Result<()> {
    out.push_str("<office:body><office:spreadsheet");
    if wb.structure_locked {
        out.push_str(r#" table:structure-protected="true""#);
        push_keys(out, &wb.ods_keys);
    }
    out.push('>');
    let c = wb.calculation;
    write!(
        out,
        r#"<table:calculation-settings table:precision-as-shown="{}"><table:iteration table:status="{}" table:steps="{}" table:maximum-difference="{}"/></table:calculation-settings>"#,
        !c.full_precision,
        if c.iterate { "enable" } else { "disable" },
        c.count,
        c.delta
    )
    .unwrap();
    let (rules, entries) = crate::validation::write_ods(wb);
    out.push_str(&rules);
    drain.pass(out)?;
    let mut arrays = crate::ods_arrays::Arrays::new(&wb.limits);
    for (index, sheet) in wb.sheets.iter().enumerate() {
        arrays.start(sheet);
        let notes = wb.annotations(sheet);
        let direction = if sheet.right_to_left { "rtl" } else { "ltr" };
        let (absolute, pictures) = frames(sheet, paths, embed_binary)?;

        // Collect merge spans and per-row covered column intervals.
        let mut merge_anchors: BTreeMap<(u32, u32), (u32, u32)> = BTreeMap::new();
        let mut covered_by_row: BTreeMap<u32, Vec<(u32, u32)>> = BTreeMap::new();
        let mut covered_row_budget = MAX_COVERED_MERGE_ROWS;
        for m in &sheet.merged_cells {
            let span_rows = m.end_row.saturating_sub(m.start_row).saturating_add(1);
            let span_cols = m.end_col.saturating_sub(m.start_col).saturating_add(1);
            if span_rows <= 1 && span_cols <= 1 {
                continue;
            }
            merge_anchors.insert((m.start_row, m.start_col), (span_rows, span_cols));
            if span_cols > 1 {
                covered_by_row
                    .entry(m.start_row)
                    .or_default()
                    .push((m.start_col + 1, m.end_col));
            }
            for r in m.start_row.saturating_add(1)..=m.end_row {
                if covered_row_budget == 0 {
                    break;
                }
                covered_row_budget -= 1;
                covered_by_row
                    .entry(r)
                    .or_default()
                    .push((m.start_col, m.end_col));
            }
        }
        for intervals in covered_by_row.values_mut() {
            intervals.sort_unstable();
            let mut merged: Vec<(u32, u32)> = Vec::with_capacity(intervals.len());
            for (start, end) in intervals.drain(..) {
                if let Some(last) = merged.last_mut() {
                    if start <= last.1.saturating_add(1) {
                        last.1 = last.1.max(end);
                        continue;
                    }
                }
                merged.push((start, end));
            }
            *intervals = merged;
        }

        let width = sheet
            .cells
            .keys()
            .chain(pictures.keys())
            .chain(notes.keys())
            .map(|&(_, c)| c + 1)
            .chain(sheet.merged_cells.iter().map(|m| m.end_col + 1))
            .chain([entries[index].cols()])
            .max()
            .unwrap_or(1)
            .max(1);
        write!(
            out,
            r#"<table:table table:name="{}" table:style-name="{direction}""#,
            escape(&sheet.name)
        )
        .unwrap();
        if sheet.protected {
            out.push_str(r#" table:protected="true""#);
            push_keys(out, &sheet.ods_keys);
        }
        out.push('>');
        out.push_str(&sheet.ods_protection());
        if !absolute.is_empty() {
            write!(out, "<table:shapes>{absolute}</table:shapes>").unwrap();
        }
        // Columns carry a width, visibility, an outline level, or a combination.
        let mut columns = Groups::new(sheet, true);
        let mut start = 0;
        for (&col, spec) in sheet.columns.iter() {
            let manually_hidden = spec.hidden && (spec.outline == 0 || spec.hidden_before_fold);
            if spec.width_px.is_none() && spec.outline == 0 && !manually_hidden {
                continue;
            }
            if col > start {
                columns.change(out, start, 0);
                write!(
                    out,
                    r#"<table:table-column table:number-columns-repeated="{}"/>"#,
                    col - start
                )
                .unwrap();
            }
            columns.change(out, col, spec.outline);
            out.push_str("<table:table-column");
            if spec.width_px.is_some() {
                write!(out, r#" table:style-name="col{index}_{col}""#).unwrap();
            }
            if manually_hidden {
                out.push_str(r#" table:visibility="collapse""#);
            }
            out.push_str("/>");
            start = col + 1;
        }
        columns.change(out, start, 0);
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
        // Rows with outlines, explicit heights, manual hiding, merge anchors, or covered merges.
        let mut detail_coords: BTreeSet<(u32, u32)> = sheet
            .rows
            .iter()
            .filter_map(|(&row, spec)| {
                let manually_hidden = spec.hidden && (spec.outline == 0 || spec.hidden_before_fold);
                (spec.outline > 0 || spec.height_px.is_some() || manually_hidden)
                    .then_some((row, 0))
            })
            .collect();
        detail_coords.extend(merge_anchors.keys().copied());
        detail_coords.extend(covered_by_row.keys().map(|&r| (r, 0)));
        let mut details = detail_coords.into_iter().peekable();
        let mut cells = sheet.cells.scan().peekable();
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
                Cow::Borrowed(&empty)
            };
            let note = (note_at == Some(pos)).then(|| notes.next().unwrap().1);
            let picture = (frame_at == Some(pos)).then(|| frames.next().unwrap().1);

            if row >= next_row {
                if next_row != 0 {
                    let prev_row = next_row - 1;
                    let covered = covered_by_row.get(&prev_row).map_or(&[][..], Vec::as_slice);
                    emit_trailing(out, next_col, covered, entries[index].row(prev_row));
                    out.push_str("</table:table-row>");
                }
                if row > next_row {
                    rows.change(out, next_row, 0);
                    empty_rows(out, next_row, row, &entries[index]);
                }
                rows.change(out, row, sheet.outline_line(false, row).0);
                out.push_str("<table:table-row");
                if let Some(spec) = sheet.rows.get(&row) {
                    if spec.height_px.is_some() {
                        write!(out, r#" table:style-name="row{index}_{row}""#).unwrap();
                    }
                    if spec.hidden && (spec.outline == 0 || spec.hidden_before_fold) {
                        out.push_str(r#" table:visibility="collapse""#);
                    }
                }
                out.push('>');
                next_row = row + 1;
                next_col = 0;
            }
            let covered_here = covered_by_row.get(&row).map_or(&[][..], Vec::as_slice);
            if is_col_covered(covered_here, col) && !merge_anchors.contains_key(&pos) {
                continue;
            }
            if col > next_col {
                emit_gap(out, next_col, col, covered_here, entries[index].row(row));
            }
            let start = out.len();
            let array = arrays.attributes(wb, sheet, pos, &cell);
            cell_xml(
                out,
                wb,
                &cell,
                operations.get(&pos).map(String::as_str),
                merge_anchors.get(&pos).copied(),
                entries[index].at(row, col),
                &array,
            );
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
                    let open = format!(
                        r#"<text:a xlink:type="simple" xlink:href="{}">"#,
                        escape(&link_address(link))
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
                    out.insert_str(
                        inside,
                        &format!(
                            "<office:annotation><dc:creator>{}</dc:creator>{body}</office:annotation>",
                            escape(author)
                        ),
                    );
                }
            }
            if let Some(picture) = picture {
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
            drain.pass(out)?;
        }
        let entries = &entries[index];
        if next_row > 0 {
            let last_row = next_row - 1;
            let covered = covered_by_row.get(&last_row).map_or(&[][..], Vec::as_slice);
            emit_trailing(out, next_col, covered, entries.row(last_row));
            out.push_str("</table:table-row>");
        } else if entries.rows() == 0 {
            out.push_str("<table:table-row><table:table-cell/></table:table-row>");
        }
        rows.change(out, 0, 0);
        empty_rows(out, next_row, entries.rows(), entries);
        // Those of named views are in the settings.
        let names = sheet.local_names.iter();
        let names = names.filter(|(name, _)| !crate::custom_view::is_place(&name.to_lowercase()));
        write_names(out, &sheet.name, names, drain.left())?;
        crate::sparkline::write_ods(out, sheet);
        out.push_str("</table:table>");
    }
    if let Some(sheet) = wb.sheets.first() {
        write_names(out, &sheet.name, wb.defined_names.iter(), drain.left())?;
    }
    out.push_str("</office:spreadsheet></office:body>");
    Ok(())
}

fn content(wb: &Workbook, paths: &MediaPaths, sink: &mut dyn std::io::Write) -> Result<()> {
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
xmlns:of="urn:oasis:names:tc:opendocument:xmlns:of:1.2"
{OWN_NAMES}>
"#
    );
    write_automatic_styles(&mut out, wb);
    let mut drain = Drain {
        sink: Some(&mut *sink),
        written: 0,
        limit: wb.limits.max_entry_uncompressed_bytes,
    };
    write_spreadsheet_body(&mut out, wb, paths, false, &mut drain)?;
    out.push_str("</office:document-content>");
    sink.write_all(out.as_bytes())?;
    Ok(())
}

fn failed(e: zip::result::ZipError) -> JadawelError {
    JadawelError::MalformedArchive(e.to_string())
}

/// Write an `.ods` OpenDocument Spreadsheet package, retaining the original package's unrelated parts.
#[tracing::instrument(skip_all, fields(sheets = wb.sheets.len(), format = "ods", preserving = wb.ods_package.is_some()))]
pub fn write_ods(wb: &Workbook) -> Result<Vec<u8>> {
    write_odf_package(wb, MIME_ODS, "ods")
}

/// Write an `.ots` OpenDocument Spreadsheet Template package.
#[tracing::instrument(skip_all, fields(sheets = wb.sheets.len(), format = "ots", preserving = wb.ods_package.is_some()))]
pub fn write_ots(wb: &Workbook) -> Result<Vec<u8>> {
    write_odf_package(wb, MIME_OTS, "ots")
}

/// Write a Flat XML OpenDocument Spreadsheet (`.fods`) as a single self-contained UTF-8 XML document.
#[tracing::instrument(skip_all, fields(sheets = wb.sheets.len(), format = "fods"))]
pub fn write_fods(wb: &Workbook) -> Result<Vec<u8>> {
    if !wb.truncation_warnings.is_empty() || wb.sheets.iter().any(|s| s.truncated) {
        return Err(JadawelError::SecurityLimit(
            "refusing to serialize truncated workbook".into(),
        ));
    }
    let mut out = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document office:version="1.3" office:mimetype="{MIME_ODS}"
xmlns:office="{OFFICE}"
xmlns:config="{CONFIG}"
xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"
xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
xmlns:svg="{SVG}" xmlns:xlink="http://www.w3.org/1999/xlink"
xmlns:dc="http://purl.org/dc/elements/1.1/"
xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0"
xmlns:of="urn:oasis:names:tc:opendocument:xmlns:of:1.2"
{OWN_NAMES}>
"#
    );
    let mut view = view_settings_set(wb, None)?;
    view.push_str(&crate::ods_views::settings(wb));
    write!(out, "<office:settings>{view}</office:settings>").unwrap();
    write_automatic_styles(&mut out, wb);
    let limit = wb.limits.max_input_bytes;
    let empty_paths = MediaPaths::new();
    let mut drain = Drain {
        sink: None,
        written: 0,
        limit,
    };
    write_spreadsheet_body(&mut out, wb, &empty_paths, true, &mut drain)?;
    out.push_str("</office:document>");
    if out.len() as u64 > limit {
        return Err(JadawelError::SecurityLimit(
            "FODS document exceeds size limit".into(),
        ));
    }
    tracing::info!(
        format = "fods",
        sheets = wb.sheets.len(),
        bytes = out.len(),
        "serialized flat OpenDocument spreadsheet"
    );
    Ok(out.into_bytes())
}

fn write_odf_package(wb: &Workbook, mime: &str, label: &'static str) -> Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(
        "mimetype",
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
    )
    .map_err(failed)?;
    zip.write_all(mime.as_bytes())?;
    let mut manifest = format!(
        r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:media-type="{mime}" manifest:version="1.3"/>"#
    );
    let mut extra = BTreeMap::new();
    let mut settings = None;
    let mut has_styles = false;
    let mut has_meta = false;
    if let Some(bytes) = &wb.ods_package {
        let mut old = ZipArchive::new(Cursor::new(bytes.as_ref())).map_err(failed)?;
        let mut safe = SafeZip::open_shared(bytes.clone(), SecurityLimits::clone(&wb.limits))?;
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
    let settings = crate::ods_views::put(wb, settings)?;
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
        if kind == "content" {
            let packed = crate::write::packed_part(&mut |sink| content(wb, &paths, sink))?;
            crate::write::add_packed_part(&mut zip, name, &packed)?;
        } else if !present {
            let xml = format!(
                r#"<office:document-{kind} xmlns:office="{OFFICE}" office:version="1.3"><office:{kind}/></office:document-{kind}>"#
            );
            crate::write::write_drawing_part(&mut zip, name, xml.as_bytes())?;
        }
    }
    manifest.push_str("</manifest:manifest>");
    crate::write::write_drawing_part(&mut zip, MANIFEST, manifest.as_bytes())?;
    let bytes = zip.finish().map_err(failed)?.into_inner();
    tracing::info!(
        format = label,
        sheets = wb.sheets.len(),
        bytes = bytes.len(),
        "serialized OpenDocument spreadsheet package"
    );
    Ok(bytes)
}

fn view_tables_map(wb: &Workbook, existing: Option<roxmltree::Node<'_, '_>>) -> String {
    let mut tables = String::new();
    let entries: HashMap<_, _> = existing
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
            write!(
                tables,
                r#"<config:config-item config:name="{key}" config:type="{kind}">{value}</config:config-item>"#
            )
            .unwrap();
        }
        tables.push_str("</config:config-item-map-entry>");
    }
    format!(
        r#"<config:config-item-map-named xmlns:config="{CONFIG}" config:name="Tables">{tables}</config:config-item-map-named>"#
    )
}

fn view_settings_set(wb: &Workbook, existing: Option<roxmltree::Node<'_, '_>>) -> Result<String> {
    let map = view_tables_map(wb, existing);
    Ok(format!(
        r#"<config:config-item-set xmlns:config="{CONFIG}" config:name="ooo:view-settings"><config:config-item-map-indexed config:name="Views"><config:config-item-map-entry>{map}</config:config-item-map-entry></config:config-item-map-indexed></config:config-item-set>"#
    ))
}

fn view_settings(wb: &Workbook, old: Option<&str>) -> Result<String> {
    let original = old
        .map(|s| crate::security::parse_xml_safe("settings.xml", s, &SecurityLimits::default()))
        .transpose()?;
    let existing = original.as_ref().and_then(|d| {
        d.descendants().find(|n| {
            n.tag_name().name() == "config-item-map-named"
                && n.attribute((CONFIG, "name")) == Some("Tables")
        })
    });
    if let Some(node) = existing {
        let map = view_tables_map(wb, Some(node));
        let mut out = node.document().input_text().to_owned();
        out.replace_range(node.range(), &map);
        return Ok(out);
    }
    let view = view_settings_set(wb, None)?;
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
    use crate::parser::ods::convert_ods_formula;

    #[test]
    fn references_and_argument_separators_leave_string_literals_alone() {
        assert_eq!(
            formula(r#"IF($A1>0,"B1,C1",'مبيعات 1'!B$2)"#),
            r#"of:=IF([.$A1]>0;"B1,C1";['مبيعات 1'.B$2])"#
        );
    }

    /// OpenFormula has `;` between the columns of a list, as between arguments, and `|` between
    /// its rows.
    #[test]
    fn rows_columns_and_arguments_have_their_own_separators_and_come_back() {
        for (here, there) in [
            ("{3;9;5}", "{3|9|5}"),
            ("{3,9,5}", "{3;9;5}"),
            ("SUM({1,2;3,4},5)", "SUM({1;2|3;4};5)"),
            ("INDEX({3;9;5},A1)", "INDEX({3|9|5};[.A1])"),
            (
                r#"IF(A1,INDEX({"a;b","c,d|e";"{f;g}","h""i;,|j"},1,2),"k;,|{")"#,
                r#"IF([.A1];INDEX({"a;b";"c,d|e"|"{f;g}";"h""i;,|j"};1;2);"k;,|{")"#,
            ),
            (
                "SUM(MAX({1;2},B1:C2),{-1.5,TRUE;#N/A,2},D1)",
                "SUM(MAX({1|2};[.B1:.C2]);{-1.5;TRUE|#N/A;2};[.D1])",
            ),
        ] {
            let written = formula(here);
            assert_eq!(written, format!("of:={there}"));
            assert_eq!(convert_ods_formula(&written), here);
        }
        // Spaces from another program, and `|` where it separates nothing.
        for (there, here) in [
            (
                "of:=SUM({1 ; 2 | 3 ; 4} ; [.A1])",
                "SUM({1 , 2 ; 3 , 4} , A1)",
            ),
            ("oooc:=SUM({1;2|3;4};5)", "SUM({1,2;3,4},5)"),
            (r#"of:="{1|2}"&{3|4}"#, r#""{1|2}"&{3;4}"#),
        ] {
            assert_eq!(convert_ods_formula(there), here);
        }
    }
}

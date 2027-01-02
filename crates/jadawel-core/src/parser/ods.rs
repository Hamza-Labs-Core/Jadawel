use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use roxmltree::Node;
use tracing::{debug, info, warn};

use crate::error::{JadawelError, Result};
use crate::filter::{Condition, FilterCompare, FilterRule};
use crate::hijri;
use crate::model::{
    parse_cell_ref, Alignment, BorderEdge, BorderLineStyle, Borders, Cell, CellError, CellStyle,
    CellValue, ChartKind, ChartModel, Color, ColumnSpec, DrawingAnchor, FillStyle, FontStyle,
    FreezePanes, HorizontalAlign, Hyperlink, ImagePlaceholder, MergedRange, RowSpec, Sheet,
    SourceFormat, VerticalAlign, Workbook, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use crate::ods_arrays::{self, Array, Arrays, Found, Written};
use crate::parser::pieces::{self, Pieces};
use crate::security::{parse_xml_safe, SafeZip, SecurityLimits};
use crate::table::{
    column_names, validate_table_name, Table, TableAutoFilter, TableColumn, Wanted,
};

mod check;

pub(super) use check::{check_flat, check_package};

#[derive(Debug, Default, Clone)]
struct OdsColStyle {
    width_px: Option<f32>,
}

#[derive(Debug, Default, Clone)]
struct OdsRowStyle {
    height_px: Option<f32>,
}

#[derive(Debug, Default, Clone)]
struct OdsTableStyle {
    rtl: bool,
}

const TEXT: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";

enum ParsedOdsCellItem {
    Covered {
        repeat: u32,
    },
    Cell {
        repeat: u32,
        style_id: usize,
        value: CellValue,
        /// How it is written, if a formula of this sheet needs to know it. See [`Found`].
        /// Few cells have it, so it does not make all of them larger.
        written: Option<Box<Written>>,
        formula: Option<Arc<str>>,
        hyperlink: Option<Arc<Hyperlink>>,
        note: Option<(Arc<str>, Arc<str>)>,
        span_cols: u32,
        span_rows: u32,
        array: Option<Array>,
        frames: Vec<ParsedOdsFrame>,
    },
}

struct ParsedOdsFrame {
    name: String,
    description: Option<String>,
    xml: Option<Arc<str>>,
    is_chart: bool,
    width_px: Option<f32>,
    height_px: Option<f32>,
    offset: (f32, f32),
    /// The files of the picture, which can be there in two kinds.
    files: Vec<String>,
    /// Embedded picture decoded from `<office:binary-data>` (used in Flat XML `.fods`).
    picture: Option<crate::picture::Picture>,
}

enum Base64Outcome {
    Ok(Vec<u8>),
    TooLarge,
    Invalid,
}

fn is_svg_payload(bytes: &[u8]) -> bool {
    let trimmed = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map_or(&[][..], |pos| &bytes[pos..]);
    if trimmed.starts_with(b"<svg") {
        return true;
    }
    if trimmed.starts_with(b"<?xml") {
        let head = &trimmed[..trimmed.len().min(512)];
        return head.windows(4).any(|w| w == b"<svg");
    }
    false
}

/// Decodes base64 text from `<office:binary-data>` while bounding decoded bytes BEFORE
/// and DURING decoding so oversized embedded images cannot exhaust memory.
fn decode_binary_data(bin: Node<'_, '_>, max_bytes: u64) -> Base64Outcome {
    use base64::{engine::general_purpose::STANDARD, Engine as _};

    let mut b64_len: u64 = 0;
    for chunk in bin
        .children()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
    {
        b64_len = b64_len
            .saturating_add(chunk.bytes().filter(|b| !b.is_ascii_whitespace()).count() as u64);
    }
    if b64_len == 0 {
        return Base64Outcome::Invalid;
    }
    // Each 4 base64 chars decode to 3 bytes (minus up to 2 padding bytes).
    if (b64_len / 4).saturating_mul(3) > max_bytes.saturating_add(2) {
        return Base64Outcome::TooLarge;
    }

    let reserve = ((b64_len / 4).saturating_mul(3))
        .min(max_bytes)
        .min(64 * 1024) as usize;
    let mut out = Vec::with_capacity(reserve);
    let mut buf = [0u8; 4096];
    let mut filled = 0usize;
    let mut saw_padding = false;

    for chunk in bin
        .children()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
    {
        for b in chunk.bytes() {
            if b.is_ascii_whitespace() {
                continue;
            }
            if saw_padding {
                return Base64Outcome::Invalid;
            }
            buf[filled] = b;
            filled += 1;
            if filled == buf.len() {
                saw_padding = buf[filled - 1] == b'=';
                if STANDARD.decode_vec(buf, &mut out).is_err() {
                    return Base64Outcome::Invalid;
                }
                if out.len() as u64 > max_bytes {
                    return Base64Outcome::TooLarge;
                }
                filled = 0;
            }
        }
    }
    if filled > 0 {
        if STANDARD.decode_vec(&buf[..filled], &mut out).is_err() {
            return Base64Outcome::Invalid;
        }
        if out.len() as u64 > max_bytes {
            return Base64Outcome::TooLarge;
        }
    }
    if out.is_empty() {
        return Base64Outcome::Invalid;
    }
    Base64Outcome::Ok(out)
}

// Keep the frame independently of the surrounding content.xml. Its prefixes, including
// any used only by extensions, can be different from those of our new document.
fn read_frame(frame: Node<'_, '_>, drawing_bytes_left: &mut u64) -> Option<(ParsedOdsFrame, bool)> {
    let is_chart = frame.children().any(|ch| ch.has_tag_name("object"));
    if !is_chart && !frame.children().any(|ch| ch.has_tag_name("image")) {
        return None;
    }
    let mut has_binary = false;
    let mut lost_binary = false;
    let mut picture: Option<crate::picture::Picture> = None;
    if !is_chart {
        for img in frame.children().filter(|n| n.has_tag_name("image")) {
            let Some(bin) = img
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "binary-data")
            else {
                continue;
            };
            has_binary = true;
            match decode_binary_data(bin, *drawing_bytes_left) {
                Base64Outcome::Ok(decoded) => {
                    *drawing_bytes_left = drawing_bytes_left.saturating_sub(decoded.len() as u64);
                    let file: Arc<[u8]> = Arc::from(decoded);
                    let is_svg = attr_local(img, "mime-type")
                        .is_some_and(|m| m.eq_ignore_ascii_case("image/svg+xml"))
                        || is_svg_payload(&file);
                    let kept =
                        picture.get_or_insert_with(|| crate::picture::Picture::new(file.clone()));
                    if is_svg {
                        kept.svg = Some(file);
                    } else {
                        kept.bytes = file;
                    }
                }
                Base64Outcome::TooLarge | Base64Outcome::Invalid => {
                    lost_binary = true;
                }
            }
        }
    }
    let xml = if has_binary {
        None
    } else {
        let raw = crate::keep::raw(frame);
        let head = &raw[..crate::keep::tag_len(raw)];
        let at = 1 + crate::keep::tag_name(&raw[1..]).len();
        let mut xml = raw[..at].to_owned();
        for ns in frame.namespaces() {
            if ns.name() == Some("xml") {
                continue;
            }
            let name = ns
                .name()
                .map_or_else(|| "xmlns".to_owned(), |s| format!("xmlns:{s}"));
            if !crate::keep::declares(head, &name) {
                xml.push_str(&format!(
                    r#" {name}="{}""#,
                    crate::table_xml::escape_xml_attr(ns.uri())
                ));
            }
        }
        xml.push_str(&raw[at..]);
        Some(Arc::from(xml))
    };
    let length = |name| {
        let raw = attr_local(frame, name)?;
        parse_ods_length_px_with_limit(raw, 1_000_000.)
    };
    let description = ["desc", "title"].into_iter().find_map(|tag| {
        frame
            .children()
            .find(|n| n.has_tag_name(tag))?
            .text()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
    });
    Some((
        ParsedOdsFrame {
            name: attr_local(frame, "name").unwrap_or("Object").to_owned(),
            description,
            xml,
            is_chart,
            width_px: length("width"),
            height_px: length("height"),
            offset: (
                length("x").unwrap_or_default(),
                length("y").unwrap_or_default(),
            ),
            files: frame
                .children()
                .filter(|n| n.has_tag_name("image"))
                .filter_map(|n| attr_local(n, "href"))
                .filter(|s| !s.contains(['\r', '\n']))
                .map(|s| s.strip_prefix("./").unwrap_or(s).to_owned())
                .collect(),
            picture,
        },
        lost_binary,
    ))
}

impl ParsedOdsFrame {
    /// The bytes that each cell with this frame counts for.
    fn size(&self) -> usize {
        128 + self.name.len()
            + self.description.as_ref().map_or(0, String::len)
            + self.files.iter().map(String::len).sum::<usize>()
    }

    fn add(&self, sheet: &mut Sheet, r: u32, c: u32, absolute: bool) {
        let anchor = DrawingAnchor {
            from_row: r,
            from_col: c,
            to_row: r.saturating_add(8),
            to_col: c.saturating_add(4),
            width_px: self.width_px,
            height_px: self.height_px,
            from_offset: self.offset,
            is_absolute: absolute,
            ..Default::default()
        }
        .clamped();
        if self.is_chart {
            sheet.charts.push(ChartModel {
                title: Some(self.name.clone()),
                kind: ChartKind::Column,
                series: Vec::new(),
                show_legend: true,
                anchor,
                look: Default::default(),
            });
        } else {
            sheet.images.push(ImagePlaceholder {
                name: self.name.clone(),
                description: self.description.clone(),
                target_part: Some(self.files.join("\n")).filter(|f| !f.is_empty()),
                ods_frame: self.xml.clone(),
                picture: self.picture.clone(),
                anchor,
                ..Default::default()
            });
        }
    }
}

/// Returns `true` when non-ZIP bytes appear to be a Flat XML OpenDocument
/// Spreadsheet (`.fods`).
pub(crate) fn looks_like_fods(bytes: &[u8]) -> bool {
    let sample = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let trimmed = sample
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map_or(&[][..], |pos| &sample[pos..]);
    if !trimmed.starts_with(b"<?xml")
        && !trimmed.starts_with(b"<office:document")
        && !trimmed.starts_with(b"<document")
    {
        return false;
    }
    let head = &trimmed[..trimmed.len().min(4096)];
    let Ok(text) = std::str::from_utf8(head) else {
        return false;
    };
    (text.contains("<office:document") || text.contains("<document"))
        && (text.contains("urn:oasis:names:tc:opendocument:xmlns:office:1.0")
            || text.contains("application/vnd.oasis.opendocument.spreadsheet"))
}

/// The XML of a flat file.
fn flat_xml<'a>(bytes: &'a [u8], limits: &SecurityLimits) -> Result<&'a str> {
    if bytes.len() as u64 > limits.max_input_bytes {
        return Err(JadawelError::SecurityLimit(format!(
            "FODS input {} bytes exceeds max {}",
            bytes.len(),
            limits.max_input_bytes
        )));
    }
    std::str::from_utf8(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)).map_err(|e| {
        JadawelError::MalformedXml {
            part: "document.fods".to_string(),
            message: format!("invalid UTF-8: {e}"),
        }
    })
}

/// Whether the root of a flat file is a document with a spreadsheet in it.
fn check_flat_root(root: Node<'_, '_>) -> Result<()> {
    if root.tag_name().name() != "document" {
        return Err(JadawelError::MalformedContent(
            "FODS root element must be <office:document>".into(),
        ));
    }
    if let Some(mime) = attr_local(root, "mimetype") {
        if mime != "application/vnd.oasis.opendocument.spreadsheet"
            && mime != "application/vnd.oasis.opendocument.spreadsheet-template"
        {
            return Err(JadawelError::MalformedContent(
                "Flat ODF document is not a spreadsheet".into(),
            ));
        }
    }
    let has_spreadsheet = root
        .descendants()
        .any(|n| n.is_element() && n.tag_name().name() == "spreadsheet");
    if !has_spreadsheet {
        return Err(JadawelError::MalformedContent(
            "FODS document contains no <office:spreadsheet>".into(),
        ));
    }
    Ok(())
}

/// Parses a Flat XML OpenDocument Spreadsheet (`.fods`) with strict [`SecurityLimits`].
#[tracing::instrument(skip_all, fields(bytes_len = bytes.len(), format = "fods"))]
pub fn parse_fods(bytes: &[u8], title: &str, limits: &SecurityLimits) -> Result<Workbook> {
    let xml = flat_xml(bytes, limits)?;
    let pieces = Pieces::new("document.fods", xml, pieces::is_table_row, limits)?;
    let doc = pieces.document()?;
    let root = doc.root_element();
    check_flat_root(root)?;
    let wb = parse_odf_document(
        root,
        &pieces,
        None,
        Some(root),
        title,
        SourceFormat::Fods,
        Vec::new(),
        None,
        limits,
    )?;
    info!(
        format = "fods",
        sheets = wb.sheets.len(),
        "parsed flat OpenDocument spreadsheet"
    );
    Ok(wb)
}

/// Parses an `.ods` (OpenDocument Spreadsheet) from an already-validated [`SafeZip`].
#[tracing::instrument(skip_all, fields(format = "ods"))]
pub fn parse_ods_from_zip(
    zip: &mut SafeZip,
    title: &str,
    limits: &SecurityLimits,
) -> Result<Workbook> {
    parse_ods_from_zip_with_format(zip, title, SourceFormat::Ods, limits)
}

/// Parses an `.ods` or `.ots` OpenDocument spreadsheet package from an already-validated [`SafeZip`].
#[tracing::instrument(skip_all, fields(format = ?format))]
pub fn parse_ods_from_zip_with_format(
    zip: &mut SafeZip,
    title: &str,
    format: SourceFormat,
    limits: &SecurityLimits,
) -> Result<Workbook> {
    let styles_xml = zip.read_utf8("styles.xml")?;
    let styles_doc = styles_xml
        .as_deref()
        .map(|xml| parse_xml_safe("styles.xml", xml, limits))
        .transpose()?;

    let pieces = Pieces::from_zip(zip, "content.xml", pieces::is_table_row, limits)?
        .ok_or_else(no_content)?;
    let content_doc = pieces.document()?;

    let settings_xml = zip.read_utf8("settings.xml")?;
    let settings_doc = settings_xml
        .as_deref()
        .and_then(|xml| parse_xml_safe("settings.xml", xml, limits).ok());

    let ignored = zip.ignored_active_parts.clone();
    let wb = parse_odf_document(
        content_doc.root_element(),
        &pieces,
        styles_doc.as_ref().map(roxmltree::Document::root_element),
        settings_doc.as_ref().map(roxmltree::Document::root_element),
        title,
        format,
        ignored,
        Some(zip),
        limits,
    )?;
    info!(
        format = ?format,
        sheets = wb.sheets.len(),
        "parsed OpenDocument spreadsheet package"
    );
    Ok(wb)
}

fn no_content() -> JadawelError {
    JadawelError::MalformedArchive("ODS missing content.xml".into())
}

/// How deep a row or column is in groups, and whether one of them is closed.
struct Outline {
    level: u8,
    hidden: bool,
}

impl Outline {
    /// The rows or columns that get this outline, which are none without a group.
    fn lines(&self, start: u32, end: u32) -> Result<std::ops::Range<u32>> {
        if self.level == 0 {
            return Ok(0..0);
        }
        if end.saturating_sub(start) > crate::edit::MAX_RANGE_EDIT_CELLS as u32 {
            return Err(JadawelError::SecurityLimit("ODS outline too large".into()));
        }
        Ok(start..end)
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_odf_document(
    content_root: Node<'_, '_>,
    pieces: &Pieces<'_>,
    styles_root: Option<Node<'_, '_>>,
    settings_root: Option<Node<'_, '_>>,
    title: &str,
    format: SourceFormat,
    ignored_active_parts: Vec<String>,
    zip: Option<&mut SafeZip>,
    limits: &SecurityLimits,
) -> Result<Workbook> {
    let mut wb = Workbook::new(title, format);
    wb.ignored_active_parts = ignored_active_parts;
    let mut file = pieces.file();
    let mut rows = pieces.rows(&mut file)?;

    let mut style_map: HashMap<String, usize> = HashMap::new();
    let mut col_styles: HashMap<String, OdsColStyle> = HashMap::new();
    let mut row_styles: HashMap<String, OdsRowStyle> = HashMap::new();
    let mut table_styles: HashMap<String, OdsTableStyle> = HashMap::new();
    let mut data_styles: HashMap<String, Arc<str>> = HashMap::new();
    let mut total_bytes: usize = 0;

    if let Some(styles_node) = styles_root {
        collect_ods_styles(
            styles_node,
            &mut |style| wb.add_style(style),
            &mut style_map,
            &mut col_styles,
            &mut row_styles,
            &mut table_styles,
            &mut data_styles,
            &mut total_bytes,
            limits,
        )?;
    }

    const OFFICE_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
    const TABLE_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
    if let Some(n) = content_root
        .descendants()
        .find(|n| n.has_tag_name((TABLE_NS, "calculation-settings")))
    {
        if let Some(i) = n
            .children()
            .find(|i| i.has_tag_name((TABLE_NS, "iteration")))
        {
            wb.calculation = crate::calculation::Calculation::limits(
                i.attribute((TABLE_NS, "steps")),
                i.attribute((TABLE_NS, "maximum-difference")),
            );
            wb.calculation.iterate = i.attribute((TABLE_NS, "status")) == Some("enable");
        }
        wb.calculation.full_precision = !matches!(
            n.attribute((TABLE_NS, "precision-as-shown")),
            Some("true" | "1")
        );
    }

    collect_ods_styles(
        content_root,
        &mut |style| wb.add_style(style),
        &mut style_map,
        &mut col_styles,
        &mut row_styles,
        &mut table_styles,
        &mut data_styles,
        &mut total_bytes,
        limits,
    )?;

    if let Some(book) = content_root
        .descendants()
        .find(|n| n.has_tag_name((OFFICE_NS, "spreadsheet")))
    {
        wb.read_ods_protection(book);
    }

    let view_map = settings_root.map(parse_ods_views_node).unwrap_or_default();

    let mut filter_runs = Vec::new();
    let mut sheet_arrays = Vec::new();
    let mut total_cells: usize = 0;
    let mut styled_cells: usize = 0;
    let mut repeat_work: usize = 0;
    let mut drawing_bytes_left: u64 = limits.max_drawing_bytes;
    let date_1904 = wb.date_1904;
    // Dates are serial numbers in the model, even without an explicit ODF style.
    let date_style = wb.add_style(date_format());

    let roots = styles_root.into_iter().chain([content_root]);
    let hiding: HashSet<&str> = roots.flat_map(styles_that_hide).collect();
    let entries = crate::validation::OdsDefinitions::of(content_root);
    let mut entry_places = Vec::new();
    for table in content_root
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "table")
    {
        if wb.sheets.len() >= limits.max_sheets {
            return Err(too_many_sheets(limits));
        }

        let name = attr_local(table, "name").unwrap_or("Sheet").to_string();
        let mut sheet = Sheet::new(name.clone());
        sheet.read_ods_protection(table);

        if let Some(ts_name) = attr_local(table, "style-name") {
            if let Some(ts) = table_styles.get(ts_name) {
                sheet.right_to_left = ts.rtl;
            }
        }
        if let Some(view) = view_map.get(&name) {
            view.apply(&mut sheet);
        }

        sheet.sparklines = crate::sparkline::read_ods(table);

        let mut places = crate::validation::Places::default();
        let mut filtered = Vec::new();
        let mut arrays = Found::new(attr_local(table, "name").is_some_and(|name| !name.is_empty()));
        let mut col_cursor: u32 = 0;
        let mut row_cursor: u32 = 0;
        let mut seen_merges: HashSet<MergedRange> = HashSet::new();

        // Many rows are not in this tree, and are looked at on their own below.
        let mut hides_cells = uses_style(table, &hiding);
        // Descend only through table line containers, never into nested cell tables.
        let mut closed = HashMap::new();
        let mut stack = vec![table.children()];
        while let Some(nodes) = stack.last_mut() {
            let Some(child) = nodes.next() else {
                stack.pop();
                continue;
            };
            // Many rows that are read on their own have one node here in their place.
            let is_run = pieces.is_run(child);
            if !child.is_element() && !is_run {
                continue;
            }
            match child.tag_name().name() {
                "table-header-rows"
                | "table-header-columns"
                | "table-rows"
                | "table-columns"
                | "table-row-group"
                | "table-column-group" => {
                    stack.push(child.children());
                    continue;
                }
                "shapes" => {
                    for node in child.children().filter(Node::is_element) {
                        if let Some((frame, lost)) = node
                            .has_tag_name("frame")
                            .then(|| read_frame(node, &mut drawing_bytes_left))
                            .flatten()
                        {
                            if let Some(xml) = &frame.xml {
                                account_bytes(&mut total_bytes, xml.len(), limits)?;
                            }
                            if lost {
                                sheet.lost_drawings = true;
                            }
                            frame.add(&mut sheet, 0, 0, true);
                        } else {
                            sheet.lost_drawings = true;
                        }
                    }
                    continue;
                }
                "table-row" | "table-column" => {}
                _ if is_run => {}
                _ => continue,
            }
            let cols = child.tag_name().name() == "table-column";
            let group = if cols {
                "table-column-group"
            } else {
                "table-row-group"
            };
            let groups: Vec<_> = child
                .ancestors()
                .take_while(|n| *n != table)
                .filter(|n| n.tag_name().name() == group)
                .collect();
            let is_closed =
                |n: &&Node<'_, '_>| matches!(attr_local(**n, "display"), Some("false" | "0"));
            let shut: Vec<_> = groups.iter().filter(is_closed).map(Node::id).collect();
            let outline = Outline {
                level: groups.len().min(7) as u8,
                hidden: !shut.is_empty(),
            };
            if cols {
                let start = col_cursor;
                let repeat = attr_local(child, "number-columns-repeated")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(1);
                let hidden = matches!(
                    attr_local(child, "visibility"),
                    Some("collapse") | Some("filter")
                );
                let width_px = attr_local(child, "style-name")
                    .and_then(|s| col_styles.get(s))
                    .and_then(|cs| cs.width_px);
                let default_style_id = attr_local(child, "default-cell-style-name")
                    .and_then(|s| style_map.get(s).copied());

                if outline.level > 0 || width_px.is_some() || hidden || default_style_id.is_some() {
                    let capped = repeat.min(MAX_EXCEL_COLS.saturating_sub(col_cursor)).min(
                        if outline.level > 0 {
                            MAX_EXCEL_COLS
                        } else {
                            1024
                        },
                    );
                    if capped < repeat && col_cursor.saturating_add(repeat) <= limits.max_col_index
                    {
                        sheet.truncated = true;
                    }
                    for offset in 0..capped {
                        let c = col_cursor.saturating_add(offset);
                        if c <= limits.max_col_index {
                            sheet.columns.insert(
                                c,
                                ColumnSpec {
                                    width_px,
                                    hidden,
                                    default_style_id,
                                    ..Default::default()
                                },
                            );
                        }
                    }
                }
                col_cursor = col_cursor.saturating_add(repeat);
                let end = col_cursor.min(MAX_EXCEL_COLS);
                closed.extend(shut.iter().map(|&group| (group, (true, end))));
                for index in outline.lines(start, end)? {
                    let spec = sheet.columns.entry(index).or_default();
                    spec.outline = outline.level;
                    spec.hidden |= outline.hidden;
                }
                continue;
            }
            rows.visit(child, &mut |row, _| {
                let start = row_cursor;
                parse_ods_row(
                    row,
                    &mut row_cursor,
                    &mut filtered,
                    &mut arrays,
                    &mut sheet,
                    &style_map,
                    &row_styles,
                    date_style,
                    date_1904,
                    &mut seen_merges,
                    &mut total_cells,
                    &mut styled_cells,
                    &mut total_bytes,
                    &mut repeat_work,
                    &mut drawing_bytes_left,
                    limits,
                )?;
                let end = row_cursor.min(MAX_EXCEL_ROWS);
                places.row(&entries, row, start, end);
                hides_cells = hides_cells || uses_style(row, &hiding);
                closed.extend(shut.iter().map(|&group| (group, (false, end))));
                for index in outline.lines(start, end)? {
                    let spec = sheet.rows.entry(index).or_default();
                    spec.outline = outline.level;
                    spec.hidden |= outline.hidden;
                }
                Ok(())
            })?;
        }
        for (cols, end) in closed.into_values() {
            if cols && end < MAX_EXCEL_COLS {
                sheet.columns.entry(end).or_default().collapsed = true;
            }
            if !cols && end < MAX_EXCEL_ROWS {
                sheet.rows.entry(end).or_default().collapsed = true;
            }
        }

        if sheet.truncated {
            wb.truncation_warnings.push(format!(
                "ODS sheet '{}' reached a repeat/cell safety cap and was truncated",
                sheet.name
            ));
        }

        debug!(
            cells = sheet.cells.len(),
            rtl = sheet.right_to_left,
            protected = sheet.protected,
            truncated = sheet.truncated,
            merged = sheet.merged_cells.len(),
            "parsed ODS worksheet"
        );
        if hides_cells {
            sheet.unkept.insert(crate::losses::LossKind::CellProtection);
        }
        crate::what_if::read_operations(&mut sheet);
        filter_runs.push(filtered);
        sheet_arrays.push(arrays);
        entry_places.push(places);
        wb.sheets.push(sheet);
    }

    if wb.sheets.is_empty() {
        return Err(no_tables());
    }

    read_names(content_root, &mut wb, &mut total_bytes, limits)?;
    crate::validation::read_ods(&mut wb, &entries, entry_places);
    if let Some(zip) = zip {
        read_pictures(zip, &mut wb, limits);
    }

    parse_ods_database_ranges(content_root, &mut wb, &mut total_bytes, limits)?;

    // Merged cells, tables and the values of all rows are there now.
    let mut arrays = Arrays::new(limits);
    let mut names: HashMap<String, usize> = HashMap::new();
    for sheet in &wb.sheets {
        *names.entry(sheet.name.to_lowercase()).or_default() += 1;
    }
    for (sheet, found) in wb.sheets.iter_mut().zip(&sheet_arrays) {
        let is_only = names.get(&sheet.name.to_lowercase()) == Some(&1);
        arrays.apply(sheet, found, is_only);
    }

    for (sheet, runs) in wb.sheets.iter_mut().zip(filter_runs) {
        own_filtered_rows(sheet, runs, &mut total_bytes, limits)?;
    }
    if let Some(settings) = settings_root {
        crate::ods_views::read(&mut wb, settings, limits);
    }
    Ok(wb)
}

fn date_format() -> CellStyle {
    CellStyle {
        num_fmt_code: Some(Arc::from("yyyy-mm-dd")),
        ..Default::default()
    }
}

fn too_many_sheets(limits: &SecurityLimits) -> JadawelError {
    JadawelError::SecurityLimit(format!(
        "ODS sheet count exceeds limit {}",
        limits.max_sheets
    ))
}

fn no_tables() -> JadawelError {
    JadawelError::MalformedContent("ODS content.xml contains no tables".into())
}

/// Bytes that each row counts for that a filter hides.
const FILTERED_ROW_BYTES: usize = 96;

/// The parts of these runs of rows that are in one of the `active` ranges.
fn runs_in(runs: &[(u32, u32)], mut active: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    active.sort_unstable();
    let mut ranges = active.into_iter().peekable();
    let mut last = 0;
    let mut out = Vec::new();
    for &(from, to) in runs {
        let mut row = from;
        while row <= to {
            while let Some((_, end)) = ranges.next_if(|&(start, _)| start <= row) {
                last = last.max(end);
            }
            if row == 0 || row > last {
                let Some(&(start, _)) = ranges.peek() else {
                    break;
                };
                row = start;
                continue;
            }
            let end = to.min(last);
            out.push((row, end));
            row = end + 1;
        }
    }
    out
}

/// The rows that a filter of a table can hide.
fn filter_ranges(sheet: &Sheet) -> Vec<(u32, u32)> {
    sheet
        .tables
        .iter()
        .filter_map(|t| t.autofilter.as_ref())
        .filter(|f| f.raw_inner_xml.is_some())
        .map(|f| (f.range.start_row + 1, f.range.end_row))
        .collect()
}

// ODF distinguishes visibility="filter" from a manual "collapse". Only
// the filtered records inside an active database range can be released.
// Repeated blank rows are normally held in a compact hidden range. Move
// the owned portion into the same reversible row records as XLSX.
fn own_filtered_rows(
    sheet: &mut Sheet,
    runs: Vec<(u32, u32)>,
    bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<()> {
    let active = filter_ranges(sheet);
    if active.is_empty() {
        return Ok(());
    }
    sheet.table_filter_active = true;
    for (first, last) in runs_in(&runs, active) {
        account_bytes(
            bytes,
            (last - first + 1) as usize * FILTERED_ROW_BYTES,
            limits,
        )?;
        for r in first..=last {
            sheet.filter_hidden_rows.insert(r);
            sheet.rows.entry(r).or_default().hidden = true;
        }
    }
    let mut compact = Vec::new();
    for (mut first, end) in std::mem::take(&mut sheet.hidden_row_ranges) {
        for &row in sheet.filter_hidden_rows.range(first..=end) {
            if first < row {
                compact.push((first, row - 1));
            }
            first = row + 1;
        }
        if first <= end {
            compact.push((first, end));
        }
    }
    sheet.hidden_row_ranges = compact;
    Ok(())
}

/// OpenDocument stores each name as seen from its own base cell. Keep the
/// same A1-based text as XLSX in memory, including for negative offsets.
fn read_names(
    root: Node<'_, '_>,
    wb: &mut Workbook,
    bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<()> {
    let mut local = 0;
    for group in root
        .descendants()
        .filter(|n| n.tag_name().name() == "named-expressions")
    {
        let Some(parent) = group.parent_element() else {
            continue;
        };
        let owner = match parent.tag_name().name() {
            "spreadsheet" => None,
            "table" => {
                let Some(index) =
                    attr_local(parent, "name").and_then(|name| wb.sheet_index_by_name(name))
                else {
                    continue;
                };
                Some(index)
            }
            _ => continue,
        };
        for node in group.children().filter(Node::is_element) {
            let Some(name) = attr_local(node, "name") else {
                continue;
            };
            let base = match attr_local(node, "base-cell-address") {
                Some(address) => {
                    let Some(base) = parse_ods_cell_address(address)
                        .or_else(|| parse_cell_ref(address).map(|at| (String::new(), at)))
                    else {
                        warn!(scope = ?owner, "skipping ODS name with invalid base cell");
                        continue;
                    };
                    base
                }
                None => (String::new(), (0, 0)),
            };
            let (sheet, (row, col)) = base;
            // An implicit sheet in an expression belongs to the base cell.
            let qualify =
                !sheet.is_empty() && wb.sheet_index_by_name(&sheet) != Some(owner.unwrap_or(0));
            let prefix = qualify.then(|| crate::edit::format_sheet_qualifier(&sheet));
            let formula = match node.tag_name().name() {
                "named-range" => attr_local(node, "cell-range-address")
                    .map(|address| convert_ods_ref_bracket(address, prefix.as_deref())),
                "named-expression" => attr_local(node, "expression")
                    .map(|text| convert_expression(text, prefix.as_deref())),
                _ => None,
            };
            let Some(formula) = formula else { continue };
            let text = crate::edit::shift_defined_name(&formula, -i64::from(row), -i64::from(col));
            account_bytes(bytes, name.len() + text.len(), limits)?;
            if let Some(index) = owner {
                local += 1;
                wb.sheets[index].local_names.insert(name.into(), text);
            } else {
                wb.defined_names.insert(name.into(), text);
            }
        }
    }
    debug!(
        local,
        global = wb.defined_names.len(),
        "read ODS defined names"
    );
    Ok(())
}

/// Put the files of the pictures with them. One that is damaged or too large stays a frame.
fn read_pictures(zip: &mut SafeZip, wb: &mut Workbook, limits: &SecurityLimits) {
    let mut left = (limits.max_drawing_bytes, limits.max_drawing_input_bytes);
    let mut read: HashMap<String, Option<Arc<[u8]>>> = HashMap::new();
    for image in wb.sheets.iter_mut().flat_map(|sheet| &mut sheet.images) {
        let Some(paths) = image.target_part.take() else {
            continue;
        };
        let mut picture = None;
        for path in paths.lines() {
            let file = match read.get(path) {
                Some(file) => file.clone(),
                None => {
                    let file = zip.drawing_part(path).and_then(|index| {
                        let (bytes, packed) =
                            zip.read_optional(index, path, left.0, left.1).ok()?;
                        left = (left.0 - bytes.len() as u64, left.1.saturating_sub(packed));
                        Some(Arc::from(bytes))
                    });
                    read.insert(path.to_owned(), file.clone());
                    file
                }
            };
            let Some(file) = file else {
                continue;
            };
            if picture.is_none() {
                image.target_part = Some(path.to_owned());
            }
            let kept = picture.get_or_insert_with(|| crate::picture::Picture::new(file.clone()));
            // A drawing can have pixels beside it for programs that do not know its kind.
            if path.to_ascii_lowercase().ends_with(".svg") {
                kept.svg = Some(file);
            } else {
                kept.bytes = file;
            }
        }
        image.picture = picture;
    }
}

/// Convert representable ODF comparisons to the shared table filter model.
/// A group with unsupported semantics must not be partially applied.
fn ods_conditions(db: Node<'_, '_>, range: MergedRange) -> Option<String> {
    use std::collections::BTreeMap;
    use FilterCompare as C;
    let filter = db.children().find(|n| n.tag_name().name() == "filter")?;
    let first = filter.first_element_child()?;
    let (group, all) = match first.tag_name().name() {
        "filter-and" | "filter-or" if first.next_sibling_element().is_none() => {
            (first, first.tag_name().name() == "filter-and")
        }
        "filter-condition" => (filter, true),
        _ => return None,
    };
    let mut columns = BTreeMap::<u32, Vec<Condition>>::new();
    for node in group.children().filter(|n| n.is_element()) {
        if node.tag_name().name() != "filter-condition"
            || matches!(attr_local(node, "case-sensitive"), Some("true" | "1"))
        {
            return None;
        }
        let field: u32 = attr_local(node, "field-number")?.parse().ok()?;
        if field > range.end_col - range.start_col {
            return None;
        }
        let op = attr_local(node, "operator")?;
        let compare = match op {
            "=" | "empty" => C::Equal,
            "!=" | "not-empty" => C::NotEqual,
            ">" => C::Greater,
            ">=" => C::GreaterOrEqual,
            "<" => C::Less,
            "<=" => C::LessOrEqual,
            _ => return None,
        };
        let value = match op {
            "empty" | "not-empty" => String::new(),
            "=" | "!=" => attr_local(node, "value")?
                .replace('~', "~~")
                .replace('*', "~*")
                .replace('?', "~?"),
            _ => attr_local(node, "value")?.to_owned(),
        };
        let list = columns.entry(field).or_default();
        let condition = Condition { compare, value };
        if list.len() == 2 || !condition.is_short() {
            return None;
        }
        list.push(condition);
    }
    if columns.is_empty() || (!all && columns.len() > 1) {
        return None;
    }
    let mut xml = String::new();
    for (id, list) in columns {
        xml.push_str(&FilterRule::Conditions { list, all }.column_xml(id)?);
        if xml.len() > crate::table::MAX_TABLE_AUTOFILTER_XML_BYTES {
            return None;
        }
    }
    Some(xml)
}

/// The database ranges that become tables, each with the index of its sheet.
fn database_ranges<'a, 'i>(
    root: Node<'a, 'i>,
    wb: &Workbook,
    limits: &SecurityLimits,
) -> Result<Vec<(Node<'a, 'i>, usize, MergedRange)>> {
    let mut found = Vec::new();
    let mut taken: Vec<Vec<MergedRange>> = vec![Vec::new(); wb.sheets.len()];
    for db_node in root
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "database-range")
    {
        let Some(addr) = attr_local(db_node, "target-range-address") else {
            continue;
        };
        let Some((sheet_name, range)) = parse_ods_range_address(addr) else {
            continue;
        };
        if range.end_row > limits.max_row_index || range.end_col > limits.max_col_index {
            continue;
        }
        let Some(sheet_idx) = wb.sheet_index_by_name(&sheet_name) else {
            continue;
        };
        let taken = &mut taken[sheet_idx];
        if taken.len() >= limits.max_tables_per_sheet {
            return Err(JadawelError::SecurityLimit(format!(
                "ODS database-range count exceeds limit {}",
                limits.max_tables_per_sheet
            )));
        }
        let width = range
            .end_col
            .saturating_sub(range.start_col)
            .saturating_add(1) as usize;
        if width > limits.max_table_columns {
            return Err(JadawelError::SecurityLimit(format!(
                "ODS database-range column count {width} exceeds limit {}",
                limits.max_table_columns
            )));
        }
        let overlaps = taken.iter().any(|existing| {
            existing.start_row <= range.end_row
                && existing.end_row >= range.start_row
                && existing.start_col <= range.end_col
                && existing.end_col >= range.start_col
        });
        if !overlaps {
            taken.push(range);
            found.push((db_node, sheet_idx, range));
        }
    }
    Ok(found)
}

/// Whether the first row of a database range names its columns.
fn has_header(db_node: Node<'_, '_>) -> bool {
    attr_local(db_node, "contains-header")
        .map(|v| !v.eq_ignore_ascii_case("false") && v != "0")
        .unwrap_or(true)
}

/// Parses ODF `<table:database-ranges><table:database-range .../>` metadata into
/// `Sheet::tables` so ODS tables keep their range, name, header, and filter flags.
fn parse_ods_database_ranges(
    root: Node<'_, '_>,
    wb: &mut Workbook,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<()> {
    for (db_node, sheet_idx, range) in database_ranges(root, wb, limits)? {
        let header_row = has_header(db_node);
        let has_filter = attr_local(db_node, "display-filter-buttons")
            .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
        let criteria = if header_row && range.start_row < range.end_row {
            ods_conditions(db_node, range)
        } else {
            None
        };
        if let Some(xml) = &criteria {
            account_bytes(total_bytes, xml.len(), limits)?;
        }
        let raw_name = attr_local(db_node, "name").unwrap_or("").trim();
        let name = if let Ok(valid) = validate_table_name(raw_name) {
            if !wb.table_name_in_use(&valid, None) {
                valid
            } else {
                wb.next_table_name()
            }
        } else {
            wb.next_table_name()
        };
        account_bytes(total_bytes, name.len(), limits)?;

        let id = wb.next_table_id();
        let mut columns = Vec::new();
        let header_texts = (range.start_col..=range.end_col).map(|c| {
            if !header_row {
                return String::new();
            }
            let t = wb.sheets[sheet_idx].formatted_cell_text(range.start_row, c, wb);
            crate::xml_text::to_column(&t).into_owned()
        });
        let header_texts: Vec<String> = header_texts.collect();
        let wanted: Vec<_> = header_texts.iter().map(|t| Wanted::Own(t)).collect();
        for (id, col_name) in (1..).zip(column_names(&wanted)) {
            account_bytes(total_bytes, col_name.len(), limits)?;
            columns.push(TableColumn::new(id, col_name));
        }

        wb.sheets[sheet_idx].tables.push(Table {
            id,
            name: name.clone(),
            display_name: name,
            range,
            header_row,
            total_row: false,
            totals_row_shown: false,
            banded_rows: false,
            banded_columns: false,
            first_column: false,
            last_column: false,
            style_id: None,
            columns,
            autofilter: (has_filter || criteria.is_some()).then_some(TableAutoFilter {
                raw_inner_xml: criteria,
                ..TableAutoFilter::simple(range)
            }),
            sort_state_xml: None,
            header_row_dxf_id: None,
            data_dxf_id: None,
            totals_row_dxf_id: None,
            table_border_dxf_id: None,
            header_row_border_dxf_id: None,
            totals_row_border_dxf_id: None,
            raw_part: None,
            dirty: false,
        });
    }
    Ok(())
}

/// Parses an ODF cell range address like `Sheet1.A1:Sheet1.C5`, `$Sheet1.$A$1:$C$5`,
/// or `'My Sheet'.A1:'My Sheet'.C5`.
pub(crate) fn parse_ods_range_address(raw: &str) -> Option<(String, MergedRange)> {
    let trimmed = raw.trim();
    let (left, right_opt) = match trimmed.split_once(':') {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (trimmed, None),
    };
    let (sheet1, (r1, c1)) = parse_ods_cell_address(left)?;
    let (r2, c2) = if let Some(right) = right_opt {
        if let Some((sheet2, coord2)) = parse_ods_cell_address(right) {
            if !sheet2.is_empty() && sheet2.to_lowercase() != sheet1.to_lowercase() {
                return None;
            }
            coord2
        } else {
            parse_cell_ref(right.trim_start_matches('.'))?
        }
    } else {
        (r1, c1)
    };
    Some((
        sheet1,
        MergedRange::clamped(r1.min(r2), c1.min(c2), r1.max(r2), c1.max(c2)),
    ))
}

pub(crate) fn parse_ods_cell_address(raw: &str) -> Option<(String, (u32, u32))> {
    let s = raw.trim().trim_start_matches('$');
    let (sheet, cell_part) = if let Some(rest) = s.strip_prefix('\'') {
        let mut sheet = String::new();
        let mut chars = rest.char_indices().peekable();
        let mut end_idx = None;
        while let Some((idx, ch)) = chars.next() {
            if ch == '\'' {
                if chars.peek().is_some_and(|&(_, next)| next == '\'') {
                    sheet.push('\'');
                    chars.next();
                } else {
                    end_idx = Some(idx + 1);
                    break;
                }
            } else {
                sheet.push(ch);
            }
        }
        let after = rest.get(end_idx?..)?.strip_prefix('.')?;
        (sheet, after)
    } else {
        let (sh, cell) = s.split_once('.')?;
        (sh.trim_start_matches('$').to_string(), cell)
    };
    let coord = parse_cell_ref(cell_part)?;
    Some((sheet, coord))
}

fn account_bytes(total_bytes: &mut usize, add: usize, limits: &SecurityLimits) -> Result<()> {
    *total_bytes = total_bytes.saturating_add(add);
    if *total_bytes > limits.max_materialized_bytes {
        return Err(JadawelError::SecurityLimit(format!(
            "ODS materialized bytes {} exceeds limit {}",
            *total_bytes, limits.max_materialized_bytes
        )));
    }
    Ok(())
}

/// Most rows a run of repeated rows that carries only formatting (no values) expands to.
const STYLED_ROW_REPEAT_CAP: u32 = 1024;
/// Most columns one repeated, formatted-but-empty cell expands to. Wide enough for the
/// fills people really make (`A:AZ` is 52 columns, `A:IV` is 256).
const STYLED_CELL_REPEAT_CAP: u32 = 256;

/// Formatted-but-empty cells are counted apart from cells that hold data, against half
/// of `max_materialized_cells`. Running out of that allowance drops formatting (and sets
/// [`Sheet::formatting_truncated`]); it never fails the file and never uses up room that
/// data needs.
fn styled_cell_budget(limits: &SecurityLimits) -> usize {
    limits.max_materialized_cells / 2
}

/// The text of a paragraph, with its spaces and breaks.
pub(crate) fn line_text(p: Node<'_, '_>) -> String {
    let mut line = String::new();
    for d in p.descendants() {
        if d.is_text() {
            line.push_str(d.text().unwrap_or_default());
        } else if d.has_tag_name("line-break") {
            line.push('\n');
        } else if d.has_tag_name("tab") {
            line.push('\t');
        } else if d.has_tag_name("s") {
            let count = attr_local(d, "c").and_then(|v| v.parse().ok());
            line.extend(std::iter::repeat_n(' ', count.unwrap_or(1).min(256)));
        }
    }
    line
}

/// The cells of one row, which may be repeated.
struct OdsCells {
    items: Vec<ParsedOdsCellItem>,
    /// Counts also what is no cell.
    nodes: usize,
    has_content: bool,
    has_styled: bool,
    lost_drawings: bool,
}

#[allow(clippy::too_many_arguments)]
fn read_ods_cells(
    row_node: Node<'_, '_>,
    mut has_mark: bool,
    style_map: &HashMap<String, usize>,
    date_style: usize,
    date_1904: bool,
    total_bytes: &mut usize,
    drawing_bytes_left: &mut u64,
    limits: &SecurityLimits,
) -> Result<OdsCells> {
    // Pre-parse every cell child ONCE (never re-walk XML on row repeats!) and count
    // all nodes (including empty cells) toward the ODS repeat work budget.
    let mut node_count: usize = 0;
    let mut parsed_items: Vec<ParsedOdsCellItem> = Vec::new();
    let mut has_content = false;
    // Cells that hold nothing but a style (a fill, a border): they are still part of
    // what the author sees, so a row made only of them must not be thrown away.
    let mut has_styled = false;
    let mut lost_drawings = false;

    for cell_node in row_node.children().filter(|n| n.is_element()) {
        node_count += 1;
        let tag = cell_node.tag_name().name();
        let repeat_cols = attr_local(cell_node, "number-columns-repeated")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1);

        if tag == "covered-table-cell" {
            parsed_items.push(ParsedOdsCellItem::Covered {
                repeat: repeat_cols,
            });
            continue;
        }
        if tag != "table-cell" {
            continue;
        }

        let style_id = attr_local(cell_node, "style-name")
            .and_then(|s| style_map.get(s).copied())
            .unwrap_or_else(|| {
                if attr_local(cell_node, "value-type") == Some("date") {
                    date_style
                } else {
                    0
                }
            });
        let formula = if let Some(raw_f) = attr_local(cell_node, "formula") {
            let conv = convert_ods_formula(raw_f);
            account_bytes(total_bytes, conv.len(), limits)?;
            Some(Arc::from(conv))
        } else {
            None
        };
        let note = if let Some(node) = cell_node.children().find(|n| n.has_tag_name("annotation")) {
            let author = node
                .children()
                .find(|n| n.has_tag_name("creator"))
                .and_then(|n| n.text())
                .unwrap_or("Jadawel");
            let mut lines = Vec::new();
            for p in node.children().filter(|n| n.has_tag_name("p")) {
                let line = line_text(p);
                account_bytes(total_bytes, line.len() + 1, limits)?;
                lines.push(line);
            }
            account_bytes(total_bytes, author.len(), limits)?;
            Some((Arc::from(lines.join("\n")), Arc::from(author)))
        } else {
            None
        };
        let OdsValue {
            value,
            link: hyperlink,
            address,
            error,
            has_more,
        } = parse_ods_cell_value(cell_node, date_1904, total_bytes, limits)?;

        let mut frames = Vec::new();
        for frame in cell_node
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "frame")
        {
            if let Some((frame, lost)) = read_frame(frame, drawing_bytes_left) {
                if let Some(xml) = &frame.xml {
                    account_bytes(total_bytes, xml.len(), limits)?;
                }
                lost_drawings |= lost;
                frames.push(frame);
            } else {
                lost_drawings = true;
            }
        }

        let span_cols = attr_local(cell_node, "number-columns-spanned")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1)
            .clamp(1, MAX_EXCEL_COLS);
        let span_rows = attr_local(cell_node, "number-rows-spanned")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1)
            .clamp(1, MAX_EXCEL_ROWS);

        // Without a formula it means nothing.
        let array = formula.as_ref().and_then(|_| ods_arrays::read(cell_node));
        // The results of a formula come after it.
        let written = if has_mark {
            Written::of(cell_node, &value, error, address, has_more).map(Box::new)
        } else {
            None
        };
        has_mark |= matches!(array, Some(Array::Filling(_)));

        if !value.is_empty()
            || formula.is_some()
            || note.is_some()
            || hyperlink.is_some()
            || !frames.is_empty()
            || span_cols > 1
            || span_rows > 1
        {
            has_content = true;
        } else if style_id != 0 {
            has_styled = true;
        }

        parsed_items.push(ParsedOdsCellItem::Cell {
            repeat: repeat_cols,
            style_id,
            value,
            written,
            formula,
            hyperlink,
            note,
            span_cols,
            span_rows,
            array,
            frames,
        });
    }

    Ok(OdsCells {
        items: parsed_items,
        nodes: node_count,
        has_content,
        has_styled,
        lost_drawings,
    })
}

/// How many rows of a run with nothing but formats there is room for.
fn styled_rows_that_fit(
    items: &[ParsedOdsCellItem],
    nodes: usize,
    styled_cells: usize,
    repeat_work: usize,
    limits: &SecurityLimits,
) -> u32 {
    let per_row_cells: usize = items
        .iter()
        .map(|item| match item {
            ParsedOdsCellItem::Cell {
                repeat, style_id, ..
            } if *style_id != 0 => (*repeat).min(STYLED_CELL_REPEAT_CAP) as usize,
            _ => 0,
        })
        .sum::<usize>()
        .max(1);
    // Formatting has its own allowance, so real data that follows still fits.
    let cells_room = styled_cell_budget(limits).saturating_sub(styled_cells);
    let work_room = limits.max_ods_repeat_work.saturating_sub(repeat_work);
    (cells_room / per_row_cells)
        .min(work_room / nodes.max(1))
        .min(STYLED_ROW_REPEAT_CAP as usize) as u32
}

/// Budget `rows * nodes` (counting empty cells as work!) so hostile 50,000-empty-cell rows
/// repeated 1,000x fail fast instead of stalling CPU.
fn account_work(
    repeat_work: &mut usize,
    rows: u32,
    nodes: usize,
    limits: &SecurityLimits,
) -> Result<()> {
    let work = (rows as usize).saturating_mul(nodes.max(1));
    *repeat_work = repeat_work.saturating_add(work);
    if *repeat_work > limits.max_ods_repeat_work {
        return Err(JadawelError::SecurityLimit(format!(
            "ODS repeated-row work ({}) exceeds limit {}",
            *repeat_work, limits.max_ods_repeat_work
        )));
    }
    Ok(())
}

fn too_many_cells(limits: &SecurityLimits) -> JadawelError {
    JadawelError::SecurityLimit(format!(
        "ODS exceeds materialized cell cap {}",
        limits.max_materialized_cells
    ))
}

#[allow(clippy::too_many_arguments)]
fn parse_ods_row(
    row_node: Node<'_, '_>,
    row_cursor: &mut u32,
    filtered: &mut Vec<(u32, u32)>,
    arrays: &mut Found,
    sheet: &mut Sheet,
    style_map: &HashMap<String, usize>,
    row_styles: &HashMap<String, OdsRowStyle>,
    date_style: usize,
    date_1904: bool,
    seen_merges: &mut HashSet<MergedRange>,
    total_cells: &mut usize,
    styled_cells: &mut usize,
    total_bytes: &mut usize,
    repeat_work: &mut usize,
    drawing_bytes_left: &mut u64,
    limits: &SecurityLimits,
) -> Result<()> {
    let repeat_rows = attr_local(row_node, "number-rows-repeated")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(1);
    if repeat_rows == 0 {
        return Ok(());
    }
    if attr_local(row_node, "visibility") == Some("filter") && *row_cursor <= limits.max_row_index {
        let end = row_cursor
            .saturating_add(repeat_rows - 1)
            .min(limits.max_row_index);
        filtered.push((*row_cursor, end));
    }
    let hidden = matches!(
        attr_local(row_node, "visibility"),
        Some("collapse") | Some("filter")
    );
    let height_px = attr_local(row_node, "style-name")
        .and_then(|s| row_styles.get(s))
        .and_then(|rs| rs.height_px);

    let OdsCells {
        items: mut parsed_items,
        nodes: node_count,
        has_content,
        has_styled,
        lost_drawings,
    } = read_ods_cells(
        row_node,
        arrays.has_mark(),
        style_map,
        date_style,
        date_1904,
        total_bytes,
        drawing_bytes_left,
        limits,
    )?;
    sheet.lost_drawings |= lost_drawings;

    // Empty row (common trailing LibreOffice 1,048,500-row repeat):
    let styled_only = !has_content && has_styled;
    if !has_content && !has_styled {
        if hidden {
            let start = *row_cursor;
            let end = start
                .saturating_add(repeat_rows.saturating_sub(1))
                .min(limits.max_row_index);
            if start <= limits.max_row_index {
                sheet.hidden_row_ranges.push((start, end));
            }
        } else if height_px.is_some() {
            let capped = repeat_rows.min(1024);
            if capped < repeat_rows
                && row_cursor.saturating_add(repeat_rows) <= limits.max_row_index
            {
                sheet.truncated = true;
            }
            for r_off in 0..capped {
                let r = row_cursor.saturating_add(r_off);
                if r <= limits.max_row_index {
                    sheet.rows.insert(
                        r,
                        RowSpec {
                            height_px,
                            hidden: false,
                            default_style_id: None,
                            ..Default::default()
                        },
                    );
                }
            }
        }
        *row_cursor = row_cursor.saturating_add(repeat_rows);
        return Ok(());
    }

    // A formatting-only run (LibreOffice writes one for every "format the whole column")
    // is expanded for a bounded number of rows and must never make the file fail to
    // open: when a budget would be exceeded the run is cut short and the sheet is
    // flagged `formatting_truncated`. That is not the data-loss flag (`truncated`): no
    // value is missing, so the viewer must not warn that the sheet is incomplete.
    let mut repeat_rows_to_expand = repeat_rows;
    if styled_only {
        if hidden {
            // Only part of the run is expanded below; the whole run is hidden.
            let start = *row_cursor;
            let end = start
                .saturating_add(repeat_rows.saturating_sub(1))
                .min(limits.max_row_index);
            if start <= limits.max_row_index {
                sheet.hidden_row_ranges.push((start, end));
            }
        }
        let fit = styled_rows_that_fit(
            &parsed_items,
            node_count,
            *styled_cells,
            *repeat_work,
            limits,
        );
        if fit < repeat_rows {
            sheet.formatting_truncated = true;
            repeat_rows_to_expand = fit;
        }
    }
    account_work(repeat_work, repeat_rows_to_expand, node_count, limits)?;

    // Strip trailing empty items once so we don't iterate empty cells on each repeat.
    while matches!(
        parsed_items.last(),
        Some(ParsedOdsCellItem::Cell {
            value,
            formula: None,
            hyperlink: None,
            note: None,
            style_id: 0,
            span_cols: 1,
            span_rows: 1,
            frames,
            ..
        }) if value.is_empty() && frames.is_empty()
    ) {
        parsed_items.pop();
    }

    let remaining_rows = limits
        .max_row_index
        .saturating_sub(*row_cursor)
        .saturating_add(1);
    let effective_repeats = repeat_rows_to_expand.min(remaining_rows);
    if effective_repeats < repeat_rows_to_expand {
        if styled_only {
            sheet.formatting_truncated = true;
        } else {
            sheet.truncated = true;
        }
    }

    for r_off in 0..effective_repeats {
        let r = row_cursor.saturating_add(r_off);
        if r > limits.max_row_index {
            sheet.truncated = true;
            break;
        }
        if hidden || height_px.is_some() {
            sheet.rows.insert(
                r,
                RowSpec {
                    height_px,
                    hidden,
                    default_style_id: None,
                    ..Default::default()
                },
            );
        }

        let mut c_cursor: u32 = 0;
        for item in &parsed_items {
            match item {
                ParsedOdsCellItem::Covered { repeat } => {
                    c_cursor = c_cursor.saturating_add(*repeat);
                }
                ParsedOdsCellItem::Cell {
                    repeat,
                    style_id,
                    value,
                    written,
                    formula,
                    hyperlink,
                    note,
                    span_cols,
                    span_rows,
                    array,
                    frames,
                } => {
                    for f in frames {
                        account_bytes(total_bytes, f.size(), limits)?;
                        f.add(sheet, r, c_cursor, false);
                    }

                    if *span_cols > 1 || *span_rows > 1 {
                        let range = MergedRange::clamped(
                            r,
                            c_cursor,
                            r.saturating_add(span_rows.saturating_sub(1)),
                            c_cursor.saturating_add(span_cols.saturating_sub(1)),
                        );
                        if seen_merges.insert(range) {
                            if sheet.merged_cells.len() < limits.max_merged_cells {
                                sheet.merged_cells.push(range);
                            } else {
                                sheet.truncated = true;
                            }
                        }
                    }

                    let empty_cell = value.is_empty()
                        && formula.is_none()
                        && hyperlink.is_none()
                        && note.is_none();
                    if empty_cell && *style_id == 0 {
                        c_cursor = c_cursor.saturating_add(*repeat);
                        continue;
                    }

                    let remaining_cols = limits
                        .max_col_index
                        .saturating_sub(c_cursor)
                        .saturating_add(1);
                    let cell_repeats = if empty_cell {
                        (*repeat).min(STYLED_CELL_REPEAT_CAP).min(remaining_cols)
                    } else {
                        (*repeat).min(remaining_cols)
                    };
                    // Formatting dropped by the cap is reported apart from data: an
                    // ordinary wide fill must not raise the "sheet is incomplete" banner.
                    if cell_repeats < *repeat {
                        if empty_cell {
                            sheet.formatting_truncated = true;
                        } else {
                            sheet.truncated = true;
                        }
                    }

                    for c_off in 0..cell_repeats {
                        let c = c_cursor.saturating_add(c_off);
                        if c > limits.max_col_index {
                            warn!(col = c, "clamping ODS column beyond limit");
                            sheet.truncated = true;
                            break;
                        }
                        if empty_cell {
                            if *styled_cells >= styled_cell_budget(limits) {
                                sheet.formatting_truncated = true;
                                break;
                            }
                            *styled_cells += 1;
                        } else {
                            *total_cells += 1;
                            if *total_cells > limits.max_materialized_cells {
                                return Err(too_many_cells(limits));
                            }
                        }
                        let array = match (repeat_rows, *repeat) {
                            (1, 1) => *array,
                            _ => array.and_then(Array::repeated),
                        };
                        if let Some(array) = array {
                            arrays.add((r, c), array);
                        }
                        if let Some(written) = written {
                            arrays.write_down((r, c), Written::clone(written));
                        }
                        if let Some((text, author)) = note {
                            sheet.comments.insert((r, c), text.clone());
                            sheet.note_authors.insert((r, c), author.clone());
                            sheet.has_comments = true;
                        }
                        // Cloning `value`, `formula`, `hyperlink` is O(1) via `Arc`!
                        sheet.set_cell(
                            r,
                            c,
                            Cell {
                                value: value.clone(),
                                formula: formula.clone(),
                                style_id: *style_id,
                                hyperlink: hyperlink.clone(),
                                array_range: None,
                                spill: None,
                                worked_out: Default::default(),
                                unresolved: false,
                                inputs: Default::default(),
                                picture: None,
                            },
                        );
                    }
                    c_cursor = c_cursor.saturating_add(*repeat);
                }
            }
        }
    }

    *row_cursor = row_cursor.saturating_add(repeat_rows);
    Ok(())
}

/// Where a link of a file goes, as a cell has it.
pub(crate) fn link_target(href: &str) -> String {
    let Some(place) = href.strip_prefix('#') else {
        return href.to_owned();
    };
    match place.rsplit_once('.') {
        Some((name, at)) => format!("{name}!{at}"),
        None if crate::edit::is_place(place) => place.to_owned(),
        None => href.to_owned(),
    }
}

/// What a cell of a file has in it.
struct OdsValue<'a> {
    value: CellValue,
    link: Option<Arc<Hyperlink>>,
    /// The address of the link as the file has it, which [`link_target`] changes.
    address: Option<&'a str>,
    /// How an error is written, if that is not as here.
    error: Option<Arc<str>>,
    /// The cell of the file has something that is in none of these, such as a second link.
    has_more: bool,
}

/// Whether a paragraph has nothing beside this part of it, also not in what is around the part, such
/// as a span. Each of those is looked at once and nothing in them, and there is one such part in a
/// cell, so this is never more than reading the paragraph.
fn is_all_of<'a>(part: Node<'a, 'a>, paragraph: Node<'a, 'a>) -> bool {
    let around = part.ancestors().skip(1);
    let mut inside = around.take_while(|node| Some(*node) != paragraph.parent());
    inside.all(|node| {
        let mut parts = node.children().filter(|n| n.is_element() || n.is_text());
        parts.nth(1).is_none()
    })
}

fn parse_ods_cell_value<'a>(
    cell_node: Node<'a, 'a>,
    date_1904: bool,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<OdsValue<'a>> {
    let vtype = attr_local(cell_node, "value-type").unwrap_or("");
    let mut link: Option<Arc<Hyperlink>> = None;
    let mut address = None;
    let mut error = None;
    let mut text_parts: Vec<String> = Vec::new();
    // Headings, lists and tables in a cell are not read.
    let mut has_more = cell_node.children().any(|n| {
        let name = n.tag_name();
        (name.namespace() == Some(TEXT) && name.name() != "p") || name.name() == "table"
    });
    // Also those without an address.
    let mut links = 0_usize;

    for p in cell_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "p")
    {
        let mut line = String::new();
        let mut linked = None;
        for d in p.descendants() {
            links += usize::from(d.is_element() && d.tag_name().name() == "a");
            if d.is_text() {
                if let Some(t) = d.text() {
                    line.push_str(t);
                }
            } else if d.is_element() && d.tag_name().name() == "s" {
                let count = attr_local(d, "c")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(1)
                    .min(256);
                for _ in 0..count {
                    line.push(' ');
                }
            } else if d.is_element() && d.tag_name().name() == "line-break" {
                line.push('\n');
            } else if d.is_element() && d.tag_name().name() == "tab" {
                line.push('\t');
            } else if d.is_element() && d.tag_name().name() == "a" && link.is_none() {
                if let Some(href) = attr_local(d, "href") {
                    account_bytes(total_bytes, href.len(), limits)?;
                    let is_ext = crate::Workbook::safe_external_link(href);
                    linked = Some(d);
                    address = Some(href);
                    link = Some(Arc::new(Hyperlink {
                        target: link_target(href).into(),
                        display: None,
                        tooltip: None,
                        is_external: is_ext,
                    }));
                }
            }
        }
        if let (Some(anchor), Some(link)) = (linked, link.as_mut()) {
            let display = if is_all_of(anchor, p) {
                Cow::Borrowed(line.as_str())
            } else {
                // What is beside the link is not in its text.
                has_more = true;
                Cow::Owned(line_text(anchor))
            };
            account_bytes(total_bytes, display.len(), limits)?;
            Arc::make_mut(link).display = Some(Arc::from(&*display));
        }
        text_parts.push(line);
    }
    has_more |= links != usize::from(link.is_some());
    if matches!(
        vtype,
        "float" | "currency" | "percentage" | "boolean" | "date"
    ) {
        // These have their value beside the text. One line is how it is shown.
        has_more |= text_parts.len() > 1;
    }
    let has_text = !text_parts.is_empty();
    let mut display_text = text_parts.join("\n");
    // `office:string-value` is the cell's real value when present; the paragraphs are
    // only how it is shown (and are often missing altogether).
    if vtype == "string" {
        if let Some(explicit) = attr_local(cell_node, "string-value") {
            has_more |= has_text && display_text != explicit;
            display_text = explicit.to_string();
        }
    }

    let value = match vtype {
        "float" | "currency" | "percentage" => {
            if let Some(num) = attr_local(cell_node, "value").and_then(|s| s.parse::<f64>().ok()) {
                CellValue::Number(num)
            } else if !display_text.is_empty() {
                account_bytes(total_bytes, display_text.len(), limits)?;
                CellValue::Text(Arc::from(display_text))
            } else {
                CellValue::Empty
            }
        }
        "boolean" => match attr_local(cell_node, "boolean-value") {
            Some("true") | Some("1") => CellValue::Bool(true),
            Some("false") | Some("0") => CellValue::Bool(false),
            _ => {
                account_bytes(total_bytes, display_text.len(), limits)?;
                CellValue::Text(Arc::from(display_text))
            }
        },
        "date" => {
            if let Some(iso) = attr_local(cell_node, "date-value") {
                if let Some(serial) = hijri::parse_iso_datetime_to_serial(iso, date_1904) {
                    return Ok(OdsValue {
                        value: CellValue::Number(serial),
                        link,
                        address,
                        error: None,
                        has_more,
                    });
                }
            }
            account_bytes(total_bytes, display_text.len(), limits)?;
            CellValue::Text(Arc::from(display_text))
        }
        "string" => {
            if let Some(err) = CellError::from_code(&display_text) {
                if display_text != err.as_str() {
                    account_bytes(total_bytes, display_text.len(), limits)?;
                    error = Some(Arc::from(display_text));
                }
                CellValue::Error(err)
            } else {
                account_bytes(total_bytes, display_text.len(), limits)?;
                CellValue::Text(Arc::from(display_text))
            }
        }
        "" if display_text.is_empty() => CellValue::Empty,
        _ => {
            account_bytes(total_bytes, display_text.len(), limits)?;
            CellValue::Text(Arc::from(display_text))
        }
    };

    Ok(OdsValue {
        value,
        link,
        address,
        error,
        has_more,
    })
}

/// Converts OpenFormula syntax (`of:=SUM([.A1:.A5])` or `of:=SUM([Sheet2.A1:.B2])`)
/// into standard A1 formula syntax (`SUM(A1:A5)` or `SUM(Sheet2!A1:B2)`). `{1;2|3;4}` is
/// `{1,2;3,4}` there.
pub fn convert_ods_formula(raw: &str) -> String {
    convert_expression(raw, None)
}

pub(crate) fn convert_expression(raw: &str, prefix: Option<&str>) -> String {
    let stripped = raw
        .trim()
        .strip_prefix("of:=")
        .or_else(|| raw.trim().strip_prefix("oooc:="))
        .or_else(|| raw.trim().strip_prefix('='))
        .unwrap_or(raw.trim());

    let mut out = String::with_capacity(stripped.len());
    let chars: Vec<char> = stripped.chars().collect();
    let mut i = 0usize;
    let mut in_quotes = false;
    let mut in_list = false;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '"' {
            in_quotes = !in_quotes;
            out.push(ch);
            i += 1;
            continue;
        }
        if !in_quotes && ch == '[' {
            if let Some(end_rel) = chars[i + 1..].iter().position(|&c| c == ']') {
                let inner: String = chars[i + 1..i + 1 + end_rel].iter().collect();
                out.push_str(&convert_ods_ref_bracket(&inner, prefix));
                i += end_rel + 2;
                continue;
            }
        }
        if !in_quotes && matches!(ch, '{' | '}') {
            in_list = ch == '{';
        }
        out.push(match ch {
            ';' if !in_quotes => ',',
            '|' if in_list && !in_quotes => ';',
            _ => ch,
        });
        i += 1;
    }
    out
}

fn convert_ods_ref_bracket(inner: &str, prefix: Option<&str>) -> String {
    let (first, last) = inner
        .split_once(':')
        .map_or((inner, None), |(a, b)| (a, Some(b)));
    let (sheet, first) = ods_endpoint(first);
    let mut qualifier = sheet.map_or_else(
        || prefix.unwrap_or_default().to_owned(),
        |s| format!("{s}!"),
    );
    let Some(last) = last else {
        return format!("{qualifier}{first}");
    };
    let (end, last) = ods_endpoint(last);
    // Both endpoints can explicitly repeat the same sheet.
    if let (Some(start), Some(end)) = (sheet, end) {
        if start != end {
            let bare = |s: &str| s.trim_matches('\'').replace("''", "'");
            let names = format!("{}:{}", bare(start), bare(end));
            qualifier = crate::edit::format_sheet_qualifier(&names);
            if first == last {
                return format!("{qualifier}{first}");
            }
        }
    }
    format!("{qualifier}{first}:{last}")
}

fn ods_endpoint(text: &str) -> (Option<&str>, &str) {
    let text = text.trim();
    match text.rsplit_once('.') {
        Some(("", cell)) => (None, cell),
        Some((sheet, cell)) => (Some(sheet.trim_start_matches('$')), cell),
        None => (None, text),
    }
}

/// The formats of cells that hide the values too, and not only the formulas. Excel cannot do
/// that.
fn styles_that_hide<'a>(root: Node<'a, '_>) -> Vec<&'a str> {
    let styles = root.descendants().filter(|n| n.has_tag_name("style"));
    let named = styles.filter_map(|style| {
        let mut parts = style.children().filter(|n| n.is_element());
        let hides = parts.any(|part| {
            let lock = part.attributes().find(|a| a.name() == "cell-protect");
            let mut words = lock.iter().flat_map(|lock| lock.value().split_whitespace());
            words.any(|word| word == "hidden-and-protected")
        });
        let name = style.attributes().find(|a| a.name() == "name");
        name.filter(|_| hides).map(|name| name.value())
    });
    named.collect()
}

/// Whether a sheet has cells, rows or columns with one of these formats.
fn uses_style(table: Node<'_, '_>, names: &HashSet<&str>) -> bool {
    !names.is_empty()
        && table.descendants().any(|n| {
            let key = match n.tag_name().name() {
                "table-cell" | "covered-table-cell" => "style-name",
                "table-row" | "table-column" => "default-cell-style-name",
                _ => return false,
            };
            let mut own = n.attributes().filter(|a| a.name() == key);
            own.any(|a| names.contains(a.value()))
        })
}

#[allow(clippy::too_many_arguments)]
fn collect_ods_styles(
    root: Node<'_, '_>,
    add_style: &mut dyn FnMut(CellStyle) -> usize,
    style_map: &mut HashMap<String, usize>,
    col_styles: &mut HashMap<String, OdsColStyle>,
    row_styles: &mut HashMap<String, OdsRowStyle>,
    table_styles: &mut HashMap<String, OdsTableStyle>,
    data_styles: &mut HashMap<String, Arc<str>>,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<()> {
    for node in root.descendants().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "percentage-style" => {
                if let Some(name) = attr_local(node, "name") {
                    data_styles.insert(name.to_string(), Arc::from("0.00%"));
                }
            }
            "currency-style" => {
                if let Some(name) = attr_local(node, "name") {
                    let sym = node
                        .children()
                        .find(|n| n.tag_name().name() == "currency-symbol")
                        .and_then(|n| n.text())
                        .unwrap_or("$");
                    let fmt = format!("\"{sym}\"#,##0.00");
                    account_bytes(total_bytes, fmt.len(), limits)?;
                    data_styles.insert(name.to_string(), Arc::from(fmt));
                }
            }
            "date-style" => {
                if let Some(name) = attr_local(node, "name") {
                    data_styles.insert(name.to_string(), Arc::from("yyyy-mm-dd"));
                }
            }
            "number-style" => {
                if let Some(name) = attr_local(node, "name") {
                    let decimals = node
                        .children()
                        .find(|n| n.tag_name().name() == "number")
                        .and_then(|n| attr_local(n, "decimal-places"))
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(0);
                    let grouping = node
                        .children()
                        .find(|n| n.tag_name().name() == "number")
                        .and_then(|n| attr_local(n, "grouping"))
                        .map(|v| v == "true")
                        .unwrap_or(false);
                    let base = if grouping { "#,##0" } else { "0" };
                    let fmt = if decimals > 0 {
                        format!("{base}.{}", "0".repeat(decimals.min(8)))
                    } else {
                        base.to_string()
                    };
                    data_styles.insert(name.to_string(), Arc::from(fmt));
                }
            }
            _ => {}
        }
    }

    for node in root
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "style")
    {
        let Some(name) = attr_local(node, "name") else {
            continue;
        };
        let family = attr_local(node, "family").unwrap_or("");
        match family {
            "table-column" => {
                if let Some(props) = node
                    .children()
                    .find(|n| n.tag_name().name() == "table-column-properties")
                {
                    let w = attr_local(props, "column-width").and_then(parse_ods_length_px);
                    col_styles.insert(name.to_string(), OdsColStyle { width_px: w });
                }
            }
            "table-row" => {
                if let Some(props) = node
                    .children()
                    .find(|n| n.tag_name().name() == "table-row-properties")
                {
                    let h = attr_local(props, "row-height").and_then(parse_ods_length_px);
                    row_styles.insert(name.to_string(), OdsRowStyle { height_px: h });
                }
            }
            "table" => {
                if let Some(props) = node
                    .children()
                    .find(|n| n.tag_name().name() == "table-properties")
                {
                    let rtl = matches!(
                        attr_local(props, "writing-mode"),
                        Some("rl-tb") | Some("rl")
                    );
                    table_styles.insert(name.to_string(), OdsTableStyle { rtl });
                }
            }
            "table-cell" => {
                let mut font = FontStyle::default();
                let mut fill = FillStyle::default();
                let mut borders = Borders::default();
                let mut alignment = Alignment::default();
                let (mut unlocked, mut hidden_formula) = (false, false);
                for props in node.children().filter(|n| n.is_element()) {
                    alignment.reading_order = match attr_local(props, "writing-mode") {
                        Some("rl" | "rl-tb") => 2,
                        Some("lr" | "lr-tb") => 1,
                        Some("page") => 0,
                        _ => alignment.reading_order,
                    };
                }
                let num_fmt_code =
                    attr_local(node, "data-style-name").and_then(|ds| data_styles.get(ds).cloned());

                for ch in node.children().filter(|n| n.is_element()) {
                    match ch.tag_name().name() {
                        "text-properties" => {
                            if let Some(ff) = attr_local(ch, "font-name")
                                .or_else(|| attr_local(ch, "font-family"))
                            {
                                let clean = ff.trim_matches('\'');
                                account_bytes(total_bytes, clean.len(), limits)?;
                                font.family = Arc::from(clean);
                            }
                            if let Some(sz) = attr_local(ch, "font-size")
                                .and_then(|s| s.strip_suffix("pt"))
                                .and_then(|s| s.parse::<f32>().ok())
                            {
                                font.size_pt = sz.clamp(
                                    crate::model::MIN_FONT_SIZE_PT,
                                    crate::model::MAX_FONT_SIZE_PT,
                                );
                            }
                            if attr_local(ch, "font-weight") == Some("bold") {
                                font.bold = true;
                            }
                            if attr_local(ch, "font-style") == Some("italic") {
                                font.italic = true;
                            }
                            if let Some(col) = attr_local(ch, "color").and_then(Color::from_hex) {
                                font.color = Some(col);
                            }
                        }
                        "table-cell-properties" => {
                            if let Some(bg) =
                                attr_local(ch, "background-color").and_then(Color::from_hex)
                            {
                                fill.background = Some(bg);
                            }
                            if let Some(b) = attr_local(ch, "border") {
                                let edge = parse_ods_border(b);
                                borders.left = edge;
                                borders.right = edge;
                                borders.top = edge;
                                borders.bottom = edge;
                            }
                            if let Some(b) = attr_local(ch, "border-left") {
                                borders.left = parse_ods_border(b);
                            }
                            if let Some(b) = attr_local(ch, "border-right") {
                                borders.right = parse_ods_border(b);
                            }
                            if let Some(b) = attr_local(ch, "border-top") {
                                borders.top = parse_ods_border(b);
                            }
                            if let Some(b) = attr_local(ch, "border-bottom") {
                                borders.bottom = parse_ods_border(b);
                            }
                            if let Some(lock) = attr_local(ch, "cell-protect") {
                                let has = |word: &str| lock.split_whitespace().any(|w| w == word);
                                hidden_formula =
                                    has("formula-hidden") || has("hidden-and-protected");
                                unlocked = !has("protected") && !has("hidden-and-protected");
                            }
                            if attr_local(ch, "wrap-option") == Some("wrap") {
                                alignment.wrap_text = true;
                            }
                            if let Some(va) = attr_local(ch, "vertical-align") {
                                alignment.vertical = match va {
                                    "top" => VerticalAlign::Top,
                                    "middle" => VerticalAlign::Center,
                                    _ => VerticalAlign::Bottom,
                                };
                            }
                        }
                        "paragraph-properties" => {
                            if let Some(ta) = attr_local(ch, "text-align") {
                                alignment.horizontal = match ta {
                                    "start" if alignment.reading_order == 2 => {
                                        HorizontalAlign::Right
                                    }
                                    "end" if alignment.reading_order == 2 => HorizontalAlign::Left,
                                    "start" | "left" => HorizontalAlign::Left,
                                    "center" => HorizontalAlign::Center,
                                    "end" | "right" => HorizontalAlign::Right,
                                    "justify" => HorizontalAlign::Justify,
                                    _ => HorizontalAlign::General,
                                };
                            }
                        }
                        _ => {}
                    }
                }

                let id = add_style(CellStyle {
                    font,
                    fill,
                    borders,
                    alignment,
                    num_fmt_id: 0,
                    num_fmt_code,
                    quote_prefix: false,
                    unlocked,
                    hidden_formula,
                    ..Default::default()
                });
                style_map.insert(name.to_string(), id);
            }
            _ => {}
        }
    }
    Ok(())
}

fn parse_ods_border(spec: &str) -> BorderEdge {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return BorderEdge::default();
    }
    let color = trimmed.split_whitespace().find_map(Color::from_hex);
    let style = if trimmed.contains("dashed") {
        BorderLineStyle::Dashed
    } else if trimmed.contains("dotted") {
        BorderLineStyle::Dotted
    } else if trimmed.contains("double") {
        BorderLineStyle::Double
    } else {
        BorderLineStyle::Thin
    };
    BorderEdge { style, color }
}

fn parse_ods_length_px(val: &str) -> Option<f32> {
    parse_ods_length_px_with_limit(val, 2000.)
}

fn parse_ods_length_px_with_limit(val: &str, limit: f32) -> Option<f32> {
    let s = val.trim();
    if let Some(v) = s.strip_suffix("cm").and_then(|n| n.parse::<f32>().ok()) {
        return Some((v * 37.795_277).clamp(0.0, limit));
    }
    if let Some(v) = s.strip_suffix("mm").and_then(|n| n.parse::<f32>().ok()) {
        return Some((v * 3.779_528).clamp(0.0, limit));
    }
    if let Some(v) = s.strip_suffix("in").and_then(|n| n.parse::<f32>().ok()) {
        return Some((v * 96.0).clamp(0.0, limit));
    }
    if let Some(v) = s.strip_suffix("pt").and_then(|n| n.parse::<f32>().ok()) {
        return Some((v * (96.0 / 72.0)).clamp(0.0, limit));
    }
    if let Some(v) = s.strip_suffix("px").and_then(|n| n.parse::<f32>().ok()) {
        return Some(v.clamp(0.0, limit));
    }
    None
}

#[derive(Default)]
struct OdsView(HashMap<String, String>);
impl OdsView {
    fn apply(&self, sheet: &mut Sheet) {
        let get = |key: &str| self.0.get(key).map_or("", String::as_str);
        let number = |key: &str| get(key).parse::<u32>().unwrap_or_default();
        let h = number("HorizontalSplitMode");
        let v = number("VerticalSplitMode");
        let x = number("HorizontalSplitPosition");
        let y = number("VerticalSplitPosition");
        if h == 2 || v == 2 {
            sheet.freeze_panes = FreezePanes {
                frozen_cols: if h == 2 { x.min(MAX_EXCEL_COLS - 1) } else { 0 },
                frozen_rows: if v == 2 { y.min(MAX_EXCEL_ROWS - 1) } else { 0 },
            };
        } else if h == 1 || v == 1 {
            let active = number("ActiveSplitRange");
            sheet.change_view(crate::ViewChange::Split(crate::Split {
                x: if h == 1 { x as f32 } else { 0. },
                y: if v == 1 { y as f32 } else { 0. },
                leading: (
                    number("PositionBottom").min(MAX_EXCEL_ROWS - 1),
                    number("PositionRight").min(MAX_EXCEL_COLS - 1),
                ),
                trailing: active % 2 == 1,
                bottom: active < 2,
            }));
        }
        sheet.show_gridlines = !matches!(get("ShowGrid"), "false" | "0");
        for (key, attr) in [
            ("HasColumnRowHeaders", "showRowColHeaders"),
            ("ShowZeroValues", "showZeros"),
            ("ShowFormulas", "showFormulas"),
        ] {
            if let Some(value) = self.0.get(key) {
                sheet.excel_view.view.insert(
                    attr,
                    if matches!(value.as_str(), "true" | "1") {
                        "1"
                    } else {
                        "0"
                    }
                    .into(),
                );
            }
        }
        match get("JadawelPageView") {
            "pageLayout" => {
                sheet.change_view(crate::ViewChange::Mode(crate::SheetMode::PageLayout))
            }
            "pageBreakPreview" => {
                sheet.change_view(crate::ViewChange::Mode(crate::SheetMode::PageBreakPreview))
            }
            _ if get("ShowPageBreakPreview") == "true" => {
                sheet.change_view(crate::ViewChange::Mode(crate::SheetMode::PageBreakPreview))
            }
            _ => {}
        }
    }
}
fn parse_ods_views_node(root: Node<'_, '_>) -> HashMap<String, OdsView> {
    let mut map = HashMap::new();
    for entry in root
        .descendants()
        .filter(|n| n.tag_name().name() == "config-item-map-entry")
    {
        let Some(name) = attr_local(entry, "name") else {
            continue;
        };
        let mut view = OdsView::default();
        for item in entry
            .children()
            .filter(|n| n.tag_name().name() == "config-item")
        {
            if let Some(key) = attr_local(item, "name") {
                view.0
                    .insert(key.to_owned(), item.text().unwrap_or("").trim().to_owned());
            }
        }
        map.insert(name.to_owned(), view);
    }
    map
}

fn attr_local<'a>(node: Node<'a, 'a>, local: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == local)
        .map(|a| a.value())
}

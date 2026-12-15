use std::collections::HashMap;
use chrono::NaiveDate;
use roxmltree::Node;
use tracing::{debug, warn};

use crate::error::{JadawelError, Result};
use crate::hijri;
use crate::model::{
    Alignment, BorderEdge, BorderLineStyle, Borders, Cell, CellError, CellStyle, CellValue,
    ChartKind, ChartModel, Color, ColumnSpec, DrawingAnchor, FillStyle, FontStyle, FreezePanes,
    HorizontalAlign, Hyperlink, ImagePlaceholder, MergedRange, RowSpec, Sheet, SourceFormat,
    VerticalAlign, Workbook,
};
use crate::security::{parse_xml_safe, SafeZip, SecurityLimits};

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

/// Parses an `.ods` (OpenDocument Spreadsheet) from an already-validated [`SafeZip`].
#[tracing::instrument(skip(zip, limits), fields(title))]
pub fn parse_ods_from_zip(
    zip: &mut SafeZip,
    title: &str,
    limits: &SecurityLimits,
) -> Result<Workbook> {
    let mut wb = Workbook::new(title, SourceFormat::Ods);
    wb.ignored_active_parts = zip.ignored_active_parts.clone();

    let mut style_map: HashMap<String, usize> = HashMap::new();
    let mut col_styles: HashMap<String, OdsColStyle> = HashMap::new();
    let mut row_styles: HashMap<String, OdsRowStyle> = HashMap::new();
    let mut table_styles: HashMap<String, OdsTableStyle> = HashMap::new();
    let mut data_styles: HashMap<String, String> = HashMap::new();

    if let Some(styles_xml) = zip.read_utf8("styles.xml")? {
        let doc = parse_xml_safe("styles.xml", &styles_xml, limits)?;
        collect_ods_styles(
            doc.root_element(),
            &mut wb,
            &mut style_map,
            &mut col_styles,
            &mut row_styles,
            &mut table_styles,
            &mut data_styles,
        );
    }

    let content_xml = zip
        .read_utf8("content.xml")?
        .ok_or_else(|| JadawelError::MalformedArchive("ODS missing content.xml".into()))?;
    let content_doc = parse_xml_safe("content.xml", &content_xml, limits)?;

    collect_ods_styles(
        content_doc.root_element(),
        &mut wb,
        &mut style_map,
        &mut col_styles,
        &mut row_styles,
        &mut table_styles,
        &mut data_styles,
    );

    let freeze_map = if let Some(settings_xml) = zip.read_utf8("settings.xml")? {
        parse_ods_freeze_panes(&settings_xml, limits).unwrap_or_default()
    } else {
        HashMap::new()
    };

    let mut total_cells: usize = 0;

    for table in content_doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "table")
    {
        if wb.sheets.len() >= limits.max_sheets {
            return Err(JadawelError::SecurityLimit(format!(
                "ODS sheet count exceeds limit {}",
                limits.max_sheets
            )));
        }

        let name = attr_local(table, "name").unwrap_or("Sheet").to_string();
        let mut sheet = Sheet::new(name.clone());

        if let Some(ts_name) = attr_local(table, "style-name") {
            if let Some(ts) = table_styles.get(ts_name) {
                sheet.right_to_left = ts.rtl;
            }
        }
        if let Some(&fp) = freeze_map.get(&name) {
            sheet.freeze_panes = fp;
        }

        let mut col_cursor: u32 = 0;
        let mut row_cursor: u32 = 0;

        for child in table.children().filter(|n| n.is_element()) {
            match child.tag_name().name() {
                "table-column" => {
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

                    if width_px.is_some() || hidden || default_style_id.is_some() {
                        let capped = repeat.min(256);
                        for offset in 0..capped {
                            let c = col_cursor.saturating_add(offset);
                            if c <= limits.max_col_index {
                                sheet.columns.insert(
                                    c,
                                    ColumnSpec {
                                        width_px,
                                        hidden,
                                        default_style_id,
                                    },
                                );
                            }
                        }
                    }
                    col_cursor = col_cursor.saturating_add(repeat);
                }
                "table-row" => {
                    parse_ods_row(
                        child,
                        &mut row_cursor,
                        &mut sheet,
                        &style_map,
                        &row_styles,
                        &mut total_cells,
                        limits,
                    )?;
                }
                "table-header-rows" | "table-row-group" => {
                    for row_node in child
                        .children()
                        .filter(|n| n.is_element() && n.tag_name().name() == "table-row")
                    {
                        parse_ods_row(
                            row_node,
                            &mut row_cursor,
                            &mut sheet,
                            &style_map,
                            &row_styles,
                            &mut total_cells,
                            limits,
                        )?;
                    }
                }
                _ => {}
            }
        }

        debug!(
            sheet = %sheet.name,
            cells = sheet.cells.len(),
            rtl = sheet.right_to_left,
            merged = sheet.merged_cells.len(),
            "parsed ODS worksheet"
        );
        wb.sheets.push(sheet);
    }

    if wb.sheets.is_empty() {
        return Err(JadawelError::MalformedContent(
            "ODS content.xml contains no tables".into(),
        ));
    }

    Ok(wb)
}

fn parse_ods_row(
    row_node: Node<'_, '_>,
    row_cursor: &mut u32,
    sheet: &mut Sheet,
    style_map: &HashMap<String, usize>,
    row_styles: &HashMap<String, OdsRowStyle>,
    total_cells: &mut usize,
    limits: &SecurityLimits,
) -> Result<()> {
    let repeat_rows = attr_local(row_node, "number-rows-repeated")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(1);
    let hidden = matches!(
        attr_local(row_node, "visibility"),
        Some("collapse") | Some("filter")
    );
    let height_px = attr_local(row_node, "style-name")
        .and_then(|s| row_styles.get(s))
        .and_then(|rs| rs.height_px);

    // Check if the row has any non-empty cells before expanding huge trailing repeats.
    let has_content = row_node.children().any(|n| {
        n.is_element()
            && n.tag_name().name() == "table-cell"
            && (attr_local(n, "value-type").is_some()
                || attr_local(n, "formula").is_some()
                || n.children().any(|c| c.is_element()))
    });

    if !has_content {
        if (hidden || height_px.is_some()) && repeat_rows <= 64 {
            for r_off in 0..repeat_rows {
                let r = row_cursor.saturating_add(r_off);
                if r <= limits.max_row_index {
                    sheet.rows.insert(
                        r,
                        RowSpec {
                            height_px,
                            hidden,
                            default_style_id: None,
                        },
                    );
                }
            }
        }
        *row_cursor = row_cursor.saturating_add(repeat_rows);
        return Ok(());
    }

    let capped_repeats = repeat_rows.min(10_000);
    for r_off in 0..capped_repeats {
        let r = row_cursor.saturating_add(r_off);
        if r > limits.max_row_index {
            return Err(JadawelError::SecurityLimit(format!(
                "ODS row index {r} exceeds limit {}",
                limits.max_row_index
            )));
        }
        if hidden || height_px.is_some() {
            sheet.rows.insert(
                r,
                RowSpec {
                    height_px,
                    hidden,
                    default_style_id: None,
                },
            );
        }

        let mut c_cursor: u32 = 0;
        for cell_node in row_node.children().filter(|n| n.is_element()) {
            let tag = cell_node.tag_name().name();
            let repeat_cols = attr_local(cell_node, "number-columns-repeated")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1);

            if tag == "covered-table-cell" {
                c_cursor = c_cursor.saturating_add(repeat_cols);
                continue;
            }
            if tag != "table-cell" {
                continue;
            }

            let style_id = attr_local(cell_node, "style-name")
                .and_then(|s| style_map.get(s).copied())
                .unwrap_or(0);
            let formula = attr_local(cell_node, "formula").map(convert_ods_formula);
            let (value, hyperlink) = parse_ods_cell_value(cell_node);

            // Detect embedded draw:frame inside cell (image or chart).
            for frame in cell_node
                .descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == "frame")
            {
                let frame_name = attr_local(frame, "name").unwrap_or("Object").to_string();
                let w = attr_local(frame, "width").and_then(parse_ods_length_px);
                let h = attr_local(frame, "height").and_then(parse_ods_length_px);
                let anchor = DrawingAnchor {
                    from_row: r,
                    from_col: c_cursor,
                    to_row: r + 8,
                    to_col: c_cursor + 4,
                    width_px: w,
                    height_px: h,
                };
                if frame
                    .children()
                    .any(|ch| ch.tag_name().name() == "object")
                {
                    sheet.charts.push(ChartModel {
                        title: Some(frame_name),
                        kind: ChartKind::Column,
                        series: Vec::new(),
                        show_legend: true,
                        anchor,
                    });
                } else if frame.children().any(|ch| ch.tag_name().name() == "image") {
                    sheet.images.push(ImagePlaceholder {
                        name: frame_name,
                        description: None,
                        target_part: None,
                        anchor,
                    });
                }
            }

            let span_cols = attr_local(cell_node, "number-columns-spanned")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1);
            let span_rows = attr_local(cell_node, "number-rows-spanned")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1);
            if span_cols > 1 || span_rows > 1 {
                sheet.merged_cells.push(MergedRange {
                    start_row: r,
                    start_col: c_cursor,
                    end_row: r.saturating_add(span_rows.saturating_sub(1)),
                    end_col: c_cursor.saturating_add(span_cols.saturating_sub(1)),
                });
            }

            let empty_cell = value.is_empty() && formula.is_none() && hyperlink.is_none();
            if empty_cell && style_id == 0 {
                c_cursor = c_cursor.saturating_add(repeat_cols);
                continue;
            }
            // Don't expand huge empty styled trailing cells.
            let cell_repeats = if empty_cell {
                repeat_cols.min(32)
            } else {
                repeat_cols.min(1024)
            };

            for c_off in 0..cell_repeats {
                let c = c_cursor.saturating_add(c_off);
                if c > limits.max_col_index {
                    warn!(col = c, "clamping ODS column beyond limit");
                    break;
                }
                *total_cells += 1;
                if *total_cells > limits.max_materialized_cells {
                    return Err(JadawelError::SecurityLimit(format!(
                        "ODS exceeds materialized cell cap {}",
                        limits.max_materialized_cells
                    )));
                }
                sheet.set_cell(
                    r,
                    c,
                    Cell {
                        value: value.clone(),
                        formula: formula.clone(),
                        style_id,
                        hyperlink: hyperlink.clone(),
                    },
                );
            }
            c_cursor = c_cursor.saturating_add(repeat_cols);
        }
    }

    *row_cursor = row_cursor.saturating_add(repeat_rows);
    Ok(())
}

fn parse_ods_cell_value(cell_node: Node<'_, '_>) -> (CellValue, Option<Hyperlink>) {
    let vtype = attr_local(cell_node, "value-type").unwrap_or("");
    let mut link = None;
    let mut text_parts: Vec<String> = Vec::new();

    for p in cell_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "p")
    {
        let mut line = String::new();
        for d in p.descendants() {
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
            } else if d.is_element() && d.tag_name().name() == "a" && link.is_none() {
                if let Some(href) = attr_local(d, "href") {
                    let is_ext = href.starts_with("http://")
                        || href.starts_with("https://")
                        || href.starts_with("mailto:");
                    link = Some(Hyperlink {
                        target: href.to_string(),
                        display: d.text().map(String::from),
                        tooltip: None,
                        is_external: is_ext,
                    });
                }
            }
        }
        text_parts.push(line);
    }
    let display_text = text_parts.join("\n");

    let val = match vtype {
        "float" | "currency" | "percentage" => {
            if let Some(num) = attr_local(cell_node, "value").and_then(|s| s.parse::<f64>().ok()) {
                CellValue::Number(num)
            } else if !display_text.is_empty() {
                CellValue::Text(display_text)
            } else {
                CellValue::Empty
            }
        }
        "boolean" => match attr_local(cell_node, "boolean-value") {
            Some("true") | Some("1") => CellValue::Bool(true),
            Some("false") | Some("0") => CellValue::Bool(false),
            _ => CellValue::Text(display_text),
        },
        "date" => {
            if let Some(iso) = attr_local(cell_node, "date-value") {
                if let Some(date_part) = iso.split('T').next() {
                    if let Ok(d) = NaiveDate::parse_from_str(date_part, "%Y-%m-%d") {
                        return (
                            CellValue::Number(hijri::gregorian_to_excel_serial(d, false)),
                            link,
                        );
                    }
                }
            }
            CellValue::Text(display_text)
        }
        "string" => {
            if let Some(err) = CellError::from_code(&display_text) {
                CellValue::Error(err)
            } else {
                CellValue::Text(display_text)
            }
        }
        "" => {
            if display_text.is_empty() {
                CellValue::Empty
            } else {
                CellValue::Text(display_text)
            }
        }
        _ => CellValue::Text(display_text),
    };

    (val, link)
}

/// Converts OpenFormula syntax (`of:=SUM([.A1:.A5])` or `of:=SUM([Sheet2.A1:.B2])`)
/// into standard A1 formula syntax (`SUM(A1:A5)` or `SUM(Sheet2!A1:B2)`).
pub fn convert_ods_formula(raw: &str) -> String {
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
                out.push_str(&convert_ods_ref_bracket(&inner));
                i += end_rel + 2;
                continue;
            }
        }
        // OpenFormula uses `;` as argument separator; normalize to `,` outside quotes.
        if !in_quotes && ch == ';' {
            out.push(',');
        } else {
            out.push(ch);
        }
        i += 1;
    }
    out
}

fn convert_ods_ref_bracket(inner: &str) -> String {
    if let Some((a, b)) = inner.split_once(':') {
        let left = convert_ods_single_ref(a);
        let right = convert_ods_single_ref(b);
        format!("{left}:{right}")
    } else {
        convert_ods_single_ref(inner)
    }
}

fn convert_ods_single_ref(token: &str) -> String {
    let t = token.trim();
    if let Some(rest) = t.strip_prefix('.') {
        rest.to_string()
    } else if let Some((sheet, cell)) = t.split_once('.') {
        let clean_sheet = sheet.trim_start_matches('$');
        format!("{clean_sheet}!{cell}")
    } else {
        t.to_string()
    }
}

fn collect_ods_styles(
    root: Node<'_, '_>,
    wb: &mut Workbook,
    style_map: &mut HashMap<String, usize>,
    col_styles: &mut HashMap<String, OdsColStyle>,
    row_styles: &mut HashMap<String, OdsRowStyle>,
    table_styles: &mut HashMap<String, OdsTableStyle>,
    data_styles: &mut HashMap<String, String>,
) {
    // First pass: number / currency / percentage / date styles.
    for node in root.descendants().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "percentage-style" => {
                if let Some(name) = attr_local(node, "name") {
                    data_styles.insert(name.to_string(), "0.00%".to_string());
                }
            }
            "currency-style" => {
                if let Some(name) = attr_local(node, "name") {
                    let sym = node
                        .children()
                        .find(|n| n.tag_name().name() == "currency-symbol")
                        .and_then(|n| n.text())
                        .unwrap_or("$");
                    data_styles.insert(name.to_string(), format!("\"{sym}\"#,##0.00"));
                }
            }
            "date-style" => {
                if let Some(name) = attr_local(node, "name") {
                    data_styles.insert(name.to_string(), "yyyy-mm-dd".to_string());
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
                    data_styles.insert(name.to_string(), fmt);
                }
            }
            _ => {}
        }
    }

    // Second pass: style:style records.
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
                let num_fmt_code = attr_local(node, "data-style-name")
                    .and_then(|ds| data_styles.get(ds).cloned());

                for ch in node.children().filter(|n| n.is_element()) {
                    match ch.tag_name().name() {
                        "text-properties" => {
                            if let Some(ff) = attr_local(ch, "font-name")
                                .or_else(|| attr_local(ch, "font-family"))
                            {
                                font.family = ff.trim_matches('\'').to_string();
                            }
                            if let Some(sz) = attr_local(ch, "font-size")
                                .and_then(|s| s.strip_suffix("pt"))
                                .and_then(|s| s.parse::<f32>().ok())
                            {
                                font.size_pt = sz.clamp(4.0, 144.0);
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

                let id = wb.add_style(CellStyle {
                    font,
                    fill,
                    borders,
                    alignment,
                    num_fmt_id: 0,
                    num_fmt_code,
                });
                style_map.insert(name.to_string(), id);
            }
            _ => {}
        }
    }
}

fn parse_ods_border(spec: &str) -> BorderEdge {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return BorderEdge::default();
    }
    let color = trimmed
        .split_whitespace()
        .find_map(Color::from_hex);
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
    let s = val.trim();
    if let Some(v) = s.strip_suffix("cm").and_then(|n| n.parse::<f32>().ok()) {
        return Some((v * 37.795_277).clamp(0.0, 2000.0));
    }
    if let Some(v) = s.strip_suffix("mm").and_then(|n| n.parse::<f32>().ok()) {
        return Some((v * 3.779_528).clamp(0.0, 2000.0));
    }
    if let Some(v) = s.strip_suffix("in").and_then(|n| n.parse::<f32>().ok()) {
        return Some((v * 96.0).clamp(0.0, 2000.0));
    }
    if let Some(v) = s.strip_suffix("pt").and_then(|n| n.parse::<f32>().ok()) {
        return Some((v * (96.0 / 72.0)).clamp(0.0, 2000.0));
    }
    if let Some(v) = s.strip_suffix("px").and_then(|n| n.parse::<f32>().ok()) {
        return Some(v.clamp(0.0, 2000.0));
    }
    None
}

fn parse_ods_freeze_panes(
    xml: &str,
    limits: &SecurityLimits,
) -> Result<HashMap<String, FreezePanes>> {
    let doc = parse_xml_safe("settings.xml", xml, limits)?;
    let mut map = HashMap::new();
    for entry in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "config-item-map-entry")
    {
        let Some(sheet_name) = attr_local(entry, "name") else {
            continue;
        };
        let mut h_mode = 0u32;
        let mut v_mode = 0u32;
        let mut h_pos = 0u32;
        let mut v_pos = 0u32;
        for item in entry
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "config-item")
        {
            let k = attr_local(item, "name").unwrap_or("");
            let v = item.text().unwrap_or("").trim().parse::<u32>().unwrap_or(0);
            match k {
                "HorizontalSplitMode" => h_mode = v,
                "VerticalSplitMode" => v_mode = v,
                "HorizontalSplitPosition" => h_pos = v,
                "VerticalSplitPosition" => v_pos = v,
                _ => {}
            }
        }
        let frozen_cols = if h_mode == 2 { h_pos } else { 0 };
        let frozen_rows = if v_mode == 2 { v_pos } else { 0 };
        if frozen_rows > 0 || frozen_cols > 0 {
            map.insert(
                sheet_name.to_string(),
                FreezePanes {
                    frozen_rows,
                    frozen_cols,
                },
            );
        }
    }
    Ok(map)
}

fn attr_local<'a>(node: Node<'a, 'a>, local: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == local)
        .map(|a| a.value())
}

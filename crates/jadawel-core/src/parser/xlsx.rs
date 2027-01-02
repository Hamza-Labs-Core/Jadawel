use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use roxmltree::Node;
use tracing::{debug, trace, warn};

use crate::error::{JadawelError, Result};
use crate::hijri;
use crate::losses::{CellContent, Unkept};
use crate::model::{
    col_index_to_name, col_name_to_index, parse_cell_ref, parse_range_ref, Alignment, BorderEdge,
    BorderLineStyle, Borders, Cell, CellError, CellStyle, CellValue, ChartBlanks, ChartKind,
    ChartModel, ChartSeries, Color, ColumnSpec, DrawingAnchor, ExternalReference, FillStyle,
    FontStyle, FreezePanes, HorizontalAlign, Hyperlink, ImagePlaceholder, MergedRange, RichTextRun,
    RowSpec, Sheet, SourceFormat, VerticalAlign, Workbook, DEFAULT_COL_WIDTH_PX,
    DEFAULT_ROW_HEIGHT_PX, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use crate::model::{ImportedFill, ScriptPosition, Underline};
use crate::parser::pieces::{self, Pieces};
use crate::security::{
    is_ignored_active_part, parse_xml_safe, resolve_ooxml_target, SafeZip, SecurityLimits,
};
use crate::table::{
    column_key, column_text, unique_column_name_against, DxfStyle, OpaqueTablePart, Table,
    TableAutoFilter, TableBorders, TableColumn, TableRawPart, TableStyleDef, TableStyleElement,
    TableStyleElementType, MAX_TABLE_AUTOFILTER_XML_BYTES, MAX_TABLE_NAME_CHARS,
    MAX_TABLE_STYLE_ELEMENTS,
};
use crate::xml_text::from_file;

mod cell_pictures;
mod comments;
pub(crate) mod pivots;
mod previews;
mod slicers;

/// Most cells a single `<hyperlink ref="A1:Z99">` range is applied to.
pub const MAX_HYPERLINK_RANGE_CELLS: usize = 4096;

/// Most cell visits hyperlink ranges get across the whole workbook. Every cell a range
/// touches counts, including cells an earlier range already linked, so a file with a
/// hundred thousand overlapping ranges cannot buy hundreds of millions of visits. Once
/// the budget is spent the remaining ranges are not applied and the sheet is marked
/// truncated.
pub const MAX_HYPERLINK_CELL_VISITS: usize = 1_000_000;

#[derive(Debug, Clone)]
pub(crate) struct RelEntry {
    target: String,
    rel_type: String,
    external: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SharedFormulaDef {
    anchor_row: u32,
    anchor_col: u32,
    formula: String,
}

impl SharedFormulaDef {
    /// The formula as it is in another cell that shares it.
    pub(crate) fn at(&self, row: u32, col: u32) -> String {
        let dr = i64::from(row) - i64::from(self.anchor_row);
        let dc = i64::from(col) - i64::from(self.anchor_col);
        shift_formula_refs(&self.formula, dr, dc)
    }
}

pub(crate) const PROPERTY_PARTS: [(&str, &str, &str); 3] = [
    (
        "docProps/core.xml",
        "application/vnd.openxmlformats-package.core-properties+xml",
        "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties",
    ),
    (
        "docProps/app.xml",
        "application/vnd.openxmlformats-officedocument.extended-properties+xml",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties",
    ),
    (
        "docProps/custom.xml",
        "application/vnd.openxmlformats-officedocument.custom-properties+xml",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/custom-properties",
    ),
];

/// Parses an `.xlsx` workbook from an already-validated [`SafeZip`].
#[tracing::instrument(skip_all, fields(title_len = title.chars().count()))]
pub fn parse_xlsx_from_zip(
    zip: &mut SafeZip,
    title: &str,
    limits: &SecurityLimits,
) -> Result<Workbook> {
    let mut wb = Workbook::new(title, SourceFormat::Xlsx);
    wb.ignored_active_parts = zip.ignored_active_parts.clone();
    let mut total_bytes: usize = 0;

    for (path, _, _) in PROPERTY_PARTS {
        if let Some(xml) = zip.read_utf8(path)? {
            parse_xml_safe(path, &xml, limits)?;
            wb.properties.push((path, xml));
        }
    }

    // 1. Optional theme colors and fonts.
    let theme_fonts = read_theme(zip, &mut wb, &mut total_bytes, limits)?;

    // 2. Workbook relationships (`xl/_rels/workbook.xml.rels`).
    let wb_rels = if let Some(rels_xml) = zip.read_utf8("xl/_rels/workbook.xml.rels")? {
        parse_rels(&rels_xml, limits)?
    } else {
        HashMap::new()
    };

    // Record external links / data connections as inert metadata (never fetch!).
    for rel in wb_rels.values() {
        if rel.external
            || rel.rel_type.contains("externalLink")
            || rel.rel_type.contains("connections")
            || rel.rel_type.contains("webQuery")
        {
            wb.external_references.push(ExternalReference {
                kind: rel.rel_type.clone(),
                target: rel.target.clone(),
            });
        }
    }
    let connections_path = wb_rels
        .values()
        .find(|rel| !rel.external && rel.rel_type.ends_with("/connections"))
        .and_then(|rel| resolve_ooxml_target("xl", &rel.target).ok())
        .unwrap_or_else(|| "xl/connections.xml".into());
    if let Ok(Some(xml)) = zip.read_utf8(&connections_path) {
        if let Ok(doc) = parse_xml_safe(&connections_path, &xml, limits) {
            for node in doc
                .root_element()
                .children()
                .filter(|n| n.has_tag_name("connection"))
            {
                let name = node.attribute("name").unwrap_or_default();
                let target = node
                    .children()
                    .find_map(|n| n.attribute("sourceFile"))
                    .or_else(|| node.attribute("sourceFile"))
                    .unwrap_or(name);
                if let Some(id) = node.attribute("id").and_then(|s| s.parse().ok()) {
                    wb.connections.insert(
                        id,
                        crate::edit::queries::Connection {
                            source: target.into(),
                            destinations: Vec::new(),
                        },
                    );
                }
            }
        }
    }
    if zip.contains("xl/connections.xml") {
        wb.external_references.push(ExternalReference {
            kind: "connections".into(),
            target: "xl/connections.xml".into(),
        });
    }

    // What cells lose by their format or their shared string.
    let mut lost_content = CellContent::default();

    // 3. Styles (`xl/styles.xml`).
    if let Some(styles_xml) = zip.read_utf8("xl/styles.xml")? {
        let mut boxes = std::collections::HashSet::new();
        if let Some(path) = wb_rels
            .values()
            .find(|rel| !rel.external && rel.rel_type == crate::controls::REL)
            .and_then(|rel| resolve_ooxml_target("xl", &rel.target).ok())
        {
            if let Ok(Some(xml)) = zip.read_utf8(&path) {
                if let Ok(doc) = parse_xml_safe(&path, &xml, limits) {
                    boxes = crate::controls::checkbox_indices(doc.root_element());
                }
            }
        }
        parse_styles(
            &styles_xml,
            &boxes,
            &mut wb,
            &mut lost_content,
            &mut total_bytes,
            limits,
        )?;
    }

    // Excel may cache a previous font name alongside a major/minor scheme.
    for style in wb
        .styles
        .iter_mut()
        .chain(wb.named_styles.iter_mut().map(|n| &mut n.style))
    {
        if let Some(face) = style
            .font
            .effects
            .scheme
            .as_deref()
            .and_then(|scheme| theme_fonts.get(scheme))
        {
            style.font.family = face.clone();
        }
    }
    let mut readings = crate::keep::Readings::default();
    // 4. Shared strings (`xl/sharedStrings.xml`).
    let strings = Pieces::from_zip(
        zip,
        "xl/sharedStrings.xml",
        pieces::is_shared_string,
        limits,
    )?;
    let shared_strings: Vec<CellValue> = match strings {
        Some(strings) => parse_shared_strings(
            &strings,
            &mut readings,
            &wb.theme_colors,
            &wb.indexed_colors,
            &mut lost_content,
            &mut total_bytes,
            limits,
        )?,
        None => Vec::new(),
    };
    if let Ok(Some(metadata)) = zip.read_utf8("xl/metadata.xml") {
        // Without it, or when it is damaged, the formulas keep the cells that they fill now.
        if let Ok(doc) = parse_xml_safe("xl/metadata.xml", &metadata, limits) {
            lost_content.metadata(doc.root_element());
            let pictures = cell_pictures::read(zip, &wb_rels, doc.root_element(), limits);
            wb.cell_pictures = Arc::new(pictures.unwrap_or_default());
        }
    }

    // 5. Workbook manifest (`xl/workbook.xml`).
    let wb_xml = zip.read_utf8("xl/workbook.xml")?.ok_or_else(no_workbook)?;
    let wb_doc = parse_xml_safe("xl/workbook.xml", &wb_xml, limits)?;
    wb.calculation = crate::calculation::Calculation::read(wb_doc.root_element());
    wb.needs_calculation = wb.calculation.mode == crate::calculation::Mode::Manual;
    wb.unkept.workbook(wb_doc.root_element());
    // Formula indexes follow manifest order, regardless of part numbers or relationship IDs.
    wb.links = read_links(
        zip,
        wb_doc.root_element(),
        &wb_rels,
        &mut total_bytes,
        limits,
    )?;
    tracing::debug!(count = wb.links.len(), "read workbook link caches");

    let mut sheet_entries = Vec::new();
    let mut local_names = HashMap::<usize, std::collections::BTreeMap<String, String>>::new();
    let mut hidden_names = HashMap::new();
    let mut attributes = HashMap::<usize, std::collections::BTreeMap<_, _>>::new();
    let mut sheet_index = 0;
    // The sheets by their numbers, and which one each named view opens.
    let mut numbers = HashMap::<String, usize>::new();
    let mut open_in = Vec::<(String, String)>::new();
    for node in wb_doc.descendants() {
        match node.tag_name().name() {
            "customWorkbookView" => {
                wb.had_views = true;
                let is_known = |guid: &str| wb.custom_views.iter().any(|v| v.guid == guid);
                let view = crate::custom_view::CustomView::read(node)
                    .filter(|_| wb.custom_views.len() < crate::custom_view::MAX_CUSTOM_VIEWS)
                    .filter(|view| !is_known(&view.guid));
                if let Some(view) = view {
                    if let Some(sheet) = node.attribute("activeSheetId") {
                        open_in.push((sheet.to_owned(), view.guid.clone()));
                    }
                    wb.custom_views.push(view);
                }
            }
            "workbookProtection" if node.parent_element() == Some(wb_doc.root_element()) => {
                wb.structure_locked = is_xml_true(node.attribute("lockStructure"));
                wb.workbook_protection = Some(protection_attributes(node));
                debug!(
                    structure_locked = wb.structure_locked,
                    "read workbook protection"
                );
            }
            "workbookPr" => {
                if is_xml_true(node.attribute("date1904")) {
                    wb.date_1904 = true;
                }
            }
            "definedName" => {
                if let Some(name) = node.attribute("name") {
                    if let Some(text) = node.text() {
                        let is_hidden = is_xml_true(node.attribute("hidden"));
                        let attrs: std::collections::BTreeMap<String, String> = node
                            .attributes()
                            .filter(|a| {
                                a.namespace().is_none()
                                    && !matches!(a.name(), "name" | "localSheetId" | "hidden")
                            })
                            .map(|a| (a.name().to_owned(), a.value().to_owned()))
                            .collect();
                        if let Some(scope) = node.attribute("localSheetId") {
                            let Ok(index) = scope.parse::<usize>() else {
                                wb.omitted_names = true;
                                continue;
                            };
                            if !attrs.is_empty() {
                                attributes
                                    .entry(index)
                                    .or_default()
                                    .insert(name.to_owned(), attrs);
                            }
                            local_names
                                .entry(index)
                                .or_default()
                                .insert(name.to_owned(), text.to_owned());
                            if is_hidden {
                                let names: &mut HashSet<String> =
                                    hidden_names.entry(index).or_default();
                                names.insert(name.to_lowercase());
                            }
                            continue;
                        }
                        if is_hidden {
                            wb.hidden_names.insert(name.to_lowercase());
                        }
                        if !attrs.is_empty() {
                            wb.name_attributes.insert(name.to_owned(), attrs);
                        }
                        wb.defined_names
                            .insert(name.to_string(), text.trim().to_string());
                    }
                }
            }
            "externalReference" => {
                if let Some(rid) = attr_any_ns(node, "id") {
                    if let Some(rel) = wb_rels.get(rid) {
                        wb.external_references.push(ExternalReference {
                            kind: "externalWorkbook".into(),
                            target: rel.target.clone(),
                        });
                    }
                }
            }
            "sheet" => {
                let index = sheet_index;
                sheet_index += 1;
                if let Some(number) = node.attribute("sheetId") {
                    numbers.entry(number.to_owned()).or_insert(index);
                }
                let name = node.attribute("name").unwrap_or("Sheet").to_string();
                let Some(target) = sheet_part(zip, &wb_rels, node, sheet_entries.len())? else {
                    continue;
                };
                sheet_entries.push((
                    name,
                    target,
                    index,
                    node.attribute("state").map(str::to_owned),
                ));
                if sheet_entries.len() > limits.max_sheets {
                    return Err(too_many_sheets(limits));
                }
            }
            _ => {}
        }
    }

    if sheet_entries.is_empty() {
        return Err(no_sheets());
    }

    debug!(custom_views = wb.custom_views.len(), "read named views");
    if local_names.keys().any(|&index| index >= sheet_index) {
        wb.omitted_names = true;
    }
    if wb.omitted_names {
        warn!("skipped a defined name with an invalid sheet scope");
    }

    // 6. Parse each worksheet.
    let mut total_cells: usize = 0;
    let mut link_visits: usize = 0;
    let date_1904 = wb.date_1904;
    let theme_colors = wb.theme_colors.clone();
    let indexed_colors = wb.indexed_colors.clone();
    let mut preserved = PreservedParts {
        theme: wb.theme_colors.clone(),
        ..PreservedParts::default()
    };
    let people = comments::people(zip, &wb_rels, limits, &mut preserved.extras);
    let mut known: Vec<_> = people.values().cloned().collect();
    known.sort_by_cached_key(|person| person.id.clone());
    wb.people = known.into();
    let mut read_sheets = HashSet::new();

    // The charts of all sheets come before the first picture. Pictures may use up what is left
    // of the limits that they share.
    let mut read_rels = HashMap::new();
    for (_, sheet_path, ..) in &sheet_entries {
        if read_rels.contains_key(sheet_path) {
            continue;
        }
        // If they cannot be read, that is said below.
        if let Ok(rels) = load_part_rels(zip, sheet_path, limits) {
            preserved.sheet_charts(zip, sheet_path, &rels, limits);
            read_rels.insert(sheet_path.clone(), rels);
        }
    }

    let paths: Vec<String> = sheet_entries.iter().map(|own| own.1.clone()).collect();
    // A sheet that leads nowhere has a number too, and no place.
    let places: HashMap<String, usize> = numbers
        .iter()
        .filter_map(|(number, index)| {
            let place = sheet_entries.iter().position(|own| own.2 == *index)?;
            Some((number.clone(), place))
        })
        .collect();
    let mut filters = crate::filter::Pass::default();
    for (sheet_name, sheet_path, index, visibility) in sheet_entries {
        let names = local_names.remove(&index).unwrap_or_default();
        let hidden = hidden_names.remove(&index).unwrap_or_default();
        let pieces = Pieces::from_zip(zip, &sheet_path, pieces::is_sheet_row, limits)?;
        let Some(pieces) = pieces else {
            warn!(part = %sheet_path, "worksheet XML missing, creating empty sheet");
            let mut sheet = Sheet::new(sheet_name);
            sheet.visibility = visibility;
            sheet.name_attributes = attributes.remove(&index).unwrap_or_default();
            (sheet.local_names, sheet.hidden_names) = (names, hidden);
            sheet.is_unread = true;
            sheet.unkept.missing(&sheet_path);
            let mut unread = zip.ignored_active_parts.iter();
            if unread.any(|part| part.eq_ignore_ascii_case(&sheet_path)) {
                // Nobody opens macros, but a save can copy them.
                sheet.kept = Some(Arc::new(crate::keep::Kept::unread(&sheet_path, index)));
            }
            wb.sheets.push(sheet);
            continue;
        };

        read_sheets.insert(sheet_path.to_ascii_lowercase());
        let sheet_rels = match read_rels.remove(&sheet_path) {
            Some(rels) => rels,
            None => load_part_rels(zip, &sheet_path, limits)?,
        };
        let mut sheet = parse_worksheet(
            zip,
            &sheet_name,
            &sheet_path,
            &pieces,
            &sheet_rels,
            &shared_strings,
            &mut readings,
            &theme_colors,
            &indexed_colors,
            date_1904,
            &mut total_cells,
            &mut link_visits,
            &mut total_bytes,
            &lost_content,
            &wb.cell_pictures,
            &mut preserved,
            limits,
        )?;
        crate::filter::visibility(&wb, &sheet, crate::filter::Visibility::Open, &mut filters)
            .apply(&mut sheet);
        sheet.visibility = visibility;
        let opens = open_in
            .iter()
            .filter(|(number, _)| numbers.get(number) == Some(&index));
        sheet.views.open_in = opens.map(|(_, guid)| guid.clone()).collect();
        sheet.name_attributes = attributes.remove(&index).unwrap_or_default();
        (sheet.local_names, sheet.hidden_names) = (names, hidden);
        query_destinations(zip, &sheet_path, &sheet_rels, &sheet, &mut wb, limits);
        if let Some(kept) = sheet.kept.as_mut().and_then(Arc::get_mut) {
            kept.position = index;
            comments::read(
                zip,
                &sheet_path,
                &sheet_rels,
                &people,
                limits,
                &mut preserved.extras,
                &mut kept.comments,
            );
        }
        read_named_views(zip, &sheet_path, &sheet_rels, &mut sheet, limits);
        if sheet.truncated {
            wb.truncation_warnings.push(format!(
                "worksheet '{}' reached a safety cap and was truncated",
                sheet.name
            ));
        }
        debug!(
            sheet_index = index,
            cells = sheet.cells.len(),
            rtl = sheet.right_to_left,
            merged = sheet.merged_cells.len(),
            tables = sheet.tables.len(),
            charts = sheet.charts.len(),
            images = sheet.images.len(),
            "parsed XLSX worksheet"
        );
        wb.sheets.push(sheet);
    }

    slicers::read(zip, &mut wb, &wb_rels, &paths, &places, limits);
    let scripts = wb_rels
        .values()
        .filter(|rel| !rel.external && rel.rel_type.ends_with("/customXml"));
    for rel in scripts {
        let path = resolve_ooxml_target("xl", &rel.target);
        let Some(xml) = path.ok().and_then(|path| zip.read_utf8(&path).ok()?) else {
            continue;
        };
        // Others can be anything, and stay as they are.
        if xml.contains(crate::edit::queries::SCRIPTS) {
            if let Ok(doc) = parse_xml_safe("customXml", &xml, limits) {
                wb.read_scripts(doc.root_element());
            }
        }
    }
    normalize_parsed_tables(&mut wb);
    if lost_content.only_spills {
        read_sheets.insert("xl/metadata.xml".into());
    }
    wb.readings = Arc::new(readings);
    wb.source = Some(Arc::new(crate::keep::Source::new(shared_strings)));
    note_unkept_parts(zip, &mut wb, read_sheets, &preserved);

    // Detect workbook-defined functions before removing any Excel prefixes.
    for sheet in &mut wb.sheets {
        for formula in sheet
            .cells
            .busy_mut()
            .filter_map(|(_, cell)| cell.formula.as_mut())
        {
            crate::formula::excel_names::import_math_and_financial_calls(
                formula,
                &wb.own_functions,
            );
        }
    }

    for index in 0..wb.sheets.len() {
        for ordinal in 0..wb.sheets[index].charts.len() {
            let sheet = &wb.sheets[index];
            let stored = &sheet.charts[ordinal];
            let resolved = stored.workbook_cache(&wb, sheet);
            let baseline = if &resolved == stored {
                None
            } else {
                let bytes = resolved
                    .series
                    .iter()
                    .map(|s| {
                        s.cached_values.len() * 8
                            + s.cached_categories
                                .iter()
                                .chain(s.modern.parents.iter().flatten())
                                .chain(s.modern.map_classes.iter().flatten())
                                .map(|v| v.len() + 24)
                                .sum::<usize>()
                    })
                    .sum();
                account_optional(&mut preserved.extras, bytes, limits).then(|| Arc::new(resolved))
            };
            wb.sheets[index].chart_baselines.push(baseline);
        }
    }
    Ok(wb)
}

/// Read the colors and fonts of the theme (`xl/theme/theme1.xml`), if there is one. This gives
/// the fonts by their scheme.
pub(crate) fn read_theme(
    zip: &mut SafeZip,
    wb: &mut Workbook,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<HashMap<&'static str, Arc<str>>> {
    let mut theme_fonts = HashMap::new();
    if let Some(theme_xml) = zip.read_utf8("xl/theme/theme1.xml")? {
        if let Ok(colors) = parse_theme_colors(&theme_xml, limits) {
            if !colors.is_empty() {
                wb.theme_colors = colors;
                account_bytes(total_bytes, theme_xml.len(), limits)?;
                let doc = parse_xml_safe(crate::styles::THEME, &theme_xml, limits)?;
                for (kind, scheme) in [("majorFont", "major"), ("minorFont", "minor")] {
                    if let Some(face) = doc
                        .descendants()
                        .find(|n| n.has_tag_name(kind))
                        .and_then(|n| crate::keep::child(n, "latin"))
                        .and_then(|n| n.attribute("typeface"))
                        .filter(|name| !name.is_empty() && name.len() <= 255)
                    {
                        theme_fonts.insert(scheme, Arc::<str>::from(face));
                    }
                }
                wb.theme_pair = theme_fonts
                    .get("major")
                    .and_then(|face| {
                        crate::styles::PAIRS
                            .iter()
                            .position(|p| p.0 == face.as_ref())
                    })
                    .unwrap_or(0);
                wb.theme_xml = Some(Arc::from(theme_xml.as_str()));
            }
        }
    }
    Ok(theme_fonts)
}

/// What is stored of other workbooks, in the order of the list in `xl/workbook.xml`. The
/// first damaged one ends it.
fn read_links(
    zip: &mut SafeZip,
    root: Node<'_, '_>,
    wb_rels: &HashMap<String, RelEntry>,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<Vec<Arc<crate::external::Link>>> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for node in root
        .descendants()
        .filter(|n| n.has_tag_name("externalReference"))
    {
        let Some(rel) = attr_any_ns(node, "id")
            .and_then(|id| wb_rels.get(id))
            .filter(|r| !r.external && r.rel_type.ends_with("/externalLink"))
        else {
            break;
        };
        let Ok(path) = resolve_ooxml_target("xl", &rel.target) else {
            break;
        };
        let Some(file) = path.strip_prefix("xl/externalLinks/") else {
            break;
        };
        if !file.ends_with(".xml") || file.contains('/') || !seen.insert(path.to_ascii_lowercase())
        {
            break;
        }
        let rels_path = rels_path_of(&path);
        let (Some(xml), Some(rels)) = (zip.read_utf8(&path)?, zip.read_utf8(&rels_path)?) else {
            break;
        };
        account_bytes(total_bytes, xml.len() + rels.len(), limits)?;
        let doc = parse_xml_safe(&path, &xml, limits)?;
        let links = parse_rels(&rels, limits)?;
        let Some(book) = doc.descendants().find(|n| n.has_tag_name("externalBook")) else {
            break;
        };
        let Some(source) = attr_any_ns(book, "id")
            .and_then(|id| links.get(id))
            .filter(|r| r.rel_type.ends_with("/externalLinkPath"))
        else {
            break;
        };
        let sheets = book
            .descendants()
            .filter(|n| n.has_tag_name("sheetName"))
            .map(|n| from_file(n.attribute("val").unwrap_or_default()).into_owned())
            .collect();
        let mut cells = HashMap::new();
        for data in book.descendants().filter(|n| n.has_tag_name("sheetData")) {
            let Some(id) = data
                .attribute("sheetId")
                .and_then(|s| s.parse::<usize>().ok())
            else {
                continue;
            };
            for cell in data.descendants().filter(|n| n.has_tag_name("cell")) {
                let Some((r, c)) = cell.attribute("r").and_then(parse_cell_ref) else {
                    continue;
                };
                let text = cell
                    .children()
                    .find(|n| n.has_tag_name("v"))
                    .and_then(|n| n.text());
                let value = match text {
                    None => CellValue::Empty,
                    Some(t) => {
                        match crate::external::value(cell.attribute("t").unwrap_or("n"), t) {
                            Some(v) => v,
                            None => continue,
                        }
                    }
                };
                account_bytes(total_bytes, 96, limits)?;
                cells.insert((id, r, c), value);
            }
        }
        found.push(Arc::new(crate::external::Link {
            path,
            rels_path,
            xml,
            rels,
            target: source.target.clone(),
            sheets,
            cells,
        }));
    }
    Ok(found)
}

fn no_workbook() -> JadawelError {
    JadawelError::MalformedArchive("missing xl/workbook.xml".into())
}

fn no_sheets() -> JadawelError {
    JadawelError::MalformedContent("workbook contains no worksheets".into())
}

fn too_many_sheets(limits: &SecurityLimits) -> JadawelError {
    JadawelError::SecurityLimit(format!(
        "worksheet count exceeds limit {}",
        limits.max_sheets
    ))
}

/// The part of a sheet in the list of the workbook, which has `before` sheets in front of it.
/// There is none if the sheet is in another file.
fn sheet_part(
    zip: &SafeZip,
    wb_rels: &HashMap<String, RelEntry>,
    node: Node<'_, '_>,
    before: usize,
) -> Result<Option<String>> {
    let rid = attr_any_ns(node, "id").unwrap_or("");
    let Some(rel) = wb_rels.get(rid) else {
        return Ok(Some(format!("xl/worksheets/sheet{}.xml", before + 1)));
    };
    if rel.external {
        let name = node.attribute("name").unwrap_or("Sheet");
        warn!(
            sheet_name_len = name.chars().count(),
            "skipping external worksheet target"
        );
        return Ok(None);
    }
    let target = resolve_ooxml_target("xl", &rel.target)?;
    // The name that the part has.
    let decoded = crate::security::percent_decoded(&target)
        .filter(|name| !zip.has_exactly(&target) && zip.contains(name));
    Ok(Some(decoded.unwrap_or(target)))
}

/// What `xl/workbook.xml` says about the sheets.
pub(crate) struct Book {
    /// The parts of all sheets that the reader opens, in the order of the workbook.
    pub sheets: Vec<String>,
    pub date_1904: bool,
}

/// Read only the list of the sheets, and count what is stored of other workbooks.
pub(crate) fn read_book(
    zip: &mut SafeZip,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<Book> {
    let wb_rels = match zip.read_utf8("xl/_rels/workbook.xml.rels")? {
        Some(xml) => parse_rels(&xml, limits)?,
        None => HashMap::new(),
    };
    let xml = zip.read_utf8("xl/workbook.xml")?.ok_or_else(no_workbook)?;
    let doc = parse_xml_safe("xl/workbook.xml", &xml, limits)?;
    read_links(zip, doc.root_element(), &wb_rels, total_bytes, limits)?;
    let date_1904 = doc
        .descendants()
        .any(|n| n.tag_name().name() == "workbookPr" && is_xml_true(n.attribute("date1904")));
    let mut parts = Vec::new();
    for node in doc.descendants().filter(|n| n.tag_name().name() == "sheet") {
        if let Some(part) = sheet_part(zip, &wb_rels, node, parts.len())? {
            parts.push(part);
        }
        if parts.len() > limits.max_sheets {
            return Err(too_many_sheets(limits));
        }
    }
    if parts.is_empty() {
        return Err(no_sheets());
    }
    Ok(Book {
        sheets: parts,
        date_1904,
    })
}

/// Hidden runs that are kept of a sheet whose missing rows are hidden.
const MAX_HIDDEN_RUNS: usize = 1_000;

/// Note the parts that nothing in the workbook holds.
fn note_unkept_parts(
    zip: &mut SafeZip,
    wb: &mut Workbook,
    mut held: HashSet<String>,
    preserved: &PreservedParts,
) {
    let own = [
        "xl/workbook.xml",
        "xl/styles.xml",
        "xl/sharedstrings.xml",
        "xl/featurepropertybag/featurepropertybag.xml",
        "docprops/core.xml",
        "docprops/app.xml",
        "docprops/custom.xml",
    ];
    held.extend(own.map(str::to_owned));
    held.extend(crate::keep::own_parts(zip));
    let mut hold = |path: &str| {
        held.insert(path.trim_start_matches('/').to_ascii_lowercase());
    };
    if wb.theme_xml.is_some() {
        hold(crate::styles::THEME);
    }
    preserved.drawings.keys().for_each(|path| hold(path));
    for link in &wb.links {
        hold(&link.path);
        hold(&link.rels_path);
    }
    for sheet in &wb.sheets {
        sheet.chart_paths.iter().for_each(|path| hold(path));
        let drawing = sheet.drawing_parts.iter();
        drawing
            .flat_map(|d| d.files.keys())
            .for_each(|path| hold(path));
        let raw = sheet.tables.iter().filter_map(|t| t.raw_part.as_ref());
        let tables = raw.map(|t| (&t.part_path, &t.related_parts));
        let opaque = sheet.opaque_tables.iter();
        for (path, related) in tables.chain(opaque.map(|t| (&t.part_path, &t.related_parts))) {
            path.iter().for_each(|path| hold(path));
            related.iter().for_each(|(path, _)| hold(path));
        }
    }
    let mut names = zip.entry_names();
    names.extend(zip.ignored_active_parts.iter().cloned());
    names.retain(|name| !held.contains(&name.to_ascii_lowercase()));
    crate::losses::parts(wb, names.iter().map(String::as_str));
    wb.own_functions = crate::keep::own_functions(wb, &names);
}

/// Repairs duplicate/zero table IDs or duplicate/empty table names across sheets
/// in damaged workbooks while leaving valid tables untouched.
fn normalize_parsed_tables(wb: &mut Workbook) {
    let dxf_count = wb.dxf_styles.len();
    let mut used_ids: HashSet<u32> = HashSet::new();
    // A defined name can shadow a bare reference without making Table[Column] ambiguous.
    let mut used_names: HashSet<String> = HashSet::new();
    let mut next_id: u32 = 1;
    let mut next_name_idx: u32 = 1;

    for sheet in &mut wb.sheets {
        for table in &mut sheet.tables {
            if table.strip_invalid_dxf_ids(dxf_count) {
                table.dirty = true;
            }
            if table.id == 0 || !used_ids.insert(table.id) {
                while used_ids.contains(&next_id) {
                    next_id = next_id.saturating_add(1);
                }
                table.id = next_id;
                used_ids.insert(next_id);
                next_id = next_id.saturating_add(1);
                table.dirty = true;
            }
            let primary = if !table.display_name.trim().is_empty() {
                table.display_name.trim().to_string()
            } else {
                table.name.trim().to_string()
            };
            let valid_unique = !primary.is_empty()
                && crate::table::validate_table_name(&primary).is_ok()
                && !used_names.contains(&primary.to_lowercase());
            if valid_unique {
                let lower = primary.to_lowercase();
                used_names.insert(lower);
                if table.name.trim().is_empty() {
                    table.name = primary.clone();
                    table.dirty = true;
                }
                if table.display_name.trim().is_empty() {
                    table.display_name = primary;
                    table.dirty = true;
                }
            } else {
                let candidate = loop {
                    let c = format!("Table{next_name_idx}");
                    next_name_idx = next_name_idx.saturating_add(1);
                    if !used_names.contains(&c.to_lowercase()) {
                        break c;
                    }
                };
                used_names.insert(candidate.to_lowercase());
                table.name = candidate.clone();
                table.display_name = candidate;
                table.dirty = true;
            }
        }
    }
}

pub(crate) fn too_many_cells(limits: &SecurityLimits) -> JadawelError {
    JadawelError::SecurityLimit(format!(
        "workbook exceeds materialized cell cap {}",
        limits.max_materialized_cells
    ))
}

pub(crate) fn too_many_strings(limits: &SecurityLimits) -> JadawelError {
    JadawelError::SecurityLimit(format!(
        "sharedStrings count exceeds limit {}",
        limits.max_shared_strings
    ))
}

pub(crate) fn account_bytes(
    total_bytes: &mut usize,
    add: usize,
    limits: &SecurityLimits,
) -> Result<()> {
    *total_bytes = total_bytes.saturating_add(add);
    if *total_bytes > limits.max_materialized_bytes {
        return Err(JadawelError::SecurityLimit(format!(
            "materialized text/metadata bytes {} exceeds limit {}",
            *total_bytes, limits.max_materialized_bytes
        )));
    }
    Ok(())
}

/// Count bytes that the workbook can do without. False if they do not fit.
/// They are counted apart from the text that a workbook needs.
fn account_optional(total_bytes: &mut usize, add: usize, limits: &SecurityLimits) -> bool {
    let total = total_bytes.saturating_add(add);
    let fits = total <= limits.max_materialized_bytes;
    if fits {
        *total_bytes = total;
    }
    fits
}

fn query_destinations(
    zip: &mut SafeZip,
    path: &str,
    rels: &HashMap<String, RelEntry>,
    sheet: &Sheet,
    book: &mut Workbook,
    limits: &SecurityLimits,
) {
    if book.connections.is_empty() {
        return;
    }
    let mut note = |xml: &str, table: Option<&Table>| {
        let doc = parse_xml_safe("queryTable", xml, limits).ok()?;
        let root = doc.root_element();
        let id = root.attribute("connectionId")?.parse::<u32>().ok()?;
        let entry = book.connections.get_mut(&id)?;
        let name = root.attribute("name").unwrap_or_default();
        let (target, rows) = if let Some(t) = table {
            (
                t.name.clone(),
                Some(
                    t.data_row_bounds()
                        .map_or(0, |(start, end)| end - start + 1),
                ),
            )
        } else if let Some(range) = sheet
            .local_names
            .get(name)
            .and_then(|expr| expr.rsplit('!').next())
            .and_then(parse_range_ref)
        {
            let a = crate::model::format_cell_ref(range.start_row, range.start_col);
            let b = crate::model::format_cell_ref(range.end_row, range.end_col);
            (format!("{a}:{b}"), Some(range.end_row - range.start_row))
        } else {
            (name.into(), None)
        };
        entry.destinations.push((sheet.name.clone(), target, rows));
        Some(())
    };
    let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    for rel in rels
        .values()
        .filter(|r| !r.external && r.rel_type.ends_with("/queryTable"))
    {
        if let Ok(part) = resolve_ooxml_target(dir, &rel.target) {
            if let Ok(Some(xml)) = zip.read_utf8(&part) {
                note(&xml, None);
            }
        }
    }
    for table in &sheet.tables {
        if let Some(raw) = &table.raw_part {
            for (path, bytes) in &raw.related_parts {
                if path.to_ascii_lowercase().starts_with("xl/querytables/") {
                    if let Ok(xml) = std::str::from_utf8(bytes) {
                        note(xml, Some(table));
                    }
                }
            }
        }
    }
}

pub(crate) fn load_part_rels(
    zip: &mut SafeZip,
    part_path: &str,
    limits: &SecurityLimits,
) -> Result<HashMap<String, RelEntry>> {
    let (dir, file) = match part_path.rsplit_once('/') {
        Some((d, f)) => (d, f),
        None => ("", part_path),
    };
    let rels_path = if dir.is_empty() {
        format!("_rels/{file}.rels")
    } else {
        format!("{dir}/_rels/{file}.rels")
    };
    if let Some(xml) = zip.read_utf8(&rels_path)? {
        parse_rels(&xml, limits)
    } else {
        Ok(HashMap::new())
    }
}

fn parse_rels(xml: &str, limits: &SecurityLimits) -> Result<HashMap<String, RelEntry>> {
    let doc = parse_xml_safe("rels", xml, limits)?;
    let mut map = HashMap::new();
    for node in doc.descendants() {
        if node.tag_name().name() == "Relationship" {
            if let (Some(id), Some(target)) = (node.attribute("Id"), node.attribute("Target")) {
                let rel_type = node.attribute("Type").unwrap_or("").to_string();
                let external = node
                    .attribute("TargetMode")
                    .map(|m| m.eq_ignore_ascii_case("External"))
                    .unwrap_or(false);
                map.insert(
                    id.to_string(),
                    RelEntry {
                        target: target.to_string(),
                        rel_type,
                        external,
                    },
                );
            }
        }
    }
    Ok(map)
}

fn parse_theme_colors(xml: &str, limits: &SecurityLimits) -> Result<Vec<Color>> {
    let doc = parse_xml_safe("xl/theme/theme1.xml", xml, limits)?;
    let order = [
        "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5",
        "accent6", "hlink", "folHlink",
    ];
    let mut found: HashMap<&str, Color> = HashMap::new();
    for node in doc.descendants() {
        if node.tag_name().name() == "clrScheme" {
            for child in node.children().filter(|n| n.is_element()) {
                let tag = child.tag_name().name();
                if let Some(color_el) = child.children().find(|n| n.is_element()) {
                    let hex = color_el
                        .attribute("lastClr")
                        .or_else(|| color_el.attribute("val"));
                    if let Some(c) = hex.and_then(Color::from_hex) {
                        found.insert(tag, c);
                    }
                }
            }
            break;
        }
    }
    let defaults = crate::model::default_theme_colors();
    let mut out = Vec::with_capacity(order.len());
    for (idx, key) in order.iter().enumerate() {
        out.push(found.get(key).copied().unwrap_or(defaults[idx]));
    }
    Ok(out)
}

fn parse_shared_strings(
    pieces: &Pieces<'_>,
    readings: &mut crate::keep::Readings,
    theme_colors: &[Color],
    indexed_colors: &[Color],
    lost_content: &mut CellContent,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<Vec<CellValue>> {
    let doc = pieces.document()?;
    let mut list = Vec::new();
    pieces.each(doc.root_element(), &mut |node| {
        if node.tag_name().name() != "si" {
            return Ok(());
        }
        lost_content.string(list.len(), node);
        if list.len() >= limits.max_shared_strings {
            return Err(too_many_strings(limits));
        }
        let val = parse_si_or_is(
            node,
            readings,
            theme_colors,
            indexed_colors,
            total_bytes,
            limits,
        )?;
        list.push(val);
        Ok(())
    })?;
    Ok(list)
}

pub(crate) fn parse_si_or_is(
    node: Node<'_, '_>,
    readings: &mut crate::keep::Readings,
    theme_colors: &[Color],
    indexed_colors: &[Color],
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<CellValue> {
    let mut runs = Vec::new();
    let mut plain = String::new();
    let mut has_runs = false;

    for child in node.children().filter(|n| n.is_element()) {
        match child.tag_name().name() {
            "t" => {
                if let Some(t) = child.text() {
                    account_bytes(total_bytes, t.len(), limits)?;
                    plain.push_str(&from_file(t));
                }
            }
            "r" => {
                has_runs = true;
                let mut font = None;
                let mut text = String::new();
                for rchild in child.children().filter(|n| n.is_element()) {
                    match rchild.tag_name().name() {
                        "rPr" => {
                            font = Some(parse_font_node(
                                rchild,
                                theme_colors,
                                indexed_colors,
                                total_bytes,
                                limits,
                            )?);
                        }
                        "t" => {
                            if let Some(t) = rchild.text() {
                                account_bytes(total_bytes, t.len(), limits)?;
                                text.push_str(&from_file(t));
                            }
                        }
                        _ => {}
                    }
                }
                runs.push(RichTextRun {
                    text: Arc::from(text),
                    font,
                });
            }
            _ => {}
        }
    }

    let value = if !has_runs {
        CellValue::Text(Arc::from(plain))
    } else if runs.len() == 1 && runs[0].font.is_none() {
        CellValue::Text(runs.remove(0).text)
    } else {
        CellValue::RichText(Arc::from(runs))
    };
    if node.children().any(|n| n.has_tag_name("rPh")) {
        if let Some(text) = phonetic_text(node, &value.to_plain_string()) {
            account_bytes(total_bytes, text.len(), limits)?;
            readings.insert(&value, text);
        }
    }
    Ok(value)
}

// SpreadsheetML uses UTF-16 offsets. Walk the base string once, retaining
// uncovered characters and ignoring malformed or overlapping annotations.
fn phonetic_text(node: Node<'_, '_>, base: &str) -> Option<String> {
    let mut text = String::new();
    let mut chars = base.chars();
    let mut pos = 0usize;
    for guide in node.children().filter(|n| n.has_tag_name("rPh")) {
        let start = guide.attribute("sb")?.parse::<usize>().ok()?;
        let end = guide.attribute("eb")?.parse::<usize>().ok()?;
        if start < pos || start >= end {
            return None;
        }
        while pos < end {
            let c = chars.next()?;
            let before = pos;
            pos += c.len_utf16();
            if pos > end || (before < start && pos > start) {
                return None;
            }
            if before < start {
                text.push(c);
            }
        }
        let reading = guide.children().find(|n| n.has_tag_name("t"))?.text()?;
        text.push_str(&from_file(reading));
    }
    text.extend(chars);
    Some(text)
}

pub(crate) fn parse_styles(
    xml: &str,
    boxes: &std::collections::HashSet<usize>,
    wb: &mut Workbook,
    lost_content: &mut CellContent,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<()> {
    let doc = parse_xml_safe("xl/styles.xml", xml, limits)?;
    let root = doc.root_element();
    let mut ink_links = Vec::new();
    let mut fill_links = Vec::new();

    // Parse optional custom workbook indexed color palette first so fonts/fills/borders can resolve it.
    if let Some(colors_node) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "colors")
    {
        if let Some(idx_colors) = colors_node
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "indexedColors")
        {
            let mut custom = Vec::new();
            for rgb_node in idx_colors
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == "rgbColor")
            {
                if let Some(c) = rgb_node.attribute("rgb").and_then(Color::from_hex) {
                    custom.push(c);
                }
            }
            if !custom.is_empty() {
                wb.indexed_colors = custom;
            }
        }
    }

    let mut fonts: Vec<FontStyle> = Vec::new();
    let mut fills: Vec<FillStyle> = Vec::new();
    let mut borders: Vec<Borders> = Vec::new();

    for section in root.children().filter(|n| n.is_element()) {
        match section.tag_name().name() {
            "numFmts" => {
                for nf in section
                    .children()
                    .filter(|n| n.tag_name().name() == "numFmt")
                {
                    if let (Some(id_s), Some(code)) =
                        (nf.attribute("numFmtId"), nf.attribute("formatCode"))
                    {
                        if let Ok(id) = id_s.parse::<u32>() {
                            account_bytes(total_bytes, code.len(), limits)?;
                            wb.number_formats.insert(id, Arc::from(code));
                        }
                    }
                }
            }
            "fonts" => {
                for f in section.children().filter(|n| n.tag_name().name() == "font") {
                    ink_links
                        .push(crate::keep::child(f, "color").and_then(crate::styles::Link::read));
                    fonts.push(parse_font_node(
                        f,
                        &wb.theme_colors,
                        &wb.indexed_colors,
                        total_bytes,
                        limits,
                    )?);
                }
            }
            "fills" => {
                for fill in section.children().filter(|n| n.tag_name().name() == "fill") {
                    fill_links.push(
                        crate::keep::child(fill, "patternFill")
                            .filter(|n| n.attribute("patternType") == Some("solid"))
                            .and_then(|n| crate::keep::child(n, "fgColor"))
                            .and_then(crate::styles::Link::read),
                    );
                    fills.push(parse_fill_node(
                        fill,
                        &wb.theme_colors,
                        &wb.indexed_colors,
                        false,
                    ));
                }
            }
            "borders" => {
                for b in section
                    .children()
                    .filter(|n| n.tag_name().name() == "border")
                {
                    borders.push(parse_border_node(b, &wb.theme_colors, &wb.indexed_colors));
                }
            }
            "dxfs" => {
                for dxf in section.children().filter(|n| n.tag_name().name() == "dxf") {
                    if wb.dxf_styles.len() >= limits.max_dxf_records {
                        return Err(JadawelError::SecurityLimit(format!(
                            "dxf record count exceeds limit {}",
                            limits.max_dxf_records
                        )));
                    }
                    let (style, dxf_style) = read_dxf(
                        dxf,
                        &wb.theme_colors,
                        &wb.indexed_colors,
                        total_bytes,
                        limits,
                    )?;
                    wb.dxfs.push(style);
                    wb.dxf_styles.push(dxf_style);
                }
            }
            _ => {}
        }
    }

    // Parse `<tableStyles>` after `<dxfs>` so `dxfId` lookups work regardless of section order.
    if let Some(ts_section) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "tableStyles")
    {
        if let Some(def_name) = ts_section
            .attribute("defaultTableStyle")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            account_bytes(total_bytes, def_name.len(), limits)?;
            wb.default_table_style = Some(def_name.to_string());
        }
        for ts_node in ts_section
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "tableStyle")
        {
            if wb.custom_table_styles.len() >= limits.max_custom_table_styles {
                return Err(JadawelError::SecurityLimit(format!(
                    "custom tableStyle count exceeds limit {}",
                    limits.max_custom_table_styles
                )));
            }
            let Some(name) = ts_node
                .attribute("name")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            account_bytes(total_bytes, name.len(), limits)?;
            let pivot = ts_node
                .attribute("pivot")
                .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
                .unwrap_or(true);
            let table = ts_node
                .attribute("table")
                .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
                .unwrap_or(true);

            let mut elements = Vec::new();
            for el_node in ts_node
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == "tableStyleElement")
            {
                if elements.len() >= MAX_TABLE_STYLE_ELEMENTS {
                    break;
                }
                let Some(kind) = el_node
                    .attribute("type")
                    .and_then(TableStyleElementType::from_ooxml)
                else {
                    continue;
                };
                let size = el_node
                    .attribute("size")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(1)
                    .clamp(1, 9);
                let dxf_id = el_node
                    .attribute("dxfId")
                    .and_then(|s| s.parse::<usize>().ok());
                let style = match dxf_id {
                    Some(id) => match wb.dxf_styles.get(id) {
                        Some(d) => d.clone(),
                        None => {
                            warn!(
                                dxf_id = id,
                                "tableStyleElement references out-of-range dxfId"
                            );
                            continue;
                        }
                    },
                    None => DxfStyle::default(),
                };
                elements.push(TableStyleElement {
                    element_type: kind,
                    size,
                    style,
                    dxf_id,
                });
            }
            wb.custom_table_styles.push(TableStyleDef {
                name: name.to_string(),
                pivot,
                table,
                elements,
            });
        }
    }

    if let Some(cell_xfs) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "cellXfs")
    {
        let protection = |xf: Node<'_, '_>| {
            xf.children()
                .find(|n| n.has_tag_name("protection"))
                .map(|p| {
                    (
                        matches!(p.attribute("locked"), Some("0" | "false" | "FALSE")),
                        is_xml_true(p.attribute("hidden")),
                    )
                })
        };
        let named: Vec<_> = root
            .children()
            .find(|n| n.has_tag_name("cellStyleXfs"))
            .into_iter()
            .flat_map(|n| n.children())
            .filter(|n| n.has_tag_name("xf"))
            .map(|n| protection(n).unwrap_or_default())
            .collect();
        let parse_xf = |xf: Node<'_, '_>| {
            let num_fmt_id = xf
                .attribute("numFmtId")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            let font_id = xf
                .attribute("fontId")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            let fill_id = xf
                .attribute("fillId")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            let border_id = xf
                .attribute("borderId")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);

            let alignment = xf
                .children()
                .find(|n| n.tag_name().name() == "alignment")
                .map(parse_alignment_node)
                .unwrap_or_default();

            let inherited = xf
                .attribute("xfId")
                .and_then(|v| v.parse::<usize>().ok())
                .and_then(|id| named.get(id))
                .copied()
                .unwrap_or_default();
            let (unlocked, hidden_formula) = if matches!(
                xf.attribute("applyProtection"),
                Some("0" | "false" | "FALSE")
            ) {
                inherited
            } else {
                protection(xf).unwrap_or(inherited)
            };
            let quote_prefix = matches!(xf.attribute("quotePrefix"), Some("1") | Some("true"));

            // FontStyle::clone and Arc<str>::clone are O(1) refcount bumps (zero amplification).
            CellStyle {
                format_source: Default::default(),
                named: None,
                theme_fill: fill_links.get(fill_id).copied().flatten(),
                theme_ink: ink_links.get(font_id).copied().flatten(),
                font: fonts.get(font_id).cloned().unwrap_or_default(),
                fill: fills.get(fill_id).cloned().unwrap_or_default(),
                borders: borders.get(border_id).copied().unwrap_or_default(),
                alignment,
                num_fmt_id,
                num_fmt_code: wb.number_formats.get(&num_fmt_id).cloned(),
                checkbox: xf.descendants().any(|n| {
                    n.has_tag_name((crate::controls::NS, "xfComplement"))
                        && n.attribute("i")
                            .and_then(|v| v.parse::<usize>().ok())
                            .is_some_and(|i| boxes.contains(&i))
                }),
                quote_prefix,
                unlocked,
                hidden_formula,
                origin: Default::default(),
            }
        };
        let definitions: Vec<_> = crate::keep::child(root, "cellStyleXfs")
            .into_iter()
            .flat_map(crate::keep::elements)
            .filter(|n| n.has_tag_name("xf"))
            .collect();
        let mut names = HashMap::new();
        for n in crate::keep::child(root, "cellStyles")
            .into_iter()
            .flat_map(crate::keep::elements)
            .filter(|n| n.has_tag_name("cellStyle"))
        {
            let Some(id) = n.attribute("xfId").and_then(|s| s.parse::<usize>().ok()) else {
                continue;
            };
            let (Some(name), Some(st)) = (n.attribute("name"), definitions.get(id)) else {
                continue;
            };
            account_bytes(
                total_bytes,
                name.len()
                    .saturating_add(std::mem::size_of::<crate::styles::Named>()),
                limits,
            )?;
            let name: Arc<str> = name.into();
            names.insert(id, name.clone());
            wb.named_styles.push(crate::styles::Named {
                name,
                builtin: n.attribute("builtinId").and_then(|s| s.parse().ok()),
                style: parse_xf(*st),
            });
        }
        let mut parsed_styles = Vec::new();
        for xf in cell_xfs.children().filter(|n| n.has_tag_name("xf")) {
            let mut style = parse_xf(xf);
            style.named = xf
                .attribute("xfId")
                .and_then(|s| s.parse::<usize>().ok())
                .and_then(|id| names.get(&id).cloned());
            parsed_styles.push(style);
        }
        if !parsed_styles.is_empty() {
            trace!(
                formats = parsed_styles.len(),
                fills = fills.len(),
                borders = borders.len(),
                fonts = fonts.len(),
                "parsed cell formats"
            );
            wb.styles = parsed_styles;
        }
    }
    wb.unkept.styles(root, lost_content, wb.named_styles.len());

    Ok(())
}

/// The named views of one sheet alone.
fn read_named_views(
    zip: &mut SafeZip,
    path: &str,
    rels: &HashMap<String, RelEntry>,
    sheet: &mut Sheet,
    limits: &SecurityLimits,
) {
    let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    let own = rels
        .values()
        .filter(|rel| !rel.external && rel.rel_type.ends_with("/namedSheetView"));
    for rel in own {
        sheet.had_views = true;
        let part = resolve_ooxml_target(dir, &rel.target).ok();
        let xml = part.and_then(|part| zip.read_utf8(&part).ok()?);
        let doc = xml
            .as_deref()
            .and_then(|xml| parse_xml_safe("namedSheetViews", xml, limits).ok());
        let Some(doc) = doc else {
            sheet.unkept.insert(crate::losses::LossKind::CustomViews);
            sheet.lost_views = true;
            continue;
        };
        let kept = sheet.read_named_views(doc.root_element());
        debug!(
            sheet_views = sheet.named_views().len(),
            kept, "read the named views of a sheet"
        );
    }
}

/// A format that only says some things, such as the look of a rule.
pub(crate) fn read_dxf(
    dxf: Node<'_, '_>,
    theme_colors: &[Color],
    indexed_colors: &[Color],
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<(CellStyle, DxfStyle)> {
    let mut style = CellStyle::default();
    let mut dxf_style = DxfStyle::default();
    for ch in dxf.children().filter(|n| n.is_element()) {
        match ch.tag_name().name() {
            "font" => {
                let (font, dxf_font) =
                    parse_dxf_font_node(ch, theme_colors, indexed_colors, total_bytes, limits)?;
                style.font = font;
                dxf_style.font_family = dxf_font.font_family;
                dxf_style.font_size_pt = dxf_font.font_size_pt;
                dxf_style.bold = dxf_font.bold;
                dxf_style.italic = dxf_font.italic;
                dxf_style.underline = dxf_font.underline;
                dxf_style.strikethrough = dxf_font.strikethrough;
                dxf_style.text_color = dxf_font.text_color;
                dxf_style.theme_text = dxf_font.theme_text;
            }
            "fill" => {
                style.fill = parse_fill_node(ch, theme_colors, indexed_colors, true);
                dxf_style.fill_color = style.fill.background;
                dxf_style.front_color = front_color(ch, theme_colors, indexed_colors)
                    .filter(|front| Some(*front) != dxf_style.fill_color);
                dxf_style.has_other_fill = style.fill.has_other_fill;
            }
            "border" => {
                let (b, tb) = parse_dxf_border_node(ch, theme_colors, indexed_colors);
                style.borders = b;
                dxf_style.borders = tb;
            }
            "alignment" => {
                style.alignment = parse_alignment_node(ch);
            }
            "numFmt" => {
                if let Some(id_s) = ch.attribute("numFmtId") {
                    if let Ok(id) = id_s.parse::<u32>() {
                        style.num_fmt_id = id;
                        dxf_style.num_fmt_id = Some(id);
                    }
                }
                if let Some(code) = ch.attribute("formatCode") {
                    account_bytes(total_bytes, code.len(), limits)?;
                    let arc: Arc<str> = Arc::from(code);
                    style.num_fmt_code = Some(Arc::clone(&arc));
                    dxf_style.num_fmt_code = Some(arc);
                }
            }
            _ => {}
        }
    }
    Ok((style, dxf_style))
}

/// The first color of a fill that says that it is plain.
fn front_color(
    fill: Node<'_, '_>,
    theme_colors: &[Color],
    indexed_colors: &[Color],
) -> Option<Color> {
    let mut parts = fill.children();
    let pattern = parts.find(|n| n.tag_name().name() == "patternFill")?;
    if pattern.attribute("patternType") != Some("solid") {
        return None;
    }
    let mut colors = pattern.children();
    let color = colors.find(|n| n.tag_name().name() == "fgColor")?;
    parse_color_node(color, theme_colors, indexed_colors)
}

fn parse_dxf_font_node(
    node: Node<'_, '_>,
    theme_colors: &[Color],
    indexed_colors: &[Color],
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<(FontStyle, DxfStyle)> {
    let mut f = FontStyle::default();
    let mut d = DxfStyle::default();
    for ch in node.children().filter(|n| n.is_element()) {
        match ch.tag_name().name() {
            "name" | "rFont" => {
                if let Some(v) = ch.attribute("val") {
                    account_bytes(total_bytes, v.len(), limits)?;
                    let arc: Arc<str> = Arc::from(v);
                    f.family = Arc::clone(&arc);
                    d.font_family = Some(arc);
                }
            }
            "sz" => {
                if let Some(v) = ch.attribute("val").and_then(|s| s.parse::<f32>().ok()) {
                    let clamped = v.clamp(
                        crate::model::MIN_FONT_SIZE_PT,
                        crate::model::MAX_FONT_SIZE_PT,
                    );
                    f.size_pt = clamped;
                    d.font_size_pt = Some(clamped);
                }
            }
            "b" => {
                let val = ch
                    .attribute("val")
                    .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
                    .unwrap_or(true);
                f.bold = val;
                d.bold = Some(val);
            }
            "i" => {
                let val = ch
                    .attribute("val")
                    .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
                    .unwrap_or(true);
                f.italic = val;
                d.italic = Some(val);
            }
            "u" => {
                let val = ch.attribute("val").map(|v| v != "none").unwrap_or(true);
                f.underline = val;
                d.underline = Some(val);
            }
            "strike" => {
                let val = ch
                    .attribute("val")
                    .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
                    .unwrap_or(true);
                f.strikethrough = val;
                d.strikethrough = Some(val);
            }
            "color" => {
                let col = parse_color_node(ch, theme_colors, indexed_colors);
                f.color = col;
                f.theme_text = is_theme_text(ch);
                d.theme_text = f.theme_text;
                if col.is_some() {
                    d.text_color = col;
                }
            }
            _ => {}
        }
    }
    Ok((f, d))
}

fn parse_dxf_border_node(
    node: Node<'_, '_>,
    theme_colors: &[Color],
    indexed_colors: &[Color],
) -> (Borders, TableBorders) {
    let mut b = Borders::default();
    let mut tb = TableBorders::default();
    for ch in node.children().filter(|n| n.is_element()) {
        let edge = BorderEdge {
            style: parse_border_style(ch.attribute("style")),
            color: ch
                .children()
                .find(|n| n.tag_name().name() == "color")
                .and_then(|c| parse_color_node(c, theme_colors, indexed_colors)),
        };
        let has_spec = ch.attribute("style").is_some() || edge.color.is_some();
        match ch.tag_name().name() {
            "left" | "start" => {
                b.left = edge;
                if has_spec {
                    tb.left = Some(edge);
                }
            }
            "right" | "end" => {
                b.right = edge;
                if has_spec {
                    tb.right = Some(edge);
                }
            }
            "top" => {
                b.top = edge;
                if has_spec {
                    tb.top = Some(edge);
                }
            }
            "bottom" => {
                b.bottom = edge;
                if has_spec {
                    tb.bottom = Some(edge);
                }
            }
            "horizontal" if has_spec => {
                tb.inside_h = Some(edge);
            }
            "vertical" if has_spec => {
                tb.inside_v = Some(edge);
            }
            _ => {}
        }
    }
    (b, tb)
}

fn parse_font_node(
    node: Node<'_, '_>,
    theme_colors: &[Color],
    indexed_colors: &[Color],
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<FontStyle> {
    let mut f = FontStyle::default();
    for ch in node.children().filter(|n| n.is_element()) {
        match ch.tag_name().name() {
            "name" | "rFont" => {
                if let Some(v) = ch.attribute("val") {
                    account_bytes(total_bytes, v.len(), limits)?;
                    f.family = Arc::from(v);
                }
            }
            "sz" => {
                if let Some(v) = ch.attribute("val").and_then(|s| s.parse::<f32>().ok()) {
                    f.size_pt = v.clamp(
                        crate::model::MIN_FONT_SIZE_PT,
                        crate::model::MAX_FONT_SIZE_PT,
                    );
                }
            }
            "b" => {
                f.bold = ch
                    .attribute("val")
                    .map(|v| v != "0" && v != "false")
                    .unwrap_or(true)
            }
            "i" => {
                f.italic = ch
                    .attribute("val")
                    .map(|v| v != "0" && v != "false")
                    .unwrap_or(true)
            }
            "u" => {
                f.underline = ch.attribute("val") != Some("none");
                f.effects.underline = match ch.attribute("val") {
                    Some("double") => Underline::Double,
                    Some("singleAccounting") => Underline::SingleAccounting,
                    Some("doubleAccounting") => Underline::DoubleAccounting,
                    _ => Underline::Single,
                };
            }
            "vertAlign" => {
                f.effects.position = match ch.attribute("val") {
                    Some("superscript") => ScriptPosition::Superscript,
                    Some("subscript") => ScriptPosition::Subscript,
                    _ => ScriptPosition::Baseline,
                }
            }
            "outline" => f.effects.outline = is_xml_true(ch.attribute("val").or(Some("1"))),
            "shadow" => f.effects.shadow = is_xml_true(ch.attribute("val").or(Some("1"))),
            "condense" => f.effects.condense = is_xml_true(ch.attribute("val").or(Some("1"))),
            "extend" => f.effects.extend = is_xml_true(ch.attribute("val").or(Some("1"))),
            "family" => f.effects.family_class = ch.attribute("val").and_then(|v| v.parse().ok()),
            "charset" => f.effects.charset = ch.attribute("val").and_then(|v| v.parse().ok()),
            "scheme" => {
                f.effects.scheme = ch
                    .attribute("val")
                    .filter(|v| matches!(*v, "major" | "minor" | "none"))
                    .map(Arc::from)
            }
            "strike" => {
                f.strikethrough = ch
                    .attribute("val")
                    .map(|v| v != "0" && v != "false")
                    .unwrap_or(true)
            }
            "color" => {
                f.color = parse_color_node(ch, theme_colors, indexed_colors);
                f.theme_text = is_theme_text(ch);
            }
            _ => {}
        }
    }
    Ok(f)
}

fn parse_fill_node(
    node: Node<'_, '_>,
    theme_colors: &[Color],
    indexed_colors: &[Color],
    is_dxf: bool,
) -> FillStyle {
    let mut fill = FillStyle {
        has_other_fill: node
            .children()
            .any(|n| n.tag_name().name() == "gradientFill"),
        ..FillStyle::default()
    };
    if let Some(pf) = node
        .children()
        .find(|n| n.tag_name().name() == "patternFill")
    {
        let ptype_attr = pf.attribute("patternType");
        let ptype = ptype_attr.unwrap_or(if is_dxf { "solid" } else { "none" });
        if ptype == "solid" {
            // In these formats Excel takes the second color for a plain fill.
            let names = match is_dxf {
                true => &["bgColor", "fgColor"][..],
                false => &["fgColor"],
            };
            fill.background = names.iter().find_map(|name| {
                let color = pf.children().find(|n| n.tag_name().name() == *name)?;
                parse_color_node(color, theme_colors, indexed_colors)
            });
            fill.has_other_fill |= !is_dxf && fill.background.is_none();
        } else if ptype != "none" {
            if let Some(bg) = pf.children().find(|n| n.tag_name().name() == "bgColor") {
                fill.background = parse_color_node(bg, theme_colors, indexed_colors);
            }
        }
        fill.has_other_fill |= !matches!(ptype, "solid" | "none");
    }
    if !is_dxf {
        if let Some(part) = node
            .children()
            .find(|n| matches!(n.tag_name().name(), "gradientFill" | "patternFill"))
        {
            let pattern = part.attribute("patternType");
            let simple = pattern == Some("solid")
                && part.children().filter(|c| c.is_element()).count() == 1
                && part.children().any(|c| {
                    c.has_tag_name("fgColor")
                        && c.attribute("rgb").is_some()
                        && c.attributes().len() == 1
                });
            if !simple && (pattern != Some("none") || part.children().any(|n| n.is_element())) {
                fill.imported = Some(Arc::new(import_fill(
                    part,
                    fill.background,
                    theme_colors,
                    indexed_colors,
                )));
            }
        }
    }
    fill
}

// Normalize prefixes and restrict nesting to the three levels of a SpreadsheetML fill.
// Keep colour references, tints and fractional coordinates at their original precision.
fn import_fill(
    part: Node<'_, '_>,
    background: Option<Color>,
    theme: &[Color],
    indexed: &[Color],
) -> ImportedFill {
    fn append(n: Node<'_, '_>, xml: &mut String, nodes: &mut usize) {
        *nodes += 1;
        let name = n.tag_name().name();
        xml.push('<');
        xml.push_str(name);
        for a in n.attributes().filter(|a| a.namespace().is_none()) {
            xml.push(' ');
            xml.push_str(a.name());
            xml.push_str("=\"");
            xml.push_str(&crate::table_xml::escape_xml_attr(a.value()));
            xml.push('"');
        }
        let mut empty = true;
        for ch in n.children().filter(|c| {
            matches!(
                (name, c.tag_name().name()),
                ("patternFill", "fgColor" | "bgColor")
                    | ("gradientFill", "stop")
                    | ("stop", "color")
            )
        }) {
            if empty {
                xml.push('>');
                empty = false;
            }
            append(ch, xml, nodes);
        }
        if empty {
            xml.push_str("/>");
        } else {
            xml.push_str("</");
            xml.push_str(name);
            xml.push('>');
        }
    }
    let mut xml = String::new();
    let mut nodes = 0;
    append(part, &mut xml, &mut nodes);
    let number = |n: Node<'_, '_>, name: &str| {
        n.attribute(name)
            .and_then(|s| s.parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or_default()
    };
    let color = |n| parse_color_node(n, theme, indexed);
    let mut stops: Vec<_> = part
        .children()
        .filter(|n| n.has_tag_name("stop"))
        .filter_map(|n| {
            Some((
                number(n, "position"),
                color(n.children().find(|c| c.has_tag_name("color"))?)?,
            ))
        })
        .collect();
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    ImportedFill {
        xml: xml.into(),
        nodes,
        background,
        pattern: part.attribute("patternType").map(Arc::from),
        foreground: part
            .children()
            .find(|c| c.has_tag_name("fgColor"))
            .and_then(color),
        stops,
        geometry: ["degree", "left", "right", "top", "bottom"].map(|key| number(part, key)),
        path: part.attribute("type") == Some("path"),
    }
}

fn parse_border_node(
    node: Node<'_, '_>,
    theme_colors: &[Color],
    indexed_colors: &[Color],
) -> Borders {
    let mut b = Borders {
        diagonal_up: is_xml_true(node.attribute("diagonalUp")),
        diagonal_down: is_xml_true(node.attribute("diagonalDown")),
        no_outline: matches!(node.attribute("outline"), Some("0" | "false")),
        ..Default::default()
    };
    for ch in node.children().filter(|n| n.is_element()) {
        let edge = BorderEdge {
            style: parse_border_style(ch.attribute("style")),
            color: ch
                .children()
                .find(|n| n.tag_name().name() == "color")
                .and_then(|c| parse_color_node(c, theme_colors, indexed_colors)),
        };
        match ch.tag_name().name() {
            "left" | "start" => b.left = edge,
            "right" | "end" => b.right = edge,
            "top" => b.top = edge,
            "bottom" => b.bottom = edge,
            "diagonal" => b.diagonal = edge,
            "vertical" => b.vertical = edge,
            "horizontal" => b.horizontal = edge,
            _ => {}
        }
    }
    b
}

fn parse_border_style(s: Option<&str>) -> BorderLineStyle {
    match s.unwrap_or("") {
        "hair" => BorderLineStyle::Hair,
        "thin" => BorderLineStyle::Thin,
        "medium" => BorderLineStyle::Medium,
        "thick" => BorderLineStyle::Thick,
        "mediumDashed" => BorderLineStyle::MediumDashed,
        "dashDot" => BorderLineStyle::DashDot,
        "dashDotDot" => BorderLineStyle::DashDotDot,
        "mediumDashDot" => BorderLineStyle::MediumDashDot,
        "mediumDashDotDot" => BorderLineStyle::MediumDashDotDot,
        "slantDashDot" => BorderLineStyle::SlantDashDot,
        "dashed" => BorderLineStyle::Dashed,
        "dotted" => BorderLineStyle::Dotted,
        "double" => BorderLineStyle::Double,
        _ => BorderLineStyle::None,
    }
}

fn parse_alignment_node(node: Node<'_, '_>) -> Alignment {
    let horizontal = match node.attribute("horizontal").unwrap_or("") {
        "left" => HorizontalAlign::Left,
        "centerContinuous" => HorizontalAlign::CenterContinuous,
        "center" => HorizontalAlign::Center,
        "right" => HorizontalAlign::Right,
        "distributed" => HorizontalAlign::Distributed,
        "justify" => HorizontalAlign::Justify,
        "fill" => HorizontalAlign::Fill,
        _ => HorizontalAlign::General,
    };
    let vertical = match node.attribute("vertical").unwrap_or("") {
        "top" => VerticalAlign::Top,
        "distributed" => VerticalAlign::Distributed,
        "justify" => VerticalAlign::Justify,
        "center" => VerticalAlign::Center,
        _ => VerticalAlign::Bottom,
    };
    let wrap_text = is_xml_true(node.attribute("wrapText"));
    let text_rotation = node
        .attribute("textRotation")
        .and_then(|s| s.parse::<i16>().ok())
        .map(|raw| {
            if (91..=180).contains(&raw) {
                -(raw - 90)
            } else {
                raw
            }
        })
        .unwrap_or(0);
    let reading_order = node
        .attribute("readingOrder")
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(0);
    let indent = node
        .attribute("indent")
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(0);

    Alignment {
        shrink_to_fit: is_xml_true(node.attribute("shrinkToFit")),
        justify_last_line: is_xml_true(node.attribute("justifyLastLine")),
        merge_cell: is_xml_true(node.attribute("mergeCell")),
        relative_indent: node
            .attribute("relativeIndent")
            .and_then(|v| v.parse().ok())
            .unwrap_or_default(),
        horizontal,
        vertical,
        wrap_text,
        text_rotation,
        reading_order,
        indent,
    }
}

fn is_theme_text(node: Node<'_, '_>) -> bool {
    node.attribute("rgb").is_none()
        && node.attribute("theme") == Some("1")
        && node
            .attribute("tint")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0)
            == 0.0
}

pub(crate) fn parse_color_node(
    node: Node<'_, '_>,
    theme_colors: &[Color],
    indexed_colors: &[Color],
) -> Option<Color> {
    let tint = node
        .attribute("tint")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);

    if let Some(rgb) = node.attribute("rgb") {
        let mut c = Color::from_hex(rgb)?;
        if tint.abs() > f64::EPSILON {
            c = c.with_tint(tint);
        }
        return Some(c);
    }
    if let Some(theme_idx) = node
        .attribute("theme")
        .and_then(|s| s.parse::<usize>().ok())
    {
        let mut c = *theme_colors.get(theme_idx)?;
        if tint.abs() > f64::EPSILON {
            c = c.with_tint(tint);
        }
        return Some(c);
    }
    if let Some(idx) = node
        .attribute("indexed")
        .and_then(|s| s.parse::<usize>().ok())
    {
        return indexed_colors.get(idx).copied();
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn parse_worksheet(
    zip: &mut SafeZip,
    name: &str,
    part_path: &str,
    pieces: &Pieces<'_>,
    rels: &HashMap<String, RelEntry>,
    shared_strings: &[CellValue],
    readings: &mut crate::keep::Readings,
    theme_colors: &[Color],
    indexed_colors: &[Color],
    date_1904: bool,
    total_cells: &mut usize,
    link_visits: &mut usize,
    total_bytes: &mut usize,
    lost_content: &CellContent,
    cell_pictures: &crate::picture::CellPictures,
    preserved: &mut PreservedParts,
    limits: &SecurityLimits,
) -> Result<Sheet> {
    let mut file = pieces.file();
    let mut rows = pieces.rows(&mut file)?;
    let doc = pieces.document()?;
    let root = doc.root_element();
    let mut sheet = Sheet::new(name);
    let mut kept = crate::keep::Kept::new(part_path, root, pieces);
    // Pivot tables are linked directly by the sheet, without a worksheet element.
    let base_dir = part_path.rsplit_once('/').map_or("", |(dir, _)| dir);
    let paths: BTreeSet<_> = rels
        .values()
        .filter(|rel| !rel.external && rel.rel_type.ends_with("/pivotTable"))
        .filter_map(|rel| resolve_ooxml_target(base_dir, &rel.target).ok())
        .collect();
    for path in paths {
        let Some(xml) = zip.read_utf8(&path)? else {
            continue;
        };
        let doc = parse_xml_safe(&path, &xml, limits)?;
        if let Some(location) = crate::keep::child(doc.root_element(), "location") {
            if let Some(area) = location.attribute("ref").and_then(parse_range_ref) {
                let protected = crate::keep::pivot_area(location, area);
                kept.pivots.push(protected);
                let root = doc.root_element();
                let summary = pivots::read(zip, &path, root, area, protected, limits, date_1904)?;
                if let Some(summary) = summary {
                    sheet
                        .summaries
                        .insert((area.start_row, area.start_col), summary);
                }
            }
        }
    }
    sheet.kept = Some(Arc::new(kept));
    let mut special = crate::keep::Special::new();
    sheet.has_comments = rels.values().any(|r| comments::kind(r).is_some());
    sheet.has_conditional_formats = root
        .descendants()
        .any(|n| n.has_tag_name("conditionalFormatting"));
    let mut shared_formulas: HashMap<u32, SharedFormulaDef> = HashMap::new();
    let mut zero_height = false;
    let mut shown_rows = BTreeSet::new();
    let mut data_tables = Vec::new();
    // Shared-formula followers that appeared before their anchor `<f t="shared" si="..."/>`.
    let mut pending_followers: Vec<(u32, u32, u32)> = Vec::new();
    let mut drawing_rids: Vec<String> = Vec::new();
    let mut table_part_rids: Vec<String> = Vec::new();
    // Cache hyperlink targets by r:id so duplicate hyperlinks share `Arc<str>`.
    let mut rel_target_arcs: HashMap<String, Arc<str>> = HashMap::new();

    for section in root.children().filter(|n| n.is_element()) {
        sheet.page_parts.read(section);
        if section.has_tag_name("extLst") {
            sheet.sparklines = crate::sparkline::read(section, theme_colors, indexed_colors);
        }
        match section.tag_name().name() {
            "sheetPr" => {
                if let Some(outline) = section
                    .children()
                    .find(|n| n.tag_name().name() == "outlinePr")
                {
                    sheet.excel_view.read_outline(outline);
                }
                if let Some(tc) = section
                    .children()
                    .find(|n| n.tag_name().name() == "tabColor")
                {
                    sheet.tab_color = parse_color_node(tc, theme_colors, indexed_colors);
                    sheet.excel_view.read_color(tc, sheet.tab_color);
                }
            }
            "customSheetViews" => {
                account_bytes(total_bytes, section.range().len(), limits)?;
                sheet.had_views |= section.children().any(|view| view.is_element());
                sheet.views.read(section);
            }
            "scenarios" => {
                account_bytes(total_bytes, section.range().len(), limits)?;
                sheet.scenarios = section
                    .children()
                    .filter(|n| n.has_tag_name("scenario"))
                    .filter_map(crate::what_if::Scenario::read)
                    .collect();
            }
            "protectedRanges" => {
                account_bytes(total_bytes, section.range().len(), limits)?;
                sheet.filter_parts.capture_headers(section);
                sheet.protected_ranges =
                    Some(section.document().input_text()[section.range()].into());
            }
            "sheetProtection" => {
                sheet.protection = Some(protection_attributes(section));
                sheet.protected = is_xml_true(section.attribute("sheet"));
                debug!(protected = sheet.protected, "read sheet protection");
            }
            "sheetViews" => {
                if let Some(sv) = section
                    .children()
                    .find(|n| n.tag_name().name() == "sheetView")
                {
                    sheet.right_to_left = is_xml_true(sv.attribute("rightToLeft"));
                    if let Some(sg) = sv.attribute("showGridLines") {
                        sheet.show_gridlines = sg != "0" && !sg.eq_ignore_ascii_case("false");
                    }
                    if let Some(pane) = sv.children().find(|n| n.tag_name().name() == "pane") {
                        let state = pane.attribute("state").unwrap_or("");
                        if state == "frozen" || state == "frozenSplit" {
                            let x_split = pane
                                .attribute("xSplit")
                                .and_then(|s| s.parse::<f64>().ok())
                                .unwrap_or(0.0)
                                .clamp(0.0, (MAX_EXCEL_COLS - 1) as f64)
                                as u32;
                            let y_split = pane
                                .attribute("ySplit")
                                .and_then(|s| s.parse::<f64>().ok())
                                .unwrap_or(0.0)
                                .clamp(0.0, (MAX_EXCEL_ROWS - 1) as f64)
                                as u32;
                            sheet.freeze_panes = FreezePanes {
                                frozen_rows: y_split,
                                frozen_cols: x_split,
                            };
                        }
                    }
                    sheet.excel_view.read(sv, sheet.freeze_panes);
                }
            }
            "sheetFormatPr" => {
                sheet.excel_view.depths = ["outlineLevelRow", "outlineLevelCol"].map(|name| {
                    section
                        .attribute(name)
                        .and_then(|s| s.parse::<u8>().ok())
                        .unwrap_or_default()
                        .min(7)
                });
                if let Some(ht) = section
                    .attribute("defaultRowHeight")
                    .and_then(|s| s.parse::<f32>().ok())
                {
                    if ht > 0.0 {
                        sheet.default_row_height_px =
                            (ht * (96.0 / 72.0)).clamp(12.0, crate::edit::MAX_ROW_HEIGHT_PX);
                    }
                }
                sheet.custom_default_height = is_xml_true(section.attribute("customHeight"));
                zero_height = is_xml_true(section.attribute("zeroHeight"));
                if let Some(cw) = section
                    .attribute("defaultColWidth")
                    .and_then(|s| s.parse::<f32>().ok())
                {
                    if cw > 0.0 {
                        sheet.default_col_width_px = crate::columns::file_width_to_px(cw);
                    }
                }
            }
            "cols" => {
                // Valid entries do not overlap. A damaged file must not take longer.
                let mut room = 4 * crate::model::MAX_EXCEL_COLS;
                for col_node in section.children().filter(|n| n.tag_name().name() == "col") {
                    let min_c = col_node
                        .attribute("min")
                        .and_then(|s| s.parse::<u32>().ok())
                        .unwrap_or(1)
                        .saturating_sub(1);
                    let max_c = col_node
                        .attribute("max")
                        .and_then(|s| s.parse::<u32>().ok())
                        .unwrap_or(min_c.saturating_add(1))
                        .saturating_sub(1);
                    let width = col_node
                        .attribute("width")
                        .and_then(|s| s.parse::<f64>().ok())
                        .filter(|w| w.is_finite() && *w >= 0.);
                    let spec = ColumnSpec {
                        width_px: width.map(|w| crate::columns::file_width_to_px(w as f32)),
                        excel_width: Some(crate::columns::ExcelWidth {
                            width,
                            custom: is_xml_true(col_node.attribute("customWidth")),
                            best_fit: is_xml_true(col_node.attribute("bestFit")),
                        }),
                        fitted: false,
                        hidden: is_xml_true(col_node.attribute("hidden")),
                        default_style_id: col_node.attribute("style").and_then(|s| s.parse().ok()),
                        outline: outline_level(col_node),
                        collapsed: is_xml_true(col_node.attribute("collapsed")),
                        hidden_before_fold: false,
                    };
                    let capped_max = max_c
                        .min(limits.max_col_index)
                        .min(min_c.saturating_add(room));
                    room -= (capped_max + 1).saturating_sub(min_c).min(room);
                    for c in min_c..=capped_max {
                        sheet.columns.insert(c, spec);
                    }
                }
            }
            "sheetData" => {
                let mut current_row_idx: u32 = 0;
                rows.each(section, &mut |row_node| {
                    if row_node.tag_name().name() != "row" {
                        return Ok(());
                    }
                    let row_idx = row_node
                        .attribute("r")
                        .and_then(|s| s.parse::<u32>().ok())
                        .map(|r| r.saturating_sub(1))
                        .unwrap_or(current_row_idx);
                    current_row_idx = row_idx.saturating_add(1);

                    if row_idx > limits.max_row_index {
                        return Err(JadawelError::SecurityLimit(format!(
                            "row index {row_idx} exceeds limit {}",
                            limits.max_row_index
                        )));
                    }

                    let height_px = row_node
                        .attribute("ht")
                        .and_then(|s| s.parse::<f32>().ok())
                        .map(|pt| (pt * (96.0 / 72.0)).clamp(0.0, 800.0));
                    let hidden = is_xml_true(row_node.attribute("hidden"));
                    let row_style = row_node
                        .attribute("s")
                        .and_then(|s| s.parse::<usize>().ok());
                    if zero_height {
                        shown_rows.insert(row_idx);
                    }
                    let fitted =
                        height_px.is_some() && !is_xml_true(row_node.attribute("customHeight"));
                    let outline = outline_level(row_node);
                    let collapsed = is_xml_true(row_node.attribute("collapsed"));
                    if height_px.is_some()
                        || hidden
                        || row_style.is_some()
                        || outline > 0
                        || collapsed
                    {
                        sheet.rows.insert(
                            row_idx,
                            RowSpec {
                                height_px,
                                hidden,
                                default_style_id: row_style,
                                fitted,
                                outline,
                                collapsed,
                                hidden_before_fold: false,
                            },
                        );
                    }

                    let mut next_col_idx: u32 = 0;
                    for c_node in row_node.children().filter(|n| n.tag_name().name() == "c") {
                        let (r_idx, c_idx) = if let Some(ref_attr) = c_node.attribute("r") {
                            parse_cell_ref(ref_attr).ok_or_else(|| {
                                JadawelError::MalformedContent(format!(
                                    "invalid cell reference '{ref_attr}'"
                                ))
                            })?
                        } else {
                            (row_idx, next_col_idx)
                        };
                        next_col_idx = c_idx.saturating_add(1);

                        if r_idx > limits.max_row_index || c_idx > limits.max_col_index {
                            return Err(JadawelError::SecurityLimit(format!(
                                "cell ({r_idx}, {c_idx}) exceeds coordinate limits"
                            )));
                        }

                        let (mut cell, pending_si) = parse_cell_node(
                            c_node,
                            r_idx,
                            c_idx,
                            shared_strings,
                            readings,
                            theme_colors,
                            indexed_colors,
                            date_1904,
                            &mut shared_formulas,
                            total_bytes,
                            limits,
                        )?;
                        if !c_node.has_attribute("s") {
                            cell.style_id = sheet.empty_style(r_idx, c_idx).unwrap_or(0);
                        }
                        if lost_content.spills(c_node) {
                            if let Some(range) = cell.array_range {
                                cell.spill = Some(Arc::default());
                                // In a damaged file, other cells keep what they have.
                                let starts = (range.start_row, range.start_col) == (r_idx, c_idx);
                                cell.array_range = starts.then_some(range);
                            }
                        }
                        if cell.formula.is_none() && pending_si.is_none() {
                            let index = c_node.attribute("vm").and_then(|vm| vm.parse().ok());
                            let picture = index.and_then(|index: u32| cell_pictures.get(&index));
                            cell.picture = picture.cloned();
                            // It is only told apart from a value by the error beside it.
                            cell.picture = cell.picture().cloned();
                        }
                        let table = c_node
                            .children()
                            .find(|n| n.has_tag_name("f") && n.attribute("t") == Some("dataTable"))
                            .and_then(|n| crate::what_if::DataTable::read(n, (r_idx, c_idx)));
                        if let Some(table) = table {
                            data_tables.push(table);
                        }
                        if let Some(extra) = crate::keep::SpecialCell::read(c_node, &cell) {
                            special.insert((r_idx, c_idx), extra);
                        }
                        if let Some(si) = pending_si {
                            pending_followers.push((r_idx, c_idx, si));
                        }
                        if !cell.value.is_empty()
                            || cell.formula.is_some()
                            || cell.style_id != 0
                            || (c_node.has_attribute("s")
                                && sheet.empty_style(r_idx, c_idx).is_some())
                            || table.is_some()
                            || pending_si.is_some()
                        {
                            *total_cells += 1;
                            if *total_cells > limits.max_materialized_cells {
                                return Err(too_many_cells(limits));
                            }
                            sheet.set_cell(r_idx, c_idx, cell);
                        }
                    }
                    Ok(())
                })?;
            }
            "autoFilter" => {
                account_bytes(total_bytes, section.range().len(), limits)?;
                sheet.auto_filter = crate::filter::AutoFilter::read(section);
                sheet.filter_parts.capture(section);
            }
            "sortState" => {
                account_bytes(total_bytes, section.range().len(), limits)?;
                sheet.filter_parts.capture(section);
            }
            "extLst" if sheet.auto_filter.is_some() && Unkept::can_copy_extensions(section) => {
                account_bytes(total_bytes, section.range().len(), limits)?;
                sheet.filter_parts.capture(section);
            }
            "mergeCells" => {
                let mut seen: HashSet<MergedRange> = HashSet::new();
                for mc in section
                    .children()
                    .filter(|n| n.tag_name().name() == "mergeCell")
                {
                    if let Some(range) = mc.attribute("ref").and_then(parse_range_ref) {
                        if seen.insert(range) {
                            if sheet.merged_cells.len() >= limits.max_merged_cells {
                                sheet.truncated = true;
                                break;
                            }
                            sheet.merged_cells.push(range);
                        }
                    }
                }
            }
            "hyperlinks" => {
                for hl in section
                    .children()
                    .filter(|n| n.tag_name().name() == "hyperlink")
                {
                    let link = read_link(hl, rels, &mut rel_target_arcs, total_bytes, limits)?;
                    if let Some((link_range, link)) = link {
                        let link = Arc::new(link);
                        let (r, c) = (link_range.start_row, link_range.start_col);
                        let last_row = link_range.end_row.min(limits.max_row_index);
                        let last_col = link_range.end_col.min(limits.max_col_index);
                        let mut linked = 0usize;
                        'link_cells: for lr in r..=last_row {
                            for lc in c..=last_col {
                                linked += 1;
                                if linked > MAX_HYPERLINK_RANGE_CELLS {
                                    // A link stretched over a huge range keeps working on
                                    // its first cells; the rest is reported, not silent.
                                    sheet.truncated = true;
                                    break 'link_cells;
                                }
                                // Overwrites are charged too: the budget is on visits,
                                // not on cells created, and it spans every sheet.
                                if *link_visits >= MAX_HYPERLINK_CELL_VISITS {
                                    sheet.truncated = true;
                                    break 'link_cells;
                                }
                                *link_visits += 1;
                                if let Some(cell) = sheet.get_cell_mut(lr, lc) {
                                    cell.hyperlink = Some(link.clone());
                                    continue;
                                }
                                // Count hyperlink-created cells toward `max_materialized_cells`!
                                *total_cells += 1;
                                if *total_cells > limits.max_materialized_cells {
                                    return Err(JadawelError::SecurityLimit(format!(
                                        "workbook exceeds materialized cell cap {} (via hyperlinks)",
                                        limits.max_materialized_cells
                                    )));
                                }
                                let mut cell = Cell::default();
                                // Only the range's first cell shows the display text.
                                if lr == r && lc == c {
                                    if let Some(disp) = link.display.clone() {
                                        cell.value = CellValue::Text(disp);
                                    }
                                }
                                cell.hyperlink = Some(link.clone());
                                sheet.set_cell(lr, lc, cell);
                            }
                        }
                    }
                }
            }
            "drawing" => {
                if let Some(rid) = attr_any_ns(section, "id") {
                    drawing_rids.push(rid.to_string());
                }
            }
            "tableParts" => list_tables(section, &mut table_part_rids, limits)?,
            _ => {}
        }
    }

    // Second pass: resolve shared-formula followers that appeared before their anchor.
    for (r, c, si) in pending_followers {
        if let Some(def) = shared_formulas.get(&si) {
            let shifted = def.at(r, c);
            account_bytes(total_bytes, shifted.len(), limits)?;
            if let Some(cell) = sheet.get_cell_mut(r, c) {
                cell.formula = Some(Arc::from(shifted));
            }
        }
    }

    // Keep opaque or damaged tables on the lossless path. In particular,
    // a cached number without a source formula must not become a new zero.
    for table in data_tables {
        let at = (table.body.start_row, table.body.start_col);
        if sheet
            .cells
            .get(&table.source(at))
            .is_some_and(|c| c.formula.is_some())
        {
            if let Some(cell) = sheet.cells.get_mut(&at) {
                table.attach(cell);
                if special
                    .get_mut(&at)
                    .is_some_and(|extra| extra.take_table(cell))
                {
                    special.remove(&at);
                }
            }
        }
    }
    sheet.special = Arc::new(special);
    // Only a successfully attached table survives a save without the source.
    let links = rels.values().map(|r| r.rel_type.as_str());
    sheet.unkept = Unkept::sheet(root, pieces, links, lost_content, &sheet)?;

    // Parse drawings (images & charts as placeholders / structured ChartModel).
    for rid in drawing_rids {
        if let Some(rel) = rels.get(&rid) {
            if rel.external {
                continue;
            }
            // Damage here must not keep the cells from opening.
            let kept = resolve_ooxml_target(base_dir, &rel.target)
                .is_ok_and(|path| preserved.sheet_drawing(zip, &path, &mut sheet, limits));
            sheet.lost_drawings |= !kept;
            if let Some(parts) = &mut sheet.drawing_parts {
                Arc::make_mut(parts).rel_id = rid;
            }
        }
    }

    previews::read(root, base_dir, rels, zip, preserved, limits, &mut sheet);

    read_tables(
        zip,
        base_dir,
        table_part_rids,
        rels,
        &mut sheet,
        total_bytes,
        limits,
    )?;

    if zero_height {
        // Rows that are not in the file are hidden.
        let mut next = 0;
        for row in shown_rows {
            if row > next && sheet.hidden_row_ranges.len() < MAX_HIDDEN_RUNS {
                sheet.hidden_row_ranges.push((next, row - 1));
            }
            next = row + 1;
        }
        let last = limits.max_row_index.min(crate::model::MAX_EXCEL_ROWS - 1);
        if next <= last {
            sheet.hidden_row_ranges.push((next, last));
        }
    }
    if sheet.default_col_width_px <= 0.0 {
        sheet.default_col_width_px = DEFAULT_COL_WIDTH_PX;
    }
    if sheet.default_row_height_px <= 0.0 {
        sheet.default_row_height_px = DEFAULT_ROW_HEIGHT_PX;
    }

    Ok(sheet)
}

/// A link of a sheet and the cells that it is for. There is none if it leads nowhere.
/// `targets` has the addresses that were read before, by their relationship.
pub(crate) fn read_link(
    hl: Node<'_, '_>,
    rels: &HashMap<String, RelEntry>,
    targets: &mut HashMap<String, Arc<str>>,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<Option<(MergedRange, Hyperlink)>> {
    // `ref` may name a single cell or a whole range ("A1:B2").
    let Some(range) = hl.attribute("ref").and_then(parse_range_ref) else {
        return Ok(None);
    };
    if range.start_row > limits.max_row_index || range.start_col > limits.max_col_index {
        return Ok(None);
    }
    let location = hl.attribute("location");
    let (target, is_external): (Arc<str>, bool) = if let Some(id) = attr_any_ns(hl, "id") {
        let Some(rel) = rels.get(id) else {
            return Ok(None);
        };
        let arc = if let Some(existing) = targets.get(id) {
            existing.clone()
        } else {
            account_bytes(total_bytes, rel.target.len(), limits)?;
            let a: Arc<str> = Arc::from(rel.target.as_str());
            targets.insert(id.to_string(), a.clone());
            a
        };
        // Excel stores the part after `#` apart from the address.
        let arc = match location.filter(|_| rel.external) {
            Some(place) => {
                let whole = crate::keep::link_target(&arc, Some(place));
                account_bytes(total_bytes, whole.len(), limits)?;
                whole.into()
            }
            None => arc,
        };
        (arc, rel.external)
    } else if let Some(loc) = location {
        account_bytes(total_bytes, loc.len(), limits)?;
        (Arc::from(loc), false)
    } else {
        return Ok(None);
    };
    let mut text = |name: &str| -> Result<Option<Arc<str>>> {
        let text = hl.attribute(name);
        account_bytes(total_bytes, text.map_or(0, str::len), limits)?;
        Ok(text.map(Arc::from))
    };
    let link = Hyperlink {
        target,
        display: text("display")?,
        tooltip: text("tooltip")?,
        is_external,
    };
    Ok(Some((range, link)))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_cell_node(
    c_node: Node<'_, '_>,
    row: u32,
    col: u32,
    shared_strings: &[CellValue],
    readings: &mut crate::keep::Readings,
    theme_colors: &[Color],
    indexed_colors: &[Color],
    date_1904: bool,
    shared_formulas: &mut HashMap<u32, SharedFormulaDef>,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<(Cell, Option<u32>)> {
    let style_id = c_node
        .attribute("s")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let cell_type = c_node.attribute("t").unwrap_or("n");

    let mut formula: Option<Arc<str>> = None;
    let mut array_range: Option<MergedRange> = None;
    let mut pending_si: Option<u32> = None;
    let mut raw_val: Option<&str> = None;
    let mut inline_val: Option<CellValue> = None;

    for ch in c_node.children().filter(|n| n.is_element()) {
        match ch.tag_name().name() {
            "f" => {
                let f_text = ch.text().unwrap_or("").trim();
                let f_type = ch.attribute("t").unwrap_or("");
                if f_type == "shared" {
                    let si = ch.attribute("si").and_then(|s| s.parse::<u32>().ok());
                    if let Some(idx) = si {
                        if !f_text.is_empty() {
                            account_bytes(total_bytes, f_text.len(), limits)?;
                            shared_formulas.insert(
                                idx,
                                SharedFormulaDef {
                                    anchor_row: row,
                                    anchor_col: col,
                                    formula: f_text.to_string(),
                                },
                            );
                            formula = Some(Arc::from(f_text));
                        } else if let Some(def) = shared_formulas.get(&idx) {
                            let shifted = def.at(row, col);
                            account_bytes(total_bytes, shifted.len(), limits)?;
                            formula = Some(Arc::from(shifted));
                        } else {
                            // Follower appeared before anchor; resolve after sheetData pass.
                            pending_si = Some(idx);
                        }
                    }
                } else {
                    if f_type == "array" {
                        array_range = ch.attribute("ref").and_then(parse_range_ref);
                    }
                    if !f_text.is_empty() {
                        account_bytes(total_bytes, f_text.len(), limits)?;
                        formula = Some(Arc::from(f_text));
                    }
                }
            }
            "v" => raw_val = ch.text(),
            "is" => {
                inline_val = Some(parse_si_or_is(
                    ch,
                    readings,
                    theme_colors,
                    indexed_colors,
                    total_bytes,
                    limits,
                )?);
            }
            _ => {}
        }
    }

    let value = match cell_type {
        "s" => raw_val
            .and_then(|s| s.trim().parse::<usize>().ok())
            .and_then(|idx| shared_strings.get(idx).cloned())
            .unwrap_or(CellValue::Empty),
        "inlineStr" => inline_val.unwrap_or(CellValue::Empty),
        "str" => {
            let s = raw_val.unwrap_or("");
            account_bytes(total_bytes, s.len(), limits)?;
            CellValue::Text(Arc::from(from_file(s)))
        }
        "b" => match raw_val.map(str::trim) {
            Some("1") | Some("true") | Some("TRUE") => CellValue::Bool(true),
            Some("0") | Some("false") | Some("FALSE") => CellValue::Bool(false),
            _ => CellValue::Empty,
        },
        "e" => {
            let err = raw_val
                .and_then(CellError::from_code)
                .unwrap_or(CellError::Value);
            CellValue::Error(err)
        }
        "d" => {
            if let Some(iso) = raw_val.map(str::trim) {
                if let Some(serial) = hijri::parse_iso_datetime_to_serial(iso, date_1904) {
                    CellValue::Number(serial)
                } else {
                    account_bytes(total_bytes, iso.len(), limits)?;
                    CellValue::Text(Arc::from(iso))
                }
            } else {
                CellValue::Empty
            }
        }
        _ => match raw_val.map(str::trim) {
            Some(v) if !v.is_empty() => match v.parse::<f64>() {
                Ok(n) if n.is_finite() => CellValue::Number(n),
                _ => {
                    account_bytes(total_bytes, v.len(), limits)?;
                    CellValue::Text(Arc::from(v))
                }
            },
            _ => CellValue::Empty,
        },
    };

    Ok((
        Cell {
            value,
            formula,
            style_id,
            hyperlink: None,
            array_range,
            spill: None,
            worked_out: Default::default(),
            inputs: Default::default(),
            picture: None,
        },
        pending_si,
    ))
}

/// Shifts relative A1 references inside a shared Excel formula by `(dr, dc)`.
/// Operates directly on UTF-8 `char` boundaries so Arabic/Unicode string
/// literals and sheet names are preserved without corruption.
pub fn shift_formula_refs(formula: &str, dr: i64, dc: i64) -> String {
    if dr == 0 && dc == 0 {
        return formula.to_string();
    }
    let bytes = formula.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut in_quotes = false;
    let mut in_single_quotes = false;

    while i < len {
        let ch = formula[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();

        if in_quotes {
            out.push(ch);
            if ch == '"' {
                in_quotes = false;
            }
            i += ch_len;
            continue;
        }
        if in_single_quotes {
            out.push(ch);
            if ch == '\'' {
                in_single_quotes = false;
            }
            i += ch_len;
            continue;
        }
        if ch == '"' {
            in_quotes = true;
            out.push('"');
            i += 1;
            continue;
        }
        if ch == '\'' {
            in_single_quotes = true;
            out.push('\'');
            i += 1;
            continue;
        }
        // Skip structured reference brackets `[...]` so column names like `[Q1]`
        // are never shifted as A1 cell references.
        if ch == '[' {
            let mut j = i + 1;
            let mut depth = 1usize;
            while j < len && depth > 0 {
                let b = bytes[j];
                if b == b'\'' && j + 1 < len {
                    j += 2;
                    continue;
                }
                if b == b'[' {
                    depth += 1;
                } else if b == b']' {
                    depth -= 1;
                }
                j += 1;
            }
            out.push_str(&formula[i..j]);
            i = j;
            continue;
        }

        // Only ASCII `$` or `A..Z`/`a..z` can start an A1 cell reference.
        let prev_is_ident = i > 0
            && formula[..i]
                .chars()
                .next_back()
                .is_some_and(|p| p.is_alphanumeric() || p == '_' || p == '.');

        if !prev_is_ident && (ch == '$' || ch.is_ascii_alphanumeric()) {
            if let Some((whole, shifted)) =
                crate::edit::parse_and_shift_whole_axis_range(&formula[i..], dr, dc)
            {
                out.push_str(shifted.as_deref().unwrap_or("#REF!"));
                i += whole;
                continue;
            }
        }
        if !prev_is_ident && (ch == '$' || ch.is_ascii_alphabetic()) {
            let mut j = i;
            let abs_col = bytes.get(j) == Some(&b'$');
            if abs_col {
                j += 1;
            }
            let col_start = j;
            while j < len && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            let col_len = j - col_start;
            if col_len > 0 && col_len <= 3 {
                let abs_row = bytes.get(j) == Some(&b'$');
                if abs_row {
                    j += 1;
                }
                let row_start = j;
                while j < len && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                let next_blocks_ref = formula[j..].chars().next().is_some_and(|n| {
                    n.is_alphanumeric() || matches!(n, '_' | '(' | '!' | '.' | '[')
                });
                if j > row_start && !next_blocks_ref {
                    if let (Some(col), Ok(row1)) = (
                        col_name_to_index(&formula[col_start..col_start + col_len]),
                        formula[row_start..j].parse::<i64>(),
                    ) {
                        let new_col = if abs_col {
                            col as i64
                        } else {
                            (col as i64 + dc).clamp(0, (MAX_EXCEL_COLS - 1) as i64)
                        };
                        let new_row = if abs_row {
                            row1
                        } else {
                            (row1 + dr).clamp(1, MAX_EXCEL_ROWS as i64)
                        };
                        if abs_col {
                            out.push('$');
                        }
                        out.push_str(&col_index_to_name(new_col as u32));
                        if abs_row {
                            out.push('$');
                        }
                        out.push_str(&new_row.to_string());
                        i = j;
                        continue;
                    }
                }
            }
        }

        out.push(ch);
        i += ch_len;
    }
    out
}

fn parse_drawing(
    zip: &mut SafeZip,
    base_dir: &str,
    doc: &roxmltree::Document<'_>,
    rels: &HashMap<String, RelEntry>,
    sheet: &mut Sheet,
    preserved: &mut PreservedParts,
    limits: &SecurityLimits,
) {
    // Charts come before pictures here too: a file can call their links something else.
    let anchors = || doc.root_element().children().filter(|n| n.is_element());
    let anchors = anchors()
        .map(|n| (n, false))
        .chain(anchors().map(|n| (n, true)));
    for (anchor_node, reads_pictures) in anchors {
        let tag = anchor_node.tag_name().name();
        if tag != "twoCellAnchor" && tag != "oneCellAnchor" && tag != "absoluteAnchor" {
            continue;
        }
        let anchor = parse_drawing_anchor(anchor_node);

        for child in anchor_node.children().filter(|n| n.is_element()) {
            // A chartEx Choice and its compatibility picture are one object.
            let child = crate::chart_ex::frame(child).unwrap_or(child);
            if (child.tag_name().name() == "pic") != reads_pictures {
                continue;
            }
            match child.tag_name().name() {
                "pic" => {
                    let mut img_name = "Image".to_string();
                    let mut descr = None;
                    let mut target_part = None;
                    let mut vector_part = None;
                    let mut is_hidden = false;
                    let part = |node: Node<'_, '_>| {
                        let rel = rels.get(attr_any_ns(node, "embed")?)?;
                        let is_ours = !rel.external;
                        is_ours.then(|| resolve_ooxml_target(base_dir, &rel.target).ok())?
                    };
                    for d in child.descendants().filter(|n| n.is_element()) {
                        if d.tag_name().name() == "cNvPr" {
                            if let Some(n) = d.attribute("name") {
                                img_name = n.to_string();
                            }
                            descr = ["descr", "title"]
                                .into_iter()
                                .filter_map(|key| d.attribute(key))
                                .find(|text| !text.trim().is_empty())
                                .map(String::from);
                            is_hidden = matches!(d.attribute("hidden"), Some("1" | "true"));
                        } else if d.tag_name().name() == "blip" {
                            target_part = part(d);
                        } else if d.tag_name().name() == "svgBlip" {
                            vector_part = part(d);
                        }
                    }
                    let mut bytes = |path: &Option<String>| {
                        let content = preserved.read(zip, path.as_deref()?, limits);
                        content.map(|content| content.bytes)
                    };
                    let svg = bytes(&vector_part);
                    let picture = bytes(&target_part).or_else(|| svg.clone()).map(|bytes| {
                        let mut picture = crate::picture::Picture::new(bytes);
                        picture.svg = svg;
                        picture.read_look(child);
                        picture
                    });
                    sheet.images.push(ImagePlaceholder {
                        ods_frame: None,
                        name: img_name,
                        description: descr,
                        target_part,
                        anchor: anchor.clone(),
                        picture,
                        is_hidden,
                    });
                }
                "sp" if child.attribute("textlink").is_some() => sheet.undrawn = true,
                "contentPart" => {
                    sheet.undrawn = true;
                }
                "graphicFrame" => {
                    let before = sheet.charts.len();
                    if let Some(chart_node) = child
                        .descendants()
                        .find(|n| n.is_element() && n.tag_name().name() == "chart")
                    {
                        if let Some(rid) = attr_any_ns(chart_node, "id") {
                            if let Some(rel) = rels.get(rid) {
                                if !rel.external {
                                    let Ok(chart_path) =
                                        resolve_ooxml_target(base_dir, &rel.target)
                                    else {
                                        sheet.undrawn = true;
                                        continue;
                                    };
                                    let Some((xml, model)) =
                                        preserved.chart(zip, &chart_path, anchor.clone(), limits)
                                    else {
                                        sheet.undrawn = true;
                                        continue;
                                    };
                                    let doc = roxmltree::Document::parse(&xml).ok();
                                    let mut colors = doc.map_or_else(Vec::new, |doc| {
                                        crate::chart_look::colors(
                                            &doc,
                                            model.kind,
                                            &preserved.theme,
                                        )
                                    });
                                    let size = colors.len() * std::mem::size_of::<Option<Color>>();
                                    if !account_optional(&mut preserved.extras, size, limits) {
                                        colors.clear();
                                    }
                                    sheet.chart_colors.push(colors);
                                    sheet.chart_paths.push(chart_path);
                                    sheet.chart_parts.push(xml);
                                    sheet.charts.push(model);
                                }
                            }
                        }
                    }
                    sheet.undrawn |= sheet.charts.len() == before;
                }
                _ => {}
            }
        }
    }
}

pub(crate) fn parse_drawing_anchor(node: Node<'_, '_>) -> DrawingAnchor {
    let mut a = DrawingAnchor::default();
    let px = |emu: f64| ((emu / 9525.0) as f32).clamp(0.0, 1_000_000.0);
    let offset = |edge: Node<'_, '_>| {
        let side = |name: &str| {
            let node = edge.children().find(|n| n.tag_name().name() == name);
            let emu = node.and_then(|n| n.text()?.trim().parse::<f64>().ok());
            emu.filter(|emu| emu.is_finite()).map_or(0.0, px)
        };
        (side("colOff"), side("rowOff"))
    };
    if let Some(pos) = node.children().find(|n| n.tag_name().name() == "pos") {
        let side = |name: &str| {
            let emu = pos.attribute(name).and_then(|s| s.parse::<f64>().ok());
            emu.filter(|emu| emu.is_finite()).map_or(0.0, px)
        };
        a.from_offset = (side("x"), side("y"));
        a.is_absolute = true;
    }
    if let Some(from) = node.children().find(|n| n.tag_name().name() == "from") {
        a.from_offset = offset(from);
        a.from_col = child_u32(from, "col").unwrap_or(0);
        a.from_row = child_u32(from, "row").unwrap_or(0);
    }
    if let Some(to) = node.children().find(|n| n.tag_name().name() == "to") {
        a.to_offset = offset(to);
        a.to_col = child_u32(to, "col").unwrap_or_else(|| a.from_col.saturating_add(4));
        a.to_row = child_u32(to, "row").unwrap_or_else(|| a.from_row.saturating_add(10));
    } else {
        a.to_col = a.from_col.saturating_add(4);
        a.to_row = a.from_row.saturating_add(10);
    }
    if let Some(ext) = node.children().find(|n| n.tag_name().name() == "ext") {
        if let Some(cx) = ext.attribute("cx").and_then(|s| s.parse::<f64>().ok()) {
            if cx.is_finite() && cx >= 0.0 {
                a.width_px = Some(px(cx));
            }
        }
        if let Some(cy) = ext.attribute("cy").and_then(|s| s.parse::<f64>().ok()) {
            if cy.is_finite() && cy >= 0.0 {
                a.height_px = Some(px(cy));
            }
        }
    }
    a.clamped()
}

pub(crate) fn parse_chart_xml(
    part_path: &str,
    xml: &str,
    anchor: DrawingAnchor,
    limits: &SecurityLimits,
) -> Result<ChartModel> {
    let doc = parse_xml_safe(part_path, xml, limits)?;
    if doc
        .root_element()
        .has_tag_name((crate::chart_ex::CX, "chartSpace"))
    {
        return Ok(crate::chart_ex::read(&doc, anchor));
    }
    let mut model = ChartModel {
        anchor: anchor.clamped(),
        ..Default::default()
    };

    use ChartKind::*;
    let mut flat = false;
    let mut primary = None;
    let mut count = 0;
    for node in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name().ends_with("Chart"))
    {
        let tag = node.tag_name().name();
        let get = |name: &str| {
            node.children()
                .find(|n| n.has_tag_name(name))
                .and_then(|n| n.attribute("val"))
        };
        let group = |plain, stack, percent| match get("grouping") {
            Some("stacked") => stack,
            Some("percentStacked") => percent,
            _ => plain,
        };
        let kind = match tag {
            "barChart" | "bar3DChart" if get("barDir") == Some("bar") => {
                group(Bar, BarStacked, BarPercent)
            }
            "barChart" | "bar3DChart" => group(Column, ColumnStacked, ColumnPercent),
            "lineChart" | "line3DChart" => group(Line, LineStacked, LinePercent),
            "areaChart" | "area3DChart" => group(Area, AreaStacked, AreaPercent),
            "pieChart" | "pie3DChart" => Pie,
            "doughnutChart" => Doughnut,
            "radarChart" => Radar,
            "surfaceChart" | "surface3DChart" => Surface,
            "bubbleChart" => Bubble,
            "scatterChart" => match get("scatterStyle") {
                Some("smooth" | "smoothMarker") => ScatterSmooth,
                Some("line" | "lineMarker") => ScatterStraight,
                _ => Scatter,
            },
            "stockChart" if node.children().filter(|n| n.has_tag_name("ser")).count() == 4 => {
                StockOhlc
            }
            "stockChart" => StockHlc,
            _ => continue,
        };
        flat |= tag.contains("3D") || kind == Surface || get("bubble3D") == Some("1");
        let axis = node
            .children()
            .rfind(|n| n.has_tag_name("axId"))
            .and_then(|n| n.attribute("val"));
        if count == 0 {
            primary = axis;
        }
        count += 1;
        let start = model.series.len();
        parse_chart_series(node, &mut model.series);
        for series in &mut model.series[start..] {
            series.group = kind;
            series.secondary = axis != primary;
        }
        model.kind = if count == 1 { kind } else { Combo };
    }
    if count == 2 && model.series.first().is_some_and(|s| s.group == Column) {
        model.kind = match model.series.get(1).map(|s| s.group) {
            Some(StockHlc) => StockVolumeHlc,
            Some(StockOhlc) => StockVolumeOhlc,
            _ => model.kind,
        };
    }
    let names: Vec<_> = {
        let names = model.series.iter().map(|s| s.name.clone());
        names.take(2).collect()
    };
    (model.title, model.look) = crate::chart_look::read(&doc, &names);
    model.look.flat = flat;
    model.look.data_table = doc.descendants().any(|n| n.has_tag_name("dTable"));
    if model.kind.base() == Bar || model.kind.xy() {
        model.look.from_right = doc
            .descendants()
            .find(|n| n.has_tag_name("valAx"))
            .and_then(|n| n.descendants().find(|c| c.has_tag_name("orientation")))
            .and_then(|n| n.attribute("val"))
            .map(|v| v == "maxMin");
    }
    if model.title.is_none() && model.series.iter().all(|s| s.name_formula.is_none()) {
        model.look.has_no_title = true;
    }
    model.show_legend = model.look.legend != crate::chart_look::LegendPlace::Hidden;
    let setting = |tag: &str| {
        doc.descendants()
            .find(|n| n.has_tag_name(tag))
            .and_then(|n| n.attribute("val"))
    };
    for series in &mut model.series {
        series.plot_hidden = matches!(setting("plotVisOnly"), Some("0" | "false"));
        series.blanks = match setting("dispBlanksAs") {
            Some("zero") => ChartBlanks::Zero,
            Some("span") => ChartBlanks::Span,
            _ => ChartBlanks::Gap,
        };
    }
    trace!(part = %part_path, kind = ?model.kind, series = model.series.len(), "parsed chart model");
    Ok(model)
}

fn chart_numbers(node: Node<'_, '_>) -> Vec<f64> {
    node.descendants()
        .filter(|n| n.has_tag_name("v"))
        .filter_map(|n| n.text()?.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .collect()
}

fn parse_chart_series(chart_el: Node<'_, '_>, out: &mut Vec<ChartSeries>) {
    for ser in chart_el.children().filter(|n| n.tag_name().name() == "ser") {
        let mut s = ChartSeries::default();
        for ch in ser.children().filter(|n| n.is_element()) {
            match ch.tag_name().name() {
                "tx" => {
                    s.name_formula = ch
                        .descendants()
                        .find(|n| n.has_tag_name("f"))
                        .and_then(|n| n.text())
                        .map(String::from);
                    if let Some(v) = ch
                        .descendants()
                        .find(|n| n.tag_name().name() == "v")
                        .and_then(|n| n.text())
                    {
                        s.name = Some(v.to_string());
                    }
                }
                "cat" | "xVal" => {
                    s.categories_formula = ch
                        .descendants()
                        .find(|n| n.tag_name().name() == "f")
                        .and_then(|n| n.text())
                        .map(String::from);
                    for v in ch.descendants().filter(|n| n.tag_name().name() == "v") {
                        if let Some(t) = v.text() {
                            s.cached_categories.push(t.to_string());
                        }
                    }
                }
                "bubbleSize" => {
                    s.size_formula = ch
                        .descendants()
                        .find(|n| n.has_tag_name("f"))
                        .and_then(|n| n.text())
                        .map(str::to_owned);
                    s.sizes = chart_numbers(ch);
                }
                "trendline" => {
                    use crate::model::Trend::*;
                    let val = |name: &str| {
                        ch.children()
                            .find(|n| n.has_tag_name(name))
                            .and_then(|n| n.attribute("val"))
                    };
                    s.trend = match val("trendlineType") {
                        Some("linear") => Some(Linear),
                        Some("exp") => Some(Exponential),
                        Some("log") => Some(Logarithmic),
                        Some("power") => Some(Power),
                        Some("poly") => Some(Polynomial(
                            val("order").and_then(|v| v.parse().ok()).unwrap_or(2),
                        )),
                        Some("movingAvg") => Some(MovingAverage(
                            val("period").and_then(|v| v.parse().ok()).unwrap_or(2),
                        )),
                        _ => None,
                    };
                    s.equation = matches!(val("dispEq"), Some("true" | "1"));
                    s.r_squared = matches!(val("dispRSqr"), Some("true" | "1"));
                }
                "errBars" => {
                    use crate::model::Errors::*;
                    let val = |name: &str| {
                        ch.children()
                            .find(|n| n.has_tag_name(name))
                            .and_then(|n| n.attribute("val"))
                    };
                    let data = |name: &str| {
                        ch.children()
                            .find(|n| n.has_tag_name(name))
                            .map(chart_numbers)
                            .unwrap_or_default()
                    };
                    let v = val("val").and_then(|v| v.parse().ok()).unwrap_or(1.);
                    s.error_x = val("errDir") == Some("x");
                    s.error_side = match val("errBarType") {
                        Some("plus") => 1,
                        Some("minus") => -1,
                        _ => 0,
                    };
                    s.errors = match val("errValType") {
                        Some("fixedVal") => Some(Fixed(v)),
                        Some("percentage") => Some(Percentage(v)),
                        Some("stdDev") => Some(Deviation(v)),
                        Some("stdErr") => Some(Standard),
                        Some("cust") => Some(Custom {
                            plus: data("plus"),
                            minus: data("minus"),
                        }),
                        _ => None,
                    };
                }
                "val" | "yVal" => {
                    s.values_formula = ch
                        .descendants()
                        .find(|n| n.tag_name().name() == "f")
                        .and_then(|n| n.text())
                        .map(String::from);
                    for v in ch.descendants().filter(|n| n.tag_name().name() == "v") {
                        if let Some(num) = v.text().and_then(|t| t.trim().parse::<f64>().ok()) {
                            s.cached_values.push(num);
                        }
                    }
                }
                _ => {}
            }
        }
        out.push(s);
    }
}

fn attr_any_ns<'a>(node: Node<'a, 'a>, local_name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == local_name)
        .map(|a| a.value())
}

fn child_u32(node: Node<'_, '_>, name: &str) -> Option<u32> {
    node.children()
        .find(|n| n.tag_name().name() == name)
        .and_then(|n| n.text())
        .and_then(|t| t.trim().parse::<u32>().ok())
}

fn outline_level(node: Node<'_, '_>) -> u8 {
    let level = node.attribute("outlineLevel");
    level.and_then(|v| v.parse().ok()).unwrap_or(0u8).min(7)
}

fn protection_attributes(section: Node<'_, '_>) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    for (i, a) in section.attributes().enumerate() {
        let key = if let Some(ns) = a.namespace() {
            if ns == "http://www.w3.org/XML/1998/namespace" {
                format!("xml:{}", a.name())
            } else {
                attrs.push((format!("xmlns:p{i}"), ns.to_owned()));
                format!("p{i}:{}", a.name())
            }
        } else {
            a.name().to_owned()
        };
        attrs.push((key, a.value().to_owned()));
    }
    attrs
}

fn is_xml_true(val: Option<&str>) -> bool {
    matches!(val, Some("1") | Some("true") | Some("TRUE"))
}

type TableRawExtras = (
    Option<String>,
    Vec<(String, Vec<u8>)>,
    Vec<(String, String)>,
);

/// Add the relationships of the tables in this list of a sheet.
pub(crate) fn list_tables(
    list: Node<'_, '_>,
    ids: &mut Vec<String>,
    limits: &SecurityLimits,
) -> Result<()> {
    for tp in list
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "tablePart")
    {
        if ids.len() >= limits.max_tables_per_sheet {
            return Err(JadawelError::SecurityLimit(format!(
                "worksheet table count exceeds limit {}",
                limits.max_tables_per_sheet
            )));
        }
        if let Some(rid) = attr_any_ns(tp, "id") {
            ids.push(rid.to_string());
        }
    }
    Ok(())
}

/// Parse tables (`xl/tables/table*.xml`), preserving raw XML, table relationships,
/// related extension subparts, and unreadable/overlapping/out-of-bounds table parts.
pub(crate) fn read_tables(
    zip: &mut SafeZip,
    base_dir: &str,
    ids: Vec<String>,
    rels: &HashMap<String, RelEntry>,
    sheet: &mut Sheet,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<()> {
    let mut content_types_cache: Option<HashMap<String, String>> = None;
    for rid in ids {
        let Some(rel) = rels.get(&rid) else {
            warn!(rid = %rid, "tablePart relationship missing; skipping");
            continue;
        };
        if rel.external {
            warn!(rid = %rid, "ignoring external tablePart relationship");
            continue;
        }
        let table_path = resolve_ooxml_target(base_dir, &rel.target)?;
        let raw_bytes = match zip.read_bytes(&table_path) {
            Ok(Some(b)) => b,
            Ok(None) => {
                warn!(part = %table_path, "referenced table XML part missing; skipping");
                continue;
            }
            Err(e @ JadawelError::SecurityLimit(_)) => return Err(e),
            Err(e) => {
                warn!(part = %table_path, err = %e, "damaged table ZIP entry; skipping");
                continue;
            }
        };
        account_bytes(total_bytes, raw_bytes.len(), limits)?;
        let (rels_xml, related_parts, related_content_types) = load_table_raw_extras(
            zip,
            &table_path,
            &mut content_types_cache,
            total_bytes,
            limits,
        )?;
        let part_basename = table_path
            .rsplit('/')
            .next()
            .unwrap_or(&table_path)
            .to_string();
        let Ok(table_xml) = std::str::from_utf8(&raw_bytes) else {
            warn!(part = %table_path, "non-UTF-8 table part; preserving as opaque");
            sheet.opaque_tables.push(OpaqueTablePart {
                raw_bytes,
                part_path: Some(table_path),
                rel_id: Some(rid),
                rel_target: Some(rel.target.clone()),
                name_hint: Some(part_basename),
                rels_xml,
                related_parts,
                related_content_types,
                range_hint: None,
                reason: "table part is not valid UTF-8".to_string(),
            });
            continue;
        };
        let raw_part = TableRawPart {
            xml: table_xml.to_string(),
            part_path: Some(table_path.clone()),
            rel_id: Some(rid.clone()),
            rel_target: Some(rel.target.clone()),
            rels_xml: rels_xml.clone(),
            related_parts: related_parts.clone(),
            related_content_types: related_content_types.clone(),
        };
        match parse_table_xml(&table_path, table_xml, raw_part, total_bytes, limits) {
            Ok(Some(table)) => {
                let overlaps_existing = sheet.tables.iter().any(|existing| {
                    existing.range.start_row <= table.range.end_row
                        && existing.range.end_row >= table.range.start_row
                        && existing.range.start_col <= table.range.end_col
                        && existing.range.end_col >= table.range.start_col
                });
                if overlaps_existing {
                    warn!(part = %table_path, "preserving overlapping table definition as opaque");
                    let hint = if !table.display_name.trim().is_empty() {
                        table.display_name.clone()
                    } else if !table.name.trim().is_empty() {
                        table.name.clone()
                    } else {
                        part_basename
                    };
                    sheet.opaque_tables.push(OpaqueTablePart {
                        raw_bytes,
                        part_path: Some(table_path),
                        rel_id: Some(rid),
                        rel_target: Some(rel.target.clone()),
                        name_hint: Some(hint),
                        rels_xml,
                        related_parts,
                        related_content_types,
                        range_hint: Some(table.range),
                        reason: "table overlaps another table on the same sheet".to_string(),
                    });
                    continue;
                }
                sheet.tables.push(table);
            }
            Ok(None) => {
                warn!(part = %table_path, "preserving out-of-bounds or incomplete table part as opaque");
                let hint = extract_table_name_hint(table_xml).unwrap_or(part_basename);
                sheet.opaque_tables.push(OpaqueTablePart {
                    raw_bytes,
                    part_path: Some(table_path),
                    rel_id: Some(rid),
                    rel_target: Some(rel.target.clone()),
                    name_hint: Some(hint),
                    rels_xml,
                    related_parts,
                    related_content_types,
                    range_hint: None,
                    reason: "table definition is out of bounds or missing required attributes"
                        .to_string(),
                });
            }
            Err(e @ JadawelError::SecurityLimit(_)) => return Err(e),
            Err(e) => {
                warn!(part = %table_path, err = %e, "preserving malformed table XML part as opaque");
                let hint = extract_table_name_hint(table_xml).unwrap_or(part_basename);
                sheet.opaque_tables.push(OpaqueTablePart {
                    raw_bytes,
                    part_path: Some(table_path),
                    rel_id: Some(rid),
                    rel_target: Some(rel.target.clone()),
                    name_hint: Some(hint),
                    rels_xml,
                    related_parts,
                    related_content_types,
                    range_hint: None,
                    reason: format!("malformed table XML: {e}"),
                });
            }
        }
    }
    Ok(())
}

fn load_table_raw_extras(
    zip: &mut SafeZip,
    table_path: &str,
    content_types_cache: &mut Option<HashMap<String, String>>,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<TableRawExtras> {
    let (dir, file) = match table_path.rsplit_once('/') {
        Some((d, f)) => (d, f),
        None => ("", table_path),
    };
    let rels_path = if dir.is_empty() {
        format!("_rels/{file}.rels")
    } else {
        format!("{dir}/_rels/{file}.rels")
    };
    let Some(rels_xml) = zip.read_utf8(&rels_path)? else {
        return Ok((None, Vec::new(), Vec::new()));
    };
    account_bytes(total_bytes, rels_xml.len(), limits)?;

    if content_types_cache.is_none() {
        let mut map = HashMap::new();
        if let Ok(Some(ct_xml)) = zip.read_utf8("[Content_Types].xml") {
            if let Ok(ct_doc) = parse_xml_safe("[Content_Types].xml", &ct_xml, limits) {
                for n in ct_doc
                    .root_element()
                    .children()
                    .filter(|n| n.is_element() && n.tag_name().name() == "Override")
                {
                    if let (Some(pn), Some(ct)) =
                        (n.attribute("PartName"), n.attribute("ContentType"))
                    {
                        map.insert(pn.to_string(), ct.to_string());
                    }
                }
            }
        }
        *content_types_cache = Some(map);
    }

    let mut related_parts = Vec::new();
    let mut related_content_types = Vec::new();
    if let Ok(doc) = parse_xml_safe(&rels_path, &rels_xml, limits) {
        let ct_map = content_types_cache.as_ref();
        for n in doc
            .root_element()
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "Relationship")
        {
            if n.attribute("TargetMode")
                .is_some_and(|m| m.eq_ignore_ascii_case("external"))
            {
                continue;
            }
            let Some(target) = n.attribute("Target") else {
                continue;
            };
            let resolved = resolve_ooxml_target(dir, target)?;
            if let Some(bytes) = zip.read_bytes(&resolved)? {
                account_bytes(total_bytes, bytes.len(), limits)?;
                if let Some(ct) = ct_map.and_then(|m| m.get(&format!("/{resolved}"))) {
                    related_content_types.push((format!("/{resolved}"), ct.clone()));
                }
                related_parts.push((resolved, bytes));
            }
        }
    }
    Ok((Some(rels_xml), related_parts, related_content_types))
}

fn extract_table_name_hint(xml: &str) -> Option<String> {
    for attr in ["displayName=\"", "name=\""] {
        if let Some(pos) = xml.find(attr) {
            let rest = &xml[pos + attr.len()..];
            if let Some(end) = rest.find('"') {
                let val = rest[..end].trim();
                if !val.is_empty() && val.chars().count() <= 128 {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

fn parse_table_xml(
    part_path: &str,
    xml: &str,
    raw_part: TableRawPart,
    total_bytes: &mut usize,
    limits: &SecurityLimits,
) -> Result<Option<Table>> {
    let xml = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    let doc = parse_xml_safe(part_path, xml, limits)?;
    let root = doc.root_element();
    if root.tag_name().name() != "table" {
        warn!(part = %part_path, tag = %root.tag_name().name(), "unexpected root element in table XML");
        return Ok(None);
    }

    let Some(raw_ref) = root.attribute("ref") else {
        warn!(part = %part_path, "table XML missing ref attribute");
        return Ok(None);
    };
    let Some(range) = parse_range_ref(raw_ref) else {
        warn!(part = %part_path, "table XML has invalid ref attribute");
        return Ok(None);
    };
    if range.end_row > limits.max_row_index || range.end_col > limits.max_col_index {
        warn!(part = %part_path, "table range exceeds sheet limits");
        return Ok(None);
    }

    let width = range
        .end_col
        .saturating_sub(range.start_col)
        .saturating_add(1) as usize;
    if width > limits.max_table_columns {
        return Err(JadawelError::SecurityLimit(format!(
            "table column count {width} exceeds limit {}",
            limits.max_table_columns
        )));
    }

    let inherited_namespaces: Vec<(String, String)> = root
        .namespaces()
        .filter_map(|ns| Some((ns.name()?.to_string(), ns.uri().to_string())))
        .collect();

    let id = root
        .attribute("id")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let raw_name = root.attribute("name").unwrap_or("").trim();
    let raw_display = root.attribute("displayName").unwrap_or(raw_name).trim();
    let name: String = raw_name.chars().take(MAX_TABLE_NAME_CHARS).collect();
    let display_name: String = raw_display.chars().take(MAX_TABLE_NAME_CHARS).collect();
    account_bytes(total_bytes, name.len() + display_name.len(), limits)?;

    let header_row_count = root
        .attribute("headerRowCount")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(1);
    let totals_row_count = root
        .attribute("totalsRowCount")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let header_row = header_row_count > 0;
    let total_row = totals_row_count > 0 && !(header_row && range.start_row == range.end_row);
    let totals_row_shown = root
        .attribute("totalsRowShown")
        .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
        .unwrap_or(true);

    let parse_opt_usize = |attr: &str| root.attribute(attr).and_then(|s| s.parse::<usize>().ok());
    let header_row_dxf_id = parse_opt_usize("headerRowDxfId");
    let data_dxf_id = parse_opt_usize("dataDxfId");
    let totals_row_dxf_id = parse_opt_usize("totalsRowDxfId");
    let table_border_dxf_id = parse_opt_usize("tableBorderDxfId");
    let header_row_border_dxf_id = parse_opt_usize("headerRowBorderDxfId");
    let totals_row_border_dxf_id = parse_opt_usize("totalsRowBorderDxfId");

    let mut autofilter: Option<TableAutoFilter> = None;
    let mut sort_state_xml: Option<String> = None;
    let mut columns: Vec<TableColumn> = Vec::new();
    let mut style_id: Option<String> = None;
    let mut banded_rows = false;
    let mut banded_columns = false;
    let mut first_column = false;
    let mut last_column = false;

    for child in root.children().filter(|n| n.is_element()) {
        match child.tag_name().name() {
            "autoFilter" => {
                let af_range = child
                    .attribute("ref")
                    .and_then(parse_range_ref)
                    .filter(|r| {
                        r.end_row <= limits.max_row_index && r.end_col <= limits.max_col_index
                    })
                    .unwrap_or_else(|| {
                        let end_r = if total_row {
                            range.end_row.saturating_sub(1).max(range.start_row)
                        } else {
                            range.end_row
                        };
                        MergedRange {
                            end_row: end_r,
                            ..range
                        }
                    });
                let raw_element_xml = if let Some(slice) = xml.get(child.range()) {
                    if slice.len() > MAX_TABLE_AUTOFILTER_XML_BYTES {
                        return Err(JadawelError::SecurityLimit(format!(
                            "table autoFilter XML exceeds {MAX_TABLE_AUTOFILTER_XML_BYTES} bytes"
                        )));
                    }
                    account_bytes(total_bytes, slice.len(), limits)?;
                    Some(slice.to_string())
                } else {
                    None
                };
                let first_el = child.children().find(|n| n.is_element());
                let last_el = child.children().rfind(|n| n.is_element());
                let raw_inner_xml = if let (Some(f), Some(l)) = (first_el, last_el) {
                    let start = f.range().start;
                    let end = l.range().end;
                    if let Some(slice) = xml.get(start..end) {
                        if slice.len() > MAX_TABLE_AUTOFILTER_XML_BYTES {
                            return Err(JadawelError::SecurityLimit(format!(
                                "table autoFilter XML exceeds {MAX_TABLE_AUTOFILTER_XML_BYTES} bytes"
                            )));
                        }
                        account_bytes(total_bytes, slice.len(), limits)?;
                        Some(slice.to_string())
                    } else {
                        None
                    }
                } else {
                    None
                };
                let af_ns: Vec<(String, String)> = child
                    .namespaces()
                    .filter_map(|ns| Some((ns.name()?.to_string(), ns.uri().to_string())))
                    .collect();
                autofilter = Some(TableAutoFilter {
                    range: af_range,
                    raw_inner_xml,
                    raw_element_xml,
                    inherited_namespaces: if af_ns.is_empty() {
                        inherited_namespaces.clone()
                    } else {
                        af_ns
                    },
                });
            }
            "sortState" => {
                if let Some(slice) = xml.get(child.range()) {
                    if slice.len() > MAX_TABLE_AUTOFILTER_XML_BYTES {
                        return Err(JadawelError::SecurityLimit(format!(
                            "table sortState XML exceeds {MAX_TABLE_AUTOFILTER_XML_BYTES} bytes"
                        )));
                    }
                    account_bytes(total_bytes, slice.len(), limits)?;
                    sort_state_xml = Some(slice.to_string());
                }
            }
            "tableColumns" => {
                for tc in child
                    .children()
                    .filter(|n| n.is_element() && n.tag_name().name() == "tableColumn")
                {
                    if columns.len() >= limits.max_table_columns {
                        return Err(JadawelError::SecurityLimit(format!(
                            "tableColumn count exceeds limit {}",
                            limits.max_table_columns
                        )));
                    }
                    let cid = tc
                        .attribute("id")
                        .and_then(|s| s.parse::<u32>().ok())
                        .unwrap_or(0);
                    let cname = tc.attribute("name").unwrap_or("").to_string();
                    account_bytes(total_bytes, cname.len(), limits)?;

                    let totals_row_label = match tc.attribute("totalsRowLabel") {
                        Some(s) => {
                            account_bytes(total_bytes, s.len(), limits)?;
                            Some(s.to_string())
                        }
                        None => None,
                    };
                    let totals_row_function = match tc.attribute("totalsRowFunction") {
                        Some(s) => {
                            account_bytes(total_bytes, s.len(), limits)?;
                            Some(s.to_string())
                        }
                        None => None,
                    };
                    let mut calculated_column_formula = None;
                    let mut totals_row_formula = None;
                    for sub in tc.children().filter(|n| n.is_element()) {
                        match sub.tag_name().name() {
                            "calculatedColumnFormula" => {
                                if let Some(t) = sub.text() {
                                    account_bytes(total_bytes, t.len(), limits)?;
                                    calculated_column_formula = Some(t.to_string());
                                }
                            }
                            "totalsRowFormula" => {
                                if let Some(t) = sub.text() {
                                    account_bytes(total_bytes, t.len(), limits)?;
                                    totals_row_formula = Some(t.to_string());
                                }
                            }
                            _ => {}
                        }
                    }
                    columns.push(TableColumn {
                        id: cid,
                        name: cname,
                        totals_row_label,
                        totals_row_function,
                        calculated_column_formula,
                        totals_row_formula,
                        header_row_dxf_id: tc
                            .attribute("headerRowDxfId")
                            .and_then(|s| s.parse::<usize>().ok()),
                        data_dxf_id: tc
                            .attribute("dataDxfId")
                            .and_then(|s| s.parse::<usize>().ok()),
                        totals_row_dxf_id: tc
                            .attribute("totalsRowDxfId")
                            .and_then(|s| s.parse::<usize>().ok()),
                    });
                }
            }
            "tableStyleInfo" => {
                if let Some(sname) = child
                    .attribute("name")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    account_bytes(total_bytes, sname.len(), limits)?;
                    style_id = Some(sname.to_string());
                }
                first_column = is_xml_true(child.attribute("showFirstColumn"));
                last_column = is_xml_true(child.attribute("showLastColumn"));
                banded_rows = is_xml_true(child.attribute("showRowStripes"));
                banded_columns = is_xml_true(child.attribute("showColumnStripes"));
            }
            _ => {}
        }
    }

    // Reconcile column count and ensure unique positive IDs and non-empty unique names.
    // Track whether any repair was required so untouched valid tables stay `dirty = false`.
    let mut dirty = columns.len() != width;
    columns.truncate(width);
    let mut used_col_ids: HashSet<u32> = HashSet::new();
    let mut used_col_names: HashSet<String> = HashSet::new();
    let mut next_col_id = 1u32;
    for col in &mut columns {
        if col.id == 0 || !used_col_ids.insert(col.id) {
            while used_col_ids.contains(&next_col_id) {
                next_col_id = next_col_id.saturating_add(1);
            }
            col.id = next_col_id;
            used_col_ids.insert(next_col_id);
            next_col_id = next_col_id.saturating_add(1);
            dirty = true;
        }
        let unique = unique_column_name_against(
            (!col.name.trim().is_empty()).then_some(col.name.as_str()),
            &used_col_names,
        );
        used_col_names.insert(column_key(&unique));
        if col.name != unique {
            // Another way to write the same name is no repair.
            dirty |= column_text(&col.name) != column_text(&unique);
            col.name = unique;
        }
    }
    while columns.len() < width {
        while used_col_ids.contains(&next_col_id) {
            next_col_id = next_col_id.saturating_add(1);
        }
        let unique = unique_column_name_against(None, &used_col_names);
        used_col_ids.insert(next_col_id);
        used_col_names.insert(column_key(&unique));
        columns.push(TableColumn::new(next_col_id, unique));
        next_col_id = next_col_id.saturating_add(1);
        dirty = true;
    }

    Ok(Some(Table {
        id,
        name,
        display_name,
        range,
        header_row,
        total_row,
        totals_row_shown,
        banded_rows,
        banded_columns,
        first_column,
        last_column,
        style_id,
        columns,
        autofilter,
        sort_state_xml,
        header_row_dxf_id,
        data_dxf_id,
        totals_row_dxf_id,
        table_border_dxf_id,
        header_row_border_dxf_id,
        totals_row_border_dxf_id,
        raw_part: Some(raw_part),
        dirty,
    }))
}

/// The XML or bytes of one part. Text and bytes share the same memory.
#[derive(Clone)]
struct PartContent {
    text: Option<Arc<str>>,
    bytes: Arc<[u8]>,
}

/// The relationships of one part, without those that lead nowhere.
#[derive(Default)]
struct PartLinks {
    xml: Option<Arc<str>>,
    names: Vec<String>,
    /// Something was dropped, so its users have to be removed too.
    dropped: bool,
    /// Something readable by other programs may have been dropped.
    lost: bool,
}

struct PreservedPart {
    content: PartContent,
    content_type: String,
    links: Rc<PartLinks>,
}

/// Parts kept as they were in the file. Sheets often share a logo, so each part
/// is read and examined once. All of them are optional: whatever is damaged,
/// has an unusable name or does not fit the limits is left out.
#[derive(Default)]
struct PreservedParts {
    /// The colors that charts refer to.
    theme: Vec<Color>,
    /// By entry number, because names that differ in case are the same part.
    contents: HashMap<usize, Option<PartContent>>,
    parts: HashMap<String, Option<Rc<PreservedPart>>>,
    drawings: HashMap<String, Rc<PartLinks>>,
    damaged_charts: HashSet<String>,
    /// Content types by lower-case part name or extension.
    types: Option<HashMap<String, String>>,
    bytes: u64,
    packed_bytes: u64,
    count: usize,
    followed: usize,
    /// Chart XML examined, counting a chart again for each use.
    chart_bytes: u64,
    /// Bytes of colours and refreshed values that the workbook can do without.
    extras: usize,
}

impl PreservedParts {
    fn read(
        &mut self,
        zip: &mut SafeZip,
        path: &str,
        limits: &SecurityLimits,
    ) -> Option<PartContent> {
        let index = zip.drawing_part(path)?;
        if let Some(content) = self.contents.get(&index) {
            return content.clone();
        }
        let content = self.load(zip, index, path, limits);
        self.contents.insert(index, content.clone());
        content
    }

    fn load(
        &mut self,
        zip: &mut SafeZip,
        index: usize,
        path: &str,
        limits: &SecurityLimits,
    ) -> Option<PartContent> {
        if self.count >= limits.max_zip_entries {
            warn!(part = %path, "too many drawing parts; skipping");
            return None;
        }
        let left = limits.max_drawing_bytes.saturating_sub(self.bytes);
        let packed_left = limits
            .max_drawing_input_bytes
            .saturating_sub(self.packed_bytes);
        let (data, packed) = zip
            .read_optional(index, path, left, packed_left)
            .map_err(|e| warn!(part = %path, err = %e, "unreadable drawing part; skipping"))
            .ok()?;
        self.count += 1;
        self.bytes += data.len() as u64;
        self.packed_bytes += packed;
        Some(match String::from_utf8(data) {
            Ok(text) => {
                let text: Arc<str> = text.into();
                PartContent {
                    bytes: text.clone().into(),
                    text: Some(text),
                }
            }
            Err(e) => PartContent {
                text: None,
                bytes: e.into_bytes().into(),
            },
        })
    }

    fn part(
        &mut self,
        zip: &mut SafeZip,
        path: &str,
        limits: &SecurityLimits,
    ) -> Option<Rc<PreservedPart>> {
        if let Some(part) = self.parts.get(path) {
            return part.clone();
        }
        let part = self.read(zip, path, limits).map(|mut content| {
            let content_type = self.content_type(zip, path, limits);
            let links = Rc::new(self.links(zip, path, limits));
            if links.dropped && !content_type.starts_with("image/") {
                let rels = links.xml.as_deref().unwrap_or_default();
                let fixed = content.text.as_ref();
                let fixed = fixed.and_then(|xml| crate::chart_parts::without_lost(xml, rels));
                if let Some(fixed) = fixed {
                    let text: Arc<str> = fixed.into();
                    content = PartContent {
                        bytes: text.clone().into(),
                        text: Some(text),
                    };
                }
            }
            Rc::new(PreservedPart {
                content,
                content_type,
                links,
            })
        });
        self.parts.insert(path.to_owned(), part.clone());
        part
    }

    /// Read the relationships of a part and check that their targets are readable.
    fn links(&mut self, zip: &mut SafeZip, path: &str, limits: &SecurityLimits) -> PartLinks {
        let (dir, _) = path.rsplit_once('/').unwrap_or(("", path));
        let rel_path = rels_path_of(path);
        if zip.drawing_part(&rel_path).is_none() {
            return PartLinks::default();
        }
        let content = self.read(zip, &rel_path, limits);
        let text = content.and_then(|c| c.text);
        let doc = text
            .as_ref()
            .and_then(|xml| parse_xml_safe(&rel_path, xml, limits).ok());
        let (Some(text), Some(doc)) = (&text, doc) else {
            return PartLinks {
                dropped: true,
                lost: true,
                ..Default::default()
            };
        };
        let mut links = PartLinks::default();
        let mut seen = HashSet::new();
        let (mut edits, mut moved) = (Vec::new(), Vec::new());
        for node in doc.root_element().children().filter(|n| n.is_element()) {
            if node
                .attribute("TargetMode")
                .is_some_and(|m| m.eq_ignore_ascii_case("external"))
            {
                continue;
            }
            let Some(target) = node.attribute_node("Target") else {
                continue;
            };
            // A target such as `#Sheet2!A1` is a place in this workbook.
            if target.value().starts_with('#') {
                continue;
            }
            let name = resolve_ooxml_target(dir, target.value()).ok();
            let Some(name) = name.filter(|name| {
                !self.damaged_charts.contains(name) && self.read(zip, name, limits).is_some()
            }) else {
                // Macros and embedded programs are left out on purpose.
                links.lost |= !is_ignored_active_part(&target.value().to_ascii_lowercase());
                links.dropped = true;
                edits.push((node.range(), String::new()));
                continue;
            };
            moved.push((
                target.range_value(),
                crate::table_xml::escape_xml_attr(&format!("/{name}")),
            ));
            if seen.insert(name.clone()) {
                links.names.push(name);
            }
        }
        // The drawing of a sheet is always saved in xl/drawings.
        if dir != "xl/drawings" && self.drawings.contains_key(path) {
            edits.extend(moved);
        }
        links.xml = Some(if edits.is_empty() {
            text.clone()
        } else {
            crate::drawing_shift::apply_edits(doc.input_text(), edits).into()
        });
        links
    }

    fn content_type(&mut self, zip: &mut SafeZip, path: &str, limits: &SecurityLimits) -> String {
        if self.types.is_none() {
            let mut types = HashMap::new();
            if let Ok(Some(xml)) = zip.read_utf8("[Content_Types].xml") {
                let doc = parse_xml_safe("[Content_Types].xml", &xml, limits).ok();
                for node in doc.iter().flat_map(|d| d.root_element().children()) {
                    let key = node.attribute("PartName").or(node.attribute("Extension"));
                    if let (Some(key), Some(value)) = (key, node.attribute("ContentType")) {
                        types.insert(key.to_ascii_lowercase(), value.to_owned());
                    }
                }
            }
            self.types = Some(types);
        }
        let name = format!("/{path}").to_ascii_lowercase();
        let extension = name.rsplit('.').next().unwrap_or_default();
        let types = self.types.as_ref();
        if let Some(ty) = types.and_then(|t| t.get(&name).or_else(|| t.get(extension))) {
            return ty.clone();
        }
        // Every part needs a type, or Excel refuses the saved workbook.
        match extension {
            "png" | "gif" | "bmp" | "tiff" | "jpeg" => format!("image/{extension}"),
            "jpg" => "image/jpeg".into(),
            "emf" | "wmf" => format!("image/x-{extension}"),
            "svg" => "image/svg+xml".into(),
            "xml" => "application/xml".into(),
            _ => "application/octet-stream".into(),
        }
    }

    /// Chart XML for one use of a chart. `None` if it is damaged or if charts
    /// already used up the limit; in that case the part itself is still kept.
    fn chart(
        &mut self,
        zip: &mut SafeZip,
        path: &str,
        anchor: DrawingAnchor,
        limits: &SecurityLimits,
    ) -> Option<(Arc<str>, ChartModel)> {
        let xml = self.part(zip, path, limits)?.content.text.clone();
        let Some(xml) = xml else {
            self.damaged_charts.insert(path.to_owned());
            return None;
        };
        self.chart_bytes = self.chart_bytes.saturating_add(xml.len() as u64);
        if self.chart_bytes > limits.max_drawing_bytes {
            warn!(part = %path, "too much chart data to show; skipping");
            return None;
        }
        match parse_chart_xml(path, &xml, anchor, limits) {
            Ok(model) => Some((xml, model)),
            Err(e) => {
                warn!(part = %path, err = %e, "damaged chart; skipping");
                self.damaged_charts.insert(path.to_owned());
                None
            }
        }
    }

    /// Read the charts of a sheet, before anything else takes their place.
    fn sheet_charts(
        &mut self,
        zip: &mut SafeZip,
        sheet_path: &str,
        rels: &HashMap<String, RelEntry>,
        limits: &SecurityLimits,
    ) {
        let targets = |rels: &HashMap<String, RelEntry>, path: &str, kind: &str| {
            let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
            let rels = rels.values();
            let rels = rels.filter(|rel| !rel.external && rel.rel_type.ends_with(kind));
            let paths = rels.filter_map(|rel| resolve_ooxml_target(dir, &rel.target).ok());
            let mut paths: Vec<String> = paths.collect();
            paths.sort_unstable();
            paths
        };
        for drawing in targets(rels, sheet_path, "/drawing") {
            if self.read(zip, &drawing, limits).is_none() {
                continue;
            }
            let rels = self.read(zip, &rels_path_of(&drawing), limits);
            let rels = rels.and_then(|c| parse_rels(&c.text?, limits).ok());
            let rels = rels.unwrap_or_default();
            for kind in ["/chart", "/chartEx"] {
                for chart in targets(&rels, &drawing, kind) {
                    self.part(zip, &chart, limits);
                }
            }
        }
    }

    /// Read the drawing of a sheet and everything it refers to. Returns false if
    /// some of it could not be read, in which case saving leaves that out.
    fn sheet_drawing(
        &mut self,
        zip: &mut SafeZip,
        path: &str,
        sheet: &mut Sheet,
        limits: &SecurityLimits,
    ) -> bool {
        let Some(xml) = self.read(zip, path, limits).and_then(|c| c.text) else {
            return false;
        };
        // Each sheet is saved with its own copy of the drawing.
        let reads = self.drawings.contains_key(path);
        if reads {
            let rels = self.drawings[path].xml.as_ref().map_or(0, |r| r.len());
            let size = (xml.len() + rels) as u64;
            if self.bytes.saturating_add(size) > limits.max_drawing_bytes {
                warn!(part = %path, "too much drawing data; skipping");
                return false;
            }
            self.bytes += size;
        }
        // Leave room for charts that are added later.
        if xml.len() as u64 > limits.max_entry_uncompressed_bytes / 16 * 15 {
            return false;
        }
        let Ok(doc) = parse_xml_safe(path, &xml, limits) else {
            return false;
        };
        if doc.descendants().count() > limits.max_xml_nodes / 16 * 15 {
            return false;
        }
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let rels = self.read(zip, &rels_path_of(path), limits);
        let rels = rels
            .and_then(|c| parse_rels(&c.text?, limits).ok())
            .unwrap_or_default();
        parse_drawing(zip, dir, &doc, &rels, sheet, self, limits);
        if !reads {
            self.drawings.insert(path.to_owned(), Rc::default());
            let links = Rc::new(self.links(zip, path, limits));
            self.drawings.insert(path.to_owned(), links);
        }
        let links = self.drawings[path].clone();
        let mut parts = crate::model::DrawingParts {
            rels: links.xml.clone().unwrap_or_default(),
            xml: xml.clone(),
            ..Default::default()
        };
        let mut lost = links.lost;
        let mut visited = HashSet::from([path.to_owned()]);
        let mut queue = links.names.clone();
        self.followed += 1 + queue.len();
        while let Some(name) = queue.pop() {
            if self.followed > limits.max_drawing_links {
                warn!(part = %path, "too many links between drawing parts; skipping");
                // Without their parts, the charts are saved like new ones.
                sheet.chart_paths.clear();
                sheet.chart_parts.clear();
                sheet.chart_colors.clear();
                return false;
            }
            if !visited.insert(name.clone()) {
                continue;
            }
            let Some(part) = self.part(zip, &name, limits) else {
                continue;
            };
            lost |= part.links.lost;
            self.followed += 1 + part.links.names.len();
            queue.extend(part.links.names.iter().cloned());
            if let Some(xml) = &part.links.xml {
                parts.files.insert(rels_path_of(&name), xml.clone().into());
            }
            if !sheet.chart_paths.contains(&name) {
                parts
                    .types
                    .insert(format!("/{name}"), part.content_type.clone());
                parts.files.insert(name, part.content.bytes.clone());
            }
        }
        parts.shape_theme = self.theme.clone().into();
        parts.read_shapes();
        sheet.drawing_parts = Some(Arc::new(parts));
        !lost
    }
}

fn rels_path_of(path: &str) -> String {
    match path.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{path}.rels"),
    }
}

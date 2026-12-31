// SPDX-License-Identifier: MPL-2.0
//! Select, move, copy, delete and change the charts of a sheet.
//!
//! All of this happens in the file of the chart, which is then read again. So what is on the
//! screen is what is saved, and settings that nothing here knows stay in the file.
#[path = "accessibility.rs"]
pub mod accessibility;
#[path = "worksheet_pictures.rs"]
pub(crate) mod worksheet_pictures;
pub use crate::chart_xml::Changeable;
use crate::{
    chart::{cells_text, series_of, source, source_block, MAX_TICKS},
    chart_look::{child, ChartLook, LegendPlace},
    chart_parts::{self, Frame, MAX_PART_BYTES, MAX_STORED_BYTES},
    chart_xml::{self as xml, Cells},
    drawing_shift::{
        apply_edits, drop_relationships, drop_unreachable, Axis, Edge, Edits, EMU_PER_PX,
    },
    model::*,
    security::{resolve_ooxml_target, SecurityLimits},
    table_xml::escape_xml_attr,
    EditSession, JadawelError, Result,
};
use roxmltree::{Document, Node};
use std::{collections::HashMap, sync::Arc};

pub const CHART_GONE_MESSAGE: &str = "This chart is not there any more.";
pub const CHART_FIXED_MESSAGE: &str =
    "Jadawel cannot change this setting in this kind of chart yet.";
pub const CHART_SHARED_MESSAGE: &str = "Two sheets share this chart, so it cannot be changed.";
pub const CHART_CELLS_MESSAGE: &str =
    "Give cells in one row or one column, such as B2:B10, with a number in at least one of them.";
pub const CHART_LABELS_MESSAGE: &str =
    "Give cells in one row or one column, such as A2:A10, or leave the field empty.";
pub const CHART_RANGE_MESSAGE: &str =
    "Give a range with the names in its first row and column, and numbers in the others.";
pub const CHART_NEGATIVE_MESSAGE: &str = "A pie chart cannot show negative values.";
pub const CHART_SCALE_MESSAGE: &str =
    "The axis needs a smallest value below the largest one, and a step above 0 that is not too small.";
pub const CHART_LAST_SERIES_MESSAGE: &str = "A chart needs at least one series.";
pub const CHARTS_FULL_MESSAGE: &str = "A sheet can have 128 charts.";

/// Excel shows as many points of one series.
const MAX_POINTS: u32 = 32_000;
/// The most series that a chart gets from a range.
const MAX_SERIES: u32 = 64;
const MAX_CHARTS: usize = 128;
/// No chart gets smaller than this, in pixels at 100%.
const LEAST_SIZE: f64 = 32.;

/// One change of a chart.
#[derive(Debug, Clone, PartialEq)]
pub enum ChartChange {
    Kind(ChartKind),
    Binning(crate::modern_chart::Bins),
    /// The colors of a map for its smallest, its middle and its largest value.
    MapColors([Color; 3]),
    /// Toggle a zero-based waterfall point between change and subtotal.
    Subtotal(usize),
    Trendline(usize, Option<Trend>, bool, bool),
    ErrorBars(usize, Option<Errors>),
    DataTable(bool),
    /// `None` for no title.
    Title(Option<String>),
    Legend(LegendPlace),
    /// Values at the points, or percentages of a pie.
    Labels(bool),
    /// Of the axis with the values (`true`) or with the categories.
    AxisShown(bool, bool),
    AxisTitle(bool, Option<String>),
    /// The smallest and the largest value on the axis, and the step. `None` fits the values.
    Scale {
        min: Option<f64>,
        max: Option<f64>,
        step: Option<f64>,
    },
    Grid(bool),
    /// The first category is on the right.
    FromRight(bool),
    /// The format of the numbers. `None`: as in the cells.
    Format(Option<String>),
    /// Of a series, or of a slice of a pie.
    Color(usize, Color),
    /// A range whose first row and column have the names. The series are its rows, or its
    /// columns.
    Range {
        cells: String,
        in_rows: bool,
    },
    /// Text, or a cell that has it.
    SeriesName(usize, String),
    SeriesValues(usize, String),
    /// The names of all points. Empty for numbers from 1.
    Categories(String),
    AddSeries {
        name: String,
        values: String,
    },
    RemoveSeries(usize),
    /// Change places with the next one.
    SwapSeries(usize),
}

/// One series, for somebody who changes it.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesInfo {
    /// What the legend shows.
    pub name: String,
    /// The cell that has the name, or the name itself.
    pub name_source: String,
    pub values: String,
    pub color: Color,
}

/// A chart, for somebody who changes it.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartInfo {
    pub kind: ChartKind,
    pub title: Option<String>,
    pub look: crate::chart_look::ChartLook,
    pub changeable: Changeable,
    /// The range with all names and values, if there is one.
    pub range: Option<String>,
    pub in_rows: bool,
    pub categories: String,
    pub series: Vec<SeriesInfo>,
    /// The names and colors of the slices of a pie.
    pub slices: Vec<(String, Color)>,
    /// The colors of a map for its smallest, its middle and its largest value.
    pub map_colors: Option<[Color; 3]>,
}

/// A chart that was copied, with everything that belongs to it.
#[derive(Debug, Clone)]
pub struct ChartCopy {
    xml: Arc<str>,
    /// The file that `files` belong to.
    path: String,
    files: Vec<(String, Arc<[u8]>, Option<String>)>,
    name: Option<String>,
    description: Option<String>,
    size: (f64, f64),
    /// [`EditSession::reference_state`] at the time of the copy.
    references: (u64, u64),
}

impl ChartCopy {
    /// Whether its series still are about the same cells.
    pub fn fits(&self, session: &EditSession) -> bool {
        self.references == session.reference_state()
    }
}

/// The charts of one sheet, while they are changed.
#[derive(Clone, PartialEq)]
pub(crate) struct Charts {
    models: Vec<ChartModel>,
    paths: Vec<String>,
    parts: Vec<Arc<str>>,
    colors: Vec<Vec<Option<Color>>>,
    baselines: Vec<Option<Arc<ChartModel>>>,
    drawing: Option<Arc<DrawingParts>>,
}

fn gone() -> JadawelError {
    JadawelError::MalformedContent(CHART_GONE_MESSAGE.into())
}

fn refused(message: &str) -> JadawelError {
    JadawelError::MalformedContent(message.into())
}

fn is_anchor(node: &Node<'_, '_>) -> bool {
    let name = node.tag_name().name();
    node.is_element() && matches!(name, "twoCellAnchor" | "oneCellAnchor" | "absoluteAnchor")
}

/// What a relationship leads to, inside the file.
fn target(rels: &Document<'_>, id: &str, dir: &str) -> Option<String> {
    let rel = rels
        .root_element()
        .children()
        .find(|n| n.attribute("Id") == Some(id))?;
    let target = rel.attribute("Target")?;
    resolve_ooxml_target(dir, target).ok()
}

fn chart_id<'a>(object: Node<'a, '_>) -> Option<&'a str> {
    let chart = object
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "chart")?;
    let id = chart.attributes().find(|a| a.name() == "id")?;
    Some(id.value())
}

impl Charts {
    pub(crate) fn of(wb: &Workbook, index: usize) -> Result<Self> {
        let sheet = wb.sheets.get(index).ok_or_else(gone)?;
        let mut charts = Self {
            models: sheet.charts.clone(),
            paths: sheet.chart_paths.clone(),
            parts: sheet.chart_parts.clone(),
            colors: sheet.chart_colors.clone(),
            baselines: sheet.chart_baselines.clone(),
            drawing: sheet.drawing_parts.clone(),
        };
        let known = charts.paths.len();
        if known == charts.models.len() {
            return Ok(charts);
        }
        // A chart that was made here gets its file now.
        let paths = chart_parts::paths(wb).swap_remove(index);
        let (xml, rels) = chart_parts::drawing(sheet, &paths)?;
        let mut drawing = charts.drawing.as_deref().cloned().unwrap_or_default();
        (drawing.xml, drawing.rels) = (xml.into(), rels.into());
        charts.drawing = Some(drawing.into());
        charts.paths = paths;
        charts.parts.truncate(known);
        charts.colors.resize(known, Vec::new());
        charts.baselines.resize(known, None);
        for at in known..charts.models.len() {
            let xml = chart_parts::generate(wb, sheet, at, true)?;
            charts.parts.push(xml.into());
            charts.colors.push(Vec::new());
            charts.baselines.push(None);
            charts.read(at, &wb.theme_colors)?;
        }
        Ok(charts)
    }

    /// Literal chart and axis titles, data labels, series and category names.
    /// Linked caches belong to the source cells and must never be edited here.
    fn literals(xml: &str) -> Result<Vec<(std::ops::Range<usize>, String)>> {
        let doc = Document::parse(xml).map_err(|_| gone())?;
        Ok(doc
            .descendants()
            .filter(|n| n.is_text())
            .filter_map(|n| {
                let parent = n.parent()?;
                let literal = parent.has_tag_name("t")
                    && parent.ancestors().any(|a| a.has_tag_name("rich"))
                    || parent.has_tag_name("v")
                        && (parent.parent().is_some_and(|a| a.has_tag_name("tx"))
                            || parent.ancestors().any(|a| a.has_tag_name("strLit")));
                literal.then(|| (n.range(), n.text().unwrap_or_default().to_owned()))
            })
            .collect())
    }

    pub(crate) fn texts(&self) -> impl Iterator<Item = (usize, usize, String)> + '_ {
        self.parts.iter().enumerate().flat_map(|(chart, xml)| {
            Self::literals(xml)
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .map(move |(i, (_, s))| (chart, i, s))
        })
    }

    pub(crate) fn correct(
        &mut self,
        wb: &Workbook,
        changes: std::collections::BTreeMap<usize, Vec<(usize, String)>>,
    ) -> Result<()> {
        let old = self.bytes();
        for (chart, items) in changes {
            let path = &self.paths[chart];
            if wb
                .sheets
                .iter()
                .flat_map(|s| &s.chart_paths)
                .filter(|p| p.eq_ignore_ascii_case(path))
                .count()
                > 1
            {
                return Err(refused(CHART_SHARED_MESSAGE));
            }
            let mut xml = self.parts[chart].to_string();
            let literals = Self::literals(&xml)?;
            for (i, value) in items.into_iter().rev() {
                xml.replace_range(literals[i].0.clone(), &chart_parts::escape(&value));
            }
            self.parts[chart] = xml.into();
            self.read(chart, &wb.theme_colors)?;
        }
        if chart_parts::stored_bytes(wb) + self.bytes().saturating_sub(old) > MAX_STORED_BYTES {
            return Err(crate::edit::drawings_too_large());
        }
        Ok(())
    }

    /// Read a chart again after a change of its file.
    fn read(&mut self, at: usize, theme: &[Color]) -> Result<()> {
        let (part, old) = (&self.parts[at], &self.models[at]);
        let limits = SecurityLimits::default();
        if part.len() > MAX_PART_BYTES {
            return Err(crate::edit::drawings_too_large());
        }
        let model = crate::parser::xlsx::parse_chart_xml(
            &self.paths[at],
            part,
            old.anchor.clone(),
            &limits,
        )?;
        let doc = Document::parse(part).map_err(|_| gone())?;
        self.colors[at] = crate::chart_look::colors(&doc, model.kind, theme);
        self.models[at] = model;
        self.baselines[at] = None;
        Ok(())
    }

    fn bytes(&self) -> usize {
        let parts: usize = self.parts.iter().map(|part| part.len()).sum();
        let drawing = self.drawing.iter().map(|d| {
            let files: usize = d.files.values().map(|file| file.len()).sum();
            d.xml.len() + d.rels.len() + files
        });
        parts + drawing.sum::<usize>()
    }

    pub(crate) fn put(self, sheet: &mut Sheet) {
        sheet.charts = self.models;
        sheet.chart_paths = self.paths;
        sheet.chart_parts = self.parts;
        sheet.chart_colors = self.colors;
        sheet.chart_baselines = self.baselines;
        sheet.drawing_parts = self.drawing;
    }

    /// Do something with the anchor of a chart.
    fn with_anchor<R>(
        &self,
        at: usize,
        act: impl FnOnce(&Document<'_>, Node<'_, '_>) -> R,
    ) -> Result<R> {
        let drawing = self.drawing.as_ref().ok_or_else(gone)?;
        let doc = Document::parse(&drawing.xml).map_err(|_| gone())?;
        let rels = Document::parse(&drawing.rels).map_err(|_| gone())?;
        // Charts that could not be read are not counted.
        let mut next = 0;
        for anchor in doc.root_element().children().filter(is_anchor) {
            for object in anchor.children().filter(Node::is_element) {
                let Some(object) = crate::chart_ex::frame(object) else {
                    continue;
                };
                let path = chart_id(object).and_then(|id| target(&rels, id, "xl/drawings"));
                if path.is_none() || path.as_ref() != self.paths.get(next) {
                    continue;
                }
                if next == at {
                    return Ok(act(&doc, anchor));
                }
                next += 1;
            }
        }
        Err(gone())
    }

    fn place(&mut self, sheet: &Sheet, at: usize, place: [f64; 4]) -> Result<()> {
        let anchor = anchor_at(sheet, place, LEAST_SIZE);
        let edits = self.with_anchor(at, |_, node| {
            // Both know their size, and one of them its cell.
            let mut edits = anchor_edits(node, &anchor);
            edits.extend(sized_edits(node, place, LEAST_SIZE));
            edits
        })?;
        let drawing = Arc::make_mut(self.drawing.as_mut().ok_or_else(gone)?);
        drawing.xml = apply_edits(&drawing.xml, edits).into();
        let read =
            |_: &Document<'_>, node: Node<'_, '_>| crate::parser::xlsx::parse_drawing_anchor(node);
        self.models[at].anchor = self.with_anchor(at, read)?;
        Ok(())
    }

    fn remove(&mut self, at: usize) -> Result<()> {
        let drawing = self.drawing.clone().ok_or_else(gone)?;
        let (xml, rels) = self.with_anchor(at, |doc, anchor| {
            let range = anchor.range();
            let rels = drop_relationships(doc, &drawing.rels, std::slice::from_ref(&range));
            (
                apply_edits(&drawing.xml, vec![(range, String::new())]),
                rels,
            )
        })?;
        let mut drawing = (*drawing).clone();
        (drawing.xml, drawing.rels) = (xml.into(), rels.into());
        drop_unreachable(&mut drawing);
        self.drawing = Some(drawing.into());
        self.models.remove(at);
        self.paths.remove(at);
        self.parts.remove(at);
        self.colors.remove(at);
        self.baselines.remove(at);
        Ok(())
    }
}

/// The cells at a place in pixels at 100%, from the start of the sheet.
fn anchor_at(sheet: &Sheet, [x, y, w, h]: [f64; 4], minimum: f64) -> [Edge; 4] {
    let edges = |rows: bool, start: f64, size: f64| {
        let axis = Axis::new(sheet, rows);
        let last = if rows { MAX_EXCEL_ROWS } else { MAX_EXCEL_COLS } - 1;
        // The end of the last cell but one, because an edge is inside a cell.
        let end = axis.position(Edge {
            index: last,
            offset: 0,
        });
        let emu = |px: f64| (px.max(0.) * EMU_PER_PX).round() as i64;
        let size = emu(size.max(minimum)).min(end);
        let start = emu(start).min(end - size);
        [axis.edge(start), axis.edge(start + size)]
    };
    let [left, right] = edges(false, x, w);
    let [top, bottom] = edges(true, y, h);
    [left, top, right, bottom]
}

fn px(edge: Edge) -> f32 {
    (edge.offset as f64 / EMU_PER_PX) as f32
}

/// Move an anchor in its own way: by its cells, or by its place and size.
fn anchor_edits(node: Node<'_, '_>, [left, top, right, bottom]: &[Edge; 4]) -> Edits {
    let text = &node.document().input_text()[node.range()];
    let name = text[1..].split(|c: char| c.is_whitespace() || matches!(c, '/' | '>'));
    let name = name.into_iter().next().unwrap_or_default();
    let p = name.rfind(':').map_or("", |at| &name[..=at]);
    let corner = |tag: &str, col: &Edge, row: &Edge| {
        format!(
            "<{p}{tag}><{p}col>{}</{p}col><{p}colOff>{}</{p}colOff><{p}row>{}</{p}row><{p}rowOff>{}</{p}rowOff></{p}{tag}>",
            col.index, col.offset, row.index, row.offset
        )
    };
    let mut edits = Edits::new();
    if let Some(from) = child(node, "from") {
        edits.push((from.range(), corner("from", left, top)));
    }
    if let Some(to) = child(node, "to") {
        edits.push((to.range(), corner("to", right, bottom)));
    }
    edits
}

/// For an anchor that has a size of its own, or no cells at all.
fn sized_edits(node: Node<'_, '_>, [x, y, w, h]: [f64; 4], minimum: f64) -> Edits {
    let (w, h) = (w.max(minimum), h.max(minimum));
    let emu = |px: f64| (px.max(0.) * EMU_PER_PX).round() as i64;
    let mut edits = Edits::new();
    let mut set = |of: &str, name: &str, value: i64| {
        let attribute = child(node, of).and_then(|n| n.attribute_node(name));
        edits.extend(attribute.map(|a| (a.range_value(), value.to_string())));
    };
    set("ext", "cx", emu(w));
    set("ext", "cy", emu(h));
    set("pos", "x", emu(x));
    set("pos", "y", emu(y));
    set("off", "x", emu(x));
    set("off", "y", emu(y));
    edits
}

/// `=Sheet!$A$1` as the file has it. A range without a sheet is on `sheet`.
fn read_cells(book: &Workbook, sheet: &Sheet, typed: &str) -> Option<(String, u32)> {
    let typed = typed.trim();
    let typed = typed.strip_prefix('=').unwrap_or(typed).trim();
    if typed.is_empty() {
        return None;
    }
    let (of, range) = source(book, sheet, typed)?;
    let count = (range.end_row - range.start_row).max(range.end_col - range.start_col) + 1;
    let text = match typed.contains('[') {
        true => typed.to_owned(),
        false => cells_text(of, range),
    };
    Some((text, count))
}

/// The same cells without what nobody has to read: `$` and the name of this sheet.
fn shown_cells(book: &Workbook, sheet: &Sheet, formula: &str) -> String {
    if formula.contains('[') || source(book, sheet, formula).is_none() {
        return formula.to_owned();
    }
    let (name, cells) = match formula.rsplit_once('!') {
        Some((name, cells)) => (Some(name), cells),
        None => (None, formula),
    };
    let cells = cells.replace('$', "");
    let plain = name.map(|name| {
        let inner = name.strip_prefix('\'').and_then(|n| n.strip_suffix('\''));
        inner.map_or(name.to_owned(), |inner| inner.replace("''", "'"))
    });
    match (name, plain) {
        (Some(name), Some(plain)) if !plain.eq_ignore_ascii_case(&sheet.name) => {
            format!("{name}!{cells}")
        }
        _ => cells,
    }
}

/// The sheet and the range of a table of names and numbers, such as `Sales!A1:C5`.
fn read_block<'a>(
    book: &'a Workbook,
    sheet: &'a Sheet,
    typed: &str,
) -> Option<(&'a Sheet, MergedRange)> {
    let typed = typed.trim();
    let typed = typed.strip_prefix('=').unwrap_or(typed).trim();
    let (of, cells) = match typed.rsplit_once('!') {
        Some((name, cells)) => {
            let inner = name.strip_prefix('\'').and_then(|n| n.strip_suffix('\''));
            let name = inner.unwrap_or(name).replace("''", "'");
            let mut sheets = book.sheets.iter();
            let of = sheets.find(|s| s.name.eq_ignore_ascii_case(&name))?;
            (of, cells)
        }
        None => (sheet, typed),
    };
    Some((of, parse_range_ref(cells)?))
}

/// The range that a chart was made of, and whether its series are rows.
fn block_of(book: &Workbook, sheet: &Sheet, chart: &ChartModel) -> Option<(String, bool)> {
    let at = |formula: &Option<String>| source(book, sheet, formula.as_deref()?);
    let first = chart.series.first()?;
    let last = chart.series.last()?;
    let (of, names) = match &first.categories_formula {
        Some(f) => crate::chart::source_block(book, sheet, f)?,
        None if chart.kind.modern() => at(&first.values_formula)?,
        None => return None,
    };
    let (_, end) = at(&last.size_formula).or_else(|| at(&last.values_formula))?;
    let (_, start) = at(&first.name_formula)?;
    let (top, left) = (
        names.start_row.min(start.start_row),
        names.start_col.min(start.start_col),
    );
    let block = MergedRange::clamped(top, left, end.end_row, end.end_col);
    let is_same = |in_rows: &bool| {
        let Some(mut series) = series_of(
            book,
            of,
            block,
            if chart.kind.modern() {
                chart.kind
            } else {
                ChartKind::Column
            },
            *in_rows,
        ) else {
            return false;
        };
        crate::chart::configure(chart.kind, &mut series);
        let same = |a: &Option<String>, b: &Option<String>| match (at(a), at(b)) {
            (Some((one, a)), Some((two, b))) => std::ptr::eq(one, two) && a == b,
            (None, None) if chart.kind.modern() => a == b,
            _ => false,
        };
        series.len() == chart.series.len()
            && series.iter().zip(&chart.series).all(|(new, old)| {
                same(&new.name_formula, &old.name_formula)
                    && same(&new.categories_formula, &old.categories_formula)
                    && same(&new.values_formula, &old.values_formula)
            })
    };
    let in_rows = [false, true].into_iter().find(is_same)?;
    let text = shown_cells_of(sheet, of, block);
    Some((text, in_rows))
}

fn shown_cells_of(sheet: &Sheet, of: &Sheet, range: MergedRange) -> String {
    let text = cells_text(of, range);
    let (name, cells) = text.rsplit_once('!').unwrap_or(("", &text));
    let cells = cells.replace('$', "");
    match std::ptr::eq(sheet, of) {
        true => cells,
        false => format!("{name}!{cells}"),
    }
}

/// Files that belong to a chart, such as its colors, a text box or a copy of its values.
fn related(drawing: &DrawingParts, path: &str) -> Vec<(String, Arc<[u8]>, Option<String>)> {
    let mut found: Vec<(String, Arc<[u8]>, Option<String>)> = Vec::new();
    let mut queue = vec![path.to_owned()];
    let mut next = 0;
    while let Some(path) = queue.get(next).cloned() {
        next += 1;
        let Some((dir, file)) = path.rsplit_once('/') else {
            continue;
        };
        let rels = format!("{dir}/_rels/{file}.rels");
        let Some(bytes) = drawing.files.get(&rels) else {
            continue;
        };
        found.push((rels, bytes.clone(), None));
        let text = std::str::from_utf8(bytes).unwrap_or_default();
        let Ok(doc) = Document::parse(text) else {
            continue;
        };
        for rel in doc.root_element().children().filter(Node::is_element) {
            let target = rel
                .attribute("Target")
                .map(|t| resolve_ooxml_target(dir, t));
            let Some(Ok(target)) = target else { continue };
            if queue.contains(&target) {
                continue;
            }
            if let Some(bytes) = drawing.files.get(&target) {
                let kind = drawing.types.get(&format!("/{target}")).cloned();
                found.push((target.clone(), bytes.clone(), kind));
                queue.push(target);
            }
        }
    }
    found
}

/// A name that no part has yet: `style1.xml` becomes `style1_2.xml`.
fn free_name(used: &mut std::collections::HashSet<String>, path: &str) -> String {
    let (stem, extension) = path.rsplit_once('.').unwrap_or((path, "xml"));
    let mut number = 2;
    loop {
        let name = format!("{stem}_{number}.{extension}");
        if used.insert(name.to_ascii_lowercase()) {
            return name;
        }
        number += 1;
    }
}

impl EditSession {
    /// Change the charts of a sheet, or nothing at all if that fails.
    fn change_charts(
        &mut self,
        index: usize,
        change: impl FnOnce(&Workbook, &Sheet, &mut Charts) -> Result<()>,
    ) -> Result<()> {
        self.ensure_editable()?;
        let wb = self.workbook();
        let mut charts = Charts::of(wb, index)?;
        let (before, old) = (charts.clone(), charts.bytes());
        change(wb, &wb.sheets[index], &mut charts)?;
        if charts == before {
            return Ok(());
        }
        let grown = charts.bytes().saturating_sub(old);
        if grown > 0 && chart_parts::stored_bytes(wb) + grown > MAX_STORED_BYTES {
            return Err(crate::edit::drawings_too_large());
        }
        self.replace_sheet(index, |sheet| charts.put(sheet));
        Ok(())
    }

    /// Put a chart at another place, or give it another size: its start, its top, its width
    /// and its height in pixels at 100%, as [`crate::layout::GridLayout::place_of`] has them.
    #[tracing::instrument(skip_all, fields(sheet_index = index))]
    pub fn place_chart(&mut self, index: usize, chart: usize, place: [f64; 4]) -> Result<()> {
        self.check_permission(index, crate::edit::SheetPermission::Objects)?;
        if place.iter().any(|n| !n.is_finite()) {
            return Err(gone());
        }
        self.change_charts(index, |_, sheet, charts| {
            if chart >= charts.models.len() {
                return Err(gone());
            }
            charts.place(sheet, chart, place)
        })
    }

    #[tracing::instrument(skip_all, fields(sheet_index = index))]
    pub fn delete_chart(&mut self, index: usize, chart: usize) -> Result<()> {
        self.check_permission(index, crate::edit::SheetPermission::Objects)?;
        self.change_charts(index, |_, _, charts| {
            if chart >= charts.models.len() {
                return Err(gone());
            }
            charts.remove(chart)
        })
    }

    /// A copy for [`Self::paste_chart`]. `size` is its width and height in pixels at 100%.
    #[tracing::instrument(skip_all, fields(sheet_index = index))]
    pub fn copy_chart(&self, index: usize, chart: usize, size: (f64, f64)) -> Result<ChartCopy> {
        let charts = Charts::of(self.workbook(), index)?;
        let path = charts.paths.get(chart).ok_or_else(gone)?.clone();
        let (name, description) = charts.with_anchor(chart, |_, anchor| {
            let about = anchor
                .descendants()
                .find(|n| n.is_element() && n.tag_name().name() == "cNvPr");
            let text = |name| about.and_then(|n| n.attribute(name)).map(str::to_owned);
            (text("name"), text("descr"))
        })?;
        let files = charts.drawing.as_deref().map(|d| related(d, &path));
        Ok(ChartCopy {
            // With the values of now, for cells that are gone when it is pasted.
            xml: charts.parts[chart].clone(),
            path,
            files: files.unwrap_or_default(),
            name,
            description: description.filter(|text| !text.is_empty()),
            size,
            references: self.reference_state(),
        })
    }

    /// Add a copied chart with its corner at `at`, and return its number.
    #[tracing::instrument(skip_all, fields(sheet_index = index))]
    pub fn paste_chart(&mut self, index: usize, copy: &ChartCopy, at: (f64, f64)) -> Result<usize> {
        self.check_permission(index, crate::edit::SheetPermission::Objects)?;
        let mut number = 0;
        self.change_charts(index, |wb, sheet, charts| {
            number = charts.models.len();
            if number >= MAX_CHARTS {
                return Err(refused(CHARTS_FULL_MESSAGE));
            }
            let mut used = chart_parts::reserved(wb);
            used.extend(charts.paths.iter().map(|path| path.to_ascii_lowercase()));
            let prefix = format!("chart{}", index + 1);
            let extended = crate::chart_ex::is_extended(&copy.xml);
            let file = if extended {
                chart_parts::allocate_extended(&mut used, &mut 1)
            } else {
                chart_parts::allocate(&mut used, &prefix, &mut 1)
            };
            let path = format!("xl/charts/{file}");

            // Excel refuses two charts with one file for their colors. Pictures can be shared.
            let mut names = HashMap::from([(copy.path.clone(), path.clone())]);
            for (old, bytes, kind) in &copy.files {
                if old.ends_with(".rels") {
                    continue;
                }
                let is_picture = kind.as_ref().is_some_and(|kind| kind.starts_with("image/"));
                let drawings = wb.sheets.iter().filter_map(|s| s.drawing_parts.as_ref());
                let mut there = drawings.filter_map(|d| d.files.get(old));
                let is_same = there.all(|other| other == bytes);
                let name = match is_picture && is_same {
                    true => old.clone(),
                    false => free_name(&mut used, old),
                };
                names.insert(old.clone(), name);
            }
            let mut drawing = charts.drawing.as_deref().cloned().unwrap_or_default();
            for (old, bytes, kind) in &copy.files {
                let Some(owner) = old.strip_suffix(".rels") else {
                    let name = names[old].clone();
                    if let Some(kind) = kind {
                        drawing.types.insert(format!("/{name}"), kind.clone());
                    }
                    drawing.files.insert(name, bytes.clone());
                    continue;
                };
                let owner = owner.replacen("/_rels/", "/", 1);
                let Some((dir, _)) = owner.rsplit_once('/') else {
                    continue;
                };
                let text = std::str::from_utf8(bytes).unwrap_or_default();
                let doc = Document::parse(text).map_err(|_| gone())?;
                let mut edits = Edits::new();
                for rel in doc.root_element().children().filter(Node::is_element) {
                    let Some(target) = rel.attribute_node("Target") else {
                        continue;
                    };
                    let to = resolve_ooxml_target(dir, target.value()).ok();
                    if let Some(name) = to.and_then(|to| names.get(&to)) {
                        let name = escape_xml_attr(name);
                        edits.push((target.range_value(), format!("/{name}")));
                    }
                }
                let new = names.get(&owner).unwrap_or(&owner);
                let (dir, file) = new.rsplit_once('/').unwrap_or(("", new));
                let text = apply_edits(text, edits);
                let bytes = Arc::from(text.into_bytes());
                drawing
                    .files
                    .insert(format!("{dir}/_rels/{file}.rels"), bytes);
            }

            let (w, h) = copy.size;
            let [left, top, right, bottom] = anchor_at(sheet, [at.0, at.1, w, h], LEAST_SIZE);
            let anchor = DrawingAnchor {
                from_row: top.index,
                from_col: left.index,
                to_row: bottom.index,
                to_col: right.index,
                from_offset: (px(left), px(top)),
                to_offset: (px(right), px(bottom)),
                ..Default::default()
            };
            let frame = Frame {
                anchor: &anchor,
                path: &path,
                extended,
                name: copy.name.as_deref(),
                description: copy.description.as_deref(),
            };
            let (xml, rels) = match drawing.xml.is_empty() {
                true => chart_parts::empty_drawing(),
                false => (drawing.xml.to_string(), drawing.rels.to_string()),
            };
            let rels = match rels.is_empty() {
                true => chart_parts::empty_drawing().1,
                false => rels,
            };
            let (xml, rels) = chart_parts::append_frames(xml, rels, std::slice::from_ref(&frame))?;
            (drawing.xml, drawing.rels) = (xml.into(), rels.into());
            charts.drawing = Some(drawing.into());
            charts.models.push(ChartModel {
                anchor,
                ..Default::default()
            });
            charts.paths.push(path);
            charts.parts.push(copy.xml.clone());
            charts.colors.push(Vec::new());
            charts.baselines.push(None);
            charts.read(number, &wb.theme_colors)
        })?;
        Ok(number)
    }

    /// What there is to say about a chart to somebody who changes it.
    pub fn chart_info(&self, index: usize, chart: usize) -> Option<ChartInfo> {
        let book = self.workbook();
        let sheet = book.sheets.get(index)?;
        let model = sheet.charts.get(chart)?;
        let shown = model.resolved(book, sheet);
        let own = sheet.chart_colors.get(chart);
        let color = |at: usize, pie: bool| {
            let own = own.and_then(|colors| *colors.get(at)?);
            own.unwrap_or_else(|| crate::chart::series_color(at, pie))
        };
        let cells = |formula: &Option<String>| {
            let formula = formula.as_deref();
            formula.map_or_else(String::new, |f| shown_cells(book, sheet, f))
        };
        let series = shown.series.iter().enumerate().map(|(at, series)| {
            let name = series.name.clone().unwrap_or_default();
            SeriesInfo {
                name_source: match &series.name_formula {
                    Some(_) => format!("={}", cells(&series.name_formula)),
                    None => name.clone(),
                },
                name,
                values: cells(&series.values_formula),
                color: color(at, false),
            }
        });
        let slices = shown
            .series
            .first()
            .filter(|_| model.kind == ChartKind::Pie);
        let slices = slices.iter().flat_map(|series| {
            (0..series.cached_values.len()).map(|at| {
                let name = series.cached_categories.get(at).cloned();
                let name = name.filter(|name| !name.trim().is_empty());
                let name = name.unwrap_or_else(|| (at + 1).to_string());
                (name, color(at, true))
            })
        });
        let changeable = if model.kind.modern() {
            Changeable {
                data: !model.series.is_empty(),
                axes: false,
            }
        } else {
            match sheet.chart_parts.get(chart) {
                Some(part) => xml::changeable(part),
                // It was made here.
                None => Changeable {
                    data: !model.series.is_empty(),
                    axes: !model.series.is_empty()
                        && !matches!(
                            model.kind,
                            ChartKind::Pie
                                | ChartKind::Doughnut
                                | ChartKind::Combo
                                | ChartKind::StockVolumeHlc
                                | ChartKind::StockVolumeOhlc
                        )
                        && !model.kind.xy(),
                },
            }
        };
        let (range, in_rows) = block_of(book, sheet, model).unzip();
        Some(ChartInfo {
            kind: model.kind,
            title: model.display_title(book, sheet),
            look: model.look.clone(),
            changeable,
            range,
            in_rows: in_rows.unwrap_or(false),
            categories: model
                .series
                .first()
                .map_or_else(String::new, |s| cells(&s.categories_formula)),
            series: series.collect(),
            slices: slices.collect(),
            map_colors: (model.kind == ChartKind::RegionMap).then(|| {
                let own = model.series.first().and_then(|s| s.modern.map_colors);
                own.unwrap_or(crate::modern_chart::MAP_COLORS)
            }),
        })
    }

    /// How many series a chart loses for good when it becomes one of this kind. Once the
    /// workbook is saved and opened again, nothing brings them back.
    pub fn series_lost(&self, index: usize, chart: usize, kind: ChartKind) -> usize {
        let sheet = self.workbook().sheets.get(index);
        let model = sheet.and_then(|sheet| sheet.charts.get(chart));
        model
            .filter(|model| !model.kind.modern() && has_one_series(kind))
            .map_or(0, |model| model.series.len().saturating_sub(1))
    }

    /// Apply the same XML edit as commit without changing the workbook or history.
    #[tracing::instrument(skip_all, fields(sheet_index = index, chart_index = chart))]
    pub fn preview_chart(
        &self,
        index: usize,
        chart: usize,
        change: &ChartChange,
    ) -> Result<crate::layout::ChartPreview> {
        let book = self.workbook();
        self.ensure_editable()?;
        let mut charts = Charts::of(book, index)?;
        charts.change(book, &book.sheets[index], chart, change)?;
        Ok(crate::layout::ChartPreview::Content(
            chart,
            Box::new(charts.models.swap_remove(chart)),
            charts.colors.swap_remove(chart),
        ))
    }

    #[tracing::instrument(skip_all, fields(sheet_index = index, chart_index = chart))]
    pub fn change_chart(&mut self, index: usize, chart: usize, change: &ChartChange) -> Result<()> {
        self.check_permission(index, crate::edit::SheetPermission::Objects)?;
        let sheet = self.workbook().sheets.get(index);
        let old = sheet.and_then(|s| s.charts.get(chart)).map(|c| c.kind);
        self.change_charts(index, |book, sheet, charts| {
            charts.change(book, sheet, chart, change)
        })?;
        if let (Some(old), ChartChange::Kind(new)) = (old, change) {
            tracing::info!(
                from_modern = old.modern(),
                to_modern = new.modern(),
                "changed the kind of a chart"
            );
        }
        Ok(())
    }
}

impl Charts {
    fn change(
        &mut self,
        book: &Workbook,
        sheet: &Sheet,
        chart: usize,
        change: &ChartChange,
    ) -> Result<()> {
        if chart >= self.models.len() {
            return Err(gone());
        }
        let path = self.paths[chart].to_ascii_lowercase();
        let all = book.sheets.iter().flat_map(|s| &s.chart_paths);
        if all.filter(|p| p.to_ascii_lowercase() == path).count() > 1 {
            return Err(refused(CHART_SHARED_MESSAGE));
        }
        match change {
            ChartChange::Kind(kind) if kind.modern() != self.models[chart].kind.modern() => {
                return self.convert(book, sheet, chart, *kind);
            }
            _ => {}
        }
        let mut part = self.parts[chart].to_string();
        change_part(book, sheet, &self.models[chart], &mut part, change)?;
        self.parts[chart] = part.into();
        self.read(chart, &book.theme_colors)
    }

    /// Between the charts of the first and of the second kind of file. The chart gets a new
    /// file, and stays where it is with its name, its description, its title and its cells.
    fn convert(
        &mut self,
        book: &Workbook,
        sheet: &Sheet,
        at: usize,
        kind: ChartKind,
    ) -> Result<()> {
        let old = &self.models[at];
        let can = old.kind.modern() || xml::changeable(&self.parts[at]).data;
        if !can || old.series.is_empty() {
            return Err(refused(CHART_FIXED_MESSAGE));
        }
        let part = converted(book, sheet, old, &self.colors[at], kind)?;
        let mut used = chart_parts::reserved(book);
        used.extend(self.paths.iter().map(|path| path.to_ascii_lowercase()));
        let file = if kind.modern() {
            chart_parts::allocate_extended(&mut used, &mut 1)
        } else {
            let number = book.sheets.iter().position(|s| std::ptr::eq(s, sheet));
            let prefix = format!("chart{}", number.unwrap_or(0) + 1);
            chart_parts::allocate(&mut used, &prefix, &mut 1)
        };
        let mut drawing = self.drawing.as_deref().cloned().ok_or_else(gone)?;
        let (xml, rels) = self
            .with_anchor(at, |doc, anchor| {
                reframed(doc, &drawing.rels, anchor, &file, kind.modern())
            })?
            .ok_or_else(gone)?;
        (drawing.xml, drawing.rels) = (xml.into(), rels.into());
        // The colors, the style and the workbook of the old file are of no use to the new one.
        drop_unreachable(&mut drawing);
        self.drawing = Some(drawing.into());
        self.paths[at] = format!("xl/charts/{file}");
        self.parts[at] = part.into();
        self.read(at, &book.theme_colors)
    }
}

/// The drawing and its relationships with another file for the chart in `anchor`. Charts of
/// the second kind had a picture beside them for older programs, which goes with the old one.
fn reframed(
    doc: &Document<'_>,
    rels: &str,
    anchor: Node<'_, '_>,
    file: &str,
    extended: bool,
) -> Option<(String, String)> {
    let source = doc.input_text();
    let (object, frame) = anchor.children().find_map(|object| {
        let frame = crate::chart_ex::frame(object)?;
        chart_id(frame).map(|_| (object, frame))
    })?;
    let id = chart_id(frame)?;
    let data = frame
        .descendants()
        .find(|n| n.has_tag_name("graphicData"))?;
    let (uri, tag, kind) = if extended {
        (crate::chart_ex::CX, "cx", crate::chart_ex::REL)
    } else {
        (chart_parts::C, "c", chart_parts::REL)
    };
    let (all, data) = (frame.range(), data.range());
    let mut text = format!(
        r#"{}<a:graphicData xmlns:a="{}" uri="{uri}"><{tag}:chart xmlns:{tag}="{uri}" xmlns:r="{}" r:id="{}"/></a:graphicData>{}"#,
        &source[all.start..data.start],
        chart_parts::A,
        chart_parts::R,
        escape_xml_attr(id),
        &source[data.end..all.end]
    );
    // Names that were declared around the frame go with it.
    let end = text[1..].find(|c: char| c.is_whitespace() || matches!(c, '/' | '>'))? + 1;
    let open = text[..text.find('>')?].to_owned();
    for name in frame.namespaces() {
        let is_known = anchor
            .namespaces()
            .any(|n| n.name() == name.name() && n.uri() == name.uri());
        let attribute = name
            .name()
            .map_or_else(|| " xmlns=".to_owned(), |n| format!(" xmlns:{n}="));
        if !is_known && !open.contains(&attribute) {
            let new = format!(r#"{attribute}"{}""#, escape_xml_attr(name.uri()));
            text.insert_str(end, &new);
        }
    }
    let pictures: Vec<_> = object
        .children()
        .filter(|n| n.has_tag_name("Fallback"))
        .map(|n| n.range())
        .collect();
    let rels = drop_relationships(doc, rels, &pictures);
    let links = Document::parse(&rels).ok()?;
    let link = links
        .root_element()
        .children()
        .find(|n| n.attribute("Id") == Some(id))?;
    let edits = vec![
        (link.attribute_node("Type")?.range_value(), kind.to_owned()),
        (
            link.attribute_node("Target")?.range_value(),
            format!("../charts/{file}"),
        ),
    ];
    let new = apply_edits(&rels, edits);
    Some((apply_edits(source, vec![(object.range(), text)]), new))
}

/// Whether the file of such a chart holds only one series.
fn has_one_series(kind: ChartKind) -> bool {
    kind.modern() && kind != ChartKind::BoxWhisker
}

/// The file of a chart that becomes one of the other kind of file. What only the old kind
/// can have, such as a trend line or an axis of its own, is not in it.
fn converted(
    book: &Workbook,
    sheet: &Sheet,
    old: &ChartModel,
    colors: &[Option<Color>],
    kind: ChartKind,
) -> Result<String> {
    let mut series = old.series.clone();
    if has_one_series(kind) {
        // The others are not drawn in this kind.
        series.truncate(1);
    }
    if matches!(kind, ChartKind::Unknown | ChartKind::Surface) {
        return Err(refused(CHART_FIXED_MESSAGE));
    }
    if !kind.accepts(series.len()) {
        return Err(refused(CHART_RANGE_MESSAGE));
    }
    let is_pie = |kind: ChartKind| matches!(kind, ChartKind::Pie | ChartKind::Doughnut);
    for (at, s) in series.iter_mut().enumerate() {
        let color = match old.kind.modern() {
            true => s.modern.color,
            false => colors
                .get(at)
                .copied()
                .flatten()
                .filter(|_| !is_pie(old.kind)),
        };
        let values = s.values_formula.as_deref();
        let values = values.and_then(|f| source(book, sheet, f));
        let in_rows = values.is_some_and(|(_, range)| {
            range.start_row == range.end_row && range.start_col != range.end_col
        });
        if !kind.modern() {
            // The names of the groups have no place there. Those of the points have.
            let names = s.categories_formula.as_deref();
            if let Some((of, mut range)) = names.and_then(|f| source_block(book, sheet, f)) {
                if in_rows {
                    range.start_row = range.end_row;
                } else if range.start_row != range.end_row {
                    range.start_col = range.end_col;
                }
                s.categories_formula = Some(cells_text(of, range));
            }
        }
        s.modern = crate::modern_chart::Options {
            in_rows: in_rows && kind.modern(),
            color,
            ..Default::default()
        };
    }
    crate::chart::configure(kind, &mut series);
    let title = old.display_title(book, sheet);
    let model = ChartModel {
        kind,
        show_legend: old.show_legend,
        look: ChartLook {
            has_no_title: title.is_none(),
            legend: old.look.legend,
            labels: old.look.labels.filter(|shows| *shows),
            ..Default::default()
        },
        title,
        series,
        anchor: old.anchor.clone(),
        ..Default::default()
    };
    let mut new = model.workbook_cache(book, sheet);
    let is_empty = |s: &ChartSeries| s.too_large || s.missing.len() >= s.cached_values.len();
    if new.series.iter().any(is_empty) {
        return Err(refused(CHART_CELLS_MESSAGE));
    }
    check_pie(kind, &new.series)?;
    check_modern(kind, &new.series)?;
    if kind == ChartKind::Waterfall {
        for s in &mut new.series {
            let names = s.cached_categories.iter().enumerate();
            let totals = names.filter(|(_, name)| crate::chart::is_total(name));
            s.modern.subtotals = totals.map(|(at, _)| at).collect();
        }
    }
    let colors: Vec<_> = new.series.iter().map(|s| s.modern.color).collect();
    let look = new.look.clone();
    let mut part = chart_parts::fresh(book, sheet, new)?;
    if kind.modern() {
        return Ok(part);
    }
    if look.has_no_title {
        xml::set_title(&mut part, None)?;
    }
    let place = match old.show_legend {
        true => look.legend,
        false => LegendPlace::Hidden,
    };
    xml::set_legend(&mut part, place)?;
    if look.labels == Some(true) {
        xml::set_labels(&mut part, true, None)?;
    }
    if !is_pie(kind) {
        for (at, color) in colors.into_iter().enumerate() {
            if let Some(color) = color {
                xml::set_color(&mut part, at, color)?;
            }
        }
    }
    Ok(part)
}

/// The series with the values of now, as the file has them.
fn with_values(
    book: &Workbook,
    sheet: &Sheet,
    old: &ChartModel,
    series: Vec<ChartSeries>,
) -> Vec<ChartSeries> {
    let (plot_hidden, blanks) = old
        .series
        .first()
        .map_or((false, ChartBlanks::Gap), |s| (s.plot_hidden, s.blanks));
    let series = series.into_iter().map(|series| ChartSeries {
        plot_hidden,
        blanks,
        ..series
    });
    let model = ChartModel {
        series: series.collect(),
        ..Default::default()
    };
    model.workbook_cache(book, sheet).series
}

fn check_pie(kind: ChartKind, series: &[ChartSeries]) -> Result<()> {
    let mut values = series.iter().flat_map(|s| &s.cached_values);
    if kind == ChartKind::Pie && values.any(|v| *v < 0.) {
        return Err(refused(CHART_NEGATIVE_MESSAGE));
    }
    Ok(())
}

/// Parts of a whole cannot be less than nothing.
fn check_modern(kind: ChartKind, series: &[ChartSeries]) -> Result<()> {
    let is_whole = matches!(
        kind,
        ChartKind::Funnel | ChartKind::Treemap | ChartKind::Sunburst
    );
    let mut values = series.iter().flat_map(|s| &s.cached_values);
    if is_whole && values.any(|v| *v < 0.) {
        return Err(refused(CHART_RANGE_MESSAGE));
    }
    Ok(())
}

fn change_part(
    book: &Workbook,
    sheet: &Sheet,
    model: &ChartModel,
    part: &mut String,
    change: &ChartChange,
) -> Result<()> {
    use ChartChange as C;
    let modern = model.kind.modern();
    let is_map = model.kind == ChartKind::RegionMap;
    let can = if modern {
        Changeable {
            data: !model.series.is_empty(),
            axes: false,
        }
    } else {
        xml::changeable(part)
    };
    let is_allowed = match change {
        C::Title(_) | C::Legend(_) => true,
        C::AxisShown(..)
        | C::AxisTitle(..)
        | C::Scale { .. }
        | C::Grid(_)
        | C::FromRight(_)
        | C::Format(_) => can.axes,
        _ => can.data,
    };
    if !is_allowed {
        return Err(refused(CHART_FIXED_MESSAGE));
    }
    let format = model.number_format(book, sheet).unwrap_or("General");
    let text = |text: &Option<String>| {
        let text = text.as_deref().map(str::trim);
        text.filter(|text| !text.is_empty()).map(str::to_owned)
    };
    // A name is the text of a cell, or typed.
    let named = |typed: &str| {
        let typed = typed.trim();
        let cell = read_cells(book, sheet, typed).filter(|(_, count)| *count == 1);
        // `B2` can be a name. `=B2` and `Sales!B2` are cells.
        let is_cell = typed.starts_with('=') || typed.contains('!');
        match cell.filter(|_| is_cell) {
            Some((formula, _)) => (None, Some(formula)),
            None => (Some(typed.to_owned()).filter(|t| !t.is_empty()), None),
        }
    };
    let line = |typed: &str, message: &str| {
        read_cells(book, sheet, typed)
            .filter(|(_, count)| *count <= MAX_POINTS)
            .ok_or_else(|| refused(message))
    };
    let has_numbers = |series: &ChartSeries| series.missing.len() < series.cached_values.len();
    if modern {
        let mut new = model.clone();
        match change {
            C::Title(t) => {
                new.title = text(t);
                new.look.has_no_title = new.title.is_none();
            }
            C::Legend(place) => {
                new.look.legend = *place;
                new.show_legend = *place != LegendPlace::Hidden;
            }
            C::Labels(show) => new.look.labels = Some(*show),
            C::MapColors(colors) if is_map => {
                new.series.first_mut().ok_or_else(gone)?.modern.map_colors = Some(*colors);
            }
            C::Color(at, c) if !is_map => {
                new.series.get_mut(*at).ok_or_else(gone)?.modern.color = Some(*c)
            }
            C::Kind(k) => {
                new.kind = *k;
                if !is_map && *k == ChartKind::RegionMap {
                    // The numbers of the regions, not what a tree or a plot made of them.
                    new.look.labels = None;
                }
            }
            C::Binning(bins) if matches!(new.kind, ChartKind::Histogram | ChartKind::Pareto) => {
                use crate::modern_chart::Bins;
                if matches!(bins, Bins::Count(0) | Bins::Count(513..))
                    || matches!(bins, Bins::Width(w) if *w <= 0. || !w.is_finite())
                {
                    return Err(refused(CHART_RANGE_MESSAGE));
                }
                let s = new.series.first_mut().ok_or_else(gone)?;
                if *bins == Bins::Category
                    && s.categories_formula.is_none()
                    && s.cached_categories.is_empty()
                {
                    return Err(refused(CHART_LABELS_MESSAGE));
                }
                s.modern.bins = *bins;
            }
            C::Subtotal(i) if new.kind == ChartKind::Waterfall => {
                let s = new.series.first_mut().ok_or_else(gone)?;
                if *i >= s.cached_values.len() {
                    return Err(refused(CHART_RANGE_MESSAGE));
                }
                if !s.modern.subtotals.remove(i) {
                    s.modern.subtotals.insert(*i);
                }
            }
            C::Range { cells, in_rows } => {
                let (of, r) =
                    read_block(book, sheet, cells).ok_or_else(|| refused(CHART_RANGE_MESSAGE))?;
                let (rows, cols) = (r.end_row - r.start_row, r.end_col - r.start_col);
                let (points, series) = if *in_rows { (cols, rows) } else { (rows, cols) };
                if points > MAX_POINTS || series > MAX_SERIES {
                    return Err(refused(CHART_RANGE_MESSAGE));
                }
                new.series = series_of(book, of, r, new.kind, *in_rows)
                    .ok_or_else(|| refused(CHART_RANGE_MESSAGE))?;
                let colors = model.series.first().and_then(|s| s.modern.map_colors);
                for s in &mut new.series {
                    s.modern.map_colors = colors;
                }
            }
            C::SeriesName(at, t) => {
                let s = new.series.get_mut(*at).ok_or_else(gone)?;
                (s.name, s.name_formula) = named(t);
            }
            C::SeriesValues(at, t) => {
                let s = new.series.get_mut(*at).ok_or_else(gone)?;
                s.values_formula = Some(line(t, CHART_CELLS_MESSAGE)?.0);
                s.modern.map_classes = None;
            }
            C::Categories(t) => {
                let formula = if t.trim().is_empty() {
                    None
                } else {
                    Some(line(t, CHART_LABELS_MESSAGE)?.0)
                };
                for s in &mut new.series {
                    s.categories_formula = formula.clone();
                    s.cached_categories.clear();
                    s.modern.parents.clear();
                }
            }
            C::AddSeries { name, values } if new.series.len() < MAX_SERIES as usize => {
                let (name, name_formula) = named(name);
                let values_formula = Some(line(values, CHART_CELLS_MESSAGE)?.0);
                let mut s = new.series.first().cloned().ok_or_else(gone)?;
                s.name = name;
                s.name_formula = name_formula;
                s.values_formula = values_formula;
                s.modern.color = None;
                new.series.push(s);
            }
            C::RemoveSeries(at) if *at < new.series.len() && new.series.len() > 1 => {
                new.series.remove(*at);
            }
            C::SwapSeries(at) if *at < new.series.len().saturating_sub(1) => {
                new.series.swap(*at, *at + 1)
            }
            _ => return Err(refused(CHART_FIXED_MESSAGE)),
        }
        if matches!(change, C::Title(_) | C::Legend(_)) {
            *part = crate::chart_ex::set_caption(part, &new, matches!(change, C::Title(_)))
                .ok_or_else(gone)?;
            return Ok(());
        }
        if !new.kind.accepts(new.series.len())
            || (new.kind != ChartKind::BoxWhisker && new.series.len() != 1)
        {
            return Err(refused(CHART_RANGE_MESSAGE));
        }
        crate::chart::configure(new.kind, &mut new.series);
        let new = new.workbook_cache(book, sheet);
        // A map can show words instead of numbers.
        let is_empty = |s: &ChartSeries| {
            let has_words = new.kind == ChartKind::RegionMap && s.modern.map_classes.is_some();
            s.too_large || !(has_words || has_numbers(s))
        };
        if new.series.iter().any(is_empty) {
            return Err(refused(CHART_CELLS_MESSAGE));
        }
        check_modern(new.kind, &new.series)?;
        *part = if is_map && new.kind == ChartKind::RegionMap {
            crate::chart_ex::set_map(part, model, &new).ok_or_else(gone)?
        } else {
            crate::chart_ex::generate(&new)
        };
        return Ok(());
    }
    let ordinary = |k| {
        matches!(
            k,
            ChartKind::Pie | ChartKind::Line | ChartKind::Column | ChartKind::Area
        )
    };
    let replace = |part: &mut String, kind: ChartKind, mut series: Vec<ChartSeries>| {
        if !kind.accepts(series.len()) {
            return Err(refused(CHART_RANGE_MESSAGE));
        }
        crate::chart::configure(kind, &mut series);
        let series = with_values(book, sheet, model, series);
        let new = chart_parts::advanced_plot(
            kind,
            &series,
            model.look.from_right.unwrap_or(sheet.right_to_left),
            format,
            model.look.data_table,
        )?;
        xml::replace_plot(part, &new)
    };
    let analysis = |at: usize| {
        model
            .series
            .get(at)
            .filter(|s| s.group.supports_analysis())
            .ok_or_else(|| refused(CHART_FIXED_MESSAGE))
    };
    match change {
        C::Binning(_) | C::Subtotal(_) | C::MapColors(_) => Err(refused(CHART_FIXED_MESSAGE)),
        C::DataTable(on) => xml::analysis(part, 0, "dTable", on.then_some(chart_parts::TABLE)),
        C::Trendline(at, t, eq, r2) => {
            analysis(*at)?;
            let new = t.map(|t| chart_parts::trend_xml(t, *eq, *r2));
            xml::analysis(part, *at, "trendline", new.as_deref())
        }
        C::ErrorBars(at, e) => {
            let series = analysis(*at)?;
            let valid = |v: &f64| v.is_finite() && *v >= 0.;
            let ok = match e {
                Some(Errors::Custom { plus, minus }) => {
                    !plus.is_empty() && !minus.is_empty() && plus.iter().chain(minus).all(valid)
                }
                Some(Errors::Fixed(v) | Errors::Deviation(v) | Errors::Percentage(v)) => valid(v),
                _ => true,
            };
            if !ok {
                return Err(refused(CHART_CELLS_MESSAGE));
            }
            let new = e
                .as_ref()
                .map(|e| chart_parts::errors_xml(e, series.group.base() == ChartKind::Bar, 0));
            xml::analysis(part, *at, "errBars", new.as_deref())
        }
        C::Title(title) => xml::set_title(part, text(title).as_deref()),
        C::Legend(place) => xml::set_legend(part, *place),
        C::Labels(shows) => xml::set_labels(part, *shows, model.look.format.as_deref()),
        C::AxisShown(is_up, shows) => xml::show_axis(part, *is_up, *shows),
        C::AxisTitle(is_up, title) => xml::set_axis_title(part, *is_up, text(title).as_deref()),
        C::Grid(shows) => xml::set_grid(part, *shows),
        C::FromRight(from_right) => xml::set_from_right(part, *from_right),
        C::Format(code) => xml::set_format(part, text(code).as_deref()),
        C::Color(at, color) => xml::set_color(part, *at, *color),
        C::Scale { min, max, step } => {
            let mut with = model.resolved(book, sheet);
            (with.look.min, with.look.max, with.look.step) = (*min, *max, *step);
            let is_number = [min, max, step]
                .into_iter()
                .flatten()
                .all(|n| n.is_finite());
            let in_order = !matches!((min, max), (Some(min), Some(max)) if min >= max);
            let scale = with.scale();
            let fits = step.is_none_or(|step| {
                step > 0. && (scale.high - scale.low) / step <= MAX_TICKS && scale.step == step
            });
            if !(is_number && in_order && fits) {
                return Err(refused(CHART_SCALE_MESSAGE));
            }
            xml::set_scale(part, *min, *max, *step)
        }
        C::Kind(kind) => {
            if matches!(kind, ChartKind::Unknown | ChartKind::Surface) {
                return Err(refused(CHART_FIXED_MESSAGE));
            }
            if model.kind == ChartKind::Bar && *kind == ChartKind::Column && !model.look.flat {
                return xml::set_kind(part, *kind, &model.series, sheet.right_to_left);
            }
            if !ordinary(*kind) || !ordinary(model.kind) || model.look.flat {
                check_pie(*kind, &model.resolved(book, sheet).series)?;
                return replace(part, *kind, model.series.clone());
            }
            let series = with_values(book, sheet, model, model.series.clone());
            check_pie(*kind, &series)?;
            xml::set_kind(part, *kind, &series, sheet.right_to_left)
        }
        C::Range { cells, in_rows } => {
            let block = read_block(book, sheet, cells);
            let block = block.filter(|(_, range)| {
                let rows = range.end_row - range.start_row;
                let cols = range.end_col - range.start_col;
                let (points, series) = match in_rows {
                    true => (cols, rows),
                    false => (rows, cols),
                };
                points <= MAX_POINTS && series <= MAX_SERIES
            });
            let series = block.and_then(|(of, range)| {
                // Negative values are told apart below.
                series_of(book, of, range, ChartKind::Column, *in_rows)
            });
            let series = series.ok_or_else(|| refused(CHART_RANGE_MESSAGE))?;
            let series = with_values(book, sheet, model, series);
            check_pie(model.kind, &series)?;
            if !ordinary(model.kind) || model.look.flat {
                return replace(part, model.kind, series);
            }
            xml::set_all_series(part, &series, format)
        }
        C::SeriesName(at, typed) => {
            let mut series = model.series.get(*at).ok_or_else(gone)?.clone();
            (series.name, series.name_formula) = named(typed);
            let series = with_values(book, sheet, model, vec![series]);
            let what = Cells {
                name: true,
                ..Cells::default()
            };
            xml::set_series(part, *at, &series[0], &what, format)
        }
        C::SeriesValues(at, typed) => {
            let mut series = model.series.get(*at).ok_or_else(gone)?.clone();
            series.values_formula = Some(line(typed, CHART_CELLS_MESSAGE)?.0);
            let series = with_values(book, sheet, model, vec![series]);
            if !has_numbers(&series[0]) {
                return Err(refused(CHART_CELLS_MESSAGE));
            }
            check_pie(model.kind, &series)?;
            let what = Cells {
                values: true,
                ..Cells::default()
            };
            xml::set_series(part, *at, &series[0], &what, format)
        }
        C::Categories(typed) => {
            let formula = match typed.trim() {
                "" => None,
                typed => Some(line(typed, CHART_LABELS_MESSAGE)?.0),
            };
            let series = model.series.iter().cloned().map(|series| ChartSeries {
                categories_formula: formula.clone(),
                cached_categories: Vec::new(),
                ..series
            });
            let series = with_values(book, sheet, model, series.collect());
            let what = Cells {
                categories: true,
                ..Cells::default()
            };
            for (at, series) in series.iter().enumerate() {
                xml::set_series(part, at, series, &what, format)?;
            }
            Ok(())
        }
        C::AddSeries { name, values } => {
            let first = model.series.first().cloned().unwrap_or_default();
            let (name, name_formula) = named(name);
            let series = ChartSeries {
                name,
                name_formula,
                values_formula: Some(line(values, CHART_CELLS_MESSAGE)?.0),
                cached_values: Vec::new(),
                missing: Default::default(),
                trend: None,
                errors: None,
                ..first
            };
            let series = with_values(book, sheet, model, vec![series]);
            if !has_numbers(&series[0]) {
                return Err(refused(CHART_CELLS_MESSAGE));
            }
            check_pie(model.kind, &series)?;
            if !ordinary(model.kind) {
                let mut all = model.series.clone();
                all.extend(series);
                return replace(part, model.kind, all);
            }
            xml::add_series(part, &series[0], format)
        }
        C::RemoveSeries(at) => {
            if model.series.len() < 2 {
                return Err(refused(CHART_LAST_SERIES_MESSAGE));
            }
            if !ordinary(model.kind) && *at < model.series.len() {
                let mut all = model.series.clone();
                all.remove(*at);
                return replace(part, model.kind, all);
            }
            xml::remove_series(part, *at)
        }
        C::SwapSeries(at)
            if model.kind == ChartKind::Combo || model.kind.base() == ChartKind::StockOhlc =>
        {
            let mut all = model.series.clone();
            if *at >= all.len().saturating_sub(1) {
                return Err(gone());
            }
            all.swap(*at, *at + 1);
            replace(part, model.kind, all)
        }
        C::SwapSeries(at) => xml::swap_series(part, *at),
    }
}

// SPDX-License-Identifier: MPL-2.0
//! Excel in-cell charts. Data stays in the referenced cells.
use crate::{
    layout::{DisplayCommand, Rect},
    model::{
        format_cell_ref, parse_cell_ref, parse_range_ref, CellValue, Color, MergedRange,
        MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
    },
    EditSession, JadawelError, Result, Sheet, Workbook,
};
use roxmltree::Node;
use std::{collections::BTreeMap, fmt::Write};

mod ods;
pub(crate) use ods::{loses as ods_loses, read as read_ods, write as write_ods};

type At = (u32, u32);
const URI: &str = "{05C60535-1F16-4fd2-B633-F4F36F0B64E0}";
const KEYS: [&str; 6] = ["high", "low", "first", "last", "negative", "markers"];
const COLORS: [&str; 6] = [
    "colorHigh",
    "colorLow",
    "colorFirst",
    "colorLast",
    "colorNegative",
    "colorMarkers",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Line,
    Column,
    WinLoss,
}
/// What a blank cell is in a chart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Blanks {
    #[default]
    Gap,
    Zero,
    /// The line goes on to the next point.
    Span,
}
impl Blanks {
    fn name(self) -> &'static str {
        match self {
            Self::Gap => "gap",
            Self::Zero => "zero",
            Self::Span => "span",
        }
    }
    /// A file that says nothing means zero.
    fn read(name: Option<&str>) -> Self {
        match name {
            Some("gap") => Self::Gap,
            Some("span") => Self::Span,
            _ => Self::Zero,
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub kind: Kind,
    pub series: Color,
    pub weight: f32,
    pub rtl: bool,
    pub shared_min: bool,
    pub shared_max: bool,
    /// The ends of the axis, if somebody chose them. They win over the shared ones.
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub blanks: Blanks,
    /// Whether the cells of hidden rows and columns are in the chart.
    pub shows_hidden: bool,
    /// Whether there is a line at zero, and its colour.
    pub shows_axis: bool,
    pub axis: Color,
    /// The cells with the dates of the points, such as `Sales!A1:C1`.
    pub dates: Option<String>,
    /// High, low, first, last, negative and all points, in priority order.
    pub markers: [bool; 6],
    pub colors: [Color; 6],
}
impl Default for Style {
    fn default() -> Self {
        Self {
            kind: Kind::Line,
            series: Color::rgb(55, 96, 146),
            weight: 0.75,
            rtl: false,
            shared_min: false,
            shared_max: false,
            min: None,
            max: None,
            blanks: Blanks::Gap,
            shows_hidden: false,
            shows_axis: false,
            axis: Color::rgb(0, 0, 0),
            dates: None,
            markers: [false; 6],
            colors: [Color::rgb(192, 80, 77); 6],
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub style: Style,
    pub items: BTreeMap<At, String>,
}

impl Style {
    /// Numbers that a file can have and a chart can show.
    fn is_valid(&self) -> bool {
        let is_finite = |end: Option<f64>| end.is_none_or(f64::is_finite);
        let is_ordered = !matches!((self.min, self.max), (Some(min), Some(max)) if min >= max);
        (0.1..=20.).contains(&self.weight)
            && is_finite(self.min)
            && is_finite(self.max)
            && is_ordered
    }
}

/// An end of an axis that somebody chose.
fn chosen(kind: Option<&str>, value: Option<&str>) -> Option<f64> {
    let value = value.filter(|_| kind == Some("custom"))?;
    value.parse().ok().filter(|n: &f64| n.is_finite())
}

/// How a file says where an end of an axis is.
fn end_name(shared: bool, chosen: Option<f64>) -> &'static str {
    match (chosen, shared) {
        (Some(_), _) => "custom",
        (None, true) => "group",
        (None, false) => "individual",
    }
}

fn invalid() -> JadawelError {
    JadawelError::MalformedContent("Check the sparkline range and line weight.".into())
}
fn source(text: &str) -> Option<(Option<String>, MergedRange)> {
    let (name, range) = match text.rsplit_once('!') {
        Some((s, r)) => (
            Some(
                s.strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
                    .unwrap_or(s)
                    .replace("''", "'"),
            ),
            r,
        ),
        None => (None, text),
    };
    Some((name, parse_range_ref(range)?))
}
impl Sheet {
    // A filter can also hold a fallback copy of the extension list. Retire only
    // the sparkline part when the model takes ownership on the first edit.
    fn own_sparks(&mut self) {
        if self.sparks_changed {
            return;
        }
        self.sparks_changed = true;
        let prefix = self.filter_parts.wrapper();
        let Some(raw) = self.filter_parts.extensions.as_mut() else {
            return;
        };
        let xml = format!("{prefix}{raw}</worksheet>");
        let Ok(doc) = roxmltree::Document::parse(&xml) else {
            return;
        };
        let Some(list) = doc.root_element().first_element_child() else {
            return;
        };
        for n in list.children().rev().filter(|n| extension(*n)) {
            let span = n.range();
            raw.replace_range(span.start - prefix.len()..span.end - prefix.len(), "");
        }
        if !list.children().any(|n| n.is_element() && !extension(n)) {
            self.filter_parts.extensions = None;
        }
    }

    pub(crate) fn rewrite_sparks(&mut self, rewrite: impl Fn(&str) -> String, move_cells: bool) {
        self.sparklines.retain_mut(|g| {
            g.items = std::mem::take(&mut g.items)
                .into_iter()
                .filter_map(|(at, f)| {
                    let at = if move_cells {
                        parse_cell_ref(&rewrite(&format_cell_ref(at.0, at.1)))?
                    } else {
                        at
                    };
                    let updated = rewrite(&f);
                    (!updated.contains("#REF!")).then_some((at, updated))
                })
                .collect();
            // Without its dates the points are as far apart as each other.
            g.style.dates = (g.style.dates.take())
                .map(|dates| rewrite(&dates))
                .filter(|dates| !dates.contains("#REF!"));
            !g.items.is_empty()
        });
    }
    pub fn sparkline(&self, at: At) -> Option<(&Style, &str)> {
        self.sparklines
            .iter()
            .find_map(|g| Some((&g.style, g.items.get(&at)?.as_str())))
    }
}
impl EditSession {
    /// One row per destination, or a single vertical series for one column.
    #[tracing::instrument(skip_all,fields(sheet=index))]
    pub fn set_sparklines(&mut self, index: usize, at: At, text: &str, style: Style) -> Result<()> {
        let (name, r) = source(text.trim()).ok_or_else(invalid)?;
        let wb = self.workbook();
        let src = match name {
            Some(n) => wb.sheet_index_by_name(&n).ok_or_else(invalid)?,
            None => index,
        };
        let name = &wb.sheets.get(src).ok_or_else(invalid)?.name;
        let rows = if r.start_col == r.end_col {
            1
        } else {
            r.end_row - r.start_row + 1
        };
        if rows > 16384
            || at.0 > MAX_EXCEL_ROWS - rows
            || at.1 >= MAX_EXCEL_COLS
            || !style.is_valid()
        {
            return Err(invalid());
        }
        if wb
            .sheets
            .get(index)
            .and_then(|s| s.sparkline(at))
            .is_some_and(|(_, f)| f == text.trim())
        {
            self.ensure_editable()?;
            self.check_permission(index, crate::edit::SheetPermission::Objects)?;
            self.replace_sheet(index, |sheet| {
                if let Some(g) = sheet
                    .sparklines
                    .iter_mut()
                    .find(|g| g.items.contains_key(&at))
                {
                    g.style = style;
                    sheet.own_sparks();
                }
            });
            return Ok(());
        }
        let mut items = BTreeMap::new();
        let prefix = name.replace('\'', "''");
        for i in 0..rows {
            let a = format_cell_ref(r.start_row + i, r.start_col);
            let b = format_cell_ref(
                if rows == 1 {
                    r.end_row
                } else {
                    r.start_row + i
                },
                r.end_col,
            );
            items.insert((at.0 + i, at.1), format!("'{prefix}'!{a}:{b}"));
        }
        self.change_sparks(index, at, rows, Some(Group { style, items }))
    }
    #[tracing::instrument(skip_all,fields(sheet=index))]
    pub fn clear_sparkline(&mut self, index: usize, at: At) -> Result<()> {
        self.change_sparks(index, at, 1, None)
    }
    fn change_sparks(
        &mut self,
        index: usize,
        at: At,
        rows: u32,
        group: Option<Group>,
    ) -> Result<()> {
        self.ensure_editable()?;
        let sheet = self.workbook().sheets.get(index).ok_or_else(invalid)?;
        self.check_permission(index, crate::edit::SheetPermission::Objects)?;
        if at.0 >= MAX_EXCEL_ROWS || at.1 >= MAX_EXCEL_COLS {
            return Err(invalid());
        }
        if group.is_none() && sheet.sparkline(at).is_none() {
            return Ok(());
        }
        self.replace_sheet(index, |sheet| {
            sheet.sparklines.retain_mut(|g| {
                g.items
                    .retain(|&(r, c), _| c != at.1 || !(at.0..at.0 + rows).contains(&r));
                !g.items.is_empty()
            });
            sheet.sparklines.extend(group);
            sheet.own_sparks();
        });
        Ok(())
    }
}
pub(crate) fn extension(n: Node<'_, '_>) -> bool {
    n.has_tag_name("ext")
        && n.attribute("uri")
            .is_some_and(|s| s.eq_ignore_ascii_case(URI))
}
pub(crate) fn read(list: Node<'_, '_>, theme: &[Color], indexed: &[Color]) -> Vec<Group> {
    let mut groups = Vec::new();
    for n in list
        .children()
        .filter(|n| extension(*n))
        .flat_map(|n| n.descendants())
        .filter(|n| n.has_tag_name("sparklineGroup"))
    {
        let flag = |key: &str| matches!(n.attribute(key), Some("1" | "true"));
        let color = |key: &str| {
            n.children()
                .find(|c| c.has_tag_name(key))
                .and_then(|c| crate::parser::xlsx::parse_color_node(c, theme, indexed))
        };
        let base = Style::default();
        let style = Style {
            kind: match n.attribute("type") {
                Some("column") => Kind::Column,
                Some("stacked") => Kind::WinLoss,
                _ => Kind::Line,
            },
            weight: n
                .attribute("lineWeight")
                .and_then(|v| v.parse().ok())
                .filter(|w| (0.1..=20.).contains(w))
                .unwrap_or(base.weight),
            rtl: flag("rightToLeft"),
            shared_min: n.attribute("minAxisType") == Some("group"),
            shared_max: n.attribute("maxAxisType") == Some("group"),
            min: chosen(n.attribute("minAxisType"), n.attribute("manualMin")),
            max: chosen(n.attribute("maxAxisType"), n.attribute("manualMax")),
            blanks: Blanks::read(n.attribute("displayEmptyCellsAs")),
            shows_hidden: flag("displayHidden"),
            shows_axis: flag("displayXAxis"),
            axis: color("colorAxis").unwrap_or(base.axis),
            dates: n
                .children()
                .find(|c| flag("dateAxis") && c.has_tag_name("f"))
                .and_then(|c| c.text())
                .map(|text| text.trim().to_owned()),
            series: color("colorSeries").unwrap_or(base.series),
            markers: KEYS.map(flag),
            colors: std::array::from_fn(|i| color(COLORS[i]).unwrap_or(base.colors[i])),
        };
        let items: BTreeMap<_, _> = n
            .descendants()
            .filter(|x| x.has_tag_name("sparkline"))
            .filter_map(|x| {
                let val = |k: &str| x.children().find(|c| c.has_tag_name(k))?.text();
                Some((parse_cell_ref(val("sqref")?)?, val("f")?.to_owned()))
            })
            .collect();
        if !items.is_empty() {
            groups.push(Group { style, items })
        }
    }
    groups
}
pub(crate) fn xml(sheet: &Sheet) -> String {
    if sheet.sparklines.is_empty() {
        return String::new();
    }
    let mut out = format!(
        r#"<ext xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main" uri="{URI}"><x14:sparklineGroups xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main">"#
    );
    for g in &sheet.sparklines {
        let s = &g.style;
        let kind = match s.kind {
            Kind::Line => "line",
            Kind::Column => "column",
            Kind::WinLoss => "stacked",
        };
        write!(
            out,
            r#"<x14:sparklineGroup type="{kind}" lineWeight="{}" displayEmptyCellsAs="{}" rightToLeft="{}" minAxisType="{}" maxAxisType="{}""#,
            s.weight,
            s.blanks.name(),
            u8::from(s.rtl),
            end_name(s.shared_min, s.min),
            end_name(s.shared_max, s.max)
        )
        .unwrap();
        for (key, end) in [("manualMin", s.min), ("manualMax", s.max)] {
            if let Some(end) = end {
                write!(out, " {key}=\"{end}\"").unwrap()
            }
        }
        for (key, on) in [
            ("dateAxis", s.dates.is_some()),
            ("displayXAxis", s.shows_axis),
            ("displayHidden", s.shows_hidden),
        ] {
            if on {
                write!(out, " {key}=\"1\"").unwrap()
            }
        }
        for (key, on) in KEYS.iter().zip(s.markers) {
            if on {
                write!(out, " {key}=\"1\"").unwrap()
            }
        }
        out.push('>');
        let mut color = |k: &str, c: Color| {
            write!(
                out,
                r#"<x14:{k} rgb="{:02X}{:02X}{:02X}{:02X}"/>"#,
                c.a, c.r, c.g, c.b
            )
            .unwrap()
        };
        color("colorSeries", s.series);
        color(COLORS[4], s.colors[4]);
        color("colorAxis", s.axis);
        for i in [5, 2, 3, 0, 1] {
            color(COLORS[i], s.colors[i])
        }
        if let Some(dates) = &s.dates {
            let dates = crate::table_xml::escape_xml_text(dates);
            write!(out, "<xm:f>{dates}</xm:f>").unwrap();
        }
        out.push_str("<x14:sparklines>");
        for (&(r, c), f) in &g.items {
            write!(
                out,
                "<x14:sparkline><xm:f>{}</xm:f><xm:sqref>{}</xm:sqref></x14:sparkline>",
                crate::table_xml::escape_xml_text(f),
                format_cell_ref(r, c)
            )
            .unwrap();
        }
        out.push_str("</x14:sparklines></x14:sparklineGroup>");
    }
    out.push_str("</x14:sparklineGroups></ext>");
    out
}

#[derive(Debug, Clone)]
pub(crate) struct Plot {
    style: Style,
    points: Vec<Option<f64>>,
    /// Where each point is from the start to the end, if they have dates.
    places: Option<Vec<f32>>,
    low: f64,
    high: f64,
    min: f64,
    max: f64,
}
fn bounds(points: impl Iterator<Item = f64>) -> (f64, f64) {
    points.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
        (a.min(v), b.max(v))
    })
}
/// The sheet and the one row or column that a formula means.
fn line<'a>(wb: &'a Workbook, sheet: &'a Sheet, formula: &str) -> Option<(&'a Sheet, MergedRange)> {
    let (name, range) = source(formula)?;
    let sheet = match name {
        None => sheet,
        Some(name) => &wb.sheets[wb.sheet_index_by_name(&name)?],
    };
    let is_line = range.start_row == range.end_row || range.start_col == range.end_col;
    is_line.then_some((sheet, range))
}
fn length(r: MergedRange) -> u32 {
    r.end_row - r.start_row + r.end_col - r.start_col + 1
}
/// The numbers in the cells, and which cells are hidden.
fn numbers(sheet: &Sheet, r: MergedRange) -> impl Iterator<Item = (Option<f64>, bool)> + '_ {
    (0..length(r)).map(move |i| {
        let row = r.start_row + i.min(r.end_row - r.start_row);
        let col = r.start_col + i.min(r.end_col - r.start_col);
        let value = match sheet.get_cell(row, col).map(|cell| &cell.value) {
            Some(CellValue::Number(v)) if v.is_finite() => Some(*v),
            _ => None,
        };
        (value, sheet.is_row_hidden(row) || sheet.is_col_hidden(col))
    })
}
/// Put points in the order of their dates. Returns where each one is, from 0 to 1.
fn dated(points: &mut Vec<Option<f64>>, dates: &[Option<f64>]) -> Vec<f32> {
    let mut all: Vec<(f64, Option<f64>)> = (dates.iter().zip(&*points))
        .filter_map(|(date, value)| Some(((*date)?, *value)))
        .collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (first, last) = bounds(all.iter().map(|(date, _)| *date));
    *points = all.iter().map(|(_, value)| *value).collect();
    let place = |date: f64| match last > first {
        true => ((date - first) / (last - first)) as f32,
        false => 0.5,
    };
    all.iter().map(|(date, _)| place(*date)).collect()
}
pub(crate) fn plots(wb: &Workbook, sheet: &Sheet) -> BTreeMap<At, Plot> {
    let mut out = BTreeMap::new();
    let mut remaining = 100_000;
    for g in &sheet.sparklines {
        let mut plots = Vec::new();
        let dates = g.style.dates.as_deref();
        let dates = dates.and_then(|dates| line(wb, sheet, dates));
        for (&at, f) in &g.items {
            let Some((data, r)) = line(wb, sheet, f) else {
                continue;
            };
            let count = length(r);
            if count > remaining {
                continue;
            }
            remaining -= count;
            let is_shown =
                |(_, is_hidden): &(Option<f64>, bool)| g.style.shows_hidden || !is_hidden;
            let blank = (g.style.blanks == Blanks::Zero).then_some(0.);
            let shown: Vec<_> = numbers(data, r).collect();
            let mut points: Vec<_> = (shown.iter().filter(|point| is_shown(point)))
                .map(|(value, _)| value.or(blank))
                .collect();
            // Dates for other cells say nothing about these.
            let places = dates.filter(|(_, d)| length(*d) == count).map(|(from, d)| {
                let dates: Vec<_> = numbers(from, d)
                    .zip(&shown)
                    .filter(|(_, point)| is_shown(point))
                    .map(|((date, _), _)| date)
                    .collect();
                dated(&mut points, &dates)
            });
            let (low, high) = bounds(points.iter().flatten().copied());
            if low <= high {
                plots.push((
                    at,
                    Plot {
                        style: g.style.clone(),
                        points,
                        places,
                        low,
                        high,
                        min: low,
                        max: high,
                    },
                ))
            }
        }
        let (min, max) = bounds(plots.iter().flat_map(|(_, p)| [p.low, p.high]));
        for (at, mut plot) in plots {
            if g.style.shared_min {
                plot.min = min
            }
            if g.style.shared_max {
                plot.max = max
            }
            plot.min = g.style.min.unwrap_or(plot.min);
            plot.max = g.style.max.unwrap_or(plot.max);
            plot.style.rtl |= sheet.right_to_left;
            out.insert(at, plot);
        }
    }
    out
}
impl Plot {
    pub(crate) fn draw(&self, rect: Rect, zoom: f32, cmds: &mut Vec<DisplayCommand>) {
        let s = &self.style;
        let line = s.kind == Kind::Line;
        let weight = (s.weight * zoom * 4. / 3.)
            .min(rect.h * 0.4)
            .min(rect.w * 0.4);
        let pad = (zoom * 2.).max(weight);
        let (w, h) = (rect.w - 2. * pad, rect.h - 2. * pad);
        if w <= 0. || h <= 0. {
            return;
        }
        let (min, max) = match s.kind {
            Kind::WinLoss => (-1., 1.),
            Kind::Column => (
                s.min.unwrap_or(self.min.min(0.)),
                s.max.unwrap_or(self.max.max(0.)),
            ),
            Kind::Line => (self.min, self.max),
        };
        // One end can be chosen on the wrong side of all points.
        let max = max.max(min);
        let scale = min.abs().max(max.abs()).max(f64::MIN_POSITIVE);
        let y = |v: f64| {
            let v = v.clamp(min, max);
            rect.y
                + pad
                + h * if max == min {
                    0.5
                } else {
                    ((max / scale - v / scale) / (max / scale - min / scale)) as f32
                }
        };
        let n = self.points.len();
        let mut slot = w / n as f32;
        if let Some(places) = &self.places {
            // Columns are as wide as the two that are nearest leave room for.
            let steps = places.windows(2).map(|two| two[1] - two[0]);
            let step = steps.filter(|step| *step > 0.).fold(1., f32::min);
            slot = (w * step / (1. + step)).max(1_f32.min(w));
        }
        let mut prev = None;
        let mut marks = Vec::new();
        for (i, v) in self.points.iter().enumerate() {
            let Some(&v) = v.as_ref() else {
                if s.blanks != Blanks::Span {
                    prev = None;
                }
                continue;
            };
            let j = if s.rtl { n - 1 - i } else { i };
            let place = self.places.as_ref().map(|places| match s.rtl {
                true => 1. - places[i],
                false => places[i],
            });
            let x = rect.x
                + pad
                + match place {
                    Some(place) if line => w * place,
                    Some(place) => slot / 2. + (w - slot) * place,
                    None if line && n > 1 => w * j as f32 / (n - 1) as f32,
                    None => slot * (j as f32 + 0.5),
                };
            let flags = [
                v == self.high,
                v == self.low,
                i == 0,
                i == n - 1,
                v < 0.,
                line,
            ];
            let marker = (0..6)
                .find(|&k| flags[k] && s.markers[k])
                .map(|k| s.colors[k]);
            if line {
                let to = (x, y(v));
                if let Some(from) = prev {
                    cmds.push(DisplayCommand::SparkSegment {
                        from,
                        to,
                        width: weight,
                        color: s.series,
                    })
                }
                prev = Some(to);
                if let Some(color) = marker {
                    marks.push(DisplayCommand::FillRect {
                        rect: Rect::new(x - pad, to.1 - pad, pad * 2., pad * 2.),
                        color,
                    });
                }
            } else if v != 0. {
                let top = y(if s.kind == Kind::WinLoss {
                    v.signum()
                } else {
                    v
                });
                let zero = y(0.);
                cmds.push(DisplayCommand::FillRect {
                    rect: Rect::new(
                        x - slot * 0.4,
                        top.min(zero),
                        slot * 0.8,
                        (top - zero).abs(),
                    ),
                    color: marker.unwrap_or(s.series),
                });
            }
        }
        cmds.extend(marks);
        if s.shows_axis && min <= 0. && max >= 0. {
            let height = zoom.max(1.);
            cmds.push(DisplayCommand::FillRect {
                rect: Rect::new(rect.x + pad, y(0.) - height / 2., w, height),
                color: s.axis,
            });
        }
    }
}

// SPDX-License-Identifier: MPL-2.0
//! How a sheet goes on paper: the page setup, print area and heading rows that
//! are saved in the workbook.
use crate::model::{
    col_index_to_name, col_name_to_index, parse_cell_ref, MergedRange, Sheet, MAX_EXCEL_COLS,
    MAX_EXCEL_ROWS,
};
use roxmltree::Node;

/// The first and the last of some rows or columns, counted from 0.
pub type Span = (u32, u32);

const AREA: &str = "_xlnm.Print_Area";
const TITLES: &str = "_xlnm.Print_Titles";
/// More breaks than this in one direction are of no use to anybody.
const MAX_BREAKS: usize = 4096;

/// The paper, scale and margins a sheet asks for. `None` where the file says
/// nothing.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageSetup {
    /// The upright measures of the paper in points.
    pub paper: Option<(f32, f32)>,
    pub landscape: Option<bool>,
    /// Percent.
    pub scale: Option<u16>,
    /// Pages across and down the sheet is shrunk to; 0 is as many as needed.
    /// Replaces `scale`.
    pub fit: Option<(u32, u32)>,
    /// Top, right, bottom and left in points.
    pub margins: Option<[f32; 4]>,
    pub gridlines: bool,
    pub headings: bool,
    pub centered: bool,
    /// The sheet lies in the middle between the top and the bottom margin.
    pub centered_down: bool,
    /// The pages go across the sheet before they go down.
    pub across_first: bool,
    /// A manual break ends the page before each of these rows, in order.
    pub row_breaks: Vec<u32>,
    /// A manual break ends the page before each of these columns, in order.
    pub col_breaks: Vec<u32>,
}

const DIGITS: &str = "_Jadawel_EasternPageDigits";
const TEXT_KEYS: [&str; 6] = [
    "oddHeader",
    "oddFooter",
    "evenHeader",
    "evenFooter",
    "firstHeader",
    "firstFooter",
];

/// Sheet settings in inches, with zero-based break boundaries and Excel markup.
#[derive(Clone, Debug, PartialEq)]
pub struct PageSettings {
    pub paper_code: u32,
    pub landscape: bool,
    pub margins: [f32; 6],
    pub scale: u16,
    pub fit: Option<(u32, u32)>,
    pub centered: bool,
    pub centered_down: bool,
    pub gridlines: bool,
    pub headings: bool,
    pub across_first: bool,
    pub row_breaks: Vec<u32>,
    pub col_breaks: Vec<u32>,
    pub area: String,
    pub rows: String,
    pub columns: String,
    pub different_first: bool,
    pub different_even: bool,
    pub eastern: bool,
    /// Odd, even and first, header before footer in each pair.
    pub texts: [String; 6],
    pictures: std::collections::BTreeMap<String, MarginPicture>,
}
const EDGES: [&str; 6] = ["top", "right", "bottom", "left", "header", "footer"];
impl Sheet {
    pub fn eastern_page_digits(&self) -> bool {
        self.local_name(DIGITS) == Some("1")
    }
    /// Whether anything about printing was chosen for this sheet. What Excel writes into
    /// every file does not count.
    pub(crate) fn has_page_setup(&self) -> bool {
        self.local_name(AREA).is_some()
            || self.print_titles() != (None, None)
            || self.local_name(DIGITS).is_some()
            || !self.page_parts.is_usual()
    }
    pub fn page_settings(&self) -> PageSettings {
        let p = &self.page_parts;
        let setup = self.page_setup();
        let (rows, cols) = self.print_titles();
        let flag = |key| p.header.as_ref().is_some_and(|(a, _)| on(a, key));
        PageSettings {
            paper_code: get(&p.page, "paperSize")
                .and_then(|v| v.parse().ok())
                .unwrap_or(9),
            landscape: setup.landscape.unwrap_or(false),
            margins: EDGES.map(|key| {
                number(&p.margins, key).unwrap_or(match key {
                    "top" | "bottom" => 0.75,
                    "left" | "right" => 0.7,
                    _ => 0.3,
                })
            }),
            scale: setup.scale.unwrap_or(100),
            fit: setup.fit,
            centered: setup.centered,
            centered_down: setup.centered_down,
            gridlines: setup.gridlines,
            headings: setup.headings,
            across_first: setup.across_first,
            row_breaks: setup.row_breaks,
            col_breaks: setup.col_breaks,
            area: if self.has_other_print_area() {
                self.local_name(AREA).unwrap_or_default().into()
            } else {
                area_text(&self.print_areas())
            },
            rows: rows.map_or_else(String::new, |(a, b)| format!("{}:{}", a + 1, b + 1)),
            columns: cols.map_or_else(String::new, |(a, b)| {
                format!("{}:{}", col_index_to_name(a), col_index_to_name(b))
            }),
            different_first: flag("differentFirst"),
            different_even: flag("differentOddEven"),
            eastern: self.eastern_page_digits(),
            pictures: p.pictures.clone(),
            texts: TEXT_KEYS.map(|key| {
                p.header
                    .as_ref()
                    .and_then(|(_, texts)| get(texts, key))
                    .unwrap_or_default()
                    .into()
            }),
        }
    }
}

pub fn area_text(areas: &[MergedRange]) -> String {
    areas
        .iter()
        .map(|r| {
            format!(
                "{}{}:{}{}",
                col_index_to_name(r.start_col),
                r.start_row + 1,
                col_index_to_name(r.end_col),
                r.end_row + 1
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn put(a: &mut Attributes, key: &str, value: impl ToString) {
    a.retain(|(k, _)| k != key);
    a.push((key.into(), value.to_string()));
}

fn update_breaks(list: &mut Vec<PageBreak>, ids: &[u32], max: u32) {
    list.retain(|b| !b.manual || ids.contains(&b.id));
    for &id in ids {
        if !list.iter().any(|b| b.manual && b.id == id) {
            list.push(PageBreak {
                id,
                min: 0,
                max,
                manual: true,
                pivot: false,
            });
        }
    }
    list.sort_by_key(|b| b.id);
}

fn title_span(text: &str, rows: bool) -> Option<String> {
    let text = text.trim().replace('$', "");
    if text.is_empty() {
        return Some(String::new());
    }
    let (a, b) = text.split_once(':').unwrap_or((&text, &text));
    let parse = |s: &str| {
        if rows {
            s.parse::<u32>().ok()?.checked_sub(1)
        } else {
            col_name_to_index(s)
        }
    };
    let (a, b) = (parse(a)?, parse(b)?);
    if a > b || b >= if rows { MAX_EXCEL_ROWS } else { MAX_EXCEL_COLS } {
        return None;
    }
    let name = |i: u32| {
        if rows {
            (i + 1).to_string()
        } else {
            col_index_to_name(i)
        }
    };
    Some(format!("${}:${}", name(a), name(b)))
}

impl PageSettings {
    /// Attach a PNG to one physical section, preserving its aspect ratio.
    pub fn set_png(&mut self, variant: usize, slot: usize, data: Vec<u8>) -> Option<()> {
        let suffix = ["", "EVEN", "FIRST"].get(variant)?;
        let side = ["LH", "CH", "RH", "LF", "CF", "RF"].get(slot)?;
        if data.len() > 4 * 1024 * 1024 || !data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
            return None;
        }
        let width = u32::from_be_bytes(data.get(16..20)?.try_into().ok()?);
        let height = u32::from_be_bytes(data.get(20..24)?.try_into().ok()?);
        if width == 0 || height == 0 || width.saturating_mul(height) > 16_000_000 {
            return None;
        }
        let scale = 0.75_f32.min(144. / width as f32).min(30. / height as f32);
        self.pictures.insert(
            format!("{side}{suffix}"),
            MarginPicture {
                width: width as f32 * scale,
                height: height as f32 * scale,
                picture: crate::picture::Picture::new(data.into()),
            },
        );
        Some(())
    }

    pub(crate) fn validate(&self, old: &Self) -> Option<(Vec<MergedRange>, [String; 2])> {
        let mut size = paper(self.paper_code)
            .or_else(|| (old.paper_code == self.paper_code).then_some((612., 792.)))?;
        if self.landscape {
            size = (size.1, size.0)
        }
        let [top, right, bottom, left, header, footer] = self.margins;
        if self.margins.iter().any(|x| !(0.0..=20.).contains(x))
            || (left + right) * 72. >= size.0
            || (top + bottom) * 72. >= size.1
            || header > top
            || footer > bottom
            || !(10..=400).contains(&self.scale)
            || self.fit.is_some_and(|(w, h)| w > 32767 || h > 32767)
            || self.texts.iter().any(|s| {
                s.encode_utf16().count() > 255
                    || s.chars()
                        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            })
        {
            return None;
        }
        for (ids, limit) in [
            (&self.row_breaks, MAX_EXCEL_ROWS),
            (&self.col_breaks, MAX_EXCEL_COLS),
        ] {
            if ids.len() > MAX_BREAKS || ids.iter().any(|&i| i == 0 || i >= limit) {
                return None;
            }
        }
        let mut areas = Vec::new();
        if self.area != old.area && !self.area.trim().is_empty() {
            for part in self.area.split(',') {
                let (a, b) = part.split_once(':').unwrap_or((part, part));
                let (r, c) = parse_cell_ref(a)?;
                let (y, x) = parse_cell_ref(b)?;
                if r.max(y) >= MAX_EXCEL_ROWS || c.max(x) >= MAX_EXCEL_COLS || areas.len() >= 256 {
                    return None;
                }
                areas.push(MergedRange::clamped(r.min(y), c.min(x), r.max(y), c.max(x)));
            }
        }
        Some((
            areas,
            [
                title_span(&self.rows, true)?,
                title_span(&self.columns, false)?,
            ],
        ))
    }

    pub(crate) fn apply(
        &self,
        sheet: &mut Sheet,
        old: &Self,
        areas: &[MergedRange],
        titles: [String; 2],
    ) {
        if self.area != old.area {
            sheet.name_print_area(areas);
        }
        if self.rows != old.rows || self.columns != old.columns {
            sheet
                .local_names
                .retain(|k, _| !k.eq_ignore_ascii_case(TITLES));
            let name = sheet.name.replace('\'', "''");
            let titles = titles
                .into_iter()
                .filter(|s| !s.is_empty())
                .map(|s| format!("'{name}'!{s}"))
                .collect::<Vec<_>>()
                .join(",");
            if !titles.is_empty() {
                sheet.local_names.insert(TITLES.into(), titles);
            }
        }
        if self.eastern != old.eastern {
            if self.eastern {
                sheet.local_names.insert(DIGITS.into(), "1".into());
                sheet.hidden_names.insert(DIGITS.into());
            } else {
                sheet.local_names.remove(DIGITS);
                sheet.hidden_names.remove(DIGITS);
            }
        }
        let p = &mut sheet.page_parts;
        p.pictures.clone_from(&self.pictures);
        put(&mut p.properties, "fitToPage", u8::from(self.fit.is_some()));
        p.page
            .retain(|(k, _)| !matches!(k.as_str(), "scale" | "fitToWidth" | "fitToHeight"));
        if let Some((w, h)) = self.fit {
            put(&mut p.page, "fitToWidth", w);
            put(&mut p.page, "fitToHeight", h);
        } else {
            put(&mut p.page, "scale", self.scale);
        }
        put(&mut p.page, "paperSize", self.paper_code);
        put(
            &mut p.page,
            "orientation",
            if self.landscape {
                "landscape"
            } else {
                "portrait"
            },
        );
        put(
            &mut p.page,
            "pageOrder",
            if self.across_first {
                "overThenDown"
            } else {
                "downThenOver"
            },
        );
        for (k, v) in [
            ("gridLines", self.gridlines),
            ("headings", self.headings),
            ("horizontalCentered", self.centered),
            ("verticalCentered", self.centered_down),
        ] {
            put(&mut p.options, k, u8::from(v));
        }
        p.margins = EDGES
            .into_iter()
            .zip(self.margins)
            .map(|(k, v)| (k.into(), v.to_string()))
            .collect();
        let (flags, texts) = p.header.get_or_insert_with(Default::default);
        put(flags, "differentFirst", u8::from(self.different_first));
        put(flags, "differentOddEven", u8::from(self.different_even));
        *texts = TEXT_KEYS
            .into_iter()
            .zip(&self.texts)
            .filter(|(_, s)| !s.is_empty())
            .map(|(k, v)| (k.into(), v.clone()))
            .collect();
        update_breaks(&mut p.rows, &self.row_breaks, MAX_EXCEL_COLS - 1);
        update_breaks(&mut p.cols, &self.col_breaks, MAX_EXCEL_ROWS - 1);
    }
}

type Attributes = Vec<(String, String)>;

/// An embedded header or footer picture with its printed size in points.
#[derive(Debug, Clone, PartialEq)]
pub struct MarginPicture {
    pub picture: crate::picture::Picture,
    pub width: f32,
    pub height: f32,
}

/// The parts of a worksheet about printing, kept to be written again.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct PageParts {
    properties: Attributes,
    options: Attributes,
    margins: Attributes,
    page: Attributes,
    /// `headerFooter` with its attributes and the texts in it.
    header: Option<(Attributes, Attributes)>,
    pub(crate) pictures: std::collections::BTreeMap<String, MarginPicture>,
    rows: Vec<PageBreak>,
    cols: Vec<PageBreak>,
}

/// The attributes without a namespace. Those with one point at parts of the
/// file that are not kept, such as the settings of one printer.
fn attributes(node: Node<'_, '_>) -> Attributes {
    node.attributes()
        .filter(|a| a.namespace().is_none())
        .map(|a| (a.name().to_owned(), a.value().to_owned()))
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
struct PageBreak {
    id: u32,
    min: u32,
    max: u32,
    manual: bool,
    pivot: bool,
}

fn breaks(node: Node<'_, '_>, last: u32) -> Vec<PageBreak> {
    node.children()
        .filter(|n| n.tag_name().name() == "brk")
        .filter_map(|n| {
            let id = n.attribute("id")?.parse().ok()?;
            (id > 0 && id < last).then(|| PageBreak {
                id,
                min: n.attribute("min").and_then(|v| v.parse().ok()).unwrap_or(0),
                max: n.attribute("max").and_then(|v| v.parse().ok()).unwrap_or(0),
                manual: matches!(n.attribute("man"), Some("1" | "true")),
                pivot: matches!(n.attribute("pt"), Some("1" | "true")),
            })
        })
        .take(MAX_BREAKS)
        .collect()
}

// Multiple partial breaks can start at the same row or column.
fn positions(breaks: &[PageBreak]) -> Vec<u32> {
    let mut ids: Vec<_> = breaks.iter().filter(|b| b.manual).map(|b| b.id).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn get<'a>(of: &'a Attributes, name: &str) -> Option<&'a str> {
    of.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

fn on(of: &Attributes, name: &str) -> bool {
    matches!(get(of, name), Some("1" | "true"))
}

fn number(of: &Attributes, name: &str) -> Option<f32> {
    get(of, name)?.parse().ok().filter(|v: &f32| v.is_finite())
}

/// The measures of a paper by its number in a workbook.
fn paper(code: u32) -> Option<(f32, f32)> {
    const MM: f32 = 72. / 25.4;
    Some(match code {
        1 | 2 => (612., 792.),
        3 | 4 => (792., 1224.),
        5 => (612., 1008.),
        6 => (396., 612.),
        7 => (522., 756.),
        8 => (297. * MM, 420. * MM),
        9 | 10 => (210. * MM, 297. * MM),
        11 => (148. * MM, 210. * MM),
        12 => (250. * MM, 354. * MM),
        13 => (176. * MM, 250. * MM),
        14 => (612., 936.),
        66 => (420. * MM, 594. * MM),
        70 => (105. * MM, 148. * MM),
        _ => return None,
    })
}

fn escaped(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            '\n' => out.push_str("&#10;"),
            c => out.push(c),
        }
    }
}

fn start(name: &str, attributes: &Attributes, end: &str, out: &mut String) {
    out.push('<');
    out.push_str(name);
    for (name, value) in attributes {
        out.push_str(&format!(" {name}=\""));
        escaped(value, out);
        out.push('"');
    }
    out.push_str(end);
}

/// Whether an attribute of the page setup says what is so without it.
fn is_usual(key: &str, value: &str) -> bool {
    let same = |usual: f32| {
        let value = value.parse::<f32>();
        value.is_ok_and(|value| (value - usual).abs() < 1e-4)
    };
    match key {
        "autoPageBreaks" | "gridLinesSet" | "scaleWithDoc" | "alignWithMargins"
        | "usePrinterDefaults" => matches!(value, "1" | "true"),
        "fitToPage" | "gridLines" | "headings" | "horizontalCentered" | "verticalCentered"
        | "useFirstPageNumber" | "blackAndWhite" | "draft" | "differentFirst"
        | "differentOddEven" => matches!(value, "0" | "false"),
        "left" | "right" => same(0.7),
        "top" | "bottom" => same(0.75),
        "header" | "footer" => same(0.3),
        "scale" => same(100.),
        "paperSize" => same(9.),
        "copies" => same(1.),
        "orientation" => matches!(value, "portrait" | "default"),
        "pageOrder" => value == "downThenOver",
        "cellComments" => value == "none",
        "errors" => value == "displayed",
        // Of one printer, or without a meaning unless another attribute turns them on.
        "horizontalDpi" | "verticalDpi" | "fitToWidth" | "fitToHeight" | "firstPageNumber" => true,
        _ => false,
    }
}

impl PageParts {
    /// Whether all of it is what Excel does without being told.
    fn is_usual(&self) -> bool {
        let usual = |of: &Attributes| of.iter().all(|(key, value)| is_usual(key, value));
        [&self.properties, &self.options, &self.margins, &self.page]
            .into_iter()
            .all(usual)
            && self.header.as_ref().is_none_or(|(flags, texts)| {
                usual(flags) && texts.iter().all(|(_, text)| text.is_empty())
            })
            && self.pictures.is_empty()
            && !self
                .rows
                .iter()
                .chain(&self.cols)
                .any(|at| at.manual || at.pivot)
    }

    pub(crate) fn changed_elements(&self, old: &Self) -> impl Iterator<Item = &'static str> {
        [
            ("printOptions", self.options != old.options),
            ("pageMargins", self.margins != old.margins),
            ("pageSetup", self.page != old.page),
            ("headerFooter", self.header != old.header),
            ("rowBreaks", self.rows != old.rows),
            ("colBreaks", self.cols != old.cols),
        ]
        .into_iter()
        .filter_map(|(name, changed)| changed.then_some(name))
    }

    /// Reads one child of `worksheet`, if it is about printing.
    pub(crate) fn read(&mut self, node: Node<'_, '_>) {
        match node.tag_name().name() {
            "sheetPr" => {
                self.properties = node
                    .children()
                    .find(|n| n.tag_name().name() == "pageSetUpPr")
                    .map(attributes)
                    .unwrap_or_default();
            }
            "printOptions" => self.options = attributes(node),
            "pageMargins" => self.margins = attributes(node),
            "pageSetup" => self.page = attributes(node),
            "headerFooter" => {
                let texts = node.children().filter(|n| n.is_element()).map(|n| {
                    let text = n
                        .children()
                        .filter(|c| c.is_text())
                        .filter_map(|c| c.text())
                        .collect::<String>();
                    (n.tag_name().name().to_owned(), text)
                });
                self.header = Some((attributes(node), texts.collect()));
            }
            "rowBreaks" => self.rows = breaks(node, MAX_EXCEL_ROWS),
            "colBreaks" => self.cols = breaks(node, MAX_EXCEL_COLS),
            _ => {}
        }
    }

    /// Print settings inside the worksheet properties.
    pub(crate) fn first(&self) -> String {
        let mut out = String::new();
        if !self.properties.is_empty() {
            start("pageSetUpPr", &self.properties, "/>", &mut out);
        }
        out
    }

    /// The parts that come after the cells and before the drawings.
    pub(crate) fn last(&self) -> String {
        tracing::trace!(
            rows = self.rows.len(),
            columns = self.cols.len(),
            headers_or_footers = self.header.is_some(),
            "writing worksheet print settings"
        );
        let mut out = String::new();
        self.settings(["printOptions", "pageMargins", "pageSetup"], &mut out);
        self.breaks(&mut out);
        out
    }

    /// The same parts in the order that a custom view has them in.
    pub(crate) fn in_view(&self) -> String {
        let mut out = String::new();
        self.breaks(&mut out);
        self.settings(["pageMargins", "printOptions", "pageSetup"], &mut out);
        out
    }

    /// Whether the sheet is made smaller to fit on a number of pages.
    pub(crate) fn fits_pages(&self) -> bool {
        on(&self.properties, "fitToPage")
    }

    pub(crate) fn set_fits_pages(&mut self, fits: bool) {
        self.properties.retain(|(key, _)| key != "fitToPage");
        if fits {
            put(&mut self.properties, "fitToPage", 1);
        }
    }

    fn settings(&self, names: [&str; 3], out: &mut String) {
        for name in names {
            let attributes = match name {
                "printOptions" => &self.options,
                "pageMargins" => &self.margins,
                _ => &self.page,
            };
            // Excel takes no margins with one of the six missing.
            if !attributes.is_empty() && (name != "pageMargins" || attributes.len() == 6) {
                start(name, attributes, "/>", out);
            }
        }
        if let Some((attributes, texts)) = &self.header {
            start("headerFooter", attributes, ">", out);
            for (name, text) in texts {
                start(name, &Vec::new(), ">", out);
                escaped(text, out);
                out.push_str(&format!("</{name}>"));
            }
            out.push_str("</headerFooter>");
        }
    }

    fn breaks(&self, out: &mut String) {
        for (name, breaks) in [("rowBreaks", &self.rows), ("colBreaks", &self.cols)] {
            if breaks.is_empty() {
                continue;
            }
            let count = breaks.len();
            let manual = breaks.iter().filter(|b| b.manual).count();
            out.push_str(&format!(
                r#"<{name} count="{count}" manualBreakCount="{manual}">"#
            ));
            for b in breaks {
                out.push_str(&format!(r#"<brk id="{}""#, b.id));
                if b.min != 0 {
                    out.push_str(&format!(r#" min="{}""#, b.min));
                }
                out.push_str(&format!(r#" max="{}" man="{}""#, b.max, u8::from(b.manual)));
                if b.pivot {
                    out.push_str(r#" pt="1""#);
                }
                out.push_str("/>");
            }
            out.push_str(&format!("</{name}>"));
        }
    }

    /// Rows or columns were put in or taken out at `at`.
    pub(crate) fn shift(&mut self, at: u32, count: u32, rows: bool, delete: bool) {
        let delta = if delete {
            -i64::from(count)
        } else {
            i64::from(count)
        };
        let (along, across) = if rows {
            (&mut self.rows, &mut self.cols)
        } else {
            (&mut self.cols, &mut self.rows)
        };
        along.retain_mut(|b| {
            let Some(id) = crate::keep::shift_break(b.id, at, delta, rows) else {
                return false;
            };
            b.id = id;
            true
        });
        across.retain_mut(|b| {
            let span = if rows {
                MergedRange::clamped(b.min, 0, b.max, u32::MAX)
            } else {
                MergedRange::clamped(0, b.min, u32::MAX, b.max)
            };
            let Some(new) = crate::keep::shift_range(span, at, delta, rows) else {
                return false;
            };
            (b.min, b.max) = if rows {
                (new.start_row, new.end_row)
            } else {
                (new.start_col, new.end_col)
            };
            true
        });
    }
}

/// The ranges of a name such as `Sheet1!$A$1:$C$9,Sheet1!$E:$F`. Empty when it
/// is anything else, such as a formula.
fn ranges(text: &str) -> Vec<MergedRange> {
    let mut parts = vec![String::new()];
    let mut quoted = false;
    for c in text.chars() {
        if c == '\'' {
            quoted = !quoted;
        }
        match c {
            ',' if !quoted => parts.push(String::new()),
            c => parts.last_mut().unwrap().push(c),
        }
    }
    let range = |part: &String| {
        let part = part.trim();
        let cells = part.rsplit_once('!').map_or(part, |(_, cells)| cells);
        let cells = cells.replace('$', "");
        let (from, to) = cells.split_once(':').unwrap_or((&cells, &cells));
        let row = |s: &str| s.parse::<u32>().ok()?.checked_sub(1);
        let (a, b) = if let (Some(a), Some(b)) = (parse_cell_ref(from), parse_cell_ref(to)) {
            (a, b)
        } else if let (Some(a), Some(b)) = (row(from), row(to)) {
            ((a, 0), (b, MAX_EXCEL_COLS - 1))
        } else {
            let (a, b) = (col_name_to_index(from)?, col_name_to_index(to)?);
            ((0, a), (MAX_EXCEL_ROWS - 1, b))
        };
        Some(MergedRange::clamped(
            a.0.min(b.0),
            a.1.min(b.1),
            a.0.max(b.0),
            a.1.max(b.1),
        ))
    };
    parts
        .iter()
        .take(256)
        .map(range)
        .collect::<Option<_>>()
        .unwrap_or_default()
}

impl Sheet {
    fn local_name(&self, name: &str) -> Option<&str> {
        self.local_names
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// How the file asks for this sheet to be printed.
    pub fn page_setup(&self) -> PageSetup {
        let parts = &self.page_parts;
        let page = &parts.page;
        let pages = |name| {
            let n = get(page, name).and_then(|v| v.parse().ok());
            n.unwrap_or(1u32)
        };
        let inches = |name| number(&parts.margins, name).map(|v| v.clamp(0., 20.) * 72.);
        let margins = || {
            Some([
                inches("top")?,
                inches("right")?,
                inches("bottom")?,
                inches("left")?,
            ])
        };
        PageSetup {
            paper: get(page, "paperSize")
                .and_then(|v| v.parse().ok())
                .and_then(paper),
            landscape: match get(page, "orientation") {
                Some("landscape") => Some(true),
                Some("portrait") => Some(false),
                _ => None,
            },
            scale: get(page, "scale")
                .and_then(|v| v.parse::<u16>().ok())
                .map(|v| v.clamp(10, 400)),
            fit: on(&parts.properties, "fitToPage")
                .then(|| (pages("fitToWidth"), pages("fitToHeight"))),
            margins: margins(),
            gridlines: on(&parts.options, "gridLines"),
            headings: on(&parts.options, "headings"),
            centered: on(&parts.options, "horizontalCentered"),
            centered_down: on(&parts.options, "verticalCentered"),
            across_first: get(page, "pageOrder") == Some("overThenDown"),
            row_breaks: positions(&parts.rows),
            col_breaks: positions(&parts.cols),
        }
    }

    /// The ranges the file asks to print. Empty for the whole sheet.
    pub fn print_areas(&self) -> Vec<MergedRange> {
        self.local_name(AREA).map(ranges).unwrap_or_default()
    }

    /// Whether the file has a print area that is not a list of cells, such as
    /// one that a formula works out.
    pub fn has_other_print_area(&self) -> bool {
        self.local_name(AREA).is_some() && self.print_areas().is_empty()
    }

    fn margin_variant(&self, page: usize) -> &'static str {
        let Some((flags, _)) = &self.page_parts.header else {
            return "";
        };
        if page == 1 && on(flags, "differentFirst") {
            "FIRST"
        } else if page.is_multiple_of(2) && on(flags, "differentOddEven") {
            "EVEN"
        } else {
            ""
        }
    }

    /// Picture for a one-based sheet page and physical section (0 left, 1 centre, 2 right).
    pub fn page_picture(
        &self,
        page: usize,
        footer: bool,
        section: usize,
    ) -> Option<&MarginPicture> {
        let side = ["L", "C", "R"].get(section)?;
        let edge = if footer { "F" } else { "H" };
        self.page_parts
            .pictures
            .get(&format!("{side}{edge}{}", self.margin_variant(page)))
    }

    /// Header and footer markup for a one-based page within this sheet.
    /// An explicitly different but absent variant means a blank margin.
    pub fn page_text(&self, page: usize) -> [&str; 2] {
        let Some((_, texts)) = &self.page_parts.header else {
            return ["", ""];
        };
        let keys = match self.margin_variant(page) {
            "FIRST" => ["firstHeader", "firstFooter"],
            "EVEN" => ["evenHeader", "evenFooter"],
            _ => ["oddHeader", "oddFooter"],
        };
        keys.map(|key| get(texts, key).unwrap_or_default())
    }

    /// Header and footer distances from the paper edges, in points.
    pub fn page_text_offsets(&self) -> [f32; 2] {
        ["header", "footer"].map(|key| {
            number(&self.page_parts.margins, key)
                .filter(|v| (0.0..=20.0).contains(v))
                .unwrap_or(0.3)
                * 72.
        })
    }

    /// Whether the header and footer follow the sheet scale and side margins.
    pub fn page_text_layout(&self) -> [bool; 2] {
        ["scaleWithDoc", "alignWithMargins"].map(|key| {
            self.page_parts
                .header
                .as_ref()
                .and_then(|(flags, _)| get(flags, key))
                .is_none_or(|value| !matches!(value, "0" | "false"))
        })
    }

    /// Whether the file has a header or a footer.
    pub fn has_headers(&self) -> bool {
        let texts = self.page_parts.header.iter().flat_map(|(_, texts)| texts);
        texts.into_iter().any(|(_, text)| !text.trim().is_empty())
    }

    /// The rows and the columns to print on every page, first and last.
    pub fn print_titles(&self) -> (Option<Span>, Option<Span>) {
        let (mut rows, mut cols) = (None, None);
        for r in self.local_name(TITLES).map(ranges).unwrap_or_default() {
            if r.start_col == 0 && r.end_col == MAX_EXCEL_COLS - 1 {
                rows = Some((r.start_row, r.end_row));
            } else if r.start_row == 0 && r.end_row == MAX_EXCEL_ROWS - 1 {
                cols = Some((r.start_col, r.end_col));
            }
        }
        (rows, cols)
    }

    pub(crate) fn name_print_area(&mut self, areas: &[MergedRange]) {
        self.local_names
            .retain(|name, _| !name.eq_ignore_ascii_case(AREA));
        let sheet = self.name.replace('\'', "''");
        let one = |r: &MergedRange| {
            format!(
                "'{sheet}'!${}${}:${}${}",
                col_index_to_name(r.start_col),
                r.start_row + 1,
                col_index_to_name(r.end_col),
                r.end_row + 1,
            )
        };
        if !areas.is_empty() {
            let text = areas.iter().map(one).collect::<Vec<_>>().join(",");
            self.local_names.insert(AREA.into(), text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_both_new_and_existing_xlsx() {
        let mut session = crate::EditSession::new_blank(true);
        session.set_cell_input(0, 2, 2, "42").unwrap();
        let mut p = session.workbook().sheets[0].page_settings();
        p.paper_code = 5;
        p.landscape = true;
        p.margins = [0.8, 0.4, 0.9, 0.6, 0.2, 0.3];
        p.fit = Some((2, 0));
        p.centered = true;
        p.centered_down = true;
        p.gridlines = true;
        p.headings = true;
        p.across_first = true;
        p.area = "A1:C3,E5:F7".into();
        p.columns = "A:B".into();
        p.rows = "1:2".into();
        p.row_breaks = vec![2, 6];
        p.col_breaks = vec![2];
        p.eastern = true;
        p.different_first = true;
        p.different_even = true;
        p.texts = ["&L&A", "&C&P / &N", "&R&D", "&T", "&C&F", "&L&&"].map(String::from);
        session.set_page_settings(0, &p).unwrap();
        let reopen = |session: &crate::EditSession| {
            let bytes = crate::write_xlsx(session.workbook()).unwrap();
            crate::EditSession::open(
                &bytes,
                Some("pages.xlsx"),
                &crate::SecurityLimits::default(),
            )
            .unwrap()
        };
        let mut existing = reopen(&session);
        let sheet = &existing.workbook().sheets[0];
        assert_eq!(sheet.page_settings(), p);
        assert_eq!(sheet.page_text(1), ["&C&F", "&L&&"]);
        assert_eq!(sheet.page_text(2), ["&R&D", "&T"]);
        assert_eq!(sheet.page_text(3), ["&L&A", "&C&P / &N"]);
        assert_eq!(sheet.print_titles(), (Some((0, 1)), Some((0, 1))));
        let mut next = p.clone();
        next.fit = None;
        next.scale = 125;
        next.row_breaks.remove(0);
        next.col_breaks.clear();
        next.area.clear();
        next.columns.clear();
        next.rows.clear();
        next.eastern = false;
        next.texts[0] = "&LUpdated".into();
        existing.set_page_settings(0, &next).unwrap();
        assert_eq!(reopen(&existing).workbook().sheets[0].page_settings(), next);
        assert!(existing.undo());
        assert_eq!(existing.workbook().sheets[0].page_settings(), p);
    }

    #[test]
    fn invalid_settings_leave_no_checkpoint() {
        let mut session = crate::EditSession::new_blank(false);
        let original = session.workbook().sheets[0].page_settings();
        for i in 0..9 {
            let mut bad = original.clone();
            match i {
                0 => bad.area = "A1:B3,XFE4".into(),
                1 => bad.rows = "0:1".into(),
                2 => bad.columns = "D:B".into(),
                3 => bad.scale = 401,
                4 => bad.margins[0] = f32::NAN,
                5 => bad.margins[1] = 12.,
                6 => bad.texts[0] = "😀".repeat(128),
                7 => bad.row_breaks.push(0),
                _ => bad.col_breaks.push(MAX_EXCEL_COLS),
            }
            assert!(session.set_page_settings(0, &bad).is_err());
            assert_eq!(session.workbook().sheets[0].page_settings(), original);
        }
        assert!(!session.undo());
    }

    #[test]
    fn reads_areas_and_titles() {
        let area = |text| {
            ranges(text)
                .into_iter()
                .map(|r| (r.start_row, r.start_col, r.end_row, r.end_col))
                .collect::<Vec<_>>()
        };
        assert_eq!(area("Sheet1!$A$1:$C$9"), [(0, 0, 8, 2)]);
        assert_eq!(
            area("'a, ''b''!'!$B$2,Data!$D$9:$C$4"),
            [(1, 1, 1, 1), (3, 2, 8, 3)]
        );
        assert_eq!(area("s!$1:$2"), [(0, 0, 1, MAX_EXCEL_COLS - 1)]);
        assert_eq!(area("s!$B:$C"), [(0, 1, MAX_EXCEL_ROWS - 1, 2)]);
        for bad in [
            "OFFSET(A1,0,0,5,5)",
            "s!#REF!",
            "",
            "s!$A$1,#REF!",
            "s!$0:$3",
        ] {
            assert!(area(bad).is_empty(), "{bad}");
        }
        let mut sheet = Sheet::new("تقرير 'أ'");
        sheet.name_print_area(&[MergedRange::clamped(1, 1, 4, 3)]);
        assert_eq!(sheet.local_names[AREA], "'تقرير ''أ'''!$B$2:$D$5");
        assert_eq!(sheet.print_areas(), [MergedRange::clamped(1, 1, 4, 3)]);
        sheet.name_print_area(&[]);
        assert!(sheet.print_areas().is_empty());
        sheet
            .local_names
            .insert(TITLES.into(), "s!$A:$B,s!$2:$3".into());
        assert_eq!(sheet.print_titles(), (Some((1, 2)), Some((0, 1))));
    }

    #[test]
    fn page_variants_are_selected_only_when_enabled() {
        let mut sheet = Sheet::new("Test");
        let xml = r#"<headerFooter differentFirst="1" differentOddEven="true" scaleWithDoc="0"><oddHeader>nor<!--split-->mal</oddHeader><firstFooter>&amp;F</firstFooter><evenHeader>even</evenHeader></headerFooter>"#;
        let doc = roxmltree::Document::parse(xml).unwrap();
        sheet.page_parts.read(doc.root_element());
        assert_eq!(sheet.page_text(1), ["", "&F"]);
        assert_eq!(sheet.page_text(2), ["even", ""]);
        assert_eq!(sheet.page_text(3), ["normal", ""]);
        assert_eq!(sheet.page_text_layout(), [false, true]);
        sheet.page_parts.header.as_mut().unwrap().0.clear();
        assert_eq!(sheet.page_text(1), sheet.page_text(3));
        assert_eq!(sheet.page_text(2), sheet.page_text(3));
    }

    fn manual(id: u32, max: u32) -> PageBreak {
        PageBreak {
            id,
            min: 0,
            max,
            manual: true,
            pivot: false,
        }
    }

    #[test]
    fn breaks_omit_defaults_and_keep_partial_pivot_limits() {
        let parts = PageParts {
            rows: vec![manual(5, MAX_EXCEL_COLS - 1)],
            cols: vec![
                manual(3, MAX_EXCEL_ROWS - 1),
                PageBreak {
                    min: 2,
                    pivot: true,
                    ..manual(6, 10)
                },
            ],
            ..Default::default()
        };
        let xml = parts.last();
        assert!(xml.contains(r#"<brk id="5" max="16383" man="1"/>"#));
        assert!(xml.contains(r#"<brk id="3" max="1048575" man="1"/>"#));
        assert!(xml.contains(r#"<brk id="6" min="2" max="10" man="1" pt="1"/>"#));
    }

    #[test]
    fn breaks_move_with_their_rows() {
        let mut parts = PageParts {
            rows: vec![manual(5, 20), manual(10, 20)],
            ..PageParts::default()
        };
        parts.shift(5, 2, true, false);
        assert_eq!(positions(&parts.rows), [7, 12]);
        parts.shift(0, 3, true, true);
        assert_eq!(positions(&parts.rows), [4, 9]);
        parts.shift(1, 20, true, true);
        assert!(parts.rows.is_empty());
    }

    #[test]
    fn a_saved_copy_prints_the_same() {
        let pairs = |list: &[(&str, &str)]| {
            let list = list.iter().map(|(n, v)| (n.to_string(), v.to_string()));
            list.collect::<Attributes>()
        };
        let mut session = crate::EditSession::new_blank(false);
        session.set_cell_input(0, 0, 0, "1").unwrap();
        // Two areas, on a sheet whose name has the marks around it.
        let areas = [
            MergedRange::clamped(0, 0, 9, 3),
            MergedRange::clamped(12, 1, 12, 1),
        ];
        session.set_print_area(0, &areas).unwrap();
        let mut book = session.workbook().clone();
        let six = ["left", "right", "top", "bottom", "header", "footer"];
        book.sheets[0].page_parts = PageParts {
            properties: pairs(&[("fitToPage", "1"), ("autoPageBreaks", "0")]),
            options: pairs(&[
                ("gridLines", "1"),
                ("horizontalCentered", "1"),
                ("verticalCentered", "1"),
            ]),
            margins: pairs(&six.map(|side| (side, "0.5"))),
            page: pairs(&[
                ("paperSize", "8"),
                ("orientation", "landscape"),
                ("fitToHeight", "0"),
            ]),
            pictures: Default::default(),
            header: Some((
                pairs(&[("differentFirst", "1")]),
                pairs(&[("oddFooter", "&C&P / &N \"<تقرير>\"")]),
            )),
            rows: vec![
                manual(5, 12),
                PageBreak {
                    id: 40,
                    min: 2,
                    max: 10,
                    manual: false,
                    pivot: true,
                },
            ],
            cols: vec![manual(2, MAX_EXCEL_ROWS - 1)],
        };
        let bytes = crate::write_xlsx(&book).unwrap();
        let limits = crate::SecurityLimits::default();
        let again = crate::parse_bytes(&bytes, Some("a.xlsx"), &limits).unwrap();
        let sheet = &again.sheets[0];
        assert_eq!(sheet.page_parts, book.sheets[0].page_parts);
        assert_eq!(sheet.print_areas(), areas);
        let setup = sheet.page_setup();
        assert_eq!(setup.row_breaks, [5]);
        assert_eq!(setup.col_breaks, [2]);
        assert_eq!(setup.landscape, Some(true));
        assert_eq!(setup.fit, Some((1, 0)));
        assert_eq!(setup.margins, Some([36.; 4]));
        assert_eq!(sheet.page_text_offsets(), [36.; 2]);
        assert!(setup.gridlines && !setup.headings);
        assert!(setup.centered && setup.centered_down);
        // The choice can be taken back.
        assert!(session.undo());
        assert!(session.workbook().sheets[0].print_areas().is_empty());
    }
}

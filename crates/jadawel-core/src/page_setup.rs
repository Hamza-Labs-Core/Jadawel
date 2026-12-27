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

impl PageParts {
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
        for (name, attributes) in [
            ("printOptions", &self.options),
            ("pageMargins", &self.margins),
            ("pageSetup", &self.page),
        ] {
            // Excel takes no margins with one of the six missing.
            if !attributes.is_empty() && (name != "pageMargins" || attributes.len() == 6) {
                start(name, attributes, "/>", &mut out);
            }
        }
        if let Some((attributes, texts)) = &self.header {
            start("headerFooter", attributes, ">", &mut out);
            for (name, text) in texts {
                start(name, &Vec::new(), ">", &mut out);
                escaped(text, &mut out);
                out.push_str(&format!("</{name}>"));
            }
            out.push_str("</headerFooter>");
        }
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
                out.push_str(&format!(
                    r#"<brk id="{}" min="{}" max="{}" man="{}" pt="{}"/>"#,
                    b.id,
                    b.min,
                    b.max,
                    u8::from(b.manual),
                    u8::from(b.pivot)
                ));
            }
            out.push_str(&format!("</{name}>"));
        }
        out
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

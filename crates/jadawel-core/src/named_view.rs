// SPDX-License-Identifier: MPL-2.0
//! Named views of one sheet: its order, its filter, and its hidden rows and columns. They
//! have nothing to do with the named views of the whole workbook.
use std::collections::BTreeMap;
use std::fmt::Write;

use roxmltree::{Document, Node};

use crate::custom_view::{hidden_cols, hidden_rows, is_guid, new_guid, spans};
use crate::edit::{ranges_intersect, SortLevel, SortOn};
use crate::filter::{AutoFilter, FilterRule};
use crate::keep::{child, declares, elements, is_on, raw, tag_len, tag_name, Edits, MAIN};
use crate::model::{
    col_index_to_name, parse_range_ref, Color, MergedRange, Sheet, Workbook, MAX_EXCEL_COLS,
    MAX_EXCEL_ROWS,
};
use crate::page_setup::area_text;
use crate::table_xml::escape_xml_attr;

pub(crate) const NS: &str =
    "http://schemas.microsoft.com/office/spreadsheetml/2019/namedsheetviews";
/// The names that an identity of a filter needs.
pub(crate) const UID: &str = "http://schemas.microsoft.com/office/spreadsheetml/2014/revision";
/// Excel leaves an extension with another address alone.
const EXTENSION: &str = "{6B0C7A52-3E0F-4C1D-9A53-7D1F0A5B2C44}";
const OWN: &str = "urn:jadawel:sheet-view";
/// The most views of a sheet.
pub const MAX_SHEET_VIEWS: usize = 256;

/// The order of the rows of a sheet.
#[derive(Debug, Clone, PartialEq)]
pub struct SheetSort {
    /// The rows that are sorted, without their titles.
    pub range: MergedRange,
    pub case_sensitive: bool,
    /// The most important one first. Their keys are columns.
    pub levels: Vec<SortLevel>,
}

/// A named view of a sheet.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedSheetView {
    pub name: String,
    pub(crate) id: String,
    body: Body,
}

#[derive(Debug, Clone, PartialEq)]
enum Body {
    Look(Box<Look>),
    /// From Excel, with something that Jadawel does not understand. Its element says itself
    /// what its names mean.
    Kept(String),
}

/// How a sheet looks in a view.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Look {
    /// Without the columns with a color, whose number is only right in one workbook.
    pub filter: Option<AutoFilter>,
    /// The colors that the filter looks for, and whether each one is that of the text.
    pub colors: BTreeMap<u32, (Color, bool)>,
    pub sort: Option<SheetSort>,
    pub rows: Vec<(u32, u32)>,
    pub cols: Vec<(u32, u32)>,
}

impl NamedSheetView {
    pub(crate) fn new(name: &str, id: String, look: Look) -> Self {
        Self {
            name: name.to_owned(),
            id,
            body: Body::Look(Box::new(look)),
        }
    }

    pub(crate) fn look(&self) -> Option<&Look> {
        match &self.body {
            Body::Look(look) => Some(look),
            Body::Kept(_) => None,
        }
    }

    pub(crate) fn set_look(&mut self, look: Look) {
        self.body = Body::Look(Box::new(look));
    }

    /// Whether Jadawel can show it. Others stay in the file as they are.
    pub fn is_understood(&self) -> bool {
        self.look().is_some()
    }

    pub fn has_filter(&self) -> bool {
        self.look().is_some_and(|look| look.filter.is_some())
    }

    /// The columns that sort the sheet, the most important one first, and whether each one
    /// starts with the largest.
    pub fn sorted_by(&self) -> Vec<(u32, bool)> {
        let sort = self.look().and_then(|look| look.sort.as_ref());
        sort.map_or_else(Vec::new, |sort| {
            let levels = sort.levels.iter();
            levels.map(|level| (level.key, level.descending)).collect()
        })
    }

    pub fn has_hidden_lines(&self) -> bool {
        let look = self.look();
        look.is_some_and(|look| !look.rows.is_empty() || !look.cols.is_empty())
    }

    fn read(node: Node<'_, '_>) -> Option<Self> {
        let name = node.attribute("name").filter(|name| !name.is_empty())?;
        let id = node.attribute("id").filter(|id| is_guid(id))?;
        let body = match Look::read(node) {
            Some(look) => Body::Look(Box::new(look)),
            None => Body::Kept(alone(node)),
        };
        Some(Self {
            name: crate::xml_text::from_file(name).into_owned(),
            id: id.to_ascii_uppercase(),
            body,
        })
    }

    /// The cells that the filter of the sheet needs for it. `None` if it needs none.
    fn place(&self) -> Option<MergedRange> {
        match &self.body {
            Body::Look(look) => look.place(),
            Body::Kept(xml) => {
                let doc = Document::parse(xml).ok()?;
                let (node, _) = sheet_filter(doc.root_element())?;
                parse_range_ref(node.attribute("ref")?)
            }
        }
    }

    /// `filter` is the identity of the filter of the sheet, and `range` has its cells. `is_new`
    /// says that it is another one than in the opened file.
    fn xml(&self, filter: &str, range: Option<MergedRange>, is_new: bool) -> String {
        match &self.body {
            Body::Look(look) => {
                let name = escape_xml_attr(&crate::xml_text::to_attribute(&self.name));
                let own = look.xml(filter, range);
                format!(
                    r#"<namedSheetView name="{name}" id="{}">{own}</namedSheetView>"#,
                    self.id
                )
            }
            Body::Kept(xml) => {
                let range = range.filter(|_| is_new);
                let new = range.and_then(|range| about_filter(xml, filter, range));
                new.unwrap_or_else(|| xml.clone())
            }
        }
    }

    /// Follow the cells. `false` if the view cannot.
    fn shift(&mut self, at: u32, count: u32, rows: bool, delete: bool) -> bool {
        match &mut self.body {
            Body::Look(look) => {
                look.shift(at, count, rows, delete);
                true
            }
            Body::Kept(xml) => {
                // It is right as long as all of it is in front of the change.
                let Ok(doc) = Document::parse(xml) else {
                    return false;
                };
                let mut nodes = doc.descendants();
                nodes.all(|node| {
                    let Some(place) = node.attribute("ref") else {
                        return true;
                    };
                    parse_range_ref(place).is_some_and(|range| match rows {
                        true => range.end_row < at,
                        false => range.end_col < at,
                    })
                })
            }
        }
    }
}

/// An element with all the names that those around it explain.
fn alone(node: Node<'_, '_>) -> String {
    let xml = raw(node);
    let tag = &xml[..tag_len(xml)];
    let at = 1 + tag_name(&xml[1..]).len();
    let mut names = String::new();
    for space in node.namespaces() {
        let name = match space.name() {
            Some("xml") => continue,
            Some(name) => format!("xmlns:{name}"),
            None => "xmlns".to_owned(),
        };
        if !declares(tag, &name) {
            let _ = write!(names, r#" {name}="{}""#, escape_xml_attr(space.uri()));
        }
    }
    format!("{}{names}{}", &xml[..at], &xml[at..])
}

/// What only Jadawel says about a view or about all views of a sheet.
fn extension(attributes: &str, inner: &str) -> String {
    format!(
        r#"<ext xmlns="{MAIN}" uri="{EXTENSION}"><lines xmlns="{OWN}"{attributes}>{inner}</lines></ext>"#
    )
}

/// The element with what only Jadawel says about a view.
fn own_lines<'a, 'i>(view: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    let list = child(view, "extLst")?;
    let own = elements(list).find(|ext| ext.attribute("uri") == Some(EXTENSION))?;
    elements(own).next()
}

/// What a view says about the filter of the sheet itself, and not about that of a table. The
/// second element is the one around it if only Jadawel reads it.
fn sheet_filter<'a, 'i>(view: Node<'a, 'i>) -> Option<(Node<'a, 'i>, Option<Node<'a, 'i>>)> {
    let is_one = |node: &Node<'a, 'i>| {
        node.tag_name().name() == "nsvFilter"
            && matches!(node.attribute("tableId"), None | Some("0"))
    };
    if let Some(node) = elements(view).find(is_one) {
        return Some((node, None));
    }
    let lines = own_lines(view)?;
    Some((elements(lines).find(is_one)?, Some(lines)))
}

/// Let Excel read the filter again that only Jadawel read before.
fn back_in_view(xml: &str) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let (node, lines) = sheet_filter(doc.root_element())?;
    let (lines, filter) = (lines?, alone(node));
    let own = lines.parent_element()?;
    let list = own.parent_element()?;
    let mut edits = Edits::new(xml);
    let says_more = lines.attributes().next().is_some() || elements(lines).count() > 1;
    if !says_more && elements(list).count() == 1 {
        edits.replace(list.range(), filter);
        return Some(edits.finish());
    }
    let at = list.range().start;
    edits.replace(at..at, filter);
    edits.remove(if says_more { node } else { own });
    Some(edits.finish())
}

/// A view that Jadawel does not understand, for another filter of its sheet. `None` if it can
/// stay as it is.
fn about_filter(xml: &str, id: &str, range: MergedRange) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    let (node, lines) = sheet_filter(root)?;
    let own = parse_range_ref(node.attribute("ref")?)?;
    let mut edits = Edits::new(xml);
    let fits = own.start_row == range.start_row
        && own.start_col >= range.start_col
        && own.end_col <= range.end_col;
    if fits {
        edits.attribute(node, "filterId", Some(id));
        edits.attribute(node, "ref", Some(&area_text(&[range])));
        for part in node.descendants() {
            if let Some(at) = part.attribute("colId") {
                let at = at.parse::<u32>().ok()?;
                let at = at.checked_add(own.start_col - range.start_col)?;
                edits.attribute(part, "colId", Some(&at.to_string()));
            }
        }
        let new = edits.finish();
        return match lines {
            Some(_) => back_in_view(&new),
            None => Some(new),
        };
    }
    if lines.is_some() {
        return None;
    }
    // Excel would filter and sort by the wrong columns.
    let filter = alone(node);
    edits.remove(node);
    let apart = extension("", &filter);
    match (own_lines(root), child(root, "extLst")) {
        (Some(lines), _) => edits.append(lines, &filter),
        (None, Some(all)) => edits.append(all, &apart),
        (None, None) => edits.append(root, &format!(r#"<extLst xmlns="{NS}">{apart}</extLst>"#)),
    }
    Some(edits.finish())
}

/// An element of a worksheet inside one of a view.
fn in_main(xml: &str) -> String {
    let at = 1 + tag_name(&xml[1..]).len();
    format!(r#"{} xmlns="{MAIN}"{}"#, &xml[..at], &xml[at..])
}

fn format_xml(color: Color, font: bool) -> String {
    let color = format!(r#"rgb="FF{:02X}{:02X}{:02X}""#, color.r, color.g, color.b);
    let part = match font {
        true => format!("<font><color {color}/></font>"),
        false => format!(
            r#"<fill><patternFill patternType="solid"><fgColor {color}/><bgColor {color}/></patternFill></fill>"#
        ),
    };
    format!("<dxf>{}</dxf>", in_main(&part))
}

/// The color of a format that has only that. `None` for any other one.
fn read_format(node: Node<'_, '_>, font: bool) -> Option<Color> {
    let part = child(node, if font { "font" } else { "fill" })?;
    let color = match font {
        true => child(part, "color")?,
        false => {
            let pattern = child(part, "patternFill")?;
            child(pattern, "fgColor").or_else(|| child(pattern, "bgColor"))?
        }
    };
    let text = color.attribute("rgb")?;
    let is_plain = matches!(text.len(), 6 | 8) && text.bytes().all(|b| b.is_ascii_hexdigit());
    let number = u32::from_str_radix(text, 16).ok().filter(|_| is_plain)?;
    let [_, r, g, b] = number.to_be_bytes();
    Some(Color { r, g, b, a: 255 })
}

fn list(spans: &[(u32, u32)], rows: bool) -> String {
    let name = |at: u32| match rows {
        true => (at + 1).to_string(),
        false => col_index_to_name(at),
    };
    let all = spans.iter();
    let all = all.map(|&(first, last)| format!("{}:{}", name(first), name(last)));
    all.collect::<Vec<_>>().join(",")
}

fn read_list(text: Option<&str>, rows: bool) -> Vec<(u32, u32)> {
    let all = spans(text.unwrap_or_default(), rows).into_iter();
    all.map(|span| (*span.start(), *span.end())).collect()
}

fn read_level(node: Node<'_, '_>, key: u32, color: Option<Color>) -> Option<SortLevel> {
    let known = [
        "ref",
        "descending",
        "sortBy",
        "customList",
        "dxfId",
        "iconSet",
        "iconId",
    ];
    if !node.attributes().all(|a| known.contains(&a.name())) {
        return None;
    }
    let on = match (node.attribute("sortBy"), node.attribute("customList")) {
        (None | Some("value"), None) => SortOn::Values,
        (None | Some("value"), Some(items)) => SortOn::List(
            items
                .split(',')
                .map(|item| item.trim().to_owned())
                .collect(),
        ),
        (Some(by @ ("cellColor" | "fontColor")), _) => SortOn::Color {
            color: color?,
            font: by == "fontColor",
        },
        (Some("icon"), _) => {
            let set = node.attribute("iconSet")?;
            let id = node.attribute("iconId")?.parse().ok()?;
            let is_known = crate::rules::SETS.contains(&set);
            is_known.then(|| SortOn::Icon {
                set: set.to_owned(),
                id,
            })?
        }
        _ => return None,
    };
    Some(SortLevel {
        key,
        descending: is_on(node.attribute("descending")),
        on,
    })
}

fn level_xml(level: &SortLevel, range: MergedRange) -> String {
    let place = MergedRange {
        start_col: level.key,
        end_col: level.key,
        ..range
    };
    let mut xml = format!(r#"<sortCondition ref="{}""#, area_text(&[place]));
    if level.descending {
        xml.push_str(r#" descending="1""#);
    }
    let mut format = String::new();
    match &level.on {
        SortOn::Values => {}
        SortOn::List(items) => {
            let _ = write!(
                xml,
                r#" customList="{}""#,
                escape_xml_attr(&items.join(","))
            );
        }
        SortOn::Color { color, font } => {
            let by = if *font { "fontColor" } else { "cellColor" };
            let _ = write!(xml, r#" sortBy="{by}""#);
            format = format_xml(*color, *font);
        }
        SortOn::Icon { set, id } => {
            let set = escape_xml_attr(set);
            let _ = write!(xml, r#" sortBy="icon" iconSet="{set}" iconId="{id}""#);
        }
    }
    format!("{format}{xml}/>")
}

impl Look {
    /// The parts of a view, if Jadawel understands all of them.
    fn read(node: Node<'_, '_>) -> Option<Self> {
        let mut look = Self::default();
        let mut found = None;
        let mut own = None;
        for part in elements(node) {
            match part.tag_name().name() {
                "nsvFilter" if found.is_none() => found = Some(part),
                "extLst" => {
                    for part in elements(part) {
                        let is_own = part.attribute("uri") == Some(EXTENSION);
                        own = Some(elements(part).next().filter(|_| is_own)?);
                    }
                }
                _ => return None,
            }
        }
        if let Some(own) = own {
            look.rows = read_list(own.attribute("rows"), true);
            look.cols = read_list(own.attribute("columns"), false);
            // One that does not fit the filter of the sheet.
            found = found.or_else(|| child(own, "nsvFilter"));
        }
        let Some(node) = found else {
            return Some(look);
        };
        if !matches!(node.attribute("tableId"), None | Some("0")) {
            return None;
        }
        let range = parse_range_ref(node.attribute("ref")?)?;
        // The columns count from the first one here, whatever the view itself filters.
        let column = |node: Node<'_, '_>| {
            let id = node.attribute("colId")?.parse::<u32>().ok()?;
            range
                .start_col
                .checked_add(id)
                .filter(|c| *c <= range.end_col)
        };
        let said = own.and_then(|own| own.attribute("filter"));
        let mut filter = AutoFilter::new(match said {
            None | Some("0") => range,
            Some(other) => parse_range_ref(other)?,
        });
        let first = filter.range.start_col;
        let width = filter.range.end_col - first;
        for part in elements(node) {
            match part.tag_name().name() {
                "columnFilter" => {
                    let id = column(part)?.checked_sub(first).filter(|id| *id <= width)?;
                    let mut rules = 0;
                    for inner in elements(part) {
                        match inner.tag_name().name() {
                            "dxf" => {}
                            "filter" if elements(inner).next().is_none() => {}
                            "filter" if rules == 0 => {
                                rules += 1;
                                match FilterRule::read(inner)? {
                                    FilterRule::Color(rule) => {
                                        let color = read_format(child(part, "dxf")?, rule.font)?;
                                        look.colors.insert(id, (color, rule.font));
                                    }
                                    rule => {
                                        filter.columns.insert(id, rule);
                                    }
                                }
                            }
                            _ => return None,
                        }
                    }
                }
                "sortRules" => {
                    if !matches!(part.attribute("sortMethod"), None | Some("none")) {
                        return None;
                    }
                    let place = own.and_then(|own| parse_range_ref(own.attribute("sorted")?));
                    let below = range.end_row.min(range.start_row + 1);
                    let mut sort = SheetSort {
                        range: place.unwrap_or(MergedRange {
                            start_row: below,
                            ..range
                        }),
                        case_sensitive: is_on(part.attribute("caseSensitive")),
                        levels: Vec::new(),
                    };
                    for rule in elements(part) {
                        let key = column(rule)?;
                        if !(sort.range.start_col..=sort.range.end_col).contains(&key) {
                            return None;
                        }
                        let format = child(rule, "dxf");
                        let condition = child(rule, "sortCondition")?;
                        if elements(rule).count() > 1 + usize::from(format.is_some()) {
                            return None;
                        }
                        let font = condition.attribute("sortBy") == Some("fontColor");
                        let color = format.and_then(|format| read_format(format, font));
                        sort.levels.push(read_level(condition, key, color)?);
                    }
                    if !(1..=64).contains(&sort.levels.len()) {
                        return None;
                    }
                    look.sort = Some(sort);
                }
                _ => return None,
            }
        }
        // Somebody can have added rules in Excel since.
        let is_empty = filter.columns.is_empty() && look.colors.is_empty();
        look.filter = (said != Some("0") || !is_empty).then_some(filter);
        Some(look)
    }

    /// The columns that it filters and sorts by.
    fn keys(&self) -> Vec<u32> {
        let mut keys = Vec::new();
        if let Some(filter) = &self.filter {
            let ids = filter.columns.keys().chain(self.colors.keys());
            keys.extend(ids.map(|id| filter.range.start_col + id));
        }
        if let Some(sort) = &self.sort {
            keys.extend(sort.levels.iter().map(|level| level.key));
        }
        keys
    }

    /// The smallest filter that can say all of it. `None` if it neither filters nor sorts.
    fn place(&self) -> Option<MergedRange> {
        // With the row of titles above the sorted rows, if there is one.
        let titled = self.sort.as_ref().map(|sort| MergedRange {
            start_row: sort.range.start_row.saturating_sub(1),
            ..sort.range
        });
        let filter = self.filter.as_ref().map(|filter| filter.range);
        let mut place = filter.or(titled)?;
        for key in self.keys() {
            place.start_col = place.start_col.min(key);
            place.end_col = place.end_col.max(key);
        }
        Some(place)
    }

    /// Whether a filter over these cells can say all of it.
    fn fits(&self, range: MergedRange) -> bool {
        let has_titles = |filter: &AutoFilter| filter.range.start_row == range.start_row;
        let columns = range.start_col..=range.end_col;
        self.filter.as_ref().is_none_or(has_titles)
            && self.keys().iter().all(|key| columns.contains(key))
    }

    /// `range` has every column of the view, and the numbers of the columns count from its
    /// first one.
    fn filter_xml(&self, id: &str, range: MergedRange) -> String {
        let place = area_text(&[range]);
        let mut xml = format!(r#"<nsvFilter filterId="{id}" ref="{place}" tableId="0">"#);
        let first = self.filter.as_ref().map_or(0, |own| own.range.start_col);
        let number = |id: u32| first + id - range.start_col;
        let rules = self.filter.iter().flat_map(|filter| &filter.columns);
        let mut columns: BTreeMap<u32, String> = rules
            .filter_map(|(&id, rule)| {
                let (id, rule) = (number(id), in_main(&rule.xml()?));
                let own = format!(r#"<filter colId="{id}">{rule}</filter>"#);
                Some((id, own))
            })
            .collect();
        for (&id, &(color, font)) in &self.colors {
            let id = number(id);
            let is_cell = if font { r#" cellColor="0""# } else { "" };
            let rule = in_main(&format!(r#"<colorFilter dxfId="0"{is_cell}/>"#));
            let format = format_xml(color, font);
            let own = format!(r#"{format}<filter colId="{id}">{rule}</filter>"#);
            columns.insert(id, own);
        }
        for (id, own) in columns {
            let _ = write!(xml, r#"<columnFilter colId="{id}">{own}</columnFilter>"#);
        }
        if let Some(sort) = &self.sort {
            xml.push_str(match sort.case_sensitive {
                true => r#"<sortRules caseSensitive="1">"#,
                false => "<sortRules>",
            });
            for level in &sort.levels {
                let _ = write!(
                    xml,
                    r#"<sortRule colId="{}">{}</sortRule>"#,
                    level.key - range.start_col,
                    level_xml(level, sort.range)
                );
            }
            xml.push_str("</sortRules>");
        }
        xml.push_str("</nsvFilter>");
        xml
    }

    /// `id` and `range` are those of the filter that the sheet has in the file.
    fn xml(&self, id: &str, range: Option<MergedRange>) -> String {
        let mut own = String::new();
        let mut inner = String::new();
        let mut xml = String::new();
        if let Some(place) = self.place() {
            // Excel counts the columns from the first one of the filter of the sheet. What it
            // cannot count so is only for Jadawel.
            let is_apart = range.is_some_and(|range| !self.fits(range));
            let place = range.filter(|_| !is_apart).unwrap_or(place);
            let filter = self.filter_xml(id, place);
            if is_apart {
                let named = format!(r#"<nsvFilter xmlns="{NS}""#);
                inner = filter.replacen("<nsvFilter", &named, 1);
            } else {
                xml = filter;
            }
            match self.filter.as_ref().map(|filter| filter.range) {
                None => own.push_str(r#" filter="0""#),
                Some(range) if range != place => {
                    let _ = write!(own, r#" filter="{}""#, area_text(&[range]));
                }
                Some(_) => {}
            }
        }
        if let Some(sort) = &self.sort {
            let _ = write!(own, r#" sorted="{}""#, area_text(&[sort.range]));
        }
        for (name, spans, rows) in [("rows", &self.rows, true), ("columns", &self.cols, false)] {
            if !spans.is_empty() {
                let _ = write!(own, r#" {name}="{}""#, list(spans, rows));
            }
        }
        if !own.is_empty() || !inner.is_empty() {
            let _ = write!(xml, "<extLst>{}</extLst>", extension(&own, &inner));
        }
        xml
    }

    fn shift(&mut self, at: u32, count: u32, rows: bool, delete: bool) {
        let to = |value| shifted(value, at, count, delete);
        let limit = if rows { MAX_EXCEL_ROWS } else { MAX_EXCEL_COLS };
        let spans = if rows { &mut self.rows } else { &mut self.cols };
        *spans = std::mem::take(spans)
            .into_iter()
            .filter_map(|(first, last)| span(first, last, at, count, delete))
            .filter(|&(first, _)| first < limit)
            .map(|(first, last)| (first, last.min(limit - 1)))
            .collect();
        let range = |mut range: MergedRange| {
            let lines = match rows {
                true => (&mut range.start_row, &mut range.end_row),
                false => (&mut range.start_col, &mut range.end_col),
            };
            let (first, last) = span(*lines.0, *lines.1, at, count, delete)?;
            (*lines.0, *lines.1) = (first, last);
            Some(range)
        };
        if let Some(old) = self.filter.take() {
            // Without its titles it says nothing.
            let kept = !rows || to(old.range.start_row).is_some();
            self.filter = range(old.range).filter(|_| kept).map(|new| {
                let column = |id: u32| match rows {
                    true => Some(id),
                    false => to(old.range.start_col + id)?.checked_sub(new.start_col),
                };
                let rules = old.columns.into_iter();
                let colors = std::mem::take(&mut self.colors).into_iter();
                self.colors = colors
                    .filter_map(|(id, c)| Some((column(id)?, c)))
                    .collect();
                AutoFilter {
                    range: new,
                    columns: rules.filter_map(|(id, r)| Some((column(id)?, r))).collect(),
                }
            });
            if self.filter.is_none() {
                self.colors.clear();
            }
        }
        self.sort = self.sort.take().and_then(|mut sort| {
            sort.range = range(sort.range)?;
            if !rows {
                let levels = sort.levels.into_iter();
                sort.levels = levels
                    .filter_map(|mut level| {
                        level.key = to(level.key)?;
                        Some(level)
                    })
                    .collect();
            }
            (!sort.levels.is_empty()).then_some(sort)
        });
    }
}

/// Where a line is after others were put in or taken out in front of it.
fn shifted(value: u32, at: u32, count: u32, delete: bool) -> Option<u32> {
    let end = at.saturating_add(count);
    match delete {
        _ if value < at => Some(value),
        false => Some(value.saturating_add(count)),
        true if value < end => None,
        true => Some(value - count),
    }
}

/// The same for lines next to each other. What is left of them stays together.
fn span(first: u32, last: u32, at: u32, count: u32, delete: bool) -> Option<(u32, u32)> {
    if !delete {
        let first = shifted(first, at, count, false)?;
        return Some((first, shifted(last, at, count, false)?));
    }
    let end = at.saturating_add(count);
    let start = if first < at {
        first
    } else {
        first.max(end) - count
    };
    // One behind the last line that is left.
    let stop = if last < at {
        last + 1
    } else {
        (last + 1).max(end) - count
    };
    (start < stop).then(|| (start, stop - 1))
}

impl SheetSort {
    /// The order that the sheet itself has now, if it goes by columns.
    pub(crate) fn of(wb: &Workbook, sheet: &Sheet) -> Option<Self> {
        let parts = &sheet.filter_parts;
        let own = parts.sort.as_deref().or(parts.filter.as_deref())?;
        let xml = format!("{}{own}</worksheet>", parts.wrapper());
        let doc = Document::parse(&xml).ok()?;
        let mut nodes = doc.descendants();
        let node = nodes.find(|node| node.tag_name().name() == "sortState")?;
        if is_on(node.attribute("columnSort")) {
            return None;
        }
        let levels = elements(node).filter(|part| part.tag_name().name() == "sortCondition");
        let levels = levels.map(|part| {
            let place = parse_range_ref(part.attribute("ref")?)?;
            let format = part.attribute("dxfId").and_then(|id| id.parse().ok());
            let format = format.and_then(|id: usize| wb.dxf_styles.get(id));
            let color = format.and_then(|format| match part.attribute("sortBy") {
                Some("fontColor") => format.text_color,
                _ => format.front_color.or(format.fill_color),
            });
            read_level(part, place.start_col, color)
        });
        let levels: Vec<_> = levels.collect::<Option<_>>()?;
        (!levels.is_empty()).then_some(Self {
            range: parse_range_ref(node.attribute("ref")?)?,
            case_sensitive: is_on(node.attribute("caseSensitive")),
            levels,
        })
    }
}

impl Look {
    /// How the sheet looks now. `None` if its filter has rules that cannot be stored.
    pub(crate) fn of(wb: &Workbook, sheet: &Sheet, sort: Option<SheetSort>) -> Option<Self> {
        let mut look = Self {
            filter: sheet.auto_filter.clone(),
            colors: BTreeMap::new(),
            sort: sort.or_else(|| SheetSort::of(wb, sheet)),
            rows: hidden_rows(sheet),
            cols: hidden_cols(sheet),
        };
        if let Some(filter) = &mut look.filter {
            if filter.is_preserved() {
                return None;
            }
            for (&id, rule) in &filter.columns {
                if let FilterRule::Color(rule) = rule {
                    look.colors.insert(id, (rule.color(wb)??, rule.font));
                }
            }
            let rules = &mut filter.columns;
            rules.retain(|_, rule| !matches!(rule, FilterRule::Color(_)));
        }
        Some(look)
    }
}

impl Sheet {
    /// The named views of this sheet alone, in the order of the file.
    pub fn named_views(&self) -> &[NamedSheetView] {
        &self.named_views
    }

    /// Read them from their element. Returns how many of them stay as they are.
    pub(crate) fn read_named_views(&mut self, root: Node<'_, '_>) -> usize {
        for node in elements(root) {
            if node.tag_name().name() == "namedSheetView"
                && self.named_views.len() < MAX_SHEET_VIEWS
            {
                self.named_views.extend(NamedSheetView::read(node));
            }
        }
        self.hide_made_filter(root);
        let own = self.named_views.iter();
        own.filter(|view| !view.is_understood()).count()
    }

    /// Forget the filter that a save made for the views alone. Nobody filters the sheet by it.
    fn hide_made_filter(&mut self, root: Node<'_, '_>) {
        let parts = elements(root).filter(|part| part.tag_name().name() == "extLst");
        let mut parts = parts.flat_map(elements);
        let own = parts.find(|part| part.attribute("uri") == Some(EXTENSION));
        let own = own.and_then(|own| elements(own).next());
        let made = own.and_then(|own| own.attribute("made"));
        let (id, is_known) = self.filter_id();
        if !is_known || made != Some(id.as_str()) {
            return;
        }
        // It is a real one as soon as somebody uses it.
        let is_used = |xml: &String| xml.contains("filterColumn") || xml.contains("sortState");
        if self.filter_parts.filter.as_ref().is_some_and(is_used) {
            return;
        }
        if let Some(filter) = self.auto_filter.take() {
            self.made_filter = Some(filter.range);
            self.filter_parts.filter = None;
        }
    }

    /// The cells of the filter that a save has to make for the views. Excel only knows a view
    /// that filters or sorts together with a filter of its sheet.
    pub(crate) fn filter_to_make(&self) -> Option<MergedRange> {
        // One that nobody can read stays too.
        if self.auto_filter.is_some() || self.filter_parts.filter.is_some() {
            return None;
        }
        let is_free = |range: &MergedRange| {
            let tables = self.tables.iter().map(|table| table.range);
            let mut all = tables.chain(self.summaries.values().map(|pivot| pivot.output));
            self.opaque_tables.is_empty() && !all.any(|other| ranges_intersect(other, *range))
        };
        // Those that only sort can do with the filter of another one.
        let only_sorts = |view: &&NamedSheetView| view.is_understood() && !view.has_filter();
        let filtered = self.named_views.iter().filter(|view| !only_sorts(view));
        let sorted = self.named_views.iter().filter(only_sorts);
        let mut places = filtered.chain(sorted).filter_map(NamedSheetView::place);
        let mut range = places.find(is_free)?;
        // Those with the same titles can have it together.
        for place in places {
            let both = MergedRange {
                start_col: range.start_col.min(place.start_col),
                end_col: range.end_col.max(place.end_col),
                end_row: range.end_row.max(place.end_row),
                ..range
            };
            if place.start_row == range.start_row && is_free(&both) {
                range = both;
            }
        }
        Some(range)
    }

    /// Whether the filter that the views are about is another one than in the opened file, or
    /// has other cells. Also if there is no opened file.
    pub(crate) fn has_new_filter(&self) -> bool {
        let Some(old) = self.kept.as_deref().and_then(|kept| kept.sheet()) else {
            return true;
        };
        // One that somebody made or cleared is another one than that for the views alone, also
        // with the same cells and the same identity.
        let is_real =
            |sheet: &Self| sheet.auto_filter.is_some() || sheet.filter_parts.filter.is_some();
        if is_real(old) != is_real(self) {
            return true;
        }
        let range = |sheet: &Self| sheet.auto_filter.as_ref().map(|own| own.range);
        let (before, now) = (range(old).or(old.made_filter), range(self));
        if before.is_none() && now.is_none() {
            // A table or a report that was in the way can be gone now. The views of a file that
            // never had a filter for them stay as they are.
            return old.filter_to_make() != self.filter_to_make();
        }
        before != now.or(self.filter_to_make()) || old.filter_id() != self.filter_id()
    }

    /// The identity of the filter of the sheet, and whether the filter says it already.
    pub(crate) fn filter_id(&self) -> (String, bool) {
        let parts = &self.filter_parts;
        let own = parts.filter.as_deref().and_then(|filter| {
            let xml = format!("{}{filter}</worksheet>", parts.wrapper());
            let doc = Document::parse(&xml).ok()?;
            let node = doc.root_element().first_element_child()?;
            node.attribute((UID, "uid")).map(str::to_owned)
        });
        match own {
            Some(id) => (id, true),
            None => {
                let first = self.named_views.first().map_or("", |view| &view.id);
                let is_used = |id: &str| self.named_views.iter().any(|view| view.id == id);
                (new_guid(&["filter", first], is_used), false)
            }
        }
    }

    /// The element with the named views, or nothing if there are none.
    pub(crate) fn named_views_xml(&self) -> String {
        if self.named_views.is_empty() {
            return String::new();
        }
        let filter = self.filter_id().0;
        let made = self.filter_to_make();
        let range = self.auto_filter.as_ref().map(|own| own.range).or(made);
        let views = self.named_views.iter();
        let is_new = self.has_new_filter();
        let views: String = views.map(|view| view.xml(&filter, range, is_new)).collect();
        // So that nobody finds a filter in the sheet that is only there for the views.
        let mark = made.map(|_| {
            let own = extension(&format!(r#" made="{filter}""#), "");
            format!("<extLst>{own}</extLst>")
        });
        let mark = mark.unwrap_or_default();
        format!(r#"<namedSheetViews xmlns="{NS}">{views}{mark}</namedSheetViews>"#)
    }

    /// Let the named views follow the cells.
    pub(crate) fn shift_named_views(&mut self, at: u32, count: u32, rows: bool, delete: bool) {
        let before = self.named_views.len();
        self.named_views
            .retain_mut(|view| view.shift(at, count, rows, delete));
        if before > 0 {
            self.named_views_changed = true;
        }
        if self.named_views.len() < before {
            self.unkept.insert(crate::losses::LossKind::CustomViews);
            self.lost_views = true;
        }
    }
}

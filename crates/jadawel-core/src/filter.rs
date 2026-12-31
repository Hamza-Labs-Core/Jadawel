// SPDX-License-Identifier: MPL-2.0
//! Shared worksheet and table filter criteria. Column IDs are offsets from
//! the left of the logical range, independent of display direction.
use crate::clock::{MonotonicDeadline, SystemClock};
use crate::rules::SheetRules;
use crate::{model::CellValue, model::MergedRange, Sheet, Workbook};
use chrono::{NaiveDate, NaiveDateTime};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

mod colors;
mod dates;
mod moving;
mod rule;
pub(crate) use colors::{colors_in, Painted};
pub use colors::{ColorRule, FilterColors};
pub use dates::{is_date, DateGroup};
pub use moving::{MovingKind, MovingRule};
pub(crate) use rule::ReadyCondition;
pub use rule::{Condition, FilterCompare, FilterTest, TopRule, CONDITION_LENGTH_MESSAGE};

/// Only the validated XLSX reader can construct a raw XML fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreservedRule {
    xml: String,
    pub(crate) nodes: usize,
    pub(crate) namespaces: std::sync::Arc<BTreeMap<String, String>>,
}
impl PreservedRule {
    pub fn as_str(&self) -> &str {
        &self.xml
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum FilterRule {
    /// The empty string represents blanks.
    Values(BTreeSet<String>),
    /// The same with years, months and days for the cells that hold dates.
    Dates {
        values: BTreeSet<String>,
        groups: BTreeSet<DateGroup>,
    },
    /// One condition, or two of which `all` or any must be true. One alone has `all`.
    Conditions {
        list: Vec<Condition>,
        all: bool,
    },
    Top(TopRule),
    Moving(MovingRule),
    Color(ColorRule),
    /// Never evaluate a filter whose semantics we cannot reproduce.
    Preserved(PreservedRule),
}

fn fold(values: &BTreeSet<String>) -> BTreeSet<String> {
    values.iter().map(|v| v.to_lowercase()).collect()
}

/// Whether the text that a cell shows is in a list in lower case.
fn is_listed(
    choices: &BTreeSet<String>,
    book: &Workbook,
    sheet: &Sheet,
    (row, col): (u32, u32),
) -> bool {
    // Shared strings in general-format cells already hold the display text.
    if let Some(cell) = sheet.get_cell(row, col) {
        if let CellValue::Text(text) = &cell.value {
            if book.text_passes_through_format(cell.style_id) {
                return choices.contains(text.as_ref())
                    || (text.chars().any(char::is_uppercase)
                        && choices.contains(&text.to_lowercase()));
            }
        }
    }
    choices.contains(&sheet.formatted_cell_text(row, col, book).to_lowercase())
}

/// The numbers under the header of a column.
fn numbers_in(sheet: &Sheet, range: MergedRange, col: u32) -> Vec<f64> {
    (range.start_row + 1..=range.end_row)
        .filter_map(|row| match sheet.get_cell(row, col)?.value {
            CellValue::Number(n) => Some(n),
            _ => None,
        })
        .collect()
}

impl FilterRule {
    /// Whether the row stays. `None` when only the file says it.
    fn matches(
        &self,
        book: &Workbook,
        sheet: &Sheet,
        at: (u32, u32),
        painted: Option<&Painted>,
    ) -> Option<bool> {
        let cell = sheet.get_cell(at.0, at.1);
        let number = || match cell?.value {
            CellValue::Number(n) => Some(n),
            _ => None,
        };
        match self {
            Self::Values(choices) => Some(is_listed(choices, book, sheet, at)),
            Self::Dates { values, groups } => {
                let day = cell.and_then(|cell| DateGroup::of(book, cell));
                let has_day = day.is_some_and(|day| day.is_in(groups));
                Some(has_day || is_listed(values, book, sheet, at))
            }
            Self::Top(rule) => rule.matches(number()),
            Self::Moving(rule) => rule.matches(number(), book.date_1904),
            Self::Color(rule) => rule.matches(painted, book, sheet, at),
            // Conditions are made ready first.
            Self::Conditions { .. } | Self::Preserved(_) => None,
        }
    }

    /// Whether it has all that it needs.
    pub(crate) fn is_complete(&self) -> bool {
        match self {
            Self::Values(values) => !values.is_empty(),
            Self::Dates { values, groups } => !(values.is_empty() && groups.is_empty()),
            Self::Conditions { list, .. } => {
                (1..=2).contains(&list.len()) && list.iter().all(Condition::is_short)
            }
            Self::Top(rule) => {
                let most = if rule.percent { 100. } else { 500. };
                (1. ..=most).contains(&rule.count)
            }
            Self::Moving(_) | Self::Color(_) => true,
            Self::Preserved(_) => false,
        }
    }

    /// The same rule in the form in which it is read from a file.
    pub(crate) fn settled(mut self) -> Self {
        if let Self::Conditions { list, all } = &mut self {
            if matches!(list.as_slice(), [one] if one.is_for_blanks()) {
                // Excel has blank cells alone in its list of values.
                return Self::Values(BTreeSet::from([String::new()]));
            }
            *all |= list.len() == 1;
        }
        self
    }

    /// Whether the limits of the rule are known, if it has any.
    pub(crate) fn has_limits(&self) -> bool {
        match self {
            Self::Top(rule) => rule.limit.is_some(),
            Self::Moving(rule) => rule.from.is_some() || rule.kind.has_month(1).is_some(),
            _ => true,
        }
    }

    /// Find the limits of a rule that depends on the numbers in the column or on the day.
    pub(crate) fn find_limits(
        &mut self,
        book: &Workbook,
        sheet: &Sheet,
        range: MergedRange,
        col: u32,
        today: Option<NaiveDate>,
    ) {
        match self {
            Self::Top(rule) => rule.limit = rule.limit_of(numbers_in(sheet, range, col)),
            Self::Moving(rule) if rule.kind.is_average() => {
                let numbers = numbers_in(sheet, range, col);
                let average = numbers.iter().sum::<f64>() / numbers.len() as f64;
                rule.from = Some(average).filter(|n| n.is_finite());
            }
            Self::Moving(rule) => {
                let days = today.and_then(|today| rule.kind.days(today));
                let serial = |day| crate::hijri::gregorian_to_excel_serial(day, book.date_1904);
                rule.from = days.map(|(from, _)| serial(from));
                rule.to = days.map(|(_, to)| serial(to));
            }
            _ => {}
        }
    }

    /// A rule as an element of the file, if Jadawel understands it.
    pub(crate) fn read(column: roxmltree::Node<'_, '_>) -> Option<Self> {
        let has_only = |node: roxmltree::Node<'_, '_>, names: &[&str]| {
            node.attributes().all(|a| names.contains(&a.name()))
        };
        let is_on = |value: Option<&str>| matches!(value, Some("1" | "true"));
        let mut children = column.children().filter(|n| n.is_element());
        let rule = children.next()?;
        if children.next().is_some() || !has_only(column, &["colId", "hiddenButton", "showButton"])
        {
            return None;
        }
        let parts = || rule.children().filter(|n| n.is_element());
        let double = |name: &str| rule.attribute(name)?.parse::<f64>().ok();
        let double = |name: &str| double(name).filter(|n| n.is_finite());
        match rule.tag_name().name() {
            "filters" => {
                let is_gregorian = matches!(
                    rule.attribute("calendarType"),
                    None | Some("none" | "gregorian")
                );
                if !is_gregorian || !has_only(rule, &["blank", "calendarType"]) {
                    return None;
                }
                let mut values = BTreeSet::new();
                let mut groups = BTreeSet::new();
                if is_on(rule.attribute("blank")) {
                    values.insert(String::new());
                }
                for part in parts() {
                    if part.children().any(|n| n.is_element()) {
                        return None;
                    }
                    match part.tag_name().name() {
                        "filter" if has_only(part, &["val"]) => {
                            let text = part.attribute("val")?;
                            values.insert(crate::xml_text::from_file(text).into_owned());
                        }
                        "dateGroupItem" => {
                            groups.insert(DateGroup::read(part)?);
                        }
                        _ => return None,
                    }
                }
                Some(match groups.is_empty() {
                    true => Self::Values(values),
                    false => Self::Dates { values, groups },
                })
            }
            "customFilters" if has_only(rule, &["and"]) => {
                let list = parts()
                    .map(|part| {
                        let is_known = part.has_tag_name("customFilter")
                            && has_only(part, &["operator", "val"]);
                        let value = part.attribute("val").filter(|_| is_known)?;
                        // Excel writes a space for blank cells.
                        let value = if value.trim().is_empty() { "" } else { value };
                        Some(Condition {
                            compare: FilterCompare::read(part.attribute("operator"))?,
                            value: crate::xml_text::from_file(value).into_owned(),
                        })
                    })
                    .collect::<Option<Vec<_>>>()?;
                let all = list.len() == 1 || is_on(rule.attribute("and"));
                (1..=2)
                    .contains(&list.len())
                    .then_some(Self::Conditions { list, all })
            }
            "top10" if has_only(rule, &["top", "percent", "val", "filterVal"]) => {
                let count = double("val").filter(|n| *n > 0.)?;
                Some(Self::Top(TopRule {
                    count,
                    percent: is_on(rule.attribute("percent")),
                    smallest: matches!(rule.attribute("top"), Some("0" | "false")),
                    limit: double("filterVal"),
                }))
            }
            "dynamicFilter" => Some(Self::Moving(MovingRule {
                kind: MovingKind::read(rule.attribute("type")?)?,
                from: double("val"),
                to: double("maxVal"),
            })),
            "colorFilter" if has_only(rule, &["dxfId", "cellColor"]) => {
                Some(Self::Color(ColorRule {
                    format: rule.attribute("dxfId")?.parse().ok()?,
                    font: matches!(rule.attribute("cellColor"), Some("0" | "false")),
                }))
            }
            _ => None,
        }
    }

    /// The element for the file. `None` for a rule that is kept as it was.
    pub(crate) fn xml(&self) -> Option<String> {
        let escaped =
            |text: &str| crate::table_xml::escape_xml_attr(&crate::xml_text::to_attribute(text));
        let list = |values: &BTreeSet<String>, groups: &BTreeSet<DateGroup>| {
            let blank = if values.contains("") {
                r#" blank="1""#
            } else {
                ""
            };
            if groups.is_empty() && values.iter().all(String::is_empty) {
                return format!("<filters{blank}/>");
            }
            let mut xml = format!("<filters{blank}>");
            for value in values.iter().filter(|v| !v.is_empty()) {
                xml.push_str(&format!(r#"<filter val="{}"/>"#, escaped(value)));
            }
            for group in groups {
                xml.push_str(&group.xml());
            }
            xml.push_str("</filters>");
            xml
        };
        let limit = |name: &str, value: Option<f64>| {
            value.map_or(String::new(), |n| format!(r#" {name}="{n}""#))
        };
        Some(match self {
            Self::Values(values) => list(values, &BTreeSet::new()),
            Self::Dates { values, groups } => list(values, groups),
            Self::Conditions { list, all } => {
                let and = if *all && list.len() > 1 {
                    r#" and="1""#
                } else {
                    ""
                };
                let mut xml = format!("<customFilters{and}>");
                for one in list {
                    let operator = match one.compare {
                        FilterCompare::Equal => String::new(),
                        other => format!(r#" operator="{}""#, other.name()),
                    };
                    let value = match one.value.is_empty() {
                        true => " ".into(),
                        false => escaped(&one.value),
                    };
                    xml.push_str(&format!(r#"<customFilter{operator} val="{value}"/>"#));
                }
                xml.push_str("</customFilters>");
                xml
            }
            Self::Top(rule) => format!(
                r#"<top10{}{} val="{}"{}/>"#,
                if rule.smallest { r#" top="0""# } else { "" },
                if rule.percent { r#" percent="1""# } else { "" },
                rule.count,
                limit("filterVal", rule.limit)
            ),
            Self::Moving(rule) => format!(
                r#"<dynamicFilter type="{}"{}{}/>"#,
                rule.kind.name(),
                limit("val", rule.from),
                limit("maxVal", rule.to)
            ),
            Self::Color(rule) => format!(
                r#"<colorFilter dxfId="{}"{}/>"#,
                rule.format,
                if rule.font { r#" cellColor="0""# } else { "" }
            ),
            Self::Preserved(_) => return None,
        })
    }

    /// The filter of a column for the file.
    pub(crate) fn column_xml(&self, id: u32) -> Option<String> {
        let rule = self.xml()?;
        Some(format!(
            r#"<filterColumn colId="{id}">{rule}</filterColumn>"#
        ))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AutoFilter {
    pub range: MergedRange,
    pub columns: BTreeMap<u32, FilterRule>,
}
impl AutoFilter {
    pub fn new(range: MergedRange) -> Self {
        Self {
            range,
            columns: BTreeMap::new(),
        }
    }
    pub fn is_preserved(&self) -> bool {
        self.columns
            .values()
            .any(|r| matches!(r, FilterRule::Preserved(_)))
    }
    pub fn matches(&self, book: &Workbook, sheet: &Sheet, row: u32) -> bool {
        let result = ReadyFilter::new(self).matches(book, sheet, row, None, &mut 0);
        result.unwrap_or_else(|| !sheet.is_row_hidden(row))
    }
    /// The cells in these rows whose color matters.
    fn colored_cells(&self, rows: &[u32]) -> Vec<(u32, u32)> {
        let columns = self.columns.iter();
        let columns = columns.filter(|(_, rule)| matches!(rule, FilterRule::Color(_)));
        columns
            .flat_map(|(offset, _)| {
                let col = self.range.start_col.saturating_add(*offset);
                rows.iter().map(move |row| (*row, col))
            })
            .collect()
    }
    /// Excel does not write such a condition, and no pattern is made for it.
    fn has_long_condition(&self) -> bool {
        self.columns.values().any(|rule| match rule {
            FilterRule::Conditions { list, .. } => !list.iter().all(Condition::is_short),
            _ => false,
        })
    }
    pub(crate) fn has_conditions(&self) -> bool {
        self.columns
            .values()
            .any(|r| matches!(r, FilterRule::Conditions { .. }))
    }
    fn has_colors(&self) -> bool {
        let mut rules = self.columns.values();
        rules.any(|rule| matches!(rule, FilterRule::Color(_)))
    }
    pub(crate) fn read(node: roxmltree::Node<'_, '_>) -> Option<Self> {
        let range = crate::model::parse_range_ref(node.attribute("ref")?)?;
        Self::read_columns(range, node, node.document().input_text())
    }

    /// The element of a worksheet that says it.
    pub(crate) fn element(&self) -> String {
        let columns = self.columns.iter();
        let columns: String = columns
            .filter_map(|(id, rule)| rule.column_xml(*id))
            .collect();
        let place = crate::page_setup::area_text(&[self.range]);
        format!(r#"<autoFilter ref="{place}">{columns}</autoFilter>"#)
    }

    fn read_columns(range: MergedRange, node: roxmltree::Node<'_, '_>, xml: &str) -> Option<Self> {
        let mut filter = Self::new(range);
        let namespaces = std::sync::Arc::new(
            node.namespaces()
                .filter_map(|ns| ns.name().map(|name| (name.to_owned(), ns.uri().to_owned())))
                .collect::<BTreeMap<_, _>>(),
        );
        for column in node.children().filter(|n| n.has_tag_name("filterColumn")) {
            let id = column.attribute("colId")?.parse::<u32>().ok()?;
            if id > range.end_col - range.start_col {
                return None;
            }
            // It can say only that the title has no arrow.
            let is_empty = !column.children().any(|n| n.is_element());
            let known = ["colId", "hiddenButton", "showButton"];
            if is_empty && column.attributes().all(|a| known.contains(&a.name())) {
                continue;
            }
            let rule = FilterRule::read(column).unwrap_or_else(|| {
                FilterRule::Preserved(PreservedRule {
                    xml: xml[column.range()].to_owned(),
                    nodes: column.descendants().count(),
                    namespaces: namespaces.clone(),
                })
            });
            filter.columns.insert(id, rule);
        }
        Some(filter)
    }

    pub(crate) fn approx_bytes(&self) -> usize {
        self.columns
            .values()
            .map(|rule| {
                64 + match rule {
                    FilterRule::Values(values) => {
                        values.iter().map(|v| v.len() + 32).sum::<usize>()
                    }
                    FilterRule::Dates { values, groups } => {
                        values.iter().map(|v| v.len() + 32).sum::<usize>() + groups.len() * 32
                    }
                    FilterRule::Conditions { list, .. } => {
                        list.iter().map(|one| one.value.len() + 32).sum()
                    }
                    FilterRule::Top(_) | FilterRule::Moving(_) | FilterRule::Color(_) => 32,
                    FilterRule::Preserved(raw) => raw.xml.len(),
                }
            })
            .sum()
    }
}

/// The rule of a column, made ready for many rows.
enum ReadyRule {
    Conditions {
        list: Vec<ReadyCondition>,
        all: bool,
    },
    /// Its values are in lower case.
    Other(FilterRule),
}

impl ReadyRule {
    fn new(rule: &FilterRule) -> Self {
        let mut rule = rule.clone();
        match &mut rule {
            FilterRule::Conditions { list, all } => {
                return Self::Conditions {
                    list: list.iter().map(ReadyCondition::new).collect(),
                    all: *all,
                };
            }
            FilterRule::Values(values) | FilterRule::Dates { values, .. } => *values = fold(values),
            _ => {}
        }
        Self::Other(rule)
    }
}

/// Whether all or any of these are true. `None` when that depends on one that is not known.
fn join(results: impl Iterator<Item = Option<bool>>, all: bool) -> Option<bool> {
    let mut is_known = true;
    for is_true in results {
        match is_true {
            Some(is_true) if is_true != all => return Some(is_true),
            Some(_) => {}
            None => is_known = false,
        }
    }
    is_known.then_some(all)
}

struct ReadyFilter {
    range: MergedRange,
    is_preserved: bool,
    /// Each with the number of its column in the sheet.
    rules: Vec<(u32, ReadyRule)>,
}

impl ReadyFilter {
    fn new(filter: &AutoFilter) -> Self {
        let rules = filter.columns.iter().map(|(offset, rule)| {
            let col = filter.range.start_col.saturating_add(*offset);
            (col, ReadyRule::new(rule))
        });
        Self {
            range: filter.range,
            is_preserved: filter.is_preserved(),
            rules: rules.collect(),
        }
    }

    /// `None` when only the file says whether the row stays, or when there is too much to do.
    fn matches(
        &self,
        book: &Workbook,
        sheet: &Sheet,
        row: u32,
        painted: Option<&Painted>,
        work: &mut u64,
    ) -> Option<bool> {
        if row <= self.range.start_row || row > self.range.end_row {
            return Some(true);
        }
        if self.is_preserved {
            return None;
        }
        let results = self.rules.iter().map(|(col, rule)| match rule {
            ReadyRule::Other(rule) => rule.matches(book, sheet, (row, *col), painted),
            ReadyRule::Conditions { list, all } => {
                let cell = sheet.get_cell(row, *col);
                let value = cell.map_or(&CellValue::Empty, |cell| &cell.value);
                let shown = || sheet.formatted_cell_text(row, *col, book);
                let results = list.iter().map(|one| one.matches(value, shown, work));
                join(results, *all)
            }
        });
        join(results, true)
    }
}

impl crate::table::TableAutoFilter {
    /// Interpret the table's lossless payload with the same rules as a sheet.
    /// A payload that cannot be interpreted must be kept intact and left inactive for editing.
    pub fn criteria(&self) -> Option<AutoFilter> {
        if self.raw_inner_xml.is_none() {
            return Some(AutoFilter::new(self.range));
        }
        let xml = self.wrapped()?;
        let doc = roxmltree::Document::parse(&xml).ok()?;
        AutoFilter::read_columns(self.range, doc.root_element().first_element_child()?, &xml)
    }

    fn wrapped(&self) -> Option<String> {
        let raw = self.raw_inner_xml.as_deref()?;
        if raw.len() > crate::table::MAX_TABLE_AUTOFILTER_XML_BYTES {
            return None;
        }
        let mut xml = String::from("<root");
        for (prefix, uri) in &self.inherited_namespaces {
            if !prefix.is_empty() {
                xml.push_str(&format!(
                    r#" xmlns:{prefix}="{}""#,
                    crate::table_xml::escape_xml_attr(uri)
                ));
            }
        }
        xml.push('>');
        if let Some(element) = &self.raw_element_xml {
            xml.push_str(element);
        } else {
            xml.push_str(&format!("<autoFilter>{raw}</autoFilter>"));
        }
        xml.push_str("</root>");
        Some(xml)
    }

    /// Clear the conditions without dropping the table's nested sort state,
    /// namespace bindings, button visibility or the identity of the filter.
    pub(crate) fn clear_criteria(&mut self) -> Option<()> {
        let xml = self.wrapped()?;
        let doc = roxmltree::Document::parse(&xml).ok()?;
        let root = doc.root_element().first_element_child()?;
        let active = AutoFilter::read_columns(self.range, root, &xml)?;
        if active.columns.is_empty() {
            return None;
        }
        let mut updated = xml[root.range()].to_owned();
        let start = root.range().start;
        for col in root
            .children()
            .rev()
            .filter(|n| n.has_tag_name("filterColumn"))
        {
            for child in col.children().rev().filter(|n| n.is_element()) {
                let span = child.range();
                updated.replace_range(span.start - start..span.end - start, "");
            }
        }
        let open = root.first_child()?.range().start - start;
        let tail = root.range().end - root.last_child()?.range().end;
        self.raw_inner_xml = Some(updated[open..updated.len() - tail].to_owned());
        if self.raw_element_xml.is_some() {
            self.raw_element_xml = Some(updated);
        }
        Some(())
    }
}

/// Worksheet elements and their inherited bindings. Keep independent fragments
/// so sortState and extLst remain in their original schema positions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FilterParts {
    pub headers: BTreeMap<String, String>,
    pub filter: Option<String>,
    pub sort: Option<String>,
    pub extensions: Option<String>,
}
impl FilterParts {
    pub fn capture_headers(&mut self, node: roxmltree::Node<'_, '_>) {
        let parent = node.parent_element().expect("worksheet");
        for ns in parent.namespaces() {
            if let Some(prefix) = ns.name() {
                self.headers
                    .insert(format!("xmlns:{prefix}"), ns.uri().into());
            }
        }
        for attr in parent.attributes().filter(|a| a.name() == "Ignorable") {
            if let Some(prefix) = attr.namespace().and_then(|uri| parent.lookup_prefix(uri)) {
                self.headers
                    .insert(format!("{prefix}:Ignorable"), attr.value().into());
            }
        }
    }
    pub fn capture(&mut self, node: roxmltree::Node<'_, '_>) {
        self.capture_headers(node);
        let raw = Some(node.document().input_text()[node.range()].to_owned());
        match node.tag_name().name() {
            "autoFilter" => self.filter = raw,
            "sortState" => self.sort = raw,
            "extLst" => self.extensions = raw,
            _ => {}
        }
    }
    pub fn size(&self) -> usize {
        self.headers
            .iter()
            .map(|(k, v)| k.len() + v.len())
            .sum::<usize>()
            + [&self.filter, &self.sort, &self.extensions]
                .into_iter()
                .flatten()
                .map(String::len)
                .sum::<usize>()
    }
    pub fn remove_nested_sort(&mut self) {
        let Some(raw) = self.filter.as_deref() else {
            return;
        };
        let prefix = self.wrapper();
        let xml = format!("{prefix}{raw}</worksheet>");
        let Ok(doc) = roxmltree::Document::parse(&xml) else {
            return;
        };
        let Some(root) = doc.root_element().first_element_child() else {
            return;
        };
        let mut out = raw.to_owned();
        for n in root
            .children()
            .rev()
            .filter(|n| n.has_tag_name("sortState"))
        {
            let span = n.range();
            out.replace_range(span.start - prefix.len()..span.end - prefix.len(), "");
        }
        self.filter = Some(out);
    }
    pub fn wrapper(&self) -> String {
        let mut out = String::from("<worksheet");
        for (key, val) in &self.headers {
            out.push_str(&format!(
                " {key}=\"{}\"",
                val.replace('&', "&amp;")
                    .replace('"', "&quot;")
                    .replace('<', "&lt;")
            ));
        }
        out.push('>');
        out
    }
}

impl FilterParts {
    /// Change just the filter of one column. Leave sibling criteria, sort state,
    /// extensions, namespace bindings and the filter's identity untouched.
    pub fn with_rule(&self, id: u32, rule: &FilterRule) -> Option<String> {
        let raw = self.filter.as_deref()?;
        let wrapper = self.wrapper();
        let xml = format!("{wrapper}{raw}</worksheet>");
        let doc = roxmltree::Document::parse(&xml).ok()?;
        let root = doc.root_element().first_element_child()?;
        // Whether the title has an arrow is not a part of the rule.
        let button = |child: roxmltree::Node<'_, '_>| {
            let names = ["hiddenButton", "showButton"].into_iter();
            let kept = names.filter_map(|name| {
                let value = crate::table_xml::escape_xml_attr(child.attribute(name)?);
                Some(format!(r#" {name}="{value}""#))
            });
            kept.collect::<String>()
        };
        let column = rule.column_xml(id)?;
        let with = |button: &str| {
            let start = format!(
                r#"<filterColumn xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"{button}"#
            );
            column.replacen("<filterColumn", &start, 1)
        };
        let column = with("");
        let mut out = raw.to_owned();
        for child in root.children().filter(|n| n.is_element()) {
            let span = child.range();
            let start = span.start - wrapper.len();
            if !child.has_tag_name("filterColumn") {
                out.insert_str(start, &column);
                return Some(out);
            }
            if child.attribute("colId")?.parse::<u32>().ok()? == id {
                out.replace_range(start..span.end - wrapper.len(), &with(&button(child)));
                return Some(out);
            }
        }
        if let Some(open) = raw.strip_suffix("/>") {
            let tag = open.strip_prefix('<')?.split_whitespace().next()?;
            return Some(format!("{open}>{column}</{tag}>"));
        }
        out.insert_str(raw.rfind("</")?, &column);
        Some(out)
    }
}

#[test]
fn value_changes_retain_filter_metadata_and_nested_sort() {
    for raw in [
        r#"<x:autoFilter xmlns:x="urn:test" ref="A1:B4" uid="ب"/>"#,
        r#"<x:autoFilter xmlns:x="urn:test" ref="A1:B4" uid="ب"><x:sortState ref="A2:B4"/></x:autoFilter>"#,
    ] {
        let mut parts = FilterParts {
            filter: Some(raw.into()),
            ..Default::default()
        };
        for value in ["old", "new & updated"] {
            let rule = FilterRule::Values(BTreeSet::from([value.into()]));
            parts.filter = parts.with_rule(0, &rule);
        }
        let xml = parts.filter.unwrap();
        let doc = roxmltree::Document::parse(&xml).unwrap();
        assert_eq!(doc.root_element().attribute("uid"), Some("ب"));
        assert_eq!(xml.contains("sortState"), raw.contains("sortState"));
        assert_eq!(xml.matches("<filterColumn").count(), 1);
        assert!(xml.contains("new &amp; updated"));
    }
}

/// Opening honours Excel's saved visibility. Edits reapply all remaining rules,
/// including any table filters sharing rows with the worksheet filter.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Visibility {
    Open,
    Reapply,
    Restore,
    Recalculated,
}

/// The formatting rules of the sheets as they were read for filters, so that they need not be
/// read again after every edit. They know which of them take too long.
#[derive(Clone, Default)]
pub(crate) struct KnownRules(Arc<Mutex<HashMap<usize, Arc<SheetRules>>>>);

/// One look at the rows of filters. All of them share what may be done with long texts, and
/// the time for the formatting rules that color their cells.
#[derive(Default)]
pub(crate) struct Pass {
    /// For the colors of rules that depend on the day.
    now: Option<NaiveDateTime>,
    known: KnownRules,
    time: Duration,
    /// It begins with the first cell that needs it.
    deadline: Option<MonotonicDeadline<'static>>,
    work: u64,
    /// Some rows stay as they were because there was too much to do.
    ran_out: bool,
    /// Some rows stay as they were because a condition from a file is too long.
    is_too_long: bool,
}

impl Pass {
    /// After another edit nobody waits for the filter.
    pub(crate) const AFTER_EDIT: Duration = Duration::from_millis(300);
    pub(crate) const FOR_LIST: Duration = Duration::from_secs(1);
    /// When somebody applies it.
    pub(crate) const ON_REQUEST: Duration = Duration::from_secs(5);

    pub(crate) fn new(now: Option<NaiveDateTime>, known: &KnownRules, time: Duration) -> Self {
        Self {
            now,
            known: known.clone(),
            time,
            ..Self::default()
        }
    }

    /// Whether all was looked at.
    pub(crate) fn is_whole(&self) -> bool {
        self.problem().is_none()
    }

    /// Why some rows stay as they were.
    pub(crate) fn problem(&self) -> Option<&'static str> {
        if self.is_too_long {
            return Some(CONDITION_LENGTH_MESSAGE);
        }
        let is_whole = !self.ran_out && self.work <= rule::MAX_WORK;
        (!is_whole).then_some(crate::edit::FILTER_TIME_MESSAGE)
    }

    fn has_time(&mut self) -> bool {
        if self.deadline.is_none() {
            self.deadline = MonotonicDeadline::start(&SystemClock, self.time).ok();
        }
        let deadline = self.deadline.as_mut();
        deadline.is_some_and(|deadline| !deadline.check_expired().unwrap_or(true))
    }

    fn rules(&self, book: &Workbook, sheet: usize) -> Option<Arc<SheetRules>> {
        let mut known = self.known.0.lock().unwrap_or_else(PoisonError::into_inner);
        let before = known.remove(&sheet);
        let rules = SheetRules::for_sheet(book, sheet, self.now, before.as_deref())?;
        known.insert(sheet, Arc::clone(&rules));
        Some(rules)
    }
}

pub(crate) struct RowVisibility {
    filtered: BTreeSet<u32>,
    table_active: bool,
    mode: Visibility,
}

impl RowVisibility {
    pub(crate) fn changed(&self, sheet: &Sheet) -> bool {
        self.filtered != sheet.filter_hidden_rows
    }
    pub(crate) fn apply(self, sheet: &mut Sheet) {
        sheet.table_filter_active = self.table_active;
        if self.mode != Visibility::Open {
            for r in sheet.filter_hidden_rows.difference(&self.filtered) {
                if let Some(spec) = sheet.rows.get_mut(r) {
                    spec.hidden = false;
                    if *spec == Default::default() {
                        sheet.rows.remove(r);
                    }
                }
            }
            for &r in &self.filtered {
                if !sheet.is_row_hidden(r) {
                    sheet.rows.entry(r).or_default().hidden = true;
                }
            }
        }
        sheet.filter_hidden_rows = self.filtered;
    }
}

pub(crate) fn visibility(
    book: &Workbook,
    sheet: &Sheet,
    mode: Visibility,
    pass: &mut Pass,
) -> RowVisibility {
    let mut filtered = BTreeSet::new();
    let mut table_active = false;
    let mut remaining = crate::edit::MAX_RANGE_EDIT_CELLS;
    let needs_colors = matches!(mode, Visibility::Reapply | Visibility::Recalculated);
    let mut add = |filter: &AutoFilter, worksheet: bool| {
        let range = filter.range;
        if range.start_row >= range.end_row {
            return;
        }
        // An arrow alone never owns a hidden row.
        if filter.columns.is_empty() {
            return;
        }
        // XLSX stores just one hidden bit. For the worksheet AutoFilter, trust that
        // saved result even when the current condition would accept the row (#289).
        // Clear and Reapply can then release it. Headers, arrows without criteria
        // and rows hidden by hand during this session are outside this inference.
        // Exact table lists have a separate manual-hide convention (#288).
        // For table conditions, use the same policy as the worksheet.
        if mode == Visibility::Open && (worksheet || filter.has_conditions()) {
            filtered.extend(
                sheet
                    .rows
                    .range(range.start_row + 1..=range.end_row)
                    .filter_map(|(&row, spec)| spec.hidden.then_some(row)),
            );
            return;
        }
        let preserved = filter.is_preserved();
        pass.is_too_long |= !preserved && filter.has_long_condition();
        let mut ready = None;
        // Opening trusts the file, which does not say which rows were hidden for their color.
        let mut painted = (needs_colors && filter.has_colors())
            .then(|| {
                let mut sheets = book.sheets.iter();
                let index = sheets.position(|one| std::ptr::eq(one, sheet))?;
                Some(Painted::new(book, index, pass))
            })
            .flatten();
        let cost = filter.columns.len().max(1);
        let rows = range.start_row + 1..=range.end_row;
        let own = &sheet.filter_hidden_rows;
        let rows: Vec<u32> = match mode {
            // Only saved hidden records, without scanning blank Excel rows.
            Visibility::Open => {
                let hidden = sheet.rows.range(rows).filter(|(_, spec)| spec.hidden);
                hidden.map(|(row, _)| *row).collect()
            }
            Visibility::Recalculated => own.range(rows).copied().collect(),
            Visibility::Reapply => rows
                .filter(|row| own.contains(row) || !sheet.is_row_hidden(*row))
                .collect(),
            Visibility::Restore => Vec::new(),
        };
        for rows in rows.chunks(Painted::BLOCK) {
            if let Some(painted) = painted.as_mut().filter(|_| remaining >= cost) {
                painted.load(book, &filter.colored_cells(rows), pass);
            }
            for &row in rows {
                let as_before = || match mode {
                    Visibility::Open => sheet.is_row_hidden(row),
                    _ => own.contains(&row),
                };
                let stays = if preserved || remaining < cost {
                    // Nothing is missed in the empty rows under the last cell of the sheet.
                    pass.ran_out |= !preserved && row <= sheet.max_row;
                    None
                } else {
                    remaining -= cost;
                    let ready = ready.get_or_insert_with(|| ReadyFilter::new(filter));
                    ready.matches(book, sheet, row, painted.as_ref(), &mut pass.work)
                };
                if stays.map_or_else(as_before, |stays| !stays) {
                    filtered.insert(row);
                }
            }
        }
    };
    if let Some(f) = &sheet.auto_filter {
        add(f, true);
    }
    for f in sheet
        .tables
        .iter()
        .filter_map(|t| t.autofilter.as_ref())
        .filter(|f| f.raw_inner_xml.is_some())
    {
        let Some(rule) = f.criteria() else { continue };
        if !rule.columns.is_empty() {
            table_active = true;
            add(&rule, false);
        }
    }
    if mode == Visibility::Restore {
        filtered.clone_from(&sheet.filter_hidden_rows);
    }
    RowVisibility {
        filtered,
        table_active,
        mode,
    }
}

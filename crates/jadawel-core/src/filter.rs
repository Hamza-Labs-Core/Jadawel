// SPDX-License-Identifier: MPL-2.0
//! Shared worksheet and table filter criteria. Column IDs are offsets from
//! the left of the logical range, independent of display direction.
use crate::{model::MergedRange, Sheet, Workbook};
use std::collections::{BTreeMap, BTreeSet};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterRule {
    /// The empty string represents blanks.
    Values(BTreeSet<String>),
    /// Never evaluate a filter whose semantics we cannot reproduce.
    Preserved(PreservedRule),
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
    pub(crate) fn folded(&self) -> Self {
        let mut copy = self.clone();
        for rule in copy.columns.values_mut() {
            if let FilterRule::Values(values) = rule {
                *values = values.iter().map(|v| v.to_lowercase()).collect();
            }
        }
        copy
    }
    pub fn matches(&self, book: &Workbook, sheet: &Sheet, row: u32) -> bool {
        self.folded().matches_folded(book, sheet, row)
    }
    pub(crate) fn matches_folded(&self, book: &Workbook, sheet: &Sheet, row: u32) -> bool {
        if row <= self.range.start_row || row > self.range.end_row {
            return true;
        }
        if self.is_preserved() {
            return !sheet.is_row_hidden(row);
        }
        self.columns.iter().all(|(&offset, rule)| match rule {
            FilterRule::Values(choices) => {
                let col = self.range.start_col.saturating_add(offset);
                // Shared strings in general-format cells already hold the display text.
                if let Some(cell) = sheet.get_cell(row, col) {
                    if let crate::model::CellValue::Text(text) = &cell.value {
                        if book.text_passes_through_format(cell.style_id) {
                            return choices.contains(text.as_ref())
                                || (text.chars().any(char::is_uppercase)
                                    && choices.contains(&text.to_lowercase()));
                        }
                    }
                }
                choices.contains(&sheet.formatted_cell_text(row, col, book).to_lowercase())
            }
            FilterRule::Preserved(_) => unreachable!(),
        })
    }
    pub(crate) fn read(node: roxmltree::Node<'_, '_>) -> Option<Self> {
        let range = crate::model::parse_range_ref(node.attribute("ref")?)?;
        Self::read_columns(range, node, node.document().input_text())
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
            let mut children = column.children().filter(|n| n.is_element());
            let values = children.next().filter(|n| {
                n.has_tag_name("filters")
                    && n.attributes().all(|a| a.name() == "blank")
                    && n.children().filter(|n| n.is_element()).all(|v| {
                        v.has_tag_name("filter")
                            && v.attribute("val").is_some()
                            && v.attributes().len() == 1
                            && !v.children().any(|n| n.is_element())
                    })
            });
            let rule = if let Some(list) = values.filter(|_| {
                children.next().is_none()
                    && column
                        .attributes()
                        .all(|a| matches!(a.name(), "colId" | "hiddenButton" | "showButton"))
            }) {
                let mut values: BTreeSet<_> = list
                    .children()
                    .filter_map(|n| n.attribute("val"))
                    .map(|text| crate::xml_text::from_file(text).into_owned())
                    .collect();
                if matches!(list.attribute("blank"), Some("1" | "true")) {
                    values.insert(String::new());
                }
                FilterRule::Values(values)
            } else {
                FilterRule::Preserved(PreservedRule {
                    xml: xml[column.range()].to_owned(),
                    nodes: column.descendants().count(),
                    namespaces: namespaces.clone(),
                })
            };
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
                    FilterRule::Preserved(raw) => raw.xml.len(),
                }
            })
            .sum()
    }
}

impl crate::table::TableAutoFilter {
    /// Interpret the table's lossless payload with the same rules as a sheet.
    /// A payload that cannot be interpreted must be kept intact and left inactive for editing.
    pub fn criteria(&self) -> Option<AutoFilter> {
        let Some(raw) = self.raw_inner_xml.as_deref() else {
            return Some(AutoFilter::new(self.range));
        };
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
        let doc = roxmltree::Document::parse(&xml).ok()?;
        AutoFilter::read_columns(self.range, doc.root_element().first_element_child()?, &xml)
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
    pub fn capture(&mut self, node: roxmltree::Node<'_, '_>) {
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
    /// Change just the selected value list. Leave sibling criteria, sort state,
    /// extensions, namespace bindings and the filter's identity untouched.
    pub fn with_values(&self, id: u32, values: &BTreeSet<String>) -> Option<String> {
        let raw = self.filter.as_deref()?;
        let wrapper = self.wrapper();
        let xml = format!("{wrapper}{raw}</worksheet>");
        let doc = roxmltree::Document::parse(&xml).ok()?;
        let root = doc.root_element().first_element_child()?;
        let mut column = format!(
            r#"<filterColumn xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" colId="{id}"><filters"#
        );
        if values.contains("") {
            column.push_str(r#" blank="1""#);
        }
        column.push('>');
        for value in values.iter().filter(|v| !v.is_empty()) {
            column.push_str(&format!(
                r#"<filter val="{}"/>"#,
                crate::table_xml::escape_xml_attr(&crate::xml_text::to_attribute(value))
            ));
        }
        column.push_str("</filters></filterColumn>");
        let mut out = raw.to_owned();
        for child in root.children().filter(|n| n.is_element()) {
            let span = child.range();
            let start = span.start - wrapper.len();
            if !child.has_tag_name("filterColumn") {
                out.insert_str(start, &column);
                return Some(out);
            }
            if child.attribute("colId")?.parse::<u32>().ok()? == id {
                out.replace_range(start..span.end - wrapper.len(), &column);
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
            parts.filter = parts.with_values(0, &BTreeSet::from([value.into()]));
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

pub(crate) fn visibility(book: &Workbook, sheet: &Sheet, mode: Visibility) -> RowVisibility {
    let mut filtered = BTreeSet::new();
    let mut table_active = false;
    let mut remaining = crate::edit::MAX_RANGE_EDIT_CELLS;
    let mut add = |filter: &AutoFilter| {
        let range = filter.range;
        if range.start_row >= range.end_row {
            return;
        }
        // An arrow alone never owns a hidden row.
        if filter.columns.is_empty() {
            return;
        }
        let preserved = filter.is_preserved();
        let mut folded = None;
        let cost = filter.columns.len().max(1);
        let mut excludes = |row| {
            if preserved || remaining < cost {
                return if mode == Visibility::Open {
                    sheet.is_row_hidden(row)
                } else {
                    sheet.filter_hidden_rows.contains(&row)
                };
            }
            remaining -= cost;
            !folded
                .get_or_insert_with(|| filter.folded())
                .matches_folded(book, sheet, row)
        };
        let rows = range.start_row + 1..=range.end_row;
        if mode == Visibility::Open {
            // Examine only saved hidden records, without scanning blank Excel rows.
            filtered.extend(
                sheet
                    .rows
                    .range(rows)
                    .filter_map(|(&r, s)| (s.hidden && excludes(r)).then_some(r)),
            );
        } else if mode == Visibility::Recalculated {
            filtered.extend(
                sheet
                    .filter_hidden_rows
                    .range(rows)
                    .copied()
                    .filter(|&r| excludes(r)),
            );
        } else if mode == Visibility::Reapply {
            for row in rows {
                if sheet.is_row_hidden(row) && !sheet.filter_hidden_rows.contains(&row) {
                    continue;
                }
                if excludes(row) {
                    filtered.insert(row);
                }
            }
        }
    };
    if let Some(f) = &sheet.auto_filter {
        add(f);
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
            add(&rule);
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

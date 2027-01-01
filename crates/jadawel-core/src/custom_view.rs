// SPDX-License-Identifier: MPL-2.0
//! Named views of the whole workbook: which sheet is open, and how each sheet looks and
//! prints. Hidden rows, hidden columns, the filtered range and the print area are kept in
//! hidden names, as in Excel, so that they follow their cells.
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::sync::Arc;

use roxmltree::Node;
use sha2::{Digest, Sha256};

use crate::filter::AutoFilter;
use crate::keep::{elements, is_on, raw};
use crate::model::{
    col_index_to_name, col_name_to_index, parse_range_ref, FreezePanes, MergedRange, Sheet,
    Workbook, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use crate::page_setup::PageParts;
use crate::sheet_view::{read, Attributes, PANE};
use crate::table_xml::escape_xml_attr;

/// The most views of a workbook.
pub const MAX_CUSTOM_VIEWS: usize = 256;
/// Longer lists of hidden rows do not fit into a name in Excel.
const MAX_SPANS_TEXT: usize = 8_000;

const BOOK: &[&str] = &[
    "autoUpdate",
    "mergeInterval",
    "changesSavedWin",
    "onlySync",
    "personalView",
    "includePrintSettings",
    "includeHiddenRowCol",
    "maximized",
    "minimized",
    "showHorizontalScroll",
    "showVerticalScroll",
    "showSheetTabs",
    "xWindow",
    "yWindow",
    "windowWidth",
    "windowHeight",
    "tabRatio",
    "showFormulaBar",
    "showStatusbar",
    "showComments",
    "showObjects",
];
const SHEET: &[&str] = &[
    "scale",
    "colorId",
    "showPageBreaks",
    "showFormulas",
    "showGridLines",
    "showRowCol",
    "outlineSymbols",
    "zeroValues",
    "fitToPage",
    "printArea",
    "filter",
    "showAutoFilter",
    "hiddenRows",
    "hiddenColumns",
    "state",
    "filterUnique",
    "view",
    "showRuler",
    "topLeftCell",
];
const SELECTION: &[&str] = &["pane", "activeCell", "activeCellId", "sqref"];

/// One named view of a workbook.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomView {
    pub name: String,
    pub(crate) guid: String,
    pub(crate) attributes: Attributes,
}

impl CustomView {
    pub(crate) fn read(node: Node<'_, '_>) -> Option<Self> {
        let guid = node.attribute("guid")?;
        let name = node.attribute("name")?;
        (is_guid(guid) && !name.is_empty()).then(|| Self {
            name: name.to_owned(),
            guid: guid.to_ascii_uppercase(),
            attributes: read(node, BOOK),
        })
    }

    pub(crate) fn new(name: &str, guid: String, prints: bool, hides: bool) -> Self {
        let mut attributes = Attributes::new();
        for (key, value) in [
            ("maximized", "1"),
            ("windowWidth", "1920"),
            ("windowHeight", "1080"),
            ("tabRatio", "600"),
        ] {
            attributes.insert(key, value.into());
        }
        let mut view = Self {
            name: name.to_owned(),
            guid,
            attributes,
        };
        view.include(prints, hides);
        view
    }

    pub(crate) fn include(&mut self, prints: bool, hides: bool) {
        for (key, on) in [
            ("includePrintSettings", prints),
            ("includeHiddenRowCol", hides),
        ] {
            match on {
                true => self.attributes.remove(key),
                false => self.attributes.insert(key, "0".into()),
            };
        }
    }

    /// Whether the view has the print settings of the sheets.
    pub fn has_print_settings(&self) -> bool {
        self.includes("includePrintSettings")
    }

    /// Whether the view has the hidden rows and columns, and the filters.
    pub fn has_hidden_lines(&self) -> bool {
        self.includes("includeHiddenRowCol")
    }

    fn includes(&self, key: &str) -> bool {
        self.attributes.get(key).is_none_or(|v| is_on(Some(v)))
    }

    /// The element of the workbook. `sheet` is the number of the open sheet in the file.
    pub(crate) fn xml(&self, sheet: &str) -> String {
        let mut attributes = self.attributes.clone();
        // Excel does not open a file without them.
        for (key, usual) in [("windowWidth", "1920"), ("windowHeight", "1080")] {
            attributes.entry(key).or_insert_with(|| usual.into());
        }
        format!(
            r#"<customWorkbookView name="{}" guid="{}"{} activeSheetId="{}"/>"#,
            escape_xml_attr(&self.name),
            self.guid,
            written(&attributes),
            escape_xml_attr(sheet)
        )
    }

    /// The hidden name of a sheet that holds this part of the view.
    fn place(&self, part: &str) -> String {
        let id = self.guid.trim_matches(['{', '}']).replace('-', "_");
        format!("Z_{id}_.wvu.{part}")
    }
}

/// Whether a hidden name belongs to a view. Its name is in small letters.
pub(crate) fn is_place(name: &str) -> bool {
    name.starts_with("z_") && name.contains("_.wvu.")
}

pub(crate) fn is_guid(text: &str) -> bool {
    let inner = text.strip_prefix('{').and_then(|t| t.strip_suffix('}'));
    inner.is_some_and(|inner| {
        let parts: Vec<_> = inner.split('-').collect();
        parts.len() == 5
            && parts
                .iter()
                .zip([8, 4, 4, 4, 12])
                .all(|(part, len)| part.len() == len && part.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

/// An identity that nothing else in the workbook has. It comes from what it is for, because
/// the engine has no source of chance on every platform.
pub(crate) fn new_guid(seed: &[&str], is_used: impl Fn(&str) -> bool) -> String {
    let mut number = 0_u32;
    loop {
        let mut hash = Sha256::new();
        for part in seed {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
        hash.update(number.to_le_bytes());
        let hex: String = hash.finalize()[..16]
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect();
        let guid = format!(
            "{{{}-{}-4{}-A{}-{}}}",
            &hex[..8],
            &hex[8..12],
            &hex[13..16],
            &hex[17..20],
            &hex[20..32]
        );
        if !is_used(&guid) {
            return guid;
        }
        number += 1;
    }
}

fn written(attributes: &Attributes) -> String {
    attributes
        .iter()
        .map(|(key, value)| format!(r#" {key}="{}""#, escape_xml_attr(value)))
        .collect()
}

/// What the views say about one sheet.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SheetViews {
    /// By the identity of the view.
    pub states: BTreeMap<String, SheetState>,
    /// The views that open this sheet.
    pub open_in: BTreeSet<String>,
}

/// How a sheet looks in one view.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SheetState {
    attributes: Attributes,
    pane: Option<Attributes>,
    selections: Arc<[Attributes]>,
    page: PageParts,
    /// Its range is in a hidden name, which follows the cells.
    filter: Option<(AutoFilter, String)>,
}

impl SheetViews {
    pub fn read(&mut self, list: Node<'_, '_>) {
        for node in elements(list).filter(|n| n.tag_name().name() == "customSheetView") {
            let guid = node.attribute("guid").filter(|guid| is_guid(guid));
            if let Some(guid) = guid.filter(|_| self.states.len() < MAX_CUSTOM_VIEWS) {
                let state = SheetState::read(node);
                self.states.insert(guid.to_ascii_uppercase(), state);
            }
        }
    }

    pub fn remove(&mut self, guid: &str) {
        self.states.remove(guid);
        self.open_in.remove(guid);
    }
}

impl SheetState {
    fn read(node: Node<'_, '_>) -> Self {
        let mut page = PageParts::default();
        let mut state = Self {
            attributes: read(node, SHEET),
            ..Self::default()
        };
        let mut selections = Vec::new();
        for part in elements(node) {
            match part.tag_name().name() {
                "pane" => state.pane = Some(read(part, PANE)),
                "selection" => selections.push(read(part, SELECTION)),
                "autoFilter" => {
                    let filter = AutoFilter::read(part);
                    state.filter = filter.map(|filter| (filter, raw(part).to_owned()));
                }
                _ => page.read(part),
            }
        }
        state.selections = selections.into();
        state.page = page;
        state
    }

    fn is(&self, key: &str, usual: bool) -> bool {
        self.attributes
            .get(key)
            .map_or(usual, |v| is_on(Some(v.as_str())))
    }
}

/// The areas of a reference such as `'My, sheet'!$3:$5,'My, sheet'!$9:$9`.
fn areas(text: &str) -> Vec<String> {
    let mut quoted = false;
    let mut found = vec![String::new()];
    for c in text.chars() {
        match c {
            '\'' => quoted = !quoted,
            ',' if !quoted => found.push(String::new()),
            // The name of the sheet ends here.
            '!' if !quoted => found.last_mut().expect("one is there").clear(),
            '$' | ' ' if !quoted => {}
            _ if quoted => {}
            c => found.last_mut().expect("one is there").push(c),
        }
    }
    found
}

pub(crate) fn spans(text: &str, rows: bool) -> Vec<RangeInclusive<u32>> {
    let place = |text: &str| match rows {
        true => text.parse::<u32>().ok()?.checked_sub(1),
        false => col_name_to_index(text),
    };
    let limit = if rows { MAX_EXCEL_ROWS } else { MAX_EXCEL_COLS };
    areas(text)
        .iter()
        .filter_map(|area| {
            let (first, last) = area.split_once(':')?;
            let (first, last) = (place(first)?, place(last)?);
            (first <= last && last < limit).then_some(first..=last)
        })
        .collect()
}

/// Rows or columns next to each other as one.
fn joined(mut list: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    list.sort_unstable();
    let mut out: Vec<(u32, u32)> = Vec::new();
    for (first, last) in list {
        match out.last_mut() {
            Some(end) if first <= end.1.saturating_add(1) => end.1 = end.1.max(last),
            _ => out.push((first, last)),
        }
    }
    out
}

pub(crate) fn hidden_rows(sheet: &Sheet) -> Vec<(u32, u32)> {
    let own = sheet
        .rows
        .iter()
        .filter(|(row, spec)| spec.hidden && !sheet.filter_hidden_rows.contains(row))
        .map(|(&row, _)| (row, row));
    joined(own.chain(sheet.hidden_row_ranges.iter().copied()).collect())
}

pub(crate) fn hidden_cols(sheet: &Sheet) -> Vec<(u32, u32)> {
    let hidden = sheet.columns.iter().filter(|(_, spec)| spec.hidden);
    joined(hidden.map(|(&col, _)| (col, col)).collect())
}

fn span_text(sheet: &str, list: &[(u32, u32)], rows: bool) -> String {
    let sheet = sheet.replace('\'', "''");
    let name = |at: u32| match rows {
        true => (at + 1).to_string(),
        false => col_index_to_name(at),
    };
    let one = |(first, last): &(u32, u32)| format!("'{sheet}'!${}:${}", name(*first), name(*last));
    list.iter().map(one).collect::<Vec<_>>().join(",")
}

impl Sheet {
    fn place_of(&self, name: &str) -> Option<&str> {
        self.local_names
            .iter()
            .find(|(own, _)| own.eq_ignore_ascii_case(name))
            .map(|(_, text)| text.as_str())
    }

    fn forget_places(&mut self, view: &CustomView) {
        let prefix = view.place("").to_lowercase();
        self.local_names
            .retain(|name, _| !name.to_lowercase().starts_with(&prefix));
        self.hidden_names.retain(|name| !name.starts_with(&prefix));
        self.name_attributes
            .retain(|name, _| !name.to_lowercase().starts_with(&prefix));
    }

    /// Whether a view filters this sheet by a color.
    pub(crate) fn view_has_colors(&self, view: &CustomView) -> bool {
        let state = self.views.states.get(&view.guid);
        let filter = state.and_then(|state| state.filter.as_ref());
        filter.is_some_and(|(filter, _)| {
            let mut rules = filter.columns.values();
            rules.any(|rule| matches!(rule, crate::filter::FilterRule::Color(_)))
        })
    }

    pub(crate) fn forget_view(&mut self, view: &CustomView) {
        self.forget_places(view);
        self.views.remove(&view.guid);
    }

    /// Whether the hidden rows of this sheet fit into a view.
    pub(crate) fn fits_a_view(&self) -> bool {
        let rows = span_text(&self.name, &hidden_rows(self), true);
        let cols = span_text(&self.name, &hidden_cols(self), false);
        rows.len().max(cols.len()) <= MAX_SPANS_TEXT
    }

    /// Keep how the sheet looks now. `zoom` is in percent.
    pub(crate) fn store_view(&mut self, view: &CustomView, zoom: u16, is_open: bool) {
        self.forget_view(view);
        let mut attributes = Attributes::new();
        let mut set = |key, value: &str| attributes.insert(key, value.to_owned());
        set("scale", &zoom.clamp(10, 400).to_string());
        for (key, on, usual) in [
            ("showGridLines", self.show_gridlines, true),
            ("showRowCol", self.show_headings(), true),
            ("zeroValues", self.show_zeros(), true),
            ("showFormulas", self.show_formulas(), false),
        ] {
            if on != usual {
                set(key, if on { "1" } else { "0" });
            }
        }
        for key in ["view", "topLeftCell"] {
            if let Some(value) = self.excel_view.view.get(key) {
                set(key, value);
            }
        }
        if let Some(state) = self.visibility.as_deref().filter(|_| !self.is_visible()) {
            set("state", state);
        }
        let mut places = Vec::new();
        let mut state = SheetState {
            selections: self.excel_view.selections.clone(),
            ..SheetState::default()
        };
        if view.has_hidden_lines() {
            let (rows, cols) = (hidden_rows(self), hidden_cols(self));
            if !rows.is_empty() {
                set("hiddenRows", "1");
                places.push(("Rows", span_text(&self.name, &rows, true)));
            }
            if !cols.is_empty() {
                set("hiddenColumns", "1");
                places.push(("Cols", span_text(&self.name, &cols, false)));
            }
            if let Some(filter) = &self.auto_filter {
                set("showAutoFilter", "1");
                if !filter.columns.is_empty() {
                    set("filter", "1");
                }
                let range = filter.range;
                let area = format!(
                    "'{}'!${}${}:${}${}",
                    self.name.replace('\'', "''"),
                    col_index_to_name(range.start_col),
                    range.start_row + 1,
                    col_index_to_name(range.end_col),
                    range.end_row + 1
                );
                places.push(("FilterData", area));
                let xml = self.filter_parts.filter.clone();
                let xml = xml.unwrap_or_else(|| filter.element());
                state.filter = Some((filter.clone(), xml));
            }
        }
        if view.has_print_settings() {
            state.page = self.page_parts.clone();
            state.page.pictures.clear();
            if state.page.fits_pages() {
                set("fitToPage", "1");
            }
            for (part, own) in [
                ("PrintArea", "_xlnm.Print_Area"),
                ("PrintTitles", "_xlnm.Print_Titles"),
            ] {
                if let Some(text) = self.place_of(own) {
                    places.push((part, text.to_owned()));
                }
            }
            if self.place_of("_xlnm.Print_Area").is_some() {
                set("printArea", "1");
            }
        }
        let freeze = self.freeze_panes;
        state.pane = if freeze.frozen_rows > 0 || freeze.frozen_cols > 0 {
            let mut pane = Attributes::new();
            for (key, count) in [
                ("xSplit", freeze.frozen_cols),
                ("ySplit", freeze.frozen_rows),
            ] {
                if count > 0 {
                    pane.insert(key, count.to_string());
                }
            }
            let first = crate::model::format_cell_ref(freeze.frozen_rows, freeze.frozen_cols);
            pane.insert("topLeftCell", first);
            let active = match (freeze.frozen_rows > 0, freeze.frozen_cols > 0) {
                (true, true) => "bottomRight",
                (true, false) => "bottomLeft",
                _ => "topRight",
            };
            pane.insert("activePane", active.into());
            pane.insert("state", "frozen".into());
            Some(pane)
        } else {
            self.excel_view.pane.clone()
        };
        // Excel wants every selection to be in a pane that is there.
        if state.pane.is_none() {
            let has_pane = |s: &&Attributes| !s.contains_key("pane");
            state.selections = state.selections.iter().filter(has_pane).cloned().collect();
        }
        state.attributes = attributes;
        for (part, text) in places {
            let name = view.place(part);
            self.hidden_names.insert(name.to_lowercase());
            self.local_names.insert(name, text);
        }
        if is_open {
            self.views.open_in.insert(view.guid.clone());
        }
        self.views.states.insert(view.guid.clone(), state);
    }

    /// Look as in a view. Rows that its filter leaves out are hidden after this. Returns
    /// the zoom in percent.
    pub(crate) fn restore_view(&mut self, view: &CustomView) -> Option<u16> {
        let state = self.views.states.get(&view.guid)?.clone();
        let shown = state.attributes.get("state").cloned();
        self.visibility = shown.filter(|state| state != "visible");
        self.show_gridlines = state.is("showGridLines", true);
        for (key, own, usual) in [
            ("showRowColHeaders", "showRowCol", true),
            ("showZeros", "zeroValues", true),
            ("showFormulas", "showFormulas", false),
        ] {
            let on = state.is(own, usual);
            match on == usual {
                true => self.excel_view.view.remove(key),
                false => self.excel_view.view.insert(key, u8::from(on).to_string()),
            };
        }
        for (key, own) in [
            ("view", "view"),
            ("topLeftCell", "topLeftCell"),
            ("zoomScale", "scale"),
        ] {
            match state.attributes.get(own) {
                Some(value) => self.excel_view.view.insert(key, value.clone()),
                None => self.excel_view.view.remove(key),
            };
        }
        let count = |key: &str, most: u32| {
            let pane = state.pane.as_ref()?;
            let frozen = matches!(
                pane.get("state").map(String::as_str),
                Some("frozen" | "frozenSplit")
            );
            let count = pane.get(key)?.parse::<f64>().ok()?;
            frozen.then_some(count.clamp(0., f64::from(most - 1)) as u32)
        };
        self.freeze_panes = FreezePanes {
            frozen_rows: count("ySplit", MAX_EXCEL_ROWS).unwrap_or(0),
            frozen_cols: count("xSplit", MAX_EXCEL_COLS).unwrap_or(0),
        };
        self.excel_view.freeze = self.freeze_panes;
        self.excel_view.pane = state.pane.clone();
        self.excel_view.selections = state.selections.clone();
        if view.has_hidden_lines() {
            self.restore_lines(view, &state);
        }
        if view.has_print_settings() {
            let pictures = std::mem::take(&mut self.page_parts.pictures);
            self.page_parts = state.page.clone();
            self.page_parts.pictures = pictures;
            self.page_parts.set_fits_pages(state.is("fitToPage", false));
            for (part, own) in [
                ("PrintArea", "_xlnm.Print_Area"),
                ("PrintTitles", "_xlnm.Print_Titles"),
            ] {
                let text = self.place_of(&view.place(part)).map(str::to_owned);
                self.local_names
                    .retain(|name, _| !name.eq_ignore_ascii_case(own));
                if let Some(text) = text.filter(|text| !text.contains("#REF!")) {
                    self.local_names.insert(own.into(), text);
                }
            }
        }
        state.attributes.get("scale")?.parse().ok()
    }

    fn restore_lines(&mut self, view: &CustomView, state: &SheetState) {
        let find = |sheet: &Self, part: &str, rows: bool| {
            sheet
                .place_of(&view.place(part))
                .map(|text| spans(text, rows))
                .unwrap_or_default()
        };
        let (rows, cols) = (find(&*self, "Rows", true), find(&*self, "Cols", false));
        self.show_lines();
        self.hide_lines(rows, cols);
        let own = state.filter.as_ref().and_then(|(filter, xml)| {
            let range = self.filter_place(view, filter.range)?;
            let mut filter = filter.clone();
            filter.range = range;
            Some((filter, with_range(xml, range)))
        });
        (self.auto_filter, self.filter_parts.filter) = own.unzip();
    }

    /// Show all rows and columns.
    pub(crate) fn show_lines(&mut self) {
        self.filter_hidden_rows.clear();
        self.hidden_row_ranges.clear();
        for spec in self.rows.values_mut().filter(|spec| spec.hidden) {
            spec.hidden = false;
            // Some apps hide a row by a height of nothing.
            spec.height_px = spec.height_px.filter(|&h| h > 0.);
        }
        self.rows.retain(|_, spec| *spec != Default::default());
        for spec in self.columns.values_mut().filter(|spec| spec.hidden) {
            spec.hidden = false;
            spec.width_px = spec.width_px.filter(|&w| w > 0.);
        }
        self.columns.retain(|_, spec| *spec != Default::default());
    }

    pub(crate) fn hide_lines(
        &mut self,
        rows: Vec<RangeInclusive<u32>>,
        cols: Vec<RangeInclusive<u32>>,
    ) {
        for span in rows {
            if span.end() - span.start() < 1_000 {
                for row in span {
                    self.rows.entry(row).or_default().hidden = true;
                }
            } else {
                self.hidden_row_ranges.push((*span.start(), *span.end()));
            }
        }
        self.hidden_row_ranges = joined(std::mem::take(&mut self.hidden_row_ranges));
        for col in cols.into_iter().flatten() {
            self.columns.entry(col).or_default().hidden = true;
        }
    }

    /// Where the filter of a view is now. A filter that came without a hidden name is where
    /// it was, as long as no cells moved.
    fn filter_place(&self, view: &CustomView, old: MergedRange) -> Option<MergedRange> {
        match self.place_of(&view.place("FilterData")) {
            Some(text) => {
                let range = parse_range_ref(areas(text).first()?)?;
                let width = |range: MergedRange| range.end_col - range.start_col;
                // Its rules count columns.
                (width(range) == width(old)).then_some(range)
            }
            None => (!self.moved).then_some(old),
        }
    }

    /// The element with the views of this sheet.
    pub(crate) fn views_xml(&self, views: &[CustomView]) -> String {
        let mut xml = String::new();
        for view in views {
            let Some(state) = self.views.states.get(&view.guid) else {
                continue;
            };
            xml += &format!(
                r#"<customSheetView guid="{}"{}>"#,
                view.guid,
                written(&state.attributes)
            );
            for (name, list) in [
                ("pane", state.pane.as_slice()),
                ("selection", &*state.selections),
            ] {
                for attributes in list {
                    xml += &format!("<{name}{}/>", written(attributes));
                }
            }
            xml += &state.page.in_view();
            if let Some((filter, own)) = &state.filter {
                if let Some(range) = self.filter_place(view, filter.range) {
                    xml += &with_range(own, range);
                }
            }
            xml += "</customSheetView>";
        }
        match xml.is_empty() {
            true => xml,
            false => format!("<customSheetViews>{xml}</customSheetViews>"),
        }
    }
}

/// The element of a filter for another range.
fn with_range(xml: &str, range: MergedRange) -> String {
    // Its other names can be explained further up, so it is not read as a document.
    let tag = &xml[..crate::keep::tag_len(xml)];
    let start = tag
        .match_indices("ref=")
        .find(|(at, _)| tag[..*at].ends_with(|c: char| c.is_ascii_whitespace()));
    let found = start.and_then(|(at, name)| {
        let from = at + name.len() + 1;
        let quote = tag[from - 1..].chars().next()?;
        Some(from..from + tag.get(from..)?.find(quote)?)
    });
    match found {
        Some(old) => {
            let place = crate::page_setup::area_text(&[range]);
            format!("{}{place}{}", &xml[..old.start], &xml[old.end..])
        }
        None => String::new(),
    }
}

impl Workbook {
    /// The named views, in the order of the file.
    pub fn custom_views(&self) -> &[CustomView] {
        &self.custom_views
    }

    /// Whether a saved file can have named views, of the workbook or of one sheet. They show
    /// how somebody looks at the cells. Those that the opened file had count until it is
    /// opened again, because what could not be read of them stays in it.
    pub fn has_named_views(&self) -> bool {
        self.had_views
            || !self.custom_views.is_empty()
            || (self.sheets.iter()).any(|sheet| {
                sheet.had_views || !sheet.named_views.is_empty() || !sheet.views.states.is_empty()
            })
    }

    /// Whether a save writes the views of a sheet again, instead of those in the file.
    pub(crate) fn rewrites_views(&self, sheet: &Sheet) -> bool {
        let known = |guid: &String| self.custom_views.iter().any(|view| view.guid == *guid);
        self.views_changed || (sheet.moved && sheet.views.states.keys().any(known))
    }
}

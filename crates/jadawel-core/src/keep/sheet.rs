// SPDX-License-Identifier: MPL-2.0
//! The XML of a sheet: the one in the file, with what changed in the model.
use std::collections::BTreeMap;
use std::ops::{Range, RangeInclusive};

use roxmltree::{Document, Node};

use super::plan::SheetPlan;
use super::strings::Strings;
use super::xml::{adopt, child, elements, escape, place, raw, Edits};
use super::{MAIN, R};
use crate::error::JadawelError;
use crate::model::{Sheet, MAX_EXCEL_COLS};

/// The order of the parts of a sheet.
pub(super) const ORDER: [&str; 39] = [
    "sheetPr",
    "dimension",
    "sheetViews",
    "sheetFormatPr",
    "cols",
    "sheetData",
    "sheetCalcPr",
    "sheetProtection",
    "protectedRanges",
    "scenarios",
    "autoFilter",
    "sortState",
    "dataConsolidate",
    "customSheetViews",
    "mergeCells",
    "phoneticPr",
    "conditionalFormatting",
    "dataValidations",
    "hyperlinks",
    "printOptions",
    "pageMargins",
    "pageSetup",
    "headerFooter",
    "rowBreaks",
    "colBreaks",
    "customProperties",
    "cellWatches",
    "ignoredErrors",
    "smartTags",
    "drawing",
    "legacyDrawing",
    "legacyDrawingHF",
    "drawingHF",
    "picture",
    "oleObjects",
    "controls",
    "webPublishItems",
    "tableParts",
    "extLst",
];

fn columns<'a, 'i>(root: Node<'a, 'i>) -> Vec<(Node<'a, 'i>, RangeInclusive<u32>)> {
    let list = child(root, "cols").into_iter().flat_map(elements);
    let list = list.filter(|n| n.tag_name().name() == "col");
    list.map(|node| {
        let number = |name| node.attribute(name).and_then(|v| v.parse::<u32>().ok());
        let first = number("min").unwrap_or(1).saturating_sub(1);
        let last = number("max").unwrap_or(first.saturating_add(1));
        (node, first..=last.saturating_sub(1).min(16_383))
    })
    .collect()
}

/// The widths of the columns. Those that nobody changed stay as they were written.
fn new_columns(root: Node<'_, '_>, new_root: Node<'_, '_>, old: &Sheet, sheet: &Sheet) -> String {
    let attributes = |node: Node<'_, '_>| -> String {
        let kept = node.attributes().filter(|a| a.namespace().is_none());
        kept.filter(|a| !matches!(a.name(), "min" | "max"))
            .map(|a| format!(" {}=\"{}\"", a.name(), escape(a.value())))
            .collect()
    };
    let mut all: BTreeMap<u32, String> = BTreeMap::new();
    // As much as the reader takes of a damaged file.
    let mut room = 4 * MAX_EXCEL_COLS;
    for (node, range) in columns(root) {
        let text = attributes(node);
        let last = (*range.end()).min(range.start().saturating_add(room));
        room -= (last + 1).saturating_sub(*range.start()).min(room);
        for column in *range.start()..=last {
            if sheet.columns.contains_key(&column)
                && !sheet.moved
                && old.columns.get(&column) == sheet.columns.get(&column)
            {
                all.insert(column, text.clone());
            }
        }
    }
    for (node, range) in columns(new_root) {
        for column in range {
            all.entry(column).or_insert_with(|| attributes(node));
        }
    }
    let mut xml = String::new();
    let mut all = all.into_iter().peekable();
    while let Some((first, text)) = all.next() {
        let mut last = first;
        while all
            .next_if(|(column, other)| *column == last + 1 && *other == text)
            .is_some()
        {
            last += 1;
        }
        xml += &format!("<col min=\"{}\" max=\"{}\"{text}/>", first + 1, last + 1);
    }
    match xml.is_empty() {
        true => xml,
        false => format!("<cols>{xml}</cols>"),
    }
}

/// Changes to a sheet, element by element.
struct Changes<'a, 'i> {
    root: Node<'a, 'i>,
    edits: Edits<'a>,
}

impl Changes<'_, '_> {
    /// Put an element in its place, or remove it if there is none.
    fn set(&mut self, name: &str, xml: &str) {
        let xml = adopt(xml, self.root);
        match child(self.root, name) {
            Some(node) => self.edits.replace(node.range(), xml),
            None if xml.is_empty() => {}
            None => {
                let at = place(self.root, &ORDER, name);
                self.edits.replace(at..at, xml);
            }
        }
    }

    /// The names that a new element needs for its links.
    fn link_names(&self) -> &'static str {
        match self.root.lookup_namespace_uri(Some("r")) {
            Some(R) => "",
            _ => {
                r#" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#
            }
        }
    }

    fn view(&mut self, old: &Sheet, sheet: &Sheet, copy: bool, new: Node<'_, '_>) {
        let on = |on: bool| Some(if on { "1" } else { "0" });
        let view = child(self.root, "sheetViews").and_then(|views| child(views, "sheetView"));
        let Some(view) = view else {
            if old.right_to_left != sheet.right_to_left
                || old.show_gridlines != sheet.show_gridlines
                || old.excel_view.view != sheet.excel_view.view
                || old.excel_view.pane != sheet.excel_view.pane
                || old.freeze_panes != sheet.freeze_panes
            {
                self.set("sheetViews", child(new, "sheetViews").map_or("", raw));
            }
            return;
        };
        if old.right_to_left != sheet.right_to_left {
            self.edits
                .attribute(view, "rightToLeft", on(sheet.right_to_left));
        }
        if old.show_gridlines != sheet.show_gridlines {
            self.edits
                .attribute(view, "showGridLines", on(sheet.show_gridlines));
        }
        for key in [
            "showRowColHeaders",
            "showFormulas",
            "showZeros",
            "view",
            "zoomScale",
        ] {
            let value = sheet.excel_view.view.get(key);
            if old.excel_view.view.get(key) != value {
                self.edits.attribute(view, key, value.map(String::as_str));
            }
        }
        if copy {
            // Two selected sheets are a group, and typing in one changes both.
            self.edits.attribute(view, "tabSelected", None);
        }
        if old.freeze_panes == sheet.freeze_panes && old.excel_view.pane == sheet.excel_view.pane {
            return;
        }
        let of_pane = |node: &Node<'_, '_>| {
            matches!(node.tag_name().name(), "pane" | "pivotSelection")
                || (node.tag_name().name() == "selection" && node.has_attribute("pane"))
        };
        for node in elements(view).filter(of_pane) {
            self.edits.remove(node);
        }
        let new_view = child(new, "sheetViews").and_then(|views| child(views, "sheetView"));
        let Some(pane) = new_view.and_then(|view| child(view, "pane")) else {
            return;
        };
        let pane = adopt(raw(pane), self.root);
        match elements(view).find(|n| !of_pane(n)) {
            Some(first) => {
                let at = first.range().start;
                self.edits.replace(at..at, pane);
            }
            None => self.edits.append(view, &pane),
        }
    }

    /// `cells` says whether the rows are written again.
    fn sizes(&mut self, old: &Sheet, sheet: &Sheet, cells: bool, new: Node<'_, '_>) {
        let Some(new) = child(new, "sheetFormatPr") else {
            return;
        };
        let height = old.default_row_height_px != sheet.default_row_height_px;
        let width = old.default_col_width_px != sheet.default_col_width_px;
        let rows = old.rows != sheet.rows || old.excel_view.depths[0] != sheet.excel_view.depths[0];
        let columns =
            old.columns != sheet.columns || old.excel_view.depths[1] != sheet.excel_view.depths[1];
        let own = height || old.custom_default_height != sheet.custom_default_height;
        // Rows without cells are hidden, unless they say something else.
        let hidden = cells && new.has_attribute("zeroHeight");
        let levels = new.has_attribute("outlineLevelRow") || new.has_attribute("outlineLevelCol");
        let Some(node) = child(self.root, "sheetFormatPr") else {
            if own || width || hidden || levels {
                self.set("sheetFormatPr", raw(new));
            }
            return;
        };
        for (name, changed) in [
            ("defaultRowHeight", height),
            ("defaultColWidth", width),
            ("outlineLevelRow", rows),
            ("outlineLevelCol", columns),
            ("customHeight", own),
            ("zeroHeight", cells),
        ] {
            if changed {
                self.edits.attribute(node, name, new.attribute(name));
            }
        }
        if width {
            self.edits.attribute(node, "baseColWidth", None);
        }
    }

    /// The colour of the tab, and the note that rows are hidden by a filter.
    fn properties(&mut self, old: &Sheet, sheet: &Sheet) {
        let old_color = old.tab_color;
        let page = sheet.page_parts.first();
        let changed = old.page_parts.first() != page;
        if changed {
            if let Some(node) = child(self.root, "sheetPr") {
                let xml = adopt(&page, self.root);
                if let Some(pr) = child(node, "pageSetUpPr") {
                    self.edits.replace(pr.range(), xml);
                } else {
                    self.edits.append(node, &xml);
                }
            } else if old_color == sheet.tab_color || sheet.tab_color.is_none() {
                self.set("sheetPr", &format!("<sheetPr>{page}</sheetPr>"));
            }
        }
        let node = child(self.root, "sheetPr");
        if old_color != sheet.tab_color {
            let color = sheet.tab_color.map_or(String::new(), |c| {
                let hex = format!("{:02X}{:02X}{:02X}{:02X}", c.a, c.r, c.g, c.b);
                format!("<tabColor rgb=\"{hex}\"/>")
            });
            let color = adopt(&color, self.root);
            let known = node.and_then(|node| child(node, "tabColor"));
            let first = node.and_then(|node| elements(node).next());
            match (node, known, first) {
                (_, Some(known), _) => self.edits.replace(known.range(), color),
                (_, None, Some(first)) => {
                    let at = first.range().start;
                    self.edits.replace(at..at, color);
                }
                (Some(node), None, None) => self.edits.append(node, &color),
                (None, _, _) if color.is_empty() => {}
                (None, _, _) => self.set("sheetPr", &format!("<sheetPr>{color}{page}</sheetPr>")),
            }
        }
        if let Some(node) = node.filter(|_| sheet.auto_filter.is_none()) {
            self.edits.attribute(node, "filterMode", None);
        }
    }
}

fn dimension(wb: &crate::model::Workbook, sheet: &Sheet) -> String {
    let corners = wb.pivot_ranges(sheet).flat_map(|area| {
        [
            (area.start_row, area.start_col),
            (area.end_row, area.end_col),
        ]
    });
    let mut cells = sheet.cells.keys().copied().chain(corners);
    let first = cells.next().unwrap_or((0, 0));
    let mut area = (first, first);
    for (row, column) in cells {
        area.0 = (area.0 .0.min(row), area.0 .1.min(column));
        area.1 = (area.1 .0.max(row), area.1 .1.max(column));
    }
    let name = |(row, column)| crate::write::cell_ref_a1(row, column);
    let (first, last) = (name(area.0), name(area.1));
    match first == last {
        true => format!("<dimension ref=\"{first}\"/>"),
        false => format!("<dimension ref=\"{first}:{last}\"/>"),
    }
}

/// The drawing and the tables of a sheet by the ids of their links.
pub(super) struct Ids {
    pub notes: Option<String>,
    pub page_images: Option<String>,
    pub drawing: Option<String>,
    pub tables: Vec<String>,
}

/// The tags around the cells in a new file.
const CELLS: (&str, &str) = ("<sheetData>", "</sheetData>");

/// A sheet as the model alone would write it.
pub(super) struct Rebuilt {
    shell: String,
    /// The text around the cells too, because taking them out of it needs as much again.
    xml: String,
    cells: Range<usize>,
}

impl Rebuilt {
    /// Without its cells if they are not `needed`, so that they take no room.
    pub fn new(xml: String, needed: bool) -> Option<Self> {
        // The cells are only moved, so no tree is made of them. Nothing in a cell looks like
        // these tags, because a new file has no comments.
        let cells = xml.find(CELLS.0)? + CELLS.0.len()..xml.rfind(CELLS.1)?;
        let before = xml.get(..cells.start - CELLS.0.len())?;
        let after = xml.get(cells.end + CELLS.1.len()..)?;
        let shell = format!("{before}<sheetData/>{after}");
        xml.get(cells.clone())?;
        Some(match needed {
            true => Self { shell, xml, cells },
            false => Self {
                shell,
                xml: String::new(),
                cells: 0..0,
            },
        })
    }
}

/// Write one sheet as a part that is compressed already, see [`crate::write::packed_part`].
/// `cells` is the XML of the cells in the file, if they are the same.
pub(super) fn write(
    wb: &crate::model::Workbook,
    sheet: &Sheet,
    own: &SheetPlan<'_>,
    cells: Option<&str>,
    rebuilt: &Rebuilt,
    ids: &Ids,
    strings: &mut Strings,
) -> Option<Vec<u8>> {
    let new_doc = Document::parse(&rebuilt.shell).ok()?;
    let new = new_doc.root_element();
    let kept = own
        .kept
        .and_then(|kept| Some((kept, kept.model.as_deref()?)));
    let shell = kept.map_or(&*rebuilt.shell, |(kept, _)| &kept.shell);
    let doc = Document::parse(shell).ok()?;
    let root = doc.root_element();
    let mut changes = Changes {
        root,
        edits: Edits::new(shell),
    };

    // The cells go into the part one by one, in the place of these.
    let data = child(root, "sheetData")?;
    let same_places = kept.is_some() && !sheet.moved;
    let special = own.special.as_ref();
    let special = special.or(same_places.then_some(&*sheet.special));
    let mut finish = |changes: Changes<'_, '_>| {
        let (before, after) = changes.edits.finish_around(data.range())?;
        let start = adopt(CELLS.0, root);
        let mut write = |out: &mut dyn std::io::Write| {
            let mut put = |xml: &str| out.write_all(xml.as_bytes()).ok();
            put(&before)?;
            match cells {
                Some(cells) => put(cells)?,
                None => {
                    put(&start)?;
                    let cells = &rebuilt.xml[rebuilt.cells.clone()];
                    strings.translate(cells, sheet, special, &mut put)?;
                    put(CELLS.1)?;
                }
            }
            put(&after)
        };
        let failed = || JadawelError::MalformedContent("a sheet could not be written".into());
        crate::write::packed_part(&mut |out| write(out).ok_or_else(failed)).ok()
    };
    let links = changes.link_names();
    let drawing = ids.drawing.as_ref().map(|id| {
        let id = escape(id);
        format!("<drawing{links} r:id=\"{id}\"/>")
    });
    let margin = ids
        .page_images
        .as_ref()
        .map(|id| format!(r#"<legacyDrawingHF{links} r:id="{}"/>"#, escape(id)));
    let tables: String = ids
        .tables
        .iter()
        .map(|id| format!("<tablePart r:id=\"{}\"/>", escape(id)))
        .collect();
    let tables = match ids.tables.len() {
        0 => String::new(),
        count => format!("<tableParts{links} count=\"{count}\">{tables}</tableParts>"),
    };
    // In the order of the parts, because several may go to the same place.
    let Some((_, old)) = kept else {
        if let Some(hyperlinks) = &own.hyperlinks {
            changes.set("hyperlinks", hyperlinks);
        }
        changes.set("drawing", &drawing.unwrap_or_default());
        if let Some(id) = &ids.notes {
            changes.set(
                "legacyDrawing",
                &format!(r#"<legacyDrawing{links} r:id="{}"/>"#, escape(id)),
            );
        }
        if let Some(xml) = &margin {
            changes.set("legacyDrawingHF", xml);
        }
        changes.set("tableParts", &tables);
        return finish(changes);
    };
    let rebuilt_part = |name: &str| child(new, name).map_or("", raw);
    changes.properties(old, sheet);
    if (cells.is_none() || (sheet.moved && wb.pivot_ranges(sheet).next().is_some()))
        && child(root, "dimension").is_some()
    {
        changes.set("dimension", &dimension(wb, sheet));
    }
    changes.view(old, sheet, own.copy, new);
    changes.sizes(old, sheet, cells.is_none(), new);
    if old.columns != sheet.columns {
        changes.set("cols", &new_columns(root, new, old, sheet));
    }
    if old.protection != sheet.protection || old.protected != sheet.protected {
        changes.set("sheetProtection", rebuilt_part("sheetProtection"));
    }
    let mut replaced = Vec::new();
    if own.rebuild_scenarios {
        if let Some(node) = child(root, "scenarios") {
            replaced.push(node.range());
        }
        changes.set("scenarios", rebuilt_part("scenarios"));
    }
    if old.auto_filter != sheet.auto_filter || old.filter_parts != sheet.filter_parts {
        changes.set("autoFilter", rebuilt_part("autoFilter"));
        changes.set("sortState", rebuilt_part("sortState"));
    }
    if old.merged_cells != sheet.merged_cells {
        changes.set("mergeCells", rebuilt_part("mergeCells"));
    }
    if let Some(rules) = own.rules.as_ref().filter(|rules| !rules.old.is_empty()) {
        let at = place(root, &ORDER, "conditionalFormatting");
        changes.edits.replace(at..at, rules.old.as_str());
    }
    if let Some(rules) = (own.entry_rules.as_ref()).filter(|rules| !rules.old.is_empty()) {
        let at = place(root, &ORDER, "dataValidations");
        changes.edits.replace(at..at, rules.old.as_str());
    }
    if let Some(hyperlinks) = &own.hyperlinks {
        // It has the names it needs, whatever the prefixes of the file are.
        match child(root, "hyperlinks") {
            Some(node) => changes.edits.replace(node.range(), hyperlinks.clone()),
            None => {
                let at = place(root, &ORDER, "hyperlinks");
                changes.edits.replace(at..at, hyperlinks.clone());
            }
        }
    }
    // Preserve unrelated XML (including legacyDrawingHF) and avoid
    // applying structural edits twice to replaced break lists.

    for name in sheet.page_parts.changed_elements(&old.page_parts) {
        if let Some(node) = child(root, name) {
            replaced.push(node.range());
        }
        changes.set(name, rebuilt_part(name));
    }
    let named = |name: &str| child(root, name).and_then(|n| n.attribute((R, "id")));
    if named("drawing") != ids.drawing.as_deref() {
        changes.set("drawing", &drawing.unwrap_or_default());
    }
    if let Some(id) = &ids.notes {
        changes.set(
            "legacyDrawing",
            &format!(r#"<legacyDrawing{links} r:id="{}"/>"#, escape(id)),
        );
    }
    if let Some(xml) = &margin {
        changes.set("legacyDrawingHF", xml);
    }
    let old_tables: Vec<&str> = child(root, "tableParts")
        .into_iter()
        .flat_map(elements)
        .filter_map(|n| n.attribute((R, "id")))
        .collect();
    if old_tables != ids.tables {
        changes.set("tableParts", &tables);
    }

    // What points to cells that are elsewhere now, and what cannot be kept.
    if let Some(node) = child(root, "sheetPr").filter(|_| own.copy) {
        // Macros know a sheet by this name, so there must not be two.
        changes.edits.attribute(node, "codeName", None);
    }
    for (range, xml) in &own.edits {
        if replaced.iter().any(|r| r.contains(&range.start)) {
            continue;
        }
        changes.edits.replace(range.clone(), xml.as_str());
    }
    let is_dropped =
        |n: &Node<'_, '_>| own.dropped.contains(&n.range().start) && !replaced.contains(&n.range());
    let views = child(root, "sheetViews").into_iter().flat_map(elements);
    for node in elements(root)
        .chain(views.flat_map(elements))
        .filter(is_dropped)
    {
        changes.edits.remove(node);
    }
    let new_rules = [&own.rules, &own.entry_rules].into_iter().flatten();
    let mut new_rules: String = new_rules.map(|rules| rules.new.as_str()).collect();
    if sheet.sparks_changed {
        new_rules.push_str(&crate::sparkline::xml(sheet));
    }
    let new_rules = new_rules.as_str();
    if let Some(list) = child(root, "extLst") {
        if let Some(first) = elements(list).next() {
            let at = first.range().start;
            changes.edits.replace(at..at, new_rules);
        } else {
            changes.edits.append(list, new_rules);
        }
        let count = elements(list).filter(is_dropped).count();
        if count > 0 && count == elements(list).count() && new_rules.is_empty() {
            changes.edits.remove(list);
        } else {
            for node in elements(list).filter(is_dropped) {
                changes.edits.remove(node);
            }
        }
    }
    if child(root, "extLst").is_none() && !new_rules.is_empty() {
        let at = place(root, &ORDER, "extLst");
        let list = super::xml::tag_name(&raw(root)[1..]).replace("worksheet", "extLst");
        let list = format!("<{list}>{new_rules}</{list}>");
        changes.edits.replace(at..at, list);
    }
    debug_assert_eq!(root.tag_name().namespace(), Some(MAIN));
    finish(changes)
}

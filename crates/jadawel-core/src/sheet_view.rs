// SPDX-License-Identifier: MPL-2.0
//! Excel window settings independent of the editor's live viewport.
use crate::model::{parse_cell_ref, Color, FreezePanes, Sheet};
use roxmltree::Node;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) const VIEW: &[&str] = &[
    "rightToLeft",
    "showGridLines",
    "workbookViewId",
    "tabSelected",
    "showFormulas",
    "showRowColHeaders",
    "showZeros",
    "showRuler",
    "showOutlineSymbols",
    "showWhiteSpace",
    "defaultGridColor",
    "view",
    "zoomScale",
    "zoomScaleNormal",
    "zoomScaleSheetLayoutView",
    "zoomScalePageLayoutView",
    "topLeftCell",
    "colorId",
];
pub(crate) const OUTLINE: &[&str] = &[
    "applyStyles",
    "summaryBelow",
    "summaryRight",
    "showOutlineSymbols",
];
pub(crate) const PANE: &[&str] = &["xSplit", "ySplit", "topLeftCell", "activePane", "state"];
pub(crate) type Attributes = BTreeMap<&'static str, String>;

pub(crate) fn read(node: Node<'_, '_>, names: &'static [&'static str]) -> Attributes {
    names
        .iter()
        .filter_map(|&name| Some((name, node.attribute(name)?.to_owned())))
        .collect()
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ExcelView {
    pub color: Option<(Option<Color>, Attributes)>,
    pub outline: Attributes,
    pub depths: [u8; 2],
    pub view: Attributes,
    pub freeze: FreezePanes,
    pub pane: Option<Attributes>,
    pub selections: Arc<[Attributes]>,
}
impl ExcelView {
    pub fn read_color(&mut self, node: Node<'_, '_>, color: Option<Color>) {
        self.color = Some((
            color,
            read(node, &["auto", "indexed", "rgb", "theme", "tint"]),
        ));
    }
    pub fn read_outline(&mut self, node: Node<'_, '_>) {
        self.outline = read(node, OUTLINE);
    }
    pub fn read(&mut self, node: Node<'_, '_>, freeze: FreezePanes) {
        self.view = read(node, VIEW);
        for key in ["rightToLeft", "showGridLines", "workbookViewId"] {
            self.view.remove(key);
        }
        self.freeze = freeze;
        self.pane = node
            .children()
            .find(|n| n.tag_name().name() == "pane")
            .map(|n| read(n, PANE));
        self.selections = node
            .children()
            .filter(|n| n.tag_name().name() == "selection")
            .map(|n| read(n, &["pane", "activeCell", "activeCellId", "sqref"]))
            .collect();
    }
}

type Position = Option<(u32, u32)>;
impl Sheet {
    /// Zoom percent, leading visible cell and active cell in logical sheet coordinates.
    pub fn opening_view(&self) -> (Option<u16>, Position, Position) {
        let v = &self.excel_view;
        let zoom = v
            .view
            .get("zoomScale")
            .and_then(|s| s.parse().ok())
            .filter(|&z| z > 0);
        let pane = v.pane.as_ref().filter(|_| v.freeze == self.freeze_panes);
        let leading = pane
            .and_then(|p| p.get("topLeftCell"))
            .or_else(|| v.view.get("topLeftCell"))
            .and_then(|s| parse_cell_ref(s));
        let active = pane
            .and_then(|p| p.get("activePane"))
            .map_or("topLeft", String::as_str);
        let cell = v
            .selections
            .iter()
            .find(|s| s.get("pane").map_or("topLeft", String::as_str) == active)
            .and_then(|s| s.get("activeCell"))
            .and_then(|s| parse_cell_ref(s));
        (zoom, leading, cell)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetMode {
    Normal,
    PageBreakPreview,
    PageLayout,
}

/// Positions in logical pixels from the leading and top edges. Zero disables an axis.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Split {
    pub x: f32,
    pub y: f32,
    pub leading: (u32, u32),
    pub trailing: bool,
    pub bottom: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum ViewChange {
    Gridlines,
    Headings,
    Zeros,
    Formulas,
    Mode(SheetMode),
    Split(Split),
}

impl Sheet {
    fn view_flag(&self, key: &str, default: bool) -> bool {
        self.excel_view
            .view
            .get(key)
            .map_or(default, |v| v == "1" || v.eq_ignore_ascii_case("true"))
    }
    pub fn show_headings(&self) -> bool {
        self.view_flag("showRowColHeaders", true)
    }
    pub fn show_zeros(&self) -> bool {
        self.view_flag("showZeros", true)
    }
    pub fn show_formulas(&self) -> bool {
        self.view_flag("showFormulas", false)
    }
    pub fn sheet_mode(&self) -> SheetMode {
        match self.excel_view.view.get("view").map(String::as_str) {
            Some("pageBreakPreview") => SheetMode::PageBreakPreview,
            Some("pageLayout") => SheetMode::PageLayout,
            _ => SheetMode::Normal,
        }
    }
    pub fn split(&self) -> Split {
        let Some(p) = self.excel_view.pane.as_ref().filter(|p| {
            self.freeze_panes == self.excel_view.freeze
                && p.get("state").is_none_or(|v| v == "split")
        }) else {
            return Split::default();
        };
        let pixels = |key: &str| {
            p.get(key)
                .and_then(|s| s.parse::<f32>().ok())
                .filter(|v| v.is_finite() && *v > 0.)
                .unwrap_or(0.)
                / 15.
        };
        let active = p.get("activePane").map_or("topLeft", String::as_str);
        Split {
            x: pixels("xSplit"),
            y: pixels("ySplit"),
            leading: p
                .get("topLeftCell")
                .and_then(|v| parse_cell_ref(v))
                .unwrap_or_default(),
            trailing: active.ends_with("Right"),
            bottom: active.starts_with("bottom"),
        }
    }
    pub(crate) fn change_view(&mut self, change: ViewChange) {
        let (key, value) = match change {
            ViewChange::Gridlines => {
                self.show_gridlines = !self.show_gridlines;
                return;
            }
            ViewChange::Headings => (
                "showRowColHeaders",
                if self.show_headings() { "0" } else { "1" },
            ),
            ViewChange::Zeros => ("showZeros", if self.show_zeros() { "0" } else { "1" }),
            ViewChange::Formulas => ("showFormulas", if self.show_formulas() { "0" } else { "1" }),
            ViewChange::Mode(mode) => (
                "view",
                match mode {
                    SheetMode::Normal => "normal",
                    SheetMode::PageLayout => "pageLayout",
                    SheetMode::PageBreakPreview => "pageBreakPreview",
                },
            ),
            ViewChange::Split(split) => {
                self.freeze_panes = FreezePanes::default();
                let view = &mut self.excel_view;
                view.freeze = self.freeze_panes;
                view.selections = view
                    .selections
                    .iter()
                    .filter(|s| !s.contains_key("pane"))
                    .cloned()
                    .collect();
                let mut pane = Attributes::new();
                for (name, offset) in [("xSplit", split.x), ("ySplit", split.y)] {
                    if offset > 0. && offset.is_finite() {
                        pane.insert(name, (offset * 15.).to_string());
                    }
                }
                view.pane = (!pane.is_empty()).then(|| {
                    pane.insert("state", "split".into());
                    pane.insert(
                        "topLeftCell",
                        crate::model::format_cell_ref(split.leading.0, split.leading.1),
                    );
                    pane.insert(
                        "activePane",
                        match (split.trailing && split.x > 0., split.bottom && split.y > 0.) {
                            (true, true) => "bottomRight",
                            (false, true) => "bottomLeft",
                            (true, false) => "topRight",
                            _ => "topLeft",
                        }
                        .into(),
                    );
                    pane
                });
                return;
            }
        };
        self.excel_view.view.insert(key, value.into());
    }
}

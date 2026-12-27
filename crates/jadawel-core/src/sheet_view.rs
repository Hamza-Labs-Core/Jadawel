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

fn read(node: Node<'_, '_>, names: &'static [&'static str]) -> Attributes {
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

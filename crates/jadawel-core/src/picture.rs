// SPDX-License-Identifier: MPL-2.0
//! The pictures of a sheet: the file of each one, and how the sheet shows it.
pub use crate::chart_edit::worksheet_pictures::{INVALID_PICTURE, MAX_INSERT_BYTES, NO_SELECTION};
use std::sync::Arc;

use roxmltree::Node;

use crate::layout::Rect;
use crate::model::{Cell, CellValue, HorizontalAlign, VerticalAlign, Workbook};

/// A picture as the file has it. The bytes are those that a save writes again.
#[derive(Clone, PartialEq)]
pub struct Picture {
    /// PNG, JPEG or another kind. Nobody has looked into it yet.
    pub bytes: Arc<[u8]>,
    /// The same picture as SVG, which Office keeps beside a PNG.
    pub svg: Option<Arc<[u8]>>,
    /// The parts that are cut off on the left, at the top, on the right and at the bottom.
    /// Below 0, there is room around the picture.
    pub crop: [f32; 4],
    /// Clockwise, in degrees from 0 to 360.
    pub turn: f32,
    /// Mirrored from left to right, and from top to bottom. This comes before the turn.
    pub flip: (bool, bool),
    pub opacity: f32,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Picture")
            .field("bytes", &self.bytes.len())
            .field("svg", &self.svg.as_ref().map(|svg| svg.len()))
            .field("crop", &self.crop)
            .field("turn", &self.turn)
            .field("flip", &self.flip)
            .field("opacity", &self.opacity)
            .finish()
    }
}

impl Picture {
    pub fn new(bytes: Arc<[u8]>) -> Self {
        Self {
            bytes,
            svg: None,
            crop: [0.; 4],
            turn: 0.,
            flip: (false, false),
            opacity: 1.,
        }
    }

    /// The place of a picture that is turned by about a quarter says where its longer side is
    /// after the turn, so the box before the turn is the other way round.
    pub fn is_on_its_side(&self) -> bool {
        (45. ..135.).contains(&self.turn) || (225. ..315.).contains(&self.turn)
    }

    /// Take crop, turn, mirroring and opacity from a `pic` element.
    pub(crate) fn read_look(&mut self, pic: Node<'_, '_>) {
        let find = |name: &str| {
            pic.descendants()
                .find(|n| n.is_element() && n.tag_name().name() == name)
        };
        let share = |node: Node<'_, '_>, name: &str| {
            let share = node.attribute(name).and_then(read_share).unwrap_or(0.);
            share.clamp(-100., 1.)
        };
        if let Some(cut) = find("srcRect") {
            self.crop = ["l", "t", "r", "b"].map(|side| share(cut, side));
        }
        if let Some(faded) = find("alphaModFix") {
            let amount = faded.attribute("amt").and_then(read_share);
            self.opacity = amount.unwrap_or(1.).clamp(0., 1.);
        }
        if let Some(place) = find("xfrm") {
            let turn = place.attribute("rot").and_then(|n| n.parse::<f64>().ok());
            let turn = (turn.unwrap_or(0.) / 60_000.).rem_euclid(360.);
            self.turn = if turn.is_finite() { turn as f32 } else { 0. };
            let is_on = |name| matches!(place.attribute(name), Some("1" | "true"));
            self.flip = (is_on("flipH"), is_on("flipV"));
        }
    }
}

/// `12500` and `12.5%` are both an eighth.
fn read_share(text: &str) -> Option<f32> {
    let share = match text.strip_suffix('%') {
        Some(percent) => percent.trim().parse::<f32>().ok()? / 100.,
        None => text.trim().parse::<f32>().ok()? / 100_000.,
    };
    share.is_finite().then_some(share)
}

/// The pictures that cells can have, by their number in the file.
pub(crate) type CellPictures = std::collections::HashMap<u32, Arc<CellPicture>>;

/// A picture that is the content of a cell.
#[derive(Debug, Clone)]
pub struct CellPicture {
    /// What the file calls it. A cell with this number has the picture.
    pub(crate) index: u32,
    pub picture: Picture,
    pub description: Option<String>,
}

/// Cells are compared often, and pictures are large.
impl PartialEq for CellPicture {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index
            && self.description == other.description
            && self.picture.bytes.len() == other.picture.bytes.len()
    }
}

/// How a picture stands in its cell, whole and as large as there is room.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InCell {
    pub across: HorizontalAlign,
    pub down: VerticalAlign,
}

impl InCell {
    /// The place in `cell` for a picture with this width and height.
    pub fn place(self, cell: Rect, (w, h): (f32, f32)) -> Rect {
        let by = (cell.w / w.max(1.)).min(cell.h / h.max(1.)).max(0.);
        let (w, h) = (w * by, h * by);
        let x = match self.across {
            HorizontalAlign::Left => 0.,
            HorizontalAlign::Right => cell.w - w,
            _ => (cell.w - w) / 2.,
        };
        let y = match self.down {
            VerticalAlign::Top => 0.,
            VerticalAlign::Center | VerticalAlign::Distributed | VerticalAlign::Justify => {
                (cell.h - h) / 2.
            }
            VerticalAlign::Bottom => cell.h - h,
        };
        Rect::new(cell.x + x, cell.y + y, w, h)
    }
}

impl Cell {
    /// The picture that this cell shows. The file has an error in its place, for programs
    /// that do not know such pictures. What a formula fetches is not looked up.
    pub fn picture(&self) -> Option<&Arc<CellPicture>> {
        let is_there = self.formula.is_none() && matches!(self.value, CellValue::Error(_));
        self.picture.as_ref().filter(|_| is_there)
    }
}

impl Workbook {
    /// Whether a cell can have a picture. If not, nobody has to look for one.
    pub fn has_cell_pictures(&self) -> bool {
        !self.cell_pictures.is_empty()
    }

    /// Whether a save of this workbook knows the picture. It could be of another one.
    pub(crate) fn owns(&self, picture: &Arc<CellPicture>) -> bool {
        let own = self.cell_pictures.get(&picture.index);
        own.is_some_and(|own| Arc::ptr_eq(own, picture))
    }
}

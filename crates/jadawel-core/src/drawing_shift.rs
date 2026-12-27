// SPDX-License-Identifier: MPL-2.0
//! Keep charts, pictures and shapes in place when rows or columns are inserted or deleted.
//!
//! The rules follow Excel: an object that moves and sizes with cells follows both of
//! its edges and goes away with its last row or column, an object that only moves
//! keeps its size, and an absolute one keeps its position on the sheet.
use crate::{model::*, security::resolve_ooxml_target};
use roxmltree::{Document, Node};
use std::{
    collections::{BTreeSet, HashSet},
    ops::Range,
    sync::Arc,
};

pub(crate) const EMU_PER_PX: f64 = 9525.;

#[derive(Clone, Copy)]
pub(crate) struct Shift {
    pub at: u32,
    pub count: u32,
    pub rows: bool,
    pub delete: bool,
}

/// A position inside a row or column: its index and the distance from its start.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Edge {
    pub index: u32,
    pub offset: i64,
}

#[derive(Clone, Copy, PartialEq)]
enum Placement {
    MoveAndSize,
    Move,
    Absolute,
}

/// Start positions of runs of equally sized rows or columns, in EMU.
pub(crate) struct Axis {
    runs: Vec<(u32, i64, i64)>,
    last: u32,
}

impl Axis {
    pub(crate) fn new(sheet: &Sheet, rows: bool) -> Self {
        let mut hidden: Vec<(u32, u32)> = Vec::new();
        let mut starts = BTreeSet::from([0]);
        if rows {
            let mut ranges = sheet.hidden_row_ranges.clone();
            ranges.sort_unstable();
            for (start, end) in ranges {
                match hidden.last_mut() {
                    Some(last) if start <= last.1.saturating_add(1) => last.1 = last.1.max(end),
                    _ => hidden.push((start, end)),
                }
            }
            starts.extend(hidden.iter().flat_map(|r| [r.0, r.1.saturating_add(1)]));
            starts.extend(sheet.rows.keys().flat_map(|&r| [r, r.saturating_add(1)]));
        } else {
            starts.extend(sheet.columns.keys().flat_map(|&c| [c, c.saturating_add(1)]));
        }
        let size = |index: u32| {
            let px = if !rows {
                sheet.col_width_px(index)
            } else if hidden
                .get(hidden.partition_point(|r| r.1 < index))
                .is_some_and(|r| r.0 <= index)
                || sheet.rows.get(&index).is_some_and(|r| r.hidden)
            {
                0.
            } else {
                let height = sheet.rows.get(&index).and_then(|r| r.height_px);
                visible_size_px(height, sheet.default_row_height_px)
            };
            (f64::from(px) * EMU_PER_PX).round() as i64
        };
        let mut runs: Vec<(u32, i64, i64)> = Vec::with_capacity(starts.len());
        for index in starts {
            let start = runs.last().map_or(0, |&(first, start, size)| {
                start + i64::from(index - first) * size
            });
            runs.push((index, start, size(index)));
        }
        Self {
            runs,
            last: if rows { MAX_EXCEL_ROWS } else { MAX_EXCEL_COLS } - 1,
        }
    }

    pub(crate) fn position(&self, edge: Edge) -> i64 {
        let i = self.runs.partition_point(|r| r.0 <= edge.index) - 1;
        let (first, start, size) = self.runs[i];
        start + i64::from(edge.index - first) * size + edge.offset.clamp(0, size)
    }

    pub(crate) fn edge(&self, position: i64) -> Edge {
        let position = position.max(0);
        let i = self.runs.partition_point(|r| r.1 <= position) - 1;
        let (first, start, size) = self.runs[i];
        let (steps, offset) = if size == 0 {
            (0, 0)
        } else {
            ((position - start) / size, (position - start) % size)
        };
        let index = i64::from(first) + steps;
        if index > i64::from(self.last) {
            Edge {
                index: self.last,
                offset: 0,
            }
        } else {
            Edge {
                index: index as u32,
                offset,
            }
        }
    }
}

impl Shift {
    fn edge(self, edge: Edge) -> Edge {
        if edge.index < self.at {
            edge
        } else if !self.delete {
            Edge {
                index: edge.index.saturating_add(self.count),
                ..edge
            }
        } else if edge.index < self.at.saturating_add(self.count) {
            Edge {
                index: self.at,
                offset: 0,
            }
        } else {
            Edge {
                index: edge.index - self.count,
                ..edge
            }
        }
    }

    /// Both edges after the change, or `None` if the object is deleted with its cells.
    fn object(
        self,
        placement: Placement,
        from: Edge,
        to: Edge,
        axes: Option<&(Axis, Axis)>,
    ) -> Option<(Edge, Edge)> {
        if from.index < self.at && to.index < self.at {
            return Some((from, to));
        }
        match (placement, axes) {
            (Placement::Move, Some((old, new))) => {
                let start = self.edge(from);
                let size = old.position(to) - old.position(from);
                Some((start, new.edge(new.position(start) + size)))
            }
            (Placement::Absolute, Some((old, new))) => {
                Some((new.edge(old.position(from)), new.edge(old.position(to))))
            }
            _ => {
                let end = self.at.saturating_add(self.count);
                let ends_by = |index| to.index < index || (to.index == index && to.offset <= 0);
                if self.delete && (self.at..end).contains(&from.index) && ends_by(end) {
                    return None;
                }
                // An object ending exactly at the insertion point does not grow.
                let to = if !self.delete && from.index < self.at && ends_by(self.at) {
                    to
                } else {
                    self.edge(to)
                };
                Some((self.edge(from), to))
            }
        }
    }
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children()
        .find(|n| n.is_element() && n.tag_name().name() == name)
}

fn number(node: Option<Node<'_, '_>>) -> i64 {
    node.and_then(|n| n.text())
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0)
}

fn names(rows: bool) -> (&'static str, &'static str) {
    if rows {
        ("row", "rowOff")
    } else {
        ("col", "colOff")
    }
}

fn read_edge(node: Node<'_, '_>, rows: bool, last: u32) -> Edge {
    let (index, offset) = names(rows);
    Edge {
        index: number(child(node, index)).clamp(0, i64::from(last)) as u32,
        offset: number(child(node, offset)),
    }
}

pub(crate) type Edits = Vec<(Range<usize>, String)>;

fn write_edge(node: Node<'_, '_>, rows: bool, old: Edge, new: Edge, edits: &mut Edits) {
    let (index, offset) = names(rows);
    for (name, old, new) in [
        (index, i64::from(old.index), i64::from(new.index)),
        (offset, old.offset, new.offset),
    ] {
        if old != new {
            if let Some(text) = child(node, name).and_then(|n| n.first_child()) {
                edits.push((text.range(), new.to_string()));
            }
        }
    }
}

/// Replace ranges of `source`. A range inside one already replaced is skipped.
pub(crate) fn apply_edits(source: &str, mut edits: Edits) -> String {
    edits.sort_by_key(|e| (e.0.start, std::cmp::Reverse(e.0.end)));
    let mut out = String::with_capacity(source.len());
    let mut pos = 0;
    for (range, text) in edits {
        if range.start < pos {
            continue;
        }
        out.push_str(&source[pos..range.start]);
        out.push_str(&text);
        pos = range.end;
    }
    out.push_str(&source[pos..]);
    out
}

fn set_model(anchor: &mut DrawingAnchor, rows: bool, from: Edge, to: Option<Edge>) {
    let (start, end, span) = if rows {
        (&mut anchor.from_row, &mut anchor.to_row, 10)
    } else {
        (&mut anchor.from_col, &mut anchor.to_col, 4)
    };
    *start = from.index;
    *end = to.map_or(from.index.saturating_add(span), |e| e.index);
    let px = |edge: Edge| (edge.offset.max(0) as f64 / EMU_PER_PX) as f32;
    let (from_offset, to_offset) = match rows {
        true => (&mut anchor.from_offset.1, &mut anchor.to_offset.1),
        false => (&mut anchor.from_offset.0, &mut anchor.to_offset.0),
    };
    (*from_offset, *to_offset) = (px(from), to.map_or(0., px));
    *anchor = anchor.clone().clamped();
}

/// Objects without a preserved drawing move and size with cells.
/// Returns false if the object is deleted with its cells.
fn shift_model(anchor: &mut DrawingAnchor, shift: Shift) -> bool {
    let edge = |index, offset| Edge {
        index,
        offset: (f64::from(offset) * EMU_PER_PX).round() as i64,
    };
    let (from, to) = if shift.rows {
        (
            edge(anchor.from_row, anchor.from_offset.1),
            edge(anchor.to_row, anchor.to_offset.1),
        )
    } else {
        (
            edge(anchor.from_col, anchor.from_offset.0),
            edge(anchor.to_col, anchor.to_offset.0),
        )
    };
    let moved = shift.object(Placement::MoveAndSize, from, to, None);
    if let Some((from, to)) = moved {
        set_model(anchor, shift.rows, from, Some(to));
    }
    moved.is_some()
}

/// Take this before the sheet changes, if any object keeps its size or position.
pub(crate) fn axis_before(sheet: &Sheet, rows: bool) -> Option<Axis> {
    sheet
        .drawing_parts
        .as_ref()
        .is_some_and(|d| d.xml.contains("editAs"))
        .then(|| Axis::new(sheet, rows))
}

pub(crate) fn shift(sheet: &mut Sheet, before: Option<Axis>, shift: Shift) {
    let imported = sheet.chart_paths.len().min(sheet.charts.len());
    let added = sheet.charts.split_off(imported);
    let added = added
        .into_iter()
        .filter_map(|mut c| shift_model(&mut c.anchor, shift).then_some(c));
    let added: Vec<_> = added.collect();
    let drawing = sheet.drawing_parts.clone();
    if let Some(raw) = &drawing {
        shift_preserved(sheet, raw, before, shift);
    }
    sheet.images.retain_mut(|image| {
        (drawing.is_some() && image.ods_frame.is_none())
            || image.anchor.is_absolute
            || shift_model(&mut image.anchor, shift)
    });
    sheet.charts.extend(added);
}

fn shift_preserved(sheet: &mut Sheet, raw: &DrawingParts, before: Option<Axis>, shift: Shift) {
    let Ok(doc) = Document::parse(&raw.xml) else {
        return;
    };
    let axes = before.map(|old| (old, Axis::new(sheet, shift.rows)));
    let last = if shift.rows {
        MAX_EXCEL_ROWS
    } else {
        MAX_EXCEL_COLS
    } - 1;
    let rels = Document::parse(&raw.rels).ok();
    let chart_target = |frame: Node<'_, '_>| -> Option<String> {
        let chart = frame
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "chart")?;
        let id = chart.attributes().find(|a| a.name() == "id")?.value();
        let target = rels
            .as_ref()?
            .descendants()
            .find(|n| n.attribute("Id") == Some(id))?
            .attribute("Target")?;
        resolve_ooxml_target("xl/drawings", target).ok()
    };
    let mut edits = Edits::new();
    let mut removed: Vec<Range<usize>> = Vec::new();
    // The parser adds one image per picture and one chart per readable chart
    // frame, in document order. Only top-level anchors take part.
    let (mut images, mut charts) = (0, 0);
    let (mut lost_images, mut lost_charts) = (Vec::new(), Vec::new());
    for anchor in doc.descendants().filter(Node::is_element) {
        let name = anchor.tag_name().name();
        if !matches!(name, "twoCellAnchor" | "oneCellAnchor" | "absoluteAnchor") {
            continue;
        }
        let from_node = child(anchor, "from").filter(|_| name != "absoluteAnchor");
        let to_node = child(anchor, "to").filter(|_| name == "twoCellAnchor");
        let moved = from_node.map(|node| {
            let from = read_edge(node, shift.rows, last);
            let Some(to_node) = to_node else {
                let mut start = shift.edge(from);
                start.index = start.index.min(last);
                write_edge(node, shift.rows, from, start, &mut edits);
                return Some((start, None));
            };
            let to = read_edge(to_node, shift.rows, last);
            let placement = match anchor.attribute("editAs") {
                Some("oneCell") => Placement::Move,
                Some("absolute") => Placement::Absolute,
                _ => Placement::MoveAndSize,
            };
            let (mut start, mut end) = shift.object(placement, from, to, axes.as_ref())?;
            start.index = start.index.min(last);
            end.index = end.index.min(last);
            write_edge(node, shift.rows, from, start, &mut edits);
            write_edge(to_node, shift.rows, to, end, &mut edits);
            Some((start, Some(end)))
        });
        if moved == Some(None) {
            // An anchor may sit inside alternate content for older readers.
            let outer = anchor
                .ancestors()
                .find(|n| n.parent() == Some(doc.root_element()));
            removed.push(outer.unwrap_or(anchor).range());
        }
        if anchor.parent() != Some(doc.root_element()) {
            continue;
        }
        for object in anchor.children().filter(Node::is_element) {
            let object = crate::chart_ex::frame(object).unwrap_or(object);
            let model = match object.tag_name().name() {
                "pic" => {
                    images += 1;
                    if moved == Some(None) {
                        lost_images.push(images - 1);
                    }
                    sheet.images.get_mut(images - 1).map(|i| &mut i.anchor)
                }
                "graphicFrame"
                    if sheet.chart_paths.get(charts).is_some()
                        && chart_target(object).as_ref() == sheet.chart_paths.get(charts) =>
                {
                    charts += 1;
                    if moved == Some(None) {
                        lost_charts.push(charts - 1);
                    }
                    sheet.charts.get_mut(charts - 1).map(|c| &mut c.anchor)
                }
                _ => None,
            };
            if let (Some(model), Some(Some((from, to)))) = (model, moved) {
                set_model(model, shift.rows, from, to);
            }
        }
    }
    if edits.is_empty() && removed.is_empty() {
        return;
    }
    let mut parts = raw.clone();
    if !removed.is_empty() {
        parts.rels = drop_relationships(&doc, &raw.rels, &removed).into();
        edits.extend(removed.into_iter().map(|range| (range, String::new())));
    }
    parts.xml = apply_edits(&raw.xml, edits).into();
    for i in lost_images.into_iter().rev() {
        if i < sheet.images.len() {
            sheet.images.remove(i);
        }
    }
    let lost = !lost_charts.is_empty() || parts.rels != raw.rels;
    for i in lost_charts.into_iter().rev() {
        sheet.charts.remove(i);
        sheet.chart_paths.remove(i);
        if i < sheet.chart_parts.len() {
            sheet.chart_parts.remove(i);
        }
        if i < sheet.chart_colors.len() {
            sheet.chart_colors.remove(i);
        }
        if i < sheet.chart_baselines.len() {
            sheet.chart_baselines.remove(i);
        }
    }
    if lost {
        drop_unreachable(&mut parts);
    }
    parts.read_shapes();
    sheet.drawing_parts = Some(Arc::new(parts));
}

/// Remove relationships used only by deleted objects.
pub(crate) fn drop_relationships(
    doc: &Document<'_>,
    rels: &str,
    removed: &[Range<usize>],
) -> String {
    let (mut gone, mut kept) = (HashSet::new(), HashSet::new());
    for node in doc.descendants().filter(Node::is_element) {
        let start = node.range().start;
        let ids = if removed.iter().any(|r| r.contains(&start)) {
            &mut gone
        } else {
            &mut kept
        };
        ids.extend(
            node.attributes()
                .filter(|a| a.namespace().is_some_and(|n| n.ends_with("/relationships")))
                .map(|a| a.value().to_owned()),
        );
    }
    let Ok(doc) = Document::parse(rels) else {
        return rels.to_owned();
    };
    let edits = doc
        .root_element()
        .children()
        .filter(|n| {
            n.attribute("Id")
                .is_some_and(|id| gone.contains(id) && !kept.contains(id))
        })
        .map(|n| (n.range(), String::new()))
        .collect();
    apply_edits(rels, edits)
}

/// Forget preserved parts that no relationship leads to any more.
pub(crate) fn drop_unreachable(parts: &mut DrawingParts) {
    let targets = |dir: &str, rels: &str| -> Vec<String> {
        let Ok(doc) = Document::parse(rels) else {
            return Vec::new();
        };
        doc.descendants()
            .filter_map(|n| n.attribute("Target"))
            .filter_map(|t| resolve_ooxml_target(dir, t).ok())
            .collect()
    };
    let mut queue = targets("xl/drawings", &parts.rels);
    let mut reached = HashSet::new();
    while let Some(path) = queue.pop() {
        if !reached.insert(path.clone()) {
            continue;
        }
        let Some((dir, file)) = path.rsplit_once('/') else {
            continue;
        };
        let rels = format!("{dir}/_rels/{file}.rels");
        if let Some(xml) = parts.files.get(&rels) {
            if let Ok(xml) = std::str::from_utf8(xml) {
                queue.extend(targets(dir, xml));
            }
            reached.insert(rels);
        }
    }
    parts.files.retain(|path, _| reached.contains(path));
    parts
        .types
        .retain(|path, _| reached.contains(path.trim_start_matches('/')));
}

// SPDX-License-Identifier: MPL-2.0
//! The lines around cells.
use jadawel_core::model::{BorderLineStyle, Color};
use tiny_skia::{Mask, Path, PathBuilder, Pixmap, Rect, Transform};

/// Draw a horizontal or vertical line as whole pixels, so that it is sharp and two cells
/// draw the line between them in the same place. `ends` is `[x1, y1, x2, y2]`.
pub(crate) fn draw(
    pixmap: &mut Pixmap,
    ends: [f32; 4],
    style: BorderLineStyle,
    color: Color,
    scale: f32,
    mask: Option<&Mask>,
) {
    let ends = ends.map(|v| (v * scale).round());
    let mut paint = tiny_skia::Paint::default();
    paint.set_color(crate::to_skia(color));
    paint.anti_alias = false;
    let size = (pixmap.width() as f32, pixmap.height() as f32);
    bars(ends, style, scale.round().max(1.0), size, &mut |rect| {
        pixmap.fill_rect(rect, &paint, Transform::identity(), mask);
    });
}

/// The same line as shapes, for a page of this size.
pub(crate) fn shape(ends: [f32; 4], style: BorderLineStyle, size: (f32, f32)) -> Option<Path> {
    let mut path = PathBuilder::new();
    bars(ends, style, 1.0, size, &mut |rect| path.push_rect(rect));
    path.finish()
}

/// The bars that make up a line. `one` is the thickness of a thin line.
fn bars(
    [x1, y1, x2, y2]: [f32; 4],
    style: BorderLineStyle,
    one: f32,
    size: (f32, f32),
    out: &mut dyn FnMut(Rect),
) {
    let flat = y1 == y2;
    let (from, to, across) = if flat { (x1, x2, y1) } else { (y1, y2, x1) };
    let visible = if flat { size.0 } else { size.1 };
    let mut bar = |from: f32, to: f32, across: f32, width: f32| {
        let rect = if flat {
            Rect::from_ltrb(from, across, to, across + width)
        } else {
            Rect::from_ltrb(across, from, across + width, to)
        };
        if let Some(rect) = rect {
            out(rect);
        }
    };
    let dashes = match style {
        BorderLineStyle::Hair => Some((1.0, 2.0)),
        BorderLineStyle::Dotted => Some((2.0, 2.0)),
        BorderLineStyle::Dashed => Some((5.0, 3.0)),
        _ => None,
    };
    if let Some((on, off)) = dashes {
        // From a fixed grid, so that the pattern goes on into the next cell. What the
        // mask cuts off needs no drawing: a merged cell can be a million pixels long.
        let (on, step) = (on * one, (on + off) * one);
        let end = to.min(visible);
        let mut at = (from.max(0.0) / step).floor() * step;
        while at < end {
            bar(at.max(from), (at + on).min(end), across, one);
            at += step;
        }
        return;
    }
    // Wide lines are centred on the edge and reach over each other in the corners.
    let width = style.width_px().round() * one;
    let before = (width / one / 2.0).floor() * one;
    let (start, stop) = (from - before, to + width - before);
    if style == BorderLineStyle::Double {
        bar(start, stop, across - one, one);
        bar(start, stop, across + one, one);
    } else {
        bar(start, stop, across - before, width);
    }
}

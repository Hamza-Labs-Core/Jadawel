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
    let one = scale.round().max(1.);
    if let Some(path) = diagonal(ends, style, one, size) {
        paint.anti_alias = true;
        pixmap.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            mask,
        );
        return;
    }
    bars(ends, style, one, size, &mut |rect| {
        pixmap.fill_rect(rect, &paint, Transform::identity(), mask);
    });
}

/// The same line as shapes, for a page of this size.
pub(crate) fn shape(ends: [f32; 4], style: BorderLineStyle, size: (f32, f32)) -> Option<Path> {
    if ends[0] != ends[2] && ends[1] != ends[3] {
        return diagonal(ends, style, 1., size);
    }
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
    use BorderLineStyle::{
        DashDot, DashDotDot, Dashed, Dotted, Hair, MediumDashDot, MediumDashDotDot, MediumDashed,
        SlantDashDot,
    };
    let pattern: &[f32] = match style {
        Hair => &[1., 2.],
        Dotted => &[2., 2.],
        Dashed | MediumDashed => &[5., 3.],
        SlantDashDot => &[8., 2., 2., 2.],
        DashDot | MediumDashDot => &[6., 2., 1., 2.],
        DashDotDot | MediumDashDotDot => &[6., 2., 1., 2., 1., 2.],
        _ => &[],
    };
    if !pattern.is_empty() {
        let step = pattern.iter().sum::<f32>() * one;
        let width = style.width_px().round() * one;
        let end = to.min(visible);
        let mut at = (from.max(0.) / step).floor() * step;
        while at < end {
            for pair in pattern.as_chunks::<2>().0 {
                if style == SlantDashDot {
                    for row in 0..2 {
                        let offset = row as f32 * one;
                        bar(
                            (at + offset).max(from),
                            (at + offset + pair[0] * one).min(end),
                            across - offset,
                            one,
                        );
                    }
                } else {
                    bar(
                        at.max(from),
                        (at + pair[0] * one).min(end),
                        across - (width - one),
                        width,
                    );
                }
                at += (pair[0] + pair[1]) * one;
            }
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

// Rotate the same bars as a horizontal edge. Bound the generated dashes to the
// projection of the viewport, even for a very large merged range.
fn diagonal(
    [x, y, x2, y2]: [f32; 4],
    style: BorderLineStyle,
    one: f32,
    size: (f32, f32),
) -> Option<Path> {
    if x == x2 || y == y2 {
        return None;
    }
    let length = (x2 - x).hypot(y2 - y);
    let (c, s) = ((x2 - x) / length, (y2 - y) / length);
    let start = (-x * c - y * s + (size.0 * c).min(0.) + (size.1 * s).min(0.) - 4. * one).max(0.);
    let limit = size.0.hypot(size.1) + 8. * one;
    let mut path = PathBuilder::new();
    bars(
        [0., 0., (length - start).min(limit), 0.],
        style,
        one,
        (limit, limit),
        &mut |r| path.push_rect(r),
    );
    path.finish()?.transform(Transform::from_row(
        c,
        s,
        -s,
        c,
        x + c * start,
        y + s * start,
    ))
}

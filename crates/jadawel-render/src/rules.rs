// SPDX-License-Identifier: MPL-2.0
//! The bars and icons of formatting rules, drawn as shapes.
use jadawel_core::layout::Rect;
use jadawel_core::model::Color;
use jadawel_core::rules::{Icon, Shape};
use tiny_skia::{
    FillRule, GradientStop, LinearGradient, Mask, Paint, Path, PathBuilder, Pixmap, Point, Shader,
    SpreadMode, Transform,
};

use crate::cell_ink::{contrast, READABLE};
use crate::page::{Page, Target};
use crate::RenderTheme;

fn mix(a: Color, b: Color, share: f32) -> Color {
    let part = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * share).round() as u8;
    Color::rgb(part(a.r, b.r), part(a.g, b.g), part(a.b, b.b))
}

/// The same hue with another lightness. A gray stays gray.
fn with_lightness(color: Color, lightness: f32) -> Color {
    let parts = [color.r, color.g, color.b].map(|v| f32::from(v) / 255.0);
    let max = parts.iter().copied().fold(0.0, f32::max);
    let min = parts.iter().copied().fold(1.0, f32::min);
    let (middle, spread) = ((max + min) / 2.0, max - min);
    // Nobody sees the hue of a color this close to gray, so it must not grow.
    let strength = if spread < 0.06 {
        spread
    } else {
        spread / (1.0 - (max + min - 1.0).abs())
    };
    let new = strength * (1.0 - (2.0 * lightness - 1.0).abs());
    let [r, g, b] = parts.map(|v| {
        let share = if spread > 0.0 {
            (v - middle) / spread
        } else {
            0.0
        };
        ((lightness + share * new).clamp(0.0, 1.0) * 255.0).round() as u8
    });
    Color::rgb(r, g, b)
}

/// The color of a bar on the page. On a dark page the text on it is light, so the bar has
/// the same hue, as light as that text allows.
pub(crate) fn bar_color(color: Color, theme: &RenderTheme, fill: Option<Color>) -> Color {
    if !theme.dark || fill.is_some() {
        return color;
    }
    let shades = (0..=30).map(|step| with_lightness(color, 0.6 - step as f32 / 50.0));
    let mut shades = shades.filter(|c| contrast(*c, theme.ink) >= READABLE);
    shades.next().unwrap_or(theme.paper)
}

pub(crate) struct Bar {
    pub rect: Rect,
    pub color: Color,
    pub border: Option<Color>,
    pub pale_left: Option<bool>,
    /// What is behind it.
    pub behind: Color,
}

pub(crate) fn draw_bar(pixmap: &mut Pixmap, bar: &Bar, scale: f32, mask: Option<&Mask>) {
    let edges = [bar.rect.x, bar.rect.y, bar.rect.right(), bar.rect.bottom()];
    let [x1, y1, x2, y2] = edges.map(|v| (v * scale).round());
    let Some(area) = tiny_skia::Rect::from_ltrb(x1, y1, x2, y2) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(crate::to_skia(bar.color));
    paint.anti_alias = false;
    if let Some(pale_left) = bar.pale_left {
        let pale = mix(bar.color, bar.behind, 0.8);
        let (from, to) = if pale_left { (x2, x1) } else { (x1, x2) };
        let stops = [bar.color, pale].into_iter().zip([0.0, 1.0]);
        let shader = LinearGradient::new(
            Point::from_xy(from, y1),
            Point::from_xy(to, y1),
            stops
                .map(|(color, at)| GradientStop::new(at, crate::to_skia(color)))
                .collect(),
            SpreadMode::Pad,
            Transform::identity(),
        );
        if let Some(shader) = shader {
            paint.shader = shader;
        }
    }
    pixmap.fill_rect(area, &paint, Transform::identity(), mask);
    let Some(border) = bar.border else {
        return;
    };
    let line = scale.round().max(1.0);
    paint.shader = Shader::SolidColor(crate::to_skia(border));
    for (left, top, right, bottom) in [
        (x1, y1, x2, y1 + line),
        (x1, y2 - line, x2, y2),
        (x1, y1, x1 + line, y2),
        (x2 - line, y1, x2, y2),
    ] {
        let side =
            tiny_skia::Rect::from_ltrb(left.max(x1), top.max(y1), right.min(x2), bottom.min(y2));
        if let Some(side) = side {
            pixmap.fill_rect(side, &paint, Transform::identity(), mask);
        }
    }
}

/// The same bar for paper.
pub(crate) fn page_bar(page: &mut dyn Page, bar: &Bar) {
    let Rect { x, y, w, h } = bar.rect;
    if let Some(pale_left) = bar.pale_left {
        let pale = mix(bar.color, bar.behind, 0.8);
        let ends = if pale_left {
            [pale, bar.color]
        } else {
            [bar.color, pale]
        };
        // Colors change from the top down, so draw it turned.
        if let Some(turned) = rect(y, x, h, w) {
            page.push_transform(Transform::from_row(0., 1., 1., 0., 0., 0.));
            page.fade(&turned, x, x + w, &[(0., ends[0]), (1., ends[1])]);
            page.pop();
        }
    } else if let Some(area) = rect(x, y, w, h) {
        page.fill(&area, bar.color);
    }
    let Some(border) = bar.border else {
        return;
    };
    let line = 1f32.min(w).min(h);
    for side in [
        rect(x, y, w, line),
        rect(x, y + h - line, w, line),
        rect(x, y, line, h),
        rect(x + w - line, y, line, h),
    ]
    .into_iter()
    .flatten()
    {
        page.fill(&side, border);
    }
}

/// A shape in a square with sides of 16.
fn polygon(points: &[(f32, f32)]) -> Option<Path> {
    let mut path = PathBuilder::new();
    let (first, rest) = points.split_first()?;
    path.move_to(first.0, first.1);
    for point in rest {
        path.line_to(point.0, point.1);
    }
    path.close();
    path.finish()
}

fn line(points: &[(f32, f32)]) -> Option<Path> {
    let mut path = PathBuilder::new();
    let (first, rest) = points.split_first()?;
    path.move_to(first.0, first.1);
    for point in rest {
        path.line_to(point.0, point.1);
    }
    path.finish()
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
    Some(PathBuilder::from_rect(tiny_skia::Rect::from_xywh(
        x, y, w, h,
    )?))
}

/// A part of a disc, clockwise from the top.
fn slice(quarters: u8) -> Option<Path> {
    // The length of the handles for a quarter of a circle.
    const HANDLE: f32 = 0.552_285;
    let radius = 6.5;
    let mut path = PathBuilder::new();
    path.move_to(8.0, 8.0);
    path.line_to(8.0, 8.0 - radius);
    let turns = [
        (0.0, -1.0),
        (1.0, 0.0),
        (0.0, 1.0),
        (-1.0, 0.0),
        (0.0, -1.0),
    ];
    for turn in turns.windows(2).take(usize::from(quarters)) {
        let ((ax, ay), (bx, by)) = (turn[0], turn[1]);
        let at = |v: f32| 8.0 + radius * v;
        path.cubic_to(
            at(ax + bx * HANDLE),
            at(ay + by * HANDLE),
            at(bx + ax * HANDLE),
            at(by + ay * HANDLE),
            at(bx),
            at(by),
        );
    }
    path.close();
    path.finish()
}

fn star() -> Vec<(f32, f32)> {
    let point = |index: usize| {
        let angle = index as f32 * std::f32::consts::PI / 5.0;
        let radius = if index.is_multiple_of(2) { 7.4 } else { 3.2 };
        (8.0 + radius * angle.sin(), 8.5 - radius * angle.cos())
    };
    (0..10).map(point).collect()
}

/// The corner of a cell whose result may be out of date, with a line that sets it off from
/// the cell.
pub(crate) fn draw_mark(
    pixmap: &mut Pixmap,
    cell: Rect,
    size: f32,
    on_right: bool,
    behind: Color,
    scale: f32,
    mask: Option<&Mask>,
) {
    let y = (cell.y * scale).round();
    let x = if on_right { cell.right() } else { cell.x };
    let at = ((x * scale).round(), y);
    for (path, color) in mark(at, size, on_right, behind, scale) {
        let mut paint = Paint::default();
        paint.set_color(crate::to_skia(color));
        paint.anti_alias = true;
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            mask,
        );
    }
}

/// The same corner on a page of a print.
pub(crate) fn page_mark(page: &mut dyn Page, cell: Rect, size: f32, on_right: bool, behind: Color) {
    let x = if on_right { cell.right() } else { cell.x };
    for (path, color) in mark((x, cell.y), size, on_right, behind, 1.0) {
        page.fill(&path, color);
    }
}

fn mark(
    (x, y): (f32, f32),
    size: f32,
    on_right: bool,
    behind: Color,
    scale: f32,
) -> impl Iterator<Item = (tiny_skia::Path, Color)> {
    let inward = if on_right { -1.0 } else { 1.0 };
    let is_dark = u32::from(behind.r) + u32::from(behind.g) + u32::from(behind.b) < 384;
    let ink = match is_dark {
        true => Color::rgb(251, 191, 36),
        false => Color::rgb(180, 83, 9),
    };
    let sides = [(behind, size + 1.5), (ink, size)];
    sides.into_iter().filter_map(move |(color, size)| {
        let side = size * scale;
        let mut path = PathBuilder::new();
        path.move_to(x, y);
        path.line_to(x + inward * side, y);
        path.line_to(x, y + side);
        path.close();
        Some((path.finish()?, color))
    })
}

/// `behind` is the color of the page or the fill under the icon.
pub(crate) fn draw_icon(to: &mut Target<'_>, icon: Icon, place: Rect, behind: Color, scale: f32) {
    let size = place.w * scale / 16.0;
    if size <= 0.0 {
        return;
    }
    let to_place =
        Transform::from_scale(size, size).post_translate(place.x * scale, place.y * scale);
    let mut fill = |path: Option<Path>, color: Color, turn: f32| {
        if let Some(path) = path {
            let turned = Transform::from_rotate_at(turn, 8.0, 8.0).post_concat(to_place);
            to.fill_placed(&path, color, turned);
        }
    };
    let disc = |radius: f32| PathBuilder::from_circle(8.0, 8.0, radius);
    // Shapes that hardly differ from what is behind them get a line around them.
    let white = Color::rgb(255, 255, 255);
    let is_dark = contrast(behind, white) > 4.5;
    let faint = if is_dark {
        Color::rgb(176, 180, 188)
    } else {
        Color::rgb(140, 146, 156)
    };
    let color = icon.color;
    let blends = contrast(color, behind) < 2.0;
    let edge = blends.then_some(faint);
    // The lines that are left to draw: a path, a color and a width.
    let mut lines: Vec<(Option<Path>, Color, f32)> = Vec::new();
    let empty = mix(behind, faint, 0.25);
    let mut mark = |on_disc: bool, points: &[&[(f32, f32)]]| {
        let ink = match on_disc {
            // Yellow is too light for white marks.
            true if contrast(color, white) < 2.5 => Color::rgb(60, 48, 16),
            true => white,
            false => color,
        };
        for part in points {
            let path = part.iter().map(|&(x, y)| match on_disc {
                true => (8.0 + (x - 8.0) * 0.72, 8.0 + (y - 8.0) * 0.72),
                false => (x, y),
            });
            let path: Vec<_> = path.collect();
            lines.push((line(&path), ink, if on_disc { 1.8 } else { 2.4 }));
        }
    };
    match icon.shape {
        Shape::Arrow(turn) => {
            let arrow = [
                (8.0, 1.5),
                (14.0, 8.0),
                (10.4, 8.0),
                (10.4, 14.5),
                (5.6, 14.5),
                (5.6, 8.0),
                (2.0, 8.0),
            ];
            fill(polygon(&arrow), color, f32::from(turn));
        }
        Shape::Flag => {
            fill(rect(3.0, 1.5, 1.6, 13.5), faint, 0.0);
            fill(polygon(&[(4.6, 2.0), (14.0, 5.5), (4.6, 9.0)]), color, 0.0);
        }
        Shape::Disc => {
            fill(disc(6.5), color, 0.0);
            if let Some(edge) = edge {
                lines.push((disc(6.0), edge, 1.0));
            }
        }
        Shape::Lamp => {
            fill(rect(1.0, 1.0, 14.0, 14.0), Color::rgb(48, 52, 58), 0.0);
            fill(disc(5.0), color, 0.0);
            if is_dark {
                lines.push((rect(1.0, 1.0, 14.0, 14.0), faint, 0.8));
            }
        }
        Shape::Diamond => fill(
            polygon(&[(8.0, 1.0), (15.0, 8.0), (8.0, 15.0), (1.0, 8.0)]),
            color,
            0.0,
        ),
        Shape::Warning => fill(
            polygon(&[(8.0, 1.5), (15.0, 14.5), (1.0, 14.5)]),
            color,
            0.0,
        ),
        Shape::Check(on_disc) => {
            if on_disc {
                fill(disc(7.0), color, 0.0);
            }
            mark(on_disc, &[&[(2.5, 8.5), (6.5, 12.5), (13.5, 3.5)]]);
        }
        Shape::Cross(on_disc) => {
            if on_disc {
                fill(disc(7.0), color, 0.0);
            }
            mark(
                on_disc,
                &[&[(3.5, 3.5), (12.5, 12.5)], &[(12.5, 3.5), (3.5, 12.5)]],
            );
        }
        Shape::Exclamation(on_disc) => {
            if on_disc {
                fill(disc(7.0), color, 0.0);
            }
            mark(
                on_disc,
                &[&[(8.0, 2.5), (8.0, 9.0)], &[(8.0, 12.9), (8.0, 13.1)]],
            );
        }
        Shape::Bars(filled) => {
            for index in 0..4u8 {
                let height = 4.0 + 3.0 * f32::from(index);
                let color = if index < filled { color } else { empty };
                let x = 1.0 + 3.7 * f32::from(index);
                fill(rect(x, 14.5 - height, 2.9, height), color, 0.0);
            }
        }
        Shape::Quarters(filled) => {
            let ink = if blends { faint } else { color };
            fill(disc(6.5), mix(behind, white, 0.9), 0.0);
            if filled >= 4 {
                fill(disc(6.5), color, 0.0);
            } else if filled > 0 {
                fill(slice(filled), color, 0.0);
            }
            lines.push((disc(6.5), ink, 1.2));
        }
        Shape::Star(halves) => {
            let points = star();
            fill(polygon(&points), empty, 0.0);
            match halves {
                0 => {}
                1 => {
                    let left: Vec<_> = points.iter().copied().filter(|p| p.0 <= 8.01).collect();
                    // From the top point down the left side to the lower notch.
                    let mut half = vec![points[0]];
                    half.extend(left.iter().copied().filter(|p| *p != points[0]));
                    fill(polygon(&half), color, 0.0);
                }
                _ => fill(polygon(&points), color, 0.0),
            }
            lines.push((polygon(&points), color, 1.0));
        }
        Shape::Up => fill(
            polygon(&[(8.0, 3.0), (14.5, 13.0), (1.5, 13.0)]),
            color,
            0.0,
        ),
        Shape::Down => fill(polygon(&[(8.0, 13.0), (14.5, 3.0), (1.5, 3.0)]), color, 0.0),
        Shape::Dash => fill(rect(1.5, 6.0, 13.0, 4.0), color, 0.0),
        Shape::Boxes(filled) => {
            // From the lower left one, row by row.
            for (index, (x, y)) in [(1.5, 8.5), (8.5, 8.5), (1.5, 1.5), (8.5, 1.5)]
                .into_iter()
                .enumerate()
            {
                let is_filled = index < usize::from(filled);
                fill(
                    rect(x, y, 6.0, 6.0),
                    if is_filled { color } else { empty },
                    0.0,
                );
            }
        }
    }
    for (path, color, width) in lines {
        let Some(path) = path else {
            continue;
        };
        to.stroke_placed(&path, color, width, to_place);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bar_keeps_its_hue_on_a_dark_page() {
        let theme = RenderTheme::dark();
        for (r, g, b) in [(91, 155, 213), (141, 180, 222), (0, 32, 96)] {
            let bar = bar_color(Color::rgb(r, g, b), &theme, None);
            assert!(contrast(bar, theme.ink) >= READABLE, "{bar:?}");
            assert!(contrast(bar, theme.paper) >= 1.5, "{bar:?}");
            // Clearly blue, and not slate.
            assert!(bar.b >= bar.g && bar.g > bar.r, "{bar:?}");
            assert!(bar.b - bar.r >= 80, "{bar:?}");
        }
        let gray = bar_color(Color::rgb(200, 200, 200), &theme, None);
        assert!(gray.r == gray.g && gray.g == gray.b, "{gray:?}");
        let red = bar_color(Color::rgb(255, 85, 90), &theme, None);
        assert!(red.r > 2 * red.g && red.r > 2 * red.b, "{red:?}");
    }
}

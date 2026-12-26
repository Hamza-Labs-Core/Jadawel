// SPDX-License-Identifier: MPL-2.0
//! Sample the visible part of a pattern or gradient in cell coordinates.
use super::{intersect_rect, Color, Rect, Target};
use jadawel_core::model::ImportedFill;

pub(super) fn draw(
    target: &mut Target<'_>,
    rect: Rect,
    clip: Rect,
    fill: &ImportedFill,
    scale: f32,
) {
    let r = intersect_rect(rect, clip);
    if r.w <= 0. || r.h <= 0. {
        return;
    }
    let x0 = (r.x * scale).round() as u32;
    let y0 = (r.y * scale).round() as u32;
    let w = ((r.right() * scale).round() as u32).saturating_sub(x0);
    let h = ((r.bottom() * scale).round() as u32).saturating_sub(y0);
    if w == 0 || h == 0 {
        return;
    }
    let [degree, left, right, top, bottom] = fill.geometry;
    let (sin, cos) = degree.to_radians().sin_cos();
    let sample = |x: f32, y: f32| {
        let x = x - rect.x;
        let y = y - rect.y;
        if let Some(p) = fill.pattern.as_deref() {
            let fg = fill.foreground.unwrap_or(Color::rgb(0, 0, 0));
            let bg = fill.background.unwrap_or(Color::rgb(255, 255, 255));
            return if ink(p, x.floor() as i32, y.floor() as i32) {
                fg
            } else {
                bg
            };
        }
        let distance = |v: f32, a: f32, b: f32| {
            ((a - v) / a.max(0.00001))
                .max((v + b - 1.) / b.max(0.00001))
                .max(0.)
        };
        let t = if fill.path {
            distance(x / rect.w, left, right).max(distance(y / rect.h, top, bottom))
        } else {
            0.5 + ((x - rect.w * 0.5) * cos + (y - rect.h * 0.5) * sin)
                / (rect.w * cos.abs() + rect.h * sin.abs())
        };
        let i = fill.stops.partition_point(|(p, _)| *p <= t);
        let Some(&(b, end)) = fill.stops.get(i) else {
            return fill.stops.last().map_or(Color::rgb(255, 255, 255), |v| v.1);
        };
        if i == 0 {
            return end;
        }
        let (a, start) = fill.stops[i - 1];
        let mix =
            |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * (t - a) / (b - a)).round() as u8;
        Color::rgb(
            mix(start.r, end.r),
            mix(start.g, end.g),
            mix(start.b, end.b),
        )
    };
    match target {
        Target::Pixels(pm, _) => {
            let width = pm.width();
            let height = pm.height();
            let pixels = pm.data_mut();
            for y in y0..(y0 + h).min(height) {
                for x in x0..(x0 + w).min(width) {
                    let c = sample((x as f32 + 0.5) / scale, (y as f32 + 0.5) / scale);
                    let offset = ((y * width + x) * 4) as usize;
                    pixels[offset..offset + 4].copy_from_slice(&[c.r, c.g, c.b, 255]);
                }
            }
        }
        Target::Page(page) => {
            let (w, h) = (w.min(2048), h.min(2048));
            let mut pixels = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h {
                for x in 0..w {
                    let c = sample(
                        r.x + (x as f32 + 0.5) * r.w / w as f32,
                        r.y + (y as f32 + 0.5) * r.h / h as f32,
                    );
                    pixels.extend_from_slice(&[c.r, c.g, c.b, 255]);
                }
            }
            if !page.pixels(&pixels.into(), (w, h), r) {
                page.missing();
            }
        }
    }
}
fn ink(p: &str, x: i32, y: i32) -> bool {
    let width = if p.starts_with("dark") { 2 } else { 1 };
    let stripe = |v: i32| v.rem_euclid(6) < width;
    match p {
        "darkHorizontal" | "lightHorizontal" => stripe(y),
        "darkVertical" | "lightVertical" => stripe(x),
        "darkUp" | "lightUp" => stripe(x + y),
        "darkDown" | "lightDown" => stripe(x - y),
        "darkGrid" | "lightGrid" => stripe(x) || stripe(y),
        "darkTrellis" | "lightTrellis" => stripe(x + y) || stripe(x - y),
        "darkGray" => (x + 2 * y) & 3 != 0,
        "mediumGray" => (x + y) & 1 == 0,
        "lightGray" => (x + 2 * y) & 3 == 0,
        "gray125" => y & 1 == 0 && (x + y) & 3 == 0,
        "gray0625" => y & 3 == 0 && x & 3 == 0,
        "solid" => true,
        _ => false,
    }
}

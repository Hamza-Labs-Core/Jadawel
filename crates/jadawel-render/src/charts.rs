// SPDX-License-Identifier: MPL-2.0
use super::*;

const PALETTE: [Color; 6] = [
    Color::rgb(12, 148, 126),
    Color::rgb(70, 125, 199),
    Color::rgb(215, 135, 48),
    Color::rgb(144, 101, 187),
    Color::rgb(205, 88, 85),
    Color::rgb(83, 154, 187),
];

fn polygon(
    target: &mut Pixmap,
    mut path: PathBuilder,
    color: Color,
    scale: f32,
    mask: Option<&Mask>,
) {
    path.close();
    if let Some(path) = path.finish() {
        let mut paint = Paint::default();
        paint.set_color(to_skia(color));
        target.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::from_scale(scale, scale),
            mask,
        );
    }
}

impl Renderer {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn plot(
        &self,
        target: &mut Pixmap,
        rect: Rect,
        clip: Rect,
        chart: &ChartModel,
        rtl: bool,
        theme: &RenderTheme,
        zoom: f32,
        scale: f32,
        mask: Option<&Mask>,
    ) {
        let label = |target: &mut Pixmap, r: Rect, text: &str| {
            self.shaper.draw_text(
                target,
                r,
                r,
                clip,
                text,
                None,
                &TextStyleSpec {
                    font_family: "Carlito".into(),
                    font_size_pt: 9. * zoom,
                    bold: false,
                    italic: false,
                    rtl: jadawel_core::text::is_rtl_text(text),
                },
                theme.ink,
                HorizontalAlign::Center,
                VerticalAlign::Center,
                false,
                false,
                false,
                0,
                scale,
            );
        };
        let Some(first) = chart.series.first() else {
            return;
        };
        let x = rect.x + 12. * zoom;
        let y = rect.y + 36. * zoom;
        let width = (rect.w - 24. * zoom).max(1.);
        let height = (rect.h - 48. * zoom).max(1.);
        let first_values = &first.cached_values;
        if chart.kind == ChartKind::Pie {
            let sum: f64 = first_values.iter().map(|n| n.abs()).sum();
            if sum <= 0. || !sum.is_finite() {
                return;
            }
            let radius = height.min(width * 0.58) * 0.47;
            let cx = x + width * if rtl { 0.69 } else { 0.31 };
            let cy = y + height * 0.5;
            let mut angle = -std::f32::consts::FRAC_PI_2;
            for (i, v) in first_values.iter().enumerate() {
                let sweep = (v.abs() / sum) as f32 * std::f32::consts::TAU;
                let steps = (sweep * radius * 0.5).ceil().clamp(2., 512.) as usize;
                let mut path = PathBuilder::new();
                path.move_to(cx, cy);
                for step in 0..=steps {
                    let a = angle + sweep * (step as f32 / steps as f32);
                    path.line_to(cx + a.cos() * radius, cy + a.sin() * radius);
                }
                let color = PALETTE[i % PALETTE.len()];
                polygon(target, path, color, scale, mask);
                angle += sweep;
                let top = y + 20. * zoom * i as f32;
                if top + 20. * zoom <= y + height {
                    let left = if rtl { x } else { x + width * 0.62 };
                    fill_rect(
                        target,
                        Rect::new(
                            left + if rtl { width * 0.36 } else { 0. },
                            top + 6. * zoom,
                            8. * zoom,
                            8. * zoom,
                        ),
                        color,
                        scale,
                        mask,
                    );
                    let category = first
                        .cached_categories
                        .get(i)
                        .map(String::as_str)
                        .unwrap_or("");
                    label(
                        target,
                        Rect::new(
                            left + if rtl { 0. } else { 10. * zoom },
                            top,
                            width * 0.35,
                            20. * zoom,
                        ),
                        &format!("{category}  {:.0}%", v.abs() / sum * 100.),
                    );
                }
            }
            return;
        }
        let n = chart
            .series
            .iter()
            .map(|s| s.cached_values.len())
            .max()
            .unwrap_or_default();
        if n == 0 {
            return;
        }
        let (lo, hi) = chart
            .series
            .iter()
            .flat_map(|s| &s.cached_values)
            .fold((0_f64, 0_f64), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        let span = (hi - lo).max(f64::EPSILON);
        let h = (height
            - 22. * zoom
            - if chart.series.len() > 1 {
                22. * zoom
            } else {
                0.
            })
        .max(1.);
        let gutter = (58. * zoom).min(width * 0.25);
        let left = x + if rtl { 0. } else { gutter };
        let plot = width - gutter;
        let slot = plot / n as f32;
        let pos = |idx: usize| left + slot * ((if rtl { n - 1 - idx } else { idx }) as f32 + 0.5);
        let level = |v: f64| y + h * ((hi - v) / span) as f32;
        let zero = level(0.);
        for i in 0..=4 {
            let v = hi - (hi - lo) * i as f64 / 4.;
            let row = y + h * i as f32 / 4.;
            stroke_line(
                target,
                left,
                row,
                left + plot,
                row,
                1.,
                theme.gridline,
                false,
                scale,
                mask,
            );
            label(
                target,
                Rect::new(
                    if rtl { x + plot } else { x },
                    row - 9. * zoom,
                    gutter,
                    18. * zoom,
                ),
                &format!("{v:.1}"),
            );
        }
        let step = ((54. * zoom / slot).ceil() as usize).max(1);
        for i in (0..n).step_by(step) {
            let text = first
                .cached_categories
                .get(i)
                .cloned()
                .unwrap_or_else(|| (i + 1).to_string());
            let w = (slot * step as f32).min(plot);
            label(
                target,
                Rect::new(
                    (pos(i) - w / 2.).clamp(left, (left + plot - w).max(left)),
                    y + h + 1.,
                    w,
                    20. * zoom,
                ),
                &text,
            );
        }
        for (j, s) in chart.series.iter().enumerate() {
            let color = PALETTE[j % PALETTE.len()];
            let values = &s.cached_values;
            if values.is_empty() {
                continue;
            }
            if chart.series.len() > 1 {
                let w = width / chart.series.len() as f32;
                let start = x + w * (if rtl { chart.series.len() - 1 - j } else { j }) as f32;
                fill_rect(
                    target,
                    Rect::new(start, y + height - 14. * zoom, 8. * zoom, 8. * zoom),
                    color,
                    scale,
                    mask,
                );
                label(
                    target,
                    Rect::new(
                        start + 9. * zoom,
                        y + height - 20. * zoom,
                        (w - 9. * zoom).max(1.),
                        20. * zoom,
                    ),
                    s.name.as_deref().unwrap_or(""),
                );
            }
            if chart.kind == ChartKind::Area {
                let mut path = PathBuilder::new();
                path.move_to(pos(0), zero);
                for (i, &v) in values.iter().enumerate() {
                    path.line_to(pos(i), level(v));
                }
                path.line_to(pos(values.len() - 1), zero);
                polygon(
                    target,
                    path,
                    Color::rgba(color.r, color.g, color.b, 96),
                    scale,
                    mask,
                );
            }
            for (i, &v) in values.iter().enumerate() {
                let px = pos(i);
                let py = level(v);
                if chart.kind == ChartKind::Column {
                    let bar = slot * 0.72 / chart.series.len() as f32;
                    fill_rect(
                        target,
                        Rect::new(
                            px - slot * 0.36 + bar * j as f32,
                            py.min(zero),
                            bar,
                            (zero - py).abs(),
                        ),
                        color,
                        scale,
                        mask,
                    );
                } else {
                    if i > 0 {
                        stroke_line(
                            target,
                            pos(i - 1),
                            level(values[i - 1]),
                            px,
                            py,
                            2. * zoom,
                            color,
                            false,
                            scale,
                            mask,
                        );
                    }
                    if slot > 6. * zoom {
                        fill_rect(
                            target,
                            Rect::new(px - 2. * zoom, py - 2. * zoom, 4. * zoom, 4. * zoom),
                            color,
                            scale,
                            mask,
                        );
                    }
                }
            }
        }
    }
}

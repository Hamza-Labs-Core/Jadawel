// SPDX-License-Identifier: MPL-2.0
use super::*;
use jadawel_core::{chart::series_color, model::CellValue, numfmt, text::TextMeasurer};
use tiny_skia::{GradientStop, LinearGradient, Point, SpreadMode};

fn rounded(rect: Rect, radius: f32, top: bool, bottom: bool) -> Option<tiny_skia::Path> {
    let Rect { x, y, w, h } = rect;
    if w <= 0. || h <= 0. {
        return None;
    }
    let r = radius.min(w * 0.5).min(h * 0.5);
    let t = if top { r } else { 0. };
    let b = if bottom { r } else { 0. };
    let mut p = PathBuilder::new();
    p.move_to(x, y + t);
    p.quad_to(x, y, x + t, y);
    p.line_to(x + w - t, y);
    p.quad_to(x + w, y, x + w, y + t);
    p.line_to(x + w, y + h - b);
    p.quad_to(x + w, y + h, x + w - b, y + h);
    p.line_to(x + b, y + h);
    p.quad_to(x, y + h, x, y + h - b);
    p.close();
    p.finish()
}

fn percentages(values: &[f64]) -> Vec<usize> {
    let sum: f64 = values.iter().map(|v| v.abs()).sum();
    let mut labels = vec![0; values.len()];
    if sum <= 0. || !sum.is_finite() {
        return labels;
    }
    let mut fractions = Vec::new();
    for (i, v) in values.iter().enumerate() {
        let exact = v.abs() / sum * 100.;
        labels[i] = exact.floor() as usize;
        fractions.push((i, exact.fract()));
    }
    fractions.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (i, _) in fractions
        .into_iter()
        .take(100usize.saturating_sub(labels.iter().sum()))
    {
        labels[i] += 1;
    }
    labels
}

// Only generated ticks can acquire cancellation noise. The data labels
// and hints must preserve even a tiny value on a very large scale.
fn axis_tick(low: f64, step: f64, index: usize) -> f64 {
    let raw = low + step * index as f64;
    if (raw / step).abs() <= 16. * f64::EPSILON {
        return 0.;
    }
    // Steps are decimal multiples of 1, 2, 2.5 or 5. Round the tick to
    // Excel's 15 significant digits without scaling tiny values to zero.
    jadawel_core::decimal::to_15_digits(raw)
}

fn formatted(value: f64, code: Option<&str>, date_1904: bool, signs: Signs) -> String {
    let fallback = if value != 0. && !(1e-6..1e12).contains(&value.abs()) {
        "0.######E+00"
    } else if value.fract() == 0. {
        "#,##0"
    } else {
        "#,##0.######"
    };
    numfmt::format_value_with(
        &CellValue::Number(value),
        Some(code.unwrap_or(fallback)),
        date_1904,
        signs,
    )
    .text
}

struct Plot<'a> {
    target: &'a mut Pixmap,
    renderer: &'a Renderer,
    clip: Rect,
    theme: &'a RenderTheme,
    rtl: bool,
    mask: Option<&'a Mask>,
    scale: f32,
    z: f32,
    muted: Color,
    colors: &'a [Option<Color>],
}
impl Plot<'_> {
    fn color(&self, index: usize, pie: bool) -> Color {
        self.colors
            .get(index)
            .copied()
            .flatten()
            .unwrap_or_else(|| {
                if pie {
                    jadawel_core::chart::pie_screen_color(index, self.theme.dark)
                } else {
                    series_color(index, false)
                }
            })
    }
    fn path(&mut self, path: Option<tiny_skia::Path>, color: Color, width: f32) {
        let Some(path) = path else { return };
        let mut paint = Paint::default();
        paint.set_color(to_skia(color));
        let transform = Transform::from_scale(self.scale, self.scale);
        if width > 0. {
            let stroke = Stroke {
                width: width * self.z,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            self.target
                .stroke_path(&path, &paint, &stroke, transform, self.mask);
        } else {
            self.target
                .fill_path(&path, &paint, FillRule::Winding, transform, self.mask);
        }
    }
    fn dot(&mut self, x: f32, y: f32, r: f32, color: Color) {
        self.path(PathBuilder::from_circle(x, y, r * self.z), color, 0.);
    }
    fn text(&mut self, rect: Rect, text: &str, size: f32, bold: bool, align: HorizontalAlign) {
        if rect.w < 8. * self.z || text.is_empty() {
            return;
        }
        let style = TextStyleSpec {
            font_family: "Alexandria".into(),
            font_size_pt: size * self.z,
            bold,
            italic: false,
            rtl: jadawel_core::text::is_rtl_text(text),
        };
        let width = |t: &str| self.renderer.shaper.measure(t, &style, None).width;
        let mut shown: String = text.chars().take(160).collect();
        if width(&shown) > rect.w - 3. * self.z || shown.len() < text.len() {
            let mut low = 0;
            let mut high = shown.chars().count();
            while low < high {
                let n = (low + high).div_ceil(2);
                let mut candidate: String = shown.chars().take(n).collect();
                candidate.push('…');
                if width(&candidate) <= rect.w - 3. * self.z {
                    low = n;
                } else {
                    high = n - 1;
                }
            }
            shown = shown.chars().take(low).collect();
            shown.push('…');
        }
        self.renderer.shaper.draw_text(
            self.target,
            rect,
            rect,
            self.clip,
            &shown,
            None,
            &style,
            if bold { self.theme.ink } else { self.muted },
            align,
            VerticalAlign::Center,
            false,
            false,
            false,
            0,
            self.scale,
        );
    }
    fn start(&self) -> HorizontalAlign {
        if self.rtl {
            HorizontalAlign::Right
        } else {
            HorizontalAlign::Left
        }
    }
    fn legend(&mut self, r: Rect, text: &str, color: Color) {
        let z = self.z;
        self.dot(
            if self.rtl {
                r.x + r.w - 5. * z
            } else {
                r.x + 5. * z
            },
            r.y + r.h / 2.,
            4.4,
            color,
        );
        self.text(
            Rect::new(
                r.x + if self.rtl { 0. } else { 15. * z },
                r.y,
                r.w - 15. * z,
                r.h,
            ),
            text,
            9.,
            false,
            self.start(),
        );
    }
    fn pie(&mut self, rect: Rect, chart: &ChartModel) {
        let Some(series) = chart.series.first() else {
            return;
        };
        let values = &series.cached_values;
        let z = self.z;
        let n = values.len();
        let rows = ((rect.h / (22. * z)).floor() as usize).max(1);
        let visible = n.min(rows);
        let legend_w = (175. * z).min(rect.w * 0.45);
        let (cx, cy, radius, lx) = pie_layout(rect, z, self.rtl);
        if radius < 5. * z {
            return;
        }
        let total: f64 = values.iter().map(|n| n.abs()).sum();
        let pct = percentages(values);
        let mut angle = -std::f32::consts::FRAC_PI_2;
        if total <= 0. {
            self.dot(cx, cy, radius / z, self.theme.gridline);
        }
        for (i, &v) in values.iter().enumerate() {
            let color = self.color(i, true);
            if total > 0. && v != 0. {
                let sweep = (v.abs() / total) as f32 * std::f32::consts::TAU;
                let steps = (sweep * radius * 0.65).ceil().clamp(2., 1024.) as usize;
                let mut path = PathBuilder::new();
                path.move_to(cx, cy);
                for step in 0..=steps {
                    let a = angle + sweep * (step as f32 / steps as f32);
                    path.line_to(cx + a.cos() * radius, cy + a.sin() * radius);
                }
                path.close();
                let path = path.finish();
                self.path(path.clone(), color, 0.);
                self.path(
                    path,
                    if self.theme.dark {
                        Color::rgb(187, 203, 209)
                    } else {
                        self.theme.paper
                    },
                    if self.theme.dark { 1.0 } else { 1.6 },
                );
                if n > 12 && sweep * radius > 24. * z {
                    let mid = angle + sweep / 2.;
                    let tx = cx + 0.76 * radius * mid.cos();
                    let ty = cy + 0.76 * radius * mid.sin();
                    self.dot(tx, ty, 10., self.theme.paper);
                    self.text(
                        Rect::new(tx - 10. * z, ty - 10. * z, 20. * z, 20. * z),
                        &(i + 1).to_string(),
                        7.,
                        true,
                        HorizontalAlign::Center,
                    );
                }
                angle += sweep;
            }
            if i < visible {
                let y = cy + (i as f32 - visible as f32 * 0.5) * 22. * z;
                if i + 1 == visible && n > visible {
                    self.text(
                        Rect::new(lx, y, legend_w, 22. * z),
                        &format!("+{}", n - i),
                        9.,
                        false,
                        self.start(),
                    );
                } else {
                    let label = series
                        .cached_categories
                        .get(i)
                        .cloned()
                        .unwrap_or_else(|| (i + 1).to_string());
                    let label = if n > 12 {
                        format!("{}  {label}", i + 1)
                    } else {
                        label
                    };
                    let offset = if self.rtl { 44. * z } else { 0. };
                    self.legend(
                        Rect::new(lx + offset, y, legend_w - 44. * z, 22. * z),
                        &label,
                        color,
                    );
                    self.text(
                        Rect::new(
                            lx + if self.rtl { 0. } else { legend_w - 42. * z },
                            y,
                            42. * z,
                            22. * z,
                        ),
                        &format!("{}%", pct[i]),
                        9.,
                        false,
                        if self.rtl {
                            HorizontalAlign::Left
                        } else {
                            HorizontalAlign::Right
                        },
                    );
                }
            }
        }
    }
    fn cartesian(
        &mut self,
        rect: Rect,
        chart: &ChartModel,
        fmt: Option<&str>,
        date_1904: bool,
        signs: Signs,
    ) {
        let n = chart
            .series
            .iter()
            .map(|s| s.cached_values.len())
            .max()
            .unwrap_or(0);
        if n == 0 {
            return;
        }
        let z = self.z;
        let count = chart.series.len();
        let legend_cols = ((rect.w / (110. * z)) as usize).max(1).min(count);
        let legend_rows = if count > 1 {
            count.div_ceil(legend_cols)
        } else {
            0
        };
        let legend_h = legend_rows as f32 * 22. * z;
        let h = rect.h - legend_h - 30. * z;
        if h < 25. * z {
            return;
        }
        let (low, step, intervals) = chart.axis();
        let high = low + step * intervals as f64;
        let labels: Vec<_> = (0..=intervals)
            .map(|i| formatted(axis_tick(low, step, i), fmt, date_1904, signs))
            .collect();
        let max_chars = labels.iter().map(|s| s.chars().count()).max().unwrap_or(1);
        let gutter = ((max_chars as f32 * 8. + 16.) * z).min(rect.w * 0.35);
        let left = rect.x + if self.rtl { 0. } else { gutter };
        let width = rect.w - gutter;
        let top = rect.y;
        let slot = width / n as f32;
        let rtl = self.rtl;
        let pos = |i: usize| left + slot * ((if rtl { n - i - 1 } else { i }) as f32 + 0.5);
        let level = |v: f64| top + h * ((high - v) / (high - low)) as f32;
        let zero = level(0.);
        if chart.kind == ChartKind::Area && n > 1 {
            // Each interval is split at crossings. Within a sub-interval,
            // fill the visible bands between successive lines.
            // Blend against the paper, never another series' fill.
            let mut paths = vec![PathBuilder::new(); count];
            let at = ((zero - top) / h).clamp(0., 1.);
            for i in 1..n {
                let segments: Vec<_> = chart
                    .series
                    .iter()
                    .enumerate()
                    .filter_map(|(j, s)| {
                        if s.missing.contains(&i) || s.missing.contains(&(i - 1)) {
                            return None;
                        }
                        let v = &s.cached_values;
                        Some((j, *v.get(i - 1)?, *v.get(i)?))
                    })
                    .take(32)
                    .collect();
                let mut splits = vec![0., 1.];
                for (k, &(_, a, b)) in segments.iter().enumerate() {
                    for &(_, c, d) in segments[..k].iter().chain(std::iter::once(&(0, 0., 0.))) {
                        let t = (a - c) / ((a - c) - (b - d));
                        if t > 0. && t < 1. {
                            splits.push(t);
                        }
                    }
                }
                splits.sort_by(f64::total_cmp);
                splits.dedup();
                for pair in splits.windows(2) {
                    let x = |t: f64| pos(i - 1) + (pos(i) - pos(i - 1)) * t as f32;
                    let mid = (pair[0] + pair[1]) * 0.5;
                    let mut ordered = segments.clone();
                    ordered.sort_by(|(_, a, b), (_, c, d)| {
                        (a + (b - a) * mid).total_cmp(&(c + (d - c) * mid))
                    });
                    // Assign each visible band only to the nearer series boundary.
                    for (k, &(j, a, b)) in ordered.iter().enumerate() {
                        let v = |a: f64, b: f64, t: f64| a + (b - a) * t;
                        let positive = v(a, b, mid) >= 0.;
                        let next = if positive {
                            k.checked_sub(1)
                        } else {
                            Some(k + 1)
                        };
                        let (_, c, d) = next
                            .and_then(|k| ordered.get(k))
                            .copied()
                            .filter(|&(_, c, d)| (v(c, d, mid) >= 0.) == positive)
                            .unwrap_or((0, 0., 0.));
                        let path = &mut paths[j];
                        path.move_to(x(pair[0]), level(v(a, b, pair[0])));
                        path.line_to(x(pair[1]), level(v(a, b, pair[1])));
                        path.line_to(x(pair[1]), level(v(c, d, pair[1])));
                        path.line_to(x(pair[0]), level(v(c, d, pair[0])));
                        path.close();
                    }
                }
            }
            for (j, path) in paths.into_iter().enumerate() {
                let color = self.color(j, false);
                let tint = |a| to_skia(Color::rgba(color.r, color.g, color.b, a));
                let mut stops = Vec::new();
                if at > 0. {
                    stops.push(GradientStop::new(0., tint(184)));
                }
                stops.push(GradientStop::new(at, tint(26)));
                if at < 1. {
                    stops.push(GradientStop::new(1., tint(184)));
                }
                if let (Some(path), Some(shader)) = (
                    path.finish(),
                    LinearGradient::new(
                        Point::from_xy(left, top),
                        Point::from_xy(left, top + h),
                        stops,
                        SpreadMode::Pad,
                        Transform::identity(),
                    ),
                ) {
                    let paint = Paint {
                        shader,
                        ..Default::default()
                    };
                    self.target.fill_path(
                        &path,
                        &paint,
                        FillRule::Winding,
                        Transform::from_scale(self.scale, self.scale),
                        self.mask,
                    );
                }
            }
        }
        for (i, label) in labels.iter().enumerate() {
            let value = axis_tick(low, step, i);
            let row = level(value);
            if h / (intervals as f32) < 19. * z && i % 2 != 0 {
                continue;
            }
            if value != 0. {
                stroke_line(
                    self.target,
                    left,
                    row,
                    left + width,
                    row,
                    0.7 * z,
                    self.theme.gridline,
                    false,
                    self.scale,
                    self.mask,
                );
            }
            let x = if self.rtl {
                left + width + 7. * z
            } else {
                rect.x
            };
            self.text(
                Rect::new(x, row - 10. * z, gutter - 7. * z, 20. * z),
                label,
                8.5,
                false,
                if self.rtl {
                    HorizontalAlign::Left
                } else {
                    HorizontalAlign::Right
                },
            );
        }
        stroke_line(
            self.target,
            left,
            zero,
            left + width,
            zero,
            1.15 * z,
            self.theme.header_border,
            false,
            self.scale,
            self.mask,
        );
        let categories = &chart.series[0].cached_categories;
        let long = categories.iter().any(|s| s.chars().count() > 14);
        let target = if long { 210. } else { 42. };
        let stride = if long {
            n.div_ceil(((width / (196. * z)).floor() as usize).max(1))
        } else {
            ((target * z / slot).ceil() as usize).clamp(1, n)
        };
        let skip = if long { stride / 2 } else { 0 };
        for i in (skip..n).step_by(stride) {
            let value = categories
                .get(i)
                .cloned()
                .unwrap_or_else(|| (i + 1).to_string());
            let center = pos(i);
            let w = (slot * stride as f32)
                .min(2. * (center - left))
                .min(2. * (left + width - center));
            let start = center - w * 0.5;
            self.text(
                Rect::new(start, top + h + 4. * z, w - z, 22. * z),
                &value,
                8.5,
                false,
                HorizontalAlign::Center,
            );
        }
        for (j, s) in chart.series.iter().enumerate() {
            let color = self.color(j, false);
            if count > 1 {
                let w = rect.w / legend_cols as f32;
                let column = if self.rtl {
                    legend_cols - 1 - j % legend_cols
                } else {
                    j % legend_cols
                };
                self.legend(
                    Rect::new(
                        rect.x + w * column as f32,
                        top + h + 30. * z + (j / legend_cols) as f32 * 22. * z,
                        w - 6. * z,
                        22. * z,
                    ),
                    s.name.as_deref().unwrap_or(""),
                    color,
                );
            }
            let values = &s.cached_values;
            if values.is_empty() {
                continue;
            }
            if chart.kind == ChartKind::Column {
                let bar = slot * 0.60 / count as f32;
                for (i, &value) in values.iter().enumerate() {
                    if s.missing.contains(&i) {
                        continue;
                    }
                    let y = level(value);
                    let x = pos(i) - slot * 0.30 + bar * j as f32;
                    let r = Rect::new(x, y.min(zero), bar * 0.97, (zero - y).abs());
                    self.path(rounded(r, 3. * z, value >= 0., value < 0.), color, 0.);
                    if n * count <= 6 && bar > 32. * z {
                        let text = formatted(value, fmt, date_1904, signs);
                        let ty = if value < 0. { y + z } else { y - 22. * z };
                        self.text(
                            Rect::new(x - bar * 0.2, ty, bar * 1.4, 20. * z),
                            &text,
                            8.5,
                            true,
                            HorizontalAlign::Center,
                        );
                    }
                }
                continue;
            }
            let mut line = PathBuilder::new();
            let mut connected = false;
            for (i, &v) in values.iter().enumerate() {
                if s.missing.contains(&i) {
                    if s.blanks != jadawel_core::model::ChartBlanks::Span {
                        connected = false;
                    }
                    continue;
                }
                if connected {
                    line.line_to(pos(i), level(v));
                } else {
                    line.move_to(pos(i), level(v));
                }
                connected = true;
            }
            self.path(line.finish(), color, 2.3);
            if slot >= 16. * z {
                for (i, &value) in values.iter().enumerate() {
                    if s.missing.contains(&i) {
                        continue;
                    }
                    self.dot(pos(i), level(value), 4.1, self.theme.paper);
                    self.dot(pos(i), level(value), 3., color);
                }
            }
        }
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
        fmt: Option<&str>,
        date_1904: bool,
        signs: Signs,
        colors: &[Option<Color>],
        theme: &RenderTheme,
        z: f32,
        scale: f32,
        mask: Option<&Mask>,
    ) {
        let muted = if theme.dark {
            Color::rgb(188, 200, 211)
        } else {
            Color::rgb(75, 92, 107)
        };
        let mut p = Plot {
            target,
            renderer: self,
            clip,
            theme,
            rtl,
            mask,
            scale,
            z,
            muted,
            colors,
        };
        let card = Rect::new(rect.x + z, rect.y + z, rect.w - 2. * z, rect.h - 2. * z);
        p.path(rounded(card, 8. * z, true, true), theme.paper, 0.);
        p.path(rounded(card, 8. * z, true, true), theme.header_border, 0.9);
        let title = chart.title.as_deref().unwrap_or_else(|| chart.kind.label());
        p.text(
            Rect::new(
                rect.x + 18. * z,
                rect.y + 10. * z,
                rect.w - 36. * z,
                28. * z,
            ),
            title,
            12.,
            true,
            p.start(),
        );
        let body = Rect::new(
            rect.x + 18. * z,
            rect.y + 54. * z,
            rect.w - 36. * z,
            rect.h - 68. * z,
        );
        if body.w < 40. * z || body.h < 40. * z {
            return;
        }
        if chart.series.iter().any(|s| s.too_large) {
            p.text(
                body,
                if p.rtl {
                    "المخطط كبير جدًا للعرض"
                } else {
                    "Chart too large to display"
                },
                10.,
                true,
                HorizontalAlign::Center,
            );
        } else if chart.kind == ChartKind::Pie {
            p.pie(body, chart);
        } else {
            p.cartesian(body, chart, fmt, date_1904, signs);
        }
    }
}
#[test]
fn rounded_percentages_add_to_a_whole() {
    assert_eq!(percentages(&[34., 12., 19.]), [52, 19, 29]);
    assert_eq!(percentages(&[0., 0.]), [0, 0]);
}

pub struct CategoryHint {
    bounds: Rect,
    sector: Option<(f32, f32)>,
    pub text: String,
}
impl CategoryHint {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        let r = self.bounds;
        if x < r.x || y < r.y || x >= r.right() || y >= r.bottom() {
            return false;
        }
        if let Some((start, end)) = self.sector {
            let dx = x - r.x - r.w * 0.5;
            let dy = y - r.y - r.h * 0.5;
            let angle = dx.atan2(-dy).rem_euclid(std::f32::consts::TAU);
            dx.hypot(dy) <= r.w * 0.5 && angle >= start && angle < end
        } else {
            true
        }
    }
}

/// Hover coordinates in the same logical units as the sheet's display list.
pub fn category_hints(dl: &DisplayList) -> Vec<CategoryHint> {
    let z = dl.zoom;
    let mut hints = Vec::new();
    for command in &dl.commands {
        let DisplayCommand::DrawChartPlaceholder {
            rect,
            chart,
            rtl,
            number_format,
            date_1904,
            signs,
            ..
        } = command
        else {
            continue;
        };
        let Some(first) = chart.series.first() else {
            continue;
        };
        let n = first.cached_categories.len();
        if chart.kind == ChartKind::Pie {
            let body = Rect::new(
                rect.x + 18. * z,
                rect.y + 54. * z,
                rect.w - 36. * z,
                rect.h - 68. * z,
            );
            let (cx, cy, radius, _) = pie_layout(body, z, *rtl);
            let total: f64 = first.cached_values.iter().map(|n| n.abs()).sum();
            if total > 0. {
                let mut angle = 0.;
                for (i, value) in first.cached_values.iter().enumerate() {
                    let end = angle + (value.abs() / total) as f32 * std::f32::consts::TAU;
                    let name = first
                        .cached_categories
                        .get(i)
                        .map(String::as_str)
                        .unwrap_or_default();
                    hints.push(CategoryHint {
                        bounds: Rect::new(cx - radius, cy - radius, 2. * radius, 2. * radius),
                        sector: Some((angle, end)),
                        text: format!(
                            "{} · {name} · {}",
                            i + 1,
                            formatted(*value, number_format.as_deref(), *date_1904, *signs)
                        ),
                    });
                    angle = end;
                }
            }
            continue;
        }
        if n == 0 {
            continue;
        }
        let (low, step, intervals) = chart.axis();
        let max_chars = (0..=intervals)
            .map(|i| {
                formatted(
                    axis_tick(low, step, i),
                    number_format.as_deref(),
                    *date_1904,
                    *signs,
                )
                .chars()
                .count()
            })
            .max()
            .unwrap_or(1);
        let inner = rect.w - 36. * z;
        let gutter = ((max_chars as f32 * 8. + 16.) * z).min(inner * 0.35);
        let left = rect.x + 18. * z + if *rtl { 0. } else { gutter };
        let width = (inner - gutter) / n as f32;
        for (i, name) in first.cached_categories.iter().enumerate() {
            let x = left + width * (if *rtl { n - i - 1 } else { i }) as f32;
            hints.push(CategoryHint {
                bounds: Rect::new(x, rect.y + 48. * z, width, rect.h - 60. * z),
                sector: None,
                text: name.clone(),
            });
        }
    }
    hints
}

fn pie_layout(rect: Rect, z: f32, rtl: bool) -> (f32, f32, f32, f32) {
    let legend_w = (175. * z).min(rect.w * 0.45);
    let gap = 22. * z;
    let radius = rect.h.min(rect.w - legend_w - gap) * 0.48;
    let x = rect.x + (rect.w - 2. * radius - legend_w - gap) * 0.5;
    let cx = x + radius + if rtl { legend_w + gap } else { 0. };
    let cy = rect.y + rect.h / 2.;
    let lx = if rtl { x } else { x + 2. * radius + gap };
    (cx, cy, radius, lx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_round_halves_like_the_cells() {
        for (value, code, expected) in [
            (1240.5, Some("0"), "1241"),
            (1.005, Some("0.00"), "1.01"),
            (0.125, Some("0%"), "13%"),
            (0.000_000_5, None, "5E-07"),
            (1.000_000_5, None, "1.000001"),
        ] {
            assert_eq!(formatted(value, code, false, Signs::default()), expected);
        }
    }

    #[test]
    fn scientific_values_survive_any_axis_scale() {
        for (value, expected) in [
            (1e-13, "1.00E-13"),
            (2e-13, "2.00E-13"),
            (3e-13, "3.00E-13"),
            (8e120, "8.00E+120"),
            (-1e-75, "-1.00E-75"),
        ] {
            assert_eq!(
                formatted(value, Some("0.00E+00"), false, Signs::default()),
                expected
            );
            assert_ne!(formatted(value, None, false, Signs::default()), "0");
        }
        assert_eq!(axis_tick(0., 0.1, 3), 0.3);
        assert_eq!(axis_tick(-0.3, 0.1, 3), 0.);
        assert_eq!(axis_tick(0., 1e-13, 3), 3e-13);
        assert_eq!(axis_tick(-3e120, 1e120, 3), 0.);
        assert_eq!(axis_tick(-3e120, 1e120, 4), 1e120);
    }
}

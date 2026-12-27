// SPDX-License-Identifier: MPL-2.0
use super::*;
#[path = "chart_geometry.rs"]
mod geometry;
use jadawel_core::{
    chart::{series_color, Scale},
    chart_look::LegendPlace,
    model::CellValue,
    numfmt,
    text::TextMeasurer,
};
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

/// Fills with colours that change downwards between two heights.
fn fade(
    target: &mut Target<'_>,
    path: &tiny_skia::Path,
    left: f32,
    (top, bottom): (f32, f32),
    stops: &[(f32, Color)],
    scale: f32,
) {
    let (pixmap, mask) = match target {
        Target::Pixels(pixmap, mask) => (pixmap, *mask),
        Target::Page(page) => return page.fade(path, top, bottom, stops),
    };
    let stops = stops
        .iter()
        .map(|&(at, color)| GradientStop::new(at, to_skia(color)));
    if let Some(shader) = LinearGradient::new(
        Point::from_xy(left, top),
        Point::from_xy(left, bottom),
        stops.collect(),
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let paint = Paint {
            shader,
            ..Default::default()
        };
        let to_pixels = Transform::from_scale(scale, scale);
        pixmap.fill_path(path, &paint, FillRule::Winding, to_pixels, mask);
    }
}

/// The names of the series or slices, in rows of the same height.
struct Legend {
    area: Rect,
    columns: usize,
    rows: usize,
}

const LEGEND_ROW: f32 = 22.;

impl Legend {
    /// Cut it off one side of `rest`.
    fn cut(rest: &mut Rect, chart: &ChartModel, z: f32, rtl: bool) -> Option<Self> {
        let pie = matches!(chart.kind, ChartKind::Pie | ChartKind::Doughnut);
        let count = match pie {
            true => chart.series.first()?.cached_values.len(),
            false => chart.series.len(),
        };
        let place = match (chart.look.legend, rtl) {
            (LegendPlace::Auto, _) if !pie && count < 2 => LegendPlace::Hidden,
            (LegendPlace::Auto, _) if !pie => LegendPlace::Bottom,
            (LegendPlace::Auto, true) => LegendPlace::Left,
            (LegendPlace::Auto, false) => LegendPlace::Right,
            (place, _) => place,
        };
        if place == LegendPlace::Hidden || count == 0 {
            return None;
        }
        let row = LEGEND_ROW * z;
        if matches!(place, LegendPlace::Top | LegendPlace::Bottom) {
            let least = if pie { 150. } else { 110. };
            let columns = ((rest.w / (least * z)) as usize).max(1).min(count);
            let most = ((rest.h * 0.4 / row) as usize).max(1);
            let rows = count.div_ceil(columns).min(most);
            let h = rows as f32 * row;
            let mut area = Rect::new(rest.x, rest.y, rest.w, h);
            rest.h -= h;
            if place == LegendPlace::Top {
                // The labels of the highest points need some room below it.
                let gap = 12. * z;
                rest.y += h + gap;
                rest.h -= gap;
            } else {
                area.y = rest.y + rest.h;
            }
            return Some(Self {
                area,
                columns,
                rows,
            });
        }
        let (w, gap) = match pie {
            true => ((175. * z).min(rest.w * 0.45), 22. * z),
            false => ((130. * z).min(rest.w * 0.3), 12. * z),
        };
        let rows = count.min(((rest.h / row).floor() as usize).max(1));
        let h = rows as f32 * row;
        let mut area = Rect::new(rest.x, rest.y + (rest.h - h) * 0.5, w, h);
        rest.w -= w + gap;
        if place == LegendPlace::Left {
            rest.x += w + gap;
        } else {
            area.x = rest.x + rest.w + gap;
        }
        Some(Self {
            area,
            columns: 1,
            rows,
        })
    }

    fn cell(&self, index: usize, rtl: bool) -> Rect {
        let Rect { x, y, w, h } = self.area;
        let (w, h) = (w / self.columns as f32, h / self.rows as f32);
        let column = index % self.columns;
        let column = if rtl {
            self.columns - 1 - column
        } else {
            column
        };
        let gap = if self.columns > 1 { w * 0.04 } else { 0. };
        let row = index / self.columns;
        Rect::new(x + w * column as f32, y + h * row as f32, w - gap, h)
    }
}

/// Where the parts of a chart with axes are.
struct Room {
    plot: Rect,
    /// The numbers beside the plot.
    gutter: f32,
    legend: Option<Legend>,
    across_title: Option<Rect>,
    up_title: Option<Rect>,
    has_categories: bool,
}

/// The least height of a plot that says something.
const LEAST_PLOT: f32 = 25.;
const AXIS_TITLE: f32 = 22.;

impl Room {
    /// `gutter` is the width that the numbers need, and `at_right` the side they are on.
    fn new(
        body: Rect,
        chart: &ChartModel,
        gutter: f32,
        (at_right, rtl): (bool, bool),
        z: f32,
    ) -> Option<Self> {
        // When it gets tight, the plot stays and the rest goes.
        (0..4).find_map(|less| {
            let mut rest = body;
            let legend = match less < 2 {
                true => Legend::cut(&mut rest, chart, z, rtl),
                false => None,
            };
            let look = &chart.look;
            let is_shown = |title: &Option<String>| title.is_some() && less < 1;
            let across_title = is_shown(&look.across.title).then(|| {
                rest.h -= AXIS_TITLE * z;
                Rect::new(rest.x, rest.y + rest.h, rest.w, AXIS_TITLE * z)
            });
            let has_categories = !look.across.is_hidden && less < 3;
            rest.h -= if has_categories { 30. * z } else { 8. * z };
            let up_title = is_shown(&look.up.title).then(|| {
                let w = AXIS_TITLE * z;
                let x = if at_right {
                    rest.x + rest.w - w
                } else {
                    rest.x
                };
                let area = Rect::new(x, rest.y, w, rest.h);
                rest.w -= w;
                rest.x += if at_right { 0. } else { w };
                area
            });
            let gutter = match look.up.is_hidden {
                true => 0.,
                false => gutter.min(rest.w * 0.35),
            };
            rest.w -= gutter;
            rest.x += if at_right { 0. } else { gutter };
            (rest.h >= LEAST_PLOT * z).then_some(Self {
                plot: rest,
                gutter,
                legend,
                across_title: across_title.map(|r| Rect::new(rest.x, r.y, rest.w, r.h)),
                up_title,
                has_categories,
            })
        })
    }
}

/// The text of a title, or `None` for a chart without one.
pub(crate) fn title_of(chart: &ChartModel) -> Option<&str> {
    match &chart.title {
        Some(title) => Some(title),
        None => (!chart.look.has_no_title).then(|| chart.kind.label()),
    }
}

/// The part of a chart below its title.
fn body(rect: Rect, chart: &ChartModel, z: f32) -> Rect {
    let top = if title_of(chart).is_some() { 54. } else { 28. };
    Rect::new(
        rect.x + 18. * z,
        rect.y + top * z,
        rect.w - 36. * z,
        rect.h - (top + 14.) * z,
    )
}

fn is_from_right(chart: &ChartModel, rtl: bool) -> bool {
    chart.look.from_right.unwrap_or(rtl)
}

/// The numbers on the axis of the values.
fn ticks(
    chart: &ChartModel,
    format: Option<&str>,
    date_1904: bool,
    signs: Signs,
) -> (Scale, Vec<String>) {
    let scale = chart.scale();
    let text = |i| {
        let tick = axis_tick(scale.low, scale.step, i);
        formatted(tick, format, date_1904, signs)
    };
    let labels = (0..=scale.intervals()).map(text).collect();
    (scale, labels)
}

fn gutter(labels: &[String], z: f32) -> f32 {
    let longest = labels.iter().map(|s| s.chars().count()).max().unwrap_or(1);
    (longest as f32 * 8. + 16.) * z
}

/// The part of a line between two values: from and to, as parts of its length.
fn part_between((a, b): (f64, f64), low: f64, high: f64) -> Option<(f64, f64)> {
    let (mut from, mut to) = (0_f64, 1_f64);
    for (start, end) in [(a - low, b - low), (high - a, high - b)] {
        if start < 0. && end < 0. {
            return None;
        }
        if start < 0. {
            from = from.max(start / (start - end));
        } else if end < 0. {
            to = to.min(start / (start - end));
        }
    }
    (from <= to).then_some((from, to))
}

struct Plot<'a, 't> {
    target: Target<'t>,
    renderer: &'a Renderer,
    clip: Rect,
    theme: &'a RenderTheme,
    rtl: bool,
    scale: f32,
    z: f32,
    muted: Color,
    colors: &'a [Option<Color>],
}
impl Plot<'_, '_> {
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
        if width > 0. {
            self.target
                .stroke_path(&path, color, width * self.z, self.scale);
        } else {
            self.target.fill_path(&path, color, self.scale);
        }
    }
    fn dot(&mut self, x: f32, y: f32, r: f32, color: Color) {
        self.path(PathBuilder::from_circle(x, y, r * self.z), color, 0.);
    }
    fn text(&mut self, rect: Rect, text: &str, size: f32, bold: bool, align: HorizontalAlign) {
        self.turned_text(rect, text, size, bold, align, 0);
    }
    fn turned_text(
        &mut self,
        rect: Rect,
        text: &str,
        size: f32,
        bold: bool,
        align: HorizontalAlign,
        turn: i16,
    ) {
        let room = if turn == 0 { rect.w } else { rect.h };
        if room < 8. * self.z || text.is_empty() {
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
        if width(&shown) > room - 3. * self.z || shown.len() < text.len() {
            let mut low = 0;
            let mut high = shown.chars().count();
            while low < high {
                let n = (low + high).div_ceil(2);
                let mut candidate: String = shown.chars().take(n).collect();
                candidate.push('…');
                if width(&candidate) <= room - 3. * self.z {
                    low = n;
                } else {
                    high = n - 1;
                }
            }
            shown = shown.chars().take(low).collect();
            shown.push('…');
        }
        self.renderer.shaper.draw_target(
            &mut self.target,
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
            turn,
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
    /// All names, each with its color and, in a pie, its part of the whole.
    fn names(&mut self, legend: &Legend, count: usize, name: impl Fn(usize) -> Name) {
        let z = self.z;
        let most = legend.columns * legend.rows;
        for i in 0..count.min(most) {
            let r = legend.cell(i, self.rtl);
            if i + 1 == most && count > most {
                self.text(r, &format!("+{}", count - i), 9., false, self.start());
                break;
            }
            let (text, color, part) = name(i);
            let Some(part) = part else {
                self.legend(r, &text, color);
                continue;
            };
            let offset = if self.rtl { 44. * z } else { 0. };
            self.legend(
                Rect::new(r.x + offset, r.y, r.w - 44. * z, r.h),
                &text,
                color,
            );
            let x = r.x + if self.rtl { 0. } else { r.w - 42. * z };
            let align = match self.rtl {
                true => HorizontalAlign::Left,
                false => HorizontalAlign::Right,
            };
            self.text(Rect::new(x, r.y, 42. * z, r.h), &part, 9., false, align);
        }
    }
    fn pie(&mut self, rect: Rect, chart: &ChartModel) {
        let Some(series) = chart.series.first() else {
            return;
        };
        let values = &series.cached_values;
        let z = self.z;
        let n = values.len();
        let (cx, cy, radius, legend) = pie_layout(rect, chart, z, self.rtl);
        if radius < 5. * z {
            return;
        }
        let rings = if chart.kind == ChartKind::Doughnut {
            chart.series.len()
        } else {
            1
        };
        for (ring, source) in chart.series.iter().take(rings).enumerate() {
            let values = &source.cached_values;
            let radius = radius * (1. - 0.5 * ring as f32 / rings as f32);
            let total: f64 = values.iter().map(|n| n.abs()).sum();
            let pct = percentages(values);
            let has_parts = chart.look.labels != Some(false);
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
                    // The number leads to the legend. Without one, the slice says its part itself.
                    let (mark, half) = match legend.is_some() {
                        true if n > 12 => ((i + 1).to_string(), 10.),
                        false if has_parts => (format!("{}%", pct[i]), 17.),
                        _ => (String::new(), 0.),
                    };
                    if rings == 1 && !mark.is_empty() && sweep * radius > 2.4 * half * z {
                        let mid = angle + sweep / 2.;
                        let tx = cx + 0.76 * radius * mid.cos();
                        let ty = cy + 0.76 * radius * mid.sin();
                        let pill = Rect::new(tx - half * z, ty - 10. * z, 2. * half * z, 20. * z);
                        self.path(rounded(pill, 10. * z, true, true), self.theme.paper, 0.);
                        self.text(pill, &mark, 7., true, HorizontalAlign::Center);
                    }
                    angle += sweep;
                }
            }
        }
        let pct = percentages(values);
        let has_parts = chart.look.labels != Some(false);
        if chart.kind == ChartKind::Doughnut {
            self.dot(cx, cy, radius * 0.5 / z, self.theme.paper);
        }
        if let Some(legend) = legend {
            let colors: Vec<_> = (0..n).map(|i| self.color(i, true)).collect();
            self.names(&legend, n, |i| {
                let label = series.cached_categories.get(i).cloned();
                let label = label.unwrap_or_else(|| (i + 1).to_string());
                let label = if n > 12 {
                    format!("{}  {label}", i + 1)
                } else {
                    label
                };
                let part = has_parts.then(|| format!("{}%", pct[i]));
                (label, colors[i], part)
            });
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
        let rtl = is_from_right(chart, self.rtl);
        let (scale, labels) = ticks(chart, fmt, date_1904, signs);
        let Scale { low, high, step } = scale;
        let intervals = scale.intervals();
        let sides = (rtl, self.rtl);
        let Some(room) = Room::new(rect, chart, gutter(&labels, z), sides, z) else {
            return;
        };
        let Rect {
            x: left,
            y: top,
            w: width,
            h,
        } = room.plot;
        let gutter = room.gutter;
        let slot = width / n as f32;
        let pos = |i: usize| left + slot * ((if rtl { n - i - 1 } else { i }) as f32 + 0.5);
        // What is beyond the axis ends at its edge.
        let level = |v: f64| top + h * ((high - v.clamp(low, high)) / (high - low)) as f32;
        let is_on = |v: f64| (low..=high).contains(&v);
        let zero = level(0.);
        if let Some(legend) = &room.legend {
            let colors: Vec<_> = (0..count).map(|j| self.color(j, false)).collect();
            self.names(legend, count, |j| {
                let name = chart.series[j].name.clone().unwrap_or_default();
                (name, colors[j], None)
            });
        }
        if let (Some(area), Some(title)) = (room.across_title, &chart.look.across.title) {
            self.text(area, title, 9., true, HorizontalAlign::Center);
        }
        if let (Some(area), Some(title)) = (room.up_title, &chart.look.up.title) {
            self.turned_text(area, title, 9., true, HorizontalAlign::Center, 90);
        }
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
                    // The other lines, the axis, and the edges of the plot.
                    let edges = [(0, 0., 0.), (0, low, low), (0, high, high)];
                    for &(_, c, d) in segments[..k].iter().chain(&edges) {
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
                let tint = |a| Color::rgba(color.r, color.g, color.b, a);
                let mut stops = Vec::new();
                if at > 0. {
                    stops.push((0., tint(184)));
                }
                stops.push((at, tint(26)));
                if at < 1. {
                    stops.push((1., tint(184)));
                }
                if let Some(path) = path.finish() {
                    fade(
                        &mut self.target,
                        &path,
                        left,
                        (top, top + h),
                        &stops,
                        self.scale,
                    );
                }
            }
        }
        let has_axis_line = !chart.look.across.is_hidden;
        // Lines and numbers that would touch each other are left out.
        let every = (19. * z / (h * (step / (high - low)) as f32)).ceil();
        let every = (every as usize).clamp(1, intervals.max(1));
        for (i, label) in labels.iter().enumerate() {
            let value = axis_tick(low, step, i);
            let row = level(value);
            if i % every != 0 {
                continue;
            }
            if (value != 0. || !has_axis_line) && !chart.look.has_no_grid {
                self.target.line(
                    (left, row),
                    (left + width, row),
                    0.7 * z,
                    self.theme.gridline,
                    self.scale,
                );
            }
            if chart.look.up.is_hidden {
                continue;
            }
            let x = if rtl {
                left + width + 7. * z
            } else {
                left - gutter
            };
            self.text(
                Rect::new(x, row - 10. * z, gutter - 7. * z, 20. * z),
                label,
                8.5,
                false,
                if rtl {
                    HorizontalAlign::Left
                } else {
                    HorizontalAlign::Right
                },
            );
        }
        if has_axis_line {
            self.target.line(
                (left, zero),
                (left + width, zero),
                1.15 * z,
                self.theme.header_border,
                self.scale,
            );
        }
        let categories = &chart.series[0].cached_categories;
        let long = categories.iter().any(|s| s.chars().count() > 14);
        let target = if long { 210. } else { 42. };
        let stride = if long {
            n.div_ceil(((width / (196. * z)).floor() as usize).max(1))
        } else {
            ((target * z / slot).ceil() as usize).clamp(1, n)
        };
        let skip = if long { stride / 2 } else { 0 };
        let shown = if room.has_categories { n } else { 0 };
        for i in (skip..shown).step_by(stride) {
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
        // On top of all columns and lines.
        let mut labels_above = Vec::new();
        for (j, s) in chart.series.iter().enumerate() {
            let color = self.color(j, false);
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
                    if chart.look.labels.is_none()
                        && n * count <= 6
                        && bar > 32. * z
                        && is_on(value)
                    {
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
                if chart.look.labels == Some(true) {
                    let at = |i| pos(i) - slot * 0.30 + bar * (j as f32 + 0.485);
                    let texts = self.labels(s, at, level, is_on, slot, |v| {
                        formatted(v, fmt, date_1904, signs)
                    });
                    labels_above.extend(texts);
                }
                continue;
            }
            let mut line = PathBuilder::new();
            // The last point, and whether the line goes on from there.
            let mut last: Option<(usize, bool)> = None;
            for (i, &v) in values.iter().enumerate() {
                if s.missing.contains(&i) {
                    if s.blanks != jadawel_core::model::ChartBlanks::Span {
                        last = None;
                    }
                    continue;
                }
                let mut goes_on = false;
                if let Some((from, is_there)) = last {
                    let (a, b) = (values[from], v);
                    if let Some((start, end)) = part_between((a, b), low, high) {
                        let x = |t: f64| pos(from) + (pos(i) - pos(from)) * t as f32;
                        let y = |t: f64| level(a + (b - a) * t);
                        if !(is_there && start == 0.) {
                            line.move_to(x(start), y(start));
                        }
                        line.line_to(x(end), y(end));
                        goes_on = end == 1.;
                    }
                } else if is_on(v) {
                    line.move_to(pos(i), level(v));
                    goes_on = true;
                }
                last = Some((i, goes_on));
            }
            self.path(line.finish(), color, 2.3);
            if slot >= 16. * z {
                for (i, &value) in values.iter().enumerate() {
                    if s.missing.contains(&i) || !is_on(value) {
                        continue;
                    }
                    self.dot(pos(i), level(value), 4.1, self.theme.paper);
                    self.dot(pos(i), level(value), 3., color);
                }
            }
            if chart.look.labels == Some(true) {
                let texts = self.labels(s, pos, level, is_on, slot, |v| {
                    formatted(v, fmt, date_1904, signs)
                });
                labels_above.extend(texts);
            }
        }
        for (area, text) in labels_above {
            self.text(area, &text, 8.5, true, HorizontalAlign::Center);
        }
    }
    /// The values at the points. When they are too close, only every second one, and so on.
    fn labels(
        &self,
        series: &jadawel_core::model::ChartSeries,
        at: impl Fn(usize) -> f32,
        level: impl Fn(f64) -> f32,
        is_on: impl Fn(f64) -> bool,
        slot: f32,
        text: impl Fn(f64) -> String,
    ) -> Vec<(Rect, String)> {
        let z = self.z;
        let values = &series.cached_values;
        // More than one label for four pixels is never readable.
        let least = ((4. * z / slot).ceil() as usize).max(1);
        let texts: Vec<_> = (0..values.len())
            .step_by(least)
            .filter(|i| !series.missing.contains(i) && is_on(values[*i]))
            .map(|i| (i, text(values[i])))
            .collect();
        let longest = texts.iter().map(|(_, t)| t.chars().count()).max();
        let width = (longest.unwrap_or(0) as f32 * 7.5 + 8.) * z;
        let every = ((width / slot).ceil() as usize).max(1);
        let texts = texts.into_iter().filter(|(i, _)| i % every == 0);
        let place = |(i, text): (usize, String)| {
            let y = level(values[i]);
            let y = if values[i] < 0. {
                y + 2. * z
            } else {
                y - 23. * z
            };
            (Rect::new(at(i) - width * 0.5, y, width, 20. * z), text)
        };
        texts.map(place).collect()
    }
}

/// A name in the legend, its color, and the part of a pie.
type Name = (String, Color, Option<String>);

impl jadawel_core::modern_chart::Canvas for Plot<'_, '_> {
    fn shape(&mut self, path: tiny_skia::Path, color: Color, width: f32) {
        self.path(Some(path), color, width);
    }
    fn label(&mut self, rect: Rect, text: &str, bold: bool) {
        self.text(rect, text, 8.5, bold, HorizontalAlign::Center);
    }
}

impl Renderer {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn plot(
        &self,
        target: Target<'_>,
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
            scale,
            z,
            muted,
            colors,
        };
        let card = Rect::new(rect.x + z, rect.y + z, rect.w - 2. * z, rect.h - 2. * z);
        p.path(rounded(card, 8. * z, true, true), theme.paper, 0.);
        p.path(rounded(card, 8. * z, true, true), theme.header_border, 0.9);
        p.text(
            Rect::new(
                rect.x + 18. * z,
                rect.y + 10. * z,
                rect.w - 36. * z,
                28. * z,
            ),
            title_of(chart).unwrap_or_default(),
            12.,
            true,
            p.start(),
        );
        let mut body = body(rect, chart, z);
        if chart.look.flat {
            p.text(
                Rect::new(body.x, body.y, body.w, 17. * z),
                "3D shown flat · عرض مسطّح لمخطط ثلاثي الأبعاد",
                8.,
                true,
                HorizontalAlign::Center,
            );
            body.y += 18. * z;
            body.h -= 18. * z;
        }
        if chart.look.data_table {
            p.table(&mut body, chart);
        }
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
        } else if chart.kind.modern() {
            jadawel_core::modern_chart::draw(
                &mut p,
                chart,
                body,
                z,
                rtl,
                theme.arabic,
                theme.dark,
                theme.ink,
                theme.paper,
            );
        } else if matches!(chart.kind, ChartKind::Pie | ChartKind::Doughnut) {
            p.pie(body, chart);
        } else if !matches!(
            chart.kind,
            ChartKind::Line | ChartKind::Area | ChartKind::Column
        ) || chart
            .series
            .iter()
            .any(|s| s.trend.is_some() || s.errors.is_some())
        {
            p.advanced(body, chart);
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
        if chart.kind.modern() {
            continue;
        }
        if chart.kind == ChartKind::Pie {
            let (cx, cy, radius, _) = pie_layout(body(*rect, chart, z), chart, z, *rtl);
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
        let from_right = is_from_right(chart, *rtl);
        let (_, labels) = ticks(chart, number_format.as_deref(), *date_1904, *signs);
        let body = body(*rect, chart, z);
        let sides = (from_right, *rtl);
        let Some(room) = Room::new(body, chart, gutter(&labels, z), sides, z) else {
            continue;
        };
        let (left, width) = (room.plot.x, room.plot.w / n as f32);
        for (i, name) in first.cached_categories.iter().enumerate() {
            let x = left + width * (if from_right { n - i - 1 } else { i }) as f32;
            hints.push(CategoryHint {
                bounds: Rect::new(x, rect.y + 48. * z, width, rect.h - 60. * z),
                sector: None,
                text: name.clone(),
            });
        }
    }
    hints
}

/// The middle and the radius of a pie, and its legend.
fn pie_layout(
    rect: Rect,
    chart: &ChartModel,
    z: f32,
    rtl: bool,
) -> (f32, f32, f32, Option<Legend>) {
    let mut rest = rect;
    let mut legend = Legend::cut(&mut rest, chart, z, rtl);
    let radius = rest.h.min(rest.w).max(0.) * 0.48;
    if let Some(legend) = legend.as_mut().filter(|_| rest.w < rect.w) {
        // The two stand together in the middle.
        let spare = (rest.w - 2. * radius) * 0.5;
        let is_before = legend.area.x < rest.x;
        let towards = if is_before { 1. } else { -1. };
        legend.area.x += towards * spare;
    }
    let (cx, cy) = (rest.x + rest.w * 0.5, rest.y + rest.h * 0.5);
    (cx, cy, radius, legend)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_ends_where_the_axis_does() {
        assert_eq!(part_between((1., 3.), 0., 4.), Some((0., 1.)));
        assert_eq!(part_between((-1., 3.), 0., 4.), Some((0.25, 1.)));
        assert_eq!(part_between((2., 6.), 0., 4.), Some((0., 0.5)));
        assert_eq!(part_between((6., -2.), 0., 4.), Some((0.25, 0.75)));
        assert_eq!(part_between((5., 9.), 0., 4.), None);
        assert_eq!(part_between((5., 5.), 0., 4.), None);
    }

    fn chart(kind: ChartKind, look: jadawel_core::chart_look::ChartLook) -> ChartModel {
        let series = |name: &str, values: [f64; 3]| jadawel_core::model::ChartSeries {
            name: Some(name.into()),
            cached_values: values.to_vec(),
            cached_categories: vec!["a".into(), "b".into(), "c".into()],
            ..Default::default()
        };
        ChartModel {
            kind,
            look,
            series: vec![series("One", [1., 5., 9.]), series("Two", [2., 3., 4.])],
            ..Default::default()
        }
    }

    /// Nothing leaves the chart, and nothing is on top of something else.
    #[test]
    fn every_part_of_a_chart_has_its_own_place() {
        use jadawel_core::chart_look::{AxisLook, ChartLook};
        let axis = AxisLook {
            is_hidden: false,
            title: Some("Tons".into()),
        };
        let whole = Rect::new(10., 20., 480., 300.);
        for legend in [
            LegendPlace::Top,
            LegendPlace::Bottom,
            LegendPlace::Left,
            LegendPlace::Right,
        ] {
            for from_right in [false, true] {
                let look = ChartLook {
                    legend,
                    across: axis.clone(),
                    up: axis.clone(),
                    ..Default::default()
                };
                let chart = chart(ChartKind::Line, look);
                let sides = (from_right, false);
                let room = Room::new(whole, &chart, 40., sides, 1.).unwrap();
                let areas = [
                    room.plot,
                    room.legend.unwrap().area,
                    room.across_title.unwrap(),
                    room.up_title.unwrap(),
                ];
                for (at, a) in areas.iter().enumerate() {
                    assert!(a.x >= whole.x && a.right() <= whole.right() + 0.01);
                    assert!(a.y >= whole.y && a.bottom() <= whole.bottom() + 0.01);
                    for b in &areas[..at] {
                        assert!(
                            a.right() <= b.x + 0.01
                                || b.right() <= a.x + 0.01
                                || a.bottom() <= b.y + 0.01
                                || b.bottom() <= a.y + 0.01,
                            "{legend:?} {from_right} {a:?} {b:?}"
                        );
                    }
                }
                // The numbers are on the side where the first category is.
                let numbers = room.gutter;
                assert_eq!(numbers, 40.);
            }
        }
        let small = Rect::new(0., 0., 200., 60.);
        let look = ChartLook {
            legend: LegendPlace::Bottom,
            across: axis.clone(),
            up: axis,
            ..Default::default()
        };
        let room = Room::new(
            small,
            &chart(ChartKind::Line, look),
            40.,
            (false, false),
            1.,
        );
        let room = room.unwrap();
        assert!(room.legend.is_none() && room.up_title.is_none());
    }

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

// SPDX-License-Identifier: MPL-2.0
//! ChartEx plots. The sheet, printed pages and the compatibility PNG consume
//! the same paths and label boxes. All geometry is in display coordinates.
use crate::{
    chart::series_color,
    chart_look::LegendPlace,
    layout::Rect,
    model::{ChartKind, ChartModel, ChartSeries, Color},
};
use std::collections::{BTreeSet, HashMap};
use tiny_skia::{Path, PathBuilder};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Bins {
    #[default]
    Automatic,
    Count(usize),
    Width(f64),
    Category,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub subtotals: BTreeSet<usize>,
    pub hide_connectors: bool,
    pub bins: Bins,
    pub underflow: Option<f64>,
    pub overflow: Option<f64>,
    pub left_closed: bool,
    pub exclusive: bool,
    pub hide_mean: bool,
    pub hide_outliers: bool,
    /// Outer to inner. The leaf labels are in cached_categories.
    pub parents: Vec<Vec<String>>,
    /// A map may encode classes (colorStr) instead of a numeric measure.
    pub map_classes: Option<Vec<String>>,
    /// The colors of the smallest, the middle and the largest value on a map.
    pub map_colors: Option<[Color; 3]>,
    pub in_rows: bool,
    pub color: Option<Color>,
}

/// The colors of a map that has none of its own: smallest, middle and largest value.
pub const MAP_COLORS: [Color; 3] = [
    Color::rgb(0xF6, 0xE0, 0x8A),
    Color::rgb(0xF2, 0xC1, 0xC8),
    Color::rgb(0xDC, 0x8A, 0x7A),
];

/// The color at `part` of the way between two others.
pub(crate) fn between(one: Color, other: Color, part: f64) -> Color {
    let mix = |a: u8, b: u8| {
        let value = f64::from(a) + (f64::from(b) - f64::from(a)) * part.clamp(0., 1.);
        value.round() as u8
    };
    Color::rgb(
        mix(one.r, other.r),
        mix(one.g, other.g),
        mix(one.b, other.b),
    )
}

/// The color of a region whose value is at `part` of the way from the smallest to the
/// largest one.
pub fn map_color([low, middle, high]: [Color; 3], part: f64) -> Color {
    if part < 0.5 {
        between(low, middle, part * 2.)
    } else {
        between(middle, high, part * 2. - 1.)
    }
}

pub trait Canvas {
    /// A zero stroke width means a filled shape.
    fn shape(&mut self, path: Path, color: Color, width: f32);
    fn label(&mut self, area: Rect, text: &str, bold: bool);
}

pub const MAP_EN: &str = "Offline mode skips map tiles and online geocoding";
pub const MAP_AR: &str = "نعمل دون اتصال، فلا نحمّل الخرائط ولا نبحث عن المواقع عبر الإنترنت";

fn points(s: &ChartSeries) -> impl Iterator<Item = (usize, f64)> + '_ {
    s.cached_values
        .iter()
        .copied()
        .enumerate()
        .filter(move |(i, v)| v.is_finite() && !s.missing.contains(i))
}
fn category(s: &ChartSeries, i: usize) -> String {
    s.cached_categories
        .get(i)
        .filter(|t| !t.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| (i + 1).to_string())
}

fn map_entries(s: &ChartSeries) -> impl Iterator<Item = (String, String)> + '_ {
    let classes = s.modern.map_classes.as_deref().unwrap_or_default();
    let n = s
        .cached_categories
        .len()
        .max(s.cached_values.len())
        .max(classes.len());
    (0..n).map(move |i| {
        let mut path: Vec<_> = s
            .modern
            .parents
            .iter()
            .filter_map(|p| p.get(i).filter(|v| !v.is_empty()).cloned())
            .collect();
        path.push(category(s, i));
        let value = classes.get(i).cloned().or_else(|| {
            s.cached_values
                .get(i)
                .filter(|_| !s.missing.contains(&i))
                .map(|v| number(*v))
        });
        (path.join(" / "), value.unwrap_or_else(|| "—".into()))
    })
}

fn number(v: f64) -> String {
    if v == 0. {
        return "0".into();
    }
    if !(0.001..1e7).contains(&v.abs()) {
        return format!("{v:.2e}");
    }
    format!("{v:.3}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

#[derive(Debug)]
struct Step {
    start: f64,
    end: f64,
    index: usize,
    color: usize,
}

fn waterfall(s: &ChartSeries) -> Vec<Step> {
    let mut total = 0_f64;
    points(s)
        .map(|(index, value)| {
            let subtotal = s.modern.subtotals.contains(&index);
            let start = if subtotal { 0. } else { total };
            total = start + value;
            Step {
                start,
                end: total,
                index,
                color: if subtotal { 2 } else { usize::from(value < 0.) },
            }
        })
        .collect()
}

fn histogram(s: &ChartSeries, pareto: bool) -> Vec<(String, f64)> {
    let opt = &s.modern;
    let mut bars: Vec<(String, f64)> = Vec::new();
    if opt.bins == Bins::Category {
        let mut groups = HashMap::new();
        for (i, v) in points(s) {
            let name = category(s, i);
            let at = *groups.entry(name.clone()).or_insert_with(|| {
                bars.push((name, 0.));
                bars.len() - 1
            });
            bars[at].1 += v;
        }
    } else {
        let mut values: Vec<_> = points(s).map(|(_, v)| v).collect();
        if values.is_empty() {
            return bars;
        }
        values.sort_by(f64::total_cmp);
        let first = values[0];
        let last = values[values.len() - 1];
        let lo = opt.underflow.unwrap_or(first);
        let hi = opt.overflow.unwrap_or(last);
        if hi < lo {
            return bars;
        }
        let n = values.len() as f64;
        // Scott's normal reference rule with a constant-data fallback.
        let mean = values.iter().map(|v| v / n).sum::<f64>();
        let sd = (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.).max(1.)).sqrt();
        let width = match opt.bins {
            Bins::Width(w) if w > 0. => w,
            Bins::Count(c) => (hi - lo) / c.clamp(1, 512) as f64,
            _ => 3.5 * sd / n.cbrt(),
        };
        let count = if hi == lo || width <= 0. || !width.is_finite() {
            1
        } else {
            (((hi - lo) / width - 1e-10).ceil() as usize).clamp(1, 512)
        };
        let width = if count == 512 || !width.is_finite() {
            (hi - lo) / count as f64
        } else {
            width
        };
        let mut from = 0;
        if opt.underflow.is_some() {
            from = values.partition_point(|&v| v <= lo);
            bars.push((format!("≤ {}", number(lo)), from as f64));
        }
        for i in 0..count {
            let lower = lo + i as f64 * width;
            let upper = if i + 1 == count {
                hi
            } else {
                lo + (i + 1) as f64 * width
            };
            let to = values.partition_point(|&v| {
                if opt.left_closed && i + 1 < count {
                    v < upper
                } else {
                    v <= upper
                }
            });
            let text = if hi == lo {
                number(lo)
            } else {
                format!("{}–{}", number(lower), number(upper))
            };
            bars.push((text, to.saturating_sub(from) as f64));
            from = to;
        }
        if opt.overflow.is_some() {
            bars.push((format!("> {}", number(hi)), (values.len() - from) as f64));
        }
    }
    if pareto {
        bars.sort_by(|a, b| b.1.total_cmp(&a.1));
    }
    bars
}

#[derive(Debug)]
struct Distribution {
    low: f64,
    q1: f64,
    median: f64,
    q3: f64,
    high: f64,
    mean: f64,
    outliers: Vec<f64>,
}

fn distribution(mut values: Vec<f64>, exclusive: bool) -> Option<Distribution> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    let middle = |v: &[f64]| v[(v.len() - 1) / 2] / 2. + v[v.len() / 2] / 2.;
    let half = if exclusive {
        (n / 2).max(1)
    } else {
        n.div_ceil(2)
    };
    let (q1, q3) = (middle(&values[..half]), middle(&values[n - half..]));
    let fence = 1.5 * (q3 - q1);
    let first = values.partition_point(|v| *v < q1 - fence);
    let end = values.partition_point(|v| *v <= q3 + fence);
    let outliers = values[..first]
        .iter()
        .chain(&values[end..])
        .copied()
        .collect();
    Some(Distribution {
        low: values[first],
        q1,
        median: middle(&values),
        q3,
        high: values[end - 1],
        mean: values.iter().map(|v| v / n as f64).sum(),
        outliers,
    })
}

fn boxes(chart: &ChartModel) -> Vec<(String, Distribution, usize)> {
    let mut result = Vec::new();
    for (index, s) in chart.series.iter().enumerate() {
        // A repeated category identifies samples of the same population.
        // Otherwise each numeric column is a population.
        let mut groups: Vec<(String, Vec<f64>)> = Vec::new();
        let mut by_name = HashMap::new();
        for (i, v) in points(s) {
            let name = category(s, i);
            let at = *by_name.entry(name.clone()).or_insert_with(|| {
                groups.push((name, Vec::new()));
                groups.len() - 1
            });
            groups[at].1.push(v);
        }
        if chart.series.len() > 1
            || groups.iter().all(|(_, g)| g.len() == 1)
            || s.cached_categories.is_empty()
        {
            groups = vec![(
                s.name.clone().unwrap_or_else(|| (index + 1).to_string()),
                points(s).map(|(_, v)| v).collect(),
            )];
        }
        for (name, group) in groups {
            if let Some(b) = distribution(group, s.modern.exclusive) {
                result.push((name, b, index));
            }
        }
    }
    result
}

struct Plot<'a> {
    out: &'a mut dyn Canvas,
    z: f32,
    rtl: bool,
    arabic: bool,
    dark: bool,
    ink: Color,
    paper: Color,
    chart: &'a ChartModel,
}

impl Plot<'_> {
    fn color(&self, i: usize) -> Color {
        self.chart
            .series
            .get(i)
            .and_then(|s| s.modern.color)
            .unwrap_or_else(|| series_color(i, false))
    }
    fn tint(&self, color: Color) -> Color {
        color.with_tint(if self.dark { -0.52 } else { 0.68 })
    }
    fn shape(&mut self, path: Option<Path>, color: Color, width: f32) {
        if let Some(p) = path {
            self.out.shape(p, color, width);
        }
    }
    fn rect(&mut self, r: Rect, c: Color) {
        if let Some(r) = tiny_skia::Rect::from_xywh(r.x, r.y, r.w, r.h) {
            self.out.shape(PathBuilder::from_rect(r), c, 0.);
        }
    }
    fn line(&mut self, x: f32, y: f32, u: f32, v: f32, c: Color, w: f32) {
        let mut p = PathBuilder::new();
        p.move_to(x, y);
        p.line_to(u, v);
        self.shape(p.finish(), c, w);
    }
    fn label(&mut self, r: Rect, t: &str, bold: bool) {
        if r.w >= 14. * self.z && r.h >= 12. * self.z {
            self.out.label(r, t, bold);
        }
    }
    fn slot(&self, r: Rect, i: usize, n: usize) -> f32 {
        let index = if self.rtl { n - 1 - i } else { i };
        r.x + (index as f32 + 0.5) * r.w / n as f32
    }
    fn legend(&mut self, body: &mut Rect, items: &[(String, Color)]) {
        if !self.chart.show_legend || items.is_empty() || body.h < 92. * self.z {
            return;
        }
        let h = 21. * self.z;
        let side = self.chart.look.legend;
        let vertical =
            matches!(side, LegendPlace::Left | LegendPlace::Right) && body.w > 360. * self.z;
        let space = if vertical {
            let w = body.w.min(480. * self.z) * 0.25;
            let x = if side == LegendPlace::Left {
                body.x += w;
                body.x - w
            } else {
                body.right() - w
            };
            body.w -= w;
            Rect::new(x, body.y, w, body.h)
        } else {
            body.h -= h;
            let y = if side == LegendPlace::Top {
                body.y += h;
                body.y - h
            } else {
                body.bottom()
            };
            Rect::new(body.x, y, body.w, h)
        };
        let fit = if vertical {
            space.h / h
        } else {
            space.w / (74. * self.z)
        };
        let count = items.len().min((fit as usize).max(1));
        for (i, (name, color)) in items.iter().take(count).enumerate() {
            let w = if vertical {
                space.w
            } else {
                space.w / count as f32
            };
            let x = if vertical {
                space.x
            } else {
                self.slot(space, i, count) - w / 2.
            };
            let y = if vertical {
                space.y + i as f32 * h
            } else {
                space.y
            };
            let mark = if self.rtl {
                x + w - 12. * self.z
            } else {
                x + 3. * self.z
            };
            self.rect(
                Rect::new(mark, y + 6. * self.z, 9. * self.z, 9. * self.z),
                *color,
            );
            self.label(
                Rect::new(
                    if self.rtl { x } else { x + 14. * self.z },
                    y,
                    w - 14. * self.z,
                    h,
                ),
                name,
                false,
            );
        }
    }

    fn axes(
        &mut self,
        r: Rect,
        low: f64,
        high: f64,
        percent: bool,
    ) -> (Rect, impl Fn(f64) -> f32 + use<>) {
        let gutter = (50. * self.z).min(r.w * 0.22);
        let second = if percent { gutter } else { 0. };
        let x = if self.rtl { r.x + second } else { r.x + gutter };
        let plot = Rect::new(
            x,
            r.y + 9. * self.z,
            r.w - gutter - second,
            r.h - 31. * self.z,
        );
        let high = if high <= low { low + 1. } else { high };
        let y = move |v: f64| plot.bottom() - ((v - low) / (high - low)) as f32 * plot.h;
        let axis = if self.rtl { plot.right() } else { r.x };
        for i in 0..=4 {
            let v = low + (high - low) * i as f64 / 4.;
            let label = |x| Rect::new(x, y(v) - 9. * self.z, gutter, 18. * self.z);
            let tick = label(axis);
            let pct = label(if self.rtl { r.x } else { plot.right() });
            self.label(tick, &number(v), false);
            if percent {
                self.label(pct, &format!("{}%", 25 * i), false);
            }
            self.line(plot.x, y(v), plot.right(), y(v), self.tint(self.ink), 0.6);
        }
        self.line(plot.x, y(0.), plot.right(), y(0.), self.ink, 0.9);
        (plot, y)
    }
    fn tick(&mut self, r: Rect, i: usize, n: usize, text: &str) {
        let slot = r.w / n as f32;
        let stride = ((40. * self.z / slot).ceil() as usize).max(1);
        if !i.is_multiple_of(stride) {
            return;
        }
        let x = self.slot(r, i, n);
        let w = (stride as f32 * slot).min(r.w);
        self.label(
            Rect::new(
                (x - w / 2.).max(r.x).min(r.right() - w),
                r.bottom(),
                w,
                21. * self.z,
            ),
            text,
            false,
        );
    }

    fn steps(&mut self, mut body: Rect, s: &ChartSeries) {
        let steps = waterfall(s);
        let colors = [
            self.color(0),
            Color::rgb(189, 77, 56),
            Color::rgb(57, 101, 175),
        ];
        let names = if self.arabic {
            ["زيادة", "نقصان", "المجموع"]
        } else {
            ["Increase", "Decrease", "Total"]
        };
        self.legend(
            &mut body,
            &std::array::from_fn::<_, 3, _>(|i| (names[i].to_string(), colors[i])),
        );
        let (low, high) = steps
            .iter()
            .fold((0_f64, 0_f64), |(l, h), s| (l.min(s.end), h.max(s.end)));
        let (r, y) = self.axes(body, low, high, false);
        let n = steps.len();
        let w = r.w / n.max(1) as f32 * 0.74;
        let edge = if self.rtl { -w / 2. } else { w / 2. };
        for (i, step) in steps.iter().enumerate() {
            let x = self.slot(r, i, n);
            let top = y(step.start.max(step.end));
            let height = (y(step.start) - y(step.end)).abs().max(self.z);
            if i > 0 && !s.modern.hide_connectors {
                let at = y(steps[i - 1].end);
                self.line(
                    self.slot(r, i - 1, n) + edge,
                    at,
                    x - edge,
                    at,
                    self.ink,
                    1.,
                );
            }
            self.rect(Rect::new(x - w / 2., top, w, height), colors[step.color]);
            if self.chart.look.labels == Some(true) {
                self.badge(x, top + height / 2., w, &number(step.end - step.start));
            }
            self.tick(r, i, n, &category(s, step.index));
        }
    }
    fn badge(&mut self, x: f32, y: f32, w: f32, t: &str) {
        if w < 26. * self.z {
            return;
        }
        let w = w.min(84. * self.z);
        let r = Rect::new(x - w / 2., y - 8. * self.z, w, 16. * self.z);
        self.rect(r, self.paper);
        self.label(r, t, true);
    }
    fn bars(&mut self, mut body: Rect, s: &ChartSeries) {
        let pareto = self.chart.kind == ChartKind::Pareto;
        let bars = histogram(s, pareto);
        if bars.is_empty() {
            return;
        }
        let color = self.color(0);
        let curve = Color::rgb(199, 100, 38);
        let mut names = vec![(
            (if self.arabic {
                "التكرار"
            } else {
                "Frequency"
            })
            .into(),
            color,
        )];
        if pareto {
            names.push((
                (if self.arabic {
                    "النسبة التراكمية"
                } else {
                    "Cumulative %"
                })
                .into(),
                curve,
            ));
        }
        self.legend(&mut body, &names);
        let (low, high) = bars
            .iter()
            .fold((0_f64, 0_f64), |(l, h), (_, v)| (l.min(*v), h.max(*v)));
        let (r, y) = self.axes(body, low, high, pareto);
        let total = bars.iter().map(|(_, v)| v).sum::<f64>();
        let n = bars.len();
        let w = r.w / n as f32;
        let mut p = PathBuilder::new();
        let mut sum = 0.;
        for (i, (name, v)) in bars.iter().enumerate() {
            let x = self.slot(r, i, n);
            let top = y(v.max(0.));
            let height = (y(0.) - y(*v)).abs();
            let gap = (w * 0.12).min(self.z);
            self.rect(Rect::new(x - w / 2. + gap, top, w - gap, height), color);
            if self.chart.look.labels == Some(true) && height >= 18. * self.z {
                self.badge(x, top + 9. * self.z, w, &number(*v));
            }
            self.tick(r, i, n, name);
            if pareto && total > 0. {
                sum += v;
                let py = r.bottom() - (sum / total).clamp(0., 1.) as f32 * r.h;
                if i == 0 {
                    p.move_to(x, py);
                } else {
                    p.line_to(x, py);
                }
                self.shape(PathBuilder::from_circle(x, py, 3. * self.z), curve, 0.);
            }
        }
        if pareto {
            self.shape(p.finish(), curve, 2.);
        }
    }

    fn boxes(&mut self, mut body: Rect) {
        let boxes = boxes(self.chart);
        if boxes.is_empty() {
            return;
        }
        let mut low = 0_f64;
        let mut high = 0_f64;
        let mut names = Vec::new();
        for (name, b, i) in &boxes {
            low = low.min(b.low);
            high = high.max(b.high);
            if !self.chart.series[*i].modern.hide_outliers {
                for &v in &b.outliers {
                    low = low.min(v);
                    high = high.max(v);
                }
            }
            names.push((name.clone(), self.color(*i)));
        }
        self.legend(&mut body, &names);
        let (r, y) = self.axes(body, low, high, false);
        let n = boxes.len();
        let w = (r.w / n as f32 * 0.6).min(100. * self.z);
        for (i, (name, b, idx)) in boxes.iter().enumerate() {
            let x = self.slot(r, i, n);
            let color = self.color(*idx);
            let opt = &self.chart.series[*idx].modern;
            let (hide_mean, hide_outliers) = (opt.hide_mean, opt.hide_outliers);
            self.line(x, y(b.low), x, y(b.high), color, 1.4);
            for end in [b.low, b.high] {
                self.line(x - w / 4., y(end), x + w / 4., y(end), color, 1.4);
            }
            if let Some(rect) =
                tiny_skia::Rect::from_xywh(x - w / 2., y(b.q3), w, (y(b.q1) - y(b.q3)).max(self.z))
            {
                let path = PathBuilder::from_rect(rect);
                let fill = self.tint(color);
                self.out.shape(path.clone(), fill, 0.);
                self.out.shape(path, color, 1.5);
            }
            self.line(
                x - w / 2.,
                y(b.median),
                x + w / 2.,
                y(b.median),
                self.ink,
                2.,
            );
            if !hide_mean {
                let d = (4. * self.z).min(w / 3.);
                for a in [-d, d] {
                    self.line(x - a, y(b.mean) - d, x + a, y(b.mean) + d, color, 1.8);
                }
            }
            if !hide_outliers {
                for &v in &b.outliers {
                    self.shape(PathBuilder::from_circle(x, y(v), 2.3 * self.z), color, 1.2);
                }
            }
            if self.chart.look.labels == Some(true) {
                self.badge(x, y(b.high), w, &number(b.median));
            }
            self.tick(r, i, n, name);
        }
    }

    fn funnel(&mut self, mut r: Rect, s: &ChartSeries) {
        let values: Vec<_> = points(s).filter(|(_, v)| *v >= 0.).collect();
        let high = values.iter().map(|(_, v)| *v).fold(0., f64::max);
        if high <= 0. {
            return;
        }
        self.legend(
            &mut r,
            &[(s.name.clone().unwrap_or_default(), self.color(0))],
        );
        let h = r.h / values.len() as f32;
        let gutter = r.w * 0.25;
        for (i, (index, value)) in values.into_iter().enumerate() {
            let w = (value / high) as f32 * (r.w - gutter);
            let y = r.y + i as f32 * h;
            let x = r.x + if self.rtl { 0. } else { gutter };
            let mid = x + (r.w - gutter) / 2.;
            let color = self.color(0).with_tint((i.min(7) as f64) * 0.065);
            self.rect(
                Rect::new(mid - w / 2., y, w, h - (h * 0.15).min(2. * self.z)),
                color,
            );
            self.label(
                Rect::new(
                    if self.rtl { r.right() - gutter } else { r.x },
                    y,
                    gutter,
                    h,
                ),
                &category(s, index),
                false,
            );
            if h >= 19. * self.z && self.chart.look.labels != Some(false) {
                self.badge(mid, y + h / 2., w, &number(value));
            }
        }
    }

    fn map(&mut self, r: Rect, s: Option<&ChartSeries>) {
        let h = (21. * self.z).min(r.h / 4.);
        let mut y = r.y;
        for line in [MAP_EN, MAP_AR] {
            self.label(Rect::new(r.x, y, r.w, h), line, true);
            y += h;
        }
        let mut entry = |plot: &mut Self, name: &str, value: &str, header: bool, own| {
            let w = r.w * 0.62;
            plot.line(r.x, y, r.right(), y, plot.tint(plot.ink), 0.8);
            let (a, b) = if plot.rtl {
                (r.right() - w, r.x)
            } else {
                (r.x, r.x + w)
            };
            let mut text = Rect::new(a, y, w, h);
            if let Some(color) = own {
                // The color of the region is in front of its name.
                let side = h * 0.55;
                let gap = (h - side) / 2.;
                let x = if plot.rtl {
                    text.right() - gap - side
                } else {
                    text.x + gap
                };
                plot.rect(Rect::new(x, y + gap, side, side), color);
                text.w -= h;
                if !plot.rtl {
                    text.x += h;
                }
            }
            plot.label(text, name, header);
            plot.label(Rect::new(b, y, r.w - w, h), value, header);
            y += h;
        };
        entry(self, "Region · المنطقة", "Value · القيمة", true, None);
        if let Some(s) = s {
            let count = ((r.h / h).floor() as usize).saturating_sub(3);
            let stops = s.modern.map_colors.unwrap_or(MAP_COLORS);
            let numbers = || points(s).map(|(_, v)| v);
            let low = numbers().fold(f64::INFINITY, f64::min);
            let high = numbers().fold(f64::NEG_INFINITY, f64::max);
            let has_classes = s.modern.map_classes.is_some();
            for (i, (name, value)) in map_entries(s).take(count).enumerate() {
                let own = s
                    .cached_values
                    .get(i)
                    .filter(|v| !has_classes && !s.missing.contains(&i) && v.is_finite());
                let own = own.map(|v| {
                    let span = high / 2. - low / 2.;
                    let part = if span > 0. {
                        (v / 2. - low / 2.) / span
                    } else {
                        0.5
                    };
                    map_color(stops, part)
                });
                entry(self, &name, &value, false, own);
            }
        }
    }
}

#[derive(Default)]
struct Node {
    name: String,
    weight: f64,
    children: Vec<usize>,
}

fn tree(s: &ChartSeries) -> Vec<Node> {
    let mut nodes = vec![Node::default()];
    let mut index = HashMap::new();
    for (i, value) in points(s).filter(|(_, v)| *v > 0.) {
        let mut parent = 0;
        nodes[0].weight += value;
        let leaf = category(s, i);
        let path = s
            .modern
            .parents
            .iter()
            .take(63)
            .filter_map(|level| level.get(i))
            .filter(|t| !t.is_empty())
            .chain([&leaf]);
        for name in path {
            let id = *index.entry((parent, name.clone())).or_insert_with(|| {
                let next = nodes.len();
                nodes.push(Node {
                    name: name.clone(),
                    ..Default::default()
                });
                nodes[parent].children.push(next);
                next
            });
            nodes[id].weight += value;
            parent = id;
        }
    }
    for i in 0..nodes.len() {
        let mut children = std::mem::take(&mut nodes[i].children);
        children.sort_by(|&a, &b| nodes[b].weight.total_cmp(&nodes[a].weight));
        nodes[i].children = children;
    }
    nodes
}

/// Squarify the descending weights, closing each strip when another item
/// would increase its worst aspect ratio. Each item is examined at most twice.
fn squarify(nodes: &[Node], parent: &Node, mut r: Rect) -> Vec<(usize, Rect)> {
    let mut result = Vec::new();
    let unit = f64::from(r.w) * f64::from(r.h) / parent.weight;
    let mut items = &parent.children[..];
    while !items.is_empty() && r.w > 0. && r.h > 0. {
        let vertical = r.w >= r.h;
        let side = f64::from(r.w.min(r.h));
        let max = nodes[items[0]].weight * unit;
        let mut sum = 0.;
        let mut worst = f64::INFINITY;
        let mut n = 0;
        for &id in items {
            let min = nodes[id].weight * unit;
            let next = sum + min;
            let square = (next / side).powi(2);
            let aspect = (max / square).max(square / min);
            if n > 0 && aspect > worst {
                break;
            }
            worst = aspect;
            sum = next;
            n += 1;
        }
        let width = ((sum / side) as f32).min(r.w.max(r.h));
        let mut at = 0_f32;
        for &id in &items[..n] {
            let height = (nodes[id].weight * unit / sum * side) as f32;
            let cell = if vertical {
                Rect::new(r.x, r.y + at, width, height)
            } else {
                Rect::new(r.x + at, r.y, height, width)
            };
            result.push((id, cell));
            at += height;
        }
        if vertical {
            r.x += width;
            r.w -= width;
        } else {
            r.y += width;
            r.h -= width;
        }
        items = &items[n..];
    }
    result
}

impl Plot<'_> {
    fn group_color(&self, group: usize, level: usize) -> Color {
        let base = if group == 0 {
            self.color(0)
        } else {
            series_color(group, false)
        };
        base.with_tint((level.min(5) as f64) * 0.09)
    }

    fn tiles(&mut self, nodes: &[Node], parent: &Node, r: Rect, group: usize, level: usize) {
        let gap = self.z;
        for (i, (id, mut tile)) in squarify(nodes, parent, r).into_iter().enumerate() {
            let node = &nodes[id];
            let group = if level == 0 { i } else { group };
            let color = self.group_color(group, level);
            if self.rtl {
                tile.x = r.x + r.right() - tile.right();
            }
            tile.w -= gap;
            tile.h -= gap;
            if tile.w <= 0. || tile.h <= 0. {
                continue;
            }
            self.rect(tile, color);
            let leaf = node.children.is_empty();
            if tile.w > 8. * gap && tile.h > 8. * gap {
                let mut inner = Rect::new(
                    tile.x + 2. * gap,
                    tile.y + 2. * gap,
                    tile.w - 4. * gap,
                    tile.h - 4. * gap,
                );
                self.rect(inner, self.tint(color));
                let header = if leaf {
                    inner.h
                } else {
                    (18. * gap).min(inner.h * 0.33)
                };
                let rect = Rect::new(inner.x, inner.y, inner.w, header);
                let text = if leaf && self.chart.look.labels != Some(false) {
                    format!("{} · {}", node.name, number(node.weight))
                } else {
                    node.name.clone()
                };
                self.label(rect, &text, !leaf);
                if !leaf {
                    inner.y += header;
                    inner.h -= header;
                    self.tiles(nodes, node, inner, group, level + 1);
                }
            }
        }
    }

    fn rings(
        &mut self,
        nodes: &[Node],
        parent: &Node,
        center: (f32, f32),
        radii: (f32, f32),
        angles: (f32, f32),
        group: usize,
    ) {
        let (x, y) = center;
        let (radius, step) = radii;
        let (mut angle, sweep) = angles;
        for (i, &id) in parent.children.iter().enumerate() {
            let group = if radius == 0. { i } else { group };
            let node = &nodes[id];
            let arc = sweep * (node.weight / parent.weight) as f32;
            let count = ((arc.abs() * (radius + step) / 3.).ceil() as usize).clamp(2, 360);
            let mut p = PathBuilder::new();
            for j in 0..=count {
                let a = angle + arc * j as f32 / count as f32;
                let (px, py) = (x + (radius + step) * a.cos(), y + (radius + step) * a.sin());
                if j == 0 {
                    p.move_to(px, py);
                } else {
                    p.line_to(px, py);
                }
            }
            for j in (0..=count).rev() {
                let a = angle + arc * j as f32 / count as f32;
                p.line_to(x + radius * a.cos(), y + radius * a.sin());
            }
            p.close();
            let color = self.group_color(group, (radius / step) as usize);
            if let Some(path) = p.finish() {
                self.out.shape(path.clone(), color, 0.);
                self.out.shape(path, self.paper, 1.);
            }
            let mid = angle + arc / 2.;
            let d = radius + step / 2.;
            if arc.abs() * d > 34. * self.z
                && step >= 20. * self.z
                && self.chart.look.labels != Some(false)
            {
                let w = (arc.abs() * d * 0.7).min(step * 0.9);
                self.badge(x + mid.cos() * d, y + mid.sin() * d, w, &node.name);
            }
            if !node.children.is_empty() {
                self.rings(
                    nodes,
                    node,
                    center,
                    (radius + step, step),
                    (angle, arc),
                    group,
                );
            }
            angle += arc;
        }
    }
}

/// Paint inside the supplied body, below the title.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    out: &mut dyn Canvas,
    chart: &ChartModel,
    mut body: Rect,
    z: f32,
    rtl: bool,
    arabic: bool,
    dark: bool,
    ink: Color,
    paper: Color,
) {
    use ChartKind::*;
    let mut plot = Plot {
        out,
        z,
        rtl: rtl || arabic,
        arabic,
        dark,
        ink,
        paper,
        chart,
    };
    if chart.kind == RegionMap {
        plot.map(body, chart.series.first());
        return;
    }
    let Some(s) = chart.series.first() else {
        return;
    };
    if chart.series.iter().any(|s| s.too_large) {
        return;
    }
    match chart.kind {
        Waterfall => plot.steps(body, s),
        Histogram | Pareto => plot.bars(body, s),
        BoxWhisker => plot.boxes(body),
        Funnel => plot.funnel(body, s),
        Treemap | Sunburst => {
            let nodes = tree(s);
            if nodes[0].weight <= 0. || !nodes[0].weight.is_finite() {
                return;
            }
            let names: Vec<_> = nodes[0]
                .children
                .iter()
                .enumerate()
                .map(|(i, &id)| (nodes[id].name.clone(), plot.group_color(i, 0)))
                .collect();
            plot.legend(&mut body, &names);
            if chart.kind == Treemap {
                plot.tiles(&nodes, &nodes[0], body, 0, 0);
            } else {
                let center = (body.x + body.w / 2., body.y + body.h / 2.);
                let step = body.w.min(body.h) / 2. / (s.modern.parents.len() + 1) as f32;
                let sweep = if plot.rtl { -1. } else { 1. } * std::f32::consts::TAU;
                plot.rings(
                    &nodes,
                    &nodes[0],
                    center,
                    (0., step),
                    (-std::f32::consts::FRAC_PI_2, sweep),
                    0,
                );
            }
        }
        _ => {}
    }
}

use nosos_text::ttf_parser::OutlineBuilder;

pub struct SkiaOutline(pub PathBuilder);

impl OutlineBuilder for SkiaOutline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

/// Spoken details for selection with the keyboard. Bound the announcement
/// separately from the size of the imported chart.
pub fn summary(chart: &ChartModel, ar: bool) -> String {
    use ChartKind::*;
    let mut parts = Vec::new();
    if chart.kind == RegionMap {
        parts.push(if ar {
            MAP_AR.to_owned()
        } else {
            MAP_EN.to_owned()
        });
    }
    if let Some(s) = chart.series.first() {
        match chart.kind {
            RegionMap => {
                for (name, value) in map_entries(s).take(12) {
                    parts.push(format!("{name} · {value}"));
                }
            }
            BoxWhisker => {
                for (name, b, _) in boxes(chart).iter().take(12) {
                    let median = number(b.median);
                    let mean = number(b.mean);
                    let n = b.outliers.len();
                    parts.push(if ar {
                        format!("{name}، الوسيط {median}، المتوسط {mean}، القيم المتطرفة {n}")
                    } else {
                        format!("{name}, median {median}, mean {mean}, outliers {n}")
                    });
                }
            }
            Histogram | Pareto => {
                for (bin, value) in histogram(s, chart.kind == Pareto).into_iter().take(12) {
                    parts.push(format!("{bin} · {}", number(value)));
                }
            }
            Waterfall => {
                for step in waterfall(s).iter().take(12) {
                    let total = if ar { "الرصيد" } else { "Balance" };
                    parts.push(format!(
                        "{} {} · {total} {}",
                        category(s, step.index),
                        number(step.end - step.start),
                        number(step.end)
                    ));
                }
            }
            _ => {
                for (i, v) in points(s).take(12) {
                    let mut labels: Vec<_> = s
                        .modern
                        .parents
                        .iter()
                        .filter_map(|t| t.get(i).cloned())
                        .collect();
                    labels.push(category(s, i));
                    parts.push(format!("{} · {}", labels.join(" / "), number(v)));
                }
            }
        }
    }
    parts.join(" · ").chars().take(1500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ChartSeries {
        ChartSeries {
            cached_values: vec![8., -3., 5., 2.],
            cached_categories: ["Start", "Cost", "Total", "Sales"].map(String::from).into(),
            ..Default::default()
        }
    }

    #[test]
    fn running_changes_do_not_count_totals_twice() {
        let mut series = sample();
        series.modern.subtotals.insert(2);
        let steps = waterfall(&series);
        let ends: Vec<_> = steps.iter().map(|s| (s.start, s.end, s.color)).collect();
        assert_eq!(ends, [(0., 8., 0), (8., 5., 1), (0., 5., 2), (5., 7., 0)]);
    }

    #[test]
    fn bins_close_on_the_correct_side_and_pareto_orders_categories() {
        let mut s = sample();
        s.cached_values = vec![0., 1., 2., 2., 4.];
        s.modern.bins = Bins::Count(2);
        let counts = |s: &ChartSeries| {
            histogram(s, false)
                .into_iter()
                .map(|b| b.1)
                .collect::<Vec<_>>()
        };
        assert_eq!(counts(&s), [4., 1.]);
        s.modern.left_closed = true;
        assert_eq!(counts(&s), [2., 3.]);
        s.modern.bins = Bins::Category;
        s.cached_categories = ["أ", "ب", "أ", "ب", "ج"].map(String::from).into();
        assert_eq!(
            histogram(&s, true),
            [
                ("ج".to_owned(), 4.),
                ("ب".to_owned(), 3.),
                ("أ".to_owned(), 2.)
            ]
        );
        s.modern.bins = Bins::Automatic;
        s.cached_values = vec![12.; 30];
        assert_eq!(counts(&s), [30.]);
    }

    #[test]
    fn whiskers_stop_before_outliers() {
        let b = distribution(vec![100., 4., 2., 3., 1., 5., 6.], false).unwrap();
        assert_eq!(
            (b.low, b.q1, b.median, b.q3, b.high),
            (1., 2.5, 4., 5.5, 6.)
        );
        assert_eq!(b.outliers, [100.]);
        assert!((b.mean - 121. / 7.).abs() < 1e-8);
        let b = distribution(vec![3.], true).unwrap();
        assert_eq!((b.low, b.median, b.high), (3., 3., 3.));
    }

    #[test]
    fn rectangles_group_shared_paths_and_cover_the_parent() {
        let mut s = sample();
        s.cached_values = vec![5., 2., 3., 2.];
        s.modern
            .parents
            .push(["East", "West", "East", "West"].map(String::from).into());
        let nodes = tree(&s);
        let cells = squarify(&nodes, &nodes[0], Rect::new(0., 0., 120., 90.));
        assert_eq!(cells.len(), 2);
        assert_eq!(nodes[cells[0].0].children.len(), 2);
        assert_eq!(cells[0].1.w * cells[0].1.h, 7200.);
        assert_eq!(cells[1].1.w * cells[1].1.h, 3600.);
        assert!(!cells[0].1.intersects(cells[1].1));
    }

    #[derive(Default)]
    struct Probe(Vec<(String, Rect)>);
    impl Canvas for Probe {
        fn shape(&mut self, _: Path, _: Color, _: f32) {}
        fn label(&mut self, r: Rect, text: &str, _: bool) {
            self.0.push((text.into(), r));
        }
    }
    #[test]
    fn sheet_or_language_reverse_slots_and_keys_and_map_states_why() {
        let mut chart = ChartModel {
            kind: ChartKind::Waterfall,
            series: vec![sample()],
            show_legend: true,
            ..Default::default()
        };
        let labels = |chart: &ChartModel, rtl, ar| {
            let mut probe = Probe::default();
            draw(
                &mut probe,
                chart,
                Rect::new(0., 0., 620., 300.),
                1.,
                rtl,
                ar,
                false,
                Color::rgb(0, 0, 0),
                Color::rgb(255, 255, 255),
            );
            probe.0.into_iter().collect::<HashMap<_, _>>()
        };
        for (rtl, ar) in [(false, false), (true, false), (false, true)] {
            let l = labels(&chart, rtl, ar);
            assert_eq!(l["Start"].x > l["Sales"].x, rtl || ar);
            let (first, last) = if ar {
                ("زيادة", "المجموع")
            } else {
                ("Increase", "Total")
            };
            assert_eq!(l[first].x > l[last].x, rtl || ar);
        }
        chart.kind = ChartKind::RegionMap;
        let l = labels(&chart, true, true);
        assert!(l.contains_key(MAP_EN) && l.contains_key(MAP_AR));
        assert!(l["Cost"].x > l["-3"].x);
    }
}

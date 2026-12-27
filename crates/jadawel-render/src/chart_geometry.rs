// SPDX-License-Identifier: MPL-2.0
//! Geometry shared by the worksheet and print targets.
use super::*;
use jadawel_core::model::{ChartKind::*, ChartSeries, Errors, Trend};
type Pair = (f64, f64);
type Pixel = (f32, f32);

fn fit(data: &[Pair], trend: Trend) -> (Vec<Pair>, String, f64) {
    use Trend::*;
    let empty = || (Vec::new(), String::new(), 0.);
    if let MovingAverage(n) = trend {
        let n = n.clamp(2, 255);
        return (
            data.windows(n)
                .map(|w| (w[n - 1].0, w.iter().map(|p| p.1).sum::<f64>() / n as f64))
                .collect(),
            String::new(),
            0.,
        );
    }
    let log_x = matches!(trend, Power | Logarithmic);
    let log_y = matches!(trend, Power | Exponential);
    let samples: Vec<_> = data
        .iter()
        .copied()
        .filter(|&(x, y)| (!log_x || x > 0.) && (!log_y || y > 0.))
        .collect();
    let degree = if let Polynomial(n) = trend {
        n.clamp(2, 6) as usize
    } else {
        1
    };
    if samples.len() <= degree {
        return empty();
    }
    let transform = |x: f64| if log_x { x.ln() } else { x };
    let lo = samples.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let hi = samples
        .iter()
        .map(|p| p.0)
        .fold(f64::NEG_INFINITY, f64::max);
    if hi <= lo {
        return empty();
    }
    // Centering and scaling prevents large date serials dominating the normal equations.
    let mid = (transform(lo) + transform(hi)) * 0.5;
    let span = (transform(hi) - transform(lo)) * 0.5;
    let unit = |x| (transform(x) - mid) / span;
    let mut matrix = [[0.; 8]; 7];
    let mut sum = 0.;
    for &(x, y) in &samples {
        let y = if log_y { y.ln() } else { y };
        sum += y;
        let x = unit(x);
        for (i, row) in matrix.iter_mut().enumerate().take(degree + 1) {
            for (j, v) in row.iter_mut().enumerate().take(degree + 1) {
                *v += x.powi((i + j) as i32);
            }
            row[degree + 1] += x.powi(i as i32) * y;
        }
    }
    for i in 0..=degree {
        let pivot = (i..=degree)
            .max_by(|&a, &b| matrix[a][i].abs().total_cmp(&matrix[b][i].abs()))
            .unwrap();
        matrix.swap(i, pivot);
        let div = matrix[i][i];
        if div.abs() < 1e-12 {
            return empty();
        }
        for v in &mut matrix[i] {
            *v /= div;
        }
        let pivot = matrix[i];
        for (j, row) in matrix.iter_mut().enumerate().take(degree + 1) {
            if i != j {
                let factor = row[i];
                for (v, p) in row.iter_mut().zip(pivot) {
                    *v -= factor * p;
                }
            }
        }
    }
    let coeff: Vec<_> = matrix[..=degree]
        .iter()
        .map(|row| row[degree + 1])
        .collect();
    let eval = |x| coeff.iter().rev().fold(0., |v, c| v * unit(x) + c);
    let mut total = 0.;
    let mut residual = 0.;
    for &(x, y) in &samples {
        let y = if log_y { y.ln() } else { y };
        total += (y - sum / samples.len() as f64).powi(2);
        residual += (y - eval(x)).powi(2);
    }
    let curve = (0..=64)
        .map(|i| {
            let x = lo + (hi - lo) * i as f64 / 64.;
            let y = eval(x);
            (x, if log_y { y.exp() } else { y })
        })
        .filter(|p| p.1.is_finite())
        .collect();
    let b = coeff[1] / span;
    let a = coeff[0] - mid * b;
    let equation = match trend {
        Power => format!("y = {:.4} x^{b:.4}", a.exp()),
        Exponential => format!("y = {:.4} exp({b:.4}x)", a.exp()),
        Logarithmic => format!("y = {b:.4} ln(x) {a:+.4}"),
        Polynomial(_) => {
            let mut s = format!("t=(x−{mid:.3})/{span:.3}, y={:.3}", coeff[0]);
            for (j, c) in coeff.iter().enumerate().skip(1) {
                s.push_str(&format!(" {c:+.3}t^{j}"));
            }
            s
        }
        _ => format!("y = {b:.4}x {a:+.4}"),
    };
    (
        curve,
        equation,
        if total > 0. {
            1. - residual / total
        } else {
            1.
        },
    )
}

fn errors(s: &ChartSeries, points: &[Pair]) -> Vec<Pair> {
    let Some(err) = &s.errors else {
        return Vec::new();
    };
    let n = points.len() as f64;
    let mean = points.iter().map(|p| p.1).sum::<f64>() / n;
    let sd = (points.iter().map(|p| (p.1 - mean).powi(2)).sum::<f64>() / (n - 1.).max(1.)).sqrt();
    points
        .iter()
        .enumerate()
        .map(|(i, &(_, y))| {
            let val = match err {
                Errors::Fixed(v) => *v,
                Errors::Percentage(p) => y.abs() * p / 100.,
                Errors::Standard => sd / n.sqrt(),
                Errors::Deviation(d) => sd * d,
                Errors::Custom { plus, minus } => {
                    return (
                        minus.get(i).copied().unwrap_or_default(),
                        plus.get(i).copied().unwrap_or_default(),
                    )
                }
            };
            (val, val)
        })
        .collect()
}

impl Plot<'_, '_> {
    fn segment(&mut self, a: Pixel, b: Pixel, color: Color, width: f32) {
        let mut path = PathBuilder::new();
        path.move_to(a.0, a.1);
        path.line_to(b.0, b.1);
        self.path(path.finish(), color, width);
    }
    fn polygon(&mut self, points: &[Pixel], color: Color) {
        let mut path = PathBuilder::new();
        path.move_to(points[0].0, points[0].1);
        for &(x, y) in &points[1..] {
            path.line_to(x, y);
        }
        path.close();
        self.path(path.finish(), color, 0.);
    }
    pub(super) fn table(&mut self, body: &mut Rect, chart: &ChartModel) {
        let z = self.z;
        let n = chart
            .series
            .iter()
            .map(|s| s.cached_values.len())
            .max()
            .unwrap_or(0);
        let columns = n.min((body.w / (36. * z)) as usize);
        let rows = chart.series.len().min((body.h / (42. * z)) as usize);
        if columns == 0 || rows == 0 {
            return;
        }
        let h = 15. * z;
        body.h -= h * (rows + 1) as f32;
        let w = body.w / (columns + 1) as f32;
        for j in 0..=rows {
            let s = &chart.series[j.saturating_sub(1)];
            for i in 0..=columns {
                let x = body.x
                    + w * if self.rtl {
                        (columns - i) as f32
                    } else {
                        i as f32
                    };
                let rect = Rect::new(x, body.y + body.h + h * j as f32, w, h);
                let text = match (i, j) {
                    (0, 0) => String::new(),
                    (0, _) => s.name.clone().unwrap_or_default(),
                    (_, 0) => s.cached_categories.get(i - 1).cloned().unwrap_or_default(),
                    _ if s.missing.contains(&(i - 1)) => String::new(),
                    _ => s
                        .cached_values
                        .get(i - 1)
                        .map(ToString::to_string)
                        .unwrap_or_default(),
                };
                self.path(rounded(rect, 0., false, false), self.theme.gridline, 0.65);
                self.text(rect, &text, 7., false, HorizontalAlign::Center);
            }
        }
    }

    pub(super) fn advanced(&mut self, mut rect: Rect, chart: &ChartModel) {
        let z = self.z;
        let n = chart
            .series
            .iter()
            .map(|s| s.cached_values.len())
            .max()
            .unwrap_or(0);
        if n == 0 {
            return;
        }
        let count = chart.series.len();
        let rtl = is_from_right(chart, self.rtl);
        if let Some(legend) = Legend::cut(&mut rect, chart, z, self.rtl) {
            let colors: Vec<_> = (0..count).map(|i| self.color(i, false)).collect();
            self.names(&legend, count, |i| {
                (
                    chart.series[i].name.clone().unwrap_or_default(),
                    colors[i],
                    None,
                )
            });
        }
        let bar = chart.kind.base() == Bar;
        let stock = chart.kind.base() == StockOhlc;
        let secondary = chart.series.iter().any(|s| s.secondary);
        let xy = chart.kind.xy();
        let mut limits = [(0_f64, 0_f64); 2];
        let mut domain = (f64::INFINITY, f64::NEG_INFINITY);
        let mut totals = vec![0.; n];
        if chart.kind.percent() {
            for s in &chart.series {
                for (i, v) in s.cached_values.iter().enumerate() {
                    totals[i] += v.abs();
                }
            }
        }
        let mut sums = vec![[0.; 2]; n];
        let mut layers = Vec::new();
        for s in &chart.series {
            let range = &mut limits[usize::from(s.secondary)];
            let mut points = Vec::new();
            let mut indices = Vec::new();
            let mut bases = Vec::new();
            for (i, &v) in s.cached_values.iter().enumerate() {
                if s.missing.contains(&i) || !v.is_finite() {
                    continue;
                }
                let x = if xy {
                    s.cached_categories
                        .get(i)
                        .and_then(|v| v.parse::<f64>().ok())
                        .filter(|v| v.is_finite())
                        .unwrap_or((i + 1) as f64)
                } else {
                    (i + 1) as f64
                };
                domain.0 = domain.0.min(x);
                domain.1 = domain.1.max(x);
                let v = if chart.kind.percent() && totals[i] > 0. {
                    v / totals[i]
                } else {
                    v
                };
                let sum = &mut sums[i][usize::from(v < 0.)];
                let base = if chart.kind.stacked() { *sum } else { 0. };
                *sum = base + v;
                bases.push(base);
                indices.push(i);
                points.push((x, *sum));
                range.0 = range.0.min(*sum);
                range.1 = range.1.max(*sum);
            }
            let bars = errors(s, &points);
            for ((_, y), (minus, plus)) in points.iter().zip(&bars) {
                range.0 = range.0.min(y - minus);
                range.1 = range.1.max(y + plus);
            }
            layers.push((points, indices, bases, bars));
        }
        if !xy {
            domain = (0.5, n as f64 + 0.5);
        } else if domain.0 >= domain.1 {
            domain = (domain.0 - 1., domain.0 + 1.);
        }
        if let Some(v) = chart.look.min {
            limits[0].0 = v;
        }
        if let Some(v) = chart.look.max {
            limits[0].1 = v;
        }
        for r in &mut limits {
            if r.1 <= r.0 {
                r.1 = r.0 + 1.;
            }
        }
        let eq = chart
            .series
            .iter()
            .filter(|s| s.trend.is_some() && (s.equation || s.r_squared))
            .count();
        let header = (eq as f32 * 15. * z).min(rect.h * 0.3);
        let margin = if bar { 66. } else { 46. } * z;
        let left = rect.x + if rtl && !secondary { 4. * z } else { margin };
        let top = rect.y + header + 8. * z;
        let width = rect.w - margin - if secondary { margin } else { 8. * z };
        let height = rect.h - header - 32. * z;
        if width < 8. * z || height < 8. * z {
            return;
        }
        let slot = if bar { height } else { width } / n as f32;
        let mirror = |v: f32| if rtl { 1. - v } else { v };
        let pos = |x: f64, y: f64, axis: usize| {
            let (lo, hi) = limits[axis];
            let t = ((x - domain.0) / (domain.1 - domain.0)) as f32;
            let v = ((y.clamp(lo, hi) - lo) / (hi - lo)) as f32;
            if bar {
                (left + width * mirror(v), top + height * t)
            } else {
                (left + width * mirror(t), top + height * (1. - v))
            }
        };
        let center = HorizontalAlign::Center;
        let label = |v: f64| {
            if chart.kind.percent() {
                format!("{:.0}%", 100. * v)
            } else {
                format!("{:.2}", v)
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_owned()
            }
        };
        let radar = chart.kind == Radar;
        let polar = |x: f64, y: f64| {
            let angle = std::f32::consts::TAU * (x as f32 - 1.) / n as f32;
            let radius =
                0.45 * width.min(height) * ((y - limits[0].0) / (limits[0].1 - limits[0].0)) as f32;
            (
                left + width * 0.5 + angle.sin() * radius,
                top + height * 0.5 - angle.cos() * radius,
            )
        };
        if !radar {
            for (axis, &(lo, hi)) in limits.iter().enumerate().take(1 + usize::from(secondary)) {
                for tick in 0..=4 {
                    let v = lo + (hi - lo) * tick as f64 / 4.;
                    let (x, y) = pos(domain.0, v, axis);
                    let end = pos(domain.1, v, axis);
                    if axis == 0 && !chart.look.has_no_grid {
                        self.segment((x, y), end, self.theme.gridline, 0.8);
                    }
                    let cell = if bar {
                        Rect::new(x - 22. * z, top + height, 44. * z, 18. * z)
                    } else {
                        Rect::new(
                            if rtl ^ (axis == 1) {
                                left + width
                            } else {
                                left - margin
                            },
                            y - 8. * z,
                            margin,
                            16. * z,
                        )
                    };
                    if !chart.look.up.is_hidden {
                        self.text(cell, &label(v), 7., false, center);
                    }
                }
            }
        }
        let stride = ((if bar { 18. } else { 52. } * z / slot).ceil() as usize).max(1);
        for i in (0..if xy { 5 } else { n }).step_by(if xy { 1 } else { stride }) {
            let x = if xy {
                domain.0 + (domain.1 - domain.0) * i as f64 / 4.
            } else {
                (i + 1) as f64
            };
            let name = if xy {
                label(x)
            } else {
                chart.series[0]
                    .cached_categories
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| (i + 1).to_string())
            };
            let (a, b) = pos(x, 0., 0);
            let cell = if radar {
                let p = polar(x, limits[0].1);
                self.segment(p, polar(x, limits[0].0), self.theme.gridline, 1.);
                Rect::new(p.0 - 25. * z, p.1 - 10. * z, 50. * z, 20. * z)
            } else if bar {
                Rect::new(
                    if rtl { left + width } else { left - margin },
                    b - 9. * z,
                    margin,
                    18. * z,
                )
            } else {
                Rect::new(a - 26. * z, top + height, 52. * z, 20. * z)
            };
            if !chart.look.across.is_hidden {
                self.text(cell, &name, 7., false, center);
            }
        }
        let mut line = 0;
        let clusters = chart
            .series
            .iter()
            .filter(|s| matches!(s.group.base(), Column | Bar))
            .count()
            .max(1);
        for (j, (s, (points, indices, bases, bars))) in chart.series.iter().zip(layers).enumerate()
        {
            let axis = usize::from(s.secondary);
            let kind = if s.group == Unknown {
                chart.kind
            } else {
                s.group
            };
            let color = self.color(j, false);
            let map = |x, y| if radar { polar(x, y) } else { pos(x, y, axis) };
            if stock && kind.base() == StockOhlc {
                if j != count - 1 {
                    continue;
                }
                let get = |back: usize, i: usize| {
                    chart
                        .series
                        .get(count.checked_sub(back)?)?
                        .cached_values
                        .get(i)
                        .copied()
                };
                for (i, &close) in s.cached_values.iter().enumerate() {
                    let x = (i + 1) as f64;
                    let (Some(high), Some(low)) = (get(3, i), get(2, i)) else {
                        continue;
                    };
                    self.segment(map(x, high), map(x, low), self.muted, 1.);
                    let (a, b) = map(x, close);
                    if kind == StockOhlc {
                        if let Some(open) = get(4, i) {
                            let y = map(x, open).1;
                            let rect = Rect::new(
                                a - slot * 0.24,
                                b.min(y),
                                slot * 0.48,
                                (b - y).abs().max(z),
                            );
                            self.path(
                                rounded(rect, 0., false, false),
                                if close >= open {
                                    series_color(0, false)
                                } else {
                                    series_color(5, false)
                                },
                                0.,
                            );
                        }
                    } else {
                        self.segment((a, b), (a + slot * 0.3, b), color, 2.);
                    }
                }
                continue;
            }
            let max_size = s.sizes.iter().copied().fold(1., f64::max);
            let mut last = None;
            for (k, &(x, y)) in points.iter().enumerate() {
                let i = indices[k];
                let (a, b) = map(x, y);
                let base = map(x, bases[k]);
                let mut point = (a, b);
                match kind.base() {
                    Bar | Column => {
                        let m = if chart.kind.stacked() { 1 } else { clusters };
                        let breadth = 0.76 * slot / m as f32;
                        let offset = if m == 1 {
                            0.
                        } else {
                            (j as f32 + 0.5 - m as f32 / 2.) * breadth
                        };
                        let rect = if bar {
                            point.1 += offset;
                            Rect::new(
                                a.min(base.0),
                                point.1 - breadth * 0.5,
                                (a - base.0).abs(),
                                breadth,
                            )
                        } else {
                            point.0 += offset;
                            Rect::new(
                                point.0 - breadth * 0.5,
                                b.min(base.1),
                                breadth,
                                (b - base.1).abs(),
                            )
                        };
                        self.path(rounded(rect, 0., false, false), color, 0.);
                    }
                    Bubble => {
                        let size = s.sizes.get(i).copied().unwrap_or(1.);
                        if size > 0. {
                            self.dot(a, b, ((size / max_size).sqrt() as f32 * 16.).max(1.), color);
                        }
                    }
                    _ => {
                        if let Some(prev) = last {
                            if kind.base() == Area {
                                let before = map(points[k - 1].0, bases[k - 1]);
                                self.polygon(&[before, prev, (a, b), base], color);
                            } else if kind == ScatterSmooth {
                                let mut path = PathBuilder::new();
                                path.move_to(prev.0, prev.1);
                                let mid = (prev.0 + a) * 0.5;
                                path.cubic_to(mid, prev.1, mid, b, a, b);
                                self.path(path.finish(), color, 1.7);
                            } else if kind != Scatter {
                                self.segment(prev, (a, b), color, 1.7);
                            }
                        }
                        if kind == Surface && j > 0 {
                            if let Some(&v) = chart.series[j - 1].cached_values.get(i) {
                                self.segment(map(x, v), (a, b), self.muted, 0.8);
                            }
                        }
                        if kind.base() != Area || points.len() == 1 {
                            self.dot(a, b, 2.5, color);
                        }
                    }
                }
                last = Some((a, b));
                if let Some(&(minus, plus)) = bars.get(k) {
                    let minus = if s.error_side > 0 { 0. } else { minus };
                    let plus = if s.error_side < 0 { 0. } else { plus };
                    let horizontal = s.error_x && xy;
                    let ends = if horizontal {
                        [map(x - minus, y), map(x + plus, y)]
                    } else {
                        [map(x, y - minus), map(x, y + plus)]
                    };
                    let ends = ends.map(|(u, v)| (u + point.0 - a, v + point.1 - b));
                    self.segment(ends[0], ends[1], self.muted, 1.);
                    let (dx, dy) = if horizontal || bar {
                        (0., 3. * z)
                    } else {
                        (3. * z, 0.)
                    };
                    for (u, v) in ends {
                        self.segment((u - dx, v - dy), (u + dx, v + dy), self.muted, 1.);
                    }
                }
                if chart.look.labels == Some(true) && i % stride == 0 {
                    self.text(
                        Rect::new(point.0 - 23. * z, point.1 - 17. * z, 46. * z, 16. * z),
                        &label(y - bases[k]),
                        7.,
                        true,
                        center,
                    );
                }
            }
            if radar && points.len() > 2 {
                self.segment(map(points[0].0, points[0].1), last.unwrap(), color, 1.7);
            }
            if let Some(t) = s.trend {
                let (curve, mut eq, r2) = fit(&points, t);
                for pair in curve.windows(2) {
                    self.segment(
                        map(pair[0].0, pair[0].1),
                        map(pair[1].0, pair[1].1),
                        self.theme.accent,
                        2.,
                    );
                }
                if !eq.is_empty() && (s.equation || s.r_squared) {
                    if !s.equation {
                        eq.clear();
                    }
                    if s.r_squared {
                        eq.push_str(&format!("  R² = {r2:.4}"));
                    }
                    self.text(
                        Rect::new(rect.x, rect.y + line as f32 * 15. * z, rect.w, 15. * z),
                        &eq,
                        8.,
                        false,
                        self.start(),
                    );
                    line += 1;
                }
            }
        }
    }
}

#[test]
fn regression_uses_real_x_and_period() {
    let data = [(1., 3.), (3., 7.), (9., 19.)];
    let (line, _, r2) = fit(&data, Trend::Linear);
    assert!((line[32].1 - 11.).abs() < 1e-9);
    assert!((r2 - 1.).abs() < 1e-9);
    assert_eq!(fit(&data, Trend::MovingAverage(2)).0, [(3., 5.), (9., 13.)]);
    assert!(fit(&[(0., 1.), (0., 2.)], Trend::Linear).0.is_empty());
}

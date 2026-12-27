// SPDX-License-Identifier: MPL-2.0
//! Regression and additive exponential smoothing.
use super::*;
use CellError::{Div0, Na, Num, Value};

fn number(x: f64) -> CellValue {
    finite(x).map_or_else(CellValue::Error, CellValue::Number)
}

impl EvalCtx<'_, '_> {
    #[tracing::instrument(level="trace",skip_all,fields(function=name,arguments=args.len()))]
    pub(in crate::formula::eval) fn regression(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Attempt<Grid> {
        if !(1..=4).contains(&args.len()) {
            return Err(Value);
        }
        let (shape, mut ys) = self.block_of(wb, at, &args[0])?;
        if name != "LINEST" {
            for y in &mut ys {
                if *y <= 0. {
                    return Err(Num);
                }
                *y = y.ln()
            }
        }
        let n = ys.len();
        if n == 0 {
            return Err(Na);
        }
        let given = |i: usize| args.get(i).filter(|x| **x != Expr::Missing);
        let constant = self.setting(wb, at, args, if name == "GROWTH" { 3 } else { 2 }, 1.)? != 0.;
        let (size, x) = match given(1) {
            Some(arg) => self.block_of(wb, at, arg)?,
            None => (shape, (1..=n).map(|i| i as f64).collect()),
        };
        let down = shape.1 == 1;
        let width = if size == shape {
            1
        } else if down && size.0 == n {
            size.1
        } else if shape.0 == 1 && size.1 == n {
            size.0
        } else {
            return Err(Na);
        };
        if width == 0 || width > 255 {
            return Err(Num);
        }
        let column = |j: usize| {
            (0..n)
                .map(|i| x[if down { i * width + j } else { j * n + i }])
                .collect::<Vec<_>>()
        };
        let cols = width + 1;
        let mut coef = vec![0.; cols];
        let mut basis = Vec::new();
        // Predict on unit vectors to get the original coefficients and their covariance.
        for j in (0..cols).rev() {
            if j == width && !constant {
                continue;
            }
            if let Some(error) = self.charge_work(((n + cols) * (1 + 2 * basis.len())) as u64) {
                return Err(error);
            }
            let mut unit = vec![0.; cols];
            unit[j] = 1.;
            let values = if j == width { vec![1.; n] } else { column(j) };
            project(&ys, &mut coef, &mut basis, values, unit)?;
        }
        if name == "GROWTH" {
            let (target, new) = match given(2) {
                Some(arg) => self.block_of(wb, at, arg)?,
                None => (size, x),
            };
            if width > 1
                && if down {
                    target.1 != width
                } else {
                    target.0 != width
                }
            {
                return Err(Na);
            }
            let m = new.len() / width;
            let (rows, columns) = if width == 1 {
                target
            } else if down {
                (m, 1)
            } else {
                (1, m)
            };
            let cells = (0..m)
                .map(|i| {
                    let y = coef[width]
                        + (0..width)
                            .map(|j| coef[j] * new[if down { i * width + j } else { j * m + i }])
                            .sum::<f64>();
                    number(y.exp())
                })
                .collect();
            return Ok(Grid::new(rows, columns, cells));
        }
        let stats = self.setting(wb, at, args, 3, 0.)? != 0.;
        let rows = if stats { 5 } else { 1 };
        let mut out = vec![CellValue::Error(Na); rows * cols];
        let order = (0..width).rev().chain(std::iter::once(width));
        for (i, j) in order.clone().enumerate() {
            out[i] = number(if name == "LOGEST" {
                coef[j].exp()
            } else {
                coef[j]
            })
        }
        if stats {
            let mean = if constant {
                ys.iter().sum::<f64>() / n as f64
            } else {
                0.
            };
            let total = ys.iter().map(|y| (y - mean).powi(2)).sum::<f64>();
            let mut residual = ys;
            for (q, _) in &basis {
                let dot = q.iter().zip(&residual).map(|(a, b)| a * b).sum::<f64>();
                for (y, v) in residual.iter_mut().zip(q) {
                    *y -= dot * v
                }
            }
            let ss = residual.iter().map(|v| v * v).sum::<f64>();
            let reg = total - ss;
            let df = (n - basis.len()) as f64;
            let mse = ss / df;
            let ratio = |x: f64, y: f64| {
                if y == 0. {
                    CellValue::Error(Div0)
                } else {
                    number(x / y)
                }
            };
            for (i, j) in order.enumerate() {
                if j != width || constant {
                    out[cols + i] =
                        number((mse * basis.iter().map(|(_, v)| v[j] * v[j]).sum::<f64>()).sqrt())
                }
            }
            out[2 * cols] = ratio(reg, total);
            out[2 * cols + 1] = number(mse.sqrt());
            out[3 * cols] = ratio(reg, mse * (basis.len() - usize::from(constant)) as f64);
            out[3 * cols + 1] = number(df);
            out[4 * cols] = number(reg);
            out[4 * cols + 1] = number(ss);
        }
        Ok(Grid::new(rows, cols, out))
    }

    pub(super) fn ets(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Attempt<f64> {
        let interval = name.ends_with("CONFINT");
        let stat = name.ends_with("STAT");
        let period_only = name.ends_with("SEASONALITY");
        let i = usize::from(!stat && !period_only);
        let opt = if period_only {
            2
        } else {
            3 + usize::from(interval)
        };
        if args.len() < if period_only { 2 } else { 3 }
            || args.len() > opt + if period_only { 2 } else { 3 }
        {
            return Err(Value);
        }
        let mut points = self.pairs_of(wb, at, &args[i + 1], &args[i])?;
        if points.len() < 2 {
            return Err(Na);
        }
        let season = if period_only {
            1.
        } else {
            self.setting(wb, at, args, opt, 1.)?
        };
        let next = opt + usize::from(!period_only);
        let fill = self.setting(wb, at, args, next, 1.)?;
        let agg = self.setting(wb, at, args, next + 1, 1.)?;
        if !(0.0..=8784.).contains(&season)
            || season.fract() != 0.
            || !(fill == 0. || fill == 1.)
            || !(1.0..=7.).contains(&agg)
            || agg.fract() != 0.
        {
            return Err(Num);
        }
        points.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut series = Vec::new();
        for group in points.chunk_by(|a, b| a.0 == b.0) {
            let n = group.len();
            let sum = group.iter().map(|p| p.1).sum::<f64>();
            let y = match agg as usize {
                2 | 3 => n as f64,
                4 => group[n - 1].1,
                5 => (group[(n - 1) / 2].1 + group[n / 2].1) / 2.,
                6 => group[0].1,
                7 => sum,
                _ => sum / n as f64,
            };
            series.push((group[0].0, y));
        }
        let step = series
            .windows(2)
            .map(|w| w[1].0 - w[0].0)
            .fold(f64::INFINITY, f64::min);
        if !step.is_finite() || step <= 0. {
            return Err(Num);
        }
        let mut data = vec![series[0].1];
        for w in series.windows(2) {
            let distance = (w[1].0 - w[0].0) / step;
            let k = distance.round() as usize;
            if (distance - k as f64).abs() > 1e-7
                || k > series.len() * 2
                || data.len() + k > series.len() * 10 / 7
            {
                return Err(Num);
            }
            for j in 1..k {
                data.push(if fill == 0. {
                    0.
                } else {
                    w[0].1 + (w[1].1 - w[0].1) * j as f64 / k as f64
                })
            }
            data.push(w[1].1);
        }
        let n = data.len();
        let limit = 8784.min(n / 2);
        let work = if season == 1. { limit } else { 0 };
        if let Some(error) = self.charge_work(n as u64 * (work as u64 + 128)) {
            return Err(error);
        }
        let period = if season == 1. {
            detect(&data, limit)
        } else {
            season as usize
        };
        if period_only {
            return Ok(period as f64);
        }
        if period > n / 2 {
            return Err(Num);
        }
        let (model, params) = fit(&data, period);
        if stat {
            let kind = self.single_number(wb, at, &args[2])?;
            if kind.fract() != 0. {
                return Err(Num);
            }
            return Ok(match kind as usize {
                1..=3 => params[kind as usize - 1],
                4 => model.mae / positive_scale(&data)?,
                5 => model.smape,
                6 => model.mae,
                7 => model.rmse,
                8 => step,
                _ => return Err(Num),
            });
        }
        let target = self.single_number(wb, at, &args[0])?;
        let horizon = (target - series[series.len() - 1].0) / step;
        if horizon < 0. {
            return Err(Num);
        }
        if interval {
            let level = self.setting(wb, at, args, 3, 0.95)?;
            if !(0.0..1.).contains(&level) {
                return Err(Num);
            }
            let h = (horizon - 1.).max(0.);
            let [a, b, g] = params;
            let variance = 1.
                + h * a * a
                + a * b * h * (h + 1.)
                + b * b * h * (h + 1.) * (2. * h + 1.) / 6.
                + if period > 0 {
                    (h / period as f64).floor() * g * g
                } else {
                    0.
                };
            return Ok(-probability::z((1. - level) / 2.)? * model.rmse * variance.sqrt());
        }
        let seasonal = if period == 0 {
            0.
        } else {
            model.seasons[(n % period + (horizon.round() as usize) % period + period - 1) % period]
        };
        Ok(model.level + model.trend * horizon + seasonal)
    }
}

fn positive_scale(data: &[f64]) -> Attempt<f64> {
    let sum = data.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>();
    if sum == 0. {
        return Err(Div0);
    }
    Ok(sum / (data.len() - 1) as f64)
}

// Compare first differences, so that a linear trend alone is never seasonal.
fn detect(data: &[f64], limit: usize) -> usize {
    let diff = data.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>();
    let mean = diff.iter().sum::<f64>() / diff.len() as f64;
    let mut best = diff.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / diff.len() as f64;
    let mut period = 0;
    for lag in 2..=limit {
        let mse = diff
            .iter()
            .zip(&diff[lag..])
            .map(|(a, b)| (a - b).powi(2))
            .sum::<f64>()
            / (diff.len() - lag) as f64;
        if mse < best * 0.95 {
            period = lag;
            best = mse
        }
    }
    period
}

struct Model {
    level: f64,
    trend: f64,
    seasons: Vec<f64>,
    mae: f64,
    rmse: f64,
    smape: f64,
}

// Additive innovations update the level, slope and the current seasonal slot.
// Fit smoothing weights by bounded coordinate search on one-step squared errors.
fn fit(data: &[f64], period: usize) -> (Model, [f64; 3]) {
    let p = period.max(1);
    let slope = data
        .iter()
        .zip(&data[p..])
        .take(p)
        .map(|(a, b)| b - a)
        .sum::<f64>()
        / (p * p) as f64;
    let initial = data[..p].iter().sum::<f64>() / p as f64 - slope * (p - 1) as f64 / 2.;
    let run = |[a, b, g]: [f64; 3]| {
        let mut seasons = data[..p]
            .iter()
            .enumerate()
            .map(|(i, y)| y - initial - slope * i as f64)
            .collect::<Vec<_>>();
        let (mut level, mut trend) = (initial - slope, slope);
        let (mut abs, mut squares, mut relative) = (0., 0., 0.);
        for (i, y) in data.iter().enumerate() {
            let predicted = level + trend + seasons[i % p];
            let error = y - predicted;
            level += trend + a * error;
            trend += b * error;
            seasons[i % p] += g * error;
            abs += error.abs();
            squares += error * error;
            let scale = y.abs() + predicted.abs();
            if scale > 0. {
                relative += 2. * error.abs() / scale
            }
        }
        let n = data.len() as f64;
        Model {
            level,
            trend,
            seasons,
            mae: abs / n,
            rmse: (squares / n).sqrt(),
            smape: relative / n,
        }
    };
    let mut params = [0.5, 0.1, if period == 0 { 0. } else { 0.1 }];
    let mut best = run(params);
    let mut delta = 0.25;
    for _ in 0..18 {
        for i in 0..if period == 0 { 2 } else { 3 } {
            for step in [-delta, delta] {
                let mut candidate = params;
                candidate[i] += step;
                if candidate[i] < 0.
                    || candidate[0] > 1.
                    || candidate[1] > candidate[0]
                    || candidate[2] > 1. - candidate[0]
                {
                    continue;
                }
                let model = run(candidate);
                if model.rmse < best.rmse {
                    best = model;
                    params = candidate
                }
            }
        }
        delta *= 0.5;
    }
    (best, params)
}

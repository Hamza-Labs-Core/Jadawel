// SPDX-License-Identifier: MPL-2.0
use super::*;
const FUNCTIONS: &[&str] = &[
    "BETA.DIST",
    "BETA.INV",
    "BETADIST",
    "BETAINV",
    "BINOM.DIST",
    "BINOM.DIST.RANGE",
    "BINOM.INV",
    "BINOMDIST",
    "CHIDIST",
    "CHIINV",
    "CHISQ.DIST",
    "CHISQ.DIST.RT",
    "CHISQ.INV",
    "CHISQ.INV.RT",
    "CHISQ.TEST",
    "CHITEST",
    "CONFIDENCE",
    "CONFIDENCE.NORM",
    "CONFIDENCE.T",
    "CRITBINOM",
    "EXPON.DIST",
    "EXPONDIST",
    "F.DIST",
    "F.DIST.RT",
    "F.INV",
    "F.INV.RT",
    "F.TEST",
    "FDIST",
    "FINV",
    "FISHER",
    "FISHERINV",
    "FORECAST.ETS",
    "FORECAST.ETS.CONFINT",
    "FORECAST.ETS.SEASONALITY",
    "FORECAST.ETS.STAT",
    "FTEST",
    "GAMMA",
    "GAMMA.DIST",
    "GAMMA.INV",
    "GAMMADIST",
    "GAMMAINV",
    "GAMMALN",
    "GAMMALN.PRECISE",
    "GAUSS",
    "GROWTH",
    "HYPGEOM.DIST",
    "HYPGEOMDIST",
    "KURT",
    "LINEST",
    "LOGEST",
    "LOGINV",
    "LOGNORM.DIST",
    "LOGNORM.INV",
    "LOGNORMDIST",
    "NEGBINOM.DIST",
    "NEGBINOMDIST",
    "NORM.DIST",
    "NORM.INV",
    "NORM.S.DIST",
    "NORM.S.INV",
    "NORMDIST",
    "NORMINV",
    "NORMSDIST",
    "NORMSINV",
    "PERMUT",
    "PERMUTATIONA",
    "PHI",
    "POISSON",
    "POISSON.DIST",
    "PROB",
    "SKEW",
    "SKEW.P",
    "STANDARDIZE",
    "STEYX",
    "T.DIST",
    "T.DIST.2T",
    "T.DIST.RT",
    "T.INV",
    "T.INV.2T",
    "T.TEST",
    "TDIST",
    "TINV",
    "TTEST",
    "WEIBULL",
    "WEIBULL.DIST",
    "Z.TEST",
    "ZTEST",
];
pub(super) fn handles(name: &str) -> bool {
    FUNCTIONS.binary_search(&name).is_ok()
}
fn canonical(name: &str) -> &str {
    match name {
        "NORMDIST" => "NORM.DIST",
        "NORMINV" => "NORM.INV",
        "NORMSINV" => "NORM.S.INV",
        "LOGINV" => "LOGNORM.INV",
        "TINV" => "T.INV.2T",
        "FDIST" => "F.DIST.RT",
        "FINV" => "F.INV.RT",
        "CHIDIST" => "CHISQ.DIST.RT",
        "CHIINV" => "CHISQ.INV.RT",
        "BETAINV" => "BETA.INV",
        "GAMMALN.PRECISE" => "GAMMALN",
        "GAMMADIST" => "GAMMA.DIST",
        "GAMMAINV" => "GAMMA.INV",
        "EXPONDIST" => "EXPON.DIST",
        "WEIBULL" => "WEIBULL.DIST",
        "BINOMDIST" => "BINOM.DIST",
        "CRITBINOM" => "BINOM.INV",
        "POISSON" => "POISSON.DIST",
        "CONFIDENCE" => "CONFIDENCE.NORM",
        "ZTEST" => "Z.TEST",
        "TTEST" => "T.TEST",
        "FTEST" => "F.TEST",
        "CHITEST" => "CHISQ.TEST",
        _ => name,
    }
}

use statrs::distribution::{
    Beta, Binomial, Continuous, ContinuousCDF, Discrete, DiscreteCDF, Hypergeometric,
    NegativeBinomial, Poisson, StudentsT,
};
use statrs::function::{
    beta::checked_beta_reg,
    gamma::{checked_gamma_lr, checked_gamma_ur},
};
use CellError::{Div0, Na, Num, Value};
fn valid(ok: bool) -> Attempt<()> {
    ok.then_some(()).ok_or(Num)
}
fn unit(x: f64) -> bool {
    (0.0..=1.0).contains(&x)
}
fn positive(x: f64) -> Attempt<f64> {
    valid(x > 0.)?;
    Ok(x)
}
fn df(x: f64) -> Attempt<f64> {
    valid((1.0..1e10).contains(&x))?;
    Ok(x.trunc())
}
pub(super) fn normal(x: f64) -> f64 {
    libm::erfc(-x / std::f64::consts::SQRT_2) * 0.5
}
fn density(x: f64) -> f64 {
    (-0.5 * x * x).exp() / (2. * std::f64::consts::PI).sqrt()
}

// Bisect positive IEEE values in bit order. This covers subnormal quantiles and
// very long tails in at most 63 steps, without an arbitrary initial bracket.
fn inverse(p: f64, upper: bool, tail: impl Fn(f64) -> Attempt<f64>) -> Attempt<f64> {
    valid(unit(p))?;
    if p == if upper { 1. } else { 0. } {
        return Ok(0.);
    }
    valid(p > 0. && p < 1.)?;
    let (mut lo, mut hi) = (0u64, f64::INFINITY.to_bits());
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        let v = finite(tail(f64::from_bits(mid))?)?;
        if if upper { v > p } else { v < p } {
            lo = mid
        } else {
            hi = mid
        }
    }
    finite(f64::from_bits(hi))
}
// Invert the smaller tail so that a near-one cumulative probability
// does not erase significant digits in the search.
fn quantile(p: f64, right: bool, tail: impl Fn(f64, bool) -> Attempt<f64>) -> Attempt<f64> {
    let (target, upper) = if p > 0.5 {
        (1. - p, !right)
    } else {
        (p, right)
    };
    inverse(target, upper, |x| tail(x, upper))
}

pub(super) fn z(p: f64) -> Attempt<f64> {
    if p == 0.5 {
        return Ok(0.);
    }
    let q = inverse(p.min(1. - p), true, |x| Ok(normal(-x)))?;
    Ok(if p < 0.5 { -q } else { q })
}
fn student(x: f64, n: f64) -> Attempt<f64> {
    let ratio = x * x / n;
    // Around zero the usual n/(n+x²) rounds to one.
    if ratio < 0.5 {
        let centre = checked_beta_reg(0.5, n / 2., ratio / (1. + ratio)).map_err(|_| Num)?;
        Ok(0.5 - 0.5 * centre.copysign(x))
    } else {
        let tail = 0.5 * checked_beta_reg(n / 2., 0.5, 1. / (1. + ratio)).map_err(|_| Num)?;
        Ok(if x < 0. { 1. - tail } else { tail })
    }
}
fn critical(p: f64, n: f64) -> Attempt<f64> {
    if p == 0.5 {
        return Ok(0.);
    }
    let q = inverse(p.min(1. - p), true, |x| student(x, n))?;
    Ok(if p < 0.5 { -q } else { q })
}
fn fisher(x: f64, a: f64, b: f64, right: bool) -> Attempt<f64> {
    if right {
        checked_beta_reg(b / 2., a / 2., 1. / (1. + x * (a / b)))
    } else {
        checked_beta_reg(a / 2., b / 2., 1. / (1. + (b / a) / x))
    }
    .map_err(|_| Num)
}
fn gamma_tail(x: f64, a: f64, right: bool) -> Attempt<f64> {
    // At enormous shapes the recurrence can stop advancing in binary64.
    valid(a <= 1e12)?;
    if x == 0. {
        return Ok(if right { 1. } else { 0. });
    }
    if x.is_infinite() {
        return Ok(if right { 0. } else { 1. });
    }
    // The library treats inputs within machine epsilon of zero as zero.
    // The first terms of the lower incomplete gamma series retain small tails.
    if x < 1e-8 {
        let lower = (a * x.ln() - x - libm::lgamma(a + 1.)).exp() * (1. + x / (a + 1.));
        return Ok(if right { 1. - lower } else { lower });
    }
    if right {
        checked_gamma_ur(a, x)
    } else {
        checked_gamma_lr(a, x)
    }
    .map_err(|_| Num)
}
fn count(x: f64) -> Attempt<u64> {
    valid((0.0..=1e12).contains(&x))?;
    Ok(x as u64)
}
fn distribution(name: &str, v: &[f64]) -> Attempt<f64> {
    let mut args = [0.; 6];
    if v.is_empty() || v.len() > args.len() {
        return Err(Value);
    }
    args[..v.len()].copy_from_slice(v);
    let [x, a, b, c, d, _] = args;
    let n = v.len();
    let right = name.ends_with(".RT");
    let inv = name.contains(".INV");
    let result = match (name, n) {
        ("PHI", 1) => density(x),
        ("GAUSS", 1) => 0.5 * libm::erf(x / std::f64::consts::SQRT_2),
        ("FISHER", 1) => x.atanh(),
        ("FISHERINV", 1) => x.tanh(),
        ("STANDARDIZE", 3) => (x - a) / positive(b)?,
        ("GAMMA", 1) => {
            valid(x > 0. || x.fract() != 0.)?;
            libm::tgamma(x)
        }
        ("GAMMALN", 1) => libm::lgamma(positive(x)?),
        ("NORM.S.DIST", 2) | ("NORMSDIST", 1) => {
            if n == 1 || a != 0. {
                normal(x)
            } else {
                density(x)
            }
        }
        ("NORM.S.INV", 1) => z(x)?,
        ("NORM.DIST" | "LOGNORM.DIST", 4) | ("LOGNORMDIST", 3) => {
            let log = name.starts_with("LOG");
            let t = (if log { positive(x)?.ln() } else { x } - a) / positive(b)?;
            if n == 3 || c != 0. {
                normal(t)
            } else {
                density(t) / b / if log { x } else { 1. }
            }
        }
        ("NORM.INV" | "LOGNORM.INV", 3) => {
            let y = a + positive(b)? * z(x)?;
            if name.starts_with("LOG") {
                y.exp()
            } else {
                y
            }
        }
        ("T.DIST", 3) | ("T.DIST.RT" | "T.DIST.2T", 2) | ("TDIST", 3) => {
            let f = df(a)?;
            match name {
                "T.DIST" if b == 0. => StudentsT::new(0., 1., f).map_err(|_| Num)?.pdf(x),
                "T.DIST" => student(-x, f)?,
                "T.DIST.RT" => student(x, f)?,
                _ => {
                    let tails = if name == "TDIST" { b.trunc() } else { 2. };
                    valid(x >= 0. && (tails == 1. || tails == 2.))?;
                    tails * student(x, f)?
                }
            }
        }
        ("T.INV" | "T.INV.2T", 2) => {
            valid(unit(x))?;
            if name.ends_with("2T") {
                -critical(x / 2., df(a)?)?
            } else {
                critical(x, df(a)?)?
            }
        }
        ("CONFIDENCE.NORM" | "CONFIDENCE.T", 3) => {
            valid(x > 0. && x < 1. && b >= 1.)?;
            let size = b.trunc();
            let q = if name == "CONFIDENCE.T" {
                if size == 1. {
                    return Err(Div0);
                }
                -critical(x / 2., size - 1.)?
            } else {
                -z(x / 2.)?
            };
            q * positive(a)? / size.sqrt()
        }
        ("F.DIST", 4) | ("F.DIST.RT" | "F.INV" | "F.INV.RT", 3) => {
            let (u, w) = (df(a)?, df(b)?);
            valid(x >= 0.)?;
            if inv {
                quantile(x, right, |t, upper| fisher(t, u, w, upper))?
            } else if right || c != 0. {
                fisher(x, u, w, right)?
            } else if x == 0. {
                if u < 2. {
                    return Err(Num);
                }
                if u == 2. {
                    1.
                } else {
                    0.
                }
            } else {
                let h = u / 2.;
                let k = w / 2.;
                (h * (u / w).ln() + (h - 1.) * x.ln()
                    - (h + k) * (x * u / w).ln_1p()
                    - statrs::function::beta::ln_beta(h, k))
                .exp()
            }
        }
        ("CHISQ.DIST", 3)
        | ("CHISQ.DIST.RT" | "CHISQ.INV" | "CHISQ.INV.RT", 2)
        | ("GAMMA.DIST", 4)
        | ("GAMMA.INV", 3) => {
            let (shape, scale, cum) = if name.starts_with("CHI") {
                (df(a)? / 2., 2., b)
            } else {
                (positive(a)?, positive(b)?, c)
            };
            valid(x >= 0.)?;
            if inv {
                quantile(x, right, |t, upper| gamma_tail(t, shape, upper))? * scale
            } else if right || cum != 0. {
                gamma_tail(x / scale, shape, right)?
            } else if x == 0. {
                if shape < 1. {
                    return Err(Num);
                }
                if shape == 1. {
                    1. / scale
                } else {
                    0.
                }
            } else {
                let y = x / scale;
                ((shape - 1.) * y.ln() - y - libm::lgamma(shape)).exp() / scale
            }
        }
        ("BETA.DIST", 4..=6) | ("BETADIST" | "BETA.INV", 3..=5) => {
            let start = if name == "BETA.DIST" { 4 } else { 3 };
            let lo = v.get(start).copied().unwrap_or(0.);
            let span = positive(v.get(start + 1).copied().unwrap_or(1.) - lo)?;
            let beta = Beta::new(positive(a)?, positive(b)?).map_err(|_| Num)?;
            if inv {
                valid(unit(x))?;
                lo + span
                    * if x == 1. {
                        1.
                    } else {
                        quantile(x, false, |t, upper| {
                            Ok(if upper { beta.sf(t) } else { beta.cdf(t) })
                        })?
                    }
            } else {
                let y = (x - lo) / span;
                valid(unit(y))?;
                if start == 3 || c != 0. {
                    beta.cdf(y)
                } else {
                    beta.pdf(y) / span
                }
            }
        }
        ("EXPON.DIST", 3) | ("WEIBULL.DIST", 4) => {
            valid(x >= 0.)?;
            let (shape, scale, cum) = if n == 3 {
                (1., 1. / positive(a)?, b)
            } else {
                (positive(a)?, positive(b)?, c)
            };
            let y = x / scale;
            let t = -y.powf(shape);
            if cum != 0. {
                -t.exp_m1()
            } else {
                shape / scale * y.powf(shape - 1.) * t.exp()
            }
        }
        ("PERMUT" | "PERMUTATIONA", 2) => {
            let (m, k) = (count(x)?, count(a)?);
            if name == "PERMUTATIONA" {
                (m as f64).powf(k as f64)
            } else {
                valid(k <= m && k <= 170)?;
                (0..k).map(|i| (m - i) as f64).product()
            }
        }
        ("BINOM.DIST", 4) | ("BINOM.DIST.RANGE", 3..=4) | ("BINOM.INV", 3) => {
            let (m, p) = if name == "BINOM.DIST" {
                (count(a)?, b)
            } else {
                (count(x)?, a)
            };
            valid(unit(p))?;
            let bin = Binomial::new(p, m).map_err(|_| Num)?;
            if inv {
                valid(unit(b))?;
                let (mut low, mut high) = (0, m);
                while low < high {
                    let mid = (low + high) / 2;
                    if bin.cdf(mid) < b {
                        low = mid + 1
                    } else {
                        high = mid
                    }
                }
                low as f64
            } else if name == "BINOM.DIST" {
                let k = count(x)?;
                valid(k <= m)?;
                return Ok(if c != 0. { bin.cdf(k) } else { bin.pmf(k) });
            } else {
                let l = count(b)?;
                let h = if n == 3 { l } else { count(c)? };
                valid(l <= h && h <= m)?;
                return Ok(if l == h {
                    bin.pmf(l)
                } else if l == 0 {
                    bin.cdf(h)
                } else if l as f64 > m as f64 * p {
                    bin.sf(l - 1) - bin.sf(h)
                } else {
                    bin.cdf(h) - bin.cdf(l - 1)
                });
            }
        }
        ("POISSON.DIST", 3) => {
            let k = count(x)?;
            if a == 0. {
                if k == 0 || b != 0. {
                    1.
                } else {
                    0.
                }
            } else {
                let dist = Poisson::new(positive(a)?).map_err(|_| Num)?;
                if b != 0. {
                    dist.cdf(k)
                } else {
                    dist.pmf(k)
                }
            }
        }
        ("NEGBINOM.DIST", 4) | ("NEGBINOMDIST", 3) => {
            let k = count(x)?;
            valid(a >= 1. && unit(b))?;
            if b == 1. {
                if k == 0 || c != 0. {
                    1.
                } else {
                    0.
                }
            } else if b == 0. {
                0.
            } else {
                let dist = NegativeBinomial::new(a.trunc(), b).map_err(|_| Num)?;
                if c != 0. {
                    dist.cdf(k)
                } else {
                    dist.pmf(k)
                }
            }
        }
        ("HYPGEOM.DIST", 5) | ("HYPGEOMDIST", 4) => {
            let (k, s, r, m) = (count(x)?, count(a)?, count(b)?, count(c)?);
            valid(s > 0 && r > 0 && s <= m && r <= m && k <= s.min(r) && k + m >= s + r)?;
            let dist = Hypergeometric::new(m, r, s).map_err(|_| Num)?;
            if d != 0. {
                dist.cdf(k)
            } else {
                dist.pmf(k)
            }
        }
        _ => return Err(Value),
    };
    finite(result)
}

impl EvalCtx<'_, '_> {
    pub(super) fn probability(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Attempt<f64> {
        let name = canonical(name);
        match (name, args.len()) {
            ("SKEW" | "SKEW.P" | "KURT", _) => {
                let mut data = Vec::new();
                for arg in args {
                    data.extend(self.list_of(wb, at, arg)?)
                }
                let s = Spread::of(&data);
                let n = s.count;
                if n < 3. || s.squares == 0. || (name == "KURT" && n < 4.) {
                    return Err(Div0);
                }
                let sd = s.variance(name != "SKEW.P")?.sqrt();
                let moment = data
                    .iter()
                    .map(|x| ((x - s.mean) / sd).powi(if name == "KURT" { 4 } else { 3 }))
                    .sum::<f64>();
                Ok(match name {
                    "SKEW.P" => moment / n,
                    "SKEW" => n * moment / ((n - 1.) * (n - 2.)),
                    _ => {
                        (n * (n + 1.) * moment / (n - 1.) - 3. * (n - 1.).powi(2))
                            / ((n - 2.) * (n - 3.))
                    }
                })
            }
            ("Z.TEST", 2..=3) => {
                let s = Spread::of(&self.list_of(wb, at, &args[0])?);
                if s.count == 0. {
                    return Err(Na);
                }
                let mean = self.single_number(wb, at, &args[1])?;
                let sd = if args.len() == 3 {
                    self.single_number(wb, at, &args[2])?
                } else {
                    s.variance(true)?.sqrt()
                };
                if sd <= 0. {
                    return Err(Div0);
                }
                Ok(normal((mean - s.mean) * s.count.sqrt() / sd))
            }
            ("F.TEST", 2) | ("T.TEST", 4) => {
                let tails = self.setting(wb, at, args, 2, 2.)?.trunc();
                let kind = self.setting(wb, at, args, 3, 2.)?.trunc();
                valid((tails == 1. || tails == 2.) && (1.0..=3.).contains(&kind))?;
                if kind == 1. {
                    let pairs = self.pairs_of(wb, at, &args[0], &args[1])?;
                    let diffs = pairs.iter().map(|(x, y)| x - y).collect::<Vec<_>>();
                    let s = Spread::of(&diffs);
                    let se = (s.variance(true)? / s.count).sqrt();
                    if se == 0. {
                        return Err(Div0);
                    }
                    return Ok(tails * student(s.mean.abs() / se, s.count - 1.)?);
                }
                let a = Spread::of(&self.list_of(wb, at, &args[0])?);
                let b = Spread::of(&self.list_of(wb, at, &args[1])?);
                let (u, v) = (a.variance(true)?, b.variance(true)?);
                let (m, n) = (a.count, b.count);
                if name == "F.TEST" {
                    if u == 0. || v == 0. {
                        return Err(Div0);
                    }
                    return Ok(2.
                        * fisher(u / v, m - 1., n - 1., true)?.min(fisher(
                            u / v,
                            m - 1.,
                            n - 1.,
                            false,
                        )?));
                }
                let (var, degrees) = if kind == 2. {
                    let df = m + n - 2.;
                    ((a.squares + b.squares) / df * (1. / m + 1. / n), df)
                } else {
                    let (x, y) = (u / m, v / n);
                    (
                        x + y,
                        (x + y).powi(2) / (x * x / (m - 1.) + y * y / (n - 1.)),
                    )
                };
                if var == 0. {
                    return Err(Div0);
                }
                Ok(tails * student((a.mean - b.mean).abs() / var.sqrt(), degrees)?)
            }
            ("CHISQ.TEST", 2) => {
                let ((r, c), a) = self.block_of(wb, at, &args[0])?;
                let (shape, b) = self.block_of(wb, at, &args[1])?;
                if shape != (r, c) || a.len() < 2 {
                    return Err(Na);
                }
                let degrees = if r == 1 || c == 1 {
                    a.len() - 1
                } else {
                    (r - 1) * (c - 1)
                };
                let mut sum = 0.;
                for (x, y) in a.iter().zip(b) {
                    if y == 0. {
                        return Err(Div0);
                    }
                    sum += (x - y).powi(2) / positive(y)?
                }
                gamma_tail(sum / 2., degrees as f64 / 2., true)
            }
            ("PROB", 2..=4) => {
                let pairs = self.pairs_of(wb, at, &args[0], &args[1])?;
                let lo = self.setting(wb, at, args, 2, 0.)?;
                let hi = self.setting(wb, at, args, 3, lo)?;
                valid(
                    pairs.iter().all(|&(_, p)| p > 0. && unit(p))
                        && (pairs.iter().map(|p| p.1).sum::<f64>() - 1.).abs() < 1e-12,
                )?;
                Ok(pairs
                    .iter()
                    .filter(|p| p.0 >= lo && p.0 <= hi)
                    .map(|p| p.1)
                    .sum())
            }
            ("STEYX", 2) => {
                let pairs = self.pairs_of(wb, at, &args[0], &args[1])?;
                let line = Line::of(pairs.iter().copied());
                if line.count < 3. {
                    return Err(Div0);
                }
                let slope = line.slope()?;
                Ok((pairs
                    .iter()
                    .map(|(y, x)| (y - line.mean.0 - slope * (x - line.mean.1)).powi(2))
                    .sum::<f64>()
                    / (line.count - 2.))
                    .sqrt())
            }
            ("LINEST" | "LOGEST" | "GROWTH", _) => {
                let value = self.regression(wb, at, name, args)?.first();
                self.coerce_number(wb, &value)
            }
            (s, _) if s.starts_with("FORECAST.ETS") => self.ets(wb, at, name, args),
            _ => {
                if args.len() > 6 {
                    return Err(Value);
                }
                let mut v = Vec::with_capacity(args.len());
                for (i, arg) in args.iter().enumerate() {
                    v.push(if *arg == Expr::Missing {
                        if matches!((name, i), ("BETA.DIST", 5) | ("BETADIST" | "BETA.INV", 4)) {
                            1.
                        } else {
                            0.
                        }
                    } else {
                        self.single_number(wb, at, arg)?
                    });
                }
                if name == "HYPGEOM.DIST" && v.len() == 5 && v[4] != 0. {
                    if let Some(error) = self.charge_work(count(v[0])?.saturating_add(1)) {
                        return Err(error);
                    }
                }
                distribution(name, &v)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registry_is_sorted() {
        assert!(FUNCTIONS.windows(2).all(|w| w[0] < w[1]));
        for name in FUNCTIONS {
            assert!(
                crate::formula::functions::function(name).is_some(),
                "{name}"
            );
        }
    }
    #[test]
    fn direct_tails_survive_rounding() {
        for p in [1e-100, 1e-20, 0.01, 0.25] {
            let q = z(p).unwrap();
            assert!((normal(q) / p - 1.).abs() < 1e-11);
            let f = inverse(p, true, |x| fisher(x, 2., 2., true)).unwrap();
            assert!((f * p / (1. - p) - 1.).abs() < 1e-10);
        }
    }
}

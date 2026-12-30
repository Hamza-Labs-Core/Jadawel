// SPDX-License-Identifier: MPL-2.0
//! Periodic payments, discounted cash flows and depreciation.
use super::*;
use CellError::Value;

fn divide(x: f64, y: f64) -> Attempt<f64> {
    if y == 0. {
        Err(Div0)
    } else {
        Ok(x / y)
    }
}

// Growth minus one, preserving precision for very small periodic rates.
fn growth(rate: f64, n: f64) -> f64 {
    if rate > -1. {
        (n * rate.ln_1p()).exp_m1()
    } else {
        (1. + rate).powf(n) - 1.
    }
}

fn series(rate: f64, n: f64) -> f64 {
    if rate == 0. {
        n
    } else {
        growth(rate, n) / rate
    }
}

fn payment(rate: f64, n: f64, pv: f64, fv: f64, due: f64) -> Attempt<f64> {
    if rate > 0. {
        let discount = (-n * rate.ln_1p()).exp();
        divide(pv + fv * discount, series(rate, -n) * (1. + due * rate))
    } else {
        divide(
            -pv * (1. + growth(rate, n)) - fv,
            series(rate, n) * (1. + due * rate),
        )
    }
}

pub(super) fn annuity(name: &str, a: [f64; 9]) -> Attempt<f64> {
    let [r, n, p, q, t, u, ..] = a;
    let due = if t == 0. { 0. } else { 1. };
    match name {
        "PMT" => payment(r, n, p, q, due),
        "PV" if r > 0. => Ok(p * (1. + r * due) * series(r, -n) - q * (-n * r.ln_1p()).exp()),
        "PV" => divide(-q - p * (1. + r * due) * series(r, n), 1. + growth(r, n)),
        "FV" => Ok(-q * (1. + growth(r, n)) - p * (1. + r * due) * series(r, n)),
        "NPER" if r == 0. => divide(-p - q, n),
        "NPER" => {
            let offset = n * (1. + r * due);
            let change = divide(-(p + q) * r, p * r + offset)?;
            require(r > -1. && change > -1.)?;
            Ok(change.ln_1p() / r.ln_1p())
        }
        "IPMT" | "PPMT" => {
            let (period, periods, pv, fv) = (n, p, q, t);
            require(period >= 1. && period <= periods)?;
            let due = if u == 0. { 0. } else { 1. };
            let pay = payment(r, periods, pv, fv, due)?;
            let interest = if due == 1. && period == 1. {
                0.
            } else if r > 0. {
                // Discount remaining payments to avoid subtracting two large accumulated balances.
                let remaining = periods - period + 1.;
                let discount = (-remaining * r.ln_1p()).exp();
                r * (fv * discount / (1. + r * due) - pay * series(r, -remaining))
            } else {
                let elapsed = period - 1.;
                -r * (pv * (1. + growth(r, elapsed)) / (1. + r * due) + pay * series(r, elapsed))
            };
            Ok(if name == "IPMT" {
                interest
            } else {
                pay - interest
            })
        }
        "CUMPRINC" | "CUMIPMT" => {
            let (start, end) = (q.trunc(), t.trunc());
            require(
                r > 0. && n > 0. && p > 0. && q >= 1. && q <= t && t <= n && (u == 0. || u == 1.),
            )?;
            let pay = payment(r, n, p, 0., u)?;
            // Principal installments form a geometric progression after the initial advance.
            let first = start.max(1. + u);
            let count = end - first + 1.;
            let advance = if start == 1. && u == 1. { pay } else { 0. };
            let principal = advance - pay * series(r, -count) * ((end - n) * r.ln_1p()).exp();
            Ok(if name == "CUMPRINC" {
                principal
            } else {
                pay * (end - start + 1.) - principal
            })
        }
        "RATE" => {
            let (periods, pay, pv, fv) = (r, n, p, q);
            require(periods > 0. && mixed(&[pay, pv, fv]))?;
            // Discount to today so long mortgages do not overflow at the initial guess.
            solve(u, 20, |rate| {
                let discount = (-periods * rate.ln_1p()).exp();
                let slope = -periods * discount / (1. + rate);
                let factor = -series(rate, -periods);
                let derivative = if rate.abs() * periods.max(1.) < 1e-8 {
                    -periods * (periods + 1.) / 2.
                } else {
                    (-slope - factor) / rate
                };
                let rent = pay * (1. + due * rate);
                Ok((
                    pv + fv * discount + rent * factor,
                    fv * slope + pay * due * factor + rent * derivative,
                ))
            })
        }
        "EFFECT" | "NOMINAL" => {
            let times = n.trunc();
            require(r > 0. && times >= 1.)?;
            Ok(if name == "EFFECT" {
                growth(r / times, times)
            } else {
                times * growth(r, 1. / times)
            })
        }
        "RRI" => {
            require(r > 0. && n != 0. && p / n >= 0.)?;
            Ok((p / n).powf(1. / r) - 1.)
        }
        "PDURATION" => {
            require(r > 0. && n > 0. && p > 0.)?;
            Ok((p.ln() - n.ln()) / r.ln_1p())
        }
        _ => Err(Value),
    }
}

fn mixed(values: &[f64]) -> bool {
    values.iter().any(|x| *x < 0.) && values.iter().any(|x| *x > 0.)
}

// Prefer the Newton step near the supplied guess (there can be several roots).
// Retain opposite signs for bisection if a step leaves the bracket.
fn solve(
    mut x: f64,
    limit: usize,
    mut evaluate: impl FnMut(f64) -> Attempt<(f64, f64)>,
) -> Attempt<f64> {
    require(x > -1.)?;
    let mut previous: Option<(f64, f64)> = None;
    let (mut positive, mut negative) = (None, None);
    for _ in 0..limit {
        let (y, slope) = evaluate(x)?;
        require(y.is_finite())?;
        if y == 0. {
            return Ok(x);
        }
        if y > 0. {
            positive = Some(x);
        } else {
            negative = Some(x);
        }
        let mut next = x - y / slope;
        if !next.is_finite() || next <= -1. {
            if let Some((last, value)) = previous {
                next = x - y * (x - last) / (y - value);
            }
        }
        if let (Some(a), Some(b)) = (positive, negative) {
            if !(next >= a.min(b) && next <= a.max(b)) {
                next = a.midpoint(b);
            }
        } else if !next.is_finite() || next <= -1. {
            next = if x > 0. { 0. } else { x.midpoint(-1.) };
        }
        if (next - x).abs() <= 1e-12 * (1. + x.abs()) {
            require(next > -1. && slope.is_finite() && slope != 0. && (y / slope).abs() < 1e-8)?;
            return Ok(next);
        }
        previous = Some((x, y));
        x = next;
    }
    Err(Num)
}

impl EvalCtx<'_, '_> {
    pub(super) fn cash_flows(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Attempt<f64> {
        let (s, row, col) = at;
        if name == "FVSCHEDULE" {
            let mut total = self.date_number(wb, at, &args[0])?;
            for cell in self.collect_arg_values(wb, s, row, col, &args[1], false) {
                match cell {
                    CellValue::Number(rate) => total *= 1. + rate,
                    CellValue::Empty => (),
                    CellValue::Error(e) => return Err(e),
                    _ => return Err(Value),
                }
            }
            return Ok(total);
        }
        if name == "NPV" {
            let rate = self.date_number(wb, at, &args[0])?;
            let flows = self.numeric_args(wb, s, row, col, &args[1..])?;
            return flows
                .into_iter()
                .rev()
                .try_fold(0., |pv, x| divide(pv + x, 1. + rate));
        }
        let dated = matches!(name, "XIRR" | "XNPV");
        let index = usize::from(name == "XNPV");
        let mut years = Vec::new();
        let flows = if dated {
            let mut values = self.collect_arg_values(wb, s, row, col, &args[index], true);
            let mut dates = self.collect_arg_values(wb, s, row, col, &args[index + 1], true);
            let size = |range: RangeKey| (range.3 - range.1, range.4 - range.2);
            let sizes = [&args[index], &args[index + 1]]
                .map(|arg| self.resolve_range_bounds(wb, at, arg).map(size));
            if sizes[0].is_some() && sizes[0] == sizes[1] {
                // One of them has data where the other is blank.
                let len = values.len().max(dates.len());
                values.resize(len, CellValue::Empty);
                dates.resize(len, CellValue::Empty);
            }
            require(!values.is_empty() && values.len() == dates.len())?;
            let mut first = None;
            let mut amounts = Vec::with_capacity(values.len());
            for (amount, date) in values.into_iter().zip(dates) {
                amounts.push(match amount {
                    CellValue::Number(x) => x,
                    CellValue::Error(e) => return Err(e),
                    _ => return Err(Value),
                });
                let serial = self.as_date_number(wb, &date)?;
                let day = to_day(serial, wb.date_1904).map_err(|_| Value)?;
                let elapsed = day - *first.get_or_insert(day);
                require(elapsed >= 0)?;
                years.push(elapsed as f64 / 365.);
            }
            amounts
        } else {
            self.numeric_args(wb, s, row, col, &args[..1])?
        };
        if name == "MIRR" {
            let finance = self.date_number(wb, at, &args[1])?;
            let reinvest = self.date_number(wb, at, &args[2])?;
            if !mixed(&flows) || finance == -1. || reinvest == -1. {
                return Err(Div0);
            }
            let cost = flows
                .iter()
                .rev()
                .fold(0., |acc, x| acc / (1. + finance) - x.min(0.));
            let proceeds = flows
                .iter()
                .fold(0., |acc, x| acc * (1. + reinvest) + x.max(0.));
            return Ok(divide(proceeds, cost)?.powf(1. / (flows.len() - 1) as f64) - 1.);
        }
        if name == "XNPV" {
            let rate = self.date_number(wb, at, &args[0])?;
            if rate == -1. {
                return Err(Div0);
            }
            return Ok(flows
                .iter()
                .zip(years)
                .map(|(x, t)| x / (1. + rate).powf(t))
                .sum());
        }
        require(mixed(&flows) && (!dated || years.iter().any(|t| *t > 0.)))?;
        let guess = match args.get(if dated { 2 } else { 1 }) {
            None | Some(Expr::Missing) => 0.1,
            Some(arg) => self.date_number(wb, at, arg)?,
        };
        solve(guess, if dated { 100 } else { 20 }, |rate| {
            if let Some(e) = self.charge_work(flows.len() as u64) {
                return Err(e);
            }
            let (mut value, mut slope) = (0., 0.);
            for (i, x) in flows.iter().enumerate() {
                let t = if dated { years[i] } else { i as f64 };
                let term = x / (1. + rate).powf(t);
                value += term;
                slope -= t * term / (1. + rate);
            }
            Ok((value, slope))
        })
    }
}

pub(super) fn asset(ctx: &mut EvalCtx<'_, '_>, name: &str, a: [f64; 9]) -> Attempt<f64> {
    let [cost, salvage, life, period, option, factor, no_switch, ..] = a;
    if name == "SLN" {
        return divide(cost - salvage, life);
    }
    require(life > 0.)?;
    if name == "SYD" {
        require(period > 0. && period <= life)?;
        return Ok((cost - salvage) * 2. * (life - period + 1.) / life / (life + 1.));
    }
    require(cost >= 0. && salvage >= 0.)?;
    if name == "DB" {
        let months = option.trunc();
        let period = period.trunc();
        let last = if months < 12. { life + 1. } else { life };
        require((1. ..=12.).contains(&months) && period >= 1. && period <= last)?;
        if cost == 0. {
            return Ok(0.);
        }
        let rate = ((1. - (salvage / cost).powf(1. / life)) * 1000.).round() / 1000.;
        let first = cost * rate * months / 12.;
        if period == 1. {
            return Ok(first);
        }
        let book = (cost - first) * (1. - rate).powf(period - 2.);
        return Ok(book
            * rate
            * if period > life {
                (12. - months) / 12.
            } else {
                1.
            });
    }
    if name == "DDB" {
        require(period > 0. && period <= life && option > 0.)?;
        let rate = (option / life).min(1.);
        let book = cost * (1. - rate).powf((period - 1.).max(0.));
        return Ok((book * rate).min(book - salvage).max(0.));
    }
    let (start, end) = (period, option);
    require(start >= 0. && start <= end && end <= life && factor > 0.)?;
    let mut book = cost;
    let mut total = 0.;
    for i in 0..end.ceil() as u64 {
        if book <= salvage {
            break;
        }
        if let Some(e) = ctx.tick() {
            return Err(e);
        }
        let i = i as f64;
        let declining = book * (factor / life);
        let straight = (book - salvage) / (life - i);
        let amount = if no_switch == 0. {
            declining.max(straight)
        } else {
            declining
        };
        let amount = amount.min(book - salvage);
        // Prorate only the overlap. The next period starts with the full period charged.
        total += amount * (end.min(i + 1.) - start.max(i)).max(0.);
        book -= amount;
    }
    Ok(total)
}

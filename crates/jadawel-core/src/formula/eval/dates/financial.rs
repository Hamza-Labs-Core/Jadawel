// SPDX-License-Identifier: MPL-2.0
//! Securities use the same serial dates and day conventions as YEARFRAC.
mod loans;
use super::*;
use CellError::{Div0, Num};

impl EvalCtx<'_, '_> {
    pub(in crate::formula::eval) fn financial(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> CellValue {
        let (min, max) = match name {
            "PMT" | "PV" | "FV" | "NPER" => (3, 5),
            "IPMT" | "PPMT" => (4, 6),
            "CUMIPMT" | "CUMPRINC" => (6, 6),
            "RATE" => (3, 6),
            "NPV" => (2, 255),
            "IRR" => (1, 2),
            "XIRR" => (2, 3),
            "MIRR" | "XNPV" | "RRI" | "PDURATION" | "SLN" => (3, 3),
            "SYD" => (4, 4),
            "DB" | "DDB" => (4, 5),
            "VDB" => (5, 7),
            "EFFECT" | "NOMINAL" | "FVSCHEDULE" | "DOLLARDE" | "DOLLARFR" => (2, 2),
            "ISPMT" => (4, 4),
            "TBILLPRICE" | "TBILLYIELD" | "TBILLEQ" => (3, 3),
            "ACCRINT" => (6, 8),
            "ACCRINTM" => (3, 5),
            "DURATION" | "MDURATION" | "PRICEMAT" | "YIELDMAT" => (5, 6),
            "PRICE" | "YIELD" | "AMORDEGRC" | "AMORLINC" => (6, 7),
            "ODDFPRICE" | "ODDFYIELD" => (8, 9),
            "ODDLPRICE" | "ODDLYIELD" => (7, 8),
            _ if name.starts_with("COUP") => (3, 4),
            _ => (4, 5),
        };
        if !(min..=max).contains(&args.len()) {
            return CellValue::Error(CellError::Value);
        }
        let result = self.financial_result(wb, at, name, args);
        match result {
            Ok(n) if n.is_finite() => CellValue::Number(n),
            Ok(_) => CellValue::Error(Num),
            Err(e) => {
                tracing::trace!(function = name, "Invalid financial terms");
                CellValue::Error(e)
            }
        }
    }

    fn financial_result(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Attempt<f64> {
        let mut a = [0.; 9];
        match name {
            "NPV" | "IRR" | "MIRR" | "XNPV" | "XIRR" | "FVSCHEDULE" => {
                return self.cash_flows(wb, at, name, args)
            }
            "RATE" => a[5] = 0.1,
            "DB" => a[4] = 12.,
            "DDB" => a[4] = 2.,
            "VDB" => a[5] = 2.,
            "ACCRINT" => {
                a[4] = 1000.;
                a[7] = 1.;
            }
            "ACCRINTM" => a[3] = 1000.,
            _ => (),
        }
        for (i, arg) in args.iter().enumerate() {
            if *arg == Expr::Missing {
                continue;
            }
            match self.date_number(wb, at, arg) {
                Ok(n) if n.is_finite() => a[i] = n,
                Ok(_) => return Err(Num),
                Err(e) => return Err(e),
            }
        }
        match name {
            "PMT" | "IPMT" | "PPMT" | "PV" | "FV" | "NPER" | "RATE" | "CUMIPMT" | "CUMPRINC"
            | "NOMINAL" | "EFFECT" | "RRI" | "PDURATION" => loans::annuity(name, a),
            "SLN" | "SYD" | "DB" | "DDB" | "VDB" => loans::asset(self, name, a),
            _ => calculate(self, name, a, wb.date_1904),
        }
    }
}

fn require(valid: bool) -> Attempt<()> {
    if valid {
        Ok(())
    } else {
        Err(Num)
    }
}

#[derive(Clone, Copy)]
struct Basis(u8);
impl Basis {
    fn new(n: f64) -> Attempt<Self> {
        require((0. ..=4.).contains(&n.trunc()))?;
        Ok(Self(n as u8))
    }
    fn days(self, start: i64, end: i64) -> f64 {
        (match self.0 {
            0 => days_360_us(parts(start), parts(end)),
            4 => days_360_europe(parts(start), parts(end)),
            _ => end - start,
        }) as f64
    }
    fn years(self, start: i64, end: i64) -> f64 {
        let year = match self.0 {
            1 => mean_year(parts(start), parts(end)),
            3 => 365.,
            _ => 360.,
        };
        self.days(start, end) / year
    }
}

fn calculate(ctx: &mut EvalCtx<'_, '_>, name: &str, a: [f64; 9], epoch: bool) -> Attempt<f64> {
    let date = |i: usize| to_day(a[i], epoch);
    match name {
        "DOLLARDE" | "DOLLARFR" => {
            require(a[1] >= 0.)?;
            let denominator = a[1].trunc();
            if denominator == 0. {
                return Err(Div0);
            }
            let scale = 10_f64.powf(denominator.log10().ceil()) / denominator;
            return Ok(a[0].trunc()
                + a[0].fract()
                    * if name == "DOLLARDE" {
                        scale
                    } else {
                        scale.recip()
                    });
        }
        "ISPMT" => {
            return if a[2] == 0. {
                Err(Div0)
            } else {
                Ok(a[3] * a[0] * (a[1] / a[2] - 1.))
            }
        }
        "AMORLINC" | "AMORDEGRC" => {
            let (purchase, end) = (date(1)?, date(2)?);
            let basis = Basis::new(a[6])?;
            require(purchase <= end && basis.0 != 2)?;
            return depreciation(ctx, name, a, basis.years(purchase, end));
        }
        "ACCRINT" => {
            let (issue, first, settle) = (date(0)?, date(1)?, date(2)?);
            require(issue < settle && a[3] > 0. && a[4] > 0.)?;
            let schedule = Schedule::new(first, a[5], a[6])?;
            let start = if a[7] == 0. && settle > first {
                first
            } else {
                issue
            };
            return Ok(a[3] * a[4] / schedule.freq() * schedule.periods(start, settle)?);
        }
        _ => (),
    }
    let (s, m) = (date(0)?, date(1)?);
    require(s < m)?;
    match name {
        "TBILLEQ" | "TBILLPRICE" | "TBILLYIELD" => bill(name, (m - s) as f64, a[2]),
        "ACCRINTM" | "DISC" | "INTRATE" | "PRICEDISC" | "RECEIVED" | "YIELDDISC" => {
            let (x, y) = (a[2], a[3]);
            require(x > 0. && y > 0.)?;
            let t = Basis::new(a[4])?.years(s, m);
            match name {
                "ACCRINTM" => Ok(x * y * t),
                "PRICEDISC" => Ok(y * (1. - x * t)),
                "RECEIVED" => {
                    require(y * t < 1.)?;
                    Ok(x / (1. - y * t))
                }
                _ if t == 0. => Err(Div0),
                "DISC" => Ok((y - x) / y / t),
                _ => Ok((y - x) / x / t),
            }
        }
        "PRICEMAT" | "YIELDMAT" => {
            let issue = date(2)?;
            let b = Basis::new(a[5])?;
            require(issue < s && a[3] >= 0. && a[4] >= 0.)?;
            let gross = 100. * (1. + a[3] * b.years(issue, m));
            let accrued = 100. * a[3] * b.years(issue, s);
            let t = b.years(s, m);
            if name == "PRICEMAT" {
                Ok(gross / (1. + a[4] * t) - accrued)
            } else {
                require(a[4] > 0.)?;
                Ok((gross / (a[4] + accrued) - 1.) / t)
            }
        }
        "ODDLPRICE" | "ODDLYIELD" => {
            let last = date(2)?;
            require(last < s && a[3] >= 0. && a[4] >= 0. && a[5] > 0.)?;
            let sch = Schedule::new(last, a[6], a[7])?;
            let coupon = 100. * a[3] / sch.freq();
            let gross = a[5] + coupon * sch.periods(last, m)?;
            let accrued = coupon * sch.periods(last, s)?;
            let t = sch.periods(s, m)? / sch.freq();
            if name == "ODDLPRICE" {
                Ok(gross / (1. + a[4] * t) - accrued)
            } else {
                require(a[4] > 0.)?;
                Ok((gross / (a[4] + accrued) - 1.) / t)
            }
        }
        "ODDFPRICE" | "ODDFYIELD" => {
            let (issue, first) = (date(2)?, date(3)?);
            require(issue < s && s < first && first < m)?;
            let sch = Schedule::new(m, a[7], a[8])?;
            let index = sch.index(first)?;
            require(sch.at(index)? == first)?;
            let flows = Flows {
                count: 1 - index,
                delay: sch.periods(s, first)?,
                first: sch.periods(issue, first)?,
                accrued: sch.periods(issue, s)?,
                coupon: 100. * a[4] / sch.freq(),
                redemption: a[6],
                frequency: sch.freq(),
            };
            flows.quote(ctx, name, a[5])
        }
        _ => {
            let i = match name {
                "PRICE" | "YIELD" => 5,
                "DURATION" | "MDURATION" => 4,
                _ => 2,
            };
            let sch = Schedule::new(m, a[i], a[i + 1])?;
            let index = sch.index(s)?;
            let prev = sch.at(index)?;
            let next = sch.at(index + 1)?;
            let length = sch.length(prev, next);
            let elapsed = sch.basis.days(prev, s);
            let remaining = if matches!(sch.basis.0, 0 | 4) {
                length - elapsed
            } else {
                (next - s) as f64
            };
            match name {
                "COUPPCD" => from_day(Some(prev), epoch),
                "COUPNCD" => from_day(Some(next), epoch),
                "COUPDAYS" => Ok(length),
                "COUPDAYBS" => Ok(elapsed),
                "COUPDAYSNC" => Ok(remaining),
                "COUPNUM" => Ok(-index as f64),
                _ => {
                    let duration = matches!(name, "DURATION" | "MDURATION");
                    let flows = Flows {
                        count: -index,
                        delay: remaining / length,
                        first: 1.,
                        accrued: elapsed / length,
                        coupon: 100. * a[2] / sch.freq(),
                        redemption: if duration { 100. } else { a[4] },
                        frequency: sch.freq(),
                    };
                    flows.quote(ctx, name, a[3])
                }
            }
        }
    }
}

fn bill(name: &str, days: f64, x: f64) -> Attempt<f64> {
    require(days <= 365. && x > 0.)?;
    if name == "TBILLYIELD" {
        return Ok((100. - x) / x * 360. / days);
    }
    let price = 1. - x * days / 360.;
    require(price > 0.)?;
    if name == "TBILLPRICE" {
        return Ok(100. * price);
    }
    if days <= 182. {
        return Ok(365. * x / (360. * price));
    }
    // Longer bills are quoted on a semiannual bond-equivalent basis.
    let t = days / 365.;
    let gain = price.recip() - 1.;
    Ok(2. * gain / (t + (t * t + (2. * t - 1.) * gain).sqrt()))
}

/// Offset each coupon directly from its anchor so a short February never
/// permanently changes a payment on the 30th or the last day of the month.
struct Schedule {
    anchor: (i32, u32, u32),
    months: i64,
    basis: Basis,
}
impl Schedule {
    fn new(anchor: i64, frequency: f64, basis: f64) -> Attempt<Self> {
        let freq = frequency.trunc() as i64;
        require(matches!(freq, 1 | 2 | 4))?;
        Ok(Self {
            anchor: parts(anchor),
            months: 12 / freq,
            basis: Basis::new(basis)?,
        })
    }
    fn freq(&self) -> f64 {
        (12 / self.months) as f64
    }
    fn at(&self, index: i64) -> Attempt<i64> {
        let (y, m, last) = months_later(self.anchor, index * self.months)?;
        let (ay, am, ad) = self.anchor;
        let day = if ad == month_length(ay, am) {
            last
        } else {
            last.min(ad)
        };
        day_of(y, m, day).ok_or(Num)
    }
    /// Index of the most recent coupon, including a coupon on this date.
    fn index(&self, date: i64) -> Attempt<i64> {
        let (y, m, _) = parts(date);
        let months = 12 * i64::from(y - self.anchor.0) + i64::from(m) - i64::from(self.anchor.1);
        let i = months.div_euclid(self.months);
        Ok(if self.at(i)? > date { i - 1 } else { i })
    }
    fn length(&self, start: i64, end: i64) -> f64 {
        match self.basis.0 {
            1 => (end - start) as f64,
            3 => 365. / self.freq(),
            _ => 360. / self.freq(),
        }
    }
    /// Only the two end periods can be incomplete.
    fn periods(&self, start: i64, end: i64) -> Attempt<f64> {
        let (i, j) = (self.index(start)?, self.index(end)?);
        let (left, right) = (self.at(i)?, self.at(i + 1)?);
        if i == j {
            return Ok(self.basis.days(start, end) / self.length(left, right));
        }
        let front = if start == left {
            1.
        } else {
            self.basis.days(start, right) / self.length(left, right)
        };
        let last = self.at(j)?;
        let back = if end == last {
            0.
        } else {
            self.basis.days(last, end) / self.length(last, self.at(j + 1)?)
        };
        Ok(front + (j - i - 1) as f64 + back)
    }
}

struct Flows {
    count: i64,
    delay: f64,
    first: f64,
    accrued: f64,
    coupon: f64,
    redemption: f64,
    frequency: f64,
}
impl Flows {
    fn quote(&self, ctx: &mut EvalCtx<'_, '_>, name: &str, x: f64) -> Attempt<f64> {
        require(self.coupon >= 0. && self.redemption > 0. && self.delay > 0.)?;
        if matches!(name, "YIELD" | "ODDFYIELD") {
            require(x > 0.)?;
            if self.count == 1 {
                return Ok(self.frequency
                    * ((self.redemption + self.coupon) / (x + self.accrued * self.coupon) - 1.)
                    / self.delay);
            }
            return self.solve(x);
        }
        require(x >= 0.)?;
        if matches!(name, "DURATION" | "MDURATION") {
            let factor = 1. + x / self.frequency;
            let mut amount = self.redemption;
            let mut weighted = 0.;
            // Work backwards, measuring time in coupon periods.
            for _ in 1..self.count {
                if let Some(error) = ctx.tick() {
                    return Err(error);
                }
                amount += self.coupon;
                weighted = (weighted + amount) / factor;
                amount /= factor;
            }
            let years = (self.delay + weighted / (amount + self.coupon)) / self.frequency;
            return Ok(if name == "MDURATION" {
                years / factor
            } else {
                years
            });
        }
        Ok(self.price(x))
    }

    fn price(&self, y: f64) -> f64 {
        let rate = y / self.frequency;
        let accrued = self.coupon * self.accrued;
        if self.count == 1 {
            return (self.redemption + self.coupon) / (1. + rate * self.delay) - accrued;
        }
        // Sum the level coupons as an annuity. exp_m1 retains precision near par.
        let log = rate.ln_1p();
        let n = (self.count - 1) as f64;
        let annuity = if rate == 0. {
            n
        } else {
            -(-n * log).exp_m1() / rate
        };
        let at_first = self.coupon * (self.first + annuity) + self.redemption * (-n * log).exp();
        at_first * (-self.delay * log).exp() - accrued
    }

    fn solve(&self, target: f64) -> Attempt<f64> {
        // A positive cash flow stream decreases monotonically above -frequency.
        let mut low = -self.frequency;
        let mut high = 1.;
        for _ in 0..128 {
            if self.price(high) <= target {
                break;
            }
            high *= 2.;
        }
        require(self.price(high) <= target)?;
        for _ in 0..100 {
            let mid = (low + high) / 2.;
            let price = self.price(mid);
            if (price - target).abs() <= 1e-13 * target {
                return Ok(mid);
            }
            if price > target {
                low = mid;
            } else {
                high = mid;
            }
        }
        let result = (low + high) / 2.;
        require((self.price(result) - target).abs() <= 1e-8 * target)?;
        Ok(result)
    }
}

fn depreciation(ctx: &mut EvalCtx<'_, '_>, name: &str, a: [f64; 9], fraction: f64) -> Attempt<f64> {
    let (cost, salvage, period, rate) = (a[0], a[3], a[4].trunc(), a[5]);
    require(cost >= 0. && salvage >= 0. && salvage <= cost && period >= 0. && rate > 0.)?;
    let total = cost - salvage;
    if name == "AMORLINC" {
        let annual = cost * rate;
        let first = annual * fraction;
        return Ok(if period == 0. {
            first.min(total)
        } else {
            (total - first - annual * (period - 1.)).max(0.).min(annual)
        });
    }
    let life = rate.recip();
    require(life >= 3.)?;
    let coefficient = if life < 5. {
        1.5
    } else if life <= 6. {
        2.
    } else {
        2.5
    };
    let accelerated = coefficient * rate;
    let first = (cost * accelerated * fraction).round().min(total);
    if period == 0. {
        return Ok(first);
    }
    let mut book = cost - first;
    // The final two periods split the outstanding book value.
    for i in 1..=period as u64 {
        if let Some(error) = ctx.tick() {
            return Err(error);
        }
        let amount = (book * accelerated).round();
        if amount == 0. {
            return Ok(0.);
        }
        if book - amount < salvage {
            return Ok(if period - i as f64 <= 1. {
                (book / 2.).round()
            } else {
                0.
            });
        }
        if i as f64 == period {
            return Ok(amount);
        }
        book -= amount;
    }
    Ok(0.)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quasi_coupons_keep_the_anchor_day() {
        let day = |m, d| day_of(2024, m, d).unwrap();
        let sch = Schedule::new(day(8, 30), 2., 1.).unwrap();
        assert_eq!(sch.at(-1), Ok(day(2, 29)));
        assert_eq!(sch.at(0), Ok(day(8, 30)));
        assert_eq!(sch.index(day(2, 28)), Ok(-2));
        assert_eq!(sch.index(day(2, 29)), Ok(-1));
        assert_eq!(sch.periods(day(2, 29), day(8, 30)), Ok(1.));
    }
    #[test]
    fn us_and_european_february_rules_differ() {
        let start = day_of(2024, 2, 29).unwrap();
        let end = day_of(2024, 3, 30).unwrap();
        for (basis, days) in [30., 30., 30., 30., 31.].into_iter().enumerate() {
            assert_eq!(Basis(basis as u8).days(start, end), days);
        }
    }
    #[test]
    fn yield_handles_premiums_and_a_single_remaining_payment() {
        let flows = Flows {
            count: 4,
            delay: 0.5,
            first: 1.,
            accrued: 0.5,
            coupon: 2.,
            redemption: 100.,
            frequency: 2.,
        };
        assert!((flows.solve(flows.price(-0.01)).unwrap() + 0.01).abs() < 1e-10);
        let last = Flows { count: 1, ..flows };
        assert!((last.price(0.08) - (102. / 1.02 - 1.)).abs() < 1e-10);
    }
}

// SPDX-License-Identifier: MPL-2.0
//! Math and trigonometry. Range arguments retain their shape until reduction.
use super::{lookup::Attempt, *};

pub(super) const SCALAR: &[&str] = &[
    "RAND",
    "RANDBETWEEN",
    "MROUND",
    "QUOTIENT",
    "EVEN",
    "ODD",
    "CEILING",
    "FLOOR",
    "CEILING.MATH",
    "FLOOR.MATH",
    "CEILING.PRECISE",
    "FLOOR.PRECISE",
    "ISO.CEILING",
    "FACT",
    "FACTDOUBLE",
    "COMBIN",
    "COMBINA",
    "SQRTPI",
    "ROMAN",
    "ARABIC",
    "BASE",
    "DECIMAL",
    "SIN",
    "COS",
    "TAN",
    "ASIN",
    "ACOS",
    "ATAN",
    "ATAN2",
    "SINH",
    "COSH",
    "TANH",
    "ASINH",
    "ACOSH",
    "ATANH",
    "SEC",
    "SECH",
    "CSC",
    "CSCH",
    "COT",
    "COTH",
    "ACOT",
    "ACOTH",
    "RADIANS",
    "DEGREES",
];
pub(super) const REDUCE: &[&str] = &[
    "SUMSQ",
    "SUMX2MY2",
    "SUMX2PY2",
    "SUMXMY2",
    "MULTINOMIAL",
    "GCD",
    "LCM",
    "MDETERM",
];

pub(super) fn number(n: f64) -> Attempt<CellValue> {
    if n.is_finite() {
        Ok(CellValue::Number(n + 0.))
    } else {
        Err(CellError::Num)
    }
}

impl EvalCtx<'_, '_> {
    /// SplitMix64, keyed by position and call order. Each pass through a cell
    /// starts at the same draw until the workbook receives a new seed.
    pub(super) fn random_part(&mut self, at: CellCoord) -> f64 {
        let place = ((at.0 as u64) << 40) ^ (u64::from(at.1) << 16) ^ u64::from(at.2);
        self.draw = self.draw.wrapping_add(1);
        let mut bits = (self.seed ^ place.wrapping_mul(0xD1B5_4A32_D192_ED03))
            .wrapping_add(self.draw.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        bits ^= bits >> 31;
        (bits >> 11) as f64 / (1u64 << 53) as f64
    }

    pub(super) fn math(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Attempt<CellValue> {
        let (min, max) = match name {
            "RAND" => (0, 0),
            "BASE" => (2, 3),
            "ROMAN" | "ISO.CEILING" | "CEILING.PRECISE" | "FLOOR.PRECISE" => (1, 2),
            "CEILING.MATH" | "FLOOR.MATH" => (1, 3),
            "RANDBETWEEN" | "MROUND" | "QUOTIENT" | "CEILING" | "FLOOR" | "COMBIN" | "COMBINA"
            | "ATAN2" | "DECIMAL" | "SUMX2MY2" | "SUMX2PY2" | "SUMXMY2" => (2, 2),
            "SUMSQ" | "MULTINOMIAL" | "GCD" | "LCM" => (1, 255),
            "SERIESSUM" => (4, 4),
            _ => (1, 1),
        };
        if !(min..=max).contains(&args.len()) {
            return Err(CellError::Value);
        }
        match name {
            "RAND" => return number(self.random_part(at)),
            "MDETERM" => return Ok(self.matrix(wb, at, name, args)?.first()),
            "ARABIC" | "DECIMAL" => {
                let text = self.value(wb, at, &args[0])?.to_plain_string();
                if name == "ARABIC" {
                    return number(arabic(&text)?);
                }
                let base = radix(self.single_number(wb, at, &args[1])?)?;
                let digits = text.trim_start();
                if digits.len() > 255 {
                    return Err(CellError::Num);
                }
                return number(digits.chars().try_fold(0., |n, c| {
                    c.to_digit(base)
                        .map(|d| n * f64::from(base) + f64::from(d))
                        .ok_or(CellError::Num)
                })?);
            }
            "SUMSQ" | "MULTINOMIAL" | "GCD" | "LCM" => {
                let values = self.numeric_args(wb, at.0, at.1, at.2, args)?;
                return number(reduce(name, &values)?);
            }
            "SUMX2MY2" | "SUMX2PY2" | "SUMXMY2" => {
                let a = self.grid(wb, at, &args[0]);
                let b = self.grid(wb, at, &args[1]);
                let mut sum = 0.;
                for (x, y, is_many) in self.beside_each_other(&a, &b)? {
                    // Also beside a text an error is the result.
                    self.unsupported |= can_be_error(&x) || can_be_error(&y);
                    match (x, y) {
                        (CellValue::Error(e), _) | (_, CellValue::Error(e)) => return Err(e),
                        (CellValue::Number(x), CellValue::Number(y)) => {
                            let term = match name {
                                "SUMX2MY2" => x * x - y * y,
                                "SUMX2PY2" => x * x + y * y,
                                _ => (x - y).powi(2),
                            };
                            // It would have to be added once more for each one not kept.
                            self.unsupported |= term.is_nan() || (is_many && term != 0.);
                            sum += term;
                        }
                        _ => {}
                    }
                }
                return number(sum);
            }
            _ => {}
        }
        let x = self.single_number(wb, at, &args[0])?;
        if name == "ROMAN" {
            let form = match args.get(1) {
                None | Some(Expr::Missing) => 0.,
                Some(arg) => match self.value(wb, at, arg)? {
                    CellValue::Bool(true) => 0.,
                    CellValue::Bool(false) => 4.,
                    value => self.coerce_number(wb, &value)?.trunc(),
                },
            };
            if !(0. ..4000.).contains(&x) || !(0. ..=4.).contains(&form) {
                return Err(CellError::Value);
            }
            return Ok(CellValue::text(roman(x as usize, form as usize)));
        }
        let y = self.setting(wb, at, args, 1, 1.)?;
        let z = self.setting(wb, at, args, 2, 0.)?;
        let result = match name {
            "RANDBETWEEN" => {
                let (lo, hi) = (x.ceil(), y.floor());
                if lo > hi || !(hi - lo).is_finite() {
                    return Err(CellError::Num);
                }
                (lo + (self.random_part(at) * (hi - lo + 1.)).floor()).min(hi)
            }
            "SERIESSUM" => {
                let mut sum = 0.;
                let cells = self.grid(wb, at, &args[3]).cells;
                for (i, v) in cells.iter().enumerate() {
                    sum += self.coerce_number(wb, v)? * x.powf(y + i as f64 * z);
                }
                sum
            }
            "BASE" => return base_text(x, radix(y)?, z),
            "QUOTIENT" => {
                if y == 0. {
                    return Err(CellError::Div0);
                }
                (x / y).trunc()
            }
            "EVEN" | "ODD" => {
                let odd = if name == "ODD" { 1. } else { 0. };
                let n = ((x.abs() - odd) / 2.).ceil() * 2. + odd;
                if x < 0. {
                    -n
                } else {
                    n
                }
            }
            "MROUND" | "CEILING" | "FLOOR" | "CEILING.MATH" | "FLOOR.MATH" | "CEILING.PRECISE"
            | "FLOOR.PRECISE" | "ISO.CEILING" => multiple(name, x, y, z)?,
            "FACT" | "FACTDOUBLE" => {
                if !(0. ..301.).contains(&x) {
                    return Err(CellError::Num);
                }
                (1..=x as u32)
                    .rev()
                    .step_by(if name == "FACT" { 1 } else { 2 })
                    .map(f64::from)
                    .product()
            }
            "COMBIN" | "COMBINA" => {
                if x < 0. || y < 0. {
                    return Err(CellError::Num);
                }
                let (n, k) = (x.trunc(), y.trunc());
                if name == "COMBINA" && k > 0. {
                    choose(n + k - 1., k)?
                } else {
                    choose(n, k)?
                }
            }
            "SQRTPI" => (x * std::f64::consts::PI).sqrt(),
            "SIN" => x.sin(),
            "COS" => x.cos(),
            "TAN" => x.tan(),
            "ASIN" => x.asin(),
            "ACOS" => x.acos(),
            "ATAN" => x.atan(),
            "ATAN2" => {
                if x == 0. && y == 0. {
                    return Err(CellError::Div0);
                }
                (y + 0.).atan2(x)
            }
            "SINH" => x.sinh(),
            "COSH" => x.cosh(),
            "TANH" => x.tanh(),
            "ASINH" => x.asinh(),
            "ACOSH" => x.acosh(),
            "ATANH" => x.atanh(),
            "ACOT" => 1_f64.atan2(x),
            "ACOTH" => x.recip().atanh(),
            "RADIANS" => x.to_radians(),
            "DEGREES" => x.to_degrees(),
            "SEC" | "SECH" | "CSC" | "CSCH" | "COT" | "COTH" => {
                if matches!(name, "SEC" | "CSC" | "COT") && x.abs() >= 2_f64.powi(27) {
                    return Err(CellError::Num);
                }
                let d = match name {
                    "SEC" => x.cos(),
                    "SECH" => x.cosh(),
                    "CSC" => x.sin(),
                    "CSCH" => x.sinh(),
                    "COT" => x.tan(),
                    _ => x.tanh(),
                };
                if d == 0. {
                    return Err(CellError::Div0);
                }
                d.recip()
            }
            _ => return Err(CellError::Value),
        };
        number(result)
    }
}

fn multiple(name: &str, x: f64, y: f64, mode: f64) -> Attempt<f64> {
    if y == 0. {
        return if name == "FLOOR" && x != 0. {
            Err(CellError::Div0)
        } else {
            Ok(0.)
        };
    }
    let legacy = matches!(name, "CEILING" | "FLOOR");
    if (legacy && x > 0. && y < 0.) || (name == "MROUND" && x != 0. && x.signum() != y.signum()) {
        return Err(CellError::Num);
    }
    let step = if legacy { y } else { y.abs() };
    let q = decimal::to_15_digits(x / step);
    let up = !name.starts_with("FLOOR");
    let units = if name == "MROUND" {
        q.round()
    } else if up ^ (x < 0. && mode != 0.) {
        q.ceil()
    } else {
        q.floor()
    };
    Ok(decimal::to_15_digits(units * step))
}

fn choose(n: f64, k: f64) -> Attempt<f64> {
    let k = k.min(n - k);
    // C(2k,k) already overflows double precision for k above 1024.
    if !(0. ..=1024.).contains(&k) {
        return Err(CellError::Num);
    }
    let mut v = 1.;
    for i in 1..=k as u32 {
        v *= (n - k + f64::from(i)) / f64::from(i);
    }
    Ok(v.round())
}

fn reduce(name: &str, values: &[f64]) -> Attempt<f64> {
    if name == "SUMSQ" {
        return Ok(values.iter().map(|v| v * v).sum());
    }
    let mut result = if name == "GCD" { 0_u64 } else { 1 };
    let (mut count, mut ways) = (0., 1_f64);
    for &v in values {
        if !(0. ..9007199254740992.).contains(&v) {
            return Err(CellError::Num);
        }
        let n = v as u64;
        if name == "MULTINOMIAL" {
            count += v.trunc();
            ways *= choose(count, v.trunc())?;
            if !ways.is_finite() {
                return Err(CellError::Num);
            }
            continue;
        }
        let (mut a, mut b) = (result, n);
        while b != 0 {
            (a, b) = (b, a % b)
        }
        result = if name == "LCM" && a != 0 {
            (result / a)
                .checked_mul(n)
                .filter(|v| *v < 1 << 53)
                .ok_or(CellError::Num)?
        } else {
            a
        };
    }
    Ok(if name == "MULTINOMIAL" {
        ways
    } else {
        result as f64
    })
}

fn radix(n: f64) -> Attempt<u32> {
    (2. ..37.)
        .contains(&n)
        .then_some(n as u32)
        .ok_or(CellError::Num)
}

fn base_text(n: f64, base: u32, width: f64) -> Attempt<CellValue> {
    if !(0. ..9007199254740992.).contains(&n) || !(0. ..256.).contains(&width) {
        return Err(CellError::Num);
    }
    let mut n = n as u64;
    let mut digits = Vec::new();
    loop {
        digits.push(
            char::from_digit((n % u64::from(base)) as u32, base)
                .ok_or(CellError::Num)?
                .to_ascii_uppercase(),
        );
        n /= u64::from(base);
        if n == 0 {
            break;
        }
    }
    digits.resize(digits.len().max(width as usize), '0');
    Ok(CellValue::text(
        digits.into_iter().rev().collect::<String>(),
    ))
}

const ROMAN: [(usize, char); 7] = [
    (1, 'I'),
    (5, 'V'),
    (10, 'X'),
    (50, 'L'),
    (100, 'C'),
    (500, 'D'),
    (1000, 'M'),
];

fn roman(mut n: usize, form: usize) -> String {
    let mut text = String::new();
    for i in (0..ROMAN.len()).rev() {
        let (v, c) = ROMAN[i];
        while n >= v {
            text.push(c);
            n -= v
        }
        if i == 0 {
            break;
        }
        // For 4 and 9, simpler forms can subtract a smaller symbol, one
        // more position down the table per form, while the pair still fits.
        let mut j = (i - 1) & !1;
        if n >= v - ROMAN[j].0 {
            for _ in 0..form {
                if j == 0 || n < v - ROMAN[j - 1].0 {
                    break;
                }
                j -= 1;
            }
            text.push(ROMAN[j].1);
            text.push(c);
            n -= v - ROMAN[j].0;
        }
    }
    text
}

fn arabic(text: &str) -> Attempt<f64> {
    let text = text.trim();
    if text.len() > 255 {
        return Err(CellError::Value);
    }
    let mut total = 0.;
    let mut previous = 0;
    for c in text.strip_prefix('-').unwrap_or(text).chars().rev() {
        let &(v, _) = ROMAN
            .iter()
            .find(|(_, letter)| letter.eq_ignore_ascii_case(&c))
            .ok_or(CellError::Value)?;
        if v < previous {
            total -= v as f64
        } else {
            total += v as f64
        }
        previous = v;
    }
    Ok(if text.starts_with('-') { -total } else { total })
}

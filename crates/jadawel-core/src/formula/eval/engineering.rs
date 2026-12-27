// SPDX-License-Identifier: MPL-2.0
//! Excel engineering functions. Base conversions return text except when targeting decimal.
use super::*;
use CellError::{Num, Value};
mod bessel;
mod complex;
mod units;

type Answer<T> = std::result::Result<T, CellError>;

pub(super) const FUNCTIONS: &[&str] = &[
    "BESSELI",
    "BESSELJ",
    "BESSELK",
    "BESSELY",
    "BIN2DEC",
    "BIN2HEX",
    "BIN2OCT",
    "BITAND",
    "BITLSHIFT",
    "BITOR",
    "BITRSHIFT",
    "BITXOR",
    "COMPLEX",
    "CONVERT",
    "DEC2BIN",
    "DEC2HEX",
    "DEC2OCT",
    "DELTA",
    "ERF",
    "ERF.PRECISE",
    "ERFC",
    "ERFC.PRECISE",
    "GESTEP",
    "HEX2BIN",
    "HEX2DEC",
    "HEX2OCT",
    "IMABS",
    "IMAGINARY",
    "IMARGUMENT",
    "IMCONJUGATE",
    "IMCOS",
    "IMCOSH",
    "IMCOT",
    "IMCSC",
    "IMCSCH",
    "IMDIV",
    "IMEXP",
    "IMLN",
    "IMLOG10",
    "IMLOG2",
    "IMPOWER",
    "IMPRODUCT",
    "IMREAL",
    "IMSEC",
    "IMSECH",
    "IMSIN",
    "IMSINH",
    "IMSQRT",
    "IMSUB",
    "IMSUM",
    "IMTAN",
    "OCT2BIN",
    "OCT2DEC",
    "OCT2HEX",
];

impl EvalCtx<'_, '_> {
    pub(super) fn engineering(
        &mut self,
        wb: &Workbook,
        (s, r, c): (usize, u32, u32),
        name: &str,
        args: &[Expr],
    ) -> Answer<CellValue> {
        let aggregate = matches!(name, "IMPRODUCT" | "IMSUM");
        let (min, max) = match name {
            "IMPRODUCT" | "IMSUM" => (1, 255),
            "COMPLEX" => (2, 3),
            "CONVERT" => (3, 3),
            "IMSUB" | "IMDIV" | "IMPOWER" => (2, 2),
            "DELTA" | "GESTEP" | "ERF" => (1, 2),
            n if n.starts_with("BIT") || n.starts_with("BESSEL") => (2, 2),
            n if n.as_bytes().get(3) == Some(&b'2') && !n.ends_with("DEC") => (1, 2),
            _ => (1, 1),
        };
        if !(min..=max).contains(&args.len()) {
            return Err(Value);
        }
        let mut values = Vec::new();
        let mut total = complex::Accumulator::new(name == "IMPRODUCT");
        for arg in args {
            if aggregate {
                for v in self.collect_arg_values(wb, s, r, c, arg, false) {
                    self.unsupported |= unknown(&v);
                    total.push(&v)?;
                }
            } else {
                let v = self.eval_expr(wb, s, r, c, arg);
                self.unsupported |= unknown(&v);
                if let CellValue::Error(e) = v {
                    return Err(e);
                }
                values.push(v);
            }
        }
        if aggregate {
            return total.finish();
        }
        let a = &values[0];
        let second = |ctx: &mut Self| values.get(1).map_or(Ok(0.), |v| ctx.coerce_number(wb, v));
        match name {
            "CONVERT" => units::convert(
                self.coerce_number(wb, a)?,
                &values[1].to_plain_string(),
                &values[2].to_plain_string(),
            )
            .map(CellValue::Number),
            n if n.starts_with("IM") || n == "COMPLEX" => complex::calculate(self, wb, n, &values),
            n if n.starts_with("BIT") => {
                bits(n, self.coerce_number(wb, a)?, second(self)?).map(CellValue::Number)
            }
            n if n.starts_with("BESSEL") => {
                // Bound the linear recurrence even for a malicious order.
                let order = second(self)?;
                if !(0.0..=100_000.).contains(&order) {
                    return Err(Num);
                }
                if let Some(e) = self.charge_work(order as u64 + 2048) {
                    return Err(e);
                }
                bessel::calculate(n, self.coerce_number(wb, a)?, order as i32)
                    .map(CellValue::Number)
            }
            "DELTA" | "GESTEP" | "ERF" | "ERF.PRECISE" | "ERFC" | "ERFC.PRECISE" => {
                let x = self.coerce_number(wb, a)?;
                Ok(CellValue::Number(match name {
                    "DELTA" => f64::from(u8::from(x == second(self)?)),
                    "GESTEP" => f64::from(u8::from(x >= second(self)?)),
                    "ERFC" | "ERFC.PRECISE" => libm::erfc(x),
                    "ERF" if values.len() == 2 => libm::erf(second(self)?) - libm::erf(x),
                    _ => libm::erf(x),
                }))
            }
            _ => base(self, wb, name, a, values.get(1)),
        }
    }
}

fn radix(code: &str) -> u32 {
    match code {
        "BIN" => 2,
        "OCT" => 8,
        "HEX" => 16,
        _ => 10,
    }
}

fn base(
    ctx: &mut EvalCtx<'_, '_>,
    wb: &Workbook,
    name: &str,
    input: &CellValue,
    places: Option<&CellValue>,
) -> Answer<CellValue> {
    let from = radix(&name[..3]);
    let to = radix(&name[4..]);
    let number = if from == 10 {
        ctx.coerce_number(wb, input)?.trunc() as i64
    } else if input.is_empty() || matches!(input, CellValue::Text(t) if t.is_empty()) {
        0
    } else {
        let digits = input.to_plain_string();
        if digits.len() > 10 || digits.starts_with(['+', '-']) {
            return Err(Num);
        }
        let raw = i64::from_str_radix(&digits, from).map_err(|_| Num)?;
        let modulus = i64::from(from).pow(10);
        if raw >= modulus / 2 {
            raw - modulus
        } else {
            raw
        }
    };
    if to == 10 {
        return Ok(CellValue::Number(number as f64));
    }
    let modulus = i64::from(to).pow(10);
    if !(-modulus / 2..modulus / 2).contains(&number) {
        return Err(Num);
    }
    let width = match places {
        Some(v) if number >= 0 => {
            let count = ctx.coerce_number(wb, v)?.trunc();
            if !(1.0..=10.).contains(&count) {
                return Err(Num);
            }
            count as usize
        }
        _ => 0,
    };
    let raw = number.rem_euclid(modulus);
    let digits = match to {
        2 => format!("{raw:0width$b}"),
        8 => format!("{raw:0width$o}"),
        _ => format!("{raw:0width$X}"),
    };
    if width != 0 && digits.len() > width {
        return Err(Num);
    }
    Ok(CellValue::Text(digits.into()))
}

fn bits(name: &str, x: f64, y: f64) -> Answer<f64> {
    const LIMIT: u128 = 1 << 48;
    let operand = |v: f64| {
        if (0.0..LIMIT as f64).contains(&v) && v.fract() == 0. {
            Ok(v as u128)
        } else {
            Err(Num)
        }
    };
    let a = operand(x)?;
    let result = match name {
        "BITAND" => a & operand(y)?,
        "BITOR" => a | operand(y)?,
        "BITXOR" => a ^ operand(y)?,
        _ => {
            if y.abs() > 53. {
                return Err(Num);
            }
            let shift = if name == "BITLSHIFT" {
                y as i32
            } else {
                -(y as i32)
            };
            if shift < 0 {
                a >> -shift
            } else {
                a << shift
            }
        }
    };
    if result >= LIMIT {
        Err(Num)
    } else {
        Ok(result as f64)
    }
}

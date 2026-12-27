// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::numfmt::plain_number as digits;

#[derive(Clone, Copy)]
struct Z(f64, f64);

fn parse(v: &CellValue, suffix: &mut Option<char>) -> Answer<Z> {
    let flattened;
    let text = match v {
        CellValue::Number(x) => return Ok(Z(*x, 0.)),
        CellValue::Empty => return Ok(Z(0., 0.)),
        CellValue::Text(t) if !t.contains(' ') => t.as_ref(),
        CellValue::RichText(_) | CellValue::Text(_) => {
            flattened = v.to_plain_string().replace(' ', "");
            flattened.as_str()
        }
        CellValue::Error(e) => return Err(*e),
        _ => return Err(Value),
    };
    let real = |s: &str| s.parse::<f64>().ok().filter(|x| x.is_finite()).ok_or(Num);
    let Some(body) = text.strip_suffix(['i', 'j']) else {
        return Ok(Z(real(text)?, 0.));
    };
    let unit = text.chars().next_back();
    if suffix.is_some() && *suffix != unit {
        return Err(Num);
    }
    *suffix = unit;
    // A sign after E belongs to the exponent, not the imaginary part.
    let split = body
        .char_indices()
        .skip(1)
        .find(|&(i, ch)| matches!(ch, '+' | '-') && !body[..i].ends_with(['e', 'E']));
    let (x, y) = match split {
        Some((i, _)) => (real(&body[..i])?, &body[i..]),
        None => (0., body),
    };
    Ok(Z(
        x,
        match y {
            "" | "+" => 1.,
            "-" => -1.,
            _ => real(y)?,
        },
    ))
}

impl Z {
    fn show(self, suffix: Option<char>) -> Answer<CellValue> {
        let Z(x, y) = self;
        if !x.is_finite() || !y.is_finite() {
            return Err(Num);
        }
        let mut text = if x != 0. || y == 0. {
            digits(x)
        } else {
            String::new()
        };
        if y != 0. {
            if y < 0. {
                text.push('-')
            } else if x != 0. {
                text.push('+')
            }
            if y.abs() != 1. {
                text.push_str(&digits(y.abs()))
            }
            text.push(suffix.unwrap_or('i'));
        }
        Ok(CellValue::Text(text.into()))
    }
    fn div(self, Z(a, b): Z) -> Answer<Z> {
        let scale = a.abs().max(b.abs());
        if scale == 0. {
            return Err(Num);
        }
        let (u, v) = (a / scale, b / scale);
        let d = u * u + v * v;
        let Z(x, y) = self;
        Ok(Z(
            (x / scale * u + y / scale * v) / d,
            (y / scale * u - x / scale * v) / d,
        ))
    }
}

pub(super) struct Accumulator {
    product: bool,
    total: Z,
    suffix: Option<char>,
}
impl Accumulator {
    pub(super) fn new(product: bool) -> Self {
        Self {
            product,
            total: Z(if product { 1. } else { 0. }, 0.),
            suffix: None,
        }
    }
    pub(super) fn push(&mut self, v: &CellValue) -> Answer<()> {
        let mut unit = None;
        let Z(a, b) = parse(v, &mut unit)?;
        if unit.is_some() && self.suffix.is_some() && unit != self.suffix {
            return Err(Value);
        }
        self.suffix = unit.or(self.suffix);
        let Z(x, y) = self.total;
        self.total = if self.product {
            Z(x * a - y * b, x * b + y * a)
        } else {
            Z(x + a, y + b)
        };
        Ok(())
    }
    pub(super) fn finish(self) -> Answer<CellValue> {
        self.total.show(self.suffix)
    }
}

pub(super) fn calculate(
    ctx: &mut EvalCtx<'_, '_>,
    wb: &Workbook,
    name: &str,
    args: &[CellValue],
) -> Answer<CellValue> {
    if name == "COMPLEX" {
        let suffix = args.get(2).map(CellValue::to_plain_string);
        let unit = match suffix.as_deref() {
            None | Some("i") => 'i',
            Some("j") => 'j',
            _ => return Err(Value),
        };
        return Z(
            ctx.coerce_number(wb, &args[0])?,
            ctx.coerce_number(wb, &args[1])?,
        )
        .show(Some(unit));
    }
    let mut suffix = None;
    let z @ Z(x, y) = parse(&args[0], &mut suffix)?;
    let number = |n| Ok(CellValue::Number(n));
    let sin = || Z(x.sin() * y.cosh(), x.cos() * y.sinh());
    let cos = || Z(x.cos() * y.cosh(), -x.sin() * y.sinh());
    let sinh = || Z(x.sinh() * y.cos(), x.cosh() * y.sin());
    let cosh = || Z(x.cosh() * y.cos(), x.sinh() * y.sin());
    let one = Z(1., 0.);
    let polar = |r: f64, t: f64| Z(r * t.cos(), r * t.sin());
    let result = match name {
        "IMREAL" => return number(x),
        "IMAGINARY" => return number(y),
        "IMABS" => return number(x.hypot(y)),
        "IMARGUMENT" => {
            return if x == 0. && y == 0. {
                Err(CellError::Div0)
            } else {
                number(y.atan2(x))
            }
        }
        "IMCONJUGATE" => Z(x, -y),
        "IMDIV" => z.div(parse(&args[1], &mut suffix)?)?,
        "IMSUB" => {
            let Z(a, b) = parse(&args[1], &mut suffix)?;
            Z(x - a, y - b)
        }
        "IMEXP" => polar(x.exp(), y),
        "IMPOWER" => {
            let n = ctx.coerce_number(wb, &args[1])?;
            if x == 0. && y == 0. && n <= 0. {
                return Err(Num);
            }
            polar(x.hypot(y).powf(n), n * y.atan2(x))
        }
        "IMSQRT" => {
            let a = (x.hypot(y) * 0.5 + x.abs() * 0.5).sqrt();
            if a == 0. {
                Z(0., 0.)
            } else if x >= 0. {
                Z(a, y / (2. * a))
            } else {
                Z(y.abs() / (2. * a), a.copysign(y))
            }
        }
        "IMLN" | "IMLOG2" | "IMLOG10" => {
            let factor = match name {
                "IMLOG2" => std::f64::consts::LN_2,
                "IMLOG10" => std::f64::consts::LN_10,
                _ => 1.,
            };
            Z(x.hypot(y).ln() / factor, y.atan2(x) / factor)
        }
        "IMSIN" => sin(),
        "IMCOS" => cos(),
        "IMSINH" => sinh(),
        "IMCOSH" => cosh(),
        "IMTAN" => sin().div(cos())?,
        "IMCOT" => cos().div(sin())?,
        "IMSEC" => one.div(cos())?,
        "IMSECH" => one.div(cosh())?,
        "IMCSC" => one.div(sin())?,
        "IMCSCH" => one.div(sinh())?,
        _ => return Err(Value),
    };
    result.show(suffix)
}

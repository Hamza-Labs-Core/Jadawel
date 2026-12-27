// SPDX-License-Identifier: MPL-2.0
//! BIFF and BIFF12 share reverse Polish tokens. An unknown token invalidates
//! the expression as a whole, leaving the stored result intact.
use super::*;
fn address(row: u32, col: u16) -> Option<String> {
    if row >= 1_048_576 {
        return None;
    }
    let name = crate::model::col_index_to_name(u32::from(col & 0x3fff));
    let x = if col & 0x4000 == 0 { "$" } else { "" };
    let y = if col & 0x8000 == 0 { "$" } else { "" };
    Some(format!("{x}{name}{y}{}", row + 1))
}
fn function(id: u16) -> Option<(&'static str, usize)> {
    Some(match id {
        0 => ("COUNT", 1),
        1 => ("IF", 3),
        2 => ("ISNA", 1),
        3 => ("ISERROR", 1),
        4 => ("SUM", 1),
        5 => ("AVERAGE", 1),
        6 => ("MIN", 1),
        7 => ("MAX", 1),
        8 => ("ROW", 0),
        9 => ("COLUMN", 0),
        10 => ("NA", 0),
        15 => ("SIN", 1),
        16 => ("COS", 1),
        17 => ("TAN", 1),
        19 => ("PI", 0),
        20 => ("SQRT", 1),
        21 => ("EXP", 1),
        22 => ("LN", 1),
        23 => ("LOG10", 1),
        24 => ("ABS", 1),
        25 => ("INT", 1),
        26 => ("SIGN", 1),
        27 => ("ROUND", 2),
        30 => ("REPT", 2),
        31 => ("MID", 3),
        32 => ("LEN", 1),
        33 => ("VALUE", 1),
        34 => ("TRUE", 0),
        35 => ("FALSE", 0),
        36 => ("AND", 1),
        37 => ("OR", 1),
        38 => ("NOT", 1),
        39 => ("MOD", 2),
        48 => ("TEXT", 2),
        65 => ("DATE", 3),
        66 => ("TIME", 3),
        67 => ("DAY", 1),
        68 => ("MONTH", 1),
        69 => ("YEAR", 1),
        74 => ("NOW", 0),
        101 => ("HLOOKUP", 4),
        102 => ("VLOOKUP", 4),
        112 => ("LOWER", 1),
        113 => ("UPPER", 1),
        115 => ("LEFT", 1),
        116 => ("RIGHT", 1),
        118 => ("TRIM", 1),
        169 => ("COUNTA", 1),
        183 => ("PRODUCT", 1),
        221 => ("TODAY", 0),
        336 => ("CONCATENATE", 1),
        337 => ("POWER", 2),
        345 => ("SUMIF", 2),
        346 => ("COUNTIF", 2),
        347 => ("COUNTBLANK", 1),
        _ => return None,
    })
}
pub(super) fn decode(bytes: &[u8], wide: bool) -> Option<Arc<str>> {
    let mut r = Reader(bytes);
    let mut stack = Vec::<String>::new();
    let mut work = 0;
    while !r.0.is_empty() {
        let t = r.byte().ok()?;
        let token = if t >= 0x40 { (t & 31) | 32 } else { t };
        let value = match token {
            3..=17 => {
                let op = [
                    "+", "-", "*", "/", "^", "&", "<", "<=", "=", ">=", ">", "<>", " ", ",", ":",
                ][usize::from(token - 3)];
                let b = stack.pop()?;
                let a = stack.pop()?;
                format!("{a}{op}{b}")
            }
            18 => format!("+{}", stack.pop()?),
            19 => format!("-{}", stack.pop()?),
            20 => format!("{}%", stack.pop()?),
            21 => format!("({})", stack.pop()?),
            22 => String::new(),
            23 => {
                let s = if wide {
                    let n = r.short().ok()?;
                    utf16(r.take(usize::from(n) * 2).ok()?).ok()?
                } else {
                    let n = r.byte().ok()?;
                    r.unicode(n.into()).ok()?
                };
                format!("\"{}\"", s.replace('"', "\"\""))
            }
            25 => {
                let flags = r.byte().ok()?;
                r.take(if wide { 4 } else { 2 }).ok()?;
                match flags {
                    16 => format!("SUM({})", stack.pop()?),
                    2 | 8 | 1 => continue,
                    _ => return None,
                }
            }
            29 => if r.byte().ok()? == 0 { "FALSE" } else { "TRUE" }.into(),
            30 => r.short().ok()?.to_string(),
            31 => r.float().ok()?.to_string(),
            33 | 34 => {
                let n = if token == 34 {
                    Some(usize::from(r.byte().ok()?))
                } else {
                    None
                };
                let (name, arity) = function(r.short().ok()?)?;
                let args = stack.split_off(stack.len().checked_sub(n.unwrap_or(arity))?);
                format!("{name}({})", args.join(","))
            }
            36 | 37 => {
                let a = r.index(wide).ok()?;
                let b = if token == 37 {
                    Some(r.index(wide).ok()?)
                } else {
                    None
                };
                let first = address(a, r.short().ok()?)?;
                if let Some(row) = b {
                    format!("{first}:{}", address(row, r.short().ok()?)?)
                } else {
                    first
                }
            }
            _ => return None,
        };
        work += value.len() + 1;
        if work > 65536 || value.len() > 8192 || stack.len() > 256 {
            return None;
        }
        stack.push(value);
    }
    if stack.len() != 1 {
        return None;
    }
    stack.pop().filter(|s| !s.is_empty()).map(Into::into)
}

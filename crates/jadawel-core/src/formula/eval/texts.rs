// SPDX-License-Identifier: MPL-2.0
//! Functions that count, cut, search and split texts. What Microsoft does not describe, or
//! what depends on the computer, keeps the result of the file.
use super::arrays::unknown;
use super::lookup::Attempt;
use super::patterns::Pattern;
use super::*;

mod local;
mod web;

const FUNCTIONS: &[&str] = &[
    "ARRAYTOTEXT",
    "ASC",
    "BAHTTEXT",
    "CHAR",
    "CLEAN",
    "CODE",
    "DBCS",
    "DOLLAR",
    "ENCODEURL",
    "EXACT",
    "FIND",
    "FINDB",
    "FIXED",
    "LEFT",
    "LEFTB",
    "LEN",
    "LENB",
    "LOWER",
    "MID",
    "MIDB",
    "NUMBERVALUE",
    "PHONETIC",
    "PROPER",
    "REGEXEXTRACT",
    "REGEXREPLACE",
    "REGEXTEST",
    "REPLACE",
    "REPLACEB",
    "REPT",
    "RIGHT",
    "RIGHTB",
    "SEARCH",
    "SEARCHB",
    "SUBSTITUTE",
    "T",
    "TEXT",
    "TEXTAFTER",
    "TEXTBEFORE",
    "TRIM",
    "UNICHAR",
    "UNICODE",
    "UPPER",
    "VALUE",
    "VALUETOTEXT",
];

/// The number of this space is the same in the code pages for all languages of Windows that
/// have one byte for each letter.
const HARD_SPACE: char = '\u{a0}';
/// A number that is longer than this can be shown with fewer digits.
const SHOWN_DIGITS: usize = 11;

/// Whether `REGEXEXTRACT` is asked for one match and not for a list.
pub(super) fn is_one_match(args: &[Expr]) -> bool {
    matches!(args.get(2), None | Some(Expr::Missing | Expr::Number(0.)))
}

pub(super) fn is_known(name: &str) -> bool {
    FUNCTIONS.binary_search(&name).is_ok()
}

/// The version of a function that counts bytes. They are letters, unless Windows is set to
/// Chinese, Japanese or Korean.
fn without_bytes(name: &str) -> Option<&'static str> {
    Some(match name {
        "FINDB" => "FIND",
        "LEFTB" => "LEFT",
        "LENB" => "LEN",
        "MIDB" => "MID",
        "REPLACEB" => "REPLACE",
        "RIGHTB" => "RIGHT",
        "SEARCHB" => "SEARCH",
        _ => return None,
    })
}

/// Arabic (including marks and presentation forms) and Latin text in
/// single-byte workbooks. Keep the cached result for ambiguous DBCS text.
fn single_byte(c: char) -> bool {
    matches!(c,
        '\0'..='\u{024f}'
        | '\u{0600}'..='\u{06ff}'
        | '\u{0750}'..='\u{077f}'
        | '\u{0870}'..='\u{08ff}'
        | '\u{200c}'..='\u{200f}'
        | '\u{fb50}'..='\u{fdff}'
        | '\u{fe70}'..='\u{feff}'
    )
}

/// Whether a workbook decides if this is one letter or two, as with an emoji.
fn is_double(c: char) -> bool {
    c > '\u{FFFF}'
}

/// How many letters there are if some of them count as two.
fn units(chars: &[char]) -> f64 {
    chars.iter().map(|c| c.len_utf16()).sum::<usize>() as f64
}

fn text_of(chars: &[char]) -> CellValue {
    bounded_text(chars.iter().collect())
}

/// A letter for a search in which capital and small letters are the same.
fn fold(c: char) -> char {
    let mut small = c.to_lowercase();
    match (small.next(), small.next()) {
        (Some(small), None) => small,
        _ => c,
    }
}

/// The capital or small form of a letter, if there is one that is one letter as well.
fn in_case(c: char, is_upper: bool) -> Option<char> {
    // Unicode has had capitals for these letters since 2018. Excel may not use them.
    if ('\u{10D0}'..='\u{10FF}').contains(&c) {
        return None;
    }
    let (first, second) = if is_upper {
        let mut large = c.to_uppercase();
        (large.next(), large.next())
    } else {
        let mut small = c.to_lowercase();
        (small.next(), small.next())
    };
    first.filter(|_| second.is_none())
}

/// Where the parts of a pattern are that `*` separates. `None` in a part stands for `?`.
fn place(text: &[char], parts: &[Vec<Option<char>>], from: usize, work: &mut u64) -> Option<usize> {
    let mut first = None;
    let mut from = from;
    for part in parts {
        let last = text.len().checked_sub(part.len())?;
        let found = (from..=last).find(|&at| {
            let same = text[at..]
                .iter()
                .zip(part)
                .take_while(|(c, wanted)| wanted.is_none_or(|wanted| wanted == **c))
                .count();
            *work += same as u64 + 1;
            same == part.len()
        })?;
        first = first.or(Some(found));
        from = found + part.len();
    }
    first
}

/// The parts of what `SEARCH` looks for. `None` if it is not described.
fn parts_of(wanted: &str) -> Option<Vec<Vec<Option<char>>>> {
    let mut parts = vec![Vec::new()];
    let mut chars = wanted.chars();
    while let Some(c) = chars.next() {
        let sign = match c {
            '*' => {
                parts.push(Vec::new());
                continue;
            }
            '?' => None,
            '~' => Some(chars.next().filter(|c| matches!(*c, '*' | '?' | '~'))?),
            c => Some(fold(c)),
        };
        parts.last_mut()?.push(sign);
    }
    Some(parts)
}

/// Where the marks are that a text is split at. `None` if some of them overlap: which one
/// counts then is not described.
fn places_of(text: &[char], marks: &[Vec<char>]) -> Option<Vec<(usize, usize)>> {
    let mut found: Vec<(usize, usize)> = Vec::new();
    for start in 0..text.len() {
        for mark in marks {
            if !text[start..].starts_with(mark) {
                continue;
            }
            let place = (start, start + mark.len());
            match found.last() {
                Some(last) if *last == place => {}
                Some(last) if last.1 > start => return None,
                _ => found.push(place),
            }
        }
    }
    Some(found)
}

/// Formula text only. File numbers and formula tokens always use a point.
/// Microsoft Support, "TRIM function", distinguishes ASCII space from NBSP (160).
/// VALUE doesn't specify trimming fixed spaces. Only trust them as known group marks.
pub(super) fn regional_number(wb: &Workbook, text: &str) -> Option<Attempt<f64>> {
    let [decimal, group] = own_signs(wb);
    let text = text.trim_matches(' ');
    let digits = dates::plain_digits(text);
    let text = digits.as_deref().unwrap_or(text);
    let (number, percent) = match text.strip_suffix('%') {
        Some(n) => (n.trim_end_matches(' '), true),
        None => (text, false),
    };
    let (mantissa, exponent) = number.split_at(number.find(['e', 'E']).unwrap_or(number.len()));
    if has_odd_space(exponent) {
        return None;
    }
    let (whole, part) = match decimal.and_then(|d| mantissa.split_once(d)) {
        Some((whole, part)) => (whole, Some(part)),
        None => (mantissa, None),
    };
    let unsigned = whole.trim_start_matches(['+', '-']);
    let mut groups = unsigned.split(|c| Some(c) == group);
    let first = groups.next()?;
    let digits_only = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let grouped = first.len() != unsigned.len();
    if !digits_only(first)
        || part.is_some_and(|s| !digits_only(s))
        || (grouped
            && (!(1..=3).contains(&first.len()) || !groups.all(|g| g.len() == 3 && digits_only(g))))
    {
        if has_odd_space(text)
            || (text.contains(char::is_numeric)
                && text.contains(['.', ',', ' ', '\'', '’', '٫', '٬']))
        {
            return None;
        }
        return Some(Err(CellError::Value));
    }
    let mut plain = whole.to_owned();
    if let Some(mark) = group {
        plain.retain(|c| c != mark);
    }
    if let Some(part) = part {
        plain.push('.');
        plain.push_str(part);
    }
    plain.push_str(exponent);
    Some(number_in(&plain).map(|n| if percent { n / 100. } else { n }))
}

/// Microsoft Support, "TEXT function", Thousands separator: copy the local
/// Custom format code. Only translate syntax, never quoted or escaped literals.
fn file_format(wb: &Workbook, format: &str) -> Option<String> {
    let [decimal, group] = own_signs(wb);
    if !format.contains('0') && numfmt::is_date_time_format(format) {
        return Some(format.to_owned());
    }
    let mut code = String::with_capacity(format.len());
    let mut chars = format.chars().peekable();
    let mut end = None;
    let mut after_digit = false;
    while let Some(c) = chars.next() {
        let placeholder = |c| matches!(c, '#' | '0' | '?');
        if let Some(close) = end {
            code.push(c);
            if c == close {
                end = None;
            }
            continue;
        }
        match c {
            '"' | '[' => {
                end = Some(if c == '[' { ']' } else { '"' });
                code.push(c);
            }
            '\\' | '_' | '*' => {
                code.push(c);
                code.extend(chars.next());
            }
            _ if Some(c) == decimal => code.push('.'),
            _ if Some(c) == group
                && (!c.is_whitespace()
                    || (after_digit && chars.peek().copied().is_some_and(placeholder))) =>
            {
                code.push(',')
            }
            '.' | ',' => return None,
            _ if group.is_none()
                && after_digit
                && chars.peek().copied().is_some_and(placeholder)
                && (c.is_whitespace() || matches!(c, '\'' | '’')) =>
            {
                return None
            }
            _ => code.push(c),
        }
        after_digit = placeholder(c);
    }
    Some(code)
}

/// A value as `ARRAYTOTEXT` writes it. `None` if that is not described.
fn written(value: &CellValue, is_strict: bool) -> Option<String> {
    let text = value.to_plain_string();
    match value {
        CellValue::Empty => None,
        CellValue::Number(n) if n.is_nan() || text.len() > SHOWN_DIGITS => None,
        CellValue::Error(CellError::Unknown | CellError::Limit | CellError::Circular) => None,
        CellValue::Text(_) | CellValue::RichText(_) if is_strict => {
            Some(format!("\"{}\"", text.replace('"', "\"\"")))
        }
        _ => Some(text),
    }
}

/// Whether something stands between the letters that only looks like a space, as the fixed
/// space of web pages. How it counts in a number is not described.
fn has_odd_space(text: &str) -> bool {
    text.contains(|c: char| c != ' ' && (c.is_whitespace() || c == '\u{feff}'))
}

/// The signs of a number on this computer, as far as they are known.
fn own_signs(wb: &Workbook) -> [Option<char>; 2] {
    let Some(is_comma) = wb.region.has_decimal_comma else {
        return [None, None];
    };
    let decimal = if is_comma { ',' } else { '.' };
    // The Arabic one goes with Arabic digits.
    let thousands = wb.region.thousands.filter(|c| *c != decimal && *c != '٬');
    [Some(decimal), thousands]
}

/// The number that `NUMBERVALUE` reads.
fn number_value(text: &str, decimal: char, group: char) -> Attempt<Option<f64>> {
    let text: String = text.chars().filter(|&c| c != ' ').collect();
    if text.is_empty() {
        return Ok(Some(0.));
    }
    let digits = text.trim_end_matches('%');
    let percents = text.len() - digits.len();
    let (whole, rest) = match digits.split_once(decimal) {
        Some((whole, rest)) => (whole, Some(rest)),
        None => (digits, None),
    };
    if rest.is_some_and(|rest| rest.contains([decimal, group])) {
        return Err(CellError::Value);
    }
    let mut plain = whole.replace(group, "");
    if let Some(rest) = rest {
        plain.push('.');
        plain.push_str(rest);
    }
    let is_plain = |c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E');
    let number = plain.parse::<f64>().ok().filter(|n| n.is_finite());
    match number.filter(|_| plain.chars().all(is_plain)) {
        Some(number) => Ok(Some((0..percents).fold(number, |n, _| n / 100.))),
        // Money, a date or digits of another language.
        None if plain.contains(char::is_numeric) => Ok(None),
        None => Err(CellError::Value),
    }
}

impl EvalCtx<'_, '_> {
    pub(super) fn coerce_number(&mut self, wb: &Workbook, v: &CellValue) -> Attempt<f64> {
        match v {
            CellValue::Empty => Ok(0.),
            CellValue::Number(n) => Ok(*n),
            CellValue::Bool(b) => Ok(if *b { 1. } else { 0. }),
            CellValue::Error(e) => Err(*e),
            CellValue::Text(_) | CellValue::RichText(_) => {
                match regional_number(wb, &v.to_plain_string()) {
                    Some(result) => result,
                    None => self.not_described(),
                }
            }
        }
    }

    pub(super) fn text_function(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> CellValue {
        tracing::trace!(function = name, arguments = args.len(), "text calculation");
        self.text_result(wb, at, name, args)
            .unwrap_or_else(CellValue::Error)
    }

    fn text_arg(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<String> {
        let value = self.value(wb, at, arg)?;
        self.unsupported |= unknown(&value);
        let text = value.to_plain_string();
        match self.charge_work(text.len() as u64) {
            Some(error) => Err(error),
            None => Ok(text),
        }
    }

    fn letters(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<Vec<char>> {
        Ok(self.text_arg(wb, at, arg)?.chars().collect())
    }

    /// The one value of an argument that is not taken apart.
    fn only_value(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<CellValue> {
        let grid = self.grid(wb, at, arg);
        match grid.first() {
            _ if !grid.is_one() => self.not_described(),
            CellValue::Error(error) => Err(error),
            value => {
                self.unsupported |= unknown(&value);
                Ok(value)
            }
        }
    }

    /// A setting that is no if it is left out, as 0 or 1.
    fn is_set(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
        index: usize,
    ) -> Attempt<bool> {
        let arg = match args.get(index) {
            None | Some(Expr::Missing) => return Ok(false),
            Some(arg) => arg,
        };
        let value = self.only_value(wb, at, arg)?;
        match self.coerce_number(wb, &value)? {
            0. => Ok(false),
            1. => Ok(true),
            _ => self.not_described(),
        }
    }

    fn text_result(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Attempt<CellValue> {
        let name = match without_bytes(name) {
            Some(plain) => {
                for arg in args {
                    if !self.text_arg(wb, at, arg)?.chars().all(single_byte) {
                        return self.not_described();
                    }
                }
                plain
            }
            None => name,
        };
        match (name, args) {
            ("ENCODEURL", [text]) => web::encode_url(&self.text_arg(wb, at, text)?),
            ("ENCODEURL", _) => Err(CellError::Value),
            ("LEN", [text]) => {
                let chars = self.letters(wb, at, text)?;
                if chars.iter().any(|&c| is_double(c)) {
                    return self.not_described();
                }
                Ok(CellValue::Number(chars.len() as f64))
            }
            ("LEFT" | "RIGHT", [text] | [text, _]) => {
                let chars = self.letters(wb, at, text)?;
                let count = match args.get(1) {
                    Some(count) => self.single_number(wb, at, count)?.trunc(),
                    None => 1.,
                };
                if count < 0. {
                    return Err(CellError::Value);
                }
                if count >= units(&chars) {
                    return Ok(text_of(&chars));
                }
                let count = (count as usize).min(chars.len());
                let part = match name {
                    "LEFT" => &chars[..count],
                    _ => &chars[chars.len() - count..],
                };
                if part.iter().any(|&c| is_double(c)) {
                    return self.not_described();
                }
                Ok(text_of(part))
            }
            ("MID", [text, start, count]) | ("REPLACE", [text, start, count, _]) => {
                let chars = self.letters(wb, at, text)?;
                let start = self.single_number(wb, at, start)?.trunc();
                let count = self.single_number(wb, at, count)?.trunc();
                let new = match args.get(3) {
                    Some(new) => Some(self.text_arg(wb, at, new)?),
                    None => None,
                };
                if start < 1. || count < 0. {
                    return Err(CellError::Value);
                }
                let (len, all) = (chars.len() as f64, units(&chars));
                let (from, to) = if start > all {
                    (chars.len(), chars.len())
                } else if start == 1. && count >= all {
                    (0, chars.len())
                } else {
                    let from = (start - 1.).min(len) as usize;
                    let to = (start - 1. + count).min(len) as usize;
                    if chars[..to].iter().any(|&c| is_double(c)) {
                        return self.not_described();
                    }
                    (from, to)
                };
                let Some(new) = new else {
                    return Ok(text_of(&chars[from..to]));
                };
                let (before, after) = (&chars[..from], &chars[to..]);
                let text = before.iter().copied().chain(new.chars());
                Ok(bounded_text(text.chain(after.iter().copied()).collect()))
            }
            ("TRIM", [text]) => {
                let text = self.text_arg(wb, at, text)?;
                let words: Vec<&str> = text.split(' ').filter(|word| !word.is_empty()).collect();
                Ok(bounded_text(words.join(" ")))
            }
            ("CLEAN", [text]) => {
                let text = self.text_arg(wb, at, text)?;
                Ok(bounded_text(text.chars().filter(|&c| c >= ' ').collect()))
            }
            ("T", [value]) => Ok(match self.value(wb, at, value)? {
                text @ (CellValue::Text(_) | CellValue::RichText(_)) => {
                    bounded_text(text.to_plain_string())
                }
                _ => bounded_text(String::new()),
            }),
            ("ASC" | "DBCS", [text]) => {
                let text = self.text_arg(wb, at, text)?;
                Ok(bounded_text(local::width(&text, name == "DBCS")))
            }
            ("BAHTTEXT", [number]) => {
                let number = self.single_number(wb, at, number)?;
                Ok(bounded_text(local::baht(number)))
            }
            ("PHONETIC", [reference]) => {
                let grid = self.grid(wb, at, reference);
                if self.limit_hit {
                    return Err(CellError::Limit);
                }
                if grid.place.is_none() {
                    return Err(CellError::Value);
                }
                let mut text = String::new();
                for value in &grid.cells {
                    if let CellValue::Error(error) = value {
                        return Err(*error);
                    }
                    if !matches!(value, CellValue::Text(_) | CellValue::RichText(_)) {
                        continue;
                    }
                    let reading = wb.readings.get(value);
                    let part = reading.map_or_else(|| value.to_plain_string(), str::to_owned);
                    if let Some(error) = self.charge_work(part.len() as u64 + 1) {
                        return Err(error);
                    }
                    if !text.is_empty() && !part.is_empty() {
                        text.push(' ');
                    }
                    text.push_str(&part);
                    if text.len() > 4 * MAX_CELL_TEXT_CHARS {
                        return Err(CellError::Value);
                    }
                }
                Ok(bounded_text(text))
            }
            ("UPPER" | "LOWER", [text]) => {
                let text = self.text_arg(wb, at, text)?;
                let changed: Option<String> =
                    text.chars().map(|c| in_case(c, name == "UPPER")).collect();
                match changed {
                    Some(text) => Ok(bounded_text(text)),
                    None => self.not_described(),
                }
            }
            ("PROPER", [text]) => {
                let text = self.text_arg(wb, at, text)?;
                let mut proper = String::with_capacity(text.len());
                let mut before = ' ';
                for c in text.chars() {
                    let changed = if c.is_alphabetic() {
                        in_case(c, !before.is_alphabetic())
                    } else {
                        Some(c)
                    };
                    // Whether a sign on top of a letter ends the word is not described.
                    let is_split = ('\u{300}'..='\u{36F}').contains(&before)
                        && (c.is_uppercase() || c.is_lowercase());
                    match changed.filter(|_| !is_split) {
                        Some(changed) => proper.push(changed),
                        None => return self.not_described(),
                    }
                    before = c;
                }
                Ok(bounded_text(proper))
            }
            ("CODE" | "UNICODE", [text]) => {
                let text = self.text_arg(wb, at, text)?;
                match text.chars().next() {
                    None => Err(CellError::Value),
                    Some(c) if name == "UNICODE" || c.is_ascii() || c == HARD_SPACE => {
                        Ok(CellValue::Number(f64::from(u32::from(c))))
                    }
                    // It depends on the language of Windows.
                    Some(_) => self.not_described(),
                }
            }
            ("CHAR", [number]) => {
                let number = self.single_number(wb, at, number)?.trunc();
                if !(1. ..=255.).contains(&number) {
                    return Err(CellError::Value);
                }
                match char::from(number as u8) {
                    c if c.is_ascii() || c == HARD_SPACE => Ok(text_of(&[c])),
                    _ => self.not_described(),
                }
            }
            ("UNICHAR", [number]) => {
                let number = self.single_number(wb, at, number)?.trunc();
                if !(1. ..=1_114_111.).contains(&number) {
                    return Err(CellError::Value);
                }
                let number = number as u32;
                // The last two of each part of Unicode are no letters.
                if number & 0xFFFE == 0xFFFE || (0xFDD0..=0xFDEF).contains(&number) {
                    return self.not_described();
                }
                Ok(text_of(&[char::from_u32(number).ok_or(CellError::Na)?]))
            }
            ("EXACT", [a, b]) => {
                let (a, b) = (self.text_arg(wb, at, a)?, self.text_arg(wb, at, b)?);
                Ok(CellValue::Bool(a == b))
            }
            ("REPT", [text, count]) => {
                let text = self.text_arg(wb, at, text)?;
                let count = self.single_number(wb, at, count)?;
                if count < 0. || !count.is_finite() {
                    return Err(CellError::Value);
                }
                let count = count as usize;
                if text.chars().count().saturating_mul(count) > MAX_CELL_TEXT_CHARS {
                    return Err(CellError::Value);
                }
                // Nothing at all can be repeated any number of times.
                let count = if text.is_empty() { 0 } else { count };
                Ok(bounded_text(text.repeat(count)))
            }
            ("FIND" | "SEARCH", [wanted, text] | [wanted, text, _]) => {
                let wanted = self.text_arg(wb, at, wanted)?;
                let text = self.letters(wb, at, text)?;
                let start = match args.get(2) {
                    Some(start) => self.single_number(wb, at, start)?.trunc(),
                    None => 1.,
                };
                self.search(name == "SEARCH", &wanted, text, start)
            }
            ("SUBSTITUTE", [text, old, new] | [text, old, new, _]) => {
                let text = self.text_arg(wb, at, text)?;
                let old = self.text_arg(wb, at, old)?;
                let new = self.text_arg(wb, at, new)?;
                let which = match args.get(3) {
                    Some(Expr::Missing) => return self.not_described(),
                    Some(which) => Some(self.single_number(wb, at, which)?.trunc()),
                    None => None,
                };
                if which.is_some_and(|which| which < 1.) {
                    return Err(CellError::Value);
                }
                if old.is_empty() {
                    return Ok(bounded_text(text));
                }
                if let Some(which) = which {
                    let found = text.match_indices(&old).nth(which as usize - 1);
                    let Some(from) = found.map(|(from, _)| from) else {
                        return Ok(bounded_text(text));
                    };
                    let mut text = text;
                    text.replace_range(from..from + old.len(), &new);
                    return Ok(bounded_text(text));
                }
                let times = text.matches(&old).count();
                let len = |text: &str| text.chars().count();
                let removed = times.saturating_mul(len(&old));
                let added = times.saturating_mul(len(&new));
                if (len(&text) - removed).saturating_add(added) > MAX_CELL_TEXT_CHARS {
                    return Err(CellError::Value);
                }
                Ok(bounded_text(text.replace(&old, &new)))
            }
            ("VALUE", [value]) => {
                let value = self.value(wb, at, value)?;
                self.unsupported |= unknown(&value);
                match value {
                    CellValue::Number(_) => Ok(value),
                    CellValue::Empty => Ok(CellValue::Number(0.)),
                    CellValue::Bool(_) => Err(CellError::Value),
                    text => {
                        let text = text.to_plain_string();
                        match regional_number(wb, &text) {
                            Some(Ok(n)) => Ok(CellValue::Number(n)),
                            _ if has_odd_space(&text) => self.not_described(),
                            result => match dates::value_moment(&text, wb.date_1904) {
                                dates::Meant::Number(n) => Ok(CellValue::Number(n)),
                                dates::Meant::Text if result.is_some() => Err(CellError::Value),
                                _ => self.not_described(),
                            },
                        }
                    }
                }
            }
            ("NUMBERVALUE", [text] | [text, _] | [text, _, _]) => {
                let text = self.text_arg(wb, at, text)?;
                let mut signs = own_signs(wb);
                for (sign, arg) in signs.iter_mut().zip(&args[1..]) {
                    match self.text_arg(wb, at, arg)?.chars().next() {
                        Some(first) => *sign = Some(first),
                        None => return self.not_described(),
                    }
                }
                // One that is not known matters only if the text can have it.
                let can_be_one = |c: char| matches!(c, '.' | ',') && !signs.contains(&Some(c));
                if signs.contains(&None) && text.contains(can_be_one) {
                    return self.not_described();
                }
                let decimal = signs[0].unwrap_or('.');
                let group = signs[1].unwrap_or(if decimal == ',' { '.' } else { ',' });
                let is_odd = |c: char| c.is_ascii_digit() || matches!(c, '%' | '+' | '-');
                if decimal == group || decimal == ' ' || is_odd(decimal) || is_odd(group) {
                    return self.not_described();
                }
                match number_value(&text, decimal, group)? {
                    Some(number) => Ok(CellValue::Number(number)),
                    None => self.not_described(),
                }
            }
            ("FIXED" | "DOLLAR", [number] | [number, _]) | ("FIXED", [number, _, _]) => {
                let number = self.single_number(wb, at, number)?;
                let places = match args.get(1) {
                    Some(places) => self.single_number(wb, at, places)?.trunc(),
                    None => 2.,
                };
                let is_plain = match args.get(2) {
                    Some(is_plain) => coerce_bool(&self.value(wb, at, is_plain)?)?,
                    None => false,
                };
                if places > 127. {
                    return Err(CellError::Value);
                }
                if !(-20. ..=20.).contains(&places) || number.abs() >= 1e15 {
                    return self.not_described();
                }
                let rounded = decimal::round(number, places as i32, Rounding::Nearest);
                if name == "FIXED" && rounded == 0. && number < 0. {
                    // Whether the minus stays is not described.
                    return self.not_described();
                }
                let mut format = String::from(if is_plain { "0" } else { "#,##0" });
                if places >= 1. {
                    format.push('.');
                    format.push_str(&"0".repeat(places as usize));
                }
                // The signs are those of the computer, not of the file.
                let [decimal, thousands] = match own_signs(wb) {
                    [None, None] if name == "DOLLAR" => [Some('.'), Some(',')],
                    signs => signs,
                };
                let has_group = !is_plain && rounded.abs() >= 1_000.;
                if (places >= 1. && decimal.is_none()) || (has_group && thousands.is_none()) {
                    return self.not_described();
                }
                let usual = crate::typing::Signs::default();
                let signs = crate::typing::Signs {
                    decimal: decimal.unwrap_or(usual.decimal),
                    thousands: thousands.unwrap_or(usual.thousands),
                };
                let negative = rounded < 0.;
                let rounded = CellValue::Number(if name == "DOLLAR" {
                    rounded.abs()
                } else {
                    rounded
                });
                let shown = numfmt::format_value_with(&rounded, Some(&format), wb.date_1904, signs);
                if name == "DOLLAR" {
                    let amount = format!("${}", shown.text);
                    return Ok(bounded_text(if negative {
                        format!("({amount})")
                    } else {
                        amount
                    }));
                }
                Ok(bounded_text(shown.text))
            }
            ("TEXT", [value, format]) => {
                let value = self.value(wb, at, value)?;
                self.unsupported |= unknown(&value);
                let format = self.text_arg(wb, at, format)?;
                let value = match &value {
                    CellValue::Text(_) | CellValue::RichText(_) => {
                        match regional_number(wb, &value.to_plain_string()) {
                            Some(Ok(n)) => CellValue::Number(n),
                            Some(Err(_)) => value,
                            None => return self.not_described(),
                        }
                    }
                    _ => value,
                };
                let Some(code) = file_format(wb, &format) else {
                    return self.not_described();
                };
                let mut signs = wb.region.signs();
                if let Some(group) = own_signs(wb)[1] {
                    signs.thousands = group;
                }
                let shown = numfmt::format_value_with(&value, Some(&code), wb.date_1904, signs);
                if wb.region.has_decimal_comma.is_none()
                    && shown.text.contains('.')
                    && code.eq_ignore_ascii_case("general")
                {
                    return self.not_described();
                }
                Ok(bounded_text(shown.text))
            }
            ("VALUETOTEXT" | "ARRAYTOTEXT", [value] | [value, _]) => {
                let is_strict = match args.get(1) {
                    Some(format) => match self.single_number(wb, at, format)? {
                        0. => false,
                        1. => true,
                        _ => return Err(CellError::Value),
                    },
                    None => false,
                };
                // Errors are written too.
                let grid = self.grid(wb, at, value);
                if self.limit_hit {
                    return Err(CellError::Limit);
                }
                self.written_grid(&grid, is_strict, name == "ARRAYTOTEXT")
            }
            ("TEXTBEFORE" | "TEXTAFTER", [_, _, ..]) if args.len() <= 6 => {
                self.beside(wb, at, args, name == "TEXTBEFORE")
            }
            ("REGEXTEST", [text, pattern] | [text, pattern, _]) => {
                let (text, pattern) = self.pattern_of(wb, at, text, pattern, args.get(2))?;
                match pattern.is_match(&text)? {
                    Some(found) => Ok(CellValue::Bool(found)),
                    None => self.not_described(),
                }
            }
            ("REGEXEXTRACT", [text, pattern, ..]) if args.len() <= 4 => {
                // The other ways to call it are in `extracted`.
                if self.is_set(wb, at, args, 2)? {
                    return self.not_described();
                }
                let (text, pattern) = self.pattern_of(wb, at, text, pattern, args.get(3))?;
                match pattern.find(&text)? {
                    Some(Some(found)) if !found.is_empty() => Ok(bounded_text(found)),
                    Some(None) => Err(CellError::Na),
                    _ => self.not_described(),
                }
            }
            ("REGEXREPLACE", [text, pattern, new, ..]) if args.len() <= 5 => {
                let new = self.text_arg(wb, at, new)?;
                let which = match args.get(3) {
                    None | Some(Expr::Missing) => 0.,
                    Some(which) => self.single_number(wb, at, which)?,
                };
                if which.fract() != 0. || which.abs() > MAX_CELL_TEXT_CHARS as f64 {
                    return self.not_described();
                }
                let (text, pattern) = self.pattern_of(wb, at, text, pattern, args.get(4))?;
                let longest = MAX_CELL_TEXT_CHARS;
                let mut work = |work| self.charge_work(work);
                match pattern.replace(&text, &new, which as i64, longest, &mut work)? {
                    Some(Some(text)) => Ok(bounded_text(text)),
                    Some(None) => Err(CellError::Value),
                    None => self.not_described(),
                }
            }
            _ => self.not_described(),
        }
    }

    /// Where a text is in another one, from a place on.
    fn search(
        &mut self,
        has_signs: bool,
        wanted: &str,
        mut text: Vec<char>,
        start: f64,
    ) -> Attempt<CellValue> {
        let is_nothing = wanted.is_empty() || (has_signs && wanted.chars().all(|c| c == '*'));
        if is_nothing && start > units(&text).max(1.) {
            // Nothing is everywhere, but whether also after the end is not described.
            return self.not_described();
        }
        if start < 1. || start - 1. > units(&text) {
            return Err(CellError::Value);
        }
        let from = start as usize - 1;
        let parts = if has_signs {
            text.iter_mut().for_each(|c| *c = fold(*c));
            parts_of(wanted)
        } else {
            Some(vec![wanted.chars().map(Some).collect()])
        };
        let Some(parts) = parts else {
            return self.not_described();
        };
        let has_double = text.iter().any(|&c| is_double(c));
        if from > text.len() || (has_double && parts.iter().flatten().any(Option::is_none)) {
            return self.not_described();
        }
        let mut work = 0;
        let found = place(&text, &parts, from, &mut work);
        if let Some(error) = self.charge_work(work) {
            return Err(error);
        }
        if text[..found.unwrap_or(from)].iter().any(|&c| is_double(c)) {
            return self.not_described();
        }
        match found {
            Some(at) => Ok(CellValue::Number(at as f64 + 1.)),
            None => Err(CellError::Value),
        }
    }

    fn written_grid(&mut self, grid: &Grid, is_strict: bool, is_array: bool) -> Attempt<CellValue> {
        // Whether one value has braces is not described.
        let is_known = if is_array {
            !grid.is_cut() && !(grid.is_one() && is_strict)
        } else {
            grid.is_one()
        };
        if !is_known {
            return self.not_described();
        }
        if let Some(error) = self.charge_work(grid.cells.len() as u64) {
            return Err(error);
        }
        let mut text = String::new();
        for (index, value) in grid.cells.iter().enumerate() {
            let Some(value) = written(value, is_strict) else {
                return self.not_described();
            };
            text.push_str(match index {
                0 => "",
                _ if !is_strict => ", ",
                _ if index % grid.cols == 0 => ";",
                _ => ",",
            });
            text.push_str(&value);
            if text.len() > 4 * MAX_CELL_TEXT_CHARS {
                return Err(CellError::Value);
            }
        }
        if is_strict && is_array {
            text = format!("{{{text}}}");
        }
        Ok(bounded_text(text))
    }

    /// The texts that another one is split at.
    fn marks(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        arg: Option<&Expr>,
        ignores_case: bool,
    ) -> Attempt<Vec<Vec<char>>> {
        let grid = match arg {
            None | Some(Expr::Missing) => return Ok(Vec::new()),
            Some(arg) => self.grid(wb, at, arg),
        };
        if grid.is_cut() {
            return self.not_described();
        }
        let mut marks = Vec::with_capacity(grid.cells.len());
        for value in &grid.cells {
            if let CellValue::Error(error) = value {
                return Err(*error);
            }
            self.unsupported |= unknown(value);
            let mark = value.to_plain_string();
            let fold = |c| if ignores_case { fold(c) } else { c };
            marks.push(mark.chars().map(fold).collect());
        }
        Ok(marks)
    }

    /// [`places_of`] with its work, for a text in which the case does not matter or does.
    fn split_places(
        &mut self,
        text: &[char],
        marks: &[Vec<char>],
        ignores_case: bool,
    ) -> Attempt<Vec<(usize, usize)>> {
        let work = (text.len() as u64).saturating_mul(marks.len() as u64 + 1);
        if let Some(error) = self.charge_work(work) {
            return Err(error);
        }
        let found = if ignores_case {
            let text: Vec<char> = text.iter().map(|&c| fold(c)).collect();
            places_of(&text, marks)
        } else {
            places_of(text, marks)
        };
        match found {
            Some(found) => Ok(found),
            None => self.not_described(),
        }
    }

    /// `TEXTBEFORE` and `TEXTAFTER`.
    fn beside(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
        is_before: bool,
    ) -> Attempt<CellValue> {
        if args[..2].contains(&Expr::Missing) || args.get(5) == Some(&Expr::Missing) {
            return self.not_described();
        }
        let text = self.letters(wb, at, &args[0])?;
        let which = match args.get(2) {
            None | Some(Expr::Missing) => 1.,
            Some(which) => self.single_number(wb, at, which)?.trunc(),
        };
        let ignores_case = self.is_set(wb, at, args, 3)?;
        let has_end = self.is_set(wb, at, args, 4)?;
        let marks = self.marks(wb, at, args.get(1), ignores_case)?;
        if text.is_empty() {
            return self.not_described();
        }
        if which == 0. || which > units(&text) {
            return Err(CellError::Value);
        }
        let from_end = which < 0.;
        if which.abs() > text.len() as f64 || (from_end && has_end) {
            return self.not_described();
        }
        if marks.iter().any(Vec::is_empty) {
            // Nothing is found at once, at the start or at the end.
            if marks.len() > 1 || which.abs() != 1. || has_end {
                return self.not_described();
            }
            let is_all = is_before == from_end;
            return Ok(text_of(if is_all { &text[..] } else { &[] }));
        }
        let mut places = self.split_places(&text, &marks, ignores_case)?;
        if has_end {
            if places.last().is_some_and(|place| place.1 == text.len()) {
                return self.not_described();
            }
            places.push((text.len(), text.len()));
        }
        let which = which as i64;
        let index = if from_end {
            places.len() as i64 + which
        } else {
            which - 1
        };
        let found = usize::try_from(index).ok().and_then(|i| places.get(i));
        match (found, args.get(5)) {
            (Some(&(from, _)), _) if is_before => Ok(text_of(&text[..from])),
            (Some(&(_, to)), _) => Ok(text_of(&text[to..])),
            (None, Some(other)) => {
                let other = self.value(wb, at, other)?;
                self.unsupported |= unknown(&other);
                Ok(other)
            }
            (None, None) => Err(CellError::Na),
        }
    }

    pub(super) fn text_split(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
    ) -> Attempt<Grid> {
        if !(2..=6).contains(&args.len()) || args[0] == Expr::Missing {
            return self.not_described();
        }
        let text = self.only_value(wb, at, &args[0])?.to_plain_string();
        let text: Vec<char> = text.chars().collect();
        let skips_empty = match args.get(3) {
            None | Some(Expr::Missing) => false,
            Some(arg) => coerce_bool(&self.only_value(wb, at, arg)?)?,
        };
        let ignores_case = self.is_set(wb, at, args, 4)?;
        let filler = match args.get(5) {
            None | Some(Expr::Missing) => CellValue::Error(CellError::Na),
            Some(arg) => {
                let grid = self.grid(wb, at, arg);
                if !grid.is_one() || unknown(&grid.first()) || grid.first().is_empty() {
                    return self.not_described();
                }
                grid.first()
            }
        };
        let across = self.marks(wb, at, args.get(1), ignores_case)?;
        let down = self.marks(wb, at, args.get(2), ignores_case)?;
        let all: Vec<Vec<char>> = across.iter().chain(&down).cloned().collect();
        let is_odd = |mark: &Vec<char>| mark.is_empty() || across.contains(mark);
        if text.is_empty()
            || all.is_empty()
            || across.iter().any(Vec::is_empty)
            || down.iter().any(is_odd)
        {
            return self.not_described();
        }
        // Whether any of them overlap.
        self.split_places(&text, &all, ignores_case)?;
        let mut split = |text: &[char], marks: &[Vec<char>]| -> Attempt<Vec<Vec<char>>> {
            let mut from = 0;
            let mut pieces = Vec::new();
            for (at, to) in self.split_places(text, marks, ignores_case)? {
                pieces.push(text[from..at].to_vec());
                from = to;
            }
            pieces.push(text[from..].to_vec());
            pieces.retain(|piece| !skips_empty || !piece.is_empty());
            Ok(pieces)
        };
        let mut rows = Vec::new();
        for row in split(&text, &down)? {
            rows.push(split(&row, &across)?);
        }
        if rows.is_empty() || rows.iter().any(Vec::is_empty) {
            // A row in which there is nothing but what is left out.
            return self.not_described();
        }
        let cols = rows.iter().map(Vec::len).max().unwrap_or(1);
        if rows.len().saturating_mul(cols) > self.limits.max_range_elements {
            return Err(self.hit_limit());
        }
        let mut cells = Vec::with_capacity(rows.len() * cols);
        for row in &rows {
            cells.extend(row.iter().map(|piece| text_of(piece)));
            cells.extend(std::iter::repeat_n(filler.clone(), cols - row.len()));
        }
        Ok(Grid::new(rows.len(), cols, cells))
    }

    /// `REGEXEXTRACT` with a third argument that is no 0: all matches beside each other, or
    /// the group of the first one.
    pub(super) fn extracted(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
        mode: f64,
    ) -> Attempt<Grid> {
        let text = self.only_value(wb, at, &args[0])?;
        let pattern = self.only_value(wb, at, &args[1])?;
        let [text, pattern] =
            [text, pattern].map(|value| Expr::Text(value.to_plain_string().into()));
        let (text, pattern) = self.pattern_of(wb, at, &text, &pattern, args.get(3))?;
        let found = if mode == 1. {
            pattern.find_all(&text, &mut |work| self.charge_work(work))?
        } else if mode == 2. {
            // Whether several groups are below or beside each other is not described.
            pattern.only_group(&text)?
        } else {
            return self.not_described();
        };
        match found {
            Some(found) if found.is_empty() => Err(CellError::Na),
            Some(found) => {
                let cells: Vec<CellValue> = found.into_iter().map(bounded_text).collect();
                Ok(Grid::new(1, cells.len(), cells))
            }
            None => self.not_described(),
        }
    }

    /// A text and the pattern to look for in it.
    fn pattern_of(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        text: &Expr,
        pattern: &Expr,
        ignores_case: Option<&Expr>,
    ) -> Attempt<(String, Arc<Pattern>)> {
        let text = self.text_arg(wb, at, text)?;
        let pattern = self.text_arg(wb, at, pattern)?;
        let ignores_case: Vec<Expr> = ignores_case.into_iter().cloned().collect();
        let ignores_case = self.is_set(wb, at, &ignores_case, 0)?;
        let (found, reading) = self.patterns.get(pattern, ignores_case);
        if let Some(error) = self.charge_work(reading + 16 * text.len() as u64) {
            return Err(error);
        }
        let Some(pattern) = found.filter(|pattern| pattern.is_for(&text)) else {
            return self.not_described();
        };
        // Once a search began, nothing can stop it.
        if !pattern.is_quick(&text) {
            return Err(self.hit_limit());
        }
        match self.charge_work(pattern.work_in(&text)) {
            Some(error) => Err(error),
            None => Ok((text, pattern)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SourceFormat;

    #[test]
    fn functions_are_in_order() {
        assert!(FUNCTIONS.is_sorted());
    }

    #[test]
    fn numbers_with_commas_are_read_only_in_groups_of_three() {
        let mut wb = Workbook::new("Groups", SourceFormat::Xlsx);
        wb.region.has_decimal_comma = Some(false);
        wb.region.thousands = Some(',');
        assert_eq!(regional_number(&wb, "-1,234,567.5"), Some(Ok(-1_234_567.5)));
        assert_eq!(regional_number(&wb, "12"), Some(Ok(12.)));
        assert_eq!(regional_number(&wb, "--1,234"), Some(Err(CellError::Value)));
        for text in ["1,2", "1,2345", "1234,567", ",123", "1,234.5,6"] {
            assert_eq!(regional_number(&wb, text), None, "{text}");
        }
    }

    #[test]
    fn signs_of_a_search_stand_for_letters() {
        for (wanted, text, found) in [
            ("b?d", "abcd", Some(1)),
            ("a*d", "xabcd", Some(1)),
            ("*c", "abc", Some(0)),
            ("~?", "ab?", Some(2)),
            ("a*a", "ab", None),
            ("", "", Some(0)),
        ] {
            let text: Vec<char> = text.chars().collect();
            let parts = parts_of(wanted).unwrap();
            assert_eq!(place(&text, &parts, 0, &mut 0), found, "{wanted}");
        }
        assert_eq!(parts_of("a~b"), None);
    }

    #[test]
    fn literal_marks_and_partial_region_information() {
        let mut wb = Workbook::new("Signs", SourceFormat::Xlsx);
        assert_eq!(
            file_format(&wb, r#"0"."\,0"#).as_deref(),
            Some(r#"0"."\,0"#)
        );
        assert_eq!(file_format(&wb, "0,0"), None);
        wb.region.has_decimal_comma = Some(true);
        assert_eq!(regional_number(&wb, "1,5e2"), Some(Ok(150.)));
        assert_eq!(regional_number(&wb, "1.234"), None);
        wb.region.thousands = Some('\u{a0}');
        assert_eq!(regional_number(&wb, "1\u{a0}234,5"), Some(Ok(1234.5)));
        assert_eq!(regional_number(&wb, "1\u{a0}23"), None);
        assert_eq!(regional_number(&wb, "\u{a0}123"), None);
    }
}

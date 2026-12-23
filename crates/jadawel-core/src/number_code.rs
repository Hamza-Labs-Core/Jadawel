// SPDX-License-Identifier: MPL-2.0
//! Number formats of other apps, as codes that Excel accepts. Excel refuses a whole
//! workbook for one code that it cannot read.

/// What another app says about how a value is shown.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Format {
    /// A built-in format by its number.
    BuiltIn(u32),
    Code(String),
    /// `TRUE` and `FALSE`, which have no format of their own in Excel.
    Boolean,
    /// Not a code that Excel or this app would show in the same way.
    Unknown,
}

/// The longest code, in the units that Excel counts.
const MAX_CODE: usize = 255;
/// Excel keeps a code in another form, where text takes twice as much room, and refuses one
/// that grows beyond this.
const MAX_ROOM: usize = 250;

/// A format by the name or code that Excel gives it on the clipboard.
pub(crate) fn from_excel(name: &str) -> Format {
    let id = match name {
        "" | "General" | "General Number" => 0,
        "Fixed" => 2,
        "Standard" => 4,
        "Currency" => 8,
        "Percent" => 10,
        "Scientific" => 11,
        "Short Date" => 14,
        "Medium Date" => 15,
        "Medium Time" => 18,
        "Long Time" => 19,
        "Short Time" => 20,
        "General Date" => 22,
        "Text" | "@" => 49,
        "Long Date" => return Format::Code("dddd, mmmm d, yyyy".into()),
        "Yes/No" => return Format::Code(r#""Yes";"Yes";"No""#.into()),
        "True/False" => return Format::Code(r#""True";"True";"False""#.into()),
        "On/Off" => return Format::Code(r#""On";"On";"Off""#.into()),
        "Euro Currency" => return Format::Code("[$€-2] #,##0.00_);[Red]([$€-2] #,##0.00)".into()),
        _ if name.eq_ignore_ascii_case("BOOLEAN") => return Format::Boolean,
        _ => return checked(with_calendar(name)),
    };
    Format::BuiltIn(id)
}

/// A format of LibreOffice, which writes the letters for days and years in the language
/// of the cell. `language` is its number.
pub(crate) fn from_libreoffice(code: &str, language: u32) -> Format {
    if code.eq_ignore_ascii_case("BOOLEAN") {
        return Format::Boolean;
    }
    if matches!(code, "" | "General" | "Standard") {
        return Format::BuiltIn(0);
    }
    // The language without its country.
    let (day, year) = match language & 0x3FF {
        0x07 => ('T', 'J'),
        0x0A | 0x16 => ('D', 'A'),
        0x0C => ('J', 'A'),
        0x10 => ('G', 'A'),
        0x13 => ('D', 'J'),
        _ => ('D', 'Y'),
    };
    let mut out = String::with_capacity(code.len());
    let mut rest = code;
    while let Some(ch) = rest.chars().next() {
        let len = closed_len(rest).unwrap_or_else(|| {
            let same = rest.chars().take_while(|c| *c == ch).count();
            let run = same * ch.len_utf8();
            let am_pm = rest.get(..5).is_some_and(|t| t == "AM/PM");
            match ch {
                _ if am_pm => 5,
                'N' => run,
                _ if ch.is_ascii_alphabetic() => run,
                _ => ch.len_utf8(),
            }
        });
        let part = &rest[..len];
        rest = &rest[len..];
        match ch {
            _ if part == "AM/PM" || !ch.is_ascii_alphabetic() => out.push_str(part),
            'N' => match len {
                2 => out.push_str("ddd"),
                3 => out.push_str("dddd"),
                4 => out.push_str("dddd, "),
                _ => return Format::Unknown,
            },
            _ if ch == day => out.push_str(&"d".repeat(len)),
            _ if ch == year => out.push_str(&"y".repeat(len)),
            'M' | 'm' | 'H' | 'h' | 'S' | 's' | 'E' | 'e' | 'd' | 'y' => out.push_str(part),
            // A word of a language that is not known here.
            _ => return Format::Unknown,
        }
    }
    checked(with_calendar(&out))
}

fn checked(code: String) -> Format {
    // The writer gives these their code in Excel.
    if is_valid(&crate::write::excel_format::code(&code)) {
        Format::Code(code)
    } else {
        Format::Unknown
    }
}

/// Quoted text, an escaped character or a part in brackets at the start.
fn closed_len(text: &str) -> Option<usize> {
    let first = text.chars().next()?;
    match first {
        '"' => Some(text[1..].find('"').map_or(text.len(), |end| end + 2)),
        '[' => Some(text.find(']').map_or(text.len(), |end| end + 1)),
        '\\' | '_' | '*' => {
            let next = text[1..].chars().next();
            Some(1 + next.map_or(0, char::len_utf8))
        }
        _ => None,
    }
}

/// Excel names its calendars `[HIJ]` and `[ENG]` on the clipboard and in SpreadsheetML,
/// and `B2` and `B1` in a workbook.
fn with_calendar(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut rest = code;
    while let Some(ch) = rest.chars().next() {
        let len = closed_len(rest).unwrap_or(ch.len_utf8());
        match &rest[..len] {
            tag if tag.eq_ignore_ascii_case("[HIJ]") => out.push_str("B2"),
            tag if tag.eq_ignore_ascii_case("[ENG]") => {}
            other => out.push_str(other),
        }
        rest = &rest[len..];
    }
    out
}

/// Whether Excel opens a workbook that has this code. This is a short list of what is
/// known to work, not of what is known to fail, so it says no to some codes that Excel
/// would open.
pub(crate) fn is_valid(code: &str) -> bool {
    if code.is_empty()
        || code.encode_utf16().count() > MAX_CODE
        || code.chars().any(char::is_control)
    {
        return false;
    }
    let mut room = 0;
    let mut sections = Vec::new();
    let mut rest = Some(code);
    while let Some(text) = rest {
        let Some((section, after)) = Section::read(text, &mut room) else {
            return false;
        };
        sections.push(section);
        rest = after;
    }
    let last = sections.len() - 1;
    room <= MAX_ROOM
        && last < 4
        && sections.iter().enumerate().all(|(i, section)| {
            let text = section.kind == Kind::Text;
            let place = if i < 3 {
                !text || i == last
            } else {
                !matches!(section.kind, Kind::Number | Kind::Date)
            };
            place && !(section.condition && (i > 1 || text))
        })
}

/// What a part of a code is for.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Literal,
    General,
    Number,
    Date,
    Text,
}

/// Everything that a part of a code may be made of.
#[derive(Clone, Copy, PartialEq)]
enum Token {
    /// Text in quotes, an escaped character, a space as wide as one, or a sign that
    /// stands for itself.
    Literal,
    /// A character that fills the cell.
    Fill,
    Condition,
    Color,
    /// `[$€-407]`
    Currency,
    /// `[$-409]`
    Language,
    /// `B1` and `B2`
    Calendar,
    General,
    /// `0`, `#` or `?`
    Place,
    /// A number that a fraction is divided by.
    Number,
    Point,
    Comma,
    Percent,
    Exponent,
    Slash,
    Colon,
    At,
    /// A letter for a part of a date or time, and how often it is there.
    Unit(char, usize),
    /// `[h]`, `[m]` or `[s]`
    Elapsed(char),
    Noon,
}

impl Token {
    /// The token at the start of `rest`, and its length.
    fn read(rest: &str, room: &mut usize) -> Option<(Self, usize)> {
        let first = rest.chars().next()?;
        if let Some(len) = closed_len(rest) {
            let part = &rest[..len];
            let token = match first {
                '"' => {
                    let text = part[1..].strip_suffix('"')?;
                    *room += 2 + 2 * text.encode_utf16().count();
                    Self::Literal
                }
                '[' => Self::bracket(part[1..].strip_suffix(']')?)?,
                // Nothing follows the sign that takes the next character.
                _ if len == 1 => return None,
                _ => {
                    *room += 2;
                    if first == '*' {
                        Self::Fill
                    } else {
                        Self::Literal
                    }
                }
            };
            return Some((token, len));
        }
        let starts = |word: &str| {
            rest.get(..word.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(word))
        };
        for (word, token) in [
            ("General", Self::General),
            ("AM/PM", Self::Noon),
            ("A/P", Self::Noon),
            ("B1", Self::Calendar),
            ("B2", Self::Calendar),
        ] {
            if starts(word) {
                return Some((token, word.len()));
            }
        }
        let run = |same: fn(char) -> bool| rest.find(|c| !same(c)).unwrap_or(rest.len());
        Some(match first {
            '0' | '#' | '?' => (Self::Place, 1),
            '1'..='9' => {
                let len = run(|c| c.is_ascii_digit());
                return (len <= 3).then_some((Self::Number, len));
            }
            '.' => (Self::Point, 1),
            ',' => (Self::Comma, 1),
            '%' => (Self::Percent, 1),
            '/' => (Self::Slash, 1),
            ':' => (Self::Colon, 1),
            '@' => (Self::At, 1),
            'E' if rest[1..].starts_with(['+', '-']) => (Self::Exponent, 2),
            '$' | '-' | '+' | '(' | ')' | ' ' => (Self::Literal, 1),
            // Some languages put these spaces between groups of digits.
            '€' | '£' | '¥' | '\u{a0}' | '\u{202f}' => {
                *room += 2;
                (Self::Literal, first.len_utf8())
            }
            _ => {
                let unit = first.to_ascii_lowercase();
                let len = rest
                    .find(|c: char| c.to_ascii_lowercase() != unit)
                    .unwrap_or(rest.len());
                let ok = match unit {
                    'y' => matches!(len, 2 | 4),
                    'm' => len <= 5,
                    'd' => len <= 4,
                    'h' | 's' => len <= 2,
                    _ => false,
                };
                return ok.then_some((Self::Unit(unit, len), len));
            }
        })
    }

    /// The token for what is between `[` and `]`.
    fn bracket(inner: &str) -> Option<Self> {
        if let Some(inner) = inner.strip_prefix('$') {
            let (symbol, language) = inner.split_once('-').unwrap_or((inner, ""));
            let hex = language.bytes().all(|b| b.is_ascii_hexdigit()) && language.len() <= 8;
            let named = symbol.is_empty()
                && ["x-sysdate", "x-systime"]
                    .iter()
                    .any(|name| language.eq_ignore_ascii_case(name));
            let short = symbol.encode_utf16().count() <= 30 && !symbol.contains(['[', '"', ';']);
            return match (symbol.is_empty(), language.is_empty()) {
                (true, true) => None,
                (true, false) => (hex || named).then_some(Self::Language),
                (false, _) => (hex && short).then_some(Self::Currency),
            };
        }
        let inner = inner.to_ascii_lowercase();
        if is_condition(&inner) {
            return Some(Self::Condition);
        }
        if is_color(&inner) {
            return Some(Self::Color);
        }
        let unit = inner.chars().next()?;
        let same = matches!(unit, 'h' | 'm' | 's') && inner.chars().all(|c| c == unit);
        (same && inner.len() <= 2).then_some(Self::Elapsed(unit))
    }
}

struct Section {
    kind: Kind,
    condition: bool,
}

impl Section {
    /// The section at the start of `code`, and the code after its `;`.
    fn read<'a>(code: &'a str, room: &mut usize) -> Option<(Self, Option<&'a str>)> {
        let mut tokens = Vec::new();
        let mut rest = code;
        let after = loop {
            if rest.is_empty() {
                break None;
            }
            if let Some(after) = rest.strip_prefix(';') {
                break Some(after);
            }
            let (token, len) = Token::read(rest, room)?;
            tokens.push(token);
            *room += 2;
            rest = &rest[len..];
        };
        let count = |wanted: Token| tokens.iter().filter(|t| **t == wanted).count();
        let once = [
            Token::Condition,
            Token::Color,
            Token::Calendar,
            Token::General,
            Token::Fill,
            Token::Exponent,
            Token::At,
            Token::Noon,
        ];
        if once.into_iter().any(|token| count(token) > 1)
            || count(Token::Currency) + count(Token::Language) > 1
        {
            return None;
        }
        // Colours, conditions, languages and calendars come before anything else.
        let leads = |token: &Token| {
            matches!(
                token,
                Token::Condition | Token::Color | Token::Language | Token::Calendar
            )
        };
        let start = tokens.iter().position(|t| !leads(t));
        let body = &tokens[start.unwrap_or(tokens.len())..];
        if body.iter().any(leads) {
            return None;
        }
        let has = |wanted: fn(&Token) -> bool| body.iter().any(wanted);
        let kind = if has(|t| matches!(t, Token::Unit(..) | Token::Elapsed(_) | Token::Noon)) {
            Kind::Date
        } else if has(|t| *t == Token::At) {
            Kind::Text
        } else if has(|t| *t == Token::General) {
            Kind::General
        } else if has(|t| *t == Token::Place) {
            Kind::Number
        } else {
            Kind::Literal
        };
        let ok = match kind {
            Kind::Number => is_number(body),
            Kind::Date => is_date(body),
            Kind::Text | Kind::General | Kind::Literal => body.iter().all(|t| match t {
                Token::Literal | Token::Fill | Token::Currency => true,
                Token::At => kind == Kind::Text,
                Token::General => kind == Kind::General,
                _ => false,
            }),
        };
        let calendar = count(Token::Calendar) == 0 || kind == Kind::Date;
        let section = Self {
            kind,
            condition: count(Token::Condition) > 0,
        };
        (ok && calendar).then_some((section, after))
    }
}

/// Places for digits, with text anywhere between them.
fn is_number(body: &[Token]) -> bool {
    let place = |i: usize| body.get(i) == Some(&Token::Place);
    let before = |i: usize| i.checked_sub(1).map(|i| body[i]);
    let find = |wanted: Token| body.iter().position(|t| *t == wanted);
    let (point, exponent, slash) = (
        find(Token::Point),
        find(Token::Exponent),
        find(Token::Slash),
    );
    if slash.is_some() && (point.is_some() || exponent.is_some() || find(Token::Comma).is_some()) {
        return false;
    }
    // Nothing but text follows `/16`.
    let whole = find(Token::Number);
    if whole.is_some_and(|n| body[n..].contains(&Token::Place)) {
        return false;
    }
    body.iter().enumerate().all(|(i, token)| match token {
        Token::Literal | Token::Fill | Token::Currency | Token::Place | Token::Percent => true,
        Token::Point => {
            Some(i) == point
                && (before(i) == Some(Token::Place) || place(i + 1))
                && exponent.is_none_or(|e| i < e)
        }
        // Groups before the point, and thousands left out at the end.
        Token::Comma => {
            matches!(before(i), Some(Token::Place | Token::Comma))
                && exponent.is_none()
                && !(point.is_some_and(|p| p < i) && body[i..].contains(&Token::Place))
        }
        Token::Exponent => matches!(before(i), Some(Token::Place | Token::Point)) && place(i + 1),
        Token::Slash => {
            Some(i) == slash
                && before(i) == Some(Token::Place)
                && matches!(body.get(i + 1), Some(Token::Place | Token::Number))
        }
        Token::Number => slash.is_some_and(|s| s + 1 == i),
        _ => false,
    })
}

/// Parts of a date and a time, with text anywhere between them.
fn is_date(body: &[Token]) -> bool {
    let mut elapsed = None;
    let mut units = 0;
    // Where the parts of a second are, such as the `.00` of `ss.00`.
    let mut parts = 0..0;
    for (i, token) in body.iter().enumerate() {
        let ok = match token {
            Token::Literal | Token::Fill | Token::Currency => true,
            // Between two parts, but never before the first one.
            Token::Slash | Token::Colon | Token::Comma => units > 0 || elapsed.is_some(),
            Token::Point => {
                let digits = body[i + 1..].iter().take_while(|t| **t == Token::Place);
                let after = i.checked_sub(1).map(|i| body[i]);
                let second = matches!(after, Some(Token::Unit('s', _) | Token::Elapsed('s')));
                let digits = digits.count();
                if second && digits > 0 {
                    parts = i + 1..i + 1 + digits;
                }
                digits <= 3 && (units > 0 || elapsed.is_some())
            }
            Token::Place => parts.contains(&i),
            Token::Unit(unit, _) => {
                units += 1;
                // Only what is smaller goes on after an elapsed time.
                match elapsed {
                    None => true,
                    Some('h') => matches!(unit, 'm' | 's'),
                    Some('m') => *unit == 's',
                    Some(_) => false,
                }
            }
            Token::Elapsed(unit) => units == 0 && elapsed.replace(*unit).is_none(),
            Token::Noon => true,
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    let noon = body.contains(&Token::Noon);
    !(noon && (elapsed.is_some() || units == 0))
}

fn is_condition(inner: &str) -> bool {
    let number = ["<=", ">=", "<>", "<", ">", "="]
        .iter()
        .find_map(|sign| inner.strip_prefix(sign));
    number.is_some_and(|n| {
        let digits = n.strip_prefix('-').unwrap_or(n);
        digits.len() <= 15
            && digits.starts_with(|c: char| c.is_ascii_digit())
            && digits.ends_with(|c: char| c.is_ascii_digit())
            && digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && n.parse::<f64>().is_ok()
    })
}

fn is_color(inner: &str) -> bool {
    let names = [
        "black", "white", "red", "green", "blue", "yellow", "magenta", "cyan",
    ];
    names.contains(&inner)
        || inner
            .strip_prefix("color")
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| (1..=56).contains(&n))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Excel said when it opened a workbook with each of these codes.
    const EXCEL: &str = include_str!("../tests/fixtures/excel-number-formats.tsv");

    #[test]
    fn no_code_that_excel_refuses_is_valid() {
        for line in EXCEL.lines() {
            let (says, code) = line.split_once('\t').unwrap();
            let code = code.replace("{TAB}", "\t").replace("{LF}", "\n");
            if says == "no" {
                assert!(!is_valid(&code), "Excel refuses {code:?}");
            }
        }
        // What Excel itself writes is all there.
        for usual in [
            "0.00E+00",
            "##0.0E+0",
            "# ?/?",
            "# ??/16",
            "[h]:mm:ss",
            "mm:ss.0",
            "h:mm AM/PM",
            "dd\\/mm\\/yyyy;@",
            "[$-409]d\\-mmm\\-yy;@",
            "[$-F800]dddd\\,\\ mmmm\\ dd\\,\\ yyyy",
            "[$-1170401]d mmmm yyyy",
            "B2[$-2060401]dd/mm/yyyy",
            "#,##0.00 \"ر.س\"",
            "[$ر.س.‏-401] #,##0.00_-;[Red]-[$ر.س.‏-401] #,##0.00",
            "_($* #,##0.00_);_($* (#,##0.00);_($* \"-\"??_);_(@_)",
            "_-* #,##0.00\\ \"€\"_-;\\-* #,##0.00\\ \"€\"_-;_-* \"-\"??\\ \"€\"_-;_-@_-",
            "[>=1000000]0.0,,\"M\";[>=1000]0.0,\"K\";0",
            "[Color10]0;[Red]-0",
            "0\" of 10\"",
            "yyyy\"年\"m\"月\"",
            "000-00-0000",
            "[<=9999999]000-0000;(000) 000-0000",
            "dd.mm.yyyy hh:mm",
            "#,##0.0,,",
            "# ?/8",
            "m/d/yy h:mm;@",
            "[$-x-sysdate]dddd, mmmm dd, yyyy",
            "[$-F400]h:mm:ss\\ AM/PM",
            "[mm]:ss.00",
            "[Red][<0]0.00%;[Blue][>=1]0.00%;General",
            "General\" kg\"",
            "\"No. \"@",
            "$#,##0.00_);[Red]($#,##0.00)",
            "[$SAR]\\ #,##0.00",
            "#,##0.00 €",
            "###0;-###0",
            ";;;",
        ] {
            assert!(is_valid(usual), "{usual}");
        }
    }

    #[test]
    fn other_apps_are_translated() {
        let code = |s: &str| Format::Code(s.into());
        assert_eq!(
            from_excel("[HIJ][$-2060401]dd/mm/yyyy"),
            code("B2[$-2060401]dd/mm/yyyy")
        );
        assert_eq!(
            from_excel("[ENG][$-409]d\\-mmm;@"),
            code("[$-409]d\\-mmm;@")
        );
        assert_eq!(from_excel("[~hijri]yyyy-mm-dd"), code("[~hijri]yyyy-mm-dd"));
        assert_eq!(from_excel("On/Off"), code(r#""On";"On";"Off""#));
        assert_eq!(from_excel("[[["), Format::Unknown);
        assert_eq!(from_excel("0 [Blau]"), Format::Unknown);
        assert_eq!(from_libreoffice("BOOLEAN", 1033), Format::Boolean);
        assert_eq!(from_libreoffice("TT.MM.JJJJ", 1031), code("dd.MM.yyyy"));
        assert_eq!(from_libreoffice("JJ/MM/AAAA", 1036), code("dd/MM/yyyy"));
        assert_eq!(
            from_libreoffice("NNNNMMMM D, YYYY", 1033),
            code("dddd, MMMM d, yyyy")
        );
        assert_eq!(
            from_libreoffice("HH:MM:SS AM/PM", 1033),
            code("HH:MM:SS AM/PM")
        );
        for odd in ["TT.MM.JJJJ", "QQ YYYY"] {
            assert_eq!(from_libreoffice(odd, 1033), Format::Unknown);
        }
    }
}

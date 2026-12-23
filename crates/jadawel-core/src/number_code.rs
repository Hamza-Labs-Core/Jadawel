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
    /// Not a code that Excel or this app would show in the same way. Holds whether it
    /// is one for numbers, not for dates or times.
    Unknown {
        number: bool,
    },
}

/// The longest code, in the units that Excel counts.
const MAX_CODE: usize = 255;
/// Excel keeps text in a code twice as large as digits, and refuses codes that grow
/// beyond this.
const MAX_LITERALS: usize = 250;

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
                _ => return unknown(code),
            },
            _ if ch == day => out.push_str(&"d".repeat(len)),
            _ if ch == year => out.push_str(&"y".repeat(len)),
            'M' | 'm' | 'H' | 'h' | 'S' | 's' | 'E' | 'e' | 'd' | 'y' => out.push_str(part),
            // A word of a language that is not known here.
            _ => return unknown(code),
        }
    }
    checked(with_calendar(&out))
}

fn unknown(code: &str) -> Format {
    let mut rest = code;
    let mut number = false;
    while let Some(ch) = rest.chars().next() {
        number |= matches!(ch, '0' | '#' | '?');
        rest = &rest[closed_len(rest).unwrap_or(ch.len_utf8())..];
    }
    Format::Unknown { number }
}

fn checked(code: String) -> Format {
    // The writer gives these their code in Excel.
    if is_valid(&crate::write::excel_format::code(&code)) {
        Format::Code(code)
    } else {
        unknown(&code)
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

/// What a part of a code is for.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Literal,
    General,
    Number,
    Date,
    Text,
}

/// Whether Excel opens a workbook that has this code. Says no to a few that it opens.
pub(crate) fn is_valid(code: &str) -> bool {
    if code.is_empty() || code.encode_utf16().count() > MAX_CODE {
        return false;
    }
    let mut literals = 0;
    let mut sections = Vec::new();
    let mut rest = code;
    loop {
        let Some((section, len)) = Section::read(rest, &mut literals) else {
            return false;
        };
        sections.push(section);
        match rest[len..].strip_prefix(';') {
            Some(after) => rest = after,
            None => break,
        }
    }
    let last = sections.len() - 1;
    literals <= MAX_LITERALS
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

struct Section {
    kind: Kind,
    condition: bool,
}

impl Section {
    /// The section at the start of `code`, and its length.
    fn read(code: &str, literals: &mut usize) -> Option<(Self, usize)> {
        let mut kind = Kind::Literal;
        let (mut condition, mut color, mut calendar) = (false, false, false);
        let (mut slash, mut exponent, mut point) = (false, false, false);
        // The unit in brackets, such as the `h` of `[h]:mm`.
        let mut elapsed = None;
        let mut plain_units = String::new();
        // Whether anything but brackets was there.
        let mut started = false;
        let mut previous = ' ';
        let mut i = 0;
        while let Some(ch) = code[i..].chars().next() {
            if ch == ';' {
                break;
            }
            let rest = &code[i..];
            let mut len = ch.len_utf8();
            if let Some(closed) = closed_len(rest) {
                len = closed;
                let part = &rest[..len];
                match ch {
                    '"' if len < 2 || !part.ends_with('"') => return None,
                    '"' => *literals += 4 + 2 * part[1..len - 1].encode_utf16().count(),
                    '[' => {
                        let inner = part.strip_suffix(']')?[1..].to_ascii_lowercase();
                        if let Some(symbol) = inner.strip_prefix('$') {
                            let symbol = symbol.split('-').next().unwrap_or_default();
                            if symbol.chars().count() > 30 {
                                return None;
                            }
                        } else if is_condition(&inner) {
                            if std::mem::replace(&mut condition, true) {
                                return None;
                            }
                        } else if is_color(&inner) {
                            if std::mem::replace(&mut color, true) {
                                return None;
                            }
                        } else if matches!(&*inner, "dbnum1" | "dbnum2" | "dbnum3" | "dbnum4") {
                        } else {
                            let unit = elapsed_unit(&inner)?;
                            let twice = elapsed.replace(unit).is_some();
                            if twice || plain_units.contains(unit) || !turn(&mut kind, Kind::Date) {
                                return None;
                            }
                            started = true;
                            previous = unit;
                        }
                    }
                    // Nothing follows the sign that takes the next character.
                    _ if len == 1 => return None,
                    _ => *literals += 4,
                }
                started |= ch != '[';
                i += len;
                continue;
            }
            let lower = ch.to_ascii_lowercase();
            let general = rest.get(..7).filter(|t| t.eq_ignore_ascii_case("General"));
            if let Some(word) = general {
                if kind != Kind::Literal {
                    return None;
                }
                kind = Kind::General;
                len = word.len();
            } else if !started && lower == 'b' && rest[1..].starts_with(['1', '2']) {
                calendar = true;
                len = 2;
            } else {
                let ok = match ch {
                    '0' if kind == Kind::Date => {
                        // Parts of a second: a point and up to three digits.
                        let digits = rest.bytes().take_while(|b| *b == b'0').count();
                        len = digits;
                        previous == '.' && digits <= 3 && !std::mem::replace(&mut point, true)
                    }
                    '0' | '#' | '?' => turn(&mut kind, Kind::Number),
                    '1'..='9' => kind == Kind::Number,
                    '.' | ',' if kind == Kind::Date => true,
                    ',' if kind == Kind::Text => true,
                    '.' | ',' | '%' => turn(&mut kind, Kind::Number),
                    '/' if kind == Kind::Date => true,
                    '/' => {
                        let digit = |c: char| c.is_ascii_digit() || matches!(c, '#' | '?');
                        let next = rest[1..].trim_start_matches(' ').chars().next();
                        kind == Kind::Number
                            && !std::mem::replace(&mut slash, true)
                            && digit(previous)
                            && next.is_some_and(digit)
                    }
                    ':' => matches!(kind, Kind::Date | Kind::Text),
                    '@' => turn(&mut kind, Kind::Text),
                    'E' if kind == Kind::Number => {
                        let digit = rest[1..]
                            .strip_prefix(['+', '-'])
                            .is_some_and(|t| t.starts_with(['0', '#', '?']));
                        len = 2;
                        digit
                            && matches!(previous, '0' | '#' | '?' | '.')
                            && !std::mem::replace(&mut exponent, true)
                    }
                    'a' | 'A' if is_noon(rest) > 0 => {
                        len = is_noon(rest);
                        turn(&mut kind, Kind::Date)
                    }
                    'E' | 'B' | 'N' | 'n' => false,
                    _ if matches!(lower, 'y' | 'm' | 'd' | 'h' | 's') => {
                        plain_units.push(lower);
                        elapsed != Some(lower) && turn(&mut kind, Kind::Date)
                    }
                    // An era or a Buddhist year in some languages, otherwise text.
                    _ if matches!(lower, 'e' | 'b' | 'g') => turn(&mut kind, Kind::Date),
                    _ if ch.is_control() => false,
                    _ if ch.is_ascii_alphabetic() || !ch.is_ascii() => {
                        *literals += 4;
                        kind != Kind::General && kind != Kind::Text
                    }
                    _ => true,
                };
                if !ok {
                    return None;
                }
            }
            if ch != ' ' {
                previous = ch;
            }
            started = true;
            i += len;
        }
        let numbers = matches!(kind, Kind::Number | Kind::Text);
        // A fraction has no point, and Excel does not combine it with an exponent.
        let fraction = slash && (exponent || code[..i].contains('.'));
        if calendar && numbers || fraction {
            return None;
        }
        Some((Self { kind, condition }, i))
    }
}

/// Say what the section is for. `false` if it was for something else.
fn turn(kind: &mut Kind, new: Kind) -> bool {
    let ok = *kind == Kind::Literal || *kind == new;
    *kind = new;
    ok
}

/// The length of `AM/PM` or `A/P` at the start.
fn is_noon(text: &str) -> usize {
    let starts = |word: &str| {
        text.get(..word.len())
            .is_some_and(|t| t.eq_ignore_ascii_case(word))
    };
    [("am/pm", 5), ("a/p", 3)]
        .into_iter()
        .find(|(word, _)| starts(word))
        .map_or(0, |(_, len)| len)
}

fn elapsed_unit(inner: &str) -> Option<char> {
    let unit = inner.chars().next()?;
    (matches!(unit, 'h' | 'm' | 's') && inner.chars().all(|c| c == unit)).then_some(unit)
}

fn is_condition(inner: &str) -> bool {
    let number = ["<=", ">=", "<>", "<", ">", "="]
        .iter()
        .find_map(|sign| inner.strip_prefix(sign));
    number.is_some_and(|n| {
        n.bytes()
            .all(|b| b.is_ascii_digit() || b == b'.' || b == b'-')
            && n.parse::<f64>().is_ok()
    })
}

fn is_color(inner: &str) -> bool {
    let names = [
        "black", "white", "red", "green", "blue", "yellow", "magenta", "cyan",
    ];
    let number = inner.strip_prefix("color").map(str::trim_start);
    names.contains(&inner)
        || number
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
        let mut stricter = Vec::new();
        for line in EXCEL.lines() {
            let (says, code) = line.split_once('\t').unwrap();
            let code = code.replace("{TAB}", "\t").replace("{LF}", "\n");
            if says == "no" {
                assert!(!is_valid(&code), "Excel refuses {code:?}");
            } else if !is_valid(&code) {
                stricter.push(code);
            }
        }
        // Only odd ones that Excel itself never writes.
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
            ";;;",
        ] {
            assert!(is_valid(usual), "{usual}");
        }
        assert!(stricter.len() < 45, "{} {stricter:#?}", stricter.len());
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
        assert_eq!(from_excel("[[["), Format::Unknown { number: false });
        assert_eq!(from_excel("0 [Blau]"), Format::Unknown { number: true });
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
            assert_eq!(
                from_libreoffice(odd, 1033),
                Format::Unknown { number: false }
            );
        }
    }
}

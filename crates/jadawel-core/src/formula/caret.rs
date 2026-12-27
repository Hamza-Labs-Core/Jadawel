// SPDX-License-Identifier: MPL-2.0
//! What a formula that is being typed is about: the function and the argument at the caret, the
//! word that is being written, what could stand there, and the cells that it names.
use super::functions::{choices, function, functions, Choice, Function, COMMON};
use super::point::{ends_in_number, takes_reference};
use crate::go_to::search_key;
use crate::model::{col_name_to_index, parse_cell_ref, MergedRange};
use crate::model::{MAX_EXCEL_COLS, MAX_EXCEL_ROWS};
use std::ops::Range;

/// The most that a list offers.
const MAX_OFFERS: usize = 40;

/// The function whose brackets the caret is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub name: String,
    /// The argument at the caret, counted from 0.
    pub argument: usize,
    /// Where this argument begins.
    from: usize,
    /// The caret is not in other brackets within the argument.
    is_direct: bool,
}

/// What the caret is in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Place {
    call: Option<Call>,
    word: Option<Range<usize>>,
}

struct Open {
    /// Empty for other brackets.
    name: String,
    argument: usize,
    from: usize,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '\\' | '?')
}

/// Where the word that begins here ends.
fn word_end(text: &str, start: usize) -> usize {
    let rest = &text[start..];
    start + rest.find(|c: char| !is_word(c)).unwrap_or(rest.len())
}

/// Behind the text, the name in quotes or the square brackets that begin here. `None` if they
/// are not closed.
fn behind(text: &str, start: usize) -> Option<usize> {
    let mut chars = text[start..].char_indices();
    let (_, first) = chars.next()?;
    let mut depth = 1;
    while let Some((at, c)) = chars.next() {
        match (first, c) {
            ('[', '\'') => {
                chars.next();
            }
            ('[', '[') => depth += 1,
            ('[', ']') => depth -= 1,
            ('[', _) => {}
            // Two quotes in it are the end of one and the start of another.
            (quote, c) if c == quote => depth = 0,
            _ => {}
        }
        if depth == 0 {
            return Some(start + at + c.len_utf8());
        }
    }
    None
}

fn place(text: &str, caret: usize, has_decimal_comma: bool) -> Place {
    if !text.starts_with('=') || caret == 0 || !text.is_char_boundary(caret) {
        return Place::default();
    }
    let mut open: Vec<Open> = Vec::new();
    let (mut at, mut word) = (1, None);
    let mut name = "";
    while at < caret {
        let Some(c) = text[at..].chars().next() else {
            break;
        };
        let last = std::mem::take(&mut name);
        let mut next = at + c.len_utf8();
        match c {
            '"' | '\'' | '[' => match behind(text, at) {
                Some(end) if end <= caret => next = end,
                _ => break,
            },
            '(' | '{' => open.push(Open {
                name: last.to_owned(),
                argument: 0,
                from: next,
            }),
            ')' | '}' => {
                open.pop();
            }
            ',' if has_decimal_comma && ends_in_number(&text[..next]) => {}
            ',' | ';' => {
                if let Some(inner) = open.last_mut() {
                    inner.argument += 1;
                    inner.from = next;
                }
            }
            c if is_word(c) => {
                next = word_end(text, at);
                if caret <= next {
                    word = Some(at..next);
                    break;
                }
                name = &text[at..next];
            }
            _ => {}
        }
        at = next;
    }
    let inner = open.iter().rposition(|open| !open.name.is_empty());
    let call = inner.map(|index| Call {
        name: open[index].name.to_ascii_uppercase(),
        argument: open[index].argument,
        from: open[index].from,
        is_direct: index + 1 == open.len(),
    });
    Place { call, word }
}

/// The names that a formula can use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    /// They are offered. Those with `true` are tables.
    pub offered: Vec<(String, bool)>,
    /// They work too, but Excel does not list them.
    pub hidden: Vec<String>,
}

impl Names {
    fn has(&self, key: &str) -> bool {
        let offered = self.offered.iter().map(|(name, _)| name);
        let mut all = offered.chain(&self.hidden);
        all.any(|name| search_key(name) == key)
    }
}

/// Something that can be put where the caret is.
#[derive(Debug, Clone)]
pub enum Offer {
    Function(&'static Function),
    /// Cells with a name.
    Name(String),
    Table(String),
    /// A value for the argument.
    Choice(Choice),
}

impl Offer {
    pub fn label(&self) -> &str {
        match self {
            Offer::Function(function) => function.name,
            Offer::Name(name) | Offer::Table(name) => name,
            Offer::Choice(choice) => choice.value,
        }
    }

    /// What is written, and how far the caret is from its end.
    fn written(&self) -> String {
        match self {
            Offer::Function(function) => call_of(function),
            other => other.label().to_owned(),
        }
    }
}

/// `SUM(`, or `TODAY()` when there is nothing to fill in.
fn call_of(function: &Function) -> String {
    let end = if function.has_arguments() { "(" } else { "()" };
    format!("{}{end}", function.name)
}

/// What to show for a formula while it is typed.
#[derive(Debug, Clone, Default)]
pub struct Help {
    pub offers: Vec<Offer>,
    /// The function whose arguments are being typed, if it is known.
    pub call: Option<(&'static Function, usize)>,
    /// What an offer takes the place of.
    replaced: Range<usize>,
}

impl Help {
    /// The text with one of the offers in it, and where the caret is then.
    pub fn accept(&self, text: &str, index: usize) -> Option<(String, usize)> {
        let offer = self.offers.get(index)?;
        put_in(text, self.replaced.clone(), &offer.written())
    }
}

/// Write a function at the caret, or a whole formula with it if there is none yet.
pub fn insert_function(text: &str, caret: usize, function: &Function) -> Option<(String, usize)> {
    let new = call_of(function);
    if text.trim().is_empty() {
        let text = format!("={new}");
        let caret = text.len();
        return Some((text, caret));
    }
    if !text.starts_with('=') {
        return None;
    }
    // A word that was begun was the search for the function.
    let word = place(text, caret, false).word;
    let word = word.filter(|word| word.end == caret && is_begun(&text[word.clone()]));
    put_in(text, word.unwrap_or(caret.max(1)..caret.max(1)), &new)
}

/// Whether a word can be the start of a name, and is no cell or value.
fn is_begun(word: &str) -> bool {
    word.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && !word.contains('$')
        && parse_cell_ref(word).is_none()
        && !["TRUE", "FALSE"]
            .iter()
            .any(|value| word.eq_ignore_ascii_case(value))
}

fn put_in(text: &str, range: Range<usize>, new: &str) -> Option<(String, usize)> {
    let (before, after) = (text.get(..range.start)?, text.get(range.end..)?);
    Some((format!("{before}{new}{after}"), range.start + new.len()))
}

/// What to show when the caret is here.
pub fn help(text: &str, caret: usize, has_decimal_comma: bool, names: &Names) -> Help {
    let Place { call, word } = place(text, caret, has_decimal_comma);
    let mut help = Help {
        call: (call.as_ref()).and_then(|call| Some((function(&call.name)?, call.argument))),
        ..Help::default()
    };
    let word = word.filter(|word| word.end == caret);
    // Nothing takes the place of a name that is written in full.
    if (word.as_ref()).is_some_and(|word| names.has(&search_key(&text[word.clone()]))) {
        return help;
    }
    if let Some(call) = call.filter(|call| call.is_direct) {
        let typed = &text[call.from..caret];
        let start = call.from + (typed.len() - typed.trim_start().len());
        let after = text[caret..].trim_start().chars().next();
        let is_end = after.is_none_or(|c| matches!(c, ',' | ';' | ')'));
        let typed = typed.trim_start().to_lowercase();
        let all = choices(&call.name, call.argument);
        let is_one = |choice: &&Choice| choice.value.to_lowercase() == typed;
        if is_end && !all.iter().any(|choice| is_one(&choice)) {
            let fits = |choice: &&Choice| choice.value.to_lowercase().starts_with(&typed);
            let fitting = all.iter().filter(fits).copied().map(Offer::Choice);
            help.offers.extend(fitting);
            help.replaced = start..caret;
        }
    }
    let Some(word) = word else {
        return help;
    };
    // A choice takes the place of this word too, and then both can be offered.
    if help.offers.is_empty() || help.replaced == word {
        help.offers
            .extend(words(text, &word, has_decimal_comma, names));
        help.replaced = word;
    }
    help
}

/// The functions and names that a word could become.
fn words(text: &str, word: &Range<usize>, comma: bool, names: &Names) -> Vec<Offer> {
    let typed = &text[word.clone()];
    let starts_well = typed.starts_with(|c: char| c.is_alphabetic() || c == '_');
    let is_after_range = text[..word.start].trim_end().ends_with(':');
    if !starts_well
        || typed.contains('$')
        || is_after_range
        || parse_cell_ref(typed).is_some()
        || !takes_reference(text, word.start, word.end, comma)
    {
        return Vec::new();
    }
    let key = search_key(typed);
    let is_done =
        matches!(key.as_str(), "true" | "false") || is_used_before(&text[..word.start], &key);
    if is_done {
        return Vec::new();
    }
    let is_long = key.chars().nth(1).is_some();
    // Lower comes first. Names of the file come before functions that are not common.
    let rank = |name: &str, common: Option<usize>| -> Option<(usize, usize)> {
        let name = search_key(name);
        if name == key {
            Some((0, 0))
        } else if name.starts_with(&key) {
            Some(common.map_or((3, 0), |place| (1, place)))
        } else {
            (is_long && name.contains(&key)).then_some((4, common.unwrap_or(usize::MAX)))
        }
    };
    let mut found: Vec<((usize, usize), Offer)> = Vec::new();
    for function in functions() {
        let common = COMMON.iter().position(|name| *name == function.name);
        found.extend(rank(function.name, common).map(|r| (r, Offer::Function(function))));
    }
    for (name, is_table) in &names.offered {
        let Some(rank) = rank(name, None) else {
            continue;
        };
        let rank = if rank.0 == 3 { (2, 0) } else { rank };
        let name = name.clone();
        let offer = if *is_table {
            Offer::Table(name)
        } else {
            Offer::Name(name)
        };
        found.push((rank, offer));
    }
    // Those with the same rank stay sorted by name.
    found.sort_by_key(|(rank, _)| *rank);
    found.truncate(MAX_OFFERS);
    found.into_iter().map(|(_, offer)| offer).collect()
}

/// Whether the word is already in the formula, as the names that `LET` gives are.
fn is_used_before(text: &str, key: &str) -> bool {
    let mut at = 1;
    while let Some(c) = text.get(at..).and_then(|rest| rest.chars().next()) {
        let mut next = at + c.len_utf8();
        if matches!(c, '"' | '\'' | '[') {
            next = behind(text, at).unwrap_or(text.len());
        } else if is_word(c) {
            next = word_end(text, at);
            let is_name = !text[next..].starts_with(['(', '!', '[']);
            if is_name && search_key(&text[at..next]) == key {
                return true;
            }
        }
        at = next;
    }
    false
}

/// Cells that a formula names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    /// Where it stands in the text, with the sheet.
    pub range: Range<usize>,
    /// The name of the sheet, if it is there.
    pub sheet: Option<String>,
    pub area: MergedRange,
}

enum Sheet {
    Named(usize, String),
    /// Another file, or several sheets.
    Other,
}

/// The cells that a formula names, in the order in which they stand there. Those of other
/// files and of several sheets are not among them.
pub fn references(text: &str) -> Vec<Reference> {
    reference_spans(text, false)
}

/// The ODS writer also needs spans of 3-D references to serialize their sheet endpoints.
pub(crate) fn reference_spans(text: &str, include_3d: bool) -> Vec<Reference> {
    let mut found = Vec::new();
    if !text.starts_with('=') {
        return found;
    }
    let mut at = 1;
    let mut sheet = None;
    let mut is_foreign = false;
    while let Some(c) = text[at..].chars().next() {
        let start = at;
        at += c.len_utf8();
        let qualifier = sheet.take();
        let after_brackets = std::mem::take(&mut is_foreign);
        match c {
            '"' => at = behind(text, start).unwrap_or(text.len()),
            '[' => {
                at = behind(text, start).unwrap_or(text.len());
                is_foreign = true;
            }
            '\'' => {
                let Some(end) = quoted_end(text, start) else {
                    break;
                };
                at = end;
                if text[at..].starts_with('!') {
                    let name = text[start + 1..end - 1].replace("''", "'");
                    at += 1;
                    let is_plain =
                        !name.contains(['[', ']']) && (include_3d || !name.contains(':'));
                    sheet = Some(if is_plain {
                        Sheet::Named(start, name)
                    } else {
                        Sheet::Other
                    });
                }
            }
            c if is_word(c) => {
                at = word_end(text, start);
                let first = &text[start..at];
                let second = text[at..].strip_prefix(':').map(|_| {
                    let end = word_end(text, at + 1);
                    (&text[at + 1..end], end)
                });
                let of_name = |end: usize| text[end..].starts_with(['(', '[']);
                if text[at..].starts_with('!') {
                    at += 1;
                    sheet = Some(if after_brackets {
                        Sheet::Other
                    } else {
                        Sheet::Named(start, first.to_owned())
                    });
                    continue;
                }
                if of_name(at) {
                    continue;
                }
                let mut area = parse_cell_ref(first).map(|cell| (cell, cell));
                if let Some((second, end)) = second.filter(|(word, _)| !word.is_empty()) {
                    if text[end..].starts_with('!') {
                        at = end + 1;
                        sheet = Some(if include_3d && !after_brackets {
                            Sheet::Named(start, text[start..end].to_owned())
                        } else {
                            Sheet::Other
                        });
                        continue;
                    }
                    let both = both_ends(first, second).filter(|_| !of_name(end));
                    if both.is_some() {
                        area = both;
                        at = end;
                    }
                }
                let (from, sheet) = match qualifier {
                    Some(Sheet::Other) => continue,
                    Some(Sheet::Named(from, name)) => (from, Some(name)),
                    None => (start, None),
                };
                let Some(((r1, c1), (r2, c2))) = area else {
                    continue;
                };
                found.push(Reference {
                    range: from..at,
                    sheet,
                    area: MergedRange::clamped(r1.min(r2), c1.min(c2), r1.max(r2), c1.max(c2)),
                });
            }
            _ => {}
        }
    }
    found
}

/// Behind the name of a sheet, in which two quotes are one.
fn quoted_end(text: &str, start: usize) -> Option<usize> {
    let mut at = behind(text, start)?;
    while text[at..].starts_with('\'') {
        at = behind(text, at)?;
    }
    Some(at)
}

type Corner = (u32, u32);

/// The corners of `A1:B2`, `A:C` or `2:5`.
fn both_ends(first: &str, second: &str) -> Option<(Corner, Corner)> {
    if let (Some(a), Some(b)) = (parse_cell_ref(first), parse_cell_ref(second)) {
        return Some((a, b));
    }
    let bare = |text: &str| text.strip_prefix('$').unwrap_or(text).to_owned();
    let (first, second) = (bare(first), bare(second));
    let col = |name: &str| col_name_to_index(name).filter(|col| *col < MAX_EXCEL_COLS);
    if let (Some(a), Some(b)) = (col(&first), col(&second)) {
        return Some(((0, a), (MAX_EXCEL_ROWS - 1, b)));
    }
    let row = |text: &str| {
        let is_number = text.bytes().all(|b| b.is_ascii_digit());
        let number: u32 = text.parse().ok().filter(|_| is_number)?;
        (1..=MAX_EXCEL_ROWS).contains(&number).then(|| number - 1)
    };
    let (a, b) = (row(&first)?, row(&second)?);
    Some(((a, 0), (b, MAX_EXCEL_COLS - 1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` is where the caret is.
    fn at_caret(text: &str) -> (String, usize) {
        let caret = text.find('|').unwrap();
        (text.replacen('|', "", 1), caret)
    }

    fn call(text: &str, comma: bool) -> String {
        let (text, caret) = at_caret(text);
        let call = place(&text, caret, comma).call;
        call.map_or(String::new(), |c| format!("{} {}", c.name, c.argument))
    }

    fn help_at(text: &str) -> Help {
        let (text, caret) = at_caret(text);
        let names = Names {
            offered: vec![
                ("Sales".to_owned(), false),
                ("Staff".to_owned(), true),
                ("مبيعات".to_owned(), false),
                ("fal".to_owned(), false),
            ],
            hidden: vec!["Total".to_owned()],
        };
        help(&text, caret, false, &names)
    }

    fn offers(text: &str) -> Vec<String> {
        let offers = help_at(text).offers;
        offers.iter().map(|o| o.label().to_owned()).collect()
    }

    fn accepted(text: &str) -> String {
        let (plain, _) = at_caret(text);
        let (mut text, caret) = help_at(text).accept(&plain, 0).unwrap();
        text.insert(caret, '|');
        text
    }

    #[test]
    fn the_argument_at_the_caret() {
        for (text, wanted) in [
            ("=SUM(|", "SUM 0"),
            ("=sum(A1,|)", "SUM 1"),
            ("=SUM(A1;B1;|", "SUM 2"),
            ("=SUM(A1,B1)|", ""),
            ("=SUM(|A1,B1)", "SUM 0"),
            ("=IF(SUM(A1,B1)|,2", "IF 0"),
            ("=IF(SUM(A1,B1|),2", "SUM 1"),
            ("=IF((A1,B1),|", "IF 1"),
            ("=IF((A1,|", "IF 0"),
            ("=SUM({1,2,3},|", "SUM 1"),
            ("=SUM({1,2|", "SUM 0"),
            ("=TEXT(A1,\"#,##0|", "TEXT 1"),
            ("=TEXT(A1,\"#,##0\"|", "TEXT 1"),
            ("=SUM('a,(b'!A1,|", "SUM 1"),
            ("=SUM(T[[a,(]],|", "SUM 1"),
            ("=|SUM(", ""),
            ("=S|UM(", ""),
            ("=(1+|", ""),
            ("SUM(|", ""),
            ("=HIJRI.TEXT(A1,|", "HIJRI.TEXT 1"),
        ] {
            assert_eq!(call(text, false), wanted, "{text}");
        }
        // Where `1,5` is one and a half.
        assert_eq!(call("=ROUND(1,5|", true), "ROUND 0");
        assert_eq!(call("=ROUND(1,5;|", true), "ROUND 1");
        assert_eq!(call("=ROUND(1,5|", false), "ROUND 1");
    }

    #[test]
    fn functions_and_names_are_offered() {
        assert_eq!(accepted("=cumip|"), "=CUMIPMT(|");
        assert_eq!(call("=PMT(0.1,2,210,,|", false), "PMT 4");
        assert_eq!(offers("=su|")[0], "SUM");
        assert!(offers("=su|").contains(&"SUBTOTAL".to_owned()));
        assert_eq!(offers("=vl|"), ["VLOOKUP"]);
        assert!(offers("=1+look|").contains(&"XLOOKUP".to_owned()));
        assert_eq!(offers("=مبي|"), ["مبيعات"]);
        let s = offers("=SUM(s|");
        let place = |name: &str| s.iter().position(|other| other == name).unwrap();
        assert!(place("SUM") < place("Sales"));
        assert!(place("Staff") < place("SECOND"));
        assert_eq!(accepted("=1+su|+2"), "=1+SUM(|+2");
        assert_eq!(accepted("=toda|"), "=TODAY()|");
        assert_eq!(accepted("=SUM(sal|)"), "=SUM(Sales|)");
        for text in [
            "su|",
            "=|",
            "=A1|",
            "=1|",
            "=s|u",
            "=su|(A1)",
            "=\"su|",
            "=Data!su|",
            "=$s|",
            "=A1:s|",
            "=true|",
            "=Sales|",
            "=T[su|",
            "=LET(sum_a,1,sum_a|",
            "=zzz|",
            "=total|",
            "=VLOOKUP(A1,B:C,2,fal|",
        ] {
            assert!(offers(text).is_empty(), "{text}: {:?}", offers(text));
        }
    }

    #[test]
    fn values_of_an_argument_are_offered() {
        assert_eq!(offers("=WORKDAY.INTL(A1,5,|)")[..2], ["7", "1"]);
        assert_eq!(accepted("=WORKDAY.INTL(A1,5, |"), "=WORKDAY.INTL(A1,5, 7|");
        assert_eq!(
            offers("=DATEDIF(A1,B1,\"y|")[..],
            ["\"Y\"", "\"YM\"", "\"YD\""]
        );
        assert_eq!(accepted("=DATEDIF(A1,B1,\"y|"), "=DATEDIF(A1,B1,\"Y\"|");
        assert_eq!(offers("=VLOOKUP(A1,B:C,2,f|")[0], "FALSE");
        assert_eq!(
            accepted("=VLOOKUP(A1,B:C,2,f|)"),
            "=VLOOKUP(A1,B:C,2,FALSE|)"
        );
        for text in [
            "=VLOOKUP(A1,B:C,2,FALSE|",
            "=VLOOKUP(A1,B:C,2,|A1",
            "=VLOOKUP(A1,B:C,2,A1|",
            "=VLOOKUP(A1,B:C,|",
        ] {
            assert!(offers(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn a_function_is_written_at_the_caret() {
        let insert = |text: &str, name: &str| {
            let (text, caret) = at_caret(text);
            let new = insert_function(&text, caret, function(name).unwrap());
            new.map(|(mut text, caret)| {
                text.insert(caret, '|');
                text
            })
        };
        assert_eq!(insert("|", "SUM").unwrap(), "=SUM(|");
        assert_eq!(insert("=1+|", "NOW").unwrap(), "=1+NOW()|");
        assert_eq!(insert("|=A1", "SUM").unwrap(), "=SUM(|A1");
        assert_eq!(insert("abc|", "SUM"), None);
        // The word that was begun goes away.
        assert_eq!(insert("=su|", "SUM").unwrap(), "=SUM(|");
        assert_eq!(insert("=1+su|+A1", "SUM").unwrap(), "=1+SUM(|+A1");
        assert_eq!(insert("=متو|", "AVERAGE").unwrap(), "=AVERAGE(|");
        assert_eq!(insert("=\"su|\"", "SUM").unwrap(), "=\"suSUM(|\"");
    }

    #[test]
    fn cells_that_a_formula_names() {
        let found = |text: &str| -> Vec<String> {
            let all = references(text).into_iter().map(|r| {
                let cells = super::super::reference_text(r.area);
                let sheet = r.sheet.map(|s| format!("{s}!")).unwrap_or_default();
                format!("{} {sheet}{cells}", &text[r.range])
            });
            all.collect()
        };
        assert_eq!(found("=A1+$b$2"), ["A1 A1", "$b$2 B2"]);
        assert_eq!(
            found("=SUM(B3:A1,C:$D,2:5)"),
            ["B3:A1 A1:B3", "C:$D C:D", "2:5 2:5"]
        );
        assert_eq!(found("='ور''قة'!A1:B2"), ["'ور''قة'!A1:B2 ور'قة!A1:B2"]);
        assert_eq!(found("=Data!C4*2"), ["Data!C4 Data!C4"]);
        assert_eq!(found("=A1:"), ["A1 A1"]);
        assert_eq!(found("=A1:OFFSET(B2,1,1)"), ["A1 A1", "B2 B2"]);
        assert_eq!(found("=\"A1\"&B1&\"C1"), ["B1 B1"]);
        for text in [
            "A1",
            "=5",
            "=1:",
            "=LOG10(5)",
            "=T1[a]",
            "=[1]Data!A1",
            "='[Book.xlsx]Data'!A1",
            "=Jan:Mar!A1",
            "='Jan:Mar'!A1:B2",
            "=XFE1",
            "=A1048577",
            "=A0",
            "='A1",
            "=الف1",
        ] {
            assert_eq!(found(text), [""; 0], "{text}");
        }
    }

    #[test]
    fn any_text_can_be_looked_at() {
        let text = "=IF('a''b'!A1:B2>1,5;\"س\"&T[[#Data],['a]]],{1,2},ورقة!$C:$D)";
        for start in 0..text.len() {
            for end in start..=text.len() {
                let Some(part) = text.get(start..end) else {
                    continue;
                };
                for part in [part.to_owned(), format!("={part}")] {
                    references(&part);
                    for caret in 0..=part.len() + 1 {
                        help(&part, caret, start % 2 == 0, &Names::default());
                    }
                }
            }
        }
    }
}

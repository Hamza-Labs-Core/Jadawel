// SPDX-License-Identifier: MPL-2.0
//! Regular expressions for `REGEXTEST`, `REGEXEXTRACT` and `REGEXREPLACE`. Excel has those
//! of PCRE2. Here a pattern is read first and only what means the same in both is used, so
//! that a result is either the one of Excel or not known. The search cannot take long: its
//! time grows with the text and the pattern, whatever they are.
use regex::{Captures, Regex, RegexBuilder};
use std::collections::HashMap;
use std::sync::Arc;

/// Patterns with more letters are not read.
const MAX_LETTERS: usize = 2_000;
const MAX_DEPTH: usize = 50;
const MAX_REPEATS: u32 = 1_000;
/// In bytes, for one pattern.
const MAX_SIZE: usize = 1 << 20;
/// How many patterns are kept for the formulas that come next.
const MAX_HELD: usize = 16;

/// The patterns that were read, and those that could not be.
#[derive(Default)]
pub(super) struct Patterns(HashMap<(String, bool), Option<Arc<Pattern>>>);

impl Patterns {
    /// A pattern, and whether it had to be read.
    pub(super) fn get(
        &mut self,
        pattern: String,
        ignores_case: bool,
    ) -> (Option<Arc<Pattern>>, bool) {
        let key = (pattern, ignores_case);
        if let Some(known) = self.0.get(&key) {
            return (known.clone(), false);
        }
        if self.0.len() >= MAX_HELD {
            self.0.clear();
        }
        let read = Pattern::read(&key.0, ignores_case).map(Arc::new);
        self.0.insert(key, read.clone());
        (read, true)
    }
}

pub(super) struct Pattern {
    /// Letters, digits and spaces are those of English in one of them, and those of every
    /// language in the other one. Which of them Excel has is not described.
    readings: [Regex; 2],
    groups: usize,
    /// Whether it matters where a line ends.
    has_lines: bool,
    can_be_empty: bool,
}

/// Something in a replacement.
enum Piece {
    Letter(char),
    Group(usize),
}

impl Pattern {
    fn read(pattern: &str, ignores_case: bool) -> Option<Self> {
        let mut reader = Reader {
            chars: pattern.chars().collect(),
            at: 0,
            ignores_case,
            plain: String::new(),
            wide: String::new(),
            groups: 0,
            has_lines: false,
        };
        if reader.chars.is_empty() || reader.chars.len() > MAX_LETTERS {
            return None;
        }
        let can_be_empty = reader.choices(0)?;
        if reader.at < reader.chars.len() {
            return None;
        }
        let build = |pattern: &str| {
            RegexBuilder::new(pattern)
                .case_insensitive(ignores_case)
                .size_limit(MAX_SIZE)
                .build()
                .ok()
        };
        Some(Self {
            readings: [build(&reader.plain)?, build(&reader.wide)?],
            groups: reader.groups,
            has_lines: reader.has_lines,
            can_be_empty,
        })
    }

    /// Whether a text has nothing that makes a difference between Excel and this.
    pub(super) fn is_for(&self, text: &str) -> bool {
        let ends_line = |c: char| matches!(c, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}');
        !text.contains(|c: char| c > '\u{FFFF}' || (self.has_lines && ends_line(c)))
    }

    /// What both ways to read the pattern find.
    fn both<T: PartialEq>(&self, find: impl Fn(&Regex) -> Option<T>) -> Option<T> {
        let [plain, wide] = &self.readings;
        let found = find(plain)?;
        (find(wide)? == found).then_some(found)
    }

    pub(super) fn is_match(&self, text: &str) -> Option<bool> {
        self.both(|regex| Some(regex.is_match(text)))
    }

    /// The first match, if there is one.
    pub(super) fn find(&self, text: &str) -> Option<Option<String>> {
        let place = self.both(|regex| Some(regex.find(text).map(|found| found.range())))?;
        Some(place.map(|place| text[place].to_owned()))
    }

    pub(super) fn find_all(&self, text: &str) -> Option<Vec<String>> {
        // Where the next search starts after a match without letters is not the same.
        if self.can_be_empty {
            return None;
        }
        let places = self.both(|regex| {
            let found = regex.find_iter(text).map(|found| found.range());
            Some(found.collect::<Vec<_>>())
        })?;
        Some(places.into_iter().map(|at| text[at].to_owned()).collect())
    }

    /// What is in the brackets of the first match, if there is only one pair of them.
    pub(super) fn only_group(&self, text: &str) -> Option<Vec<String>> {
        if self.groups != 1 {
            return None;
        }
        let place = self.both(|regex| match regex.captures(text) {
            Some(found) => Some(Some(found.get(1)?.range())),
            None => Some(None),
        })?;
        Some(place.map(|at| text[at].to_owned()).into_iter().collect())
    }

    /// Put `new` in the place of one match or, with 0, of all. `Some(None)` if the result is
    /// longer than `longest` letters.
    pub(super) fn replace(
        &self,
        text: &str,
        new: &str,
        which: i64,
        longest: usize,
    ) -> Option<Option<String>> {
        if self.can_be_empty {
            return None;
        }
        let pieces = self.pieces(new)?;
        self.both(|regex| {
            let count = regex.find_iter(text).count();
            let only = match which {
                0 => None,
                _ if count == 0 => None,
                1.. => Some(which as usize - 1),
                _ => Some(count.checked_sub(which.unsigned_abs() as usize)?),
            };
            // What happens if there are not so many is not described.
            if only.is_some_and(|only| only >= count) {
                return None;
            }
            let mut out = String::new();
            let mut from = 0;
            for (index, found) in regex.captures_iter(text).enumerate() {
                if only.is_some_and(|only| only != index) {
                    continue;
                }
                let whole = found.get(0)?.range();
                out.push_str(&text[from..whole.start]);
                fill(&mut out, &pieces, &found)?;
                from = whole.end;
                if out.len() > 4 * longest {
                    return Some(None);
                }
            }
            out.push_str(&text[from..]);
            Some(Some(out))
        })
    }

    /// `$2, $1` with the numbers of groups. `None` if it has anything else that can have a
    /// meaning.
    fn pieces(&self, new: &str) -> Option<Vec<Piece>> {
        let mut pieces = Vec::new();
        let mut chars = new.chars().peekable();
        while let Some(c) = chars.next() {
            pieces.push(match c {
                '\\' => return None,
                '$' => {
                    let mut number = String::new();
                    while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                        number.push(digit);
                    }
                    let group = number.parse().ok().filter(|n| *n <= self.groups)?;
                    Piece::Group(group)
                }
                c => Piece::Letter(c),
            });
        }
        Some(pieces)
    }
}

/// Add a replacement. `None` if a group has no part in the match.
fn fill(out: &mut String, pieces: &[Piece], found: &Captures) -> Option<()> {
    for piece in pieces {
        match piece {
            Piece::Letter(c) => out.push(*c),
            Piece::Group(group) => out.push_str(found.get(*group)?.as_str()),
        }
    }
    Some(())
}

/// One thing between `[` and `]`.
enum Item {
    Letter(char),
    /// `\d`, `\w` or `\s`.
    Set(char),
}

/// Reads a pattern of PCRE2 and writes it for [`Regex`], in the two ways of [`Pattern`].
struct Reader {
    chars: Vec<char>,
    at: usize,
    ignores_case: bool,
    plain: String,
    wide: String,
    groups: usize,
    has_lines: bool,
}

/// The letters that `\d`, `\w` or `\s` has in English, for a list in square brackets.
fn english(set: char) -> &'static str {
    match set {
        'd' => "0-9",
        'w' => "0-9A-Za-z_",
        _ => r" \t\n\x0B\x0C\r",
    }
}

impl Reader {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        Some(c)
    }

    fn next_if(&mut self, wanted: char) -> bool {
        let is_next = self.peek() == Some(wanted);
        self.at += usize::from(is_next);
        is_next
    }

    fn write(&mut self, text: &str) {
        self.plain.push_str(text);
        self.wide.push_str(text);
    }

    /// A letter that only stands for itself. Not every program knows the capital forms of
    /// other alphabets.
    fn is_plain(&self, c: char) -> bool {
        let has_case = c.is_uppercase() || c.is_lowercase();
        c.is_ascii() || !self.ignores_case || !has_case
    }

    /// Everything up to a `)` or the end. Says whether it can match without any letter.
    fn choices(&mut self, depth: usize) -> Option<bool> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut can_be_empty = false;
        loop {
            let mut is_empty = true;
            while !matches!(self.peek(), None | Some('|' | ')')) {
                is_empty &= self.part(depth)?;
            }
            can_be_empty |= is_empty;
            if !self.next_if('|') {
                return Some(can_be_empty);
            }
            self.write("|");
        }
    }

    /// One letter, list or group, and how often it is there.
    fn part(&mut self, depth: usize) -> Option<bool> {
        let groups = self.groups;
        // Whether it can match without a letter, and whether it can be repeated.
        let (is_empty, repeats) = match self.next()? {
            '(' => {
                if self.next_if('?') {
                    if !self.next_if(':') {
                        return None;
                    }
                    self.write("(?:");
                } else if self.peek() == Some('*') {
                    return None;
                } else {
                    self.groups += 1;
                    self.write("(");
                }
                let is_empty = self.choices(depth + 1)?;
                if !self.next_if(')') {
                    return None;
                }
                self.write(")");
                (is_empty, !is_empty)
            }
            '[' => {
                self.list()?;
                (false, true)
            }
            '.' => {
                self.has_lines = true;
                self.write(".");
                (false, true)
            }
            sign @ ('^' | '$') => {
                self.has_lines = true;
                self.write(if sign == '^' { "^" } else { "$" });
                (true, false)
            }
            '\\' => self.after_backslash()?,
            '*' | '+' | '?' | '{' => return None,
            c => {
                self.letter(c)?;
                (false, true)
            }
        };
        let can_be_absent = match self.peek() {
            Some(sign @ ('*' | '+' | '?')) => {
                self.at += 1;
                self.write(sign.encode_utf8(&mut [0; 4]));
                sign != '+'
            }
            Some('{') => {
                self.at += 1;
                let (least, most) = self.times()?;
                if least == 0 && self.groups > groups {
                    return None;
                }
                self.write(&match most {
                    Some(most) => format!("{{{least},{most}}}"),
                    None => format!("{{{least},}}"),
                });
                least == 0
            }
            _ => return Some(is_empty),
        };
        if !repeats {
            return None;
        }
        // As few as possible.
        if self.next_if('?') {
            self.write("?");
        }
        if matches!(self.peek(), Some('*' | '+' | '?' | '{')) {
            return None;
        }
        Some(can_be_absent)
    }

    fn letter(&mut self, c: char) -> Option<()> {
        if !self.is_plain(c) {
            return None;
        }
        self.write(&regex::escape(c.encode_utf8(&mut [0; 4])));
        Some(())
    }

    /// The numbers in `{2}`, `{2,}` or `{2,5}`.
    fn times(&mut self) -> Option<(u32, Option<u32>)> {
        let least = self.number()?;
        let most = if self.next_if(',') {
            match self.peek()? {
                '}' => None,
                _ => Some(self.number()?),
            }
        } else {
            Some(least)
        };
        let fits = most.is_none_or(|most| most >= least && most > 0);
        (self.next_if('}') && fits).then_some((least, most))
    }

    fn number(&mut self) -> Option<u32> {
        let mut digits = String::new();
        while let Some(digit) = self.peek().filter(char::is_ascii_digit) {
            digits.push(digit);
            self.at += 1;
        }
        digits.parse().ok().filter(|n| *n <= MAX_REPEATS)
    }

    fn after_backslash(&mut self) -> Option<(bool, bool)> {
        match self.next()? {
            set @ ('d' | 'w' | 's') => {
                self.plain.push_str(&format!("[{}]", english(set)));
                self.wide.push_str(&format!("\\{set}"));
            }
            other @ ('D' | 'W' | 'S') => {
                let set = english(other.to_ascii_lowercase());
                self.plain.push_str(&format!("[^{set}]"));
                self.wide.push_str(&format!("\\{other}"));
            }
            'b' => {
                self.plain.push_str(r"(?-u:\b)");
                self.wide.push_str(r"\b");
                return Some((true, false));
            }
            c => {
                let c = self.escaped(c)?;
                self.letter(c)?;
            }
        }
        Some((false, true))
    }

    /// The letter that one after a backslash stands for.
    fn escaped(&mut self, c: char) -> Option<char> {
        match c {
            't' => Some('\t'),
            'n' => Some('\n'),
            'r' => Some('\r'),
            'x' => {
                let mut digits = String::new();
                if self.next_if('{') {
                    while !self.next_if('}') {
                        digits.push(self.next().filter(char::is_ascii_hexdigit)?);
                    }
                } else {
                    for _ in 0..2 {
                        digits.push(self.next().filter(char::is_ascii_hexdigit)?);
                    }
                }
                char::from_u32(u32::from_str_radix(&digits, 16).ok()?)
            }
            c => Some(c).filter(char::is_ascii_punctuation),
        }
    }

    /// The rest of a list in square brackets.
    fn list(&mut self) -> Option<()> {
        self.write("[");
        if self.next_if('^') {
            self.write("^");
        }
        if self.peek() == Some(']') {
            return None;
        }
        while !self.next_if(']') {
            let first = match self.item()? {
                Item::Letter(c) => c,
                Item::Set(set) => {
                    self.plain.push_str(english(set));
                    self.wide.push_str(&format!("\\{set}"));
                    // A `-` after it only stands for itself at the end.
                    if self.peek() == Some('-') && !self.is_last_dash() {
                        return None;
                    }
                    continue;
                }
            };
            self.write_in_list(first)?;
            if self.peek() == Some('-') && !self.is_last_dash() {
                self.at += 1;
                match self.item()? {
                    Item::Letter(last) if last >= first => {
                        self.write("-");
                        self.write_in_list(last)?;
                    }
                    _ => return None,
                }
            }
        }
        self.write("]");
        Some(())
    }

    fn is_last_dash(&self) -> bool {
        self.chars.get(self.at + 1) == Some(&']')
    }

    fn item(&mut self) -> Option<Item> {
        match self.next()? {
            // `[:alpha:]`, or a list in a list.
            '[' => None,
            '\\' => match self.next()? {
                set @ ('d' | 'w' | 's') => Some(Item::Set(set)),
                c => self.escaped(c).map(Item::Letter),
            },
            c => Some(Item::Letter(c)),
        }
    }

    fn write_in_list(&mut self, c: char) -> Option<()> {
        if !self.is_plain(c) {
            return None;
        }
        if matches!(c, '\\' | '[' | ']' | '^' | '-' | '&' | '~') {
            self.write("\\");
        }
        self.write(c.encode_utf8(&mut [0; 4]));
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(pattern: &str) -> Option<Pattern> {
        Pattern::read(pattern, false)
    }

    #[test]
    fn what_means_something_else_in_excel_is_not_read() {
        for pattern in [
            "",
            "(?=a)",
            "(?i)a",
            "(?<n>a)",
            "(*UTF)a",
            r"(a)\1",
            r"\Ba",
            r"\pL",
            r"\vb",
            "a*+",
            "a**",
            "a{,3}",
            "{",
            "a{2",
            "a{0}",
            "(a*)*",
            "^*",
            "[]a]",
            "[[:alpha:]]",
            "[a[b]",
            r"[\w-z]",
            r"[\D]",
            "[b-a]",
            "[a",
            "(a",
            "a)",
            "*a",
            r"a\",
        ] {
            assert!(read(pattern).is_none(), "{pattern}");
        }
        assert!(Pattern::read("é", true).is_none());
        assert!(Pattern::read("[à-ü]", true).is_none());
        assert!(Pattern::read("[ا-ي]", true).is_some());
    }

    #[test]
    fn signs_that_have_a_meaning_only_here_stand_for_themselves() {
        for (pattern, text) in [
            ("[a&&b]+", "a&b"),
            ("[a~~b]+", "~"),
            (r"\<b\>", "<b>"),
            (r"[\]\-x]+", "]-x"),
            ("[-a]+", "a-"),
            ("[a-]+", "a-"),
            ("a#b c", "a#b c"),
            (r"\x41\x{0628}", "Aب"),
            ("a}", "a}"),
        ] {
            let found = read(pattern).unwrap().find(text);
            assert_eq!(found, Some(Some(text.to_owned())), "{pattern}");
        }
    }

    #[test]
    fn letters_of_other_languages_are_only_known_where_they_make_no_difference() {
        let words = read(r"\w+").unwrap();
        assert_eq!(words.find("محمد"), None);
        assert_eq!(words.find("abc"), Some(Some("abc".into())));
        assert_eq!(
            read(r"\d+").unwrap().find("شارع 15"),
            Some(Some("15".into()))
        );
        assert_eq!(read(r"\bab").unwrap().is_match("éab"), None);
    }

    #[test]
    fn a_pattern_that_takes_others_forever_is_quick() {
        let pattern = read("(a+)+b").unwrap();
        assert_eq!(pattern.is_match(&"a".repeat(32_767)), Some(false));
        // Too large once it is written out.
        assert!(read(&format!("{}a{}", "(".repeat(5), "{1000})".repeat(5))).is_none());
    }
}

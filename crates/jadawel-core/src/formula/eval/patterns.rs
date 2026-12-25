// SPDX-License-Identifier: MPL-2.0
//! Regular expressions for `REGEXTEST`, `REGEXEXTRACT` and `REGEXREPLACE`. Excel has those
//! of PCRE2. Here a pattern is read first and only what means the same in both is used, so
//! that a result is either the one of Excel or not known.
//!
//! One search takes at most as long as the text times the pattern, and [`Pattern::is_quick`]
//! says whether that is little enough. All matches of a text can still take far longer,
//! because each search may read to the end of it. So every match is counted as work.
use super::lookup::Attempt;
use crate::model::CellError;
use regex::{Captures, Regex, RegexBuilder};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

/// Patterns with more letters are not read.
const MAX_LETTERS: usize = 2_000;
const MAX_DEPTH: usize = 50;
const MAX_REPEATS: u32 = 1_000;
/// In bytes, for one pattern.
const MAX_SIZE: usize = 1 << 20;
/// How many patterns are kept for the formulas that come next.
const MAX_HELD: usize = 200;
/// In bytes, for what each of them learns while it searches.
const MAX_LEARNED: usize = 1 << 18;
/// The steps of one pattern, see [`Reader::size`].
const MAX_STEPS: u64 = 50_000;
/// The steps of a pattern times the letters of a text, for one search.
const MAX_SEARCH: u64 = 20_000_000;
/// The work of a match, and that of one after which the search can read much more text.
const MATCH: u64 = 64;
const LONG_MATCH: u64 = 1_024;
const LONG_SEARCH: u64 = 16_384;

/// What a search found. `None` is not known, and an error ends the formula.
pub(super) type Found<T> = Attempt<Option<T>>;
/// Counts work, and says when it is too much.
pub(super) type Work<'a> = &'a mut dyn FnMut(u64) -> Option<CellError>;

/// The patterns that were read, and those that could not be.
#[derive(Default)]
pub(super) struct Patterns(HashMap<(String, bool), Option<Arc<Pattern>>>);

impl Patterns {
    /// A pattern, and the work of reading it.
    pub(super) fn get(
        &mut self,
        pattern: String,
        ignores_case: bool,
    ) -> (Option<Arc<Pattern>>, u64) {
        let key = (pattern, ignores_case);
        if let Some(known) = self.0.get(&key) {
            return (known.clone(), 0);
        }
        if self.0.len() >= MAX_HELD {
            self.0.clear();
        }
        let read = Pattern::read(&key.0, ignores_case).map(Arc::new);
        let letters = key.0.chars().count().min(MAX_LETTERS) as u64;
        let steps = read.as_ref().map_or(0, |read| read.steps).max(letters);
        self.0.insert(key, read.clone());
        (read, 10_000 + 2_000 * steps)
    }
}

pub(super) struct Pattern {
    /// Letters, digits and spaces are those of English in one of them, and those of every
    /// language in the other one. Which of them Excel has is not described.
    readings: [Regex; 2],
    groups: usize,
    /// How much there is to do for each letter of a text, at most.
    steps: u64,
    /// Whether it matters where a line ends.
    has_lines: bool,
    /// Whether it matters what a word is, or a space.
    has_words: bool,
    has_spaces: bool,
    ignores_case: bool,
    can_be_empty: bool,
}

/// Whether some versions of PCRE2 take this for a part of a word, and other versions or
/// [`Regex`] do not, as with `²` or the vowel marks of Arabic.
fn has_doubtful(text: &str) -> bool {
    static DOUBTFUL: OnceLock<Option<Regex>> = OnceLock::new();
    let doubtful = DOUBTFUL.get_or_init(|| {
        // `\w` is every letter and mark, `\p{Pc}`, `\p{Nd}` and what joins letters.
        Regex::new(r"[[\w\p{N}]&&[^\p{L}\p{Nd}\x00-\x7F]]").ok()
    });
    match doubtful {
        Some(doubtful) => doubtful.is_match(text),
        None => !text.is_ascii(),
    }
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
            steps: 0,
            has_lines: false,
            has_words: false,
            has_spaces: false,
        };
        if reader.chars.is_empty() || reader.chars.len() > MAX_LETTERS {
            return None;
        }
        let can_be_empty = reader.choices(0)?;
        if reader.at < reader.chars.len() || reader.steps > MAX_STEPS {
            return None;
        }
        let build = |pattern: &str| {
            RegexBuilder::new(pattern)
                .case_insensitive(ignores_case)
                .size_limit(MAX_SIZE)
                .dfa_size_limit(MAX_LEARNED)
                .build()
                .ok()
        };
        Some(Self {
            readings: [build(&reader.plain)?, build(&reader.wide)?],
            groups: reader.groups,
            // The place of every group is kept, too.
            steps: reader.steps.saturating_mul(reader.groups as u64 + 1),
            has_lines: reader.has_lines,
            has_words: reader.has_words,
            has_spaces: reader.has_spaces,
            ignores_case,
            can_be_empty,
        })
    }

    /// Whether a text has nothing that makes a difference between Excel and this.
    pub(super) fn is_for(&self, text: &str) -> bool {
        let is_odd = |c: char| match c {
            '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}' => self.has_lines,
            // No space any more since Unicode 6.3.
            '\u{180E}' => self.has_spaces,
            // The small forms of these are `s` and `k`, but only in Unicode.
            '\u{17F}' | '\u{212A}' => self.ignores_case,
            c => c > '\u{FFFF}',
        };
        !text.contains(is_odd) && !(self.has_words && has_doubtful(text))
    }

    /// The work of one search in this text, at most.
    pub(super) fn work_in(&self, text: &str) -> u64 {
        self.steps.saturating_mul(text.len() as u64 + 1)
    }

    /// Whether one search in this text cannot take long.
    pub(super) fn is_quick(&self, text: &str) -> bool {
        self.work_in(text) <= MAX_SEARCH
    }

    /// Count a match that was found from `from` on and ends at `to`.
    fn count(&self, text: &str, from: usize, to: usize, work: Work<'_>) -> Attempt<()> {
        // The search may have read to the end of the text.
        let ahead = self.work_in(&text[from..]);
        let own = if ahead > LONG_SEARCH {
            LONG_MATCH
        } else {
            MATCH
        };
        match work(own + self.steps.saturating_mul((to - from) as u64)) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// What both ways to read the pattern find.
    fn both<T: PartialEq>(&self, mut find: impl FnMut(&Regex) -> Found<T>) -> Found<T> {
        let [plain, wide] = &self.readings;
        let Some(found) = find(plain)? else {
            return Ok(None);
        };
        Ok(find(wide)?.filter(|other| *other == found))
    }

    pub(super) fn is_match(&self, text: &str) -> Found<bool> {
        self.both(|regex| Ok(Some(regex.is_match(text))))
    }

    /// The first match, if there is one.
    pub(super) fn find(&self, text: &str) -> Found<Option<String>> {
        let place = self.both(|regex| Ok(Some(regex.find(text).map(|found| found.range()))))?;
        Ok(place.map(|place| place.map(|at| text[at].to_owned())))
    }

    /// Where all matches are.
    fn places(&self, regex: &Regex, text: &str, work: Work<'_>) -> Attempt<Vec<Range<usize>>> {
        let mut places = Vec::new();
        let mut from = 0;
        for found in regex.find_iter(text) {
            self.count(text, from, found.end(), work)?;
            from = found.end();
            places.push(found.range());
        }
        Ok(places)
    }

    pub(super) fn find_all(&self, text: &str, work: Work<'_>) -> Found<Vec<String>> {
        // Where the next search starts after a match without letters is not the same.
        if self.can_be_empty {
            return Ok(None);
        }
        let places = self.both(|regex| self.places(regex, text, work).map(Some))?;
        let texts = |places: Vec<Range<usize>>| {
            let texts = places.into_iter().map(|at| text[at].to_owned());
            texts.collect()
        };
        Ok(places.map(texts))
    }

    /// What is in the brackets of the first match, if there is only one pair of them.
    pub(super) fn only_group(&self, text: &str) -> Found<Vec<String>> {
        if self.groups != 1 {
            return Ok(None);
        }
        let place = self.both(|regex| {
            Ok(match regex.captures(text) {
                Some(found) => found.get(1).map(|group| Some(group.range())),
                None => Some(None),
            })
        })?;
        Ok(place.map(|place| place.map(|at| text[at].to_owned()).into_iter().collect()))
    }

    /// Put `new` in the place of one match or, with 0, of all. `Some(None)` if the result is
    /// longer than `longest` letters.
    pub(super) fn replace(
        &self,
        text: &str,
        new: &str,
        which: i64,
        longest: usize,
        work: Work<'_>,
    ) -> Found<Option<String>> {
        if self.can_be_empty {
            return Ok(None);
        }
        let Some(pieces) = self.pieces(new) else {
            return Ok(None);
        };
        self.both(|regex| {
            let only = match which {
                0 => None,
                1.. => Some(which as usize - 1),
                _ => {
                    let count = self.places(regex, text, work)?.len();
                    let from_start = count.checked_sub(which.unsigned_abs() as usize);
                    // What happens if there are not so many is not described.
                    if count > 0 && from_start.is_none() {
                        return Ok(None);
                    }
                    from_start
                }
            };
            let mut out = String::new();
            // The end of the last match, and of the text that is in the result.
            let (mut searched, mut from) = (0, 0);
            let mut count = 0;
            for found in regex.captures_iter(text) {
                let Some(whole) = found.get(0).map(|whole| whole.range()) else {
                    return Ok(None);
                };
                self.count(text, searched, whole.end, work)?;
                searched = whole.end;
                count += 1;
                if only.is_some_and(|only| only + 1 != count) {
                    continue;
                }
                out.push_str(&text[from..whole.start]);
                if fill(&mut out, &pieces, &found).is_none() {
                    return Ok(None);
                }
                from = whole.end;
                if out.len() > 4 * longest {
                    return Ok(Some(None));
                }
                if only.is_some() {
                    break;
                }
            }
            if count > 0 && only.is_some_and(|only| only >= count) {
                return Ok(None);
            }
            out.push_str(&text[from..]);
            Ok(Some(Some(out)))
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
    /// The letters, lists and sets of the pattern once it is written out without numbers in
    /// `{}`. A list or a set counts for a few of them.
    steps: u64,
    has_lines: bool,
    has_words: bool,
    has_spaces: bool,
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

    /// Remember what a set needs to know about a text.
    fn note(&mut self, set: char) {
        self.has_words |= matches!(set, 'w' | 'W' | 'b');
        self.has_spaces |= matches!(set, 's' | 'S');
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
        let (groups, before) = (self.groups, self.steps);
        self.steps += 1;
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
                self.steps += 3;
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
                let times = u64::from(most.unwrap_or(least + 1));
                let own = (self.steps - before).saturating_mul(times);
                self.steps = before.saturating_add(own);
                if self.steps > MAX_STEPS {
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
                self.note(set);
                self.steps += 3;
                self.plain.push_str(&format!("[{}]", english(set)));
                self.wide.push_str(&format!("\\{set}"));
            }
            other @ ('D' | 'W' | 'S') => {
                self.note(other);
                self.steps += 3;
                let set = english(other.to_ascii_lowercase());
                self.plain.push_str(&format!("[^{set}]"));
                self.wide.push_str(&format!("\\{other}"));
            }
            'b' => {
                self.note('b');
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
                    self.note(set);
                    self.steps += 3;
                    self.plain.push_str(english(set));
                    self.wide.push_str(&format!("\\{set}"));
                    // A `-` after it only stands for itself at the end.
                    if self.peek() == Some('-') && !self.is_last_dash() {
                        return None;
                    }
                    continue;
                }
            };
            self.steps += 1;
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

    /// The first match, or `None` if it is not known.
    fn find(pattern: &str, text: &str) -> Option<Option<String>> {
        let pattern = read(pattern).unwrap();
        pattern.find(text).unwrap().filter(|_| pattern.is_for(text))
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
            assert_eq!(
                find(pattern, text),
                Some(Some(text.to_owned())),
                "{pattern}"
            );
        }
    }

    #[test]
    fn letters_of_other_languages_are_only_known_where_they_make_no_difference() {
        assert_eq!(find(r"\w+", "محمد"), None);
        assert_eq!(find(r"\w+", "abc"), Some(Some("abc".into())));
        assert_eq!(find(r"\d+", "شارع 15"), Some(Some("15".into())));
        assert_eq!(read(r"\bab").unwrap().is_match("éab"), Ok(None));
    }

    /// In Excel some of these can be parts of a word that are none here.
    #[test]
    fn what_a_word_is_has_to_be_certain() {
        for pattern in [r"\w", r"\W", r"\bm", r"[\w-]"] {
            let words = read(pattern).unwrap();
            for text in ["m²", "½", "①", "Ⅳ", "ⓐ", "مُ", "a‿b", "نمی\u{200c}خواهم"]
            {
                assert!(!words.is_for(text), "{pattern} in {text}");
            }
            for text in ["m2_", "é", "محمد", "٣", "5 €", "a\u{a0}b"] {
                assert!(words.is_for(text), "{pattern} in {text}");
            }
        }
        assert!(read(r"[0-9]+").unwrap().is_for("10 m²"));
        assert!(!read(r"\s").unwrap().is_for("a\u{180e}"));
        assert!(!Pattern::read("k", true).unwrap().is_for("5 \u{212a}"));
    }

    #[test]
    fn a_pattern_that_takes_others_forever_is_quick() {
        let pattern = read("(a+)+b").unwrap();
        assert_eq!(pattern.is_match(&"a".repeat(32_767)), Ok(Some(false)));
        // Too large once it is written out.
        assert!(read(&format!("{}a{}", "(".repeat(5), "{1000})".repeat(5))).is_none());
    }

    #[test]
    fn a_long_pattern_is_only_for_short_texts() {
        let long = read("[a-z]{1000}").unwrap();
        assert!(long.is_quick(&"a".repeat(2_000)));
        assert!(!long.is_quick(&"a".repeat(32_767)));
        assert!(read(r"(\w+)@(\w+)\.com")
            .unwrap()
            .is_quick(&"a".repeat(32_767)));
    }

    /// The library names all parts of `\w` only with `complete-tables`.
    #[test]
    #[cfg(feature = "complete-tables")]
    fn doubtful_letters_are_all_that_can_be_in_a_word() {
        let all = r"[\p{Alphabetic}\p{M}\p{N}\p{Pc}\p{Join_Control}]";
        let named = Regex::new(&format!(r"[{all}&&[^\p{{L}}\p{{Nd}}\x00-\x7F]]")).unwrap();
        for c in '\0'..=char::MAX {
            let text = c.encode_utf8(&mut [0; 4]).to_owned();
            assert_eq!(has_doubtful(&text), named.is_match(&text), "{c:?}");
        }
    }

    #[test]
    fn every_match_is_counted() {
        // Every search but the last one reads the whole text.
        let pattern = read(".*[^A-Z]|[A-Z]").unwrap();
        let text = "A".repeat(20_000);
        let mut all = 0;
        let mut count = |work: u64| {
            all += work;
            (all > 1_000_000).then_some(CellError::Limit)
        };
        let found = pattern.find_all(&text, &mut count);
        assert_eq!(found, Err(CellError::Limit));
        let replaced = pattern.replace(&text, "x", 0, 32_767, &mut count);
        assert_eq!(replaced, Err(CellError::Limit));
    }

    #[test]
    fn many_patterns_are_kept() {
        let mut patterns = Patterns::default();
        for turn in 0..2 {
            for number in 0..100 {
                let (found, work) = patterns.get(format!("a{{{}}}", number + 1), false);
                assert!(found.is_some());
                assert_eq!(work == 0, turn == 1, "{number}");
            }
        }
    }
}

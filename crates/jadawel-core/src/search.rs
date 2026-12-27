// SPDX-License-Identifier: MPL-2.0
//! What Find looks for: a text in the cells, without regard to case and to the marks and
//! letter forms that Arabic is written with or without.
use crate::model::{Cell, CellValue, Workbook, FIND_SCAN_CHARS};
use std::collections::HashMap;
use std::ops::Range;

/// Upper bound on memoized per-string Find results kept by one [`FindMatcher`].
const FIND_MEMO_MAX_ENTRIES: usize = 65_536;
/// Longest Find needle, in characters.
const FIND_MAX_NEEDLE_CHARS: usize = 1_024;

/// How a search compares, and what it looks in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FindOptions {
    /// Tell upper case from lower case.
    pub match_case: bool,
    /// The text is all that is in the cell.
    pub whole_cell: bool,
    /// Look in what is typed in the cells, such as formulas, and not in what they show.
    pub formulas: bool,
    /// Tell Arabic marks, tatweel, alef forms and digits apart.
    pub exact: bool,
}

/// Arabic marks, tatweel, and the invisible characters that set a direction.
fn is_ignored(c: char) -> bool {
    is_arabic_mark(c)
        || matches!(c, '\u{061C}' | '\u{200C}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Vowel marks, recitation signs and tatweel, without folding letters or digits.
pub(crate) fn is_arabic_mark(c: char) -> bool {
    matches!(c,
        '\u{0610}'..='\u{061A}'
        | '\u{0640}'
        | '\u{064B}'..='\u{065F}'
        | '\u{0670}'
        | '\u{06D6}'..='\u{06DC}'
        | '\u{06DF}'..='\u{06E4}'
        | '\u{06E7}'..='\u{06E8}'
        | '\u{06EA}'..='\u{06ED}'
        | '\u{08D3}'..='\u{08E1}'
        | '\u{08E3}'..='\u{08FF}'
    )
}

/// Marks that change the letter before them, in any script.
fn is_mark(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036F}'
        | '\u{0483}'..='\u{0489}'
        | '\u{0591}'..='\u{05BD}'
        | '\u{05BF}' | '\u{05C1}' | '\u{05C2}' | '\u{05C4}' | '\u{05C5}' | '\u{05C7}'
        | '\u{0610}'..='\u{061A}'
        | '\u{064B}'..='\u{065F}'
        | '\u{0670}'
        | '\u{06D6}'..='\u{06DC}'
        | '\u{06DF}'..='\u{06E4}'
        | '\u{06E7}'..='\u{06E8}'
        | '\u{06EA}'..='\u{06ED}'
        | '\u{08D3}'..='\u{08E1}'
        | '\u{08E3}'..='\u{08FF}'
        | '\u{1AB0}'..='\u{1AFF}'
        | '\u{1DC0}'..='\u{1DFF}'
        | '\u{20D0}'..='\u{20FF}'
        | '\u{FE20}'..='\u{FE2F}'
    )
}

/// The letter that stands for all the forms of one.
fn plain(c: char) -> char {
    match c {
        'أ' | 'إ' | 'آ' | 'ٱ' | 'ٲ' | 'ٳ' | 'ٵ' => 'ا',
        '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
        '۰'..='۹' => char::from(b'0' + (c as u32 - '۰' as u32) as u8),
        c => c,
    }
}

/// Spaces that look like the one on the keyboard, such as between the thousands of a number.
fn is_special_space(c: char) -> bool {
    matches!(c, '\u{a0}' | '\u{2009}' | '\u{202f}')
}

/// The text to find, ready to compare.
#[derive(Debug, Clone)]
struct Needle {
    chars: Vec<char>,
    match_case: bool,
    whole_cell: bool,
    exact: bool,
    /// A space on the keyboard also finds the special ones. Not if there are only spaces,
    /// because then one of them is looked for.
    any_space: bool,
}

impl Needle {
    fn new(query: &str, options: FindOptions) -> Self {
        let mut needle = Self {
            chars: Vec::new(),
            match_case: options.match_case,
            whole_cell: options.whole_cell,
            // Only marks or tatweel: they are what is looked for.
            exact: options.exact || query.chars().all(is_ignored),
            any_space: !query.chars().all(char::is_whitespace),
        };
        needle.chars = query
            .chars()
            .filter(|&c| !needle.skips(c))
            .flat_map(|c| needle.fold(c))
            .take(FIND_MAX_NEEDLE_CHARS)
            .collect();
        needle
    }

    fn skips(&self, c: char) -> bool {
        !self.exact && is_ignored(c)
    }

    fn fold(&self, c: char) -> impl Iterator<Item = char> {
        let c = if self.exact { c } else { plain(c) };
        let same = self.match_case.then_some(c);
        let lower = (!self.match_case).then(|| c.to_lowercase());
        same.into_iter().chain(lower.into_iter().flatten())
    }

    /// The end of a match that starts at `at`, which is not a character to skip.
    fn end_at(&self, hay: &str, at: usize) -> Option<usize> {
        let mut found = 0;
        for (i, c) in hay[at..].char_indices() {
            if self.skips(c) {
                continue;
            }
            for f in self.fold(c) {
                match self.chars.get(found) {
                    Some(&n) if n == f => found += 1,
                    Some(' ') if self.any_space && is_special_space(f) => found += 1,
                    Some(_) => return None,
                    None => break,
                }
            }
            if found == self.chars.len() {
                let end = at + i + c.len_utf8();
                // An e with a mark on it is another letter, as it is in one character.
                // A search for marks or tatweel alone is not about letters.
                let mut rest = hay[end..].chars().skip_while(|&c| self.skips(c));
                let letter = !is_mark(c) && !is_ignored(c);
                return (!letter || !rest.next().is_some_and(is_mark)).then_some(end);
            }
        }
        None
    }

    /// Allocation-free search of the first characters of `hay`.
    fn matches(&self, hay: &str) -> bool {
        if self.chars.is_empty() {
            return false;
        }
        let mut starts = hay
            .char_indices()
            .take(FIND_SCAN_CHARS)
            .filter(|&(_, c)| !self.skips(c));
        if self.whole_cell {
            let end = starts.next().and_then(|(at, _)| self.end_at(hay, at));
            return end.is_some_and(|end| hay[end..].chars().all(|c| self.skips(c)));
        }
        starts.any(|(at, _)| self.end_at(hay, at).is_some())
    }

    /// Every match in `hay`, one after the other, each with the marks on its last letter.
    fn ranges(&self, hay: &str) -> Vec<Range<usize>> {
        if self.whole_cell {
            return if self.matches(hay) {
                std::iter::once(0..hay.len()).collect()
            } else {
                Vec::new()
            };
        }
        let mut found = Vec::new();
        let mut next = 0;
        for (at, c) in hay.char_indices() {
            if at < next || self.chars.is_empty() || self.skips(c) {
                continue;
            }
            if let Some(end) = self.end_at(hay, at) {
                let marks = hay[end..].chars().take_while(|&c| self.skips(c));
                next = end + marks.map(char::len_utf8).sum::<usize>();
                found.push(at..next);
            }
        }
        found
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LookIn {
    Values,
    Formulas,
    Both,
}

/// Reusable matcher for Find.
///
/// The needle is prepared once. Cell text is compared without building a copy, only its
/// first [`FIND_SCAN_CHARS`] characters are inspected, and the result for each distinct
/// shared string (`Arc` pointer, length and style) is memoized, so a workbook that
/// references one huge shared string from many cells costs one scan.
///
/// The memo is keyed by pointer: use one matcher against one workbook snapshot only.
#[derive(Debug, Clone)]
pub struct FindMatcher {
    needle: Needle,
    look_in: LookIn,
    memo: HashMap<(usize, usize, usize), bool>,
    scans: u64,
}

impl FindMatcher {
    /// Look in what the cells show and in their formulas, without the spaces around `query`.
    pub fn new(query: &str) -> Self {
        Self {
            look_in: LookIn::Both,
            ..Self::with(query.trim(), FindOptions::default())
        }
    }

    pub fn with(query: &str, options: FindOptions) -> Self {
        Self {
            needle: Needle::new(query, options),
            look_in: if options.formulas {
                LookIn::Formulas
            } else {
                LookIn::Values
            },
            memo: HashMap::new(),
            scans: 0,
        }
    }

    /// How many texts this matcher really scanned: memoized answers are not counted.
    /// A deterministic measure of Find work, for tests and diagnostics.
    pub fn scans(&self) -> u64 {
        self.scans
    }

    /// `true` when the query was blank, in which case nothing ever matches.
    pub fn is_empty(&self) -> bool {
        self.needle.chars.is_empty()
    }

    /// Allocation-free match against the leading part of `hay`.
    pub fn matches_str(&self, hay: &str) -> bool {
        self.needle.matches(hay)
    }

    /// The places of the text in `hay`, in order and apart from each other.
    pub fn ranges(&self, hay: &str) -> Vec<Range<usize>> {
        self.needle.ranges(hay)
    }

    fn memoized(
        &mut self,
        key: (usize, usize, usize),
        compute: impl FnOnce(&Needle) -> bool,
    ) -> bool {
        if let Some(&hit) = self.memo.get(&key) {
            return hit;
        }
        self.scans += 1;
        let hit = compute(&self.needle);
        if self.memo.len() < FIND_MEMO_MAX_ENTRIES {
            self.memo.insert(key, hit);
        }
        hit
    }

    /// Whether the cell has the text where this search looks.
    pub fn cell_matches(&mut self, cell: &Cell, wb: &Workbook) -> bool {
        self.matches_visible(cell, wb, false)
    }

    pub(crate) fn matches_visible(&mut self, cell: &Cell, wb: &Workbook, hidden: bool) -> bool {
        if hidden && self.look_in == LookIn::Formulas {
            return false;
        }
        if self.is_empty() {
            return false;
        }
        if let Some(formula) = cell
            .formula
            .as_ref()
            .filter(|_| !hidden && self.look_in != LookIn::Values)
        {
            let key = (formula.as_ptr() as usize, formula.len(), usize::MAX);
            let typed = self.look_in == LookIn::Formulas;
            let hit = self.memoized(key, |needle| {
                let formula = wb.typed_formula(formula);
                if typed {
                    needle.matches(&format!("={formula}"))
                } else {
                    needle.matches(&formula)
                }
            });
            if hit || typed {
                return hit;
            }
        }
        let as_typed = self.look_in == LookIn::Formulas;
        let style_id = cell.style_id;
        match &cell.value {
            CellValue::Empty => false,
            CellValue::Text(text) => {
                let key = (text.as_ptr() as usize, text.len(), style_id);
                self.memoized(key, |needle| {
                    if as_typed || wb.text_passes_through_format(style_id) {
                        needle.matches(text)
                    } else {
                        needle.matches(&wb.format_cell_value(&cell.value, style_id))
                    }
                })
            }
            CellValue::RichText(runs) => {
                let key = (runs.as_ptr() as usize, runs.len(), style_id);
                self.memoized(key, |needle| {
                    if as_typed {
                        needle.matches(&cell.value.to_plain_string())
                    } else {
                        needle.matches(&wb.format_cell_value(&cell.value, style_id))
                    }
                })
            }
            _ if as_typed => self.needle.matches(&wb.input_text(cell)),
            other => self.needle.matches(&wb.format_cell_value(other, style_id)),
        }
    }
}

impl Workbook {
    /// What is typed to get this cell: its formula with the `=`, a date or a time by its digits,
    /// a percentage with its sign, or the plain value.
    pub fn input_text(&self, cell: &Cell) -> String {
        if let Some(formula) = &cell.formula {
            return format!("={}", self.typed_formula(formula));
        }
        let CellValue::Number(n) = &cell.value else {
            return cell.value.to_plain_string();
        };
        self.format_code_for(cell.style_id)
            .and_then(|code| crate::typing::number_text(self, *n, code))
            .unwrap_or_else(|| self.region.signs().of_plain(n.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finds(query: &str, hay: &str, options: FindOptions) -> bool {
        FindMatcher::with(query, options).matches_str(hay)
    }

    fn ranges(query: &str, hay: &str, options: FindOptions) -> Vec<String> {
        let found = FindMatcher::with(query, options).ranges(hay);
        found.into_iter().map(|r| hay[r].to_owned()).collect()
    }

    #[test]
    fn arabic_is_found_with_and_without_its_marks() {
        let loose = FindOptions::default();
        let exact = FindOptions {
            exact: true,
            ..loose
        };
        for (query, hay) in [
            ("احمد", "الموظف أحمد"),
            ("أحمد", "احمد"),
            ("مدرسة", "مَدْرَسَةٌ"),
            ("مُحَمَّد", "محمد"),
            ("كتاب", "كتـــاب"),
            ("القران", "القرآن"),
            ("1447", "عام ١٤٤٧"),
            ("ا\u{655}سلام", "إسلام"),
        ] {
            assert!(finds(query, hay, loose), "{query} in {hay}");
            assert!(!finds(query, hay, exact), "{query} in {hay}");
        }
        assert!(finds("أحمد", "أحمد", exact));
        assert!(finds("1 234", "1\u{a0}234,50", loose));
        assert!(finds("1 234", "1\u{202f}234,50", exact));
        assert!(!finds("1\u{a0}234", "1 234", loose), "only itself");
        assert!(finds("1\u{a0}234", "1\u{a0}234", loose));
        assert!(!finds("\u{a0}", "John Smith", loose));
        assert!(!finds(" ", "a\u{a0}b", loose));
        assert!(!finds("1234", "1\u{a0}234,50", loose));
        assert!(!finds("علي", "على", loose), "other words stay other words");
        // Tatweel alone is looked for itself, so that it can be taken out.
        assert_eq!(ranges("ـ", "كتـاـب", loose).len(), 2);
    }

    #[test]
    fn a_match_takes_the_marks_of_its_letters() {
        let loose = FindOptions::default();
        assert_eq!(ranges("سلام", "«سَلامٌ» سلام", loose), ["سَلامٌ", "سلام"]);
        assert_eq!(ranges("aa", "aAaaa", loose), ["aA", "aa"]);
        assert_eq!(ranges("", "abc", loose), Vec::<String>::new());
    }

    #[test]
    fn a_letter_with_a_mark_of_its_own_is_another_letter() {
        let loose = FindOptions::default();
        let exact = FindOptions {
            exact: true,
            ..loose
        };
        for options in [loose, exact] {
            assert_eq!(ranges("e", "e\u{301}te", options), ["e"]);
            assert_eq!(ranges("e\u{301}", "e\u{301}te", options), ["e\u{301}"]);
        }
        assert!(finds("م", "مُ", loose) && !finds("م", "مُ", exact));
        assert_eq!(ranges("ُ", "مُّ", exact), ["ُ"]);
        assert_eq!(ranges("ـ", "كـُ", exact), ["ـ"]);
    }

    #[test]
    fn case_and_whole_cells() {
        let loose = FindOptions::default();
        let case = FindOptions {
            match_case: true,
            ..loose
        };
        let whole = FindOptions {
            whole_cell: true,
            ..loose
        };
        assert!(finds("TOTAL", "Subtotal", loose));
        assert!(!finds("TOTAL", "Subtotal", case));
        assert!(finds("total", "Subtotal", case));
        assert!(!finds("total", "Subtotal", whole));
        assert!(finds("total", "TOTAL", whole));
        assert!(finds("سلام", "سَلامٌ", whole));
        assert_eq!(ranges("سلام", "سَلامٌ", whole), ["سَلامٌ"]);
        assert!(!finds("total", "total ", whole));
        assert!(finds("a  b", "a  b", loose) && !finds("a  b", "a b", loose));
    }
}

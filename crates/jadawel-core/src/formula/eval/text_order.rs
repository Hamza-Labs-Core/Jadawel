// SPDX-License-Identifier: MPL-2.0
//! The order of texts, as the sort button puts them, and where Excel may have another one.
use icu_collator::options::{CollatorOptions, Strength};
use icu_collator::{Collator, CollatorBorrowed};
use icu_locale_core::locale;
use std::cmp::Ordering;

/// Excel sorts as if these were not there.
const SKIPPED: [char; 2] = ['-', '\''];

pub(super) struct TextOrder {
    /// Upper and lower case are the same.
    full: Option<CollatorBorrowed<'static>>,
    /// So are letters with and without a sign, such as `e` and `é`, or `ا` and `أ`.
    letters: Option<CollatorBorrowed<'static>>,
}

#[derive(PartialEq)]
enum Kind {
    Digit,
    Space,
    Symbol,
    Letter(Script),
}

#[derive(PartialEq)]
enum Script {
    Latin,
    Greek,
    Cyrillic,
    Hebrew,
    Arabic,
    /// One without a name here, by the part of Unicode that it is in.
    Other(u32),
}

impl Kind {
    fn of(c: char) -> Self {
        if c.is_numeric() {
            return Self::Digit;
        }
        if c.is_whitespace() {
            return Self::Space;
        }
        if !c.is_alphabetic() {
            return Self::Symbol;
        }
        Self::Letter(match u32::from(c) {
            0..=0x24F | 0x1E00..=0x1EFF | 0x2C60..=0x2C7F | 0xA720..=0xA7FF => Script::Latin,
            0xFB00..=0xFB06 | 0xFF21..=0xFF5A => Script::Latin,
            0x370..=0x3FF | 0x1F00..=0x1FFF => Script::Greek,
            0x400..=0x52F => Script::Cyrillic,
            0x590..=0x5FF | 0xFB1D..=0xFB4F => Script::Hebrew,
            0x600..=0x6FF | 0x750..=0x77F | 0x870..=0x8FF => Script::Arabic,
            0xFB50..=0xFDFF | 0xFE70..=0xFEFF => Script::Arabic,
            other => Script::Other(other >> 8),
        })
    }
}

impl TextOrder {
    pub(super) fn new() -> Self {
        let collator = |strength| {
            let mut options = CollatorOptions::default();
            options.strength = Some(strength);
            Collator::try_new(locale!("ar").into(), options).ok()
        };
        Self {
            full: collator(Strength::Secondary),
            letters: collator(Strength::Primary),
        }
    }

    pub(super) fn compare(&self, a: &str, b: &str) -> Ordering {
        match &self.full {
            Some(collator) => collator.compare(a, b),
            None => a.to_lowercase().cmp(&b.to_lowercase()),
        }
    }

    /// Whether Excel puts two texts in the same order. It has digits before spaces and
    /// symbols, and says nothing about two symbols or about letters of two scripts:
    /// <https://support.microsoft.com/en-us/Excel/sort-data-in-a-range-or-table-in-excel>
    pub(super) fn is_sure(&self, a: &str, b: &str) -> bool {
        let order = self.compare(a, b);
        let (short_a, short_b);
        let (mut a, mut b) = (a, b);
        if a.contains(SKIPPED) || b.contains(SKIPPED) {
            short_a = a.replace(SKIPPED, "");
            short_b = b.replace(SKIPPED, "");
            if order != self.compare(&short_a, &short_b) {
                return false;
            }
            (a, b) = (&short_a, &short_b);
        }
        match self.first_difference(a, b) {
            None => true,
            Some((a, b)) => match (Kind::of(a), Kind::of(b)) {
                (Kind::Digit, Kind::Space | Kind::Symbol)
                | (Kind::Space | Kind::Symbol, Kind::Digit)
                | (Kind::Space, Kind::Space)
                | (Kind::Symbol, Kind::Symbol) => false,
                (Kind::Letter(a), Kind::Letter(b)) => a == b,
                _ => true,
            },
        }
    }

    /// The first characters that make two texts different, but for case and signs. `None`
    /// if there are none, or one text only goes on where the other one ends.
    fn first_difference(&self, a: &str, b: &str) -> Option<(char, char)> {
        let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
        loop {
            let (&x, &y) = (a.peek()?, b.peek()?);
            if x == y || self.is_alike(&x.to_string(), &y.to_string()) {
                a.next();
                b.next();
            } else if self.is_alike(&x.to_string(), "") {
                // A sign of its own, such as a vowel mark.
                a.next();
            } else if self.is_alike(&y.to_string(), "") {
                b.next();
            } else {
                return Some((x, y));
            }
        }
    }

    fn is_alike(&self, a: &str, b: &str) -> bool {
        match &self.letters {
            Some(collator) => collator.compare(a, b).is_eq(),
            None => a.to_lowercase() == b.to_lowercase(),
        }
    }
}

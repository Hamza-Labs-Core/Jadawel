// SPDX-License-Identifier: MPL-2.0
//! The order of texts by the rules of Arabic, which also has one for every other alphabet.
//!
//! `icu_collator` has the rules of about 90 languages in one table of 900 KB, of which only
//! those of Arabic are ever used. Without the feature `complete-tables` they are the only
//! ones in the program. The order is the same.
#[cfg(any(test, not(feature = "complete-tables")))]
mod provider;
#[cfg(any(test, not(feature = "complete-tables")))]
mod tables;

use icu_collator::options::{CollatorOptions, Strength};
use icu_collator::Collator;
#[cfg(feature = "complete-tables")]
use icu_collator::CollatorBorrowed;
use icu_locale_core::locale;
use std::cmp::Ordering;

#[cfg(feature = "complete-tables")]
type Rules = CollatorBorrowed<'static>;
#[cfg(not(feature = "complete-tables"))]
type Rules = Collator;

pub(crate) struct ArabicOrder(Rules);

impl ArabicOrder {
    /// With no `strength`, everything counts that usually does. `None` if there are no rules.
    pub(crate) fn new(strength: Option<Strength>) -> Option<Self> {
        let mut options = CollatorOptions::default();
        options.strength = strength;
        rules(options).map(Self)
    }

    pub(crate) fn compare(&self, a: &str, b: &str) -> Ordering {
        #[cfg(feature = "complete-tables")]
        let rules = &self.0;
        #[cfg(not(feature = "complete-tables"))]
        let rules = self.0.as_borrowed();
        rules.compare(a, b)
    }
}

#[cfg(feature = "complete-tables")]
fn rules(options: CollatorOptions) -> Option<Rules> {
    Collator::try_new(locale!("ar").into(), options).ok()
}

#[cfg(not(feature = "complete-tables"))]
fn rules(options: CollatorOptions) -> Option<Rules> {
    only_arabic(options)
}

#[cfg(any(test, not(feature = "complete-tables")))]
fn only_arabic(options: CollatorOptions) -> Option<Collator> {
    Collator::try_new_unstable(&provider::OnlyArabic, locale!("ar").into(), options).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Letters of many alphabets with and without signs, digits, symbols and pairs that
    /// some languages take for one letter.
    fn texts() -> Vec<String> {
        let mut texts: Vec<String> = [
            "",
            " ",
            "-",
            "'",
            "_",
            "1",
            "10",
            "2",
            "٢",
            "١٠",
            "a",
            "A",
            "á",
            "Å",
            "ä",
            "z",
            "æ",
            "ae",
            "ch",
            "cz",
            "ll",
            "lz",
            "ß",
            "ss",
            "İ",
            "ı",
            "i",
            "ب",
            "ا",
            "أ",
            "إ",
            "آ",
            "ا\u{654}",
            "ء",
            "ؤ",
            "و",
            "ئ",
            "ى",
            "ي",
            "ة",
            "ه",
            "ت",
            "لا",
            "لأ",
            "ﻻ",
            "ﷲ",
            "الله",
            "محمد",
            "مُحَمَّد",
            "محـمد",
            "أحمد",
            "احمد",
            "إحمد",
            "گ",
            "ک",
            "ك",
            "پ",
            "چ",
            "ی",
            "ە",
            "عمل 2",
            "عمل 10",
            "Ω",
            "ω",
            "я",
            "Ё",
            "е",
            "א",
            "שׁ",
            "あ",
            "ア",
            "ー",
            "中",
            "文",
            "한",
            "\u{1112}\u{1161}\u{11AB}",
            "ไก่",
            "เก",
            "😀",
            "€",
        ]
        .map(str::to_owned)
        .into();
        for block in [
            0x20..0x250,
            0x370..0x530,
            0x5D0..0x800,
            0xFB50..0xFE00,
            0xFE70..0xFF00,
        ] {
            texts.extend(block.filter_map(char::from_u32).map(String::from));
        }
        for sign in [
            '\u{64B}', '\u{64E}', '\u{651}', '\u{653}', '\u{654}', '\u{655}', '\u{670}',
        ] {
            texts.extend(('\u{621}'..='\u{64A}').map(|letter| format!("{letter}{sign}ب")));
        }
        texts
    }

    #[test]
    fn arabic_alone_gives_the_order_of_the_library() {
        let texts = texts();
        for strength in [
            None,
            Some(Strength::Primary),
            Some(Strength::Secondary),
            Some(Strength::Identical),
        ] {
            let mut options = CollatorOptions::default();
            options.strength = strength;
            let library = Collator::try_new(locale!("ar").into(), options).unwrap();
            let own = only_arabic(options).unwrap();
            let own = own.as_borrowed();
            assert_eq!(
                format!("{:?}", own.resolved_options()),
                format!("{:?}", library.resolved_options())
            );
            for a in &texts {
                // Every text with all others would take minutes in a debug build.
                for b in texts.iter().step_by(7).chain(&texts[..80]) {
                    assert_eq!(own.compare(a, b), library.compare(a, b), "{a:?} {b:?}");
                }
            }
        }
    }

    #[test]
    fn the_order_in_use_puts_arabic_before_latin() {
        let order = ArabicOrder::new(None).unwrap();
        let mut texts = ["b", "ب", "a", "أ", "7", "ا"];
        texts.sort_by(|a, b| order.compare(a, b));
        assert_eq!(texts, ["7", "ا", "أ", "ب", "a", "b"]);
        let letters = ArabicOrder::new(Some(Strength::Primary)).unwrap();
        assert!(letters.compare("ا", "أ").is_eq());
    }
}

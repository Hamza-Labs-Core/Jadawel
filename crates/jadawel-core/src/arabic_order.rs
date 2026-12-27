// SPDX-License-Identifier: MPL-2.0
//! The order of texts by the rules of Arabic, which also has one for every other alphabet.
//!
//! The full ICU table covers about 90 languages. Only Arabic needs custom
//! data here. English filters use the root order.
//! Both orders are available with or without the `complete-tables` feature.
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

    /// Excel AutoFilter on an English installation puts Latin before Arabic.
    /// Root collation also retains vowel marks at secondary strength.
    pub(crate) fn for_filter() -> Option<Self> {
        let mut options = CollatorOptions::default();
        options.strength = Some(Strength::Secondary);
        #[cfg(feature = "complete-tables")]
        let rules = Collator::try_new(locale!("en").into(), options);
        #[cfg(not(feature = "complete-tables"))]
        let rules =
            Collator::try_new_unstable(&provider::OnlyArabic, locale!("en").into(), options);
        rules.ok().map(Self)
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
    fn alef_with_a_hamza_is_before_the_bare_one() {
        let options = CollatorOptions::default();
        let library = Collator::try_new(locale!("ar").into(), options).unwrap();
        let own = only_arabic(options).unwrap();
        // An alef with a madda is a hamza and an alef, so it comes after all that are one letter.
        for (a, b) in [
            ("أ", "ا"),
            ("أ", "إ"),
            ("إ", "ا"),
            ("ا", "آ"),
            ("أحمد", "احمد"),
        ] {
            assert_eq!(library.compare(a, b), Ordering::Less, "library: {a} {b}");
            assert_eq!(own.as_borrowed().compare(a, b), Ordering::Less, "{a} {b}");
        }
    }

    /// Whole words, each with every other one, and the sorted lists.
    #[test]
    fn words_of_many_languages_have_the_order_of_the_library() {
        let words = "أحمد احمد إحمد آحمد أَحْمَد أحـمد أحـــمد محمد مُحَمَّد محـمد مؤمن مومن مئة مائة \
            سؤال سوال رأس راس قرآن قران القرآن ماء ما ماءً مدرسة مدرسه مدرسةٌ على علي عليّ هدى هدي \
            شيء شئ إسلام اسلام أسلم آمن امن لأن لان لآن لإن الله اللّٰه ٱلله رحمٰن رحمن بيت بَيت بِيت \
            پدر پسر چای چاي ژاله گل گُل کتاب كتاب یک يك ایران ايران می‌روم میروم خانهٔ خانه \
            ٹوپی ڈاک لڑکا بھائی ہے هے میں ںا کۓ ۓ ے آپ اُردو اردو \
            Straße Strasse Strase Äpfel Apfel Aepfel Öl Ol Oel über uber ueber Zucker ß ss SS ẞ \
            ılık ilik Ilık İlik ışık isik çay cay Çay şeker seker ğ g gün gun öğle ogle \
            ångström angstrom ängel angel öra ora Zebra zebra ål al Åsa Asa vatten watten \
            été ete Été cote coté côte côté cœur coeur œuf naïve naive garçon garcon l'eau leau \
            co-op coop re-sort resort e-mail email O'Neil ONeil \
            0 1 2 10 02 ٠ ١ ٢ ١٠ ٠٢ ۰ ۱ ۲ ۱۰ 1a a1 ١أ أ١ 2024 ٢٠٢٤ ۲۰۲۴ 1.5 ١٫٥ -1 +1 1% \
            Ahmad-أحمد أحمد-Ahmad Aأ أA Excelملف ملفExcel ملف1 ملف2 ملف10 ملف١ ملف٢ ملف١٠ ملف-1 ملف_1 \
            (ملف) «ملف» \"ملف\" ملف، ملف. ملف؟ ملف! #ملف @ملف";
        let mut words: Vec<String> = words.split_whitespace().map(str::to_owned).collect();
        let two = |pair: &[String]| pair.join(" ");
        let pairs: Vec<_> = words.windows(2).step_by(3).map(two).collect();
        words.extend(pairs);
        assert!(words.len() > 250, "{}", words.len());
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
            for a in &words {
                for b in &words {
                    assert_eq!(own.compare(a, b), library.compare(a, b), "{a:?} {b:?}");
                }
            }
            let (mut ours, mut theirs) = (words.clone(), words.clone());
            ours.sort_by(|a, b| own.compare(a, b));
            theirs.sort_by(|a, b| library.compare(a, b));
            assert_eq!(ours, theirs);
        }
    }

    #[test]
    fn the_order_in_use_puts_arabic_before_latin() {
        let order = ArabicOrder::new(None).unwrap();
        let mut texts = ["b", "ب", "a", "أ", "7", "ا"];
        texts.sort_by(|a, b| order.compare(a, b));
        // In the rules of Arabic, alef with a hamza comes before the bare one. That is no
        // draw: at the second level it weighs 0x46 and the bare alef 0x4B. The library with
        // all languages gives the same list, see `alef_with_a_hamza_is_before_the_bare_one`.
        assert_eq!(texts, ["7", "أ", "ا", "ب", "a", "b"]);
        let letters = ArabicOrder::new(Some(Strength::Primary)).unwrap();
        assert!(letters.compare("ا", "أ").is_eq());
    }
}

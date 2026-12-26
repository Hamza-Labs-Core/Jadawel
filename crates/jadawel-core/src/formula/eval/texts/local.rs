// SPDX-License-Identifier: MPL-2.0
use super::{decimal, Rounding};

// Unicode compatibility mappings for U+FF61..U+FF9F, including voiced pairs.
// Normalizing the whole input would also change unrelated scripts and symbols.
const KANA: &[(char, &str)] = &[
    ('。', "｡"),
    ('「', "｢"),
    ('」', "｣"),
    ('、', "､"),
    ('・', "･"),
    ('ヲ', "ｦ"),
    ('ヺ', "ｦﾞ"),
    ('ァ', "ｧ"),
    ('ィ', "ｨ"),
    ('ゥ', "ｩ"),
    ('ェ', "ｪ"),
    ('ォ', "ｫ"),
    ('ャ', "ｬ"),
    ('ュ', "ｭ"),
    ('ョ', "ｮ"),
    ('ッ', "ｯ"),
    ('ー', "ｰ"),
    ('ア', "ｱ"),
    ('イ', "ｲ"),
    ('ウ', "ｳ"),
    ('ヴ', "ｳﾞ"),
    ('エ', "ｴ"),
    ('オ', "ｵ"),
    ('カ', "ｶ"),
    ('ガ', "ｶﾞ"),
    ('キ', "ｷ"),
    ('ギ', "ｷﾞ"),
    ('ク', "ｸ"),
    ('グ', "ｸﾞ"),
    ('ケ', "ｹ"),
    ('ゲ', "ｹﾞ"),
    ('コ', "ｺ"),
    ('ゴ', "ｺﾞ"),
    ('サ', "ｻ"),
    ('ザ', "ｻﾞ"),
    ('シ', "ｼ"),
    ('ジ', "ｼﾞ"),
    ('ス', "ｽ"),
    ('ズ', "ｽﾞ"),
    ('セ', "ｾ"),
    ('ゼ', "ｾﾞ"),
    ('ソ', "ｿ"),
    ('ゾ', "ｿﾞ"),
    ('タ', "ﾀ"),
    ('ダ', "ﾀﾞ"),
    ('チ', "ﾁ"),
    ('ヂ', "ﾁﾞ"),
    ('ツ', "ﾂ"),
    ('ヅ', "ﾂﾞ"),
    ('テ', "ﾃ"),
    ('デ', "ﾃﾞ"),
    ('ト', "ﾄ"),
    ('ド', "ﾄﾞ"),
    ('ナ', "ﾅ"),
    ('ニ', "ﾆ"),
    ('ヌ', "ﾇ"),
    ('ネ', "ﾈ"),
    ('ノ', "ﾉ"),
    ('ハ', "ﾊ"),
    ('バ', "ﾊﾞ"),
    ('パ', "ﾊﾟ"),
    ('ヒ', "ﾋ"),
    ('ビ', "ﾋﾞ"),
    ('ピ', "ﾋﾟ"),
    ('フ', "ﾌ"),
    ('ブ', "ﾌﾞ"),
    ('プ', "ﾌﾟ"),
    ('ヘ', "ﾍ"),
    ('ベ', "ﾍﾞ"),
    ('ペ', "ﾍﾟ"),
    ('ホ', "ﾎ"),
    ('ボ', "ﾎﾞ"),
    ('ポ', "ﾎﾟ"),
    ('マ', "ﾏ"),
    ('ミ', "ﾐ"),
    ('ム', "ﾑ"),
    ('メ', "ﾒ"),
    ('モ', "ﾓ"),
    ('ヤ', "ﾔ"),
    ('ユ', "ﾕ"),
    ('ヨ', "ﾖ"),
    ('ラ', "ﾗ"),
    ('リ', "ﾘ"),
    ('ル', "ﾙ"),
    ('レ', "ﾚ"),
    ('ロ', "ﾛ"),
    ('ワ', "ﾜ"),
    ('ヷ', "ﾜﾞ"),
    ('ン', "ﾝ"),
    ('゙', "ﾞ"),
    ('゚', "ﾟ"),
];

pub(super) fn width(text: &str, wide: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (wide, c) {
            (true, ' ') => out.push('　'),
            (false, '　') => out.push(' '),
            (true, '!'..='~') => out.push(char::from_u32(c as u32 + 0xfee0).unwrap()),
            (false, '！'..='～') => out.push(char::from_u32(c as u32 - 0xfee0).unwrap()),
            (true, '｡'..='ﾟ') => {
                let next = chars.peek().copied();
                let mut converted = c;
                for &(full, half) in KANA {
                    if !half.starts_with(c) {
                        continue;
                    }
                    if let Some(mark) = half.chars().nth(1) {
                        if Some(mark) != next {
                            continue;
                        }
                        chars.next();
                        converted = full;
                        break;
                    }
                    converted = full;
                }
                out.push(converted);
            }
            (false, '\u{3000}'..='\u{30ff}') => match KANA.iter().find(|(full, _)| *full == c) {
                Some((_, half)) => out.push_str(half),
                None => out.push(c),
            },
            _ => out.push(c),
        }
    }
    out
}

const DIGITS: [&str; 10] = [
    "ศูนย์",
    "หนึ่ง",
    "สอง",
    "สาม",
    "สี่",
    "ห้า",
    "หก",
    "เจ็ด",
    "แปด",
    "เก้า",
];
const PLACE: [&str; 6] = ["", "สิบ", "ร้อย", "พัน", "หมื่น", "แสน"];

// Thai groups repeat every million. The forms of one and two depend on position.
fn words(digits: &str, out: &mut String) {
    for (i, b) in digits.bytes().enumerate() {
        let place = (digits.len() - 1 - i) % 6;
        if b != b'0' {
            out.push_str(match (place, b) {
                (0, b'1') if i > 0 => "เอ็ด",
                (1, b'1') => "",
                (1, b'2') => "ยี่",
                _ => DIGITS[usize::from(b - b'0')],
            });
            out.push_str(PLACE[place]);
        }
        if place == 0 && i + 1 < digits.len() {
            out.push_str("ล้าน");
        }
    }
}

pub(super) fn baht(number: f64) -> String {
    let amount = decimal::round(number.abs(), 2, Rounding::Nearest);
    let fixed = format!("{amount:.2}");
    let (whole, fraction) = fixed.split_once('.').expect("finite amount");
    let mut out = String::new();
    if number < 0. && amount != 0. {
        out.push_str("ลบ");
    }
    if amount == 0. {
        out.push_str(DIGITS[0]);
    }
    if whole != "0" || amount == 0. {
        words(whole, &mut out);
        out.push_str("บาท");
    }
    if fraction == "00" {
        out.push_str("ถ้วน");
    } else {
        words(fraction.trim_start_matches('0'), &mut out);
        out.push_str("สตางค์");
    }
    out
}

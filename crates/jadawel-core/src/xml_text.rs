// SPDX-License-Identifier: MPL-2.0
//! Texts of cells as a file of Excel has them. A letter that XML does not allow is written
//! as `_x0001_`, and a `_` that would look like the start of one as `_x005F_`.
use std::borrow::Cow;

/// Whether XML has no way to write this letter, or does not keep it.
fn is_written(c: char) -> bool {
    matches!(c, '\0'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')
}

/// Whether a `_` with this after it would be read as another letter.
fn looks_written(after: &str) -> bool {
    let Some(hex) = after.strip_prefix('x').and_then(|rest| rest.get(..4)) else {
        return false;
    };
    let is_letter = hex.bytes().all(|b| b.is_ascii_hexdigit())
        && u32::from_str_radix(hex, 16).is_ok_and(|code| char::from_u32(code).is_some());
    let next = after[5..].chars().next();
    is_letter && next.is_some_and(|next| next == '_' || is_written(next))
}

/// A text of a cell for the file, before the signs of XML are replaced.
pub(crate) fn to_file(text: &str) -> Cow<'_, str> {
    if !text.contains(|c: char| c == '_' || is_written(c)) {
        return text.into();
    }
    let mut out = String::with_capacity(text.len() + 8);
    for (at, c) in text.char_indices() {
        match c {
            '_' if looks_written(&text[at + 1..]) => out.push_str("_x005F_"),
            c if is_written(c) => out.push_str(&format!("_x{:04X}_", u32::from(c))),
            c => out.push(c),
        }
    }
    out.into()
}

/// The text of a cell that a file has written like this. Half of an emoji stays as it is
/// written, because it is no letter.
pub(crate) fn from_file(text: &str) -> Cow<'_, str> {
    crate::table::column_text(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_comes_back() {
        for (text, written) in [
            ("a_b", "a_b"),
            ("a\u{1}b", "a_x0001_b"),
            ("a\r\nb\tc", "a_x000D_\nb\tc"),
            ("_x0001_", "_x005F_x0001_"),
            ("_x005F_", "_x005F_x005F_"),
            ("_x0041_x0042_", "_x005F_x0041_x005F_x0042_"),
            ("_x0041\u{1}", "_x005F_x0041_x0001_"),
            ("_\u{1}x0041_", "__x0001_x0041_"),
            ("_x00_ _xyz1_ _x1234", "_x00_ _xyz1_ _x1234"),
            ("_xD83D_", "_xD83D_"),
            ("_xمحمد_", "_xمحمد_"),
        ] {
            assert_eq!(to_file(text), written, "{text:?}");
            assert_eq!(from_file(written), text, "{text:?}");
        }
    }
}

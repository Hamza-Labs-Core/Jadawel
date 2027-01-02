// SPDX-License-Identifier: MPL-2.0
//! Texts of cells as a file of Excel has them. A letter that XML does not allow is written
//! as `_x0001_`, and a `_` that would look like the start of one as `_x005F_`.
use std::borrow::Cow;

/// Whether XML has no way to write this letter, or does not keep it.
pub(crate) fn is_written(c: char) -> bool {
    matches!(c, '\0'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')
}

/// The same in an attribute, which keeps no line breaks and tabs either.
fn is_written_in_attribute(c: char) -> bool {
    is_written(c) || matches!(c, '\t' | '\n')
}

/// Whether a `_` with this after it would be read as another letter.
pub(crate) fn looks_written(after: &str, is_written: fn(char) -> bool) -> bool {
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
    encoded(text, is_written)
}

/// A text of a cell for an attribute, such as one that a filter shows.
pub(crate) fn to_attribute(text: &str) -> Cow<'_, str> {
    encoded(text, is_written_in_attribute)
}

/// The text of a header cell as the name of its column, where `_x0041_` stands for a letter.
/// Line breaks stay, and [`crate::table::unique_column_name_against`] writes them.
pub(crate) fn to_column(text: &str) -> Cow<'_, str> {
    if !text.contains("_x") {
        return text.into();
    }
    let mut out = String::with_capacity(text.len() + 8);
    for (at, c) in text.char_indices() {
        if c == '_' && looks_written(&text[at + 1..], char::is_control) {
            out.push_str("_x005F_");
        } else {
            out.push(c);
        }
    }
    out.into()
}

fn encoded(text: &str, is_written: fn(char) -> bool) -> Cow<'_, str> {
    if !text.contains(|c: char| c == '_' || is_written(c)) {
        return text.into();
    }
    let mut out = String::with_capacity(text.len() + 8);
    for (at, c) in text.char_indices() {
        match c {
            '_' if looks_written(&text[at + 1..], is_written) => out.push_str("_x005F_"),
            // As in the names of columns.
            '\n' if is_written(c) => out.push_str("_x000a_"),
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
            assert_eq!(from_file(&to_attribute(text)), text, "{text:?}");
        }
        for (text, written) in [
            ("a\nb\tc\r", "a_x000a_b_x0009_c_x000D_"),
            ("_x0041\n", "_x005F_x0041_x000a_"),
            ("a_b", "a_b"),
        ] {
            assert_eq!(to_attribute(text), written);
            assert_eq!(from_file(written), text);
        }
        assert_eq!(to_column("a\n_x0041_"), "a\n_x005F_x0041_");
        assert_eq!(to_column("_x0041\n"), "_x005F_x0041\n");
    }
}

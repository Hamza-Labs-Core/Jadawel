// SPDX-License-Identifier: MPL-2.0
use crate::formula::lexer::{tokenize_with_strings, Token};
use std::borrow::Cow;

/// Excel rejects the legacy calendar tags. Leave quoted and escaped text alone.
pub(crate) fn code(pattern: &str) -> Cow<'_, str> {
    if !pattern.contains('[') {
        return pattern.into();
    }
    let arabic = pattern.chars().any(crate::text::is_rtl_char)
        || pattern.to_ascii_lowercase().contains("mmm");
    let mut quoted = false;
    let mut chars = pattern.char_indices();
    let mut out = String::new();
    let mut start = 0;
    while let Some((i, ch)) = chars.next() {
        match ch {
            '"' => quoted = !quoted,
            '\\' | '_' | '*' if !quoted => {
                chars.next();
            }
            '[' if !quoted => {
                let Some((end, _)) = chars.find(|(_, c)| *c == ']') else {
                    break;
                };
                let token = &pattern[i + 1..end];
                if token
                    .strip_prefix('~')
                    .unwrap_or(token)
                    .eq_ignore_ascii_case("hijri")
                {
                    out.push_str(&pattern[start..i]);
                    out.push_str(if arabic { "[$-1170401]" } else { "[$-1170000]" });
                    start = end + 1;
                }
            }
            _ => {}
        }
    }
    if start == 0 {
        return pattern.into();
    }
    out.push_str(&pattern[start..]);
    out.into()
}

/// Only replace a complete literal second argument of TEXT. Retain the spelling
/// of every other token, including string escapes and quoted sheet references.
pub(super) fn formula(input: &str) -> Cow<'_, str> {
    if !input.contains('[') || !input.to_ascii_lowercase().contains("hijri") {
        return input.into();
    }
    let mut spans = Vec::new();
    let Ok(tokens) = tokenize_with_strings(input, |span| spans.push(span)) else {
        return input.into();
    };
    let mut spans = spans.into_iter();
    let mut calls = Vec::new();
    let mut changes = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        match token {
            Token::LParen => {
                let previous = i.checked_sub(1).and_then(|j| tokens.get(j));
                let text = matches!(previous, Some(Token::Ident(name)) if name.eq_ignore_ascii_case("TEXT"));
                calls.push((text, 0));
            }
            Token::RParen => {
                if calls.pop().is_none() {
                    return input.into();
                }
            }
            Token::Comma => {
                if let Some((_, count)) = calls.last_mut() {
                    *count += 1;
                }
            }
            Token::String(value) => {
                let Some(span) = spans.next() else {
                    return input.into();
                };
                if calls.last() != Some(&(true, 1))
                    || tokens[i - 1] != Token::Comma
                    || tokens.get(i + 1) != Some(&Token::RParen)
                {
                    continue;
                }
                if let Cow::Owned(new) = code(value) {
                    changes.push((span, new));
                }
            }
            _ => {}
        }
    }
    if !calls.is_empty() || changes.is_empty() {
        return input.into();
    }
    let mut chars = input.chars();
    let mut start = 0;
    let mut out = String::new();
    for (span, new) in changes {
        out.extend(chars.by_ref().take(span.start - start));
        chars.by_ref().take(span.len()).for_each(drop);
        out.push('"');
        out.push_str(&new.replace('"', "\"\""));
        out.push('"');
        start = span.end;
    }
    out.extend(chars);
    out.into()
}

#[test]
fn repair_only_calendar_tags_and_literal_text_formats() {
    assert_eq!(code("[~Hijri]yyyy-mm-dd"), "[$-1170000]yyyy-mm-dd");
    assert_eq!(code("[hijri]d mmmm yyyy"), "[$-1170401]d mmmm yyyy");
    for original in [
        r#""[hijri]"0"#,
        "[$-1060000]yyyy-mm-dd",
        "B2yyyy/mm/dd",
        "[$-1170401]d mmmm yyyy",
    ] {
        assert_eq!(code(original), original);
    }
    assert_eq!(
        formula(r#"IF(A1,TEXT(DATE(2026,2,18),"[~hijri]yyyy-mm-dd"),"[hijri]")"#),
        r#"IF(A1,TEXT(DATE(2026,2,18),"[$-1170000]yyyy-mm-dd"),"[hijri]")"#
    );
    for raw in [r#"TEXT(A1,"[hijri]"&B1)"#, r#"OTHER(A1,"[~hijri]")"#] {
        assert_eq!(formula(raw), raw);
    }
}
#[test]
fn repair_only_calendar_formats_on_xlsx_round_trip() {
    use crate::{parse_bytes, write_xlsx, Cell, CellStyle, CellValue, EditSession, SecurityLimits};
    let mut wb = EditSession::new_blank(false).workbook().clone();
    wb.number_formats.insert(164, "[~hijri]yyyy-mm-dd".into());
    let id = wb.add_style(CellStyle {
        num_fmt_id: 164,
        ..Default::default()
    });
    wb.sheets[0].set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(46071.),
            style_id: id,
            ..Default::default()
        },
    );
    let bytes = write_xlsx(&wb).unwrap();
    let reopened = parse_bytes(&bytes, Some("dates.xlsx"), &SecurityLimits::default()).unwrap();
    let sheet = &reopened.sheets[0];
    assert_eq!(
        reopened.format_code_for(sheet.get_cell(0, 0).unwrap().style_id),
        Some("[$-1170000]yyyy-mm-dd")
    );
    assert_eq!(sheet.formatted_cell_text(0, 0, &reopened), "1447-09-01");
    assert_eq!(bytes, write_xlsx(&reopened).unwrap());
}

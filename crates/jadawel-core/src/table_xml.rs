// SPDX-License-Identifier: MPL-2.0
//! Structured-reference rewriting, OOXML `<autoFilter>` / `<sortState>` remapping,
//! and surgical in-place patching of preserved `xl/tables/table*.xml` parts.

use std::ops::Range;

use crate::formula::excel_names::{given_names, to_file, OwnFunctions};
use crate::formula::tables::{column_named, DeletedColumns, TableNames};
use crate::model::{col_index_to_name, parse_cell_ref, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};
use crate::table::{column_text, Table, TableAutoFilter, TableColumn};

/// Operation describing how to rewrite structured references inside a formula.
#[derive(Debug, Clone)]
pub enum StructuredRefRewrite<'a> {
    /// Rename `old_table[...]` -> `new_table[...]` everywhere.
    RenameTable {
        old_table: &'a str,
        new_table: &'a str,
    },
    /// Rename a column within `table_name`: rewrites both qualified `table_name[...old_col...]`
    /// and (when `rewrite_unqualified` is true) unqualified `[...old_col...]`.
    RenameColumn {
        table_name: &'a str,
        old_col: &'a str,
        new_col: &'a str,
        rewrite_unqualified: bool,
    },
    /// All columns of `table_name` at once, as the table had them in `old` and has them in
    /// `new`, in the same order. Each reference stays with the column that it meant before.
    RenameColumns {
        table_name: &'a str,
        old: &'a [String],
        new: &'a [String],
        rewrite_unqualified: bool,
    },
    /// Delete columns of a table: replaces any structured reference that meant one of them before
    /// (qualified or, when `rewrite_unqualified`, unqualified) with `#REF!`. `table` is its sheet
    /// and its place there among the `tables` from before the edit. Another table or column with
    /// a name that is only alike keeps its references.
    DeleteColumns {
        table: (usize, usize),
        tables: &'a TableNames,
        columns: &'a DeletedColumns,
        rewrite_unqualified: bool,
    },
    /// Delete a table (or its sheet): replaces any qualified `deleted_table[...]` with `#REF!`.
    DeleteTable { deleted_table: &'a str },
}

/// Column edit operation inside a table for remapping `<filterColumn colId="..."/>`.
#[derive(Debug, Clone, Copy)]
pub enum FilterColOp {
    Insert { rel_col: u32, count: u32 },
    Delete { rel_start: u32, rel_end: u32 },
}

/// Axis along which worksheet rows or columns were inserted/deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShiftAxis {
    Row,
    Col,
}

pub(crate) fn is_ident_char(ch: char) -> bool {
    ch == '_' || ch == '.' || ch == '\\' || ch.is_alphanumeric()
}

pub(crate) fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch == '\\' || ch.is_alphabetic()
}

/// Unescape an Excel structured-reference item (`'[` -> `[`, `']` -> `]`, `'#` -> `#`,
/// `'@` -> `@`, `''` -> `'`).
pub fn unescape_sref_item(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push('\'');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Escape special characters inside a structured-reference column name.
pub fn escape_sref_item(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if matches!(ch, '\'' | '[' | ']' | '#' | '@') {
            out.push('\'');
        }
        out.push(ch);
    }
    out
}

/// Returns `true` if a column name requires nested brackets (`Sales[[ Name ]]` / `[@[ Name ]]`)
/// in Excel structured references rather than bare `Sales[Name]` / `[@Name]`.
pub fn column_name_needs_brackets(name: &str) -> bool {
    if name.is_empty() {
        return true;
    }
    name.chars().any(|ch| {
        ch.is_whitespace()
            || matches!(
                ch,
                '[' | ']'
                    | '#'
                    | '@'
                    | '\''
                    | ','
                    | ':'
                    | ';'
                    | '+'
                    | '-'
                    | '*'
                    | '/'
                    | '^'
                    | '&'
                    | '='
                    | '<'
                    | '>'
                    | '('
                    | ')'
                    | '{'
                    | '}'
                    | '!'
                    | '"'
                    | '%'
                    | '~'
            )
    })
}

/// A parsed item inside an Excel structured-reference bracket expression (`[...]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SrefItem {
    /// An unescaped Excel special selector (`#All`, `#Data`, `#Headers`, `#Totals`, `#This Row`).
    Special(String),
    /// A literal column name (with Excel `'` escapes decoded).
    Column(String),
}

/// Returns `true` ONLY when `raw` (BEFORE unescaping `'`) is an unescaped Excel special
/// selector (`#All`, `#Data`, `#Headers`, `#Totals`, `#This Row`).
///
/// Crucially, an escaped column literally named `#Data` appears in Excel formulas as
/// `'#Data`, which starts with `'` rather than `#` and MUST NOT be treated as a selector.
fn is_raw_special_item(raw: &str) -> bool {
    raw.eq_ignore_ascii_case("#All")
        || raw.eq_ignore_ascii_case("#Data")
        || raw.eq_ignore_ascii_case("#Headers")
        || raw.eq_ignore_ascii_case("#Totals")
        || raw.eq_ignore_ascii_case("#This Row")
}

/// Returns `true` if `s` contains at least one UNESCAPED `[` (ignoring `'[`).
fn has_unescaped_open_bracket(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => {
                i += 1;
                if let Some(ch) = s[i..].chars().next() {
                    i += ch.len_utf8();
                }
            }
            b'[' => return true,
            _ => {
                let Some(ch) = s[i..].chars().next() else {
                    break;
                };
                i += ch.len_utf8();
            }
        }
    }
    false
}

/// Parse an Excel structured-reference bracket expression (`[Cost]`, `['#Data]`,
/// `[A'[B']]`, `[@[ Cost ]]`, `[[#This Row],['#Data]]`, `[[Qty]:[Cost]]`, etc.) into
/// its constituent [`SrefItem`] tokens using Excel's `'` escape rules.
pub fn parse_sref_items(bracket_part: &str) -> Option<Vec<SrefItem>> {
    let parts = sref_parts(bracket_part)?;
    Some(parts.into_iter().map(|(_, item)| item).collect())
}

/// The same items, each with what is written between it and the one before.
pub(crate) fn sref_parts(bracket_part: &str) -> Option<Vec<(&str, SrefItem)>> {
    let inner = bracket_part.strip_prefix('[')?.strip_suffix(']')?;
    if inner.is_empty() {
        return Some(Vec::new());
    }
    if !has_unescaped_open_bracket(inner) {
        // Simple form: `[Col]`, `[@Col]`, `['#Data]`, `[A'[B']]`, `[#Data]`, `[@'#Data]`.
        let raw_item = inner.strip_prefix('@').unwrap_or(inner);
        if is_raw_special_item(raw_item) {
            return Some(vec![("", SrefItem::Special(raw_item.to_string()))]);
        }
        let column = SrefItem::Column(unescape_sref_item(raw_item));
        return Some(vec![("", column)]);
    }
    // Compound / nested form: `[[#This Row],['#Data]]`, `[@[ Cost ]]`, `[[Qty]:[Cost]]`, etc.
    let bytes = inner.as_bytes();
    let mut items = Vec::new();
    let mut i = 0usize;
    let mut last_end = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => {
                i += 1;
                if let Some(ch) = inner[i..].chars().next() {
                    i += ch.len_utf8();
                }
            }
            b'[' => {
                let end = scan_balanced_brackets(inner, i)?;
                let sub_raw = &inner[i + 1..end - 1];
                let item = if is_raw_special_item(sub_raw) {
                    SrefItem::Special(sub_raw.to_string())
                } else {
                    SrefItem::Column(unescape_sref_item(sub_raw))
                };
                items.push((inner[last_end..i].trim(), item));
                i = end;
                last_end = end;
            }
            _ => {
                let ch = inner[i..].chars().next()?;
                i += ch.len_utf8();
            }
        }
    }
    // Nothing can come after the last one.
    inner[last_end..].trim().is_empty().then_some(items)
}

/// Scan a balanced `[...]` starting at `bytes[start] == b'['`, honoring Excel's `'` escape.
/// Returns byte index immediately after the matching `]`, or `None` if unbalanced.
pub(crate) fn scan_balanced_brackets(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(start) != Some(&b'[') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => {
                // Skip escaped character (UTF-8 safe).
                i += 1;
                if let Some(ch) = s[i..].chars().next() {
                    i += ch.len_utf8();
                }
            }
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {
                let ch = s[i..].chars().next()?;
                i += ch.len_utf8();
            }
        }
    }
    None
}

/// Rewrite structured references inside a single Excel formula string (without leading `=`).
pub fn rewrite_structured_refs_in_formula(
    formula: &str,
    action: &StructuredRefRewrite<'_>,
) -> String {
    rewrite_references(formula, Some(action), |_| true)
}

/// Excel displays a bare table name, but stores an empty column selector in OOXML.
pub(crate) fn encode_table_references(formula: &str, is_table: impl Fn(&str) -> bool) -> String {
    rewrite_references(formula, None, is_table)
}

/// Change the references to tables, or put `[]` after those that `is_table` knows when there is
/// no action. A name that `LET` or `LAMBDA` gives is no table where it is known.
pub(crate) fn rewrite_references(
    formula: &str,
    action: Option<&StructuredRefRewrite<'_>>,
    is_table: impl Fn(&str) -> bool,
) -> String {
    walk_references(formula, action, is_table, |_, _| {})
}

/// The places of the references in a formula that `is_meant` picks, each from the name of its
/// table on. It gets that name, if there is one, and the brackets with what is in them. Two of them
/// with a colon between are one range, and have one place.
pub(crate) fn find_references(
    formula: &str,
    is_meant: impl Fn(Option<&str>, &str) -> bool,
) -> Vec<Range<usize>> {
    let mut found: Vec<(Range<usize>, bool)> = Vec::new();
    walk_references(
        formula,
        None,
        |_| false,
        |table, place| {
            let start = table.as_ref().map_or(place.start, |table| table.start);
            let is_found = is_meant(table.map(|table| &formula[table]), &formula[place.clone()]);
            match found.last_mut() {
                Some((before, is_any)) if formula[before.end..start].trim() == ":" => {
                    before.end = place.end;
                    *is_any |= is_found;
                }
                _ => found.push((start..place.end, is_found)),
            }
        },
    );
    let found = found.into_iter().filter(|(_, is_found)| *is_found);
    found.map(|(place, _)| place).collect()
}

/// Does what [`rewrite_references`] says, and tells `seen` about all brackets of tables:
/// where the name of the table is, if there is one, and where they are.
fn walk_references(
    formula: &str,
    action: Option<&StructuredRefRewrite<'_>>,
    is_table: impl Fn(&str) -> bool,
    mut seen: impl FnMut(Option<Range<usize>>, Range<usize>),
) -> String {
    let bytes = formula.as_bytes();
    let given = std::cell::OnceCell::new();
    let is_parameter = |at: usize| {
        let given = given.get_or_init(|| given_names(formula, &OwnFunctions::default()));
        given.iter().any(|given| given.is_given_at(at))
    };
    let is_given = |name: &str, at: usize| {
        let given = given.get_or_init(|| given_names(formula, &OwnFunctions::default()));
        given.iter().any(|given| given.is(name, at))
    };
    let mut out = String::with_capacity(formula.len());
    let mut i = 0usize;

    while i < bytes.len() {
        // 1. String literal `"..."` (with `""` escapes): copy verbatim.
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    i += 1;
                    if bytes.get(i) == Some(&b'"') {
                        i += 1;
                    } else {
                        break;
                    }
                } else {
                    let ch = formula[i..].chars().next().unwrap();
                    i += ch.len_utf8();
                }
            }
            out.push_str(&formula[start..i]);
            continue;
        }

        // 2. Quoted sheet name `'...'` (may contain `[` inside external workbook prefix): copy verbatim.
        if bytes[i] == b'\'' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    i += 1;
                    if bytes.get(i) == Some(&b'\'') {
                        i += 1;
                    } else {
                        break;
                    }
                } else {
                    let ch = formula[i..].chars().next().unwrap();
                    i += ch.len_utf8();
                }
            }
            out.push_str(&formula[start..i]);
            continue;
        }

        // 3. Qualified structured reference `<TableName>[...]` OR bare table reference `SUM(Sales)`.
        let ch = formula[i..].chars().next().unwrap();
        let prev_char = formula[..i].chars().next_back();
        let prev_ok = match prev_char {
            None => true,
            Some(p) => !is_ident_char(p) && p != '!' && p != ']' && p != '.',
        };
        if prev_ok && is_ident_start(ch) {
            let ident_start = i;
            let mut j = i + ch.len_utf8();
            while j < bytes.len() {
                let c2 = formula[j..].chars().next().unwrap();
                if is_ident_char(c2) {
                    j += c2.len_utf8();
                } else {
                    break;
                }
            }
            let ident = &formula[ident_start..j];
            // There can be spaces before the brackets, unless they start another workbook.
            let next = formula.len() - formula[j..].trim_start().len();
            let end = scan_balanced_brackets(formula, next)
                .filter(|&end| next == j || !is_external_workbook_ref(formula, end));
            if let Some(end) = end {
                let bracket_part = &formula[next..end];
                seen(Some(ident_start..j), next..end);
                let old = format!("{ident}{bracket_part}");
                let new = action.map(|a| rewrite_one_sref(Some(ident), bracket_part, a));
                match new.filter(|new| *new != old) {
                    Some(new) => out.push_str(&new),
                    None => out.push_str(&formula[i..end]),
                }
                i = end;
                continue;
            }
            if bytes.get(j) != Some(&b'[') {
                // Bare table name reference (e.g. `=SUM(Sales)` or `=INDEX(Sales,1,1)`),
                // never touching function calls (`ident(`) or sheet prefixes (`ident!`).
                let next_ch = formula[j..].chars().next();
                let is_bare_ref =
                    !matches!(next_ch, Some('!' | '.')) && bytes.get(next) != Some(&b'(');
                if is_bare_ref && action.is_none() && is_table(ident) && !is_given(ident, i) {
                    out.push_str(ident);
                    out.push_str("[]");
                    i = j;
                    continue;
                }
                if let Some(action) = action.filter(|_| is_bare_ref && is_table(ident)) {
                    match action {
                        StructuredRefRewrite::RenameTable {
                            old_table,
                            new_table,
                        } if eq_case_insensitive(ident, old_table) && !is_given(ident, i) => {
                            out.push_str(new_table);
                            if is_given(new_table, i) {
                                // Only with brackets it is the table here.
                                out.push_str("[]");
                            }
                            i = j;
                            continue;
                        }
                        StructuredRefRewrite::DeleteTable { deleted_table }
                            if eq_case_insensitive(ident, deleted_table) && !is_given(ident, i) =>
                        {
                            out.push_str("#REF!");
                            i = j;
                            continue;
                        }
                        _ => {}
                    }
                }
            }
            out.push_str(ident);
            i = j;
            continue;
        }

        // 4. Unqualified structured reference: `[...]`. After a name, it belongs to something in
        //    another workbook or on a sheet, and a parameter of `LAMBDA` is no reference.
        if bytes[i] == b'[' {
            if let Some(end) = scan_balanced_brackets(formula, i) {
                let rest = &formula[end..];
                let external = external_ref_len(rest.chars());
                let more = external.map_or(0, |count| {
                    rest.chars().take(count).map(char::len_utf8).sum()
                });
                let end = end + more;
                let before = formula[..i].trim_end().chars().next_back();
                let is_kept =
                    external.is_some() || before.is_some_and(is_ident_char) || is_parameter(i);
                if !is_kept {
                    seen(None, i..end);
                }
                match action.filter(|_| !is_kept) {
                    Some(action) => out.push_str(&rewrite_one_sref(None, &formula[i..end], action)),
                    None => out.push_str(&formula[i..end]),
                }
                i = end;
                continue;
            }
        }

        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// How many characters after the brackets in `[1]Sheet1!A1`, `[Book.xlsx]Sheet1!A1` or
/// `[1]!Sales[Amount]` belong to that reference to another workbook. `None` if it is none: only
/// the name of a sheet, or of several ones, can be before the `!`.
pub(crate) fn external_ref_len(rest: impl Iterator<Item = char>) -> Option<usize> {
    let mut is_external = false;
    let mut depth = 0usize;
    let mut is_escaped = false;
    let mut count = 0;
    for ch in rest {
        if depth > 0 {
            // A part of a table over there can have any letters.
            match ch {
                _ if is_escaped => is_escaped = false,
                '\'' => is_escaped = true,
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
        } else {
            match ch {
                '+' | '-' | '*' | '/' | '^' | '&' | '=' | '<' | '>' | ',' | ';' | ')' | ' ' => {
                    break;
                }
                '[' | ']' | '(' if !is_external => break,
                '[' => depth = 1,
                '!' => is_external = true,
                _ => {}
            }
        }
        count += 1;
    }
    is_external.then_some(count)
}

pub(crate) fn is_external_workbook_ref(formula: &str, after_bracket: usize) -> bool {
    external_ref_len(formula[after_bracket..].chars()).is_some()
}

fn eq_case_insensitive(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn rewrite_one_sref(
    table_ident: Option<&str>,
    bracket_part: &str,
    action: &StructuredRefRewrite<'_>,
) -> String {
    let original = || match table_ident {
        Some(t) => format!("{t}{bracket_part}"),
        None => bracket_part.to_string(),
    };

    match action {
        StructuredRefRewrite::RenameTable {
            old_table,
            new_table,
        } => {
            if let Some(t) = table_ident {
                if eq_case_insensitive(t, old_table) {
                    return format!("{new_table}{bracket_part}");
                }
            }
            original()
        }
        StructuredRefRewrite::DeleteTable { deleted_table } => {
            if let Some(t) = table_ident {
                if eq_case_insensitive(t, deleted_table) {
                    return "#REF!".to_string();
                }
            }
            original()
        }
        StructuredRefRewrite::RenameColumn {
            table_name,
            old_col,
            new_col,
            rewrite_unqualified,
        } => {
            let matches_table = match table_ident {
                Some(t) => eq_case_insensitive(t, table_name),
                None => *rewrite_unqualified,
            };
            if !matches_table {
                return original();
            }
            let rename =
                |item: &str| eq_case_insensitive(item, old_col).then(|| (*new_col).to_owned());
            let Some(new_bracket) = rewrite_bracket_columns(bracket_part, rename) else {
                return original();
            };
            format!("{}{new_bracket}", table_ident.unwrap_or_default())
        }
        StructuredRefRewrite::RenameColumns {
            table_name,
            old,
            new,
            rewrite_unqualified,
        } => {
            let matches_table = match table_ident {
                Some(t) => eq_case_insensitive(t, table_name),
                None => *rewrite_unqualified,
            };
            if !matches_table {
                return original();
            }
            let rename = |item: &str| {
                if item.is_empty() {
                    return None;
                }
                let index = column_named(old.iter().map(String::as_str), item)?;
                let name = new.get(index)?;
                // A column that keeps its name can lose a reference that had it in another way.
                let is_same = old[index] == *name
                    && column_named(new.iter().map(String::as_str), item) == Some(index);
                (!is_same).then(|| column_text(name).into_owned())
            };
            let Some(new_bracket) = rewrite_bracket_columns(bracket_part, rename) else {
                return original();
            };
            format!("{}{new_bracket}", table_ident.unwrap_or_default())
        }
        StructuredRefRewrite::DeleteColumns {
            table,
            tables,
            columns,
            rewrite_unqualified,
        } => {
            let matches_table = match table_ident {
                Some(t) => tables.find(t) == Some(*table),
                None => *rewrite_unqualified,
            };
            if !matches_table {
                return original();
            }
            if bracket_references_column(bracket_part, columns) {
                return "#REF!".to_string();
            }
            original()
        }
    }
}

/// Checks whether a structured-reference bracket expression (`[Cost]`, `['#Data]`,
/// `[A'[B']]`, `[@Cost]`, `[[#This Row],['#Data]]`, `[[ Cost ]]`, `[[#Data],[Qty]:[Cost]]`,
/// etc.) references one of the deleted `columns`.
fn bracket_references_column(bracket_part: &str, columns: &DeletedColumns) -> bool {
    let Some(items) = parse_sref_items(bracket_part) else {
        return false;
    };
    items.iter().any(|item| match item {
        SrefItem::Column(c) => columns.has(c),
        SrefItem::Special(_) => false,
    })
}

/// Gives the columns inside `bracket_part` the names that `rename` has for them, using the
/// escape-aware tokenizer so escaped column names (`'#Data`, `A'[B']`, `Joe''s`) are never
/// confused with special selectors (`#Data`, `#This Row`) or nested bracket delimiters.
/// Returns `Some(new_bracket_part)` if anything changed, or `None` if untouched.
fn rewrite_bracket_columns(
    bracket_part: &str,
    rename: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let inner = bracket_part.strip_prefix('[')?.strip_suffix(']')?;
    if inner.is_empty() {
        return None;
    }

    // Form 1: Simple single-item form (no UNESCAPED `[` inside `inner`):
    // covers `[Cost]`, `[@Cost]`, `['#Data]`, `[@'#Data]`, `[A'[B']]`, `[@A'[B']]`, `[#Data]`.
    if !has_unescaped_open_bracket(inner) {
        let (has_at, item_raw) = match inner.strip_prefix('@') {
            Some(rest) => (true, rest),
            None => (false, inner),
        };
        if is_raw_special_item(item_raw) {
            return None;
        }
        let new_col = rename(&unescape_sref_item(item_raw))?;
        let escaped = escape_sref_item(&new_col);
        let needs_inner = column_name_needs_brackets(&new_col);
        return Some(match (has_at, needs_inner) {
            (true, true) => format!("[@[{escaped}]]"),
            (true, false) => format!("[@{escaped}]"),
            (false, true) => format!("[[{escaped}]]"),
            (false, false) => format!("[{escaped}]"),
        });
    }

    // Form 2: Compound / nested form (has at least one UNESCAPED `[`), e.g.
    // `[[#This Row],[Cost]]`, `[[#This Row],['#Data]]`, `[[ Cost ]]`, `[@[ Cost ]]`, `[[Qty]:[Cost]]`.
    let bytes = inner.as_bytes();
    let mut out = String::with_capacity(inner.len() + 8);
    let mut renamed = None;
    let mut i = 0usize;
    let mut nested_items = 0usize;
    let has_at_prefix = bytes.first() == Some(&b'@');
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            out.push('\'');
            i += 1;
            if let Some(ch) = inner[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            }
            continue;
        }
        if bytes[i] == b'[' {
            if let Some(end) = scan_balanced_brackets(inner, i) {
                nested_items += 1;
                let sub_raw = &inner[i + 1..end - 1];
                let new_col = (!is_raw_special_item(sub_raw))
                    .then(|| rename(&unescape_sref_item(sub_raw)))
                    .flatten();
                if let Some(new_col) = new_col {
                    out.push('[');
                    out.push_str(&escape_sref_item(&new_col));
                    out.push(']');
                    renamed = Some(new_col);
                } else {
                    out.push_str(&inner[i..end]);
                }
                i = end;
                continue;
            }
        }
        let ch = inner[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    let new_col = renamed?;
    // Simplify `[[Price]]` -> `[Price]` and `[@[Price]]` -> `[@Price]` when the new column
    // name no longer needs inner brackets (matching Excel's canonical form).
    if nested_items == 1 && !column_name_needs_brackets(&new_col) {
        let escaped = escape_sref_item(&new_col);
        if has_at_prefix && out == format!("@[{escaped}]") {
            return Some(format!("[@{escaped}]"));
        }
        if !has_at_prefix && out == format!("[{escaped}]") {
            return Some(format!("[{escaped}]"));
        }
    }
    Some(format!("[{out}]"))
}

/// Format a 0-based inclusive range as an Excel A1 reference (`"C3:E8"`).
pub fn format_range_a1(r1: u32, c1: u32, r2: u32, c2: u32) -> String {
    let a = format!("{}{}", col_index_to_name(c1), r1 + 1);
    let b = format!("{}{}", col_index_to_name(c2), r2 + 1);
    format!("{a}:{b}")
}

/// Shift an A1 range string (`"C4:E7"` or `"D4"`) along `axis` (`Row` or `Col`) at `at` by `delta`.
/// Returns `None` if the range is completely deleted.
pub fn shift_a1_range_str(ref_str: &str, axis: ShiftAxis, at: u32, delta: i64) -> Option<String> {
    let trimmed = ref_str.trim();
    let (a_str, b_str_opt) = match trimmed.split_once(':') {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (trimmed, None),
    };
    let (mut r1, mut c1) = parse_cell_ref(a_str)?;
    let (mut r2, mut c2) = match b_str_opt {
        Some(b) => parse_cell_ref(b)?,
        None => (r1, c1),
    };
    if r1 > r2 {
        std::mem::swap(&mut r1, &mut r2);
    }
    if c1 > c2 {
        std::mem::swap(&mut c1, &mut c2);
    }

    let (start, end, max_coord) = match axis {
        ShiftAxis::Row => (r1, r2, MAX_EXCEL_ROWS - 1),
        ShiftAxis::Col => (c1, c2, MAX_EXCEL_COLS - 1),
    };

    let (new_start, new_end) = if delta >= 0 {
        let count = delta as u32;
        if at <= start {
            (
                start.saturating_add(count).min(max_coord),
                end.saturating_add(count).min(max_coord),
            )
        } else if at <= end {
            (start, end.saturating_add(count).min(max_coord))
        } else {
            (start, end)
        }
    } else {
        let count = (-delta) as u32;
        let del_end = at.saturating_add(count.saturating_sub(1));
        if del_end < start {
            (start.saturating_sub(count), end.saturating_sub(count))
        } else if at > end {
            (start, end)
        } else if at <= start && del_end >= end {
            return None;
        } else if at <= start {
            let kept = end.saturating_sub(del_end);
            (at, at.saturating_add(kept.saturating_sub(1)))
        } else if del_end >= end {
            (start, at.saturating_sub(1))
        } else {
            (start, end.saturating_sub(count))
        }
    };

    match axis {
        ShiftAxis::Row => {
            r1 = new_start;
            r2 = new_end;
        }
        ShiftAxis::Col => {
            c1 = new_start;
            c2 = new_end;
        }
    }
    if b_str_opt.is_none() && r1 == r2 && c1 == c2 {
        Some(format!("{}{}", col_index_to_name(c1), r1 + 1))
    } else {
        Some(format_range_a1(r1, c1, r2, c2))
    }
}

/// Escape an XML attribute value (double-quoted).
pub fn escape_xml_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(' '),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

/// The same for a text whose tabs and line breaks count, such as the name of a column in a
/// formula. As they are, they would be read as spaces.
pub(crate) fn escape_xml_attr_exact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for piece in text.split_inclusive(['\t', '\n', '\r']) {
        let text = piece.trim_end_matches(['\t', '\n', '\r']);
        out.push_str(&escape_xml_attr(text));
        for ch in piece[text.len()..].chars() {
            out.push_str(&format!("&#{};", u32::from(ch)));
        }
    }
    out
}

/// Escape XML text content.
pub fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' | '\r' => out.push(ch),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

/// Replace or remove an attribute on an XML opening tag string (e.g. `<table ...>` or `<filterColumn .../>`).
/// Matches attribute by exact qualified name (or local name when `attr_name` has no prefix and
/// `match_local_only` is true). Preserves all other attributes, namespaces, and tag endings (`>` vs `/>`).
fn patch_opening_tag_attr(tag: &str, attr_name: &str, new_val: Option<&str>) -> String {
    let bytes = tag.as_bytes();
    let tag_end_len = if tag.ends_with("/>") {
        2
    } else if tag.ends_with('>') {
        1
    } else {
        return tag.to_string();
    };
    let limit = bytes.len() - tag_end_len;
    // Skip `<tagName`
    let mut i = 1usize;
    while i < limit && !bytes[i].is_ascii_whitespace() {
        let ch = tag[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }

    let mut found: Option<(usize, usize, usize, usize)> = None; // (ws_start, val_start, val_end, attr_end)
    while i < limit {
        let ws_start = i;
        while i < limit && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= limit {
            break;
        }
        let name_start = i;
        while i < limit && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            let ch = tag[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
        let name_end = i;
        while i < limit && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= limit || bytes[i] != b'=' {
            break;
        }
        i += 1; // skip '='
        while i < limit && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= limit || (bytes[i] != b'"' && bytes[i] != b'\'') {
            break;
        }
        let quote = bytes[i];
        i += 1;
        let val_start = i;
        while i < limit && bytes[i] != quote {
            let ch = tag[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
        let val_end = i;
        if i < limit {
            i += 1; // skip closing quote
        }
        let attr_end = i;
        let cur_name = &tag[name_start..name_end];
        if cur_name == attr_name {
            found = Some((ws_start, val_start, val_end, attr_end));
            break;
        }
    }

    match (found, new_val) {
        (Some((_, val_start, val_end, _)), Some(val)) => {
            let mut out = String::with_capacity(tag.len() + val.len());
            out.push_str(&tag[..val_start]);
            out.push_str(&escape_xml_attr(val));
            out.push_str(&tag[val_end..]);
            out
        }
        (Some((ws_start, _, _, attr_end)), None) => {
            let mut out = String::with_capacity(tag.len());
            out.push_str(&tag[..ws_start]);
            out.push_str(&tag[attr_end..]);
            out
        }
        (None, Some(val)) => {
            let mut out = String::with_capacity(tag.len() + attr_name.len() + val.len() + 4);
            out.push_str(&tag[..limit]);
            out.push(' ');
            out.push_str(attr_name);
            out.push_str("=\"");
            out.push_str(&escape_xml_attr(val));
            out.push('"');
            out.push_str(&tag[limit..]);
            out
        }
        (None, None) => tag.to_string(),
    }
}

/// Remove any attribute whose qualified name ends with `:uid` (e.g. `xr:uid`, `xr3:uid`).
fn strip_uid_attrs_from_opening_tag(tag: &str) -> String {
    let bytes = tag.as_bytes();
    let tag_end_len = if tag.ends_with("/>") {
        2
    } else if tag.ends_with('>') {
        1
    } else {
        return tag.to_string();
    };
    let limit = bytes.len() - tag_end_len;
    let mut i = 1usize;
    while i < limit && !bytes[i].is_ascii_whitespace() {
        let ch = tag[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    let mut removals: Vec<(usize, usize)> = Vec::new();
    while i < limit {
        let ws_start = i;
        while i < limit && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= limit {
            break;
        }
        let name_start = i;
        while i < limit && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            let ch = tag[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
        let name_end = i;
        while i < limit && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= limit || bytes[i] != b'=' {
            break;
        }
        i += 1;
        while i < limit && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= limit || (bytes[i] != b'"' && bytes[i] != b'\'') {
            break;
        }
        let quote = bytes[i];
        i += 1;
        while i < limit && bytes[i] != quote {
            let ch = tag[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
        if i < limit {
            i += 1;
        }
        let attr_end = i;
        let cur_name = &tag[name_start..name_end];
        if cur_name.ends_with(":uid") {
            removals.push((ws_start, attr_end));
        }
    }
    if removals.is_empty() {
        return tag.to_string();
    }
    let mut out = tag.to_string();
    for (s, e) in removals.into_iter().rev() {
        out.replace_range(s..e, "");
    }
    out
}

/// Find the byte end of the opening tag starting at `start` (`<...>` or `<.../>`).
fn opening_tag_end(xml: &str, start: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    if bytes.get(start) != Some(&b'<') {
        return None;
    }
    let mut i = start + 1;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
        } else {
            match b {
                b'"' | b'\'' => {
                    quote = Some(b);
                    i += 1;
                }
                b'>' => return Some(i + 1),
                _ => {
                    let ch = xml[i..].chars().next()?;
                    i += ch.len_utf8();
                }
            }
        }
    }
    None
}

/// Parse an XML snippet that may reference namespace prefixes declared on an enclosing `<table>`
/// by temporarily wrapping it in a synthetic root with those namespace declarations.
/// Returns `(wrapper_prefix_len, Document)` where `node.range().start - wrapper_prefix_len`
/// indexes directly into `snippet`!
fn parse_xml_fragment_with_ns(
    snippet: &str,
    inherited_ns: &[(String, String)],
) -> Option<(usize, String)> {
    let mut wrapped = String::with_capacity(snippet.len() + 128);
    wrapped.push_str("<_wrap xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"");
    for (prefix, uri) in inherited_ns {
        if prefix.is_empty() {
            continue;
        }
        wrapped.push_str(" xmlns:");
        wrapped.push_str(prefix);
        wrapped.push_str("=\"");
        wrapped.push_str(&escape_xml_attr(uri));
        wrapped.push('"');
    }
    wrapped.push('>');
    let prefix_len = wrapped.len();
    wrapped.push_str(snippet);
    wrapped.push_str("</_wrap>");
    Some((prefix_len, wrapped))
}

#[cfg(test)]
thread_local! {
    /// How often a test had the XML of a filter read and written again.
    pub(crate) static REMAPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Remap `<autoFilter>` XML: updates its `ref` attribute, remaps `<filterColumn colId="..."/>`
/// on column insert/delete (removing filters on deleted columns), and shifts any nested
/// `<sortState>` element. Preserves namespaces, prefixes (`x:filterColumn`), `xr:uid`, etc.
pub fn remap_autofilter_xml(
    af: &mut TableAutoFilter,
    col_op: Option<FilterColOp>,
    row_shift: Option<(u32, i64)>,
) {
    #[cfg(test)]
    REMAPS.with(|count| count.set(count.get() + 1));
    let new_ref = format_range_a1(
        af.range.start_row,
        af.range.start_col,
        af.range.end_row,
        af.range.end_col,
    );
    let Some(raw) = af.raw_element_xml.clone() else {
        return;
    };
    let Some((prefix_len, wrapped)) = parse_xml_fragment_with_ns(&raw, &af.inherited_namespaces)
    else {
        return;
    };
    let Ok(doc) = roxmltree::Document::parse(&wrapped) else {
        return;
    };
    let Some(af_node) = doc
        .root_element()
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "autoFilter")
    else {
        return;
    };

    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let af_start = af_node.range().start.saturating_sub(prefix_len);
    if let Some(af_open_end) = opening_tag_end(&raw, af_start) {
        let open_tag = &raw[af_start..af_open_end];
        let patched_open = patch_opening_tag_attr(open_tag, "ref", Some(&new_ref));
        if patched_open != open_tag {
            edits.push((af_start, af_open_end, patched_open));
        }
    }

    let mut removed_all_children = false;
    let mut total_children = 0usize;
    let mut removed_children = 0usize;

    for child in af_node.children().filter(|n| n.is_element()) {
        total_children += 1;
        let c_start = child.range().start.saturating_sub(prefix_len);
        let c_end = child.range().end.saturating_sub(prefix_len);
        match child.tag_name().name() {
            "filterColumn" => {
                if let (Some(op), Some(col_id)) = (
                    col_op,
                    child.attribute("colId").and_then(|v| v.parse::<u32>().ok()),
                ) {
                    match op {
                        FilterColOp::Insert { rel_col, count } => {
                            if col_id >= rel_col {
                                if let Some(open_end) = opening_tag_end(&raw, c_start) {
                                    let open_tag = &raw[c_start..open_end];
                                    let next_id = col_id.saturating_add(count).to_string();
                                    let patched =
                                        patch_opening_tag_attr(open_tag, "colId", Some(&next_id));
                                    edits.push((c_start, open_end, patched));
                                }
                            }
                        }
                        FilterColOp::Delete { rel_start, rel_end } => {
                            if col_id >= rel_start && col_id <= rel_end {
                                edits.push((c_start, c_end, String::new()));
                                removed_children += 1;
                            } else if col_id > rel_end {
                                let del_count = rel_end - rel_start + 1;
                                if let Some(open_end) = opening_tag_end(&raw, c_start) {
                                    let open_tag = &raw[c_start..open_end];
                                    let next_id = col_id.saturating_sub(del_count).to_string();
                                    let patched =
                                        patch_opening_tag_attr(open_tag, "colId", Some(&next_id));
                                    edits.push((c_start, open_end, patched));
                                }
                            }
                        }
                    }
                }
            }
            "sortState" => {
                let mut sort_xml = Some(raw[c_start..c_end].to_string());
                if let Some((at, delta)) = row_shift {
                    sort_xml = sort_xml.and_then(|s| {
                        shift_sort_state_xml(
                            &s,
                            &af.inherited_namespaces,
                            ShiftAxis::Row,
                            at,
                            delta,
                        )
                    });
                }
                if let Some(op) = col_op {
                    // Caller shifts table-absolute column indices via `shift_sort_state_xml`
                    // when `col_op` happens; nested sortState handled via `remap_autofilter_sort`.
                    let _ = op;
                }
                match sort_xml {
                    Some(s) if s != raw[c_start..c_end] => edits.push((c_start, c_end, s)),
                    None => {
                        edits.push((c_start, c_end, String::new()));
                        removed_children += 1;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    if total_children > 0 && removed_children == total_children {
        removed_all_children = true;
    }

    edits.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut updated = raw;
    for (s, e, rep) in edits {
        updated.replace_range(s..e, &rep);
    }

    // If all children were removed, normalize `<autoFilter ...></autoFilter>` -> `<autoFilter .../>`
    // and clear `raw_inner_xml`.
    if removed_all_children {
        if let Some(open_end) = opening_tag_end(&updated, 0) {
            if !updated[..open_end].ends_with("/>") {
                let mut self_closing = updated[..open_end - 1].to_string();
                self_closing.push_str("/>");
                updated = self_closing;
            }
        }
        af.raw_inner_xml = None;
    } else if let Some(open_end) = opening_tag_end(&updated, 0) {
        if !updated[..open_end].ends_with("/>") {
            if let Some(close_pos) = updated.rfind("</") {
                let inner = updated[open_end..close_pos].trim();
                af.raw_inner_xml = (!inner.is_empty()).then(|| inner.to_string());
            }
        } else {
            af.raw_inner_xml = None;
        }
    }
    af.raw_element_xml = Some(updated);
}

/// Shift `<sortState ref="...">` and every child `<sortCondition ref="...">` for a row or column
/// insertion/deletion (using 0-based worksheet coordinates `at` and `delta`).
/// Returns `None` if all sort conditions or the sort range were deleted (matching Excel).
pub fn shift_sort_state_xml(
    raw_sort_xml: &str,
    inherited_ns: &[(String, String)],
    axis: ShiftAxis,
    at: u32,
    delta: i64,
) -> Option<String> {
    let (prefix_len, wrapped) = parse_xml_fragment_with_ns(raw_sort_xml, inherited_ns)?;
    let doc = roxmltree::Document::parse(&wrapped).ok()?;
    let sort_node = doc
        .root_element()
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "sortState")?;

    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let s_start = sort_node.range().start.saturating_sub(prefix_len);
    if let Some(ref_val) = sort_node.attribute("ref") {
        let new_ref = shift_a1_range_str(ref_val, axis, at, delta)?;
        if let Some(open_end) = opening_tag_end(raw_sort_xml, s_start) {
            let open_tag = &raw_sort_xml[s_start..open_end];
            let patched = patch_opening_tag_attr(open_tag, "ref", Some(&new_ref));
            if patched != open_tag {
                edits.push((s_start, open_end, patched));
            }
        }
    }

    let mut total_conds = 0usize;
    let mut removed_conds = 0usize;
    for child in sort_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "sortCondition")
    {
        total_conds += 1;
        let c_start = child.range().start.saturating_sub(prefix_len);
        let c_end = child.range().end.saturating_sub(prefix_len);
        if let Some(ref_val) = child.attribute("ref") {
            match shift_a1_range_str(ref_val, axis, at, delta) {
                Some(new_ref) => {
                    if let Some(open_end) = opening_tag_end(raw_sort_xml, c_start) {
                        let open_tag = &raw_sort_xml[c_start..open_end];
                        let patched = patch_opening_tag_attr(open_tag, "ref", Some(&new_ref));
                        if patched != open_tag {
                            edits.push((c_start, open_end, patched));
                        }
                    }
                }
                None => {
                    edits.push((c_start, c_end, String::new()));
                    removed_conds += 1;
                }
            }
        }
    }

    if total_conds > 0 && removed_conds == total_conds {
        return None;
    }

    edits.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut updated = raw_sort_xml.to_string();
    for (s, e, rep) in edits {
        updated.replace_range(s..e, &rep);
    }
    Some(updated)
}

/// Shift any nested `<sortState>` inside an `<autoFilter>` element along `axis`.
pub fn shift_autofilter_nested_sort(
    af: &mut TableAutoFilter,
    axis: ShiftAxis,
    at: u32,
    delta: i64,
) {
    let Some(raw) = af.raw_element_xml.clone() else {
        return;
    };
    let Some((prefix_len, wrapped)) = parse_xml_fragment_with_ns(&raw, &af.inherited_namespaces)
    else {
        return;
    };
    let Ok(doc) = roxmltree::Document::parse(&wrapped) else {
        return;
    };
    let Some(af_node) = doc
        .root_element()
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "autoFilter")
    else {
        return;
    };
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for child in af_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "sortState")
    {
        let c_start = child.range().start.saturating_sub(prefix_len);
        let c_end = child.range().end.saturating_sub(prefix_len);
        let orig = &raw[c_start..c_end];
        match shift_sort_state_xml(orig, &af.inherited_namespaces, axis, at, delta) {
            Some(s) if s != orig => edits.push((c_start, c_end, s)),
            None => edits.push((c_start, c_end, String::new())),
            _ => {}
        }
    }
    if edits.is_empty() {
        return;
    }
    edits.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut updated = raw;
    for (s, e, rep) in edits {
        updated.replace_range(s..e, &rep);
    }
    if let Some(open_end) = opening_tag_end(&updated, 0) {
        if !updated[..open_end].ends_with("/>") {
            if let Some(close_pos) = updated.rfind("</") {
                let inner = updated[open_end..close_pos].trim();
                af.raw_inner_xml = (!inner.is_empty()).then(|| inner.to_string());
            }
        }
    }
    af.raw_element_xml = Some(updated);
}

fn render_table_column_xml(
    col: &TableColumn,
    valid_dxf_count: usize,
    elem_prefix: &str,
    own: &OwnFunctions,
) -> String {
    let mut out = format!(
        "<{elem_prefix}tableColumn id=\"{}\" name=\"{}\"",
        col.id,
        escape_xml_attr(&col.name)
    );
    if let Some(ref lbl) = col.totals_row_label {
        out.push_str(" totalsRowLabel=\"");
        out.push_str(&escape_xml_attr(lbl));
        out.push('"');
    }
    if let Some(ref func) = col.totals_row_function {
        out.push_str(" totalsRowFunction=\"");
        out.push_str(&escape_xml_attr(func));
        out.push('"');
    }
    for (attr, val) in [
        ("headerRowDxfId", col.header_row_dxf_id),
        ("dataDxfId", col.data_dxf_id),
        ("totalsRowDxfId", col.totals_row_dxf_id),
    ] {
        if let Some(id) = val.filter(|&id| id < valid_dxf_count) {
            out.push_str(&format!(" {attr}=\"{id}\""));
        }
    }
    if col.calculated_column_formula.is_none() && col.totals_row_formula.is_none() {
        out.push_str("/>");
    } else {
        out.push('>');
        if let Some(ref f) = col.calculated_column_formula {
            out.push_str(&format!("<{elem_prefix}calculatedColumnFormula>"));
            out.push_str(&escape_xml_text(&to_file(f, own)));
            out.push_str(&format!("</{elem_prefix}calculatedColumnFormula>"));
        }
        if let Some(ref f) = col.totals_row_formula {
            out.push_str(&format!("<{elem_prefix}totalsRowFormula>"));
            out.push_str(&escape_xml_text(&to_file(f, own)));
            out.push_str(&format!("</{elem_prefix}totalsRowFormula>"));
        }
        out.push_str(&format!("</{elem_prefix}tableColumn>"));
    }
    out
}

fn patch_existing_table_column(
    orig_xml: &str,
    inherited_ns: &[(String, String)],
    col: &TableColumn,
    valid_dxf_count: usize,
    strip_uids: bool,
    elem_prefix: &str,
    own: &OwnFunctions,
) -> String {
    let Some((prefix_len, wrapped)) = parse_xml_fragment_with_ns(orig_xml, inherited_ns) else {
        return render_table_column_xml(col, valid_dxf_count, elem_prefix, own);
    };
    let Ok(doc) = roxmltree::Document::parse(&wrapped) else {
        return render_table_column_xml(col, valid_dxf_count, elem_prefix, own);
    };
    let Some(node) = doc
        .root_element()
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "tableColumn")
    else {
        return render_table_column_xml(col, valid_dxf_count, elem_prefix, own);
    };
    let Some(open_end) = opening_tag_end(orig_xml, 0) else {
        return render_table_column_xml(col, valid_dxf_count, elem_prefix, own);
    };
    let orig_open = &orig_xml[..open_end];
    let mut open = orig_open.to_string();
    if strip_uids {
        open = strip_uid_attrs_from_opening_tag(&open);
    }
    let id_str = col.id.to_string();
    open = patch_opening_tag_attr(&open, "id", Some(&id_str));
    open = patch_opening_tag_attr(&open, "name", Some(&col.name));
    open = patch_opening_tag_attr(&open, "totalsRowLabel", col.totals_row_label.as_deref());
    open = patch_opening_tag_attr(
        &open,
        "totalsRowFunction",
        col.totals_row_function.as_deref(),
    );
    for (attr, val) in [
        ("headerRowDxfId", col.header_row_dxf_id),
        ("dataDxfId", col.data_dxf_id),
        ("totalsRowDxfId", col.totals_row_dxf_id),
    ] {
        let valid = val
            .filter(|&id| id < valid_dxf_count)
            .map(|id| id.to_string());
        open = patch_opening_tag_attr(&open, attr, valid.as_deref());
    }

    let was_self_closing = orig_open.ends_with("/>");
    if was_self_closing {
        if col.calculated_column_formula.is_none() && col.totals_row_formula.is_none() {
            return open;
        }
        // Convert `<tableColumn .../>` to `<tableColumn ...>...</tableColumn>`
        let mut out = open.strip_suffix("/>").unwrap_or(&open).to_string();
        out.push('>');
        if let Some(ref f) = col.calculated_column_formula {
            out.push_str(&format!("<{elem_prefix}calculatedColumnFormula>"));
            out.push_str(&escape_xml_text(&to_file(f, own)));
            out.push_str(&format!("</{elem_prefix}calculatedColumnFormula>"));
        }
        if let Some(ref f) = col.totals_row_formula {
            out.push_str(&format!("<{elem_prefix}totalsRowFormula>"));
            out.push_str(&escape_xml_text(&to_file(f, own)));
            out.push_str(&format!("</{elem_prefix}totalsRowFormula>"));
        }
        out.push_str(&format!("</{elem_prefix}tableColumn>"));
        return out;
    }

    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    if open != orig_open {
        edits.push((0, open_end, open));
    }
    let mut saw_calc = false;
    let mut saw_tot = false;
    for child in node.children().filter(|n| n.is_element()) {
        let c_start = child.range().start.saturating_sub(prefix_len);
        let c_end = child.range().end.saturating_sub(prefix_len);
        match child.tag_name().name() {
            "calculatedColumnFormula" => {
                saw_calc = true;
                let replacement = match col.calculated_column_formula.as_deref() {
                    Some(f) => {
                        let c_open_end = opening_tag_end(orig_xml, c_start).unwrap_or(c_end);
                        let c_open = &orig_xml[c_start..c_open_end];
                        let close_tag = orig_xml[c_start..c_end]
                            .rfind("</")
                            .map(|rel| &orig_xml[c_start + rel..c_end])
                            .unwrap_or("</calculatedColumnFormula>");
                        if c_open.ends_with("/>") {
                            format!(
                                "<{elem_prefix}calculatedColumnFormula>{}</{elem_prefix}calculatedColumnFormula>",
                                escape_xml_text(&to_file(f, own))
                            )
                        } else {
                            format!("{c_open}{}{close_tag}", escape_xml_text(&to_file(f, own)))
                        }
                    }
                    None => String::new(),
                };
                if replacement != orig_xml[c_start..c_end] {
                    edits.push((c_start, c_end, replacement));
                }
            }
            "totalsRowFormula" => {
                saw_tot = true;
                let replacement = match col.totals_row_formula.as_deref() {
                    Some(f) => {
                        let c_open_end = opening_tag_end(orig_xml, c_start).unwrap_or(c_end);
                        let c_open = &orig_xml[c_start..c_open_end];
                        let close_tag = orig_xml[c_start..c_end]
                            .rfind("</")
                            .map(|rel| &orig_xml[c_start + rel..c_end])
                            .unwrap_or("</totalsRowFormula>");
                        if c_open.ends_with("/>") {
                            format!(
                                "<{elem_prefix}totalsRowFormula>{}</{elem_prefix}totalsRowFormula>",
                                escape_xml_text(&to_file(f, own))
                            )
                        } else {
                            format!("{c_open}{}{close_tag}", escape_xml_text(&to_file(f, own)))
                        }
                    }
                    None => String::new(),
                };
                if replacement != orig_xml[c_start..c_end] {
                    edits.push((c_start, c_end, replacement));
                }
            }
            _ => {}
        }
    }
    let close_pos = orig_xml.rfind("</").unwrap_or(orig_xml.len());
    let mut tail_insert = String::new();
    if !saw_calc {
        if let Some(ref f) = col.calculated_column_formula {
            tail_insert.push_str(&format!("<{elem_prefix}calculatedColumnFormula>"));
            tail_insert.push_str(&escape_xml_text(&to_file(f, own)));
            tail_insert.push_str(&format!("</{elem_prefix}calculatedColumnFormula>"));
        }
    }
    if !saw_tot {
        if let Some(ref f) = col.totals_row_formula {
            tail_insert.push_str(&format!("<{elem_prefix}totalsRowFormula>"));
            tail_insert.push_str(&escape_xml_text(&to_file(f, own)));
            tail_insert.push_str(&format!("</{elem_prefix}totalsRowFormula>"));
        }
    }
    if !tail_insert.is_empty() {
        edits.push((close_pos, close_pos, tail_insert));
    }

    edits.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut updated = orig_xml.to_string();
    for (s, e, rep) in edits {
        updated.replace_range(s..e, &rep);
    }
    updated
}

fn extract_tag_prefix(open_tag: &str) -> String {
    let inner = open_tag.strip_prefix('<').unwrap_or(open_tag);
    let qname = inner
        .split(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
        .next()
        .unwrap_or("");
    match qname.split_once(':') {
        Some((p, _)) if !p.is_empty() => format!("{p}:"),
        _ => String::new(),
    }
}

/// Surgically patch a preserved `xl/tables/table*.xml` document in place to reflect changes
/// in `tbl` (id, name, display_name, range, header/total flags, autofilter, sortState,
/// tableColumns, tableStyleInfo, and valid dxfIds), preserving ALL untouched attributes,
/// namespaces (`xmlns:xr`, `xmlns:x`, etc.), revision IDs, `<extLst>`, and unknown elements!
#[allow(clippy::too_many_arguments)]
pub fn patch_table_xml(
    raw_xml: &str,
    tbl: &Table,
    id: u32,
    name: &str,
    display_name: &str,
    cols: &[TableColumn],
    valid_dxf_count: usize,
    strip_uids: bool,
    own: &OwnFunctions,
) -> Option<String> {
    let xml = raw_xml.strip_prefix('\u{feff}').unwrap_or(raw_xml);
    let doc = roxmltree::Document::parse(xml).ok()?;
    let root = doc.root_element();
    if root.tag_name().name() != "table" {
        return None;
    }
    let root_start = root.range().start;
    let root_open_end = opening_tag_end(xml, root_start)?;
    let orig_root_open = &xml[root_start..root_open_end];
    if orig_root_open.ends_with("/>") {
        return None;
    }

    let elem_prefix = extract_tag_prefix(orig_root_open);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();

    // 1. Patch root `<table>` attributes (preserving namespaces, xr:uid unless strip_uids, etc.).
    let mut root_open = orig_root_open.to_string();
    if strip_uids {
        root_open = strip_uid_attrs_from_opening_tag(&root_open);
    }
    let id_str = id.to_string();
    let ref_str = format_range_a1(
        tbl.range.start_row,
        tbl.range.start_col,
        tbl.range.end_row,
        tbl.range.end_col,
    );
    root_open = patch_opening_tag_attr(&root_open, "id", Some(&id_str));
    root_open = patch_opening_tag_attr(&root_open, "name", Some(name));
    root_open = patch_opening_tag_attr(&root_open, "displayName", Some(display_name));
    root_open = patch_opening_tag_attr(&root_open, "ref", Some(&ref_str));

    // headerRowCount: omit when 1 unless already explicitly present as "1"; set "0" when !header_row.
    if !tbl.header_row {
        root_open = patch_opening_tag_attr(&root_open, "headerRowCount", Some("0"));
    } else if root.attribute("headerRowCount").is_some() {
        root_open = patch_opening_tag_attr(&root_open, "headerRowCount", Some("1"));
    }
    let original_totals = root
        .attribute("totalsRowCount")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(0);
    if (original_totals > 0) != tbl.total_row {
        root_open =
            patch_opening_tag_attr(&root_open, "totalsRowCount", tbl.total_row.then_some("1"));
    }
    let original_shown = root
        .attribute("totalsRowShown")
        .is_none_or(|v| v != "0" && !v.eq_ignore_ascii_case("false"));
    if original_shown != tbl.totals_row_shown {
        root_open = patch_opening_tag_attr(
            &root_open,
            "totalsRowShown",
            Some(if tbl.totals_row_shown { "1" } else { "0" }),
        );
    }
    for (attr, val) in [
        ("headerRowDxfId", tbl.header_row_dxf_id),
        ("dataDxfId", tbl.data_dxf_id),
        ("totalsRowDxfId", tbl.totals_row_dxf_id),
        ("tableBorderDxfId", tbl.table_border_dxf_id),
        ("headerRowBorderDxfId", tbl.header_row_border_dxf_id),
        ("totalsRowBorderDxfId", tbl.totals_row_border_dxf_id),
    ] {
        let valid = val.filter(|&v| v < valid_dxf_count).map(|v| v.to_string());
        root_open = patch_opening_tag_attr(&root_open, attr, valid.as_deref());
    }
    if root_open != orig_root_open {
        edits.push((root_start, root_open_end, root_open));
    }

    // 2. Patch `<autoFilter>`
    let af_node = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "autoFilter");
    let rendered_af = tbl.autofilter.as_ref().map(|af| {
        let s = if let Some(ref raw_el) = af.raw_element_xml {
            raw_el.clone()
        } else {
            let af_ref = format_range_a1(
                af.range.start_row,
                af.range.start_col,
                af.range.end_row,
                af.range.end_col,
            );
            match af.raw_inner_xml.as_deref() {
                Some(inner) if !inner.is_empty() => {
                    format!("<{elem_prefix}autoFilter ref=\"{af_ref}\">{inner}</{elem_prefix}autoFilter>")
                }
                _ => format!("<{elem_prefix}autoFilter ref=\"{af_ref}\"/>"),
            }
        };
        if strip_uids {
            if let Some(open_end) = opening_tag_end(&s, 0) {
                let mut patched = strip_uid_attrs_from_opening_tag(&s[..open_end]);
                patched.push_str(&s[open_end..]);
                return patched;
            }
        }
        s
    });
    match (af_node, rendered_af) {
        (Some(node), Some(rep)) => {
            if rep != xml[node.range()] {
                edits.push((node.range().start, node.range().end, rep));
            }
        }
        (Some(node), None) => {
            edits.push((node.range().start, node.range().end, String::new()));
        }
        (None, Some(rep)) => {
            edits.push((root_open_end, root_open_end, rep));
        }
        (None, None) => {}
    }

    // 3. Patch `<sortState>` sibling
    let sort_node = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "sortState");
    match (sort_node, tbl.sort_state_xml.as_deref()) {
        (Some(node), Some(rep)) => {
            if rep != &xml[node.range()] {
                edits.push((node.range().start, node.range().end, rep.to_string()));
            }
        }
        (Some(node), None) => {
            edits.push((node.range().start, node.range().end, String::new()));
        }
        (None, Some(rep)) => {
            let insert_at = af_node.map_or(root_open_end, |n| n.range().end);
            edits.push((insert_at, insert_at, rep.to_string()));
        }
        (None, None) => {}
    }

    // 4. Patch `<tableColumns>` in place: NEVER rebuild the `<tableColumns ...>` container
    //    opening tag (so scoped namespace declarations like `xmlns:xr3` on `<tableColumns>`
    //    survive!), and pass `cols_node.namespaces()` (which merges root + `<tableColumns>`
    //    namespaces) when patching individual `<tableColumn>` elements.
    let cols_node = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "tableColumns")?;
    let cols_ns: Vec<(String, String)> = cols_node
        .namespaces()
        .filter_map(|ns| Some((ns.name()?.to_string(), ns.uri().to_string())))
        .collect();
    let cols_start = cols_node.range().start;
    let cols_end = cols_node.range().end;
    let cols_open_end = opening_tag_end(xml, cols_start)?;
    let orig_cols_open = &xml[cols_start..cols_open_end];
    let orig_col_nodes: Vec<roxmltree::Node<'_, '_>> = cols_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "tableColumn")
        .collect();

    let same_col_sequence = orig_col_nodes.len() == cols.len()
        && orig_col_nodes
            .iter()
            .zip(cols.iter())
            .all(|(n, c)| n.attribute("id").and_then(|v| v.parse::<u32>().ok()) == Some(c.id));

    if same_col_sequence && !orig_cols_open.ends_with("/>") {
        // Patch ONLY the `count` attribute (if wrong) and each modified `<tableColumn>` in place!
        let count_str = cols.len().to_string();
        let patched_cols_open = patch_opening_tag_attr(orig_cols_open, "count", Some(&count_str));
        if patched_cols_open != orig_cols_open {
            edits.push((cols_start, cols_open_end, patched_cols_open));
        }
        for (orig_node, col) in orig_col_nodes.iter().zip(cols.iter()) {
            let orig_col_xml = &xml[orig_node.range()];
            let patched_col = patch_existing_table_column(
                orig_col_xml,
                &cols_ns,
                col,
                valid_dxf_count,
                strip_uids,
                &elem_prefix,
                own,
            );
            if patched_col != orig_col_xml {
                edits.push((orig_node.range().start, orig_node.range().end, patched_col));
            }
        }
    } else {
        // Column list grew, shrank, or reordered: preserve `<tableColumns ...>` opening tag
        // (and all its attributes/namespaces such as `xmlns:xr3`) and its closing tag.
        let mut orig_col_by_id: std::collections::HashMap<u32, &str> =
            std::collections::HashMap::new();
        for ch in &orig_col_nodes {
            if let Some(cid) = ch.attribute("id").and_then(|v| v.parse::<u32>().ok()) {
                orig_col_by_id.insert(cid, &xml[ch.range()]);
            }
        }
        let count_str = cols.len().to_string();
        let mut cols_open = patch_opening_tag_attr(orig_cols_open, "count", Some(&count_str));
        if let Some(stripped) = cols_open.strip_suffix("/>") {
            cols_open = format!("{stripped}>");
        }
        let cols_close = xml[cols_start..cols_end]
            .rfind("</")
            .map(|rel| &xml[cols_start + rel..cols_end])
            .unwrap_or("</tableColumns>");
        let mut new_cols_xml = String::with_capacity(xml[cols_node.range()].len() + 64);
        new_cols_xml.push_str(&cols_open);
        for col in cols {
            if let Some(&orig_col_xml) = orig_col_by_id.get(&col.id) {
                new_cols_xml.push_str(&patch_existing_table_column(
                    orig_col_xml,
                    &cols_ns,
                    col,
                    valid_dxf_count,
                    strip_uids,
                    &elem_prefix,
                    own,
                ));
            } else {
                new_cols_xml.push_str(&render_table_column_xml(
                    col,
                    valid_dxf_count,
                    &elem_prefix,
                    own,
                ));
            }
        }
        new_cols_xml.push_str(cols_close);
        if new_cols_xml != xml[cols_node.range()] {
            edits.push((cols_start, cols_end, new_cols_xml));
        }
    }

    // 5. Patch `<tableStyleInfo>`
    let style_node = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "tableStyleInfo");
    let empty_style_tag = format!("<{elem_prefix}tableStyleInfo/>");
    let build_style_tag = |orig_tag: Option<&str>| -> String {
        let mut tag = orig_tag.unwrap_or(empty_style_tag.as_str()).to_string();
        if style_node.and_then(|node| node.attribute("name")) != tbl.style_id.as_deref() {
            tag = patch_opening_tag_attr(&tag, "name", tbl.style_id.as_deref());
        }
        for (attr, enabled) in [
            ("showFirstColumn", tbl.first_column),
            ("showLastColumn", tbl.last_column),
            ("showRowStripes", tbl.banded_rows),
            ("showColumnStripes", tbl.banded_columns),
        ] {
            let original = style_node
                .and_then(|node| node.attribute(attr))
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            if original != enabled {
                tag = patch_opening_tag_attr(&tag, attr, Some(if enabled { "1" } else { "0" }));
            }
        }
        tag
    };
    if let Some(node) = style_node {
        let orig = &xml[node.range().start..opening_tag_end(xml, node.range().start)?];
        let patched = build_style_tag(Some(orig));
        if patched != orig {
            edits.push((node.range().start, node.range().start + orig.len(), patched));
        }
    } else if tbl.style_id.is_some()
        || tbl.first_column
        || tbl.last_column
        || tbl.banded_rows
        || tbl.banded_columns
    {
        let insert_at = cols_node.range().end;
        edits.push((insert_at, insert_at, build_style_tag(None)));
    }

    edits.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut updated = xml.to_string();
    for (s, e, rep) in edits {
        updated.replace_range(s..e, &rep);
    }
    Some(updated)
}

/// Checks whether `raw_xml` contains any `*DxfId` attribute whose value is `>= valid_dxf_count`
/// (which real Excel rejects on open).
pub fn raw_table_has_invalid_dxf_id(raw_xml: &str, valid_dxf_count: usize) -> bool {
    let xml = raw_xml.strip_prefix('\u{feff}').unwrap_or(raw_xml);
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return false;
    };
    let check_attr = |node: roxmltree::Node<'_, '_>, attr: &str| -> bool {
        node.attribute(attr)
            .and_then(|v| v.parse::<usize>().ok())
            .is_some_and(|id| id >= valid_dxf_count)
    };
    let root = doc.root_element();
    for attr in [
        "headerRowDxfId",
        "dataDxfId",
        "totalsRowDxfId",
        "tableBorderDxfId",
        "headerRowBorderDxfId",
        "totalsRowBorderDxfId",
    ] {
        if check_attr(root, attr) {
            return true;
        }
    }
    if let Some(cols) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "tableColumns")
    {
        for col in cols
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "tableColumn")
        {
            for attr in ["headerRowDxfId", "dataDxfId", "totalsRowDxfId"] {
                if check_attr(col, attr) {
                    return true;
                }
            }
        }
    }
    false
}

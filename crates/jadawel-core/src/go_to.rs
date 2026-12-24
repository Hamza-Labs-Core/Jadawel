// SPDX-License-Identifier: MPL-2.0
//! Where the text of the name box leads: cells, a name, a table or a sheet.
use crate::model::{
    col_name_to_index, parse_cell_ref, MergedRange, Workbook, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};

/// A sheet, and the cells on it unless only the sheet was named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub sheet: usize,
    pub cells: Option<MergedRange>,
}

/// Why there is nowhere to go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoPlace {
    /// Nothing here has this address or name.
    Unknown,
    /// The name stands for a value or a formula.
    NotCells,
    /// It is on a hidden sheet.
    Hidden,
}

/// Find what was typed: `AZ4000`, `B2:C5`, `B:C`, `2:5`, `Data!B2`, a name, a table or a sheet.
/// `sheet` is the one that is shown. Capitals make no difference, and Arabic digits work too.
pub fn find_place(wb: &Workbook, sheet: usize, typed: &str) -> Result<Place, NoPlace> {
    let text = plain(typed);
    let text = text.trim();
    let text = text.strip_prefix('=').unwrap_or(text).trim_start();
    let place = in_book(wb, sheet, text)?;
    let is_shown = |sheet: &crate::model::Sheet| sheet.is_visible();
    match wb.sheets.get(place.sheet).is_some_and(is_shown) {
        true => Ok(place),
        false => Err(NoPlace::Hidden),
    }
}

/// The names that lead to cells, tables and sheets that can be shown, without repeats.
pub fn named_places(wb: &Workbook, sheet: usize) -> Vec<String> {
    let local = wb.sheets.get(sheet).map(|sheet| sheet.local_names().keys());
    let mut names: Vec<&String> = wb.defined_names.keys().collect();
    names.extend(local.into_iter().flatten());
    let tables = wb.sheets.iter().flat_map(|sheet| &sheet.tables);
    names.extend(tables.map(|table| &table.display_name));
    names.retain(|name| !name.starts_with("_xl") && find_place(wb, sheet, name).is_ok());
    names.sort_by_cached_key(|name| name.to_lowercase());
    names.dedup_by_key(|name| name.to_lowercase());
    let mut names: Vec<String> = names.into_iter().cloned().collect();
    for (index, other) in wb.sheets.iter().enumerate() {
        let whole = Place {
            sheet: index,
            cells: None,
        };
        if !other.is_visible() {
            continue;
        }
        // The name of a sheet may be that of a cell too, such as Q1.
        names.push(match find_place(wb, sheet, &other.name) == Ok(whole) {
            true => other.name.clone(),
            false => format!("'{}'!", other.name.replace('\'', "''")),
        });
    }
    names
}

/// Western digits, and no marks of direction, which come along when text is copied.
fn plain(typed: &str) -> String {
    let digit = |c: char| match c {
        '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
        '۰'..='۹' => char::from(b'0' + (c as u32 - '۰' as u32) as u8),
        _ => c,
    };
    let is_mark = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    typed.chars().filter(|&c| !is_mark(c)).map(digit).collect()
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn sheet_named(wb: &Workbook, name: &str) -> Option<usize> {
    // The digits of its name may be Arabic.
    let is_it = |sheet: &crate::model::Sheet| same(plain(&sheet.name).trim(), name.trim());
    wb.sheets.iter().position(is_it)
}

fn in_book(wb: &Workbook, sheet: usize, text: &str) -> Result<Place, NoPlace> {
    if let Some((name, rest)) = qualified(text) {
        let sheet = sheet_named(wb, &name).ok_or(NoPlace::Unknown)?;
        if rest.trim().is_empty() {
            return Ok(Place { sheet, cells: None });
        }
        return on_sheet(wb, sheet, rest.trim());
    }
    match on_sheet(wb, sheet, text) {
        Err(NoPlace::Unknown) => {
            let sheet = sheet_named(wb, text).ok_or(NoPlace::Unknown)?;
            Ok(Place { sheet, cells: None })
        }
        found => found,
    }
}

fn on_sheet(wb: &Workbook, sheet: usize, text: &str) -> Result<Place, NoPlace> {
    if let Some(cells) = cells(text) {
        let cells = Some(cells);
        return Ok(Place { sheet, cells });
    }
    let local = wb.sheets.get(sheet).map(|sheet| sheet.local_names());
    let local = local.into_iter().flatten();
    let known = |(name, _): &(&String, &String)| same(&plain(name), text);
    let found = local.map(|name| (sheet, name)).find(|(_, n)| known(n));
    let found = found.or_else(|| {
        let mut names = wb.defined_names.iter();
        names.find(known).map(|name| (0, name))
    });
    if let Some((owner, (_, value))) = found {
        let value = value.trim();
        let value = value.strip_prefix('=').unwrap_or(value);
        let (sheet, rest) = match qualified(value) {
            Some((name, rest)) => (sheet_named(wb, &plain(&name)), rest),
            None => (Some(owner), value),
        };
        let place = sheet.zip(cells(rest.trim()));
        return place
            .map(|(sheet, cells)| Place {
                sheet,
                cells: Some(cells),
            })
            .ok_or(NoPlace::NotCells);
    }
    for (sheet, on) in wb.sheets.iter().enumerate() {
        let table = on.tables.iter().find(|table| {
            let name = plain(&table.display_name);
            same(&name, text)
        });
        if let Some(table) = table {
            let cells = Some(table.range);
            return Ok(Place { sheet, cells });
        }
    }
    Err(NoPlace::Unknown)
}

/// The name of the sheet before the `!`, and what follows it.
fn qualified(text: &str) -> Option<(String, &str)> {
    if let Some(quoted) = text.strip_prefix('\'') {
        let mut name = String::new();
        let mut chars = quoted.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            if c != '\'' {
                name.push(c);
            } else if chars.next_if(|next| next.1 == '\'').is_some() {
                name.push('\'');
            } else {
                return quoted[at + 1..].strip_prefix('!').map(|rest| (name, rest));
            }
        }
        return None;
    }
    let (name, rest) = text.rsplit_once('!')?;
    Some((name.to_owned(), rest))
}

/// `B2`, `B2:C5`, `B:C` or `2:5`, with or without `$`.
fn cells(text: &str) -> Option<MergedRange> {
    let Some((from, to)) = text.split_once(':') else {
        let (row, col) = parse_cell_ref(text)?;
        return Some(MergedRange::clamped(row, col, row, col));
    };
    let (from, to) = (from.trim(), to.trim());
    let bare = |text: &str| text.strip_prefix('$').unwrap_or(text).to_owned();
    if let Some(((r1, c1), (r2, c2))) = parse_cell_ref(from).zip(parse_cell_ref(to)) {
        let (rows, cols) = ((r1.min(r2), r1.max(r2)), (c1.min(c2), c1.max(c2)));
        return Some(MergedRange::clamped(rows.0, cols.0, rows.1, cols.1));
    }
    let (from, to) = (bare(from), bare(to));
    let row = |text: &str| {
        let is_number = text.bytes().all(|b| b.is_ascii_digit());
        let row = text.parse::<u32>().ok().filter(|_| is_number)?;
        (1..=MAX_EXCEL_ROWS).contains(&row).then(|| row - 1)
    };
    if let Some((a, b)) = row(&from).zip(row(&to)) {
        return Some(MergedRange::clamped(
            a.min(b),
            0,
            a.max(b),
            MAX_EXCEL_COLS - 1,
        ));
    }
    let col = |text: &str| col_name_to_index(text).filter(|&col| col < MAX_EXCEL_COLS);
    let (a, b) = col(&from).zip(col(&to))?;
    Some(MergedRange::clamped(
        0,
        a.min(b),
        MAX_EXCEL_ROWS - 1,
        a.max(b),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Sheet, SourceFormat};

    fn book() -> Workbook {
        let mut wb = Workbook::new("a", SourceFormat::Xlsx);
        for name in ["Data", "الأسعار 2026", "Bob's", "ورقة ٢"] {
            wb.sheets.push(Sheet::new(name));
        }
        for (name, value) in [
            ("Rates", "'الأسعار 2026'!$B$2:$C$5"),
            ("المبيعات", "Data!$A$3"),
            ("Tax", "0.15"),
            ("Loose", "$D$4"),
            ("Gone", "#REF!"),
        ] {
            wb.defined_names.insert(name.into(), value.into());
        }
        wb.sheets[1]
            .local_names
            .insert("Here".into(), "$A$9".into());
        wb
    }

    fn at(sheet: usize, r1: u32, c1: u32, r2: u32, c2: u32) -> Result<Place, NoPlace> {
        let cells = Some(MergedRange::clamped(r1, c1, r2, c2));
        Ok(Place { sheet, cells })
    }

    #[test]
    fn addresses_lead_to_cells() {
        let (rows, cols) = (MAX_EXCEL_ROWS - 1, MAX_EXCEL_COLS - 1);
        for (typed, found) in [
            ("AZ4000", at(1, 3999, 51, 3999, 51)),
            (" $b$2 ", at(1, 1, 1, 1, 1)),
            ("=B2", at(1, 1, 1, 1, 1)),
            ("ب", Err(NoPlace::Unknown)),
            ("B٢٠", at(1, 19, 1, 19, 1)),
            ("\u{2066}B۲\u{2069}", at(1, 1, 1, 1, 1)),
            ("C5:B2", at(1, 1, 1, 4, 2)),
            ("C:B", at(1, 0, 1, rows, 2)),
            ("$2:$5", at(1, 1, 0, 4, cols)),
            ("Data!B2", at(0, 1, 1, 1, 1)),
            ("data!b2:c3", at(0, 1, 1, 2, 2)),
            ("'الأسعار 2026'!A1", at(1, 0, 0, 0, 0)),
            ("الأسعار ٢٠٢٦!A1", at(1, 0, 0, 0, 0)),
            ("'Bob''s'!A1", at(2, 0, 0, 0, 0)),
            ("XFE1", Err(NoPlace::Unknown)),
            ("A1048577", Err(NoPlace::Unknown)),
            ("A0", Err(NoPlace::Unknown)),
            ("0:3", Err(NoPlace::Unknown)),
            ("+1:3", Err(NoPlace::Unknown)),
            ("A1:", Err(NoPlace::Unknown)),
            ("Nowhere!A1", Err(NoPlace::Unknown)),
            ("'Data", Err(NoPlace::Unknown)),
            ("", Err(NoPlace::Unknown)),
        ] {
            assert_eq!(find_place(&book(), 1, typed), found, "{typed}");
        }
    }

    #[test]
    fn a_sheet_can_be_called_like_a_cell() {
        let mut wb = book();
        wb.sheets[2].name = "Q1".into();
        assert_eq!(find_place(&wb, 0, "Q1"), at(0, 0, 16, 0, 16));
        let names = named_places(&wb, 0);
        assert!(names.contains(&"'Q1'!".to_owned()), "{names:?}");
        let whole = Place {
            sheet: 2,
            cells: None,
        };
        assert_eq!(find_place(&wb, 0, "'Q1'!"), Ok(whole));
        wb.sheets[2].visibility = Some("hidden".into());
        assert_eq!(find_place(&wb, 0, "'Q1'!A1"), Err(NoPlace::Hidden));
        assert!(!named_places(&wb, 0).contains(&"'Q1'!".to_owned()));
    }

    #[test]
    fn names_lead_to_their_cells() {
        let whole = |sheet| Ok(Place { sheet, cells: None });
        for (typed, found) in [
            ("rates", at(1, 1, 1, 4, 2)),
            ("المبيعات", at(0, 2, 0, 2, 0)),
            ("Tax", Err(NoPlace::NotCells)),
            ("Gone", Err(NoPlace::NotCells)),
            ("Loose", at(0, 3, 3, 3, 3)),
            ("Here", Err(NoPlace::Unknown)),
            ("'الأسعار 2026'!Here", at(1, 8, 0, 8, 0)),
            ("Data", whole(0)),
            ("bob's", whole(2)),
            ("Bob's!", whole(2)),
            ("ورقة 2", whole(3)),
        ] {
            assert_eq!(find_place(&book(), 0, typed), found, "{typed}");
        }
        assert_eq!(find_place(&book(), 1, "Here"), at(1, 8, 0, 8, 0));
        assert_eq!(
            named_places(&book(), 1),
            [
                "Here",
                "Loose",
                "Rates",
                "المبيعات",
                "Data",
                "الأسعار 2026",
                "Bob's",
                "ورقة ٢"
            ]
        );
    }
}

// SPDX-License-Identifier: MPL-2.0
//! Where the text of the name box leads: cells, a name, a table or a sheet.
use crate::model::{
    col_name_to_index, parse_cell_ref, MergedRange, Sheet, Workbook, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use crate::table::Table;
use std::collections::{BTreeMap, HashMap};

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
    /// These are several areas, and only one can be selected.
    Several,
}

/// Find what was typed: `AZ4000`, `B2:C5`, `B:C`, `2:5`, `Data!B2`, a name, a table or a sheet.
/// `sheet` is the one that is shown. Capitals make no difference, and Arabic digits work too,
/// but a name that is written exactly like that comes first.
pub fn find_place(wb: &Workbook, sheet: usize, typed: &str) -> Result<Place, NoPlace> {
    let text = unmarked(typed);
    let text = text.trim();
    let text = text.strip_prefix('=').unwrap_or(text).trim_start();
    let place = match in_book(wb, sheet, text, &unmarked) {
        Err(NoPlace::Unknown) => in_book(wb, sheet, text, &plain),
        found => found,
    };
    let place = place.map_err(|why| match why {
        NoPlace::Unknown if is_several(text) => NoPlace::Several,
        why => why,
    })?;
    let is_shown = |sheet: &Sheet| sheet.is_visible();
    match wb.sheets.get(place.sheet).is_some_and(is_shown) {
        true => Ok(place),
        false => Err(NoPlace::Hidden),
    }
}

/// The names that lead to cells, the tables and the sheets, with where they lead. Only those
/// that can be shown.
pub fn named_places(wb: &Workbook, sheet: usize) -> Vec<(String, Place)> {
    let mut sheets = HashMap::new();
    for (index, other) in wb.sheets.iter().enumerate() {
        sheets.entry(key(&other.name)).or_insert(index);
    }
    let find = |name: &str| sheets.get(&key(name)).copied();
    let mut all: Vec<(&String, Option<Place>)> = Vec::new();
    // One that Excel hides is not listed, and nor is another one that it stands in front of.
    if let Some(on) = wb.sheets.get(sheet) {
        for (name, value) in on.local_names() {
            let is_hidden = on.hidden_names.contains(&name.to_lowercase());
            let place = named_cells(sheet, value, find).ok();
            all.push((name, place.filter(|_| !is_hidden)));
        }
    }
    let mut global: Vec<_> = wb.defined_names.iter().collect();
    global.sort();
    for (name, value) in global {
        let is_hidden = wb.hidden_names.contains(&name.to_lowercase());
        let place = named_cells(0, value, find).ok();
        all.push((name, place.filter(|_| !is_hidden)));
    }
    for (index, other) in wb.sheets.iter().enumerate() {
        for table in &other.tables {
            let cells = Some(table_cells(table));
            let place = Place {
                sheet: index,
                cells,
            };
            all.push((&table.display_name, Some(place)));
        }
    }
    // The first one with a name is the one that it leads to. Sorted by name.
    let mut found = BTreeMap::new();
    for (name, place) in all {
        found.entry(key(name)).or_insert((name, place));
    }
    let is_shown = |place: &Place| wb.sheets.get(place.sheet).is_some_and(|s| s.is_visible());
    let mut names: Vec<(String, Place)> = found
        .iter()
        .filter(|(key, (name, _))| {
            // Excel's own names, and those that are taken for a cell.
            !key.starts_with("_xl") && cells(name).is_none()
        })
        .filter_map(|(_, (name, place))| Some(((*name).clone(), (*place)?)))
        .filter(|(_, place)| is_shown(place))
        .collect();
    for (index, other) in wb.sheets.iter().enumerate() {
        if !other.is_visible() {
            continue;
        }
        let place = Place {
            sheet: index,
            cells: None,
        };
        // The name of a sheet may be that of a cell too, such as Q1.
        let name = &other.name;
        let is_plain = !found.contains_key(&key(name))
            && cells(name).is_none()
            && name.trim() == name
            && !name.starts_with(['=', '\''])
            && !name.contains('!');
        let name = match is_plain {
            true => name.clone(),
            false => format!("'{}'!", name.replace('\'', "''")),
        };
        names.push((name, place));
    }
    names
}

/// The part of these cells that shows: without hidden rows and columns at the edges.
/// `None` if nothing of them shows.
pub fn shown_part(sheet: &Sheet, cells: MergedRange) -> Option<MergedRange> {
    let mut rows = cells.start_row..=cells.end_row;
    let mut cols = cells.start_col..=cells.end_col;
    let start_row = rows.find(|&row| !sheet.is_row_hidden(row))?;
    let start_col = cols.find(|&col| !sheet.is_col_hidden(col))?;
    Some(MergedRange {
        start_row,
        start_col,
        end_row: rows
            .rfind(|&row| !sheet.is_row_hidden(row))
            .unwrap_or(start_row),
        end_col: cols
            .rfind(|&col| !sheet.is_col_hidden(col))
            .unwrap_or(start_col),
    })
}

/// How a name is compared with what is typed to find it.
pub fn search_key(text: &str) -> String {
    plain(text).to_lowercase()
}

/// Without marks of direction, which come along when text is copied.
fn unmarked(text: &str) -> String {
    let is_mark = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    text.chars().filter(|&c| !is_mark(c)).collect()
}

/// Western digits, and no marks of direction.
fn plain(text: &str) -> String {
    let digit = |c: char| match c {
        '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
        '۰'..='۹' => char::from(b'0' + (c as u32 - '۰' as u32) as u8),
        _ => c,
    };
    unmarked(text).chars().map(digit).collect()
}

fn key(name: &str) -> String {
    unmarked(name).trim().to_lowercase()
}

/// Two areas or more, such as `A1:A5,C3`.
fn is_several(text: &str) -> bool {
    let is_area =
        |part: &str| cells(qualified(part.trim()).map_or(part, |(_, rest)| rest)).is_some();
    let mut parts = text.split([',', ';', '،', '؛']);
    text.contains([',', ';', '،', '؛']) && parts.all(is_area)
}

/// Whether these are the same names, when `read` says how they are read.
fn is_same(a: &str, b: &str, read: &dyn Fn(&str) -> String) -> bool {
    read(a).trim().to_lowercase() == read(b).trim().to_lowercase()
}

type Read<'a> = &'a dyn Fn(&str) -> String;

fn sheet_named(wb: &Workbook, name: &str, read: Read) -> Option<usize> {
    let mut sheets = wb.sheets.iter();
    sheets.position(|sheet| is_same(&sheet.name, name, read))
}

fn in_book(wb: &Workbook, sheet: usize, text: &str, read: Read) -> Result<Place, NoPlace> {
    if let Some((name, rest)) = qualified(text) {
        let exact = sheet_named(wb, &name, &unmarked);
        let sheet = exact.or_else(|| sheet_named(wb, &name, read));
        let sheet = sheet.ok_or(NoPlace::Unknown)?;
        if rest.trim().is_empty() {
            return Ok(Place { sheet, cells: None });
        }
        return on_sheet(wb, sheet, rest.trim(), read);
    }
    match on_sheet(wb, sheet, text, read) {
        Err(NoPlace::Unknown) => {
            let sheet = sheet_named(wb, text, read).ok_or(NoPlace::Unknown)?;
            Ok(Place { sheet, cells: None })
        }
        found => found,
    }
}

fn on_sheet(wb: &Workbook, sheet: usize, text: &str, read: Read) -> Result<Place, NoPlace> {
    if let Some(cells) = cells(text) {
        let cells = Some(cells);
        return Ok(Place { sheet, cells });
    }
    let local = wb.sheets.get(sheet).map(|sheet| sheet.local_names());
    let mut local = local.into_iter().flatten();
    let found = local.find(|(name, _)| is_same(name, text, read));
    let found = found.map(|name| (sheet, name)).or_else(|| {
        // Always the same one, if several differ only in their digits.
        let names = wb.defined_names.iter();
        let name = names.filter(|(name, _)| is_same(name, text, read)).min();
        name.map(|name| (0, name))
    });
    if let Some((owner, (_, value))) = found {
        return named_cells(owner, value, |name| sheet_named(wb, name, &unmarked));
    }
    for (sheet, on) in wb.sheets.iter().enumerate() {
        let mut tables = on.tables.iter();
        if let Some(table) = tables.find(|table| is_same(&table.display_name, text, read)) {
            let cells = Some(table_cells(table));
            return Ok(Place { sheet, cells });
        }
    }
    Err(NoPlace::Unknown)
}

/// The cells that the value of a name stands for.
fn named_cells(
    owner: usize,
    value: &str,
    sheet_named: impl Fn(&str) -> Option<usize>,
) -> Result<Place, NoPlace> {
    let value = value.trim();
    let value = value.strip_prefix('=').unwrap_or(value);
    let (sheet, rest) = match qualified(value) {
        Some((name, rest)) => (sheet_named(&name), rest),
        None => (Some(owner), value),
    };
    match sheet.zip(cells(rest.trim())) {
        Some((sheet, cells)) => Ok(Place {
            sheet,
            cells: Some(cells),
        }),
        None if is_several(value) => Err(NoPlace::Several),
        None => Err(NoPlace::NotCells),
    }
}

/// The name of a table stands for its data, without the headings and totals.
fn table_cells(table: &Table) -> MergedRange {
    let mut cells = table.range;
    if table.header_row && cells.start_row < cells.end_row {
        cells.start_row += 1;
    }
    if table.total_row && cells.start_row < cells.end_row {
        cells.end_row -= 1;
    }
    cells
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

/// `B2`, `B2:C5`, `B:C` or `2:5`, with or without `$`, in Arabic digits too.
fn cells(text: &str) -> Option<MergedRange> {
    let text = plain(text);
    let text = text.trim();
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
    use crate::model::SourceFormat;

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

    fn listed(wb: &Workbook, sheet: usize) -> Vec<String> {
        let places = named_places(wb, sheet);
        for (name, place) in &places {
            assert_eq!(find_place(wb, sheet, name), Ok(*place), "{name}");
        }
        places.into_iter().map(|(name, _)| name).collect()
    }

    #[test]
    fn names_that_differ_in_their_digits_are_kept_apart() {
        let mut wb = book();
        wb.sheets.push(Sheet::new("ورقة 2"));
        let whole = |sheet| Ok(Place { sheet, cells: None });
        assert_eq!(find_place(&wb, 0, "ورقة ٢"), whole(3));
        assert_eq!(find_place(&wb, 0, "ورقة 2"), whole(4));
        assert_eq!(find_place(&wb, 0, "'ورقة 2'!A٣"), at(4, 2, 0, 2, 0));
        for (name, value) in [
            ("سعر_٢", "'ورقة ٢'!$A$1"),
            ("سعر_2", "'ورقة 2'!$B$1"),
            ("سعر_۲", "Data!$C$1"),
        ] {
            wb.defined_names.insert(name.into(), value.into());
        }
        assert_eq!(find_place(&wb, 0, "سعر_٢"), at(3, 0, 0, 0, 0));
        assert_eq!(find_place(&wb, 0, "سعر_2"), at(4, 0, 1, 0, 1));
        assert_eq!(find_place(&wb, 0, "سعر_۲"), at(0, 0, 2, 0, 2));
        assert_eq!(listed(&wb, 0).len(), 11);
    }

    #[test]
    fn hidden_names_are_not_listed_but_lead_somewhere() {
        let mut wb = book();
        wb.hidden_names.insert("rates".into());
        assert!(!listed(&wb, 0).contains(&"Rates".to_owned()));
        assert_eq!(find_place(&wb, 0, "Rates"), at(1, 1, 1, 4, 2));
        // One with the same name on a sheet is another one.
        let rates = ("Rates".to_owned(), "$B$1".to_owned());
        wb.sheets[2].local_names.extend([rates]);
        assert!(!listed(&wb, 0).contains(&"Rates".to_owned()));
        assert!(listed(&wb, 2).contains(&"Rates".to_owned()));
        wb.hidden_names.clear();
        wb.sheets[2].hidden_names.insert("rates".into());
        assert!(listed(&wb, 0).contains(&"Rates".to_owned()));
        assert!(!listed(&wb, 2).contains(&"Rates".to_owned()));
        wb.defined_names
            .insert("Two".into(), "Data!$A$1,Data!$C$3".into());
        assert_eq!(find_place(&wb, 0, "Two"), Err(NoPlace::Several));
    }

    #[test]
    fn hidden_edges_are_left_out() {
        let mut sheet = Sheet::new("a");
        for row in [1, 2, 5, 7] {
            sheet.rows.entry(row).or_default().hidden = true;
        }
        let part = |r1, r2| shown_part(&sheet, MergedRange::clamped(r1, 1, r2, 3));
        assert_eq!(part(1, 4), Some(MergedRange::clamped(3, 1, 4, 3)));
        assert_eq!(part(3, 5), Some(MergedRange::clamped(3, 1, 4, 3)));
        assert_eq!(part(4, 5), Some(MergedRange::clamped(4, 1, 4, 3)));
        // A hidden row between others stays in.
        assert_eq!(part(1, 7), Some(MergedRange::clamped(3, 1, 6, 3)));
        assert_eq!(part(1, 2), None);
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
            ("A1:A5,C3", Err(NoPlace::Several)),
            ("A1؛ Data!C3", Err(NoPlace::Several)),
            ("A1,", Err(NoPlace::Unknown)),
        ] {
            assert_eq!(find_place(&book(), 1, typed), found, "{typed}");
        }
    }

    #[test]
    fn a_sheet_can_be_called_like_a_cell() {
        let mut wb = book();
        wb.sheets[2].name = "Q1".into();
        assert_eq!(find_place(&wb, 0, "Q1"), at(0, 0, 16, 0, 16));
        let names = listed(&wb, 0);
        assert!(names.contains(&"'Q1'!".to_owned()), "{names:?}");
        let whole = Place {
            sheet: 2,
            cells: None,
        };
        assert_eq!(find_place(&wb, 0, "'Q1'!"), Ok(whole));
        wb.sheets[2].visibility = Some("hidden".into());
        assert_eq!(find_place(&wb, 0, "'Q1'!A1"), Err(NoPlace::Hidden));
        assert!(!listed(&wb, 0).contains(&"'Q1'!".to_owned()));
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
            listed(&book(), 1),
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

// SPDX-License-Identifier: MPL-2.0
//! Where the text of the name box leads: cells, a name, a table or a sheet.
use crate::formula::Names;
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
    /// These are areas on several sheets.
    Apart,
}

/// Find what was typed: `AZ4000`, `B2:C5`, `B:C`, `2:5`, `Data!B2`, a name, a table or a sheet,
/// or several areas such as `A1:A5,C3`. `sheet` is the one that is shown. Capitals make no
/// difference, and Arabic digits work too, but a name that is written exactly like that comes
/// first. All places are on one sheet, and there is at least one.
/// This uses A1 as the origin. Use [`find_places_at`] for a live selection.
pub fn find_places(wb: &Workbook, sheet: usize, typed: &str) -> Result<Vec<Place>, NoPlace> {
    find_places_at(wb, sheet, (0, 0), typed)
}

/// Look up a destination from the active cell. Only references inside a name move.
pub fn find_places_at(
    wb: &Workbook,
    sheet: usize,
    active: (u32, u32),
    typed: &str,
) -> Result<Vec<Place>, NoPlace> {
    let text = unmarked(typed);
    let text = text.trim();
    let text = text.strip_prefix('=').unwrap_or(text).trim_start();
    let find = |sheet, text: &str| match in_book(wb, sheet, active, text, &unmarked) {
        Err(NoPlace::Unknown) => in_book(wb, sheet, active, text, &plain),
        found => found,
    };
    let mut places = find(sheet, text);
    if places == Err(NoPlace::Unknown) && split_areas(text).nth(1).is_some() {
        // One without a sheet is on the same one as the area before it.
        let (mut all, mut on) = (Vec::new(), sheet);
        for part in split_areas(text) {
            let found = find(on, part.trim())?;
            if found.iter().any(|place| place.cells.is_none()) {
                return Err(NoPlace::Unknown);
            }
            on = found.last().map_or(on, |place| place.sheet);
            all.extend(found);
        }
        places = on_one_sheet(all);
    }
    let places = places?;
    let is_shown = |place: &Place| wb.sheets.get(place.sheet).is_some_and(Sheet::is_visible);
    match places.iter().all(is_shown) {
        true => Ok(places),
        false => Err(NoPlace::Hidden),
    }
}

/// The names and the tables that a formula on this sheet can use.
pub fn names_for_formulas(wb: &Workbook, sheet: usize) -> Names {
    let mut found = BTreeMap::new();
    let mut add = |name: &String, is_hidden: bool, is_table: bool| {
        // The first one stands in front of the others, also when Excel hides it.
        let one = (!is_hidden).then(|| (name.clone(), is_table));
        found.entry(key(name)).or_insert(one);
    };
    if let Some(on) = wb.sheets.get(sheet) {
        for name in on.local_names().keys() {
            add(name, on.hidden_names.contains(&name.to_lowercase()), false);
        }
    }
    let mut global: Vec<_> = wb.defined_names.keys().collect();
    global.sort();
    for name in global {
        add(name, wb.hidden_names.contains(&name.to_lowercase()), false);
    }
    for table in wb.sheets.iter().flat_map(|sheet| &sheet.tables) {
        add(&table.display_name, false, true);
    }
    let own = |key: &str| key.starts_with("_xl");
    let mut names = Names::default();
    for (key, one) in found.into_iter().filter(|(key, _)| !own(key)) {
        match one {
            Some(one) => names.offered.push(one),
            None => names.hidden.push(key),
        }
    }
    names
}

/// The names that lead to cells, the tables and the sheets, with where they lead. Only those
/// that can be shown. Uses A1 as the origin, as [`find_places`] does.
pub fn named_places(wb: &Workbook, sheet: usize) -> Vec<(String, Vec<Place>)> {
    named_places_at(wb, sheet, (0, 0))
}

/// The destinations of the names offered in the name box at this selection.
pub fn named_places_at(
    wb: &Workbook,
    sheet: usize,
    active: (u32, u32),
) -> Vec<(String, Vec<Place>)> {
    let mut sheets = HashMap::new();
    for (index, other) in wb.sheets.iter().enumerate() {
        sheets.entry(key(&other.name)).or_insert(index);
    }
    let find = |name: &str| sheets.get(&key(name)).copied();
    let mut all: Vec<(&String, Option<Vec<Place>>)> = Vec::new();
    // One that Excel hides is not listed, and nor is another one that it stands in front of.
    if let Some(on) = wb.sheets.get(sheet) {
        for (name, value) in on.local_names() {
            let is_hidden = on.hidden_names.contains(&name.to_lowercase());
            let place = named_cells(wb, sheet, active, value, find).ok();
            all.push((name, place.filter(|_| !is_hidden)));
        }
    }
    let mut global: Vec<_> = wb.defined_names.iter().collect();
    global.sort();
    for (name, value) in global {
        let is_hidden = wb.hidden_names.contains(&name.to_lowercase());
        let place = named_cells(wb, 0, active, value, find).ok();
        all.push((name, place.filter(|_| !is_hidden)));
    }
    for (index, other) in wb.sheets.iter().enumerate() {
        for table in &other.tables {
            let cells = Some(table_cells(table));
            let place = Place {
                sheet: index,
                cells,
            };
            all.push((&table.display_name, Some(vec![place])));
        }
    }
    // The first one with a name is the one that it leads to. Sorted by name.
    let mut found = BTreeMap::new();
    for (name, place) in all {
        found.entry(key(name)).or_insert((name, place));
    }
    let is_shown = |place: &Place| wb.sheets.get(place.sheet).is_some_and(|s| s.is_visible());
    let mut names: Vec<(String, Vec<Place>)> = found
        .iter()
        .filter(|(key, (name, _))| {
            // Excel's own names, and those that are taken for a cell.
            !key.starts_with("_xl") && cells(name).is_none()
        })
        .filter_map(|(_, (name, places))| Some(((*name).clone(), places.clone()?)))
        .filter(|(_, places)| places.iter().all(is_shown))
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
        names.push((name, vec![place]));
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

/// The areas in a list such as `A1:A5,C3`. The name of a sheet may have a comma in it.
fn split_areas(text: &str) -> impl Iterator<Item = &str> {
    let mut is_quoted = false;
    text.split(move |c: char| {
        is_quoted ^= c == '\'';
        !is_quoted && matches!(c, ',' | ';' | '،' | '؛')
    })
}

fn on_one_sheet(places: Vec<Place>) -> Result<Vec<Place>, NoPlace> {
    let is_apart = places.windows(2).any(|two| two[0].sheet != two[1].sheet);
    if is_apart {
        return Err(NoPlace::Apart);
    }
    Ok(places)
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

fn in_book(
    wb: &Workbook,
    sheet: usize,
    active: (u32, u32),
    text: &str,
    read: Read,
) -> Result<Vec<Place>, NoPlace> {
    if let Some((name, rest)) = qualified(text) {
        let exact = sheet_named(wb, &name, &unmarked);
        let sheet = exact.or_else(|| sheet_named(wb, &name, read));
        let sheet = sheet.ok_or(NoPlace::Unknown)?;
        if rest.trim().is_empty() {
            return Ok(vec![Place { sheet, cells: None }]);
        }
        return on_sheet(wb, sheet, active, rest.trim(), read);
    }
    match on_sheet(wb, sheet, active, text, read) {
        Err(NoPlace::Unknown) => {
            let sheet = sheet_named(wb, text, read).ok_or(NoPlace::Unknown)?;
            Ok(vec![Place { sheet, cells: None }])
        }
        found => found,
    }
}

fn on_sheet(
    wb: &Workbook,
    sheet: usize,
    active: (u32, u32),
    text: &str,
    read: Read,
) -> Result<Vec<Place>, NoPlace> {
    if let Some(cells) = cells(text) {
        let cells = Some(cells);
        return Ok(vec![Place { sheet, cells }]);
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
        return named_cells(wb, owner, active, value, |name| {
            sheet_named(wb, name, &unmarked)
        });
    }
    for (sheet, on) in wb.sheets.iter().enumerate() {
        let mut tables = on.tables.iter();
        if let Some(table) = tables.find(|table| is_same(&table.display_name, text, read)) {
            let cells = Some(table_cells(table));
            return Ok(vec![Place { sheet, cells }]);
        }
    }
    Err(NoPlace::Unknown)
}

/// The cells that the value of a name stands for.
fn named_cells<'a>(
    wb: &'a Workbook,
    mut owner: usize,
    active: (u32, u32),
    mut value: &'a str,
    sheet_named: impl Fn(&str) -> Option<usize>,
) -> Result<Vec<Place>, NoPlace> {
    // An alias changes the scope but never the cell we are jumping from.
    for _ in 0..crate::formula::tables::MAX_NAMES {
        value = value.trim().trim_start_matches('=').trim_start();
        let on = qualified(value);
        let alias = on.as_ref().map_or(value, |(_, local)| *local);
        // Only aliases need a case-insensitive name search. In particular, do
        // not search all names for each cell address in the name box list.
        if crate::table::validate_table_name(alias).is_err() {
            break;
        }
        let scope = match on {
            Some((sheet, _)) => sheet_named(&sheet).ok_or(NoPlace::NotCells)?,
            None => owner,
        };
        let Some(next) = wb.resolve_name(scope, alias) else {
            break;
        };
        (owner, value) = next;
    }
    let mut places = Vec::new();
    for part in split_areas(value) {
        let (sheet, rest) = match qualified(part.trim()) {
            Some((name, rest)) => (sheet_named(&name), rest),
            None => (Some(owner), part),
        };
        let shifted =
            crate::edit::shift_defined_name(&plain(rest), active.0.into(), active.1.into());
        let place = sheet.zip(cells(&shifted));
        let (sheet, cells) = place.ok_or(NoPlace::NotCells)?;
        let cells = Some(cells);
        places.push(Place { sheet, cells });
    }
    on_one_sheet(places)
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

    fn place(sheet: usize, r1: u32, c1: u32, r2: u32, c2: u32) -> Place {
        let cells = Some(MergedRange::clamped(r1, c1, r2, c2));
        Place { sheet, cells }
    }

    fn at(sheet: usize, r1: u32, c1: u32, r2: u32, c2: u32) -> Result<Vec<Place>, NoPlace> {
        Ok(vec![place(sheet, r1, c1, r2, c2)])
    }

    fn whole(sheet: usize) -> Result<Vec<Place>, NoPlace> {
        Ok(vec![Place { sheet, cells: None }])
    }

    fn listed(wb: &Workbook, sheet: usize) -> Vec<String> {
        let places = named_places(wb, sheet);
        for (name, places) in &places {
            assert_eq!(find_places(wb, sheet, name), Ok(places.clone()), "{name}");
        }
        places.into_iter().map(|(name, _)| name).collect()
    }

    #[test]
    fn names_that_differ_in_their_digits_are_kept_apart() {
        let mut wb = book();
        wb.sheets.push(Sheet::new("ورقة 2"));
        assert_eq!(find_places(&wb, 0, "ورقة ٢"), whole(3));
        assert_eq!(find_places(&wb, 0, "ورقة 2"), whole(4));
        assert_eq!(find_places(&wb, 0, "'ورقة 2'!A٣"), at(4, 2, 0, 2, 0));
        for (name, value) in [
            ("سعر_٢", "'ورقة ٢'!$A$1"),
            ("سعر_2", "'ورقة 2'!$B$1"),
            ("سعر_۲", "Data!$C$1"),
        ] {
            wb.defined_names.insert(name.into(), value.into());
        }
        assert_eq!(find_places(&wb, 0, "سعر_٢"), at(3, 0, 0, 0, 0));
        assert_eq!(find_places(&wb, 0, "سعر_2"), at(4, 0, 1, 0, 1));
        assert_eq!(find_places(&wb, 0, "سعر_۲"), at(0, 0, 2, 0, 2));
        assert_eq!(listed(&wb, 0).len(), 11);
    }

    #[test]
    fn hidden_names_are_not_listed_but_lead_somewhere() {
        let mut wb = book();
        wb.hidden_names.insert("rates".into());
        assert!(!listed(&wb, 0).contains(&"Rates".to_owned()));
        assert_eq!(find_places(&wb, 0, "Rates"), at(1, 1, 1, 4, 2));
        // One with the same name on a sheet is another one.
        let rates = ("Rates".to_owned(), "$B$1".to_owned());
        wb.sheets[2].local_names.extend([rates]);
        assert!(!listed(&wb, 0).contains(&"Rates".to_owned()));
        assert!(listed(&wb, 2).contains(&"Rates".to_owned()));
        let names = names_for_formulas(&wb, 0);
        assert!(names.hidden.contains(&"rates".to_owned()));
        assert!(!names.offered.iter().any(|(name, _)| name == "Rates"));
        wb.hidden_names.clear();
        wb.sheets[2].hidden_names.insert("rates".into());
        assert!(listed(&wb, 0).contains(&"Rates".to_owned()));
        assert!(!listed(&wb, 2).contains(&"Rates".to_owned()));
        wb.defined_names
            .insert("Two".into(), "Data!$A$1,Data!$C$3".into());
        let two = Ok(vec![place(0, 0, 0, 0, 0), place(0, 2, 2, 2, 2)]);
        assert_eq!(find_places(&wb, 0, "Two"), two);
    }

    #[test]
    fn several_areas_are_found_together() {
        let mut wb = book();
        wb.sheets[2].name = "Q1, Q2".into();
        let two = [place(0, 0, 0, 4, 0), place(0, 2, 2, 2, 2)];
        for typed in ["A1:A5,C3", "a1:a5; c3", "A١:A٥، C٣", "=$A$1:$A$5,Data!$C$3"] {
            assert_eq!(find_places(&wb, 0, typed), Ok(two.to_vec()), "{typed}");
        }
        // The second one is on the sheet of the first one.
        assert_eq!(find_places(&wb, 1, "Data!A1:A5,C3"), Ok(two.to_vec()));
        let found = find_places(&wb, 0, "'Q1, Q2'!B2,A1");
        assert_eq!(found, Ok(vec![place(2, 1, 1, 1, 1), place(2, 0, 0, 0, 0)]));
        let found = find_places(&wb, 0, "Rates,'الأسعار 2026'!A1");
        assert_eq!(found, Ok(vec![place(1, 1, 1, 4, 2), place(1, 0, 0, 0, 0)]));
        assert_eq!(find_places(&wb, 0, "Rates,Loose"), Err(NoPlace::Apart));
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
            ("A1,", Err(NoPlace::Unknown)),
            ("A1,Data", Err(NoPlace::Unknown)),
            ("A1؛ Data!C3", Err(NoPlace::Apart)),
        ] {
            assert_eq!(find_places(&book(), 1, typed), found, "{typed}");
        }
    }

    #[test]
    fn a_sheet_can_be_called_like_a_cell() {
        let mut wb = book();
        wb.sheets[2].name = "Q1".into();
        assert_eq!(find_places(&wb, 0, "Q1"), at(0, 0, 16, 0, 16));
        let names = listed(&wb, 0);
        assert!(names.contains(&"'Q1'!".to_owned()), "{names:?}");
        assert_eq!(find_places(&wb, 0, "'Q1'!"), whole(2));
        wb.sheets[2].visibility = Some("hidden".into());
        assert_eq!(find_places(&wb, 0, "'Q1'!A1"), Err(NoPlace::Hidden));
        assert!(!listed(&wb, 0).contains(&"'Q1'!".to_owned()));
    }

    #[test]
    fn named_destinations_follow_the_active_cell_but_typed_addresses_do_not() {
        let mut wb = book();
        for (name, value) in [
            ("Next", "Data!B2"),
            ("Alias", "Next"),
            ("Mixed", "'Bob''s'!$B2:C$9"),
            ("Previous", "Data!XFD1048576"),
            ("Columns", "Data!$B:C"),
            ("Together", "Data!B2,Data!$D3"),
        ] {
            wb.defined_names.insert(name.into(), value.into());
        }
        wb.sheets[1].local_names.insert("Next".into(), "B$2".into());
        let from = |name: &str| find_places_at(&wb, 1, (4, 3), name);
        assert_eq!(from("Next"), at(1, 1, 4, 1, 4));
        assert_eq!(from("Alias"), at(0, 5, 4, 5, 4));
        assert_eq!(from("Data!Next"), at(0, 5, 4, 5, 4));
        assert_eq!(from("Mixed"), at(2, 5, 1, 8, 5));
        assert_eq!(from("Previous"), at(0, 3, 2, 3, 2));
        assert_eq!(from("Columns"), at(0, 0, 1, MAX_EXCEL_ROWS - 1, 5));
        assert_eq!(
            from("Together"),
            Ok(vec![place(0, 5, 4, 5, 4), place(0, 6, 3, 6, 3)])
        );
        assert_eq!(from("Rates"), at(1, 1, 1, 4, 2));
        assert_eq!(from("Tax"), Err(NoPlace::NotCells));
        assert_eq!(from("B2"), at(1, 1, 1, 1, 1));
        let last = (MAX_EXCEL_ROWS - 1, MAX_EXCEL_COLS - 1);
        assert_eq!(find_places_at(&wb, 0, last, "Next"), at(0, 0, 0, 0, 0));
        for (name, places) in named_places_at(&wb, 1, (4, 3)) {
            assert_eq!(from(&name), Ok(places), "{name}");
        }
    }

    #[test]
    fn names_lead_to_their_cells() {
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
            assert_eq!(find_places(&book(), 0, typed), found, "{typed}");
        }
        assert_eq!(find_places(&book(), 1, "Here"), at(1, 8, 0, 8, 0));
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

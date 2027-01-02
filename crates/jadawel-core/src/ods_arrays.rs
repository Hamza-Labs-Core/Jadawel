// SPDX-License-Identifier: MPL-2.0
//! Formulas with results in several cells, in OpenDocument files.
//!
//! The format has a fixed size for an array formula, and nothing for a result that changes its
//! size. A formula that fills as many cells as it needs gets a mark that only Jadawel reads, and
//! never the size of an array: nobody could tell it from a real array after a program left out the
//! mark, and the cells of an array are written over. The mark has the size, and short hashes of
//! the formula and of the results in the other cells. Those cells are emptied when the result gets
//! smaller, so they only belong to the formula again if all of this is still true. What another
//! program changed in them stays, as if somebody typed it, and so does everything without a mark.
//!
//! The results are those of one sheet, which is known by its name. So a mark still counts after the
//! sheets got another order, and not in a copy on another sheet or after another program gave the
//! sheet another name. An array with a fixed size comes before every mark, also one in its own cell:
//! nothing here writes both, so somebody else made the array. A result also has to be written as it is
//! here, as a day is not the same as its number, and a link has to have the same address in the file:
//! `#B2` is a cell of this book and `B2` is another file, also if both are B2 here. A cell has one link
//! here, so one with more of them in the file, or with more text beside its value, is somebody else's.
//! What nobody can tell apart are cells in which another program wrote the same again that was there.
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use roxmltree::Node;
use sha2::{Digest, Sha256};

use crate::edit::MAX_RANGE_EDIT_CELLS;
use crate::hijri::parse_iso_datetime_to_serial;
use crate::model::{
    Cell, CellError, CellValue, MergedRange, Sheet, Spill, Workbook, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use crate::parser::ods::{convert_ods_formula, link_target};
use crate::security::SecurityLimits;
use crate::what_if::DataTable;
use crate::write_ods::{expression, iso_date, link_address, without_lost, EXTRA};

const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const TABLE: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const ROWS: &str = "number-matrix-rows-spanned";
const COLS: &str = "number-matrix-columns-spanned";
const MARK: &str = "spill";
/// The first part of the mark. One with another number says something else, and then the formula is
/// an ordinary one and the values in the cells stay. No release wrote 1, 2, 3 or 4: in some
/// files with 1 the rows of a list were columns and a text looked like an error, with 2 nothing said
/// which sheet it was and how an error was written, with 3 a day was the same as its number in some
/// files and the same as another time close to it in the others, and with 4 a link to another file was
/// the same as one to a cell. It has to be another one whenever the hashes are made in another way.
const VERSION: &str = "5";
/// No mark is longer.
const MOST_BYTES: usize = 128;
/// So many bytes of a text are as much work as one cell.
const BYTES_PER_CELL: usize = 32;
/// The format has dates and no serial numbers, and they are read as those of a book from 1900.
const READ_FROM_1904: bool = false;

/// What the hash has before a number and before a day. A day has its text there and not its number,
/// as times that are close to each other can have the same one.
const NUMBER: u8 = 2;
const DAY: u8 = 6;
/// What it has before a text and before an error, which can have the same letters.
const TEXT: u8 = 3;
const ERROR: u8 = 5;
/// What it has before the address of a link and before its text.
const LINK: u8 = 4;

/// A day with its time, as [`iso_date`] writes it. No day is longer.
const LONGEST_DAY: usize = "+10000-00-00T00:00:00.000000".len();

type At = (u32, u32);
type Hash = [u8; 16];

/// What a file says about a formula with results in several cells.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Array {
    /// Somebody chose its rows and columns.
    Fixed(u32, u32),
    /// It fills the cells that it needs.
    Filling(Claim),
    /// It says this size, but something else about it is wrong or it is one of several copies. It
    /// gets no cells, and nobody else gets them because of a mark.
    Doubted(u32, u32),
}

impl Array {
    /// The same for a formula that the file has once for several cells. Nothing says which cells
    /// belong to each of them.
    pub(crate) fn repeated(self) -> Option<Self> {
        match self {
            Self::Fixed(rows, cols) | Self::Doubted(rows, cols) => Some(Self::Doubted(rows, cols)),
            Self::Filling(_) => None,
        }
    }
}

/// What a sheet of a file has for these formulas.
#[derive(Default)]
pub(crate) struct Found {
    arrays: Vec<(At, Array)>,
    /// What the file says about values, for those of which the value alone does not say it. The
    /// results of a mark come after it, so nothing is taken down before there is one.
    written: HashMap<At, Written>,
    has_mark: bool,
    /// The file has a name for the sheet.
    is_named: bool,
}

impl Found {
    pub(crate) fn new(is_named: bool) -> Self {
        Self {
            is_named,
            ..Self::default()
        }
    }

    pub(crate) fn add(&mut self, at: At, array: Array) {
        self.has_mark |= matches!(array, Array::Filling(_));
        self.arrays.push((at, array));
    }

    pub(crate) fn has_mark(&self) -> bool {
        self.has_mark
    }

    pub(crate) fn write_down(&mut self, at: At, written: Written) {
        if self.has_mark {
            self.written.insert(at, written);
        }
    }
}

/// What a file says about a cell, if the cell that was read does not say it. There can be one for
/// each cell, so it has a fixed size. Only the letters of an error are not in it, and the reader has
/// counted those as text.
#[derive(Debug, Clone)]
pub(crate) struct Written {
    value: Option<Form>,
    /// The hash of the address of its link, as the file has it.
    link: Option<Hash>,
}

impl Written {
    /// `error` is an error with other letters than here, and `address` is that of the link. With
    /// `has_more` the file has something in the cell that is not read, such as a second link. Nothing
    /// here writes that, and it would be lost with the cell.
    pub(crate) fn of(
        node: Node<'_, '_>,
        value: &CellValue,
        error: Option<Arc<str>>,
        address: Option<&str>,
        has_more: bool,
    ) -> Option<Self> {
        let value = match error {
            _ if has_more => Some(Form::Other),
            Some(text) => Some(Form::Error(text)),
            None => Form::of(node, value),
        };
        let written = Self {
            value,
            link: address.map(hash_of_link),
        };
        (written.value.is_some() || written.link.is_some()).then_some(written)
    }
}

/// How a value is written in a file, if the value does not say that.
#[derive(Debug, Clone)]
enum Form {
    /// An error that has other letters than here, such as `#n/a`. As a value it is the same one, but
    /// somebody else wrote it.
    Error(Arc<str>),
    /// A number that is written as this day.
    Day(Day),
    /// Nothing here writes it like that, such as a number as a percentage, a text without a type or
    /// a cell with two links.
    Other,
}

impl Form {
    /// What a cell says about the value that was read from it.
    fn of(node: Node<'_, '_>, value: &CellValue) -> Option<Self> {
        let given = |name: &str| node.attribute((OFFICE, name));
        let is_ours = match (value, given("value-type")) {
            // There is nothing in it that could get lost.
            (CellValue::Empty, _) => true,
            (CellValue::Number(number), Some("float")) => {
                given("value").is_some_and(|text| text == crate::write::number(*number))
            }
            (CellValue::Number(number), Some("date")) => {
                let day = given("date-value").filter(|text| {
                    parse_iso_datetime_to_serial(text, READ_FROM_1904) == Some(*number)
                });
                return Some(day.and_then(Day::of).map_or(Self::Other, Self::Day));
            }
            (CellValue::Bool(is_true), Some("boolean")) => {
                given("boolean-value") == Some(if *is_true { "true" } else { "false" })
            }
            (CellValue::Text(_) | CellValue::RichText(_) | CellValue::Error(_), Some("string")) => {
                true
            }
            _ => false,
        };
        (!is_ours).then_some(Self::Other)
    }
}

/// The text of a day, here and not in memory of its own.
#[derive(Debug, Clone, Copy)]
struct Day {
    bytes: [u8; LONGEST_DAY],
    len: usize,
}

impl Day {
    /// Nothing if it is not written as here.
    fn of(text: &str) -> Option<Self> {
        if !is_our_day(text) {
            return None;
        }
        let mut bytes = [0; LONGEST_DAY];
        bytes
            .get_mut(..text.len())?
            .copy_from_slice(text.as_bytes());
        Some(Self {
            bytes,
            len: text.len(),
        })
    }

    fn text(&self) -> &str {
        // It has digits and a few signs, so this is always a text.
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }
}

/// Whether a day is written as [`iso_date`] does: with a time only if it is not midnight, and with
/// all of its digits then. A book from 1904 has days after the year 9999, which have a sign.
fn is_our_day(text: &str) -> bool {
    let fits = |text: &str, like: &str| {
        text.len() == like.len()
            && text
                .bytes()
                .zip(like.bytes())
                .all(|(byte, like)| match like {
                    b'0' => byte.is_ascii_digit(),
                    _ => byte == like,
                })
    };
    const MIDNIGHT: &str = "00:00:00.000000";
    let (day, time) = match text.split_once('T') {
        Some((day, time)) => (day, Some(time)),
        None => (text, None),
    };
    (fits(day, "0000-00-00") || fits(day, "+10000-00-00"))
        && time.is_none_or(|time| time != MIDNIGHT && fits(time, MIDNIGHT))
}

/// The mark of a formula that fills the cells that it needs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Claim {
    rows: u32,
    cols: u32,
    formula: Hash,
    /// What is in the other cells, if there are any.
    results: Option<Hash>,
}

impl Claim {
    fn read(text: &str) -> Option<Self> {
        if text.len() > MOST_BYTES {
            return None;
        }
        let mut parts = text.split(' ');
        if parts.next()? != VERSION {
            return None;
        }
        let claim = Self {
            rows: size(parts.next()?)?,
            cols: size(parts.next()?)?,
            formula: unhex(parts.next()?)?,
            results: match parts.next()? {
                "-" => None,
                results => Some(unhex(results)?),
            },
        };
        let is_one = (claim.rows, claim.cols) == (1, 1);
        (parts.next().is_none() && is_one == claim.results.is_none()).then_some(claim)
    }

    fn text(&self) -> String {
        let results = self.results.map_or("-".to_owned(), |hash| hex(&hash));
        let (rows, cols) = (self.rows, self.cols);
        format!("{VERSION} {rows} {cols} {} {results}", hex(&self.formula))
    }
}

fn hex(hash: &Hash) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Hash> {
    let mut hash = Hash::default();
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if pairs.len() != hash.len() || !rest.is_empty() {
        return None;
    }
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    for (byte, &[high, low]) in hash.iter_mut().zip(pairs) {
        *byte = digit(high)? * 16 + digit(low)?;
    }
    Some(hash)
}

/// A number of rows or columns. No sheet has one with more digits.
fn size(text: &str) -> Option<u32> {
    let is_short = (1..=7).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    let number = text.parse::<u32>().ok().filter(|_| is_short)?;
    (number > 0).then_some(number)
}

/// What a cell with a formula says about several cells. Nothing if it is damaged: then it is a
/// formula like any other. The size of an array is what every program knows, so it counts also if the
/// mark is still there. Only beside a mark that nobody can read it is not certain who wrote it, as
/// older ones of ours had both.
pub(crate) fn read(node: Node<'_, '_>) -> Option<Array> {
    let given = |name: &str| node.attribute((TABLE, name)).map(size);
    let spans = match (given(ROWS), given(COLS)) {
        (None, None) => None,
        (Some(rows), Some(cols)) => Some((rows?, cols?)),
        _ => return None,
    };
    let Some(mark) = node.attribute((EXTRA, MARK)) else {
        return spans.map(|(rows, cols)| Array::Fixed(rows, cols));
    };
    match (Claim::read(mark), spans) {
        (Some(_), Some((rows, cols))) => Some(Array::Fixed(rows, cols)),
        (Some(claim), None) => Some(Array::Filling(claim)),
        (None, _) => spans.map(|(rows, cols)| Array::Doubted(rows, cols)),
    }
}

fn finish(hash: Sha256) -> Hash {
    let mut short = Hash::default();
    short.copy_from_slice(&hash.finalize()[..16]);
    short
}

/// The hash of a formula as it is after reading it.
fn hash_of(formula: &str) -> Hash {
    let mut hash = Sha256::new();
    hash.update(b"formula\0");
    hash.update(formula.as_bytes());
    finish(hash)
}

/// The hash of the address of a link, as a file has it. What a cell has of it can be the same for
/// several addresses.
fn hash_of_link(address: &str) -> Hash {
    let mut hash = Sha256::new();
    hash.update(b"link\0");
    hash.update(address.as_bytes());
    finish(hash)
}

/// The hash of the sheet by which its results are known.
fn hash_of_sheet(name: &str) -> Hash {
    let mut hash = Sha256::new();
    hash.update(b"sheet\0");
    hash.update(name.as_bytes());
    finish(hash)
}

fn size_of(range: MergedRange) -> (u32, u32) {
    (
        range.end_row - range.start_row + 1,
        range.end_col - range.start_col + 1,
    )
}

/// The cells from this one on, also if there are not that many on a sheet.
fn cells_from(at: At, (rows, cols): (u32, u32)) -> MergedRange {
    MergedRange {
        start_row: at.0,
        start_col: at.1,
        end_row: at.0.saturating_add(rows.saturating_sub(1)),
        end_col: at.1.saturating_add(cols.saturating_sub(1)),
    }
}

/// The size of an array that is saved, if this cell has one.
fn fixed_size(at: At, cell: &Cell) -> Option<(u32, u32)> {
    let is_fixed = cell.formula.is_some() && cell.spill.is_none() && DataTable::of(cell).is_none();
    let range = cell.array_range.filter(|_| is_fixed)?;
    let is_right = range.is_anchor(at.0, at.1) && range.end_row >= at.0 && range.end_col >= at.1;
    is_right.then(|| size_of(range))
}

fn meet(a: MergedRange, b: MergedRange) -> bool {
    a.start_row <= b.end_row
        && a.end_row >= b.start_row
        && a.start_col <= b.end_col
        && a.end_col >= b.start_col
}

/// Goes through the formulas with several cells, sheet by sheet and from the top, when a file is
/// saved and when it is read. Both come to the same answers.
pub(crate) struct Arrays {
    /// How many cells may still be looked at. It also counts those that were looked at in vain.
    room: usize,
    /// The last row and column that a cell can have.
    last: At,
    /// The first and last column of each row that belongs to a formula on this sheet.
    taken: BTreeMap<At, u32>,
    /// There was no room to take down what is taken.
    is_full: bool,
    /// The arrays of this sheet with a fixed size.
    fixed: BTreeMap<At, MergedRange>,
    /// What others say that they have, but did not get. They can be right, so no mark gets it.
    doubted: Vec<MergedRange>,
    /// The sheet by which its results are known. Without it no result belongs to a mark.
    place: Option<Hash>,
}

impl Arrays {
    pub(crate) fn new(limits: &SecurityLimits) -> Self {
        Self {
            room: limits.max_materialized_cells,
            last: (
                limits.max_row_index.min(MAX_EXCEL_ROWS - 1),
                limits.max_col_index.min(MAX_EXCEL_COLS - 1),
            ),
            taken: BTreeMap::new(),
            is_full: false,
            fixed: BTreeMap::new(),
            doubted: Vec::new(),
            place: None,
        }
    }

    /// Go on with this sheet, which is saved.
    pub(crate) fn start(&mut self, sheet: &Sheet) {
        let name = self.spend_text(sheet.name.len());
        self.place = name.then(|| hash_of_sheet(&without_lost(&sheet.name)));
        let sizes = sheet.cells.busy().filter_map(|(&at, cell)| {
            let size = fixed_size(at, cell)?;
            Some((at, size))
        });
        self.reserve(sheet, sizes);
    }

    /// Give the arrays with a fixed size their cells, before any mark gets some. Somebody chose
    /// them, and a mark only says what was true when it was made.
    fn reserve(&mut self, sheet: &Sheet, sizes: impl Iterator<Item = (At, (u32, u32))>) {
        self.taken.clear();
        self.is_full = false;
        self.fixed.clear();
        self.doubted.clear();
        for (_, cell) in sheet.cells.busy() {
            if let Some(table) = DataTable::of(cell) {
                self.take(table.body);
            }
        }
        let mut doubted = Vec::new();
        for (at, size) in sizes {
            match self.free(sheet, at, size) {
                Some(range) => {
                    self.take(range);
                    self.fixed.insert(at, range);
                }
                None => doubted.push(cells_from(at, size)),
            }
        }
        self.doubted = doubted;
    }

    fn spend(&mut self, work: usize) -> bool {
        let left = self.room.checked_sub(work);
        self.room = left.unwrap_or(self.room);
        left.is_some()
    }

    /// Pay for a text before it is copied or looked through.
    fn spend_text(&mut self, bytes: usize) -> bool {
        self.spend(bytes / BYTES_PER_CELL)
    }

    /// A text that was paid for has this length in the file, where the same has to be paid.
    fn settle_text(&mut self, paid: usize, bytes: usize) -> bool {
        let (paid, due) = (paid / BYTES_PER_CELL, bytes / BYTES_PER_CELL);
        self.room += paid.saturating_sub(due);
        self.spend(due.saturating_sub(paid))
    }

    /// The text of a value. Each part with a look of its own is as much work as a cell, also if it
    /// is empty, and is paid for before anything goes through them. A file has one text for all of
    /// them, so the one who reads it never pays more than the one who saved it.
    fn text<'a>(&mut self, value: &'a CellValue) -> Option<Cow<'a, str>> {
        match value {
            CellValue::Text(text) => {
                let text: &str = text;
                self.spend_text(text.len()).then_some(Cow::Borrowed(text))
            }
            CellValue::RichText(runs) => {
                if !self.spend(runs.len()) {
                    return None;
                }
                let bytes: usize = runs.iter().map(|run| run.text.len()).sum();
                self.spend_text(bytes)
                    .then(|| Cow::Owned(value.to_plain_string()))
            }
            // These are short.
            _ => Some(Cow::Owned(value.to_plain_string())),
        }
    }

    /// The same as it comes back from a file.
    fn saved_text<'a>(&mut self, value: &'a CellValue) -> Option<Cow<'a, str>> {
        let text = self.text(value)?;
        let paid = match value {
            CellValue::Text(_) | CellValue::RichText(_) => text.len(),
            _ => return Some(text),
        };
        let kept = match without_lost(&text) {
            Cow::Borrowed(_) => return Some(text),
            Cow::Owned(kept) => kept,
        };
        self.settle_text(paid, kept.len())
            .then_some(Cow::Owned(kept))
    }

    fn take(&mut self, range: MergedRange) {
        if !self.spend(size_of(range).0 as usize) {
            self.is_full = true;
            return;
        }
        for row in range.start_row..=range.end_row {
            self.taken.insert((row, range.start_col), range.end_col);
        }
    }

    /// The cells of a formula, if nothing else is there. Values can be in them.
    fn free(&mut self, sheet: &Sheet, at: At, (rows, cols): (u32, u32)) -> Option<MergedRange> {
        let range = MergedRange {
            start_row: at.0,
            start_col: at.1,
            end_row: at.0.checked_add(rows.checked_sub(1)?)?,
            end_col: at.1.checked_add(cols.checked_sub(1)?)?,
        };
        if range.end_row > self.last.0 || range.end_col > self.last.1 {
            return None;
        }
        if (rows, cols) == (1, 1) {
            // Another one that has this cell in it finds its formula.
            return Some(range);
        }
        let cells = (rows as usize).checked_mul(cols as usize)?;
        let others = sheet.merged_cells.len() + sheet.tables.len() + self.doubted.len();
        if cells > MAX_RANGE_EDIT_CELLS || !self.spend(cells + others) || self.is_full {
            return None;
        }
        let has_others = sheet.merged_cells.iter().any(|&other| meet(other, range))
            || sheet.tables.iter().any(|table| meet(table.range, range))
            || self.doubted.iter().any(|&other| meet(other, range));
        let is_taken = |row: u32| {
            // Those in one row do not meet, so the last one that begins in time is enough.
            let mut before = self.taken.range((row, 0)..=(row, range.end_col));
            before.next_back().is_some_and(|(_, &end)| end >= at.1)
        };
        if has_others || (range.start_row..=range.end_row).any(is_taken) {
            return None;
        }
        let has_formula = |row: u32, col: u32| {
            let cell = sheet.cells.look(&(row, col));
            (row, col) != at && cell.is_some_and(|cell| cell.formula.is_some())
        };
        let has_formula = (range.start_row..=range.end_row)
            .any(|row| (range.start_col..=range.end_col).any(|col| has_formula(row, col)));
        (!has_formula).then_some(range)
    }

    /// The hash of the results in the other cells, with their links. Before a book is saved it is
    /// there, and the hash is the one of what its file gives back. `written` is that of
    /// [`Found`]. There is none if something else wrote one of them.
    fn results(
        &mut self,
        sheet: &Sheet,
        range: MergedRange,
        saved: Option<&Workbook>,
        written: &HashMap<At, Written>,
    ) -> Option<Hash> {
        let mut hash = Sha256::new();
        hash.update(b"results\0");
        hash.update(self.place?);
        let (rows, cols) = size_of(range);
        for number in [range.start_row, range.start_col, rows, cols] {
            hash.update(number.to_le_bytes());
        }
        let mut add = |kind: u8, text: &str| {
            hash.update([kind]);
            hash.update((text.len() as u64).to_le_bytes());
            hash.update(text.as_bytes());
        };
        for row in range.start_row..=range.end_row {
            for col in range.start_col..=range.end_col {
                if range.is_anchor(row, col) {
                    continue;
                }
                let Some(cell) = sheet.cells.look(&(row, col)) else {
                    add(0, "");
                    continue;
                };
                let written = written.get(&(row, col));
                let form = written.and_then(|written| written.value.as_ref());
                if matches!(form, Some(Form::Other)) {
                    return None;
                }
                // What the file has as the text of this cell, if the value is not read yet.
                let mut text = None;
                match &cell.value {
                    CellValue::Empty => add(0, ""),
                    CellValue::Bool(is_true) => add(1, if *is_true { "1" } else { "0" }),
                    CellValue::Number(number) => {
                        // Both are short.
                        let day: Option<Cow<str>> = match (saved, form) {
                            (Some(wb), _) => iso_date(wb, &cell, *number).map(Cow::Owned),
                            (None, Some(Form::Day(day))) => Some(Cow::Borrowed(day.text())),
                            (None, _) => None,
                        };
                        match day {
                            Some(day) => add(DAY, &day),
                            None => add(NUMBER, &crate::write::number(*number)),
                        }
                    }
                    value if saved.is_some() => {
                        let text = text.insert(self.saved_text(value)?);
                        // An error is a text in the file, and a text like one is an error then.
                        // It keeps its letters here.
                        let is_error = CellError::from_code(text).is_some();
                        add(if is_error { ERROR } else { TEXT }, text);
                    }
                    // Here it is what it is. Another program can write a text that looks like an
                    // error, and that is no result of the formula.
                    CellValue::Error(error) => match form {
                        Some(Form::Error(text)) => {
                            if !self.spend_text(text.len()) {
                                return None;
                            }
                            add(ERROR, text);
                        }
                        _ => add(ERROR, error.as_str()),
                    },
                    value => add(TEXT, &self.text(value)?),
                }
                if let Some(link) = &cell.hyperlink {
                    if saved.is_none() {
                        let text = link.display.as_deref().unwrap_or_default();
                        if !self.spend_text(link.target.len() + text.len()) {
                            return None;
                        }
                        let address = written.and_then(|written| written.link)?;
                        add(LINK, &hex(&address));
                        add(LINK, text);
                        continue;
                    }
                    // A file has the value as the text of the link, and no other one.
                    let text = match text {
                        Some(text) => text,
                        None => self.saved_text(&cell.value)?,
                    };
                    let bytes = link.target.len() + text.len();
                    if !self.spend_text(bytes) {
                        return None;
                    }
                    let address = link_address(link);
                    let address = without_lost(&address);
                    // The one who reads pays for what the cell has then.
                    let target = link_target(&address);
                    if !self.settle_text(bytes, target.len() + text.len()) {
                        return None;
                    }
                    add(LINK, &hex(&hash_of_link(&address)));
                    add(LINK, &text);
                }
            }
        }
        Some(finish(hash))
    }

    /// What is written about a formula with several cells, as attributes of its cell.
    pub(crate) fn attributes(
        &mut self,
        wb: &Workbook,
        sheet: &Sheet,
        at: At,
        cell: &Cell,
    ) -> String {
        let has_several = cell.spill.is_some() || cell.array_range.is_some();
        let Some(formula) = cell.formula.as_deref().filter(|_| has_several) else {
            return String::new();
        };
        if DataTable::of(cell).is_some() {
            return String::new();
        }
        if cell.spill.is_none() {
            let Some(&range) = self.fixed.get(&at) else {
                return String::new();
            };
            let (rows, cols) = size_of(range);
            return format!(r#" table:{COLS}="{cols}" table:{ROWS}="{rows}""#);
        }
        let range = cell.array_range.filter(|range| {
            range.is_anchor(at.0, at.1) && range.end_row >= at.0 && range.end_col >= at.1
        });
        let range = range.and_then(|range| self.free(sheet, at, size_of(range)));
        let range = range.filter(|&range| size_of(range) != (1, 1));
        let found = range.and_then(|range| {
            let results = self.results(sheet, range, Some(wb), &HashMap::new())?;
            Some((range, results))
        });
        let written = expression(formula, false);
        let mut claim = Claim {
            rows: 1,
            cols: 1,
            formula: hash_of(&convert_ods_formula(&without_lost(&written))),
            results: None,
        };
        if let Some((range, results)) = found {
            self.take(range);
            (claim.rows, claim.cols) = size_of(range);
            claim.results = Some(results);
        }
        format!(r#" jadawel:{MARK}="{}""#, claim.text())
    }

    /// Give the formulas of a sheet their cells back. All of its cells are there. `is_only` if no
    /// other sheet of the file has the same name.
    pub(crate) fn apply(&mut self, sheet: &mut Sheet, found: &Found, is_only: bool) {
        if found.arrays.is_empty() {
            return;
        }
        let is_known = found.is_named && is_only && self.spend_text(sheet.name.len());
        self.place = is_known.then(|| hash_of_sheet(&sheet.name));
        let is_open = |at: &At| {
            let cell = sheet.cells.get(at);
            cell.is_some_and(|cell| cell.array_range.is_none() && cell.formula.is_some())
        };
        let sizes = found.arrays.iter().filter_map(|&(at, array)| match array {
            Array::Fixed(rows, cols) if is_open(&at) => Some((at, (rows, cols))),
            _ => None,
        });
        self.reserve(sheet, sizes);
        for &(at, array) in &found.arrays {
            if let Array::Doubted(rows, cols) = array {
                self.doubted.push(cells_from(at, (rows, cols)));
            }
        }
        for (at, &range) in &self.fixed {
            if let Some(cell) = sheet.cells.get_mut(at) {
                cell.array_range = Some(range);
                cell.spill = None;
            }
        }
        let (mut filling, mut without_cells) = (0_usize, 0_usize);
        for &(at, array) in &found.arrays {
            let Array::Filling(claim) = array else {
                continue;
            };
            let cell = sheet.cells.get(&at);
            let cell = cell.filter(|cell| cell.array_range.is_none());
            let formula = cell.and_then(|cell| cell.formula.as_deref());
            if formula.is_none_or(|formula| hash_of(formula) != claim.formula) {
                continue;
            }
            let range = claim.results.and_then(|results| {
                let range = self.free(sheet, at, (claim.rows, claim.cols))?;
                let now = self.results(sheet, range, None, &found.written)?;
                (now == results).then_some(range)
            });
            filling += 1;
            without_cells += usize::from(claim.results.is_some() && range.is_none());
            if let Some(range) = range {
                self.take(range);
            }
            if let Some(cell) = sheet.cells.get_mut(&at) {
                cell.array_range = range;
                cell.spill = Some(Spill::default().into());
            }
        }
        tracing::debug!(
            found = found.arrays.len(),
            fixed = self.fixed.len(),
            doubted = self.doubted.len(),
            filling,
            without_cells,
            "read formulas with several cells"
        );
    }
}

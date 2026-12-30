// SPDX-License-Identifier: MPL-2.0
//! Workbooks with more cells than an attachment may have.
#![allow(dead_code)]
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use jadawel_core::model::CellValue;
use jadawel_core::parser::check_saved;
use jadawel_core::{EditSession, SecurityLimits, Workbook};
use zip::write::SimpleFileOptions;

use crate::package::{Package, MAIN, SALES};

pub const COLUMNS: [&str; 5] = ["A", "B", "C", "D", "E"];

/// Rows of five numbers that make a million cells. A debug build takes too long for that,
/// so it has 650,000: more cells, and more nodes of XML, than the strict limits allow.
pub fn million() -> u32 {
    if cfg!(debug_assertions) {
        130_000
    } else {
        200_000
    }
}

/// Rows of five numbers, from `row` on. The first number is `start`, and each cell and
/// each row has one more.
pub fn numbers(row: u32, count: u32, start: u32) -> String {
    let mut xml = String::with_capacity(count as usize * 200);
    for i in 0..count {
        let row = row + i;
        write!(xml, "<row r=\"{row}\">").unwrap();
        for (more, column) in (0..).zip(COLUMNS) {
            let value = start + i + more;
            write!(xml, "<c r=\"{column}{row}\" t=\"n\"><v>{value}</v></c>").unwrap();
        }
        xml.push_str("</row>");
    }
    xml
}

/// The parts as they are, without the time that packing them takes.
pub fn stored(package: &Package) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (path, data) in &package.parts {
        zip.start_file(path, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// The file that [`package`] makes of these rows of five numbers from zero on. Its sheet is
/// packed while it is made, so that no program needs room for all of its text.
pub fn packed_numbers(rows: u32) -> Vec<u8> {
    let mut package = package("|");
    let sheet = package.parts.remove(SALES).unwrap();
    let sheet = String::from_utf8(sheet).unwrap();
    let (before, after) = sheet.split_once('|').unwrap();
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    for (path, data) in &package.parts {
        zip.start_file(path, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.start_file(SALES, options).unwrap();
    zip.write_all(before.as_bytes()).unwrap();
    for first in (0..rows).step_by(1_000) {
        let some = numbers(first + 1, (rows - first).min(1_000), first);
        zip.write_all(some.as_bytes()).unwrap();
    }
    zip.write_all(after.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

/// A workbook whose first sheet has these rows.
pub fn package(rows: &str) -> Package {
    let mut package = Package::new();
    let sheet = format!("<worksheet xmlns=\"{MAIN}\"><sheetData>{rows}</sheetData></worksheet>");
    package.parts.insert(SALES.into(), sheet.into_bytes());
    package
}

pub fn open(bytes: &[u8], name: &str) -> EditSession {
    EditSession::open(bytes, Some(name), &SecurityLimits::desktop()).unwrap()
}

pub fn number(wb: &Workbook, sheet: usize, row: u32, col: u32) -> f64 {
    match wb.sheets[sheet].get_cell(row, col).map(|cell| &cell.value) {
        Some(CellValue::Number(number)) => *number,
        other => panic!("({row}, {col}) has {other:?}"),
    }
}

pub fn count(wb: &Workbook) -> usize {
    wb.sheets.iter().map(|sheet| sheet.cells.len()).sum()
}

/// Shown in the log of CI, also when nothing failed.
pub fn log(text: std::fmt::Arguments<'_>) {
    let line = format!("{text}\n");
    std::io::stderr().lock().write_all(line.as_bytes()).unwrap();
}

/// The most memory that this program has had so far must be less than half a gigabyte. Only
/// Linux tells.
pub fn check_memory(what: &str) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let most = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    let Some(most) = most else {
        assert_ne!(std::env::consts::OS, "linux", "peak memory not known");
        return;
    };
    let most: u64 = most.trim().trim_end_matches(" kB").parse().unwrap();
    log(format_args!("{what}: at most {most} KiB of memory"));
    assert!(most < 512 * 1024, "{what}: {most} KiB");
}

/// The sum of all numbers in `rows` rows of [`numbers`] that start with zero.
fn sum_of(rows: u32) -> f64 {
    let rows = f64::from(rows);
    5. * rows * (rows - 1.) / 2. + 10. * rows
}

/// Save a sheet whose first column is empty as `.ods`, and open it again. The other five
/// columns have the numbers of [`numbers`].
pub fn sparse_ods_round_trip(rows: u32) {
    let mut wb = Workbook::new("sparse", jadawel_core::SourceFormat::Ods);
    let mut sheet = jadawel_core::Sheet::new("Numbers");
    for row in 0..rows {
        for col in 0..5 {
            let value = CellValue::Number(f64::from(row + col));
            let cell = jadawel_core::Cell {
                value,
                ..Default::default()
            };
            sheet.set_cell(row, col + 1, cell);
        }
    }
    wb.sheets.push(sheet);
    let mut s = EditSession::from_workbook_with_limits(wb, &SecurityLimits::desktop());
    s.set_cell_input(0, 0, 7, &format!("=SUM(A1:F{rows})"))
        .unwrap();
    assert_eq!(number(s.workbook(), 0, 0, 7), sum_of(rows));
    let cells = rows as usize * 5 + 1;
    let start = std::time::Instant::now();
    let saved = jadawel_core::write_ods(s.workbook()).unwrap();
    let written = start.elapsed();
    // An app has the workbook open while it checks what it saved.
    let start = std::time::Instant::now();
    check_saved(&saved, "sparse.ods", cells, &SecurityLimits::desktop()).unwrap();
    let checked = start.elapsed();
    drop(s);
    let start = std::time::Instant::now();
    let mut again = open(&saved, "sparse.ods");
    let opened = start.elapsed();
    drop(saved);
    let wb = again.workbook();
    assert_eq!(count(wb), cells);
    for row in [0, 1, rows / 3, rows / 2, rows - 1] {
        assert!(wb.sheets[0].get_cell(row, 0).is_none());
        for col in 0..5 {
            assert_eq!(number(wb, 0, row, col + 1), f64::from(row + col));
        }
    }
    assert_eq!(number(wb, 0, 0, 7), sum_of(rows));
    // All numbers that were read, and not the result of the file.
    again.set_cell_input(0, rows - 1, 5, "0").unwrap();
    let less = sum_of(rows) - f64::from(rows + 3);
    assert_eq!(number(again.workbook(), 0, 0, 7), less);
    log(format_args!(
        "{cells} cells of .ods: saved in {written:?}, checked in {checked:?}, opened in {opened:?}"
    ));
}

/// Open, edit, undo, redo, save and open again, with `rows` rows of five numbers and their
/// sum.
pub fn round_trip(rows: u32) {
    let file = packed_numbers(rows);
    let start = std::time::Instant::now();
    let mut s = open(&file, "large.xlsx");
    let opened = start.elapsed();
    drop(file);
    // The Arabic sheet beside it has ten rows of two numbers.
    let cells = rows as usize * 5 + 1;
    assert_eq!(count(s.workbook()), cells + 19);
    let start = std::time::Instant::now();
    s.set_cell_input(0, 0, 6, &format!("=SUM(A1:E{rows})"))
        .unwrap();
    let added = start.elapsed();
    assert_eq!(number(s.workbook(), 0, 0, 6), sum_of(rows));

    let (row, before) = (rows / 2, s.workbook().sheets[0].cells.clone());
    let start = std::time::Instant::now();
    s.set_cell_input(0, row, 2, "-7").unwrap();
    let edited = start.elapsed();
    assert_eq!(number(s.workbook(), 0, row, 2), -7.);
    let sum = sum_of(rows) - f64::from(row + 2) - 7.;
    assert_eq!(number(s.workbook(), 0, 0, 6), sum);
    assert!(s.undo());
    assert!(s.workbook().sheets[0].cells == before);
    drop(before);
    assert!(s.redo());
    assert_eq!(number(s.workbook(), 0, row, 2), -7.);

    let start = std::time::Instant::now();
    let saved = jadawel_core::write_xlsx(s.workbook()).unwrap();
    let written = start.elapsed();
    let start = std::time::Instant::now();
    check_saved(&saved, "large.xlsx", cells + 20, &SecurityLimits::desktop()).unwrap();
    let checked = start.elapsed();
    let start = std::time::Instant::now();
    let again = open(&saved, "large.xlsx");
    let reopened = start.elapsed();
    assert_eq!(count(again.workbook()), cells + 20);
    assert_eq!(number(again.workbook(), 0, 0, 6), sum);
    assert!(again.workbook().sheets[0].cells == s.workbook().sheets[0].cells);
    log(format_args!(
        "{cells} cells: opened in {opened:?}, a sum of all in {added:?}, edited in \
         {edited:?}, saved in {written:?}, checked in {checked:?}, \
         opened again in {reopened:?}"
    ));
}

// SPDX-License-Identifier: MPL-2.0
//! Workbooks with more cells than an attachment may have.
#![allow(dead_code)]
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use jadawel_core::model::CellValue;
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

/// Open, edit, undo, redo, save and open again, with `rows` rows of five numbers.
pub fn round_trip(rows: u32) {
    let file = stored(&package(&numbers(1, rows, 0)));
    let start = std::time::Instant::now();
    let mut s = open(&file, "large.xlsx");
    let opened = start.elapsed();
    drop(file);
    let cells = rows as usize * 5;
    // The Arabic sheet beside it has ten rows of two numbers.
    assert_eq!(count(s.workbook()), cells + 20);

    let (row, before) = (rows / 2, s.workbook().sheets[0].cells.clone());
    let start = std::time::Instant::now();
    s.set_cell_input(0, row, 2, "-7").unwrap();
    let edited = start.elapsed();
    assert_eq!(number(s.workbook(), 0, row, 2), -7.);
    assert!(s.undo());
    assert!(s.workbook().sheets[0].cells == before);
    drop(before);
    assert!(s.redo());
    assert_eq!(number(s.workbook(), 0, row, 2), -7.);

    let start = std::time::Instant::now();
    let saved = jadawel_core::write_xlsx(s.workbook()).unwrap();
    let written = start.elapsed();
    let start = std::time::Instant::now();
    let again = open(&saved, "large.xlsx");
    let reopened = start.elapsed();
    assert_eq!(count(again.workbook()), cells + 20);
    assert!(again.workbook().sheets[0].cells == s.workbook().sheets[0].cells);
    log(format_args!(
        "{cells} cells: opened in {opened:?}, edited in {edited:?}, saved in {written:?}, \
         opened again in {reopened:?}"
    ));
}

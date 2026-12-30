// SPDX-License-Identifier: MPL-2.0
//! More cells for the app do not mean fewer limits, and an attachment keeps its own.
mod large;
mod package;

use jadawel_core::{parse_bytes, EditSession, JadawelError, SecurityLimits, Workbook};
use large::{numbers, package, stored};
use package::SALES;

fn refused(bytes: &[u8], name: &str, limits: &SecurityLimits) -> String {
    match parse_bytes(bytes, Some(name), limits) {
        Err(JadawelError::SecurityLimit(message)) => message,
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("{name} was opened"),
    }
}

#[test]
fn attachment_default_limits_stay_strict() {
    let (usual, attachment) = (SecurityLimits::default(), SecurityLimits::attachment());
    assert_eq!(format!("{usual:?}"), format!("{attachment:?}"));
    assert_eq!(usual.max_materialized_cells, 500_000);
    assert_eq!(usual.max_xml_nodes, 2_000_000);
    assert_eq!(usual.max_streamed_nodes, 2_000_000);
    assert_eq!(usual.max_input_bytes, 64 << 20);
    assert_eq!(usual.max_entry_uncompressed_bytes, 32 << 20);
    assert_eq!(usual.max_total_uncompressed_bytes, 128 << 20);
    assert_eq!(usual.max_materialized_bytes, 64 << 20);

    let file = stored(&package(&numbers(1, 100_001, 0)));
    let message = refused(&file, "large.xlsx", &attachment);
    assert!(message.contains("500000"), "{message}");
    // Nor can one grow past them when it is edited.
    let file = stored(&package(&numbers(1, 99_996, 0)));
    let mut s = EditSession::open(&file, Some("large.xlsx"), &attachment).unwrap();
    assert!(s.set_cell_input(0, 0, 9, "1").is_err());
    assert!(s.set_cell_input(0, 0, 0, "1").is_ok());
}

#[test]
fn desktop_limits_are_larger_and_still_there() {
    let (usual, desktop) = (SecurityLimits::default(), SecurityLimits::desktop());
    assert!(desktop.max_materialized_cells >= 2_000_000);
    assert!(desktop.max_materialized_cells <= 8_000_000);
    assert!(desktop.max_total_uncompressed_bytes <= 512 << 20);
    assert!(desktop.max_entry_uncompressed_bytes <= 256 << 20);
    assert!(desktop.max_materialized_bytes <= 128 << 20);
    assert_eq!(desktop.max_compression_ratio, usual.max_compression_ratio);
    assert_eq!(desktop.max_xml_depth, usual.max_xml_depth);
    assert_eq!(desktop.max_xml_nodes, usual.max_xml_nodes);
    assert_eq!(desktop.max_zip_entries, usual.max_zip_entries);
    assert_eq!(desktop.max_ods_repeat_work, usual.max_ods_repeat_work);
    assert_eq!(desktop.max_row_index, usual.max_row_index);
    assert_eq!(desktop.max_col_index, usual.max_col_index);
}

#[test]
fn explicit_small_cell_limit_still_rejects() {
    let small = SecurityLimits {
        max_materialized_cells: 50,
        ..SecurityLimits::desktop()
    };
    let csv = "1,2,3\n".repeat(17);
    refused(csv.as_bytes(), "a.csv", &small);
    refused(&stored(&package(&numbers(1, 11, 0))), "a.xlsx", &small);
    // The same for a sheet that is read in parts.
    refused(&stored(&package(&numbers(1, 60_000, 0))), "a.xlsx", &small);
}

/// The most cells of this workbook are the ones that it was opened with.
#[test]
fn a_session_takes_the_limits_it_is_given() {
    let mut book = Workbook::new("a", jadawel_core::SourceFormat::Xlsx);
    let mut sheet = jadawel_core::Sheet::new("a");
    for row in 0..500_000 {
        let value = jadawel_core::CellValue::Number(1.);
        let cell = jadawel_core::Cell {
            value,
            ..Default::default()
        };
        sheet.set_cell(row, 0, cell);
    }
    book.sheets.push(sheet);
    let mut strict = EditSession::from_workbook(book.clone());
    let error = strict.set_cell_input(0, 0, 1, "1").unwrap_err();
    assert!(matches!(error, JadawelError::SecurityLimit(_)));
    let mut wide = EditSession::from_workbook_with_limits(book, &SecurityLimits::desktop());
    wide.set_cell_input(0, 0, 1, "1").unwrap();
    assert_eq!(wide.workbook().sheets[0].cells.len(), 500_001);
}

#[test]
fn high_payload_workbook_rejected_before_allocation() {
    let text = "ن".repeat(1_000);
    let row = |row: u32| {
        format!(r#"<row r="{row}"><c r="A{row}" t="inlineStr"><is><t>{text}</t></is></c></row>"#)
    };
    let rows: String = (1..=5_000).map(row).collect();
    let file = stored(&package(&rows));
    let desktop = SecurityLimits::desktop();
    assert!(parse_bytes(&file, Some("a.xlsx"), &desktop).is_ok());
    let tight = SecurityLimits {
        max_materialized_bytes: 1 << 20,
        ..desktop.clone()
    };
    refused(&file, "a.xlsx", &tight);
    let tight = SecurityLimits {
        max_entry_uncompressed_bytes: 4 << 20,
        ..desktop.clone()
    };
    refused(&file, "a.xlsx", &tight);

    // Zeros that unpack to a hundred times their size and more.
    let mut bomb = package("");
    let rows = "<row/>".repeat(1 << 20);
    bomb.parts.insert(SALES.into(), rows.into_bytes());
    let message = refused(&bomb.bytes(), "a.xlsx", &desktop);
    assert!(message.contains("ratio"), "{message}");
}

#[test]
fn a_sheet_that_is_read_in_parts_is_checked_whole() {
    let desktop = SecurityLimits::desktop();
    let rows = numbers(1, 60_000, 0);
    let check = |xml: String, limits: &SecurityLimits| {
        let mut file = package("");
        file.parts.insert(SALES.into(), xml.into_bytes());
        parse_bytes(&stored(&file), Some("a.xlsx"), limits)
    };
    let sheet = |before: &str, rows: &str, after: &str| {
        let main = package::MAIN;
        format!(
            r#"{before}<worksheet xmlns="{main}"><sheetData>{rows}</sheetData>{after}</worksheet>"#
        )
    };
    assert!(check(sheet("", &rows, ""), &desktop).is_ok());
    // A few nodes less than there are.
    let few = SecurityLimits {
        max_xml_nodes: 500_000,
        max_streamed_nodes: 500_000,
        ..desktop.clone()
    };
    let deep = "<a>".repeat(200) + &"</a>".repeat(200);
    let wide: String = (0..5_000).map(|n| format!(" a{n}=\"\"")).collect();
    let entity = r#"<!DOCTYPE a [<!ENTITY b "c">]>"#;
    for (xml, limits) in [
        (sheet("", &rows, ""), &few),
        (sheet(entity, &rows, ""), &desktop),
        (sheet("", &format!("{rows}<row>{deep}</row>"), ""), &desktop),
        (sheet("", &format!("{rows}<row{wide}/>"), ""), &desktop),
        (sheet("", &rows, &deep), &desktop),
    ] {
        let result = check(xml, limits);
        assert!(matches!(result, Err(JadawelError::SecurityLimit(_))));
    }
    // One that is cut off, or has an end too many, is damaged.
    for xml in [
        sheet("", &rows[..rows.len() - 9], ""),
        sheet("", &format!("{rows}</row>"), ""),
        sheet("", &format!("{rows}<row><c></row>"), ""),
    ] {
        assert!(check(xml, &desktop).is_err());
    }
}

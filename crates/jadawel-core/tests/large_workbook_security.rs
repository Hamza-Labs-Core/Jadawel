// SPDX-License-Identifier: MPL-2.0
//! More cells for the app do not mean fewer limits, and an attachment keeps its own.
mod large;
mod package;

use jadawel_core::calculation::{Calculation, Mode};
use jadawel_core::model::MergedRange;
use jadawel_core::parser::check_saved;
use jadawel_core::{
    parse_bytes, write_delimited, write_fods, write_markdown, write_ods, write_xlsx, Cell,
    CellValue, Clip, CsvExportOptions, EditSession, JadawelError, MarkdownExportOptions, PasteMode,
    SecurityLimits, Sheet, SourceFormat, Workbook,
};
use large::{numbers, package, stored};
use package::{Package, MAIN, REL, SALES};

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
    // Every cell of a sheet counts as work, also one that is not repeated.
    assert_eq!(usual.max_ods_repeat_work, 2_000_000);
    assert!(desktop.max_ods_repeat_work >= 2 * desktop.max_materialized_cells);
    assert!(desktop.max_ods_repeat_work <= 16_000_000);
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

/// Limits that a program chose itself are the ones for editing too, however small they are.
#[test]
fn explicit_small_cell_limit_enforced_during_editing() {
    let small = SecurityLimits {
        max_materialized_cells: 50,
        ..SecurityLimits::default()
    };
    let small_desktop = SecurityLimits {
        max_materialized_cells: 50,
        ..SecurityLimits::desktop()
    };
    // The Arabic sheet of this package has twenty cells.
    let xlsx = stored(&package(&numbers(1, 6, 0)));
    let csv = "1,2,3,4,5\n".repeat(10);
    let mut sessions = Vec::new();
    for limits in [&small, &small_desktop] {
        for (bytes, name) in [(&xlsx[..], "a.xlsx"), (csv.as_bytes(), "a.csv")] {
            let s = EditSession::open(bytes, Some(name), limits).unwrap();
            let book = s.workbook().clone();
            sessions.push(s);
            sessions.push(EditSession::from_workbook_with_limits(book, limits));
        }
    }
    for mut s in sessions {
        assert_eq!(large::count(s.workbook()), 50);
        let (before, revision) = (s.workbook().clone(), s.revision());
        for text in ["1", "نص", "=A1+1", "=SEQUENCE(3)"] {
            let refused = s.set_cell_input(0, 40, 0, text);
            assert!(matches!(refused, Err(JadawelError::SecurityLimit(_))));
            assert!(s.workbook().sheets[0].cells == before.sheets[0].cells);
            assert_eq!((s.revision(), s.can_undo()), (revision, false));
        }
        // The cells that are there can change, and one that goes makes room.
        s.set_cell_input(0, 0, 0, "7").unwrap();
        s.set_cell_input(0, 0, 1, "").unwrap();
        s.set_cell_input(0, 40, 0, "8").unwrap();
        assert!(s.set_cell_input(0, 41, 0, "9").is_err());
        assert_eq!(large::count(s.workbook()), 50);
        assert_eq!(large::number(s.workbook(), 0, 40, 0), 8.);
    }
}

/// The text of a link can be much larger than the cell, and the history keeps it.
#[test]
fn hyperlink_undo_history_accounts_for_payload_bytes() {
    const LINKS: u32 = 20;
    // A small workbook is kept whole, and only the changed cells of a large one.
    for rows in [LINKS, 150_000] {
        let mut book = Workbook::new("a", jadawel_core::SourceFormat::Xlsx);
        let mut sheet = jadawel_core::Sheet::new("a");
        for row in 0..rows {
            let long = |part: u32| (row < LINKS && row % 3 == part).then(|| "x".repeat(2 << 20));
            let link = jadawel_core::model::Hyperlink {
                target: long(0)
                    .unwrap_or_else(|| "https://example.com/".into())
                    .into(),
                display: long(1).map(Into::into),
                tooltip: long(2).map(Into::into),
                is_external: true,
            };
            let cell = jadawel_core::Cell {
                value: jadawel_core::CellValue::Number(1.),
                hyperlink: (row < LINKS).then(|| std::sync::Arc::new(link)),
                ..Default::default()
            };
            sheet.set_cell(row, 0, cell);
        }
        book.sheets.push(sheet);
        let mut s = EditSession::from_workbook(book);
        for row in 0..LINKS {
            s.set_hyperlink(0, row, 0, None, "").unwrap();
        }
        let mut steps = 0;
        while s.undo() {
            steps += 1;
        }
        // The history has room for sixteen megabytes.
        assert!((1..=8).contains(&steps), "{steps} steps with {rows} rows");
        let cells = &s.workbook().sheets[0].cells;
        let links = cells.values().filter(|cell| cell.hyperlink.is_some());
        assert_eq!(links.count(), steps);
    }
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
    // The text is no text any more, long after the first rows.
    let mut file = package("");
    let mut xml = sheet("", &rows, "").into_bytes();
    let last = xml.len() - 40;
    xml[last] = 0xff;
    file.parts.insert(SALES.into(), xml);
    let result = parse_bytes(&stored(&file), Some("a.xlsx"), &desktop);
    assert!(matches!(result, Err(JadawelError::MalformedXml { .. })));
    // One that is cut off, or has an end too many, is damaged.
    for xml in [
        sheet("", &rows[..rows.len() - 9], ""),
        sheet("", &format!("{rows}</row>"), ""),
        sheet("", &format!("{rows}<row><c></row>"), ""),
    ] {
        assert!(check(xml, &desktop).is_err());
    }
}

/// A workbook that is said to have so many cells is not opened again after it was saved.
const MANY: usize = 500_001;

/// Whether a file opens. The check of a large saved file must say the same.
fn opens(bytes: &[u8], name: &str, limits: &SecurityLimits) -> bool {
    let opened = parse_bytes(bytes, Some(name), limits).map(drop);
    match (opened, check_saved(bytes, name, MANY, limits)) {
        (Ok(()), Ok(())) => true,
        (Err(JadawelError::SecurityLimit(_)), Err(JadawelError::SecurityLimit(_))) => false,
        (opened, checked) => panic!("{name} was read: {opened:?}, and checked: {checked:?}"),
    }
}

/// The smallest limit that a file opens with. On the way there, many are tried.
fn least(bytes: &[u8], name: &str, set: fn(&mut SecurityLimits, usize)) -> usize {
    let (mut low, mut high) = (0, 100_000);
    while low < high {
        let middle = (low + high) / 2;
        let mut limits = SecurityLimits::desktop();
        set(&mut limits, middle);
        if opens(bytes, name, &limits) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// How many bytes of text a file needs.
fn text_in(bytes: &[u8], name: &str) -> usize {
    least(bytes, name, |limits, most| {
        limits.max_materialized_bytes = most;
    })
}

/// How many cells and bytes of text a file needs.
fn needs(bytes: &[u8], name: &str) -> (usize, usize) {
    let cells = least(bytes, name, |limits, most| {
        limits.max_materialized_cells = most;
    });
    (cells, text_in(bytes, name))
}

/// An OpenDocument spreadsheet with these rows, as a package and as one file.
fn open_document(rows: &str, after: &str) -> [(Vec<u8>, &'static str); 2] {
    let ns = "urn:oasis:names:tc:opendocument:xmlns";
    let document = |root: &str| {
        let text = format!(
            r#"<office:{root} xmlns:office="{ns}:office:1.0" xmlns:table="{ns}:table:1.0" xmlns:text="{ns}:text:1.0" xmlns:style="{ns}:style:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:dc="http://purl.org/dc/elements/1.1/"><office:automatic-styles><style:style style:name="s" style:family="table-cell"/></office:automatic-styles><office:body><office:spreadsheet><table:table table:name="a">{rows}</table:table>{after}</office:spreadsheet></office:body></office:{root}>"#
        );
        text.into_bytes()
    };
    let package = Package {
        parts: [("content.xml".to_owned(), document("document-content"))].into(),
    };
    [
        (stored(&package), "a.ods"),
        (document("document"), "a.fods"),
    ]
}

/// The sheet of an Excel workbook with these rows, and with something after them.
fn excel_sheet(before: &str, rows: &str, after: &str) -> Vec<u8> {
    let mut file = package("");
    let sheet = format!(
        r#"<worksheet xmlns="{MAIN}">{before}<sheetData>{rows}</sheetData>{after}</worksheet>"#
    );
    file.parts.insert(SALES.into(), sheet.into_bytes());
    stored(&file)
}

/// One text that all cells share takes no room in an Excel workbook. Every other format has
/// it in each cell, and then it is too much to open.
#[test]
fn check_saved_rejects_unreopenable_large_files() {
    let desktop = SecurityLimits {
        // This is about what the texts take, not about how well they can be packed.
        max_compression_ratio: f64::MAX,
        ..SecurityLimits::desktop()
    };
    let tight = SecurityLimits {
        max_materialized_bytes: 1 << 20,
        ..desktop.clone()
    };
    let shared: std::sync::Arc<str> = "ن".repeat(135).into();
    let mut sheet = Sheet::new("a");
    for row in 0..20_000 {
        let cell = Cell {
            value: CellValue::Text(shared.clone()),
            ..Cell::default()
        };
        sheet.set_cell(row, 0, cell);
    }
    let mut book = Workbook::new("a", SourceFormat::Xlsx);
    book.sheets.push(sheet);
    assert!(opens(&write_xlsx(&book).unwrap(), "a.xlsx", &tight));
    let tabs = CsvExportOptions {
        delimiter: b'\t',
        ..CsvExportOptions::default()
    };
    let commas = CsvExportOptions::default();
    let markdown = write_markdown(&book, 0, MarkdownExportOptions::default());
    for (bytes, name) in [
        (write_ods(&book), "a.ods"),
        (write_fods(&book), "a.fods"),
        (write_delimited(&book, 0, commas), "a.csv"),
        (write_delimited(&book, 0, tabs), "a.tsv"),
        (markdown, "a.md"),
    ] {
        let bytes = bytes.unwrap();
        let message = refused(&bytes, name, &tight);
        assert!(message.contains("bytes"), "{name}: {message}");
        assert!(!opens(&bytes, name, &tight), "{name}");
        assert!(opens(&bytes, name, &desktop), "{name}");
        // Nor does one that is a byte too large.
        if !name.ends_with(".ods") {
            let small = SecurityLimits {
                max_input_bytes: bytes.len() as u64 - 1,
                ..desktop.clone()
            };
            assert!(!opens(&bytes, name, &small), "{name}");
        }
    }
}

/// More cells than are opened a second time, and exactly as many as there may be.
#[test]
fn check_saved_accepts_large_files_up_to_their_limits() {
    let xlsx = stored(&package(&numbers(1, 100_001, 0)));
    let text =
        r#"<table:table-cell office:value-type="string"><text:p>نص</text:p></table:table-cell>"#;
    let row = format!("<table:table-row>{}</table:table-row>", text.repeat(5));
    let [(ods, _), _] = open_document(&row.repeat(100_001), "");
    // The Arabic sheet of the package has twenty cells.
    for (bytes, name, cells) in [(xlsx, "a.xlsx", 500_025), (ods, "a.ods", 500_005)] {
        let limits = SecurityLimits {
            max_materialized_cells: cells,
            max_ods_repeat_work: cells,
            ..SecurityLimits::desktop()
        };
        assert!(opens(&bytes, name, &limits), "{name}");
    }
}

#[test]
fn check_saved_counts_open_documents_like_the_reader() {
    let text = |more: &str, inside: &str| {
        format!(
            r#"<table:table-cell office:value-type="string"{more}>{inside}<text:p>نص</text:p></table:table-cell>"#
        )
    };
    let plain = format!("<table:table-row>{}</table:table-row>", text("", ""));
    let wide = text(r#" table:number-columns-repeated="10""#, "");
    let repeated = format!(
        r#"<table:table-row table:number-rows-repeated="100">{wide}<table:table-cell/></table:table-row>"#
    );
    let note =
        "<office:annotation><dc:creator>من</dc:creator><text:p>123456</text:p></office:annotation>";
    let rich = format!(
        "<table:table-row>{}{}</table:table-row>",
        text(r#" table:formula="of:=[.A1]&amp;[.B1]""#, note),
        r##"<table:table-cell office:value-type="string"><text:p><text:a xlink:href="#a.A1">go</text:a></text:p></table:table-cell>"##
    );
    let empty = r#"<table:table-row table:number-rows-repeated="1048000"><table:table-cell table:number-columns-repeated="16384"/></table:table-row>"#;
    let formats = r#"<table:table-row table:number-rows-repeated="50"><table:table-cell table:style-name="s" table:number-columns-repeated="3"/></table:table-row>"#;
    // How many cells, bytes of text and pieces of work the reader finds in them.
    for (rows, expected) in [
        (plain.repeat(300), (300, 1_200, 300)),
        // What is repeated has one text for all its cells.
        (repeated.clone(), (1_000, 4, 200)),
        (format!("{empty}{plain}"), (1, 4, 1)),
        // Only the rows that a sheet has room for.
        (
            format!(
                "{empty}{plain}{}{repeated}",
                empty.replace("1048000", "565")
            ),
            (101, 8, 201),
        ),
        (rich, (2, 29, 2)),
        // Formats are left out where they are too many, but they are work.
        (format!("{plain}{formats}"), (1, 4, 1)),
        (format!("{formats}{plain}"), (1, 4, 51)),
    ] {
        for (bytes, name) in open_document(&rows, "") {
            let (cells, size) = needs(&bytes, name);
            let work = least(&bytes, name, |limits, most| {
                limits.max_ods_repeat_work = most;
            });
            assert_eq!((cells, size, work), expected, "{name}: {rows}");
        }
    }
    // Rows that a filter hides are kept one by one.
    let hidden = plain.replace(
        "<table:table-row>",
        r#"<table:table-row table:visibility="filter">"#,
    );
    let filter = r#"<table:database-ranges><table:database-range table:name="t" table:target-range-address="a.A1:a.A51"><table:filter><table:filter-condition table:field-number="0" table:operator="=" table:value="x"/></table:filter></table:database-range></table:database-ranges>"#;
    let filtered = open_document(&format!("{plain}{}", hidden.repeat(50)), filter);
    // More rows in one group than there may be.
    let grouped = empty.replace("1048000", "1048576");
    let grouped = format!("<table:table-row-group>{grouped}</table:table-row-group>");
    let few = SecurityLimits {
        max_materialized_bytes: 50 * 96,
        ..SecurityLimits::desktop()
    };
    for (bytes, name) in filtered {
        assert!(!opens(&bytes, name, &few), "{name}");
        assert!(opens(&bytes, name, &SecurityLimits::desktop()), "{name}");
    }
    for (bytes, name) in open_document(&grouped, "") {
        assert!(!opens(&bytes, name, &SecurityLimits::desktop()), "{name}");
    }
}

fn text_row(text: &str) -> String {
    format!(
        r#"<table:table-row><table:table-cell office:value-type="string"><text:p>{text}</text:p></table:table-cell></table:table-row>"#
    )
}

fn names(name: &str) -> String {
    format!("<table:named-expressions>{name}</table:named-expressions>")
}

/// A table of an open document, with its filter.
fn database(name: &str, range: &str, filter: &str) -> String {
    format!(
        r#"<table:database-ranges><table:database-range table:name="{name}" table:target-range-address="{range}">{filter}</table:database-range></table:database-ranges>"#
    )
}

#[test]
fn check_saved_counts_names_and_tables_of_open_documents_like_the_reader() {
    // The rows, and what comes after the sheet, for some more text in one place.
    type Parts = fn(&str) -> (String, String);
    let cases: [(Parts, usize); 6] = [
        (
            |more| {
                let name = format!(
                    r#"<table:named-expression table:name="n{more}" table:expression="of:=1"/>"#
                );
                (text_row("x"), names(&name))
            },
            100,
        ),
        (
            |more| {
                let name = format!(
                    r#"<table:named-expression table:name="n" table:expression="of:=&quot;{more}&quot;"/>"#
                );
                (text_row("x"), names(&name))
            },
            100,
        ),
        // A name of the sheet alone.
        (
            |more| {
                let name = format!(
                    r#"<table:named-range table:name="n{more}" table:cell-range-address="$a.$A$1:$a.$B$2"/>"#
                );
                (text_row("x") + &names(&name), String::new())
            },
            100,
        ),
        (
            |more| {
                let table = database(&format!("t{more}"), "a.A1:a.A3", "");
                (text_row("x"), table)
            },
            100,
        ),
        (
            |more| {
                let filter = format!(
                    r#"<table:filter><table:filter-condition table:field-number="0" table:operator="=" table:value="x{more}"/></table:filter>"#
                );
                (text_row("x"), database("t", "a.A1:a.A3", &filter))
            },
            100,
        ),
        // The text of the first row is also the name of the column.
        (
            |more| {
                let rows = text_row(&format!("x{more}"));
                (rows, database("t", "a.A1:a.A3", ""))
            },
            200,
        ),
    ];
    let texts = |rows: &str, after: &str| {
        open_document(rows, after).map(|(bytes, name)| text_in(&bytes, name))
    };
    for (index, (parts, expected)) in cases.into_iter().enumerate() {
        let [short, long] = ["", &"x".repeat(100)].map(|more| {
            let (rows, after) = parts(more);
            texts(&rows, &after)
        });
        for (short, long) in short.into_iter().zip(long) {
            assert_eq!(long - short, expected, "case {index}");
        }
    }

    // A column has the name that its first cell shows, also where cells are repeated: the
    // names are 0.5 and 0.52, or 50.00% and 50.00%2.
    let percent = r#"<office:styles><number:percentage-style xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0" style:name="p"/><style:style style:name="percent" style:family="table-cell" style:data-style-name="p"/></office:styles>"#;
    let after = format!("{percent}{}", database("t", "a.B2:a.C4", ""));
    let [plain, shown] = ["s", "percent"].map(|style| {
        let rows = format!(
            r#"<table:table-row table:number-rows-repeated="4"><table:table-cell office:value-type="float" office:value="0.5" table:style-name="{style}" table:number-columns-repeated="3"/></table:table-row>"#
        );
        texts(&rows, &after)
    });
    for (plain, shown) in plain.into_iter().zip(shown) {
        assert_eq!(shown - plain, 6);
    }

    // The second one is in the way of the first, and is left out.
    let tables: String = ["a.A1:a.B2", "a.B1:a.C2", "a.D1:a.E1", "a.A9:a.D9"]
        .map(|range| database("", range, ""))
        .concat();
    for (bytes, name) in open_document(&text_row("x"), &tables) {
        let most = least(&bytes, name, |limits, most| {
            limits.max_tables_per_sheet = most;
        });
        assert_eq!(most, 3, "{name}");
        let widest = least(&bytes, name, |limits, most| {
            limits.max_table_columns = most;
        });
        assert_eq!(widest, 4, "{name}");
    }
}

/// One filled cell that is repeated can be the names of many columns, and many cells.
#[test]
fn check_saved_rejects_too_many_repeated_cells_in_the_header_of_a_table() {
    let repeated = |rows: u32, cols: u32| {
        format!(
            r#"<table:table-row table:number-rows-repeated="{rows}"><table:table-cell office:value-type="string" table:number-columns-repeated="{cols}"><text:p>x</text:p></table:table-cell></table:table-row>"#
        )
    };
    // Tables below each other, whose first rows are all in the repeated one.
    let tables = |last: &str| -> String {
        let table = |row: u32| {
            let range = format!("a.A{row}:a.{last}{}", row + 1);
            database("", &range, "")
        };
        (1..=99).step_by(2).map(table).collect()
    };
    let limits = small(50);
    for (rows, cols) in [(1, 16_384), (100, 1), (100, 16_384), (1_000_000, 1_000)] {
        for (bytes, name) in open_document(&repeated(rows, cols), &tables("ALL")) {
            assert!(!opens(&bytes, name, &limits), "{name}: {rows} x {cols}");
            let checked = check_saved(&bytes, name, MANY, &limits);
            let Err(JadawelError::SecurityLimit(message)) = checked else {
                panic!("{name}: {rows} x {cols}: {checked:?}");
            };
            assert!(message.contains("cell cap 50"), "{name}: {message}");
        }
    }
    // As many as there may be are no problem.
    for (bytes, name) in open_document(&repeated(5, 10), &tables("J")) {
        assert_eq!(needs(&bytes, name).0, 50, "{name}");
    }
}

/// A workbook with a link to another one, which has this name for its sheet and a value for
/// the cell `at`.
fn with_link(file: Package, name: &str, at: &str) -> Package {
    let part = "xl/externalLinks/externalLink1.xml";
    let xml = format!(
        r#"<externalLink xmlns="{MAIN}" xmlns:r="{REL}"><externalBook r:id="rId1"><sheetNames><sheetName val="{name}"/></sheetNames><sheetDataSet><sheetData sheetId="0"><row r="1"><cell r="{at}"><v>1</v></cell></row></sheetData></sheetDataSet></externalBook></externalLink>"#
    );
    let list = r#"<externalReferences><externalReference r:id="rId9"/></externalReferences>"#;
    file.before("xl/workbook.xml", "</workbook>", list)
        .link(
            "xl/workbook.xml",
            "rId9",
            "externalLink",
            "externalLinks/externalLink1.xml",
        )
        .part(part, "externalLink", xml)
        .link(part, "rId1", "externalLinkPath", "file:///b.xlsx")
}

/// The first sheet with a table for each of these ranges of two columns.
fn with_tables(mut file: Package, ranges: &[&str], column: &str) -> Package {
    let mut list = String::new();
    for (number, range) in (1..).zip(ranges) {
        let xml = format!(
            r#"<table xmlns="{MAIN}" id="{number}" name="Table{number}" displayName="Table{number}" ref="{range}"><tableColumns count="2"><tableColumn id="1" name="A{column}"/><tableColumn id="2" name="B"/></tableColumns></table>"#
        );
        let id = format!("rId{number}");
        list += &format!(r#"<tablePart r:id="{id}"/>"#);
        file = file
            .part(&format!("xl/tables/table{number}.xml"), "table", xml)
            .link(SALES, &id, "table", &format!("../tables/table{number}.xml"));
    }
    let list = format!("<tableParts>{list}</tableParts>");
    file.before(SALES, "</worksheet>", &list)
}

#[test]
fn check_saved_counts_the_look_links_and_tables_of_excel_workbooks_like_the_reader() {
    const STYLES: &str = "xl/styles.xml";
    const NO_RULES: &str = r#"<dxfs count="0"/>"#;
    let text = |file: Package| text_in(&stored(&file), "a.xlsx");
    // A workbook with some more text in one place.
    type Change = fn(Package, &str) -> Package;
    let cases: [(Change, usize); 11] = [
        (
            |file, more| {
                let format = format!(
                    r#"<numFmts count="1"><numFmt numFmtId="200" formatCode="0&quot;{more}&quot;"/></numFmts>"#
                );
                file.before(STYLES, "<fonts count=", &format)
            },
            100,
        ),
        (
            |file, more| file.after(STYLES, r#"<name val="Calibri"#, more),
            100,
        ),
        (
            |file, more| file.after(STYLES, r#"<cellStyle name="Normal"#, more),
            100,
        ),
        (
            |file, more| {
                let list = format!(
                    r#"<dxfs count="1"><dxf><font><name val="A{more}"/></font></dxf></dxfs>"#
                );
                file.replace(STYLES, NO_RULES, &list)
            },
            100,
        ),
        (
            |file, more| {
                let list = format!(
                    r#"<tableStyles count="1"><tableStyle name="A{more}" count="0"/></tableStyles>"#
                );
                file.after(STYLES, NO_RULES, &list)
            },
            100,
        ),
        (
            |file, more| {
                let xml = format!(
                    r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="{more}"/>"#
                );
                let kind = "application/vnd.openxmlformats-officedocument.theme+xml";
                file.part("xl/theme/theme1.xml", kind, xml)
            },
            100,
        ),
        (|file, more| with_link(file, more, "A1"), 100),
        // The name of a column is also in the part of the table.
        (|file, more| with_tables(file, &["A1:B5"], more), 200),
        // What comes after a filter is kept with it, but not if it leads to another part.
        (
            |file, more| {
                let xml =
                    format!(r#"<autoFilter ref="A1:B10"/><extLst><ext uri="{more}"/></extLst>"#);
                file.before(SALES, "</worksheet>", &xml)
            },
            100,
        ),
        (
            |file, more| {
                let xml = format!(
                    r#"<autoFilter ref="A1:B10"/><extLst><ext uri="{more}" r:id="rId1"/></extLst>"#
                );
                file.before(SALES, "</worksheet>", &xml)
            },
            0,
        ),
        (
            |file, more| {
                let xml = format!(r#"<extLst><ext uri="{more}"/></extLst>"#);
                file.before(SALES, "</worksheet>", &xml)
            },
            0,
        ),
    ];
    for (index, (change, expected)) in cases.into_iter().enumerate() {
        let short = text(change(Package::new(), ""));
        let long = text(change(Package::new(), &"x".repeat(100)));
        assert_eq!(long - short, expected, "case {index}");
    }
    // A value of the other workbook takes room, if it has a place.
    let [placed, lost] = ["A1", "!1"].map(|at| text(with_link(Package::new(), "b", at)));
    assert_eq!(placed - lost, 96);

    let rules = format!(r#"<dxfs count="3">{}</dxfs>"#, "<dxf/>".repeat(3));
    let looks = r#"<tableStyles count="2"><tableStyle name="a" count="0"/><tableStyle name="b" count="0"/></tableStyles>"#;
    let file = Package::new().replace(STYLES, NO_RULES, &(rules + looks));
    let file = stored(&with_tables(file, &["A1:B5", "A7:B9"], ""));
    let rules = least(&file, "a.xlsx", |limits, most| {
        limits.max_dxf_records = most;
    });
    let looks = least(&file, "a.xlsx", |limits, most| {
        limits.max_custom_table_styles = most;
    });
    let tables = least(&file, "a.xlsx", |limits, most| {
        limits.max_tables_per_sheet = most;
    });
    let columns = least(&file, "a.xlsx", |limits, most| {
        limits.max_table_columns = most;
    });
    assert_eq!((rules, looks, tables, columns), (3, 2, 2, 2));
}

#[test]
fn check_saved_counts_excel_workbooks_like_the_reader() {
    // Fifty numbers, and a link for four thousand cells of which forty are there.
    let rows = numbers(1, 10, 0)
        + r#"<row r="11"><c r="G11" s="1"/><c r="H11"/><c r="I11"><f t="shared" si="9"/></c><c r="J11" t="s"><v>7</v></c><c r="L11"/></row><row r="12"><c r="L12" s="0"/></row>"#;
    let link = r#"<hyperlinks><hyperlink ref="A1:D1000" location="Sales!A1"/></hyperlinks>"#;
    let columns = r#"<cols><col min="12" max="12" width="9" style="1"/></cols>"#;
    let file = excel_sheet(columns, &rows, link);
    let cells = least(&file, "a.xlsx", |limits, most| {
        limits.max_materialized_cells = most;
    });
    // Two of the others have a format, one the format of its column, and one a formula. The
    // Arabic sheet has twenty cells.
    assert_eq!(cells, 50 + 3_960 + 4 + 20);

    let mut book = Workbook::new("a", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("a");
    for row in 0..20 {
        let cell = Cell {
            value: CellValue::text(format!("نص {row}")),
            ..Cell::default()
        };
        sheet.set_cell(row, 0, cell);
    }
    book.sheets.push(sheet);
    let file = write_xlsx(&book).unwrap();
    let strings = least(&file, "a.xlsx", |limits, most| {
        limits.max_shared_strings = most;
    });
    assert_eq!(strings, 20);

    // The formula that others share is written out for each of them, also in front of it.
    let shared = |first: u32| {
        let formula = |row: u32| match row == first {
            true => r#"<f t="shared" ref="C1:C3000" si="0">A4000+B4000</f>"#,
            false => r#"<f t="shared" si="0"/>"#,
        };
        let row = |row: u32| format!(r#"<row r="{row}"><c r="C{row}">{}</c></row>"#, formula(row));
        excel_sheet("", &(1..=3_000).map(row).collect::<String>(), "")
    };
    let text = "ن".repeat(500);
    let inline: String = (1..=50)
        .map(|row| {
            format!(
                r#"<row r="{row}"><c r="A{row}" t="inlineStr"><is><t>{text}</t></is></c></row>"#
            )
        })
        .collect();
    let tips: String = (1..=50)
        .map(|row| format!(r#"<hyperlink ref="A{row}" location="Sales!A1" tooltip="{text}"/>"#))
        .collect();
    let tips = format!("<hyperlinks>{tips}</hyperlinks>");
    // A formula has eleven letters wherever it is, and a link also its place in the workbook.
    let empty = text_in(&excel_sheet("", "", ""), "a.xlsx");
    for (file, expected) in [
        (shared(1), 3_000 * 11),
        (shared(3_000), 3_000 * 11),
        (excel_sheet("", &inline, ""), 50 * 1_000),
        (excel_sheet("", "", &tips), 50 * 1_008),
    ] {
        assert_eq!(text_in(&file, "a.xlsx") - empty, expected);
    }
}

/// Only Excel has this day, and only where days are counted from 1900. Else it is a text.
#[test]
fn check_saved_reads_dates_like_the_reader() {
    let file = package(r#"<row r="1"><c r="A1" t="d"><v>1900-02-29</v></c></row>"#);
    let old = r#"<workbookPr date1904="1"/>"#;
    let old = file.clone().before("xl/workbook.xml", "<sheets>", old);
    let [usual, old] = [file, old].map(|file| text_in(&stored(&file), "a.xlsx"));
    assert_eq!(old - usual, "1900-02-29".len());
}

#[test]
fn check_saved_counts_text_files_like_the_reader() {
    let csv = "\u{feff}1,\"a\"\"b\r\nc\",\r\n\n,\"\",نص\n";
    let wide: Vec<u8> = csv.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let markdown =
        "# a|b\n| a | b |\n|---|:-:|\n| 1 |  |\n\n|text\n\n| c |\n|---|\n| d\\|e |\n# end|\n";
    for (bytes, name, expected) in [
        (csv.as_bytes(), "a.csv", (3, 11)),
        (wide.as_slice(), "a.csv", (3, 11)),
        (b"1\t2,3\n\t4".as_slice(), "a.tsv", (3, 5)),
        (b"1;2,3\n5;4".as_slice(), "a.csv", (4, 6)),
        (markdown.as_bytes(), "a.md", (5, 7)),
    ] {
        assert_eq!(needs(bytes, name), expected, "{name}");
    }
    let one_table = SecurityLimits {
        max_sheets: 1,
        ..SecurityLimits::desktop()
    };
    assert!(!opens(markdown.as_bytes(), "a.md", &one_table));
    let far = format!("{}1", ",".repeat(16_384));
    assert!(!opens(far.as_bytes(), "a.csv", &SecurityLimits::desktop()));
}

#[test]
fn check_saved_rejects_damaged_large_files() {
    let desktop = SecurityLimits::desktop();
    let mut no_book = package("");
    no_book.parts.remove("xl/workbook.xml");
    let mut no_styles = package("");
    no_styles
        .parts
        .insert("xl/styles.xml".into(), b"<a>".into());
    let rows = numbers(1, 60_000, 0);
    let [(ods, _), (fods, _)] = open_document("<table:table-row><a></table:table-row>", "");
    let flat =
        "<office:document xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\"/>";
    for (bytes, name) in [
        (stored(&no_book), "a.xlsx"),
        (stored(&no_styles), "a.xlsx"),
        (excel_sheet("", &format!("{rows}<row>"), ""), "a.xlsx"),
        (b"1,2".to_vec(), "a.xlsx"),
        (b"1,2".to_vec(), "a.ods"),
        (b"no table".to_vec(), "a.md"),
        (flat.into(), "a.fods"),
        (ods, "a.ods"),
        (fods, "a.fods"),
    ] {
        assert!(parse_bytes(&bytes, Some(name), &desktop).is_err());
        assert!(check_saved(&bytes, name, MANY, &desktop).is_err(), "{name}");
    }
}

/// A workbook with one column of five cells, of which the first is this text.
fn five_cells(first: &str) -> Workbook {
    let mut sheet = Sheet::new("a");
    for row in 0..5 {
        let value = match row {
            0 => CellValue::text(first),
            _ => CellValue::Number(f64::from(row)),
        };
        let cell = Cell {
            value,
            ..Cell::default()
        };
        sheet.set_cell(row, 0, cell);
    }
    let mut book = Workbook::new("a", SourceFormat::Xlsx);
    book.sheets.push(sheet);
    book
}

/// Three edits, which the history keeps in more than one way: only the cells of a paste, and
/// the whole workbook for a new sheet. There are as many cells as before.
fn edit_three_times(s: &mut EditSession) {
    let first = MergedRange::clamped(0, 0, 0, 0);
    let clip = Clip::from_text("7").unwrap();
    s.paste(0, first, &clip, PasteMode::Values).unwrap();
    s.add_sheet("b", false).unwrap();
    s.set_cell_input(0, 1, 0, "8").unwrap();
}

fn small(cells: usize) -> SecurityLimits {
    SecurityLimits {
        max_materialized_cells: cells,
        ..SecurityLimits::default()
    }
}

/// The history is about the workbook, and not about how large it may become.
#[test]
fn undo_and_redo_preserve_updated_session_limits() {
    let is_full = |s: &mut EditSession| {
        let sixth = s.set_cell_input(0, 9, 0, "1");
        matches!(sixth, Err(JadawelError::SecurityLimit(_)))
    };
    let mut s = EditSession::from_workbook(five_cells("نص"));
    edit_three_times(&mut s);
    s.set_workbook_limits(&small(5));
    assert!(is_full(&mut s));
    for _ in 0..2 {
        for step in 0..3 {
            assert!(s.undo());
            assert!(is_full(&mut s), "step {step} back");
        }
        assert!(!s.can_undo());
        for step in 0..3 {
            assert!(s.redo());
            assert!(is_full(&mut s), "step {step} forward");
        }
        assert!(!s.can_redo());
    }

    // The same when a workbook may become larger.
    let csv = "1,2,3,4,5\n".repeat(10);
    let mut s = EditSession::open(csv.as_bytes(), Some("a.csv"), &small(50)).unwrap();
    edit_three_times(&mut s);
    s.set_workbook_limits(&SecurityLimits::desktop());
    let is_wide = |s: &EditSession| {
        let state = format!("{s:?}");
        state.contains("max_materialized_cells: 4000000")
            && state.contains("max_aggregate_elements: Some(4000000)")
    };
    assert!(is_wide(&s));
    for step in 0..3 {
        assert!(s.undo() && is_wide(&s), "step {step} back");
    }
    for step in 0..3 {
        assert!(s.redo() && is_wide(&s), "step {step} forward");
    }
    assert!(s.undo() && s.undo() && s.undo());
    s.set_cell_input(0, 40, 0, "1").unwrap();
    assert_eq!(large::count(s.workbook()), 51);
}

/// An edit that waits for an answer was made with the limits of before.
#[test]
fn a_confirmed_edit_preserves_updated_session_limits() {
    let mut s = EditSession::from_workbook(five_cells(&"x".repeat(17 << 20)));
    let first = MergedRange::clamped(0, 0, 0, 0);
    let clip = Clip::from_text("7").unwrap();
    let waits = s.paste(0, first, &clip, PasteMode::Values);
    assert!(matches!(waits, Err(JadawelError::SecurityLimit(_))));
    s.set_workbook_limits(&small(5));
    assert!(s.confirm_range_edit(true).unwrap());
    assert_eq!(large::number(s.workbook(), 0, 0, 0), 7.);
    let sixth = s.set_cell_input(0, 9, 0, "1");
    assert!(matches!(sixth, Err(JadawelError::SecurityLimit(_))));
}

/// The workbook may have become smaller while an edit waits for an answer.
#[test]
fn confirm_range_edit_rejects_when_tightened_limits_exceeded() {
    let first = MergedRange::clamped(0, 0, 0, 0);
    let clip = Clip::from_text("7\t\t\t\t\t8").unwrap();
    for (most, fits) in [(5, false), (6, true)] {
        let mut s = EditSession::from_workbook(five_cells(&"x".repeat(17 << 20)));
        let waits = s.paste(0, first, &clip, PasteMode::Values);
        assert!(matches!(waits, Err(JadawelError::SecurityLimit(_))));
        s.set_workbook_limits(&small(most));
        let (before, revision) = (s.workbook().sheets[0].cells.clone(), s.revision());
        let answer = s.confirm_range_edit(true);
        if fits {
            assert!(answer.unwrap());
            assert_eq!(large::count(s.workbook()), 6);
            assert_eq!(large::number(s.workbook(), 0, 0, 5), 8.);
        } else {
            assert!(matches!(answer, Err(JadawelError::SecurityLimit(_))));
            assert!(s.workbook().sheets[0].cells == before);
            assert_eq!(large::count(s.workbook()), 5);
            assert!(s.workbook().sheets[0].get_cell(0, 5).is_none());
            assert_eq!(s.revision(), revision);
        }
        // Nothing waits any more.
        assert!(!s.confirm_range_edit(true).unwrap());
    }
}

/// A step that would make the workbook larger than it may be stays in the history, until
/// there is room for it.
#[test]
fn undo_rejects_restoring_snapshot_above_tightened_limit() {
    let mut book = five_cells("نص");
    let sixth = book.sheets[0].get_cell(4, 0).unwrap().clone();
    book.sheets[0].set_cell(5, 0, sixth);
    let mut s = EditSession::from_workbook(book);
    let six = s.workbook().sheets[0].cells.clone();
    s.clear_range(0, 4, 0, 5, 0).unwrap();
    assert_eq!(large::count(s.workbook()), 4);
    let (four, revision) = (s.workbook().sheets[0].cells.clone(), s.revision());
    s.set_workbook_limits(&small(5));
    for _ in 0..2 {
        assert!(!s.undo());
        assert!(s.workbook().sheets[0].cells == four);
        assert_eq!(large::count(s.workbook()), 4);
        assert_eq!(s.revision(), revision);
        assert!(s.can_undo() && !s.can_redo());
    }
    s.set_workbook_limits(&small(6));
    assert!(s.undo());
    assert!(s.workbook().sheets[0].cells == six);

    // Forward again, also for a step that keeps the whole workbook.
    let mut s = EditSession::from_workbook(five_cells("نص"));
    s.set_cell_input(0, 9, 0, "6").unwrap();
    assert!(s.undo());
    let revision = s.revision();
    s.set_workbook_limits(&small(5));
    for _ in 0..2 {
        assert!(!s.redo());
        assert_eq!(large::count(s.workbook()), 5);
        assert_eq!(s.revision(), revision);
        assert!(s.can_redo() && !s.can_undo());
    }
    s.set_workbook_limits(&small(6));
    assert!(s.redo());
    assert_eq!(large::number(s.workbook(), 0, 9, 0), 6.);
}

/// The same for a sort, which keeps only the order of the rows. While nothing is worked out
/// by itself, a step that is refused does not say either that something is out of date.
#[test]
fn undo_rejects_a_sort_above_tightened_limit() {
    let mut book = five_cells("نص");
    let sixth = Cell {
        value: CellValue::Number(5.),
        ..Cell::default()
    };
    book.sheets[0].set_cell(5, 0, sixth);
    let mut s = EditSession::from_workbook(book);
    s.set_calculation(Calculation {
        mode: Mode::Manual,
        ..Calculation::default()
    })
    .unwrap();
    let before = s.workbook().sheets[0].cells.clone();
    s.sort_rows(0, 0, 5, 0, true).unwrap();
    let sorted = s.workbook().sheets[0].cells.clone();
    assert!(sorted != before);
    s.recalculate_in_place_with_date(None).unwrap();
    assert!(!s.workbook().needs_calculation);

    let revision = s.revision();
    s.set_workbook_limits(&small(5));
    for _ in 0..2 {
        assert!(!s.undo());
        assert!(s.workbook().sheets[0].cells == sorted);
        assert!(!s.workbook().needs_calculation);
        assert_eq!(s.revision(), revision);
        assert!(s.can_undo() && !s.can_redo());
    }
    s.set_workbook_limits(&small(6));
    assert!(s.undo());
    assert!(s.workbook().sheets[0].cells == before);

    // The same forward.
    s.recalculate_in_place_with_date(None).unwrap();
    let revision = s.revision();
    s.set_workbook_limits(&small(5));
    assert!(!s.redo());
    assert!(s.workbook().sheets[0].cells == before);
    assert!(!s.workbook().needs_calculation);
    assert_eq!(s.revision(), revision);
    assert!(s.can_redo());
    s.set_workbook_limits(&small(6));
    assert!(s.redo());
    assert!(s.workbook().sheets[0].cells == sorted);
}

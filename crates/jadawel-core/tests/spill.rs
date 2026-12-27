// SPDX-License-Identifier: MPL-2.0
//! Formulas that fill the cells they need: `FILTER`, `SORT`, `UNIQUE`, `SEQUENCE`, `LET`,
//! `XLOOKUP` and what is worked out with their results.
use jadawel_core::{
    model::{CellError, CellValue},
    parse_bytes, write_xlsx, EditSession, FillDirection, SecurityLimits,
};
use std::io::{Cursor, Read, Write};

mod cells;
use cells::*;

/// Fruit, sold, price in A1:C6, with a heading.
const FRUIT: &[(&str, &str)] = &[
    ("A1", "Fruit"),
    ("B1", "Sold"),
    ("C1", "Price"),
    ("A2", "Fig"),
    ("B2", "3"),
    ("C2", "10"),
    ("A3", "Date"),
    ("B3", "9"),
    ("C3", "20"),
    ("A4", "Fig"),
    ("B4", "5"),
    ("C4", "30"),
    ("A5", "Apple"),
    ("B5", "1"),
    ("C5", "40"),
    ("A6", "date"),
    ("B6", "7"),
    ("C6", "50"),
];

/// What a formula in E1 shows in E1:H8, as rows of text, without the empty edges.
fn block(input: &str) -> String {
    let mut s = session(FRUIT);
    put(&mut s, "E1", input);
    region(&s, "E1:H8")
}

fn region(s: &EditSession, range: &str) -> String {
    let r = at(range);
    let mut rows: Vec<String> = (r.start_row..=r.end_row)
        .map(|row| {
            let cells: Vec<String> = (r.start_col..=r.end_col)
                .map(|col| {
                    let letter = char::from(b'A' + col as u8);
                    shown(s, &format!("{letter}{}", row + 1))
                })
                .collect();
            cells.join(",").trim_end_matches(',').to_owned()
        })
        .collect();
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    rows.join("|")
}

fn insert_rows(s: &mut EditSession, before: u32, count: u32) {
    s.insert_rows(0, before, count).unwrap();
}

#[test]
fn every_function_fills_the_cells_it_needs() {
    for (input, expected) in [
        ("=SEQUENCE(3)", "1|2|3"),
        ("=SEQUENCE(2,3)", "1,2,3|4,5,6"),
        ("=SEQUENCE(2,2,10,-5)", "10,5|0,-5"),
        ("=SEQUENCE(,3)", "1,2,3"),
        ("=SEQUENCE(3)*2", "2|4|6"),
        ("=-SEQUENCE(2)", "-1|-2"),
        ("=A2:A4", "Fig|Date|Fig"),
        ("=B2:B4*C2:C4", "30|180|150"),
        ("=FILTER(A2:C6,A2:A6=\"Fig\")", "Fig,3,10|Fig,5,30"),
        ("=FILTER(A2:A6,(B2:B6>2)*(C2:C6<45))", "Fig|Date|Fig"),
        ("=FILTER(A1:C2,{1,0,1})", "Fruit,Price|Fig,10"),
        ("=FILTER(A2:A6,B2:B6>99,\"none\")", "none"),
        ("=FILTER(A2:A6,B2:B6>99)", "#CALC!"),
        ("=FILTER(A2:A6,B2:B3>1)", "#VALUE!"),
        ("=SORT(A2:B6)", "Apple,1|Date,9|date,7|Fig,3|Fig,5"),
        ("=SORT(A2:B6,2,-1)", "Date,9|date,7|Fig,5|Fig,3|Apple,1"),
        (
            "=SORT(A2:B6,{1,2},{1,-1})",
            "Apple,1|Date,9|date,7|Fig,5|Fig,3",
        ),
        ("=SORT({3,1,2},,,TRUE)", "1,2,3"),
        ("=SORT(A2:B6,3)", "#VALUE!"),
        ("=SORT(A2:B6,1,2)", "#VALUE!"),
        ("=SORTBY(A2:A6,B2:B6)", "Apple|Fig|Fig|date|Date"),
        ("=SORTBY(A2:A6,C2:C6,-1)", "date|Apple|Fig|Date|Fig"),
        ("=UNIQUE(A2:A6)", "Fig|Date|Apple"),
        ("=UNIQUE(A2:A6,,TRUE)", "Apple"),
        ("=UNIQUE({1,1,2},TRUE)", "1,2"),
        ("=SORT(UNIQUE(A2:A6))", "Apple|Date|Fig"),
        ("=TRANSPOSE(A2:B3)", "Fig,Date|3,9"),
        ("=XLOOKUP(\"date\",A2:A6,B2:C6)", "9,20"),
        ("=XLOOKUP({\"Apple\";\"Fig\"},A2:A6,C2:C6)", "40|10"),
        ("=XLOOKUP(\"Kiwi\",A2:A6,C2:C6,\"none\")", "none"),
        ("=XLOOKUP(\"Kiwi\",A2:A6,C2:C6)", "#N/A"),
        ("=XLOOKUP(\"Fig\",A2:A6,C2:C6,,0,-1)", "30"),
        ("=XLOOKUP(8,B2:B6,A2:A6,,-1)", "date"),
        ("=XLOOKUP(8,B2:B6,A2:A6,,1)", "Date"),
        ("=XLOOKUP(\"A*\",A2:A6,C2:C6,,2)", "40"),
        ("=XMATCH({\"Apple\";\"Date\"},A2:A6)", "4|2"),
        ("=LET(x,B2:B4,y,2,x*y)", "6|18|10"),
        ("=LET(x,2,x,3,x)", "#VALUE!"),
        ("={1,2;3,4}", "1,2|3,4"),
        ("=IF(B2:B4>4,\"many\",\"few\")", "few|many|many"),
        ("=ROWS(RANDARRAY(4,2))*COLUMNS(RANDARRAY(4,2))", "8"),
        ("=SUM(FILTER(C2:C6,A2:A6=\"Fig\"))", "40"),
        ("=ROWS(UNIQUE(A2:A6))", "3"),
        ("=INDEX(SORT(A2:B6,2),1,1)", "Apple"),
    ] {
        assert_eq!(block(input), expected, "{input}");
    }
}

#[test]
fn a_formula_with_one_result_stays_in_its_cell() {
    for input in ["=SUM(B2:B6)", "=B2*2", "=VLOOKUP(\"Date\",A2:C6,3,FALSE)"] {
        let mut s = session(FRUIT);
        put(&mut s, "E1", input);
        let sheet = &s.workbook().sheets[0];
        let cell = sheet.get_cell(0, 4).unwrap();
        assert!(cell.spill.is_none(), "{input}");
        assert_eq!(cell.array_range, None);
        assert_eq!(sheet.get_cell(1, 4), None);
    }
}

#[test]
fn random_numbers_stay_between_their_limits() {
    let mut s = session(&[("A1", "=RANDARRAY(5,2,10,20,TRUE)")]);
    for col in ["A", "B"] {
        for text in column(&s, col, 1..=5) {
            let number: u32 = text.parse().unwrap();
            assert!((10..=20).contains(&number));
        }
    }
    put(&mut s, "D1", "=RANDARRAY(2,2,5,1)");
    assert_eq!(shown(&s, "D1"), "#VALUE!");
}

#[test]
fn a_result_follows_its_source() {
    let mut s = session(&[
        ("A1", "2"),
        ("C1", "=SEQUENCE(A1)"),
        ("E1", "=C1#*10"),
        ("G1", "=SUM(C1#)"),
        ("H1", "=COUNT(C1:C9)"),
    ]);
    assert_eq!(column(&s, "C", 1..=4), ["1", "2", "", ""]);
    assert_eq!(column(&s, "E", 1..=4), ["10", "20", "", ""]);
    let two = saved(&s);
    put(&mut s, "A1", "4");
    assert_eq!(column(&s, "C", 1..=5), ["1", "2", "3", "4", ""]);
    assert_eq!(column(&s, "E", 1..=5), ["10", "20", "30", "40", ""]);
    assert_eq!(
        (shown(&s, "G1"), shown(&s, "H1")),
        ("10".into(), "4".into())
    );
    let four = saved(&s);
    assert!(s.undo());
    assert!(two == saved(&s));
    assert!(s.redo());
    assert!(four == saved(&s));
    put(&mut s, "A1", "1");
    assert_eq!(column(&s, "C", 1..=3), ["1", "", ""]);
    assert_eq!(column(&s, "E", 1..=3), ["10", "", ""]);
    assert_eq!(s.workbook().sheets[0].get_cell(3, 2), None);
    put(&mut s, "C1", "x");
    assert_eq!(shown(&s, "E1"), "#REF!");
}

#[test]
fn nothing_that_is_in_the_way_is_overwritten() {
    let mut s = session(&[("A3", "mine"), ("B1", "=SUM(A1:A2)")]);
    put(&mut s, "A1", "=SEQUENCE(4)");
    assert_eq!(column(&s, "A", 1..=4), ["#SPILL!", "", "mine", ""]);
    assert_eq!(value(&s, "A1"), CellValue::Error(CellError::Spill));
    // Take it away and the result comes.
    let cell = at("A3");
    s.clear_range(0, cell.start_row, 0, cell.end_row, 0)
        .unwrap();
    assert_eq!(column(&s, "A", 1..=5), ["1", "2", "3", "4", ""]);
    assert_eq!(shown(&s, "B1"), "3");
    assert!(s.undo());
    assert_eq!(column(&s, "A", 1..=4), ["#SPILL!", "", "mine", ""]);
    assert!(s.redo());
    // Typing into the result does the opposite.
    put(&mut s, "A2", "here");
    assert_eq!(column(&s, "A", 1..=4), ["#SPILL!", "here", "", ""]);
    assert!(s.undo());
    assert_eq!(column(&s, "A", 1..=4), ["1", "2", "3", "4"]);
}

#[test]
fn merged_cells_and_the_edge_of_the_sheet_are_in_the_way() {
    let mut s = session(&[]);
    merge(&mut s, "A3:B3");
    put(&mut s, "A1", "=SEQUENCE(4)");
    assert_eq!(shown(&s, "A1"), "#SPILL!");
    put(&mut s, "D1048575", "=SEQUENCE(3)");
    assert_eq!(shown(&s, "D1048575"), "#SPILL!");
    put(&mut s, "D1048575", "=SEQUENCE(2)");
    assert_eq!(shown(&s, "D1048576"), "2");
}

#[test]
fn of_two_results_over_each_other_the_upper_one_is_shown() {
    for order in [["B1", "A2"], ["A2", "B1"]] {
        let mut s = session(&[]);
        for cell in order {
            let formula = if cell == "B1" {
                "=SEQUENCE(3)"
            } else {
                "=SEQUENCE(1,3)"
            };
            put(&mut s, cell, formula);
        }
        assert_eq!(region(&s, "A1:C3"), ",1|#SPILL!,2|,3", "{order:?}");
        put(&mut s, "B1", "");
        assert_eq!(region(&s, "A1:C3"), "|1,2,3");
    }
}

#[test]
fn a_result_that_needs_its_own_cells_is_circular() {
    let mut s = session(&[("A1", "=SEQUENCE(3)+A3")]);
    assert_eq!(value(&s, "A1"), CellValue::Error(CellError::Circular));
    assert_eq!(shown(&s, "A2"), "");
    put(&mut s, "A1", "=SEQUENCE(3)+B3");
    assert_eq!(column(&s, "A", 1..=3), ["1", "2", "3"]);
    // One that never comes to rest ends too.
    put(&mut s, "C1", "=SEQUENCE(IF(COUNT(C1:C9)>2,1,3))");
    assert!(matches!(value(&s, "C1"), CellValue::Error(_)));
}

#[test]
fn rows_and_columns_can_be_inserted_and_deleted_inside() {
    let mut s = session(&[("A1", "=SEQUENCE(4)"), ("C1", "=SUM(A1#)")]);
    insert_rows(&mut s, 2, 1);
    assert_eq!(column(&s, "A", 1..=6), ["1", "2", "3", "4", "", ""]);
    assert_eq!(shown(&s, "C1"), "10");
    s.delete_rows(0, 1, 1).unwrap();
    assert_eq!(column(&s, "A", 1..=5), ["1", "2", "3", "4", ""]);
    insert_rows(&mut s, 0, 2);
    assert_eq!(column(&s, "A", 1..=7), ["", "", "1", "2", "3", "4", ""]);
    assert_eq!(formula(&s, "C3"), "SUM(A3#)");
    assert!(s.undo() && s.undo() && s.undo());
    assert_eq!(column(&s, "A", 1..=5), ["1", "2", "3", "4", ""]);
}

#[test]
fn copies_fill_and_cut_take_the_formula_along() {
    let mut s = session(&[("A1", "2"), ("B1", "3"), ("A3", "=SEQUENCE(A1)")]);
    s.fill_range(0, 2, 0, 2, 1, FillDirection::Right).unwrap();
    assert_eq!(region(&s, "A3:B6"), "1,1|2,2|,3");
    let clip = copy(&s, "A3:A4");
    paste(&mut s, "B8", &clip);
    assert_eq!(formula(&s, "B8"), "SEQUENCE(B6)");
    // A copy of a cell that was only filled is a value.
    let clip = copy(&s, "A4");
    paste(&mut s, "D1", &clip);
    assert_eq!(
        (formula(&s, "D1"), shown(&s, "D1")),
        ("".into(), "2".into())
    );

    let mut s = session(&[("A1", "=SEQUENCE(3)"), ("C1", "=SUM(A1#)")]);
    s.move_range(0, at("A1"), 0, (0, 4)).unwrap();
    assert_eq!(region(&s, "A1:E3"), ",,6,,1|,,,,2|,,,,3");
    assert_eq!(formula(&s, "C1"), "SUM(E1#)");
    assert!(s.undo());
    assert_eq!(region(&s, "A1:E3"), "1,,6|2|3");
}

#[test]
fn clearing_the_formula_clears_its_result() {
    let mut s = session(&[("A1", "=SEQUENCE(3)")]);
    s.clear_range(0, 1, 0, 2, 0).unwrap();
    assert_eq!(column(&s, "A", 1..=3), ["1", "2", "3"]);
    s.clear_range(0, 0, 0, 0, 0).unwrap();
    assert_eq!(column(&s, "A", 1..=3), ["", "", ""]);
    assert!(s.undo());
    assert_eq!(column(&s, "A", 1..=3), ["1", "2", "3"]);
}

fn part(bytes: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut text = String::new();
    zip.by_name(name)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

/// The same package with one part changed.
fn with_part(bytes: &[u8], name: &str, change: impl Fn(String) -> String) -> Vec<u8> {
    with_bytes(bytes, name, |xml| change(xml).into_bytes())
}

fn with_bytes(bytes: &[u8], name: &str, change: impl Fn(String) -> Vec<u8>) -> Vec<u8> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).unwrap();
        let mut data = Vec::new();
        file.read_to_end(&mut data).unwrap();
        let own = file.name().unwrap().into_owned();
        if own == name {
            data = change(String::from_utf8(data).unwrap());
        }
        out.start_file(own, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(&data).unwrap();
    }
    out.finish().unwrap().into_inner()
}

#[test]
fn the_file_says_what_excel_needs_to_spill() {
    let mut s = session(FRUIT);
    put(&mut s, "E1", "=SORT(FILTER(A2:C6,B2:B6>2),2)");
    put(&mut s, "I1", "=SUM(E1#)");
    put(&mut s, "J1", "=LET(الكمية,B2:B4,الكمية*2)");
    put(&mut s, "K1", "=XLOOKUP(\"Fig\",A2:A6,C2:C6)");
    let bytes = saved(&s);
    if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(std::path::Path::new(&dir).join("spill.xlsx"), &bytes).unwrap();
    }
    let sheet = part(&bytes, "xl/worksheets/sheet1.xml");
    for text in [
        "cm=\"1\"",
        "t=\"array\" ref=\"E1:G4\"",
        "_xlfn._xlws.SORT(_xlfn._xlws.FILTER(A2:C6,B2:B6&gt;2),2)",
        "SUM(_xlfn.ANCHORARRAY(E1))",
        "_xlfn.LET(_xlpm.الكمية,B2:B4,_xlpm.الكمية*2)",
        "_xlfn.XLOOKUP(",
    ] {
        assert!(sheet.contains(text), "{text} in {sheet}");
    }
    let metadata = part(&bytes, "xl/metadata.xml");
    assert!(metadata.contains("XLDAPR") && metadata.contains("fDynamic=\"1\""));
    assert!(part(&bytes, "[Content_Types].xml").contains("/xl/metadata.xml"));
    assert!(part(&bytes, "xl/_rels/workbook.xml.rels").contains("metadata.xml"));

    let wb = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    assert!(wb.sheets[0].get_cell(0, 4).unwrap().spill.is_some());
    assert!(
        bytes == write_xlsx(&wb).unwrap(),
        "saving again changes nothing"
    );
    let mut again = EditSession::from_workbook(wb);
    assert_eq!(region(&again, "E1:G5"), region(&s, "E1:G5"));
    let kept = formula(&again, "J1");
    assert_eq!(
        jadawel_core::formula::shown_formula(&kept),
        "LET(الكمية,B2:B4,الكمية*2)"
    );
    // It still grows and shrinks.
    put(&mut again, "B5", "4");
    // The name is still known when the formula is worked out again.
    assert_eq!(column(&again, "J", 1..=3), column(&s, "J", 1..=3));
    assert_eq!(
        column(&again, "E", 1..=6),
        ["Fig", "Apple", "Fig", "date", "Date", ""]
    );
    put(&mut again, "B5", "0");
    put(&mut again, "B2", "0");
    assert_eq!(column(&again, "E", 1..=4), ["Fig", "date", "Date", ""]);
}

#[test]
fn an_opened_file_gets_the_mark_and_keeps_the_rest() {
    let base = saved(&session(FRUIT));
    let open = |bytes: &[u8]| parse_bytes(bytes, Some("a.xlsx"), &SecurityLimits::default());
    let mut s = EditSession::from_workbook(open(&base).unwrap());
    put(&mut s, "E1", "=UNIQUE(A2:A6)");
    let first = saved(&s);
    // Another program has more in there, and so another number for the mark.
    let other = with_part(&first, "xl/metadata.xml", |xml| {
        let xml = xml.replace(
            r#"<metadataTypes count="1">"#,
            r#"<metadataTypes count="2"><metadataType name="XLRICHVALUE" minSupportedVersion="120000"/>"#,
        );
        let xml = xml.replace(r#"<futureMetadata name="XLDAPR""#, r#"<futureMetadata name="XLRICHVALUE" count="1"><bk/></futureMetadata><futureMetadata name="XLDAPR""#);
        xml.replace(
            r#"<bk><rc t="1" v="0"/></bk>"#,
            r#"<bk><rc t="1" v="0"/></bk><bk><rc t="2" v="0"/></bk>"#,
        )
    });
    let sheet = "xl/worksheets/sheet1.xml";
    let other = with_part(&other, sheet, |xml| xml.replace("cm=\"1\"", "cm=\"2\""));
    let mut s = EditSession::from_workbook(open(&other).unwrap());
    put(&mut s, "G1", "=SORT(A2:A6)");
    let second = saved(&s);
    assert!(part(&other, "xl/metadata.xml") == part(&second, "xl/metadata.xml"));
    assert_eq!(part(&second, sheet).matches(" cm=\"2\"").count(), 2);
    assert_eq!(part(&second, sheet).matches(" cm=").count(), 2);
    assert!(jadawel_core::losses::losses_on_save(s.workbook()).is_empty());
    for bytes in [&first, &second] {
        assert!(part(bytes, "[Content_Types].xml").contains("sheetMetadata+xml"));
        assert_eq!(
            part(bytes, "xl/_rels/workbook.xml.rels")
                .matches("sheetMetadata")
                .count(),
            1
        );
        let mut again = EditSession::from_workbook(open(bytes).unwrap());
        assert_eq!(column(&again, "E", 1..=4), ["Fig", "Date", "Apple", ""]);
        put(&mut again, "A6", "Kiwi");
        assert_eq!(column(&again, "E", 1..=4), ["Fig", "Date", "Apple", "Kiwi"]);
    }
    if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(std::path::Path::new(&dir).join("spill-opened.xlsx"), &first).unwrap();
    }
}

#[test]
fn a_workbook_without_such_formulas_is_saved_without_the_extra_part() {
    let s = session(FRUIT);
    let bytes = saved(&s);
    let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
    assert!(zip.by_name("xl/metadata.xml").is_err());
}

#[test]
fn a_blocked_result_is_saved_as_an_error_that_every_app_knows() {
    let mut s = session(&[("A2", "x"), ("A1", "=SEQUENCE(3)")]);
    let bytes = saved(&s);
    let sheet = part(&bytes, "xl/worksheets/sheet1.xml");
    assert!(
        sheet.contains("ref=\"A1\"") && sheet.contains("#VALUE!"),
        "{sheet}"
    );
    let wb = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    s = EditSession::from_workbook(wb);
    put(&mut s, "A2", "");
    assert_eq!(column(&s, "A", 1..=3), ["1", "2", "3"]);
}

#[test]
fn functions_that_are_not_worked_out_here_keep_the_result_of_the_file() {
    let s = session(&[
        ("C1", "=SEQUENCE(1,3)"),
        ("A1", "a b c"),
        ("F1", "=SUM(C1#)"),
    ]);
    let name = "xl/worksheets/sheet1.xml";
    let bytes = with_part(&saved(&s), name, |xml| {
        assert!(xml.contains("_xlfn.SEQUENCE(1,3)"));
        xml.replace("_xlfn.SEQUENCE(1,3)", "_xlfn.STOCKHISTORY(A1,3)")
    });
    let wb = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "H1", "=1+1");
    assert_eq!(region(&s, "A1:H1"), "a b c,,1,2,3,6,,2");
    let again = saved(&s);
    let sheet = part(&again, name);
    assert!(sheet.contains("ref=\"C1:E1\"") && sheet.contains("_xlfn.STOCKHISTORY("));
    assert!(s.undo());
    assert_eq!(region(&s, "A1:H1"), "a b c,,1,2,3,6");
}

#[test]
fn damaged_files_open_and_stay_editable() {
    let bytes = saved(&session(&[("A1", "=SEQUENCE(3)"), ("C2", "keep")]));
    let sheet = "xl/worksheets/sheet1.xml";
    let limits = SecurityLimits::default();
    for reference in ["A1:XFD1048576", "C2:D9", "A1", "nonsense", ""] {
        let damaged = with_part(&bytes, sheet, |xml| {
            xml.replace("ref=\"A1:A3\"", &format!("ref=\"{reference}\""))
        });
        let Ok(wb) = parse_bytes(&damaged, Some("a.xlsx"), &limits) else {
            continue;
        };
        let mut s = EditSession::from_workbook(wb);
        let _ = s.set_cell_input(0, 8, 5, "5");
        assert_eq!(shown(&s, "C2"), "keep", "{reference}");
        let _ = s.undo();
        assert_eq!(shown(&s, "C2"), "keep", "{reference}");
        write_xlsx(s.workbook()).unwrap();
    }
    let metadata: [&[u8]; 4] = [
        b"",
        b"<metadata/>",
        b"<metadata><cellMetadata count=\"9\">",
        b"\xff\xfe\x00",
    ];
    for metadata in metadata {
        let damaged = with_bytes(&bytes, "xl/metadata.xml", |_| metadata.to_vec());
        let wb = parse_bytes(&damaged, Some("a.xlsx"), &limits).unwrap();
        let mut s = EditSession::from_workbook(wb);
        assert_eq!(column(&s, "A", 1..=3), ["1", "2", "3"], "{metadata:?}");
        put(&mut s, "F1", "=SEQUENCE(2)");
        let wb = parse_bytes(&saved(&s), Some("a.xlsx"), &limits).unwrap();
        let s = EditSession::from_workbook(wb);
        assert_eq!(column(&s, "A", 1..=3), ["1", "2", "3"], "{metadata:?}");
        assert_eq!(column(&s, "F", 1..=2), ["1", "2"], "{metadata:?}");
    }
}

#[test]
fn large_results_come_or_say_that_they_are_too_large() {
    let mut s = session(&[("A1", "=SEQUENCE(20000)"), ("B1", "=SUM(A1#)")]);
    assert_eq!(shown(&s, "A20000"), "20000");
    assert_eq!(shown(&s, "B1"), "200010000");
    put(&mut s, "D1", "=SORT(A1#,,-1)");
    assert_eq!(shown(&s, "D20000"), "1");
    for input in [
        "=SEQUENCE(1048576,16384)",
        "=SEQUENCE(1E+300)",
        "=SEQUENCE(-1)",
    ] {
        put(&mut s, "F1", input);
        assert!(matches!(value(&s, "F1"), CellValue::Error(_)), "{input}");
        assert_eq!(shown(&s, "F2"), "");
    }
}

#[test]
fn arabic_text_is_filtered_and_sorted() {
    let mut s = session(&[
        ("A1", "تمر"),
        ("A2", "تفاح"),
        ("A3", "تمر"),
        ("A4", "برتقال"),
        ("C1", "=SORT(UNIQUE(A1:A4))"),
        ("E1", "=FILTER(A1:A4,A1:A4<>\"تمر\",\"لا شيء\")"),
    ]);
    assert_eq!(column(&s, "C", 1..=4), ["برتقال", "تفاح", "تمر", ""]);
    assert_eq!(column(&s, "E", 1..=3), ["تفاح", "برتقال", ""]);
    put(&mut s, "A2", "تمر");
    put(&mut s, "A4", "تمر");
    assert_eq!(shown(&s, "E1"), "لا شيء");
}

#[test]
fn a_list_in_braces_can_be_looked_up() {
    let mut s = session(&[("A1", "65"), ("A2", "b"), ("C1", "a"), ("C2", "b")]);
    put(&mut s, "D1", "10");
    put(&mut s, "D2", "20");
    for (cell, input, expected) in [
        (
            "F1",
            "=VLOOKUP(A1,{0,\"F\";60,\"D\";70,\"C\";90,\"A\"},2)",
            "D",
        ),
        ("F2", "=VLOOKUP(A2,{\"a\",1;\"b\",2},2,FALSE)", "2"),
        ("F3", "=VLOOKUP(20,CHOOSE({1,2},D1:D2,C1:C2),2,FALSE)", "b"),
    ] {
        put(&mut s, cell, input);
        assert_eq!(shown(&s, cell), expected, "{input}");
    }
}

#[test]
fn an_argument_that_is_left_out_is_zero() {
    let mut s = session(&[("A1", "1"), ("B1", "2"), ("A2", "3"), ("B2", "4")]);
    for (cell, input, expected) in [
        ("D1", "=SUM(INDEX(A1:B2,,2))", "6"),
        ("D2", "=SUM(INDEX(A1:B2,2,))", "7"),
        ("D3", "=IF(A1>0,,5)", "0"),
    ] {
        put(&mut s, cell, input);
        assert_eq!(shown(&s, cell), expected, "{input}");
    }
}

#[test]
fn a_blank_that_is_passed_on_counts_as_the_zero_it_shows() {
    let mut s = session(&[("A1", "x"), ("A3", "y")]);
    put(&mut s, "C1", "=UNIQUE(A1:A3)");
    put(&mut s, "E1", "=COUNTA(C1#)");
    put(&mut s, "F1", "=COUNTA(UNIQUE(A1:A3))");
    assert_eq!((shown(&s, "E1"), shown(&s, "F1")), ("3".into(), "3".into()));
}

#[test]
fn a_new_size_does_not_use_up_the_work_of_the_workbook() {
    let mut s = session(&[]);
    put(
        &mut s,
        "A1",
        "=FILTER(SEQUENCE(120000),SEQUENCE(120000)>119990)",
    );
    assert_eq!(
        (shown(&s, "A1"), shown(&s, "A10")),
        ("119991".into(), "120000".into())
    );
    assert!(!s.recalc_report().incomplete());
}

/// A damaged file can say that every formula fills a large part of the sheet.
#[test]
fn many_large_claims_in_a_file_do_not_fill_the_memory() {
    let formulas: Vec<String> = (1..=300).map(|row| format!("A{row}")).collect();
    let cells: Vec<(&str, &str)> = formulas
        .iter()
        .map(|cell| (cell.as_str(), "=SEQUENCE(1)"))
        .collect();
    let bytes = with_part(
        &saved(&session(&cells)),
        "xl/worksheets/sheet1.xml",
        |xml| {
            (1..=300).fold(xml, |xml, row| {
                // 250 columns and 1000 rows, for each formula.
                let claim = format!("ref=\"A{row}:IP{}\"", row + 999);
                xml.replace(&format!("ref=\"A{row}\""), &claim)
            })
        },
    );
    let wb = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    let mut s = EditSession::from_workbook(wb);
    let start = std::time::Instant::now();
    put(&mut s, "A5001", "1");
    assert!(start.elapsed().as_secs() < 5);
    assert_eq!(shown(&s, "A5001"), "1");
}

/// Text is in the order of the sort button: a letter with a hamza is where the letter is.
#[test]
fn arabic_letters_with_a_hamza_are_sorted_with_their_letter() {
    let s = session(&[
        ("A1", "أمل"),
        ("A2", "باسم"),
        ("A3", "ابتسام"),
        ("C1", "=SORT(A1:A3)"),
    ]);
    assert_eq!(column(&s, "C", 1..=3), ["ابتسام", "أمل", "باسم"]);
}

#[test]
fn lambda_blocks_and_summaries() {
    for (input, want) in [
        ("=LAMBDA(x,x+1)(2)", "3"),
        ("=LAMBDA(x,[y],ISOMITTED(y))(1)", "TRUE"),
        ("=MAP(B2:B3,LAMBDA(x,x*2))", "6|18"),
        ("=REDUCE(0,B2:B4,LAMBDA(a,x,a+x))", "17"),
        ("=SCAN(0,B2:B4,LAMBDA(a,x,a+x))", "3|12|17"),
        ("=BYROW(B2:C3,SUM)", "13|29"),
        ("=BYCOL(B2:C3,AVERAGE)", "6,15"),
        ("=MAKEARRAY(2,2,LAMBDA(i,j,i*j))", "1,2|2,4"),
        ("=GROUPBY(A2:A4,B2:B4,SUM,0,0)", "Date,9|Fig,8"),
        (
            "=PIVOTBY(A2:A4,A2:A4,B2:B4,COUNT,0,0,,0)",
            ",Date,Fig|Date,1|Fig,,2",
        ),
        ("=PERCENTOF(2,4)", "0.5"),
        ("=MAP(B2:B3,C2:C3,LAMBDA(a,b,a+b))", "13|29"),
        ("=BYROW(B2:C3,LAMBDA(row,SUM(row)))", "13|29"),
        (
            "=GROUPBY(A2:A4,B2:B4,LAMBDA(g,SUM(g)),0,1)",
            "Date,9|Fig,8|Total,17",
        ),
        ("=LAMBDA(x,MAP(B2:B3,LAMBDA(x,x+1)))(100)", "4|10"),
    ] {
        assert_eq!(block(input), want, "{input}");
    }
}

#[test]
fn named_lambdas_are_bounded_and_survive_excel() {
    let mut wb = session(&[]).workbook().clone();
    for (name, body) in [
        ("Factorial", "LAMBDA(n,IF(n<2,1,n*Factorial(n-1)))"),
        ("Looping", "LAMBDA(x,Looping(x))"),
        ("ضعف", "LAMBDA(عدد,عدد*2)"),
    ] {
        wb.defined_names.insert(name.into(), body.into());
    }
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "A1", "=Factorial(5)");
    put(&mut s, "A2", "=Looping(1)");
    put(&mut s, "A3", "=ضعف(4)");
    put(&mut s, "B1", "=MAP(A3,LAMBDA(x,x+1))");
    assert_eq!(region(&s, "A1:A3"), "120|#NUM!|8");
    let bytes = saved(&s);
    assert!(part(&bytes, "xl/workbook.xml").contains("_xlfn.LAMBDA(_xlpm.عدد"));
    assert!(part(&bytes, "xl/worksheets/sheet1.xml").contains("_xlfn.MAP(A3,_xlfn.LAMBDA(_xlpm.x"));
    let wb = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    let mut again = EditSession::from_workbook(wb);
    assert_eq!(
        jadawel_core::formula::shown_formula(&formula(&again, "B1")),
        "MAP(A3,LAMBDA(x,x+1))"
    );
    put(&mut again, "A3", "=ضعف(5)");
    assert_eq!(shown(&again, "B1"), "11");
}

#[test]
fn excel_lambda_prefixes_are_only_in_the_file() {
    for input in [
        "MAP(B2:B3,LAMBDA(x,x+1))",
        "REDUCE(0,B2:B3,LAMBDA(a,x,a+x))",
        "SCAN(0,B2:B3,LAMBDA(a,x,a+x))",
        "BYROW(B2:C3,SUM)",
        "BYCOL(B2:C3,AVERAGE)",
        "MAKEARRAY(2,2,LAMBDA(i,j,i*j))",
        "LAMBDA(x,[y],ISOMITTED(y))(1)",
        "GROUPBY(A2:A4,B2:B4,SUM,0,0)",
        "PIVOTBY(A2:A4,A2:A4,B2:B4,COUNT,0,0,,0)",
        "PERCENTOF(2,4)",
    ] {
        let mut s = session(FRUIT);
        put(&mut s, "E1", &format!("={input}"));
        let bytes = saved(&s);
        let xml = part(&bytes, "xl/worksheets/sheet1.xml");
        let (name, _) = input.split_once('(').unwrap();
        assert!(xml.contains(&format!("_xlfn.{name}(")), "{input}");
        if input.contains("ISOMITTED") {
            assert!(xml.contains("_xlfn.ISOMITTED(_xlpm.y)"));
        }
        let wb = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
        let again = EditSession::from_workbook(wb);
        assert_eq!(
            jadawel_core::formula::shown_formula(&formula(&again, "E1")),
            input
        );
        assert_eq!(region(&s, "E1:H8"), region(&again, "E1:H8"), "{input}");
    }
}

#[test]
fn shape_ranges() {
    for (input, expected) in [
        ("=TAKE(A2:C4,2,-2)", "3,10|9,20"),
        ("=TAKE(A2:C4,-1,9)", "Fig,5,30"),
        ("=TAKE(A2:C4,,1)", "Fig|Date|Fig"),
        ("=DROP(A2:C4,1,-1)", "Date,9|Fig,5"),
        ("=DROP(A2:C4,-2,1)", "3,10"),
        ("=DROP(A2:C4,,2)", "10|20|30"),
        ("=DROP(A2:C4,3)", "#CALC!"),
        ("=TAKE(A2:C4,0)", "#CALC!"),
        ("=TAKE(A2:C4,1/0)", "#DIV/0!"),
        ("=EXPAND(B2,2,2)", "3,#N/A|#N/A,#N/A"),
        ("=EXPAND(B2:B3,,2,0)", "3,0|9,0"),
        ("=EXPAND(A2:C4,2)", "#VALUE!"),
        ("=CHOOSECOLS(A2:C3,-1,1,-1)", "10,Fig,10|20,Date,20"),
        ("=CHOOSEROWS(B2:C4,{3;1},-2)", "5,30|3,10|9,20"),
        ("=CHOOSECOLS(A2:C3,0)", "#VALUE!"),
        ("=CHOOSEROWS(A2:C3,-3)", "#VALUE!"),
        ("=HSTACK(B2:B3,C2,1/0)", "3,10,#DIV/0!|9,#N/A,#N/A"),
        ("=VSTACK(A2:B2,A3)", "Fig,3|Date,#N/A"),
        ("=TOCOL(B2:C3)", "3|10|9|20"),
        ("=TOROW(B2:C3,,TRUE)", "3,9,10,20"),
        ("=TOROW(B2:C3,4)", "#VALUE!"),
        ("=WRAPROWS(B2:B4,2)", "3,9|5,#N/A"),
        ("=WRAPCOLS(B2:B4,2,0)", "3,5|9,0"),
        ("=WRAPROWS(B2:B3,9)", "3,9"),
        ("=WRAPROWS(B2:C3,2)", "#VALUE!"),
        ("=WRAPCOLS(B2:B4,0)", "#NUM!"),
        ("=TRANSPOSE(B2:C3)", "3,9|10,20"),
        ("=TRIMRANGE(B6:D8)", "7,50"),
        ("=TRIMRANGE(B6:D8,0,2)", "7,50|0,0|0,0"),
        ("=TRIMRANGE(B6:D8,1,0)", "7,50,0|0,0,0|0,0,0"),
        ("=TRIMRANGE(B6:D8,-1)", "#VALUE!"),
        ("=TAKE(B:B,3)", "Sold|3|9"),
        ("=TRIMRANGE(B:B)", "Sold|3|9|5|1|7"),
        ("=TOCOL(B:B,1)", "Sold|3|9|5|1|7"),
        ("=SUM(TAKE(VSTACK(B2:B3,B4),-2))", "14"),
    ] {
        assert_eq!(block(input), expected, "{input}");
    }
}

#[test]
fn blanks_and_errors_are_distinct_before_spilling() {
    let mut s = session(&[("B2", "1"), ("B3", "=1/0"), ("C3", "4")]);
    for (mode, expected) in [
        (0, "1,0,#DIV/0!,4"),
        (1, "1,#DIV/0!,4"),
        (2, "1,0,4"),
        (3, "1,4"),
    ] {
        put(&mut s, "E1", &format!("=TOROW(B2:C3,{mode})"));
        assert_eq!(region(&s, "E1:H1"), expected);
    }
    put(&mut s, "E1", "=TOCOL(B2:C3,1,TRUE)");
    assert_eq!(region(&s, "E1:E3"), "1|#DIV/0!|4");
    put(&mut s, "E1", "=TOCOL(A1:A3,3)");
    assert_eq!(shown(&s, "E1"), "#CALC!");
    put(&mut s, "E1", "=TRIMRANGE(A1:D4,1,3)");
    assert_eq!(region(&s, "E1:H4"), "1,0|#DIV/0!,4|0,0");
}

#[test]
fn shaping_spills_round_trip_in_logical_column_order() {
    for body in [
        "TAKE(A1:B2,2)",
        "DROP(A1:B3,-1)",
        "EXPAND(A1:B2,2,2)",
        "CHOOSECOLS(A1:B2,1,2)",
        "CHOOSEROWS(A1:B2,1,2)",
        "HSTACK(A1:A2,B1:B2)",
        "VSTACK(A1:B1,A2:B2)",
        "TOCOL(A1:B2)",
        "TOROW(A1:B2)",
        "WRAPCOLS(A1:A4,2)",
        "WRAPROWS(A1:A4,2)",
        "TRANSPOSE(A1:B2)",
        "TRIMRANGE(A1:C2)",
    ] {
        let mut s = EditSession::new_blank(true);
        for (cell, input) in [
            ("A1", "1"),
            ("B1", "2"),
            ("A2", "3"),
            ("B2", "4"),
            ("A3", "5"),
            ("A4", "6"),
        ] {
            put(&mut s, cell, input);
        }
        put(&mut s, "E1", &format!("={body}"));
        let bytes = saved(&s);
        let path = "xl/worksheets/sheet1.xml";
        let xml = part(&bytes, path);
        let prefix = if body.starts_with("TRANSPOSE") {
            ""
        } else {
            "_xlfn."
        };
        assert!(xml.contains(&format!(">{prefix}{body}</f>")), "{xml}");
        assert!(xml.contains("rightToLeft=\"1\"") && xml.contains("cm=\"1\""));
        assert!(part(&bytes, "xl/metadata.xml").contains("XLDAPR"));
        let plain = with_part(&bytes, path, |xml| xml.replace("_xlfn.", ""));
        for data in [&bytes, &plain] {
            let wb = parse_bytes(data, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
            assert!(wb.sheets[0].get_cell(0, 4).unwrap().spill.is_some());
            let mut again = EditSession::from_workbook(wb);
            assert_eq!(
                jadawel_core::formula::shown_formula(&formula(&again, "E1")),
                body
            );
            put(&mut again, "A1", "9");
            assert_eq!(shown(&again, "E1"), "9", "{body}");
            assert_eq!(
                region(&again, "E1:H4"),
                region(&s, "E1:H4").replacen('1', "9", 1)
            );
        }
    }
}

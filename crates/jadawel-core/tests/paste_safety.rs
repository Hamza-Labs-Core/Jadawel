// SPDX-License-Identifier: MPL-2.0
//! A paste never changes a value silently, never makes a file that Excel refuses, and
//! never takes long or much memory, whatever is on the clipboard.
use jadawel_core::{
    model::{CellValue, MergedRange},
    table::TableCreateOptions,
    write_xlsx, Clip, EditSession, FillDirection, PasteMode,
};
use std::io::Read;
use std::time::{Duration, Instant};

mod cells;
use cells::*;

/// One row of `XML Spreadsheet` cells, with the styles they use.
fn xml(styles: &str, rows: &str) -> String {
    format!(
        r#"<Workbook xmlns:ss="urn:schemas-microsoft-com:office:spreadsheet"><Styles>{styles}</Styles><Worksheet><Table>{rows}</Table></Worksheet></Workbook>"#
    )
}

fn from_xml(styles: &str, rows: &str) -> Clip {
    Clip::from_xml_spreadsheet(&xml(styles, rows), None).unwrap()
}

/// A cell of Excel's HTML that shows `text` with the format `code`.
fn excel_html(cells: &[(&str, &str)]) -> Clip {
    let cells: String = cells
        .iter()
        .map(|(text, code)| {
            let code: String = code.chars().map(css_escape).collect();
            format!(r#"<td style='mso-number-format:"{code}"'>{text}</td>"#)
        })
        .collect();
    let html = format!(
        r#"<html xmlns:x="urn:schemas-microsoft-com:office:excel"><table><tr>{cells}</tr></table></html>"#
    );
    Clip::from_html(&html, None).unwrap()
}

fn css_escape(c: char) -> String {
    match c {
        '"' | '\'' | '<' | '>' | '&' => format!("\\{:04x}", c as u32),
        _ if c.is_ascii_punctuation() => format!("\\{c}"),
        _ => c.into(),
    }
}

fn part(bytes: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut out = String::new();
    zip.by_name(name).unwrap().read_to_string(&mut out).unwrap();
    out
}

fn code(s: &EditSession, cell: &str) -> String {
    let c = at(cell);
    let cell = s.workbook().sheets[0].get_cell(c.start_row, c.start_col);
    let code = s.workbook().format_code_for(cell.unwrap().style_id);
    code.unwrap().to_owned()
}

fn table(s: &mut EditSession, range: &str, total_row: bool) {
    let r = at(range);
    let options = TableCreateOptions {
        name: Some("Sales".into()),
        total_row,
        ..Default::default()
    };
    s.create_table(0, r.start_row, r.start_col, r.end_row, r.end_col, options)
        .unwrap();
}

/// Label, function and formula of a column's total.
fn total(s: &EditSession, column: usize) -> [String; 3] {
    let column = &s.workbook().sheets[0].tables[0].columns[column];
    [
        &column.totals_row_label,
        &column.totals_row_function,
        &column.totals_row_formula,
    ]
    .map(|part| part.clone().unwrap_or_default())
}

fn within(limit: Duration, what: &str, run: impl FnOnce()) {
    let start = Instant::now();
    run();
    let took = start.elapsed();
    assert!(took < limit, "{what} took {took:?}");
}

// ---- Files that Excel refuses ----

#[test]
fn formats_that_excel_refuses_are_translated_or_left_out() {
    let formats = [
        ("[HIJ][$-2060401]dd/mm/yyyy", "B2[$-2060401]dd/mm/yyyy"),
        ("[ENG][$-409]d\\-mmm\\-yy;@", "[$-409]d\\-mmm\\-yy;@"),
        ("Yes/No", "\"Yes\";\"Yes\";\"No\""),
        ("On/Off", "\"On\";\"On\";\"Off\""),
        ("[[[", "General"),
        ("\"open", "General"),
        ("0 [Blau]", "General"),
        ("#,##0.00\\ \"ر.س\"", "#,##0.00\\ \"ر.س\""),
    ];
    let long = format!("0\"{}\"", "x".repeat(5000));
    let styles: String = formats
        .iter()
        .map(|(from, _)| *from)
        .chain([long.as_str()])
        .enumerate()
        .map(|(i, from)| {
            let from = from.replace('"', "&quot;");
            format!(r#"<Style ss:ID="s{i}"><NumberFormat ss:Format="{from}"/></Style>"#)
        })
        .collect();
    let cells: String = (0..=formats.len())
        .map(|i| format!(r#"<Cell ss:StyleID="s{i}"><Data ss:Type="Number">46000</Data></Cell>"#))
        .collect();
    let mut s = session(&[]);
    paste(
        &mut s,
        "A1",
        &from_xml(&styles, &format!("<Row>{cells}</Row>")),
    );
    for (i, (_, want)) in formats.iter().enumerate() {
        let cell = format!("{}1", (b'A' + i as u8) as char);
        assert_eq!(value(&s, &cell), CellValue::Number(46000.0));
        assert_eq!(code(&s, &cell), *want);
    }
    assert_eq!(code(&s, "I1"), "General");
    let saved = part(&write_xlsx(s.workbook()).unwrap(), "xl/styles.xml");
    for refused in ["[HIJ]", "[ENG]", "Yes/No", "[[[", "xxxxxxxx"] {
        assert!(!saved.contains(refused), "{refused}");
    }
}

#[test]
fn libreoffice_formats_and_booleans_keep_their_meaning() {
    let html = r#"<html><head><meta name="generator" content="LibreOffice 24.8"/></head><body><table><tr><td sdval="1" sdnum="1033;0;BOOLEAN">TRUE</td><td sdval="0" sdnum="1033;0;BOOLEAN">FALSE</td><td sdval="46361" sdnum="1031;0;TT.MM.JJJJ">05.12.2026</td><td sdval="46361" sdnum="1033;0;NNNNMMMM D, YYYY">Saturday, December 5, 2026</td><td sdval="46361" sdnum="1033;0;QQ YYYY">4th quarter 2026</td></tr></table></body></html>"#;
    let mut s = session(&[]);
    paste(&mut s, "A1", &Clip::from_html(html, None).unwrap());
    assert_eq!(value(&s, "A1"), CellValue::Bool(true));
    assert_eq!(value(&s, "B1"), CellValue::Bool(false));
    assert_eq!(shown(&s, "C1"), "05.12.2026");
    assert_eq!(shown(&s, "D1"), "Saturday, December 5, 2026");
    // Not a format that anyone here knows, so what the cell shows is kept.
    assert_eq!(value(&s, "E1"), CellValue::text("4th quarter 2026"));

    let boolean = r#"<Style ss:ID="b"><NumberFormat ss:Format="BOOLEAN"/></Style>"#;
    let row = r#"<Row><Cell ss:StyleID="b"><Data ss:Type="Number">1</Data></Cell></Row>"#;
    paste(&mut s, "A2", &from_xml(boolean, row));
    assert_eq!(value(&s, "A2"), CellValue::Bool(true));
}

const ARRAY: &str = r#"<Row><Cell ss:ArrayRange="RC:R[1]C" ss:Formula="=R1C5:R2C5*2"><Data ss:Type="Number">2</Data></Cell></Row><Row><Cell><Data ss:Type="Number">4</Data></Cell></Row>"#;

#[test]
fn an_array_formula_is_never_placed_in_a_table() {
    let mut s = session(&[
        ("A1", "h"),
        ("A2", "1"),
        ("A3", "2"),
        ("E1", "1"),
        ("E2", "2"),
    ]);
    table(&mut s, "A1:A4", false);
    let clip = from_xml("", ARRAY);
    assert!(refused(&mut s, "A2", &clip).contains("array formula"));
    // Right below the table it stays outside.
    paste(&mut s, "A5", &clip);
    assert_eq!(s.workbook().sheets[0].tables[0].range, at("A1:A4"));
    assert_eq!(shown(&s, "A6"), "4");
    // Moving it there is the same thing.
    let error = s.move_range(0, at("A5:A6"), 0, (1, 0)).unwrap_err();
    assert!(error.to_string().contains("array formula"));
}

#[test]
fn a_total_row_says_what_its_cells_hold() {
    let mut s = session(&[
        ("A1", "Item"),
        ("B1", "Price"),
        ("A2", "x"),
        ("B2", "3"),
        ("B3", "4"),
        ("E1", "7"),
        ("E2", "all"),
        ("E3", "TRUE"),
    ]);
    table(&mut s, "A1:B4", true);
    put(&mut s, "B4", "=SUBTOTAL(109,Sales[Price])");
    assert_eq!(total(&s, 1), ["", "sum", ""]);
    // Typing, pasting, filling and clearing.
    put(&mut s, "B4", "12.5");
    assert_eq!(total(&s, 1), ["", "custom", "12.5"]);
    assert_eq!(
        (formula(&s, "B4"), shown(&s, "B4")),
        ("12.5".into(), "12.5".into())
    );
    let (number, text, truth) = (copy(&s, "E1"), copy(&s, "E2"), copy(&s, "E3"));
    paste(&mut s, "B4", &number);
    assert_eq!(total(&s, 1), ["", "custom", "7"]);
    assert_eq!(value(&s, "B4"), CellValue::Number(7.0));
    paste(&mut s, "A4", &text);
    assert_eq!(total(&s, 0), ["all", "", ""]);
    paste(&mut s, "A4", &truth);
    assert_eq!(total(&s, 0), ["", "custom", "TRUE"]);
    put(&mut s, "A4", "=1+2");
    s.fill_range(0, 3, 0, 3, 1, FillDirection::Right).unwrap();
    assert_eq!(total(&s, 1), ["", "custom", "1+2"]);
    s.clear_range(0, 3, 0, 3, 1).unwrap();
    assert_eq!((total(&s, 0), total(&s, 1)), Default::default());
    // A total that refers to a cell follows it.
    put(&mut s, "B4", "=E1*2");
    s.insert_rows(0, 0, 1).unwrap();
    assert_eq!(total(&s, 1), ["", "custom", "E2*2"]);
    let xml = part(&write_xlsx(s.workbook()).unwrap(), "xl/tables/table1.xml");
    assert!(
        xml.contains("<totalsRowFormula>E2*2</totalsRowFormula>"),
        "{xml}"
    );
    s.undo();
    assert_eq!(total(&s, 1), ["", "custom", "E1*2"]);
}

// ---- Wrong or lost data ----

#[test]
fn a_shown_value_is_understood_or_kept_as_text() {
    let mut s = session(&[]);
    let number = CellValue::Number;
    for (text, code, want) in [
        ("12:30", "h:mm", number(12.5 / 24.0)),
        ("25:30", "[h]:mm", number(25.5 / 24.0)),
        ("1.50E+05", "0.00E+00", number(150000.0)),
        ("1/2", "# ?/?", number(0.5)),
        ("5 of 10", "0\" of 10\"", number(5.0)),
        ("1,500", "0.000", number(1.5)),
        ("$1,240.00", "\"$\"#,##0.00", number(1240.0)),
        ("01/09/47", "[HIJ]dd/mm/yy", CellValue::text("01/09/47")),
        ("01/09/47", "dd/mm/yy", CellValue::text("01/09/47")),
        ("05/12/2026", "Short Date", CellValue::text("05/12/2026")),
        ("12:30 or so", "h:mm", CellValue::text("12:30 or so")),
        ("1,500", "[[[", CellValue::text("1,500")),
        ("TRUE", "0.00", CellValue::Bool(true)),
    ] {
        paste(&mut s, "A1", &excel_html(&[(text, code)]));
        assert_eq!(value(&s, "A1"), want, "{text} as {code}");
    }
    for (text, code, day) in [
        ("25/12/2026", "Short Date", "2026-12-25"),
        ("12/25/2026", "Short Date", "2026-12-25"),
        ("05/12/2026", "dd/mm/yyyy", "05/12/2026"),
    ] {
        paste(&mut s, "A1", &excel_html(&[(text, code)]));
        assert!(matches!(value(&s, "A1"), CellValue::Number(_)), "{text}");
        assert_eq!(shown(&s, "A1"), day);
    }
}

#[test]
fn the_day_that_only_excel_has_is_a_date() {
    let style = r#"<Style ss:ID="d"><NumberFormat ss:Format="yyyy\-mm\-dd"/></Style>"#;
    let row = r#"<Row><Cell ss:StyleID="d"><Data ss:Type="DateTime">1900-02-29T00:00:00.000</Data></Cell></Row>"#;
    let mut s = session(&[]);
    paste(&mut s, "A1", &from_xml(style, row));
    assert_eq!(value(&s, "A1"), CellValue::Number(60.0));
    assert_eq!(shown(&s, "A1"), "1900-02-29");
}

#[test]
fn formulas_and_arrays_that_become_values_are_counted() {
    let mut s = session(&[("E1", "1"), ("E2", "2")]);
    let whole = from_xml("", ARRAY);
    let report = paste(&mut s, "A1", &whole);
    assert_eq!((report.formulas_as_values, report.arrays_as_values), (0, 0));
    // The first cell, and one that only has a result.
    for part in ["A1", "A2"] {
        let clip = copy(&s, part);
        let report = paste(&mut s, "C1", &clip);
        assert_eq!(report.arrays_as_values, 1, "{part}");
        assert_eq!(formula(&s, "C1"), "");
    }
    // Excel leaves out a row of it that a filter hides, whichever row that is.
    for hidden in [0, 1] {
        let mut rows = ARRAY.split_inclusive("</Row>").map(str::to_owned);
        let mut rows = [rows.next().unwrap(), rows.next().unwrap()];
        rows[hidden] = rows[hidden].replace("<Row>", r#"<Row ss:Hidden="1">"#);
        let clip = Clip::from_xml_spreadsheet(&xml("", &rows.concat()), Some("4\r\n")).unwrap();
        assert_eq!(clip.rows(), 1);
        assert_eq!(paste(&mut s, "C1", &clip).arrays_as_values, 1, "{hidden}");
    }
    // Copied from Excel without its second row.
    let half = from_xml("", ARRAY.split_inclusive("</Row>").next().unwrap());
    assert_eq!(paste(&mut s, "C1", &half).arrays_as_values, 1);
    // Further away than half a sheet, where it cannot be moved from.
    let far = r#"<Row><Cell ss:Formula="=R[600000]C"><Data ss:Type="Number">5</Data></Cell></Row>"#;
    let report = paste(&mut s, "C1", &from_xml("", far));
    assert_eq!(report.formulas_as_values, 1);
    assert_eq!(shown(&s, "C1"), "5");
}

#[test]
fn an_array_formula_is_not_split_by_a_filter() {
    let mut s = session(&[
        ("H1", "k"),
        ("H2", "a"),
        ("H3", "b"),
        ("H4", "a"),
        ("E1", "1"),
        ("E2", "2"),
    ]);
    filter(&mut s, "H1:H4", 7, &["a"]);
    let clip = from_xml("", ARRAY);
    assert!(refused(&mut s, "A2", &clip).contains("filter"));
}

#[test]
fn whole_columns_and_rows_clear_what_they_land_on() {
    let mut s = session(&[
        ("A1", "1"),
        ("A2", "2"),
        ("D1", "old"),
        ("D9", "old"),
        ("E9", "stays"),
        ("F9", "old"),
    ]);
    let clip = copy(&s, "A1:A1048576");
    let report = paste(&mut s, "D1", &clip);
    assert_eq!(report.range, at("D1:D2"));
    assert_eq!(column(&s, "D", 1..=3), ["1", "2", ""]);
    assert_eq!(
        (shown(&s, "D9"), shown(&s, "E9")),
        ("".into(), "stays".into())
    );
    s.paste(0, at("F1"), &clip, PasteMode::Values).unwrap();
    assert_eq!(shown(&s, "F9"), "");
    // Three whole columns at once.
    paste(&mut s, "G1:I1048576", &clip);
    assert_eq!((shown(&s, "G2"), shown(&s, "I2")), ("2".into(), "2".into()));

    // A row that a filter hides keeps its values.
    let mut s = session(&[
        ("A1", "1"),
        ("D1", "k"),
        ("D2", "a"),
        ("D3", "b"),
        ("D4", "a"),
        ("F3", "hidden"),
        ("F4", "old"),
    ]);
    let clip = copy(&s, "A1:A1048576");
    filter(&mut s, "D1:D4", 3, &["a"]);
    paste(&mut s, "F1", &clip);
    assert_eq!(
        (shown(&s, "F3"), shown(&s, "F4")),
        ("hidden".into(), "".into())
    );
}

#[test]
fn newer_functions_are_saved_as_excel_names_them() {
    let mut s = session(&[
        ("A1", "=SEQUENCE(3)"),
        ("C1", "=XLOOKUP(1,A1:A3,A1:A3)"),
        ("D1", "=SUM(FILTER(A1:A3,A1:A3>1))"),
        ("E1", "=LET(x,2,x*3)"),
        ("F1", "=SUM(1,2)"),
    ]);
    let sheet = part(
        &write_xlsx(s.workbook()).unwrap(),
        "xl/worksheets/sheet1.xml",
    );
    for saved in [
        ">_xlfn.SEQUENCE(3)<",
        ">_xlfn.XLOOKUP(1,A1:A3,A1:A3)<",
        ">SUM(_xlfn._xlws.FILTER(A1:A3,A1:A3&gt;1))<",
        ">_xlfn.LET(_xlpm.x,2,_xlpm.x*3)<",
        ">SUM(1,2)<",
    ] {
        assert!(sheet.contains(saved), "{saved} in {sheet}");
    }
    // The prefixes stay in the file.
    let again = EditSession::from_workbook(reopened(s.workbook()));
    assert_eq!(
        jadawel_core::formula::shown_formula(&formula(&again, "E1")),
        "LET(x,2,x*3)"
    );
    assert_eq!(value(&again, "C1"), value(&s, "C1"));
    // A table names them the same way.
    for (cell, input) in [("A10", "h"), ("A11", "1"), ("A12", "2")] {
        put(&mut s, cell, input);
    }
    table(&mut s, "A10:A13", true);
    put(&mut s, "A13", "=TEXTJOIN(\",\",TRUE,A11:A12)");
    let xml = part(&write_xlsx(s.workbook()).unwrap(), "xl/tables/table1.xml");
    assert!(
        xml.contains("<totalsRowFormula>_xlfn.TEXTJOIN(\",\",TRUE,A11:A12)</totalsRowFormula>"),
        "{xml}"
    );
}

#[test]
fn headers_can_swap_their_names() {
    let mut s = session(&[
        ("A1", "A"),
        ("B1", "B"),
        ("A2", "1"),
        ("B2", "2"),
        ("D1", "B"),
        ("E1", "A"),
    ]);
    table(&mut s, "A1:B2", false);
    put(&mut s, "G1", "=SUM(Sales[A])");
    put(&mut s, "G2", "=SUM(Sales[B])");
    let clip = copy(&s, "D1:E1");
    paste(&mut s, "A1", &clip);
    assert_eq!((shown(&s, "A1"), shown(&s, "B1")), ("B".into(), "A".into()));
    assert_eq!(formula(&s, "G1"), "SUM(Sales[B])");
    assert_eq!(formula(&s, "G2"), "SUM(Sales[A])");
}

// ---- Time and memory ----

#[test]
fn a_text_full_of_ampersands_is_read_quickly() {
    let html = format!("<table><tr><td>{}</td></tr></table>", "&".repeat(800_000));
    within(Duration::from_secs(5), "unescaping", || {
        let _ = Clip::from_html(&html, None);
    });
    let attribute = format!(
        "<table><tr><td title=\"{}\">&#x41;&hellip;&#x10FFFD;</td></tr></table>",
        "&".repeat(800_000)
    );
    within(Duration::from_secs(5), "unescaping", || {
        let clip = Clip::from_html(&attribute, None).unwrap();
        let mut s = session(&[]);
        paste(&mut s, "A1", &clip);
        assert_eq!(shown(&s, "A1"), "A…\u{10FFFD}");
    });
}

#[test]
fn merged_cells_cannot_cover_more_than_one_limit_together() {
    let merged = r#"<Cell ss:MergeAcross="16383" ss:MergeDown="1000"/>"#;
    assert!(Clip::from_xml_spreadsheet(&xml("", &format!("<Row>{merged}</Row>")), None).is_none());
    let one = r#"<Row><Cell ss:MergeAcross="999" ss:MergeDown="99"/></Row>"#;
    let gap = |i: u32| one.replace("<Row", &format!(r#"<Row ss:Index="{}""#, i * 100 + 1));
    let rows: String = (0..3).map(gap).collect();
    assert!(Clip::from_xml_spreadsheet(&xml("", &rows), None).is_none());
    assert_eq!(from_xml("", one).cols(), 1000);

    let td = "<tr><td colspan=1000 rowspan=100>x</td></tr>";
    let html = |n: usize| format!("<table>{}</table>", td.repeat(n));
    assert!(Clip::from_html(&html(2), None).is_some());
    assert!(Clip::from_html(&html(3), None).is_none());
}

#[test]
fn repeated_rows_rules_and_formats_are_read_once() {
    // The same hidden rows over and over.
    let row = r#"<Row ss:Index="1" ss:Span="1000000" ss:Hidden="1"/>"#;
    within(Duration::from_secs(5), "hidden rows", || {
        let _ = Clip::from_xml_spreadsheet(&xml("", &row.repeat(500)), Some("1"));
    });
    // A long rule that every cell uses.
    let rule = "color:red;".repeat(20_000);
    let cells = "<tr class=a><td class=a>x</td></tr>".repeat(5_000);
    let html = format!("<style>.a{{{rule}}}</style><table>{cells}</table>");
    within(Duration::from_secs(5), "class rules", || {
        assert_eq!(Clip::from_html(&html, None).unwrap().rows(), 5_000);
    });
    // Every cell with a format of its own.
    let cells: String = (0..20_000)
        .map(|i| format!(r#"<tr><td style="mso-number-format:'0\0022 {i}\0022'">1 {i}</td></tr>"#))
        .collect();
    let html = format!("<!--office:excel--><table>{cells}</table>");
    within(Duration::from_secs(8), "formats", || {
        let clip = Clip::from_html(&html, None).unwrap();
        let mut s = session(&[]);
        let report = s
            .paste(0, MergedRange::clamped(0, 0, 0, 0), &clip, PasteMode::All)
            .unwrap();
        assert_eq!(report.range.end_row, 19_999);
    });
}

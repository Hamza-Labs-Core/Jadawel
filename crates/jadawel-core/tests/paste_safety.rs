// SPDX-License-Identifier: MPL-2.0
//! A paste never changes a value silently, never makes a file that Excel refuses, and
//! never takes long or much memory, whatever is on the clipboard.
use jadawel_core::{
    edit::TABLE_NAME_MESSAGE,
    model::{CellError, CellValue, MergedRange},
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

// ---- What Excel refuses, wherever it comes from ----

fn overlaps(s: &EditSession) -> bool {
    let merges = &s.workbook().sheets[0].merged_cells;
    merges.iter().enumerate().any(|(i, a)| {
        merges[i + 1..].iter().any(|b| {
            a.start_row <= b.end_row
                && b.start_row <= a.end_row
                && a.start_col <= b.end_col
                && b.start_col <= a.end_col
        })
    })
}

#[test]
fn merged_cells_never_overlap_and_never_hide_a_value() {
    let html =
        "<table><tr><td>a</td><td rowspan=2>b</td></tr><tr><td colspan=2>c</td></tr></table>";
    let mut s = session(&[]);
    paste(&mut s, "A1", &Clip::from_html(html, None).unwrap());
    assert!(!overlaps(&s));
    assert_eq!(
        ["A1", "B1", "A2", "B2"].map(|c| shown(&s, c)),
        ["a", "b", "c", ""]
    );
    // The cell of the next row goes beside the one that reaches down to it.
    let html =
        "<table><tr><td rowspan=2 colspan=2>a</td><td>b</td></tr><tr><td>c</td></tr></table>";
    let mut s = session(&[]);
    paste(&mut s, "A1", &Clip::from_html(html, None).unwrap());
    assert_eq!(shown(&s, "C2"), "c");
    assert_eq!(s.workbook().sheets[0].merged_cells, [at("A1:B2")]);

    let cell = |merge: &str, text: &str| {
        format!(r#"<Row><Cell {merge}><Data ss:Type="String">{text}</Data></Cell></Row>"#)
    };
    let rows = cell(r#"ss:MergeDown="1""#, "a") + &cell(r#"ss:MergeAcross="1""#, "b");
    let mut s = session(&[]);
    paste(&mut s, "A1", &from_xml("", &rows));
    assert!(!overlaps(&s));
    let hidden = &s.workbook().sheets[0].merged_cells;
    assert!(
        !hidden.contains(&at("A1:A2")),
        "it would hide the value of A2"
    );
    assert_eq!((shown(&s, "A1"), shown(&s, "A2")), ("a".into(), "b".into()));
}

/// A table `Sales` in A1:B2 with the headers Item and Price.
fn sales() -> EditSession {
    let mut s = session(&[
        ("A1", "Item"),
        ("B1", "Price"),
        ("A2", "x"),
        ("B2", "3"),
        ("E1", "North"),
        ("F1", "=E1&\" total\""),
        ("H1", "=SUM(Sales[Price])"),
    ]);
    table(&mut s, "A1:B2", false);
    s
}

fn header(s: &EditSession) -> &str {
    &s.workbook().sheets[0].tables[0].columns[1].name
}

#[test]
fn a_table_header_takes_what_a_formula_shows() {
    let mut s = sales();
    let clip = copy(&s, "F1");
    let report = paste(&mut s, "B1", &clip);
    assert_eq!(shown(&s, "B1"), "North total");
    assert_eq!(report.formulas_as_values, 1);
    assert_eq!(formula(&s, "H1"), "SUM(Sales[[North total]])");

    // The same when it is filled, down or across, and with the format of a number.
    let mut s = session(&[("A1", "0.5"), ("A2", "h"), ("A3", "1"), ("B1", "=A1*2.5")]);
    restyle(
        &mut s,
        "A1:B1",
        jadawel_core::StylePatch {
            num_fmt_code: Some(Some("0.00%".into())),
            ..Default::default()
        },
    );
    table(&mut s, "A2:B3", false);
    let report = s.fill_range(0, 0, 0, 1, 1, FillDirection::Down).unwrap();
    assert_eq!(report.formulas_as_values, 1);
    assert_eq!(
        (shown(&s, "A2"), shown(&s, "B2")),
        ("50.00%".into(), "125.00%".into())
    );
    let clip = copy(&s, "B1");
    let mut s = sales();
    paste(&mut s, "A1", &clip);
    assert_eq!(shown(&s, "A1"), "125.00%");
}

#[test]
fn header_names_fit_into_a_file() {
    for typed in [false, true] {
        let enter = |text: &str| {
            let mut s = sales();
            if typed {
                s.set_cell_input(0, 0, 1, text).unwrap();
            } else {
                let quoted = format!("\"{text}\"");
                paste(&mut s, "B1", &Clip::from_text(&quoted).unwrap());
            }
            s
        };
        // A longer name is refused, and not cut.
        for text in ["x".repeat(256), "😀".repeat(128)] {
            let mut s = sales();
            let error = if typed {
                let before = saved(&s);
                let error = s.set_cell_input(0, 0, 1, &text).unwrap_err();
                assert!(before == saved(&s));
                error.to_string()
            } else {
                refused(&mut s, "B1", &Clip::from_text(&text).unwrap())
            };
            assert!(error.contains(TABLE_NAME_MESSAGE), "{error}");
            assert_eq!((header(&s), shown(&s, "B1")), ("Price", "Price".into()));
        }
        assert_eq!(header(&enter(&"x".repeat(255))), "x".repeat(255));
        assert_eq!(
            header(&enter(&("😀".repeat(127) + "x"))),
            "😀".repeat(127) + "x"
        );
        // A name that is taken gets a number, if there is room for it.
        let mut s = enter(&"x".repeat(254));
        put(&mut s, "A1", &"x".repeat(254));
        let first = &s.workbook().sheets[0].tables[0].columns[0].name;
        assert_eq!(*first, "x".repeat(254) + "2");

        // Text that looks like a letter in a file stays what it is.
        let s = enter("_x0041_");
        assert_eq!(header(&s), "_x005F_x0041_");
        assert_eq!(shown(&s, "B1"), "_x0041_");
        assert_eq!(formula(&s, "H1"), "SUM(Sales[_x0041_])");
        assert_eq!(shown(&s, "H1"), "3", "the column is found");
        let again = EditSession::from_workbook(reopened(s.workbook()));
        assert_eq!(header(&again), "_x005F_x0041_");
        assert_eq!(shown(&again, "B1"), "_x0041_");

        // Also in a name that is written anew.
        let s = enter("a\n_x0041_");
        assert_eq!(header(&s), "a_x000a__x005F_x0041_");
        assert_eq!(shown(&s, "B1"), "a\n_x0041_");
        assert_eq!(shown(&s, "H1"), "3");

        let s = enter("a\nb");
        assert_eq!(header(&s), "a_x000a_b");
        assert_eq!(shown(&s, "B1"), "a\nb");
        assert_eq!(formula(&s, "H1"), "SUM(Sales[[a\nb]])");
        let bytes = write_xlsx(s.workbook()).unwrap();
        assert!(part(&bytes, "xl/tables/table1.xml").contains("name=\"a_x000a_b\""));
        assert!(part(&bytes, "xl/sharedStrings.xml").contains("a\nb"));
        // Opened again, nothing about the table changes.
        let again = EditSession::from_workbook(reopened(s.workbook()));
        assert!(!again.workbook().sheets[0].tables[0].dirty);
        assert_eq!(shown(&again, "B1"), "a\nb");
        assert_eq!(
            part(
                &write_xlsx(again.workbook()).unwrap(),
                "xl/tables/table1.xml"
            ),
            part(&bytes, "xl/tables/table1.xml")
        );
    }
}

#[test]
fn fonts_with_long_names_are_left_out() {
    for (len, kept) in [(31, true), (32, false)] {
        let name = "F".repeat(len);
        let html = format!(
            "<!--office:excel--><table><tr><td style=\"font-family:'{name}'\">a</td></tr></table>"
        );
        let style = format!(r#"<Style ss:ID="s1"><Font ss:FontName="{name}"/></Style>"#);
        let row = r#"<Row><Cell ss:StyleID="s1"><Data ss:Type="Number">1</Data></Cell></Row>"#;
        for clip in [Clip::from_html(&html, None).unwrap(), from_xml(&style, row)] {
            let mut s = session(&[]);
            paste(&mut s, "A1", &clip);
            assert_eq!(*style_of(&s, "A1") == *name, kept, "{len}");
        }
    }
}

fn style_of<'a>(s: &'a EditSession, cell: &str) -> &'a str {
    &style(s, cell).font.family
}

#[test]
fn a_table_does_not_grow_over_an_array_formula() {
    let mut s = sales();
    paste(&mut s, "B3", &from_xml("", ARRAY));
    put(&mut s, "A3", "typed");
    assert_eq!(s.workbook().sheets[0].tables[0].range, at("A1:B2"));
    paste(&mut s, "A3", &Clip::from_text("pasted").unwrap());
    assert_eq!(s.workbook().sheets[0].tables[0].range, at("A1:B2"));
    // Without one it grows.
    let mut s = sales();
    put(&mut s, "A3", "typed");
    assert_eq!(s.workbook().sheets[0].tables[0].range, at("A1:B3"));
}

#[test]
fn a_number_in_an_unknown_format_stays_as_it_was_shown() {
    let styles = r#"<Style ss:ID="s1"><NumberFormat ss:Format="[DBNum1][DBNum1]0"/></Style>"#;
    let cell =
        |n: &str| format!(r#"<Cell ss:StyleID="s1"><Data ss:Type="Number">{n}</Data></Cell>"#);
    let row = format!("<Row>{}{}{}</Row>", cell("1.5"), cell("7"), cell("8"));
    let clip = Clip::from_xml_spreadsheet(&xml(styles, &row), Some("一.五\t7\t###")).unwrap();
    let mut s = session(&[]);
    paste(&mut s, "A1", &clip);
    assert_eq!(value(&s, "A1"), CellValue::text("一.五"));
    assert_eq!(value(&s, "B1"), CellValue::Number(7.0));
    assert_eq!(value(&s, "C1"), CellValue::Number(8.0));
    assert_eq!(code(&s, "A1"), "General");
}

#[test]
fn pasted_formats_stay_below_the_limits_of_excel() {
    let numbers = |from: usize, to: usize| {
        let cells: String = (from..to)
            .map(|i| {
                format!(r#"<tr><td style="mso-number-format:'0\0022 {i}\0022'">1 {i}</td></tr>"#)
            })
            .collect();
        Clip::from_html(&format!("<!--office:excel--><table>{cells}</table>"), None).unwrap()
    };
    let mut s = session(&[]);
    paste(&mut s, "A1", &numbers(0, 200));
    let more = refused(&mut s, "C1", &numbers(200, 201));
    assert!(
        more.contains("more number formats than Excel can keep"),
        "{more}"
    );
    // Formats that are there already are no more of them, and values have none.
    paste(&mut s, "C1", &numbers(100, 200));
    s.paste(0, at("D1"), &numbers(200, 300), PasteMode::Values)
        .unwrap();

    let fills = |n: u32| {
        let cells: String = (1..=n)
            .map(|i| format!("<tr><td style='background:#{i:06x}'>1</td></tr>"))
            .collect();
        Clip::from_html(&format!("<!--office:excel--><table>{cells}</table>"), None).unwrap()
    };
    let mut s = session(&[]);
    let more = refused(&mut s, "A1", &fills(64_001));
    assert!(more.contains("more formats than Excel can keep"), "{more}");
}

#[test]
fn formulas_texts_and_numbers_are_not_too_long_for_a_file() {
    let mut s = session(&[]);
    let mut enter = |raw: String| s.set_cell_input(0, 0, 0, &raw).is_ok();
    // A long sum must not run out of stack either.
    let sum = |terms: usize| format!("=1{}", "+1".repeat(terms));
    assert!(enter(sum(4095)));
    assert!(!enter(sum(4096)), "8,193 characters");
    // What counts is the file, where newer functions have a prefix.
    let concat = |n: usize| format!("={}", vec!["CONCAT(1)"; n].join("&"));
    assert!(enter(concat(512)));
    assert!(!enter(concat(513)));
    assert!(enter("😀".repeat(16_383)));
    assert!(!enter("😀".repeat(16_384)));

    let mut s = session(&[]);
    for terms in [50, 100, 1500] {
        put(&mut s, "A1", &sum(terms));
    }
    for text in [concat(513), "😀".repeat(16_384)] {
        refused(&mut s, "A1", &Clip::from_text(&text).unwrap());
    }
    for (raw, saved) in [
        ("1E300", "<v>1E300</v>"),
        ("-1E300", "<v>-1E300</v>"),
        ("1E-300", "<v>1E-300</v>"),
        ("1234567890123", "<v>1234567890123</v>"),
        ("0.000001", "<v>0.000001</v>"),
    ] {
        put(&mut s, "A1", raw);
        put(&mut s, "A2", "=A1");
        let xml = part(
            &write_xlsx(s.workbook()).unwrap(),
            "xl/worksheets/sheet1.xml",
        );
        assert_eq!(xml.matches(saved).count(), 2, "{raw}: {xml}");
        assert_eq!(
            EditSession::from_workbook(reopened(s.workbook()))
                .workbook()
                .sheets[0]
                .get_cell(0, 0)
                .unwrap()
                .value,
            value(&s, "A1")
        );
    }
}

// ---- Dates that count from 1904 ----

fn book(date_1904: bool, cells: &[(&str, &str, &str)]) -> EditSession {
    let mut wb = EditSession::new_blank(false).workbook().clone();
    wb.date_1904 = date_1904;
    let mut s = EditSession::from_workbook(wb);
    for (cell, input, code) in cells {
        put(&mut s, cell, input);
        let num_fmt_code = Some(Some((*code).into()));
        let patch = jadawel_core::StylePatch {
            num_fmt_code,
            ..Default::default()
        };
        restyle(&mut s, cell, patch);
    }
    s
}

#[test]
fn dates_stay_the_same_between_date_systems() {
    let cells = [
        ("A1", "44538", "yyyy-mm-dd"),
        ("B1", "0.25", "h:mm"),
        ("C1", "44538.75", "h:mm"),
        ("D1", "1.5", "[h]:mm"),
        ("E1", "44538", "0"),
        ("F1", "44538", "mmm"),
        ("G1", "44538", "dd/mm/yy"),
    ];
    let names = cells.map(|(cell, ..)| cell);
    for (from, to) in [(true, false), (false, true), (true, true)] {
        let from = book(from, &cells);
        let html = copy(&from, "A1:G1").to_html(from.workbook(), "m");
        let mut to = book(to, &[]);
        paste(&mut to, "A1", &Clip::from_html(&html, None).unwrap());
        assert_eq!(names.map(|c| shown(&to, c)), names.map(|c| shown(&from, c)));
        assert_eq!(value(&to, "D1"), CellValue::Number(1.5));
    }
}

/// A cell of Excel or LibreOffice with a number, its format and what it shows.
fn dated(cells: &[(&str, &str, &str)]) -> Clip {
    let cells: String = cells
        .iter()
        .map(|(n, code, text)| {
            let code: String = code.chars().map(css_escape).collect();
            format!(r#"<td x:num="{n}" style='mso-number-format:"{code}"'>{text}</td>"#)
        })
        .collect();
    let html = format!("<!--office:excel--><table><tr>{cells}</tr></table>");
    Clip::from_html(&html, None).unwrap()
}

#[test]
fn the_shown_date_counts_when_a_number_stands_for_another_one() {
    // 46381 is 25 December 2026, or in the other system four years and a day later.
    let one = |n: &str, code: &str, text: &str| {
        let mut s = session(&[]);
        paste(&mut s, "A1", &dated(&[(n, code, text)]));
        value(&s, "A1")
    };
    let day = CellValue::Number(46381.0);
    for (code, text) in [
        ("yyyy-mm-dd", "2026-12-25"),
        ("Short Date", "25/12/2026"),
        ("Short Date", "12/25/26"),
        ("d mmm yyyy", "25 déc. 2026"),
        ("dddd, mmmm d, yyyy", "٢٥ ديسمبر ٢٠٢٦"),
        ("dd/mm/yy", "25/12/26"),
        ("d mmm", "25 Dec"),
    ] {
        assert_eq!(one("46381", code, text), day, "{code} {text}");
        assert_eq!(one("44919", code, text), day, "{code} {text}");
    }
    // Nothing else is guessed: what the cell shows stays.
    assert_eq!(one("40000", "yyyy-mm-dd", "2026-12-25"), day);
    assert_eq!(
        one("40000", "d mmm yyyy", "25 déc. 2026"),
        CellValue::text("25 déc. 2026")
    );
    assert_eq!(one("46381", "yyyy-mm-dd", "########"), day);

    // A cell that does not say is read like the others.
    let mut s = session(&[]);
    paste(
        &mut s,
        "A1",
        &dated(&[("44919", "mmmm", "December"), ("44919", "yyyy", "2026")]),
    );
    assert_eq!((value(&s, "A1"), value(&s, "B1")), (day.clone(), day));
}

#[test]
fn times_of_a_1904_workbook_have_no_day() {
    let style = r#"<Style ss:ID="s1"><NumberFormat ss:Format="[h]:mm"/></Style>"#;
    let row = r#"<Row><Cell ss:StyleID="s1"><Data ss:Type="DateTime">1904-01-01T06:00:00.000</Data></Cell><Cell><Data ss:Type="DateTime">1899-12-31T06:00:00.000</Data></Cell></Row>"#;
    let xml = xml(style, row).replace(
        "<Styles>",
        "<ExcelWorkbook xmlns=\"urn:schemas-microsoft-com:office:excel\"><Date1904/></ExcelWorkbook><Styles>",
    );
    for to in [false, true] {
        let mut s = book(to, &[]);
        paste(
            &mut s,
            "A1",
            &Clip::from_xml_spreadsheet(&xml, None).unwrap(),
        );
        assert_eq!(value(&s, "A1"), CellValue::Number(0.25));
        assert_eq!(value(&s, "B1"), CellValue::Number(0.25));
    }
}

// ---- Time and memory ----

/// Reading something that is there four times as often takes about four times as long,
/// not sixteen times.
#[test]
fn reading_takes_time_in_proportion_to_the_size() {
    type Make = fn(usize) -> String;
    type Kind<'a> = (&'a str, &'a [(&'a str, Make)], &'a dyn Fn(&str));
    fn cell(inside: String) -> String {
        format!("<table><tr><td>{inside}</td></tr></table>")
    }
    let html: &[(&str, Make)] = &[
        ("tags", |n| cell("<b></b>".repeat(n))),
        ("tags after text", |n| cell("x<i>y</i>".repeat(n))),
        ("line breaks", |n| cell("<br>".repeat(n) + "x")),
        ("line breaks after text", |n| {
            cell("x".to_owned() + &"<br>".repeat(n))
        }),
        ("paragraphs", |n| cell("<p> </p>".repeat(n))),
        ("spans", |n| {
            cell("<span style='color:red'></span>".repeat(n))
        }),
        ("entities", |n| cell("&amp;&nbsp;".repeat(n))),
        ("loose ampersands", |n| cell("&".repeat(4 * n))),
        ("white space", |n| cell(" \n".repeat(4 * n))),
        ("comments", |n| cell("<!-- -->".repeat(n))),
        ("attributes", |n| {
            let attributes: String = (0..n).map(|i| format!(" a{i}='1'")).collect();
            format!("<table><tr><td{attributes}>x</td></tr></table>")
        }),
        ("declarations", |n| {
            let css = "color:red;".repeat(n);
            format!("<!--office:excel--><table><tr><td style='{css}'>x</td></tr></table>")
        }),
        ("rules", |n| {
            let rules: String = (0..n).map(|i| format!(".c{i}{{color:red}}")).collect();
            format!("<style>{rules}</style><table><tr><td class=c1>x</td></tr></table>")
        }),
        ("one rule", |n| {
            let rules = ".a{color:red}.a{}".repeat(n);
            let cells = "<td class=a>x</td>".repeat(n / 10);
            format!("<style>{rules}</style><table><tr>{cells}</tr></table>")
        }),
        ("rows", |n| format!("<table>{}</table>", "<tr>".repeat(n))),
        ("cells", |n| {
            format!("<table>{}</table>", "<tr><td>1<td>2</tr>".repeat(n / 2))
        }),
        ("cells with their own style", |n| {
            let cell = |i| format!("<tr><td style='background:#{i:06x}'>1</td></tr>");
            let cells: String = (0..n / 4).map(cell).collect();
            format!("<!--office:excel--><table>{cells}</table>")
        }),
        ("merged cells", |n| {
            let row = "<tr><td rowspan=2 colspan=2>1</td></tr><tr></tr>";
            format!("<table>{}</table>", row.repeat(n / 4))
        }),
        ("hidden rows", |n| {
            let rows = "<tr style='display:none'></tr><tr><td>1</td></tr>";
            format!("<table>{}</table>", rows.repeat(n / 4))
        }),
    ];
    let sheet: &[(&str, Make)] = &[
        ("rows", |n| xml("", &"<Row/>".repeat(n))),
        ("cells", |n| {
            let row = r#"<Row><Cell><Data ss:Type="Number">1</Data></Cell></Row>"#;
            xml("", &row.repeat(n / 4))
        }),
        ("texts in one cell", |n| {
            let text = "<B>x</B>".repeat(n);
            xml(
                "",
                &format!(r#"<Row><Cell><Data ss:Type="String">{text}</Data></Cell></Row>"#),
            )
        }),
        ("styles", |n| {
            let one = |i| format!(r#"<Style ss:ID="s{i}"><Font ss:Bold="1"/></Style>"#);
            let styles: String = (0..n / 4).map(one).collect();
            xml(&styles, r#"<Row><Cell ss:StyleID="s1"/></Row>"#)
        }),
        ("columns", |n| {
            let cells = format!("<Row>{}</Row>", "<Cell/>".repeat(1000)).repeat(4);
            xml("", &format!("{}{cells}", "<Column/>".repeat(n)))
        }),
        ("torn array formulas", |n| {
            let cell = r#"<Row><Cell ss:ArrayRange="RC:R[100]C" ss:Formula="=1"><Data ss:Type="Number">1</Data></Cell></Row>"#;
            xml("", &cell.repeat(n / 20))
        }),
        ("formulas", |n| {
            let formula = "RC[-1]+".repeat(n / 4) + "1";
            xml(
                "",
                &format!(r#"<Row><Cell ss:Formula="={formula}"/></Row>"#),
            )
        }),
    ];
    let text: &[(&str, Make)] = &[
        ("fields", |n| "a\t".repeat(n)),
        ("rows", |n| "a\n".repeat(n)),
        ("open quotes", |n| "\"a\t".repeat(n)),
        ("doubled quotes", |n| "\"\"\"a\t".repeat(n)),
    ];
    let html_read = |s: &str| drop(Clip::from_html(s, Some("x")));
    let xml_read = |s: &str| drop(Clip::from_xml_spreadsheet(s, Some("x")));
    let text_read = |s: &str| drop(Clip::from_text(s));
    let kinds: [Kind; 3] = [
        ("HTML", html, &html_read),
        ("XML", sheet, &xml_read),
        ("text", text, &text_read),
    ];
    let mut slow = Vec::new();
    for (kind, cases, read) in kinds {
        for (what, make) in cases {
            let time = |input: &str| {
                let start = Instant::now();
                read(input);
                start.elapsed().as_secs_f64()
            };
            let best = |input: &str| (0..3).map(|_| time(input)).fold(f64::INFINITY, f64::min);
            // So much that a run takes far longer than a pause of the machine does, and that
            // neither size fits in the cache of the processor. Above the first sizes only as
            // long as more input takes more time: a limit would hide what is slow below it.
            let mut size = 10_000;
            let mut small = make(size);
            let mut taken = best(&small);
            while taken < 0.05 && size < 5_000_000 {
                let next = make(2 * size);
                let longer = best(&next);
                if size >= 40_000 && longer < 1.5 * taken {
                    break;
                }
                (size, small, taken) = (2 * size, next, longer);
            }
            let large = make(4 * size);
            // The best of three runs, and of more if they say that it is slow.
            let (mut a, mut b) = (f64::INFINITY, f64::INFINITY);
            for run in 0..9 {
                a = a.min(time(&small));
                b = b.min(time(&large));
                if run >= 2 && b / a <= 9.0 {
                    break;
                }
            }
            println!("{kind} {what}: {:.1} ms, {:.1} ms", a * 1e3, b * 1e3);
            // Very short times say little.
            if b <= 0.05 || b / a <= 9.0 {
                continue;
            }
            // The small input can fit in the cache of the processor when the large one does
            // not. That makes one step slow, but not the next one, which is slow as well if
            // the time grows faster than the size. If it hardly takes longer, then a limit
            // was reached, and that says nothing about the step before.
            let larger = make(16 * size);
            let c = best(&larger);
            println!("{kind} {what}, four times as much again: {:.1} ms", c * 1e3);
            if !(3.0..=9.0).contains(&(c / b)) {
                slow.push(format!(
                    "{kind} {what}: {a:.3} s, then {b:.3} s, then {c:.3} s"
                ));
            }
        }
    }
    assert!(slow.is_empty(), "{slow:#?}");
}

#[test]
fn reading_stops_at_the_most_cells_that_can_be_pasted() {
    let row = "x\t".repeat(999) + "x\n";
    let limit = row.repeat(250);
    let mut s = session(&[]);
    paste(&mut s, "A1", &Clip::from_text(&limit).unwrap());
    assert_eq!(s.workbook().sheets[0].cells.len(), 250_000);
    assert!(s.undo());
    assert!(s.workbook().sheets[0].cells.is_empty());
    assert!(s.redo());
    assert_eq!(s.workbook().sheets[0].cells.len(), 250_000);
    drop(s);

    let text = Clip::from_text(&(limit.clone() + &row.repeat(500))).unwrap();
    let html = format!("<table>{}</table>", "<tr><td>x</tr>".repeat(300_000));
    let html = Clip::from_html(&html, None).unwrap();
    let sheet = from_xml(
        "",
        &format!("<Row>{}</Row>", "<Cell/>".repeat(1000)).repeat(260),
    );
    for clip in [text, html, sheet] {
        assert!(clip.rows() <= 250_001, "read on to row {}", clip.rows());
        assert!(clip.rows() * clip.cols() <= 251_000, "it read on");
        let mut s = session(&[]);
        let error = refused(&mut s, "A1", &clip);
        assert!(error.contains("pasted range exceeds"), "{error}");
    }
}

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
        refused(&mut s, "A1", &clip);
        let at = MergedRange::clamped(0, 0, 0, 0);
        let report = s.paste(0, at, &clip, PasteMode::Values).unwrap();
        assert_eq!(report.range.end_row, 19_999);
    });
}

#[test]
fn errors_of_our_own_are_saved_as_one_that_excel_knows() {
    // Each percent nests another unary operation, exceeding evaluation depth.
    let long = format!("=1{}", "%".repeat(64));
    let mut s = session(&[("A1", &long), ("A2", "=A2"), ("A3", "=1/0")]);
    paste(&mut s, "B1", &Clip::from_text("#LIMIT!\n#CIRC!").unwrap());
    assert_eq!(
        (shown(&s, "A1"), shown(&s, "A2")),
        ("#LIMIT!".into(), "#CIRC!".into())
    );
    let bytes = write_xlsx(s.workbook()).unwrap();
    let again = EditSession::from_workbook(
        jadawel_core::parse_bytes(&bytes, Some("a.xlsx"), &Default::default()).unwrap(),
    );
    assert_eq!(formula(&again, "A1"), long[1..]);
    // Jadawel knows what they were. For every other program there is an error of Excel.
    let saved = ["A1", "A2", "A3"].map(|c| shown(&again, c));
    assert_eq!(saved, ["#LIMIT!", "#CIRC!", "#DIV/0!"]);
    let mut sheet = String::new();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let mut part = zip.by_name("xl/worksheets/sheet1.xml").unwrap();
    part.read_to_string(&mut sheet).unwrap();
    let errors = sheet.matches("<v>#").count();
    assert_eq!(
        sheet.matches("<v>#VALUE!</v>").count(),
        errors - 1,
        "{sheet}"
    );
    assert_eq!(sheet.matches("<v>#DIV/0!</v>").count(), 1, "{sheet}");
    for cell in ["A1", "A2"] {
        let start = sheet.find(&format!("<c r=\"{cell}\"")).unwrap();
        let end = start + sheet[start..].find("</c>").unwrap();
        assert!(sheet[start..end].contains("<v>#VALUE!</v>"), "{sheet}");
    }
    for cell in ["B1", "B2"] {
        assert_ne!(value(&again, cell), CellValue::Error(CellError::Limit));
        assert_ne!(value(&again, cell), CellValue::Error(CellError::Circular));
    }
}

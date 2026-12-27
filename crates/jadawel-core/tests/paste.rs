// SPDX-License-Identifier: MPL-2.0
//! Pasting cells that were copied here, in Excel, in LibreOffice and in Google Sheets.
use jadawel_core::{
    clipboard::marker_of,
    model::{
        BorderLineStyle, Cell, CellError, CellValue, ChartKind, Color, HorizontalAlign, MergedRange,
    },
    special_cells,
    table::TableCreateOptions,
    write_xlsx, Clip, EditSession, FillDirection, PasteMode, Special, StylePatch,
};

mod cells;
use cells::*;

#[test]
fn values_formulas_formats_links_and_merges_are_pasted_in_one_step() {
    let mut s = session(&[
        ("A1", "البند"),
        ("B1", "2"),
        ("C1", "=B1*$B$1+B$1"),
        ("A2", "merged"),
        ("E5", "old"),
        ("F6", "old"),
    ]);
    restyle(
        &mut s,
        "A1:C1",
        StylePatch {
            bold: Some(true),
            fill_color: Some(Some(Color::rgb(1, 2, 3))),
            num_fmt_code: Some(Some("0.0\" kg\"".into())),
            ..Default::default()
        },
    );
    merge(&mut s, "A2:B2");
    s.mark_saved();
    let before = saved(&s);

    let clip = copy(&s, "A1:C2");
    let report = paste(&mut s, "E5", &clip);
    assert_eq!(report.range, at("E5:G6"));
    assert_eq!(report.formulas_as_values, 0);
    assert_eq!(shown(&s, "E5"), "البند");
    assert_eq!(formula(&s, "G5"), "F5*$B$1+F$1");
    assert_eq!(shown(&s, "G5"), "4.0 kg");
    assert!(style(&s, "E5").font.bold);
    assert_eq!(style(&s, "E5").fill.background, Some(Color::rgb(1, 2, 3)));
    assert!(s.workbook().sheets[0].merged_cells.contains(&at("E6:F6")));
    assert_eq!(value(&s, "F6"), CellValue::Empty);
    // The blank cell at the end of the copy cleared nothing else.
    assert_eq!(shown(&s, "C1"), "6.0 kg");

    let after = saved(&s);
    assert!(s.undo());
    assert!(before == saved(&s), "one undo takes the whole paste back");
    assert!(!s.is_dirty());
    assert!(s.redo());
    assert!(after == saved(&s));
    let again = reopened(s.workbook());
    assert_eq!(
        again.sheets[0].get_cell(4, 6).unwrap().formula.as_deref(),
        Some("F5*$B$1+F$1")
    );
}

#[test]
fn values_only_keeps_the_formats_of_the_target() {
    let mut s = session(&[("A1", "3"), ("B1", "=A1/2"), ("D4", "9"), ("E4", "=D4")]);
    restyle(
        &mut s,
        "A1:B1",
        StylePatch {
            bold: Some(true),
            ..Default::default()
        },
    );
    restyle(
        &mut s,
        "E4",
        StylePatch {
            num_fmt_code: Some(Some("0.00".into())),
            ..Default::default()
        },
    );
    let clip = copy(&s, "A1:B1");
    s.paste(0, at("D4"), &clip, PasteMode::Values).unwrap();
    assert_eq!(formula(&s, "E4"), "");
    assert_eq!(shown(&s, "E4"), "1.50");
    assert_eq!(shown(&s, "D4"), "3");
    assert!(!style(&s, "D4").font.bold);
}

#[test]
fn relative_references_that_leave_the_sheet_become_errors() {
    let mut s = session(&[("B2", "=A1+1"), ("D1", "")]);
    let clip = copy(&s, "B2");
    paste(&mut s, "B1", &clip);
    assert_eq!(formula(&s, "B1"), "#REF!+1");
    assert_eq!(value(&s, "B1"), CellValue::Error(CellError::Ref));
}

#[test]
fn a_right_to_left_sheet_moves_references_by_column_letter() {
    let mut s = session(&[("A1", "5"), ("B1", "7"), ("C1", "=A1+B1")]);
    s.set_sheet_rtl(0, true).unwrap();
    let clip = copy(&s, "C1");
    paste(&mut s, "D1", &clip);
    assert_eq!(formula(&s, "D1"), "B1+C1");
    assert_eq!(shown(&s, "D1"), "19");
    let r = at("D1:F1");
    s.fill_range(
        0,
        r.start_row,
        r.start_col,
        r.end_row,
        r.end_col,
        FillDirection::Right,
    )
    .unwrap();
    assert_eq!(formula(&s, "F1"), "D1+E1");
    assert!(s.undo());
    assert_eq!(formula(&s, "E1"), "");
}

#[test]
fn a_copy_fills_a_selection_that_is_a_whole_number_of_times_larger() {
    let mut s = session(&[("A1", "1"), ("A2", "=A1+1")]);
    let clip = copy(&s, "A1:A2");
    let report = paste(&mut s, "C1:D4", &clip);
    assert_eq!(report.range, at("C1:D4"));
    assert_eq!(column(&s, "D", 1..=4), ["1", "2", "1", "2"]);
    assert_eq!(formula(&s, "D4"), "D3+1");
    // Not a whole number of times: once, from the first cell.
    let report = paste(&mut s, "F1:F3", &clip);
    assert_eq!(report.range, at("F1:F2"));
    // One cell fills any selection.
    let one = copy(&s, "A2");
    assert_eq!(paste(&mut s, "H2:J4", &one).range, at("H2:J4"));
    assert_eq!(formula(&s, "J4"), "J3+1");
}

#[test]
fn rows_that_a_filter_hides_are_neither_copied_nor_changed() {
    let mut s = session(&[
        ("A1", "الفرع"),
        ("A2", "keep"),
        ("A3", "hide"),
        ("A4", "keep"),
        ("A5", "hide"),
        ("A6", "keep"),
        ("B1", "n"),
        ("B2", "2"),
        ("B3", "3"),
        ("B4", "4"),
        ("B5", "5"),
        ("B6", "6"),
        ("D1", "x"),
        ("D2", "y"),
        ("D3", "z"),
        ("E2", "=D2"),
    ]);
    let clip = copy(&s, "D1:D2");
    filter(&mut s, "A1:B6", 0, &["keep"]);
    let visible = copy(&s, "B2:B6");
    assert_eq!((visible.rows(), visible.cols()), (3, 1));

    let before = saved(&s);
    let report = paste(&mut s, "B2", &clip);
    assert_eq!(report.range, at("B2:B4"));
    assert_eq!(column(&s, "B", 1..=6), ["n", "x", "3", "y", "5", "6"]);
    assert!(s.undo());
    assert!(before == saved(&s));

    // One value into the whole selection leaves hidden rows alone too.
    let one = copy(&s, "D1");
    paste(&mut s, "B2:B6", &one);
    assert_eq!(column(&s, "B", 1..=6), ["n", "x", "3", "x", "5", "x"]);
    // Formulas count from where they are, not from the row before.
    let f = copy(&s, "E2");
    paste(&mut s, "C2:C6", &f);
    assert_eq!(formula(&s, "C4"), "B4");
    assert_eq!(formula(&s, "C3"), "");

    // A merge would reach over a hidden row.
    put(&mut s, "H1", "m");
    merge(&mut s, "H1:H2");
    let merged = copy(&s, "H1:H2");
    assert_eq!(
        refused(&mut s, "J2", &merged),
        "malformed spreadsheet content: Clear the filter before pasting merged cells."
    );
}

#[test]
fn a_merged_target_is_replaced_whole_or_not_at_all() {
    let mut s = session(&[("A1", "1"), ("A2", "2"), ("D1", "title")]);
    merge(&mut s, "D1:E2");
    let two = copy(&s, "A1:A2");
    assert!(refused(&mut s, "D1:D2", &two).contains("We can't do that to a merged cell."));
    // One cell goes into the merged one and leaves it merged.
    let one = copy(&s, "A1");
    paste(&mut s, "D1:E2", &one);
    assert_eq!(shown(&s, "D1"), "1");
    assert_eq!(s.workbook().sheets[0].merged_cells, [at("D1:E2")]);
    // A copy over all of it takes its place.
    let block = copy(&s, "A1:B2");
    paste(&mut s, "D1", &block);
    assert!(s.workbook().sheets[0].merged_cells.is_empty());
    assert_eq!(shown(&s, "D2"), "2");
}

#[test]
fn a_paste_past_the_edge_changes_nothing() {
    let mut s = session(&[("A1", "1"), ("B2", "2")]);
    let clip = copy(&s, "A1:B2");
    assert!(refused(&mut s, "XFD1", &clip).contains("The copied cells do not fit here."));
    assert!(refused(&mut s, "A1048576", &clip).contains("The copied cells do not fit here."));
}

#[test]
fn array_formulas_are_pasted_whole_and_never_torn() {
    let mut s = session(&[]);
    let mut clip = Clip::from_xml_spreadsheet(EXCEL_XML, None).unwrap();
    paste(&mut s, "A1", &clip);
    assert_eq!(formula(&s, "B9"), "D4:D5*2");
    assert_eq!(column(&s, "B", 9..=10), ["8", "10"]);
    let array = |s: &EditSession, r, c| s.workbook().sheets[0].get_cell(r, c).unwrap().array_range;
    assert_eq!(array(&s, 8, 1), Some(at("B9:B10")));

    clip = copy(&s, "B9:B10");
    paste(&mut s, "H9", &clip);
    assert_eq!(array(&s, 8, 7), Some(at("H9:H10")));
    assert_eq!(formula(&s, "H9"), "J4:J5*2");
    // Half of an array is copied as its result.
    clip = copy(&s, "B9");
    paste(&mut s, "I9", &clip);
    assert_eq!(
        (formula(&s, "I9"), shown(&s, "I9")),
        (String::new(), "8".into())
    );
    let one = copy(&s, "D4");
    refused(&mut s, "B10", &one);
}

#[test]
fn table_headers_stay_unique_and_tables_grow() {
    let mut s = session(&[
        ("A1", "Name"),
        ("B1", "Price"),
        ("A2", "a"),
        ("B2", "3"),
        ("D1", "=SUBTOTAL(9,Sales[Price])"),
        ("F1", "الاسم"),
        ("G1", "السعر"),
        ("F2", "b"),
        ("G2", "4"),
        ("F3", "c"),
        ("G3", "5"),
    ]);
    let table = TableCreateOptions {
        name: Some("Sales".into()),
        ..Default::default()
    };
    s.create_table(0, 0, 0, 1, 1, table).unwrap();
    let rows = copy(&s, "F2:G3");
    paste(&mut s, "A3", &rows);
    let table = &s.workbook().sheets[0].tables[0];
    assert_eq!(table.range, at("A1:B4"));
    assert_eq!(shown(&s, "D1"), "12");

    let headers = copy(&s, "F1:G1");
    paste(&mut s, "A1", &headers);
    let names: Vec<_> = s.workbook().sheets[0].tables[0]
        .columns
        .iter()
        .map(|c| c.name.clone())
        .collect();
    assert_eq!(names, ["الاسم", "السعر"]);
    assert_eq!(formula(&s, "D1"), "SUBTOTAL(9,Sales[السعر])");
    assert_eq!(shown(&s, "D1"), "12");
    // The same text twice cannot name two columns.
    let one = copy(&s, "F1");
    paste(&mut s, "A1:B1", &one);
    assert_ne!(shown(&s, "A1"), shown(&s, "B1"));
    let again = reopened(s.workbook());
    assert_eq!(again.sheets[0].tables[0].columns.len(), 2);
    assert_eq!(again.sheets[0].tables[0].range, at("A1:B4"));
}

#[test]
fn a_formula_that_leaves_its_table_says_which_one_it_means() {
    let mut s = session(&[("A1", "Price"), ("B1", "Twice"), ("A2", "3")]);
    let table = TableCreateOptions {
        name: Some("Sales".into()),
        ..Default::default()
    };
    s.create_table(0, 0, 0, 2, 1, table).unwrap();
    put(&mut s, "B2", "=[@Price]*2");
    let clip = copy(&s, "B2");
    paste(&mut s, "B3", &clip);
    assert_eq!(formula(&s, "B3"), "[@Price]*2");
    paste(&mut s, "D2", &clip);
    assert_eq!(formula(&s, "D2"), "Sales[@Price]*2");
}

#[test]
fn charts_stay_and_show_the_pasted_values() {
    let mut s = session(&[
        ("A1", "x"),
        ("B1", "n"),
        ("A2", "a"),
        ("B2", "1"),
        ("A3", "b"),
        ("B3", "2"),
        ("D1", "7"),
    ]);
    s.insert_chart(0, at("A1:B3"), ChartKind::Column).unwrap();
    let clip = copy(&s, "D1");
    paste(&mut s, "B2:B3", &clip);
    let bytes = write_xlsx(s.workbook()).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let name = zip
        .file_names()
        .map(|n| n.unwrap().into_owned())
        .find(|n| n.contains("charts/chart"))
        .unwrap();
    let xml = std::io::read_to_string(zip.by_name(&name).unwrap()).unwrap();
    assert_eq!(xml.matches("<c:v>7</c:v>").count(), 2, "{xml}");
}

#[test]
fn plain_text_becomes_values_and_keeps_the_formats() {
    let mut s = session(&[("A1", "old"), ("C3", "stays")]);
    restyle(
        &mut s,
        "A1",
        StylePatch {
            bold: Some(true),
            ..Default::default()
        },
    );
    restyle(
        &mut s,
        "B2",
        StylePatch {
            num_fmt_id: Some(49),
            ..Default::default()
        },
    );
    let text = "name\t\"two\nlines \"\"x\"\"\"\t1,240.50\r\n\
                00123\t45\t2026-12-23\r\n\
                ١٬٢٤٠٫٥\t12%\r\n\
                (300)\t=1+2\t\r\n";
    let clip = Clip::from_text(text).unwrap();
    assert_eq!((clip.rows(), clip.cols()), (4, 3));
    paste(&mut s, "A1", &clip);
    assert_eq!(shown(&s, "A1"), "name");
    assert!(style(&s, "A1").font.bold);
    assert_eq!(shown(&s, "B1"), "two\nlines \"x\"");
    assert_eq!(value(&s, "C1"), CellValue::Number(1240.5));
    assert_eq!(shown(&s, "C1"), "1,240.50");
    assert_eq!(value(&s, "A2"), CellValue::text("00123"));
    assert_eq!(value(&s, "B2"), CellValue::text("45"));
    assert!(matches!(value(&s, "C2"), CellValue::Number(_)));
    assert_eq!(shown(&s, "C2"), "2026-12-23");
    assert_eq!(value(&s, "A3"), CellValue::Number(1240.5));
    assert_eq!(value(&s, "B3"), CellValue::Number(0.12));
    // The line has only two cells, so the third is not touched.
    assert_eq!(shown(&s, "C3"), "stays");
    assert_eq!(value(&s, "A4"), CellValue::Number(-300.0));
    assert_eq!(formula(&s, "B4"), "1+2");
}

#[test]
fn pasted_numbers_are_not_read_as_typed_in_a_percent_cell() {
    let web = "<table><tr><td>4018</td><td>5</td></tr></table>";
    for clip in [Clip::from_text("4018\t5\r\n"), Clip::from_html(web, None)] {
        let mut s = session(&[]);
        for cell in ["A1", "B1"] {
            let percent = StylePatch {
                num_fmt_id: Some(9),
                ..Default::default()
            };
            restyle(&mut s, cell, percent);
        }
        paste(&mut s, "A1", &clip.unwrap());
        assert_eq!(value(&s, "A1"), CellValue::Number(4018.0));
        assert_eq!(value(&s, "B1"), CellValue::Number(5.0));
    }
}

#[test]
fn text_that_only_looks_like_a_number_is_kept() {
    let mut s = session(&[]);
    for text in [
        "1234567890123456789",
        "1447-09-01",
        "1,2,3",
        "12-34",
        "\"quoted",
        "'5",
    ] {
        let clip = Clip::from_text(text).unwrap();
        paste(&mut s, "A1", &clip);
        assert!(!matches!(value(&s, "A1"), CellValue::Number(_)), "{text}");
    }
    assert!(Clip::from_text("").is_none());
}

/// What the edit line shows for the cell.
fn edited(s: &EditSession, cell: &str) -> String {
    let at = at(cell);
    let cell = s.workbook().sheets[0].get_cell(at.start_row, at.start_col);
    s.workbook().input_text(cell.unwrap())
}

const EXCEL_XML: &str = include_str!("fixtures/excel-spreadsheet.xml");
const EXCEL_HTML: &str = include_str!("fixtures/excel-table.html");

fn check_excel_copy(s: &EditSession) {
    assert_eq!(shown(s, "B3"), "فرع <A> & \"B\"");
    assert_eq!(
        style(s, "B3").fill.background,
        Some(Color::rgb(0, 0xB0, 0x50))
    );
    assert_eq!(style(s, "B3").font.color, Some(Color::rgb(255, 255, 255)));
    assert!(style(s, "B3").font.bold);
    assert_eq!(style(s, "C3").alignment.horizontal, HorizontalAlign::Center);
    assert_eq!(shown(s, "B4"), "two\nlines");
    assert!(style(s, "B4").alignment.wrap_text);
    assert_eq!(value(s, "C4"), CellValue::Number(1004.5));
    assert_eq!(shown(s, "C4"), "1,004.50 SAR");
    assert_eq!(
        style(s, "D4").alignment.horizontal,
        HorizontalAlign::General
    );
    assert_eq!(value(s, "B5"), CellValue::text("00123"));
    assert_eq!(value(s, "D5"), CellValue::Number(5.0));
    assert_eq!(value(s, "E4"), CellValue::Number(4018.0));
    assert_eq!(shown(s, "E4"), "401800.0%");
    assert_eq!(shown(s, "F4"), "2026-12-04");
    assert!(matches!(value(s, "F4"), CellValue::Number(_)));
    assert_eq!(style(s, "E7").borders.bottom.style, BorderLineStyle::Medium);
    assert_eq!(style(s, "E7").borders.top.style, BorderLineStyle::None);
    assert_eq!(s.workbook().sheets[0].merged_cells, [at("B8:C8")]);
    assert_eq!(shown(s, "B8"), "merged");
    assert_eq!(value(s, "E8"), CellValue::Error(CellError::Div0));
    assert_eq!(value(s, "F8"), CellValue::Bool(true));
    let link = s.workbook().sheets[0]
        .get_cell(8, 5)
        .unwrap()
        .hyperlink
        .clone();
    assert_eq!(
        link.unwrap().target.as_ref(),
        "https://example.com/a?b=1&c=2"
    );
}

#[test]
fn a_copy_from_excel_for_windows_brings_its_formulas() {
    let mut s = session(&[]);
    let clip = Clip::from_xml_spreadsheet(EXCEL_XML, None).unwrap();
    let report = paste(&mut s, "A1", &clip);
    assert_eq!(report.range, at("A1:F10"));
    check_excel_copy(&s);
    assert_eq!(formula(&s, "E4"), "C4*D4+$G$1");
    assert_eq!(formula(&s, "D8"), "SUM(D4:D7)");
    assert_eq!(formula(&s, "C9"), "IF(D4>3,\"R1C1\",\"x\")&\"R[1]\"");
    // Whole columns and rows are formulas here, too.
    assert_eq!(report.formulas_as_values, 0);
    assert_eq!(formula(&s, "D9"), "SUM(D:D,4:4)-SUM(D:D,4:4)");
    assert_eq!(shown(&s, "B6"), "item 6");
    // Somewhere else, relative references follow and absolute ones do not.
    paste(&mut s, "K21", &clip);
    assert_eq!(formula(&s, "O24"), "M24*N24+$G$1");
    assert_eq!(formula(&s, "N28"), "SUM(N24:N27)");
}

#[test]
fn a_copy_from_excel_for_mac_brings_values_and_formats() {
    let mut s = session(&[]);
    let clip = Clip::from_html(EXCEL_HTML, None).unwrap();
    let report = paste(&mut s, "A1", &clip);
    assert_eq!(report.range, at("A1:F10"));
    check_excel_copy(&s);
    // The value of E4 is 4018. It is edited as the percentage that its own format shows.
    assert_eq!(edited(&s, "E4"), "401800%");
    assert_eq!(shown(&s, "B6"), "item 6");
    assert_eq!(style(&s, "B6"), style(&session(&[]), "A1"));
}

#[test]
fn rows_that_excel_filtered_out_are_left_out() {
    // Ten rows, of which the text has nine.
    let text = "1\r\n".repeat(9);
    for clip in [
        Clip::from_xml_spreadsheet(EXCEL_XML, Some(&text)).unwrap(),
        Clip::from_html(EXCEL_HTML, Some(&text)).unwrap(),
    ] {
        let mut s = session(&[]);
        assert_eq!(paste(&mut s, "A1", &clip).range, at("A1:F9"));
        assert_eq!(column(&s, "B", 5..=7), ["00123", "item 7", "merged"]);
        assert_eq!(s.workbook().sheets[0].merged_cells, [at("B7:C7")]);
    }
    let all = "1\r\n".repeat(10);
    let clip = Clip::from_xml_spreadsheet(EXCEL_XML, Some(&all)).unwrap();
    assert_eq!(clip.rows(), 10);
}

#[test]
fn a_formula_that_needs_what_is_not_here_is_pasted_as_its_result() {
    let cell =
        |f: &str| format!(r#"<Cell ss:Formula="{f}"><Data ss:Type="Number">42</Data></Cell>"#);
    let xml = format!(
        r#"<Workbook xmlns:ss="urn:schemas-microsoft-com:office:spreadsheet"><Worksheet><Table><Row>{}{}{}{}</Row></Table></Worksheet></Workbook>"#,
        cell("=Other!RC"),
        cell("=Rate*2"),
        cell("=[Book2.xlsx]Sheet1!R1C1"),
        cell("=RC[-3]")
    );
    let clip = Clip::from_xml_spreadsheet(&xml, None).unwrap();
    let mut s = session(&[]);
    let report = paste(&mut s, "A1", &clip);
    assert_eq!(report.formulas_as_values, 3);
    for cell in ["A1", "B1", "C1", "D1"] {
        assert_eq!(value(&s, cell), CellValue::Number(42.0));
    }
    assert_eq!(formula(&s, "A1"), "");
    assert_eq!(formula(&s, "D1"), "A1");
}

#[test]
fn google_sheets_and_libreoffice_tables_are_read() {
    let google = r#"<meta charset='utf-8'><google-sheets-html-origin><style type="text/css"><!--td {border: 1px solid #cccccc;}br {mso-data-placement:same-cell;}--></style><table xmlns="http://www.w3.org/1999/xhtml" cellspacing="0" cellpadding="0" dir="rtl" border="1" style="table-layout:fixed;font-size:10pt;font-family:Arial;width:0px;border-collapse:collapse;border:none" data-sheets-root="1"><colgroup><col width="100"/><col width="100"/></colgroup><tbody><tr style="height:21px;"><td style="overflow:hidden;padding:2px 3px;font-weight:bold;" data-sheets-value="{&quot;1&quot;:2,&quot;2&quot;:&quot;الفرع&quot;}">الفرع</td><td style="text-align:right;" data-sheets-value="{&quot;1&quot;:3,&quot;3&quot;:1240.5}" data-sheets-numberformat="{&quot;1&quot;:2,&quot;2&quot;:&quot;#,##0.00&quot;,&quot;3&quot;:1}">1,240.50</td></tr><tr><td data-sheets-value="{&quot;1&quot;:4,&quot;4&quot;:1}">TRUE</td><td data-sheets-formula="=R[-1]C[0]*2" data-sheets-value="{&quot;1&quot;:3,&quot;3&quot;:2481}">2481</td></tr></tbody></table>"#;
    let mut s = session(&[]);
    paste(&mut s, "C3", &Clip::from_html(google, None).unwrap());
    assert_eq!(shown(&s, "C3"), "الفرع");
    assert!(style(&s, "C3").font.bold);
    assert_eq!(value(&s, "D3"), CellValue::Number(1240.5));
    assert_eq!(shown(&s, "D3"), "1,240.50");
    assert_eq!(value(&s, "C4"), CellValue::Bool(true));
    assert_eq!(formula(&s, "D4"), "D3*2");

    let libre = r##"<!DOCTYPE html><html><head><meta name="generator" content="LibreOffice 24.8"/><style type="text/css">body,div,table,td{ font-family:"Liberation Sans"; font-size:x-small }</style></head><body><table cellspacing="0" border="0"><colgroup width="85"></colgroup><tr><td height="17" align="right" bgcolor="#FFFF00" sdval="0.125" sdnum="1033;0;0.00%"><b><font color="#FF0000">12.50%</font></b></td><td align="left">نص &amp; text</td></tr></table></body></html>"##;
    paste(&mut s, "F1", &Clip::from_html(libre, None).unwrap());
    assert_eq!(value(&s, "F1"), CellValue::Number(0.125));
    assert_eq!(shown(&s, "F1"), "12.50%");
    assert_eq!(edited(&s, "F1"), "12.5%");
    assert!(style(&s, "F1").font.bold);
    assert_eq!(
        style(&s, "F1").fill.background,
        Some(Color::rgb(255, 255, 0))
    );
    assert_eq!(shown(&s, "G1"), "نص & text");
}

#[test]
fn a_web_table_keeps_its_text_but_not_the_look_of_the_page() {
    let html = r#"<table style="color:#eee;background:#111;font-family:Inter"><tr><th style="color:#eee;background:#111">City</th><td>1,200</td></tr></table>"#;
    let mut s = session(&[]);
    paste(&mut s, "A1", &Clip::from_html(html, None).unwrap());
    assert_eq!(style(&s, "A1").fill.background, None);
    assert_eq!(style(&s, "A1").font.color, None);
    assert!(style(&s, "A1").font.bold);
    assert_eq!(value(&s, "B1"), CellValue::Number(1200.0));
    // With text around the table, plain text loses less.
    assert!(Clip::from_html(&format!("<p>Hello</p>{html}"), None).is_none());
    assert!(Clip::from_html("<p>Hello</p>", None).is_none());
}

#[test]
fn broken_clipboard_data_is_refused_without_a_crash() {
    for cut in (0..EXCEL_HTML.len()).step_by(97) {
        if let Some(part) = EXCEL_HTML.get(..cut) {
            let _ = Clip::from_html(part, None);
        }
    }
    for cut in (0..EXCEL_XML.len()).step_by(211) {
        if let Some(part) = EXCEL_XML.get(..cut) {
            assert!(Clip::from_xml_spreadsheet(part, None).is_none());
        }
    }
    let huge = "<table><tr><td colspan=16384 rowspan=1048576>x</td></tr></table>";
    assert!(Clip::from_html(huge, None).is_none());
    for index in ["0", "4294967295", "x"] {
        let xml = format!(
            r#"<Workbook><Worksheet><Table><Row Index="{index}" Span="{index}"><Cell Index="{index}" MergeAcross="{index}" ArrayRange="RC:R[99999999999]C"><Data>1</Data></Cell></Row></Table></Worksheet></Workbook>"#
        );
        let _ = Clip::from_xml_spreadsheet(&xml, Some("1"));
    }
}

#[test]
fn the_copied_table_brings_everything_to_another_window() {
    let mut s = session(&[
        ("A1", "عنوان & <b>"),
        ("B1", "1234.5"),
        ("B2", "=B1*2"),
        ("C2", "=1/0"),
        ("A3", "a\nb"),
        ("B3", "TRUE"),
        ("C3", "00123"),
    ]);
    merge(&mut s, "A1:A2");
    restyle(
        &mut s,
        "A1:C2",
        StylePatch {
            italic: Some(true),
            underline: Some(true),
            font_size_pt: Some(14.0),
            font_family: Some("Cairo".into()),
            text_color: Some(Some(Color::rgb(200, 0, 10))),
            fill_color: Some(Some(Color::rgb(250, 240, 230))),
            horizontal_align: Some(HorizontalAlign::Center),
            wrap_text: Some(true),
            num_fmt_code: Some(Some("#,##0.0 \"ر.س\";[Red]-0".into())),
            ..Default::default()
        },
    );
    let html = copy(&s, "A1:C3").to_html(s.workbook(), "copy-7");
    assert_eq!(marker_of(&html), Some("copy-7"));
    assert_eq!(marker_of("<table>"), None);
    let clip = Clip::from_html(&html, None).unwrap();
    let mut other = session(&[]);
    paste(&mut other, "D11", &clip);
    for (from, to) in [
        ("A1", "D11"),
        ("B1", "E11"),
        ("B2", "E12"),
        ("C2", "F12"),
        ("A3", "D13"),
        ("B3", "E13"),
        ("C3", "F13"),
    ] {
        assert_eq!(value(&s, from), value(&other, to), "{from}");
        assert_eq!(shown(&s, from), shown(&other, to), "{from}");
        let (a, b) = (style(&s, from), style(&other, to));
        assert_eq!((&a.font, &a.fill), (&b.font, &b.fill), "{from}");
        assert_eq!(a.alignment, b.alignment, "{from}");
    }
    assert_eq!(formula(&other, "E12"), "E11*2");
    assert_eq!(other.workbook().sheets[0].merged_cells, [at("D11:D12")]);
}

#[test]
fn whole_columns_can_be_copied() {
    let mut s = session(&[("A1", "1"), ("B3", "x")]);
    let clip = copy(&s, "A1:B1048576");
    let report = paste(&mut s, "D1", &clip);
    assert_eq!(report.range, at("D1:E3"));
    assert_eq!(shown(&s, "E3"), "x");
}

#[test]
fn several_areas_are_copied_close_together() {
    let mut s = session(&[("A1", "1"), ("B1", "x"), ("C1", "=A1*2"), ("C2", "7")]);
    let bold = StylePatch {
        bold: Some(true),
        ..Default::default()
    };
    restyle(&mut s, "A1", bold);
    let fill = StylePatch {
        fill_color: Some(Some(Color::rgb(1, 2, 3))),
        ..Default::default()
    };
    restyle(&mut s, "C1", fill);
    let copy = |s: &EditSession, rows: &[_], cols: &[_]| {
        Clip::copy_areas(s.workbook(), &s.workbook().sheets[0], rows, cols)
    };
    let across = copy(&s, std::slice::from_ref(&(0..=1)), &[0..=0, 2..=2]);
    assert_eq!((across.rows(), across.cols()), (2, 2));
    let report = paste(&mut s, "E1", &across);
    assert_eq!(report.range, at("E1:F2"));
    // The formula moves as far as its own cell does.
    assert_eq!(formula(&s, "F1"), "D1*2");
    assert_eq!(shown(&s, "F2"), "7");
    assert!(style(&s, "E1").font.bold && !style(&s, "F1").font.bold);
    assert_eq!(style(&s, "F1").fill.background, Some(Color::rgb(1, 2, 3)));

    merge(&mut s, "A6:B6");
    let down = copy(&s, &[0..=0, 5..=5], std::slice::from_ref(&(0..=1)));
    assert_eq!((down.rows(), down.cols()), (2, 2));
    paste(&mut s, "H1", &down);
    assert_eq!(shown(&s, "I1"), "x");
    let merged = &s.workbook().sheets[0].merged_cells;
    assert!(merged.contains(&at("H2:I2")), "{merged:?}");
}

#[test]
fn results_stay_beside_their_cells_when_a_row_between_them_is_left_out() {
    let mut s = session(&[
        ("A1", "=SEQUENCE(5)"),
        ("B1", "a"),
        ("B2", "b"),
        ("B3", "c"),
        ("B4", "d"),
        ("B5", "e"),
        ("B6", "f"),
    ]);
    let copy = |s: &EditSession, rows: &[_]| {
        let cols = std::slice::from_ref(&(0..=1));
        Clip::copy_areas(s.workbook(), &s.workbook().sheets[0], rows, cols)
    };
    // Row 3 is hidden. The formula would fill one more row than there is.
    let clip = copy(&s, &[0..=1, 3..=5]);
    assert!(paste(&mut s, "D1", &clip).arrays_as_values > 0);
    assert_eq!(column(&s, "D", 1..=5), ["1", "2", "4", "5", ""]);
    assert_eq!(column(&s, "E", 1..=5), ["a", "b", "d", "e", "f"]);
    assert_eq!(formula(&s, "D1"), "");
    // Row 5 is hidden, and another one comes after it.
    let clip = copy(&s, &[0..=3, 5..=5]);
    paste(&mut s, "G1", &clip);
    assert_eq!(column(&s, "G", 1..=6), ["1", "2", "3", "4", "", ""]);
    // With all of its rows it is a formula again, whatever is left out below.
    let clip = copy(&s, &[0..=4, 7..=7]);
    assert_eq!(paste(&mut s, "J1", &clip).arrays_as_values, 0);
    assert_eq!(formula(&s, "J1"), "SEQUENCE(5)");
    assert_eq!(column(&s, "J", 1..=6), ["1", "2", "3", "4", "5", ""]);
}

#[test]
fn a_merged_cell_is_copied_without_its_hidden_column() {
    let mut s = session(&[("A1", "Title"), ("A2", "1"), ("C2", "hidden"), ("E2", "5")]);
    merge(&mut s, "A1:E1");
    s.hide_cols(0, 2..=2).unwrap();
    let clip = {
        let wb = s.workbook();
        let rows = std::slice::from_ref(&(0..=1));
        Clip::copy_areas(wb, &wb.sheets[0], rows, &[0..=1, 3..=4])
    };
    paste(&mut s, "G1", &clip);
    assert_eq!(
        (shown(&s, "G1"), shown(&s, "J2")),
        ("Title".into(), "5".into())
    );
    let merged = &s.workbook().sheets[0].merged_cells;
    assert!(merged.contains(&at("G1:J1")), "{merged:?}");
}

#[test]
fn a_large_filtered_list_is_copied_quickly() {
    let mut wb = session(&[]).workbook().clone();
    let sheet = &mut wb.sheets[0];
    for row in 0..20_000 {
        for col in 0..10 {
            // One column is blank.
            if col != 4 {
                let cell = Cell {
                    value: CellValue::Number(f64::from(row * 10 + col)),
                    ..Cell::default()
                };
                sheet.set_cell(row, col, cell);
            }
        }
        if row % 4 != 0 {
            sheet.rows.entry(row).or_default().hidden = true;
            sheet
                .merged_cells
                .push(MergedRange::clamped(row, 7, row, 8));
        }
    }
    let limit = std::time::Duration::from_secs(20);
    let start = std::time::Instant::now();
    let sheet = &wb.sheets[0];
    let shown = special_cells(sheet, &[at("A1:J20000")], Special::Visible).unwrap();
    assert_eq!(shown.len(), 5000);
    let rows: Vec<_> = shown.iter().map(|a| a.start_row..=a.end_row).collect();
    let clip = Clip::copy_areas(&wb, sheet, &rows, std::slice::from_ref(&(0..=9)));
    assert_eq!((clip.rows(), clip.cols()), (5000, 10));
    assert!(start.elapsed() < limit);

    let start = std::time::Instant::now();
    let blanks = special_cells(sheet, &shown, Special::Blanks).unwrap();
    assert!(start.elapsed() < limit);
    assert_eq!(blanks.len(), 5000);
    assert_eq!((blanks[1], blanks[4999]), (at("E5"), at("E19997")));
}

#[test]
fn the_same_edit_of_several_areas_is_one_step() {
    let mut s = session(&[("A1", "1"), ("B2", "2"), ("C3", "3")]);
    s.mark_saved();
    let before = saved(&s);
    let clear = |s: &mut EditSession, r: MergedRange| {
        s.clear_range(0, r.start_row, r.start_col, r.end_row, r.end_col)
            .map(drop)
    };
    s.for_each(&[at("A1"), at("C3")], clear).unwrap();
    assert_eq!(
        ["A1", "B2", "C3"].map(|cell| shown(&s, cell)),
        ["", "2", ""]
    );
    assert!(s.undo());
    assert!(before == saved(&s));
    assert!(s.can_redo());
    let was_dirty = s.is_dirty();

    // Cells cannot be merged twice, and then none of them are.
    let merge = |s: &mut EditSession, r: MergedRange| {
        s.merge_cells(0, r.start_row, r.start_col, r.end_row, r.end_col)
    };
    assert!(s.for_each(&[at("E1:F1"), at("F1:G1")], merge).is_err());
    assert!(before == saved(&s));
    assert_eq!((s.can_redo(), s.is_dirty()), (true, was_dirty));
}

#[test]
fn several_areas_are_cleared_in_one_step() {
    let mut s = session(&[("A1", "1"), ("B2", "2"), ("C3", "=SUM(A1:B2)"), ("D4", "4")]);
    let before = saved(&s);
    s.clear_areas(0, &[at("A1"), at("A1:A2"), at("D4")])
        .unwrap();
    assert_eq!(
        ["A1", "B2", "C3", "D4"].map(|cell| shown(&s, cell)),
        ["", "2", "2", ""]
    );
    assert!(s.undo());
    assert!(before == saved(&s));
    assert_eq!(shown(&s, "C3"), "3");
    assert!(s.redo());
    assert_eq!(shown(&s, "C3"), "2");
}

#[test]
fn thousands_of_areas_are_one_quick_step() {
    let mut s = session(&[]);
    let cell = |row: u32| MergedRange::clamped(row * 2, 0, row * 2, 0);
    let cells: Vec<MergedRange> = (0..5000).map(cell).collect();
    let bold = StylePatch {
        bold: Some(true),
        ..Default::default()
    };
    let start = std::time::Instant::now();
    s.for_each(&cells, |s, r| {
        s.set_range_style(0, r.start_row, r.start_col, r.end_row, r.end_col, &bold)
    })
    .unwrap();
    s.clear_areas(0, &cells).unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(20));
    assert!(style(&s, "A1").font.bold && style(&s, "A9999").font.bold);
    assert!(!style(&s, "A2").font.bold);
    assert!(s.undo() && s.undo() && !s.can_undo());
    assert!(!style(&s, "A9999").font.bold);
}

#[test]
fn clearing_several_areas_leaves_rows_that_a_filter_hides() {
    let mut s = session(&[
        ("A1", "Kind"),
        ("B1", "Value"),
        ("E1", "1"),
        ("A2", "x"),
        ("A3", "=IF($E$1=1,\"done\",\"x\")"),
        ("A4", "x"),
        ("B2", "2"),
        ("B3", "3"),
        ("B4", "4"),
    ]);
    filter(&mut s, "A1:B4", 0, &["x"]);
    assert!(s.workbook().sheets[0].is_row_hidden(2));
    let before = column(&s, "B", 1..=4);
    // Without E1, row 3 is shown again. It was hidden when these cells were selected.
    s.clear_areas(0, &[at("E1"), at("B2:B4")]).unwrap();
    assert!(!s.workbook().sheets[0].is_row_hidden(2));
    assert_eq!(column(&s, "B", 1..=4), ["Value", "", "3", ""]);
    assert!(s.undo());
    assert_eq!(column(&s, "B", 1..=4), before);
    assert_eq!(shown(&s, "E1"), "1");
    assert!(s.workbook().sheets[0].is_row_hidden(2));
}

#[test]
fn paste_number_formats_widths_and_formulas_independently() {
    let mut s = session(&[("A1", "=2+3"), ("B1", "7")]);
    restyle(
        &mut s,
        "A1",
        StylePatch {
            bold: Some(true),
            num_fmt_code: Some(Some("0.00".into())),
            ..Default::default()
        },
    );
    s.set_col_widths(0, 0..=0, 140.).unwrap();
    let clip = copy(&s, "A1");
    s.paste(0, at("B1"), &clip, PasteMode::ColumnWidths)
        .unwrap();
    assert_eq!(s.workbook().sheets[0].col_width_px(1), 140.);
    assert_eq!(shown(&s, "B1"), "7");
    s.paste(0, at("B1"), &clip, PasteMode::ValuesAndNumberFormats)
        .unwrap();
    assert_eq!(shown(&s, "B1"), "5.00");
    assert!(!style(&s, "B1").font.bold);
    s.paste(0, at("B1"), &clip, PasteMode::Formulas).unwrap();
    assert_eq!(formula(&s, "B1"), "2+3");
    assert_eq!(shown(&s, "B1"), "5.00");
    s.paste(0, at("B1"), &clip, PasteMode::Formats).unwrap();
    assert!(style(&s, "B1").font.bold);
    assert_eq!(formula(&s, "B1"), "2+3");
}

#[test]
fn special_arithmetic_and_blanks_are_one_edit() {
    use jadawel_core::{PasteOperation as Op, PasteOptions};
    for (operation, result) in [
        (Op::Add, 14.),
        (Op::Subtract, 10.),
        (Op::Multiply, 24.),
        (Op::Divide, 6.),
    ] {
        let mut s = session(&[
            ("A1", "2"),
            ("A3", "0"),
            ("B1", "12"),
            ("B2", "keep"),
            ("B3", "3"),
        ]);
        let clip = copy(&s, "A1:A3");
        s.paste_special(
            0,
            at("B1"),
            &clip,
            PasteOptions {
                operation,
                skip_blanks: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(value(&s, "B1"), CellValue::Number(result));
        assert_eq!(shown(&s, "B2"), "keep");
        if operation == Op::Divide {
            assert_eq!(value(&s, "B3"), CellValue::Error(CellError::Div0));
        }
        assert!(s.undo());
        assert_eq!(shown(&s, "B1"), "12");
        assert!(s.redo());
        assert_eq!(value(&s, "B1"), CellValue::Number(result));
    }
}

#[test]
fn transposed_formulas_follow_their_inputs_and_links_stay_absolute() {
    use jadawel_core::PasteOptions;
    for rtl in [false, true] {
        let mut s = EditSession::new_blank(rtl);
        put(&mut s, "A1", "6");
        put(&mut s, "A2", "=A1*2");
        let clip = copy(&s, "A1:A2");
        let options = PasteOptions {
            transpose: true,
            ..Default::default()
        };
        let report = s.paste_special(0, at("C3"), &clip, options).unwrap();
        assert_eq!(report.range, at("C3:D3"));
        assert_eq!(formula(&s, "D3"), "C3*2");
        s.paste_special(
            0,
            at("C5"),
            &clip,
            PasteOptions {
                mode: PasteMode::Link,
                ..options
            },
        )
        .unwrap();
        assert!(formula(&s, "D5").ends_with("!$A$2"));
        put(&mut s, "A1", "7");
        assert_eq!(value(&s, "D5"), CellValue::Number(14.));
    }
}

#[test]
fn paste_special_trial_restores_cells_columns_and_drawings() {
    use jadawel_core::{PasteOperation, PasteOptions};
    let mut s = session(&[("A1", "2"), ("B2", "3")]);
    s.set_col_widths(0, 0..=0, 140.).unwrap();
    let clip = copy(&s, "A1");
    let before = saved(&s);
    let revision = s.revision();
    let area = at("B2");
    s.try_entries(0, |trial| {
        trial.paste(0, area, &clip, PasteMode::ColumnWidths)?;
        trial.paste(0, area, &clip, PasteMode::Picture)?;
        trial.paste_special(
            0,
            area,
            &clip,
            PasteOptions {
                operation: PasteOperation::Multiply,
                ..Default::default()
            },
        )?;
        Ok(vec![area])
    })
    .unwrap();
    assert_eq!(s.revision(), revision);
    assert_eq!(saved(&s), before);
    assert!(s.workbook().sheets[0].images.is_empty());
    assert_eq!(shown(&s, "B2"), "3");
}

#[test]
fn special_notes_and_snapshots_leave_cells_alone() {
    let mut wb = session(&[("A1", "12"), ("B2", "keep")]).workbook().clone();
    wb.sheets[0].comments.insert((0, 0), "note".into());
    wb.sheets[0].has_comments = true;
    let mut s = EditSession::from_workbook(wb);
    let clip = copy(&s, "A1");
    s.paste(0, at("B2"), &clip, PasteMode::Notes).unwrap();
    s.paste(0, at("B2"), &clip, PasteMode::Picture).unwrap();
    assert_eq!(shown(&s, "B2"), "keep");
    assert_eq!(s.workbook().cell_comment(0, 1, 1).as_deref(), Some("note"));
    let ods = jadawel_core::write_ods(s.workbook()).unwrap();
    let ods = jadawel_core::parse_bytes(
        &ods,
        Some("copy.ods"),
        &jadawel_core::SecurityLimits::default(),
    )
    .unwrap();
    for (format, wb) in [("XLSX", reopened(s.workbook())), ("ODS", ods)] {
        let note = wb.cell_comment(0, 1, 1);
        assert!(
            note.as_deref().is_some_and(|text| text.ends_with("note")),
            "{format} note missing at B2"
        );
        assert_eq!(wb.sheets[0].images.len(), 1, "{format}");
        let anchor = &wb.sheets[0].images[0].anchor;
        assert_eq!((anchor.from_row, anchor.from_col), (1, 1), "{format}");
        assert!(wb.sheets[0].images[0].picture.is_some(), "{format}");

        // Recopy the reopened note, excluding XLSX display metadata.
        let mut again = EditSession::from_workbook(wb);
        let clip = copy(&again, "B2");
        again.paste(0, at("D4"), &clip, PasteMode::Notes).unwrap();
        assert_eq!(
            again.workbook().cell_comment(0, 3, 3).as_deref(),
            Some("note"),
            "{format}"
        );
    }
    assert!(s.undo());
    assert!(s.workbook().sheets[0].images.is_empty());
}

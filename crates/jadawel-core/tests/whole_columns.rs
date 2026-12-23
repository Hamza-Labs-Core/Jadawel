//! References to whole columns and rows: `A:A`, `$B:$D`, `4:4`.
use jadawel_core::edit::FillDirection;
use jadawel_core::formula::{parse_formula, Expr};
use jadawel_core::model::{MAX_EXCEL_COLS, MAX_EXCEL_ROWS};
use jadawel_core::write::write_xlsx;
use jadawel_core::{parse_bytes, EditSession, SecurityLimits};

fn session(rows: &[&[&str]]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate() {
            if !text.is_empty() {
                s.set_cell_input(0, r as u32, c as u32, text).unwrap();
            }
        }
    }
    s
}

fn shown(s: &EditSession, sheet: usize, row: u32, col: u32) -> String {
    let book = s.workbook();
    book.sheets[sheet].formatted_cell_text(row, col, book)
}

fn formula(s: &EditSession, sheet: usize, row: u32, col: u32) -> String {
    let cell = s.workbook().sheets[sheet].get_cell(row, col).unwrap();
    cell.formula.as_deref().unwrap().to_string()
}

/// The result of a formula in E1 of a small table.
fn result(input: &str) -> String {
    let mut s = session(&[
        &["Fruit", "Sold", "Price"],
        &["Fig", "3", "10"],
        &["Date", "4", "20"],
        &["Fig", "5", "30"],
    ]);
    s.set_cell_input(0, 0, 4, input).unwrap();
    shown(&s, 0, 0, 4)
}

#[test]
fn they_are_ranges_from_edge_to_edge() {
    let range = |text: &str| match parse_formula(text, 64) {
        Ok(Expr::RangeRef {
            sheet,
            start_row,
            start_col,
            end_row,
            end_col,
        }) => Some((sheet, start_row, start_col, end_row, end_col)),
        _ => None,
    };
    let (rows, cols) = (MAX_EXCEL_ROWS - 1, MAX_EXCEL_COLS - 1);
    for text in ["A:A", "=$A:A", "a : $a", "$A:$A"] {
        assert_eq!(range(text), Some((None, 0, 0, rows, 0)), "{text}");
    }
    assert_eq!(range("D:$B"), Some((None, 0, 1, rows, 3)));
    for text in ["4:4", "$4:4", "4:$4", "$4:$4"] {
        assert_eq!(range(text), Some((None, 3, 0, 3, cols)), "{text}");
    }
    assert_eq!(
        range("'My sheet'!2:$5"),
        Some((Some("My sheet".into()), 1, 0, 4, cols))
    );
    assert_eq!(
        range("Data!XFD:XFD"),
        Some((Some("Data".into()), 0, cols, rows, cols))
    );
    for text in [
        "A:XFE",
        "A:4",
        "0:1",
        "1:1048577",
        "1.5:2",
        "$$A:A",
        "A:",
        "A:A:A",
        "Data!A:4",
    ] {
        assert!(range(text).is_none(), "{text}");
    }
    assert!(matches!(parse_formula("AB", 64), Ok(Expr::Name(_))));
}

#[test]
fn functions_read_the_cells_that_are_used() {
    for (input, expected) in [
        ("=SUM(B:B)", "12"),
        ("=SUM(B:C)", "72"),
        ("=SUM(2:2)", "13"),
        ("=SUM($2:3)", "37"),
        ("=AVERAGE(B:B)", "4"),
        ("=MIN(B:B)+MAX(B:B)", "8"),
        ("=COUNT(B:B)", "3"),
        ("=COUNTA(A:A)", "4"),
        ("=COUNTBLANK(A:A)", "1048572"),
        ("=COUNTIF(A:A,\"Fig\")", "2"),
        ("=COUNTIF(A:A,\"\")", "1048572"),
        ("=SUMIF(A:A,\"Fig\",B:B)", "8"),
        ("=AVERAGEIF(A:A,\"Fig\",C:C)", "20"),
        ("=SUMPRODUCT(B2:B1048576,C2:C1048576)", "260"),
        ("=MATCH(\"Date\",A:A,0)", "3"),
        ("=INDEX(C:C,MATCH(\"Date\",A:A,0))", "20"),
        ("=VLOOKUP(\"Date\",A:C,3,FALSE)", "20"),
        ("=VLOOKUP(\"Kiwi\",A:C,3,FALSE)", "#N/A"),
        ("=XLOOKUP(\"Date\",A:A,C:C)", "20"),
        ("=XLOOKUP(\"Kiwi\",A:A,C:C,\"none\")", "none"),
        ("=ROWS(A:A)", "1048576"),
        ("=COLUMNS(2:2)", "16384"),
        ("=SUBTOTAL(9,B:B)", "12"),
    ] {
        assert_eq!(result(input), expected, "{input}");
    }
}

#[test]
fn one_value_comes_from_the_same_row_or_column() {
    let mut s = session(&[&["2", "=A:A*10"], &["3", "=A:A*10"], &["", "=1:1+1"]]);
    assert_eq!(shown(&s, 0, 0, 1), "20");
    assert_eq!(shown(&s, 0, 1, 1), "30");
    assert_eq!(shown(&s, 0, 2, 1), "21");
    s.set_cell_input(0, 4, 4, "=A:B*1").unwrap();
    assert_eq!(shown(&s, 0, 4, 4), "#VALUE!");
}

#[test]
fn a_formula_inside_its_own_column_is_circular() {
    let mut s = session(&[&["1"], &["2"], &["=SUM(A:A)"]]);
    assert_eq!(s.recalc_report().circular_cells, 1);
    s.set_cell_input(0, 2, 0, "3").unwrap();
    s.set_cell_input(0, 0, 1, "=SUM(A:A)").unwrap();
    assert_eq!(shown(&s, 0, 0, 1), "6");
    assert_eq!(s.recalc_report().circular_cells, 0);
}

#[test]
fn they_follow_what_is_inserted_and_deleted() {
    let formulas = [
        "SUM(A:A)",
        "SUM($B:$D)",
        "SUM(4:4)",
        "SUM($2:$3)",
        "SUM(Sheet1!B:B)",
        "\"B:B\"&SUM(A1:A1048576)",
        "SUM(Table[B:B])",
    ];
    let after = |edit: &dyn Fn(&mut EditSession)| {
        let mut s = EditSession::new_blank(false);
        let far = |i: usize| (100 + i as u32, 20);
        let names = s.workbook().sheets[0].name.clone();
        for (i, text) in formulas.iter().enumerate() {
            let (r, c) = far(i);
            let text = text.replace("Sheet1", &names);
            s.set_cell_input(0, r, c, &format!("={text}")).unwrap();
        }
        edit(&mut s);
        let sheet = &s.workbook().sheets[0];
        let found: Vec<String> = sheet
            .cells
            .values()
            .filter_map(|cell| cell.formula.as_deref())
            .map(|text| text.replace(&names, "Sheet1"))
            .collect();
        assert!(s.undo());
        assert_eq!(formula(&s, 0, 100, 20), "SUM(A:A)");
        found
    };
    let same = |changed: &[(usize, &str)]| {
        let mut all = formulas.map(str::to_string);
        for &(i, text) in changed {
            all[i] = text.to_string();
        }
        all.to_vec()
    };
    assert_eq!(
        after(&|s| {
            s.insert_cols(0, 1, 2).unwrap();
        }),
        same(&[(1, "SUM($D:$F)"), (4, "SUM(Sheet1!D:D)")])
    );
    assert_eq!(
        after(&|s| {
            s.insert_rows(0, 2, 1).unwrap();
        }),
        same(&[(2, "SUM(5:5)"), (3, "SUM($2:$4)")])
    );
    assert_eq!(
        after(&|s| {
            s.delete_cols(0, 1, 1).unwrap();
        }),
        same(&[(1, "SUM($B:$C)"), (4, "SUM(#REF!)")])
    );
    assert_eq!(
        after(&|s| {
            s.delete_rows(0, 2, 2).unwrap();
        }),
        same(&[
            (2, "SUM(#REF!)"),
            (3, "SUM($2:$2)"),
            (5, "\"B:B\"&SUM(A1:A1048576)")
        ])
    );
}

#[test]
fn they_follow_renamed_and_deleted_sheets() {
    let mut s = session(&[&["1", "2"]]);
    let data = s.add_sheet("Data", false).unwrap();
    s.set_cell_input(data, 0, 0, "7").unwrap();
    s.set_cell_input(0, 0, 3, "=SUM(Data!A:A)+SUM(Data!1:1)")
        .unwrap();
    assert_eq!(shown(&s, 0, 0, 3), "14");
    s.rename_sheet(data, "Old data").unwrap();
    assert_eq!(
        formula(&s, 0, 0, 3),
        "SUM('Old data'!A:A)+SUM('Old data'!1:1)"
    );
    assert_eq!(shown(&s, 0, 0, 3), "14");
    s.delete_sheet(data).unwrap();
    assert_eq!(formula(&s, 0, 0, 3), "SUM(#REF!)+SUM(#REF!)");
    assert!(s.undo());
    assert_eq!(shown(&s, 0, 0, 3), "14");
}

#[test]
fn a_fill_moves_what_is_not_fixed() {
    let mut s = session(&[&["1", "2", "3"], &["4", "5", "6"]]);
    s.set_cell_input(0, 4, 4, "=SUM(A:A)+SUM($A:$A)+SUM(1:1)")
        .unwrap();
    s.fill_range(0, 4, 4, 4, 5, FillDirection::Right).unwrap();
    assert_eq!(formula(&s, 0, 4, 5), "SUM(B:B)+SUM($A:$A)+SUM(1:1)");
    assert_eq!(shown(&s, 0, 4, 5), "18");
    s.fill_range(0, 4, 4, 5, 4, FillDirection::Down).unwrap();
    assert_eq!(formula(&s, 0, 5, 4), "SUM(A:A)+SUM($A:$A)+SUM(2:2)");
}

#[test]
fn they_are_saved_as_typed() {
    let mut s = session(&[&["1"], &["2"]]);
    for (i, text) in ["=SUM($A:A)", "=SUM(1:$2)", "=SUM(A : A)"]
        .iter()
        .enumerate()
    {
        s.set_cell_input(0, 5, 3 + i as u32, text).unwrap();
        assert_eq!(shown(&s, 0, 5, 3 + i as u32), "3", "{text}");
    }
    let bytes = write_xlsx(s.workbook()).unwrap();
    if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            std::path::Path::new(&dir).join("whole-columns.xlsx"),
            &bytes,
        )
        .unwrap();
    }
    let book = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    let text = |col| book.sheets[0].get_cell(5, col).unwrap().formula.clone();
    assert_eq!(text(3).as_deref(), Some("SUM($A:A)"));
    assert_eq!(text(4).as_deref(), Some("SUM(1:$2)"));
    assert_eq!(text(5).as_deref(), Some("SUM(A : A)"));
}

/// A part of the total in each of ten thousand rows, which are formulas as well.
#[test]
fn many_formulas_can_read_the_same_column() {
    let mut s = EditSession::new_blank(false);
    let last = 9_999;
    s.set_cell_input(0, 0, 0, "=ROW()").unwrap();
    s.set_cell_input(0, 0, 1, "=A1/SUM(A:A)").unwrap();
    s.set_cell_input(0, 0, 2, "=A1/MAX($A$1:$A$10000)").unwrap();
    s.fill_range(0, 0, 0, last, 2, FillDirection::Down).unwrap();
    let report = s.recalc_report();
    assert!(!report.incomplete(), "{} steps", report.steps_used);
    assert_eq!(report.circular_cells, 0);
    let value = |row, col| shown(&s, 0, row, col).parse::<f64>().unwrap();
    assert!((value(last, 1) - 10_000. / 50_005_000.).abs() < 1e-6);
    assert_eq!(value(last, 2), 1.);
}

/// A shared range does not hide a circle that goes through it.
#[test]
fn a_circle_through_many_formulas_is_found() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "=ROW()").unwrap();
    s.fill_range(0, 0, 0, 99, 0, FillDirection::Down).unwrap();
    s.set_cell_input(0, 0, 2, "=SUM(A:A)").unwrap();
    assert_eq!(shown(&s, 0, 0, 2), "5050");
    s.set_cell_input(0, 50, 0, "=C1").unwrap();
    // The two of them.
    assert_eq!(s.recalc_report().circular_cells, 2);
    s.set_cell_input(0, 50, 0, "=ROW()").unwrap();
    assert_eq!(shown(&s, 0, 0, 2), "5050");
}

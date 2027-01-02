// SPDX-License-Identifier: MPL-2.0
//! Formulas that fill more than their own cell only for some values of the cells that they read,
//! such as `INDEX(B2:B4,A1)`, which gives all rows for a zero.
use jadawel_core::clock::{CalcClock, CivilDate, ClockError};
use jadawel_core::edit::ReplaceIn;
use jadawel_core::formula::recalculate_workbook_with_clock;
use jadawel_core::losses::ods_gaps;
use jadawel_core::model::{Cell, CellValue, FindOptions};
use jadawel_core::{parse_bytes, recalculate_workbook, write_ods, write_xlsx, EditSession};
use jadawel_core::{EvalLimits, OldResult, SecurityLimits, Workbook};
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};

mod cells;
mod package;
use cells::*;
use package::{Package, SALES};

/// 3, 9 and 5 in B2:B4, with ten and a hundred times as much beside them.
const NUMBERS: &[(&str, &str)] = &[
    ("B2", "3"),
    ("C2", "30"),
    ("D2", "300"),
    ("B3", "9"),
    ("C3", "90"),
    ("D3", "900"),
    ("B4", "5"),
    ("C4", "50"),
    ("D4", "500"),
];

/// A1 and A2, and a formula in F1.
fn book(first: &str, second: &str, formula: &str) -> EditSession {
    let mut s = session(NUMBERS);
    put(&mut s, "A1", first);
    put(&mut s, "A2", second);
    put(&mut s, "F1", formula);
    s
}

/// What F1:H4 shows, without the empty edges.
fn filled(s: &EditSession) -> String {
    let rows = (1..=4).map(|row| {
        let cells = ["F", "G", "H"].map(|col| shown(s, &format!("{col}{row}")));
        cells.join(",").trim_end_matches(',').to_owned()
    });
    let rows: Vec<String> = rows.collect();
    rows.join("|").trim_end_matches('|').to_owned()
}

/// The numbers of all rows, and the same ones after something was worked out with them. Of those one
/// far down is not known.
const ROWS: [&str; 2] = ["ROW(A:A)", "MOD(ROW(A:A),999999)"];
/// Those of them of which each one is known.
const KNOWN: &[&str] = &["ROW(A:A)"];

/// Both functions with each of these.
fn with_rows() -> impl Iterator<Item = (&'static str, &'static str)> {
    let names = ["IFERROR", "IFNA"].into_iter();
    names.flat_map(|name| ROWS.map(|numbers| (name, numbers)))
}

fn is_marked(s: &EditSession, cell: &str) -> bool {
    let c = at(cell);
    let cell = s.workbook().sheets[0].get_cell(c.start_row, c.start_col);
    cell.unwrap().spill.is_some()
}

fn has_metadata(s: &EditSession) -> bool {
    let zip = zip::ZipArchive::new(Cursor::new(saved(s))).unwrap();
    let names: Vec<String> = zip
        .file_names()
        .map(|name| name.unwrap().into_owned())
        .collect();
    names.iter().any(|name| name == "xl/metadata.xml")
}

/// Put each value in A1, and compare what the formula gives.
fn follow(s: &mut EditSession, formula: &str, steps: &[(&str, &str)]) {
    for (value, wanted) in steps {
        put(s, "A1", value);
        assert_eq!(filled(s), *wanted, "{formula} for {value}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
        assert_eq!(s.recalc_report().circular_cells, 0, "{formula}");
    }
}

/// With a zero in A1 the name has two values, and what adds up gets both. Then the place is a zero
/// as well, although it is none for any single value.
#[test]
fn a_place_that_is_a_sum_of_several_values_can_be_a_zero() {
    for place in [
        "SUM(MAX(i,2),-(i^0))",
        "SUM(-(i^0),MAX(i,2))",
        "AVERAGE(2^53,ABS(i),-(2^53),4)",
        "SUM(2,-(i^0))",
        "SUM(2,-(i/i))",
        // One TRUE is a one, and a block of them is left out.
        "SUM(ISERROR(i/0))",
        "PRODUCT(ISERROR(i/0))",
        "LET(t,ISERROR(i/0),SUM(t))",
    ] {
        let formula = format!("=LET(i,INDEX(C2:C3,A1),INDEX(B2:B4,{place}))");
        for first in ["1", "0"] {
            let mut s = book(first, "", "");
            put(&mut s, "C2", "1");
            put(&mut s, "C3", "1");
            put(&mut s, "F1", &formula);
            let (one, all) = ("3", "3|9|5");
            assert_eq!(
                filled(&s),
                if first == "0" { all } else { one },
                "{formula}"
            );
            let steps = [("1", one), ("0", all), ("2", one), ("0", all), ("1", one)];
            follow(&mut s, &formula, &steps);
        }
    }
    // One cell is one value, so these are never a zero and nothing has to be kept free for them.
    for place in ["SUM(MAX(A1,2),-(A1^0))", "AVERAGE(2^53,ABS(A1),-(2^53),4)"] {
        let formula = format!("=INDEX(B2:B4,{place})");
        let mut s = book("1", "", &formula);
        assert!(!is_marked(&s, "F1"), "{formula}");
        follow(&mut s, &formula, &[("2", "3"), ("1", "3")]);
    }
}

/// The same with a name for what is made of the values, and a place that is a zero however many of
/// them there are.
#[test]
fn what_is_made_of_several_values_decides_how_many_rows_there_are() {
    let (one, all) = ("3", "3|9|5");
    for (formula, for_one) in [
        (
            "=LET(i,INDEX(C2:C3,A1),t,ISERROR(i/0),INDEX(B2:B4,SUM(t)))",
            one,
        ),
        (
            "=LET(i,INDEX(C2:C3,A1),t,ISERROR(i/0),INDEX(B2:B4,PRODUCT(t)))",
            one,
        ),
        (
            "=LET(i,INDEX(C2:C3,A1),INDEX(B2:B4,AVERAGE(IFERROR(i/0,0))))",
            all,
        ),
        (
            "=LET(i,INDEX(C2:C3,A1),INDEX(B2:B4,AVERAGE(IFERROR(i/0,IFS(TRUE,0)))))",
            all,
        ),
    ] {
        for first in ["1", "0"] {
            let mut s = book(first, "", "");
            put(&mut s, "C2", "1");
            put(&mut s, "C3", "1");
            put(&mut s, "F1", formula);
            let wanted = if first == "0" { all } else { for_one };
            assert_eq!(filled(&s), wanted, "{formula} for {first}");
            let steps = [("1", for_one), ("0", all), ("2", for_one), ("0", all)];
            follow(&mut s, formula, &steps);
        }
    }
}

#[test]
fn a_zero_in_a_cell_gives_all_rows_or_columns_and_another_number_takes_them_back() {
    for (formula, one, all) in [
        ("=INDEX(B2:B4,A1)", "9", "3|9|5"),
        ("=INDEX(B2:C4,A1,2)", "90", "30|90|50"),
        ("=INDEX(B2:C4,2,A1)", "90", "9,90"),
        ("=INDEX(B2:C4,A1,A1)", "90", "3,30|9,90|5,50"),
        ("=INDEX(B2:D2,A1)", "30", "3,30,300"),
        ("=INDEX(B2:B4,A1)*2", "18", "6|18|10"),
        ("=-INDEX(B2:B4,A1)", "-9", "-3|-9|-5"),
        ("=ROUND(INDEX(B2:B4,A1),0)", "9", "3|9|5"),
        ("=INDEX(B2:B4,INDEX(A1:A2,1))", "9", "3|9|5"),
        ("=IF(A2=7,INDEX(B2:B4,A1),1)", "9", "3|9|5"),
        ("=IFERROR(INDEX(B2:B4,A1),\"none\")", "9", "3|9|5"),
        ("=LET(r,B2:B4,INDEX(r,A1))", "9", "3|9|5"),
        ("=LET(i,A1,INDEX(B2:B4,i))", "9", "3|9|5"),
        ("=LET(r,B2:B4,i,A1,INDEX(r,i)*2)", "18", "6|18|10"),
        ("=LET(r,B2:B4,IFERROR(INDEX(r,A1),\"none\"))", "9", "3|9|5"),
    ] {
        let steps = [("2", one), ("0", all), ("2", one), ("0", all), ("2", one)];
        // It does not matter which of them it has when it is entered.
        for first in ["2", "0"] {
            let mut s = book(first, "7", formula);
            assert_eq!(
                filled(&s),
                if first == "0" { all } else { one },
                "{formula}"
            );
            follow(&mut s, formula, &steps);
        }
    }
    let mut s = book("2", "", "=INDEX(B2:B4,A1)");
    follow(
        &mut s,
        "outside",
        &[("4", "#REF!"), ("0", "3|9|5"), ("-1", "#VALUE!")],
    );
    let mut s = book("2", "", "=LET(t,B2:C4,INDEX(t,1))");
    follow(&mut s, "a row of a table", &[("2", "3,30")]);
}

#[test]
fn what_reads_the_result_follows_its_size() {
    let mut s = book("2", "", "=INDEX(B2:B4,A1)");
    put(&mut s, "J1", "=SUM(F1#)");
    put(&mut s, "J2", "=F2*2");
    put(&mut s, "J3", "=SUM(F1:F4)");
    for (value, wanted) in [
        ("2", ["9", "0", "9"]),
        ("0", ["17", "18", "17"]),
        ("3", ["5", "0", "5"]),
    ] {
        put(&mut s, "A1", value);
        assert_eq!(column(&s, "J", 1..=3), wanted, "{value}");
    }
    // The cells that are read count as well.
    put(&mut s, "A1", "0");
    put(&mut s, "B3", "10");
    assert_eq!(filled(&s), "3|10|5");
    assert_eq!(column(&s, "J", 1..=3), ["18", "20", "18"]);
}

/// One value stays one value, and only the errors that a function is for bring the other part.
#[test]
fn a_fallback_fills_its_cells_only_for_an_error() {
    for (name, divided) in [("IFERROR", "3|9|5"), ("IFNA", "#DIV/0!")] {
        for (formula, second) in [
            (format!("={name}(A1,INDEX(B2:B4,1-1))"), ""),
            (format!("={name}(A1,INDEX(B2:B4,A2))"), "0"),
        ] {
            let steps = [
                ("7", "7"),
                ("=NA()", "3|9|5"),
                ("8", "8"),
                ("=1/0", divided),
                ("text", "text"),
                ("=NA()", "3|9|5"),
                ("7", "7"),
            ];
            let mut s = book("7", second, &formula);
            follow(&mut s, &formula, &steps);
            let mut s = EditSession::from_workbook(reopened(s.workbook()));
            follow(&mut s, &formula, &steps);
        }
        let formula = format!("={name}(A1,INDEX(B2:B4,A2))");
        let mut s = book("=NA()", "3", &formula);
        assert_eq!(filled(&s), "5", "{formula}");
        put(&mut s, "A2", "0");
        assert_eq!(filled(&s), "3|9|5", "{formula}");
    }
}

/// Errors in a block have the fallback in their own places.
#[test]
fn a_block_with_errors_gets_the_fallback_for_each_of_them() {
    for (formula, one, all) in [
        ("=IFERROR(INDEX(B2:B4,A1),0)", "0", "3|0|0"),
        ("=IFNA(INDEX(B2:B4,A1),0)", "0", "3|0|#DIV/0!"),
        ("=IFERROR(INDEX(B2:B4,A1),C2:C4)", "30|90|50", "3|90|50"),
    ] {
        let mut s = book("1", "", formula);
        put(&mut s, "B3", "=NA()");
        put(&mut s, "B4", "=1/0");
        follow(&mut s, formula, &[("2", one), ("0", all), ("2", one)]);
    }
}

/// The steps of [`follow`], and the same after everything is worked out again.
fn follow_and_repeat(s: &mut EditSession, formula: &str, steps: &[(&str, &str)]) {
    for step in steps {
        follow(s, formula, std::slice::from_ref(step));
        s.recalculate_with_date(None).unwrap();
        assert_eq!(filled(s), step.1, "{formula} for {} again", step.0);
    }
}

/// Where the value has no more rows or columns it has #N/A, and the fallback is for that too.
#[test]
fn a_fallback_with_more_cells_than_the_value_counts_for_the_size() {
    for name in ["IFERROR", "IFNA"] {
        for (args, all, one) in [
            ("B2:B3,INDEX(C2:C4,A1)", "3|9|50", "3|9"),
            ("B2:C2,INDEX(B3:D3,A1)", "3,30,900", "3,30"),
            ("B2:B3,INDEX(B2:D2,A1)", "3,3,3|9,9,9", "3|9"),
            ("B2:B3,LET(i,A1+0,INDEX(C2:C4,i))", "3|9|50", "3|9"),
            ("LET(r,B2:B3,r),INDEX(C2:C4,A1)", "3|9|50", "3|9"),
        ] {
            let formula = format!("={name}({args})");
            let steps = [("0", all), ("2", one), ("0", all), ("2", one)];
            for first in ["0", "2"] {
                let mut s = book(first, "", &formula);
                let mut again = EditSession::from_workbook(reopened(s.workbook()));
                follow_and_repeat(&mut s, &formula, &steps);
                follow_and_repeat(&mut again, &formula, &steps);
            }
        }
    }
}

/// Several values stay beside a fallback that nobody needs, and its zero still gives all rows.
#[test]
fn several_values_get_the_rows_of_a_fallback_with_a_hidden_zero() {
    let converted = "LAMBDA(x,N(1))";
    let one = "LAMBDA(x,1)";
    for name in ["IFERROR", "IFNA"] {
        for (function, place, is_zero) in [
            (converted, "f(1)-LEN(\"x\")", true),
            (one, "IF(ISERROR(f(1,2)),LEN(\"\"),1)", true),
            (one, "CHOOSE(ISERROR(f(1,2))+1,1,LEN(\"\"))", true),
            (one, "INDEX(IF(ISERROR(f(1,2)),{0;1},{1;2}),1)", true),
            (one, "IF(ISERROR(f(1,2)),2,0)", false),
            (converted, "f(1)+1", false),
        ] {
            let across = if is_zero { "7,8|7,8|7,8" } else { "7,8" };
            let down = if is_zero { "7|8|5" } else { "7|8" };
            for (values, wanted) in [("{7,8}", across), ("{7;8}", down)] {
                let formula = format!("=LET(f,{function},{name}({values},INDEX(B2:B4,{place})))");
                let s = book("", "", &formula);
                let again = EditSession::from_workbook(reopened(s.workbook()));
                for mut s in [s, again] {
                    assert_eq!(filled(&s), wanted, "{formula}");
                    s.recalculate_with_date(None).unwrap();
                    assert_eq!(filled(&s), wanted, "{formula} again");
                    assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                }
            }
        }
    }
}

/// What is put in A1 and A2, and what the formula gives then, also after everything is worked out
/// again.
fn follow_both(s: &mut EditSession, formula: &str, steps: &[(&str, &str, &str)]) {
    for (first, second, wanted) in steps {
        put(s, "A1", first);
        put(s, "A2", second);
        for again in ["", " again"] {
            assert_eq!(filled(s), *wanted, "{formula} for {first}, {second}{again}");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
            s.recalculate_with_date(None).unwrap();
        }
    }
}

/// Both parts get a zero from a cell. It stays one from a cell if it is there because of an error
/// and something is worked out with it, so that the formula can fill other cells.
#[test]
fn a_cell_in_the_place_of_an_error_still_says_how_many_rows_a_fallback_has() {
    for name in ["IFERROR", "IFNA"] {
        for place in [
            "#(NA(),A2)",
            "#(NA(),A2)*1",
            "#(NA(),A2)/1+0",
            "ABS(#(NA(),A2))",
            "ROUND(#(NA(),A2),0)",
            "MOD(#(NA(),A2),3)",
            "#(NA(),IF(A2>0,A2,0))*1",
            "IF(#(NA(),A2)>0,2,0)",
            "#(NA(),A2)*0.5",
            "ABS(#(NA(),A2))/2+0",
            "ROUND(#(NA(),A2)*0.5,0)",
            "ABS(#(NA(),A2))=2",
        ] {
            let place = place.replace('#', name);
            for formula in [
                format!("=LET(i,{place},{name}(INDEX(B2:B3,A1),INDEX(C2:C4,i)))"),
                format!("={name}(INDEX(B2:B3,A1),INDEX(C2:C4,{place}))"),
            ] {
                let steps = [
                    ("0", "0", "3|9|50"),
                    ("0", "2", "3|9"),
                    ("0", "0", "3|9|50"),
                    ("2", "0", "9"),
                    ("2", "2", "9"),
                    ("0", "2", "3|9"),
                    ("0", "0", "3|9|50"),
                ];
                for (first, second) in [("0", "0"), ("0", "2"), ("2", "0")] {
                    let mut s = book(first, second, &formula);
                    assert!(is_marked(&s, "F1"), "{formula}");
                    let mut again = EditSession::from_workbook(reopened(s.workbook()));
                    assert_eq!(filled(&again), filled(&s), "{formula}");
                    follow_both(&mut s, &formula, &steps);
                    follow_both(&mut again, &formula, &steps);
                }
            }
        }
    }
}

/// A place that is one or more with every cell says nothing about the rows, and the one beside it
/// that can be a zero still does.
#[test]
fn a_place_that_is_always_one_or_more_leaves_the_rows_to_the_value() {
    for name in ["IFERROR", "IFNA"] {
        for (place, all) in [
            ("1+ABS(#(NA(),A2)/10)", "3|9"),
            ("1^#(NA(),A2+1)", "3|9"),
            ("1-ABS(#(NA(),A2))", "3|9|50"),
        ] {
            let place = place.replace('#', name);
            let formula = format!("={name}(INDEX(B2:B3,A1),INDEX(C2:C4,{place}))");
            let steps = [
                ("0", "1", all),
                ("0", "0", "3|9"),
                ("2", "1", "9"),
                ("2", "0", "9"),
                ("0", "1", all),
            ];
            for (first, second) in [("0", "1"), ("2", "0")] {
                let mut s = book(first, second, &formula);
                assert!(is_marked(&s, "F1"), "{formula}");
                let mut again = EditSession::from_workbook(reopened(s.workbook()));
                assert_eq!(filled(&again), filled(&s), "{formula}");
                follow_both(&mut s, &formula, &steps);
                follow_both(&mut again, &formula, &steps);
            }
        }
        // Nothing here can have more than one value.
        let formula = format!("=LET(i,{name}(NA(),A2),INDEX(B2:B4,1+ABS(i/10)))");
        let mut s = book("", "0", &formula);
        assert!(!is_marked(&s, "F1"), "{formula}");
        for (value, wanted) in [("5", "3"), ("10", "9"), ("0", "3"), ("-20", "5")] {
            put(&mut s, "A2", value);
            assert_eq!(filled(&s), wanted, "{formula} for {value}");
        }
    }
}

/// A position is never a zero, so only the first part says how many rows there are. Something
/// that is not looked at, and has no cell in it, can be one, and then one value is not certain.
#[test]
fn a_place_without_a_cell_counts_as_before_beside_a_value_with_a_cell() {
    for name in ["IFERROR", "IFNA"] {
        for place in ["m+0", "m*1", "--m"] {
            let formula = format!(
                "=LET(m,{name}(NA(),MATCH(9,B2:B4,0)),{name}(INDEX(B2:B3,A1),INDEX(C2:C4,{place})))"
            );
            let steps = [("0", "3|9"), ("2", "9"), ("0", "3|9")];
            let mut s = book("2", "", &formula);
            let mut again = EditSession::from_workbook(reopened(s.workbook()));
            follow_and_repeat(&mut s, &formula, &steps);
            follow_and_repeat(&mut again, &formula, &steps);
        }
        let formula =
            format!("=LET(i,{name}(NA(),1)-LEN(\"x\"),{name}(INDEX(B2:B3,A1),INDEX(C2:C4,i)))");
        let s = book("2", "", &formula);
        assert!(filled(&s).starts_with("#UNKNOWN!"), "{formula}");
        assert!(!is_marked(&s, "F1"), "{formula}");
    }
}

/// What is worked out with the numbers of all rows is only known as far as the data goes. Of the
/// numbers themselves each one is known.
const OPEN: &str = "MOD(ROW(A:A),999999)";

/// Both functions, with numbers that are not all known and with the same ones that are.
fn with_numbers() -> impl Iterator<Item = (&'static str, &'static str)> {
    let names = ["IFERROR", "IFNA"].into_iter();
    names.flat_map(|name| [OPEN, "ROW(A:A)"].map(|numbers| (name, numbers)))
}

/// A fallback that cannot be worked out changes no value that is there, also not one from a file.
#[test]
fn values_stay_beside_a_fallback_that_is_not_known() {
    for (name, numbers) in with_numbers() {
        let formula = format!("={name}(B2:B3,LET(v,{numbers},INDEX(v,B2)))");
        let s = book("", "", &formula);
        let again = EditSession::from_workbook(reopened(s.workbook()));
        for mut s in [s, again] {
            assert_eq!(filled(&s), "3|9", "{formula}");
            for (cell, value, wanted) in [
                ("B2", "1", "1|9"),
                ("B2", "5000", "5000|9"),
                ("B3", "8", "5000|8"),
                ("B2", "2", "2|8"),
                // Here it is used.
                ("B3", "=NA()", "2|2"),
            ] {
                put(&mut s, cell, value);
                for again in ["", " again"] {
                    assert_eq!(filled(&s), wanted, "{formula}: {cell} is {value}{again}");
                    assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                    s.recalculate_with_date(None).unwrap();
                }
            }
        }
    }
}

/// One value has no size that counts, so nothing about it matters while no cell needs it, also not
/// that it cannot be worked out. Here that is so for a number far down in a whole column.
#[test]
fn values_stay_beside_one_value_that_is_not_known() {
    for (name, numbers) in with_numbers() {
        // The fallback, and what it gives for the second number.
        for (fallback, second) in [
            ("SUM(LET(v,ROW(A:A),INDEX(v,B2)))", "2"),
            ("SUM(INDEX(ROW(A:A),B2))", "2"),
            ("LET(v,ROW(A:A),SUM(INDEX(v,B2)))", "2"),
            ("LET(v,ROW(A:A),x,INDEX(v,B2),SUM(x))", "2"),
            ("LET(f,LAMBDA(i,SUM(INDEX(ROW(A:A),i))),f(B2))", "2"),
            ("SUM(LET(v,ROW(A:A),INDEX(v,B2)))+1", "3"),
            ("-SUM(LET(v,ROW(A:A),INDEX(v,B2)))", "-2"),
            ("ABS(SUM(LET(v,ROW(A:A),INDEX(v,B2))))", "2"),
            ("IF(B2>0,SUM(LET(v,ROW(A:A),INDEX(v,B2))),0)", "2"),
            ("MAX(LET(v,ROW(A:A),INDEX(v,B2)))", "2"),
            ("PRODUCT(LET(v,ROW(A:A),INDEX(v,B2)))", "2"),
            ("AVERAGE(LET(v,ROW(A:A),INDEX(v,B2)))", "2"),
        ] {
            let fallback = fallback.replace("ROW(A:A)", numbers);
            let formula = format!("={name}(B2:B3,{fallback})");
            let used = format!("2|{second}");
            let divided = match name {
                "IFERROR" => used.as_str(),
                _ => "2|#DIV/0!",
            };
            let s = book("", "", &formula);
            let again = EditSession::from_workbook(reopened(s.workbook()));
            for mut s in [s, again] {
                assert_eq!(filled(&s), "3|9", "{formula}");
                for (cell, value, wanted) in [
                    ("B2", "1", "1|9"),
                    ("B2", "5000", "5000|9"),
                    ("B3", "8", "5000|8"),
                    ("B2", "2", "2|8"),
                    // Here it is used.
                    ("B3", "=NA()", used.as_str()),
                    ("B3", "=1/0", divided),
                    // Its own error is the result then.
                    ("B3", "9", "2|9"),
                    ("B2", "=NA()", "#N/A|9"),
                    ("B2", "5000", "5000|9"),
                ] {
                    put(&mut s, cell, value);
                    for again in ["", " again"] {
                        assert_eq!(filled(&s), wanted, "{formula}: {cell} is {value}{again}");
                        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                        s.recalculate_with_date(None).unwrap();
                    }
                }
            }
        }
    }
}

/// The same as it comes from a file, where the first change is the one that matters.
#[test]
fn a_file_has_no_old_values_beside_one_value_that_is_not_known() {
    for (name, numbers) in with_numbers() {
        let formula = format!("={name}(B2:B3,SUM(LET(v,{numbers},INDEX(v,B2))))");
        let mut s = book("", "", &formula);
        put(&mut s, "B2", "1");
        let mut s = EditSession::from_workbook(reopened(s.workbook()));
        assert_eq!(filled(&s), "1|9", "{formula}");
        put(&mut s, "B2", "5000");
        assert_eq!(filled(&s), "5000|9", "{formula}");
        let mut s = EditSession::from_workbook(reopened(s.workbook()));
        assert_eq!(filled(&s), "5000|9", "{formula}");
        s.recalculate_in_place_with_date(None).unwrap();
        assert_eq!(filled(&s), "5000|9", "{formula}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
    }
}

/// What is not known still counts where it is needed: in the value itself, and in a fallback for
/// one of its errors.
#[test]
fn one_value_that_is_needed_and_not_known_makes_no_result() {
    for name in ["IFERROR", "IFNA"] {
        let formula = format!("={name}(LET(v,{OPEN},INDEX(v,B2:B3)),SUM(B4))");
        let mut s = book("", "", "");
        put(&mut s, "B3", "2");
        put(&mut s, "F1", &formula);
        assert_eq!(filled(&s), "3|2", "{formula}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
        put(&mut s, "B2", "5000");
        assert_eq!(s.recalc_report().unsupported_cells, 1, "{formula}");

        let formula = format!("={name}(B3:B4,SUM(LET(v,{OPEN},INDEX(v,B2))))");
        let mut s = book("", "", &formula);
        put(&mut s, "B2", "5000");
        assert_eq!(filled(&s), "9|5", "{formula}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
        put(&mut s, "B3", "=NA()");
        assert_eq!(s.recalc_report().unsupported_cells, 1, "{formula}");
    }
}

/// A place that is not looked at can be a zero, also if no cell and no function has a part in it.
/// Then the fallback has all rows, and the ones after the value are needed.
#[test]
fn a_fallback_with_a_zero_that_is_worked_out_counts_for_the_size() {
    for name in ["IFERROR", "IFNA"] {
        for place in [
            "INDEX({1},1)-1",
            "INDEX({1;2},1)-1",
            "1-LEN(\"x\")",
            "LET(f,LAMBDA(x,N(1)),f(1)-IF(LEN(\"x\"),1,2))",
            "LET(i,A1,i-i)",
            "LET(i,A1,i-3)",
            "LET(i,LEN(\"x\"),i-i)",
            "LEN(\"x\")/2",
        ] {
            let formula = format!("={name}(B2:B3,INDEX(C2:C4,{place}))");
            let s = book("3", "", &formula);
            let again = EditSession::from_workbook(reopened(s.workbook()));
            for mut s in [s, again] {
                assert_eq!(filled(&s), "3|9|50", "{formula}");
                for (value, wanted) in [("8", "8|9|50"), ("3", "3|9|50")] {
                    put(&mut s, "B2", value);
                    for again in ["", " again"] {
                        assert_eq!(filled(&s), wanted, "{formula} for {value}{again}");
                        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                        s.recalculate_with_date(None).unwrap();
                    }
                }
            }
        }
        // A name that is taken away from itself is nothing, also in a function.
        for fallback in [
            "LET(i,A1,f,LAMBDA(v,INDEX(v,i-i)),f(C2:C4))",
            "LET(i,A1,INDEX(C2:C4,(i-i)*2))",
            "LET(i,A1,f,LAMBDA(v,INDEX(v,i*2-i-i)),f(C2:C4))",
        ] {
            let formula = format!("={name}(B2:B3,{fallback})");
            for value in ["1", "0", "7"] {
                let s = book(value, "", &formula);
                assert_eq!(filled(&s), "3|9|50", "{formula} for {value}");
                let again = EditSession::from_workbook(reopened(s.workbook()));
                assert_eq!(filled(&again), "3|9|50", "{formula} for {value}");
            }
        }
        for place in [
            "MATCH(9,B2:B4,0)",
            "1+ABS(A1)",
            "INDEX({1},1)",
            "1+LEN(\"x\")",
            "1+(A1=9)",
            "ROUND(0.5+ABS(A1/10),0)",
            "LET(i,A1,1+(i-i))",
        ] {
            let formula = format!("={name}(B2:B3,INDEX(C2:C4,{place}))");
            assert_eq!(filled(&book("1", "", &formula)), "3|9", "{formula}");
        }
    }
}

/// A fallback that can have more cells for other values, or has as many as the value. What is in it
/// cannot be worked out, but how many cells it has can, and nothing else of it is needed.
#[test]
fn values_stay_beside_a_fallback_of_which_only_the_size_is_known() {
    let sum = "SUM(INDEX(v,B2))";
    for name in ["IFERROR", "IFNA"] {
        for fallback in [
            "INDEX(v,B2)+#",
            "{1;2}+#",
            "-(-{1;2}-#)",
            "ROUND({1;2}+#,0)",
            "IF(B2>0,{1;2}+#,0)",
            "CHOOSE(1,{1;2}+#,0)",
            "INDEX({1;2}+#,0)",
            "INDEX({1;2}+#,2)",
            "TRANSPOSE({1,2}+#)",
            "x,#,{1;2}+x",
            "x,{1;2}+#,x",
            "x,{1;2}+#,INDEX(x,0)",
            "g,LAMBDA(x,{1;2}+x),g(#)",
            "IFERROR({1;2}+#,{7;8})",
            "SORT({1;2}+#)",
            "SORT({1;2}+#,1,1)",
            "SORT({2;1}+#)",
            "SORT(TRANSPOSE({2,1}+#))",
            "TRANSPOSE(SORT({2,1}+#,1,1,TRUE))",
            "x,{1;2}+#,SORT(x)",
            "SORTBY({1;2}+#,{1;2})",
            "SORTBY({1;2}+#,{1;2}+#)",
            "TAKE({1;2;3}+#,2)",
            "DROP({0;1;2}+#,1)",
            "CHOOSEROWS({1;2}+#,1,2)",
            "EXPAND({1;2}+#,2)",
            "VSTACK(#,2+#)",
            "TOCOL({1,2}+#)",
            "TOCOL({1,2}+#,0)",
            "TOCOL({1,2}+#,)",
            "TOCOL({1,2}+#,0,TRUE)",
            "x,0,TOCOL({1,2}+#,x)",
            "TRANSPOSE(TOROW({1,2}+#,0))",
            "REGEXEXTRACT(\"\"&#,\"[0-9]+\")*1+2",
            "REGEXEXTRACT(\"\"&#,\"[0-9]+\",0)*1+2",
            // Both parts have one value.
            "IF(INDEX(v,B2)=5000,1,2)+#",
            "CHOOSE(1+(INDEX(v,B2)=5000),2,1)+#",
            "IFERROR(INDEX(v,B2)/1,2)+#",
        ] {
            let fallback = fallback.replace('#', sum);
            let formula = format!("={name}(B2:B3,LET(v,{OPEN},{fallback}))");
            let mut s = book("", "", &formula);
            put(&mut s, "B2", "1");
            assert_eq!(filled(&s), "1|9", "{formula}");
            let again = EditSession::from_workbook(reopened(s.workbook()));
            for mut s in [s, again] {
                for (cell, value, wanted) in [
                    // The first change after a file is opened.
                    ("B2", "5000", "5000|9"),
                    ("B3", "8", "5000|8"),
                    ("B2", "2", "2|8"),
                    // Here it is used.
                    ("B3", "=NA()", "2|4"),
                    ("B3", "9", "2|9"),
                    ("B2", "5000", "5000|9"),
                ] {
                    put(&mut s, cell, value);
                    for again in ["", " again"] {
                        assert_eq!(filled(&s), wanted, "{formula}: {cell} is {value}{again}");
                        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                        s.recalculate_with_date(None).unwrap();
                    }
                }
                let s = EditSession::from_workbook(reopened(s.workbook()));
                assert_eq!(filled(&s), "5000|9", "{formula}");
            }
        }
        // The value is repeated for the rows of the fallback, and that needs none of its values.
        let formula = format!("={name}(B2:C2,LET(v,{OPEN},{{1;2}}+SUM(INDEX(v,B3))))");
        let mut s = book("", "", &formula);
        put(&mut s, "B3", "5000");
        put(&mut s, "C2", "40");
        assert_eq!(filled(&s), "3,40|3,40", "{formula}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
    }
}

/// There is still no result if a value of the fallback is needed, or if what is not known decides
/// how many cells it has.
#[test]
fn a_fallback_that_is_needed_or_has_no_certain_size_makes_no_result() {
    for name in ["IFERROR", "IFNA"] {
        for (fallback, first, wanted) in [
            // The third row has no value.
            ("{1;2;3}+SUM(INDEX(v,B2))", "1", "1|9|4"),
            ("x,SUM(INDEX(v,B2)),{1;2;3}+x", "1", "1|9|4"),
            ("INDEX(C2:C4,SUM(INDEX(v,B2))-3)", "3", "3|9|50"),
            ("x,SUM(INDEX(v,B2)),INDEX(C2:C4,x-3)", "3", "3|9|50"),
            ("IF(SUM(INDEX(v,B2))>9,C2:C4,{1;2})", "3", "3|9"),
        ] {
            let formula = format!("={name}(B2:B3,LET(v,{OPEN},{fallback}))");
            let mut s = book("", "", &formula);
            put(&mut s, "B2", first);
            assert_eq!(filled(&s), wanted, "{formula}");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
            put(&mut s, "B2", "5000");
            assert_eq!(s.recalc_report().unsupported_cells, 1, "{formula}");
            put(&mut s, "B2", first);
            assert_eq!(filled(&s), wanted, "{formula} again");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
        }
        // Nobody knows what this gives.
        let formula = format!("={name}(B2:B3,NOSUCHTHING(1))");
        let s = book("", "", &formula);
        assert_eq!(s.recalc_report().unsupported_cells, 1, "{formula}");
        let formula = format!("={name}(B2:B3,LET(v,{OPEN},{{1;2}}+SUM(INDEX(v,B2))))");
        let mut s = book("", "", &formula);
        put(&mut s, "B2", "5000");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
        put(&mut s, "B3", "=NA()");
        assert_eq!(s.recalc_report().unsupported_cells, 1, "{formula}");
    }
}

/// A fallback that is used follows the cell that its place is made of, also without a function.
/// `let_functions.rs` has more of these places.
#[test]
fn a_named_cell_in_a_used_fallback_gives_all_rows_or_one() {
    let all = "30|90|50";
    for name in ["IFERROR", "IFNA"] {
        for (place, steps) in [
            ("i-i", [("3", all), ("9", all), ("0", all)]),
            ("i=9", [("3", all), ("9", "30"), ("0", all)]),
            ("1-(i=3)", [("3", all), ("9", "30"), ("3", all)]),
            ("MOD(i,3)", [("3", all), ("5", "90"), ("4", "30")]),
            (
                "ROUND(0.5-ABS(i/10),0)",
                [("3", all), ("0", "30"), ("-3", all)],
            ),
            ("1+(i=3)", [("3", "90"), ("9", "30"), ("3", "90")]),
            ("i-i+1", [("3", "30"), ("9", "30"), ("0", "30")]),
        ] {
            let formula = format!("={name}(NA(),LET(i,{name}(NA(),A1),INDEX(C2:C4,{place})))");
            let mut s = book(steps[0].0, "", &formula);
            assert_eq!(filled(&s), steps[0].1, "{formula}");
            let mut again = EditSession::from_workbook(reopened(s.workbook()));
            assert_eq!(filled(&again), steps[0].1, "{formula}");
            follow(&mut s, &formula, &steps);
            follow(&mut again, &formula, &steps);
        }
    }
}

/// A place that is not known is no error, so it can still mean all rows. Then nobody knows how
/// many there are, and the shorter block would only look right.
#[test]
fn a_place_that_is_not_known_is_not_taken_for_an_error() {
    for name in ["IFERROR", "IFNA"] {
        for formula in [
            "=#(B2:B3,LET(v,@,x,INDEX(v,B2),INDEX(C2:C4,x-5000)))",
            "=LET(v,@,x,INDEX(v,B2),#(B2:B3,INDEX(C2:C4,x-5000)))",
            "=#(B2:B3,LET(v,@,INDEX(C2:C4,INDEX(v,B2)-5000)))",
            "=#(B2:B3,LET(v,@,f,LAMBDA(x,INDEX(C2:C4,x-5000)),f(INDEX(v,B2))))",
        ] {
            let formula = formula.replace('#', name).replace('@', OPEN);
            let new = book("", "", &formula);
            // The place is -4997 here, which is certainly an error and one value.
            assert_eq!(filled(&new), "3|9", "{formula}");
            assert_eq!(new.recalc_report().unsupported_cells, 0, "{formula}");
            let again = EditSession::from_workbook(reopened(new.workbook()));
            for mut s in [new, again] {
                for _ in 0..2 {
                    put(&mut s, "B2", "5000");
                    assert_ne!(filled(&s), "5000|9", "{formula}");
                    assert_eq!(s.recalc_report().unsupported_cells, 1, "{formula}");
                    put(&mut s, "B2", "2");
                    assert_eq!(filled(&s), "2|9", "{formula}");
                    assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                }
            }
        }
    }
}

/// What is not known can also decide how many cells there are by choosing a part, by being an error or
/// by what is found in it. The number of cells that it would have as one value is not certain then.
/// A result from before is not one for the new value either, and counts as not worked out.
#[test]
fn a_size_that_something_unknown_decides_makes_no_result() {
    let sum = "SUM(INDEX(v,B2))";
    for name in ["IFERROR", "IFNA"] {
        for fallback in [
            "IF(INDEX(v,B2)=5000,C2:C4,0)+#",
            "IF(INDEX(v,B2)=5000,C2:C4,0)",
            "IF(INDEX(v,B2)=5000,C2:C4)+#",
            "IF(INDEX(v,B2)<>5000,0,C2:C4)+#",
            "IF(INDEX(v,B2)=5000,INDEX(C2:C4,A1),0)+#",
            "ABS(IF(INDEX(v,B2)=5000,C2:C4,0))+#",
            "VSTACK(IF(INDEX(v,B2)=5000,C2:C4,0),#)",
            "x,INDEX(v,B2),IF(x=5000,C2:C4,0)+#",
            "x,IF(INDEX(v,B2)=5000,C2:C4,0),x+#",
            "g,LAMBDA(x,IF(x=5000,C2:C4,0)),g(INDEX(v,B2))+#",
            "CHOOSE(1+(INDEX(v,B2)=5000),0,C2:C4)+#",
            "CHOOSE(1+(INDEX(v,B2)=5000),0,C2:C4)",
            "IFERROR(1/(INDEX(v,B2)-5000),INDEX(C2:C4,A1))+#",
            "IFERROR(1/(INDEX(v,B2)-5000),INDEX(C2:C4,A1))",
            "REGEXEXTRACT(\"\"&#,\"[0-9]\",1)",
            "m,1,REGEXEXTRACT(\"\"&#,\"[0-9]\",m)",
            "TRANSPOSE(REGEXEXTRACT(\"\"&#,\"[0-9]\",1))",
            "TOCOL({1,2}+#,1)",
            "TOROW({1;2}+#,3)",
            "TOCOL({1,2}+#,0,INDEX(v,B2))",
        ] {
            let fallback = fallback.replace('#', sum);
            let formula = format!("={name}(B2:B3,LET(v,{OPEN},{fallback}))");
            let mut new = book("", "", &formula);
            put(&mut new, "B2", "1");
            let first = filled(&new);
            assert!(
                first.starts_with("1|9") || first.starts_with("1,"),
                "{first}"
            );
            assert_eq!(new.recalc_report().unsupported_cells, 0, "{formula}");
            let again = EditSession::from_workbook(reopened(new.workbook()));
            for mut s in [new, again] {
                put(&mut s, "B2", "5000");
                for again in ["", " again"] {
                    let shown = filled(&s);
                    assert!(shown.starts_with("#UNKNOWN!"), "{formula}{again}: {shown}");
                    assert_eq!(s.recalc_report().unsupported_cells, 1, "{formula}{again}");
                    s.recalculate_with_date(None).unwrap();
                }
                // It is no good result in the next file either.
                let mut next = EditSession::from_workbook(reopened(s.workbook()));
                next.recalculate_with_date(None).unwrap();
                assert!(filled(&next).starts_with("#UNKNOWN!"), "{formula}");
                assert_eq!(next.recalc_report().unsupported_cells, 1, "{formula}");
                for s in [&mut s, &mut next] {
                    put(s, "B2", "2");
                    assert_eq!(filled(s), first.replace('1', "2"), "{formula}");
                    assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                    // Nothing from the file is left.
                    put(s, "B2", "5000");
                    assert!(filled(s).starts_with("#UNKNOWN!"), "{formula}");
                    assert_eq!(s.recalc_report().unsupported_cells, 1, "{formula}");
                    put(s, "B2", "1");
                    assert_eq!(filled(s), first, "{formula}");
                }
            }
        }
    }
}

/// What is not known can be an error, and nothing times an error is no zero. It can also be what says
/// which rows are left. Then nobody knows how many rows there are, and a shorter or longer block
/// would only look right.
#[test]
fn a_size_that_an_unknown_error_or_filter_decides_makes_no_result() {
    for (name, numbers) in with_rows() {
        for (fallback, first, wanted) in [
            (
                "TOCOL(HSTACK(#,NA(),77),IFERROR(0*(1/(@-5000)),2))",
                "1|9|77",
                "5000|9",
            ),
            (
                "TRANSPOSE(TOROW(HSTACK(#,NA(),77),IFERROR(0*(1/(@-5000)),2)))",
                "1|9|77",
                "5000|9",
            ),
            (
                "x,1/(@-5000),TOCOL(HSTACK(#,NA(),77),IFERROR(x*0,2))",
                "1|9|77",
                "5000|9",
            ),
            (
                "TOCOL(HSTACK(#,NA(),77),IFERROR(SUMPRODUCT(0,1/(@-5000)),2))",
                "1|9|77",
                "5000|9",
            ),
            (
                "TOCOL(HSTACK(#,NA(),77),IFERROR(0*IF(@=5000,NA(),1),2))",
                "1|9|77",
                "5000|9",
            ),
            // It is #DIV/0! and not #N/A.
            (
                "TOCOL(HSTACK(#,NA(),77),2*IFNA(1/(@-5000)+NA(),0))",
                "1|9|77",
                "5000|9",
            ),
            // This one can be an error, and the last part of `FILTER` is then needed.
            ("TOCOL(HSTACK(1/(@-5000),5,77),2)", "1|9|77", "5000|9"),
            (
                "TRANSPOSE(TOROW(HSTACK(1/(@-5000),5,77),3))",
                "1|9|77",
                "5000|9",
            ),
            (
                "FILTER({1;2},{1;1}*(COUNT(HSTACK(1/(@-5000),1))=2),C2:C4)",
                "1|9",
                "5000|9|50",
            ),
            ("SEQUENCE(IFERROR(ROWS(1/(@-5000)),3))", "1|9", "5000|9|3"),
            (
                "FILTER({1;2},{1;1}*(@<>5000),C2:C4)+#",
                "1|9",
                "5000|9|5050",
            ),
            (
                "m,{1;1}*(@<>5000),FILTER({1;2},m,C2:C4)+#",
                "1|9",
                "5000|9|5050",
            ),
            (
                "TRANSPOSE(FILTER({1,2},{1,1}*(@<>5000),TRANSPOSE(C2:C4)))+#",
                "1|9",
                "5000|9|5050",
            ),
        ] {
            let fallback = fallback
                .replace('#', "SUM(INDEX(v,B2))")
                .replace('@', "INDEX(v,B2)");
            let formula = format!("={name}(B2:B3,LET(v,{numbers},{fallback}))");
            let is_known = KNOWN.contains(&numbers);
            let mut new = book("", "", &formula);
            put(&mut new, "B2", "1");
            assert_eq!(filled(&new), first, "{formula}");
            assert_eq!(new.recalc_report().unsupported_cells, 0, "{formula}");
            let again = EditSession::from_workbook(reopened(new.workbook()));
            for mut s in [new, again] {
                let check = |s: &EditSession| {
                    let shown = filled(s);
                    let count = s.recalc_report().unsupported_cells;
                    if is_known {
                        assert_eq!((shown.as_str(), count), (wanted, 0), "{formula}");
                        return;
                    }
                    assert_eq!(count, 1, "{formula}");
                    assert!(shown.starts_with("#UNKNOWN!"), "{formula}: {shown}");
                };
                put(&mut s, "B2", "5000");
                check(&s);
                s.recalculate_with_date(None).unwrap();
                check(&s);
                let mut next = EditSession::from_workbook(reopened(s.workbook()));
                next.recalculate_with_date(None).unwrap();
                if is_known {
                    assert_eq!(filled(&next), wanted, "{formula} opened again");
                } else {
                    assert!(filled(&next).starts_with("#UNKNOWN!"), "{formula}");
                }
                let count = usize::from(!is_known);
                assert_eq!(next.recalc_report().unsupported_cells, count, "{formula}");
                // Another result, and then none again.
                put(&mut s, "B2", "2");
                assert_eq!(filled(&s), first.replace('1', "2"), "{formula}");
                assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                put(&mut s, "B2", "5000");
                check(&s);
            }
        }
    }
}

/// Each fills F1:F3 with B2:B4 for a 1 in A1. For the other two numbers nobody knows what comes out:
/// one needs a function that is not there, the other a row far down in a column without an end.
const OPEN_FOR: [(&str, &str, &str); 2] = [
    ("=IF(A1>5,IFERROR(NOSUCHTHING(A1),0),B2:B4)", "6", "7"),
    (
        "=LET(v,MOD(ROW(A:A),999999),B2:B4+SUM(INDEX(v,A1))-1)",
        "5000",
        "5001",
    ),
];

/// A result in F1, a sum of all of it in J1 and a reader of only its last cell in K1.
fn with_readers(formula: &str) -> EditSession {
    let mut s = book("1", "", formula);
    put(&mut s, "J1", "=SUM(F1:F3)");
    put(&mut s, "K1", "=F3+1");
    assert_eq!(all(&s), ["3|9|5", "17", "6"], "{formula}");
    assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
    s
}

/// What F1 fills, and both of its readers.
fn all(s: &EditSession) -> [String; 3] {
    [filled(s), shown(s, "J1"), shown(s, "K1")]
}

/// A cell with an old result, and the old one that it reads if it has no reason of its own.
type Old = ((u32, u32), Option<(usize, u32, u32)>);

fn old_ones(s: &EditSession) -> Vec<Old> {
    let old = s.recalc_report().old_results.iter();
    old.map(|(at, why)| {
        let read = match why {
            OldResult::Reads(read) => Some(*read),
            _ => None,
        };
        ((at.1, at.2), read)
    })
    .collect()
}

/// A result that Jadawel worked out and saved goes with the numbers that it was worked out from, also
/// after the file is opened again. Its other cells are empty then, and what reads any is not known.
#[test]
fn a_saved_result_of_our_own_goes_once_nobody_knows_it() {
    const NONE: [&str; 3] = ["#UNKNOWN!", "#UNKNOWN!", "#UNKNOWN!"];
    for (formula, open, other) in OPEN_FOR {
        let new = with_readers(formula);
        let once = EditSession::from_workbook(reopened(new.workbook()));
        let twice = EditSession::from_workbook(reopened(once.workbook()));
        for mut s in [new, once, twice] {
            assert_eq!(all(&s), ["3|9|5", "17", "6"], "{formula}");
            put(&mut s, "Z9", "1");
            assert_eq!(all(&s), ["3|9|5", "17", "6"], "{formula}");
            for input in [open, other] {
                put(&mut s, "A1", input);
                assert_eq!(all(&s), NONE, "{formula} {input}");
                for cell in ["F2", "F3"] {
                    assert_eq!(value(&s, cell), CellValue::Empty, "{formula} {cell}");
                }
                assert!(s.recalc_report().unsupported_cells > 0, "{formula}");
                // Each of them says so itself.
                assert!(old_ones(&s).is_empty(), "{formula}");
            }
            // Nor is there anything of it in the next file.
            let mut next = EditSession::from_workbook(reopened(s.workbook()));
            assert_eq!(all(&next), NONE, "{formula} opened again");
            next.recalculate_with_date(None).unwrap();
            assert_eq!(all(&next), NONE, "{formula} worked out again");
            assert!(old_ones(&next).is_empty(), "{formula}");
            for s in [&mut s, &mut next] {
                put(s, "A1", "1");
                assert_eq!(all(s), ["3|9|5", "17", "6"], "{formula}");
                assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
            }
        }
    }
}

/// The result of another program stays, as nobody here knows a better one. Once something that it
/// reads is another number, it counts as old with all that reads it, until there is a new one.
#[test]
fn a_saved_result_of_another_program_stays_and_is_marked_as_old() {
    const KEPT: [&str; 3] = ["3|9|5", "17", "6"];
    for (formula, open, other) in OPEN_FOR {
        // Another program put this number in A1, so the list of our own results does not count.
        let mut file = Package::read_all(&saved(&with_readers(formula)));
        let sheet = file.text(SALES);
        let cell = sheet.find("<c r=\"A1\"").unwrap();
        let number = cell + sheet[cell..].find("<v>1</v>").unwrap();
        assert!(!sheet[cell..number].contains("</c>"), "{sheet}");
        let (start, rest) = sheet.split_at(number);
        let sheet = format!("{start}{}", rest.replacen("1", open, 1));
        file.parts.insert(SALES.into(), sheet.into());
        let wb = parse_bytes(&file.bytes(), Some("a.xlsx"), &SecurityLimits::default()).unwrap();
        let mut s = EditSession::from_workbook(wb);
        assert_eq!(shown(&s, "A1"), open);

        // Nothing that it reads.
        put(&mut s, "Z9", "1");
        assert_eq!(all(&s), KEPT, "{formula}");
        assert!(old_ones(&s).is_empty(), "{formula}");

        put(&mut s, "A1", other);
        let from = (0, 0, 5);
        let marks: Vec<Old> = vec![((0, 5), None), ((0, 9), Some(from)), ((0, 10), Some(from))];
        assert_eq!(all(&s), KEPT, "{formula}");
        assert_eq!(old_ones(&s), marks, "{formula}");
        if formula.contains("NOSUCHTHING") {
            let why = s.recalc_report().old_results.get(&from).cloned();
            assert_eq!(why, Some(OldResult::Function("NOSUCHTHING".into())));
        }
        // A file that we save says so too, and the next calculation does not forget it.
        let mut next = EditSession::from_workbook(reopened(s.workbook()));
        assert_eq!(all(&next), KEPT, "{formula} opened again");
        assert_eq!(old_ones(&next), marks, "{formula} opened again");
        put(&mut next, "Z9", "2");
        assert_eq!(all(&next), KEPT, "{formula} opened again");
        assert_eq!(old_ones(&next), marks, "{formula} opened again");

        for s in [&mut s, &mut next] {
            for (cell, input) in [("B3", "7"), ("B4", "6"), ("A1", "1")] {
                put(s, cell, input);
            }
            assert_eq!(all(s), ["3|7|6", "16", "7"], "{formula}");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
            assert!(old_ones(s).is_empty(), "{formula}");
            // That one is ours, and goes as any other.
            put(s, "A1", open);
            assert_eq!(all(s), ["#UNKNOWN!"; 3], "{formula}");
            assert_eq!(value(s, "F3"), CellValue::Empty, "{formula}");
            assert!(old_ones(s).is_empty(), "{formula}");
        }
    }
}

/// What is certain for any number stays so, and a fallback in the fallback that nothing needs is not
/// worked out: here it has more rows than there is room for.
#[test]
fn a_certain_size_beside_open_values_needs_no_unused_part() {
    for (name, numbers) in with_rows() {
        for (fallback, third) in [
            ("TOCOL(HSTACK(#,5,77),0*@)", "|77"),
            ("TOCOL(HSTACK(#,5,77),0*((@-5000)/2)^2)", "|77"),
            ("TOCOL(HSTACK(#,5,77),0*ABS(INT(@)))", "|77"),
            ("TOCOL(HSTACK(#,5,77),0*IFERROR(@,2))", "|77"),
            ("TOCOL(HSTACK(#,5,77),0*(@<>5000))", "|77"),
            ("TOCOL(HSTACK(#,5,77),SUMPRODUCT(0,@))", "|77"),
            ("FILTER({1;2;3},{1;1;0}*(0*@+1))+#", ""),
            ("FILTER({1;2}+#,{1;1},SEQUENCE(200001))", ""),
            ("FILTER({1;2}+#,{TRUE;FALSE},SEQUENCE(200001))", ""),
            ("TRANSPOSE(FILTER({1,2}+#,{1,1},SEQUENCE(200001)))", ""),
            ("x,{1;2}+#,FILTER(x,{1;1},SEQUENCE(200001))", ""),
            ("FILTER({1;2}+#,{1;1})", ""),
            // There are none, so the last part is needed.
            ("FILTER({1;2}+#,{0;0},{7;8;77})", "|77"),
            ("FILTER({1;2}+#,{0;0})", ""),
            // The sizes do not go together, which is an error for any values.
            ("FILTER({1;2}+#,{0;0;0},{7;8;77})", ""),
            ("IFERROR({1;2}+#,SUM(SEQUENCE(200001)))", ""),
            // It is an error for any number, and only which one depends on it.
            ("TOCOL(HSTACK(1/(@-5000)+NA(),5,77),2)", ""),
            ("TOCOL(HSTACK(1/(@-5000)+NA(),5,77),3)", ""),
            ("TRANSPOSE(TOROW(HSTACK(1/(@-5000)+NA(),5,77),2))", ""),
            ("TOCOL(HSTACK(-ABS(1/(@-5000)+NA()),5,77),2)", ""),
            ("TOCOL(HSTACK(IF(1/(@-5000)+NA(),1,2),5,77),2)", ""),
            ("TOCOL(HSTACK(@/0,5,77),2)", ""),
            ("IFERROR(1/(@-5000)+NA(),{7;8;77})", "|77"),
            (
                "FILTER({1;2},{1;1}*(COUNT(HSTACK(1/(@-5000)+NA(),1))=1),C2:C4)",
                "",
            ),
            (
                "FILTER({1;2},{1;1}*(COUNT(HSTACK(1/(@-5000)+NA(),1))=1),SEQUENCE(200001))",
                "",
            ),
            // TRUE and FALSE are no numbers in a block, whichever of them it is.
            (
                "FILTER({1;2},{1;1}*(COUNT(IFERROR(1/(@-5000)+NA(),{1;2}<@))=0),SEQUENCE(200001))",
                "",
            ),
            (
                "FILTER({1;2},{1;1}*(COUNT(IFERROR(1/(@-5000)+NA(),1+({1;2}<@)))=2),C2:C4)",
                "",
            ),
            (
                "FILTER({1;2},{1;1}*(AGGREGATE(2,6,HSTACK({1;2}<@,{3;4}))=2),SEQUENCE(200001))",
                "",
            ),
            (
                "FILTER({1;2},{1;1}*(COUNTA(HSTACK(1/(@-5000)+NA(),1))=2),C2:C4)",
                "",
            ),
            (
                "FILTER({1;2},{1;1}*(AGGREGATE(14,6,HSTACK(1/(@-5000)+NA(),1),1)=1),C2:C4)",
                "",
            ),
            // No error is blank, and a number that is not known is a number.
            ("TOCOL(HSTACK(1/(@-5000),5,77),1)", "|77"),
            ("TOCOL(HSTACK(@,5,77),2)", "|77"),
            ("FILTER({1;2},{1;1}*(COUNT(HSTACK(@,1))=2),C2:C4)", ""),
        ] {
            let fallback = fallback
                .replace('#', "SUM(INDEX(v,B2))")
                .replace('@', "INDEX(v,B2)");
            let formula = format!("={name}(B2:B3,LET(v,{numbers},{fallback}))");
            let mut new = book("", "", &formula);
            put(&mut new, "B2", "1");
            assert_eq!(filled(&new), format!("1|9{third}"), "{formula}");
            let again = EditSession::from_workbook(reopened(new.workbook()));
            for mut s in [new, again] {
                for value in ["5000", "2", "5000"] {
                    put(&mut s, "B2", value);
                    for again in ["", " again"] {
                        let wanted = format!("{value}|9{third}");
                        assert_eq!(filled(&s), wanted, "{formula}{again}");
                        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                        s.recalculate_with_date(None).unwrap();
                    }
                }
                let mut next = EditSession::from_workbook(reopened(s.workbook()));
                next.recalculate_with_date(None).unwrap();
                assert_eq!(filled(&next), format!("5000|9{third}"), "{formula}");
                assert_eq!(next.recalc_report().unsupported_cells, 0, "{formula}");
            }
        }
    }
}

/// One over the number of a row is a number in every row, so the blank cells after the data add
/// nothing. Where the divisor can be a zero nobody knows that.
#[test]
fn a_part_for_each_row_counts_only_beside_the_data() {
    for (formula, wanted) in [
        ("=SUMPRODUCT(B:B,1/ROW(A:A))", Some("3.5")),
        ("=SUMPRODUCT(1/ROW(A:A),B:B)", Some("3.5")),
        ("=SUMPRODUCT(B:B,1/(2*ROW(A:A)))", Some("1.75")),
        ("=SUMPRODUCT(B:B,-1/ROW(A:A))", Some("-3.5")),
        ("=SUMPRODUCT(B:B/ROW(A:A))", Some("3.5")),
        // There is an error in one of the rows.
        ("=SUMPRODUCT(B:B,1/(ROW(A:A)-5000))", None),
        ("=SUMPRODUCT(B:B,1/MOD(ROW(A:A),5000))", None),
    ] {
        let new = session(&[("B2", "1"), ("B3", "9"), ("D1", formula)]);
        let again = EditSession::from_workbook(reopened(new.workbook()));
        for mut s in [new, again] {
            // What is beside the numbers changes, also after the file was opened.
            for (cell, value, part) in [
                ("B2", "3", 4.5),
                ("B3", "6", 3.5),
                ("B2", "", 2.),
                ("B2", "1", 2.5),
                ("B3", "9", 3.5),
            ] {
                put(&mut s, cell, value);
                let shown = shown(&s, "D1");
                match wanted {
                    Some(wanted) => {
                        // Each of them is a multiple of the same sum.
                        let wanted = wanted.parse::<f64>().unwrap() / 3.5 * part;
                        assert_eq!(shown, wanted.to_string(), "{formula}: {cell} is {value}");
                    }
                    None => assert_eq!(shown, "#UNKNOWN!", "{formula}"),
                }
                let count = usize::from(wanted.is_none());
                assert_eq!(s.recalc_report().unsupported_cells, count, "{formula}");
                let mut next = EditSession::from_workbook(reopened(s.workbook()));
                next.recalculate_with_date(None).unwrap();
                assert_eq!(next.recalc_report().unsupported_cells, count, "{formula}");
                assert_eq!(self::shown(&next, "D1"), shown, "{formula} opened again");
            }
            for _ in 0..2 {
                if let Some(wanted) = wanted {
                    assert_eq!(shown(&s, "D1"), wanted, "{formula}");
                }
                s.recalculate_with_date(None).unwrap();
                let count = usize::from(wanted.is_none());
                assert_eq!(s.recalc_report().unsupported_cells, count, "{formula}");
            }
        }
    }
}

/// What is made of a number far down, which is not known, and what is made of a known one. Without a
/// result there is none at all, and never one that would be wrong for that number.
#[test]
fn what_a_number_that_is_not_known_decides_is_certain_or_has_no_result() {
    let ones = "IFERROR(x/0,0*v+1)";
    for (part, known, open) in [
        // TRUE and FALSE are no numbers in a block.
        (
            "COUNT(IFERROR(1/(x-5000)+NA(),{1;2}<x))",
            Some("0"),
            Some("0"),
        ),
        (
            "COUNT(IFERROR(1/(x-5000)+NA(),--({1;2}<x)))",
            Some("2"),
            Some("2"),
        ),
        ("COUNT(IFERROR({1;2}<x,7))", Some("0"), Some("0")),
        ("COUNT(HSTACK(x<6000,x))", Some("1"), Some("1")),
        ("COUNTA(HSTACK(x<6000,x))", Some("2"), Some("2")),
        ("COUNT(HSTACK(1/(x-5000),x<6000))", Some("1"), None),
        ("AGGREGATE(2,6,HSTACK(x<6000,x))", Some("1"), Some("1")),
        ("AGGREGATE(3,6,HSTACK(x<6000,x))", Some("2"), Some("2")),
        ("AGGREGATE(14,6,HSTACK(x<6000,7),1)", Some("7"), Some("7")),
        // The last row stands for all that come after the data.
        ("AGGREGATE(14,6,#,5000)", Some("1"), Some("1")),
        ("AGGREGATE(14,6,#,1048576)", Some("1"), Some("1")),
        ("AGGREGATE(14,6,#,1048577)", Some("#NUM!"), Some("#NUM!")),
        ("AGGREGATE(15,6,#,5000)", Some("1"), Some("1")),
        ("AGGREGATE(14,6,TRANSPOSE(#),5000)", Some("1"), Some("1")),
        ("AGGREGATE(16,6,#,0.5)", Some("1"), Some("1")),
        ("AGGREGATE(12,6,#)", Some("1"), Some("1")),
        ("AGGREGATE(13,6,#)", Some("1"), Some("1")),
        ("AGGREGATE(1,6,#)", Some("1"), Some("1")),
        ("AGGREGATE(2,6,#)", Some("1048576"), Some("1048576")),
        ("AGGREGATE(3,6,#)", Some("1048576"), Some("1048576")),
        ("AGGREGATE(6,6,#)", Some("1"), Some("1")),
        ("AGGREGATE(8,6,#)", Some("0"), Some("0")),
        ("AGGREGATE(9,6,2*#)", Some("2097152"), Some("2097152")),
        (
            "AGGREGATE(2,6,IFERROR(x/0,v))",
            Some("1048576"),
            Some("1048576"),
        ),
        // The largest of them is one that is not known.
        ("AGGREGATE(14,6,IFERROR(x/0,v),1)", None, None),
        // A part or a place that is not known leads to no value. If it certainly is an error, so is
        // the result.
        (
            "AGGREGATE(18,6,{1;2},INDEX({1;2},x,NA()))",
            Some("#N/A"),
            None,
        ),
        (
            "IFERROR(AGGREGATE(18,6,{1;2},INDEX({1;2},x,NA())),77)",
            Some("77"),
            Some("77"),
        ),
        (
            "IFNA(AGGREGATE(18,6,{1;2},INDEX({1;2},x,NA())),77)",
            Some("77"),
            None,
        ),
        (
            "IFERROR(AGGREGATE(14,6,{1;2},INDEX({1;2},x,NA())),77)",
            Some("77"),
            Some("77"),
        ),
        ("AGGREGATE(14,6,{1;2},x)", Some("1"), None),
        ("AGGREGATE(15,6,{1;2},x)", Some("2"), None),
        ("AGGREGATE(16,6,{1;2},x/4)", Some("1.5"), None),
        ("AGGREGATE(16,6,{1;2},-(-x)/4)", Some("1.5"), None),
        ("AGGREGATE(16,6,{1;2},(x&\"\")/4)", Some("1.5"), None),
        ("AGGREGATE(16,6,{1;2},ABS(x/4))", Some("1.5"), None),
        ("AGGREGATE(16,6,{1;2},ABS(x)/4)", Some("1.5"), None),
        ("AGGREGATE(x*8,6,{1;2},0.5)", Some("1.5"), None),
        (
            "AGGREGATE(16,6,{1;2},x/0)",
            Some("#DIV/0!"),
            Some("#DIV/0!"),
        ),
        ("AGGREGATE(16,6,{1;2},0*x+5)", Some("#NUM!"), Some("#NUM!")),
        ("AGGREGATE(17,6,{1;2},x)", Some("1.5"), None),
        ("AGGREGATE(18,6,{1;2},x/4)", Some("1.5"), None),
        ("AGGREGATE(19,6,{1;2},x)", Some("1.5"), None),
        ("IFERROR(AGGREGATE(18,6,{1;2},x/4),77)", Some("1.5"), None),
        ("PERCENTILE.EXC({1;2},x/4)", Some("1.5"), None),
        ("PERCENTILE.INC({1;2},x/4)", Some("1.5"), None),
        ("QUARTILE.EXC({1;2},x)", Some("1.5"), None),
        ("AGGREGATE(18,6,{1;2},0.5)", Some("1.5"), Some("1.5")),
        ("AGGREGATE(18,6,{1;2},0)", Some("#NUM!"), Some("#NUM!")),
        ("AGGREGATE(18,6,{1;2},1)", Some("#NUM!"), Some("#NUM!")),
        ("AGGREGATE(14,6,{1;2},0)", Some("#NUM!"), Some("#NUM!")),
        // Nothing times a number is nothing, however often the number is there.
        ("AGGREGATE(6,6,0,0*v+2)", Some("0"), Some("0")),
        ("AGGREGATE(6,6,0*v+2,0)", Some("0"), Some("0")),
        ("AGGREGATE(6,6,0*v,0*v+2)", Some("0"), Some("0")),
        ("AGGREGATE(6,6,0*v+2)", Some("#NUM!"), Some("#NUM!")),
        ("AGGREGATE(6,6,0*v+0.5)", Some("0"), Some("0")),
        ("AGGREGATE(6,6,0*v-1)", Some("1"), Some("1")),
        // An error is none of them, and neither is a number that is not known.
        ("AGGREGATE(6,6,0,0*v+2,NA())", Some("0"), Some("0")),
        ("AGGREGATE(6,4,0,0*v+2,NA())", Some("#N/A"), Some("#N/A")),
        ("AGGREGATE(6,4,NA(),0*v+2,0)", Some("#N/A"), Some("#N/A")),
        ("AGGREGATE(6,6,0,x)", Some("0"), None),
        // The first error counts, also that of a text, and one that is not certain hides which.
        (
            "IFNA(FILTER({1;2;3},VSTACK(\"bad\",NA(),x)),77)",
            Some("#VALUE!"),
            Some("#VALUE!"),
        ),
        (
            "IFNA(FILTER({1;2;3},VSTACK(\"bad\",x,1)),77)",
            Some("#VALUE!"),
            Some("#VALUE!"),
        ),
        (
            "IFNA(FILTER({1;2;3},VSTACK(NA(),\"bad\",x)),77)",
            Some("77"),
            Some("77"),
        ),
        (
            "IFNA(FILTER({1;2;3},VSTACK(x,NA(),\"bad\")),77)",
            Some("77"),
            Some("77"),
        ),
        (
            "IFNA(FILTER({1;2;3},VSTACK(1/(x-5000),NA(),1)),77)",
            Some("77"),
            None,
        ),
        (
            "IFERROR(FILTER({1;2;3},VSTACK(1/(x-5000),NA(),1)),77)",
            Some("77"),
            Some("77"),
        ),
        // The row can be outside, which comes before an error for the column.
        ("IFNA(INDEX({1;2},x,NA()),77)", Some("77"), None),
        ("IFERROR(INDEX({1;2},x,NA()),77)", Some("77"), Some("77")),
        ("IFNA(INDEX({1;2},NA(),x),77)", Some("77"), Some("77")),
        (
            "IFNA(INDEX({1;2},\"bad\",x),77)",
            Some("#VALUE!"),
            Some("#VALUE!"),
        ),
        ("IFNA(INDEX({1;2},5,x),77)", Some("#REF!"), Some("#REF!")),
        ("IFNA(INDEX({1;2},1+0*x,NA()),77)", Some("77"), Some("77")),
        (
            "IFNA(INDEX({1;2},NA(),1/(x-5000)),77)",
            Some("77"),
            Some("77"),
        ),
        ("IFNA(INDEX({1;2},1/(x-5000),NA()),77)", Some("77"), None),
    ] {
        let part = part.replace('#', ones);
        let formula = format!("=LET(v,MOD(ROW(A:A),999999),x,INDEX(v,B2),{part})");
        let mut new = book("", "", &formula);
        put(&mut new, "B2", "2");
        let again = EditSession::from_workbook(reopened(new.workbook()));
        for mut s in [new, again] {
            for (value, wanted) in [("5000", open), ("2", known), ("5000", open)] {
                put(&mut s, "B2", value);
                for again in ["", " again"] {
                    let shown = filled(&s);
                    match wanted {
                        Some(wanted) => assert_eq!(shown, wanted, "{formula} for {value}{again}"),
                        None => assert_eq!(shown, "#UNKNOWN!", "{formula}{again}"),
                    }
                    let count = usize::from(wanted.is_none());
                    assert_eq!(
                        s.recalc_report().unsupported_cells,
                        count,
                        "{formula}{again}"
                    );
                    s.recalculate_with_date(None).unwrap();
                }
            }
            let mut next = EditSession::from_workbook(reopened(s.workbook()));
            next.recalculate_with_date(None).unwrap();
            let wanted = open.unwrap_or("#UNKNOWN!");
            assert_eq!(filled(&next), wanted, "{formula} opened again");
            let count = usize::from(open.is_none());
            assert_eq!(next.recalc_report().unsupported_cells, count, "{formula}");
        }
    }
}

/// One value that stands for many rows counts as if each of them was there, without going out of
/// the range of a number or losing the digits that matter on the way.
#[test]
fn a_value_for_many_rows_keeps_its_digits_and_its_size() {
    const ROWS: f64 = 1_048_566.;
    let all = ROWS + 1.;
    let near = "1000000000001,0*@+1E12";
    let near_back = "0*@+1E12,1000000000001";
    let far = "0*@+1E153,0*@-1E153";
    let power = |number: f64, times: i32| number.powi(times / 2);
    let twos = 1e-300 * power(2., 1_500) * power(2., 1_500);
    let halves = 1e300 * power(0.5, 1_500) * power(0.5, 1_500);
    let threes = 1e-200 * power(3., 700) * power(3., 700);
    let (plus, minus) = ("0*#+10000000001", "0*#-10000000001");
    let (there, back) = (format!("{plus},{minus}"), format!("{minus},{plus}"));
    // The square of this one is too large until there are enough others.
    let far_one = 3e154 * (3e154 / (ROWS + 2.)) * ((ROWS + 1.) / (ROWS + 2.));
    for (op, values, wanted) in [
        (1, "0*@+1E303", 1e303),
        (1, "0*@+0.1", 0.1),
        (1, near, 1e12 + 1. / all),
        (1, "0*@+3,7", 3. + 4. / all),
        (1, "7,0*@+3", 3. + 4. / all),
        (1, "1E308,1E308", 1e308),
        (1, "-1E308,0*@+1E308", 1e308 * ((ROWS - 1.) / all)),
        (1, "{1;2;2;5}", 2.5),
        // What is left after two large ones have taken each other away.
        (1, "1E20,-1E20,3", 1.),
        (1, "1E20,-1E20,0*@+3", 3. * ROWS / (ROWS + 2.)),
        (1, "0*@+1E20,0*@-1E20,3", 3. / (2. * ROWS + 1.)),
        (1, "0*@+1E308,0*@-1E308", 0.),
        (9, "1E20,-1E20,0*@+3", 3. * ROWS),
        (9, there.as_str(), 0.),
        (9, back.as_str(), 0.),
        (1, there.as_str(), 0.),
        (1, back.as_str(), 0.),
        // Only a square on the way is too large.
        (11, "0,1.5E154", 5.625e307),
        (11, "1.5E154,0", 5.625e307),
        (10, "0,1.5E154", 1.125e308),
        (8, "0,1.5E154", 7.5e153),
        (7, "0,1.5E154", 1.5e154 * 0.5_f64.sqrt()),
        (8, "{1E200;3E200}", 1e200),
        (8, "1E308,-1E308", 1e308),
        (11, "0,3E154,0*@", far_one),
        (11, "0*@,3E154,0", far_one),
        (8, "0,3E154,0*@", far_one.sqrt()),
        (7, near, (1. / all).sqrt()),
        (7, near_back, (1. / all).sqrt()),
        (8, near, ROWS.sqrt() / all),
        (8, near_back, ROWS.sqrt() / all),
        (10, near, 1. / all),
        (11, near, ROWS / all / all),
        (8, "0*@+1E303", 0.),
        (8, "7,0*@+3", 4. * ROWS.sqrt() / all),
        (8, far, 1e153),
        (10, far, 1e306 * (2. * ROWS / (2. * ROWS - 1.))),
        (11, far, 1e306),
        (8, "{1;2;2;5}", 1.5),
        (11, "{1;2;2;5}", 2.25),
        (10, "{1;2;2;5}", 3.),
        (9, "0*@+3,7", 3. * ROWS + 7.),
        (9, "-1E308,0*@+2E302", (1e302 * ROWS - 5e307) * 2.),
        (9, "0*@+2E302,-1E308", (1e302 * ROWS - 5e307) * 2.),
        (9, "1E308,1E308,-1E308", 1e308),
        // A factor that is too large or too small by itself, and one that makes up for it.
        (6, "1E-300,0*ROW(A5001:A6500)+2", twos),
        (6, "0*ROW(A5001:A6500)+2,1E-300", twos),
        (6, "1E-300,0*ROW(A5001:A6500)-2", twos),
        (6, "1E-300,0*ROW(A5001:A6501)-2", -2. * twos),
        (6, "1E300,0*ROW(A5001:A6500)+0.5", halves),
        (6, "0*ROW(A5001:A5700)+3,1E-200", threes),
        (6, "0*ROW(A5001:A5003)+1.5,{2;4}", 27.),
        // The same as one value for all of these rows, which are the last ones of the sheet.
        (6, "1E-300,0*ROW(A1047077:A1048576)+2", twos),
        (6, "0*ROW(A1047077:A1048576)+2,1E-300", twos),
        (6, "1E-300,0*ROW(A1047077:A1048576)-2", twos),
        (6, "1E-300,0*ROW(A1047076:A1048576)-2", -2. * twos),
        (6, "1E300,0*ROW(A1047077:A1048576)+0.5", halves),
        (6, "0*ROW(A1047077:A1048576)+0.5,1E300", halves),
        (6, "0*ROW(A1047877:A1048576)+3,1E-200", threes),
        (6, "0*ROW(A1048574:A1048576)+1.5,{2;4}", 27.),
    ] {
        let values = values.replace('@', "ROW(A11:A1048576)");
        // One row more than a million.
        let values = values.replace('#', "ROW(A48576:A1048576)");
        let formula = format!("=AGGREGATE({op},6,{values})");
        let new = book("", "", &formula);
        let again = EditSession::from_workbook(reopened(new.workbook()));
        for mut s in [new, again] {
            s.recalculate_with_date(None).unwrap();
            let CellValue::Number(got) = value(&s, "F1") else {
                panic!("{formula}: {:?}", value(&s, "F1"))
            };
            assert!(
                (got - wanted).abs() <= wanted.abs() * 1e-12,
                "{formula}: {got}, not {wanted}"
            );
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
        }
    }
    // These have a result that is too large, not only a step on the way.
    for values in [
        "9,6,0*ROW(A11:A1048576)+1E303",
        "6,6,1E-300,0*ROW(A11:A1048576)+2",
        "11,6,{1E200;3E200}",
        "6,6,1E-300,0*ROW(A1047077:A1048576)+4",
        "9,6,1E308,0*ROW(A11:A1048576)+2E302",
    ] {
        let formula = format!("=AGGREGATE({values})");
        let new = book("", "", &formula);
        let again = EditSession::from_workbook(reopened(new.workbook()));
        for mut s in [new, again] {
            s.recalculate_with_date(None).unwrap();
            assert_eq!(filled(&s), "#NUM!", "{formula}");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
        }
    }
}

/// Groups with different numbers of rows are rounded in different places when they are multiplied.
/// What they add up to is the same in any order and with any groups, without that.
#[test]
fn groups_of_many_rows_add_up_to_the_same_however_they_are_put_together() {
    const LARGE: &str = "10000000001";
    // The sign and the number, how often it is there, and the sum.
    type Group = (char, &'static str, u32);
    let cases: &[(&[Group], f64)] = &[
        (
            &[
                ('-', LARGE, 1_000_000),
                ('+', LARGE, 1_000_001),
                ('-', LARGE, 1),
            ],
            0.,
        ),
        (
            &[
                ('-', LARGE, 1_000_000),
                ('+', LARGE, 400_001),
                ('+', LARGE, 600_000),
                ('-', LARGE, 1),
            ],
            0.,
        ),
        // One is left, in two ways.
        (
            &[('-', LARGE, 1_000_000), ('+', LARGE, 1_000_001)],
            10_000_000_001.,
        ),
        (
            &[
                ('-', LARGE, 999_999),
                ('+', LARGE, 1_000_001),
                ('-', LARGE, 1),
            ],
            10_000_000_001.,
        ),
        (&[('+', "0.1", 1_000_001), ('-', "0.1", 1_000_000)], 0.1),
        (
            &[('+', "1E-300", 1_000_001), ('-', "1E-300", 1_000_000)],
            1e-300,
        ),
        // Here it is the sum that has no room for the small ones.
        (
            &[
                ('+', "1E20", 1_000_000),
                ('+', "3", 999_999),
                ('-', "1E20", 1_000_000),
            ],
            2_999_997.,
        ),
        // The same where a step on the way is too large.
        (
            &[
                ('-', "1E308", 1_000_000),
                ('+', "1E308", 1_000_001),
                ('-', "1E308", 1),
            ],
            0.,
        ),
        (
            &[
                ('-', "1E308", 1_000_000),
                ('+', "1E308", 400_001),
                ('+', "1E308", 600_000),
                ('-', "1E308", 1),
            ],
            0.,
        ),
        (
            &[('+', "1E308", 1_000_001), ('-', "1E308", 1_000_000)],
            1e308,
        ),
        (
            &[
                ('+', "1E308", 1_000_000),
                ('+', "0.25", 999_999),
                ('+', "3", 1),
                ('-', "1E308", 1_000_000),
            ],
            250_002.75,
        ),
    ];
    for &(groups, sum) in cases {
        let count: u32 = groups.iter().map(|(_, _, rows)| rows).sum();
        let mut backwards = groups.to_vec();
        backwards.reverse();
        let mut turned = groups.to_vec();
        turned.rotate_left(1);
        for order in [groups.to_vec(), backwards, turned] {
            for (is_turned, sum) in [(false, sum), (true, -sum)] {
                let values: Vec<String> = order
                    .iter()
                    .map(|&(sign, number, rows)| {
                        let sign = if (sign == '-') != is_turned { '-' } else { '+' };
                        match rows {
                            1 => format!("0{sign}{number}"),
                            // The last rows of the sheet, so one value is there for all of them.
                            _ => format!("0*ROW(A{}:A1048576){sign}{number}", 1_048_577 - rows),
                        }
                    })
                    .collect();
                for (op, wanted) in [(9, sum), (1, sum / f64::from(count))] {
                    let formula = format!("=AGGREGATE({op},6,{})", values.join(","));
                    let new = book("", "", &formula);
                    let again = EditSession::from_workbook(reopened(new.workbook()));
                    for mut s in [new, again] {
                        // A file keeps all digits, so it has the same one before anything is
                        // worked out again.
                        for _ in 0..3 {
                            assert_eq!(value(&s, "F1"), CellValue::Number(wanted), "{formula}");
                            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                            s.recalculate_with_date(None).unwrap();
                        }
                    }
                }
            }
        }
    }
}

/// A sum just between the largest number and one that is too large. Anything small that is taken away
/// decides it, in any order.
#[test]
fn a_small_group_decides_about_the_largest_number() {
    let largest = "(2^1023-2^970)*2";
    for (small, rows, fits) in [
        ("-0.5", 1_000_000, true),
        ("-1", 500_000, true),
        ("-0.25", 2, true),
        ("-1E-300", 1_000_000, true),
        ("+0.5", 1_000_000, false),
        ("+1E-300", 1_000_000, false),
        ("+0", 1_000_000, false),
    ] {
        let small = format!("0*ROW(A{}:A1048576){small}", 1_048_577 - rows);
        let small = small.as_str();
        for order in [
            [small, largest, "2^969", "2^969"],
            ["2^969", largest, "2^969", small],
            ["2^969", small, "2^969", largest],
        ] {
            let values = order.join(",");
            let turned = order.map(|value| format!("-({value})")).join(",");
            for (values, sign) in [(values, 1.), (turned, -1.)] {
                let formula = format!("=AGGREGATE(9,6,{values})");
                let wanted = if fits {
                    CellValue::Number(f64::MAX * sign)
                } else {
                    CellValue::Error(jadawel_core::CellError::Num)
                };
                let new = book("", "", &formula);
                let again = EditSession::from_workbook(reopened(new.workbook()));
                for mut s in [new, again] {
                    for _ in 0..3 {
                        assert_eq!(value(&s, "F1"), wanted, "{formula}");
                        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                        s.recalculate_with_date(None).unwrap();
                    }
                }
            }
        }
    }
}

/// The same if the small ones have both signs, and there is no room for some of them beside the large
/// ones. What is left of all of them together decides it, and not each one by itself.
#[test]
fn what_is_left_of_small_numbers_decides_about_the_largest_one() {
    let many = "0*ROW(A524289:A1048576)";
    let two = "0*ROW(A1048575:A1048576)";
    let tiny = "1/2^1000/2^40";
    for (small, fits) in [
        (
            vec![format!("{many}-1/2^1000"), "(1+1/2^20)/2^1020".into()],
            true,
        ),
        (
            vec![format!("{many}+1/2^1000"), "-(1+1/2^20)/2^1020".into()],
            false,
        ),
        // The others leave nothing, so the tiny one decides.
        (
            vec!["1".into(), format!("{two}-0.5"), format!("-{tiny}")],
            true,
        ),
        (vec!["1".into(), format!("{two}-0.5"), tiny.into()], false),
        // The others leave the smallest number that there is room for, which is more.
        (vec![format!("{two}-1/2^975"), tiny.into()], true),
        (vec![format!("{two}+1/2^975"), format!("-{tiny}")], false),
    ] {
        let mut values = small.clone();
        values.extend(["(2^1023-2^970)*2", "2^969", "2^969"].map(String::from));
        let mut backwards = values.clone();
        backwards.reverse();
        let mut between = values.clone();
        between.rotate_left(1);
        for order in [values, backwards, between] {
            let turned: Vec<String> = order.iter().map(|value| format!("-({value})")).collect();
            for (order, sign) in [(order, 1.), (turned, -1.)] {
                let formula = format!("=AGGREGATE(9,6,{})", order.join(","));
                let wanted = if fits {
                    CellValue::Number(f64::MAX * sign)
                } else {
                    CellValue::Error(jadawel_core::CellError::Num)
                };
                let new = book("", "", &formula);
                let again = EditSession::from_workbook(reopened(new.workbook()));
                for mut s in [new, again] {
                    for _ in 0..3 {
                        assert_eq!(value(&s, "F1"), wanted, "{formula}");
                        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                        s.recalculate_with_date(None).unwrap();
                    }
                }
            }
        }
    }
}

/// The same for numbers in cells, each of which is there once.
#[test]
fn a_subtotal_of_cells_keeps_what_is_left_of_large_numbers() {
    for (cells, op, wanted) in [
        (["=1E20", "=-1E20", "3"], 1, 1.),
        (["=1E20", "=-1E20", "3"], 9, 3.),
        (["=1E308", "=1E308", "=-1E308"], 9, 1e308),
        (["=1E308", "=1E308", "=1E308"], 1, 1e308),
        (["0", "=1.5E154", ""], 11, 5.625e307),
        (["0", "=1.5E154", ""], 10, 1.125e308),
        (["=1.5E154", "0", ""], 8, 7.5e153),
        // The mean of one number is that number.
        (["0.1", "0.1", "0.1"], 1, 0.1),
        (["1", "2", "6"], 1, 3.),
        (["1", "2", "6"], 10, 7.),
    ] {
        for formula in [
            format!("=SUBTOTAL({op},H1:H3)"),
            format!("=SUBTOTAL({},H1:H3)", op + 100),
            format!("=AGGREGATE({op},6,H1:H3)"),
        ] {
            let mut new = book("", "", &formula);
            for (cell, input) in ["H1", "H2", "H3"].into_iter().zip(cells) {
                put(&mut new, cell, input);
            }
            let again = EditSession::from_workbook(reopened(new.workbook()));
            for mut s in [new, again] {
                s.recalculate_with_date(None).unwrap();
                let CellValue::Number(got) = value(&s, "F1") else {
                    panic!("{formula} of {cells:?}: {:?}", value(&s, "F1"))
                };
                let room = if wanted == 0.1 { 0. } else { wanted * 1e-12 };
                assert!(
                    (got - wanted).abs() <= room,
                    "{formula} of {cells:?}: {got}, not {wanted}"
                );
                assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
            }
        }
    }
}

/// Only the values of a fallback that are used have to be known, and an error that is certain for
/// any values is one of those.
#[test]
fn a_value_of_a_fallback_that_is_not_used_can_stay_open() {
    let sum = "SUM(INDEX(v,B2))";
    for name in ["IFERROR", "IFNA"] {
        for (fallback, second) in [
            ("IF({TRUE;FALSE},#,77)", "77"),
            ("CHOOSE({1;2},#,77)", "77"),
            ("IFERROR(IF({TRUE;FALSE},#,NA()),77)", "77"),
            ("IF({TRUE;FALSE},#,1/0)", "#DIV/0!"),
            ("-IF({TRUE;FALSE},#,-77)", "77"),
            ("IF({TRUE;FALSE},#,70)+7", "77"),
            ("ABS(IF({TRUE;FALSE},#,-77))", "77"),
            ("VSTACK(#,77)", "77"),
            ("INDEX(VSTACK(#,77),0)", "77"),
            ("TRANSPOSE(HSTACK(#,77))", "77"),
            ("x,#,IF({TRUE;FALSE},x,77)", "77"),
            ("x,VSTACK(#,77),x", "77"),
            ("x,VSTACK(#,2),INDEX({5;77;5},INDEX(x,2))", "77"),
            ("g,LAMBDA(x,IF({TRUE;FALSE},x,77)),g(#)", "77"),
            // There is no third column for any values.
            ("SORT({1;2}+#,3)", "#VALUE!"),
            ("SORT({1;2}+#,1,5)", "#VALUE!"),
            // The order is that of the first column.
            ("INDEX(SORT(HSTACK({8;77},{1;2}+#)),0,1)", "77"),
        ] {
            let fallback = fallback.replace('#', sum);
            let formula = format!("={name}(B2:B3,LET(v,{OPEN},{fallback}))");
            let mut new = book("", "", &formula);
            put(&mut new, "B2", "1");
            put(&mut new, "B3", "=NA()");
            assert_eq!(filled(&new), format!("1|{second}"), "{formula}");
            let again = EditSession::from_workbook(reopened(new.workbook()));
            for mut s in [new, again] {
                for (cell, value, wanted) in [
                    ("B2", "5000", format!("5000|{second}")),
                    ("B3", "8", "5000|8".to_owned()),
                    ("B3", "=NA()", format!("5000|{second}")),
                    ("B2", "2", format!("2|{second}")),
                    ("B2", "5000", format!("5000|{second}")),
                ] {
                    put(&mut s, cell, value);
                    assert_eq!(filled(&s), wanted, "{formula}: {cell} is {value}");
                    assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                }
                let s = EditSession::from_workbook(reopened(s.workbook()));
                assert_eq!(filled(&s), format!("5000|{second}"), "{formula}");
            }
        }
        // A row that only the fallback has is used as well.
        let formula = format!("={name}(B2:B3,LET(v,{OPEN},VSTACK({sum},{sum},77)))");
        let mut s = book("", "", &formula);
        put(&mut s, "B2", "5000");
        assert_eq!(filled(&s), "5000|9|77", "{formula}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
    }
}

/// A value that is used and not known, or a setting that is not known, still makes no result.
#[test]
fn an_open_value_that_is_used_makes_no_result() {
    let sum = "SUM(INDEX(v,B2))";
    for name in ["IFERROR", "IFNA"] {
        for (fallback, second) in [
            ("IF({FALSE;TRUE},#,77)", "=NA()"),
            ("CHOOSE({2;1},#,77)", "=NA()"),
            ("IF({TRUE;FALSE}=(#>0),#,77)", "=NA()"),
            // One before it can be another error.
            ("IF({TRUE;TRUE},#,77)+NA()", "=NA()"),
            ("SORT({1;2}+#)", "=NA()"),
            ("VSTACK(77,#)", "=NA()"),
            ("SORT({1;2}+#,#)", "9"),
            ("SORT({1;2}+#,1,#)", "9"),
            ("TAKE({1;2;3},#)", "9"),
            ("VSTACK(5,6,#)", "9"),
            // An error among them would be left out.
            ("TOCOL({1,2}+#,2)", "9"),
        ] {
            let fallback = fallback.replace('#', sum);
            let formula = format!("={name}(B2:B3,LET(v,{OPEN},{fallback}))");
            let mut new = book("", "", &formula);
            put(&mut new, "B2", "1");
            put(&mut new, "B3", second);
            assert_eq!(new.recalc_report().unsupported_cells, 0, "{formula}");
            let again = EditSession::from_workbook(reopened(new.workbook()));
            for mut s in [new, again] {
                put(&mut s, "B2", "5000");
                assert_eq!(s.recalc_report().unsupported_cells, 1, "{formula}");
                put(&mut s, "B2", "1");
                assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
            }
        }
    }
}

/// A cell without a result leaves the ones beside it as they are.
#[test]
fn a_cell_without_a_result_counts_only_where_it_is_used() {
    for name in ["IFERROR", "IFNA"] {
        let formula = format!("={name}(B2:B3,C2:C3)");
        let mut s = book("5000", "", &formula);
        let open = format!("=LET(v,{OPEN},SUM(INDEX(v,A1)))");
        put(&mut s, "C2", &open);
        put(&mut s, "B3", "=NA()");
        assert_eq!(filled(&s), "3|90", "{formula}");
        assert_eq!(s.recalc_report().unsupported_cells, 1, "{formula}");
        put(&mut s, "B2", "=NA()");
        assert_eq!(s.recalc_report().unsupported_cells, 2, "{formula}");
        put(&mut s, "A1", "2");
        assert_eq!(filled(&s), "2|90", "{formula}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
    }
}

/// The number of a row or column after the data is known, so the place that is made of it is as well.
#[test]
fn a_place_made_of_a_number_far_down_gives_all_rows_or_one() {
    let mut formulas: Vec<String> = [
        "=#(B2:B3,LET(v,ROW(A:A),x,INDEX(v,B2),INDEX(C2:C4,x-5000)))",
        "=LET(v,ROW(A:A),x,INDEX(v,B2),#(B2:B3,INDEX(C2:C4,x-5000)))",
        "=#(B2:B3,LET(v,ROW(A:A),INDEX(C2:C4,INDEX(v,B2)-5000)))",
        "=#(B2:B3,LET(v,ROW(A:A),f,LAMBDA(x,INDEX(C2:C4,x-5000)),f(INDEX(v,B2))))",
        "=#(B2:B3,LET(v,ROW(A:A),f,LAMBDA(w,INDEX(C2:C4,INDEX(w,B2)-5000)),f(v)))",
    ]
    .map(str::to_owned)
    .into();
    for place in [
        "INDEX(ROW(A:A),B2)-5000",
        "INDEX(ROW(A:A),B2,1)-5000",
        "SUM(INDEX(ROW(A:A),B2))-5000",
        "INDEX(COLUMN(1:1),B2)-5000",
        "INDEX(COLUMN(1:1),1,B2)-5000",
        "INDEX(TRANSPOSE(ROW(A:A)),B2)-5000",
        "INDEX(TRANSPOSE(COLUMN(1:1)),B2,1)-5000",
        "INDEX(INDEX(ROW(A:A),0),B2)-5000",
        "INDEX(ROW(A11:A1048576),B2)-5010",
        "INDEX(COLUMN(K1:XFD1),B2)-5010",
    ] {
        formulas.push(format!("=#(B2:B3,INDEX(C2:C4,{place}))"));
    }
    for name in ["IFERROR", "IFNA"] {
        for formula in &formulas {
            let formula = formula.replace('#', name);
            let new = book("", "", &formula);
            assert_eq!(filled(&new), "3|9", "{formula}");
            let again = EditSession::from_workbook(reopened(new.workbook()));
            for mut s in [new, again] {
                for (value, wanted) in [
                    ("2", "2|9"),
                    ("5000", "5000|9|50"),
                    ("5002", "5002|9"),
                    ("5000", "5000|9|50"),
                    ("2", "2|9"),
                ] {
                    put(&mut s, "B2", value);
                    for again in ["", " again"] {
                        assert_eq!(filled(&s), wanted, "{formula} for {value}{again}");
                        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
                        s.recalculate_with_date(None).unwrap();
                    }
                    let mut next = EditSession::from_workbook(reopened(s.workbook()));
                    assert_eq!(filled(&next), wanted, "{formula} for {value}");
                    next.recalculate_in_place_with_date(None).unwrap();
                    assert_eq!(filled(&next), wanted, "{formula} for {value}");
                    assert_eq!(next.recalc_report().unsupported_cells, 0, "{formula}");
                }
            }
        }
    }
}

/// Some of the formulas from above that have no result with a number that is not known.
#[test]
fn a_number_far_down_decides_about_a_size_and_is_used() {
    let sum = "SUM(INDEX(v,B2))";
    for name in ["IFERROR", "IFNA"] {
        for (fallback, second, wanted) in [
            ("{1;2;3}+#", "9", "5000|9|5003"),
            ("INDEX(C2:C4,#-3)", "9", "5000|9"),
            ("IF(#>9,C2:C4,{1;2})", "9", "5000|9|50"),
            ("IF(INDEX(v,B2)=5000,C2:C4,0)+#", "9", "5000|9|5050"),
            ("x,INDEX(v,B2),IF(x=5000,C2:C4,0)+#", "9", "5000|9|5050"),
            (
                "g,LAMBDA(x,IF(x=5000,C2:C4,0)),g(INDEX(v,B2))+#",
                "9",
                "5000|9|5050",
            ),
            (
                "VSTACK(IF(INDEX(v,B2)=5000,C2:C4,0),#)",
                "9",
                "5000|9|50|5000",
            ),
            ("CHOOSE(1+(INDEX(v,B2)=5000),0,C2:C4)", "9", "5000|9|50"),
            ("TOCOL({1,2}+#,1)", "9", "5000|9"),
            ("TAKE({1;2;3},#)", "9", "5000|9|3"),
            ("SORT({2;1}+#)", "=NA()", "5000|5002"),
            ("VSTACK(77,#)", "=NA()", "5000|5000"),
            ("IF({FALSE;TRUE},#,77)", "=NA()", "5000|5000"),
        ] {
            let fallback = fallback.replace('#', sum);
            let formula = format!("={name}(B2:B3,LET(v,ROW(A:A),{fallback}))");
            let mut s = book("", "", &formula);
            put(&mut s, "B3", second);
            put(&mut s, "B2", "5000");
            assert_eq!(filled(&s), wanted, "{formula}");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
            let mut s = EditSession::from_workbook(reopened(s.workbook()));
            s.recalculate_with_date(None).unwrap();
            assert_eq!(filled(&s), wanted, "{formula} again");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
        }
        let formula = format!("={name}(LET(v,ROW(A:A),INDEX(v,B2:B3)),SUM(B4))");
        let mut s = book("", "", &formula);
        put(&mut s, "B3", "2");
        put(&mut s, "B2", "5000");
        assert_eq!(filled(&s), "5000|2", "{formula}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
    }
}

/// A zero takes the whole column or row of numbers, if there is room for it and no limit in the way.
#[test]
fn a_zero_for_the_numbers_of_all_rows_or_columns_takes_all_of_them() {
    let mut s = book("0", "", "=INDEX(ROW(A:A),A1)");
    assert_eq!(filled(&s), "#LIMIT!");
    put(&mut s, "A1", "5000");
    assert_eq!(filled(&s), "5000");
    assert_eq!(s.recalc_report().unsupported_cells, 0);

    let mut s = session(NUMBERS);
    put(&mut s, "A8", "5000");
    put(&mut s, "A9", "=INDEX(COLUMN(1:1),A8)");
    for (value, first, last) in [
        ("0", "1", "16384"),
        ("5002", "5002", ""),
        ("0", "1", "16384"),
    ] {
        put(&mut s, "A8", value);
        assert_eq!(shown(&s, "A9"), first, "{value}");
        assert_eq!(shown(&s, "XFD9"), last, "{value}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{value}");
    }
}

/// An array of an older Excel has #N/A where no part has a value.
#[test]
fn a_fixed_array_gets_the_rows_of_a_longer_fallback() {
    for name in ["IFERROR", "IFNA"] {
        let formula = format!("{name}(B2:B3,INDEX(C2:C4,A1))");
        let mut wb = session(NUMBERS).workbook().clone();
        let cell = Cell {
            formula: Some(formula.as_str().into()),
            array_range: Some(at("F1:F3")),
            ..Cell::default()
        };
        wb.sheets[0].set_cell(0, 5, cell);
        let mut s = EditSession::from_workbook(wb);
        let steps = [("0", "3|9|50"), ("2", "3|9|#N/A"), ("0", "3|9|50")];
        follow_and_repeat(&mut s, &formula, &steps);
        let mut s = EditSession::from_workbook(reopened(s.workbook()));
        assert!(!is_marked(&s, "F1"), "{formula}");
        follow_and_repeat(&mut s, &formula, &steps);
    }
}

/// A number that `LET` works out is no zero of the formula itself, also in a file.
#[test]
fn a_fallback_behind_names_gives_its_cells_back() {
    for (name, divided) in [("IFERROR", "3|9|5"), ("IFNA", "#DIV/0!")] {
        for formula in [
            format!("=LET(i,A2+0,{name}(A1,INDEX(B2:B4,i)))"),
            format!("=LET(i,A2,{name}(A1,INDEX(B2:B4,i)))"),
            format!("=LET(r,B2:B4,i,A2+0,{name}(A1,INDEX(r,i)))"),
            format!("=LET(x,INDEX(B2:B4,A2),{name}(A1,x))"),
            format!("=LET(x,INDEX(B2:B4,A2+0)*1,{name}(A1,x))"),
        ] {
            let steps = [
                ("7", "7"),
                ("=NA()", "3|9|5"),
                ("=1/0", divided),
                ("=NA()", "3|9|5"),
                ("7", "7"),
            ];
            for first in ["=NA()", "7"] {
                let mut s = book(first, "0", &formula);
                let mut again = EditSession::from_workbook(reopened(s.workbook()));
                assert_eq!(filled(&again), filled(&s), "{formula} for {first}");
                follow_and_repeat(&mut s, &formula, &steps);
                follow_and_repeat(&mut again, &formula, &steps);
                put(&mut again, "A1", "=NA()");
                put(&mut again, "A2", "3");
                assert_eq!(filled(&again), "5", "{formula}");
            }
        }
    }
}

#[test]
fn a_pasted_formula_fills_its_cells_too() {
    for formula in [
        "=INDEX($B$2:$B$4,$A$1)",
        "=LET(i,$A$1+0,IFERROR(1/$A$1*0+9,INDEX($B$2:$B$4,i)))",
    ] {
        let mut s = book("2", "", formula);
        let clip = copy(&s, "F1");
        paste(&mut s, "J1", &clip);
        assert!(is_marked(&s, "J1"), "{formula}");
        for (value, wanted) in [
            ("0", ["3", "9", "5"]),
            ("2", ["9", "", ""]),
            ("0", ["3", "9", "5"]),
        ] {
            put(&mut s, "A1", value);
            assert_eq!(column(&s, "J", 1..=3), wanted, "{formula} for {value}");
        }
    }
}

#[test]
fn replacing_a_part_of_the_formula_decides_again() {
    let options = FindOptions {
        match_case: false,
        whole_cell: false,
        formulas: true,
        exact: false,
    };
    let mut s = book("0", "", "=INDEX(B2:B4,2)");
    assert!(!is_marked(&s, "F1"));
    let all = ReplaceIn::Sheet(0);
    s.replace("B4,2)", "B4,A1)", options, all).unwrap();
    assert_eq!(filled(&s), "3|9|5");
    follow(&mut s, "replaced", &[("2", "9"), ("0", "3|9|5")]);
    let all = ReplaceIn::Sheet(0);
    s.replace("B4,A1)", "B4,2)", options, all).unwrap();
    assert_eq!(filled(&s), "9");
    assert!(!is_marked(&s, "F1"));
}

/// An OpenDocument file from here does not say which cells belong to a formula. What was in them
/// may be typed, so it stays, and the message before the save says so.
#[test]
fn an_open_document_keeps_the_results_as_values_and_that_is_said_before() {
    let plain = book("0", "", "=SUM(B2:B4)");
    assert!(!ods_gaps(plain.workbook()).filled_cells);
    let scalar = book("2", "", "=INDEX(B2:B4,A1)");
    assert!(ods_gaps(scalar.workbook()).filled_cells);
    let s = book("0", "", "=INDEX(B2:B4,A1)");
    assert!(ods_gaps(s.workbook()).filled_cells);

    let bytes = write_ods(s.workbook()).unwrap();
    let wb = parse_bytes(&bytes, Some("again.ods"), &SecurityLimits::default()).unwrap();
    let mut again = EditSession::from_workbook(wb);
    assert!(!is_marked(&again, "F1"));
    put(&mut again, "A1", "2");
    assert_eq!(column(&again, "F", 1..=3), ["9", "9", "5"]);
}

#[test]
fn a_cell_in_the_way_is_kept_and_undo_brings_each_state_back() {
    for formula in ["=INDEX(B2:B4,A1)", "=IFERROR(1/A1,INDEX(B2:B4,A1))"] {
        let mut s = session(NUMBERS);
        put(&mut s, "A1", "1");
        put(&mut s, "F2", "keep");
        put(&mut s, "F1", formula);
        let one = filled(&s);
        assert!(!one.contains("SPILL"), "{formula}: {one}");
        put(&mut s, "A1", "0");
        assert_eq!(filled(&s), "#SPILL!|keep", "{formula}");
        put(&mut s, "F2", "");
        assert_eq!(filled(&s), "3|9|5", "{formula}");
        put(&mut s, "A1", "1");
        let last = filled(&s);
        assert!(!last.contains('|'), "{formula}: {last}");

        let states = [one.as_str(), "#SPILL!|keep", "3|9|5", last.as_str()];
        for state in states.iter().rev().skip(1) {
            assert!(s.undo());
            assert_eq!(filled(&s), *state, "{formula} undone");
        }
        for state in &states[1..] {
            assert!(s.redo());
            assert_eq!(filled(&s), *state, "{formula} redone");
        }
    }
}

#[test]
fn a_file_keeps_the_formula_in_every_state() {
    for formula in [
        "=INDEX(B2:B4,A1)",
        "=LET(r,B2:B4,INDEX(r,A1))",
        "=IFERROR(INDEX(B2:B4,A1),\"none\")",
    ] {
        for (value, blocker) in [("2", ""), ("0", ""), ("2", "keep"), ("0", "keep")] {
            let mut s = book(value, "", formula);
            if !blocker.is_empty() {
                put(&mut s, "F3", blocker);
            }
            let mut again = EditSession::from_workbook(reopened(s.workbook()));
            let what = format!("{formula} with {value} and {blocker:?}");
            assert!(is_marked(&again, "F1"), "{what}");
            assert_eq!(shown(&again, "F3"), shown(&s, "F3"), "{what}");
            if !blocker.is_empty() {
                put(&mut again, "F3", "");
            }
            follow(
                &mut again,
                &what,
                &[("2", "9"), ("0", "3|9|5"), ("3", "5"), ("0", "3|9|5")],
            );
        }
    }
}

/// A formula of a file that does not say that it fills other cells is the one of an older Excel.
#[test]
fn a_formula_of_an_older_file_stays_in_its_cell() {
    for formula in ["INDEX(B2:B4,A1)", "IFERROR(A1,INDEX(B2:B4,A2))"] {
        let mut wb = session(NUMBERS).workbook().clone();
        let cell = Cell {
            value: CellValue::Number(9.),
            formula: Some(formula.into()),
            ..Cell::default()
        };
        wb.sheets[0].set_cell(0, 5, cell);
        let mut s = EditSession::from_workbook(wb);
        for value in ["2", "0", "2"] {
            put(&mut s, "A1", value);
            assert_eq!(column(&s, "F", 2..=4), ["", "", ""], "{formula}");
            assert!(!is_marked(&s, "F1"), "{formula}");
        }
        assert!(!has_metadata(&s), "{formula}");
    }
}

/// How many rows or columns an `INDEX` means is one number, whatever is in its cells.
#[test]
fn the_size_of_an_index_follows_its_place() {
    for (formula, steps) in [
        (
            "=ROWS(INDEX(B2:B4,A1))",
            [("1", "1"), ("0", "3"), ("3", "1"), ("4", "#REF!")],
        ),
        (
            "=COLUMNS(INDEX(B2:D4,2,A1))",
            [("1", "1"), ("0", "3"), ("2", "1"), ("4", "#REF!")],
        ),
        (
            "=ROWS(INDEX(B2:D4,A1,1))+COLUMNS(INDEX(B2:D4,A1,1))",
            [("2", "2"), ("0", "4"), ("-1", "#VALUE!"), ("1", "2")],
        ),
    ] {
        let mut s = book("1", "", formula);
        put(&mut s, "B2", "=NA()");
        for (value, wanted) in steps {
            put(&mut s, "A1", value);
            assert_eq!(filled(&s), wanted, "{formula} for {value}");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
        }
        assert!(!is_marked(&s, "F1"), "{formula}");
    }
}

/// A formula in the cells of such an `INDEX` can read how many there are, as the number does not
/// depend on it. What says which row it is does come first.
#[test]
fn a_cell_of_an_index_can_read_its_size() {
    for (formula, steps) in [
        ("=ROWS(INDEX(B2:B4,A1))", [("1", "1"), ("0", "3")]),
        ("=ROWS(INDEX(B2:B4,A1+0))", [("1", "1"), ("0", "3")]),
        ("=COLUMNS(INDEX(B2:D4,1,A1))", [("1", "1"), ("0", "3")]),
        ("=COLUMNS(INDEX(B2:D4,A1,0))", [("1", "3"), ("0", "3")]),
        (
            "=ROWS(INDEX(INDEX(B2:D4,0,2),A1))",
            [("1", "1"), ("0", "3")],
        ),
        ("=ROWS(INDEX(B2:B4,{1;2}))+A1*0", [("1", "2"), ("0", "2")]),
        // The formula can be in one of them as well.
        ("=ROWS(INDEX(E1:F3,A1,1))", [("1", "1"), ("0", "3")]),
    ] {
        let mut s = book("1", "", formula);
        put(&mut s, "B2", "=F1");
        put(&mut s, "C3", "=F1*2");
        for (value, wanted) in steps.into_iter().chain(steps) {
            put(&mut s, "A1", value);
            let double = (wanted.parse::<u32>().unwrap() * 2).to_string();
            let found = ["F1", "B2", "C3"].map(|cell| shown(&s, cell));
            assert_eq!(found, [wanted, wanted, &double], "{formula} for {value}");
            let report = s.recalc_report();
            assert_eq!(report.circular_cells, 0, "{formula} for {value}");
            assert_eq!(report.unsupported_cells, 0, "{formula} for {value}");
        }
    }
    // The place is worked out before, also through other cells.
    let mut s = book("1", "", "=ROWS(INDEX(B2:B4,Z9))");
    put(&mut s, "B2", "=F1");
    put(&mut s, "Z9", "=Y9-1");
    put(&mut s, "Y9", "=A1");
    assert_eq!(["F1", "B2"].map(|cell| shown(&s, cell)), ["3", "3"]);
    put(&mut s, "A1", "3");
    assert_eq!(["F1", "B2"].map(|cell| shown(&s, cell)), ["1", "1"]);
    assert_eq!(s.recalc_report().circular_cells, 0);
}

/// An `INDEX` can take one value out of the list that another one gives. If that is an error it has
/// no rows, and in the list itself it counts like any value.
#[test]
fn an_error_out_of_a_list_has_no_size() {
    for name in ["ROWS", "COLUMNS"] {
        for (list, place, wanted) in [
            ("1/{0;1}", "{1;2}", "#DIV/0!"),
            ("1/{0,1}", "{1,2}", "#DIV/0!"),
            ("1/{1;0}", "{1;2}", "1"),
            ("1/{1;0}", "{2;1}", "#DIV/0!"),
            ("B2:B4", "{1;2}", "#DIV/0!"),
            ("B2:B4", "{2;1}", "1"),
            ("B2:D2", "{1,2}", "#DIV/0!"),
            ("B2:D4", "{1;2},1", "#DIV/0!"),
        ] {
            let list = format!("INDEX({list},{place})");
            let formula = format!("={name}(INDEX({list},1))");
            let mut s = book("0", "", &formula);
            put(&mut s, "B2", "=1/A1");
            assert_eq!(filled(&s), wanted, "{formula}");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
            // The cell is worked out before the formula counts.
            if list.contains("B2") {
                put(&mut s, "A1", "1");
                assert_eq!(filled(&s), "1", "{formula}");
                put(&mut s, "A1", "0");
                assert_eq!(filled(&s), wanted, "{formula}");
            }
            // All of the list has its size, also with an error in it.
            let is_row = place == "{1,2}";
            let long = if is_row == (name == "COLUMNS") {
                "2"
            } else {
                "1"
            };
            for formula in [
                format!("={name}({list})"),
                format!("={name}(INDEX({list},0))"),
            ] {
                put(&mut s, "F1", &formula);
                assert_eq!(filled(&s), long, "{formula}");
            }
        }
    }
    // Without a list there is only a place, and nobody reads the value there.
    let mut s = book("0", "", "=ROWS(INDEX(INDEX(B2:D4,1,0),1))");
    put(&mut s, "B2", "=1/A1");
    assert_eq!(filled(&s), "1");
}

/// What keeps all of a list, or several values of it, has the same size whatever they are. So a
/// formula in the cells of the list can read it.
#[test]
fn a_cell_of_a_list_can_read_the_size_of_all_of_it() {
    for (name, whole, one) in [
        ("ROWS", "INDEX(#,0)", "INDEX(#,1)"),
        ("ROWS", "INDEX(#,0,0)", "INDEX(#,1,1)"),
        ("ROWS", "INDEX(#,0,A1)", "INDEX(#,A1,A1)"),
        ("ROWS", "INDEX(INDEX(#,0),0)", "INDEX(INDEX(#,0),1)"),
        ("COLUMNS", "INDEX(#,0)", "INDEX(#,1)"),
        ("COLUMNS", "INDEX(#,0,0)", "INDEX(#,1,1)"),
        ("COLUMNS", "INDEX(#,A1,0)", "INDEX(#,A1,A1)"),
        ("COLUMNS", "INDEX(INDEX(#,0),0)", "INDEX(INDEX(#,0),1)"),
        (
            "COLUMNS",
            "INDEX(INDEX(B2:D4,{1;2},{1,2}),A1)",
            "INDEX(#,A1)",
        ),
        // Another list takes as many values as it has itself.
        ("ROWS", "INDEX(#,{2;1})", "INDEX(#,1)"),
        ("ROWS", "INDEX(#,{2;1},1)", "INDEX(#,1,{1})"),
        (
            "ROWS",
            "INDEX(INDEX(#,{2;1}),{2;1})",
            "INDEX(INDEX(#,{2;1}),2)",
        ),
        ("COLUMNS", "INDEX(#,{2,1})", "INDEX(#,1)"),
        ("COLUMNS", "INDEX(#,1,{2,1})", "INDEX(#,{1},1)"),
        (
            "COLUMNS",
            "INDEX(INDEX(#,{2,1}),{2,1})",
            "INDEX(INDEX(#,{2,1}),2)",
        ),
        (
            "COLUMNS",
            "INDEX(INDEX(INDEX(B2:D4,{1;2},{1,2}),A1,0),{2,1})",
            "INDEX(#,A1)",
        ),
    ] {
        let list = match name {
            "ROWS" => "INDEX(B2:B4,{1;2})",
            _ => "INDEX(B2:D2,{1,2})",
        };
        let whole = format!("={name}({})", whole.replace('#', list));
        let one = format!("={name}({})", one.replace('#', list));
        let mut s = book("1", "", &whole);
        assert_eq!(shown(&s, "F1"), "2", "{whole}");
        for _ in 0..2 {
            put(&mut s, "B2", "=F1");
            assert_eq!(s.recalc_report().circular_cells, 0, "{whole}");
            assert_eq!(["F1", "B2"].map(|cell| shown(&s, cell)), ["2", "2"]);
            // An error is one of the values, and no error of the list.
            put(&mut s, "B2", "=1/0");
            assert_eq!(shown(&s, "F1"), "2", "{whole}");
            // A single value is read.
            put(&mut s, "F1", &one);
            assert_eq!(shown(&s, "F1"), "#DIV/0!", "{one}");
            put(&mut s, "B2", "7");
            assert_eq!(shown(&s, "F1"), "1", "{one}");
            put(&mut s, "B2", "=F1");
            assert!(s.recalc_report().circular_cells > 0, "{one}");
            put(&mut s, "F1", &whole);
            assert_eq!(s.recalc_report().circular_cells, 0, "{whole}");
            assert_eq!(["F1", "B2"].map(|cell| shown(&s, cell)), ["2", "2"]);
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{whole}");
        }
    }
}

/// A zero in a list of its own is a zero as well, however it is written.
#[test]
fn a_list_with_only_a_zero_takes_all_of_another_list() {
    for zero in ["{0}", "{0.5}", "{FALSE}", "{\"0\"}"] {
        for (told, is_circular) in [(zero, false), (&*format!("{zero},1"), false), ("{1}", true)] {
            let formula = format!("=ROWS(INDEX(INDEX(B2:B4,{{1;2}}),{told}))");
            let mut s = book("", "", &formula);
            put(&mut s, "B2", "=F1");
            let report = s.recalc_report();
            assert_eq!(report.circular_cells > 0, is_circular, "{formula}");
            if !is_circular {
                assert_eq!(["F1", "B2"].map(|cell| shown(&s, cell)), ["2", "2"]);
                assert_eq!(report.unsupported_cells, 0, "{formula}");
            }
        }
    }
}

/// A list cannot take several values from one that is an error, so that one is read first.
#[test]
fn a_list_out_of_one_value_can_still_be_its_error() {
    for (name, from, list) in [
        ("ROWS", "INDEX(B2:B4,{1;2})", "{1;1}"),
        ("COLUMNS", "INDEX(B2:D2,{1,2})", "{1,1}"),
    ] {
        let formula = format!("={name}(INDEX(INDEX({from},1),{list}))");
        let mut s = book("0", "", &formula);
        put(&mut s, "B2", "=1/A1");
        for (value, wanted) in [("0", "#DIV/0!"), ("1", "2"), ("0", "#DIV/0!")] {
            put(&mut s, "A1", value);
            assert_eq!(shown(&s, "F1"), wanted, "{formula} for {value}");
            assert_eq!(s.recalc_report().circular_cells, 0, "{formula}");
        }
        put(&mut s, "B2", "=F1");
        assert!(s.recalc_report().circular_cells > 0, "{formula}");
    }
}

/// Where the size does depend on these cells, or a value in them is read, the formulas still wait
/// for each other.
#[test]
fn an_index_that_needs_its_own_size_is_circular() {
    for formula in [
        // The place is in the cells.
        "=ROWS(INDEX(B2:B4,B2))",
        "=ROWS(INDEX(B2:B4,F1))",
        "=ROWS(INDEX(INDEX(B2:D4,B2,0),1))",
        // The values are read.
        "=SUM(INDEX(B2:B4,A1))",
        "=ROWS(INDEX(INDEX(B2:B4,{1;2}),1))",
        "=ROWS(INDEX(INDEX(INDEX(B2:B4,{1;2}),0),1))",
        "=ROWS(INDEX(B2:B4,A1))+INDEX(B2:B4,A1)",
        "=ROWS(INDEX(FILTER(B2:B4,B2:B4>0),0))",
        // A list as long as the number in a cell.
        "=ROWS(INDEX(SEQUENCE(B2),0))",
    ] {
        let mut s = book("1", "", formula);
        assert_eq!(s.recalc_report().circular_cells > 0, formula.contains("F1"));
        put(&mut s, "B2", "=F1");
        assert!(s.recalc_report().circular_cells > 0, "{formula}");
        put(&mut s, "B2", "1");
        let is_own = formula.contains("F1");
        assert_eq!(s.recalc_report().circular_cells > 0, is_own, "{formula}");
    }
    // A cell with the size of a list changes the number.
    let mut s = book("1", "2", "=ROWS(INDEX(SEQUENCE(Z9),0))");
    put(&mut s, "Z9", "=A2+1");
    assert_eq!(shown(&s, "F1"), "3");
    put(&mut s, "A2", "4");
    assert_eq!(shown(&s, "F1"), "5");
}

/// One value of a fallback can be certain although something else in it is not known, and it is open
/// where it is made of that.
#[test]
fn one_value_of_a_fallback_is_known_if_its_own_parts_are() {
    for name in ["IFERROR", "IFNA"] {
        for (fallback, second) in [
            ("x,VSTACK(#,2),INDEX(x,2)", Some("2")),
            ("x,VSTACK(#,2),ABS(INDEX(x,2)-9)", Some("7")),
            ("x,VSTACK(#,2),IF(INDEX(x,2)=2,77,#)", Some("77")),
            ("x,VSTACK(#,2),INDEX(x,1)", None),
            ("x,VSTACK(#,2),INDEX(x,2)+INDEX(x,1)", None),
            ("x,VSTACK(#,2),SUM(x)", None),
        ] {
            let fallback = fallback.replace('#', "SUM(INDEX(v,B2))");
            // Here each number is that of its row too, but one far down is not known.
            let numbers = "MOD(ROW(A:A),999999)";
            let formula = format!("={name}(B2:B3,LET(v,{numbers},{fallback}))");
            let mut s = book("", "", &formula);
            put(&mut s, "B2", "5000");
            assert_eq!(filled(&s), "5000|9", "{formula}");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
            put(&mut s, "B3", "=NA()");
            // Without a result it fills no other cell.
            let wanted = second.map_or("#UNKNOWN!".to_owned(), |it| format!("5000|{it}"));
            assert_eq!(filled(&s), wanted, "{formula}");
            let count = usize::from(second.is_none());
            assert_eq!(s.recalc_report().unsupported_cells, count, "{formula}");
        }
    }
}

#[test]
fn formulas_that_always_have_one_value_get_no_mark() {
    for (formula, wanted) in [
        ("=INDEX(B2:B4,2)", "9"),
        ("=INDEX(B2:C4,2,2)", "90"),
        ("=INDEX(B2:B4,MATCH(9,B2:B4,0))", "9"),
        ("=INDEX(B2:B2,A1)", "3"),
        ("=SUM(INDEX(B2:B4,A1))", "3"),
        ("=ROWS(INDEX(B2:B4,A1))", "1"),
        ("=SINGLE(INDEX(B2:B4,A1))", "3"),
        ("=IFERROR(7,INDEX(B2:B4,A1))", "7"),
        // Whole columns stay the one value that they were.
        ("=INDEX(C:C,A1+1)", "30"),
    ] {
        let s = book("1", "", formula);
        assert_eq!(filled(&s), wanted, "{formula}");
        assert!(!is_marked(&s, "F1"), "{formula}");
        assert!(!has_metadata(&s), "{formula}");
    }
}

/// A whole column beside it is still the one cell in the row of the formula.
#[test]
fn a_whole_column_beside_it_stays_one_value() {
    let mut s = session(NUMBERS);
    put(&mut s, "A1", "2");
    put(&mut s, "F2", "=C:C+INDEX(B2:B4,A1)");
    assert_eq!(column(&s, "F", 1..=4), ["", "39", "", ""]);
    assert!(!is_marked(&s, "F2"));
}

/// An array of an older Excel has a fixed size.
#[test]
fn a_fixed_array_keeps_its_size() {
    let mut wb = session(NUMBERS).workbook().clone();
    let cell = Cell {
        formula: Some("INDEX(B2:B4,A1)".into()),
        array_range: Some(at("F1:F2")),
        ..Cell::default()
    };
    wb.sheets[0].set_cell(0, 5, cell);
    let mut s = EditSession::from_workbook(wb);
    for value in ["2", "0", "2"] {
        put(&mut s, "A1", value);
        assert_eq!(shown(&s, "F3"), "", "{value}");
        let cell = s.workbook().sheets[0].get_cell(0, 5).unwrap();
        assert_eq!(cell.array_range, Some(at("F1:F2")), "{value}");
        assert!(cell.spill.is_none(), "{value}");
    }
}

/// A clock that goes back in time once.
struct BrokenClock {
    breaks: usize,
    asked: AtomicUsize,
}

impl CalcClock for BrokenClock {
    fn monotonic_ms(&self) -> Result<f64, ClockError> {
        let asked = self.asked.fetch_add(1, Ordering::SeqCst);
        Ok(if asked == self.breaks { 1. } else { 2. })
    }

    fn local_date(&self) -> Result<CivilDate, ClockError> {
        Err(ClockError::Unavailable)
    }
}

/// F1 gets another size, which takes two passes, and the first one gives the older array formula
/// in D1:D2 new values and a cell for D2. Wherever the clock breaks, the workbook is
/// as it was. Without the steps for both passes there is no part of a result, and no more cells than
/// there may be.
#[test]
fn a_pass_that_does_not_end_leaves_nothing_of_the_one_before_it() {
    for (old_number, number) in [("0", "2"), ("2", "0")] {
        let cells = [("A1", old_number), ("B2", "3"), ("B3", "9"), ("B4", "5")];
        let mut s = session(&cells);
        put(&mut s, "F1", "=INDEX(B2:B4,A1)");
        let mut wb = s.workbook().clone();
        let array = Cell {
            value: CellValue::Number(7.),
            formula: Some("1+1".into()),
            array_range: Some(at("D1:D2")),
            ..Cell::default()
        };
        wb.sheets[0].set_cell(0, 3, array);
        wb.sheets[0].get_cell_mut(0, 0).unwrap().value = CellValue::Number(number.parse().unwrap());
        let limits = SecurityLimits {
            max_materialized_cells: 9,
            ..Default::default()
        };
        let file = write_xlsx(&wb).unwrap();
        let before = parse_bytes(&file, Some("a.xlsx"), &limits).unwrap();
        let look = |wb: &Workbook| {
            let sheet = &wb.sheets[0];
            let s = EditSession::from_workbook(wb.clone());
            let columns = [column(&s, "D", 1..=3), column(&s, "F", 1..=4)];
            let size = (sheet.cells.len(), sheet.max_row, sheet.max_col);
            (columns, sheet.get_cell(1, 3).is_some(), size)
        };
        let old = look(&before);
        assert_eq!(old.0[0], ["7", "", ""]);
        assert!(!old.1);
        let calculate = |breaks: usize| {
            let mut wb = before.clone();
            let clock = BrokenClock {
                breaks,
                asked: AtomicUsize::new(0),
            };
            let result = recalculate_workbook_with_clock(&mut wb, &EvalLimits::default(), &clock);
            (wb, result.is_ok(), clock.asked.into_inner())
        };
        let (done, is_done, asked) = calculate(usize::MAX);
        assert!(is_done);
        let new = look(&done);
        assert_eq!(new.0[0], ["2", "2", ""]);
        let mut broken = 0;
        for breaks in 1..asked {
            let (mut wb, is_ok, _) = calculate(breaks);
            if is_ok {
                continue;
            }
            broken += 1;
            assert_eq!(look(&wb), old, "{number}: {breaks}");
            recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
            assert_eq!(look(&wb), new, "{number}: {breaks}");
        }
        assert!(broken > 0, "{number}");

        let with_steps = |max_steps: usize| {
            let mut wb = before.clone();
            let limits = EvalLimits {
                max_steps,
                ..Default::default()
            };
            let report = recalculate_workbook(&mut wb, &limits).unwrap();
            (wb, report)
        };
        let steps = with_steps(100_000).1.steps_used;
        assert_eq!(look(&with_steps(steps).0), new);
        for most in 1..steps {
            let (mut wb, report) = with_steps(most);
            assert!(report.timed_out, "{number}: {most} of {steps}");
            let (found, _, size) = look(&wb);
            assert!(size.0 <= 9, "{number}: {most}");
            // All of one result or all of the other.
            let is_whole = found[1] == old.0[1] || found[1] == new.0[1];
            assert!(is_whole, "{number}: {most}: {found:?}");
            recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
            assert_eq!(look(&wb).0, new.0, "{number}: {most}");
        }
    }
}

/// The workbook of a file that may have this many cells.
fn with_most(file: &[u8], most: usize) -> Workbook {
    let limits = SecurityLimits {
        max_materialized_cells: most,
        ..Default::default()
    };
    parse_bytes(file, Some("a.xlsx"), &limits).unwrap()
}

/// D1 gets three values for a zero in A1, and comes before F1, which reads it. F1 stays as it is, so
/// it still needs its three cells. If there is no room for both, all results stay as they were, with
/// steps enough for new ones.
#[test]
fn a_result_that_gets_larger_does_not_take_the_cells_of_another_one() {
    let s = session(&[
        ("A1", "1"),
        ("B2", "3"),
        ("B3", "9"),
        ("B4", "5"),
        ("D1", "=INDEX(B2:B4,A1)"),
        ("F1", "=SEQUENCE(3,1,D1)"),
    ]);
    let file = saved(&s);
    let (one, all) = (["3", "", ""], ["3", "9", "5"]);
    let same = ["3", "4", "5", ""];
    let look = |s: &EditSession, wanted: [&str; 3], what: &str| {
        assert_eq!(column(s, "D", 1..=3), wanted, "{what}");
        assert_eq!(column(s, "F", 1..=4), same, "{what}");
        let count = if wanted == all { 10 } else { 8 };
        assert_eq!(s.workbook().sheets[0].cells.len(), count, "{what}");
        let text = Package::read_all(&saved(s)).text(SALES).to_owned();
        assert!(text.contains("ref=\"F1:F3\""), "{what}: {text}");
    };
    // Whether the results are those of the file or were worked out here.
    for is_own in [false, true] {
        for most in [8, 9, 10] {
            let what = format!("{is_own}, {most}");
            let mut s = EditSession::from_workbook(with_most(&file, most));
            if is_own {
                put(&mut s, "A1", "2");
                assert_eq!(column(&s, "F", 1..=4), ["9", "10", "11", ""], "{what}");
                put(&mut s, "A1", "1");
            }
            look(&s, one, &what);
            put(&mut s, "A1", "0");
            let has_room = most == 10;
            let wanted = if has_room { all } else { one };
            look(&s, wanted, &what);
            assert_eq!(s.recalc_report().incomplete(), !has_room, "{what}");
            assert!(s.recalc_report().blocked_coords.is_empty(), "{what}");

            let file = saved(&s);
            let mut wb = with_most(&file, most);
            for _ in 0..2 {
                let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
                assert_eq!(report.incomplete(), !has_room, "{what}");
                look(&EditSession::from_workbook(wb.clone()), wanted, &what);
            }
            // With more room the results are there.
            let mut wb = with_most(&file, 10);
            let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
            assert!(!report.incomplete(), "{what}");
            look(&EditSession::from_workbook(wb), all, &what);

            put(&mut s, "A1", "1");
            look(&s, one, &what);
            assert!(!s.recalc_report().incomplete(), "{what}");
        }
    }
}

/// A result that is too large by itself says so, and so does one with something in its way. The
/// others are worked out all the same.
#[test]
fn a_result_without_room_or_with_a_cell_in_its_way_still_says_so() {
    let numbers = [("A1", "0"), ("B2", "3"), ("B3", "9"), ("B4", "5")];
    // It never had more than its own cell.
    let mut s = EditSession::from_workbook(with_most(&saved(&session(&numbers)), 6));
    put(&mut s, "D1", "=INDEX(B2:B4,A1)");
    assert_eq!(column(&s, "D", 1..=3), ["#LIMIT!", "", ""]);
    assert!(!s.recalc_report().timed_out);

    // It had two, and wants a third one.
    let s = session(&[("A1", "2"), ("F1", "=SEQUENCE(A1)")]);
    let mut s = EditSession::from_workbook(with_most(&saved(&s), 3));
    put(&mut s, "A1", "1");
    put(&mut s, "A1", "2");
    assert_eq!(column(&s, "F", 1..=3), ["1", "2", ""]);
    put(&mut s, "A1", "3");
    assert_eq!(column(&s, "F", 1..=3), ["#LIMIT!", "", ""]);
    assert!(!s.recalc_report().timed_out);

    let mut s = session(&numbers);
    put(&mut s, "A1", "1");
    put(&mut s, "D1", "=INDEX(B2:B4,A1)");
    put(&mut s, "F1", "=SEQUENCE(3,1,D1)");
    let mut s = EditSession::from_workbook(with_most(&saved(&s), 9));
    put(&mut s, "F3", "7");
    put(&mut s, "A1", "0");
    assert_eq!(column(&s, "D", 1..=3), ["3", "9", "5"]);
    assert_eq!(column(&s, "F", 1..=3), ["#SPILL!", "", "7"]);
    assert!(!s.recalc_report().timed_out);
    assert!(s.recalc_report().blocked_coords.contains(&(0, 0, 5)));
}

/// It has all values for a zero, also out of whole columns, which fill nothing on their own.
#[test]
fn a_fixed_array_gets_all_values_for_a_zero() {
    for (formula, one, all) in [
        ("INDEX(B:B,A1)", "9|9|9", "3|9|5"),
        ("INDEX(B:B,A1)*2", "18|18|18", "6|18|10"),
        ("INDEX(B1:B3,A1)", "9|9|9", "3|9|5"),
        ("IF(INDEX(B1:B3,A1)>4,1,2)", "1|1|1", "2|1|1"),
    ] {
        let mut wb = session(&[("A1", "2"), ("B1", "3"), ("B2", "9"), ("B3", "5")])
            .workbook()
            .clone();
        let cell = Cell {
            formula: Some(formula.into()),
            array_range: Some(at("F1:F3")),
            ..Cell::default()
        };
        wb.sheets[0].set_cell(0, 5, cell);
        let mut s = EditSession::from_workbook(wb);
        for _ in 0..2 {
            let steps = [("2", one), ("0", all), ("2", one), ("0", all)];
            follow_and_repeat(&mut s, formula, &steps);
            let cell = s.workbook().sheets[0].get_cell(0, 5).unwrap();
            assert_eq!(cell.array_range, Some(at("F1:F3")), "{formula}");
            assert!(cell.spill.is_none(), "{formula}");
            s = EditSession::from_workbook(reopened(s.workbook()));
        }
    }
}

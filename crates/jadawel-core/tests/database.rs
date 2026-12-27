// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    model::{CellError, CellValue},
    EditSession,
};
mod cells;
use cells::*;

// Orchard records and duplicate height criteria from
// https://support.microsoft.com/en-us/excel/functions/dsum-function
#[test]
fn orchard_round_trip() {
    let mut s = session(&[
        ("A1", "Tree"),
        ("B1", "Height"),
        ("C1", "Height"),
        ("A2", "=\"=Apple\""),
        ("B2", ">10"),
        ("C2", "<16"),
        ("A3", "Pear"),
        ("A5", "Tree"),
        ("B5", "Height"),
        ("C5", "Profit"),
        ("A6", "Apple"),
        ("B6", "18"),
        ("C6", "105"),
        ("A7", "Pear"),
        ("B7", "12"),
        ("C7", "96"),
        ("A8", "Cherry"),
        ("B8", "13"),
        ("C8", "105"),
        ("A9", "Apple"),
        ("B9", "14"),
        ("C9", "75"),
        ("A10", "Pear"),
        ("B10", "9"),
        ("C10", "77"),
        ("A11", "Apple"),
        ("B11", "8"),
        ("C11", "76"),
    ]);
    // The matching profits are 96, 75 and 77. The first criteria row alone selects 75.
    let cases = [
        ("DAVERAGE", 248. / 3.),
        ("DCOUNT", 3.),
        ("DCOUNTA", 3.),
        ("DGET", 75.),
        ("DMAX", 96.),
        ("DMIN", 75.),
        ("DPRODUCT", 554400.),
        ("DSTDEV", (403_f64 / 3.).sqrt()),
        ("DSTDEVP", (806_f64 / 9.).sqrt()),
        ("DSUM", 248.),
        ("DVAR", 403. / 3.),
        ("DVARP", 806. / 9.),
    ];
    for (i, (name, _)) in cases.iter().enumerate() {
        let last = if *name == "DGET" { 2 } else { 3 };
        put(
            &mut s,
            &format!("E{}", i + 1),
            &format!("={name}(A5:C11,\"Profit\",A1:C{last})"),
        );
    }
    let reopened =
        EditSession::open(&saved(&s), Some("orchard.xlsx"), &Default::default()).unwrap();
    for (i, (name, expected)) in cases.iter().enumerate() {
        let addr = format!("E{}", i + 1);
        assert_eq!(formula(&s, &addr), formula(&reopened, &addr));
        for book in [&s, &reopened] {
            let actual = value(book, &addr);
            assert!(
                matches!(actual,CellValue::Number(n) if (n-expected).abs()<1e-9),
                "{name}: {actual:?}"
            );
        }
    }
}

#[test]
fn arabic_headers_wildcards_and_relative_formulas() {
    let mut s = session(&[
        ("A1", "المدينة"),
        ("B1", "المبلغ"),
        ("A2", "الرياض"),
        ("B2", "10"),
        ("A3", "جدة"),
        ("B3", "20"),
        ("A4", "الرياض"),
        ("B4", "30"),
        ("D1", "المدينة"),
        ("D2", "الر*"),
        ("E1", "المبلغ"),
        ("E2", ">=20"),
        ("G1", "=DGET(A1:B4,\"المبلغ\",D1:E2)"),
        ("G2", "=DSUM(A1:B4,2,D1:D2)"),
        ("H1", "15"),
        ("I2", "=B2>$H$1"),
        ("G3", "=DSUM(A1:B4,B1,I1:I2)"),
    ]);
    s.set_sheet_rtl(0, true).unwrap();
    let mut s = EditSession::open(&saved(&s), Some("rtl.xlsx"), &Default::default()).unwrap();
    assert!(s.workbook().sheets[0].right_to_left);
    assert_eq!(column(&s, "G", 1..=3), ["30", "40", "50"]);
    put(&mut s, "D2", "جد?");
    assert_eq!(shown(&s, "G1"), "20");
    put(&mut s, "D2", "الري");
    put(&mut s, "E2", "<=30");
    assert_eq!(value(&s, "G1"), CellValue::Error(CellError::Num));
    put(&mut s, "D2", "<>الرياض");
    assert_eq!(shown(&s, "G1"), "20");
    put(&mut s, "D2", "مكة");
    assert_eq!(value(&s, "G1"), CellValue::Error(CellError::Value));
    put(&mut s, "H1", "25");
    assert_eq!(shown(&s, "G3"), "30");
}

#[test]
fn empty_conditions_missing_fields_and_short_samples() {
    let s = session(&[
        ("A1", "Item"),
        ("B1", "Qty"),
        ("A2", "Tea"),
        ("B2", "4"),
        ("A3", "Milk"),
        ("B3", "none"),
        ("A4", "Oil"),
        ("D1", "Item"),
        ("E1", "Item"),
        ("E2", "Coffee"),
        ("F1", "=DCOUNT(A1:B4,2,D1:D2)"),
        ("F2", "=DCOUNTA(A1:B4,\"qty\",D1:D2)"),
        ("F3", "=DCOUNT(A1:B4,,D1:D2)"),
        ("F4", "=DVARP(A1:B4,2,D1:D2)"),
        ("F5", "=DVAR(A1:B4,2,D1:D2)"),
        ("F6", "=DAVERAGE(A1:B4,2,E1:E2)"),
        ("F7", "=DSUM(A1:B4,3,D1:D2)"),
        ("F8", "=DSUM(A1:B4,\"Missing\",D1:D2)"),
        ("F9", "=DSUM(A1:B4,2,E1:E3)"),
    ]);
    assert_eq!(column(&s, "F", 1..=4), ["1", "2", "3", "0"]);
    for cell in ["F5", "F6"] {
        assert_eq!(value(&s, cell), CellValue::Error(CellError::Div0));
    }
    for cell in ["F7", "F8"] {
        assert_eq!(value(&s, cell), CellValue::Error(CellError::Value));
    }
    assert_eq!(shown(&s, "F9"), "4");
}

// SPDX-License-Identifier: MPL-2.0
//! Values recorded with Excel 16 for Windows using Range.Formula and Value2.
use jadawel_core::{model::CellValue, write_xlsx, EditSession};
mod cells;
use cells::{put, session, value};

#[rustfmt::skip]
const CASES:&[(&str,&str)]=&[
    ("CONVERT(2,\"km\",\"m\")", "2000.0"),
    ("BIN2DEC(101)", "5.0"),
    ("BIN2HEX(101)", "5"),
    ("BIN2OCT(101)", "5"),
    ("DEC2BIN(12,5)", "01100"),
    ("DEC2HEX(12)", "C"),
    ("DEC2OCT(12)", "14"),
    ("HEX2BIN(\"F\",5)", "01111"),
    ("HEX2DEC(\"F\")", "15.0"),
    ("HEX2OCT(\"F\")", "17"),
    ("OCT2BIN(17,5)", "01111"),
    ("OCT2DEC(17)", "15.0"),
    ("OCT2HEX(17)", "F"),
    ("BITAND(6,3)", "2.0"),
    ("BITOR(6,3)", "7.0"),
    ("BITXOR(6,3)", "5.0"),
    ("BITLSHIFT(8,2)", "32.0"),
    ("BITRSHIFT(8,2)", "2.0"),
    ("COMPLEX(3,4,\"j\")", "3+4j"),
    ("IMABS(\"3+4i\")", "5.0"),
    ("IMAGINARY(\"3+4j\")", "4.0"),
    ("IMARGUMENT(\"i\")", "1.5707963267948966"),
    ("IMCONJUGATE(\"3-4j\")", "3+4j"),
    ("IMCOS(\"0\")", "1"),
    ("IMCOSH(\"0\")", "1"),
    ("IMCOT(\"1\")", "0.642092615934331"),
    ("IMCSC(\"1\")", "1.18839510577812"),
    ("IMCSCH(\"1\")", "0.850918128239322"),
    ("IMEXP(\"0\")", "1"),
    ("IMLN(\"1\")", "0"),
    ("IMLOG10(\"10\")", "1"),
    ("IMLOG2(\"2\")", "1"),
    ("IMREAL(\"3+4i\")", "3.0"),
    ("IMSEC(\"0\")", "1"),
    ("IMSECH(\"0\")", "1"),
    ("IMSIN(\"0\")", "0"),
    ("IMSINH(\"0\")", "0"),
    ("IMSQRT(\"4\")", "2"),
    ("IMTAN(\"0\")", "0"),
    ("IMDIV(\"4+2i\",2)", "2+i"),
    ("IMSUB(\"4+2i\",2)", "2+2i"),
    ("IMSUM(\"4+2i\",2)", "6+2i"),
    ("IMPRODUCT(\"4+2i\",2)", "8+4i"),
    ("IMPOWER(\"2\",3)", "8"),
    ("BESSELI(1,2)", "0.13574766658069928"),
    ("BESSELJ(1,2)", "0.11490348499246938"),
    ("BESSELK(1,2)", "1.6248388844172295"),
    ("BESSELY(1,2)", "-1.6506826133039476"),
    ("DELTA(5,5)", "1.0"),
    ("GESTEP(4,5)", "0.0"),
    ("ERF(0,1)", "0.8427007929497149"),
    ("ERF.PRECISE(1)", "0.8427007929497149"),
    ("ERFC(1)", "0.15729920705028513"),
    ("ERFC.PRECISE(1)", "0.15729920705028513"),
    ("BIN2HEX(1111111111)", "FFFFFFFFFF"),
    ("OCT2DEC(4000000000)", "-536870912.0"),
    ("HEX2DEC(\"8000000000\")", "-549755813888.0"),
    ("HEX2BIN(\"FFFFFFFFFE\",1)", "1111111110"),
    ("DEC2OCT(-1)", "7777777777"),
    ("DEC2HEX(-1)", "FFFFFFFFFF"),
    ("CONVERT(1,\"MiB\",\"bit\")", "#N/A"),
    ("CONVERT(1,\"Mibyte\",\"bit\")", "8388608.0"),
    ("CONVERT(1,\"km^2\",\"m2\")", "1000000.0"),
    ("CONVERT(1,\"cm3\",\"l\")", "0.001"),
    ("CONVERT(32,\"F\",\"C\")", "0.0"),
    ("CONVERT(1,\"gal\",\"l\")", "3.785411784"),
    ("CONVERT(1,\"kiByte\",\"bit\")", "#N/A"),
    ("CONVERT(1,\"kibyte\",\"bit\")", "8192.0"),
    ("CONVERT(1,\"Kibyte\",\"bit\")", "#N/A"),
    ("CONVERT(1,\"KiB\",\"byte\")", "#N/A"),
    ("CONVERT(1,\"em\",\"m\")", "10.0"),
    ("CONVERT(1,\"Kbit\",\"bit\")", "#N/A"),
    ("CONVERT(1,\"dam\",\"m\")", "10.0"),
    ("BITLSHIFT(1,48)", "#NUM!"),
    ("BITRSHIFT(8,-2)", "32.0"),
    ("IMABS(IMSUB(IMSUM(IMPOWER(IMSIN(\"1+i\"),2),IMPOWER(IMCOS(\"1+i\"),2)),1))", "9.99200722162641e-15"),
    ("IMABS(IMSUB(IMSUB(IMPOWER(IMCOSH(\"1+i\"),2),IMPOWER(IMSINH(\"1+i\"),2)),1))", "9.99200722162641e-15"),
    ("IMDIV(\"j\",\"i\")", "#NUM!"),
    ("IMPOWER(0,0)", "#NUM!"),
    ("IMLN(0)", "#NUM!"),
    ("IMARGUMENT(0)", "#DIV/0!"),
    ("IMREAL(\"invalid\")", "#NUM!"),
    ("IMSUM(\"i\",\"j\")", "#VALUE!"),
    ("BESSELK(0,1)", "#NUM!"),
    ("ERFC(4)", "1.5417257900280017e-08"),
    ("CONVERT(1,\"g\",\"m\")", "#N/A"),
    ("DEC2BIN(512)", "#NUM!"),
    ("DEC2BIN(8,2)", "#NUM!"),
    ("BITAND(-1,1)", "#NUM!"),
    ("BITRSHIFT(2,54)", "#NUM!"),
    ("BITLSHIFT(1,2.5)", "4"),
    ("BITLSHIFT(3.5,2)", "#NUM!"),
    ("BIN2DEC(\"\")", "0"),
    ("DEC2BIN(-512.9)", "1000000000"),
    ("DEC2BIN(511.9)", "111111111"),
    ("BESSELJ(1,-0.5)", "#NUM!"),
    ("IMABS(TRUE)", "#VALUE!"),
    ("IMCOT(0)", "#NUM!"),
    ("IMCSCH(0)", "#NUM!"),
    ("IMREAL(\"1 + 2i\")", "1"),
    ("IMPRODUCT(\"i\",\"j\")", "#VALUE!"),
    ("IMSUB(\"i\",\"j\")", "#NUM!"),
    ("COMPLEX(1,2,\"x\")", "#VALUE!"),
    ("CONVERT(1,\"m/s\",\"km/h\")", "3.6"),
    ("CONVERT(1,\"m2\",\"ha\")", "0.0001"),
    ("CONVERT(1,\"Pica^3\",\"l\")", "4.39039566186557e-08"),
    ("BESSELI(3.5,1)", "6.205834932063002"),
    ("BESSELK(3.5,1)", "0.022239393224640726"),
    ("BESSELJ(3.5,1)", "0.13737752717818574"),
    ("BESSELY(3.5,1)", "0.410188416627698"),
];

fn check(s: &EditSession) {
    for (i, &(formula, expected)) in CASES.iter().enumerate() {
        let cell = format!("A{}", i + 1);
        let actual = value(s, &cell);
        match actual {
            CellValue::Number(x) => {
                let wanted = expected.parse::<f64>().unwrap();
                // Excel uses lower-precision approximations for Bessel functions.
                let tolerance = if formula.starts_with("BESSEL") {
                    1e-7 * wanted.abs()
                } else {
                    1e-12 * wanted.abs().max(1.)
                };
                assert!(
                    (x - wanted).abs() <= tolerance,
                    "{formula}: {x} vs {wanted}"
                );
            }
            CellValue::Error(e) => assert_eq!(e.as_str(), expected, "{formula}"),
            CellValue::Text(t) => assert_eq!(&*t, expected, "{formula}"),
            other => panic!("{formula}: {other:?}"),
        }
    }
}

#[test]
fn excel_results_survive_xlsx() {
    let mut s = session(&[]);
    for (i, (formula, _)) in CASES.iter().enumerate() {
        put(&mut s, &format!("A{}", i + 1), &format!("={formula}"));
    }
    check(&s);
    let bytes = write_xlsx(s.workbook()).unwrap();
    let reopened =
        EditSession::open(&bytes, Some("engineering.xlsx"), &Default::default()).unwrap();
    check(&reopened);
}

#[test]
fn complex_ranges() {
    let s = session(&[
        ("A1", "1+2j"),
        ("A2", "1-2j"),
        ("B1", "=IMSUM(A1:A2)"),
        ("B2", "=IMPRODUCT(A1:A2)"),
    ]);
    assert_eq!(value(&s, "B1"), CellValue::Text("2".into()));
    assert_eq!(value(&s, "B2"), CellValue::Text("5".into()));
}

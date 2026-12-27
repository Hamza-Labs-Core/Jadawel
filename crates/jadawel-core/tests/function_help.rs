// SPDX-License-Identifier: MPL-2.0
//! Every function that is offered while typing is really worked out.
use jadawel_core::formula::functions::{functions, EXAMPLE_SHEET};
use jadawel_core::model::{CellError, CellValue};
use jadawel_core::typing::Region;
use jadawel_core::EditSession;

mod cells;
use cells::*;

/// What the examples give, worked out without Jadawel.
#[rustfmt::skip]
const RESULTS: &[(&str, &str)] = &[
    ("ACCRINT", "16.6666666666667"),
    ("ACCRINTM", "50"),
    ("AMORDEGRC", "776"),
    ("AMORLINC", "360"),
    ("COUPDAYBS", "0"),
    ("COUPDAYS", "360"),
    ("COUPDAYSNC", "360"),
    ("COUPNCD", "45658"),
    ("COUPNUM", "2"),
    ("COUPPCD", "45292"),
    ("DISC", "0.05"),
    ("DOLLARDE", "1.125"),
    ("DOLLARFR", "1.02"),
    ("DURATION", "1"),
    ("INTRATE", "0.05"),
    ("ISPMT", "-40"),
    ("MDURATION", "0.952380952380952"),
    ("ODDFPRICE", "100"),
    ("ODDFYIELD", "0"),
    ("ODDLPRICE", "105"),
    ("ODDLYIELD", "0"),
    ("PRICE", "100"),
    ("PRICEDISC", "95"),
    ("PRICEMAT", "105"),
    ("RECEIVED", "100"),
    ("TBILLEQ", "0.0409652076318743"),
    ("TBILLPRICE", "99"),
    ("TBILLYIELD", "0.04040404040404041"),
    ("YIELD", "0.05"),
    ("YIELDDISC", "0.05"),
    ("YIELDMAT", "0"),
    ("LAMBDA", "3"),
    ("MAP", "4"),
    ("REDUCE", "5"),
    ("SCAN", "2"),
    ("BYROW", "5"),
    ("BYCOL", "5"),
    ("MAKEARRAY", "1"),
    ("ISOMITTED", "FALSE"),
    ("GROUPBY", "1"),
    ("PIVOTBY", "Name"),
    ("PERCENTOF", "0.5"),
    ("ABS", "5"),
    ("ADDRESS", "$C$2"),
    ("AND", "FALSE"),
    ("AREAS", "1"),
    ("ARRAYTOTEXT", "Mona, Omar, Sara, Ali, Huda"),
    ("ASC", "ABC"),
    ("AVEDEV", "39.2"),
    ("AVERAGE", "126"),
    ("AVERAGEA", "126"),
    ("AVERAGEIF", "115"),
    ("AVERAGEIFS", "150"),
    ("BAHTTEXT", "สี่สิบสองบาทถ้วน"),
    ("CEILING", "10"),
    ("CELL", "$B$2"),
    ("CHAR", "A"),
    ("CHOOSE", "Omar"),
    ("CLEAN", "Mona"),
    ("CODE", "65"),
    ("COLUMN", "3"),
    ("COLUMNS", "3"),
    ("CONCAT", "Mona - Riyadh"),
    ("CONCATENATE", "Mona Riyadh"),
    ("CORREL", "0.2423147386574265"),
    ("COUNT", "5"),
    ("COUNTA", "5"),
    ("COUNTBLANK", "0"),
    ("COUNTIF", "2"),
    ("COUNTIFS", "1"),
    ("COVAR", "227.6"),
    ("COVARIANCE.P", "227.6"),
    ("COVARIANCE.S", "284.5"),
    ("DATE", "46082"),
    ("DATEDIF", "1"),
    ("DATEVALUE", "46082"),
    ("DAY", "5"),
    ("DAYS", "55"),
    ("DAYS360", "56"),
    ("DBCS", "ＡＢＣ"),
    ("DEVSQ", "10320"),
    ("DOLLAR", "$1,234.6"),
    ("EDATE", "46117"),
    ("EOMONTH", "46053"),
    ("ERROR.TYPE", "7"),
    ("EXACT", "TRUE"),
    ("EXP", "2.718281828459045"),
    ("FALSE", "FALSE"),
    ("FILTER", "Mona"),
    ("FIND", "4"),
    ("FINDB", "4"),
    ("FIXED", "1,234.6"),
    ("FLOOR", "5"),
    ("FORECAST", "12"),
    ("FORECAST.LINEAR", "12"),
    ("FORMULATEXT", "=1+1"),
    ("FREQUENCY", "2"),
    ("GEOMEAN", "118.16707756251104"),
    ("HARMEAN", "111.11111111111111"),
    ("HIJRI.DATE", "46071"),
    ("HIJRI.DAY", "16"),
    ("HIJRI.DAYS.IN.MONTH", "30"),
    ("HIJRI.MONTH", "7"),
    ("HIJRI.MONTH.NAME", "رجب"),
    ("HIJRI.TEXT", "16 Rajab 1447 AH"),
    ("HIJRI.YEAR", "1447"),
    ("HLOOKUP", "Riyadh"),
    ("HOUR", "18"),
    ("HYPERLINK", "Example"),
    ("IF", "High"),
    ("IFERROR", "0"),
    ("IFNA", "None"),
    ("IFS", "Medium"),
    ("INDEX", "Cairo"),
    ("INDIRECT", "120"),
    ("INT", "7"),
    ("INTERCEPT", "1"),
    ("ISBLANK", "FALSE"),
    ("ISERR", "TRUE"),
    ("ISERROR", "TRUE"),
    ("ISEVEN", "TRUE"),
    ("ISFORMULA", "TRUE"),
    ("ISLOGICAL", "TRUE"),
    ("ISNA", "TRUE"),
    ("ISNONTEXT", "TRUE"),
    ("ISNUMBER", "TRUE"),
    ("ISODD", "FALSE"),
    ("ISOWEEKNUM", "2"),
    ("ISREF", "TRUE"),
    ("ISTEXT", "TRUE"),
    ("LARGE", "150"),
    ("LEFT", "Mo"),
    ("LEFTB", "Mo"),
    ("LEN", "4"),
    ("LENB", "4"),
    ("LET", "240"),
    ("LN", "2.302585092994046"),
    ("LOG", "3"),
    ("LOG10", "3"),
    ("LOOKUP", "20"),
    ("LOWER", "mona"),
    ("MATCH", "3"),
    ("MAX", "200"),
    ("MAXA", "200"),
    ("MAXIFS", "150"),
    ("MEDIAN", "120"),
    ("MID", "on"),
    ("MIDB", "on"),
    ("MIN", "80"),
    ("MINA", "80"),
    ("MINIFS", "80"),
    ("MINUTE", "14"),
    ("MOD", "2"),
    ("MODE", "80"),
    ("MODE.MULT", "80"),
    ("MODE.SNGL", "80"),
    ("MONTH", "1"),
    ("N", "1"),
    ("NETWORKDAYS", "40"),
    ("NETWORKDAYS.INTL", "40"),
    ("NOT", "FALSE"),
    ("NUMBERVALUE", "1234.5"),
    ("OFFSET", "80"),
    ("OR", "TRUE"),
    ("PEARSON", "0.2423147386574265"),
    ("PERCENTILE", "180"),
    ("PERCENTILE.EXC", "120"),
    ("PERCENTILE.INC", "180"),
    ("PERCENTRANK", "0.5"),
    ("PERCENTRANK.EXC", "0.5"),
    ("PERCENTRANK.INC", "0.5"),
    ("PHONETIC", "Mona"),
    ("PI", "3.141592653589793"),
    ("POWER", "1024"),
    ("PRODUCT", "24"),
    ("PROPER", "New Cairo"),
    ("QUARTILE", "80"),
    ("QUARTILE.EXC", "80"),
    ("QUARTILE.INC", "80"),
    ("RANK", "3"),
    ("RANK.AVG", "4.5"),
    ("RANK.EQ", "3"),
    ("REGEXEXTRACT", "125"),
    ("REGEXREPLACE", "Order 200"),
    ("REGEXTEST", "TRUE"),
    ("REPLACE", "Dona"),
    ("REPLACEB", "Dona"),
    ("REPT", "*****"),
    ("RIGHT", "na"),
    ("RIGHTB", "na"),
    ("ROUND", "3.14"),
    ("ROUNDDOWN", "3.9"),
    ("ROUNDUP", "3.1"),
    ("ROW", "5"),
    ("ROWS", "5"),
    ("RSQ", "0.05871643257061691"),
    ("SEARCH", "4"),
    ("SEARCHB", "4"),
    ("SECOND", "33"),
    ("SEQUENCE", "1"),
    ("SHEET", "1"),
    ("SHEETS", "1"),
    ("SIGN", "-1"),
    ("SLOPE", "2"),
    ("SMALL", "80"),
    ("SORT", "Sara"),
    ("SORTBY", "Sara"),
    ("SQRT", "4"),
    ("STDEV", "50.79370039680118"),
    ("STDEV.P", "45.43126676640219"),
    ("STDEV.S", "50.79370039680118"),
    ("STDEVA", "50.79370039680118"),
    ("STDEVP", "45.43126676640219"),
    ("STDEVPA", "45.43126676640219"),
    ("SUBSTITUTE", "RIyadh"),
    ("SUBTOTAL", "630"),
    ("SUM", "630"),
    ("SUMIF", "230"),
    ("SUMIFS", "150"),
    ("SUMPRODUCT", "880"),
    ("SWITCH", "SA"),
    ("T", "Mona"),
    ("TEXT", "1,234.50"),
    ("TEXTAFTER", "Cairo"),
    ("TEXTBEFORE", "Mona"),
    ("TEXTJOIN", "Mona, Omar, Sara, Ali, Huda"),
    ("TEXTSPLIT", "Mona"),
    ("TIME", "0.6041666666666666"),
    ("TIMEVALUE", "0.6041666666666666"),
    ("TRANSPOSE", "Mona"),
    ("TREND", "9"),
    ("TRIM", "Mona Ali"),
    ("TRIMMEAN", "116.66666666666667"),
    ("TRUE", "TRUE"),
    ("TRUNC", "7.8"),
    ("TYPE", "1"),
    ("UNICHAR", "ج"),
    ("UNICODE", "1580"),
    ("UNIQUE", "Riyadh"),
    ("UPPER", "MONA"),
    ("VALUE", "125"),
    ("VALUETOTEXT", "120"),
    ("VAR", "2580"),
    ("VAR.P", "2064"),
    ("VAR.S", "2580"),
    ("VARA", "2580"),
    ("VARP", "2064"),
    ("VARPA", "2064"),
    ("VLOOKUP", "Riyadh"),
    ("WEEKDAY", "2"),
    ("WEEKNUM", "2"),
    ("WORKDAY", "46041"),
    ("WORKDAY.INTL", "46041"),
    ("XLOOKUP", "Riyadh"),
    ("XMATCH", "3"),
    ("XOR", "TRUE"),
    ("YEAR", "2026"),
    ("YEARFRAC", "0.15555555555555556"),
];

/// Whether a value is the one in the list.
fn is_like(value: &CellValue, wanted: &str) -> bool {
    match value {
        CellValue::Number(number) => wanted
            .parse::<f64>()
            .is_ok_and(|wanted| (number - wanted).abs() <= 1e-9 * wanted.abs().max(1.)),
        CellValue::Text(text) => **text == *wanted,
        CellValue::Bool(is_true) => wanted == if *is_true { "TRUE" } else { "FALSE" },
        _ => false,
    }
}

#[test]
fn every_example_has_its_result() {
    let mut s = session(&[("F1", "=1+1")]);
    for (row, texts) in (1..).zip(EXAMPLE_SHEET) {
        for (col, text) in ["A", "B", "C", "D"].into_iter().zip(texts) {
            put(&mut s, &format!("{col}{row}"), text);
        }
    }
    let mut failed = Vec::new();
    for function in functions() {
        let mut s = EditSession::from_workbook(s.workbook().clone());
        // `FIXED` writes its text with the signs of the region.
        s.set_region(Region {
            has_decimal_comma: Some(false),
            thousands: Some(','),
            ..Region::default()
        });
        put(&mut s, "H1", &format!("={}", function.example));
        let value = value(&s, "H1");
        let is_wanted = match &value {
            CellValue::Error(error) => *error == CellError::Na && function.name == "NA",
            // They change every day.
            CellValue::Number(day) if ["HIJRI.TODAY", "NOW", "TODAY"].contains(&function.name) => {
                *day > 45_000.
            }
            value => RESULTS
                .iter()
                .any(|(name, wanted)| *name == function.name && is_like(value, wanted)),
        };
        let is_about_it = function.example.starts_with(&format!("{}(", function.name));
        if !is_wanted || !is_about_it {
            failed.push(format!("{}: {value:?}", function.example));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn true_and_false_can_have_brackets() {
    let s = session(&[
        ("A1", "=TRUE()"),
        ("A2", "=false( )"),
        ("A3", "=IF(TRUE(),1,2)"),
        ("A4", "=AND(TRUE(),NOT(FALSE()))"),
        ("A5", "=TRUE()+1"),
        ("A6", "=TRUE(1)"),
    ]);
    assert_eq!(value(&s, "A1"), CellValue::Bool(true));
    assert_eq!(value(&s, "A2"), CellValue::Bool(false));
    assert_eq!(value(&s, "A3"), CellValue::Number(1.));
    assert_eq!(value(&s, "A4"), CellValue::Bool(true));
    assert_eq!(value(&s, "A5"), CellValue::Number(2.));
    assert!(matches!(value(&s, "A6"), CellValue::Error(_)));
}

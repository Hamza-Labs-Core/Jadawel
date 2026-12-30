// SPDX-License-Identifier: MPL-2.0
//! Formulas with the numbers that break date, duration and integer conversions.

#![no_main]

use std::time::Duration;

use libfuzzer_sys::fuzz_target;

use jadawel_core::formula::{evaluate_formula_str, EvalLimits};
use jadawel_core::model::{CellValue, Sheet, SourceFormat, Workbook};

const FUNCTIONS: &[&str] = &[
    "DATE",
    "YEAR",
    "MONTH",
    "DAY",
    "DAYS",
    "HIJRI.DATE",
    "HIJRI.YEAR",
    "HIJRI.MONTH.NAME",
    "HIJRI.DAYS.IN.MONTH",
    "HIJRI.TEXT",
    "TEXT",
    "ROUND",
    "ROUNDUP",
    "ROUNDDOWN",
    "TRUNC",
    "MOD",
    "POWER",
    "CEILING",
    "FLOOR",
    "LEFT",
    "RIGHT",
    "MID",
    "REPT",
    "FIND",
    "SEARCH",
    "SUBSTITUTE",
    "CHOOSE",
    "INDEX",
    "MATCH",
    "VLOOKUP",
    "XLOOKUP",
    "ADDRESS",
    "AREAS",
    "CELL",
    "ERROR.TYPE",
    "FORMULATEXT",
    "HLOOKUP",
    "HYPERLINK",
    "INDIRECT",
    "ISERR",
    "ISEVEN",
    "ISFORMULA",
    "ISODD",
    "ISREF",
    "LOOKUP",
    "N",
    "OFFSET",
    "SHEET",
    "TYPE",
    "XMATCH",
    "SEQUENCE",
    "RANDARRAY",
    "SORT",
    "UNIQUE",
    "TRANSPOSE",
    "SUBTOTAL",
    "SUM",
    "SUMPRODUCT",
    "COUNTIF",
    "SUMIF",
    "IF",
    "VALUE",
    "AVERAGEIFS",
    "COUNTIFS",
    "DATEDIF",
    "DATEVALUE",
    "DAYS360",
    "EDATE",
    "EOMONTH",
    "HOUR",
    "ISOWEEKNUM",
    "MAXIFS",
    "MINIFS",
    "MINUTE",
    "NETWORKDAYS",
    "NETWORKDAYS.INTL",
    "SECOND",
    "SUMIFS",
    "TIME",
    "TIMEVALUE",
    "WEEKDAY",
    "WEEKNUM",
    "WORKDAY",
    "WORKDAY.INTL",
    "YEARFRAC",
];

const VALUES: &[&str] = &[
    "0",
    "1",
    "-1",
    "0.5",
    "60",
    "1904",
    "9999",
    "10000",
    "2958465",
    "2958466",
    "2147483647",
    "-2147483648",
    "4294967296",
    "9223372036854775807",
    "-9223372036854775808",
    "1E12",
    "1E300",
    "-1E300",
    "1E-300",
    "TRUE",
    "\"\"",
    "\"İstanbul é 5\"",
    "\"2026-02-29\"",
    "\"[h]:mm:ss.000\"",
    "\"yyyy-mm-dd\"",
    "\"B2\"",
    "\"R[1]C1:RC3\"",
    "\"'S'!A:A\"",
    "\"[~hijri]d mmmm yyyy\"",
    "\"# ???/???\"",
    "\"##0.0E+0\"",
    "\">=5\"",
    "A1:C3",
    "A:A",
    "1048576:1048576",
    "{1,2;3,4}",
];

const SIGNS: &[&str] = &["+", "-", "*", "/", "^", "&", "=", "<"];

fn pick<'a>(bytes: &mut dyn Iterator<Item = u8>, from: &[&'a str]) -> &'a str {
    from[usize::from(bytes.next().unwrap_or(0)) % from.len()]
}

fn formula(bytes: &mut dyn Iterator<Item = u8>, depth: usize) -> String {
    let kinds = [
        "value", "value", "function", "function", "function", "sign", "number",
    ];
    match pick(bytes, &kinds) {
        "function" if depth < 4 => {
            let name = pick(bytes, FUNCTIONS);
            let count = 1 + bytes.next().unwrap_or(0) % 4;
            let args: Vec<String> = (0..count).map(|_| formula(bytes, depth + 1)).collect();
            format!("{name}({})", args.join(","))
        }
        "sign" if depth < 4 => {
            let sign = pick(bytes, SIGNS);
            let (a, b) = (formula(bytes, depth + 1), formula(bytes, depth + 1));
            format!("({a}{sign}{b})")
        }
        "number" => {
            let mut eight = [0; 8];
            eight.fill_with(|| bytes.next().unwrap_or(0));
            let n = f64::from_le_bytes(eight);
            if n.is_finite() {
                format!("{n:E}")
            } else {
                "0".into()
            }
        }
        _ => pick(bytes, VALUES).into(),
    }
}

fuzz_target!(|data: &[u8]| {
    let mut bytes = data.iter().copied();
    let formula = formula(&mut bytes, 0);
    let mut book = Workbook::new("Fuzz", SourceFormat::Xlsx);
    book.sheets.push(Sheet::new("S"));
    book.date_1904 = data.len() % 2 == 1;
    let limits = EvalLimits {
        max_steps: 5_000,
        max_depth: 32,
        max_duration: Duration::from_millis(50),
        max_range_elements: 2_000,
        max_aggregate_elements: None,
    };
    if let CellValue::Number(n) = evaluate_formula_str(&book, 0, 9, 9, &formula, &limits) {
        assert!(!n.is_infinite(), "{formula} is {n}");
    }
});

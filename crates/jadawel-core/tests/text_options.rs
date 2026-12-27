// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    parser::{
        csv::{self, Coding, ColumnType as T, TextImport},
        parse_bytes,
    },
    typing::Region,
    write::write_text,
    write_xlsx, CellValue as V, SecurityLimits, SourceFormat, Workbook,
};
fn read(data: &[u8], options: &TextImport) -> Workbook {
    csv::parse_options(
        data,
        "statement.csv",
        SourceFormat::Csv,
        &SecurityLimits::default(),
        options,
    )
    .unwrap()
}
fn value(w: &Workbook, r: u32, c: u32) -> &V {
    &w.sheets[0].get_cell(r, c).unwrap().value
}

#[test]
fn bank_statement_and_exact_identifiers() {
    let raw = "statement\r\nالحساب|ignore|00123|007|9007199254740992|12345678901234567890\r\n";
    let (bytes, _, loss) = encoding_rs::WINDOWS_1256.encode(raw);
    assert!(!loss);
    let book = read(
        &bytes,
        &TextImport {
            start_row: 2,
            columns: vec![T::General, T::Skip, T::Text, T::Text, T::Text, T::Text],
            ..Default::default()
        },
    );
    assert!(book.sheets[0].right_to_left);
    let ids = [
        "الحساب",
        "00123",
        "007",
        "9007199254740992",
        "12345678901234567890",
    ];
    let check = |w: &Workbook| {
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(value(w, 0, i as u32), &V::text(*id));
        }
        assert_eq!(w.sheets[0].max_col, 4);
    };
    check(&book);
    let xlsx = write_xlsx(&book).unwrap();
    check(&parse_bytes(&xlsx, Some("book.xlsx"), &Default::default()).unwrap());
    for coding in [
        Coding::Utf8,
        Coding::Utf8Bom,
        Coding::Utf16Le,
        Coding::Utf16Be,
        Coding::Windows1256,
    ] {
        let data = write_text(&book, 0, ',', coding, Default::default()).unwrap();
        check(&parse_bytes(&data, Some("book.csv"), &Default::default()).unwrap());
    }
}

#[test]
fn dates_numbers_and_invalid_values() {
    let data = "٢٩/٠٢/٢٠٢٤;02/29/2024;۲۰۲۴-۰۲-۲۹;٣٬٢١٠٫٥;۱.۲۳۴,۵;31/02/2024;٠٠٧";
    let book = read(
        data.as_bytes(),
        &TextImport {
            delimiter: Some(';'),
            region: Some(Region {
                has_decimal_comma: Some(true),
                ..Default::default()
            }),
            columns: vec![
                T::Dmy,
                T::Mdy,
                T::Ymd,
                T::General,
                T::General,
                T::Dmy,
                T::Text,
            ],
            ..Default::default()
        },
    );
    for c in 0..3 {
        assert_eq!(value(&book, 0, c), &V::Number(45351.));
        assert_eq!(book.sheets[0].get_cell(0, c).unwrap().style_id, 1);
    }
    assert_eq!(value(&book, 0, 3), &V::Number(3210.5));
    assert_eq!(value(&book, 0, 4), &V::Number(1234.5));
    assert_eq!(value(&book, 0, 5), &V::text("31/02/2024"));
    assert_eq!(value(&book, 0, 6), &V::text("٠٠٧"));
}

#[test]
fn custom_unicode_separator_and_legacy_encodings() {
    let options = TextImport {
        delimiter: Some('§'),
        ..Default::default()
    };
    let raw = "\"a§b\"§\"c\"\"d\"§\"e\nf\"§😀";
    let book = read(raw.as_bytes(), &options);
    let bytes = write_text(&book, 0, '§', Coding::Utf8, Default::default()).unwrap();
    assert_eq!(bytes, raw.as_bytes());
    let reopened = read(&bytes, &options);
    for c in 0..4 {
        assert_eq!(value(&book, 0, c), value(&reopened, 0, c));
    }
    assert!(write_text(&book, 0, ',', Coding::Windows1256, Default::default()).is_err());
    assert_eq!(Coding::Windows1252.decode(&[0x80]).0, "€");
    assert_eq!(Coding::Latin1.decode(&[0x80]).0, "\u{80}");
    assert_eq!(Coding::ArabicIso.decode(&[0xc7, 0xe4]).0, "ال");
    assert_eq!(csv::detect_delimiter("a b c\n1 2 3"), ' ');
    assert_eq!(csv::detect_delimiter("Bank\nx;y\n1,2;3,4"), ';');
}

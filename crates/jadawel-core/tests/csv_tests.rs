use encoding_rs::WINDOWS_1256;
use jadawel_core::model::CellValue;
use jadawel_core::{parse_bytes, SecurityLimits, SourceFormat};

#[test]
fn csv_utf8_with_and_without_bom_and_quoting() {
    let raw =
        "Name,Amount,Note\n\"Al-Riyadh, SA\",1250.5,\"Line 1\nLine 2\"\nJeddah,0551234567,TRUE\n";
    let wb = parse_bytes(
        raw.as_bytes(),
        Some("sales.csv"),
        &SecurityLimits::default(),
    )
    .unwrap();
    assert_eq!(wb.source_format, SourceFormat::Csv);
    let s = &wb.sheets[0];
    assert_eq!(
        s.get_cell(1, 0).unwrap().value,
        CellValue::Text("Al-Riyadh, SA".into())
    );
    assert_eq!(s.get_cell(1, 1).unwrap().value, CellValue::Number(1250.5));
    assert_eq!(
        s.get_cell(1, 2).unwrap().value,
        CellValue::Text("Line 1\nLine 2".into())
    );
    // Leading-zero phone number stays text!
    assert_eq!(
        s.get_cell(2, 1).unwrap().value,
        CellValue::Text("0551234567".into())
    );
    assert_eq!(s.get_cell(2, 2).unwrap().value, CellValue::Bool(true));

    // UTF-8 with BOM + Arabic text triggers RTL sheet
    let mut with_bom = vec![0xEF, 0xBB, 0xBF];
    with_bom.extend_from_slice("المدينة;المبيعات\nالرياض;500\nجدة;750\n".as_bytes());
    let wb_ar = parse_bytes(&with_bom, Some("arabic.csv"), &SecurityLimits::default()).unwrap();
    let sa = &wb_ar.sheets[0];
    assert!(sa.right_to_left);
    assert_eq!(
        sa.get_cell(0, 0).unwrap().value,
        CellValue::Text("المدينة".into())
    );
    assert_eq!(sa.get_cell(1, 1).unwrap().value, CellValue::Number(500.0));
}

#[test]
fn csv_windows_1256_arabic_and_utf16le_bom_and_tsv() {
    // Encode Arabic CSV in legacy Windows-1256 (common in legacy GCC email attachments)
    let arabic_csv = "الاسم,المبلغ,المدينة\nأحمد محمد,1500,الرياض\nفاطمة علي,2300,الدمام\nخالد سعد,1850,مكة المكرمة\nسارة عبدالله,3100,المدينة المنورة\n";
    let (win1256_bytes, _, had_errors) = WINDOWS_1256.encode(arabic_csv);
    assert!(!had_errors);
    let wb = parse_bytes(
        &win1256_bytes,
        Some("legacy.csv"),
        &SecurityLimits::default(),
    )
    .unwrap();
    assert_eq!(
        wb.sheets[0].get_cell(0, 0).unwrap().value,
        CellValue::Text("الاسم".into())
    );
    assert_eq!(
        wb.sheets[0].get_cell(1, 1).unwrap().value,
        CellValue::Number(1500.0)
    );
    assert!(wb.sheets[0].right_to_left);

    // UTF-16 LE with BOM TSV
    let tsv_str = "ColA\tColB\n10\t20\n";
    let mut utf16 = vec![0xFF, 0xFE];
    for u in tsv_str.encode_utf16() {
        utf16.extend_from_slice(&u.to_le_bytes());
    }
    let wb_tsv = parse_bytes(&utf16, Some("data.tsv"), &SecurityLimits::default()).unwrap();
    assert_eq!(wb_tsv.source_format, SourceFormat::Tsv);
    assert_eq!(
        wb_tsv.sheets[0].get_cell(1, 0).unwrap().value,
        CellValue::Number(10.0)
    );
    assert_eq!(
        wb_tsv.sheets[0].get_cell(1, 1).unwrap().value,
        CellValue::Number(20.0)
    );
}

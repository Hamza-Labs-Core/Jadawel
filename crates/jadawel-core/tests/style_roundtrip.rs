// SPDX-License-Identifier: MPL-2.0
mod package;

use jadawel_core::{losses::losses_on_save, parse_bytes, write_xlsx};
use package::{Package, ARABIC};

fn roundtrip(font: &str, fill: &str, border: &str, alignment: &str) -> Package {
    let font = format!(r#"{font}<name val="Traditional Arabic"/><charset val="178"/>"#);
    let input = Package::new().format(ARABIC, &font, fill, border, alignment);
    let mut wb = parse_bytes(&input.bytes(), Some("book.xlsx"), &Default::default()).unwrap();
    wb.forget_source();
    assert!(losses_on_save(&wb).is_empty());
    let bytes = write_xlsx(&wb).unwrap();
    let mut again = parse_bytes(&bytes, Some("book.xlsx"), &Default::default()).unwrap();
    again.forget_source();
    assert_eq!(wb.styles[1], again.styles[1]);
    let output = Package::read_all(&bytes);
    let xml = output.text("xl/styles.xml");
    assert!(xml.contains("Traditional Arabic") && xml.contains(r#"charset val="178""#));
    output
}

#[test]
fn every_pattern_and_border() {
    let lines = [
        "none",
        "hair",
        "thin",
        "medium",
        "thick",
        "dotted",
        "dashed",
        "double",
        "mediumDashed",
        "dashDot",
        "dashDotDot",
        "mediumDashDot",
        "mediumDashDotDot",
        "slantDashDot",
    ];
    for (i, pattern) in [
        "none",
        "solid",
        "mediumGray",
        "darkGray",
        "lightGray",
        "darkHorizontal",
        "darkVertical",
        "darkDown",
        "darkUp",
        "darkGrid",
        "darkTrellis",
        "lightHorizontal",
        "lightVertical",
        "lightDown",
        "lightUp",
        "lightGrid",
        "lightTrellis",
        "gray125",
        "gray0625",
    ]
    .iter()
    .enumerate()
    {
        let line = lines[i % lines.len()];
        let fill = format!(
            r#"<patternFill patternType="{pattern}"><fgColor rgb="FF113355"/><bgColor rgb="FF224466"/></patternFill>"#
        );
        let border = format!(
            r#"<border diagonalUp="1" diagonalDown="1"><left style="{line}"/><diagonal style="{line}"><color rgb="FF123456"/></diagonal></border>"#
        );
        let out = roundtrip("", &fill, &border, "");
        let xml = out.text("xl/styles.xml");
        assert!(xml.contains(&fill), "{pattern}");
        assert!(xml.contains("diagonalUp") && xml.contains("diagonalDown"));
        if line != "none" {
            assert!(xml.contains(&format!(r#"<diagonal style="{line}""#)));
        }
    }
}

#[test]
fn gradient_font_and_alignment_values() {
    for (i, h) in [
        "general",
        "left",
        "center",
        "right",
        "fill",
        "justify",
        "centerContinuous",
        "distributed",
    ]
    .iter()
    .enumerate()
    {
        let v = ["top", "bottom", "center", "justify", "distributed"][i % 5];
        let u = ["single", "double", "singleAccounting", "doubleAccounting"][i % 4];
        let script = ["superscript", "subscript"][i % 2];
        let rot = [0, 1, 90, 91, 135, 180, 255, 45][i];
        let gradient = if i % 2 == 0 {
            r#"type="linear" degree="37.5""#
        } else {
            r#"type="path" left="0.2" right="0.4" top="0.1" bottom="0.3""#
        };
        let fill = format!(
            r#"<gradientFill {gradient}><stop position="0"><color theme="4" tint="0.25"/></stop><stop position="0.35"><color indexed="3"/></stop><stop position="1"><color rgb="FF010203"/></stop></gradientFill>"#
        );
        let font = format!(r#"<u val="{u}"/><vertAlign val="{script}"/><shadow/><outline/>"#);
        let align = format!(
            r#"<alignment horizontal="{h}" vertical="{v}" textRotation="{rot}" shrinkToFit="1" indent="3" readingOrder="{}" relativeIndent="-1" justifyLastLine="1"/>"#,
            i % 3
        );
        let out = roundtrip(&font, &fill, "<border/>", &align);
        let xml = out.text("xl/styles.xml");
        for expected in [
            &fill[..],
            script,
            &format!("horizontal=\"{h}\""),
            &format!("vertical=\"{v}\""),
            "shrinkToFit=\"1\"",
            "relativeIndent=\"-1\"",
            "justifyLastLine=\"1\"",
            "indent=\"3\"",
        ] {
            assert!(xml.contains(expected), "{expected}");
        }
        if u != "single" {
            assert!(xml.contains(u));
        }
        if rot != 0 {
            assert!(xml.contains(&format!("textRotation=\"{rot}\"")));
        }
    }
}

#[test]
fn editing_bold_preserves_rtl_and_the_other_parts_on_both_save_paths() {
    let package = Package::new().format(
        ARABIC,
        r#"<u val="doubleAccounting"/><vertAlign val="subscript"/><name val="Traditional Arabic"/><charset val="178"/>"#,
        r#"<patternFill patternType="darkDown"><fgColor rgb="FF223344"/><bgColor rgb="FFF0F0FF"/></patternFill>"#,
        r#"<border diagonalDown="1" outline="0"><right style="mediumDashDot"/><diagonal style="double"/><vertical style="thick"/><horizontal style="dotted"/></border>"#,
        r#"<alignment readingOrder="2" indent="4" shrinkToFit="1" textRotation="255" horizontal="distributed" vertical="justify"/>"#,
    );
    for forget in [false, true] {
        let mut wb = parse_bytes(&package.bytes(), Some("book.xlsx"), &Default::default()).unwrap();
        if forget {
            wb.forget_source();
        }
        let mut expected = wb.styles[1].clone();
        expected.font.bold = true;
        let mut session = jadawel_core::EditSession::from_workbook(wb);
        session
            .set_range_style(
                1,
                0,
                0,
                0,
                0,
                &jadawel_core::StylePatch {
                    bold: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(losses_on_save(session.workbook()).is_empty());
        let bytes = write_xlsx(session.workbook()).unwrap();
        let reopened = parse_bytes(&bytes, Some("book.xlsx"), &Default::default()).unwrap();
        let sheet = &reopened.sheets[1];
        assert!(sheet.right_to_left);
        let style = reopened.style(sheet.get_cell(0, 0).unwrap().style_id);
        assert_eq!(style, &expected);
        assert_eq!(style.alignment.reading_order, 2);
        assert_eq!(style.alignment.text_rotation, 255);
    }
}

#[test]
fn identically_spelled_rich_strings_keep_distinct_effects() {
    let cell = |r: u8, u: &str, script: &str| {
        format!(
            r#"<c r="A{r}" t="inlineStr"><is><r><rPr><rFont val="Traditional Arabic"/><u val="{u}"/><vertAlign val="{script}"/></rPr><t>عربي</t></r></is></c>"#
        )
    };
    let package = Package::new()
        .replace(
            ARABIC,
            r#"<c r="A1"><v>1</v></c>"#,
            &cell(1, "double", "superscript"),
        )
        .replace(
            ARABIC,
            r#"<c r="A2"><v>2</v></c>"#,
            &cell(2, "singleAccounting", "subscript"),
        );
    let mut wb = parse_bytes(&package.bytes(), Some("book.xlsx"), &Default::default()).unwrap();
    wb.forget_source();
    assert!(losses_on_save(&wb).is_empty());
    let bytes = write_xlsx(&wb).unwrap();
    let out = Package::read_all(&bytes);
    for value in [
        "double",
        "singleAccounting",
        "superscript",
        "subscript",
        "عربي",
    ] {
        assert!(out.text("xl/sharedStrings.xml").contains(value));
    }
    let again = parse_bytes(&bytes, Some("book.xlsx"), &Default::default()).unwrap();
    for row in 0..2 {
        assert_eq!(
            wb.sheets[1].get_cell(row, 0).unwrap().value,
            again.sheets[1].get_cell(row, 0).unwrap().value
        );
    }
}

#[test]
fn all_rotation_codes_and_reading_orders_survive_rebuilding() {
    let rotations: Vec<u16> = (0..=180).chain([255]).collect();
    let xfs:String=rotations.iter().map(|r|format!(r#"<xf fontId="0" fillId="0" borderId="0"><alignment textRotation="{r}" readingOrder="{}"/></xf>"#,r%3)).collect();
    let package = Package::new()
        .replace(
            "xl/styles.xml",
            r#"<cellXfs count="1">"#,
            r#"<cellXfs count="183">"#,
        )
        .before("xl/styles.xml", "</cellXfs>", &xfs);
    let mut wb = parse_bytes(&package.bytes(), Some("book.xlsx"), &Default::default()).unwrap();
    wb.forget_source();
    let saved = write_xlsx(&wb).unwrap();
    let again = parse_bytes(&saved, Some("book.xlsx"), &Default::default()).unwrap();
    for (idx, code) in rotations.into_iter().enumerate() {
        let a = again.styles[idx + 1].alignment;
        let expected = match code {
            91..=180 => 90 - code as i16,
            _ => code as i16,
        };
        assert_eq!(a.text_rotation, expected);
        assert_eq!(a.reading_order, (code % 3) as u8);
    }
}

#[test]
fn rebuilt_alignment_has_canonical_order_and_no_default_flags() {
    let out = roundtrip(
        "",
        "<patternFill patternType=\"none\"/>",
        "<border/>",
        r#"<alignment readingOrder="2" indent="2" shrinkToFit="1" wrapText="1" textRotation="135" vertical="top" horizontal="right"/>"#,
    );
    let xml = out.text("xl/styles.xml");
    assert!(xml.contains(r#"<alignment horizontal="right" vertical="top" textRotation="135" wrapText="1" indent="2" shrinkToFit="1" readingOrder="2"/>"#));
    assert!(!xml.contains(r#"readingOrder="0""#));
}

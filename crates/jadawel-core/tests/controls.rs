// SPDX-License-Identifier: MPL-2.0
mod package;
use jadawel_core::{
    layout::{DisplayCommand, GridLayout, Viewport},
    model::{HorizontalAlign, MergedRange},
    parse_bytes,
    text::MetricTextMeasurer,
    write::write_xlsx,
    CellValue, EditSession, SecurityLimits,
};
use package::{Package, SALES};

fn open(bytes: &[u8]) -> EditSession {
    EditSession::from_workbook(
        parse_bytes(bytes, Some("controls.xlsx"), &SecurityLimits::default()).unwrap(),
    )
}
#[test]
fn boolean_style_and_history_survive_both_save_paths() {
    for mut edit in [EditSession::new_blank(true), open(&Package::new().bytes())] {
        let area = MergedRange::clamped(0, 2, 1, 2);
        edit.set_checkboxes(0, area, true).unwrap();
        assert!(edit.undo());
        assert!(edit.workbook().sheets[0].get_cell(0, 2).is_none());
        assert!(edit.redo());
        let input = edit.style_patch("Input").unwrap();
        edit.set_range_style(0, 0, 2, 0, 2, &input).unwrap();
        edit.activate_control(0, 0, 2, false).unwrap();
        let bytes = write_xlsx(edit.workbook()).unwrap();
        let package = Package::read_all(&bytes);
        assert!(package
            .text("xl/featurePropertyBag/featurePropertyBag.xml")
            .contains("Checkbox"));
        assert!(package
            .text("xl/_rels/workbook.xml.rels")
            .contains("/FeaturePropertyBag"));
        let mut edit = open(&bytes);
        let wb = edit.workbook();
        let sheet = &wb.sheets[0];
        assert_eq!(sheet.get_cell(0, 2).unwrap().value, CellValue::Bool(true));
        assert_eq!(sheet.get_cell(1, 2).unwrap().value, CellValue::Bool(false));
        let list = GridLayout::for_editor(sheet).build_display_list(
            wb,
            sheet,
            &Viewport::default(),
            &MetricTextMeasurer,
        );
        let side = if sheet.right_to_left {
            HorizontalAlign::Right
        } else {
            HorizontalAlign::Left
        };
        assert!(list.commands.iter().any(|cmd|matches!(cmd,DisplayCommand::DrawText{text,h_align,..} if text.contains('☑') && *h_align==side)));
        edit.set_checkboxes(0, area, false).unwrap();
        let edit = open(&write_xlsx(edit.workbook()).unwrap());
        let wb = edit.workbook();
        assert!(wb.sheets[0].control(wb, 0, 2, false).is_none());
        assert_eq!(
            wb.sheets[0].get_cell(0, 2).unwrap().value,
            CellValue::Bool(true)
        );
    }
}

#[test]
fn vml_controls_write_the_link_and_recalculate() {
    let path = "xl/drawings/vmlDrawing1.vml";
    let mut xml = String::from(
        r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel">"#,
    );
    for (row, kind, extra) in [
        (0, "Drop", "<x:FmlaRange>$B$1:$B$3</x:FmlaRange>"),
        (1, "Radio", ""),
        (2, "Radio", ""),
        (3, "Spin", "<x:Inc>3</x:Inc><x:Max>5</x:Max>"),
        (4, "Checkbox", ""),
    ] {
        xml += &format!(
            r#"<v:shape id="s{row}"><x:ClientData ObjectType="{kind}"><x:Anchor>2,0,{row},0,3,0,{},0</x:Anchor><x:FmlaLink>$A$1</x:FmlaLink>{extra}</x:ClientData></v:shape>"#,
            row + 1
        );
    }
    xml += "</xml>";
    let bytes = Package::new()
        .part(
            path,
            "application/vnd.openxmlformats-officedocument.vmlDrawing",
            xml.clone(),
        )
        .link(SALES, "vml", "vmlDrawing", "../drawings/vmlDrawing1.vml")
        .before(SALES, "</worksheet>", r#"<legacyDrawing r:id="vml"/>"#)
        .bytes();
    let mut edit = open(&bytes);
    let wb = edit.workbook();
    for row in 0..5 {
        assert!(
            wb.sheets[0].control(wb, row, 2, false).is_some(),
            "expected a linked VML control at C{}",
            row + 1
        );
    }
    edit.set_cell_input(0, 0, 3, "=A1*2").unwrap();
    for (row, expected) in [(0, 2.), (1, 1.), (2, 2.), (3, 5.)] {
        edit.activate_control(0, row, 2, false).unwrap();
        let sheet = &edit.workbook().sheets[0];
        assert_eq!(
            sheet.get_cell(0, 0).unwrap().value,
            CellValue::Number(expected)
        );
        assert_eq!(
            sheet.get_cell(0, 3).unwrap().value,
            CellValue::Number(expected * 2.)
        );
    }
    edit.activate_control(0, 3, 2, true).unwrap();
    let wb = edit.workbook();
    let list = wb.sheets[0]
        .control(wb, 0, 2, false)
        .unwrap()
        .items(wb)
        .unwrap();
    assert_eq!(list.items[2].text, "30");
    edit.pick_control(0, 0, 2, 2).unwrap();
    assert_eq!(
        edit.workbook().sheets[0].get_cell(0, 3).unwrap().value,
        CellValue::Number(6.)
    );
    edit.activate_control(0, 4, 2, false).unwrap();
    assert_eq!(
        edit.workbook().sheets[0].get_cell(0, 0).unwrap().value,
        CellValue::Bool(false)
    );
    let saved = write_xlsx(edit.workbook()).unwrap();
    assert_eq!(Package::read_all(&saved).text(path), xml);
    let edit = open(&saved);
    assert!(edit.workbook().sheets[0]
        .control(edit.workbook(), 0, 2, false)
        .is_some());
}

// SPDX-License-Identifier: MPL-2.0
//! Whatever a save leaves out is named before saving. These saves do not start from the
//! opened file, so that they lose everything that Jadawel does not understand. See
//! `keep.rs` for the others.
mod package;

use jadawel_core::losses::{losses_on_save, ods_gaps, ods_omissions, LossKind as K};
use jadawel_core::{parse_bytes, write_xlsx, EditSession};
use package::{Package, ARABIC, SALES};

#[test]
fn protection_survives_an_edit_and_two_saves_with_or_without_the_source() {
    let package = Package::new()
        .format(SALES, PLAIN_FONT, PLAIN_FILL, PLAIN_BORDER, r#"<protection locked="0" hidden="1"/>"#)
        .replace(SALES, "<v>1</v>", "<f>2+3</f><v>5</v>")
        .after(SALES, "</sheetData>", r#"<sheetProtection sheet="1" password="ABCD"/><protectedRanges><protectedRange name="Team" sqref="D1:D5 F1" password="1234"/></protectedRanges>"#)
        .before("xl/workbook.xml","<sheets>",r#"<workbookProtection lockStructure="1" workbookPassword="ABCD" lockWindows="1"/>"#);
    for rebuild in [false, true] {
        let mut bytes = package.bytes();
        for _ in 0..2 {
            let mut book = parse_bytes(&bytes, Some("form.xlsx"), &Default::default()).unwrap();
            if rebuild {
                book.forget_source();
            }
            let sheet = &book.sheets[0];
            let cell = sheet.get_cell(0, 0).unwrap();
            let style = book.style(cell.style_id);
            assert!(sheet.protected && style.unlocked && style.hidden_formula);
            assert!(cell.formula.is_some());
            assert!(sheet.hides_formula(&book, cell));
            assert!(sheet.find_cells("2+3", &book).is_empty());
            let mut edit = EditSession::from_workbook(book);
            assert!(edit.set_cell_input(0, 0, 1, "7").is_err());
            assert!(edit.set_cell_input(0, 0, 2, "7").is_err());
            assert!(edit.rename_sheet(0, "Other").is_err());
            assert!(edit.add_sheet("New", false).is_err());
            assert!(edit.delete_sheet(0).is_err());
            assert!(edit.copy_sheet(0, None).is_err());
            assert!(edit.move_sheet(0, 1).is_err());
            assert!(edit.hide_sheet(0).is_err());
            assert!(!edit.can_undo());
            edit.set_cell_input(0, 0, 0, "=3+4").unwrap();
            edit.set_cell_input(1, 0, 1, "8").unwrap();
            bytes = write_xlsx(edit.workbook()).unwrap();
            let saved = Package::read(&bytes);
            for (path, tag, key, value) in [
                (SALES, "sheetProtection", "password", "ABCD"),
                (SALES, "protectedRange", "sqref", "D1:D5 F1"),
                (SALES, "protectedRange", "password", "1234"),
                (
                    "xl/workbook.xml",
                    "workbookProtection",
                    "workbookPassword",
                    "ABCD",
                ),
                ("xl/workbook.xml", "workbookProtection", "lockWindows", "1"),
            ] {
                let doc = roxmltree::Document::parse(saved.text(path)).unwrap();
                assert!(doc
                    .descendants()
                    .any(|n| n.has_tag_name(tag) && n.attribute(key) == Some(value)));
            }
        }
    }
}

#[test]
fn protected_blank_cells_inherit_row_and_column_styles_unless_explicitly_locked() {
    let file = Package::new()
        .format(
            SALES,
            PLAIN_FONT,
            PLAIN_FILL,
            PLAIN_BORDER,
            r#"<protection locked="false"/>"#,
        )
        .before(
            SALES,
            "<sheetData>",
            r#"<cols><col min="3" max="3" style="1"/></cols>"#,
        )
        .replace(
            SALES,
            r#"<row r="2">"#,
            r#"<row r="2" s="1" customFormat="1">"#,
        )
        .before(
            SALES,
            r#"</row><row r="2" s="1" customFormat="1">"#,
            r#"<c r="C1" s="0"/>"#,
        )
        .after(SALES, "</sheetData>", r#"<sheetProtection sheet="true"/>"#);
    let mut session = open(&file);
    for _ in 0..2 {
        assert!(session.set_cell_input(0, 0, 2, "locked").is_err());
        assert!(session.clear_range(0, 0, 0, 1, 2).is_err());
        assert!(!session.can_undo());
        session.set_cell_input(0, 1, 1, "42").unwrap();
        session.set_cell_input(0, 2, 2, "24").unwrap();
        session = reopen(&write_xlsx(session.workbook()).unwrap());
    }
}

#[test]
fn disabled_protection_does_not_hide_or_block_and_style_flags_survive() {
    let file = Package::new()
        .format(
            SALES,
            PLAIN_FONT,
            PLAIN_FILL,
            PLAIN_BORDER,
            r#"<protection hidden="true"/>"#,
        )
        .replace(SALES, "<v>1</v>", "<f>2+3</f><v>5</v>")
        .after(
            SALES,
            "</sheetData>",
            r#"<sheetProtection sheet="0" password="ABCD"/>"#,
        )
        .before(
            "xl/workbook.xml",
            "<sheets>",
            r#"<workbookProtection lockStructure="0" lockWindows="1"/>"#,
        );
    let mut session = reopen(&write_xlsx(open(&file).workbook()).unwrap());
    let book = session.workbook();
    let sheet = &book.sheets[0];
    let cell = sheet.get_cell(0, 0).unwrap();
    assert!(book.style(cell.style_id).hidden_formula);
    assert!(!sheet.hides_formula(book, cell));
    session.set_cell_input(0, 0, 0, "7").unwrap();
    session.rename_sheet(0, "Other").unwrap();
}

const PLAIN_FONT: &str = r#"<sz val="11"/><name val="Calibri"/>"#;
const PLAIN_FILL: &str = r#"<patternFill patternType="none"/>"#;
const PLAIN_BORDER: &str = "<border><left/><right/><top/><bottom/><diagonal/></border>";

fn open(package: &Package) -> EditSession {
    reopen(&package.bytes())
}

fn reopen(bytes: &[u8]) -> EditSession {
    let mut wb = parse_bytes(bytes, Some("book.xlsx"), &Default::default()).unwrap();
    wb.forget_source();
    EditSession::from_workbook(wb)
}

fn losses(session: &EditSession) -> Vec<(K, Vec<usize>)> {
    losses_on_save(session.workbook())
        .into_iter()
        .map(|loss| (loss.kind, loss.sheets))
        .collect()
}

/// What the workbook loses, as `Kind` or `Kind on sheets`.
fn check(package: Package, expected: &[(K, &[usize])], what: &str) {
    let session = open(&package);
    let expected: Vec<_> = expected.iter().map(|(k, s)| (*k, s.to_vec())).collect();
    assert_eq!(losses(&session), expected, "{what}");
    // What opens can be saved, and the new file has nothing left to lose.
    let saved = write_xlsx(session.workbook()).expect(what);
    let again = reopen(&saved);
    assert_eq!(losses(&again), [], "after saving: {what}");
}

/// `xml` in the Arabic sheet, right after the element that ends with `at`.
fn in_sheet(at: &str, xml: &str) -> Package {
    Package::new().after(ARABIC, at, xml)
}

fn after_cells(xml: &str) -> Package {
    in_sheet("</sheetData>", xml)
}

fn extension(content: &str) -> String {
    format!(
        r#"<extLst><ext uri="{{0}}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main" xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main">{content}</ext></extLst>"#
    )
}

const SPARKLINES: &str = "<x14:sparklineGroups><x14:sparklineGroup><x14:sparklines><x14:sparkline><xm:f>Sales!A1:B1</xm:f><xm:sqref>D1</xm:sqref></x14:sparkline></x14:sparklines></x14:sparklineGroup></x14:sparklineGroups>";

#[test]
fn a_plain_workbook_loses_nothing() {
    check(Package::new(), &[], "plain");
}

#[test]
fn scenario_losses_distinguish_native_inputs_from_unsupported_content() {
    let plan = r#"<scenario name="Best" count="1" comment="ممتاز"><inputCells r="A1" val="5"/></scenario>"#;
    let xml = format!("<scenarios>{plan}</scenarios>");
    let session = open(&after_cells(&xml));
    assert!(losses(&session).is_empty());
    let scenarios = &session.workbook().sheets[1].scenarios;
    assert_eq!(scenarios.len(), 1);
    assert_eq!(scenarios[0].inputs, [((0, 0), "5".to_string())]);
    assert_eq!(scenarios[0].comment, "ممتاز");
    let saved = reopen(&write_xlsx(session.workbook()).unwrap());
    assert_eq!(&saved.workbook().sheets[1].scenarios, scenarios);
    assert!(losses(&saved).is_empty());
    assert!(jadawel_core::losses::ods_omissions(session.workbook()).contains(&K::Scenarios));

    for xml in [
        format!(r#"<scenarios current="0">{plan}</scenarios>"#),
        xml.replace(r#"val="5""#, r#"val="5" numFmtId="4""#),
        format!(r#"<scenarios>{plan}<scenario name="Empty"/></scenarios>"#),
        xml.replace(r#"count="1""#, r#"count="2""#),
        xml.replace(r#"r="A1""#, r#"r="A0""#),
    ] {
        check(after_cells(&xml), &[(K::Scenarios, &[1])], &xml);
    }
}

#[test]
fn moving_inputs_preserves_excel_scenario_settings_until_a_definition_is_edited() {
    let xml = r#"<scenarios current="0"><scenario name="Best" count="1"><inputCells r="A1" val="5" numFmtId="4"/></scenario></scenarios>"#;
    let package = after_cells(xml);
    let mut edit =
        EditSession::open(&package.bytes(), Some("book.xlsx"), &Default::default()).unwrap();
    edit.insert_rows(1, 0, 1).unwrap();
    assert!(losses(&edit).is_empty());
    let saved = Package::read(&write_xlsx(edit.workbook()).unwrap());
    assert!(saved.text(ARABIC).contains(&xml.replace("A1", "A2")));
    let mut plan = edit.workbook().sheets[1].scenarios[0].clone();
    plan.comment = "Edited".into();
    edit.save_scenario(1, Some(0), plan).unwrap();
    assert_eq!(losses(&edit), [(K::Scenarios, vec![1])]);
    let again = reopen(&write_xlsx(edit.workbook()).unwrap());
    assert!(losses(&again).is_empty());
    assert_eq!(again.workbook().sheets[1].scenarios[0].comment, "Edited");
}

#[test]
fn each_element_of_a_sheet_that_is_lost_is_named_with_its_sheet() {
    let rule = r#"<conditionalFormatting sqref="A1"><cfRule type="expression" priority="1"><formula>A1&gt;0</formula></cfRule></conditionalFormatting>"#;
    for (xml, kind) in [
        (r#"<sheetCalcPr fullCalcOnLoad="1"/>"#, None),
        (r#"<sheetProtection sheet="1"/>"#, None),
        (
            r#"<protectedRanges><protectedRange sqref="A1" name="Team"/></protectedRanges>"#,
            None,
        ),
        (
            r#"<scenarios><scenario name="Best"/></scenarios>"#,
            Some(K::Scenarios),
        ),
        (
            r#"<dataConsolidate function="sum"/>"#,
            Some(K::Consolidation),
        ),
        (
            r#"<customSheetViews><customSheetView guid="{0}"/></customSheetViews>"#,
            Some(K::CustomViews),
        ),
        (r#"<phoneticPr fontId="0"/>"#, None),
        (rule, Some(K::ConditionalFormatting)),
        (
            r#"<dataValidations count="1"><dataValidation type="list" sqref="A1"><formula1>"a,b"</formula1></dataValidation></dataValidations>"#,
            Some(K::DataValidation),
        ),
        (
            r#"<hyperlinks><hyperlink ref="A1" location="Sales!A1"/></hyperlinks>"#,
            None,
        ),
        (r#"<printOptions gridLines="1"/>"#, None),
        (
            r#"<pageMargins left="1" right="1" top="1" bottom="1" header="0.3" footer="0.3"/>"#,
            None,
        ),
        (r#"<pageSetup paperSize="9"/>"#, None),
        ("<headerFooter/>", None),
        (
            "<headerFooter><oddHeader>&amp;Cتقرير</oddHeader></headerFooter>",
            None,
        ),
        (
            r#"<rowBreaks count="1"><brk id="4" man="1"/></rowBreaks>"#,
            None,
        ),
        (
            r#"<colBreaks count="1"><brk id="1" man="1"/></colBreaks>"#,
            None,
        ),
        (
            r#"<cellWatches><cellWatch r="A1"/></cellWatches>"#,
            Some(K::Watches),
        ),
        (
            r#"<ignoredErrors><ignoredError sqref="A1" numberStoredAsText="1"/></ignoredErrors>"#,
            Some(K::IgnoredErrors),
        ),
        (r#"<somethingNew/>"#, Some(K::Other)),
        (
            r#"<x:pageMargins xmlns:x="urn:elsewhere"/>"#,
            Some(K::Other),
        ),
    ] {
        let expected: Vec<(K, &[usize])> = kind.into_iter().map(|k| (k, &[1][..])).collect();
        check(after_cells(xml), &expected, xml);
    }
}

#[test]
fn extensions_of_a_sheet_are_named() {
    for (content, kind) in [
        (SPARKLINES, K::Sparklines),
        (
            r#"<x14:conditionalFormattings><x14:conditionalFormatting/></x14:conditionalFormattings>"#,
            K::ConditionalFormatting,
        ),
        (
            r#"<x14:dataValidations count="1"><x14:dataValidation/></x14:dataValidations>"#,
            K::DataValidation,
        ),
        ("<x14:slicerList/>", K::Slicers),
        ("<x14:invented/>", K::Other),
        ("", K::Other),
    ] {
        check(after_cells(&extension(content)), &[(kind, &[1])], content);
    }
}

#[test]
fn extensions_beside_a_filter_are_kept_until_the_cells_move() {
    let filter = r#"<autoFilter ref="A1:B10"/>"#;
    let package = after_cells(&format!("{filter}{}", extension(SPARKLINES)));
    check(package.clone(), &[], "filter");
    let saved = write_xlsx(open(&package).workbook()).unwrap();
    assert!(Package::read(&saved)
        .text(ARABIC)
        .contains("sparklineGroups"));

    // The small chart would show the wrong cells after this.
    let mut session = open(&package);
    session.insert_rows(1, 0, 1).unwrap();
    assert_eq!(losses(&session), [(K::Sparklines, vec![1])]);
    let saved = write_xlsx(session.workbook()).unwrap();
    assert!(!Package::read(&saved)
        .text(ARABIC)
        .contains("sparklineGroups"));
    assert!(session.undo());
    assert_eq!(losses(&session), []);

    // This one leads to a part that is not written.
    let list = r#"<x14:slicerList><x14:slicer r:id="rId1"/></x14:slicerList>"#;
    check(
        after_cells(&format!("{filter}{}", extension(list))),
        &[(K::Slicers, &[1])],
        "slicer",
    );
}

#[test]
fn settings_of_sheets_rows_and_columns_are_named() {
    let start = "<sheetViews>";
    let properties = |xml: &str| Package::new().before(ARABIC, start, xml);
    let views: &[(&str, Option<K>)] = &[
        (r#"zoomScale="100" zoomScaleNormal="100""#, None),
        (r#"tabSelected="1" topLeftCell="C5""#, None),
        (r#"zoomScale="85" zoomScaleNormal="85""#, None),
        (r#"view="pageLayout""#, None),
        (r#"showZeros="0""#, None),
        (r#"showRowColHeaders="false""#, None),
        (r#"invented="1""#, Some(K::Other)),
    ];
    for (attributes, kind) in views {
        let package =
            Package::new().replace(ARABIC, "<sheetView ", &format!("<sheetView {attributes} "));
        let expected: Vec<(K, &[usize])> = kind.iter().map(|k| (*k, &[1][..])).collect();
        check(package, &expected, attributes);
    }
    for (xml, kind) in [
        (r#"<sheetPr><tabColor rgb="FF00FF00"/></sheetPr>"#, None),
        (
            r#"<sheetPr codeName="Sheet2"><outlinePr summaryBelow="1"/><pageSetUpPr/></sheetPr>"#,
            None,
        ),
        (r#"<sheetPr><outlinePr summaryBelow="0"/></sheetPr>"#, None),
        (r#"<sheetPr><pageSetUpPr fitToPage="1"/></sheetPr>"#, None),
        (
            r#"<sheetPr><pageSetUpPr autoPageBreaks="0"/></sheetPr>"#,
            None,
        ),
        (r#"<dimension ref="A1:B10"/>"#, None),
    ] {
        let expected: Vec<(K, &[usize])> = kind.into_iter().map(|k| (k, &[1][..])).collect();
        check(properties(xml), &expected, xml);
    }
    for (pane, kind) in [
        (
            r#"<pane xSplit="1" topLeftCell="B1" state="frozen"/>"#,
            None::<K>,
        ),
        (r#"<pane xSplit="2000" topLeftCell="B1"/>"#, None),
    ] {
        let package = Package::new().replace(
            ARABIC,
            r#"workbookViewId="0"/>"#,
            &format!(
                r#"workbookViewId="0">{pane}<selection activeCell="B2" sqref="B2"/></sheetView>"#
            ),
        );
        let expected: Vec<(K, &[usize])> = kind.into_iter().map(|k| (k, &[1][..])).collect();
        check(package, &expected, pane);
    }
    for (xml, kind) in [
        (r#"<col min="1" max="2" width="12" customWidth="1"/>"#, None),
        (
            r#"<col min="1" max="2" width="12" outlineLevel="1"/>"#,
            None,
        ),
        (r#"<col min="3" max="16384" width="9" hidden="1"/>"#, None),
    ] {
        let package = Package::new().before(ARABIC, "<sheetData>", &format!("<cols>{xml}</cols>"));
        let expected: Vec<(K, &[usize])> = kind.into_iter().map(|k| (k, &[1][..])).collect();
        check(package, &expected, xml);
    }
    check(
        Package::new().replace(
            ARABIC,
            r#"defaultRowHeight="15""#,
            r#"defaultRowHeight="15" zeroHeight="1""#,
        ),
        &[],
        "rows hidden by default",
    );
    check(
        Package::new().replace(ARABIC, r#"<row r="3">"#, r#"<row r="3" outlineLevel="1">"#),
        &[],
        "grouped row",
    );
}

#[test]
fn what_cells_lose_is_named() {
    let cell = r#"<c r="A2"><v>2</v></c>"#;
    for (xml, kind) in [
        (
            r#"<c r="A2" cm="1"><f t="array" ref="A2:A3">B2:B3</f><v>2</v></c>"#,
            K::SpilledFormulas,
        ),
        (
            r#"<c r="A2" t="e" vm="1"><v>#VALUE!</v></c>"#,
            K::RichValues,
        ),
        (
            r#"<c r="A2"><f t="dataTable" ref="A2:A3" dt2D="0" dtr="0" r1="B1"/><v>2</v></c>"#,
            K::WhatIfTables,
        ),
        (
            r#"<c r="A2" t="inlineStr"><is><t>東京</t><rPh sb="0" eb="2"><t>とうきょう</t></rPh></is></c>"#,
            K::Phonetic,
        ),
        (r#"<c r="A2"><v>2</v><extLst/></c>"#, K::Other),
    ] {
        check(
            Package::new().replace(SALES, cell, xml),
            &[(kind, &[0])],
            xml,
        );
    }
}

#[test]
fn formats_are_named_for_the_sheets_that_use_them() {
    let protect = |rest| Package::new().format(ARABIC, PLAIN_FONT, PLAIN_FILL, PLAIN_BORDER, rest);
    let font = |xml: &str| {
        let xml = format!("{xml}{PLAIN_FONT}");
        Package::new().format(ARABIC, &xml, PLAIN_FILL, PLAIN_BORDER, "")
    };
    let fill = |xml| Package::new().format(ARABIC, PLAIN_FONT, xml, PLAIN_BORDER, "");
    let border = |xml| Package::new().format(ARABIC, PLAIN_FONT, PLAIN_FILL, xml, "");
    for (package, kind, what) in [
        (protect(""), None, "plain"),
        (protect(r#"<protection locked="0"/>"#), None, "unlocked"),
        (
            protect(r#"<protection hidden="1"/>"#),
            None,
            "hidden formula",
        ),
        (
            protect(r#"<alignment horizontal="center" wrapText="1"/>"#),
            None,
            "centre",
        ),
        (protect(r#"<alignment shrinkToFit="1"/>"#), None, "shrink"),
        (
            protect(r#"<alignment horizontal="centerContinuous"/>"#),
            None,
            "centre across",
        ),
        (font("<b/><u/>"), None, "underline"),
        (font(r#"<u val="double"/>"#), None, "double underline"),
        (font(r#"<vertAlign val="subscript"/>"#), None, "subscript"),
        (font("<shadow/>"), None, "shadow"),
        (font(r#"<shadow val="0"/>"#), None, "no shadow"),
        (font("<invented/>"), Some(K::Other), "unknown font element"),
        (
            fill(r#"<patternFill patternType="solid"><fgColor rgb="FFFF0000"/></patternFill>"#),
            None,
            "solid",
        ),
        (
            fill(r#"<patternFill patternType="darkGrid"/>"#),
            None,
            "pattern",
        ),
        (fill(r#"<gradientFill degree="90"/>"#), None, "gradient"),
        (
            border(r#"<border><left style="thin"/><diagonal style="thin"/></border>"#),
            None,
            "diagonal that is not shown",
        ),
        (
            border(r#"<border diagonalUp="1"><left/><diagonal style="thin"/></border>"#),
            None,
            "diagonal",
        ),
        (
            border(r#"<border><left style="mediumDashDot"/></border>"#),
            None,
            "dash dot",
        ),
    ] {
        let expected: Vec<(K, &[usize])> = kind.into_iter().map(|k| (k, &[1][..])).collect();
        check(package, &expected, what);
    }
    check(
        Package::new().before(
            "xl/styles.xml",
            "</cellStyles>",
            r#"<cellStyle name="Good" xfId="0" builtinId="26"/>"#,
        ),
        &[],
        "named style",
    );
    check(
        Package::new().before(
            "xl/styles.xml",
            "</cellStyles>",
            r#"<cellStyle name="Missing format" xfId="99"/>"#,
        ),
        &[(K::NamedStyles, &[])],
        "named style without a matching format",
    );
}

#[test]
fn settings_of_the_workbook_are_named() {
    let names = |attributes: &str, name: &str| {
        format!(
            r#"<definedNames><definedName name="{name}" {attributes}>Sales!$A$1</definedName></definedNames>"#
        )
    };
    let before = |xml: &str| Package::new().before("xl/workbook.xml", "<sheets>", xml);
    let after = |xml: &str| Package::new().after("xl/workbook.xml", "</sheets>", xml);
    for (package, kind, what) in [
        (
            before(
                r#"<fileVersion appName="xl"/><workbookPr/><workbookProtection/><bookViews><workbookView xWindow="0" activeTab="1"/></bookViews>"#,
            ),
            None,
            "ordinary",
        ),
        (
            before(r#"<workbookProtection lockStructure="1"/>"#),
            None,
            "protection",
        ),
        (
            before(r#"<fileSharing readOnlyRecommended="1"/>"#),
            Some(K::WorkbookProtection),
            "read only",
        ),
        (
            before(r#"<bookViews><workbookView showSheetTabs="0"/></bookViews>"#),
            Some(K::View),
            "no tabs",
        ),
        (
            after(r#"<calcPr calcId="191029" fullCalcOnLoad="1"/>"#),
            None,
            "calculation as usual",
        ),
        (
            after(r#"<calcPr calcMode="manual"/>"#),
            None,
            "manual calculation",
        ),
        (
            after(r#"<calcPr iterate="1"/>"#),
            None,
            "repeated calculation",
        ),
        (after(&names("", "Total")), None, "name"),
        (
            after(&names(r#"hidden="1""#, "_xlnm._FilterDatabase")),
            None,
            "Excel's own name",
        ),
        (after(&names(r#"hidden="1""#, "Total")), None, "hidden name"),
        (
            after(&names(r#"comment="Net""#, "Total")),
            None,
            "name with a note",
        ),
        (
            after(&names(
                r#"description="Total sales" help="details" customMenu="Menu" statusBar="Ready" publishToServer="1" workbookParameter="1""#,
                "Total",
            )),
            None,
            "preserved name attributes",
        ),
        (after("<invented/>"), Some(K::Other), "unknown"),
    ] {
        let expected: Vec<(K, &[usize])> = kind.into_iter().map(|k| (k, &[][..])).collect();
        check(package, &expected, what);
    }
}

#[test]
fn a_hidden_name_is_still_hidden_in_a_new_file() {
    let names = r#"<definedNames><definedName name="Secret" hidden="1">Sales!$A$1</definedName><definedName name="Own" localSheetId="0" hidden="true">Sales!$A$2</definedName><definedName name="Seen">Sales!$A$3</definedName></definedNames>"#;
    let mut session = open(&Package::new().after("xl/workbook.xml", "</sheets>", names));
    for _ in 0..2 {
        let saved = write_xlsx(session.workbook()).unwrap();
        let package = Package::read(&saved);
        let doc = roxmltree::Document::parse(package.text("xl/workbook.xml")).unwrap();
        let names = doc.descendants().filter(|n| n.has_tag_name("definedName"));
        let mut hidden: Vec<_> = names
            .filter(|n| n.attribute("hidden") == Some("1"))
            .filter_map(|n| n.attribute("name"))
            .collect();
        hidden.sort_unstable();
        assert_eq!(hidden, ["Own", "Secret"]);
        session = reopen(&saved);
    }
}

/// An OpenDocument file from here only has the names themselves and what they stand for.
#[test]
fn an_open_document_has_no_details_of_names() {
    let lost = |attributes: &str| {
        let xml = format!(
            r#"<definedNames><definedName name="Rate" {attributes}>Sales!$A$1</definedName></definedNames>"#
        );
        let package = Package::new().after("xl/workbook.xml", "</sheets>", &xml);
        ods_omissions(open(&package).workbook()).contains(&K::Names)
    };
    for scope in ["", r#"localSheetId="0""#] {
        assert!(!lost(scope), "{scope}");
        assert!(!lost(&format!(r#"{scope} comment="""#)), "{scope}");
        for detail in [
            r#"hidden="1""#,
            r#"comment="note""#,
            r#"description="what it is""#,
            r#"help="topic""#,
            r#"statusBar="ready""#,
        ] {
            assert!(lost(&format!("{scope} {detail}")), "{scope} {detail}");
        }
    }
    // Excel hides this one itself, for a filter that has a line of its own.
    let filter = r#"<definedNames><definedName name="_xlnm._FilterDatabase" localSheetId="0" hidden="1">Sales!$A$1:$B$2</definedName></definedNames>"#;
    let package = Package::new().after("xl/workbook.xml", "</sheets>", filter);
    assert!(!ods_omissions(open(&package).workbook()).contains(&K::Names));
    // These are about the page, and hiding them is a detail like that of any other name.
    for (name, cells) in [
        ("_xlnm.Print_Area", "Sales!$A$1:$B$2"),
        ("_xlnm.Print_Titles", "Sales!$1:$1"),
    ] {
        for (hidden, is_detail) in [("", false), (r#"hidden="1""#, true)] {
            let xml = format!(
                r#"<definedNames><definedName name="{name}" localSheetId="0" {hidden}>{cells}</definedName></definedNames>"#
            );
            let package = Package::new().after("xl/workbook.xml", "</sheets>", &xml);
            let s = open(&package);
            let kinds = ods_omissions(s.workbook());
            assert_eq!(kinds.contains(&K::Names), is_detail, "{name} {hidden}");
            assert!(ods_gaps(s.workbook()).page_setup, "{name} {hidden}");
        }
    }
}

/// Excel writes some settings of the page into every file, which nobody chose.
#[test]
fn an_open_document_has_no_page_setup() {
    let lost = |xml: &str| ods_gaps(open(&after_cells(xml)).workbook()).page_setup;
    for xml in [
        "",
        r#"<pageMargins left="0.7" right="0.7" top="0.75" bottom="0.75" header="0.3" footer="0.3"/>"#,
        r#"<pageSetup paperSize="9" orientation="portrait"/>"#,
        "<headerFooter/>",
        r#"<headerFooter alignWithMargins="1"/>"#,
        r#"<printOptions gridLines="0"/>"#,
    ] {
        assert!(!lost(xml), "{xml}");
    }
    for xml in [
        r#"<pageMargins left="1" right="0.7" top="0.75" bottom="0.75" header="0.3" footer="0.3"/>"#,
        r#"<pageSetup orientation="landscape"/>"#,
        r#"<pageSetup paperSize="8"/>"#,
        r#"<pageSetup scale="80"/>"#,
        r#"<pageSetup blackAndWhite="1"/>"#,
        r#"<pageSetup copies="2"/>"#,
        r#"<printOptions gridLines="1"/>"#,
        r#"<headerFooter alignWithMargins="0"/>"#,
        "<headerFooter><oddHeader>&amp;Cتقرير</oddHeader></headerFooter>",
        r#"<rowBreaks count="1"><brk id="4" man="1"/></rowBreaks>"#,
        r#"<colBreaks count="1"><brk id="1" man="1"/></colBreaks>"#,
    ] {
        assert!(lost(xml), "{xml}");
    }
}

#[test]
fn parts_of_a_sheet_are_named_with_the_sheet() {
    for (kind, target, loss) in [
        ("comments", "comments1.xml", K::Comments),
        (
            "http://schemas.microsoft.com/office/2017/10/relationships/threadedComment",
            "threadedComments/threadedComment1.xml",
            K::Comments,
        ),
        ("pivotTable", "pivotTables/pivotTable1.xml", K::PivotTables),
        (
            "http://schemas.microsoft.com/office/2007/relationships/slicer",
            "slicers/slicer1.xml",
            K::Slicers,
        ),
        (
            "printerSettings",
            "printerSettings/printerSettings1.bin",
            K::PrinterSettings,
        ),
        ("oleObject", "embeddings/oleObject1.bin", K::EmbeddedObjects),
        ("ctrlProp", "ctrlProps/ctrlProp1.xml", K::Controls),
        ("invented", "invented/part1.xml", K::Other),
    ] {
        let package = Package::new()
            .part(&format!("xl/{target}"), "application/octet-stream", "<x/>")
            .link(ARABIC, "rId1", kind, &format!("../{target}"));
        check(package, &[(loss, &[1])], target);
    }
}

#[test]
fn a_note_and_its_old_drawing_are_one_loss() {
    let package = after_cells(r#"<legacyDrawing r:id="rId1"/>"#)
        .part("xl/comments1.xml", "comments", "<comments/>")
        .part(
            "xl/drawings/vmlDrawing1.vml",
            "application/vnd.openxmlformats-officedocument.vmlDrawing",
            "<xml/>",
        )
        .link(ARABIC, "rId1", "vmlDrawing", "../drawings/vmlDrawing1.vml")
        .link(ARABIC, "rId2", "comments", "../comments1.xml");
    check(package, &[(K::Comments, &[1])], "note");
}

#[test]
fn parts_of_the_workbook_are_named() {
    for (path, loss) in [
        ("xl/calcChain.xml", None),
        ("docProps/thumbnail.jpeg", None),
        ("xl/vbaProject.bin", Some(K::Macros)),
        ("_xmlsignatures/sig1.xml", Some(K::Signature)),
        ("customXml/item1.xml", Some(K::CustomXml)),
        ("xl/theme/theme1.xml", None),
        ("xl/theme/theme2.xml", Some(K::Theme)),
        ("xl/externalLinks/externalLink1.xml", Some(K::ExternalLinks)),
        ("xl/connections.xml", Some(K::DataConnections)),
        ("xl/richData/rdrichvalue.xml", Some(K::RichValues)),
        ("xl/revisions/revisionLog1.xml", Some(K::ChangeHistory)),
        ("xl/activeX/activeX1.xml", Some(K::Controls)),
        ("xl/media/image1.png", Some(K::Drawings)),
        ("xl/invented.xml", Some(K::Other)),
        ("somewhere/else.bin", Some(K::Other)),
    ] {
        let package = Package::new().part(path, "application/octet-stream", "<x/>");
        let expected: Vec<(K, &[usize])> = loss.into_iter().map(|k| (k, &[][..])).collect();
        check(package, &expected, path);
    }
}

#[test]
fn a_deleted_sheet_takes_its_losses_along() {
    let mut session = open(&after_cells(
        r#"<cellWatches><cellWatch r="A1"/></cellWatches>"#,
    ));
    session.rename_sheet(1, "تقرير").unwrap();
    assert_eq!(losses(&session), [(K::Watches, vec![1])]);
    session.delete_sheet(1).unwrap();
    assert_eq!(losses(&session), []);
    assert!(session.undo());
    assert_eq!(losses(&session), [(K::Watches, vec![1])]);
}

/// The rules in `losses.rs` say what the writer keeps. Compare them with what it does:
/// whatever is in a file and not in its copy has to be named, or be known not to matter.
#[test]
fn every_element_the_writer_drops_is_named_or_does_not_matter() {
    // Made again, without a meaning of their own, or written in another way.
    let fine = [
        "dimension",
        "selection",
        "family",
        "scheme",
        "cellStyleXfs",
        "cellStyles",
        "cellStyle",
        "calcPr",
        "fileVersion",
        "bookViews",
        "workbookView",
        "workbookPr",
        "workbookProtection",
        "colors",
        "indexedColors",
        "rgbColor",
        "outlinePr",
        "pageSetUpPr",
        "sheetPr",
        "definedNames",
        "numFmts",
        "charset",
        // An empty list.
        "dxfs",
        // Text inside a cell moves to the shared strings.
        "is",
        "t",
    ];
    let named = |kind: K| -> &[&str] {
        match kind {
            K::ConditionalFormatting => &["conditionalFormatting", "cfRule", "formula"],
            K::Links => &["hyperlinks", "hyperlink"],
            K::Comments => &["legacyDrawing"],
            _ => &[],
        }
    };
    let elements = |package: &Package| {
        let mut found = std::collections::BTreeSet::new();
        for (path, data) in &package.parts {
            let own = ["xl/workbook.xml", "xl/styles.xml"].contains(&path.as_str())
                || path.starts_with("xl/worksheets/sheet");
            if own {
                let doc = roxmltree::Document::parse(std::str::from_utf8(data).unwrap()).unwrap();
                let names = doc.descendants().filter(|n| n.is_element());
                found.extend(names.map(|n| n.tag_name().name().to_owned()));
            }
        }
        found
    };
    let tests = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");
    let mut files = 0;
    let mut unnamed = Vec::new();
    for folder in ["fixtures", "filters"] {
        for entry in std::fs::read_dir(format!("{tests}/{folder}")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "xlsx") {
                continue;
            }
            files += 1;
            let source = std::fs::read(&path).unwrap();
            let session = reopen(&source);
            let saved = write_xlsx(session.workbook()).unwrap();
            let mut dropped = elements(&Package::read(&source));
            let kept = elements(&Package::read(&saved));
            dropped.retain(|name| !kept.contains(name) && !fine.contains(&name.as_str()));
            for (kind, _) in losses(&session) {
                dropped.retain(|name| !named(kind).contains(&name.as_str()));
            }
            if !dropped.is_empty() {
                unnamed.push(format!("{}: {dropped:?}", path.display()));
            }
        }
    }
    assert!(files > 10);
    assert!(unnamed.is_empty(), "{}", unnamed.join("\n"));
}

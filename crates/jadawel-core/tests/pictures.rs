// SPDX-License-Identifier: MPL-2.0
//! Pictures over the cells and in them: where they are, how they look, and that a save keeps
//! their files as they were.
mod package;

use std::io::{Cursor, Write};

use jadawel_core::layout::{DisplayCommand, GridLayout, Rect, Viewport};
use jadawel_core::model::{HorizontalAlign, MergedRange, VerticalAlign};
use jadawel_core::picture::{InCell, Picture};
use jadawel_core::{
    parse_bytes, write_xlsx, Clip, EditSession, MetricTextMeasurer, PasteMode, Workbook,
};
use package::{Package, ARABIC, MAIN, REL, SALES};

const DRAWING: &str = "xl/drawings/drawing1.xml";
const DRAWING_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawing+xml";
const NAMES: &str = r#"xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:asvg="http://schemas.microsoft.com/office/drawing/2016/SVG/main""#;
/// Nobody looks into them here.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nthe first picture";
const SVG: &[u8] = b"<svg xmlns='http://www.w3.org/2000/svg'/>";
/// A pixel in the unit of the file.
const PX: u32 = 9525;

fn open(package: &Package) -> EditSession {
    EditSession::open(&package.bytes(), Some("book.xlsx"), &Default::default()).unwrap()
}

/// A `pic` with this in its properties, its `blip`, behind it, and in its `xfrm`.
fn pic([hidden, blip, cut, place]: [&str; 4]) -> String {
    format!(
        r#"<xdr:pic><xdr:nvPicPr><xdr:cNvPr id="2" name="Picture 1" descr="A red boat"{hidden}/><xdr:cNvPicPr/></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="rId1">{blip}</a:blip>{cut}<a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr><a:xfrm{place}><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic><xdr:clientData/>"#
    )
}

fn corner(name: &str, col: u32, dx: u32, row: u32, dy: u32) -> String {
    let (dx, dy) = (dx * PX, dy * PX);
    format!("<xdr:{name}><xdr:col>{col}</xdr:col><xdr:colOff>{dx}</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>{dy}</xdr:rowOff></xdr:{name}>")
}

/// From 10 pixels in B2 to 5 pixels in D4.
fn two_cells(pic: &str) -> String {
    let (from, to) = (corner("from", 1, 10, 1, 4), corner("to", 3, 5, 3, 6));
    format!("<xdr:twoCellAnchor>{from}{to}{pic}</xdr:twoCellAnchor>")
}

fn with_drawing(sheet: &str, anchors: &str) -> Package {
    let xml = format!(r#"<xdr:wsDr {NAMES} xmlns:r="{REL}">{anchors}</xdr:wsDr>"#);
    Package::new()
        .part("xl/media/image1.png", "image/png", PNG)
        .part("xl/media/image2.svg", "image/svg+xml", SVG)
        .part(DRAWING, DRAWING_TYPE, xml)
        .link(DRAWING, "rId1", "image", "../media/image1.png")
        .link(DRAWING, "rId2", "image", "../media/image2.svg")
        .link(sheet, "rId1", "drawing", "../drawings/drawing1.xml")
        .after(sheet, "</sheetData>", r#"<drawing r:id="rId1"/>"#)
}

fn picture(anchor: &str) -> Picture {
    let session = open(&with_drawing(SALES, anchor));
    let image = &session.workbook().sheets[0].images[0];
    image.picture.clone().unwrap()
}

fn place(session: &EditSession, sheet: usize) -> [f64; 4] {
    let sheet = &session.workbook().sheets[sheet];
    GridLayout::for_sheet(sheet).place_of(&sheet.images[0].anchor)
}

type Drawn = (Rect, Picture, Option<InCell>, Option<String>);

/// The pictures of a sheet in a window that is 1000 pixels wide and has no headings.
fn drawn(wb: &Workbook, sheet: usize) -> Vec<Drawn> {
    let sheet = &wb.sheets[sheet];
    let view = Viewport {
        width: 1000.,
        height: 600.,
        show_headers: false,
        selection: None,
        ..Viewport::default()
    };
    let list =
        GridLayout::for_sheet(sheet).build_display_list(wb, sheet, &view, &MetricTextMeasurer);
    let pictures = list
        .commands
        .into_iter()
        .filter_map(|command| match command {
            DisplayCommand::DrawPicture {
                rect,
                picture,
                in_cell,
                description,
                ..
            } => Some((rect, picture, in_cell, description)),
            _ => None,
        });
    pictures.collect()
}

#[test]
fn a_picture_is_where_the_file_says() {
    let session = open(&with_drawing(SALES, &two_cells(&pic([""; 4]))));
    let wide = f64::from(session.workbook().sheets[0].col_width_px(0));
    assert_eq!(place(&session, 0), [wide + 10., 24., 2. * wide - 5., 42.]);
    let one = format!(
        r#"<xdr:oneCellAnchor>{}<xdr:ext cx="{}" cy="{}"/>{}</xdr:oneCellAnchor>"#,
        corner("from", 2, 7, 0, 3),
        5000 * PX,
        30 * PX,
        pic([""; 4])
    );
    let session = open(&with_drawing(SALES, &one));
    assert_eq!(place(&session, 0), [2. * wide + 7., 3., 5000., 30.]);
    let fixed = format!(
        r#"<xdr:absoluteAnchor><xdr:pos x="{}" y="{}"/><xdr:ext cx="{}" cy="{}"/>{}</xdr:absoluteAnchor>"#,
        333 * PX,
        111 * PX,
        20 * PX,
        10 * PX,
        pic([""; 4])
    );
    let session = open(&with_drawing(SALES, &fixed));
    assert_eq!(place(&session, 0), [333., 111., 20., 10.]);
}

#[test]
fn a_right_to_left_sheet_counts_from_the_right() {
    let session = open(&with_drawing(ARABIC, &two_cells(&pic([""; 4]))));
    let [x, y, w, h] = place(&session, 1).map(|side| side as f32);
    let (rect, picture, in_cell, description) = drawn(session.workbook(), 1).remove(0);
    assert_eq!(rect, Rect::new(1000. - x - w, y, w, h));
    assert_eq!((&*picture.bytes, in_cell), (PNG, None));
    assert_eq!(description.as_deref(), Some("A red boat"));
}

#[test]
fn floating_pictures_use_the_title_when_the_description_is_blank() {
    for (description, expected) in [("A red boat", "A red boat"), ("  ", "قارب أحمر")] {
        let image = pic([r#" title="قارب أحمر""#, "", "", ""]).replace("A red boat", description);
        let session = open(&with_drawing(ARABIC, &two_cells(&image)));
        assert_eq!(drawn(session.workbook(), 1)[0].3.as_deref(), Some(expected));
    }
}

#[test]
fn a_picture_is_cut_turned_mirrored_and_faded() {
    let vector = r#"<a:alphaModFix amt="40000"/><a:extLst><a:ext uri="{96DAC541-7B7A-43D3-8B79-37D633B846F1}"><asvg:svgBlip r:embed="rId2"/></a:ext></a:extLst>"#;
    let cut = r#"<a:srcRect l="25000" t="-10000" r="12.5%"/>"#;
    let place = r#" rot="5400000" flipH="1""#;
    let picture = picture(&two_cells(&pic(["", vector, cut, place])));
    assert_eq!((&*picture.bytes, picture.svg.as_deref()), (PNG, Some(SVG)));
    assert_eq!(picture.crop, [0.25, -0.1, 0.125, 0.]);
    assert_eq!((picture.turn, picture.flip), (90., (true, false)));
    assert_eq!(picture.opacity, 0.4);
    assert!(picture.is_on_its_side());

    // Its box before the turn has the same middle, and the sides the other way round.
    let session = open(&with_drawing(
        SALES,
        &two_cells(&pic(["", "", "", r#" rot="-5400000""#])),
    ));
    let [x, y, w, h] = self::place(&session, 0).map(|side| side as f32);
    let (rect, picture, ..) = drawn(session.workbook(), 0).remove(0);
    assert_eq!(picture.turn, 270.);
    assert_eq!((rect.w, rect.h), (h, w));
    assert_eq!(rect.x + rect.w / 2., x + w / 2.);
    assert_eq!(rect.y + rect.h / 2., y + h / 2.);
}

#[test]
fn a_hidden_picture_is_not_drawn() {
    let session = open(&with_drawing(
        SALES,
        &two_cells(&pic([r#" hidden="1""#, "", "", ""])),
    ));
    assert!(session.workbook().sheets[0].images[0].is_hidden);
    assert!(drawn(session.workbook(), 0).is_empty());
}

#[test]
fn a_picture_goes_along_with_its_rows_and_keeps_its_file() {
    let mut session = open(&with_drawing(SALES, &two_cells(&pic([""; 4]))));
    let [x, y, w, h] = place(&session, 0);
    session.insert_rows(0, 0, 2).unwrap();
    assert_eq!(place(&session, 0), [x, y + 40., w, h]);
    let saved = write_xlsx(session.workbook()).unwrap();
    let parts = Package::read(&saved);
    assert_eq!(parts.parts["xl/media/image1.png"], PNG);
    assert_eq!(parts.parts["xl/media/image2.svg"], SVG);
    let again = EditSession::open(&saved, Some("book.xlsx"), &Default::default()).unwrap();
    assert_eq!(place(&again, 0), [x, y + 40., w, h]);
    assert_eq!(drawn(again.workbook(), 0), drawn(session.workbook(), 0));
}

/// The picture of a missing file is still there as a frame.
#[test]
fn a_picture_without_its_file_stays_a_frame() {
    let mut package = with_drawing(SALES, &two_cells(&pic([""; 4])));
    package.parts.remove("xl/media/image1.png");
    let bytes = package.bytes();
    let wb = parse_bytes(&bytes, Some("book.xlsx"), &Default::default()).unwrap();
    assert_eq!(wb.sheets[0].images.len(), 1);
    assert!(wb.sheets[0].images[0].picture.is_none());
}

const RICH: &str = "http://schemas.microsoft.com/office/spreadsheetml/2017/richdata";
const RICH_LINK: &str = "http://schemas.microsoft.com/office/2017/06/relationships";
const RICH_TYPE: &str = "application/vnd.ms-excel";

/// B2 and B3 have a picture each. The number of B4 stands for something else.
fn with_cell_pictures() -> Package {
    let metadata = format!(
        r#"<metadata xmlns="{MAIN}" xmlns:xlrd="{RICH}"><metadataTypes count="1"><metadataType name="XLRICHVALUE" minSupportedVersion="120000" copy="1" pasteAll="1" pasteValues="1" merge="1" splitFirst="1" rowColShift="1" clearFormats="1" clearComments="1" assign="1" coerce="1"/></metadataTypes><futureMetadata name="XLRICHVALUE" count="3">{}</futureMetadata><valueMetadata count="3"><bk><rc t="1" v="0"/></bk><bk><rc t="1" v="1"/></bk><bk><rc t="1" v="2"/></bk></valueMetadata></metadata>"#,
        [0, 1, 2]
            .map(|i| format!(
                r#"<bk><extLst><ext uri="{{3e2802c4-a4d2-4d8b-9148-e3be6c30e623}}"><xlrd:rvb i="{i}"/></ext></extLst></bk>"#
            ))
            .concat()
    );
    let values = format!(
        r#"<rvData xmlns="{RICH}" count="3"><rv s="0"><v>1</v><v>5</v><v>A blue door</v></rv><rv s="0"><v>0</v><v>5</v><v></v></rv><rv s="1"><v>0</v></rv></rvData>"#
    );
    let shapes = format!(
        r#"<rvStructures xmlns="{RICH}" count="2"><s t="_localImage"><k n="_rvRel:LocalImageIdentifier" t="i"/><k n="CalcOrigin" t="i"/><k n="Text" t="s"/></s><s t="_entity"><k n="x" t="i"/></s></rvStructures>"#
    );
    let files = format!(
        r#"<richValueRels xmlns="http://schemas.microsoft.com/office/spreadsheetml/2022/richvaluerel" xmlns:r="{REL}"><rel r:id="rId1"/><rel r:id="rId2"/></richValueRels>"#
    );
    let book = "xl/workbook.xml";
    let list = "xl/richData/richValueRel.xml";
    let mut package = Package::new()
        .part("xl/media/image1.png", "image/png", PNG)
        .part("xl/media/image2.png", "image/png", &b"another one"[..])
        .part("xl/metadata.xml", "sheetMetadata", metadata)
        .part(
            "xl/richData/rdrichvalue.xml",
            &format!("{RICH_TYPE}.rdrichvalue+xml"),
            values,
        )
        .part(
            "xl/richData/rdrichvaluestructure.xml",
            &format!("{RICH_TYPE}.rdrichvaluestructure+xml"),
            shapes,
        )
        .part(list, &format!("{RICH_TYPE}.richvaluerel+xml"), files)
        .link(list, "rId1", "image", "../media/image1.png")
        .link(list, "rId2", "image", "../media/image2.png")
        .link(book, "rId20", "sheetMetadata", "metadata.xml")
        .link(
            book,
            "rId21",
            &format!("{RICH_LINK}/rdRichValue"),
            "richData/rdrichvalue.xml",
        )
        .link(
            book,
            "rId22",
            &format!("{RICH_LINK}/rdRichValueStructure"),
            "richData/rdrichvaluestructure.xml",
        )
        .link(
            book,
            "rId23",
            "http://schemas.microsoft.com/office/2022/10/relationships/richValueRel",
            "richData/richValueRel.xml",
        );
    for (row, number) in [(2, 1), (3, 2), (4, 3)] {
        package = package.replace(
            SALES,
            &format!(r#"<c r="B{row}"><v>{row}0</v></c>"#),
            &format!(r#"<c r="B{row}" t="e" vm="{number}"><v>#VALUE!</v></c>"#),
        );
    }
    package
}

fn picture_of(wb: &Workbook, row: u32, col: u32) -> Option<Vec<u8>> {
    let picture = wb.sheets[0].get_cell(row, col)?.picture()?;
    Some(picture.picture.bytes.to_vec())
}

/// Save, look at the file, and open it again.
fn saved(session: &EditSession) -> (Package, Workbook) {
    let bytes = write_xlsx(session.workbook()).unwrap();
    let wb = parse_bytes(&bytes, Some("book.xlsx"), &Default::default()).unwrap();
    (Package::read(&bytes), wb)
}

#[test]
fn a_cell_shows_its_picture() {
    let session = open(&with_cell_pictures());
    let wb = session.workbook();
    assert_eq!(picture_of(wb, 1, 1).as_deref(), Some(&b"another one"[..]));
    assert_eq!(picture_of(wb, 2, 1).as_deref(), Some(PNG));
    assert_eq!(picture_of(wb, 3, 1), None, "something else");
    let pictures = drawn(wb, 0);
    assert_eq!(pictures.len(), 2);
    let (rect, _, in_cell, description) = &pictures[0];
    let wide = wb.sheets[0].col_width_px(1);
    assert_eq!(*rect, Rect::new(wide + 1., 21., wide - 2., 18.));
    assert_eq!(description.as_deref(), Some("A blue door"));
    let stands = InCell {
        across: HorizontalAlign::General,
        down: VerticalAlign::Bottom,
    };
    assert_eq!(*in_cell, Some(stands));
    assert_eq!(pictures[1].3, None);
}

#[test]
fn a_picture_fills_its_cell_and_keeps_its_shape() {
    let cell = Rect::new(10., 10., 100., 20.);
    let place = |across, down, size| InCell { across, down }.place(cell, size);
    let (center, top) = (HorizontalAlign::General, VerticalAlign::Top);
    let rect = place(center, top, (400., 400.));
    assert_eq!(rect, Rect::new(50., 10., 20., 20.));
    let rect = place(HorizontalAlign::Right, top, (4., 4.));
    assert_eq!(rect, Rect::new(90., 10., 20., 20.));
    let rect = place(HorizontalAlign::Left, VerticalAlign::Bottom, (200., 20.));
    assert_eq!(rect, Rect::new(10., 20., 100., 10.));
}

#[test]
fn the_picture_of_a_cell_goes_where_the_cell_goes() {
    let mut session = open(&with_cell_pictures());
    session.insert_rows(0, 0, 1).unwrap();
    let area = |row, col| MergedRange::clamped(row, col, row, col);
    let wb = session.workbook();
    let clip = Clip::copy(wb, &wb.sheets[0], area(2, 1));
    session.paste(0, area(7, 4), &clip, PasteMode::All).unwrap();
    let (package, wb) = saved(&session);
    for (row, col, bytes) in [
        (2, 1, &b"another one"[..]),
        (3, 1, PNG),
        (7, 4, &b"another one"[..]),
    ] {
        assert_eq!(
            picture_of(session.workbook(), row, col).as_deref(),
            Some(bytes)
        );
        assert_eq!(picture_of(&wb, row, col).as_deref(), Some(bytes));
    }
    let sheet = package.text(SALES);
    assert_eq!(sheet.matches(r#" vm="1""#).count(), 2, "{sheet}");
    assert_eq!(sheet.matches(r#" vm="2""#).count(), 1, "{sheet}");
    // What the number of the third cell stands for is not known, so it only stays.
    assert_eq!(sheet.matches(r#" vm="3""#).count(), 1, "{sheet}");
    assert_eq!(package.parts["xl/media/image1.png"], PNG);
}

#[test]
fn what_is_typed_takes_the_place_of_a_picture_and_undo_brings_it_back() {
    let mut session = open(&with_cell_pictures());
    session.set_cell_input(0, 1, 1, "7").unwrap();
    assert_eq!(picture_of(session.workbook(), 1, 1), None);
    let (package, _) = saved(&session);
    assert!(!package.text(SALES).contains(r#"vm="1""#));
    assert!(session.undo());
    assert!(picture_of(session.workbook(), 1, 1).is_some());
    // An error that somebody types is no picture.
    session.set_cell_input(0, 1, 1, "#VALUE!").unwrap();
    assert_eq!(picture_of(session.workbook(), 1, 1), None);
}

/// A copy of one workbook can be pasted in another one, which does not have the file.
#[test]
fn a_picture_of_another_workbook_is_not_taken_for_an_own_one() {
    let from = open(&with_cell_pictures());
    let area = MergedRange::clamped(1, 1, 1, 1);
    let clip = Clip::copy(from.workbook(), &from.workbook().sheets[0], area);
    let mut to = open(&Package::new());
    to.paste(0, area, &clip, PasteMode::All).unwrap();
    assert_eq!(picture_of(to.workbook(), 1, 1), None);
    assert!(!saved(&to).0.text(SALES).contains("vm="));
}

#[test]
fn an_open_document_has_its_pictures() {
    let frame = |rest: &str, file: &str| {
        format!(
            r#"<draw:frame draw:name="Boat" svg:width="2in" svg:height="1in" {rest}><draw:image xlink:href="{file}"/></draw:frame>"#
        )
    };
    let content = format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:xlink="http://www.w3.org/1999/xlink"><office:body><office:spreadsheet><table:table table:name="One"><table:table-row><table:table-cell>{}{}</table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#,
        frame(r#"svg:x="0.25in" svg:y="0.125in""#, "Pictures/boat.png"),
        frame("", "https://example.com/boat.png"),
    );
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mimetype = b"application/vnd.oasis.opendocument.spreadsheet";
    for (path, data) in [
        ("mimetype", &mimetype[..]),
        ("content.xml", content.as_bytes()),
        ("Pictures/boat.png", PNG),
    ] {
        zip.start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(data).unwrap();
    }
    let bytes = zip.finish().unwrap().into_inner();
    let wb = parse_bytes(&bytes, Some("a.ods"), &Default::default()).unwrap();
    let images = &wb.sheets[0].images;
    assert_eq!(images.len(), 2);
    let picture = images[0].picture.as_ref().unwrap();
    assert_eq!(&*picture.bytes, PNG);
    let place = GridLayout::for_sheet(&wb.sheets[0]).place_of(&images[0].anchor);
    assert_eq!(place, [24., 12., 192., 96.]);
    // Nothing is fetched from the internet.
    assert!(images[1].picture.is_none());
}

#[test]
fn checker_describes_the_right_picture_and_keeps_the_description() {
    use jadawel_core::chart_edit::accessibility::Problem;
    let first = two_cells(&pic([""; 4]));
    let second = first
        .replace("A red boat", " ")
        .replace(r#"id="2""#, r#"id="3""#);
    let mut session = open(&with_drawing(ARABIC, &format!("{first}{second}")));
    let finding = session
        .workbook()
        .accessibility_findings()
        .into_iter()
        .find(|f| f.problem == Problem::Picture(1))
        .unwrap();
    assert_eq!((finding.sheet, finding.row, finding.col), (1, 1, 1));
    let text = "قارب & بحر";
    session.fix_accessibility(finding, text).unwrap();
    assert!(session.undo());
    assert!(session
        .workbook()
        .accessibility_findings()
        .contains(&finding));
    assert!(session.redo());
    let (_, again) = saved(&session);
    let pictures = &again.sheets[1].images;
    assert_eq!(pictures[0].description.as_deref(), Some("A red boat"));
    assert_eq!(pictures[1].description.as_deref(), Some(text));
    assert!(!again.accessibility_findings().contains(&finding));
}

#[test]
fn arabic_shape_edits_are_one_history_step_each_and_survive_excel_xml() {
    use jadawel_core::{
        model::Color,
        shapes::{Kind, Shape},
    };
    let mut session = open(&Package::new());
    let mut note = Shape::new(Kind::TextBox);
    note.text = "المبيعات < 20 & 30".into();
    let id = session.put_shape(0, &note, [10., 20., 140., 40.]).unwrap();
    assert!(session.undo());
    assert!(session.workbook().sheets[0].shapes().is_empty());
    assert!(session.redo());
    note = session.workbook().sheets[0].shapes()[0].clone();
    assert!(note.rtl);
    note.fill = Some(Color::rgb(240, 240, 220));
    note.stroke = Some(Color::rgb(0, 100, 255));
    note.text.push('!');
    let place = [100., 60., 220., 64.];
    session.put_shape(0, &note, place).unwrap();
    assert!(session.undo());
    assert_eq!(session.workbook().sheets[0].shapes()[0].fill, None);
    assert!(session.redo());
    let (package, wb) = saved(&session);
    let xml = package.text(DRAWING);
    assert!(xml.contains(r#"rtl="1" algn="r""#));
    assert!(xml.contains("&lt; 20 &amp; 30!"));
    let sheet = &wb.sheets[0];
    let actual = &sheet.shapes()[0];
    assert_eq!(
        (&actual.text, actual.fill, actual.stroke),
        (&note.text, note.fill, note.stroke)
    );
    let layout = GridLayout::for_sheet(sheet);
    assert_eq!(layout.place_of(&actual.anchor), place);
    let view = Viewport {
        width: 800.,
        height: 500.,
        show_headers: false,
        ..Default::default()
    };
    let list = layout.build_display_list(&wb, sheet, &view, &MetricTextMeasurer);
    assert!(list.commands.iter().any(|cmd|matches!(cmd,DisplayCommand::DrawText{style,text,h_align:HorizontalAlign::Right,rect,..} if style.rtl && text==&note.text && *rect==Rect::new(100.,60.,220.,64.))));
    session.delete_shape(0, id).unwrap();
    assert!(saved(&session).1.sheets[0].shapes().is_empty());
    assert!(session.undo());
    assert_eq!(session.workbook().sheets[0].shapes()[0].id, id);
    assert!(session.redo());
    assert!(session.workbook().sheets[0].shapes().is_empty());
}

#[test]
fn group_and_smartart_preview_survive_an_unrelated_edit() {
    use jadawel_core::shapes::{Kind, Shape};
    let group = two_cells(
        r#"<xdr:grpSp><xdr:grpSpPr><a:xfrm><a:chOff x="10" y="20"/><a:chExt cx="200" cy="100"/></a:xfrm></xdr:grpSpPr><xdr:cxnSp><xdr:nvCxnSpPr><xdr:cNvPr id="7" name="Arrow"/></xdr:nvCxnSpPr><xdr:spPr><a:xfrm flipV="1"><a:off x="60" y="20"/><a:ext cx="100" cy="50"/></a:xfrm><a:ln><a:tailEnd type="triangle"/></a:ln></xdr:spPr></xdr:cxnSp></xdr:grpSp><xdr:clientData/>"#,
    );
    let preview = format!(
        r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"><mc:Choice Requires="dgm"><xdr:graphicFrame><a:graphic><a:graphicData><dgm:relIds r:dm="rId3"/></a:graphicData></a:graphic></xdr:graphicFrame></mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent>"#,
        two_cells(&pic([""; 4]))
    );
    let anchors = format!("{group}{preview}");
    let package = with_drawing(SALES, &anchors)
        .part("xl/diagrams/data1.xml","application/vnd.openxmlformats-officedocument.drawingml.diagramData+xml",r#"<dgm:dataModel xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"/>"#)
        .link(DRAWING,"rId3","diagramData","../diagrams/data1.xml");
    let mut session = open(&package);
    let wb = session.workbook();
    let line = &wb.sheets[0].shapes()[0];
    assert_eq!(line.kind, Kind::Line);
    assert_eq!(line.fraction, [0.25, 0., 0.5, 0.5]);
    assert_eq!((line.flip, line.ends), ((false, true), (false, true)));
    assert!(!line.editable);
    let pictures = drawn(wb, 0);
    assert_eq!(pictures.len(), 1);
    assert_eq!(pictures[0].1.bytes.as_ref(), PNG);
    session
        .put_shape(0, &Shape::new(Kind::Arrow), [10., 20., 150., 50.])
        .unwrap();
    let (package, wb) = saved(&session);
    assert!(package.text(DRAWING).contains(&anchors));
    assert_eq!(wb.sheets[0].shapes().len(), 3);
    assert_eq!(drawn(&wb, 0).len(), 1);
}

// SPDX-License-Identifier: MPL-2.0
//! Pictures in the editor: over the cells and in them, for the eye, for the keyboard, for a
//! screen reader and on paper.
#[path = "support/platform.rs"]
mod test_platform;
use std::io::{Cursor, Write};
use std::sync::Arc;

use i_slint_backend_testing::{AccessibleLiveness, ElementHandle};
use jadawel_core::{write_xlsx, EditSession, SecurityLimits};
use jadawel_slint::print::to_pdf;
use jadawel_slint::{bind_editor_with_clipboard, EditAction as A, JadawelEditor, MemoryClipboard};
use maktab_kit::print::{preview::Preview, Cancel};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, SharedString};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, Point, Rect,
    SpreadMode, Transform,
};

const NEXT: i32 = 118;
const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const RICH: &str = "http://schemas.microsoft.com/office/spreadsheetml/2017/richdata";

const SHEET: [&str; 2] = ["Boats", "القوارب"];
const HEAD: [[&str; 4]; 2] = [
    ["Boat", "Name", "Length (m)", "Per day"],
    ["القارب", "الاسم", "الطول (م)", "لليوم"],
];
const NAMES: [[&str; 4]; 2] = [
    ["Little Tern", "North Wind", "Pearl", "Evening Star"],
    ["الخرشنة", "ريح الشمال", "اللؤلؤة", "نجمة المساء"],
];
const SHOWS: [[&str; 4]; 2] = [
    [
        "A boat with a white sail",
        "A boat with a sand sail",
        "A boat with a teal sail",
        "A boat with a coral sail",
    ],
    [
        "قارب بشراع أبيض",
        "قارب بشراع رملي",
        "قارب بشراع أزرق مخضر",
        "قارب بشراع مرجاني",
    ],
];
const BAY: [&str; 2] = ["The bay at sunset", "الخليج عند الغروب"];

fn paint(r: u8, g: u8, b: u8) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(r, g, b, 255);
    paint
}

fn shape(to: &mut Pixmap, points: &[(f32, f32)], paint: &Paint<'_>, place: Transform) {
    let mut path = PathBuilder::new();
    path.move_to(points[0].0, points[0].1);
    for (x, y) in &points[1..] {
        path.line_to(*x, *y);
    }
    path.close();
    let path = path.finish().unwrap();
    to.fill_path(&path, paint, FillRule::Winding, place, None);
}

fn boat(to: &mut Pixmap, sail: (u8, u8, u8), place: Transform) {
    let sail = paint(sail.0, sail.1, sail.2);
    shape(to, &[(118., 14.), (118., 104.), (62., 104.)], &sail, place);
    shape(to, &[(124., 30.), (124., 104.), (172., 104.)], &sail, place);
    let hull = [(44., 112.), (196., 112.), (172., 140.), (70., 140.)];
    shape(to, &hull, &paint(24, 60, 74), place);
}

/// The sky from the top to the sea, which begins at `sea`.
fn water(w: u32, h: u32, sea: f32, top: Color, low: Color) -> Pixmap {
    let mut pixels = Pixmap::new(w, h).unwrap();
    let sky = Paint {
        shader: LinearGradient::new(
            Point::from_xy(0., 0.),
            Point::from_xy(0., sea),
            vec![GradientStop::new(0., top), GradientStop::new(1., low)],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap(),
        ..Paint::default()
    };
    let whole = Rect::from_xywh(0., 0., w as f32, h as f32).unwrap();
    pixels.fill_rect(whole, &sky, Transform::identity(), None);
    let under = Rect::from_xywh(0., sea, w as f32, h as f32 - sea).unwrap();
    pixels.fill_rect(under, &paint(64, 132, 146), Transform::identity(), None);
    pixels
}

fn small(sail: (u8, u8, u8)) -> Vec<u8> {
    let (top, low) = (
        Color::from_rgba8(196, 224, 228, 255),
        Color::from_rgba8(232, 242, 240, 255),
    );
    let mut pixels = water(240, 160, 128., top, low);
    boat(&mut pixels, sail, Transform::identity());
    pixels.encode_png().unwrap()
}

fn bay() -> Vec<u8> {
    let (top, low) = (
        Color::from_rgba8(38, 92, 112, 255),
        Color::from_rgba8(244, 208, 168, 255),
    );
    let mut pixels = water(1200, 700, 460., top, low);
    let sun = PathBuilder::from_circle(860., 400., 70.).unwrap();
    let place = Transform::identity();
    pixels.fill_path(&sun, &paint(252, 236, 204), FillRule::Winding, place, None);
    let hills = [
        (0., 460.),
        (0., 330.),
        (210., 250.),
        (430., 400.),
        (640., 460.),
    ];
    shape(&mut pixels, &hills, &paint(52, 104, 112), place);
    let near = Transform::from_translate(380., 180.).pre_scale(2.4, 2.4);
    boat(&mut pixels, (250, 246, 238), near);
    pixels.encode_png().unwrap()
}

/// A drawing in the color of the heading, with an anchor.
const MARK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="30" fill="#1f6675"/><g fill="none" stroke="#ffffff" stroke-width="4" stroke-linecap="round"><circle cx="32" cy="17" r="5"/><path d="M32 22v30M22 30h20M14 38c2 9 9 14 18 14s16-5 18-14"/></g></svg>"##;

fn links(list: &[(&str, &str, &str)]) -> String {
    let list = list.iter().map(|(id, kind, target)| {
        let kind = match kind.contains('/') {
            true => (*kind).to_owned(),
            false => format!("{REL}/{kind}"),
        };
        format!(r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"/>"#)
    });
    format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}</Relationships>"#,
        list.collect::<String>()
    )
}

fn floating(
    at: [u32; 4],
    size: [u32; 2],
    (name, shows): (&str, &str),
    id: &str,
    turn: i32,
) -> String {
    let [col, dx, row, dy] = at;
    let (dx, dy, w, h) = (dx * 9525, dy * 9525, size[0] * 9525, size[1] * 9525);
    let turn = turn * 60_000;
    format!(
        r#"<xdr:oneCellAnchor><xdr:from><xdr:col>{col}</xdr:col><xdr:colOff>{dx}</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>{dy}</xdr:rowOff></xdr:from><xdr:ext cx="{w}" cy="{h}"/><xdr:pic><xdr:nvPicPr><xdr:cNvPr id="2" name="{name}" descr="{shows}"/><xdr:cNvPicPr/></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="{id}"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr><a:xfrm rot="{turn}"/><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic><xdr:clientData/></xdr:oneCellAnchor>"#
    )
}

/// Boats with a picture in the cells A2:A5, and a view of the bay beside them.
fn boats(rtl: bool) -> Vec<u8> {
    let language = usize::from(rtl);
    let text = |at: &str, style: u32, text: &str| {
        format!(r#"<c r="{at}" s="{style}" t="inlineStr"><is><t>{text}</t></is></c>"#)
    };
    let head = ["A1", "B1", "C1", "D1"].iter().zip(HEAD[language]);
    let head: String = head.map(|(at, title)| text(at, 1, title)).collect();
    let mut rows = format!(r#"<row r="1" ht="27" customHeight="1">{head}</row>"#);
    for (index, name) in NAMES[language].iter().enumerate() {
        let row = index + 2;
        rows += &format!(
            r#"<row r="{row}" ht="66" customHeight="1"><c r="A{row}" s="2" t="e" vm="{}"><v>#VALUE!</v></c>{}<c r="C{row}" s="3"><v>{}</v></c><c r="D{row}" s="4"><v>{}</v></c></row>"#,
            index + 1,
            text(&format!("B{row}"), 2, name),
            [4.8, 6.5, 9.2, 12.4][index],
            [180, 260, 420, 690][index],
        );
    }
    let sheet = format!(
        r#"<worksheet xmlns="{MAIN}" xmlns:r="{REL}"><sheetViews><sheetView showGridLines="0" {}workbookViewId="0"/></sheetViews><cols><col min="1" max="1" width="18" customWidth="1"/><col min="2" max="2" width="20" customWidth="1"/><col min="3" max="4" width="13" customWidth="1"/></cols><sheetData>{rows}</sheetData><pageSetup orientation="landscape"/><drawing r:id="rId1"/></worksheet>"#,
        if rtl { r#"rightToLeft="1" "# } else { "" }
    );
    let styles = format!(
        r##"<styleSheet xmlns="{MAIN}"><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><color rgb="FFFFFFFF"/><name val="Calibri"/></font></fonts><fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FF1F6675"/></patternFill></fill></fills><borders count="2"><border/><border><bottom style="thin"><color rgb="FFA9C9CE"/></bottom></border></borders><cellStyleXfs count="1"><xf/></cellStyleXfs><cellXfs count="5"><xf/><xf fontId="1" fillId="2" applyFont="1" applyFill="1" applyAlignment="1"><alignment vertical="center"/></xf><xf borderId="1" applyBorder="1" applyAlignment="1"><alignment vertical="center"/></xf><xf numFmtId="2" borderId="1" applyNumberFormat="1" applyBorder="1" applyAlignment="1"><alignment vertical="center"/></xf><xf numFmtId="3" borderId="1" applyNumberFormat="1" applyBorder="1" applyAlignment="1"><alignment vertical="center"/></xf></cellXfs></styleSheet>"##
    );
    let four = |item: &dyn Fn(usize) -> String| (0..4).map(item).collect::<String>();
    let metadata = format!(
        r#"<metadata xmlns="{MAIN}" xmlns:xlrd="{RICH}"><metadataTypes count="1"><metadataType name="XLRICHVALUE"/></metadataTypes><futureMetadata name="XLRICHVALUE" count="4">{}</futureMetadata><valueMetadata count="4">{}</valueMetadata></metadata>"#,
        four(&|i| format!(
            r#"<bk><extLst><ext uri="{{3e2802c4-a4d2-4d8b-9148-e3be6c30e623}}"><xlrd:rvb i="{i}"/></ext></extLst></bk>"#
        )),
        four(&|i| format!(r#"<bk><rc t="1" v="{i}"/></bk>"#)),
    );
    let values = format!(
        r#"<rvData xmlns="{RICH}" count="4">{}</rvData>"#,
        four(&|i| format!(
            r#"<rv s="0"><v>{i}</v><v>5</v><v>{}</v></rv>"#,
            SHOWS[language][i]
        )),
    );
    let shapes = format!(
        r#"<rvStructures xmlns="{RICH}" count="1"><s t="_localImage"><k n="_rvRel:LocalImageIdentifier" t="i"/><k n="CalcOrigin" t="i"/><k n="Text" t="s"/></s></rvStructures>"#
    );
    let files = format!(
        r#"<richValueRels xmlns="http://schemas.microsoft.com/office/spreadsheetml/2022/richvaluerel" xmlns:r="{REL}">{}</richValueRels>"#,
        four(&|i| format!(r#"<rel r:id="rId{}"/>"#, i + 1)),
    );
    let drawing = format!(
        r#"<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="{REL}">{}{}</xdr:wsDr>"#,
        floating([5, 0, 1, 0], [480, 280], ("Bay", BAY[language]), "rId1", 0),
        floating([10, 20, 3, 50], [96, 96], ("Mark", ""), "rId2", 15),
    );
    let types: String = [
        ("xl/workbook.xml", "sheet.main"),
        ("xl/worksheets/sheet1.xml", "worksheet"),
        ("xl/styles.xml", "styles"),
        ("xl/metadata.xml", "sheetMetadata"),
    ]
    .map(|(path, kind)| {
        format!(r#"<Override PartName="/{path}" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.{kind}+xml"/>"#)
    })
    .concat();
    let rich = "http://schemas.microsoft.com/office/2017/06/relationships";
    let text = |xml: &str| xml.as_bytes().to_vec();
    let mut parts = vec![
        ("[Content_Types].xml", format!(r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Default Extension="svg" ContentType="image/svg+xml"/><Override PartName="/xl/drawings/drawing1.xml" ContentType="application/vnd.openxmlformats-officedocument.drawing+xml"/>{types}</Types>"#).into_bytes()),
        ("_rels/.rels", links(&[("rId1", "officeDocument", "xl/workbook.xml")]).into()),
        ("xl/workbook.xml", format!(r#"<workbook xmlns="{MAIN}" xmlns:r="{REL}"><sheets><sheet name="{}" sheetId="1" r:id="rId1"/></sheets></workbook>"#, SHEET[language]).into()),
        ("xl/_rels/workbook.xml.rels", links(&[
            ("rId1", "worksheet", "worksheets/sheet1.xml"),
            ("rId2", "styles", "styles.xml"),
            ("rId3", "sheetMetadata", "metadata.xml"),
            ("rId4", &format!("{rich}/rdRichValue"), "richData/rdrichvalue.xml"),
            ("rId5", &format!("{rich}/rdRichValueStructure"), "richData/rdrichvaluestructure.xml"),
            ("rId6", "http://schemas.microsoft.com/office/2022/10/relationships/richValueRel", "richData/richValueRel.xml"),
        ]).into()),
        ("xl/styles.xml", styles.into()),
        ("xl/worksheets/sheet1.xml", sheet.into()),
        ("xl/worksheets/_rels/sheet1.xml.rels", links(&[("rId1", "drawing", "../drawings/drawing1.xml")]).into()),
        ("xl/drawings/drawing1.xml", drawing.into()),
        ("xl/drawings/_rels/drawing1.xml.rels", links(&[
            ("rId1", "image", "../media/bay.png"),
            ("rId2", "image", "../media/mark.svg"),
        ]).into()),
        ("xl/metadata.xml", metadata.into()),
        ("xl/richData/rdrichvalue.xml", values.into()),
        ("xl/richData/rdrichvaluestructure.xml", shapes.into()),
        ("xl/richData/richValueRel.xml", files.into()),
        ("xl/richData/_rels/richValueRel.xml.rels", links(&[
            ("rId1", "image", "../media/boat1.png"),
            ("rId2", "image", "../media/boat2.png"),
            ("rId3", "image", "../media/boat3.png"),
            ("rId4", "image", "../media/boat4.png"),
        ]).into()),
        ("xl/media/bay.png", bay()),
        ("xl/media/mark.svg", text(MARK)),
    ];
    let sails = [
        (252, 252, 250),
        (226, 196, 142),
        (58, 146, 152),
        (222, 122, 100),
    ];
    let media = [
        "xl/media/boat1.png",
        "xl/media/boat2.png",
        "xl/media/boat3.png",
        "xl/media/boat4.png",
    ];
    parts.extend(media.into_iter().zip(sails.map(small)));
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, data) in parts {
        zip.start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("boats.xlsx"), &SecurityLimits::default()).unwrap()
}

fn window(session: EditSession, rtl: bool) -> JadawelEditor {
    let w = JadawelEditor::new().unwrap();
    let clipboard = Arc::new(MemoryClipboard::new());
    bind_editor_with_clipboard(&w, session, None, clipboard).unwrap();
    let size = LogicalSize::new(1440., 900.);
    w.window().set_size(size.to_physical(1.));
    w.window().dispatch_event(WindowEvent::Resized { size });
    w.show().unwrap();
    w.set_ui_rtl(rtl);
    w.invoke_focus_grid();
    w
}

fn shown(session: EditSession, rtl: bool) -> JadawelEditor {
    test_platform::init_platform(true);
    window(session, rtl)
}

fn key(w: &JadawelEditor, key: Key) {
    let text: SharedString = key.into();
    let pressed = WindowEvent::KeyPressed { text: text.clone() };
    w.window().dispatch_event(pressed);
    w.window().dispatch_event(WindowEvent::KeyReleased { text });
}

#[test]
fn the_keyboard_goes_from_one_picture_to_the_next() {
    for rtl in [false, true] {
        let w = shown(open(&boats(rtl)), rtl);
        let shows = SHOWS[usize::from(rtl)];
        let bay = BAY[usize::from(rtl)];
        // From A1 in the order of the rows. The bay begins in F2, the mark in K4.
        for (cell, wanted) in [
            ("A2", shows[0]),
            ("F2", bay),
            ("A3", shows[1]),
            ("A4", shows[2]),
            ("K4", "Mark"),
            ("A5", shows[3]),
            ("A2", shows[0]),
        ] {
            w.invoke_run_command(NEXT);
            assert_eq!(w.get_address(), cell);
            let said = w.get_info();
            assert!(said.contains(wanted), "{said}");
            // It is no warning, and a screen reader says it.
            assert!(w.get_shows_info() && w.get_message().is_empty());
            let is_told = ElementHandle::find_by_accessible_label(&w, &said)
                .any(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite));
            assert!(is_told, "{said}");
        }
        // It goes with the next command.
        assert!(w.invoke_navigate(1, 0, false));
        assert!(!w.get_shows_info());
        assert_eq!(w.get_info(), "");
        for wanted in [shows[0], shows[3], bay, "Mark"] {
            assert!(w.get_chart_summary().contains(wanted), "{wanted}");
        }
    }
}

#[test]
fn a_sheet_without_pictures_says_so() {
    for (rtl, wanted) in [
        (false, "There are no pictures on this sheet."),
        (true, "لا توجد صور في هذه الورقة."),
    ] {
        let w = shown(EditSession::new_blank(rtl), rtl);
        w.invoke_run_command(NEXT);
        assert_eq!(w.get_message(), wanted);
        assert_eq!(w.get_address(), "A1");
    }
}

#[test]
fn a_cell_says_what_its_picture_shows_and_looking_changes_nothing() {
    for (rtl, kind) in [(false, "Picture"), (true, "صورة")] {
        let w = shown(open(&boats(rtl)), rtl);
        assert!(w.invoke_navigate(1, 0, false));
        let wanted = format!("{kind}: {}", SHOWS[usize::from(rtl)][0]);
        assert_eq!(w.get_display_value(), wanted.as_str());
        assert_eq!(w.get_draft(), wanted.as_str());
        assert_eq!(w.get_cell_error(), "", "it is no error");
        // Open the cell and leave it again.
        key(&w, Key::F2);
        key(&w, Key::Return);
        assert!(!w.get_can_undo());
        // Return went one cell down.
        assert_eq!(w.get_address(), "A3");
        assert!(w.invoke_navigate(-1, 0, false));
        assert_eq!(w.get_display_value(), wanted.as_str());
        assert!(w.invoke_action(A::Clear, 0));
        assert_eq!(w.get_display_value(), "");
        assert!(w.invoke_action(A::Undo, 0));
        assert_eq!(w.get_display_value(), wanted.as_str());
    }
}

#[test]
fn pictures_are_printed() {
    for rtl in [false, true] {
        let session = open(&boats(rtl));
        let printed = to_pdf(session.workbook().clone(), None, "Boats").unwrap();
        assert!(!printed.partial);
        let pdf = Preview::open(Arc::new(printed.pdf)).unwrap();
        let page = pdf.page(0, 2., &Cancel::default()).unwrap();
        let count = |color: [u8; 3]| {
            let pixels = page.rgba.as_chunks::<4>().0.iter();
            let near = |p: &&[u8; 4]| p.iter().zip(color).all(|(a, b)| a.abs_diff(b) < 8);
            pixels.filter(near).count()
        };
        // The sun of the bay, and the sail of the last boat.
        assert!(count([252, 236, 204]) > 1000, "{}", count([252, 236, 204]));
        assert!(count([222, 122, 100]) > 100, "{}", count([222, 122, 100]));
        if let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut pixels = Pixmap::new(page.width, page.height).unwrap();
            pixels.data_mut().copy_from_slice(&page.rgba);
            let name = if rtl { "ar" } else { "en" };
            pixels
                .save_png(dir.join(format!("pictures-paper-{name}.png")))
                .unwrap();
        }
    }
}

/// An EMF drawing with a color gradient, which cannot be drawn.
fn gradient() -> Vec<u8> {
    let mut file = Vec::new();
    let head = [0, 0, 200, 100, 0, 0, 5000, 2500, 0x464d_4520, 0x10000];
    let device = [0, 0, 0, 0, 0, 0, 800, 400, 200, 100];
    let head: Vec<i32> = head.into_iter().chain(device).collect();
    for (kind, data) in [(1, head), (118, vec![0; 6]), (14, vec![0, 0, 20])] {
        let size = data.len() as i32 * 4 + 8;
        let numbers = [kind, size].into_iter().chain(data);
        file.extend(numbers.flat_map(i32::to_le_bytes));
    }
    file
}

#[test]
fn a_print_says_when_a_picture_is_missing() {
    let mut book = open(&boats(false)).workbook().clone();
    let printed = to_pdf(book.clone(), None, "Boats").unwrap();
    assert!(!printed.partial);
    let mark = book.sheets[0].images[1].picture.as_mut().unwrap();
    mark.bytes = gradient().into();
    mark.svg = None;
    let printed = to_pdf(book, None, "Boats").unwrap();
    assert!(printed.partial);
}

#[test]
fn a_save_keeps_every_picture() {
    let mut session = open(&boats(false));
    session.set_cell_input(0, 1, 1, "Tern").unwrap();
    let again = open(&write_xlsx(session.workbook()).unwrap());
    let sheet = &again.workbook().sheets[0];
    assert!(sheet.images.iter().all(|image| image.picture.is_some()));
    for row in 1..5 {
        assert!(sheet.get_cell(row, 0).unwrap().picture().is_some());
    }
}

/// Pictures for the review, at twice the size.
#[test]
fn pictures_of_the_pictures() {
    let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    test_platform::init_platform(true);
    for (name, rtl, dark) in [
        ("ar-dark", true, true),
        ("ar-light", true, false),
        ("en-dark", false, true),
        ("en-light", false, false),
    ] {
        let w = window(open(&boats(rtl)), rtl);
        w.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
        let size = LogicalSize::new(1440., 900.);
        w.window().set_size(size.to_physical(2.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        w.set_dark_theme(dark);
        w.invoke_run_command(NEXT);
        w.invoke_run_command(NEXT);
        let picture = w.window().take_snapshot().unwrap();
        let mut pixmap = Pixmap::new(picture.width(), picture.height()).unwrap();
        pixmap.data_mut().copy_from_slice(picture.as_bytes());
        pixmap
            .save_png(dir.join(format!("pictures-{name}-2x.png")))
            .unwrap();
    }
}

#[test]
fn keyboard_shape_commands_announce_the_box_in_both_languages() {
    for rtl in [false, true] {
        let w = shown(EditSession::new_blank(rtl), rtl);
        w.invoke_run_command(135);
        assert_eq!(w.get_dialog(), "shape");
        w.set_parameter("مبيعات 2026".into());
        key(&w, Key::Return);
        assert_eq!(w.get_dialog(), "");
        w.invoke_run_command(130);
        let info = w.get_info();
        assert!(info.contains("مبيعات 2026"));
        assert!(info.contains(if rtl { "مربع نص" } else { "Text box" }));
        assert!(ElementHandle::find_by_accessible_label(&w, &info)
            .any(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite)));
        w.invoke_run_command(137);
        w.set_parameter("180 90".into());
        w.invoke_confirm();
        assert!(w.get_info().contains("180 × 90"));
        w.invoke_run_command(142);
        assert!(w.invoke_action(A::Undo, 0));
        w.invoke_run_command(130);
        assert!(w.get_info().contains("مبيعات 2026"));
    }
}

#[test]
fn inserting_and_editing_a_floating_picture_by_keyboard_and_pointer() {
    use jadawel_slint::ChartBox;
    use slint::{platform::PointerEventButton, LogicalPosition};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("قارب.png");
    std::fs::write(&path, small((220, 80, 30))).unwrap();
    for rtl in [false, true] {
        let w = shown(EditSession::new_blank(rtl), rtl);
        assert!(w.invoke_navigate(2, 2, false));
        let cell = w.get_address();
        w.on_ask_picture(|| false);
        w.invoke_run_command(230);
        assert_eq!(w.get_dialog(), "picture-path");
        w.set_parameter(path.to_string_lossy().as_ref().into());
        w.invoke_confirm();
        assert_eq!(w.get_dialog(), "", "{}", w.get_message());
        assert!(w
            .invoke_file_omissions("picture.ods".into(), rtl)
            .is_empty());
        assert!(w
            .invoke_file_omissions("picture.xlsx".into(), rtl)
            .is_empty());
        let outline = w.global::<ChartBox>();
        assert!(outline.get_picture() && outline.get_selected());
        assert!(outline.get_name().contains(cell.as_str()));
        assert!(w.get_can_undo());
        key(&w, Key::F2);
        assert_eq!(w.get_dialog(), "picture-alt");
        let label = if rtl {
            "النص البديل للصورة"
        } else {
            "Picture Alt Text"
        };
        assert!(ElementHandle::find_by_accessible_label(&w, label)
            .next()
            .is_some());
        w.set_parameter("شراع أحمر".into());
        key(&w, Key::Return);
        assert_eq!(w.get_dialog(), "");
        assert!(w.get_chart_summary().contains("شراع أحمر"));
        assert!(outline.get_name().contains("شراع أحمر"));
        let x = outline.get_at_x();
        key(&w, Key::RightArrow);
        assert!(outline.get_at_x() > x);
        let width = outline.get_width();
        w.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Shift.into(),
        });
        key(&w, if rtl { Key::LeftArrow } else { Key::RightArrow });
        w.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Shift.into(),
        });
        assert!(outline.get_width() > width);
        let drag = |x: f32, y: f32, dx: f32, dy: f32| {
            let button = PointerEventButton::Left;
            let at = |k: f32| {
                LogicalPosition::new(w.get_grid_x() + x + k * dx, w.get_grid_y() + y + k * dy)
            };
            w.window()
                .dispatch_event(WindowEvent::PointerMoved { position: at(0.) });
            w.window().dispatch_event(WindowEvent::PointerPressed {
                position: at(0.),
                button,
            });
            w.window()
                .dispatch_event(WindowEvent::PointerMoved { position: at(0.5) });
            w.window()
                .dispatch_event(WindowEvent::PointerMoved { position: at(1.) });
            w.window().dispatch_event(WindowEvent::PointerReleased {
                position: at(1.),
                button,
            });
        };
        let y = outline.get_at_y();
        drag(
            outline.get_at_x() + outline.get_width() / 2.,
            y + outline.get_height() / 2.,
            0.,
            21.,
        );
        assert!((outline.get_at_y() - y - 21.).abs() < 1.);
        let h = outline.get_height();
        drag(
            outline.get_at_x() + outline.get_width() / 2.,
            outline.get_at_y() + h - 1.,
            0.,
            15.,
        );
        assert!((outline.get_height() - h - 15.).abs() < 1.);
        key(&w, Key::Delete);
        assert!(!w.get_chart_summary().contains("شراع أحمر"));
        assert!(w.invoke_action(A::Undo, 0));
        assert!(w.get_chart_summary().contains("شراع أحمر"));
        assert!(w.invoke_action(A::Redo, 0));
        assert!(!w.get_chart_summary().contains("شراع أحمر"));
    }
}

#[test]
fn newly_inserted_pictures_are_printed_in_both_directions() {
    for rtl in [false, true] {
        let mut s = EditSession::new_blank(rtl);
        s.insert_picture(0, (1, 1), "Bay", bay(), (480, 280))
            .unwrap();
        let printed = to_pdf(s.workbook().clone(), None, "Bay").unwrap();
        assert!(!printed.partial);
        let pdf = Preview::open(Arc::new(printed.pdf)).unwrap();
        let page = pdf.page(0, 2., &Cancel::default()).unwrap();
        assert!(page
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[0].abs_diff(252) < 8 && p[1].abs_diff(236) < 8 && p[2].abs_diff(204) < 8));
    }
}

#![cfg(feature = "bundled-fonts")]
use jadawel_core::{model::Color, parse_bytes, GridLayout, SecurityLimits, Viewport, Workbook};
use jadawel_render::{RenderTheme, Renderer};
use std::io::{Cursor, Write};
use zip::{write::SimpleFileOptions, ZipWriter};

fn sample() -> Workbook {
    let mut z = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, xml) in [
        (
            "xl/workbook.xml",
            r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
        (
            "xl/styles.xml",
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="3"><font><sz val="11"/><color theme="1"/><name val="Calibri"/></font><font/><font><color rgb="FF183770"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFFFF2CC"/></patternFill></fill></fills><cellXfs count="4"><xf fontId="0" fillId="0"/><xf fontId="1" fillId="1"/><xf fontId="2" fillId="0"/><xf fontId="2" fillId="1"/></cellXfs></styleSheet>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cols><col min="1" max="3" width="21.7109375"/></cols><sheetData>
        <row r="1" ht="24"><c r="A1" t="inlineStr"><is><t>Invoice</t></is></c><c r="B1" t="inlineStr"><is><t>Status</t></is></c><c r="C1" t="inlineStr"><is><t>Amount</t></is></c></row>
        <row r="2" ht="24"><c r="A2" s="2" t="inlineStr"><is><t>INV-1024</t></is></c><c r="B2" s="1" t="inlineStr"><is><t>Due today</t></is></c><c r="C2"><v>1250</v></c></row>
        <row r="3" ht="24"><c r="A3" s="2" t="inlineStr"><is><t>INV-1025</t></is></c><c r="B3" s="3" t="inlineStr"><is><t>Pending</t></is></c><c r="C3"><v>340</v></c></row>
        </sheetData></worksheet>"#,
        ),
    ] {
        z.start_file(name, SimpleFileOptions::default()).unwrap();
        z.write_all(xml.as_bytes()).unwrap();
    }
    parse_bytes(
        &z.finish().unwrap().into_inner(),
        Some("default.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap()
}
fn render(w: &Workbook, t: &RenderTheme) -> tiny_skia::Pixmap {
    let r = Renderer::new();
    let s = &w.sheets[0];
    let dl = GridLayout::for_sheet(s).build_display_list(
        w,
        s,
        &Viewport {
            width: 480.,
            height: 96.,
            show_headers: false,
            selection: None,
            ..Default::default()
        },
        r.shaper(),
    );
    r.render(&dl, t, 2.)
}
#[test]
fn default_excel_text_on_dark_paper() {
    let w = sample();
    assert_eq!(w.style(0).font.color, Some(Color::rgb(0, 0, 0)));
    let p = render(&w, &RenderTheme::dark());
    assert!((6..60).any(|y| (6..210).any(|x| p.pixel(x, y).unwrap().red() > 200)));
}
#[test]
fn automatic_on_yellow() {
    let w = sample();
    let p = render(&w, &RenderTheme::dark());
    assert_eq!(p.pixel(470, 72).unwrap().red(), 255);
    assert!((68..122).any(|y| (320..480).any(|x| p.pixel(x, y).unwrap().red() < 80)));
}
#[test]
fn comparison() {
    let w = sample();
    // Keep the dark palette but use the original, unadjusted font colors as a control.
    let mut before = RenderTheme::dark();
    before.dark = false;
    for (name, t) in [
        ("dark-before", before),
        ("dark-after", RenderTheme::dark()),
        ("light", RenderTheme::light()),
    ] {
        let png = render(&w, &t).encode_png().unwrap();
        let file = format!("cell-text-{name}-2x.png");
        if let Some(dir) = std::env::var_os("JADAWEL_CELL_SHOTS") {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(std::path::Path::new(&dir).join(&file), &png).unwrap();
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden")
            .join(&file);
        if std::env::var("JADAWEL_UPDATE_GOLDEN").as_deref() == Ok("1") {
            std::fs::write(path, png).unwrap();
        } else {
            assert!(
                png == std::fs::read(path).unwrap(),
                "unexpected pixels in {file}"
            );
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "manual scrolling benchmark"]
fn scroll() {
    let mut w = sample();
    for row in 3..120 {
        for col in 0..8 {
            let cell = w.sheets[0].get_cell(row % 3, col % 3).unwrap().clone();
            w.sheets[0].set_cell(row, col, cell);
        }
    }
    let r = Renderer::new();
    let s = &w.sheets[0];
    let layout = GridLayout::for_sheet(s);
    let t = RenderTheme::dark();
    let mut times = Vec::new();
    for frame in 0..110 {
        let vp = Viewport {
            width: 800.,
            height: 420.,
            scroll_y: frame as f64 * 12.,
            ..Default::default()
        };
        let start = std::time::Instant::now();
        let dl = layout.build_display_list(&w, s, &vp, r.shaper());
        std::hint::black_box(r.render(&dl, &t, 1.));
        if frame >= 10 {
            times.push(start.elapsed());
        }
    }
    times.sort();
    println!("median {:?} p90 {:?}", times[50], times[90]);
}

#[test]
fn rich_text_links_and_saved_colors() {
    use jadawel_core::model::{CellValue, FontStyle, Hyperlink, RichTextRun};
    let mut w = sample();
    let cell = w.sheets[0].get_cell_mut(0, 0).unwrap();
    cell.value = CellValue::RichText(
        vec![RichTextRun {
            text: "Invoice".into(),
            font: Some(FontStyle {
                color: Some(Color::rgb(12, 32, 76)),
                ..Default::default()
            }),
        }]
        .into(),
    );
    cell.hyperlink = Some(
        Hyperlink {
            target: "https://example.org".into(),
            display: None,
            tooltip: None,
            is_external: true,
        }
        .into(),
    );
    let saved = jadawel_core::write_xlsx(&w).unwrap();
    let p = render(&w, &RenderTheme::dark());
    assert!((6..60).any(|y| (6..210).any(|x| {
        let px = p.pixel(x, y).unwrap();
        (px.red(), px.green(), px.blue()) == (134, 144, 166)
    })));
    assert_eq!(saved, jadawel_core::write_xlsx(&w).unwrap());
}

#[test]
fn automatic_text_uses_the_table_fill() {
    use jadawel_core::{
        table::{
            DxfStyle, TableCreateOptions, TableStyleDef, TableStyleElement, TableStyleElementType,
        },
        EditSession,
    };
    let mut w = sample();
    let fill = Color::rgb(255, 245, 165);
    w.custom_table_styles.push(TableStyleDef {
        name: "Sun".into(),
        pivot: false,
        table: true,
        elements: vec![TableStyleElement {
            element_type: TableStyleElementType::HeaderRow,
            size: 1,
            style: DxfStyle {
                fill_color: Some(fill),
                ..Default::default()
            },
            dxf_id: None,
        }],
    });
    let mut session = EditSession::from_workbook(w);
    session
        .create_table(
            0,
            0,
            0,
            2,
            2,
            TableCreateOptions {
                style_id: Some("Sun".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let pm = render(session.workbook(), &RenderTheme::dark());
    assert_eq!(pm.pixel(215, 12).unwrap().green(), 245);
    assert!((6..60).any(|y| (6..210).any(|x| pm.pixel(x, y).unwrap().red() < 50)));
}

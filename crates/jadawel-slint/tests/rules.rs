// SPDX-License-Identifier: MPL-2.0
//! Conditional formatting in the editor, on a sheet as people have it.
use std::io::{Cursor, Read, Write};

use jadawel_core::model::{Color, HorizontalAlign};
use jadawel_core::{write_xlsx, EditSession, StylePatch};
use jadawel_slint::{bind_editor, JadawelEditor};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, SharedString};

const HEAD: [[&str; 7]; 2] = [
    [
        "Branch",
        "Last year",
        "This year",
        "Change",
        "Visitors",
        "Rating",
        "Status",
    ],
    [
        "الفرع",
        "العام الماضي",
        "هذا العام",
        "التغير",
        "الزوار",
        "التقييم",
        "الحالة",
    ],
];
const BRANCHES: [[&str; 9]; 2] = [
    [
        "Cairo",
        "Alexandria",
        "Amman",
        "Jeddah",
        "Riyadh",
        "Dubai",
        "Muscat",
        "Tunis",
        "Rabat",
    ],
    [
        "القاهرة",
        "الإسكندرية",
        "عمّان",
        "جدة",
        "الرياض",
        "دبي",
        "مسقط",
        "تونس",
        "الرباط",
    ],
];
const NUMBERS: [(i32, i32, i32, &str); 9] = [
    (48200, 53100, 1240, "4.6"),
    (31500, 30900, 860, "4.1"),
    (27400, 33800, 975, "4.8"),
    (39800, 40300, 1105, "4.3"),
    (52600, 58900, 1390, "4.5"),
    (61300, 55200, 1180, "3.7"),
    (18900, 21700, 540, "4.4"),
    (22100, 21900, 610, "3.9"),
    (25700, 29600, 720, "4.7"),
];
const STATUS: [[&str; 2]; 2] = [["On track", "Check"], ["يسير جيدًا", "يحتاج متابعة"]];

fn rules(status: [&str; 2]) -> String {
    let points = |kind: &str, values: &[&str]| -> String {
        let values = values.iter();
        values
            .map(|value| format!(r#"<cfvo type="{kind}" val="{value}"/>"#))
            .collect()
    };
    let text = |format: u32, priority: u32, text: &str| {
        format!(
            r#"<cfRule type="cellIs" dxfId="{format}" priority="{priority}" operator="equal"><formula>"{text}"</formula></cfRule>"#
        )
    };
    let blocks = [
        (
            "E3:E11",
            format!(
                r#"<cfRule type="iconSet" priority="1"><iconSet iconSet="3Arrows">{}</iconSet></cfRule>"#,
                points("num", &["-1", "0", "0.05"])
            ),
        ),
        (
            "F3:F11",
            r#"<cfRule type="dataBar" priority="2"><dataBar><cfvo type="num" val="0"/><cfvo type="max"/><color rgb="FF8DB4DE"/></dataBar></cfRule>"#.into(),
        ),
        (
            "G3:G11",
            r#"<cfRule type="colorScale" priority="3"><colorScale><cfvo type="min"/><cfvo type="max"/><color rgb="FFF7FBFF"/><color rgb="FF9CC4E4"/></colorScale></cfRule>"#.into(),
        ),
        ("H3:H11", text(0, 4, status[1]) + &text(1, 5, status[0])),
    ];
    let blocks = blocks.iter().map(|(area, rules)| {
        format!(r#"<conditionalFormatting sqref="{area}">{rules}</conditionalFormatting>"#)
    });
    blocks.collect()
}

const FORMATS: &str = r#"<dxfs count="2"><dxf><font><color rgb="FF8A4B08"/></font><fill><patternFill><bgColor rgb="FFFCE8CF"/></patternFill></fill></dxf><dxf><font><color rgb="FF1F5C8B"/></font></dxf></dxfs>"#;

fn sample(rtl: bool) -> EditSession {
    let mut s = EditSession::new_blank(rtl);
    let language = usize::from(rtl);
    let mut put = |row: usize, col: usize, text: &str| {
        s.set_cell_input(0, row as u32, col as u32, text).unwrap();
    };
    for (col, text) in HEAD[language].iter().enumerate() {
        put(1, 1 + col, text);
    }
    for (index, (last, this, visitors, rating)) in NUMBERS.iter().enumerate() {
        let row = 2 + index;
        put(row, 1, BRANCHES[language][index]);
        put(row, 2, &last.to_string());
        put(row, 3, &this.to_string());
        put(row, 4, &format!("=D{0}/C{0}-1", row + 1));
        put(row, 5, &visitors.to_string());
        put(row, 6, rating);
        put(row, 7, STATUS[language][usize::from(this < last)]);
    }
    let format = |code: &str| StylePatch {
        num_fmt_code: Some(Some(code.into())),
        ..Default::default()
    };
    s.set_range_style(0, 2, 2, 10, 3, &format("#,##0")).unwrap();
    s.set_range_style(0, 2, 4, 10, 4, &format("0.0%")).unwrap();
    s.set_range_style(0, 2, 5, 10, 5, &format("#,##0")).unwrap();
    s.set_range_style(0, 2, 6, 10, 6, &format("0.0")).unwrap();
    let head = StylePatch {
        bold: Some(true),
        fill_color: Some(Some(Color::rgb(222, 235, 246))),
        horizontal_align: Some(HorizontalAlign::Center),
        ..Default::default()
    };
    s.set_range_style(0, 1, 1, 1, 7, &head).unwrap();
    for col in 1..=7 {
        s.set_col_width(0, col, 118.).unwrap();
    }

    let mut old = zip::ZipArchive::new(Cursor::new(write_xlsx(s.workbook()).unwrap())).unwrap();
    let mut new = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..old.len() {
        let mut part = old.by_index(index).unwrap();
        let name = part.name().unwrap().into_owned();
        let mut data = Vec::new();
        part.read_to_end(&mut data).unwrap();
        let mut put = |at: &str, xml: &str| {
            let text = String::from_utf8(std::mem::take(&mut data)).unwrap();
            assert_eq!(text.matches(at).count(), 1, "{at} in {name}");
            data = text.replace(at, xml).into_bytes();
        };
        match &*name {
            "xl/worksheets/sheet1.xml" => {
                let rules = rules(STATUS[language]);
                put("</sheetData>", &format!("</sheetData>{rules}"));
            }
            "xl/styles.xml" => put("</styleSheet>", &format!("{FORMATS}</styleSheet>")),
            _ => {}
        }
        new.start_file(&*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        new.write_all(&data).unwrap();
    }
    let bytes = new.finish().unwrap().into_inner();
    EditSession::open(&bytes, Some("branches.xlsx"), &Default::default()).unwrap()
}

fn window(session: EditSession) -> JadawelEditor {
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, session, None).unwrap();
    w.window().set_size(LogicalSize::new(1440., 900.));
    w.show().unwrap();
    w.set_ui_rtl(false);
    w.invoke_focus_grid();
    w
}

fn press(w: &JadawelEditor, key: impl Into<SharedString>) {
    let text = key.into();
    let window = w.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

fn go_to_change(w: &JadawelEditor, rtl: bool) {
    for _ in 0..2 {
        press(w, Key::DownArrow);
    }
    for _ in 0..4 {
        press(w, if rtl { Key::LeftArrow } else { Key::RightArrow });
    }
    assert_eq!(w.get_address(), "E3");
}

/// A screen reader says what the icon says, and that a rule colors a cell.
#[test]
fn the_active_cell_says_what_a_rule_shows() {
    i_slint_backend_testing::init_no_event_loop();
    let w = window(sample(false));
    assert!(!w.get_by_rule());
    go_to_change(&w, false);
    assert_eq!((w.get_rule_icon(), w.get_rule_icons()), (3, 3));
    let says = |note: &str| {
        let label = format!("{} {note} ", w.get_address());
        let mut found =
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w, &label);
        found.next().is_some()
    };
    assert!(says("Icon 3 of 3"));
    w.set_ui_rtl(true);
    assert!(says("أيقونة 3 من 3"));
    w.set_ui_rtl(false);
    press(&w, Key::DownArrow);
    assert_eq!((w.get_rule_icon(), w.get_rule_icons()), (1, 3));
    press(&w, Key::RightArrow);
    assert!(w.get_by_rule() && w.get_rule_icons() == 0);
    assert!(says("Formatted by a rule"));
}

/// Pictures for the review, at twice the size.
#[test]
fn pictures_of_rules() {
    let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    for (name, rtl, dark) in [
        ("ar-dark", true, true),
        ("ar-light", true, false),
        ("en-dark", false, true),
        ("en-light", false, false),
    ] {
        let w = window(sample(rtl));
        w.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
        let size = LogicalSize::new(1440., 900.);
        w.window().set_size(size.to_physical(2.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        w.set_ui_rtl(rtl);
        w.set_dark_theme(dark);
        go_to_change(&w, rtl);
        let picture = w.window().take_snapshot().unwrap();
        let mut pixmap = tiny_skia::Pixmap::new(picture.width(), picture.height()).unwrap();
        pixmap.data_mut().copy_from_slice(picture.as_bytes());
        pixmap
            .save_png(dir.join(format!("rules-{name}-2x.png")))
            .unwrap();
    }
}

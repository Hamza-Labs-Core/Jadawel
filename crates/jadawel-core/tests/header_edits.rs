// SPDX-License-Identifier: MPL-2.0
//! Editing the headers of a table: links and fonts stay, and no name is ever cut.
use std::collections::BTreeMap;

use jadawel_core::edit::{
    ReplaceIn, TextPlace, FORMULA_LENGTH_MESSAGE, INPUT_HEADER_MESSAGE, TABLE_CHARACTER_MESSAGE,
    TABLE_NAME_MESSAGE,
};
use jadawel_core::model::{FindOptions, FontStyle, Hyperlink, MergedRange, RichTextRun};
use jadawel_core::table::TableCreateOptions;
use jadawel_core::{
    Cell, CellInput, CellValue, CivilDate, Clip, EditSession, FillDirection, PasteMode, Result,
};

mod cells;
use cells::{at, copy, formula, paste, put, reopened, saved, session, shown, value};

const LINK: &str = "https://example.org/prices";
const OTHER: &str = "https://example.org/other";

fn day() -> CivilDate {
    CivilDate::new(2026, 6, 15).unwrap()
}

/// `Sales` in A1:B2 with a link on Price, and a formula in H1 that uses the column.
fn sales() -> EditSession {
    let mut s = session(&[
        ("A1", "Item"),
        ("B1", "Price"),
        ("A2", "x"),
        ("B2", "3"),
        ("H1", "=SUM(B2)"),
    ]);
    s.set_hyperlink(0, 0, 1, Some(LINK), "Price").unwrap();
    let options = TableCreateOptions {
        name: Some("Sales".into()),
        ..TableCreateOptions::default()
    };
    s.create_table(0, 0, 0, 1, 1, options).unwrap();
    put(&mut s, "H1", "=SUM(Sales[Price])");
    s
}

fn link_of(s: &EditSession, cell: &str) -> Option<Hyperlink> {
    let c = at(cell);
    let cell = s.workbook().sheets[0].get_cell(c.start_row, c.start_col)?;
    cell.hyperlink.as_deref().cloned()
}

fn target(s: &EditSession, cell: &str) -> Option<String> {
    link_of(s, cell).map(|link| link.target.to_string())
}

fn names(s: &EditSession, sheet: usize) -> Vec<&str> {
    let columns = s.workbook().sheets[sheet].tables[0].columns.iter();
    columns.map(|column| column.name.as_str()).collect()
}

fn input(s: &mut EditSession, inputs: &[(u32, u32, &str)]) -> Result<()> {
    let inputs: Vec<_> = inputs
        .iter()
        .map(|&(row, col, raw)| CellInput { row, col, raw })
        .collect();
    s.set_cell_inputs_on(0, &inputs, day()).map(drop)
}

type Way = fn(&mut EditSession, &str) -> Result<()>;

/// Every way to give B1 another text and no other link.
const WAYS: [(&str, Way); 6] = [
    ("typed", |s, text| s.set_cell_input(0, 0, 1, text).map(drop)),
    ("many", |s, text| input(s, &[(0, 1, text)])),
    ("replaced", |s, text| {
        s.replace("Price", text, FindOptions::default(), ReplaceIn::Sheet(0))
            .map(drop)
    }),
    ("spelled", |s, text| {
        let whole = std::iter::once(0..5).collect();
        s.correct_spelling(0, BTreeMap::from([(TextPlace::Cell(0, 1), whole)]), text)
    }),
    ("text", |s, text| {
        let clip = Clip::from_text(text).unwrap();
        s.paste(0, at("B1"), &clip, PasteMode::All).map(drop)
    }),
    ("values", |s, text| {
        let from = session(&[("A1", text)]);
        let clip = copy(&from, "A1");
        s.paste(0, at("B1"), &clip, PasteMode::Values).map(drop)
    }),
];

/// Nothing at all changed, and no step was added or lost.
fn refused(s: &mut EditSession, why: &str, edit: impl FnOnce(&mut EditSession) -> Result<()>) {
    let before = (saved(s), s.revision(), s.can_undo(), s.can_redo());
    let error = edit(s).unwrap_err().to_string();
    assert!(error.contains(why), "{error}");
    let now = (saved(s), s.revision(), s.can_undo(), s.can_redo());
    assert!(before == now, "a refused edit changed something");
}

#[test]
fn a_linked_header_gets_another_name_and_keeps_its_link() {
    for (way, edit) in WAYS {
        let mut s = sales();
        let revision = s.revision();
        edit(&mut s, "Cost").unwrap();
        let check = |s: &EditSession| {
            assert_eq!(names(s, 0), ["Item", "Cost"], "{way}");
            assert_eq!(shown(s, "B1"), "Cost", "{way}");
            let link = link_of(s, "B1").expect(way);
            assert_eq!(&*link.target, LINK, "{way}");
            // The label in the dialog of the link is the text of the cell.
            assert_eq!(link.display.as_deref(), Some("Cost"), "{way}");
            assert_eq!(formula(s, "H1"), "SUM(Sales[Cost])", "{way}");
            assert_eq!(shown(s, "H1"), "3", "{way}");
        };
        check(&s);
        check(&EditSession::from_workbook(reopened(s.workbook())));
        assert!(s.undo());
        assert_eq!(s.revision(), revision);
        assert_eq!(names(&s, 0), ["Item", "Price"]);
        assert_eq!(formula(&s, "H1"), "SUM(Sales[Price])");
        let link = link_of(&s, "B1").unwrap();
        assert_eq!(link.display.as_deref(), Some("Price"));
        assert!(s.redo());
        check(&s);
    }
}

#[test]
fn a_name_has_room_for_255_units_and_is_never_cut() {
    for (way, edit) in WAYS {
        for fits in ["n".repeat(255), "س".repeat(255), "😀".repeat(127) + "x"] {
            let mut s = sales();
            edit(&mut s, &fits).unwrap();
            for s in [&s, &EditSession::from_workbook(reopened(s.workbook()))] {
                assert_eq!(names(s, 0)[1], fits, "{way}");
                assert_eq!(shown(s, "B1"), fits, "{way}");
                assert_eq!(target(s, "B1").as_deref(), Some(LINK), "{way}");
            }
        }
        for long in ["n".repeat(256), "س".repeat(256), "😀".repeat(128)] {
            refused(&mut sales(), TABLE_NAME_MESSAGE, |s| edit(s, &long));
        }
        // The other column has the name, so this one would need a number.
        let taken = "n".repeat(255);
        let mut s = sales();
        put(&mut s, "A1", &taken);
        let why = if way == "many" {
            INPUT_HEADER_MESSAGE
        } else {
            TABLE_NAME_MESSAGE
        };
        refused(&mut s, why, |s| edit(s, &taken));
    }
}

/// The name ends with a number, and needs another one. That must not take the place of its end,
/// even if the two look the same.
#[test]
fn a_longer_number_does_not_cut_a_name() {
    let start = "x".repeat(253);
    let name = format!("{start}1");
    for (way, edit) in WAYS {
        // Without 19 there is a free name with as many characters as Excel allows.
        for (last, fits) in [(18, true), (19, false)] {
            let mut s = session(&[
                ("A1", name.as_str()),
                ("B1", "Price"),
                ("A2", "x"),
                ("B2", "3"),
            ]);
            for number in 12..=last {
                s.set_cell_input(0, 0, number - 10, &format!("{start}{number}"))
                    .unwrap();
            }
            s.create_table(0, 0, 0, 1, last - 10, TableCreateOptions::default())
                .unwrap();
            if way == "many" {
                // It takes no numbers at all.
                refused(&mut s, INPUT_HEADER_MESSAGE, |s| edit(s, &name));
            } else if fits {
                edit(&mut s, &name).unwrap();
                let wanted = format!("{start}19");
                for s in [&s, &EditSession::from_workbook(reopened(s.workbook()))] {
                    assert_eq!(names(s, 0)[..2], [name.as_str(), &wanted], "{way}");
                    assert_eq!(shown(s, "B1"), wanted, "{way}");
                }
            } else {
                refused(&mut s, TABLE_NAME_MESSAGE, |s| edit(s, &name));
            }
        }
    }
}

/// In the file, `Sales` is `Sales[]`.
#[test]
fn a_name_does_not_make_a_formula_too_long_for_the_file() {
    let long = "n".repeat(255);
    for (way, edit) in WAYS {
        // 8,189 characters in the file, and 8,197.
        for (tables, fits) in [(4, true), (5, false)] {
            let mut s = sales();
            let mut parts = vec!["Sales[Price]"; 31];
            parts.extend(vec!["Sales"; tables]);
            put(&mut s, "H2", &format!("=SUM({})", parts.join(",")));
            if !fits {
                refused(&mut s, FORMULA_LENGTH_MESSAGE, |s| edit(s, &long));
                assert_eq!(names(&s, 0), ["Item", "Price"], "{way}");
                continue;
            }
            edit(&mut s, &long).unwrap();
            let mut again = EditSession::from_workbook(reopened(s.workbook()));
            put(&mut again, "B2", "4");
            assert_eq!(shown(&s, "H2"), "105", "{way}");
            assert_eq!(shown(&again, "H2"), "140", "{way}");
        }
    }
}

#[test]
fn a_name_that_formulas_in_a_file_cannot_have_is_refused() {
    for hidden in ['\u{b}', '\u{1f}', '\u{fffe}'] {
        for (_, edit) in WAYS {
            refused(&mut sales(), TABLE_CHARACTER_MESSAGE, |s| {
                edit(s, &format!("Net{hidden}Price"))
            });
        }
    }
}

#[test]
fn names_that_are_taken_or_empty_still_get_one_of_their_own() {
    let mut s = sales();
    put(&mut s, "B1", "item");
    assert_eq!(names(&s, 0), ["Item", "item2"]);
    assert_eq!(target(&s, "B1").as_deref(), Some(LINK));
    assert_eq!(formula(&s, "H1"), "SUM(Sales[item2])");
    put(&mut s, "B1", "");
    assert_eq!(names(&s, 0), ["Item", "Column1"]);
    assert_eq!(target(&s, "B1").as_deref(), Some(LINK));
}

#[test]
fn one_bad_header_refuses_all_of_the_inputs() {
    let long = "n".repeat(256);
    for (name, why) in [
        (long.as_str(), TABLE_NAME_MESSAGE),
        ("cost", INPUT_HEADER_MESSAGE),
        (" ", INPUT_HEADER_MESSAGE),
    ] {
        refused(&mut sales(), why, |s| {
            input(s, &[(4, 4, "1"), (0, 1, "Cost"), (1, 1, "9"), (0, 0, name)])
        });
    }
    // Two columns swap their names, and the link stays where it is.
    let mut s = sales();
    put(&mut s, "H2", "=COUNTA(Sales[Item])");
    input(&mut s, &[(0, 0, "Price"), (0, 1, "Item")]).unwrap();
    assert_eq!(names(&s, 0), ["Price", "Item"]);
    assert_eq!(formula(&s, "H1"), "SUM(Sales[Item])");
    assert_eq!(formula(&s, "H2"), "COUNTA(Sales[Price])");
    assert_eq!(target(&s, "A1"), None);
    assert_eq!(target(&s, "B1").as_deref(), Some(LINK));
}

/// The same table on two sheets, and a formula on the first one that uses both.
fn two_sheets(second: &str) -> EditSession {
    let mut s = sales();
    s.add_sheet("Other", false).unwrap();
    for (row, col, text) in [(0, 0, "Kind"), (0, 1, second), (1, 0, "y"), (1, 1, "4")] {
        s.set_cell_input(1, row, col, text).unwrap();
    }
    s.set_hyperlink(1, 0, 1, Some(OTHER), "").unwrap();
    let options = TableCreateOptions {
        name: Some("More".into()),
        ..TableCreateOptions::default()
    };
    s.create_table(1, 0, 0, 1, 1, options).unwrap();
    let both = format!("=SUM(Sales[Price])+SUM(More[{second}])");
    put(&mut s, "H2", &both);
    s
}

#[test]
fn replace_all_renames_on_every_sheet_or_on_none() {
    let all = |s: &mut EditSession, with: &str| {
        s.replace("Price", with, FindOptions::default(), ReplaceIn::Workbook)
    };
    let mut s = two_sheets("PriceNet");
    let revision = s.revision();
    assert_eq!(all(&mut s, "Cost").unwrap().cells, 2);
    let check = |s: &EditSession| {
        assert_eq!(names(s, 0), ["Item", "Cost"]);
        assert_eq!(names(s, 1), ["Kind", "CostNet"]);
        assert_eq!(formula(s, "H2"), "SUM(Sales[Cost])+SUM(More[CostNet])");
        assert_eq!(shown(s, "H2"), "7");
        assert_eq!(target(s, "B1").as_deref(), Some(LINK));
        let other = s.workbook().sheets[1].get_cell(0, 1).unwrap();
        assert_eq!(&*other.hyperlink.as_ref().unwrap().target, OTHER);
    };
    check(&s);
    check(&EditSession::from_workbook(reopened(s.workbook())));
    assert!(s.undo());
    assert_eq!(s.revision(), revision);
    assert_eq!((names(&s, 0)[1], names(&s, 1)[1]), ("Price", "PriceNet"));
    assert!(s.redo());
    check(&s);

    // There is room on the first sheet, and not on the second.
    let mut s = two_sheets("PriceNet");
    put(&mut s, "D5", "Price");
    refused(&mut s, TABLE_NAME_MESSAGE, |s| {
        all(s, &"n".repeat(253)).map(drop)
    });
    assert_eq!(shown(&s, "D5"), "Price");
}

#[test]
fn headers_that_are_replaced_together_are_not_in_each_others_way() {
    let mut s = sales();
    input(&mut s, &[(0, 0, "a"), (0, 1, "aa")]).unwrap();
    put(&mut s, "H2", "=COUNTA(Sales[a])");
    s.replace("a", "aa", FindOptions::default(), ReplaceIn::Cell(0, 0, 0))
        .unwrap();
    // Alone, the first one finds its new name taken.
    assert_eq!(names(&s, 0), ["aa2", "aa"]);
    assert!(s.undo());
    for (from, to) in [("A1", "a"), ("B1", "aa")] {
        assert_eq!(shown(&s, from), to);
    }
    s.replace("a", "aa", FindOptions::default(), ReplaceIn::Sheet(0))
        .unwrap();
    assert_eq!(names(&s, 0), ["aa", "aaaa"]);
    assert_eq!(formula(&s, "H1"), "SUM(Sales[aaaa])");
    assert_eq!(formula(&s, "H2"), "COUNTA(Sales[aa])");
}

fn bold(text: &str) -> RichTextRun {
    RichTextRun {
        text: text.into(),
        font: Some(FontStyle {
            bold: true,
            ..FontStyle::default()
        }),
    }
}

/// The parts of a text, and which of them are bold.
fn parts(s: &EditSession, cell: &str) -> Vec<(String, bool)> {
    let CellValue::RichText(runs) = value(s, cell) else {
        panic!("the fonts are gone");
    };
    let is_bold = |run: &RichTextRun| run.font.as_ref().is_some_and(|font| font.bold);
    runs.iter()
        .map(|run| (run.text.to_string(), is_bold(run)))
        .collect()
}

/// The same with `Price per box` in B1, where only the first word is bold.
fn with_fonts() -> EditSession {
    let mut wb = sales().workbook().clone();
    let plain = RichTextRun {
        text: " per box".into(),
        font: None,
    };
    wb.sheets[0].tables[0].columns[1].name = "Price per box".into();
    wb.sheets[0].tables[0].dirty = true;
    let cell = wb.sheets[0].get_cell_mut(0, 1).unwrap();
    cell.value = CellValue::RichText(vec![bold("Price"), plain].into());
    let cell = wb.sheets[0].get_cell_mut(0, 7).unwrap();
    cell.formula = Some("SUM(Sales[Price per box])".into());
    EditSession::from_workbook(wb)
}

#[test]
fn a_replaced_word_keeps_the_fonts_of_a_header() {
    let wanted = [("Cost".to_owned(), true), (" per box".to_owned(), false)];
    for (way, edit) in [WAYS[2], WAYS[3]] {
        let mut s = with_fonts();
        edit(&mut s, "Cost").unwrap();
        for s in [&s, &EditSession::from_workbook(reopened(s.workbook()))] {
            assert_eq!(parts(s, "B1"), wanted, "{way}");
            assert_eq!(names(s, 0)[1], "Cost per box", "{way}");
            assert!(formula(s, "H1").contains("[Cost per box]"), "{way}");
            assert_eq!(shown(s, "H1"), "3", "{way}");
            assert_eq!(target(s, "B1").as_deref(), Some(LINK), "{way}");
        }
    }
}

#[test]
fn whole_cells_bring_their_own_link_or_none() {
    let mut s = sales();
    put(&mut s, "D1", "Cost");
    put(&mut s, "E1", "Plain");
    s.set_hyperlink(0, 0, 3, Some(OTHER), "").unwrap();

    let clip = copy(&s, "D1");
    paste(&mut s, "B1", &clip);
    assert_eq!(names(&s, 0)[1], "Cost");
    assert_eq!(target(&s, "B1").as_deref(), Some(OTHER));
    let again = EditSession::from_workbook(reopened(s.workbook()));
    assert_eq!(target(&again, "B1").as_deref(), Some(OTHER));
    assert!(s.undo());

    let clip = copy(&s, "E1");
    paste(&mut s, "B1", &clip);
    assert_eq!((names(&s, 0)[1], target(&s, "B1")), ("Plain", None));
    assert!(s.undo());
    assert_eq!(target(&s, "B1").as_deref(), Some(LINK));

    // Filled from the other header, which has no link, and the other way round.
    s.fill_range(0, 0, 0, 0, 1, FillDirection::Right).unwrap();
    assert_eq!(names(&s, 0), ["Item", "Item2"]);
    assert_eq!(target(&s, "B1"), None);
    assert_eq!(formula(&s, "H1"), "SUM(Sales[Item2])");
    assert!(s.undo());
    s.set_hyperlink(0, 0, 0, Some(OTHER), "").unwrap();
    s.fill_range(0, 0, 0, 0, 1, FillDirection::Right).unwrap();
    assert_eq!(target(&s, "B1").as_deref(), Some(OTHER));
    assert!(s.undo());

    put(&mut s, "A1", &"n".repeat(255));
    refused(&mut s, TABLE_NAME_MESSAGE, |s| {
        s.fill_range(0, 0, 0, 0, 1, FillDirection::Right).map(drop)
    });
}

#[test]
fn fonts_come_along_with_a_copied_header() {
    let mut s = with_fonts();
    let mut wb = s.workbook().clone();
    let cell = Cell {
        value: CellValue::RichText(vec![bold("Net")].into()),
        ..Cell::default()
    };
    wb.sheets[0].set_cell(0, 3, cell);
    s = EditSession::from_workbook(wb);
    let clip = copy(&s, "D1");
    paste(&mut s, "A1:B1", &clip);
    assert_eq!(names(&s, 0), ["Net", "Net2"]);
    assert_eq!(parts(&s, "A1"), [("Net".to_owned(), true)]);
    assert_eq!(parts(&s, "B1"), [("Net2".to_owned(), true)]);
}

#[test]
fn a_link_that_was_removed_does_not_come_back() {
    let mut s = sales();
    s.set_hyperlink(0, 0, 1, None, "").unwrap();
    assert_eq!((names(&s, 0)[1], target(&s, "B1")), ("Price", None));
    for (way, edit) in WAYS {
        edit(&mut s, "Cost").unwrap();
        assert_eq!((names(&s, 0)[1], target(&s, "B1")), ("Cost", None), "{way}");
        let again = EditSession::from_workbook(reopened(s.workbook()));
        assert_eq!(target(&again, "B1"), None, "{way}");
        assert!(s.undo());
    }
    assert!(s.undo());
    assert_eq!(target(&s, "B1").as_deref(), Some(LINK));

    // A new link with a new label is one edit, and it is refused as a whole.
    s.set_hyperlink(0, 0, 1, Some(OTHER), "Cost").unwrap();
    assert_eq!(names(&s, 0)[1], "Cost");
    assert_eq!(target(&s, "B1").as_deref(), Some(OTHER));
    let long = "n".repeat(256);
    refused(&mut s, TABLE_NAME_MESSAGE, |s| {
        s.set_hyperlink(0, 0, 1, Some(LINK), &long)
    });
    let range = MergedRange::clamped(0, 1, 0, 1);
    s.clear_areas(0, &[range]).unwrap();
    assert_eq!(target(&s, "B1").as_deref(), Some(OTHER));
}

fn with_formulas() -> FindOptions {
    FindOptions {
        formulas: true,
        ..FindOptions::default()
    }
}

/// One new name is the old one of the other column. Each formula keeps to its own column.
#[test]
fn formulas_that_are_replaced_too_keep_to_their_columns() {
    for place in [ReplaceIn::Sheet(0), ReplaceIn::Workbook] {
        let mut s = session(&[
            ("A1", "a"),
            ("B1", "aa"),
            ("C1", "n"),
            ("A2", "3"),
            ("B2", "5"),
        ]);
        let options = TableCreateOptions {
            name: Some("Tbl".into()),
            ..TableCreateOptions::default()
        };
        s.create_table(0, 0, 0, 1, 2, options).unwrap();
        for (cell, input) in [
            ("C2", "=[@a]*2"),
            ("H1", "=SUM(Tbl[a])"),
            ("H2", "=SUM(Tbl[aa])"),
            ("H3", "=SUM(Tbl[a])&\" a\""),
            ("H4", "=SUM(Tbl[[a]:[aa]])"),
        ] {
            put(&mut s, cell, input);
        }
        let report = s.replace("a", "aa", with_formulas(), place).unwrap();
        assert_eq!((report.cells, report.left), (7, 0));
        let check = |s: &EditSession| {
            assert_eq!(names(s, 0), ["aa", "aaaa", "n"]);
            for (cell, wanted, result) in [
                ("H1", "SUM(Tbl[aa])", "3"),
                ("H2", "SUM(Tbl[aaaa])", "5"),
                ("H3", "SUM(Tbl[aa])&\" aa\"", "3 aa"),
                ("H4", "SUM(Tbl[[aa]:[aaaa]])", "8"),
            ] {
                assert_eq!(formula(s, cell), wanted);
                assert_eq!(shown(s, cell), result);
            }
            assert_eq!(shown(s, "C2"), "6");
        };
        check(&s);
        assert_eq!(formula(&s, "C2"), "[@aa]*2");
        let mut again = EditSession::from_workbook(reopened(s.workbook()));
        check(&again);
        // The results are not only those of the file.
        put(&mut again, "A2", "4");
        let sums = ["H1", "H2", "H4", "C2"].map(|cell| shown(&again, cell));
        assert_eq!(sums, ["4", "5", "9", "8"]);
        assert!(s.undo());
        assert_eq!(names(&s, 0), ["a", "aa", "n"]);
        assert_eq!(formula(&s, "H1"), "SUM(Tbl[a])");
        assert_eq!(formula(&s, "H3"), "SUM(Tbl[a])&\" a\"");
        assert!(s.redo());
        check(&s);
    }
}

#[test]
fn a_formula_that_is_replaced_too_gets_the_number_of_its_column() {
    let mut s = sales();
    put(&mut s, "H2", "=COUNTA(Sales[Item])");
    s.replace("Price", "Item", with_formulas(), ReplaceIn::Sheet(0))
        .unwrap();
    assert_eq!(names(&s, 0), ["Item", "Item2"]);
    assert_eq!(formula(&s, "H1"), "SUM(Sales[Item2])");
    assert_eq!(shown(&s, "H1"), "3");
    assert_eq!(formula(&s, "H2"), "COUNTA(Sales[Item])");

    // Without its header, the text of a formula is replaced as it is.
    let mut s = sales();
    s.replace("Price", "Item", with_formulas(), ReplaceIn::Cell(0, 0, 7))
        .unwrap();
    assert_eq!(names(&s, 0), ["Item", "Price"]);
    assert_eq!(formula(&s, "H1"), "SUM(Sales[Item])");

    // All of it or nothing.
    let long = "n".repeat(255);
    let mut s = sales();
    let parts = vec!["Sales[Price]"; 33].join(",");
    put(&mut s, "H2", &format!("=SUM({parts})"));
    refused(&mut s, FORMULA_LENGTH_MESSAGE, |s| {
        s.replace("Price", &long, with_formulas(), ReplaceIn::Workbook)
            .map(drop)
    });
}

#[test]
fn a_filled_header_is_checked_like_a_typed_one() {
    let fill = |s: &mut EditSession| s.fill_range(0, 0, 0, 0, 1, FillDirection::Right).map(drop);
    // The number takes the last place.
    for (count, fits) in [(254, true), (255, false)] {
        let mut s = sales();
        let name = "n".repeat(count);
        put(&mut s, "A1", &name);
        if fits {
            fill(&mut s).unwrap();
            assert_eq!(names(&s, 0)[1], format!("{name}2"));
        } else {
            refused(&mut s, TABLE_NAME_MESSAGE, fill);
        }
    }
    let start = "x".repeat(253);
    let mut s = session(&[("B1", "Price"), ("A2", "x"), ("B2", "3")]);
    put(&mut s, "A1", &format!("{start}1"));
    for number in 12..=19 {
        s.set_cell_input(0, 0, number - 10, &format!("{start}{number}"))
            .unwrap();
    }
    s.create_table(0, 0, 0, 1, 9, TableCreateOptions::default())
        .unwrap();
    refused(&mut s, TABLE_NAME_MESSAGE, fill);

    for (tables, fits) in [(4, true), (5, false)] {
        let mut s = sales();
        put(&mut s, "A1", &"n".repeat(254));
        let mut parts = vec!["Sales[Price]"; 31];
        parts.extend(vec!["Sales"; tables]);
        put(&mut s, "H2", &format!("=SUM({})", parts.join(",")));
        if fits {
            fill(&mut s).unwrap();
            assert_eq!(shown(&s, "H2"), "105");
        } else {
            refused(&mut s, FORMULA_LENGTH_MESSAGE, fill);
        }
    }

    let mut wb = sales().workbook().clone();
    wb.sheets[0].get_cell_mut(0, 0).unwrap().value = CellValue::text("Net\u{b}Item");
    let mut s = EditSession::from_workbook(wb);
    refused(&mut s, TABLE_CHARACTER_MESSAGE, fill);
}

#[test]
fn the_label_of_a_link_keeps_the_line_breaks_of_its_header() {
    for (way, edit) in WAYS {
        // A text with these goes to several cells when it is pasted.
        if way == "text" {
            continue;
        }
        for name in ["Net\nPrice", "Net\tPrice", "Net \"&\" <Price>"] {
            let mut s = sales();
            edit(&mut s, name).unwrap();
            let mut again = EditSession::from_workbook(reopened(s.workbook()));
            for s in [&s, &again] {
                assert_eq!(shown(s, "B1"), name, "{way}");
                let link = link_of(s, "B1").unwrap();
                assert_eq!(link.display.as_deref(), Some(name), "{way}");
            }
            // So it still follows the header.
            put(&mut again, "B1", "Cost");
            let last = EditSession::from_workbook(reopened(again.workbook()));
            for s in [&again, &last] {
                let link = link_of(s, "B1").unwrap();
                assert_eq!(link.display.as_deref(), Some("Cost"), "{way}");
            }
        }
    }
}

/// Give a cell a link with a label of its own.
fn labelled(s: &EditSession, cell: &str, label: &str) -> EditSession {
    let mut wb = s.workbook().clone();
    let c = at(cell);
    let cell = wb.sheets[0].get_cell_mut(c.start_row, c.start_col);
    cell.unwrap().hyperlink = Some(std::sync::Arc::new(Hyperlink {
        target: OTHER.into(),
        display: Some(label.into()),
        tooltip: None,
        is_external: true,
    }));
    EditSession::from_workbook(wb)
}

#[test]
fn only_a_label_that_is_the_text_of_its_own_cell_follows() {
    let check = |s: &EditSession, name: &str, label: &str| {
        for s in [s, &EditSession::from_workbook(reopened(s.workbook()))] {
            assert_eq!(names(s, 0)[1], name);
            let link = link_of(s, "B1").unwrap();
            assert_eq!(&*link.target, OTHER);
            assert_eq!(link.display.as_deref(), Some(label));
        }
    };
    let mut plain = sales();
    put(&mut plain, "D1", "Cost");
    // The label of the copied cell is the text that B1 had, which is chance.
    for (label, wanted) in [("Price", "Price"), ("Cost", "Cost"), ("More", "More")] {
        let mut s = labelled(&plain, "D1", label);
        let clip = copy(&s, "D1");
        paste(&mut s, "B1", &clip);
        check(&s, "Cost", wanted);
    }
    // Filled from A1, where the name needs a number.
    for (label, wanted) in [("Price", "Price"), ("Item", "Item2"), ("More", "More")] {
        let mut s = labelled(&plain, "A1", label);
        s.fill_range(0, 0, 0, 0, 1, FillDirection::Right).unwrap();
        check(&s, "Item2", wanted);
        assert!(s.undo());
        assert_eq!(target(&s, "B1").as_deref(), Some(LINK));
    }
    // Typed, where the link of B1 stays.
    for (label, wanted) in [("Price", "Item2"), ("Item", "Item"), ("More", "More")] {
        let mut s = labelled(&plain, "B1", label);
        put(&mut s, "B1", "Item");
        check(&s, "Item2", wanted);
    }
}

/// `_x0050_` is a P in a file, so these formulas mean `Price` too. Both ways of a new name are
/// followed, and also one that only changes the text of the reference.
#[test]
fn a_reference_in_the_way_of_a_file_follows_its_header() {
    for is_replaced in [false, true] {
        let mut s = sales();
        let input = "=SUM(Sales[_x0050_rice])+LAMBDA([Price],0)()";
        put(&mut s, "H2", input);
        assert_eq!(shown(&s, "H2"), "3");
        let parameter = if is_replaced {
            s.replace("rice", "ost", with_formulas(), ReplaceIn::Sheet(0))
                .unwrap();
            "Post"
        } else {
            put(&mut s, "B1", "Post");
            "Price"
        };
        let wanted = format!("SUM(Sales[Post])+LAMBDA([{parameter}],0)()");
        assert_eq!(formula(&s, "H2"), wanted);
        assert_eq!(shown(&s, "H2"), "3");
        let mut again = EditSession::from_workbook(reopened(s.workbook()));
        put(&mut again, "B2", "4");
        assert_eq!(shown(&again, "H2"), shown(&again, "H1"));
        assert!(s.undo());
        assert_eq!(formula(&s, "H2"), input.trim_start_matches('='));
    }
}

/// What is searched for is in the name of the table, too, and with the new text that is the name
/// of another one. Both tables have all three names, so a wrong reference has a value as well.
#[test]
fn a_replaced_column_stays_in_its_table() {
    let book = || {
        let mut s = session(&[("A1", "OldPrice"), ("B1", "Qty"), ("A2", "3"), ("B2", "5")]);
        s.add_sheet("Other", false).unwrap();
        for (row, cells) in [["OldPrice", "NewPrice", "Qty"], ["70", "80", "200"]]
            .iter()
            .enumerate()
        {
            for (col, text) in cells.iter().enumerate() {
                s.set_cell_input(1, row as u32, col as u32, text).unwrap();
            }
        }
        for (sheet, name, last) in [(0, "OldData", 1), (1, "NewData", 2)] {
            let options = TableCreateOptions {
                name: Some(name.into()),
                ..TableCreateOptions::default()
            };
            s.create_table(sheet, 0, 0, 1, last, options).unwrap();
        }
        for (cell, input) in [
            ("H1", "=SUM(OldData[OldPrice])"),
            (
                "H2",
                "=SUM(olddata[[#Data],[OldPrice]])&\" Old OldData[OldPrice]\"",
            ),
            ("H3", "=SUM(OldData[[OldPrice]:[Qty]])"),
            ("H4", "=SUM(OldData[OldPrice]:OldData[Qty])"),
            ("H5", "=SUM(OldData[OldPrice])+SUM(OldData[Qty])"),
            ("H6", "=SUM(NewData[OldPrice])"),
        ] {
            put(&mut s, cell, input);
        }
        let other = "=SUM(OldData[OldPrice])";
        s.set_cell_input(1, 0, 7, other).unwrap();
        s
    };
    let on_other = |s: &EditSession| {
        let cell = s.workbook().sheets[1].get_cell(0, 7).unwrap();
        let text = cell.formula.as_deref().unwrap().to_owned();
        (text, cell.value.clone())
    };
    let shows = |s: &EditSession| ["H1", "H2", "H3", "H4", "H5", "H6"].map(|cell| shown(s, cell));
    let formulas = |s: &EditSession| ["H1", "H2", "H3", "H4", "H5", "H6"].map(|c| formula(s, c));
    let before = ["3", "3 Old OldData[OldPrice]", "8", "8", "8", "70"];

    for (place, count, others, last) in [
        // The header on the other sheet stays, so the formula for it is only a text.
        (
            ReplaceIn::Sheet(0),
            7,
            ["OldPrice", "NewPrice", "Qty"],
            ("SUM(NewData[NewPrice])", "80"),
        ),
        (
            ReplaceIn::Workbook,
            9,
            ["NewPrice2", "NewPrice", "Qty"],
            ("SUM(NewData[NewPrice2])", "70"),
        ),
    ] {
        let mut s = book();
        assert_eq!(shows(&s), before);
        let old = formulas(&s);
        let report = s.replace("Old", "New", with_formulas(), place).unwrap();
        assert_eq!((report.cells, report.left), (count, 0));
        let check = |s: &EditSession| {
            assert_eq!(names(s, 0), ["NewPrice", "Qty"]);
            assert_eq!(names(s, 1), others);
            // `Qty` keeps its name, so a reference to only that one is a text like any other.
            let now = [
                "SUM(OldData[NewPrice])",
                "SUM(olddata[[#Data],[NewPrice]])&\" New NewData[NewPrice]\"",
                "SUM(OldData[[NewPrice]:[Qty]])",
                "SUM(OldData[NewPrice]:OldData[Qty])",
                "SUM(OldData[NewPrice])+SUM(NewData[Qty])",
                last.0,
            ];
            for (at, (now, wanted)) in formulas(s).iter().zip(now).enumerate() {
                assert_eq!(now, wanted, "H{}", at + 1);
            }
            let values = ["3", "3 New NewData[NewPrice]", "8", "8", "203", last.1];
            assert_eq!(shows(s), values);
            let wanted = ("SUM(OldData[NewPrice])".to_owned(), CellValue::Number(3.));
            assert_eq!(on_other(s), wanted);
        };
        check(&s);
        let mut again = EditSession::from_workbook(reopened(s.workbook()));
        check(&again);
        // These are calculated, and do not come from the file.
        put(&mut again, "A2", "4");
        again.set_cell_input(1, 1, 0, "71").unwrap();
        again.set_cell_input(1, 1, 1, "81").unwrap();
        assert_eq!(shown(&again, "H1"), "4");
        assert_eq!(shown(&again, "H3"), "9");
        assert_eq!(shown(&again, "H4"), "9");
        assert_eq!(shown(&again, "H5"), "204");
        let wanted = if last.1 == "80" { "81" } else { "71" };
        assert_eq!(shown(&again, "H6"), wanted);
        assert_eq!(on_other(&again).1, CellValue::Number(4.));

        assert!(s.undo());
        assert_eq!(names(&s, 0), ["OldPrice", "Qty"]);
        assert_eq!((formulas(&s), shows(&s)), (old, before.map(String::from)));
        assert!(s.redo());
        check(&s);

        // One name that is too long keeps the formulas as they are, too.
        let long = "n".repeat(255);
        refused(&mut book(), TABLE_NAME_MESSAGE, |s| {
            s.replace("Old", &long, with_formulas(), place).map(drop)
        });
    }
}

/// The names of all three columns have the text, and a wrong one is another column, so its sum is
/// another one as well.
#[test]
fn a_column_after_a_space_stays_in_its_table() {
    let cells = ["H1", "H2", "H3", "H4"];
    let formulas = |s: &EditSession| cells.map(|cell| formula(s, cell));
    let shows = |s: &EditSession| cells.map(|cell| shown(s, cell));
    let old = [
        "SUM(Tbl [aa]:Tbl[aX])",
        "SUM(Tbl[a] : Tbl  [aX])",
        "SUM(Tbl [[#Data],[aa]])&\" a\"",
        "SUM(Tbl [aa])+SUM(Tbl [a])",
    ];
    for place in [
        Some(ReplaceIn::Sheet(0)),
        Some(ReplaceIn::Workbook),
        // Only one header, and typed.
        None,
    ] {
        let mut s = session(&[
            ("A1", "aa"),
            ("B1", "a"),
            ("C1", "aX"),
            ("A2", "3"),
            ("B2", "5"),
            ("C2", "7"),
        ]);
        let options = TableCreateOptions {
            name: Some("Tbl".into()),
            ..TableCreateOptions::default()
        };
        s.create_table(0, 0, 0, 1, 2, options).unwrap();
        for (cell, input) in cells.iter().zip(old) {
            put(&mut s, cell, &format!("={input}"));
        }
        assert_eq!(shows(&s), ["15", "12", "3 a", "8"]);
        let (headers, wanted, text) = match place {
            Some(place) => {
                s.replace("a", "aa", with_formulas(), place).unwrap();
                let wanted = [
                    "SUM(Tbl[aaaa]:Tbl[aaX])",
                    "SUM(Tbl[aa] : Tbl[aaX])",
                    "SUM(Tbl[[#Data],[aaaa]])&\" aa\"",
                    "SUM(Tbl[aaaa])+SUM(Tbl[aa])",
                ];
                (["aaaa", "aa", "aaX"], wanted, "aa")
            }
            None => {
                put(&mut s, "A1", "b");
                let wanted = [
                    "SUM(Tbl[b]:Tbl[aX])",
                    old[1],
                    "SUM(Tbl[[#Data],[b]])&\" a\"",
                    "SUM(Tbl[b])+SUM(Tbl [a])",
                ];
                (["b", "a", "aX"], wanted, "a")
            }
        };
        let check = |s: &EditSession, [first, second, third, last]: [u32; 4]| {
            assert_eq!(names(s, 0), headers);
            let third = format!("{third} {text}");
            let wanted = [
                first.to_string(),
                second.to_string(),
                third,
                last.to_string(),
            ];
            assert_eq!(shows(s), wanted);
        };
        let before = [15, 12, 3, 8];
        for _ in 0..2 {
            assert_eq!(formulas(&s), wanted);
            check(&s, before);
            s.recalculate_in_place_with_date(None).unwrap();
            check(&s, before);
            assert!(s.undo());
            assert_eq!(names(&s, 0), ["aa", "a", "aX"]);
            assert_eq!(formulas(&s), old);
            assert_eq!(shows(&s), ["15", "12", "3 a", "8"]);
            assert!(s.redo());
        }
        let mut again = EditSession::from_workbook(reopened(s.workbook()));
        again.recalculate_with_date(None).unwrap();
        check(&again, before);
        put(&mut again, "A2", "4");
        check(&again, [16, 12, 4, 9]);
        put(&mut again, "C2", "10");
        check(&again, [19, 15, 4, 9]);
        let mut last = EditSession::from_workbook(reopened(again.workbook()));
        last.recalculate_with_date(None).unwrap();
        check(&last, [19, 15, 4, 9]);
    }
}

/// `Tbl` in A1:B2 with one sum for each column. The header in A1 is `_x005F_x0041_` in a file,
/// so only its text tells that `_X0041_` is the same name for a reference.
fn with_written_name() -> EditSession {
    let mut s = session(&[("A1", "_x0041_"), ("B1", "Price"), ("A2", "3"), ("B2", "5")]);
    let options = TableCreateOptions {
        name: Some("Tbl".into()),
        ..TableCreateOptions::default()
    };
    s.create_table(0, 0, 0, 1, 1, options).unwrap();
    put(&mut s, "H1", "=SUM(Tbl[_x0041_])");
    put(&mut s, "H2", "=SUM(Tbl[Price])");
    s
}

#[test]
fn a_new_name_is_not_one_that_finds_another_column() {
    let more: [(&str, Way); 2] = [
        ("formulas on a sheet", |s, text| {
            s.replace("Price", text, with_formulas(), ReplaceIn::Sheet(0))
                .map(drop)
        }),
        ("formulas in the workbook", |s, text| {
            s.replace("Price", text, with_formulas(), ReplaceIn::Workbook)
                .map(drop)
        }),
    ];
    for (way, edit) in WAYS.into_iter().chain(more) {
        let mut s = with_written_name();
        if way == "many" {
            // It takes no numbers at all.
            refused(&mut s, INPUT_HEADER_MESSAGE, |s| edit(s, "_X0041_"));
            continue;
        }
        edit(&mut s, "_X0041_").unwrap();
        let check = |s: &EditSession, sums: [&str; 2]| {
            assert_eq!(names(s, 0), ["_x005F_x0041_", "_X0041_2"], "{way}");
            assert_eq!([shown(s, "A1"), shown(s, "B1")], ["_x0041_", "_X0041_2"]);
            assert_eq!(formula(s, "H1"), "SUM(Tbl[_x0041_])", "{way}");
            assert_eq!(formula(s, "H2"), "SUM(Tbl[_X0041_2])", "{way}");
            assert_eq!([shown(s, "H1"), shown(s, "H2")], sums, "{way}");
        };
        for _ in 0..2 {
            check(&s, ["3", "5"]);
            s.recalculate_in_place_with_date(None).unwrap();
            check(&s, ["3", "5"]);
            assert!(s.undo());
            assert_eq!(names(&s, 0), ["_x005F_x0041_", "Price"], "{way}");
            assert_eq!(formula(&s, "H2"), "SUM(Tbl[Price])", "{way}");
            assert_eq!(shown(&s, "H2"), "5", "{way}");
            assert!(s.redo());
        }
        let mut again = EditSession::from_workbook(reopened(s.workbook()));
        again.recalculate_with_date(None).unwrap();
        check(&again, ["3", "5"]);
        // Each sum has the cells of its own column.
        put(&mut again, "B2", "9");
        check(&again, ["3", "9"]);
        put(&mut again, "A2", "4");
        check(&again, ["4", "9"]);
    }
}

#[test]
fn a_name_that_only_its_own_column_had_stays_as_it_is_typed() {
    for (way, edit) in WAYS {
        // The other column gives its name up first.
        let mut s = with_written_name();
        put(&mut s, "A1", "Item");
        edit(&mut s, "_X0041_").unwrap();
        assert_eq!(names(&s, 0), ["Item", "_X0041_"], "{way}");
        assert_eq!(formula(&s, "H2"), "SUM(Tbl[_X0041_])", "{way}");
        assert_eq!([shown(&s, "H1"), shown(&s, "H2")], ["3", "5"], "{way}");
    }
    let mut s = with_written_name();
    let both = [(0, 0, "_X0041_"), (0, 1, "_x0041_")];
    refused(&mut s, INPUT_HEADER_MESSAGE, |s| input(s, &both));
    input(&mut s, &[(0, 0, "Price"), (0, 1, "_X0041_")]).unwrap();
    for s in [&s, &EditSession::from_workbook(reopened(s.workbook()))] {
        assert_eq!(names(s, 0), ["Price", "_X0041_"]);
        assert_eq!(formula(s, "H1"), "SUM(Tbl[Price])");
        assert_eq!(formula(s, "H2"), "SUM(Tbl[_X0041_])");
        assert_eq!([shown(s, "H1"), shown(s, "H2")], ["3", "5"]);
    }
    // Another way to write its own name needs no number.
    put(&mut s, "B1", "_x0041_");
    assert_eq!(names(&s, 0), ["Price", "_x005F_x0041_"]);
    assert_eq!(formula(&s, "H2"), "SUM(Tbl[_x0041_])");
    assert_eq!(shown(&s, "H2"), "5");
}

#[test]
fn headers_that_are_pasted_together_take_no_name_from_a_later_one() {
    for (headers, after) in [
        (
            ["_x0041_", "_X0041_", "_X0041_2"],
            ["_x0041_", "_X0041_3", "_X0041_2"],
        ),
        (["Qty", "qty", "QTY2"], ["Qty", "qty3", "QTY2"]),
        (
            ["", "Column1", "column2"],
            ["Column3", "Column1", "column2"],
        ),
        // `_x0042_2` is B2 in the way of a file.
        (["_x0042_", "_X0042_", "B2"], ["_x0042_", "_X0042_3", "B2"]),
        (
            ["_X0041__X0042_", "_x0041__X0042_", "A_X0042_2"],
            ["_X0041__X0042_", "_x0041__X0042_3", "A_X0042_2"],
        ),
        (
            ["_X0041_X0042_", "_x0041_X0042_", "_X0041B2"],
            ["_X0041_X0042_", "_x0041_X0042_3", "_X0041B2"],
        ),
    ] {
        let mut s = session(&[
            ("A1", "One"),
            ("B1", "Two"),
            ("C1", "Three"),
            ("A2", "3"),
            ("B2", "5"),
            ("C2", "7"),
        ]);
        let options = TableCreateOptions {
            name: Some("Tbl".into()),
            ..TableCreateOptions::default()
        };
        s.create_table(0, 0, 0, 1, 2, options).unwrap();
        let cells = ["H1", "H2", "H3"];
        for (cell, name) in cells.into_iter().zip(["One", "Two", "Three"]) {
            put(&mut s, cell, &format!("=SUM(Tbl[{name}])"));
        }
        let clip = Clip::from_text(&headers.join("\t")).unwrap();
        paste(&mut s, "A1", &clip);
        let mut values = [3, 5, 7];
        for round in 1..=3 {
            s.recalculate_with_date(None).unwrap();
            for (col, input) in [("B2", 1), ("C2", 2)] {
                for (i, name) in after.into_iter().enumerate() {
                    assert_eq!(shown(&s, ["A1", "B1", "C1"][i]), name);
                    assert_eq!(formula(&s, cells[i]), format!("SUM(Tbl[{name}])"));
                    assert_eq!(shown(&s, cells[i]), values[i].to_string(), "{name}");
                }
                values[input] += round * 10;
                put(&mut s, col, &values[input].to_string());
            }
            s = EditSession::from_workbook(reopened(s.workbook()));
        }
    }
}

/// A number only has to be free where a reference could mean the other name, so a long header
/// keeps its last letter beside names with numbers.
#[test]
fn a_long_header_has_room_for_the_number_that_it_needs() {
    let long = format!("_X0041_{}Z", "n".repeat(246));
    let second = format!("{long}2");
    let typed: fn(&mut EditSession, &str) = |s, text| put(s, "B1", text);
    let pasted: fn(&mut EditSession, &str) = |s, text| {
        paste(s, "B1", &Clip::from_text(text).unwrap());
    };
    for edit in [typed, pasted] {
        let mut cells = vec![("A1".to_owned(), long.clone()), ("B1".into(), "Two".into())];
        for (col, number) in ('C'..='J').zip(2..) {
            cells.push((format!("{col}1"), format!("Price{number}")));
        }
        for (col, number) in ('A'..='J').zip(1..) {
            cells.push((format!("{col}2"), number.to_string()));
        }
        let cells: Vec<(&str, &str)> = cells.iter().map(|(at, text)| (&**at, &**text)).collect();
        let mut s = session(&cells);
        let options = TableCreateOptions {
            name: Some("Tbl".into()),
            ..TableCreateOptions::default()
        };
        s.create_table(0, 0, 0, 1, 9, options).unwrap();
        put(&mut s, "L1", "=SUM(Tbl[Two])");
        put(&mut s, "L2", "=SUM(Tbl[Price2])");
        edit(&mut s, &long);
        for round in 1..=3 {
            s.recalculate_with_date(None).unwrap();
            assert_eq!([shown(&s, "A1"), shown(&s, "B1")], [&*long, &*second]);
            assert_eq!(formula(&s, "L1"), format!("SUM(Tbl[{second}])"));
            assert_eq!([shown(&s, "L1"), shown(&s, "L2")], ["2", "3"]);
            put(&mut s, "B2", &(round * 10).to_string());
            assert_eq!(shown(&s, "L1"), (round * 10).to_string());
            put(&mut s, "B2", "2");
            s = EditSession::from_workbook(reopened(s.workbook()));
        }
    }
}

/// The sign for Kelvin is a K in any case, but a reference with it finds no name in ASCII.
#[test]
fn a_header_with_a_letter_like_an_ascii_one_keeps_its_references() {
    let second = "\u{212a}_X0041_";
    let mut s = session(&[
        ("A1", "K_X0041_"),
        ("B1", "Two"),
        ("C1", "\u{212a}A"),
        ("A2", "3"),
        ("B2", "5"),
        ("C2", "7"),
    ]);
    let options = TableCreateOptions {
        name: Some("Tbl".into()),
        ..TableCreateOptions::default()
    };
    s.create_table(0, 0, 0, 1, 2, options).unwrap();
    put(&mut s, "H1", "=SUM(Tbl[Two])");
    put(&mut s, "B1", second);
    put(&mut s, "H2", "=SUM(Tbl[\u{212a}_x0041_])");
    put(&mut s, "H3", "=SUM(Tbl[K_x0041_])");
    for _ in 0..3 {
        // The same headers again, one after the other and at once.
        put(&mut s, "A1", "K_X0041_");
        put(&mut s, "B1", second);
        let all = ["K_X0041_", second, "\u{212a}A"].join("\t");
        paste(&mut s, "A1", &Clip::from_text(&all).unwrap());
        s.recalculate_with_date(None).unwrap();
        assert_eq!(names(&s, 0), ["K_X0041_", second, "\u{212a}A"]);
        for (cell, wanted) in [("H1", "5"), ("H2", "5"), ("H3", "3")] {
            assert_eq!(shown(&s, cell), wanted, "{cell}");
        }
        s = EditSession::from_workbook(reopened(s.workbook()));
    }
}

/// Headers that are pasted together get a number only if it has to be, and room for it is there.
#[test]
fn long_headers_that_are_pasted_together_keep_their_last_letter() {
    let middle = "n".repeat(246);
    let numbered =
        |own: &str, first| -> Vec<String> { (first..10).map(|i| format!("{own}{i}")).collect() };
    let two = |own: &str| vec![own.to_owned(); 2];
    // `_x212A_` is the sign for Kelvin, which finds no K in ASCII.
    let kelvin = two(&format!("_X212A_{middle}Z"));
    let ascii = numbered(&format!("K{middle}Z"), 2);
    let own = two(&format!("_X0041_{middle}Z"));
    let pairs = (0..1_000).flat_map(|i| two(&format!("_X0041_v{i}q2")));
    let many = [pairs.collect(), own, numbered("Price", 3)].concat();
    // One number is left for two long names, and only the shorter one can have another one.
    let short = "n".repeat(253);
    let long = format!("{short}1");
    let others = (2..20).filter(|i| *i != 12).map(|i| format!("{short}{i}"));
    let scarce = [two(&short), two(&long), others.collect()].concat();
    for (headers, at) in [
        (scarce, 3),
        ([kelvin.clone(), ascii.clone()].concat(), 1),
        ([ascii, kelvin].concat(), 9),
        (many, 2_001),
    ] {
        let line = |cell: &dyn Fn(usize) -> String| -> String {
            let cells: Vec<String> = (0..headers.len()).map(cell).collect();
            cells.join("\t")
        };
        let old = line(&|i| format!("Name{i}"));
        let text = format!("{old}\n{}", line(&|i| (i + 1).to_string()));
        let mut s = session(&[]);
        paste(&mut s, "A1", &Clip::from_text(&text).unwrap());
        let options = TableCreateOptions {
            name: Some("Tbl".into()),
            ..TableCreateOptions::default()
        };
        let last = headers.len() as u32 - 1;
        s.create_table(0, 0, 0, 1, last, options).unwrap();
        put(&mut s, "A5", &format!("=SUM(Tbl[Name{at}])"));
        paste(&mut s, "A1", &Clip::from_text(&headers.join("\t")).unwrap());
        let second = format!("{}2", headers[at]);
        let check = |s: &EditSession| {
            let names = names(s, 0);
            assert_eq!(names[at], second);
            assert_eq!(names[at - 1], headers[at]);
            assert!(names.iter().zip(&headers).all(|(a, b)| a.starts_with(&**b)));
            assert_eq!(formula(s, "A5"), format!("SUM(Tbl[{second}])"));
            assert_eq!(shown(s, "A5"), (at + 1).to_string());
        };
        check(&s);
        assert!(s.undo());
        assert_eq!(formula(&s, "A5"), format!("SUM(Tbl[Name{at}])"));
        assert!(s.redo());
        check(&s);
        let mut again = EditSession::from_workbook(reopened(s.workbook()));
        again.recalculate_with_date(None).unwrap();
        check(&again);
    }
}

/// A pasted name in ASCII moves to another number for a later one. The sign for Kelvin may not
/// share the number that it had before, or a formula would go to that column.
#[test]
fn formulas_keep_their_columns_when_pasted_headers_move_to_other_numbers() {
    let end = "n".repeat(252);
    let (short, kelvin) = (format!("K{end}"), format!("\u{212a}{end}"));
    let long = format!("{short}1");
    let first = [&short, &long, &long, &kelvin, &kelvin, &short, &long].map(String::clone);
    let others = (3..100).filter(|number| !(12..14).contains(number));
    let others = others.map(|number| format!("{short}{number}"));
    let headers: Vec<String> = first.into_iter().chain(others).collect();

    let old: Vec<String> = (1..=headers.len()).map(|i| format!("Name{i}")).collect();
    let values: Vec<String> = (1..=headers.len()).map(|i| i.to_string()).collect();
    let text = format!("{}\n{}", old.join("\t"), values.join("\t"));
    let mut s = session(&[]);
    paste(&mut s, "A1", &Clip::from_text(&text).unwrap());
    let options = TableCreateOptions {
        name: Some("Tbl".into()),
        ..TableCreateOptions::default()
    };
    let last = headers.len() as u32 - 1;
    s.create_table(0, 0, 0, 1, last, options).unwrap();
    for i in 1..=7 {
        put(
            &mut s,
            &format!("A{}", i + 4),
            &format!("=SUM(Tbl[Name{i}])"),
        );
    }
    paste(&mut s, "A1", &Clip::from_text(&headers.join("\t")).unwrap());
    let check = |s: &EditSession| {
        let names = names(s, 0);
        assert!(names.iter().zip(&headers).all(|(a, b)| a.starts_with(&**b)));
        for i in 1..=7 {
            let cell = format!("A{}", i + 4);
            assert_eq!(formula(s, &cell), format!("SUM(Tbl[{}])", names[i - 1]));
            assert_eq!(shown(s, &cell), i.to_string());
        }
    };
    check(&s);
    s.recalculate_with_date(None).unwrap();
    check(&s);
    let mut again = EditSession::from_workbook(reopened(s.workbook()));
    again.recalculate_with_date(None).unwrap();
    check(&again);
}

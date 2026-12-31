//! Tables from a range and back, their totals, their looks, and references to them.
use jadawel_core::edit::{TableSetup, TABLE_ROOM_MESSAGE, TABLE_ROWS_MESSAGE};
use jadawel_core::model::{ChartKind, Color, MergedRange};
use jadawel_core::table_looks::{Layout, Look, HUES, LAYOUTS};
use jadawel_core::{
    effective_cell_style, parse_bytes, wcag_contrast_ratio, write_xlsx, CellError, CellValue,
    EditSession, SecurityLimits, StylePatch, Workbook,
};

fn sheet(rows: &[&[&str]]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate() {
            s.set_cell_input(0, r as u32, c as u32, text).unwrap();
        }
    }
    s
}

fn sales() -> EditSession {
    sheet(&[
        &["Branch", "Units", "Amount"],
        &["North", "3", "30"],
        &["South", "4", "44.5"],
        &["West", "5", "50"],
    ])
}

const SALES: MergedRange = MergedRange {
    start_row: 0,
    start_col: 0,
    end_row: 3,
    end_col: 2,
};

fn setup(style: Option<Look>) -> TableSetup {
    TableSetup {
        name: "Sales".into(),
        header_row: true,
        total_row: false,
        banded_rows: true,
        banded_columns: false,
        first_column: false,
        last_column: false,
        style: style.map(Look::style_name),
        total_label: "Total".into(),
    }
}

fn look(layout: Layout) -> Option<Look> {
    Some(Look { hue: 2, layout })
}

fn text(s: &EditSession, row: u32, col: u32) -> String {
    let book = s.workbook();
    book.sheets[0].formatted_cell_text(row, col, book)
}

fn number(book: &Workbook, row: u32, col: u32) -> f64 {
    match book.sheets[0].get_cell(row, col).map(|c| &c.value) {
        Some(CellValue::Number(n)) => *n,
        other => panic!("{row},{col}: {other:?}"),
    }
}

fn formula(s: &EditSession, row: u32, col: u32) -> String {
    let cell = s.workbook().sheets[0].get_cell(row, col);
    let text = cell.and_then(|c| c.formula.as_deref());
    text.unwrap_or_default().to_string()
}

fn fill(book: &Workbook, row: u32, col: u32) -> Option<Color> {
    effective_cell_style(book, &book.sheets[0], row, col)
        .fill
        .background
}

fn saved(s: &EditSession, name: &str) -> Workbook {
    let bytes = write_xlsx(s.workbook()).unwrap();
    // CI checks these files with the Open XML SDK.
    if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            std::path::Path::new(&dir).join(format!("{name}.xlsx")),
            &bytes,
        )
        .unwrap();
    }
    parse_bytes(&bytes, Some("t.xlsx"), &SecurityLimits::default()).unwrap()
}

#[test]
fn a_range_becomes_a_table_with_totals_in_one_step() {
    let mut s = sales();
    let before = s.workbook().clone();
    let mut wanted = setup(look(Layout::Strong));
    wanted.total_row = true;
    let id = s.format_as_table(0, SALES, &wanted).unwrap();
    let table = s.workbook().sheets[0].table_by_id(id).unwrap();
    assert_eq!((table.range.end_row, table.total_row), (4, true));
    assert_eq!(table.display_name, "Sales");
    assert_eq!(table.columns[0].totals_row_label.as_deref(), Some("Total"));
    assert_eq!(table.columns[2].totals_row_function.as_deref(), Some("sum"));
    assert_eq!(text(&s, 4, 0), "Total");
    assert_eq!(formula(&s, 4, 2), "SUBTOTAL(109,Sales[Amount])");
    assert_eq!(number(s.workbook(), 4, 2), 124.5);

    let book = saved(&s, "table-strong");
    let again = &book.sheets[0].tables[0];
    assert_eq!(TableSetup::of(again), wanted);
    assert_eq!(number(&book, 4, 2), 124.5);
    for row in 0..5 {
        for col in 0..3 {
            assert_eq!(fill(&book, row, col), fill(s.workbook(), row, col));
        }
    }

    assert!(s.undo());
    assert_eq!(s.workbook().sheets[0].tables.len(), 0);
    assert_eq!(s.workbook().sheets[0].cells, before.sheets[0].cells);
    assert!(s.redo());
    assert_eq!(number(s.workbook(), 4, 2), 124.5);
}

#[test]
fn a_total_makes_room_and_leaves_no_trace() {
    let mut s = sales();
    s.set_cell_input(0, 4, 0, "A note").unwrap();
    let id = {
        let mut plain = setup(None);
        plain.total_row = true;
        s.format_as_table(0, SALES, &plain).unwrap()
    };
    assert_eq!(text(&s, 4, 0), "Total");
    assert_eq!(text(&s, 5, 0), "A note");

    // A total that a person typed comes back with the row.
    s.set_cell_input(0, 4, 1, "=SUBTOTAL(101,[Units])").unwrap();
    s.set_cell_input(0, 4, 0, "All").unwrap();
    let column = |s: &EditSession, i: usize| s.workbook().sheets[0].tables[0].columns[i].clone();
    assert_eq!(
        column(&s, 1).totals_row_function.as_deref(),
        Some("average")
    );
    assert_eq!(column(&s, 0).totals_row_label.as_deref(), Some("All"));
    s.change_table(0, id, &setup(None)).unwrap();
    assert_eq!(text(&s, 4, 0), "");
    let mut on = setup(None);
    on.total_row = true;
    s.change_table(0, id, &on).unwrap();
    assert_eq!(text(&s, 4, 0), "All");
    assert_eq!(number(s.workbook(), 4, 1), 4.0);
    assert_eq!(text(&s, 5, 0), "A note");

    // Text that looks like a letter in a file stays what it is.
    s.set_cell_input(0, 4, 0, "'_x0041_").unwrap();
    let label = column(&s, 0).totals_row_label;
    assert_eq!(label.as_deref(), Some("_x005F_x0041_"));
    s.change_table(0, id, &setup(None)).unwrap();
    s.change_table(0, id, &on).unwrap();
    assert_eq!(text(&s, 4, 0), "_x0041_");

    s.set_cell_input(0, 4, 1, "=SUM([Units])*2").unwrap();
    assert_eq!(column(&s, 1).totals_row_function.as_deref(), Some("custom"));
    assert_eq!(
        column(&s, 1).totals_row_formula.as_deref(),
        Some("SUM([Units])*2")
    );
    s.clear_range(0, 4, 0, 4, 2).unwrap();
    assert_eq!(column(&s, 1).totals_row_function, None);
    assert_eq!(column(&s, 0).totals_row_label, None);
    saved(&s, "table-totals");
}

#[test]
fn the_header_goes_and_comes_back_without_taking_data() {
    let mut s = sales();
    let id = s.format_as_table(0, SALES, &setup(None)).unwrap();
    let mut off = setup(None);
    off.header_row = false;
    s.change_table(0, id, &off).unwrap();
    assert_eq!(text(&s, 0, 0), "");
    assert_eq!(text(&s, 1, 0), "North");
    assert_eq!(s.workbook().sheets[0].tables[0].range.start_row, 1);
    s.set_cell_input(0, 0, 5, "=SUM(Sales[Amount])").unwrap();
    assert_eq!(number(s.workbook(), 0, 5), 124.5);
    saved(&s, "table-without-header");

    // Something else is where the header was, so a row is added.
    s.set_cell_input(0, 0, 0, "Title").unwrap();
    s.change_table(0, id, &setup(None)).unwrap();
    assert_eq!(text(&s, 0, 0), "Title");
    assert_eq!(text(&s, 1, 0), "Branch");
    assert_eq!(text(&s, 2, 0), "North");
    assert_eq!(number(s.workbook(), 0, 5), 124.5);
}

#[test]
fn a_table_that_cannot_be_made_changes_nothing() {
    let mut s = sales();
    let revision = s.revision();
    let one_row = MergedRange {
        end_row: 0,
        ..SALES
    };
    let error = s.format_as_table(0, one_row, &setup(None)).unwrap_err();
    assert!(error.to_string().contains(TABLE_ROWS_MESSAGE));
    let mut bad = setup(look(Layout::Columns));
    bad.name = "A1".into();
    assert!(s.format_as_table(0, SALES, &bad).is_err());
    s.format_as_table(0, SALES, &setup(None)).unwrap();
    // The name is checked before anything else changes.
    let id = s.workbook().sheets[0].tables[0].id;
    bad.total_row = true;
    assert!(s.change_table(0, id, &bad).is_err());
    assert_eq!(s.workbook().sheets[0].tables[0].range.end_row, 3);
    assert!(s.undo());
    assert_eq!(s.revision(), revision);
    assert_eq!(s.workbook().custom_table_styles.len(), 0);
    // The same setup again is no step.
    let id = s.format_as_table(0, SALES, &setup(None)).unwrap();
    let revision = s.revision();
    s.change_table(0, id, &setup(None)).unwrap();
    assert_eq!(s.revision(), revision);
}

#[test]
fn every_text_in_every_look_can_be_read() {
    let paper = Color::rgb(255, 255, 255);
    for hue in 0..HUES.len() {
        for (name, layout) in LAYOUTS {
            for flags in 0..8 {
                let mut s = sales();
                let mut wanted = setup(Some(Look { hue, layout }));
                wanted.total_row = true;
                wanted.first_column = flags & 1 != 0;
                wanted.last_column = flags & 2 != 0;
                wanted.banded_columns = flags & 4 != 0;
                s.format_as_table(0, SALES, &wanted).unwrap();
                let book = s.workbook();
                for row in 0..5 {
                    for col in 0..3 {
                        let style = effective_cell_style(book, &book.sheets[0], row, col);
                        let ink = style.font.color.unwrap_or(Color::rgb(0, 0, 0));
                        let page = style.fill.background.unwrap_or(paper);
                        let contrast = wcag_contrast_ratio(ink, page);
                        assert!(contrast >= 4.5, "{hue} {name} {row},{col}: {contrast}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_colour_for_every_column_follows_the_table() {
    let mut s = sales();
    let yellow = Color::rgb(255, 240, 0);
    let patch = StylePatch {
        fill_color: Some(Some(yellow)),
        ..Default::default()
    };
    s.set_range_style(0, 2, 1, 2, 1, &patch).unwrap();
    let id = s
        .format_as_table(0, SALES, &setup(look(Layout::Columns)))
        .unwrap();
    let shades = |s: &EditSession, row| [0, 1, 2].map(|col| fill(s.workbook(), row, col));
    let header = shades(&s, 0);
    assert!(header.iter().all(Option::is_some));
    assert!(header[0] != header[1] && header[1] != header[2]);
    assert_eq!(fill(s.workbook(), 2, 1), Some(yellow));

    // A new row, in the table by typing under it.
    s.set_cell_input(0, 4, 0, "East").unwrap();
    assert_eq!(s.workbook().sheets[0].tables[0].range.end_row, 4);
    assert_eq!(shades(&s, 4), shades(&s, 1));
    // A row and a column in the middle.
    s.insert_rows(0, 2, 1).unwrap();
    assert_eq!(shades(&s, 2), shades(&s, 1));
    s.insert_cols(0, 1, 1).unwrap();
    assert_eq!(shades(&s, 0), header);
    saved(&s, "table-columns");

    // Another look takes the paint off, and only that.
    s.change_table(0, id, &setup(look(Layout::Rules))).unwrap();
    let book = s.workbook();
    assert_eq!(fill(book, 3, 2), Some(yellow));
    let direct = |row, col| {
        let cell = book.sheets[0].get_cell(row, col).unwrap();
        book.style(cell.style_id).fill.background
    };
    assert_eq!(direct(1, 0), None);
    assert_eq!(direct(0, 0), None);
}

#[test]
fn an_opened_file_gets_new_looks_next_to_its_own() {
    let mut s = sales();
    let blue = Look {
        hue: 0,
        layout: Layout::Strong,
    };
    s.format_as_table(0, SALES, &setup(Some(blue))).unwrap();
    let mut s = EditSession::from_workbook(saved(&s, "look-first"));
    for col in 5..8 {
        for (row, text) in ["Head", "1", "2"].iter().enumerate() {
            s.set_cell_input(0, row as u32, col, text).unwrap();
        }
    }
    let green = Look {
        hue: 3,
        layout: Layout::Titles,
    };
    let second = TableSetup {
        name: "Second".into(),
        ..setup(Some(green))
    };
    s.format_as_table(0, MergedRange::clamped(0, 5, 2, 7), &second)
        .unwrap();
    let again = saved(&s, "look-second");
    for (row, col) in [(0, 0), (1, 1), (0, 5), (1, 6), (2, 7)] {
        assert_eq!(fill(&again, row, col), fill(s.workbook(), row, col));
    }
    assert!(fill(&again, 0, 5).is_some() || fill(&again, 1, 6).is_some());
    let names: Vec<_> = again.custom_table_styles.iter().map(|t| &*t.name).collect();
    assert!(names.contains(&&*blue.style_name()) && names.contains(&&*green.style_name()));
    // An untouched file is the same file.
    let bytes = write_xlsx(&again).unwrap();
    let same = parse_bytes(&bytes, Some("t.xlsx"), &SecurityLimits::default()).unwrap();
    assert!(bytes == write_xlsx(&same).unwrap());
}

#[test]
fn a_range_again_looks_the_same_and_still_adds_up() {
    let mut s = sales();
    let mut wanted = setup(look(Layout::Titles));
    (wanted.total_row, wanted.first_column) = (true, true);
    let id = s.format_as_table(0, SALES, &wanted).unwrap();
    s.set_cell_input(0, 1, 5, "=SUM(Sales[Units])").unwrap();
    s.set_cell_input(0, 2, 5, "=Sales[[#Totals],[Amount]]")
        .unwrap();
    let looks = |s: &EditSession| -> Vec<_> {
        (0..5)
            .flat_map(|r| (0..3).map(move |c| (r, c)))
            .map(|(r, c)| effective_cell_style(s.workbook(), &s.workbook().sheets[0], r, c))
            .collect()
    };
    let before = looks(&s);
    s.table_to_range(0, id).unwrap();
    assert_eq!(s.workbook().sheets[0].tables.len(), 0);
    assert_eq!(looks(&s), before);
    assert_eq!(formula(&s, 4, 2), "SUBTOTAL(109,$C$2:$C$4)");
    assert_eq!(number(s.workbook(), 4, 2), 124.5);
    assert_eq!(formula(&s, 1, 5), "SUM($B$2:$B$4)");
    assert_eq!(number(s.workbook(), 1, 5), 12.0);
    assert_eq!(number(s.workbook(), 2, 5), 124.5);
    assert!(s.undo());
    assert_eq!(formula(&s, 1, 5), "SUM(Sales[Units])");
}

#[test]
fn formulas_read_tables() {
    let mut s = sales();
    s.format_as_table(0, SALES, &setup(None)).unwrap();
    s.add_sheet("Other", false).unwrap();
    let cases = [
        ("=SUM(Sales[Amount])", 124.5),
        ("=SUM(sales[units])", 12.0),
        ("=SUM(Sales)", 136.5),
        ("=COUNTA(Sales[#All])", 12.0),
        ("=COUNTA(Sales[[#Headers],[Units]])", 1.0),
        ("=COUNTA(Sales[[#Headers],[#Data],[Units]])", 4.0),
        ("=SUM(Sales[[Units]:[Amount]])", 136.5),
        ("=SUMIF(Sales[Branch],\"South\",Sales[Amount])", 44.5),
        ("=VLOOKUP(\"West\",Sales,3,FALSE)", 50.0),
    ];
    for (typed, expected) in cases {
        s.set_cell_input(1, 0, 0, typed).unwrap();
        let value = &s.workbook().sheets[1].get_cell(0, 0).unwrap().value;
        assert_eq!(*value, CellValue::Number(expected), "{typed}");
    }
    // In its own row, and after the cells that it reads.
    s.set_cell_input(0, 1, 3, "=2").unwrap();
    s.set_cell_input(0, 1, 2, "=[@Units]*10+D2").unwrap();
    assert_eq!(number(s.workbook(), 1, 2), 32.0);
    s.set_cell_input(1, 0, 0, "=SUM(Sales[Amount])").unwrap();
    s.set_cell_input(0, 1, 3, "=3").unwrap();
    let total = &s.workbook().sheets[1].get_cell(0, 0).unwrap().value;
    assert_eq!(*total, CellValue::Number(127.5));
    // A table that is not there.
    s.set_cell_input(1, 1, 0, "=SUM(Nothing[Amount])").unwrap();
    let value = &s.workbook().sheets[1].get_cell(1, 0).unwrap().value;
    assert!(matches!(value, CellValue::Error(_)), "{value:?}");
}

#[test]
fn arabic_tables_from_right_to_left() {
    let mut s = EditSession::new_blank(true);
    for (r, row) in [["الفرع", "المبلغ"], ["الرياض", "10"], ["جدة", "15"]]
        .iter()
        .enumerate()
    {
        for (c, text) in row.iter().enumerate() {
            s.set_cell_input(0, r as u32, c as u32, text).unwrap();
        }
    }
    let wanted = TableSetup {
        name: "المبيعات".into(),
        total_row: true,
        total_label: "الإجمالي".into(),
        ..setup(look(Layout::Columns))
    };
    let range = MergedRange::clamped(0, 0, 2, 1);
    s.format_as_table(0, range, &wanted).unwrap();
    assert_eq!(formula(&s, 3, 1), "SUBTOTAL(109,المبيعات[المبلغ])");
    assert_eq!(number(s.workbook(), 3, 1), 25.0);
    let book = saved(&s, "table-arabic");
    assert_eq!(number(&book, 3, 1), 25.0);
    assert_eq!(TableSetup::of(&book.sheets[0].tables[0]).name, "المبيعات");
    assert_eq!(text(&s, 3, 0), "الإجمالي");
}

#[test]
fn a_table_that_goes_leaves_no_name_in_another_table() {
    let mut s = sales();
    let id = s.format_as_table(0, SALES, &setup(None)).unwrap();
    for (row, text) in ["Share", "1", "2"].iter().enumerate() {
        s.set_cell_input(0, row as u32, 4, text).unwrap();
        s.set_cell_input(0, row as u32, 5, text).unwrap();
    }
    let mut other = setup(None);
    (other.name, other.total_row) = ("Shares".into(), true);
    let range = MergedRange {
        start_col: 4,
        end_col: 5,
        end_row: 2,
        ..SALES
    };
    s.format_as_table(0, range, &other).unwrap();
    let mut wb = s.workbook().clone();
    let shares = wb.sheets[0].tables.iter_mut().find(|t| t.id != id).unwrap();
    let [first, second] = shares.columns.as_mut_slice() else {
        panic!()
    };
    first.calculated_column_formula = Some("SUM(Sales[Units])+Sales[@Units]".into());
    first.totals_row_formula = Some("MAX(Sales[Amount])".into());
    // It has no such column, so there is nothing to put in its place.
    second.calculated_column_formula = Some("Sales[Nothing]".into());
    let mut s = EditSession::from_workbook(wb);
    s.table_to_range(0, id).unwrap();
    let [first, second] = s.workbook().sheets[0].tables[0].columns.as_slice() else {
        panic!()
    };
    assert_eq!(
        first.calculated_column_formula.as_deref(),
        Some("SUM($B$2:$B$4)+$B2")
    );
    assert_eq!(first.totals_row_formula.as_deref(), Some("MAX($C$2:$C$4)"));
    assert_eq!(second.calculated_column_formula, None);
}

/// Formulas with tables kept the result of the file before Jadawel read them. They have
/// the result of Excel now, or still keep it.
#[test]
fn results_of_a_file_are_replaced_by_right_ones() {
    const ONE_CELL: &str = "https://support.microsoft.com/en-us/office/implicit-intersection-operator-ce3be07b-0101-4450-a24e-c1c999be2b34";
    const TABLES: &str = "https://support.microsoft.com/en-us/office/using-structured-references-with-excel-tables-f5ed2452-2337-4f71-bed3-c8ae6d2b276e";
    const KEPT: &str = "from the file";
    let mut s = sales();
    s.format_as_table(0, SALES, &setup(None)).unwrap();
    let book = s.workbook().clone();
    for (typed, row, expected, source) in [
        ("Sales[@Units]*2", 2, "8", TABLES),
        ("SUM(Sales[@])", 2, "48.5", TABLES),
        (
            "SUM(Sales[[#This Row],[Units]:[Amount]])",
            2,
            "48.5",
            TABLES,
        ),
        ("COUNTA(Sales[#Headers])", 9, "3", TABLES),
        ("INDEX(Sales[Amount],2)", 9, "44.5", TABLES),
        ("ROWS(Sales)", 9, "3", TABLES),
        // The cell in the row of the formula, as in files of older versions.
        ("Sales[Units]*2", 2, "8", ONE_CELL),
        ("Sales[Units]*2", 9, "#VALUE!", ONE_CELL),
        // One cell after the other.
        (
            "SUM((Sales[Branch]=\"South\")*Sales[Units])",
            2,
            KEPT,
            TABLES,
        ),
        (
            "SUMPRODUCT((Sales[Branch]=\"South\")*Sales[Units])",
            2,
            "4",
            TABLES,
        ),
        // There is nothing like that.
        ("SUM(Sales[Nothing])", 2, KEPT, TABLES),
        ("SUM(Sales[#Totals])", 2, KEPT, TABLES),
        ("SUM(Sales[@Units])", 9, KEPT, TABLES),
    ] {
        let mut wb = book.clone();
        let cell = jadawel_core::model::Cell {
            value: CellValue::text(KEPT),
            formula: Some(typed.into()),
            ..Default::default()
        };
        wb.sheets[0].set_cell(row, 8, cell);
        let mut s = EditSession::from_workbook(wb);
        s.set_cell_input(0, 20, 10, "1").unwrap();
        assert_eq!(text(&s, row, 8), expected, "{typed} ({source})");
    }
}

/// Two lists next to each other, with a note under the first one and numbers beside it.
fn neighbors() -> EditSession {
    let mut s = sales();
    for (row, col, text) in [
        (4, 0, "A note"),
        (6, 1, "7"),
        (2, 4, "one"),
        (3, 4, "two"),
        (4, 4, "three"),
        (5, 4, "four"),
        (0, 6, "=B7*2"),
        (1, 6, "=SUM(B7:B8)"),
    ] {
        s.set_cell_input(0, row, col, text).unwrap();
    }
    s
}

#[test]
fn a_total_moves_only_the_cells_under_the_table() {
    let mut s = neighbors();
    let before = s.workbook().clone();
    let mut wanted = setup(None);
    wanted.total_row = true;
    s.format_as_table(0, SALES, &wanted).unwrap();
    assert_eq!(text(&s, 4, 0), "Total");
    assert_eq!(text(&s, 5, 0), "A note");
    assert_eq!(text(&s, 7, 1), "7");
    for (row, word) in [(2, "one"), (3, "two"), (4, "three"), (5, "four")] {
        assert_eq!(text(&s, row, 4), word);
    }
    assert_eq!(formula(&s, 0, 6), "B8*2");
    assert_eq!(formula(&s, 1, 6), "SUM(B8:B9)");
    assert_eq!(text(&s, 0, 6), "14");
    let book = saved(&s, "table-total-beside");
    assert_eq!(book.sheets[0].tables[0].range.end_row, 4);
    assert!(s.undo());
    assert_eq!(s.workbook().sheets[0].cells, before.sheets[0].cells);
}

#[test]
fn a_row_that_would_split_the_cells_beside_a_table_is_refused() {
    // The second table is under the first, and cannot move without its header.
    let mut s = neighbors();
    for (col, name) in ["X", "Y", "Z"].iter().enumerate() {
        s.set_cell_input(0, 4, col as u32, name).unwrap();
        s.set_cell_input(0, 5, col as u32, "1").unwrap();
    }
    let id = s.format_as_table(0, SALES, &setup(None)).unwrap();
    let mut other = setup(None);
    other.name = "Other".into();
    let under = MergedRange {
        start_row: 4,
        end_row: 5,
        ..SALES
    };
    s.format_as_table(0, under, &other).unwrap();
    let before = s.workbook().clone();
    let mut on = setup(None);
    on.total_row = true;
    let error = s.change_table(0, id, &on).unwrap_err();
    assert!(error.to_string().contains(TABLE_ROOM_MESSAGE));
    assert_eq!(s.workbook().sheets[0].cells, before.sheets[0].cells);
    // Without the cells beside it, the sheet gets a row.
    s.clear_range(0, 2, 4, 5, 4).unwrap();
    s.change_table(0, id, &on).unwrap();
    assert_eq!(text(&s, 4, 0), "Total");
    assert_eq!(text(&s, 5, 0), "X");
}

#[test]
fn a_cell_without_a_fill_stays_without_one() {
    let mut s = sales();
    s.format_as_table(0, SALES, &setup(look(Layout::Columns)))
        .unwrap();
    let band = fill(s.workbook(), 3, 1);
    assert!(band.is_some());
    let none = StylePatch {
        fill_color: Some(None),
        ..StylePatch::default()
    };
    s.set_range_style(0, 2, 1, 2, 1, &none).unwrap();
    s.insert_rows(0, 3, 1).unwrap();
    assert_eq!(fill(s.workbook(), 2, 1), None);
    assert_eq!(fill(s.workbook(), 3, 1), band);
    assert_eq!(fill(s.workbook(), 4, 1), band);
    s.insert_cols(0, 1, 1).unwrap();
    assert_eq!(fill(s.workbook(), 2, 2), None);
    assert!(fill(s.workbook(), 2, 1).is_some());
}

#[test]
fn a_name_in_let_wins_over_a_table() {
    let mut s = sales();
    let id = s.format_as_table(0, SALES, &setup(None)).unwrap();
    for (row, text, result) in [
        (0, "=LET(sales,5,sales*2)", "10"),
        (1, "=LET(x,2,Sales,x+1,SUM(Sales))", "3"),
        (2, "=LET(sales,SUM(Sales[Units]),sales+1)", "13"),
        // The value of a name does not know it yet.
        (3, "=LET(sales,ROWS(Sales),sales)", "3"),
        (4, "=LET(x,1,ROWS(Sales)+x)", "4"),
    ] {
        s.set_cell_input(0, row, 5, text).unwrap();
        assert_eq!(self::text(&s, row, 5), result, "{text}");
    }
    s.table_to_range(0, id).unwrap();
    assert_eq!(formula(&s, 0, 5), "LET(sales,5,sales*2)");
    assert_eq!(formula(&s, 2, 5), "LET(sales,SUM($B$2:$B$4),sales+1)");
    assert_eq!(text(&s, 0, 5), "10");
    assert_eq!(text(&s, 2, 5), "13");
}

#[test]
fn a_total_shifts_ranges_that_reach_past_the_moved_cells() {
    let mut s = sales();
    for (r, c, t) in [
        (4, 1, "a"),
        (5, 1, "b"),
        (6, 1, "c"),
        (4, 2, "1"),
        (5, 2, "2"),
        (6, 2, "3"),
        (5, 4, "x"),
        (0, 6, "=SUM(C5:C20)"),
        (1, 6, "=SUM(C6:C7)"),
        (2, 6, "=SUM(C2:C9)"),
        (3, 6, "=C8"),
        (4, 6, "=SUM(C:C)"),
        (5, 6, "=SUM(C5:E20)"),
        (6, 6, "=SUM(C5:C1048576)"),
        (7, 6, "=SUM(C2:C4)"),
        (8, 6, "=SUM(B5:C20)"),
    ] {
        s.set_cell_input(0, r, c, t).unwrap();
    }
    let chart = MergedRange {
        start_row: 4,
        start_col: 1,
        end_row: 8,
        end_col: 2,
    };
    s.insert_chart(0, chart, ChartKind::Column).unwrap();
    let mut book = s.workbook().clone();
    let home = book.sheets[0].name.clone();
    let name = format!("'{home}'!$C$5:$C$20");
    book.defined_names.insert("Below".into(), name);
    let mut s = EditSession::from_workbook(book);
    // The numbers of the rows that the chart reads.
    let chart_rows = |book: &Workbook| -> Vec<u32> {
        let series = &book.sheets[0].charts[0].series[0];
        let range = series.values_formula.as_deref().unwrap();
        let range = range.rsplit('!').next().unwrap();
        range
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|row| row.parse().ok())
            .collect()
    };
    let before = chart_rows(s.workbook());

    let mut on = setup(None);
    on.total_row = true;
    s.format_as_table(0, SALES, &on).unwrap();
    for (row, wanted) in [
        "SUM(C6:C21)",
        "SUM(C7:C8)",
        "SUM(C2:C10)",
        "C9",
        "SUM(C:C)",
        // As in Excel, a range with other columns in it stays.
        "SUM(C5:E20)",
        "SUM(C6:C1048576)",
        "SUM(C2:C4)",
        "SUM(B6:C21)",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(formula(&s, row as u32, 6), *wanted);
    }
    assert_eq!(text(&s, 0, 6), "6");
    assert_eq!(text(&s, 5, 4), "x");
    let book = s.workbook();
    assert!(book.defined_names["Below"].ends_with("$C$6:$C$21"));
    let after = chart_rows(book);
    assert!(!before.is_empty());
    assert_eq!(after, before.iter().map(|row| row + 1).collect::<Vec<_>>());
    let book = saved(&s, "table-total-ranges");
    assert_eq!(chart_rows(&book), after);
    assert!(s.undo());
    assert_eq!(formula(&s, 0, 6), "SUM(C5:C20)");
}

#[test]
fn a_cell_in_the_last_row_does_not_fall_out() {
    let mut s = neighbors();
    s.set_cell_input(0, 1_048_575, 1, "end").unwrap();
    let before = s.workbook().clone();
    let mut on = setup(None);
    on.total_row = true;
    assert!(s.format_as_table(0, SALES, &on).is_err());
    assert_eq!(s.workbook().sheets[0].cells, before.sheets[0].cells);
}

#[test]
fn formats_in_the_last_row_stay() {
    let mut s = neighbors();
    let red = StylePatch {
        fill_color: Some(Some(Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        })),
        ..StylePatch::default()
    };
    s.set_range_style(0, 1_048_575, 0, 1_048_575, 2, &red)
        .unwrap();
    let wanted = fill(s.workbook(), 1_048_575, 1);
    assert!(wanted.is_some());
    let mut on = setup(None);
    on.total_row = true;
    s.format_as_table(0, SALES, &on).unwrap();
    // The cells beside the table did not move, so this was not a whole row.
    assert_eq!(text(&s, 5, 4), "four");
    assert_eq!(text(&s, 5, 0), "A note");
    for col in 0..3 {
        assert_eq!(fill(s.workbook(), 1_048_575, col), wanted);
    }
}

#[test]
fn formulas_on_other_sheets_follow_the_cells_under_a_table() {
    let mut s = neighbors();
    let other = s.add_sheet("Other", false).unwrap();
    let home = s.workbook().sheets[0].name.clone();
    let cases = [
        ("B7", "B8"),
        ("SUM(B5:B20)", "SUM(B6:B21)"),
        ("SUM(B2:B9)", "SUM(B2:B10)"),
        ("SUM(B2:B4)", "SUM(B2:B4)"),
        ("SUM(B5:E20)", "SUM(B5:E20)"),
        ("E6", "E6"),
    ];
    let named = |f: &str| match f.strip_prefix("SUM(") {
        Some(range) => format!("SUM('{home}'!{range}"),
        None => format!("'{home}'!{f}"),
    };
    for (row, (before, _)) in cases.iter().enumerate() {
        let input = format!("={}", named(before));
        s.set_cell_input(other, row as u32, 0, &input).unwrap();
    }
    // The same address on its own sheet has nothing to do with it.
    s.set_cell_input(other, 9, 0, "=B7").unwrap();
    let mut on = setup(None);
    on.total_row = true;
    s.format_as_table(0, SALES, &on).unwrap();
    let read = |book: &Workbook, row: usize| -> String {
        let cell = book.sheets[other].get_cell(row as u32, 0).unwrap();
        cell.formula.as_deref().unwrap().replace('\'', "")
    };
    for book in [s.workbook(), &saved(&s, "table-total-elsewhere")] {
        for (row, (_, after)) in cases.iter().enumerate() {
            assert_eq!(read(book, row), named(after).replace('\'', ""));
        }
        assert_eq!(read(book, 9), "B7");
        let first = &book.sheets[other].get_cell(0, 0).unwrap().value;
        assert_eq!(*first, CellValue::Number(7.0));
    }
}

#[test]
fn an_option_gives_no_fill_back_that_was_taken() {
    let mut s = sales();
    let mut wanted = setup(look(Layout::Columns));
    let id = s.format_as_table(0, SALES, &wanted).unwrap();
    let none = StylePatch {
        fill_color: Some(None),
        ..StylePatch::default()
    };
    s.set_range_style(0, 2, 1, 2, 1, &none).unwrap();
    let band = fill(s.workbook(), 2, 0);
    wanted.first_column = true;
    wanted.total_row = true;
    s.change_table(0, id, &wanted).unwrap();
    assert_eq!(fill(s.workbook(), 2, 1), None);
    assert_ne!(fill(s.workbook(), 2, 0), band);
    assert!(fill(s.workbook(), 4, 1).is_some());
}

/// Each part of a table that Excel can name, and those that are no single block.
#[test]
fn formulas_read_every_part_of_a_table() {
    let mut s = sales();
    let mut wanted = setup(None);
    wanted.total_row = true;
    s.format_as_table(0, SALES, &wanted).unwrap();
    s.add_sheet("Other", false).unwrap();
    let on_other = |s: &mut EditSession, typed: &str| {
        s.set_cell_input(1, 0, 0, typed).unwrap();
        let cell = s.workbook().sheets[1].get_cell(0, 0).unwrap();
        cell.value.clone()
    };
    let spaced = "=COUNTA(Sales[ [#Headers], [#Data], [Units]:[Amount] ])";
    for (typed, expected) in [
        ("=SUM(Sales[[#Data],[#Totals],[Amount]])", 249.),
        ("=SUM(Sales[[#Totals],[#Data],[Amount]])", 249.),
        ("=SUM(Sales[[#Totals],[Amount]])", 124.5),
        ("=COUNTA(Sales[[#Headers],[#Data],[Branch]:[Units]])", 8.),
        (spaced, 8.),
        ("=COUNTA(Sales[[#Headers],[#Data]])", 12.),
        ("=COUNTA(Sales[[#All],[Units]:[Amount]])", 9.),
        ("=SUM(Sales[[#Data],[Units]])", 12.),
        // From the later column to the earlier one.
        ("=SUM(Sales[[Amount]:[Units]])", 136.5),
        // Two references with a colon between them.
        ("=SUM(Sales[Units]:Sales[Amount])", 136.5),
        ("=SUM(Sales[Units],Sales[Amount])", 136.5),
    ] {
        let value = on_other(&mut s, typed);
        assert_eq!(value, CellValue::Number(expected), "{typed}");
    }
    // Columns that are apart, and parts that are, are no single block.
    for typed in [
        "=SUM(Sales[[Branch],[Amount]])",
        "=SUM(Sales[[#Headers],[#Totals]])",
        "=SUM(Sales[[#Headers],[#Totals],[Amount]])",
        "=SUM(Sales[[#Data]:[Amount]])",
        "=SUM(Sales[[Units],[#Data]])",
        "=SUM(Sales[Nothing])",
        // Nothing can come after the last part.
        "=SUM(Sales[[Amount]x])",
        "=SUM(Sales[[#Data],[Amount]x])",
        "=SUM(Sales[[Units]:[Amount]x])",
        "=SUM(Sales[[Units]:[Amount],])",
    ] {
        let value = on_other(&mut s, typed);
        assert_eq!(value, CellValue::Error(CellError::Name), "{typed}");
    }
    // The row of the formula, in and beside the table.
    for (typed, expected) in [
        ("=SUM(Sales[@])", 48.5),
        ("=Sales[@Amount]", 44.5),
        ("=Sales[@[Amount]]", 44.5),
        ("=SUM(Sales[@[Units]:[Amount]])", 48.5),
        ("=SUM(Sales[[#This Row],[Units]:[Amount]])", 48.5),
        ("=Sales[[#This Row],[Units]]", 4.),
    ] {
        s.set_cell_input(0, 2, 5, typed).unwrap();
        assert_eq!(number(s.workbook(), 2, 5), expected, "{typed}");
    }
    let book = saved(&s, "table-parts");
    assert_eq!(number(&book, 2, 5), 4.);
}

/// Brackets, number signs and apostrophes in a header have an apostrophe before them.
#[test]
fn headers_with_signs_are_written_with_apostrophes() {
    let mut s = sheet(&[
        &["Item", "Net [#1]", "Owner's", "Tax #", "a:b, c"],
        &["Tea", "10", "1", "3", "5"],
        &["Mint", "20", "2", "4", "6"],
    ]);
    let range = MergedRange::clamped(0, 0, 2, 4);
    s.format_as_table(0, range, &setup(None)).unwrap();
    for (row, (typed, expected)) in [
        ("=SUM(Sales[Net '['#1']])", 30.),
        ("=SUM(Sales[Owner''s])", 3.),
        ("=SUM(Sales[Tax '#])", 7.),
        ("=SUM(Sales[[Tax '#]])", 7.),
        ("=SUM(Sales[[a:b, c]])", 11.),
        ("=SUM(Sales[[Net '['#1']]:[Tax '#]])", 40.),
        ("=SUM(Sales[[#All],[Owner''s]:[Tax '#]])", 10.),
    ]
    .into_iter()
    .enumerate()
    {
        s.set_cell_input(0, 5 + row as u32, 0, typed).unwrap();
        assert_eq!(number(s.workbook(), 5 + row as u32, 0), expected, "{typed}");
    }
    s.set_cell_input(0, 1, 6, "=SUM(Sales[@[Net '['#1']]:[Owner''s]])")
        .unwrap();
    assert_eq!(number(s.workbook(), 1, 6), 11.);
    let book = saved(&s, "table-signs");
    for (row, expected) in [30., 3., 7., 7., 11., 40., 10.].into_iter().enumerate() {
        assert_eq!(number(&book, 5 + row as u32, 0), expected);
    }
}

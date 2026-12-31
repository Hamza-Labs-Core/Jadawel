// SPDX-License-Identifier: MPL-2.0
//! Queries that join tables, and the scripts of their steps.
mod package;

use jadawel_core::edit::queries::{Import, JoinKind, QueryScript, Transform, MAX_SCRIPT};
use jadawel_core::table::TableCreateOptions;
use jadawel_core::{write_xlsx, CellValue, EditSession, SecurityLimits};
use package::Package;

fn fill(e: &mut EditSession, sheet: usize, rows: &[&[&str]]) {
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate() {
            e.set_cell_input(sheet, r as u32, c as u32, text).unwrap();
        }
    }
}

fn table(e: &mut EditSession, sheet: usize, name: &str, rows: &[&[&str]]) {
    fill(e, sheet, rows);
    let (last, end) = (rows.len() as u32 - 1, rows[0].len() as u32 - 1);
    let options = TableCreateOptions {
        name: Some(name.into()),
        header_row: true,
        ..Default::default()
    };
    e.create_table(sheet, 0, 0, last, end, options).unwrap();
}

/// Orders of three customers, of whom one is not in the other table, and one there has none.
fn shop() -> EditSession {
    let mut e = EditSession::new_blank(false);
    table(
        &mut e,
        0,
        "Orders",
        &[
            &["Customer", "Year", "Sales"],
            &["Ada", "2025", "30"],
            &["Badr", "2025", "5"],
            &["Ada", "2026", "20"],
            &["Cyrus", "2026", "7"],
        ],
    );
    let other = e.add_sheet("Lists", false).unwrap();
    table(
        &mut e,
        other,
        "People",
        &[
            &["Name", "Year", "City"],
            &["Ada", "2025", "Cairo"],
            &["Badr", "2025", "Amman"],
            &["Dina", "2026", "Tunis"],
        ],
    );
    e
}

fn rows(e: &EditSession, sheet: usize) -> Vec<String> {
    let sheet = &e.workbook().sheets[sheet];
    let query = sheet.query().unwrap();
    let text = |r: u32, c: u32| {
        let cell = sheet.get_cell(r, c);
        cell.map(|cell| cell.value.to_plain_string())
            .unwrap_or_default()
    };
    let row = |r| {
        let cells: Vec<String> = (0..query.columns).map(|c| text(r, c)).collect();
        cells.join("|")
    };
    (0..=query.rows).map(row).collect()
}

/// Do what a script says, as the editor of the app does.
fn build(e: &EditSession, text: &str) -> Result<Import, String> {
    let script = QueryScript::parse(text).map_err(|error| error.to_string())?;
    let data = Import::from_workbook(e.workbook(), &script.path);
    let data = data.and_then(|data| data.transform_in(e.workbook(), script.steps));
    data.map(|data| data.with_script(text.to_owned()))
        .map_err(|error| error.to_string())
}

fn load(e: &mut EditSession, text: &str) -> Vec<String> {
    let data = build(e, text).unwrap_or_else(|error| panic!("{error}: {text}"));
    let sheet = e.import_data(data, false).unwrap();
    rows(e, sheet)
}

/// A script with these steps after the orders. The last one is called `Done`.
fn orders(steps: &str) -> String {
    format!(
        "let\n    Source = Excel.CurrentWorkbook(){{[Name=\"Orders\"]}}[Content],\n    {steps}\nin\n    Done"
    )
}

fn strings<const N: usize>(all: [&str; N]) -> Vec<String> {
    all.into_iter().map(str::to_owned).collect()
}

#[test]
fn every_kind_of_join_keeps_its_rows() {
    let ada = ["Ada|2025|30|Cairo", "Ada|2026|20|Cairo"];
    let badr = "Badr|2025|5|Amman";
    for (kind, expected) in [
        (JoinKind::Inner, vec![ada[0], badr, ada[1]]),
        (
            JoinKind::LeftOuter,
            vec![ada[0], badr, ada[1], "Cyrus|2026|7|"],
        ),
        (JoinKind::RightOuter, vec![ada[0], badr, ada[1], "|||Tunis"]),
        (
            JoinKind::FullOuter,
            vec![ada[0], badr, ada[1], "Cyrus|2026|7|", "|||Tunis"],
        ),
        (JoinKind::LeftAnti, vec!["Cyrus|2026|7|"]),
        (JoinKind::RightAnti, vec!["|||Tunis"]),
    ] {
        let mut e = shop();
        let step = Transform::Merge {
            source: "table:People".into(),
            kind,
            left: strings(["Customer"]),
            right: strings(["Name"]),
            columns: strings(["City"]),
            names: strings(["City"]),
        };
        let script = QueryScript {
            path: "table:Orders".into(),
            selector: String::new(),
            steps: vec![step],
        };
        // The script says the same as the step.
        let text = script.write();
        assert!(
            text.contains(&format!("JoinKind.{}", kind.name())),
            "{text}"
        );
        assert_eq!(QueryScript::parse(&text).unwrap(), script, "{text}");
        let found = load(&mut e, &text);
        assert_eq!(found[0], "Customer|Year|Sales|City");
        assert_eq!(found[1..], expected, "{kind:?}");
        assert!(e.undo());
        assert_eq!(e.workbook().sheets.len(), 2);
    }
}

#[test]
fn a_join_can_match_several_columns() {
    let mut e = shop();
    let found = load(
        &mut e,
        &orders(
            "Merged = Table.NestedJoin(Source, {\"Customer\", \"Year\"}, \
             Excel.CurrentWorkbook(){[Name=\"People\"]}[Content], {\"Name\", \"Year\"}, \
             \"Other\", JoinKind.LeftOuter),
    Done = Table.ExpandTableColumn(Merged, \"Other\", {\"City\", \"Year\"}, {\"Town\", \"Since\"})",
        ),
    );
    assert_eq!(
        found,
        [
            "Customer|Year|Sales|Town|Since",
            "Ada|2025|30|Cairo|2025",
            "Badr|2025|5|Amman|2025",
            "Ada|2026|20||",
            "Cyrus|2026|7||",
        ]
    );
}

#[test]
fn an_append_matches_columns_by_name() {
    let mut e = shop();
    e.set_name(None, None, "More", "Lists!$F$1:$G$2", "")
        .unwrap();
    let lists = [("F1", "Sales"), ("G1", "Note"), ("F2", "9"), ("G2", "late")];
    for (at, text) in lists {
        let (row, col) = jadawel_core::model::parse_cell_ref(at).unwrap();
        e.set_cell_input(1, row, col, text).unwrap();
    }
    let sources = e.workbook().query_sources();
    assert_eq!(sources, ["table:Orders", "table:People", "table:More"]);
    let script = orders(
        "Few = Table.FirstN(Source, 1),
    Done = Table.Combine({Few, Excel.CurrentWorkbook(){[Name=\"More\"]}[Content]})",
    );
    let found = load(&mut e, &script);
    assert_eq!(
        found,
        ["Customer|Year|Sales|Note", "Ada|2025|30|", "||9|late"]
    );
    // The result is a source too.
    assert_eq!(e.workbook().query_sources().len(), 4);
}

#[test]
fn row_formulas_know_text_logic_and_nothing() {
    let mut e = EditSession::new_blank(false);
    let rows: [&[&str]; 4] = [
        &["اسم", "Code", "Amount"],
        &["  سلمى ", "ab-1", "12"],
        &["نور", "AB-2", ""],
        &["Zed", "cd-3", "-4"],
    ];
    table(&mut e, 0, "Orders", &rows);
    for (formula, expected) in [
        ("Text.Trim([اسم])", ["سلمى", "نور", "Zed"]),
        ("Text.Upper([Code])", ["AB-1", "AB-2", "CD-3"]),
        ("Text.Lower([Code])", ["ab-1", "ab-2", "cd-3"]),
        ("Text.Replace([Code], \"-\", \"/\")", ["ab/1", "AB/2", "cd/3"]),
        ("[Amount] ?? 0", ["12", "0", "-4"]),
        ("([Amount] ?? 0) * 2 + 1", ["25", "1", "-7"]),
        (
            "if [Amount] = null then \"none\" else if [Amount] > 0 and not (Text.Contains([Code], \"cd\")) then \"in\" else \"out\"",
            ["in", "none", "out"],
        ),
        (
            "Text.StartsWith([Code], \"ab\") or ([Amount] ?? 0) < 0",
            ["TRUE", "FALSE", "TRUE"],
        ),
    ] {
        let script = orders(&format!("Done = Table.AddColumn(Source, \"New\", each {formula})"));
        let found = load(&mut e, &script);
        let last = found[1..].iter().map(|row| row.rsplit('|').next().unwrap());
        assert_eq!(last.collect::<Vec<_>>(), expected, "{formula}");
        assert!(e.undo());
    }
}

#[test]
fn every_step_of_a_script_is_done_in_order() {
    let mut e = shop();
    let script = "let
    // A remark stays with the script.
    Source = Excel.CurrentWorkbook(){[Name=\"Orders\"]}[Content],
    #\"Large orders\" = Table.SelectRows(Source, each [Sales] >= 7),
    Typed = Table.TransformColumnTypes(#\"Large orders\", {{\"Sales\", type number}}),
    Upper = Table.TransformColumns(Typed, {{\"Customer\", Text.Upper}}),
    Taxed = Table.AddColumn(Upper, \"Tax\", each [Sales] / 10),
    Small = Table.RemoveColumns(Taxed, {\"Year\"}),
    Named = Table.RenameColumns(Small, {{\"Customer\", \"Who\"}}),
    Groups = Table.Group(Named, {\"Who\"}, {{\"Total\", each List.Sum([Sales]), type number}, {\"Tax\", each List.Max([Tax]), type number}}),
    Sorted = Table.Sort(Groups, {{\"Total\", Order.Ascending}}),
    Picked = Table.SelectColumns(Sorted, {\"Total\", \"Who\"}),
    Unique = Table.Distinct(Picked),
    Rest = Table.Skip(Unique, 1),
    Done = Table.FirstN(Rest, 5)
in
    Done";
    let found = load(&mut e, script);
    assert_eq!(found, ["Total|Who", "50|ADA"]);
    let sheet = &e.workbook().sheets[2];
    assert_eq!(sheet.query().unwrap().steps.len(), 12);
    assert_eq!(sheet.script().as_deref(), Some(script));
    // Written anew it does the same.
    let query = sheet.query().unwrap();
    let again = QueryScript::parse(&QueryScript::of(&query)).unwrap();
    assert_eq!(again.steps, query.steps);
}

/// The steps that the app knew before are scripts too.
#[test]
fn older_steps_are_the_same_in_a_script() {
    let steps = r#"[
        {"TrimClean":{"column":"Customer"}},
        {"FilterRows":{"column":"Sales","op":"Greater","value":"6"}},
        {"RenameColumn":{"column":"Customer","new":"Who"}},
        {"SortRows":{"column":"Sales","descending":true}},
        {"GroupByAggregate":{"key":"Who","column":"Sales","op":"Sum","new":"Total"}},
        {"RemoveDuplicates":{"columns":["Who"]}},
        {"SelectColumns":{"columns":["Who","Total"]}}
    ]"#;
    let mut e = shop();
    let book = e.workbook();
    let data = Import::from_workbook(book, "table:Orders").unwrap();
    let data = data.transform_in(book, Transform::parse(steps).unwrap());
    let sheet = e.import_data(data.unwrap(), false).unwrap();
    let expected = rows(&e, sheet);
    let script = e.workbook().sheets[sheet].script().unwrap();
    assert_eq!(load(&mut e, &script), expected, "{script}");
}

#[test]
fn a_query_changes_refreshes_and_goes_back() {
    let mut e = shop();
    let first = orders("Done = Table.SelectRows(Source, each [Sales] > 6)");
    load(&mut e, &first);
    let before = rows(&e, 2);
    assert_eq!(before.len(), 4);
    let second = orders("Done = Table.AddColumn(Source, \"Double\", each [Sales] * 2)");
    let data = build(&e, &second).unwrap();
    e.change_query(2, data).unwrap();
    let changed = rows(&e, 2);
    assert_eq!(changed[1], "Ada|2025|30|60");
    assert_eq!(changed.len(), 5);
    assert_eq!(e.workbook().sheets[2].script(), Some(second.clone()));
    assert!(e.undo());
    assert_eq!(rows(&e, 2), before);
    assert_eq!(e.workbook().sheets[2].script(), Some(first));
    assert!(e.redo());
    // A refresh does the same steps with the new numbers.
    e.set_cell_input(0, 1, 2, "31").unwrap();
    let data = build(&e, &second).unwrap();
    e.refresh_data(vec![(2, data)]).unwrap();
    assert_eq!(rows(&e, 2)[1], "Ada|2025|31|62");
    assert_eq!(e.workbook().sheets[2].script(), Some(second));
}

#[test]
fn scripts_are_kept_in_a_file_and_leave_with_their_query() {
    let mut e = shop();
    e.rename_sheet(0, "طلبات & \"more\"").unwrap();
    let script = orders(
        "Done = Table.SelectRows(Source, each [Customer] <> \"<b>&\" and [Sales] > 6) // مراجعة",
    );
    load(&mut e, &script);
    let mut e = {
        let bytes = write_xlsx(e.workbook()).unwrap();
        EditSession::open(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap()
    };
    assert_eq!(e.workbook().sheets[2].script(), Some(script));
    // The file that was opened is the base of this save.
    let second = orders("Done = Table.Distinct(Source)");
    let data = build(&e, &second).unwrap();
    e.change_query(2, data).unwrap();
    let has_script = |file: &Package| {
        let mut parts = file.parts.values();
        parts.any(|part| String::from_utf8_lossy(part).contains("Table.Distinct"))
    };
    let file = Package::read_all(&write_xlsx(e.workbook()).unwrap());
    assert!(has_script(&file));
    let mut e =
        EditSession::open(&file.bytes(), Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(e.workbook().sheets[2].script(), Some(second));
    assert_eq!(rows(&e, 2).len(), 5);
    e.delete_sheet(2).unwrap();
    let file = Package::read_all(&write_xlsx(e.workbook()).unwrap());
    assert!(!has_script(&file), "{:?}", file.parts.keys());
}

/// A script reads what its first step names and the workbook. It does nothing else.
#[test]
fn scripts_know_a_closed_list_of_functions() {
    let e = shop();
    for step in [
        "Done = Web.Contents(\"https://example.org\")",
        "Done = Table.SelectRows(Source, each File.Contents(\"C:/a\") <> null)",
        "Done = Table.AddColumn(Source, \"x\", each Expression.Evaluate(\"1\"))",
        "Done = Table.AddColumn(Source, \"x\", (r) => r)",
        "Done = Table.Buffer(Source)",
        "Done = Table.SelectRows(Source, each [Nobody] > 1)",
        "Done = Table.SelectRows(Source, each [Sales])",
        "Done = Table.NestedJoin(Source, {\"Customer\"}, Csv.Document(File.Contents(\"C:/b.csv\")), {\"a\"}, \"n\")",
        "Other = Table.Distinct(Source)",
        "Done = Table.Distinct(Source",
    ] {
        assert!(build(&e, &orders(step)).is_err(), "{step}");
    }
    assert!(QueryScript::parse("").is_err());
    assert!(QueryScript::parse("let in").is_err());
    let long = format!("// {}\n{}", "x".repeat(MAX_SCRIPT), orders("Done = Source"));
    assert!(QueryScript::parse(&long).is_err());
    let deep = format!(
        "Done = Table.SelectRows(Source, each {}[Sales]{} > 1)",
        "(".repeat(5_000),
        ")".repeat(5_000)
    );
    assert!(QueryScript::parse(&orders(&deep)).is_err());
    let many: String = (0..80)
        .map(|n| {
            format!(
                "S{n} = Table.Distinct({}),\n",
                if n == 0 {
                    "Source".to_owned()
                } else {
                    format!("S{}", n - 1)
                }
            )
        })
        .collect();
    assert!(QueryScript::parse(&orders(&format!("{many} Done = Table.Distinct(S79)"))).is_err());
}

/// Every row that matches every other one would be more than a sheet has.
#[test]
fn a_join_that_is_too_large_stops() {
    let mut e = EditSession::new_blank(false);
    let mut csv = String::from("key,value\n");
    for n in 0..4_000 {
        csv.push_str(&format!("same,{n}\n"));
    }
    let mut data = Import::new("C:/a.csv".into(), String::new(), false);
    data.append("a.csv", csv.as_bytes()).unwrap();
    let sheet = e.import_data(data, false).unwrap();
    let name = e.workbook().sheets[sheet].name.clone();
    let source = format!("query:{name}");
    let step = Transform::Merge {
        source: source.clone(),
        kind: JoinKind::Inner,
        left: strings(["key"]),
        right: strings(["key"]),
        columns: strings(["value"]),
        names: strings(["other"]),
    };
    let data = Import::from_workbook(e.workbook(), &source).unwrap();
    assert!(data.transform_in(e.workbook(), vec![step]).is_err());
}

#[test]
fn numbers_and_texts_that_look_the_same_do_not_match() {
    let mut e = shop();
    e.set_cell_input(1, 1, 0, "'7").unwrap();
    e.set_cell_input(0, 4, 0, "7").unwrap();
    assert_eq!(
        e.workbook().sheets[0].get_cell(4, 0).unwrap().value,
        CellValue::Number(7.)
    );
    let found = load(
        &mut e,
        &orders(
            "Merged = Table.NestedJoin(Source, {\"Customer\"}, \
             Excel.CurrentWorkbook(){[Name=\"People\"]}[Content], {\"Name\"}, \"n\", JoinKind.Inner),
    Done = Table.ExpandTableColumn(Merged, \"n\", {\"City\"})",
        ),
    );
    assert_eq!(found[1..], ["Badr|2025|5|Amman"]);
}

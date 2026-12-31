// SPDX-License-Identifier: MPL-2.0
//! Queries that join tables, and the scripts of their steps.
mod package;

use jadawel_core::edit::queries::{
    Aggregate, GroupValue, Import, JoinKind, QueryScript, Transform, MAX_SCRIPT,
};
use jadawel_core::table::TableCreateOptions;
use jadawel_core::{write_xlsx, CellValue, EditSession, SecurityLimits};
use package::Package;
use std::time::{Duration, Instant};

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
            folder: false,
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

#[test]
fn columns_become_rows() {
    let sales = |step: &str| orders(&format!("Done = {step}"));
    let expected = [
        "Customer|Kind|Amount",
        "Ada|Year|2025",
        "Ada|Sales|30",
        "Badr|Year|2025",
        // An empty cell makes no row.
        "Ada|Year|2026",
        "Ada|Sales|20",
        "Cyrus|Year|2026",
        "Cyrus|Sales|7",
    ];
    for (step, others) in [
        (
            "Table.Unpivot(Source, {\"Year\", \"Sales\"}, \"Kind\", \"Amount\")",
            false,
        ),
        (
            "Table.UnpivotOtherColumns(Source, {\"Customer\"}, \"Kind\", \"Amount\")",
            true,
        ),
    ] {
        let mut e = shop();
        e.set_cell_input(0, 2, 2, "").unwrap();
        let script = sales(step);
        assert_eq!(load(&mut e, &script), expected, "{step}");
        let read = QueryScript::parse(&script).unwrap();
        let [Transform::Unpivot { others: own, .. }] = &read.steps[..] else {
            panic!("{:?}", read.steps);
        };
        assert_eq!(*own, others);
        assert_eq!(QueryScript::parse(&read.write()).unwrap(), read);
        let bytes = write_xlsx(e.workbook()).unwrap();
        let again = EditSession::open(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
        let sheet = &again.workbook().sheets[2];
        assert_eq!(sheet.script(), Some(script));
        assert_eq!(sheet.query().unwrap().steps, read.steps);
    }
    let e = shop();
    for step in [
        "Table.Unpivot(Source, {}, \"Kind\", \"Amount\")",
        "Table.Unpivot(Source, {\"Nobody\"}, \"Kind\", \"Amount\")",
        "Table.Unpivot(Source, {\"Sales\"}, \"customer\", \"Amount\")",
        "Table.Unpivot(Source, {\"Sales\"}, \"Same\", \"Same\")",
        "Table.Unpivot(Source, {\"Sales\"}, \"Kind\")",
        "Table.UnpivotOtherColumns(Source, {\"Customer\", \"Year\", \"Sales\"}, \"Kind\", \"Amount\")",
    ] {
        assert!(build(&e, &sales(step)).is_err(), "{step}");
    }
}

/// Reading stops long before the stack ends, wherever the tables are inside each other.
#[test]
fn tables_inside_each_other_have_a_limit() {
    let mut e = shop();
    let nested = |start: &str, end: &str, count: usize| {
        let (start, end) = (start.repeat(count), end.repeat(count));
        orders(&format!("Done = {start}Source{end}"))
    };
    let some = nested("Table.Distinct(", ")", 20);
    assert_eq!(load(&mut e, &some).len(), 5);
    for (start, end) in [
        ("Table.Distinct(", ")"),
        ("Table.Skip(", ")"),
        ("Table.Combine({", ", Source})"),
        ("Table.NestedJoin(Source, {\"a\"}, ", ", {\"a\"}, \"n\")"),
    ] {
        for count in [40, MAX_SCRIPT / (start.len() + end.len()) - 10] {
            let text = nested(start, end, count);
            assert!(text.len() <= MAX_SCRIPT);
            assert!(QueryScript::parse(&text).is_err(), "{start} {count}");
        }
    }
    // Also without an end.
    let open = "Table.Distinct(".repeat(MAX_SCRIPT / 15);
    assert!(QueryScript::parse(&open).is_err());
}

/// Load the text of a file, and say how a step names it.
fn csv(e: &mut EditSession, path: &str, text: &str) -> String {
    let mut data = Import::new(path.into(), String::new(), false);
    data.append("a.csv", text.as_bytes()).unwrap();
    let sheet = e.import_data(data, false).unwrap();
    format!("query:{}", e.workbook().sheets[sheet].name)
}

fn can_do(e: &EditSession, source: &str, steps: Vec<Transform>) -> bool {
    let data = Import::from_workbook(e.workbook(), source).unwrap();
    data.transform_in(e.workbook(), steps).is_ok()
}

/// Each table alone fits a sheet. All the work together does not end.
#[test]
fn groups_and_joins_count_their_work() {
    let mut e = EditSession::new_blank(false);
    let rows: String = (0..25_000).map(|n| format!("{n},1\n")).collect();
    let many = csv(&mut e, "C:/many.csv", &format!("key,v0\n{rows}"));
    let values = (0..16).map(|n| GroupValue {
        new: format!("v{n}"),
        op: Aggregate::Sum,
        column: "v0".into(),
    });
    let group = Transform::GroupRows {
        keys: strings(["key"]),
        values: values.collect(),
    };
    assert!(can_do(&e, &many, vec![group.clone(); 3]));
    assert!(!can_do(&e, &many, vec![group; 11]));

    let rows: String = (0..400).map(|n| format!("same,{n}\n")).collect();
    let same = csv(&mut e, "C:/same.csv", &format!("key,value\n{rows}"));
    let round = [
        Transform::Merge {
            source: same.clone(),
            kind: JoinKind::Inner,
            left: strings(["key"]),
            right: strings(["key"]),
            columns: strings(["value"]),
            names: strings(["other"]),
        },
        Transform::FirstRows { count: 400 },
        Transform::RemoveColumns {
            columns: strings(["other"]),
        },
    ];
    let rounds = |count: usize| vec![round.clone(); count].concat();
    assert!(can_do(&e, &same, rounds(3)));
    assert!(!can_do(&e, &same, rounds(10)));
}

/// The same key in every row of both tables. Going through all pairs would take minutes, and a
/// join that shows no columns of the other table has no use for them.
#[test]
fn joins_without_columns_do_not_go_through_every_pair_of_rows() {
    let mut e = EditSession::new_blank(false);
    let same = "same\n".repeat(50_000);
    let left = csv(&mut e, "C:/left.csv", &format!("key\n{same}mine\n"));
    let right = csv(&mut e, "C:/right.csv", &format!("key\n{same}yours\n"));
    let start = Instant::now();
    let kinds = [
        (JoinKind::LeftAnti, 1),
        (JoinKind::RightAnti, 1),
        (JoinKind::Inner, 50_000),
        (JoinKind::LeftOuter, 50_001),
        (JoinKind::FullOuter, 50_002),
    ];
    for (kind, count) in kinds {
        let steps = vec![
            Transform::Merge {
                source: right.clone(),
                kind,
                left: strings(["key"]),
                right: strings(["key"]),
                columns: Vec::new(),
                names: Vec::new(),
            },
            Transform::GroupRows {
                keys: Vec::new(),
                values: vec![GroupValue {
                    new: "rows".into(),
                    op: Aggregate::Count,
                    column: String::new(),
                }],
            },
        ];
        let data = Import::from_workbook(e.workbook(), &left).unwrap();
        let data = data.transform_in(e.workbook(), steps).unwrap();
        let sheet = e.import_data(data, false).unwrap();
        assert_eq!(rows(&e, sheet), ["rows".to_owned(), count.to_string()]);
    }
    let spent = start.elapsed();
    assert!(spent < Duration::from_secs(20), "{spent:?}");
}

#[test]
fn a_table_that_is_too_wide_for_a_sheet_stops() {
    let mut e = EditSession::new_blank(false);
    let mut wide = |name: &str, count: usize| {
        let names: Vec<String> = (0..count).map(|n| format!("{name}{n}")).collect();
        let path = format!("C:/{name}.csv");
        let source = csv(&mut e, &path, &format!("{}\n1\n", names.join(",")));
        (source, names)
    };
    let (first, _) = wide("a", 16_380);
    let (second, names) = wide("b", 9_000);
    let append = Transform::Append {
        sources: vec![second.clone()],
    };
    assert!(!can_do(&e, &first, vec![append]));
    let merge = |columns: &[String]| Transform::Merge {
        source: second.clone(),
        kind: JoinKind::LeftOuter,
        left: strings(["a0"]),
        right: strings(["b0"]),
        columns: columns.to_vec(),
        names: columns.to_vec(),
    };
    assert!(can_do(&e, &first, vec![merge(&names[..4])]));
    assert!(!can_do(&e, &first, vec![merge(&names[..5])]));
}

#[test]
fn a_folder_stays_a_folder() {
    let mut e = EditSession::new_blank(false);
    let text = "let
    // Every shop sends one file.
    Source = Folder.Files(\"C:/shops\"),
    Done = Table.SelectRows(Source, each [Sales] > 1)
in
    Done";
    let script = QueryScript::parse(text).unwrap();
    assert!(script.folder);
    assert_eq!(script.path, "C:/shops");
    assert_eq!(QueryScript::parse(&script.write()).unwrap(), script);
    assert!(script.write().contains("Folder.Files(\"C:/shops\")"));
    let mut data = Import::new(script.path.clone(), String::new(), script.folder);
    data.append("a.csv", b"Shop,Sales\nEast,1\nWest,2\n")
        .unwrap();
    data.append("b.csv", b"Shop,Sales\nNorth,3\n").unwrap();
    let data = data.transform(script.steps).unwrap();
    assert!(data.is_folder());
    let sheet = e.import_data(data.with_script(text.into()), false).unwrap();
    let bytes = write_xlsx(e.workbook()).unwrap();
    let again = EditSession::open(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    for e in [&e, &again] {
        let own = &e.workbook().sheets[sheet];
        assert_eq!(own.script().as_deref(), Some(text));
        let query = own.query().unwrap();
        assert!(query.folder && query.rows == 2);
        // Also when a tool writes it again.
        let written = QueryScript::parse(&QueryScript::of(&query)).unwrap();
        assert!(written.folder);
    }
}

#[test]
fn a_query_without_steps_keeps_the_text_that_somebody_wrote() {
    let mut e = EditSession::new_blank(false);
    let text = "let
    /* From the shop */
    Source = Csv.Document(File.Contents(\"C:/shop.csv\"))
in
    Source";
    let script = QueryScript::parse(text).unwrap();
    assert!(script.steps.is_empty() && !script.folder);
    let import = || {
        let mut data = Import::new(script.path.clone(), String::new(), false);
        data.append("shop.csv", b"Shop,Sales\nEast,1\n").unwrap();
        data
    };
    let sheet = e
        .import_data(import().with_script(text.into()), false)
        .unwrap();
    let plain = e.import_data(import(), false).unwrap();
    let bytes = write_xlsx(e.workbook()).unwrap();
    let again = EditSession::open(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    for e in [&e, &again] {
        let sheets = &e.workbook().sheets;
        assert_eq!(sheets[sheet].script().as_deref(), Some(text));
        // Nobody wrote one for this one.
        assert_eq!(sheets[plain].script(), None);
    }
}

#[test]
fn remarks_are_found_and_texts_are_not_taken_for_them() {
    for text in [
        "a // b",
        "/* a */ b",
        "x = \"a\" // b",
        "1 //",
        "\"\"\"\" /*",
    ] {
        assert!(QueryScript::has_remarks(text), "{text}");
    }
    for text in [
        "",
        "a / b / c",
        "\"http://a.example/*\"",
        "a * b",
        "\"a\"\"//\"",
    ] {
        assert!(!QueryScript::has_remarks(text), "{text}");
    }
    assert!(!QueryScript::has_remarks(&orders(
        "Done = Table.Distinct(Source)"
    )));
}

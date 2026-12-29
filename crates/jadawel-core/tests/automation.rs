// SPDX-License-Identifier: MPL-2.0
use jadawel_core::edit::{
    automation::{Scalar, Script, SheetAction},
    queries::{Import, Transform},
};
use jadawel_core::{table::TableCreateOptions, write_xlsx, EditSession, SecurityLimits};

fn roundtrip(s: &EditSession) -> EditSession {
    let bytes = write_xlsx(s.workbook()).unwrap();
    EditSession::open(&bytes, Some("queries.xlsx"), &SecurityLimits::default()).unwrap()
}

fn staged(name: &str, bytes: &[u8]) -> Import {
    let mut data = Import::new(name.into(), String::new(), false);
    data.append(name, bytes).unwrap();
    data
}
fn value(s: &EditSession, sheet: usize, r: u32, c: u32) -> String {
    s.workbook().sheets[sheet]
        .get_cell(r, c)
        .unwrap()
        .value
        .to_plain_string()
}

#[test]
fn all_steps_survive_save_refresh_and_undo() {
    let plan = r#"[
      {"TrimClean":{"column":"name"}},
      {"SplitColumn":{"column":"name","delimiter":"-","new":"code"}},
      {"ChangeType":{"column":"qty","to":"Number"}},
      {"FilterRows":{"column":"qty","op":"Greater","value":"1"}},
      {"SelectColumns":{"columns":["name","qty"]}},
      {"RenameColumn":{"column":"name","new":"city"}},
      {"RemoveDuplicates":{"columns":["city","qty"]}},
      {"GroupByAggregate":{"key":"city","column":"qty","op":"Sum","new":"units"}},
      {"SortRows":{"column":"units","descending":true}}
    ]"#;
    let steps = Transform::parse(plan).unwrap();
    let data = staged("a.csv", b"name,qty\n A-x ,2\nA-x,2\nB-z,1\nB-y,4\nA-y,3");
    let mut s = EditSession::new_blank(false);
    let i = s
        .import_data(data.transform(steps.clone()).unwrap(), false)
        .unwrap();
    let mut s = roundtrip(&s);
    assert_eq!(value(&s, i, 1, 0), "A");
    assert_eq!(value(&s, i, 1, 1), "5");
    let q = s.workbook().sheets[i].query().unwrap();
    assert_eq!(q.steps, steps);
    let new = staged("a.csv", b"name,qty\nC-x,9")
        .transform(q.steps)
        .unwrap();
    s.refresh_data(vec![(i, new)]).unwrap();
    assert_eq!(value(&s, i, 1, 0), "C");
    assert!(s.workbook().sheets[i].get_cell(2, 0).is_none());
    assert!(s.undo());
    assert_eq!(value(&s, i, 2, 0), "B");
}

#[test]
fn json_is_scalar_only_and_table_sources_do_not_need_files() {
    let mut s = EditSession::new_blank(false);
    let json = staged(
        "a.json",
        br#"[{"b":true,"a":"=1+1"},{"a":"two","b":false}]"#,
    );
    let i = s.import_data(json, false).unwrap();
    assert_eq!(value(&s, i, 1, 0), "=1+1");
    assert!(s.workbook().sheets[i]
        .get_cell(1, 0)
        .unwrap()
        .formula
        .is_none());
    let mut nested = Import::new("a.json".into(), String::new(), false);
    assert!(nested.append("a.json", br#"[{"x":{"y":1}}]"#).is_err());
    s.set_cell_input(0, 0, 0, "SKU").unwrap();
    s.set_cell_input(0, 1, 0, "AB").unwrap();
    s.create_table(
        0,
        0,
        0,
        1,
        0,
        TableCreateOptions {
            name: Some("Items".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let data = Import::table(s.workbook(), "Items").unwrap();
    let i = s.import_data(data, false).unwrap();
    assert_eq!(value(&s, i, 1, 0), "AB");
    let tsv = staged("x.tsv", b"name\tqty\nJoe\t12");
    assert!(tsv
        .transform(Transform::parse(r#"[{"SelectColumns":{"columns":["missing"]}}]"#).unwrap())
        .is_err());
    assert!(Transform::parse(r#"[{"Execute":"anything"}]"#).is_err());
}

#[test]
fn scripts_are_bounded_literal_and_atomic_even_on_late_failure() {
    let mut s = EditSession::new_blank(false);
    let mut script = Script::default();
    let write = SheetAction::Set {
        row: 0,
        col: 0,
        value: Scalar::Text("=1+1".into()),
    };
    script.record(write.clone()).unwrap();
    script
        .record(SheetAction::Format {
            area: [0, 0, 0, 1],
            bold: Some(true),
            italic: None,
        })
        .unwrap();
    script
        .record(SheetAction::SortRows {
            first: 1,
            last: 2,
            key: 0,
            descending: false,
        })
        .unwrap();
    s.save_script(0, "Test", &script).unwrap();
    let mut s = roundtrip(&s);
    s.set_cell_input(0, 1, 0, "20").unwrap();
    s.set_cell_input(0, 2, 0, "10").unwrap();
    let saved = s.workbook().sheets[0].scripts().unwrap();
    let script = &saved["Test"];
    s.replay_script(0, script).unwrap();
    assert_eq!(value(&s, 0, 1, 0), "10");
    let cell = s.workbook().sheets[0].get_cell(0, 0).unwrap();
    assert!(cell.formula.is_none() && s.workbook().style(cell.style_id).font.bold);
    assert!(s.undo());
    assert_eq!(value(&s, 0, 1, 0), "20");
    assert!(s.workbook().sheets[0].get_cell(0, 0).is_none());
    assert!(s.redo());
    assert!(s.undo());
    let mut bad = Script::default();
    bad.record(write.clone()).unwrap();
    bad.record(SheetAction::SortRows {
        first: 2,
        last: 2,
        key: 0,
        descending: false,
    })
    .unwrap();
    let rev = s.revision();
    assert!(s.replay_script(0, &bad).is_err());
    assert_eq!(s.revision(), rev);
    assert!(s.workbook().sheets[0].get_cell(0, 0).is_none());
    assert!(s.redo());
    assert!(Script::parse(r#"[{"Shell":"anything"}]"#).is_err());
    let mut many = Script::default();
    for _ in 0..128 {
        many.record(write.clone()).unwrap();
    }
    assert!(many.record(write).is_err());
}

#[test]
fn a_plan_cannot_hide_duplicate_keys_or_ignore_invalid_numeric_filters() {
    let mut data = Import::new("a.json".into(), String::new(), false);
    assert!(data
        .append("a.json", br#"[{"amount":2,"amount":5}]"#)
        .is_err());
    let data = staged("a.json", br#"[{"amount":2}]"#);
    let steps =
        Transform::parse(r#"[{"FilterRows":{"column":"amount","op":"Less","value":"abc"}}]"#)
            .unwrap();
    assert!(data.transform(steps).is_err());
    let plan = vec![r#"{"TrimClean":{"column":"a"}}"#; 65].join(",");
    assert!(Transform::parse(&format!("[{plan}]")).is_err());
}

#[test]
fn recordings_reject_out_of_grid_addresses_and_oversized_work_before_replay() {
    for plan in [
        r#"[{"Set":{"row":1048576,"col":0,"value":{"Bool":true}}}]"#,
        r#"[{"Clear":{"area":[0,0,1,16384]}}]"#,
        r#"[{"Format":{"area":[0,0,999,999],"bold":true}}]"#,
        r#"[{"SortRows":{"first":0,"last":1,"key":16384,"descending":true}}]"#,
    ] {
        assert!(Script::parse(plan).is_err());
    }
}

// SPDX-License-Identifier: MPL-2.0
//! What the log says about reports, slicers, queries, conversations, charts and views: how
//! many and of which kind, but never a word of the user.
#![cfg(all(feature = "logging", not(target_arch = "wasm32")))]

use std::sync::{Arc, Mutex, MutexGuard};

use jadawel_core::chart_edit::ChartChange;
use jadawel_core::edit::queries::{Import, QueryScript};
use jadawel_core::losses::ods_omissions;
use jadawel_core::model::{ChartKind, MergedRange};
use jadawel_core::table::TableCreateOptions;
use jadawel_core::{
    write_ods, write_xlsx, CalculatedField, CommentMention, EditSession, SecurityLimits,
    StylePatch, TimelineLevel,
};

/// One test at a time. Whether anybody listens to a message is known for the whole program.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn alone() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Everything that is logged during `work`, however unimportant.
fn log_of(work: impl FnOnce()) -> String {
    let log = Capture::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .without_time()
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        tracing::callsite::rebuild_interest_cache();
        work();
    });
    tracing::callsite::rebuild_interest_cache();
    let bytes = log.0.lock().unwrap().clone();
    String::from_utf8(bytes).unwrap()
}

/// Every text that a user gives here has one of these in it.
const CANARIES: [&str; 5] = ["Zanbaq", "zanbaq", "زنبق", "73519", "0xCa7Ary"];

fn check(log: &str, expected: &[&str]) {
    for own in expected {
        assert!(log.contains(own), "{own} is not in the log: {log}");
    }
    for canary in CANARIES {
        assert!(!log.contains(canary), "{canary} is in the log: {log}");
    }
}

fn fill(e: &mut EditSession, sheet: usize, rows: &[[&str; 3]]) {
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate() {
            e.set_cell_input(sheet, r as u32, c as u32, text).unwrap();
        }
    }
}

/// A sheet with a table. Its name, its headings and its cells all have one of these words.
fn book() -> EditSession {
    let mut e = EditSession::new_blank(false);
    e.rename_sheet(0, "Zanbaq sheet").unwrap();
    let rows = [
        ["Zanbaq place", "زنبق", "Zanbaq cost"],
        ["Zanbaq north", "73519", "4"],
        ["زنبق الجنوب", "12", "3"],
        ["Zanbaq north", "7", "2"],
    ];
    fill(&mut e, 0, &rows);
    e
}

fn save_and_open(e: &EditSession) -> EditSession {
    let limits = SecurityLimits::default();
    let name = "C:/Zanbaq folder/زنبق.xlsx";
    let mut fresh = e.workbook().clone();
    fresh.forget_source();
    let bytes = write_xlsx(&fresh).unwrap();
    EditSession::open(&bytes, Some(name), &limits).unwrap();
    ods_omissions(e.workbook());
    write_ods(e.workbook()).unwrap();
    let bytes = write_xlsx(e.workbook()).unwrap();
    EditSession::open(&bytes, Some(name), &limits).unwrap()
}

#[test]
fn reports_and_slicers_log_only_numbers_and_kinds() {
    let _alone = alone();
    let log = log_of(|| {
        let mut e = book();
        let range = MergedRange::clamped(0, 0, 3, 2);
        for _ in 0..2 {
            e.create_pivot(0, range, "rows=1 values=2:sum", false)
                .unwrap();
        }
        let found = e.workbook().sheets[1].cells.keys().find_map(|at| {
            let setup = e.pivot_setup(1, at.0, at.1);
            setup.map(|_| (at.0, at.1))
        });
        let at = found.unwrap();
        let mut setup = e.pivot_setup(1, at.0, at.1).unwrap();
        setup.calculated.push(CalculatedField {
            name: "Zanbaq margin".into(),
            formula: "'زنبق'-'Zanbaq cost'*73519".into(),
        });
        let ways = jadawel_core::edit::pivot_show_ways();
        let way = ways.iter().find(|way| way.english == "Difference From");
        setup.measures[0].show_as = way.unwrap().name.into();
        setup.measures[0].base_field = Some(0);
        let item = jadawel_core::edit::PivotBase::Item("Zanbaq north".into());
        setup.measures[0].base_item = Some(item);
        e.set_pivot_setup(1, at, &setup, false).unwrap();
        let id = e.add_slicer(1, at.0, at.1, 0).unwrap();
        let all = e.slicer_targets(id);
        let all: Vec<_> = all.iter().map(|one| (one.sheet, one.cell)).collect();
        e.connect_slicer(id, &all).unwrap();
        e.set_slicer_caption(id, "Zanbaq card").unwrap();
        e.toggle_slicer_item(id, "Zanbaq north", false).unwrap();
        let mut e = save_and_open(&e);
        let id = e.workbook().slicer_cards()[0].id;
        e.delete_slicer(id).unwrap();
    });
    let expected = [
        "show_mode=\"difference\"",
        "calc_fields=1",
        "slicer_targets=2",
    ];
    check(&log, &expected);
}

#[test]
fn queries_log_only_numbers_and_kinds() {
    let _alone = alone();
    let log = log_of(|| {
        let mut e = book();
        let other = e.add_sheet("زنبق", false).unwrap();
        let rows = [
            ["Zanbaq place", "Zanbaq city", "x"],
            ["Zanbaq north", "زنبق", "73519"],
        ];
        fill(&mut e, other, &rows);
        for (sheet, name, last) in [(0, "Zanbaq_one", 3), (other, "Zanbaq_two", 1)] {
            let options = TableCreateOptions {
                name: Some(name.into()),
                header_row: true,
                ..Default::default()
            };
            e.create_table(sheet, 0, 0, last, 2, options).unwrap();
        }
        let text = r#"let
    Source = Excel.CurrentWorkbook(){[Name="Zanbaq_one"]}[Content],
    Other = Excel.CurrentWorkbook(){[Name="Zanbaq_two"]}[Content],
    Merged = Table.NestedJoin(Source, {"Zanbaq place"}, Other, {"Zanbaq place"}, "New", JoinKind.LeftOuter),
    Wide = Table.ExpandTableColumn(Merged, "New", {"Zanbaq city"}, {"زنبق ٢"}),
    Done = Table.AddColumn(Wide, "Zanbaq sum", each if [زنبق ٢] = "Zanbaq" then 73519 else 1)
in
    Done"#;
        let script = QueryScript::parse(text).unwrap();
        let data = Import::from_workbook(e.workbook(), &script.path).unwrap();
        let data = data.transform_in(e.workbook(), script.steps).unwrap();
        let sheet = e
            .import_data(data.with_script(text.to_owned()), false)
            .unwrap();
        assert_eq!(e.workbook().sheets[sheet].script().as_deref(), Some(text));
        // What is wrong with a script is for its author, not for the log.
        let wrong = text.replace("Table.AddColumn", "Zanbaq.Send");
        assert!(QueryScript::parse(&wrong).is_err());
        save_and_open(&e);
    });
    check(&log, &["join_kind=\"LeftOuter\"", "query_steps=2"]);
}

#[test]
fn timelines_log_only_numbers_and_kinds() {
    let _alone = alone();
    let log = log_of(|| {
        let mut e = book();
        for (row, day) in [(1, "45292"), (2, "45293"), (3, "45323")] {
            e.set_cell_input(0, row, 1, day).unwrap();
        }
        let dates = StylePatch {
            num_fmt_code: Some(Some("yyyy-mm-dd".into())),
            ..Default::default()
        };
        e.set_range_style(0, 1, 1, 3, 1, &dates).unwrap();
        let range = MergedRange::clamped(0, 0, 3, 2);
        e.create_pivot(0, range, "rows=1 values=3:sum", false)
            .unwrap();
        let id = e.add_timeline(1, 2, 0, 1).unwrap();
        e.set_slicer_caption(id, "Zanbaq days").unwrap();
        e.choose_timeline(id, 1, 1).unwrap();
        e.set_timeline_level(id, TimelineLevel::Years).unwrap();
        let mut e = save_and_open(&e);
        let id = e.workbook().slicer_cards()[0].id;
        e.delete_slicer(id).unwrap();
    });
    check(&log, &["is_timeline=true", "periods=1", "timelines=1"]);
    assert!(!log.contains("45323") && !log.contains("2024-02"), "{log}");
}

#[test]
fn queries_of_folders_log_only_numbers() {
    let _alone = alone();
    let log = log_of(|| {
        let mut e = EditSession::new_blank(false);
        let text = r#"let
    // Zanbaq wrote this.
    Source = Folder.Files("C:/Zanbaq folder"),
    Done = Table.Unpivot(Source, {"زنبق", "Zanbaq cost"}, "Zanbaq kind", "Zanbaq amount")
in
    Done"#;
        let script = QueryScript::parse(text).unwrap();
        let mut data = Import::new(script.path, String::new(), script.folder);
        let file = "Zanbaq place,زنبق,Zanbaq cost\nZanbaq north,73519,4\n";
        data.append("Zanbaq.csv", file.as_bytes()).unwrap();
        let data = data.transform(script.steps).unwrap();
        e.import_data(data.with_script(text.to_owned()), false)
            .unwrap();
        save_and_open(&e);
    });
    check(&log, &["query_steps=1", "rows=2"]);
}

#[test]
fn conversations_log_only_numbers_and_kinds() {
    let _alone = alone();
    let log = log_of(|| {
        let mut e = book();
        e.add_comment_post(0, 1, 1, "Zanbaq Lee", "زنبق?").unwrap();
        e.add_comment_post(0, 1, 1, "زنبق", "0xCa7Ary").unwrap();
        e.edit_comment_post(0, 1, 1, 1, "Zanbaq!").unwrap();
        let people = e.workbook().comment_people();
        let own = CommentMention::new(&people[0], 0);
        let text = format!("@{} زنبق", people[0].name);
        e.edit_comment_post_with(0, (1, 1), 1, &text, &[own])
            .unwrap();
        e.resolve_comment(0, 1, 1, true).unwrap();
        let mut e = save_and_open(&e);
        e.delete_comment_post(0, 1, 1, 1).unwrap();
    });
    check(&log, &["reply_count=1", "resolved=true", "resolved=false"]);
}

#[test]
fn charts_and_views_log_only_numbers_and_kinds() {
    let _alone = alone();
    let log = log_of(|| {
        let mut e = book();
        let range = MergedRange::clamped(0, 0, 3, 1);
        e.insert_chart(0, range, ChartKind::Column).unwrap();
        let title = ChartChange::Title(Some("Zanbaq زنبق".into()));
        e.change_chart(0, 0, &title).unwrap();
        for kind in [ChartKind::Funnel, ChartKind::Bar, ChartKind::RegionMap] {
            e.change_chart(0, 0, &ChartChange::Kind(kind)).unwrap();
        }
        e.save_custom_view("Zanbaq view", 0, 100, true, true)
            .unwrap();
        e.save_custom_view("زنبق", 0, 100, true, true).unwrap();
        let values = ["73519".to_owned()].into();
        e.filter_values(0, MergedRange::clamped(0, 0, 3, 2), 1, values)
            .unwrap();
        e.save_sheet_view(0, "Zanbaq list", None).unwrap();
        e.clear_filter(0).unwrap();
        let mut e = save_and_open(&e);
        e.apply_custom_view(1).unwrap();
        e.delete_custom_view(0).unwrap();
        e.apply_sheet_view(0, 0).unwrap();
        e.delete_sheet_view(0, 0).unwrap();
    });
    let expected = [
        "from_modern=false to_modern=true",
        "from_modern=true to_modern=false",
        "custom_views=2",
        "custom_views=1",
        "sheet_views=1",
        "sheet_views=0",
    ];
    check(&log, &expected);
}

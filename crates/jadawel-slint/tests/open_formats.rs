// SPDX-License-Identifier: MPL-2.0
//! Desktop UI integration tests for OpenDocument (`.ods`, `.ots`, `.fods`),
//! open text/table formats (`.csv`, `.tsv`, `.md`), bilingual labels, Power Query
//! ingestion, and the Default Save Format preference (`.xlsx` vs `.ods`).

#[path = "support/platform.rs"]
mod test_platform;

use jadawel_core::edit::StylePatch;
use jadawel_core::{
    parse_file, write_fods, write_markdown, write_ods, write_ots, EditSession,
    MarkdownExportOptions, SecurityLimits, SourceFormat,
};
use jadawel_slint::format_pref::{load_at, save_at, use_store_in, DefaultSaveFormat};
use jadawel_slint::{bind_editor, open_editor_file, EditAction as A, JadawelEditor};
use slint::{ComponentHandle, LogicalSize, Model};

fn new_window(rtl: bool) -> JadawelEditor {
    test_platform::init_platform(false);
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, EditSession::new_blank(rtl), None).unwrap();
    w.set_ui_rtl(rtl);
    w.window().set_size(LogicalSize::new(1360., 840.));
    w.show().unwrap();
    w.invoke_focus_grid();
    w
}

#[test]
fn native_save_preserves_open_document_and_table_formats() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let mut seed = EditSession::new_blank(false);
    seed.set_cell_input(0, 0, 0, "Name").unwrap();
    seed.set_cell_input(0, 0, 1, "Score").unwrap();
    seed.set_cell_input(0, 1, 0, "Initial").unwrap();
    seed.set_cell_input(0, 1, 1, "10").unwrap();

    let cases: Vec<(&str, Vec<u8>, SourceFormat)> = vec![
        (
            "sheet.ods",
            write_ods(seed.workbook()).unwrap(),
            SourceFormat::Ods,
        ),
        (
            "template.ots",
            write_ots(seed.workbook()).unwrap(),
            SourceFormat::Ots,
        ),
        (
            "flat.fods",
            write_fods(seed.workbook()).unwrap(),
            SourceFormat::Fods,
        ),
        (
            "table.csv",
            b"Name,Score\r\nInitial,10\r\n".to_vec(),
            SourceFormat::Csv,
        ),
        (
            "table.tsv",
            b"Name\tScore\r\nInitial\t10\r\n".to_vec(),
            SourceFormat::Tsv,
        ),
        (
            "table.md",
            write_markdown(seed.workbook(), 0, MarkdownExportOptions::default()).unwrap(),
            SourceFormat::Markdown,
        ),
    ];

    for (filename, bytes, expected_fmt) in cases {
        let path = dir.path().join(filename);
        std::fs::write(&path, &bytes).unwrap();
        let ui = JadawelEditor::new().unwrap();
        ui.set_ui_rtl(false);
        open_editor_file(&ui, path.clone()).unwrap();
        ui.show().unwrap();
        ui.invoke_focus_grid();

        let ext = filename.rsplit_once('.').unwrap().1;
        assert!(ui.get_can_replace(), "{filename} must allow in-place save");
        assert!(
            ui.get_save_path().ends_with(&format!(".{ext}")),
            "{filename}: save_path was {}",
            ui.get_save_path()
        );

        ui.set_draft("Updated".into());
        assert!(ui.invoke_action(A::Commit, 0), "{}", ui.get_message());
        ui.invoke_quick_save(false);
        assert!(
            ui.get_save_warning().is_empty(),
            "{filename}: unexpected warning: {}",
            ui.get_save_warning()
        );
        assert!(
            ui.get_message().is_empty(),
            "{filename}: unexpected message: {}",
            ui.get_message()
        );
        assert!(!ui.get_dirty(), "{filename} must be clean after save");

        let reopened = parse_file(&path, &SecurityLimits::default()).unwrap();
        assert_eq!(reopened.source_format, expected_fmt, "{filename}");
        assert_eq!(
            reopened.sheets[0]
                .get_cell(0, 0)
                .unwrap()
                .value
                .to_plain_string(),
            "Updated",
            "{filename}"
        );
    }
}

#[test]
fn save_as_and_export_support_all_open_formats_with_bilingual_labels() {
    let dir = tempfile::tempdir().unwrap();
    let w = new_window(false);
    w.set_draft("البيان".into());
    assert!(w.invoke_action(A::Commit, 0));

    for (ext, kind_label, expected_fmt) in [
        ("ods", "ODS", SourceFormat::Ods),
        ("ots", "OTS", SourceFormat::Ots),
        ("fods", "FODS", SourceFormat::Fods),
        ("csv", "CSV", SourceFormat::Csv),
        ("tsv", "TSV", SourceFormat::Tsv),
        ("md", "MD", SourceFormat::Markdown),
    ] {
        assert_eq!(
            w.invoke_excel_kind(format!("book.{ext}").into()).as_str(),
            kind_label
        );

        let exported = dir.path().join(format!("out.{ext}"));
        w.set_parameter(exported.to_string_lossy().as_ref().into());
        assert!(
            w.invoke_action(A::Export, 0),
            "export .{ext}: {}",
            w.get_message()
        );
        let parsed = parse_file(&exported, &SecurityLimits::default()).unwrap();
        assert_eq!(parsed.source_format, expected_fmt, "export .{ext}");
        assert_eq!(
            parsed.sheets[0]
                .get_cell(0, 0)
                .unwrap()
                .value
                .to_plain_string(),
            "البيان"
        );

        let saved = dir.path().join(format!("saved.{ext}"));
        let w2 = new_window(true);
        w2.set_draft("البيان".into());
        assert!(w2.invoke_action(A::Commit, 0));
        w2.set_parameter(saved.to_string_lossy().as_ref().into());
        assert!(
            w2.invoke_action(A::Save, 0),
            "save as .{ext}: {}",
            w2.get_message()
        );
        assert!(!w2.get_dirty());
        let parsed_saved = parse_file(&saved, &SecurityLimits::default()).unwrap();
        assert_eq!(parsed_saved.source_format, expected_fmt, "save .{ext}");
    }

    // Bilingual loss warnings for flat formats when multi-sheet workbook is saved as CSV/MD.
    let multi = new_window(false);
    assert!(multi.invoke_action(A::AddSheet, 0));
    for (ext, label) in [("md", "MD"), ("csv", "CSV"), ("tsv", "TSV")] {
        for arabic in [false, true] {
            let warn = multi.invoke_file_omissions(format!("table.{ext}").into(), arabic);
            assert!(warn.contains(label), "expected {label} in {warn:?}");
        }
    }
    // Bilingual loss warnings for ODF formats, only for what these files do not keep.
    let bold = new_window(false);
    assert!(bold.invoke_action(A::Bold, 0));
    let mut session = EditSession::new_blank(false);
    session.set_cell_input(0, 0, 0, "Total").unwrap();
    let underline = StylePatch {
        underline: Some(true),
        ..Default::default()
    };
    session.set_range_style(0, 0, 0, 0, 0, &underline).unwrap();
    let underlined = JadawelEditor::new().unwrap();
    bind_editor(&underlined, session, None).unwrap();
    for (ext, label) in [("ods", "ODS"), ("ots", "OTS"), ("fods", "FODS")] {
        for arabic in [false, true] {
            let name = format!("book.{ext}");
            let warn = bold.invoke_file_omissions(name.as_str().into(), arabic);
            assert!(warn.is_empty(), "bold text is kept: {warn:?}");
            let warn = underlined.invoke_file_omissions(name.as_str().into(), arabic);
            assert!(warn.contains(label), "expected {label} in {warn:?}");
        }
    }
}

#[test]
fn default_save_format_preference_toggles_and_persists_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(load_at(dir.path()), DefaultSaveFormat::Xlsx);
    assert!(save_at(dir.path(), DefaultSaveFormat::Ods));
    assert_eq!(load_at(dir.path()), DefaultSaveFormat::Ods);
    assert!(save_at(dir.path(), DefaultSaveFormat::Xlsx));
    assert_eq!(load_at(dir.path()), DefaultSaveFormat::Xlsx);

    use_store_in(Some(dir.path().to_path_buf()));
    let w = new_window(false);
    assert!(!w.get_default_save_ods());
    assert!(
        w.get_save_path().ends_with(".xlsx"),
        "expected .xlsx default, got {}",
        w.get_save_path()
    );

    // Toggle to OpenDocument (.ods) via command 202.
    w.invoke_run_command(202);
    assert!(w.get_default_save_ods());
    assert!(
        w.get_save_path().ends_with(".ods"),
        "expected .ods after toggle, got {}",
        w.get_save_path()
    );
    assert_eq!(load_at(dir.path()), DefaultSaveFormat::Ods);

    // Verify bilingual command labels reflect the active default.
    let cmd = w
        .get_commands()
        .iter()
        .find(|c| c.id == 202)
        .expect("command 202 present");
    assert!(cmd.en.contains("OpenDocument (.ods)"), "en={}", cmd.en);
    assert!(cmd.ar.contains("OpenDocument (.ods)"), "ar={}", cmd.ar);

    // A new window picks up the persisted OpenDocument (.ods) default.
    let w2 = new_window(true);
    assert!(w2.get_default_save_ods());
    assert!(w2.get_save_path().ends_with(".ods"));

    // Toggle back to Excel (.xlsx) and clear thread store override.
    w2.invoke_run_command(202);
    assert!(!w2.get_default_save_ods());
    assert!(w2.get_save_path().ends_with(".xlsx"));
    use_store_in(None);
}

#[test]
fn power_query_ui_accepts_fods_ots_and_markdown_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut src = EditSession::new_blank(false);
    src.set_cell_input(0, 0, 0, "Item").unwrap();
    src.set_cell_input(0, 0, 1, "Qty").unwrap();
    src.set_cell_input(0, 1, 0, "Dates").unwrap();
    src.set_cell_input(0, 1, 1, "7").unwrap();

    for (name, bytes) in [
        ("q.fods", write_fods(src.workbook()).unwrap()),
        ("q.ots", write_ots(src.workbook()).unwrap()),
        (
            "q.md",
            write_markdown(src.workbook(), 0, MarkdownExportOptions::default()).unwrap(),
        ),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, &bytes).unwrap();
        let w = new_window(false);
        assert!(
            w.invoke_run_query(true, path.to_string_lossy().as_ref().into()),
            "{name}: {}",
            w.get_message()
        );
        assert!(
            w.invoke_query_list(false).contains(name),
            "{name}: query list was {}",
            w.invoke_query_list(false)
        );
    }
}

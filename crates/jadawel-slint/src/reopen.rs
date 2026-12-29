// SPDX-License-Identifier: MPL-2.0
//! The window of a start of the app, and what comes back after an update.
//!
//! `maktab_kit::update::reopen` keeps one record for each window an update
//! closed: its file, and the [`View`] of the window.
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use jadawel_core::edit::EditSession;
use jadawel_core::templates::Template;
use jadawel_core::{SecurityLimits, Workbook};
use maktab_kit::settings;
use maktab_kit::update::{reopen, UpdateConfig, UpdateError};
use slint::ComponentHandle;

use crate::update::UpdateInjection;
use crate::{EditAction, JadawelEditor, OpenedFile, SystemClipboard};

/// What a window opens with.
#[derive(Clone, Default)]
pub struct Opening {
    pub file: Option<PathBuf>,
    pub template: Option<Template>,
    /// Counts every sheet of the file; the window lists the visible ones.
    pub sheet: Option<usize>,
    pub dark: bool,
    /// Semicolon CSV and tab-separated TSV with decimal commas.
    pub csv_comma: bool,
    /// File menu opens text with a preview. Direct callers stay noninteractive.
    pub import_text: bool,
    /// The language of the window. Without it, that of the shared settings.
    pub rtl: Option<bool>,
}

impl Opening {
    /// The workbook of the file, if there is one.
    pub fn load(&self) -> Result<Option<Workbook>, String> {
        let Some(path) = &self.file else {
            return Ok(None);
        };
        log_opening(path);
        jadawel_core::parser::parse_file_with_csv_region(
            path,
            &SecurityLimits::default(),
            self.csv_comma.then(crate::region::region),
        )
        .map(Some)
        .map_err(|e| format!("Error opening {}: {e}", path.display()))
    }

    /// The file for a window, which can save it in place.
    fn read(&self) -> Result<Option<OpenedFile>, String> {
        let Some(path) = &self.file else {
            return Ok(None);
        };
        log_opening(path);
        let rtl = self
            .rtl
            .unwrap_or_else(|| settings::look().is_some_and(|look| look.rtl));
        OpenedFile::read_with_csv(path, self.csv_comma, Some(rtl), self.import_text)
            .map_err(|e| format!("Error opening {}: {e}", path.display()))
    }

    /// The app's one window: the editor, on the file or on a blank workbook.
    pub fn window(&self) -> Result<JadawelEditor, String> {
        self.window_on(self.read()?, None)
    }

    fn window_on(
        &self,
        opened: Option<OpenedFile>,
        updates: Option<UpdateInjection>,
    ) -> Result<JadawelEditor, String> {
        let look = settings::look();
        let rtl = self.rtl.unwrap_or(look.is_some_and(|look| look.rtl));
        let dark = self.dark || look.is_some_and(|look| look.dark);
        let (session, source, document) = match opened {
            Some(file) => (file.session, Some(file.path), file.document),
            None => {
                let session = match self.template {
                    Some(template) => template.start(rtl).map_err(|e| e.to_string())?,
                    None => EditSession::new_blank(rtl),
                };
                (session, None, Default::default())
            }
        };
        let sheets = &session.workbook().sheets;
        let sheet = self
            .sheet
            .filter(|&i| sheets.get(i).is_some_and(|s| s.is_visible()))
            .map(|i| sheets[..i].iter().filter(|s| s.is_visible()).count());
        let win = JadawelEditor::new().map_err(|e| format!("Failed to open the window: {e}"))?;
        win.set_ui_rtl(rtl);
        win.set_dark_theme(dark);
        let clipboard = Arc::new(SystemClipboard);
        crate::editor::bind_editor_inner(
            &win,
            session,
            source,
            document,
            updates,
            clipboard,
            Default::default(),
        )
        .map_err(|e| e.to_string())?;
        // Another file gets another window, as when it is opened on the desktop.
        // It reads its language and its look from the shared settings.
        win.set_opened_csv_comma(self.csv_comma);
        win.set_csv_comma(self.csv_comma);
        let weak = win.as_weak();
        win.on_open_file(move |path| {
            start_app(
                path.as_str(),
                weak.upgrade().is_some_and(|win| win.get_csv_comma()),
            )
        });
        win.on_new_workbook(|| start_app(NEW_WORKBOOK, false));
        win.on_new_template(|index, rtl| {
            if Template::ALL.get(index as usize).is_none() {
                return false;
            }
            std::env::current_exe()
                .and_then(|app| {
                    std::process::Command::new(app)
                        .args([
                            NEW_WORKBOOK,
                            "--template",
                            &index.to_string(),
                            if rtl { "--rtl" } else { "--ltr" },
                        ])
                        .spawn()
                })
                .map_err(|error| tracing::warn!(%error, "could not open the template"))
                .is_ok()
        });
        if let Some(index) = sheet {
            win.invoke_action(EditAction::SelectSheet, index as i32);
        }
        win.invoke_focus_grid();
        Ok(win)
    }
}

/// Starts the app on a blank workbook. A start without arguments brings back
/// what an update closed.
pub const NEW_WORKBOOK: &str = "edit";

pub(crate) fn is_tab(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tsv") || ext.eq_ignore_ascii_case("tab"))
}

pub(crate) fn is_text(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["csv", "tsv", "txt", "tab"]
                .iter()
                .any(|kind| ext.eq_ignore_ascii_case(kind))
        })
}

fn start_app(argument: &str, csv_comma: bool) -> bool {
    std::env::current_exe()
        .and_then(|app| {
            std::process::Command::new(app)
                .arg(argument)
                .args(is_text(Path::new(argument)).then_some("--import-text"))
                .args(csv_comma.then_some("--csv-comma"))
                .spawn()
        })
        .map_err(|error| tracing::warn!(%error, "could not start another window"))
        .is_ok()
}

/// The window of a start of the app: on the file of `opening`, on a workbook
/// an update closed, or on a blank one. Only a `plain` start, without any
/// arguments, brings workbooks back; the Kit starts the app again for each
/// further one.
pub fn start_window(
    opening: &Opening,
    plain: bool,
    config: impl FnOnce() -> Result<UpdateConfig, UpdateError>,
    updates: Option<UpdateInjection>,
) -> Result<JadawelEditor, String> {
    let (closed, failed) = match &opening.file {
        // The file opens now: it does not come back a second time.
        Some(file) => reopen::plain_start(&[file], config),
        None if plain => reopen::plain_start::<PathBuf>(&[], config),
        None => (None, false),
    };
    let win = match closed {
        None => opening.window_on(opening.read()?, updates)?,
        Some((path, view)) => window_after_update(path, &view, updates)?,
    };
    win.set_text_dialogs(true);
    if failed && win.get_message().is_empty() {
        win.set_message(if win.get_ui_rtl() {
            "تعذّرت إعادة فتح بعض المصنفات التي كانت مفتوحة قبل التحديث. افتحها من مجلداتها."
        } else {
            "Some workbooks that were open before the update could not be reopened. Open them from their folders."
        }.into());
    }
    Ok(win)
}

/// The window on a workbook that an update closed, as `view` says it was.
fn window_after_update(
    path: PathBuf,
    view: &str,
    updates: Option<UpdateInjection>,
) -> Result<JadawelEditor, String> {
    let csv_view = view.strip_prefix("csv-comma ");
    let view = View::parse(csv_view.unwrap_or(view));
    if view.as_ref().is_some_and(|view| view.old_dark) {
        crate::shared::hand_over_dark();
    }
    let again = Opening {
        file: Some(path.clone()),
        csv_comma: csv_view.is_some(),
        ..Default::default()
    };
    match again.read() {
        Ok(file) => {
            let win = again.window_on(file, updates)?;
            if let Some(view) = view {
                win.invoke_restore_view(view.to_string().into());
            }
            Ok(win)
        }
        Err(_) => {
            tracing::warn!("a workbook did not come back after the update");
            let win = Opening::default().window_on(None, updates)?;
            if let Some(view) = view {
                view.restore_panes(&win);
            }
            let name = path.file_name().unwrap_or(path.as_os_str());
            let name = name.to_string_lossy();
            win.set_message(if win.get_ui_rtl() {
                format!("تعذّر فتح «\u{2068}{name}\u{2069}» الذي كان مفتوحًا قبل التحديث. تحقّق من وجود الملف في مكانه.")
            } else {
                format!("Could not open “\u{2068}{name}\u{2069}”, which was open before the update. Check that the file is still in its place.")
            }.into());
            Ok(win)
        }
    }
}

fn log_opening(path: &Path) {
    tracing::info!(
        kind = file_kind(path),
        size = std::fs::metadata(path).ok().map(|file| file.len()),
        "opening spreadsheet file"
    );
}

/// The type of a file for the log, which gets neither its name nor its folder.
fn file_kind(path: &Path) -> &'static str {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    [
        "xlsx", "xls", "xlsb", "xlsm", "xltx", "xltm", "ods", "ots", "fods", "csv", "tsv", "md",
        "markdown",
    ]
    .into_iter()
    .find(|kind| extension.eq_ignore_ascii_case(kind))
    .unwrap_or("other")
}

/// The path without the `\\?\` that Windows puts before a resolved path. The
/// window shows its path and suggests names next to it.
pub(crate) fn plain_path(path: &str) -> PathBuf {
    let Some(rest) = path.strip_prefix(r"\\?\") else {
        return path.into();
    };
    if let Some(share) = rest.strip_prefix(r"UNC\") {
        return format!(r"\\{share}").into();
    }
    match rest.as_bytes() {
        [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic() => rest.into(),
        _ => path.into(),
    }
}

/// Where the window is in its workbook, and which panes are open. Language and
/// theme are in the shared settings.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct View {
    pub sheet: usize,
    pub zoom: f32,
    pub scroll: [f64; 2],
    /// The row and column where the selection starts, and those where it ends.
    pub selection: [u32; 4],
    /// A version without the shared settings wrote it, in the dark appearance.
    pub old_dark: bool,
    pub rail: bool,
    pub inspector: bool,
}

impl fmt::Display for View {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let ([x, y], [r1, c1, r2, c2]) = (self.scroll, self.selection);
        write!(
            f,
            "2 {} {} {x} {y} {r1} {c1} {r2} {c2} {} {}",
            self.sheet, self.zoom, self.rail, self.inspector
        )
    }
}

impl View {
    pub fn parse(text: &str) -> Option<Self> {
        let parts: Vec<&str> = text.split(' ').collect();
        // The first format had the language and the theme before the panes.
        let (parts, old_dark) = match parts[..] {
            ["2", ..] => (parts, false),
            ["1", .., rtl, dark, _, _] if parts.len() == 13 => {
                let _: bool = rtl.parse().ok()?;
                let dark = dark.parse().ok()?;
                ([&parts[..9], &parts[11..]].concat(), dark)
            }
            _ => return None,
        };
        let [_, sheet, zoom, x, y, r1, c1, r2, c2, rail, inspector] = parts[..] else {
            return None;
        };
        let number = |text: &str| text.parse::<f64>().ok().filter(|n| n.is_finite());
        let cell = |text: &str| text.parse::<u32>().ok();
        Some(Self {
            sheet: sheet.parse().ok()?,
            zoom: number(zoom)? as f32,
            scroll: [number(x)?, number(y)?],
            selection: [cell(r1)?, cell(c1)?, cell(r2)?, cell(c2)?],
            old_dark,
            rail: rail.parse().ok()?,
            inspector: inspector.parse().ok()?,
        })
    }

    pub fn restore_panes(&self, win: &JadawelEditor) {
        win.set_rail_open(self.rail);
        win.set_inspector_open(self.inspector);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_kit::shared::{Choices, Store, Theme};
    use slint::ComponentHandle;
    use std::io::Write;

    fn window() -> JadawelEditor {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let mut part = |name: &str, text: &str| {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        };
        part(
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="One"/><sheet name="Hidden" state="hidden"/><sheet name="Three"/></sheets></workbook>"#,
        );
        for i in 1..=3 {
            part(
                &format!("xl/worksheets/sheet{i}.xml"),
                "<worksheet><sheetData/></worksheet>",
            );
        }
        let data = zip.finish().unwrap().into_inner();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.xlsx");
        std::fs::write(&path, data).unwrap();
        let file = OpenedFile::read(&path).unwrap();
        let win = Opening::default().window_on(Some(file), None).unwrap();
        win.window().set_size(slint::LogicalSize::new(1360., 840.));
        win.show().unwrap();
        win
    }

    #[test]
    fn a_view_comes_back_and_a_damaged_one_is_ignored() {
        crate::test_backend::init_platform(false);
        let win = window();
        assert!(win.invoke_action(EditAction::SelectSheet, 1));
        assert!(win.invoke_action(EditAction::Zoom, 150));
        for _ in 0..60 {
            assert!(win.invoke_navigate(1, 0, false));
        }
        assert!(win.invoke_navigate(2, 3, true));
        win.set_rail_open(false);
        let saved = win.invoke_view_state();
        let view = View::parse(&saved).unwrap();
        assert_eq!((view.sheet, view.zoom), (2, 1.5));
        assert_eq!(view.selection, [60, 0, 62, 3]);
        assert!(view.scroll[1] > 0., "{saved}");
        assert_eq!(view.to_string(), saved.as_str());

        let back = window();
        back.invoke_restore_view(saved.clone());
        assert_eq!(back.invoke_view_state(), saved);
        assert_eq!((back.get_active_sheet(), back.get_zoom()), (1, 150));
        assert_eq!(back.get_address(), win.get_address());
        assert_eq!(back.get_count(), win.get_count());
        assert!(!back.get_dirty() && !back.get_pending_edit());
        // What is typed goes to the cell that is shown.
        back.set_draft("7".into());
        assert!(back.invoke_action(EditAction::Commit, 0));
        assert_eq!(back.get_address(), win.get_address());

        // The workbook has fewer sheets now, or its cells ended elsewhere.
        let back = window();
        back.invoke_restore_view("1 9 9 1e300 5 0 0 0 0 false false true true".into());
        assert_eq!((back.get_active_sheet(), back.get_zoom()), (0, 200));
        assert_eq!(back.get_address(), "A1");
        back.invoke_restore_view(
            "1 1 1 0 0 4 4 4 4 false false true true".into(), // a hidden sheet
        );
        assert_eq!(back.get_active_sheet(), 0);
        back.invoke_restore_view(
            "1 2 1 1e300 -5 4294967295 4294967295 4294967295 4294967295 false false true true"
                .into(),
        );
        assert_eq!(back.get_address(), "XFD1048576");
        let before = back.invoke_view_state();
        for text in [
            "",
            "2 0 1 0 0 0 0 0 0 false false true true",
            "3 0 1 0 0 0 0 0 0 true true",
            "2 0 1 0 0 0 0 0 0 true",
            "1 0 1 0 0 0 0 0 0 no false true true",
            "1 0 1 0 0 0 0 0 0 false false true",
            "1 0 NaN 0 0 0 0 0 0 false false true true",
            "1 0 1 0 0 -1 0 0 0 false false true true",
        ] {
            back.invoke_restore_view(text.into());
            assert_eq!(back.invoke_view_state(), before, "{text:?}");
        }
    }

    /// What the versions before the shared settings wrote about a window:
    /// Arabic and dark, and Arabic as a blank workbook always was.
    const DARK: &str = "1 0 1 0 0 0 0 0 0 true true true true";
    const UNTOUCHED: &str = "1 0 1 0 0 0 0 0 0 true false true true";
    /// This version, whatever was on screen.
    const SHARED: &str = "2 0 1 0 0 0 0 0 0 true true";

    /// Start after an update with `chosen` in the shared settings. Returns
    /// whether the window is dark, and what the settings say then.
    fn start_after_update(
        name: &str,
        chosen: Option<Theme>,
        view: &'static str,
    ) -> (bool, Choices) {
        let home = std::env::temp_dir().join(format!("jadawel-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let folder = home.clone();
        // Settings are kept per thread, so each start of the app is a thread of its own.
        let seen = std::thread::spawn(move || {
            crate::test_backend::init_platform(false);
            let store = Store::at(&folder);
            if chosen.is_some() {
                store
                    .change(&Choices {
                        theme: chosen,
                        ..Choices::default()
                    })
                    .unwrap();
            }
            settings::start_in(Some(Store::at(&folder)), Choices::default());
            let system = settings::look().unwrap();
            let win = window_after_update(folder.join("gone.xlsx"), view, None).unwrap();
            assert!(win.get_message().contains("gone.xlsx"));
            assert_eq!(
                win.get_ui_rtl(),
                system.rtl,
                "the language stays the system's"
            );
            (win.get_dark_theme(), store.read().unwrap_or_default())
        })
        .join()
        .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        seen
    }

    #[test]
    fn dark_of_an_older_version_is_handed_over_once() {
        let (dark, kept) = start_after_update("handed-over", None, DARK);
        assert!(dark);
        assert_eq!((kept.language, kept.theme), (None, Some(Theme::Dark)));

        // A choice for all Maktab apps wins.
        let (dark, kept) = start_after_update("chosen", Some(Theme::Light), DARK);
        assert!(!dark);
        assert_eq!((kept.language, kept.theme), (None, Some(Theme::Light)));
    }

    #[test]
    fn the_defaults_of_an_older_version_are_not_a_choice() {
        for (name, view) in [("untouched", UNTOUCHED), ("later", SHARED)] {
            let (_, kept) = start_after_update(name, None, view);
            assert_eq!((kept.language, kept.theme), (None, None), "{name}");
        }
    }

    #[test]
    fn a_resolved_path_is_shown_as_people_write_it() {
        for (resolved, plain) in [
            (r"\\?\C:\Books\a.xlsx", r"C:\Books\a.xlsx"),
            (r"\\?\UNC\server\books\a.xlsx", r"\\server\books\a.xlsx"),
            (r"\\?\Volume{1}\a.xlsx", r"\\?\Volume{1}\a.xlsx"),
            (r"C:\a.xlsx", r"C:\a.xlsx"),
            ("/books/a.xlsx", "/books/a.xlsx"),
        ] {
            assert_eq!(plain_path(resolved), Path::new(plain));
        }
    }
}

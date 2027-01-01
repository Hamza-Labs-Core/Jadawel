// SPDX-License-Identifier: MPL-2.0
//! The system's own windows for opening and saving, and the workbooks opened
//! last. The Kit keeps the list and shows it; here each file gets a window of
//! its own.
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use jadawel_core::ExcelKind;
use maktab_kit::files::{self, Answer, Ask, Save};
use maktab_kit::recent::Shown;
use slint::ComponentHandle;

use crate::editor::{editor_error, over};
use crate::JadawelEditor;

/// The endings of the files Jadawel opens.
const ENDINGS: [&str; 14] = [
    "xlsx", "xls", "xlsb", "xlsm", "xltx", "xltm", "ods", "ots", "fods", "csv", "tsv", "md", "txt",
    "tab",
];

/// How long the window waits for a disk before it opens a file, or saves one.
/// A network folder that is away can take a minute to say so.
const OPENING: Duration = Duration::from_millis(300);
const SAVING: Duration = Duration::from_secs(2);

/// Join the window to the list of the workbooks opened last, and put its own
/// workbook first there.
pub fn remember(win: &JadawelEditor) {
    remember_in(win, crate::data::data_folder());
}

fn remember_in(win: &JadawelEditor, folder: Option<PathBuf>) {
    let recent = maktab_kit::install_recent_files!(
        win,
        crate,
        folder,
        |win: &JadawelEditor, path: PathBuf| open(win, &[path])
    );
    let own = win.get_workbook_path();
    if !own.is_empty() {
        recent.opened(Path::new(own.as_str()));
    }
    let list = recent.clone();
    win.on_saved_as(move |path| list.saved(Path::new(path.as_str())));
    let weak = win.as_weak();
    win.on_open_files(move || {
        if let Some(win) = weak.upgrade() {
            ask(&win, &recent);
        }
    });
    let weak = win.as_weak();
    win.on_ask_save(move |export| {
        let Some(win) = weak.upgrade() else {
            return false;
        };
        ask_save(&win, export);
        true
    });
    let weak = win.as_weak();
    win.on_ask_picture(move || {
        let Some(win) = weak.upgrade() else {
            return false;
        };
        let ar = win.get_ui_rtl();
        let question = Ask {
            title: if ar {
                "إدراج صورة"
            } else {
                "Insert Picture"
            }
            .into(),
            kinds: vec![(
                if ar { "صور" } else { "Pictures" }.into(),
                ["png", "jpg", "jpeg", "webp"].map(String::from).to_vec(),
            )],
            folder: None,
            many: false,
        };
        let weak = win.as_weak();
        win.set_choosing(true);
        files::open(win.window(), question, move |answer| {
            let Some(win) = weak.upgrade() else { return };
            win.set_choosing(files::asking());
            match answer {
                Answer::Files(files) => {
                    if let Some(path) = files.first() {
                        win.invoke_picture_file(path.to_string_lossy().as_ref().into());
                    }
                    win.invoke_focus_grid();
                }
                Answer::Cancelled => win.invoke_focus_grid(),
                Answer::Unavailable => win.invoke_picture_path(),
            }
        });
        win.set_choosing(files::asking());
        true
    });
    win.on_text_kind(|value| {
        let path = Path::new(value.as_str());
        if !crate::reopen::is_text(path) {
            0
        } else if crate::reopen::is_tab(path) {
            2
        } else {
            1
        }
    });
    win.on_is_file(|path| Path::new(path.as_str()).is_file());
    let weak = win.as_weak();
    win.on_open_path(move |path| {
        if let Some(win) = weak.upgrade() {
            open(&win, &[PathBuf::from(path.as_str())]);
        }
    });
}

/// Ask for files with the system's window, or for a path where there is none.
fn ask(win: &JadawelEditor, recent: &Shown) {
    let rtl = win.get_ui_rtl();
    let t = |ar: &str, en: &str| if rtl { ar } else { en }.to_owned();
    recent.refresh();
    let folder = recent.folder();
    let start = folder.clone();
    let question = Ask {
        title: t("فتح", "Open"),
        kinds: vec![(
            t("المصنفات والجداول", "Workbooks and tables"),
            ENDINGS.map(String::from).to_vec(),
        )],
        folder,
        many: true,
    };
    let weak = win.as_weak();
    win.set_choosing(true);
    files::open(win.window(), question, move |answer| {
        let Some(win) = weak.upgrade() else { return };
        match answer {
            Answer::Files(paths) => open(&win, &paths),
            Answer::Cancelled => {}
            Answer::Unavailable => {
                // Ready for the name of the file.
                let start =
                    start.map_or_else(String::new, |f| f.join("").to_string_lossy().into_owned());
                win.invoke_open_dialog("open".into(), start.into());
            }
        }
        win.set_choosing(files::asking());
    });
    // Answered already, or another one is open.
    win.set_choosing(files::asking());
}

/// Ask where to save, or to export, with the system's window, or for a path
/// where there is none.
fn ask_save(win: &JadawelEditor, export: bool) {
    ask_save_with(win, export, |window, question, then| {
        files::save(window, question, then)
    });
}

/// `save` asks. It says whether it did: with another window for files open, it does not.
fn ask_save_with(
    win: &JadawelEditor,
    export: bool,
    save: impl FnOnce(&slint::Window, Save, Box<dyn FnOnce(Answer)>) -> bool,
) {
    let rtl = win.get_ui_rtl();
    let suggested = if export {
        win.get_export_path()
    } else {
        win.get_save_path()
    };
    let path = PathBuf::from(suggested.as_str());
    let label = |ar: &str, en: &str| if rtl { ar } else { en }.to_owned();
    let mut kinds: Vec<(String, Vec<String>)> = vec![
        (kind_name(ExcelKind::Xlsx, rtl).into(), vec!["xlsx".into()]),
        (
            label("جدول بيانات OpenDocument", "OpenDocument Spreadsheet"),
            vec!["ods".into()],
        ),
        (
            label(
                "جدول بيانات OpenDocument مسطح (FODS)",
                "Flat XML OpenDocument Spreadsheet (FODS)",
            ),
            vec!["fods".into()],
        ),
        (
            label(
                "قالب جدول بيانات OpenDocument",
                "OpenDocument Spreadsheet Template",
            ),
            vec!["ots".into()],
        ),
        (
            label("الورقة النشطة بصيغة CSV", "Active sheet as CSV"),
            vec!["csv".into()],
        ),
        (
            label("الورقة النشطة بصيغة TSV", "Active sheet as TSV"),
            vec!["tsv".into()],
        ),
        (
            label("جدول Markdown (GFM)", "Markdown Table (GFM)"),
            vec!["md".into()],
        ),
        (kind_name(ExcelKind::Xlsm, rtl).into(), vec!["xlsm".into()]),
        (kind_name(ExcelKind::Xltx, rtl).into(), vec!["xltx".into()]),
        (kind_name(ExcelKind::Xltm, rtl).into(), vec!["xltm".into()]),
    ];
    // The kind of the suggested file comes first.
    if let Some(own) = path.extension().and_then(|ext| ext.to_str()) {
        kinds.sort_by_key(|(_, exts)| !exts.iter().any(|ext| ext.eq_ignore_ascii_case(own)));
    }
    let title = match (export, rtl) {
        (false, false) => "Save as",
        (false, true) => "حفظ باسم",
        (true, false) => "Export",
        (true, true) => "تصدير",
    };
    let question = Save {
        title: title.into(),
        kinds,
        folder: path.parent().map(Path::to_owned),
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    };
    let weak = win.as_weak();
    win.set_choosing(true);
    // With another one open, this one does not come up.
    let is_first = !files::asking();
    if is_first {
        win.set_choosing_place(true);
    }
    let then = move |answer: Answer| {
        let Some(win) = weak.upgrade() else { return };
        win.set_choosing_place(false);
        match answer {
            Answer::Files(paths) => {
                if let Some(path) = paths.first() {
                    save_to(&win, path, export);
                }
            }
            Answer::Cancelled if export => {}
            // The window stays open.
            Answer::Cancelled => win.invoke_save_cancelled(),
            Answer::Unavailable => {
                let kind = if export { "export" } else { "save" };
                win.invoke_open_dialog(kind.into(), suggested);
            }
        }
        win.set_choosing(files::asking());
    };
    let is_asked = save(win.window(), question, Box::new(then));
    // Answered already, or another one is open.
    win.set_choosing(files::asking());
    if !is_asked {
        if is_first {
            win.set_choosing_place(false);
        }
        not_asked(win, export);
    }
}

/// Another window for files is open. Nobody will answer this question, so nothing may wait for
/// the answer: a window that waited to close would hold up every shutdown after that.
fn not_asked(win: &JadawelEditor, export: bool) {
    if !export {
        win.invoke_save_cancelled();
    }
    let text = if win.get_ui_rtl() {
        "نافذة اختيار الملفات مفتوحة. أكمل فيها أو أغلقها أولًا."
    } else {
        "The window for choosing files is already open. Finish there or close it first."
    };
    win.set_message(text.into());
}

fn kind_name(kind: ExcelKind, rtl: bool) -> &'static str {
    match (kind, rtl) {
        (ExcelKind::Xlsx, false) => "Excel workbook",
        (ExcelKind::Xlsm, false) => "Excel workbook with macros",
        (ExcelKind::Xltx, false) => "Excel template",
        (ExcelKind::Xltm, false) => "Excel template with macros",
        (ExcelKind::Xlsx, true) => "مصنف Excel",
        (ExcelKind::Xlsm, true) => "مصنف Excel مع وحدات الماكرو",
        (ExcelKind::Xltx, true) => "قالب Excel",
        (ExcelKind::Xltm, true) => "قالب Excel مع وحدات الماكرو",
    }
}

fn save_to(win: &JadawelEditor, path: &Path, export: bool) {
    let Some(place) = look(win, &[path.to_owned()], SAVING).and_then(|mut all| all.pop()) else {
        // Without an answer nothing is known about the file there.
        win.set_message(
            if win.get_ui_rtl() {
                "هذا المكان لا يستجيب، ولم يُحفظ شيء. أعد المحاولة أو اختر مكانًا آخر."
            } else {
                "This place does not answer, and nothing was saved. Try again or choose another place."
            }
            .into(),
        );
        if !export {
            win.invoke_save_cancelled();
        }
        return;
    };
    if !export && win.get_can_replace() && place.own {
        // The open file: the same questions as Save, and the same way back.
        win.invoke_quick_save(false);
        return;
    }
    let name = path.to_string_lossy();
    // The person agreed to replace the file as it is now. What another program
    // writes from here on stays, and so does a file that appears later.
    let seen = match place.there.then(|| over::seen(path)).transpose() {
        Ok(seen) => seen.flatten().unwrap_or_default(),
        Err(error) => {
            win.set_message(editor_error(&error, win.get_ui_rtl()).into());
            if !export {
                win.invoke_save_cancelled();
            }
            return;
        }
    };
    win.set_replace_seen(seen.into());
    win.set_replace_path(if place.there { &*name } else { "" }.into());
    if export && win.get_text_dialogs() && crate::reopen::is_text(path) {
        win.invoke_text_export((&*name).into(), crate::reopen::is_tab(path));
    } else {
        win.invoke_save_to((&*name).into(), export);
    }
}

/// What the disk says about a path.
struct Place {
    /// It is the file that is open in the window.
    own: bool,
    there: bool,
}

/// Look at each path, away from the window's thread. `None`: no answer in time.
/// The open file itself is not looked for, since its own disk may be away.
fn look(win: &JadawelEditor, paths: &[PathBuf], limit: Duration) -> Option<Vec<Place>> {
    let own = win.get_real_path().to_string();
    let paths = paths.to_vec();
    let resolve = resolver();
    let (answer, answered) = mpsc::channel();
    let look = move || {
        let places = paths.iter().map(|path| Place {
            own: resolve(path).is_ok_and(|real| real.to_string_lossy() == own),
            there: path.exists(),
        });
        let _ = answer.send(places.collect());
    };
    std::thread::Builder::new().spawn(look).ok()?;
    answered.recv_timeout(limit).ok()
}

type Resolve = fn(&Path) -> std::io::Result<PathBuf>;

#[cfg(not(test))]
fn resolver() -> Resolve {
    |path| path.canonicalize()
}

#[cfg(test)]
fn resolver() -> Resolve {
    tests::RESOLVE.get()
}

/// Open each file in a window of its own. A blank window that was not used
/// gives way to them.
fn open(win: &JadawelEditor, paths: &[PathBuf]) {
    // An update that began meanwhile closes this window.
    if win.get_update_installing() || win.get_update_asking() {
        return;
    }
    // Without an answer, only the same path is known to be the open file.
    let places = look(win, paths, OPENING);
    let own = crate::reopen::plain_path(&win.get_workbook_path());
    for (i, path) in paths.iter().enumerate() {
        if places.as_ref().map_or(*path == own, |all| all[i].own) {
            continue;
        }
        if !win.invoke_open_file(path.to_string_lossy().as_ref().into()) {
            let text = if win.get_ui_rtl() {
                "تعذّر فتح نافذة جديدة."
            } else {
                "Could not open a new window."
            };
            win.set_message(text.into());
            return;
        }
    }
    let unused = win.get_workbook_path().is_empty()
        && !win.get_shared_book()
        && !win.get_dirty()
        && !win.get_pending_edit();
    if unused && !paths.is_empty() {
        win.invoke_discard();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell as Slot, RefCell};
    use std::rc::Rc;
    use std::time::Instant;

    use super::*;
    use crate::reopen::Opening;
    use crate::{EditAction, RecentFiles};
    use jadawel_core::{Cell, CellValue};
    use slint::platform::{Key, WindowEvent};
    use slint::Model;

    thread_local! {
        /// Finds the real path of a file. A test can put a slow one here.
        pub(super) static RESOLVE: Slot<Resolve> = const { Slot::new(|path| path.canonicalize()) };
    }

    /// The disk of every file named "away…" does not answer.
    fn away(path: &Path) -> std::io::Result<PathBuf> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.starts_with("away") {
            std::thread::sleep(Duration::from_secs(600));
        }
        path.canonicalize()
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            crate::test_backend::init_platform(false);
            RESOLVE.set(|path| path.canonicalize());
            let name = format!("jadawel-recent-{name}-{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).unwrap();
            // These files are temporary ones, which the list leaves out.
            maktab_kit::recent::stand_in_temporary(folder.join("none"));
            Self(folder)
        }
        fn file(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, "a,1\n").unwrap();
            path
        }
        /// A window on `file`, or a blank one, and the files it opened.
        fn window(&self, file: Option<&Path>) -> (JadawelEditor, Rc<RefCell<Vec<String>>>) {
            let opening = Opening {
                file: file.map(Path::to_owned),
                rtl: Some(false),
                ..Default::default()
            };
            let win = opening.window().unwrap();
            let opened = Rc::new(RefCell::new(vec![]));
            let log = opened.clone();
            win.on_open_file(move |path| {
                let name = Path::new(path.as_str()).file_name().unwrap();
                log.borrow_mut().push(name.to_string_lossy().into_owned());
                true
            });
            remember_in(&win, Some(self.0.join("data")));
            win.show().unwrap();
            (win, opened)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(win: &JadawelEditor) -> Vec<String> {
        let recent = win.global::<RecentFiles>();
        recent.invoke_refresh();
        recent.get_files().iter().map(|f| f.name.into()).collect()
    }

    #[test]
    fn opened_and_saved_workbooks_are_listed() {
        let folder = Folder::new("list");
        let (first, second) = (folder.file("first.csv"), folder.file("second.csv"));
        let (win, opened) = folder.window(Some(&first));
        folder.window(Some(&second));
        assert_eq!(names(&win), ["second.csv", "first.csv"]);

        // Save as puts the new file first. An export is not a workbook opened.
        win.set_parameter(folder.0.join("copy.csv").to_string_lossy().as_ref().into());
        assert!(
            win.invoke_action(EditAction::Export, 0),
            "{}",
            win.get_message()
        );
        assert_eq!(names(&win).len(), 2);
        win.set_parameter(folder.0.join("new.xlsx").to_string_lossy().as_ref().into());
        assert!(
            win.invoke_action(EditAction::Save, 0),
            "{}",
            win.get_message()
        );
        assert_eq!(names(&win), ["new.xlsx", "second.csv", "first.csv"]);

        // A listed file opens beside this one, which stays.
        win.global::<RecentFiles>().invoke_open(1);
        assert_eq!(*opened.borrow(), ["second.csv"]);
        assert!(win.window().is_visible());

        // One that is gone is asked about, and nothing opens.
        std::fs::remove_file(&second).unwrap();
        win.global::<RecentFiles>().invoke_open(1);
        assert_eq!(win.global::<RecentFiles>().get_missing(), "second.csv");
        assert!(win.get_editing_active());
        win.invoke_close_dialogs();
        assert_eq!(win.global::<RecentFiles>().get_missing(), "");
        assert_eq!(names(&win).len(), 3, "it stays until the user removes it");
        assert_eq!(opened.borrow().len(), 1);
    }

    #[test]
    fn the_systems_window_opens_files_beside_the_workbook() {
        let folder = Folder::new("ask");
        let (a, b) = (folder.file("a.csv"), folder.file("ب.csv"));
        let answers = Rc::new(RefCell::new(vec![
            Answer::Files(vec![a.clone(), b.clone()]),
            Answer::Cancelled,
            Answer::Files(vec![a.clone(), b.clone()]),
        ]));
        let asked = Rc::new(RefCell::new(vec![]));
        let (next, seen) = (answers.clone(), asked.clone());
        files::stand_in(move |ask| {
            seen.borrow_mut().push(ask.clone());
            next.borrow_mut().remove(0)
        });

        // The open file does not open twice.
        let (win, opened) = folder.window(Some(&a));
        win.invoke_open_files();
        assert_eq!(*opened.borrow(), ["ب.csv"]);
        assert!(win.window().is_visible());
        let ask = asked.borrow()[0].clone();
        assert!(ask.many);
        assert_eq!(ask.folder.as_deref(), a.parent());
        assert_eq!(ask.kinds[0].1, ENDINGS);

        // Cancelling changes nothing. A blank window gives way to the files.
        let (blank, opened) = folder.window(None);
        blank.invoke_open_files();
        assert!(opened.borrow().is_empty() && blank.window().is_visible());
        blank.invoke_open_files();
        assert_eq!(*opened.borrow(), ["a.csv", "ب.csv"]);
        assert!(!blank.window().is_visible());
        assert!(answers.borrow().is_empty());
    }

    #[test]
    fn a_disk_that_is_away_does_not_hold_the_window() {
        let folder = Folder::new("away");
        let (own, near) = (folder.file("away.csv"), folder.file("near.csv"));
        let (win, opened) = folder.window(Some(&own));
        RESOLVE.set(away);
        // Far less than the disk takes, and enough for a busy computer.
        let start = Instant::now();
        let quick = || assert!(start.elapsed() < Duration::from_secs(120));

        // The open workbook's disk is away: another file opens, and the
        // workbook can be saved in another place.
        open(&win, std::slice::from_ref(&near));
        assert_eq!(*opened.borrow(), ["near.csv"]);
        quick();
        let place = look(&win, std::slice::from_ref(&near), Duration::from_secs(60)).unwrap();
        assert!(!place[0].own && place[0].there);

        // So is that of the chosen file. It opens all the same, but the file
        // that is open here does not open twice.
        let other = folder.file("away-other.csv");
        open(&win, &[own.clone(), other.clone()]);
        assert_eq!(*opened.borrow(), ["near.csv", "away-other.csv"]);
        quick();

        // Nothing is replaced, and the user is told.
        let book = folder.0.join("away.xlsx");
        for (path, export) in [(&book, false), (&other, true), (&own, false)] {
            let before = std::fs::read(path).ok();
            win.set_message("".into());
            win.set_draft("typed".into());
            save_to(&win, path, export);
            assert!(win.get_message().contains("nothing was saved"));
            assert!(win.get_replace_path().is_empty() && win.get_dialog().is_empty());
            assert_eq!(std::fs::read(path).ok(), before);
        }
        quick();
    }

    #[test]
    fn a_used_blank_workbook_stays_and_a_failure_is_told() {
        let folder = Folder::new("stay");
        let file = folder.file("a.csv");
        files::stand_in(move |_| Answer::Files(vec![file.clone()]));
        let (win, opened) = folder.window(None);
        win.set_draft("typed".into());
        win.invoke_open_files();
        assert_eq!(opened.borrow().len(), 1);
        assert!(win.window().is_visible(), "what was typed is not lost");

        let (win, _) = folder.window(None);
        win.on_open_file(|_| false);
        win.invoke_open_files();
        assert_eq!(win.get_message(), "Could not open a new window.");
        assert!(win.window().is_visible());
    }

    #[test]
    fn save_as_asks_with_the_systems_window() {
        let folder = Folder::new("save");
        let (new, old) = (folder.0.join("new.xlsx"), folder.0.join("old.xlsx"));
        std::fs::write(&old, "another file").unwrap();
        let answers = Rc::new(RefCell::new(vec![
            Answer::Cancelled,
            Answer::Files(vec![new.clone()]),
            Answer::Files(vec![new.clone()]),
            Answer::Files(vec![old.clone()]),
        ]));
        let asked = Rc::new(RefCell::new(vec![]));
        let (next, seen) = (answers.clone(), asked.clone());
        files::stand_in_save(move |save| {
            seen.borrow_mut().push(save.clone());
            next.borrow_mut().remove(0)
        });
        let (win, _) = folder.window(None);
        let path = |win: &JadawelEditor| PathBuf::from(win.get_workbook_path().as_str());
        let same = |a: &Path, b: &Path| a.canonicalize().unwrap() == b.canonicalize().unwrap();

        // A blank workbook has no file, so Save asks too. Cancel saves nothing.
        win.invoke_quick_save(false);
        assert!(win.get_workbook_path().is_empty() && win.get_dialog().is_empty());
        let save = asked.borrow()[0].clone();
        assert!(save.name.ends_with(".xlsx"), "{}", save.name);
        let save_exts: Vec<_> = save.kinds.iter().map(|k| k.1[0].as_str()).collect();
        assert_eq!(
            save_exts,
            ["xlsx", "ods", "fods", "ots", "csv", "tsv", "md", "xlsm", "xltx", "xltm"]
        );

        win.invoke_quick_save(false);
        assert!(same(&path(&win), &new), "{}", win.get_message());
        assert_eq!(names(&win), ["new.xlsx"]);

        // The open file itself is saved in place.
        win.set_draft("typed".into());
        win.invoke_save_as();
        assert!(!win.get_dirty() && win.get_message().is_empty());
        assert!(same(&path(&win), &new));
        let book = jadawel_core::parse_file(&new, &Default::default()).unwrap();
        let value = &book.sheets[0].get_cell(0, 0).unwrap().value;
        assert!(format!("{value:?}").contains("typed"));

        // The system asked before replacing another file.
        win.invoke_save_as();
        assert!(same(&path(&win), &old), "{}", win.get_message());
        assert!(jadawel_core::parse_file(&old, &Default::default()).is_ok());
        assert!(win.get_replace_path().is_empty(), "good for one time");
        assert!(answers.borrow().is_empty());
    }

    fn press(win: &JadawelEditor, key: Key) {
        let text = slint::SharedString::from(key);
        win.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        win.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }

    fn close(win: &JadawelEditor) {
        win.window().dispatch_event(WindowEvent::CloseRequested);
        assert_eq!(win.get_dialog(), "discard");
        assert!(win.window().is_visible());
    }

    #[test]
    fn the_window_closes_once_the_workbook_has_a_file() {
        let folder = Folder::new("close");
        let (new, typed) = (folder.0.join("new.xlsx"), folder.0.join("typed.xlsx"));
        let answers = Rc::new(RefCell::new(vec![
            Answer::Cancelled,
            Answer::Files(vec![folder.0.join("no folder").join("new.xlsx")]),
            Answer::Files(vec![new.clone()]),
        ]));
        let next = answers.clone();
        files::stand_in_save(move |_| next.borrow_mut().remove(0));
        let (win, _) = folder.window(None);
        win.set_draft("typed".into());

        // A key that is held down answers nothing, and Escape keeps editing.
        close(&win);
        for key in [Key::Return, Key::Space] {
            let text = key.into();
            win.window()
                .dispatch_event(WindowEvent::KeyPressRepeated { text });
        }
        assert_eq!(win.get_dialog(), "discard");
        press(&win, Key::Escape);
        assert!(win.get_dialog().is_empty() && win.window().is_visible());
        assert_eq!(win.get_draft(), "typed");
        assert_eq!(answers.borrow().len(), 3);

        // No place, then a place that does not work: the window stays, with everything in it.
        for left in [2, 1] {
            close(&win);
            press(&win, Key::Return);
            assert_eq!(answers.borrow().len(), left);
            assert!(win.window().is_visible() && win.get_dirty());
            assert!(win.get_dialog().is_empty() && !win.get_closing());
            assert!(win.get_workbook_path().is_empty());
        }
        assert!(!win.get_message().is_empty(), "it says what went wrong");
        close(&win);
        press(&win, Key::Return);
        assert!(!win.window().is_visible(), "{}", win.get_message());
        let book = jadawel_core::parse_file(&new, &Default::default()).unwrap();
        let value = &book.sheets[0].get_cell(0, 0).unwrap().value;
        assert!(format!("{value:?}").contains("typed"));

        // The same where the path is typed.
        files::stand_in_save(|_| Answer::Unavailable);
        let (win, _) = folder.window(None);
        win.set_draft("typed".into());
        close(&win);
        press(&win, Key::Return);
        assert_eq!(win.get_dialog(), "save");
        press(&win, Key::Escape);
        assert!(win.get_dialog().is_empty() && win.get_dirty());
        assert!(win.window().is_visible() && !win.get_closing());
        close(&win);
        press(&win, Key::Return);
        win.set_parameter(typed.to_string_lossy().as_ref().into());
        press(&win, Key::Return);
        assert!(!win.window().is_visible(), "{}", win.get_message());
        assert!(typed.exists());
    }

    /// Save is answered while another window for files is open. The window stays, says why and
    /// waits for nothing, and the next request to close asks again.
    #[test]
    fn a_save_that_nobody_is_asked_about_does_not_leave_the_window_closing() {
        let folder = Folder::new("not-asked");
        let (win, _) = folder.window(None);
        // The Kit says that it did not ask.
        let (weak, waited) = (win.as_weak(), Rc::new(Slot::new(0)));
        let count = waited.clone();
        win.on_ask_save(move |export| {
            let win = weak.unwrap();
            assert!(win.get_closing());
            count.set(count.get() + 1);
            ask_save_with(&win, export, |_, _, _| false);
            true
        });
        win.set_draft("typed".into());
        for round in 1..=2 {
            close(&win);
            press(&win, Key::Return);
            assert_eq!(waited.get(), round);
            assert!(win.window().is_visible() && win.get_dirty());
            assert!(!win.get_closing() && !win.get_unsaved_open());
            assert!(!win.get_choosing_place());
            assert!(win.get_message().contains("already open"));
            #[cfg(feature = "winit")]
            assert!(!crate::leaving::is_closing(&win));
        }
    }

    /// What the end of the session hears while the system's window asks where to save, by itself
    /// or for the answer Save.
    #[cfg(feature = "winit")]
    #[test]
    fn the_end_of_the_session_hears_of_an_open_save_as() {
        use crate::leaving::{is_closing, unsaved};
        use maktab_kit::session::Unsaved;
        const CHANGES: Unsaved = Unsaved::of(true, false);
        const BOTH: Unsaved = Unsaved::of(true, true);
        // The copy comes first, as there.
        fn heard(win: &JadawelEditor) -> (Unsaved, bool) {
            win.invoke_keep_now(3_000);
            (unsaved(win), is_closing(win))
        }
        let folder = Folder::new("session");
        let seen = Rc::new(RefCell::new(Vec::new()));
        let change = |win: &JadawelEditor| {
            win.set_draft("typed".into());
            assert!(win.invoke_action(EditAction::Commit, 0) && win.get_dirty());
            let (weak, list) = (win.as_weak(), seen.clone());
            files::stand_in_save(move |_| {
                let heard = heard(&weak.unwrap());
                list.borrow_mut().push(heard);
                Answer::Cancelled
            });
        };
        let (win, _) = folder.window(Some(&folder.file("plan.csv")));
        change(&win);
        win.invoke_save_as();
        assert_eq!(*seen.borrow(), [(BOTH, false)]);
        assert_eq!(heard(&win), (CHANGES, false));
        win.hide().unwrap();
        // One without a file asks for its place.
        let (win, _) = folder.window(None);
        change(&win);
        close(&win);
        press(&win, Key::Return);
        assert_eq!(*seen.borrow(), [(BOTH, false), (BOTH, true)]);
        // Cancelled, the window stays, with its changes.
        assert!(win.window().is_visible());
        assert_eq!(heard(&win), (CHANGES, false));
    }

    #[test]
    fn a_formula_that_is_refused_keeps_the_window_open() {
        let folder = Folder::new("refused");
        files::stand_in_save(|_| panic!("there is nothing to save yet"));
        let (win, _) = folder.window(None);
        win.set_draft("=SUM(A2+)".into());
        close(&win);
        press(&win, Key::Return);
        assert!(win.window().is_visible() && win.get_dialog().is_empty());
        assert!(!win.get_closing() && !win.get_message().is_empty());
        assert_eq!(win.get_draft(), "=SUM(A2+)");
        // Discard changes closes without a file.
        close(&win);
        press(&win, Key::Backtab);
        press(&win, Key::Return);
        assert!(!win.window().is_visible());
        assert!(win.get_workbook_path().is_empty());
    }

    #[test]
    fn export_asks_with_the_systems_window() {
        let folder = Folder::new("export");
        let open = folder.file("open.csv");
        let (csv, book) = (folder.0.join("out.csv"), folder.0.join("out.xlsx"));
        std::fs::write(&csv, "another file").unwrap();
        let answers = Rc::new(RefCell::new(vec![
            Answer::Files(vec![csv.clone()]),
            Answer::Files(vec![book.clone()]),
            Answer::Files(vec![open.clone()]),
            Answer::Unavailable,
        ]));
        let asked = Rc::new(RefCell::new(vec![]));
        let (next, seen) = (answers.clone(), asked.clone());
        files::stand_in_save(move |save| {
            seen.borrow_mut().push(save.clone());
            next.borrow_mut().remove(0)
        });
        let (win, _) = folder.window(Some(&open));
        win.set_draft("typed".into());
        win.invoke_export();
        // The system asked before replacing it.
        assert!(std::fs::read_to_string(&csv).unwrap().contains("typed"));
        let kinds: Vec<_> = asked.borrow()[0]
            .kinds
            .iter()
            .map(|k| k.1[0].clone())
            .collect();
        assert_eq!(
            kinds,
            ["xlsx", "ods", "fods", "ots", "csv", "tsv", "md", "xlsm", "xltx", "xltm"]
        );
        win.invoke_export();
        assert!(jadawel_core::parse_file(&book, &Default::default()).is_ok());
        // An export is not a save, and not a workbook that was opened.
        assert!(win.get_dirty() && win.get_dialog().is_empty());
        assert_eq!(names(&win), ["open.csv"]);

        // The open file is changed only by a save.
        win.invoke_export();
        assert_eq!(
            win.get_message(),
            "This file is open here. Choose another name."
        );
        assert_eq!(std::fs::read(&open).unwrap(), b"a,1\n");
        assert!(win.get_replace_path().is_empty());

        win.invoke_export();
        assert_eq!(win.get_dialog(), "export");
        assert_eq!(win.get_parameter(), win.get_export_path());
    }

    #[test]
    fn save_as_shows_old_results_before_it_replaces_a_file() {
        let folder = Folder::new("stale");
        let old = folder.0.join("old.xlsx");
        std::fs::write(&old, "another file").unwrap();
        let answer = old.clone();
        files::stand_in_save(move |_| Answer::Files(vec![answer.clone()]));
        // Jadawel keeps the last result of CUBEVALUE, and cannot calculate it again.
        let mut book = jadawel_core::edit::EditSession::new_blank(false)
            .workbook()
            .clone();
        let mut cell = |col, value, formula: Option<&str>| {
            let cell = Cell {
                value: CellValue::Number(value),
                formula: formula.map(Into::into),
                ..Default::default()
            };
            book.sheets[0].set_cell(0, col, cell);
        };
        cell(0, 5., None);
        cell(1, 120., Some("CUBEVALUE(\"Sales\",A1)"));
        let source = folder.0.join("source.xlsx");
        std::fs::write(&source, jadawel_core::write_xlsx(&book).unwrap()).unwrap();
        let (win, _) = folder.window(Some(&source));
        assert!(!win.get_recalc_incomplete());
        win.set_draft("6".into());
        win.invoke_save_as();
        assert!(win.get_recalc_incomplete());
        assert_eq!(win.get_dialog(), "save");
        assert_eq!(win.get_parameter(), win.get_replace_path());
        assert_eq!(std::fs::read(&old).unwrap(), b"another file");

        // Cancel takes the permission back.
        win.invoke_close_dialogs();
        assert!(win.get_replace_path().is_empty());

        win.invoke_save_as();
        win.invoke_confirm();
        assert_eq!(std::fs::read(&old).unwrap(), b"another file");
        // Another program saves while the question waits.
        std::fs::write(&old, "newer").unwrap();
        win.invoke_confirm();
        assert_eq!(std::fs::read(&old).unwrap(), b"newer");
        assert_eq!(win.get_dialog(), "save");
        assert_eq!(win.get_message(), over::changed(false));

        // Saving again replaces it. What is told then stays to be read.
        over::tests::KEPT.set(true);
        win.invoke_confirm();
        assert_eq!(std::fs::read(&old).unwrap(), b"newer");
        win.invoke_confirm();
        assert!(win.get_dialog().is_empty(), "{}", win.get_message());
        assert!(win.get_message().contains("beside it"));
        assert!(jadawel_core::parse_file(&old, &Default::default()).is_ok());
    }

    /// The mark is known from when the workbook was opened.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_copy_of_a_downloaded_workbook_that_is_gone_is_marked() {
        use crate::download_mark::tests::{marked, put};
        let folder = Folder::new("marked");
        for downloaded in [true, false] {
            let source = folder.file("source.csv");
            let copy = folder.0.join(format!("copy-{downloaded}.xlsx"));
            if downloaded {
                put(&source);
            }
            let (win, _) = folder.window(Some(&source));
            std::fs::remove_file(&source).unwrap();
            let chosen = copy.clone();
            files::stand_in_save(move |_| Answer::Files(vec![chosen.clone()]));
            win.invoke_save_as();
            assert!(copy.exists(), "{}", win.get_message());
            assert_eq!(marked(&copy), downloaded);
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn the_other_version_of_a_downloaded_workbook_is_marked() {
        use crate::download_mark::tests::{marked, put};
        let blank = jadawel_core::edit::EditSession::new_blank(false);
        let bytes = jadawel_core::write_xlsx(blank.workbook()).unwrap();
        // Only one for both cases: a thread is set up for windows once.
        let folder = Folder::new("cut");
        for downloaded in [true, false] {
            let own = folder.0.join(downloaded.to_string());
            std::fs::create_dir(&own).unwrap();
            let path = own.join("report.xlsx");
            maktab_kit::store::simulate_interrupted(&path, &bytes, b"other").unwrap();
            if downloaded {
                put(&path);
            }
            let (_win, _) = folder.window(Some(&path));
            // The open file, and the other version under its new name.
            let files = std::fs::read_dir(&own).unwrap();
            let marks: Vec<_> = files
                .map(|file| file.unwrap().path())
                .filter(|file| file.extension().is_some_and(|e| e == "xlsx"))
                .map(|file| marked(&file))
                .collect();
            assert_eq!(marks, [downloaded; 2]);
        }
    }

    /// Where the version of another program is has to be read first.
    #[test]
    fn the_window_stays_open_once_when_another_version_was_kept() {
        let folder = Folder::new("kept");
        let old = folder.0.join("old.xlsx");
        std::fs::write(&old, "another file").unwrap();
        files::stand_in_save(move |_| Answer::Files(vec![old.clone()]));
        let (win, _) = folder.window(None);
        win.set_draft("typed".into());
        over::tests::KEPT.set(true);
        close(&win);
        press(&win, Key::Return);
        assert!(win.window().is_visible() && !win.get_closing());
        assert!(!win.get_dirty() && win.get_dialog().is_empty());
        assert!(win.get_message().contains("beside it"));
        win.window().dispatch_event(WindowEvent::CloseRequested);
        assert!(!win.window().is_visible());
    }

    #[test]
    fn without_a_system_window_the_path_is_typed() {
        let folder = Folder::new("path");
        let file = folder.file("a.csv");
        files::stand_in(|_| Answer::Unavailable);
        let (win, opened) = folder.window(Some(&file));
        win.invoke_open_files();
        assert_eq!(win.get_dialog(), "open");
        let start = win.get_parameter();
        assert_eq!(Path::new(start.as_str()), folder.0);

        win.set_parameter(folder.0.join("no.csv").to_string_lossy().as_ref().into());
        win.invoke_confirm();
        assert_eq!(win.get_message(), "There is no file with this path.");
        assert_eq!(win.get_dialog(), "open");
        assert!(opened.borrow().is_empty());

        let other = folder.file("b.csv");
        win.set_parameter(other.to_string_lossy().as_ref().into());
        win.invoke_confirm();
        assert_eq!(*opened.borrow(), ["b.csv"]);
        assert!(win.get_dialog().is_empty() && win.get_message().is_empty());

        // A typed path replaces nothing, and Save As preserves the open CSV extension.
        files::stand_in_save(|_| Answer::Unavailable);
        win.invoke_save_as();
        assert_eq!(win.get_dialog(), "save");
        assert!(win.get_parameter().ends_with(".csv"));
        let taken = folder.0.join("taken.xlsx");
        std::fs::write(&taken, "another file").unwrap();
        win.set_parameter(taken.to_string_lossy().as_ref().into());
        win.invoke_confirm();
        assert_eq!(win.get_dialog(), "save");
        assert!(!win.get_message().is_empty());
        assert_eq!(std::fs::read(&taken).unwrap(), b"another file");
    }
}

//! Window-owned editor state. Only the journal owns a workbook. Grid layout and
//! the on-screen raster are derived from its current revision.
mod accessibility;
mod areas;
mod audit;
mod auto_sum;
mod bench;
mod brush;
mod cell_thread;
mod charts;
mod cleanup;
#[cfg(feature = "cloud")]
mod cloud;
mod custom_sort;
mod custom_views;
mod cut_numbers;
mod entry_rules;
mod filter;
mod format;
mod formula_help;
mod go_to;
mod missing;
mod names;
mod old_results;
pub(crate) mod over;
mod page;
mod pictures;
mod pivot_studio;
mod point;
mod point_sheets;
mod queries;
mod query_studio;
mod scripts;
use jadawel_core::edit::automation::SheetAction;
mod replace;
mod rules;
mod series;
mod shapes;
mod sheets;
mod size;
mod sparklines;
mod spelling;
mod table;
mod unsaved_copy;
mod views;
mod what_if;

use areas::Go;
#[cfg(feature = "cloud")]
pub use cloud::{
    bind_shared_workbook, ApprovedCheckpoint, AxisOrder, RemoteUpdate, SharedDocument,
    SharedEditor, SharedError, SharedState,
};
pub use unsaved_copy::{keep_last_copy, keep_unsaved_work_in};

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use jadawel_core::model::{
    format_cell_ref, Color, FindMatcher, HorizontalAlign, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use jadawel_core::{
    write_excel, write_fods, write_markdown, write_ods, write_ots, AcceptedLosses, CellStyle,
    CellValue, Clip, CsvExportOptions, EditSession, ExcelKind, FillDirection, GridLayout,
    JadawelError, MarkdownExportOptions, PasteMode, Result, SelectionRange, Sheet, SourceFormat,
    StylePatch, Viewport,
};
use jadawel_render::{RenderTheme, Renderer};
use slint::{
    CloseRequestResponse, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer,
    SharedString, VecModel,
};

use crate::download_mark::Mark;
use crate::reopen::View;
use crate::update::{DriverFactory, UpdateHandle, UpdateInjection};
use crate::{
    ClipboardProvider, EditAction as Action, JadawelEditor as Window, SystemClipboard,
    MAX_FIND_MATCHES,
};
use maktab_kit::update::UpdateConfig;

// Accents.jadawel in the shared kit.
const SELECTION: Color = Color::rgb(16, 185, 129);
/// Cells one batch of Find examines, and how long the window waits for a turn of it.
const FIND_BATCH_CELLS: usize = 2_000;
const FIND_TURN: Duration = Duration::from_millis(6);
/// Most cells and bytes one copy puts on the clipboard.
const COPY_CELLS: usize = 250_000;
const COPY_BYTES: usize = 16 * 1024 * 1024;
/// Most cells that are also copied as a table with formats, for other apps.
const COPY_TABLE_CELLS: u64 = 50_000;
const FAMILIES: [&str; 13] = [
    "Alexandria",
    "Noto Naskh Arabic",
    "Carlito",
    "Caladea",
    "Liberation Sans",
    "Liberation Mono",
    "Calibri",
    "Cambria",
    "Arial",
    "Times New Roman",
    "Courier New",
    "Tahoma",
    "Simplified Arabic",
];
// The names are in `ui/cell-format.slint`.
const FORMATS: [&str; 12] = [
    "General",
    "#,##0.00",
    "#,##0.00 \"SAR\"",
    "\"$\"#,##0.00",
    "0%",
    "[$-1170000]yyyy-mm-dd",
    "yyyy-mm-dd",
    "[$-1170401]d mmmm yyyy",
    "d mmmm yyyy",
    "h:mm AM/PM",
    "0.00E+00",
    "@",
];
const ALIGN: [HorizontalAlign; 4] = [
    HorizontalAlign::General,
    HorizontalAlign::Left,
    HorizontalAlign::Center,
    HorizontalAlign::Right,
];

fn assign_pivot(command: &str, n: i32, zone: i32) -> String {
    let mut axes: [Vec<String>; 4] = Default::default();
    let mut extra = vec![];
    let field = n.to_string();
    let mut item = field.clone();
    for word in command.split_whitespace() {
        let Some((key, items)) = word.split_once('=') else {
            continue;
        };
        let index = match key {
            "rows" => 0,
            "columns" => 1,
            "values" => 2,
            "filter" => 3,
            _ => {
                extra.push(word.to_owned());
                continue;
            }
        };
        for part in items.split(if index == 3 { '\0' } else { ',' }) {
            if part.split(':').next() == Some(field.as_str()) {
                if index as i32 == zone {
                    item = part.to_owned();
                }
            } else if !part.is_empty() && part != "-" {
                axes[index].push(part.to_owned());
            }
        }
    }
    if zone == 3 && !item.contains(':') {
        item.push(':');
    }
    if let Some(axis) = axes.get_mut(zone as usize) {
        axis.push(item);
    }
    if axes[0].is_empty() {
        axes[0].push("-".into());
    }
    let mut words = vec![format!("rows={}", axes[0].join(","))];
    if !axes[1].is_empty() {
        words.push(format!("columns={}", axes[1].join(",")));
    }
    words.push(format!("values={}", axes[2].join(",")));
    words.extend(axes[3].iter().map(|v| format!("filter={v}")));
    words.extend(extra);
    if command.starts_with("edit ") {
        words.insert(0, "edit".into());
    }
    words.join(" ")
}

/// Bind a session without the bytes it came from: Save asks for a new path.
/// Use [`bind_opened`] to save in place.
pub fn bind_editor(win: &Window, session: EditSession, source: Option<PathBuf>) -> Result<()> {
    bind_editor_with_clipboard(win, session, source, Arc::new(SystemClipboard))
}

/// Like [`bind_editor`], copying to `clipboard` instead of the system's.
pub fn bind_editor_with_clipboard(
    win: &Window,
    session: EditSession,
    source: Option<PathBuf>,
    clipboard: Arc<dyn ClipboardProvider>,
) -> Result<()> {
    bind_editor_with_desktop(win, session, source, clipboard, Default::default())
}

/// Like [`bind_editor_with_clipboard`], with these printers and this file picker.
pub fn bind_editor_with_desktop(
    win: &Window,
    session: EditSession,
    source: Option<PathBuf>,
    clipboard: Arc<dyn ClipboardProvider>,
    desktop: crate::print::Desktop,
) -> Result<()> {
    let document = crate::store::Document::default();
    let _ = bind_editor_inner(
        win,
        session,
        source,
        (document, None),
        None,
        clipboard,
        desktop,
    )?;
    Ok(())
}

/// A file with the exact bytes the parser saw, even if the file changes while
/// a large workbook is opening. Saving compares the file on disk with them.
pub struct OpenedFile {
    pub(crate) path: PathBuf,
    pub(crate) session: EditSession,
    pub(crate) document: (crate::store::Document, Option<crate::password::Password>),
}

impl OpenedFile {
    pub fn read(path: &Path) -> Result<Self> {
        Self::read_with_csv(path, false, None, false)?.ok_or(JadawelError::UnsupportedFormat)
    }

    pub(crate) fn read_with_csv(
        path: &Path,
        decimal_comma: bool,
        prompt: Option<bool>,
        import_text: bool,
    ) -> Result<Option<Self>> {
        use std::io::Read;
        crate::store::restore_missing(path);
        let limits = jadawel_core::SecurityLimits::desktop();
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(limits.max_package_bytes() + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limits.max_package_bytes() {
            return Err(JadawelError::SecurityLimit(format!(
                "file is larger than {} bytes",
                limits.max_package_bytes()
            )));
        }
        let name = path.file_name().and_then(|n| n.to_str());
        let unlocked = if crate::password::needs_password(&bytes) {
            let rtl = prompt.ok_or(JadawelError::UnsupportedFormat)?;
            let Some(pair) = crate::password::prompt(&bytes, rtl)? else {
                return Ok(None);
            };
            Some(pair)
        } else {
            None
        };
        if import_text
            && crate::reopen::is_text(path)
            && unlocked.is_none()
            && !matches!(bytes.as_slice(), [b'P', b'K', 3 | 5, _, ..])
            && !bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1])
        {
            if bytes.len() as u64 > limits.max_input_bytes {
                return Err(JadawelError::SecurityLimit(
                    "Text import exceeds byte limit".into(),
                ));
            }
            let data = std::rc::Rc::new(bytes);
            let Some(options) = crate::text_import::prompt(
                data.clone(),
                prompt.unwrap_or_default(),
                decimal_comma,
            )?
            else {
                return Ok(None);
            };
            let book = jadawel_core::parser::csv::parse_options(
                &data,
                name.unwrap_or("Sheet1"),
                jadawel_core::SourceFormat::Csv,
                &limits,
                &options,
            )?;
            return Ok(Some(Self {
                session: EditSession::from_workbook(book),
                document: (
                    crate::store::Document::from_input(path, std::rc::Rc::unwrap_or_clone(data)),
                    None,
                ),
                path: path.to_owned(),
            }));
        }
        let input = unlocked
            .as_ref()
            .map_or(bytes.as_slice(), |(_, plain)| plain.as_slice());
        Ok(Some(Self {
            session: EditSession::from_workbook(jadawel_core::parser::parse_bytes_with_csv_region(
                input,
                name,
                &limits,
                decimal_comma.then(crate::region::region),
            )?),
            document: (
                crate::store::Document::from_input(path, bytes),
                unlocked.map(|(password, _)| password),
            ),
            path: path.to_owned(),
        }))
    }

    pub fn session(&self) -> &EditSession {
        &self.session
    }
}

/// Edit an opened file, with Ctrl+S saving it in place.
pub fn bind_opened(win: &Window, file: OpenedFile) -> Result<()> {
    let clipboard = Arc::new(SystemClipboard);
    let path = Some(file.path);
    let _ = bind_editor_inner(
        win,
        file.session,
        path,
        file.document,
        None,
        clipboard,
        Default::default(),
    )?;
    Ok(())
}

pub fn open_editor_file(win: &Window, path: PathBuf) -> Result<()> {
    bind_opened(win, OpenedFile::read(&path)?)?;
    Ok(())
}

/// Connect a standalone editor to its journal using an injected [`DriverFactory`]
/// and exit hook in the single production lifecycle (so window close, discard,
/// save-path guards, and update handoff all share one updater instance).
pub fn bind_editor_with_update_backend(
    win: &Window,
    session: EditSession,
    source: Option<PathBuf>,
    config: UpdateConfig,
    installed: bool,
    backend: DriverFactory,
    on_exit: Arc<dyn Fn(&Window) + Send + Sync + 'static>,
) -> Result<Rc<UpdateHandle>> {
    let document = crate::store::Document::default();
    let handle = bind_editor_inner(
        win,
        session,
        source,
        (document, None),
        Some(UpdateInjection {
            config,
            installed,
            backend,
            on_exit,
        }),
        Arc::new(SystemClipboard),
        Default::default(),
    )?;
    Ok(handle.expect("injected updater always returns a handle"))
}

pub(crate) fn bind_editor_inner(
    win: &Window,
    session: EditSession,
    source: Option<PathBuf>,
    (document, password): (crate::store::Document, Option<crate::password::Password>),
    injected: Option<UpdateInjection>,
    clipboard: Arc<dyn ClipboardProvider>,
    desktop: crate::print::Desktop,
) -> Result<Option<Rc<UpdateHandle>>> {
    let place = (document, password);
    let (_, updater) =
        bind_editor_parts(win, session, source, place, injected, clipboard, desktop)?;
    Ok(updater)
}

/// An editor and what installs its updates.
type EditorParts = (Rc<RefCell<Editor>>, Option<Rc<UpdateHandle>>);

/// The same, and the editor itself for a host that goes on with it.
fn bind_editor_parts(
    win: &Window,
    session: EditSession,
    source: Option<PathBuf>,
    (document, password): (crate::store::Document, Option<crate::password::Password>),
    injected: Option<UpdateInjection>,
    clipboard: Arc<dyn ClipboardProvider>,
    desktop: crate::print::Desktop,
) -> Result<EditorParts> {
    crate::register_document_font();
    let all_hidden = !session.workbook().sheets.iter().any(Sheet::is_visible);
    let mut session = if all_hidden {
        nothing_to_show(session)
    } else {
        session
    };
    // Also a new workbook may become as large as one that is opened here.
    session.set_workbook_limits(&jadawel_core::SecurityLimits::desktop());
    set_up(&mut session);
    win.set_all_sheets_hidden(all_hidden);
    win.set_shared_book(false);
    win.set_app_version(env!("CARGO_PKG_VERSION").into());
    let (first, sheet) = session
        .workbook()
        .sheets
        .iter()
        .enumerate()
        .find(|(_, s)| s.is_visible())
        .ok_or_else(|| {
            invalid(if win.get_ui_rtl() {
                "لا توجد أوراق في المصنف."
            } else {
                "workbook has no sheets"
            })
        })?;
    let (updater, protected_install_dirs) = match injected {
        Some(inj) => {
            let dirs =
                crate::update::protected_install_dirs(&inj.config.install_dir, inj.installed);
            (Some(crate::update::attach_editor_with(win, inj)), dirs)
        }
        None => crate::update::attach_editor(win),
    };
    let mark = source.as_deref().map(Mark::of).unwrap_or_default();
    let recovered = document.take_recovery(win.get_ui_rtl());
    if let Some(found) = &recovered {
        mark.add_to(found.path());
    }
    let mut state = Editor {
        password,
        recovered,
        layout: GridLayout::for_editor(sheet),
        document,
        accepted: AcceptedLosses::default(),
        accepted_stale: false,
        accepted_ods: String::new(),
        saved_as_format: None,
        default_save_ods: crate::format_pref::current().is_ods(),
        old_page: 0,
        audit: audit::State::default(),
        shown_slicers: None,
        session,
        source,
        mark,
        protected_install_dirs,
        sheet: first,
        views: views::State::default(),
        viewport: Viewport::default(),
        renderer: pictures::renderer(win),
        recorder: Default::default(),
        picture_readings: Default::default(),
        told_picture: None,
        selected_shape: None,
        category_hints: Vec::new(),
        cut_numbers: Vec::new(),
        filter: filter::State::default(),
        clipboard,
        search: None,
        find_timer: slint::Timer::default(),
        this: Weak::new(),
        copied: None,
        sort_levels: Vec::new(),
        notice: None,
        info: None,
        told: None,
        used: None,
        held: None,
        group: Vec::new(),
        places: BTreeMap::new(),
        rules: rules::Pane::default(),
        entries: entry_rules::State::default(),
        pick: None,
        home: None,
        brush: None,
        names: None,
        recent_places: Vec::new(),
        areas: areas::Areas::default(),
        copies: unsaved_copy::Copies::default(),
        help: formula_help::State::default(),
        adds_up: false,
        charts: charts::State::default(),
        #[cfg(feature = "cloud")]
        cloud: None,
    };
    state.apply_opening_view();
    state.normalize_selection();
    win.set_families(ModelRc::from(Rc::new(VecModel::from(
        FAMILIES
            .iter()
            .map(|name| SharedString::from(*name))
            .collect::<Vec<_>>(),
    ))));
    maktab_kit::install_unsaved! { ui: win, types: crate }
    crate::chrome::bind_chrome(win);
    win.set_default_save_ods(state.default_save_ods);
    state.describe_file(win);
    state.sync(win);
    // Also if the dialog was open for the workbook from before.
    state.sync_calculation(win);
    if state.session.workbook().omitted_names {
        win.set_message(
            if win.get_ui_rtl() {
                "تجاهلنا بعض الأسماء لأن أرقام أوراقها غير صحيحة."
            } else {
                "Some defined names were skipped because their sheet numbers are invalid."
            }
            .into(),
        );
    }
    let offer = (state.recovered.as_ref()).map(|found| found.message(win.get_ui_rtl()));
    let editor = Rc::new(RefCell::new(state));
    editor.borrow_mut().this = Rc::downgrade(&editor);
    let model = editor.clone();
    let window = win.as_weak();
    win.on_protect(move |value| {
        let mut editor = model.borrow_mut();
        editor.stop_recovery();
        editor.password = Some(crate::password::Password::new(value.as_str()));
        if let Some(w) = window.upgrade() {
            if ExcelKind::of(Path::new(w.get_save_path().as_str())).is_none() {
                w.set_save_path(editor.suggested_path("edited").into());
            }
            if editor
                .source
                .as_deref()
                .is_some_and(|p| ExcelKind::of(p).is_none())
            {
                w.set_can_replace(false);
            }
        }
    });
    let model = editor.clone();
    let window = win.as_weak();
    win.on_default_save_format_changed(move |ods| {
        let fmt = if ods {
            crate::format_pref::DefaultSaveFormat::Ods
        } else {
            crate::format_pref::DefaultSaveFormat::Xlsx
        };
        crate::format_pref::set(fmt);
        let mut editor = model.borrow_mut();
        editor.default_save_ods = ods;
        if let Some(w) = window.upgrade() {
            w.set_default_save_ods(ods);
            w.set_save_path(editor.suggested_path("edited").into());
            w.set_export_path(editor.suggested_path("export").into());
            let rtl = w.get_ui_rtl();
            let note = match (ods, rtl) {
                (true, false) => "Default save format set to OpenDocument (.ods).",
                (true, true) => "صيغة الحفظ الافتراضية الآن هي OpenDocument (.ods).",
                (false, false) => "Default save format set to Excel (.xlsx).",
                (false, true) => "صيغة الحفظ الافتراضية الآن هي Excel (.xlsx).",
            };
            w.set_info(note.into());
        }
    });
    let model = editor.clone();
    let weak = win.as_weak();
    let rights = Rc::new(VecModel::<bool>::default());
    win.set_rights(ModelRc::from(rights.clone()));
    let defaults = rights.clone();
    win.on_reset_rights(move || {
        use jadawel_core::edit::SheetPermission::{self, SelectLockedCells, SelectUnlockedCells};
        defaults.set_vec(
            SheetPermission::ALL
                .into_iter()
                .map(|p| matches!(p, SelectLockedCells | SelectUnlockedCells))
                .collect::<Vec<_>>(),
        );
    });
    win.on_toggle_right(move |index| {
        let index = index as usize;
        if let Some(value) = rights.row_data(index) {
            rights.set_row_data(index, !value);
        }
    });
    win.on_change_protection(move |id, phrase| {
        use jadawel_core::edit::SheetPermission;
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let sheet = e.sheet;
        let ar = w.get_ui_rtl();
        let (result, en, arabic) = match id {
            210 if e.current().protected => (
                e.session.unprotect_sheet(sheet, &phrase),
                "Sheet unprotected",
                "أُلغيت حماية الورقة",
            ),
            210 => {
                let allowed: Vec<_> = SheetPermission::ALL
                    .into_iter()
                    .zip(w.get_rights().iter())
                    .filter_map(|(action, yes)| yes.then_some(action))
                    .collect();
                (
                    e.session.protect_sheet(sheet, &allowed, &phrase),
                    "Sheet protected",
                    "تمت حماية الورقة",
                )
            }
            211 if e.session.structure_protected() => (
                e.session.unprotect_structure(&phrase),
                "Workbook structure unprotected",
                "أُلغيت حماية بنية المصنف",
            ),
            211 => (
                e.session.protect_structure(&phrase),
                "Workbook structure protected",
                "تمت حماية بنية المصنف",
            ),
            212..=215 => {
                let areas = e.picked_areas();
                let patch = StylePatch {
                    unlocked: (id <= 213).then_some(id == 213),
                    hidden_formula: (id >= 214).then_some(id == 214),
                    ..Default::default()
                };
                let result = e.session.for_each(&areas, |session, area| {
                    let (r1, c1, r2, c2) = corners(area);
                    session.set_range_style(sheet, r1, c1, r2, c2, &patch)
                });
                let (en, arabic) = match id {
                    212 => ("Cells locked", "تم قفل الخلايا"),
                    213 => ("Cells unlocked", "تم إلغاء قفل الخلايا"),
                    214 => (
                        "Formulas will be hidden when protected",
                        "ستُخفى الصيغ عند حماية الورقة",
                    ),
                    _ => ("Formulas visible", "الصيغ ظاهرة"),
                };
                (result, en, arabic)
            }
            _ => return false,
        };
        if result.is_ok() {
            e.info = Some(if ar { arabic } else { en }.into());
        }
        e.finish(&w, result)
    });
    format::bind(win, &editor);
    views::bind(win, &editor);
    size::bind(win, &editor);
    brush::bind(win, &editor);
    areas::bind(win, &editor);
    go_to::bind(win, &editor);
    names::bind(win, &editor);
    shapes::bind(win, &editor);
    pictures::bind(win, &editor);
    queries::bind(win, &editor);
    scripts::bind(win, &editor);
    let model = editor.clone();
    win.on_linked_files(move |rtl| {
        let files = model.borrow().session.workbook().linked_files();
        if files.is_empty() {
            return (if rtl {
                "لا توجد مصنفات مرتبطة."
            } else {
                "No linked workbooks."
            })
            .into();
        }
        files
            .iter()
            .enumerate()
            .map(|(i, name)| format!("\u{2066}[{}] \u{2068}{name}\u{2069}\u{2069}", i + 1))
            .collect::<Vec<_>>()
            .join("\n")
            .into()
    });
    let model = editor.clone();
    let weak = win.as_weak();
    win.on_cell_details(move |kind, operation| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let (r, c) = e.active();
        let index = e.sheet;
        let note = kind == "cell-note";
        if operation == "load" {
            let book = e.session.workbook();
            let link = book.sheets[index]
                .get_cell(r, c)
                .and_then(|v| v.hyperlink.as_ref());
            let value = if note {
                book.comment_body(index, r, c)
            } else {
                link.map(|l| l.target.to_string())
            };
            w.set_detail_exists(value.is_some());
            w.set_detail_text(value.unwrap_or_default().into());
            w.set_detail_label(
                link.and_then(|l| l.display.as_deref())
                    .unwrap_or_default()
                    .into(),
            );
            return true;
        }
        let value = w.get_detail_text();
        let text = value.trim();
        let remove = operation == "remove";
        let result = if operation == "open" {
            if jadawel_core::Workbook::safe_external_link(text) {
                return true;
            }
            e.go_to(text.trim_start_matches('#'))
        } else if w.get_read_only() {
            return false;
        } else if note {
            if !remove && text.is_empty() {
                return false;
            }
            e.session
                .set_comment(index, r, c, (!remove).then_some(value.as_str()))
        } else {
            e.session.set_hyperlink(
                index,
                r,
                c,
                (!remove).then_some(text),
                &w.get_detail_label(),
            )
        };
        if result.is_err() && !note {
            e.told = Some(
                if w.get_ui_rtl() {
                    "تحقق من العنوان أو مرجع الخلية وإذن التعديل."
                } else {
                    "Check the address, cell reference and editing permissions."
                }
                .to_owned(),
            );
        }
        e.finish(&w, result)
    });
    win.on_external_cell_link(|value| jadawel_core::Workbook::safe_external_link(value.trim()));
    let model = editor.clone();
    let weak = win.as_weak();
    win.on_update_link(move |typed| {
        use std::io::Read;
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let mut refresh = || -> Result<()> {
            e.tell_held()?;
            let bad = || invalid("Cannot update workbook link");
            let (number, path) = typed
                .trim()
                .split_once(char::is_whitespace)
                .ok_or_else(bad)?;
            let index = number
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .ok_or_else(bad)?;
            let path = Path::new(path.trim());
            if index >= e.session.workbook().linked_files().len()
                || !path.is_absolute()
                || !path.is_file()
            {
                return Err(bad());
            }
            let limits = jadawel_core::SecurityLimits::desktop();
            let mut bytes = Vec::new();
            std::fs::File::open(path)?
                .take(limits.max_package_bytes() + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > limits.max_package_bytes() {
                return Err(bad());
            }
            let source = EditSession::open(&bytes, Some("source.xlsx"), &limits)?;
            e.session.update_link(index, source.workbook())
        };
        let result = refresh();
        if result.is_err() && e.tell_held().is_ok() {
            e.told = Some(
                if w.get_ui_rtl() {
                    "تعذر التحديث. تحقق من الرقم والمسار وأسماء الأوراق والخلايا المحفوظة."
                } else {
                    "Could not update. Check the number, path, sheet names and cached cells."
                }
                .to_owned(),
            );
        }
        e.finish(&w, result)
    });
    let model = editor.clone();
    let weak = win.as_weak();
    win.on_prepare_pivot(move || {
        let Some(w) = weak.upgrade() else { return };
        let e = model.borrow();
        let (r, c) = e.active();
        let (source, a, layout) = e.session.pivot_layout(e.sheet, r, c).map_or_else(
            || (e.sheet, e.pivot_source(), "rows=1 values=2:sum".to_owned()),
            |(source, area, spec)| (source, area, format!("edit {spec}")),
        );
        w.set_pivot_initial(layout.into());
        let sheet = &e.session.workbook().sheets[source];
        let names = (a.start_col..=a.end_col)
            .map(|c| {
                let name = sheet
                    .get_cell(a.start_row, c)
                    .map(|cell| cell.value.to_plain_string())
                    .unwrap_or_default();
                SharedString::from(format!("{} {name}", c - a.start_col + 1))
            })
            .collect::<Vec<_>>();
        w.set_pivot_fields(ModelRc::from(Rc::new(VecModel::from(names))));
    });
    win.on_assign_pivot(|command, n, zone| assign_pivot(command.as_str(), n, zone).into());
    let model = editor.clone();
    let weak = win.as_weak();
    win.on_pivot(move |command| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let sheet = e.sheet;
        let rtl = w.get_ui_rtl();
        let details = command.as_str() == "details";
        let result = if details {
            let (row, col) = e.active();
            e.session.pivot_details(sheet, row, col)
        } else {
            let area = e.pivot_source();
            e.session.create_pivot(sheet, area, command.as_str(), rtl)
        };
        if result
            .as_ref()
            .is_err_and(|err| err.to_string().contains("Pivot destination contains data"))
        {
            e.told = Some(
                if rtl {
                    "تحتوي وجهة الجدول المحوري على بيانات. اختر مساحة فارغة."
                } else {
                    "Pivot destination contains data. Choose an empty area."
                }
                .into(),
            );
        } else if result.is_err() {
            let message = match (details, rtl) {
                (true, true) => "حدّد خلية قيمة في جدول محوري أنشأه جداول.",
                (true, false) => "Select a value in a pivot created by Jadawel.",
                (false, true) => "تحقق من العناوين والبيانات وأرقام الحقول والتجميع.",
                (false, false) => "Check headings, data, field numbers and grouping.",
            };
            e.told = Some(message.into());
        }
        let result = result.map(|index| e.open_sheet(index));
        e.finish(&w, result)
    });
    sheets::bind(win, &editor);
    replace::bind(win, &editor);
    spelling::bind(win, &editor);
    table::bind(win, &editor);
    what_if::bind(win, &editor);
    page::bind(win, &editor);
    cleanup::bind(win);
    filter::bind(win, &editor);
    rules::bind(win, &editor);
    entry_rules::bind(win, &editor);
    old_results::bind(win, &editor);
    audit::bind(win, &editor);
    accessibility::bind(win, &editor);
    point::bind(win, &editor);
    point_sheets::bind(win, &editor);
    formula_help::bind(win, &editor);
    auto_sum::bind(win, &editor);
    charts::bind(win, &editor);
    pivot_studio::bind(win, &editor);
    cell_thread::bind(win, &editor);
    custom_views::bind(win, &editor);
    query_studio::bind(win, &editor);
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_prepare_sparkline(move || {
        if let Some(w) = weak.upgrade() {
            model.borrow().sync_sparkline(&w);
        }
    });

    let weak = win.as_weak();
    let model = editor.clone();
    win.on_save_current(move |confirmed| {
        let Some(w) = weak.upgrade() else { return };
        let mut e = model.borrow_mut();
        let result = e.commit_here(&w).and_then(|_| e.overwrite(&w, confirmed));
        e.finish(&w, result);
        e.after_entry(&w, entry_rules::After::Save);
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_answer_recovered(move |open| {
        let Some(w) = weak.upgrade() else { return };
        let Some(found) = model.borrow_mut().recovered.take() else {
            return;
        };
        let done = if open {
            open_beside(&w, found.path())
        } else {
            found.discard()
        };
        if !done {
            w.set_message(crate::save_text::recovered_failed(open, w.get_ui_rtl()).into());
        }
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_jump(move |kind, extend| {
        let Some(w) = weak.upgrade() else {
            return false;
        };
        if w.get_update_installing() {
            return false;
        }
        let mut e = model.borrow_mut();
        let result = e
            .commit(&w)
            .map(|()| e.choose(extend, Go::Move, |e| e.jump(kind.as_str(), extend)));
        let done = e.finish(&w, result);
        e.after_entry(&w, entry_rules::After::Jump(kind.into()));
        done
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_scroll_to(move |vertical, ratio| {
        if let Some(w) = weak.upgrade() {
            let mut e = model.borrow_mut();
            let ((width, height), (used_w, used_h)) = (e.grid_size(), e.used_size());
            let ratio = f64::from(ratio.clamp(0., 1.));
            if vertical {
                e.viewport.scroll_y = ratio * (used_h - height).max(0.);
            } else {
                e.viewport.scroll_x = ratio * (used_w - width).max(0.);
            }
            e.paint(&w);
        }
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_copy_selection(move || {
        if let Some(w) = weak.upgrade() {
            let mut e = model.borrow_mut();
            let result = e.commit_here(&w);
            if e.has_chart() {
                let result = result.and_then(|()| e.run_chart(&w, "copy"));
                e.finish(&w, result);
            } else if e.finish(&w, result) {
                if let Some(message) = e.copy(w.get_ui_rtl(), false) {
                    w.set_message(message.into());
                }
                e.sync_cut(&w);
            }
        }
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_print(move || {
        let Some(w) = weak.upgrade() else { return };
        // Opening it again would end the job that is running, and what waits
        // for an answer must not end up under it.
        let opening = w.global::<crate::RecentFiles>().get_opening();
        if !w.get_no_question() || w.get_closing() || !opening.is_empty() {
            return;
        }
        // The edge of a column that is being dragged stays where it was.
        w.global::<crate::CellSize>().invoke_cancel();
        let (paper, suggested) = {
            let mut e = model.borrow_mut();
            let result = e.commit(&w);
            if !e.finish(&w, result) {
                return;
            }
            e.paper()
        };
        crate::print::open(&w, paper, suggested, desktop, |w, outcome| {
            let told = crate::print::told(&outcome, w.get_ui_rtl());
            w.set_notice(told.unwrap_or_default().into());
            w.invoke_focus_grid();
        });
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_find_changed(move |query| {
        if let Some(w) = weak.upgrade() {
            model.borrow_mut().find(&w, &query);
        }
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_find_step(move |forward| {
        if let Some(w) = weak.upgrade() {
            if !w.get_update_installing() {
                model.borrow_mut().find_step(&w, forward);
            }
        }
    });

    let weak = win.as_weak();
    let model = editor.clone();
    win.on_calculate(move |kind| {
        use jadawel_core::calculation::{Calculation, Mode};
        let Some(w) = weak.upgrade() else {
            return false;
        };
        let mut e = model.borrow_mut();
        let sheet = e.sheet;
        let result = match kind.as_str() {
            // Before the numbers are read, because they are not why it is refused.
            #[cfg(feature = "cloud")]
            "settings" | "sheet" | "book" if e.cloud.is_some() => {
                Err(e.refuse_calculation(&w, kind.as_str()))
            }
            "settings" => {
                let Ok(count) = w.get_iteration_count().trim().parse::<u32>() else {
                    return false;
                };
                let Ok(delta) = w.get_iteration_delta().trim().parse::<f64>() else {
                    return false;
                };
                if count == 0 || !delta.is_finite() || delta < 0. {
                    return false;
                }
                e.session.set_calculation(Calculation {
                    mode: match w.get_calculation_mode() {
                        1 => Mode::AutoNoTable,
                        2 => Mode::Manual,
                        _ => Mode::Automatic,
                    },
                    iterate: w.get_iteration(),
                    count,
                    delta,
                    full_precision: !w.get_precision_shown(),
                })
            }
            "sheet" => e.session.calculate_sheet(sheet),
            "book" => e.session.recalculate_with_date(None).map(|_| ()),
            _ => return false,
        };
        let ok = e.finish(&w, result);
        if ok && w.get_calculation_note().is_empty() {
            w.set_notice(
                match (kind.as_str(), w.get_ui_rtl()) {
                    ("settings", true) => "تم تحديث خيارات الحساب",
                    ("settings", false) => "Calculation options updated",
                    ("sheet", true) => "تم حساب الورقة",
                    ("sheet", false) => "Sheet calculated",
                    (_, true) => "تم حساب المصنف",
                    (_, false) => "Workbook calculated",
                }
                .into(),
            );
        }
        ok
    });
    let weak = win.as_weak();
    let model = editor.clone();
    series::bind(win, &editor);
    win.on_action(move |action, arg| {
        let Some(w) = weak.upgrade() else {
            return false;
        };
        if w.get_update_installing() {
            tracing::warn!(
                ?action,
                "ignoring editor action while update installation is in progress"
            );
            return false;
        }
        // What is printed must be what is behind the print window.
        if w.global::<crate::PrintState>().get_open() {
            return false;
        }
        let mut e = model.borrow_mut();
        w.set_moving_cut(false);
        let result = e.execute(&w, action, arg);
        e.finish_range_action(&w, result)
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_answer_large_edit(move |accept| {
        let Some(w) = weak.upgrade() else {
            return;
        };
        let mut e = model.borrow_mut();
        match e.session.confirm_range_edit(accept) {
            Ok(true) => {
                if w.get_moving_cut() {
                    if let Some(copied) = &mut e.copied {
                        copied.cut = Cut::Done;
                    }
                }
                e.finish(&w, Ok(()));
            }
            Ok(false) => {}
            Err(err) => {
                e.finish(&w, Err(err));
            }
        }
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_navigate(move |dr, dc, extend| {
        let Some(w) = weak.upgrade() else {
            return false;
        };
        if w.get_update_installing() {
            tracing::debug!("ignoring editor navigation while update installation is in progress");
            return false;
        }
        let mut e = model.borrow_mut();
        let result = e
            .commit(&w)
            .map(|()| e.choose(extend, Go::Move, |e| e.step(dr, dc, extend)));
        let done = e.finish(&w, result);
        e.after_entry(&w, entry_rules::After::Step(dr, dc));
        done
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_pick(move |x, y, extend| {
        let Some(w) = weak.upgrade() else {
            return false;
        };
        if w.get_update_installing() {
            tracing::debug!("ignoring editor pick while update installation is in progress");
            return false;
        }
        let mut e = model.borrow_mut();
        let Some((row, col)) = e.layout.hit_test(x, y, &e.viewport) else {
            return false;
        };
        let current = e.selection();
        if extend
            && (row, col) == (current.focus_row, current.focus_col)
            && w.get_draft() == w.get_original()
            && !w.get_inline_edit()
        {
            return true;
        }
        let how = if w.get_adds_area() {
            Go::Add
        } else {
            Go::Click
        };
        let result = e.commit_here(&w).and_then(|()| {
            if !e.session.can_select(e.sheet, row, col) {
                return Err(invalid("This action is disabled on a protected sheet."));
            }
            e.choose(extend, how, |e| e.select(row, col, extend));
            if !extend && !w.get_adds_area() && !w.get_read_only() {
                if let Some(control) = e.current().control(e.session.workbook(), row, col, false) {
                    if control.is_list() {
                        return Ok(());
                    }
                    let below = e.layout.hit_test(
                        x,
                        y - e.current().row_height_px(row) * e.viewport.zoom / 2.,
                        &e.viewport,
                    ) == Some((row, col));
                    let reverse = control.spin && below;
                    e.execute(&w, Action::ActivateControl, if reverse { -1 } else { 1 })?;
                }
            }
            Ok(())
        });
        let done = e.finish(&w, result);
        e.after_entry(&w, entry_rules::After::Cell(row, col));
        done
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_redraw(move |dx, dy| {
        if let Some(w) = weak.upgrade() {
            let mut e = model.borrow_mut();
            let z = f64::from(e.viewport.zoom);
            e.viewport.scroll_x -= f64::from(dx) / z;
            e.viewport.scroll_y -= f64::from(dy) / z;
            e.paint(&w);
        }
    });
    let hover = editor.clone();
    let weak = win.as_weak();
    win.on_chart_tip(move |x, y| {
        let editor = hover.borrow();
        let old = || {
            let (row, col) = editor.layout.hit_test(x, y, &editor.viewport)?;
            let ar = weak.upgrade()?.get_ui_rtl();
            let notes = [
                editor
                    .session
                    .workbook()
                    .cell_comment(editor.sheet, row, col),
                editor.narrow_note(row, col, ar),
                editor
                    .external_call(row, col, ar)
                    .map(|(note, _)| note)
                    .or_else(|| editor.old_note(row, col, ar)),
            ];
            let notes: Vec<String> = notes.into_iter().flatten().collect();
            (!notes.is_empty()).then(|| SharedString::from(notes.join(" ")))
        };
        editor
            .category_hints
            .iter()
            .rev()
            .find(|hint| hint.contains(x, y))
            .map(|hint| SharedString::from(hint.text.as_str()))
            .or_else(old)
            .unwrap_or_default()
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_view_state(move || {
        weak.upgrade()
            .map(|w| model.borrow().view_state(&w).into())
            .unwrap_or_default()
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_restore_view(move |view| {
        if let (Some(w), Some(view)) = (weak.upgrade(), View::parse(&view)) {
            model.borrow_mut().restore_view(&w, &view);
        }
    });
    let weak = win.as_weak();
    let shared = editor.clone();
    let model = editor.clone();
    win.on_file_omissions(move |name, arabic| {
        let e = model.borrow();
        let path = Path::new(name.as_str());
        match SaveFormat::of(path) {
            Some(fmt @ (SaveFormat::Ods | SaveFormat::Ots | SaveFormat::Fods)) => {
                crate::loss_text::for_odf(e.session.workbook(), e.missing(), fmt.label(), arabic)
                    .into()
            }
            Some(fmt @ (SaveFormat::Csv | SaveFormat::Tsv | SaveFormat::Markdown)) => {
                crate::loss_text::for_flat_text(
                    e.session.workbook(),
                    e.missing(),
                    fmt.label(),
                    arabic,
                )
                .into()
            }
            Some(SaveFormat::Excel(kind)) => {
                crate::loss_text::for_copy(e.session.workbook(), kind, e.missing(), arabic).into()
            }
            None => crate::loss_text::for_copy(
                e.session.workbook(),
                ExcelKind::default(),
                e.missing(),
                arabic,
            )
            .into(),
        }
    });
    win.on_excel_kind(|name| {
        let path = Path::new(name.as_str());
        SaveFormat::of(path)
            .unwrap_or(SaveFormat::Excel(ExcelKind::default()))
            .label()
            .into()
    });
    win.on_change_extension(move |ext| {
        if let Some(w) = weak.upgrade() {
            let name = w.get_parameter();
            let path = Path::new(name.as_str()).with_extension(ext.as_str());
            w.set_parameter(path.to_string_lossy().as_ref().into());
        }
    });
    win.on_printable(|text| {
        !text.is_empty()
            && text
                .chars()
                .all(|c| !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(&c))
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_settle_open(move || weak.upgrade().is_none_or(|w| settle_open(&w, &model)));
    let weak = win.as_weak();
    let updater_close = updater.clone();
    let closing = shared.clone();
    let model = editor.clone();
    win.window().on_close_requested(move || {
        if let Some(w) = weak.upgrade() {
            if w.get_update_installing() {
                tracing::warn!(
                    "ignoring editor window close while update installation is in progress"
                );
                return CloseRequestResponse::KeepWindowShown;
            }
            // The question before an update is open already, and says how to go on.
            if w.get_update_asking() {
                return CloseRequestResponse::KeepWindowShown;
            }
            // A job on its way to the printer: the print window asks first.
            // So does the system's window that asks where to save the PDF.
            if crate::print_window::hold_close(&w) || crate::print::busy(&w) {
                return CloseRequestResponse::KeepWindowShown;
            }
            // What a dialog or a form has is asked about too, or stays with the reason.
            if !w.invoke_settle_open() {
                crate::chrome::raise(w.window());
                return CloseRequestResponse::KeepWindowShown;
            }
            // What was typed in the chart pane is a change like any other. One that does not
            // fit stays in its field: gone from there, nobody would be asked the next time.
            let is_stored = match model.try_borrow_mut() {
                Ok(mut e) => {
                    let is_stored = e.commit_last_chart(&w);
                    e.tell_refused(!is_stored);
                    is_stored
                }
                Err(_) => true,
            };
            if !is_stored {
                crate::chrome::raise(w.window());
                return CloseRequestResponse::KeepWindowShown;
            }
            if w.get_dirty() || w.get_draft() != w.get_original() {
                // The question must not end up under the print window.
                let print = w.global::<crate::PrintState>();
                if print.get_open() {
                    print.invoke_close();
                }
                w.set_save_warning(SharedString::new());
                w.invoke_open_dialog("discard".into(), "".into());
                return CloseRequestResponse::KeepWindowShown;
            }
        }
        closing.borrow_mut().close_copies();
        if let Some(updater) = &updater_close {
            updater.shutdown();
        }
        CloseRequestResponse::HideWindow
    });
    let weak = win.as_weak();
    let updater_discard = updater.clone();
    let discarded = shared.clone();
    win.on_discard(move || {
        if let Some(w) = weak.upgrade() {
            if w.get_update_installing() {
                tracing::warn!("ignoring discard while update installation is in progress");
                return;
            }
            discarded.borrow_mut().close_copies();
            if let Some(updater) = &updater_discard {
                updater.shutdown();
            }
            let _ = w.hide();
        }
    });
    if let Some(message) = offer {
        win.invoke_offer_recovered(message.into());
    }
    // Last: what an interrupted save left is asked about first.
    unsaved_copy::bind(win, &shared);
    Ok((shared, updater))
}

/// What every session of a window needs.
fn set_up(session: &mut EditSession) {
    session.set_text_measurer(Arc::new(jadawel_render::NososShaper::new()));
    session.set_region(crate::region::region());
}

/// Before the window closes: what is typed or chosen and waits for its button goes into the
/// workbook, as the button does, so that the question about unsaved changes counts it. `false`
/// when it cannot be used. It stays then, with the reason. What is only open does nothing.
fn settle_open(w: &Window, model: &Rc<RefCell<Editor>>) -> bool {
    // In the middle of a command nobody can answer.
    let Ok(brought) = model.try_borrow_mut().map(|mut e| e.take_brought()) else {
        return true;
    };
    // The question that is open already goes on saying what it counts.
    if !w.get_unsaved_open() {
        w.set_brought_in(brought);
    }
    let is_done = bring_in(w, model);
    model.borrow_mut().tell_refused(!is_done);
    is_done
}

fn bring_in(w: &Window, model: &Rc<RefCell<Editor>>) -> bool {
    // The question would drop a word that an input method has not finished.
    crate::composing::finish(w.window());
    if !w.invoke_settle_dialogs() {
        return false;
    }
    let is_changed = model.borrow_mut().brings_changed_rule(w);
    if is_changed {
        // Nothing can be changed under the print window.
        crate::print::dismiss(w);
        let form = w.global::<crate::RuleForm>();
        if !form.invoke_run("apply".into(), 0, "".into()) {
            return false;
        }
        w.set_brought_in(true);
    }
    let is_changed = model.borrow_mut().brings_changed_entry(w);
    if is_changed {
        crate::print::dismiss(w);
        let form = w.global::<crate::EntryForm>();
        if !form.invoke_run("apply".into(), 0, "".into()) {
            return false;
        }
        w.set_brought_in(true);
    }
    true
}

/// Whether the workbook takes changes: not during an update, and not behind the
/// print window, which shows it as it was.
fn can_change(w: &Window) -> bool {
    !w.get_restoring() && !w.get_update_installing() && !w.global::<crate::PrintState>().get_open()
}

/// A blank page that stands in for a workbook whose sheets are all hidden. It
/// counts as truncated, so it can be neither changed nor saved over anything.
fn nothing_to_show(session: EditSession) -> EditSession {
    let mut book = session.workbook().clone();
    let mut page = Sheet::new("Sheet1");
    page.truncated = true;
    book.sheets = vec![page];
    EditSession::from_workbook(book)
}

/// One search of the active sheet.
struct Search {
    query: String,
    options: jadawel_core::model::FindOptions,
    matcher: FindMatcher,
    /// The revision and the sheet the matches belong to.
    of: (u64, usize),
    cursor: Option<(u32, u32)>,
    current: usize,
    done: bool,
    capped: bool,
    /// The selection the search started from. A result that comes later goes
    /// to its cell only when this is still the selection.
    from: Option<SelectionRange>,
    /// The selection the last step ended on. When it is still selected, the
    /// next step goes on from the current match, also when that match is in a
    /// hidden row and a neighbour was selected for it.
    landed: Option<SelectionRange>,
}

fn corners(area: jadawel_core::model::MergedRange) -> (u32, u32, u32, u32) {
    (area.start_row, area.start_col, area.end_row, area.end_col)
}

// Walk populated cells only. A selection can span the entire worksheet.
/// For the status bar. Without numbers there is only the count.
#[derive(Default)]
struct Statistics {
    /// Of the filled cells.
    count: SharedString,
    sum: SharedString,
    average: SharedString,
    smallest: SharedString,
    largest: SharedString,
}

/// What the status bar says about the selected cells. Rows that a filter hides are left out.
fn statistics(
    book: &jadawel_core::Workbook,
    sheet: &Sheet,
    areas: &[jadawel_core::model::MergedRange],
) -> Statistics {
    if let [area] = areas {
        if (area.start_row, area.start_col) == (area.end_row, area.end_col) {
            return Default::default();
        }
    }
    let mut filled = 0_u32;
    let mut count = 0_u32;
    let mut sum = 0.;
    // With the number format of their cells.
    let mut smallest = (f64::INFINITY, None);
    let mut largest = (f64::NEG_INFINITY, None);
    let cells = areas.iter().enumerate().flat_map(|(at, area)| {
        let (top, left, bottom, right) = corners(*area);
        let cells = sheet.cells.scan_range((top, left)..=(bottom, right));
        // A cell in several areas counts once.
        let before = areas[..at].iter().filter(|other| {
            other.start_row <= bottom
                && other.end_row >= top
                && other.start_col <= right
                && other.end_col >= left
        });
        let before: Vec<_> = before.collect();
        cells.filter(move |(&(row, column), _)| {
            (left..=right).contains(&column)
                && !sheet.filtered_out(row)
                && !before.iter().any(|area| area.contains(row, column))
        })
    });
    for (_, cell) in cells {
        if !cell.value.is_empty() || cell.formula.is_some() {
            filled += 1;
        }
        if let CellValue::Number(value) = cell.value {
            let code = book.format_code_for(cell.style_id);
            if code.is_some_and(jadawel_core::numfmt::is_calendar_date) {
                continue;
            }
            sum += value;
            if value < smallest.0 {
                smallest = (value, code);
            }
            if value > largest.0 {
                largest = (value, code);
            }
            count += 1;
        }
    }
    let filled = if filled == 0 {
        SharedString::default()
    } else {
        slint::format!("{filled}")
    };
    if count == 0 || !sum.is_finite() {
        return Statistics {
            count: filled,
            ..Statistics::default()
        };
    }
    let show = |value: f64, code: &str| -> SharedString {
        let signs = crate::region::region().signs();
        let value = CellValue::Number(value);
        jadawel_core::numfmt::format_value_with(&value, Some(code), book.date_1904, signs)
            .text
            .into()
    };
    let display = |value: f64| match value.fract() == 0. {
        true => show(value, "#,##0"),
        // Two decimals would make a zero of it.
        false if value.abs() < 0.01 => show(value, "General"),
        false => show(value, "#,##0.00"),
    };
    // As its cell shows it, or with all its digits.
    let own = |(value, code): (f64, Option<&str>)| {
        let code = code.filter(|code| !code.eq_ignore_ascii_case("General") && *code != "@");
        let shown = code.map(|code| show(value, code));
        // Some formats hide the number.
        match shown.filter(|text| !text.trim().is_empty()) {
            Some(text) => text,
            None if value.fract() == 0. => show(value, "#,##0"),
            None => show(value, "General"),
        }
    };
    Statistics {
        count: filled,
        sum: display(sum),
        average: display(sum / f64::from(count)),
        smallest: own(smallest),
        largest: own(largest),
    }
}

/// A name for one copy that no other window uses.
fn copy_marker() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COPIES: AtomicU64 = AtomicU64::new(0);
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let copy = COPIES.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{:x}-{copy}", std::process::id(), time.as_nanos())
}

fn invalid(message: &str) -> JadawelError {
    JadawelError::MalformedContent(message.into())
}

/// What a cell shows, with the signs of the region.
fn shown_text(book: &jadawel_core::Workbook, sheet: usize, row: u32, col: u32) -> String {
    let cell = book.sheets[sheet].get_cell(row, col);
    cell.map_or_else(String::new, |cell| {
        book.format_cell_value(&cell.value, cell.style_id)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveFormat {
    Excel(ExcelKind),
    Ods,
    Ots,
    Fods,
    Csv,
    Tsv,
    Markdown,
}

impl SaveFormat {
    fn of(path: &Path) -> Option<Self> {
        if let Some(kind) = ExcelKind::of(path) {
            return Some(Self::Excel(kind));
        }
        let ext = path.extension().and_then(|e| e.to_str())?;
        if ext.eq_ignore_ascii_case("ods") {
            Some(Self::Ods)
        } else if ext.eq_ignore_ascii_case("ots") {
            Some(Self::Ots)
        } else if ext.eq_ignore_ascii_case("fods") {
            Some(Self::Fods)
        } else if ext.eq_ignore_ascii_case("csv") {
            Some(Self::Csv)
        } else if ext.eq_ignore_ascii_case("tsv") || ext.eq_ignore_ascii_case("tab") {
            Some(Self::Tsv)
        } else if ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown") {
            Some(Self::Markdown)
        } else {
            None
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Excel(kind) => kind.extension(),
            Self::Ods => "ods",
            Self::Ots => "ots",
            Self::Fods => "fods",
            Self::Csv => "csv",
            Self::Tsv => "tsv",
            Self::Markdown => "md",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Excel(ExcelKind::Xlsx) => "XLSX",
            Self::Excel(ExcelKind::Xlsm) => "XLSM",
            Self::Excel(ExcelKind::Xltx) => "XLTX",
            Self::Excel(ExcelKind::Xltm) => "XLTM",
            Self::Ods => "ODS",
            Self::Ots => "OTS",
            Self::Fods => "FODS",
            Self::Csv => "CSV",
            Self::Tsv => "TSV",
            Self::Markdown => "MD",
        }
    }

    fn is_excel(self) -> bool {
        matches!(self, Self::Excel(_))
    }

    fn is_odf(self) -> bool {
        matches!(self, Self::Ods | Self::Ots | Self::Fods)
    }

    fn is_flat(self) -> bool {
        matches!(self, Self::Csv | Self::Tsv | Self::Markdown)
    }

    fn hint_name(self) -> &'static str {
        match self {
            Self::Excel(ExcelKind::Xlsx) => "book.xlsx",
            Self::Excel(ExcelKind::Xlsm) => "book.xlsm",
            Self::Excel(ExcelKind::Xltx) => "book.xltx",
            Self::Excel(ExcelKind::Xltm) => "book.xltm",
            Self::Ods => "book.ods",
            Self::Ots => "book.ots",
            Self::Fods => "book.fods",
            Self::Csv => "book.csv",
            Self::Tsv => "book.tsv",
            Self::Markdown => "book.md",
        }
    }
}

fn is_odf(path: &Path) -> bool {
    SaveFormat::of(path).is_some_and(SaveFormat::is_odf)
}

const SAVE_FORMATS: &str =
    "Save requires .xlsx, .ods, .fods, .ots, .csv, .tsv, .md, .xlsm, .xltx or .xltm";
const EXPORT_FORMATS: &str = "Expected .xlsx, .ods, .fods, .ots, .csv, .tsv or .md";

/// When formulas could not stay formulas, in English and Arabic.
const FORMULAS_AS_RESULTS: (&str, &str) = (
    "Some formulas became their results, because they cannot work in their new place.",
    "حلّت النتائج محل بعض الصيغ، لأنها لا تعمل في مكانها الجديد.",
);

/// When a rule of conditional formatting could not go along with the cells.
const RULES_LEFT: (&str, &str) = (
    "Some conditional formatting rules could not be copied.",
    "تعذّر نسخ بعض قواعد التنسيق الشرطي.",
);
const RULES_KEPT: (&str, &str) = (
    "The cells kept the conditional formatting that they had, because it could not be changed here.",
    "بقي للخلايا تنسيقها الشرطي السابق، لأنه تعذّر تغييره هنا.",
);

/// The same for a rule of data validation.
const ENTRIES_LEFT: (&str, &str) = (
    "Some data validation rules could not be copied.",
    "تعذّر نسخ بعض قواعد التحقق من صحة البيانات.",
);

pub(crate) fn editor_error(err: &JadawelError, arabic: bool) -> String {
    use JadawelError::*;
    if let MalformedContent(reason) = err {
        match reason.as_str() {
            "Invalid series or seed values" => {
                return if arabic {
                    "تحقق من القيم الأولى والخطوة والحد ونطاق التعبئة."
                } else {
                    "Check the seed values, step, limit and fill range."
                }
                .into()
            }
            "Invalid separator" => {
                return if arabic {
                    "اختر حرفًا واحدًا غير علامة الاقتباس."
                } else {
                    "Choose one separator other than a double quote."
                }
                .into()
            }
            "Cannot encode as Windows-1256" => {
                return if arabic {
                    "توجد أحرف لا يدعمها Windows-1256. اختر UTF-8."
                } else {
                    "Some characters cannot be saved in Windows-1256. Choose UTF-8."
                }
                .into()
            }
            "protected ODS" => {
                return if arabic {
                    "لحفظ المصنف بكلمة مرور، اختر ملف Excel بدلاً من OpenDocument."
                } else {
                    "To save with a password, choose an Excel file instead of OpenDocument."
                }
                .into();
            }
            "protected export" => {
                return if arabic {
                    "لا يمكن حماية ملفات CSV أو TSV أو Markdown. اختر Excel."
                } else {
                    "CSV, TSV and Markdown cannot be protected. Choose Excel."
                }
                .into();
            }
            "encryption failed" => {
                return if arabic {
                    "تعذّر تشفير المصنف."
                } else {
                    "Could not encrypt the workbook."
                }
                .into();
            }
            _ => {}
        }
    }
    if let SecurityLimit(reason) = err {
        if reason == jadawel_core::edit::HELD_MESSAGE {
            return if arabic {
                "لا يمكن تعديل هذا المصنف المشترك الآن."
            } else {
                jadawel_core::edit::HELD_MESSAGE
            }
            .into();
        }
        if reason.starts_with("refusing to save inside installation directory") {
            return if arabic {
                "لا يمكن الحفظ داخل مجلد تثبيت التطبيق. اختر مجلدًا آخر (مثل المستندات)."
            } else {
                "Cannot save inside the application installation folder. Choose another folder (such as Documents)."
            }
            .into();
        }
        if reason.starts_with("refusing to overwrite protected input") {
            return if arabic {
                "هذا هو الملف المفتوح هنا. اختر اسمًا آخر."
            } else {
                "This file is open here. Choose another name."
            }
            .into();
        }
        if reason.starts_with("destination file already exists") {
            return if arabic {
                "الملف موجود بالفعل. اختر اسمًا جديدًا."
            } else {
                "This file already exists. Choose a new name."
            }
            .into();
        }
    }
    if matches!(err, MalformedContent(reason) if reason.contains("could not be kept whole")) {
        return if arabic {
            "تعذّر حفظ كل ما في هذا المصنف، لذلك لم يُحفظ شيء، ولم يتغيّر أي ملف."
        } else {
            "Jadawel could not keep everything in this workbook, so nothing was saved and no file was changed."
        }
        .into();
    }
    if matches!(err, SecurityLimit(reason) if reason.contains("too large to open again")) {
        return if arabic {
            "هذا المصنف كبير جدًا، ولن يستطيع جداول فتحه بعد حفظه. لذلك لم يُحفظ شيء، ولم يتغيّر أي ملف."
        } else {
            "This workbook is too large. Jadawel could not open it again after saving, so nothing was saved and no file was changed."
        }
        .into();
    }
    if !arabic {
        return match err {
            MalformedContent(reason) => reason.clone(),
            _ => err.to_string(),
        };
    }
    match err {
        MalformedContent(reason) => match reason.as_str() {
            EXPORT_FORMATS => {
                "اختر امتداد \u{200e}.xlsx أو \u{200e}.ods أو \u{200e}.fods أو \u{200e}.ots أو \u{200e}.csv أو \u{200e}.tsv أو \u{200e}.md للتصدير."
            }
            r if r == crate::store::failure(true) => crate::store::failure(true),
            jadawel_core::typing::COMMA_MESSAGE => {
                "اكتب الكسور بفاصلة، وضع ; بين وسائط الدالة، مثل ‎=ROUND(1,25;1)."
            }
            SAVE_FORMATS => {
                "يتطلب الحفظ امتداد \u{200e}.xlsx أو \u{200e}.ods أو \u{200e}.fods أو \u{200e}.ots أو \u{200e}.csv أو \u{200e}.tsv أو \u{200e}.md أو \u{200e}.xlsm أو \u{200e}.xltx أو \u{200e}.xltm."
            }
            "Confirm use of potentially stale formula results" => {
                "أكّد استخدام نتائج الصيغ التي قد تكون قديمة."
            }
            "This cell is on a hidden sheet." => "هذه الخلية في ورقة مخفية.",
            "Select a range to merge" => "حدّد خليتين أو أكثر للدمج.",
            "merged range overlaps an existing merge" => {
                "يتداخل النطاق مع خلايا مدمجة. ألغِ الدمج أولًا."
            }
            "Table range cannot overlap an existing table." => {
                "لا يمكن أن يتداخل نطاق الجدول مع جدول موجود."
            }
            "Tables cannot contain merged cells." => "لا يمكن أن تحتوي الجداول على خلايا مدمجة.",
            "Cannot merge cells inside a table." => "لا يمكن دمج الخلايا داخل جدول.",
            r if r.starts_with(jadawel_core::edit::OPAQUE_TABLE_COLLISION_PREFIX) => {
                if let Some(start) = r.find('(') {
                    if let Some(end) = r[start + 1..].find(')') {
                        let name = &r[start + 1..start + 1 + end];
                        return format!(
                            "لا يمكن تنفيذ هذا التعديل لأن الورقة تحتوي على جدول غير قابل للقراءة أو متداخل ({name}) ولا يمكن تحديثه بأمان."
                        );
                    }
                }
                "لا يمكن تنفيذ هذا التعديل لأن الورقة تحتوي على جدول غير قابل للقراءة أو متداخل ولا يمكن تحديثه بأمان."
            }
            jadawel_core::edit::PIVOT_MESSAGE => "هذه الخلايا جزء من جدول محوري. عدّل البيانات المصدر ثم حدّث الجدول في Excel.",
            jadawel_core::edit::INPUT_HEADER_MESSAGE => "يحتاج كل عمود في الجدول إلى اسم خاص به. لم يتغيّر شيء.",
            jadawel_core::edit::INPUT_SPILL_MESSAGE => "تعرض هذه الخلايا نتائج صيغة واحدة. غيّر تلك الصيغة أولًا.",
            jadawel_core::edit::RESULTS_UNCLEAR_MESSAGE => "ليس واضحًا أي الخلايا تعرض نتائج هذه الصيغة. لم يتغيّر شيء.",
            "Check the sparkline range and line weight." => "تحقق من نطاق خط المؤشر وسُمكه.",
            "The shift would push cells past the edge of the sheet." => "ستدفع الإزاحة خلايا خارج حدود الورقة.",
            "The shift would split a merged cell." => "ستقسم الإزاحة خلية مدمجة. حدّد الخلية المدمجة بالكامل.",
            "The shift would change part of a table." => "ستغيّر الإزاحة جزءًا من جدول. حدّد صفوفًا أو أعمدة كاملة.",
            "The shift would split an array formula or spill." => "ستقسم الإزاحة صيغة صفيف أو نطاق انسكاب. حدّد النطاق بالكامل.",
            "This cell is locked on a protected sheet." => "هذه الخلية مقفلة في ورقة محمية.",
            "Incorrect or unsupported protection password." => "كلمة مرور الحماية غير صحيحة أو غير مدعومة.",
            "Password exceeds 255 characters." => "تتجاوز كلمة المرور 255 حرفًا.",
            "This action is disabled on a protected sheet." => "هذا الإجراء غير مسموح به في ورقة محمية.",
            "The workbook structure is protected." => "بنية المصنف محمية.",
            r if r.contains("part of an array formula") => {
                "لا يمكن تغيير جزء من صيغة صفيف. حدّد الصفيف بأكمله."
            }
            "Keep at least one sheet visible. Show another sheet before deleting this one." => {
                "يجب أن تبقى ورقة واحدة ظاهرة على الأقل. أظهر ورقة أخرى قبل حذف هذه الورقة."
            }
            "cannot delete the only remaining sheet" => "لا يمكن حذف الورقة الوحيدة المتبقية.",
            "Invalid sheet" | "sheet index out of bounds" => "الورقة المحددة غير موجودة.",
            "No visible cells" => "لا توجد خلايا ظاهرة في هذه الورقة.",
            "cell coordinates exceed Excel grid bounds" => "تتجاوز الخلية حدود الورقة.",
            "Use the table filter for this range." => "استخدم تصفية الجدول لهذا النطاق.",
            "Sorting would move a table header, total or filtered row." => {
                "سيؤدي الفرز إلى نقل عنوان جدول أو صف إجمالي أو صف خاضع للتصفية."
            }
            "Select a header and data rows." => "حدّد صف العناوين وصفوف البيانات.",
            "Select a header, at least one data row and a filter value." => {
                "اختر قيمة واحدة على الأقل للتصفية."
            }
            "Invalid sort level." => "تحقق من رقم الحقل والقائمة واللون ونطاق الفرز.",
 "Sorting cannot preserve hyperlinks." => {
                "يتعذر الحفاظ على الارتباطات التشعبية عند الفرز."
            }
            r if entry_rules::is_said(r) => return r.to_owned(),
            r if entry_rules::arabic(r).is_some() => entry_rules::arabic(r).unwrap_or_default(),
            r if rules::arabic(r).is_some() => rules::arabic(r).unwrap_or_default(),
            "Cannot sort because a formula result is unavailable." => "تعذّر الفرز لأن نتيجة إحدى الصيغ غير متاحة.",
            "Copy columns in this workbook first." => "انسخ أعمدة من هذا المصنف أولاً.",
            "Copy cells in this workbook first." => "انسخ خلايا من هذا المصنف أولاً.",
            "Cannot add a picture to this drawing." => "تعذّر إضافة صورة إلى هذا الرسم.",
            "Nothing to paste." => "لا يوجد ما يمكن لصقه.",
            "Could not paste. The clipboard is not available right now." => {
                "تعذّر اللصق. الحافظة غير متاحة الآن."
            }
            "Cut cells move with everything in them. Copy them to paste only their values." => {
                "تنتقل الخلايا المقصوصة بكل ما فيها. انسخها إن أردت لصق قيمها فقط."
            }
            jadawel_core::edit::MOVE_FILTER_MESSAGE => {
                "امسح عامل التصفية قبل نقل خلايا عبر صفوفه."
            }
            jadawel_core::edit::MOVE_HEADER_MESSAGE => {
                "لا يمكن نقل عناوين جدول أو تصفية أو صف الإجمالي، ولا لصق خلايا مكانها."
            }
            jadawel_core::edit::MOVE_RESULTS_MESSAGE => {
                "تعرض بعض هذه الخلايا نتائج صيغة واحدة. حدّد الصيغة وكل نتائجها لنقلها."
            }
            jadawel_core::edit::MOVE_SPACE_MESSAGE => "لا يوجد مكان كافٍ هنا للخلايا المقصوصة.",
            jadawel_core::edit::PASTE_MERGE_MESSAGE => "لا يمكن تنفيذ ذلك على خلية مدمجة.",
            jadawel_core::edit::PASTE_SPACE_MESSAGE => "لا يوجد مكان كافٍ هنا للخلايا المنسوخة.",
            jadawel_core::edit::PASTE_ARRAY_FILTER_MESSAGE => {
                "امسح عامل التصفية قبل لصق صيغة صفيف."
            }
            jadawel_core::edit::PASTE_NUMBER_FORMATS_MESSAGE => {
                "تنسيقات الأرقام في هذه الخلايا أكثر مما يتسع له مصنف Excel. الصق قيمها فقط."
            }
            jadawel_core::edit::PASTE_CELL_FORMATS_MESSAGE => {
                "تنسيقات هذه الخلايا أكثر مما يتسع له مصنف Excel. الصق قيمها فقط."
            }
            jadawel_core::edit::FORMULA_LENGTH_MESSAGE => {
                "هذه الصيغة طويلة جدًا. أقصى طول يسمح به Excel هو 8192 حرفًا."
            }
            jadawel_core::edit::ARRAY_IN_TABLE_MESSAGE => {
                "لا يمكن وضع صيغة الصفيف هذه داخل جدول."
            }
            STALE_COPY_MESSAGE => {
                "تغيّرت الورقة بعد نسخ هذه الخلايا، فلم تعد صيغها أو قواعد تنسيقها صالحة. انسخها من جديد، أو الصق قيمها فقط."
            }
            UNREADABLE_COPY_MESSAGE => {
                "تعذّرت قراءة الخلايا المنسوخة. انسخ عددًا أقل من الخلايا في كل مرة."
            }
            jadawel_core::edit::PASTE_FILTER_MESSAGE => {
                "امسح عامل التصفية قبل لصق الخلايا المدمجة."
            }
            jadawel_core::edit::MERGE_SIZE_MESSAGE => {
                "لتنفيذ ذلك، يجب أن تكون الخلايا المدمجة كلها بالحجم نفسه."
            }
            "Select a visible row." => "حدّد صفًا ظاهرًا.",
            "Clear the filter before shifting its rows."
            | "Clear the filter before shifting its columns."
            | "Clear the current filter first." => "امسح عامل التصفية الحالي أولًا.",
            "Select at least two data rows within the range limit." => {
                "حدّد صفّين من البيانات على الأقل ضمن حدود النطاق."
            }
            "Cannot sort merged cells, array formulas or hidden row runs." => {
                "لا يمكن فرز خلايا مدمجة أو صيغ صفيف أو نطاق صفوف مخفية."
            }
            "Select headings, labels and numeric values for the chart." => {
                "حدّد العناوين والتسميات والقيم الرقمية للمخطط."
            }
            "Invalid alignment" => "المحاذاة المحددة غير صالحة.",
            "Invalid number format" => "تنسيق الأرقام غير صالح.",
            "Invalid swatch" => "اللون المحدد غير صالح.",
            jadawel_core::edit::NUMBER_FORMAT_MESSAGE => "تنسيق الأرقام غير صالح.",
            jadawel_core::edit::HIDE_ALL_MESSAGE => "اترك صفًا واحدًا وعمودًا واحدًا ظاهرين على الأقل.",
            r if missing::in_arabic(r).is_some() => missing::in_arabic(r).unwrap_or_default(),
            jadawel_core::edit::cleanup::BAD_RANGE => "حدّد نطاقًا متصلًا بلا خلايا مدمجة أو رؤوس جدول أو صيغ صفيف.",
            jadawel_core::edit::cleanup::NO_PATTERN => "أدخل مثالًا متسقًا بجانب البيانات واترك خلايا للتعبئة.",
            cleanup::SEPARATOR => "أدخل فاصلًا واحدًا أو مواضع فصل متزايدة مثل 3، 8.",
            cleanup::COLUMNS => "اختر عمودًا واحدًا على الأقل.",
            cleanup::OVERWRITE => "تحتوي خلايا الوجهة على بيانات. اختر استبدال للمتابعة.",
            r if filter::in_arabic(r).is_some() => filter::in_arabic(r).unwrap_or_default(),
            r if areas::in_arabic(r).is_some() => areas::in_arabic(r).unwrap_or_default(),
            r if brush::in_arabic(r).is_some() => brush::in_arabic(r).unwrap_or_default(),
            r if sheets::in_arabic(r).is_some() => sheets::in_arabic(r).unwrap_or_default(),
            r if auto_sum::in_arabic(r).is_some() => auto_sum::in_arabic(r).unwrap_or_default(),
            r if charts::in_arabic(r).is_some() => charts::in_arabic(r).unwrap_or_default(),
            jadawel_core::picture::INVALID_PICTURE => "اختر صورة صالحة بصيغة PNG أو JPEG أو WebP لا يتجاوز حجمها ١٢ ميبيبايت.",
            jadawel_core::picture::NO_SELECTION => "حدد صورة في الورقة أولًا.",
            pictures::NO_PICTURES => "لا توجد صور في هذه الورقة.",
            "Choose Next shape first." => "اختر الشكل التالي أولًا.",
            "Cannot change this shape." => "لا يمكن تعديل هذا الشكل.",
            "There are no shapes on this sheet." => "لا توجد أشكال في هذه الورقة.",
            "Enter width and height in pixels." => "أدخل العرض والارتفاع بالبكسل.",
            "Enter a six-digit RGB color." => "أدخل رمز لون RGB من ست خانات.",
            r if go_to::in_arabic(r).is_some() => go_to::in_arabic(r).unwrap_or_default(),
            "Check the outline or summary range." => "تحقّق من المخطط التفصيلي أو نطاق التلخيص.",
            size::WIDTH_MESSAGE => "اكتب عرض عمود بين 0 و255.",
            size::HEIGHT_MESSAGE => "اكتب ارتفاع صف بين 0 و409.5.",
            format::SIZE_MESSAGE => "اكتب حجم خط بين 1 و409.",
            format::FONT_MESSAGE => "اكتب اسم خط من 1 إلى 31 حرفًا.",
            format::COLOUR_MESSAGE => "اكتب لونًا مثل ‎#1D4ED8‎.",
            jadawel_core::edit::TABLE_ROWS_MESSAGE => "يحتاج الجدول إلى صف تحت صف العناوين.",
            jadawel_core::edit::TABLE_HEADER_MESSAGE => {
                "ستفقد خلية في صف العناوين صيغتها أو صورتها أو قيمتها الدقيقة. حوّلها إلى نص أولًا، أو ألغِ صف العناوين."
            }
            jadawel_core::edit::TABLE_CHARACTER_MESSAGE => {
                "في أحد العناوين رمز مخفي لا يمكن حفظه في الصيغ. اكتب ذلك العنوان من جديد أولًا."
            }
            jadawel_core::edit::TABLE_PICTURE_MESSAGE => {
                "توجد صورة في صف الإجمالي. انقلها أولًا، أو ألغِ صف الإجمالي."
            }
            jadawel_core::edit::TABLE_NAME_MESSAGE => {
                "يتسع اسم العمود لما يصل إلى 255 حرفًا. اختصر العنوان أولًا."
            }
            jadawel_core::edit::TABLE_ROOM_MESSAGE => {
                "لا مكان لهذا الصف. أضف صفًا فارغًا بجوار الجدول أولًا."
            }
            jadawel_core::edit::SHEET_END_MESSAGE => {
                "ينتهي الجدول في آخر صف من الورقة، فلا مكان لصف الإجمالي."
            }
            jadawel_core::edit::CELL_FORMATS_MESSAGE => {
                "سيصبح في المصنف من تنسيقات الخلايا أكثر مما يتسع له Excel. استخدم تنسيقات موجودة فيه."
            }
            table::NO_TABLE_MESSAGE => "حدّد خلية داخل جدول.",
            "Table name already exists." => "يوجد جدول أو اسم آخر بهذا الاسم.",
            "Table name must be 1 to 255 characters." => "اكتب اسمًا للجدول من 1 إلى 255 حرفًا.",
            "Table name must start with a letter, underscore, or backslash." => {
                "ابدأ اسم الجدول بحرف أو شرطة سفلية."
            }
            "Table name contains invalid characters or spaces." => {
                "اكتب اسم الجدول بلا مسافات أو رموز."
            }
            "Table name cannot be 'C' or 'R'." | "Table name cannot match a cell reference." => {
                "اختر للجدول اسمًا لا يشبه عنوان خلية."
            }
            "This operation is too large to undo." => "هذه العملية أكبر من أن يمكن التراجع عنها.",
            "Nothing to undo" => "لا يوجد إجراء للتراجع عنه.",
            "Nothing to redo" => "لا يوجد إجراء لإعادته.",
            r if r.starts_with("Undo unavailable") => {
                "التراجع غير متاح. حدّ السجل 128 خطوة أو 16 MiB، أيهما أسبق."
            }
            r if r.starts_with("sheet name") || r.contains("worksheet name") => {
                "اختر اسمًا فريدًا وصالحًا للورقة من 1 إلى 31 حرفًا."
            }
            _ => "تعذّر إكمال العملية. تحقّق من بيانات المصنف.",
        },
        SecurityLimit(reason) => match reason.as_str() {
            r if r.contains("truncated") => "لا يمكن تعديل مصنف لم يُحمّل بالكامل أو حفظه.",
            r if r.contains("cell text") => "يتجاوز نص الخلية الحد الأقصى لعدد الأحرف.",
            r if r.contains("styled range") => "نطاق التنسيق كبير جدًا. حدّد عددًا أقل من الخلايا.",
            r if r.contains("pasted range") => {
                "الخلايا المنسوخة أكثر من اللازم. انسخ عددًا أقل منها."
            }
            r if r.contains("fill range") => "نطاق التعبئة كبير جدًا. حدّد عددًا أقل من الخلايا.",
            r if r.contains("sheet limit") => "بلغ المصنف الحد الأقصى لعدد الأوراق.",
            r if r.contains("row limit") => "سيؤدي الإدراج إلى تجاوز الحد الأقصى للصفوف.",
            r if r.contains("column limit") => "سيؤدي الإدراج إلى تجاوز الحد الأقصى للأعمدة.",
            r if r.contains("preflight") => "تجاوز فحص صيغ الصفيف حدود الحساب المسموح بها.",
            r if r.contains("cell budget") => "تجاوز المصنف الحد الأقصى لعدد الخلايا.",
            r if r.starts_with("delimited export") || r.starts_with("serialized") => {
                "يتجاوز حجم الملف حدود التصدير المسموح بها."
            }
            r if r.contains("number format") => "بلغ المصنف الحد الأقصى لتنسيقات الأرقام.",
            r if r.contains("temporary file") => {
                "تعذّر إنشاء ملف مؤقت. تحقّق من المجلد وصلاحيات الكتابة."
            }
            _ => "تجاوزت العملية حدود الأمان المسموح بها.",
        },
        Io(_) => "تعذّر الوصول إلى الملف. تحقّق من المسار وصلاحيات الكتابة.",
        UnsupportedFormat => "تنسيق الملف غير مدعوم.",
        MalformedArchive(_) | MalformedXml { .. } => "تعذّرت معالجة بنية ملف المصنف.",
        FormulaParse(_) => "تعذّر تحليل الصيغة.",
        FormulaEval(_) => "تعذّر حساب نتيجة الصيغة.",
        InvalidClock(_) => "ساعة الحساب غير صالحة.",
    }
    .into()
}

/// Open a file in a window of its own, the way the desktop does.
fn open_beside(w: &Window, path: &Path) -> bool {
    w.invoke_open_file(path.to_string_lossy().as_ref().into())
}

/// A copied formula would refer to other cells than it did when it was copied.
const STALE_COPY_MESSAGE: &str = "The sheet changed after these cells were copied, so their formulas or formatting rules no longer fit. Copy them again, or paste only their values.";
const UNREADABLE_COPY_MESSAGE: &str =
    "The copied cells could not be read. Copy fewer cells at a time.";

/// A sheet and what is selected on it.
type Place = (usize, SelectionRange);

struct Copied {
    /// Says whether the table on the clipboard is still this one.
    marker: String,
    text: String,
    clip: Rc<Clip>,
    cut: Cut,
    /// [`EditSession::reference_state`] at the time of the copy.
    references: (u64, u64),
}

/// What the next paste is made from.
struct ToPaste<'a> {
    clip: Rc<Clip>,
    /// Set if it is what was copied or cut here, to say which of the two.
    cut: Option<&'a Cut>,
    /// Its formulas refer to cells that have moved, or have another name now.
    stale: bool,
    /// The form that has the formulas could not be read.
    unread: bool,
}

/// Whether the copied cells are to leave their place.
enum Cut {
    No,
    /// They move with the next paste, if nothing else changes before.
    Pending {
        sheet: usize,
        range: jadawel_core::model::MergedRange,
        revision: u64,
    },
    /// They have moved, so there is nothing left to paste.
    Done,
}

struct Editor {
    sort_levels: Vec<custom_sort::Draft>,
    password: Option<crate::password::Password>,
    /// Offered once, until it is answered.
    recovered: Option<crate::store::Recovered>,
    document: crate::store::Document,
    /// What the file on disk has lost already, and the user knows about.
    accepted: AcceptedLosses,
    accepted_stale: bool,
    accepted_ods: String,
    /// Format explicitly written via Save As in this window, so subsequent in-place
    /// saves recognize the file's real on-disk format.
    saved_as_format: Option<SaveFormat>,
    /// User preference for new workbooks (`true` -> `.ods`, `false` -> `.xlsx`).
    default_save_ods: bool,
    /// Which part of the list of old results is shown.
    old_page: usize,
    audit: audit::State,
    /// The revision, the sheet and the language that the slicers are shown for.
    shown_slicers: Option<(u64, usize, bool)>,
    session: EditSession,
    source: Option<PathBuf>,
    /// The download mark of the file it was opened from, for its copies. It
    /// stays after Save as: the new file has the same one.
    mark: Mark,
    protected_install_dirs: Vec<PathBuf>,
    sheet: usize,
    layout: GridLayout,
    views: views::State,
    viewport: Viewport,
    renderer: Renderer,
    category_hints: Vec<jadawel_render::CategoryHint>,
    /// The visible cells that show `####`.
    cut_numbers: Vec<(u32, u32)>,
    /// What the dialog of the filter lists.
    filter: filter::State,
    clipboard: Arc<dyn ClipboardProvider>,
    search: Option<Search>,
    /// Continues a search that did not finish within one turn.
    find_timer: slint::Timer,
    this: Weak<RefCell<Editor>>,
    /// What was copied here last, with more than the clipboard can hold.
    copied: Option<Copied>,
    /// Something to say about an action that worked.
    notice: Option<String>,
    /// What the user asked for, which is no warning.
    info: Option<String>,
    /// Why an action failed, in the words for the person.
    told: Option<String>,
    /// The revision and sheet of the last used area, and its rows and columns.
    used: Option<((u64, usize), (u32, u32))>,
    /// The header, or its edge, that the pointer holds.
    held: Option<size::Held>,
    /// The selections that undo (first) and redo (second) go back to, by revision.
    group: Vec<usize>,
    places: BTreeMap<u64, (Option<Place>, Option<Place>)>,
    /// The pane for conditional formatting.
    rules: rules::Pane,
    /// Data validation: its pane, the open list, and what is asked about a value.
    entries: entry_rules::State,
    /// The cells that were picked for the formula that is being typed.
    pick: Option<point::Pick>,
    /// Its cell, while it picks cells on another sheet.
    home: Option<point_sheets::Home>,
    /// The formatting that the next cells get.
    brush: Option<brush::Brush>,
    /// For the name box.
    names: Option<go_to::Names>,
    recent_places: Vec<SharedString>,
    /// The last picture that was told, and the cell in which it begins.
    selected_shape: Option<(usize, u64, usize)>,
    recorder: scripts::Recorder,
    picture_readings: pictures::ReadingCache,
    told_picture: Option<((u32, u32), usize)>,
    /// The areas that are selected with the active one.
    areas: areas::Areas,
    /// The copies of what is not saved yet.
    copies: unsaved_copy::Copies,
    /// What is shown at a formula while it is typed.
    help: formula_help::State,
    /// AutoSum opened the formula that is typed.
    adds_up: bool,
    /// The selected chart, and the pane that changes it.
    charts: charts::State,
    /// Only for a workbook that is shared on purpose.
    #[cfg(feature = "cloud")]
    cloud: Option<cloud::Shared>,
}

impl Editor {
    /// Tell the window which file it has, and what can be done with it.
    fn describe_file(&self, w: &Window) {
        w.set_workbook_title(self.session.workbook().title.as_str().into());
        w.set_on_disk(self.source.is_some());
        let source = self.source.as_deref();
        let opened = source.filter(|_| self.document.imported());
        let other = opened.is_some_and(|path| self.other_format(path).is_some());
        let replaceable = opened.and_then(SaveFormat::of).is_some();
        w.set_other_format(other);
        w.set_can_replace(replaceable && !other);
        let path = source.map(|path| path.to_string_lossy().into_owned());
        w.set_workbook_path(path.unwrap_or_default().into());
        // The file was read just now, so its disk answers.
        let real = source.and_then(|path| std::fs::canonicalize(path).ok());
        w.set_real_path(real.unwrap_or_default().to_string_lossy().as_ref().into());
        w.set_save_path(self.suggested_path("edited").into());
        w.set_export_path(self.suggested_path("export").into());
    }

    fn suggested_path(&self, suffix: &str) -> String {
        let stem = self
            .source
            .as_deref()
            .and_then(|p| p.file_stem())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Jadawel".to_owned());
        let default_ext = if self.password.is_none() && self.default_save_ods {
            "ods"
        } else {
            ExcelKind::default().extension()
        };
        // A workbook with macros stays one, templates and native open formats stay
        // in their own format on Save As when unprotected.
        let source_fmt = self.source.as_deref().and_then(SaveFormat::of);
        let extension = if let Some(SaveFormat::Excel(kind)) = source_fmt {
            kind.extension()
        } else if self.password.is_none() && suffix == "edited" {
            match source_fmt {
                Some(fmt) if self.saved_as_format == Some(fmt) => fmt.extension(),
                Some(SaveFormat::Ods) if self.session.workbook().has_ods_package() => "ods",
                Some(SaveFormat::Ots) if self.session.workbook().has_ods_package() => "ots",
                Some(SaveFormat::Fods)
                    if self.session.workbook().source_format == SourceFormat::Fods =>
                {
                    "fods"
                }
                Some(fmt @ (SaveFormat::Csv | SaveFormat::Tsv | SaveFormat::Markdown)) => {
                    fmt.extension()
                }
                _ => default_ext,
            }
        } else {
            default_ext
        };
        let filename = format!("{stem}-{suffix}.{extension}");
        if let Some(src) = self.source.as_deref() {
            if !crate::update::is_path_in_protected_install_dirs(src, &self.protected_install_dirs)
            {
                let candidate = src.with_file_name(&filename);
                if !crate::update::is_path_in_protected_install_dirs(
                    &candidate,
                    &self.protected_install_dirs,
                ) {
                    return candidate.to_string_lossy().into_owned();
                }
            }
        }
        crate::update::default_documents_dir(&self.protected_install_dirs)
            .join(filename)
            .to_string_lossy()
            .into_owned()
    }

    /// The active sheet for the print window, and where its PDF would go.
    fn paper(&self) -> (crate::print::Paper, PathBuf) {
        let suggested = PathBuf::from(self.suggested_path("print"));
        let stem = self.source.as_deref().and_then(Path::file_stem);
        let title = stem.map_or_else(
            || self.session.workbook().title.clone(),
            |s| s.to_string_lossy().into_owned(),
        );
        let (top, left, bottom, right) = self.selection().normalized();
        let several = (top, left) != (bottom, right);
        let range = jadawel_core::model::MergedRange::clamped(top, left, bottom, right);
        let single = self.layout.merged_range_at(top, left) == Some(range);
        // One cell is no part to print, but several areas are.
        let chosen = !self.other_areas().is_empty() || (several && !single);
        let selection = if chosen {
            self.printed_areas()
        } else {
            Vec::new()
        };
        let book = self.session.workbook().clone();
        let paper = crate::print::Paper::new(book, self.sheet, selection, title)
            .with_source(self.source.as_deref());
        let name = stem.unwrap_or("Jadawel".as_ref()).to_string_lossy();
        (paper, suggested.with_file_name(format!("{name}.pdf")))
    }

    /// A mismatched or recovered file that needs a separate copy.
    fn other_format(&self, path: &Path) -> Option<String> {
        let format = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(format.as_str(), "xls" | "xlsb") {
            return Some(format);
        }
        if !self.document.imported() {
            return None;
        }
        if self.saved_as_format.is_some() && self.saved_as_format == SaveFormat::of(path) {
            return None;
        }
        let book = self.session.workbook();
        // Only an opened ODS/OTS with its original package can be replaced in place.
        if matches!(format.as_str(), "ods" | "ots") {
            return (!book.has_ods_package()).then_some(format);
        }
        if format == "fods" {
            return (book.source_format != SourceFormat::Fods).then_some(format);
        }
        match book.source_format {
            SourceFormat::Ods => Some("ods".into()),
            SourceFormat::Ots => Some("ots".into()),
            SourceFormat::Fods => Some("fods".into()),
            SourceFormat::Xls => Some("xls".into()),
            SourceFormat::Xlsb => Some("xlsb".into()),
            _ => None,
        }
    }

    /// The file is saved, so what it lost is no news to the user any more.
    fn accept_losses(&mut self) {
        let kind = self.source.as_deref().and_then(ExcelKind::of);
        self.accepted = AcceptedLosses::of(self.session.workbook(), kind.unwrap_or_default());
        self.accepted_stale = self.session.recalc_report().incomplete();
        self.accepted_ods = match self.source.as_deref().and_then(SaveFormat::of) {
            Some(fmt @ (SaveFormat::Ods | SaveFormat::Ots | SaveFormat::Fods)) => {
                crate::loss_text::for_odf(
                    self.session.workbook(),
                    self.missing(),
                    fmt.label(),
                    false,
                )
            }
            Some(fmt @ (SaveFormat::Csv | SaveFormat::Tsv | SaveFormat::Markdown)) => {
                crate::loss_text::for_flat_text(
                    self.session.workbook(),
                    self.missing(),
                    fmt.label(),
                    false,
                )
            }
            Some(SaveFormat::Excel(_)) | None => String::new(),
        };
    }

    fn overwrite(&mut self, w: &Window, confirmed: bool) -> Result<()> {
        self.session.ensure_complete()?;
        let format = self
            .source
            .as_deref()
            .and_then(|path| self.other_format(path));
        if let Some(format) = format {
            w.set_copy_only(true);
            w.set_save_warning(crate::save_text::other_format(&format, w.get_ui_rtl()).into());
            return Ok(());
        }
        let path = self
            .source
            .as_deref()
            .filter(|_| w.get_can_replace())
            .ok_or_else(|| invalid(SAVE_FORMATS))?;
        let fmt = SaveFormat::of(path).ok_or_else(|| invalid(SAVE_FORMATS))?;
        if crate::update::is_path_in_protected_install_dirs(path, &self.protected_install_dirs) {
            return Err(JadawelError::SecurityLimit(
                "refusing to save inside installation directory".into(),
            ));
        }
        let rtl = w.get_ui_rtl();
        let book = self.session.workbook();
        let mut warning = String::new();
        match fmt {
            SaveFormat::Ods | SaveFormat::Ots | SaveFormat::Fods => {
                let losses = crate::loss_text::for_odf(book, self.missing(), fmt.label(), false);
                if losses != self.accepted_ods {
                    warning = if rtl {
                        crate::loss_text::for_odf(book, self.missing(), fmt.label(), true)
                    } else {
                        losses
                    };
                }
            }
            SaveFormat::Csv | SaveFormat::Tsv | SaveFormat::Markdown => {
                let losses =
                    crate::loss_text::for_flat_text(book, self.missing(), fmt.label(), false);
                if losses != self.accepted_ods {
                    warning = if rtl {
                        crate::loss_text::for_flat_text(book, self.missing(), fmt.label(), true)
                    } else {
                        losses
                    };
                }
            }
            SaveFormat::Excel(kind) => {
                if !self.accepted.cover(book, kind) {
                    warning = crate::loss_text::for_replacing(book, kind, self.missing(), rtl);
                } else if !self.missing().is_empty() {
                    let list = crate::loss_text::kinds(self.missing(), rtl);
                    warning = crate::save_text::replacing(&list, rtl);
                }
            }
        }
        let stale = self.session.recalc_report().incomplete();
        if stale && !self.accepted_stale {
            if !warning.is_empty() {
                warning.push('\n');
            }
            warning.push_str(crate::save_text::stale(rtl));
        }
        let plain = self.serialize_format(fmt, path, w, false)?;
        let bytes = if fmt.is_excel() {
            self.encode(plain)?
        } else {
            plain
        };
        tracing::info!(
            format = fmt.extension(),
            bytes = bytes.len(),
            sheets = book.sheets.len(),
            "saving workbook in place"
        );
        let stamp = maktab_kit::recovery::stamp(&bytes);
        let sheets = book.sheets.len();
        let hint = fmt.hint_name();
        let single_sheet = fmt.is_flat();
        let reads_back = |data: &[u8]| match &self.password {
            Some(password) => password.verify(data, sheets),
            None => crate::password::readable_as(data, sheets, hint, single_sheet),
        };
        let restored = self.restored_bytes(&bytes);
        let done = self
            .document
            .save(path, bytes, &warning, rtl, confirmed, reads_back);
        self.give_mark(path, restored);
        match done {
            Ok(()) => {
                self.accept_losses();
                self.is_in_file(stamp);
                self.session.mark_saved();
            }
            Err(crate::store::Stop::Copy(message)) => {
                w.set_copy_only(true);
                w.set_save_warning(message.into());
            }
            Err(crate::store::Stop::Ask(message)) => w.set_save_warning(message.into()),
            Err(crate::store::Stop::Failed) => return Err(invalid(crate::store::failure(rtl))),
        }
        Ok(())
    }

    fn serialize_format(
        &self,
        fmt: SaveFormat,
        path: &Path,
        w: &Window,
        export: bool,
    ) -> Result<Vec<u8>> {
        let book = self.session.workbook();
        match fmt {
            SaveFormat::Excel(kind) => write_excel(book, kind),
            SaveFormat::Ods => {
                if self.password.is_some() {
                    return Err(invalid("protected ODS"));
                }
                write_ods(book)
            }
            SaveFormat::Ots => {
                if self.password.is_some() {
                    return Err(invalid("protected ODS"));
                }
                write_ots(book)
            }
            SaveFormat::Fods => {
                if self.password.is_some() {
                    return Err(invalid("protected ODS"));
                }
                write_fods(book)
            }
            SaveFormat::Markdown => {
                if self.password.is_some() {
                    return Err(JadawelError::MalformedContent("protected export".into()));
                }
                write_markdown(book, self.sheet, MarkdownExportOptions::for_workbook(book))
            }
            SaveFormat::Csv | SaveFormat::Tsv => {
                if self.password.is_some() {
                    return Err(JadawelError::MalformedContent("protected export".into()));
                }
                use jadawel_core::parser::csv::Coding;
                let (delimiter, coding) = if export {
                    let delimiter = match w.get_export_separator() {
                        -1 if fmt == SaveFormat::Tsv || crate::reopen::is_tab(path) => '\t',
                        -1 if w.get_csv_comma() => ';',
                        -1 => ',',
                        index => {
                            crate::text_import::separator(index, w.get_export_custom().as_str())
                                .ok_or_else(|| invalid("Invalid separator"))?
                        }
                    };
                    let coding = match w.get_export_coding() {
                        0 => Coding::Utf8,
                        2 => Coding::Utf16Le,
                        3 => Coding::Windows1256,
                        _ => Coding::Utf8Bom,
                    };
                    (delimiter, coding)
                } else {
                    let delimiter = if fmt == SaveFormat::Tsv || crate::reopen::is_tab(path) {
                        '\t'
                    } else if w.get_csv_comma() {
                        ';'
                    } else {
                        ','
                    };
                    (delimiter, Coding::Utf8Bom)
                };
                tracing::debug!(
                    ?coding,
                    format = fmt.extension(),
                    export,
                    custom = export && w.get_export_separator() == 5,
                    "serializing active sheet as delimited text"
                );
                jadawel_core::write::write_text(
                    book,
                    self.sheet,
                    delimiter,
                    coding,
                    CsvExportOptions {
                        decimal_comma: w.get_csv_comma(),
                        neutralize_formula_injection: true,
                        ..CsvExportOptions::for_workbook(book)
                    },
                )
            }
        }
    }

    fn encode(&self, plain: Vec<u8>) -> Result<Vec<u8>> {
        match &self.password {
            Some(password) => password.seal(plain),
            None => Ok(plain),
        }
    }

    fn save(&mut self, w: &Window, export: bool) -> Result<()> {
        self.session.ensure_complete()?;
        let name = w.get_parameter();
        let path = Path::new(name.as_str());
        if crate::update::is_path_in_protected_install_dirs(path, &self.protected_install_dirs) {
            tracing::warn!(
                export,
                "refusing to save/export workbook inside managed installation directory"
            );
            return Err(JadawelError::SecurityLimit(
                "refusing to save inside installation directory".into(),
            ));
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        // Only the second, explicit confirmation in this file dialog authorizes
        // writing cached results. Direct action calls must pass the same guard.
        if self.session.recalc_report().incomplete() {
            let dialog = if export { "export" } else { "save" };
            if !w.get_confirming_stale() || w.get_dialog() != dialog {
                return Err(invalid("Confirm use of potentially stale formula results"));
            }
            w.set_confirming_stale(false);
        }
        // Only the system's window asks before it replaces a file.
        let replace = !name.is_empty() && w.get_replace_path() == name;
        let book = self.session.workbook();
        let fmt = SaveFormat::of(path);
        match (fmt, export) {
            (Some(fmt), false) => {
                let bytes = self.serialize_format(fmt, path, w, false)?;
                if !(fmt.is_flat() && bytes.is_empty()) {
                    let limits = jadawel_core::SecurityLimits::desktop();
                    let cells = book.sheets.iter().map(|sheet| sheet.cells.len()).sum();
                    jadawel_core::parser::check_saved(&bytes, fmt.hint_name(), cells, &limits)?;
                }
                let bytes = if fmt.is_excel() {
                    self.encode(bytes)?
                } else {
                    bytes
                };
                tracing::info!(
                    format = fmt.extension(),
                    bytes = bytes.len(),
                    sheets = book.sheets.len(),
                    export = false,
                    "saving workbook"
                );
                self.put(path, &bytes, replace, w)?;
                let stamp = maktab_kit::recovery::stamp(&bytes);
                self.document.saved(path.to_owned(), bytes);
                self.source = Some(path.to_owned());
                self.saved_as_format = Some(fmt);
                self.is_in_file(stamp);
                // The dialog has named them.
                self.accept_losses();
                w.set_can_replace(true);
                w.set_other_format(false);
            }
            (Some(fmt), true) => {
                let bytes = self.serialize_format(fmt, path, w, true)?;
                let bytes = if fmt.is_excel() {
                    self.encode(bytes)?
                } else {
                    bytes
                };
                tracing::info!(
                    format = fmt.extension(),
                    bytes = bytes.len(),
                    sheets = book.sheets.len(),
                    export = true,
                    "exporting workbook"
                );
                self.put(path, &bytes, replace, w)?;
            }
            (None, true) if ext == "txt" => {
                let bytes = self.serialize_format(SaveFormat::Csv, path, w, true)?;
                tracing::info!(
                    format = "txt",
                    bytes = bytes.len(),
                    sheets = book.sheets.len(),
                    export = true,
                    "exporting workbook"
                );
                self.put(path, &bytes, replace, w)?;
            }
            _ => {
                return Err(invalid(if export { EXPORT_FORMATS } else { SAVE_FORMATS }));
            }
        }
        if !export {
            self.session.mark_saved();
            w.set_on_disk(true);
            let saved_path = std::fs::canonicalize(path).unwrap_or_else(|_| {
                if path.is_relative() {
                    std::env::current_dir()
                        .map(|cwd| cwd.join(path))
                        .unwrap_or_else(|_| path.to_path_buf())
                } else {
                    path.to_path_buf()
                }
            });
            w.set_workbook_path(saved_path.to_string_lossy().as_ref().into());
            w.set_real_path(w.get_workbook_path());
            w.invoke_saved_as(w.get_workbook_path());
            w.set_workbook_title(
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .as_ref()
                    .into(),
            );
            // Suggest a fresh revision for Save as.
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            w.set_save_path(
                path.with_file_name(format!("{stem}-{}.{ext}", self.session.revision()))
                    .to_string_lossy()
                    .as_ref()
                    .into(),
            );
        }
        Ok(())
    }

    /// Write a file that is not the open one, and remember what to tell.
    fn put(&mut self, path: &Path, bytes: &[u8], replace: bool, w: &Window) -> Result<()> {
        let rtl = w.get_ui_rtl();
        let seen = w.get_replace_seen();
        let seen = Some(seen.as_str()).filter(|seen| replace && !seen.is_empty());
        let why = match over::write(
            path,
            bytes,
            seen,
            self.source.as_deref(),
            &self.mark,
            replace,
            rtl,
        ) {
            Ok(kept) => {
                self.notice = kept;
                return Ok(());
            }
            Err(over::Unwritten::Error(error)) => return Err(error),
            Err(over::Unwritten::Changed) => {
                // Who saves again now has been told, and replaces what is there.
                let now = over::seen(path).ok().flatten();
                w.set_replace_seen(now.unwrap_or_default().into());
                over::changed(rtl).into()
            }
            Err(over::Unwritten::Told(why)) => why,
        };
        let error = invalid(&why);
        self.told = Some(why);
        Err(error)
    }

    fn current(&self) -> &Sheet {
        &self.session.workbook().sheets[self.sheet]
    }
    fn selection(&self) -> SelectionRange {
        self.viewport
            .selection
            .unwrap_or(SelectionRange::single(0, 0))
    }

    /// The first and last row and column that an action is for.
    fn pivot_source(&self) -> jadawel_core::model::MergedRange {
        let (r, c, end, right) = self.selected_cells();
        if r == end && c == right {
            if let Some(t) = self.session.workbook().sheets[self.sheet].table_at(r, c) {
                let mut area = t.range;
                if t.is_total_row(area.end_row) {
                    area.end_row -= 1;
                }
                return area;
            }
        }
        jadawel_core::model::MergedRange::clamped(r, c, end, right)
    }

    fn selected_cells(&self) -> (u32, u32, u32, u32) {
        corners(self.viewport.cells_of(self.selection(), self.current()))
    }

    /// The cell that typing goes to: of a merged cell, the one that holds its value.
    fn active(&self) -> (u32, u32) {
        let s = self.selection();
        let (row, col) = (s.focus_row, s.focus_col);
        let merged = self.layout.merged_range_at(row, col);
        merged.map_or((row, col), |m| (m.start_row, m.start_col))
    }

    fn style(&self) -> &CellStyle {
        let (row, col) = self.active();
        let sheet = self.current();
        let id = sheet
            .get_cell(row, col)
            .map(|c| c.style_id)
            .or_else(|| sheet.empty_style(row, col))
            .unwrap_or(0);
        self.session.workbook().style(id)
    }

    /// The view of the window, for the window that opens in its place.
    fn view_state(&self, w: &Window) -> String {
        let s = self.selection();
        View {
            sheet: self.sheet,
            zoom: self.viewport.zoom,
            scroll: [self.viewport.scroll_x, self.viewport.scroll_y],
            selection: [s.anchor_row, s.anchor_col, s.focus_row, s.focus_col],
            old_dark: false,
            rail: w.get_rail_open(),
            inspector: w.get_inspector_open(),
        }
        .to_string()
    }

    /// The workbook may have changed since: a sheet that is not there any more
    /// gives the first one, and a place outside the sheet the nearest one.
    fn restore_view(&mut self, w: &Window, view: &View) {
        view.restore_panes(w);
        let sheets = &self.session.workbook().sheets;
        if sheets.get(view.sheet).is_some_and(Sheet::is_visible) {
            self.sheet = view.sheet;
            self.layout = GridLayout::for_editor(self.current());
            let [scroll_x, scroll_y] = view.scroll.map(|at| at.max(0.));
            let [anchor_row, anchor_col, focus_row, focus_col] = view.selection;
            self.viewport.scroll_x = scroll_x;
            self.viewport.scroll_y = scroll_y;
            self.viewport.selection = Some(SelectionRange {
                anchor_row: anchor_row.min(MAX_EXCEL_ROWS - 1),
                anchor_col: anchor_col.min(MAX_EXCEL_COLS - 1),
                focus_row: focus_row.min(MAX_EXCEL_ROWS - 1),
                focus_col: focus_col.min(MAX_EXCEL_COLS - 1),
            });
            self.normalize_selection();
        }
        self.viewport.zoom = view.zoom.clamp(0.5, 2.);
        self.sync(w);
    }

    fn commit(&mut self, w: &Window) -> Result<()> {
        if w.get_update_installing() {
            return Err(invalid("Update installation in progress"));
        }
        self.commit_charts(w)?;
        self.go_home(w);
        if w.get_draft() != w.get_original() {
            if self.viewport.selection.is_none() {
                return Err(invalid("No visible cells"));
            }
            self.finish_formula(w)?;
            let draft = w.get_draft();
            let (row, col) = self.active();
            let targets = if self.group.contains(&self.sheet) {
                self.group.clone()
            } else {
                vec![self.sheet]
            };
            for &sheet in &targets {
                self.check_typed(w, sheet, (row, col))?;
            }
            self.stop_adding();
            let before = self.place();
            let size = |sheet: &Sheet| (sheet.row_height_px(row), sheet.col_width_px(col));
            let before_size = size(self.current());
            let total = self.adds_up;
            self.session.for_each(&targets, |session, sheet| {
                if total {
                    session.set_total_input(sheet, row, col, draft.as_str())?;
                } else {
                    session.set_cell_input(sheet, row, col, draft.as_str())?;
                }
                Ok(())
            })?;
            if targets.len() == 1 {
                self.record_cell(row, col, w.get_ui_rtl());
            }
            tracing::debug!(sheets = targets.len(), "committed cell input");
            self.adds_up = false;
            self.remember_place(before);
            if size(self.current()) != before_size {
                self.lay_out();
            }
            w.set_confirming_stale(false);
            // An action after a successful commit may itself fail. Never apply
            // the same edit twice on retry.
            w.set_original(draft);
        }
        Ok(())
    }

    fn place(&self) -> (u64, Option<Place>) {
        let place = self.viewport.selection.map(|s| (self.sheet, s));
        (self.session.revision(), place)
    }

    /// Keep what was selected around an edit, for undo and redo.
    fn remember_place(&mut self, before: (u64, Option<Place>)) {
        let after = self.place();
        if before.0 == after.0 {
            return;
        }
        self.places.entry(before.0).or_default().0 = before.1;
        self.places.entry(after.0).or_default().1 = after.1;
        // More than the history has steps.
        while self.places.len() > 300 {
            self.places.pop_first();
        }
    }

    fn finish_range_action(&mut self, w: &Window, result: Result<()>) -> bool {
        if matches!(&result, Err(JadawelError::SecurityLimit(message)) if message == jadawel_core::edit::UNDO_WARNING)
        {
            w.set_dialog("large-edit".into());
            return false;
        }
        self.finish(w, result)
    }

    fn finish(&mut self, w: &Window, result: Result<()>) -> bool {
        w.set_notice("".into());
        let notice = self.notice.take().unwrap_or_default();
        w.set_info(self.info.take().unwrap_or_default().into());
        let told = self.told.take();
        if let Err(err) = result {
            // The question says it, unless it has to make way for the one before an update.
            let is_asked = Self::asks_about_entry(w) && !w.get_update_asking();
            w.set_message(match (told, is_asked) {
                (Some(why), _) => why.into(),
                (None, true) => "".into(),
                (None, false) => editor_error(&err, w.get_ui_rtl()).into(),
            });
            self.sync_revision(w);
            self.paint(w);
            return false;
        }
        w.set_message(notice.into());
        w.set_inline_edit(false);
        self.sync(w);
        true
    }

    fn filter_range(&self) -> Result<jadawel_core::model::MergedRange> {
        let sheet = self.current();
        if let Some(filter) = &sheet.auto_filter {
            if (filter.range.end_row - filter.range.start_row) as usize
                > jadawel_core::edit::MAX_RANGE_EDIT_CELLS
            {
                return Err(invalid("Clear the current filter first."));
            }
            return Ok(filter.range);
        }
        let (top, left, bottom, right) = self.selected_cells();
        let selected = jadawel_core::model::MergedRange::clamped(top, left, bottom, right);
        let selected = jadawel_core::edit::used_part(sheet, selected);
        let (mut top, mut bottom) = (selected.start_row, selected.end_row);
        let (mut left, mut right) = (selected.start_col, selected.end_col);
        if top == bottom {
            // A single cell uses the contiguous block in the active column.
            let key = self.selection().focus_col;
            let populated = |r, c| sheet.get_cell(r, c).is_some_and(|v| !v.value.is_empty());
            while top > 0 && populated(top - 1, key) {
                top -= 1;
            }
            while bottom + 1 < MAX_EXCEL_ROWS && populated(bottom + 1, key) {
                bottom += 1;
            }
            while left > 0 && populated(top, left - 1) {
                left -= 1;
            }
            while right + 1 < MAX_EXCEL_COLS && populated(top, right + 1) {
                right += 1;
            }
        }
        if bottom <= top || (bottom - top) as usize > jadawel_core::edit::MAX_RANGE_EDIT_CELLS {
            return Err(invalid("Select a header and data rows."));
        }
        Ok(jadawel_core::model::MergedRange::clamped(
            top, left, bottom, right,
        ))
    }

    fn prepare_filter(&mut self, w: &Window, offset: i32) -> Result<()> {
        if w.get_filter_preserved() {
            return Ok(());
        }
        let range = self.filter_range()?;
        let col = if offset == 0 {
            self.selection().focus_col
        } else {
            (w.get_filter_column() as u32).saturating_add_signed(offset)
        }
        .clamp(range.start_col, range.end_col);
        w.set_filter_column(col as i32);
        w.set_previous_column(col > range.start_col);
        w.set_next_column(col < range.end_col);
        w.set_filter_heading(
            format!(
                "{} · {}–{}",
                shown_text(self.session.workbook(), self.sheet, range.start_row, col),
                format_cell_ref(range.start_row, col),
                format_cell_ref(range.end_row, col)
            )
            .into(),
        );
        self.show_filter(w, range, col);
        Ok(())
    }

    fn execute(&mut self, w: &Window, action: Action, arg: i32) -> Result<()> {
        use Action::*;
        if w.get_update_installing() {
            return Err(invalid("Update installation in progress"));
        }
        if action == Cancel
            || (action == Undo && (w.get_inline_edit() || w.get_draft() != w.get_original()))
        {
            self.go_home(w);
            if action == Cancel && !w.get_inline_edit() && w.get_draft() == w.get_original() {
                self.keep_cut_cells();
            } else {
                // Back from the cells that were picked for a formula.
                self.reveal();
            }
            return Ok(());
        }
        self.commit_here(w)?;
        match action {
            Action::Cut if self.has_chart() => return self.run_chart(w, "cut"),
            Clear if self.chosen_picture().is_some() || self.has_chart() => {
                return self.run_chart(w, "delete");
            }
            // The cells behind a chart are not what anybody means.
            Paste if self.has_chart() => return self.run_chart(w, "paste"),
            Paste if arg == 0 && self.paste_chart()? => return Ok(()),
            _ => {}
        }
        if self.viewport.selection.is_none()
            && !matches!(
                action,
                Commit
                    | Save
                    | Export
                    | Zoom
                    | Undo
                    | Redo
                    | Direction
                    | Rename
                    | DeleteSheet
                    | AddSheet
                    | ShowSheet
                    | SelectSheet
            )
        {
            return Err(invalid("No visible cells"));
        }
        if matches!(
            action,
            Sparkline
                | InsertChart
                | PrepareCleanup
                | PreviewSplit
                | RemoveDuplicates
                | SplitColumns
                | FlashFill
                | PrepareFilter
                | ApplyFilter
                | SortRows
                | CustomSort
                | Action::Cut
                | Paste
                | FillDown
                | FillRight
                | FillSeries
                | InsertCells
                | DeleteCells
                | InsertRow
                | DeleteRow
                | InsertCol
                | DeleteCol
        ) {
            self.one_area()?;
        }
        if !matches!(action, Commit | Save | Export | Zoom) {
            self.stop_adding();
        }
        let sheet = self.sheet;
        let before = self.place();
        let areas = self.selected_areas();
        let (r, c, r2, c2) = self.selected_cells();
        // Whole rows and columns come and go as many as are selected.
        let lines = |lines: Option<std::ops::RangeInclusive<u32>>, one: u32| {
            lines.map_or((one, 1), |l| (*l.start(), l.end() - l.start() + 1))
        };
        let (row, rows) = lines(self.whole(false), r);
        let (col, cols) = lines(self.whole(true), c);
        let rtl = self.current().right_to_left;
        match action {
            Commit | Cancel => return Ok(()),
            Checkboxes => {
                self.one_area()?;
                self.session.set_checkboxes(
                    sheet,
                    jadawel_core::model::MergedRange::clamped(r, c, r2, c2),
                    arg != 0,
                )?;
            }
            ActivateControl => {
                let (row, col) = self.active();
                self.session.activate_control(sheet, row, col, arg < 0)?;
            }
            Sparkline => self.apply_sparkline(w, arg)?,
            InsertChart => {
                use jadawel_core::model::{ChartKind, MergedRange};
                let kind = [
                    ChartKind::Column,
                    ChartKind::Line,
                    ChartKind::Pie,
                    ChartKind::Area,
                ]
                .get(arg as usize)
                .or_else(|| charts::KINDS.get(arg as usize))
                .copied()
                .ok_or_else(|| invalid("Invalid chart type"))?;
                self.session
                    .insert_chart(sheet, MergedRange::clamped(r, c, r2, c2), kind)?;
                if let Some(anchor) = self.current().charts.last().map(|ch| ch.anchor.clone()) {
                    self.viewport.selection =
                        Some(SelectionRange::single(anchor.to_row, anchor.from_col));
                }
            }
            PrepareCleanup | PreviewSplit | RemoveDuplicates | SplitColumns | FlashFill => {
                self.cleanup(w, action, arg)?;
            }
            CustomSort => {
                if arg != 9 {
                    return self.edit_level(w, arg);
                }
                let b = if r == r2 && c == c2 {
                    self.filter_range()?
                } else {
                    jadawel_core::model::MergedRange::clamped(r, c, r2, c2)
                };
                self.sort_selection(w, b)?;
                self.notice = Some(
                    if w.get_ui_rtl() {
                        "تم فرز الخلايا"
                    } else {
                        "Cells sorted"
                    }
                    .into(),
                );
            }
            PrepareFilter => return self.prepare_filter(w, arg),
            ClearFilter => self.session.clear_filter_at(sheet, Some(self.active()))?,
            ReapplyFilter => self.session.reapply_filter(sheet)?,
            CopyMatching => self.copy_matching(w)?,
            ApplyFilter | SortRows => {
                let range = self.filter_range()?;
                let col = w.get_filter_column() as u32;
                if !(range.start_col..=range.end_col).contains(&col) {
                    return Err(invalid("Select a header and data rows."));
                }
                if action == SortRows {
                    self.session.sort_rows(
                        sheet,
                        range.start_row + 1,
                        range.end_row,
                        col,
                        arg < 0,
                    )?;
                    self.record_action(
                        SheetAction::SortRows {
                            first: range.start_row + 1,
                            last: range.end_row,
                            key: col,
                            descending: arg < 0,
                        },
                        w.get_ui_rtl(),
                    );
                } else {
                    self.apply_filter(w, range, col, arg)?;
                }
                self.viewport.selection = Some(SelectionRange::single(range.start_row, col));
            }
            Save | Export => return self.save(w, action == Export),
            Zoom => self.viewport.zoom = (arg as f32 / 100.).clamp(0.5, 2.),
            Undo => {
                if !self.session.undo() {
                    self.tell_held()?;
                    return Err(invalid(if self.session.revision() == 0 {
                        "Nothing to undo"
                    } else {
                        "Undo unavailable. History is limited to 16 MiB and 128 steps."
                    }));
                }
            }
            Redo => {
                if !self.session.redo() {
                    self.tell_held()?;
                    return Err(invalid("Nothing to redo"));
                }
            }
            Clear | ClearAll | ClearFormats | ClearComments | ClearHyperlinks => {
                use jadawel_core::edit::ClearKind;
                let kind = match action {
                    ClearAll => ClearKind::All,
                    ClearFormats => ClearKind::Formats,
                    ClearComments => ClearKind::Comments,
                    ClearHyperlinks => ClearKind::Hyperlinks,
                    _ => ClearKind::Contents,
                };
                self.session.clear_selected(sheet, &areas, kind)?;
                if action == Clear {
                    for &area in &areas {
                        let (r, c, y, x) = corners(area);
                        self.record_action(
                            SheetAction::Clear { area: [r, c, y, x] },
                            w.get_ui_rtl(),
                        );
                    }
                }
            }
            InsertCells | DeleteCells => {
                let area = areas[0];
                let delete = action == DeleteCells;
                match (arg, delete) {
                    (2, false) => self.session.insert_rows(
                        sheet,
                        area.start_row,
                        area.end_row - area.start_row + 1,
                    )?,
                    (2, true) => self.session.delete_rows(
                        sheet,
                        area.start_row,
                        area.end_row - area.start_row + 1,
                    )?,
                    (3, false) => self.session.insert_cols(
                        sheet,
                        area.start_col,
                        area.end_col - area.start_col + 1,
                    )?,
                    (3, true) => self.session.delete_cols(
                        sheet,
                        area.start_col,
                        area.end_col - area.start_col + 1,
                    )?,
                    _ => self.session.shift_cells(sheet, area, arg == 0, delete)?,
                };
            }
            Action::Cut => {
                self.session.ensure_editable()?;
                self.notice = self.copy(w.get_ui_rtl(), true);
            }
            Paste => self.paste(w, (r, c, r2, c2), arg)?,
            FillSeries => self.series(
                w,
                jadawel_core::model::MergedRange::clamped(r, c, r2, c2),
                arg,
            )?,
            FillDown | FillRight => {
                let direction = if action == FillDown {
                    FillDirection::Down
                } else {
                    FillDirection::Right
                };
                let area = jadawel_core::model::MergedRange::clamped(r, c, r2, c2);
                let misfits = self.try_here(w.get_ui_rtl(), |session| {
                    session.fill_range(sheet, r, c, r2, c2, direction)?;
                    Ok(vec![area])
                })?;
                let report = self.session.fill_range(sheet, r, c, r2, c2, direction)?;
                let notices = [
                    (report.formulas_as_values > 0).then_some(FORMULAS_AS_RESULTS),
                    (report.rules_left > 0).then_some(RULES_LEFT),
                    report.rules_kept.then_some(RULES_KEPT),
                    (report.entries_left > 0).then_some(ENTRIES_LEFT),
                ];
                let notices = notices.into_iter().flatten();
                let notices = notices.map(|(en, ar)| if w.get_ui_rtl() { ar } else { en });
                let notices: Vec<&str> = notices.collect();
                if !notices.is_empty() {
                    self.notice = Some(notices.join(" "));
                }
                if let Some(text) = misfits {
                    self.add_notice(text);
                }
            }
            InsertRow => {
                self.session.insert_rows(sheet, row, rows)?;
            }
            DeleteRow => {
                self.session.delete_rows(sheet, row, rows)?;
            }
            InsertCol => {
                self.session.insert_cols(sheet, col, cols)?;
            }
            DeleteCol => {
                self.session.delete_cols(sheet, col, cols)?;
            }
            Merge => {
                self.session.for_each(&areas, |session, area| {
                    let (r, c, r2, c2) = corners(area);
                    if (r, c) == (r2, c2) {
                        return Err(invalid("Select a range to merge"));
                    }
                    session.merge_cells(sheet, r, c, r2, c2)
                })?;
                // The other areas stay selected.
                let others = self.other_areas().to_vec();
                self.select(r, c, false);
                self.select_others(others);
            }
            Unmerge => self.session.for_each(&areas, |session, area| {
                let (r, c, r2, c2) = corners(area);
                session.unmerge_cells(sheet, r, c, r2, c2)
            })?,
            Direction => self.session.set_sheet_rtl(sheet, !rtl)?,
            SetPrintArea => {
                let areas = self.printed_areas();
                self.session.set_print_area(sheet, &areas)?;
            }
            ClearPrintArea => self.session.set_print_area(sheet, &[])?,
            Freeze => {
                let (rows, cols) = if self.frozen() {
                    (0, 0)
                } else if (r, c) == (0, 0) {
                    (1, 1)
                } else {
                    (r, c)
                };
                self.session.set_freeze_panes(sheet, rows, cols)?;
                self.viewport.scroll_x = 0.;
                self.viewport.scroll_y = 0.;
            }
            Rename => {
                let old = self.session.workbook().sheets[sheet].name.clone();
                self.session
                    .rename_sheet(sheet, w.get_parameter().as_str())?;
                self.audit
                    .rename(&old, &self.session.workbook().sheets[sheet].name);
            }
            DeleteSheet => {
                let old = self.session.workbook().sheets[sheet].name.clone();
                self.session.delete_sheet(sheet)?;
                self.audit.forget(&old);
            }
            AddSheet => {
                let mut n = self.session.workbook().sheets.len() + 1;
                let name = loop {
                    let name = if rtl {
                        format!("ورقة {n}")
                    } else {
                        format!("Sheet{n}")
                    };
                    if self.session.workbook().sheet_index_by_name(&name).is_none() {
                        break name;
                    }
                    n += 1;
                };
                self.sheet = self.session.add_sheet(&name, rtl)?;
            }
            SelectSheet | ShowSheet => {
                let show = action == ShowSheet;
                let index = self
                    .session
                    .workbook()
                    .sheets
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| if show { s.can_unhide() } else { s.is_visible() })
                    .nth(arg as usize)
                    .map(|(i, _)| i)
                    .ok_or_else(|| invalid("Invalid sheet"))?;
                if show {
                    self.session.show_sheet(index)?;
                }
                self.sheet = index;
            }
            Bold | Italic | Align | Format | Fill | Ink | FontSize | FontFamily => {
                let mut patch = StylePatch::default();
                let style = self.style();
                match action {
                    Bold => patch.bold = Some(!style.font.bold),
                    Italic => patch.italic = Some(!style.font.italic),
                    FontFamily => {
                        patch.font_family = Some(Arc::from(
                            *FAMILIES
                                .get(arg as usize)
                                .ok_or_else(|| invalid("Invalid font family"))?,
                        ))
                    }
                    FontSize => patch.font_size_pt = Some(arg as f32),
                    Align => {
                        patch.horizontal_align = Some(
                            *ALIGN
                                .get(arg as usize)
                                .ok_or_else(|| invalid("Invalid alignment"))?,
                        )
                    }
                    Format => {
                        let code = *FORMATS
                            .get(arg as usize)
                            .ok_or_else(|| invalid("Invalid number format"))?;
                        patch.num_fmt_id = Some(0);
                        patch.num_fmt_code = Some((arg != 0).then(|| Arc::from(code)));
                    }
                    Fill | Ink => {
                        let color = *SWATCHES
                            .get(arg as usize)
                            .ok_or_else(|| invalid("Invalid swatch"))?;
                        if action == Fill {
                            patch.fill_color = Some(color);
                        } else {
                            patch.text_color = Some(color);
                        }
                    }
                    _ => unreachable!(),
                }
                self.session.for_each(&areas, |session, area| {
                    let (r, c, r2, c2) = corners(area);
                    session.set_range_style(sheet, r, c, r2, c2, &patch)
                })?;
                if matches!(action, Bold | Italic) {
                    for &area in &areas {
                        let (r, c, y, x) = corners(area);
                        self.record_action(
                            SheetAction::Format {
                                area: [r, c, y, x],
                                bold: patch.bold,
                                italic: patch.italic,
                            },
                            w.get_ui_rtl(),
                        );
                    }
                }
            }
        }
        if matches!(action, DeleteSheet | AddSheet | ShowSheet | Undo | Redo) {
            self.group.clear();
        }
        self.sheet = self.sheet.min(self.session.workbook().sheets.len() - 1);
        if !self.current().is_visible() {
            self.sheet = self
                .session
                .workbook()
                .sheets
                .iter()
                .position(|s| s.is_visible())
                .ok_or_else(|| invalid("Invalid sheet"))?;
        }
        if self.sheet != sheet || action == DeleteSheet {
            self.viewport.selection = Some(SelectionRange::single(0, 0));
            self.viewport.scroll_x = 0.;
            self.viewport.scroll_y = 0.;
        }
        if matches!(action, Undo | Redo) {
            let places = self.places.get(&self.session.revision());
            let place = places.and_then(|p| if action == Undo { p.0 } else { p.1 });
            let sheets = &self.session.workbook().sheets;
            if let Some((sheet, selection)) =
                place.filter(|(i, _)| sheets.get(*i).is_some_and(Sheet::is_visible))
            {
                self.sheet = sheet;
                self.viewport.selection = Some(selection);
            }
        }
        if matches!(
            action,
            Undo | Redo
                | FontSize
                | FontFamily
                | Format
                | Sparkline
                | Checkboxes
                | ActivateControl
                | InsertChart
                | ApplyFilter
                | ClearFilter
                | ReapplyFilter
                | CopyMatching
                | SortRows
                | RemoveDuplicates
                | SplitColumns
                | FlashFill
                | CustomSort
                | InsertCells
                | DeleteCells
                | InsertRow
                | DeleteRow
                | InsertCol
                | DeleteCol
                | Paste
                | FillDown
                | FillRight
                | FillSeries
                | Merge
                | Unmerge
                | Freeze
                | Direction
                | SelectSheet
                | ShowSheet
                | AddSheet
                | DeleteSheet
        ) {
            self.layout = GridLayout::for_editor(self.current());
            if self.sheet != sheet || action == DeleteSheet {
                self.apply_opening_view();
            }
            self.normalize_selection();
        }
        self.reveal();
        if !matches!(action, Undo | Redo) {
            self.remember_place(before);
        }
        Ok(())
    }

    fn apply_opening_view(&mut self) {
        self.views.loaded = None;
        let (zoom, leading, active) = self.current().opening_view();
        if let Some(percent) = zoom {
            self.viewport.zoom = (f32::from(percent) / 100.).clamp(0.5, 2.);
        }
        if let Some((row, col)) = active.or(leading) {
            self.viewport.selection = Some(SelectionRange::single(row, col));
        }
        if let Some((row, col)) = leading {
            // Layout offsets count from the leading edge, including on RTL sheets.
            self.viewport.scroll_x =
                (self.layout.col_offset(col) - self.layout.frozen_width()).max(0.);
            self.viewport.scroll_y =
                (self.layout.row_offset(row) - self.layout.frozen_height()).max(0.);
        } else if active.is_some() {
            self.reveal();
        }
    }

    fn frozen(&self) -> bool {
        let f = &self.current().freeze_panes;
        f.frozen_rows != 0 || f.frozen_cols != 0
    }

    fn normalize_selection(&mut self) {
        // The two sides of a zero-width run map to its nearest visible
        // neighbours, even for an ODS range hiding hundreds of thousands of rows.
        fn nearest(
            index: u32,
            offset: f64,
            at: impl Fn(f64) -> u32,
            hidden: impl Fn(u32) -> bool,
        ) -> Option<u32> {
            if !hidden(index) {
                return Some(index);
            }
            [at(offset + 0.5), at(offset - 0.5)]
                .into_iter()
                .filter(|&i| !hidden(i))
                .min_by_key(|&i| i.abs_diff(index))
        }
        let sheet = self.current();
        let l = &self.layout;
        let row = |r| {
            nearest(
                r,
                l.row_offset(r),
                |y| l.row_at_y(y),
                |i| sheet.is_row_hidden(i),
            )
        };
        let col = |c| {
            nearest(
                c,
                l.col_offset(c),
                |x| l.col_at_x(x),
                |i| sheet.is_col_hidden(i),
            )
        };
        // Whole rows and columns go through merged cells.
        let whole = self.whole(true).is_some() || self.whole(false).is_some();
        let normalize_point = |r: u32, c: u32| -> Option<(u32, u32)> {
            if whole {
                return row(r).zip(col(c));
            }
            if let Some(m) = l.merged_range_at(r, c) {
                let visible_h =
                    l.row_offset(m.end_row.saturating_add(1)) - l.row_offset(m.start_row);
                let visible_w =
                    l.col_offset(m.end_col.saturating_add(1)) - l.col_offset(m.start_col);
                if visible_h > 0.0 && visible_w > 0.0 {
                    return Some((m.start_row, m.start_col));
                }
            }
            let (nr, nc) = row(r).zip(col(c))?;
            if let Some(m) = l.merged_range_at(nr, nc) {
                return Some((m.start_row, m.start_col));
            }
            Some((nr, nc))
        };
        let s = self.selection();
        self.viewport.selection = normalize_point(s.focus_row, s.focus_col).map(|(r, c)| {
            let (ar, ac) = normalize_point(s.anchor_row, s.anchor_col).unwrap_or((r, c));
            SelectionRange {
                anchor_row: ar,
                anchor_col: ac,
                focus_row: r,
                focus_col: c,
            }
        });
    }

    fn select(&mut self, row: u32, col: u32, extend: bool) {
        if !self.session.can_select(self.sheet, row, col) {
            return;
        }
        self.viewport.selection = Some(if extend {
            SelectionRange {
                focus_row: row,
                focus_col: col,
                ..self.selection()
            }
        } else {
            SelectionRange::single(row, col)
        });
        self.normalize_selection();
        self.reveal();
    }

    fn step(&mut self, dr: i32, dc: i32, extend: bool) {
        let s = self.selection();
        let (mut r, mut c) = (s.focus_row, s.focus_col);
        if let Some(m) = self.layout.merged_range_at(r, c) {
            if dr > 0 {
                r = m.end_row;
            } else if dr < 0 {
                r = m.start_row;
            } else if self.current().is_row_hidden(r) {
                let y0 = self.layout.row_offset(m.start_row);
                let y1 = self.layout.row_offset(m.end_row.saturating_add(1));
                if y1 > y0 {
                    let vr = self.layout.row_at_y(y0 + ((y1 - y0) * 0.5).min(0.5));
                    if vr >= m.start_row && vr <= m.end_row && !self.current().is_row_hidden(vr) {
                        r = vr;
                    }
                }
            }
            if dc > 0 {
                c = m.end_col;
            } else if dc < 0 {
                c = m.start_col;
            } else if self.current().is_col_hidden(c) {
                let x0 = self.layout.col_offset(m.start_col);
                let x1 = self.layout.col_offset(m.end_col.saturating_add(1));
                if x1 > x0 {
                    let vc = self.layout.col_at_x(x0 + ((x1 - x0) * 0.5).min(0.5));
                    if vc >= m.start_col && vc <= m.end_col && !self.current().is_col_hidden(vc) {
                        c = vc;
                    }
                }
            }
        }
        r = r.saturating_add_signed(dr).min(MAX_EXCEL_ROWS - 1);
        c = c.saturating_add_signed(dc).min(MAX_EXCEL_COLS - 1);
        if dr != 0 && self.current().is_row_hidden(r) {
            let y = self.layout.row_offset(r);
            r = self.layout.row_at_y(if dr < 0 { y - 0.5 } else { y + 0.5 });
            if self.current().is_row_hidden(r) {
                r = s.focus_row;
            }
        }
        if dc != 0 && self.current().is_col_hidden(c) {
            let x = self.layout.col_offset(c);
            c = self.layout.col_at_x(if dc < 0 { x - 0.5 } else { x + 0.5 });
            if self.current().is_col_hidden(c) {
                c = s.focus_col;
            }
        }
        if let Some(m) = self.layout.merged_range_at(r, c) {
            (r, c) = (m.start_row, m.start_col);
        }
        // Skip non-selectable cells on the way to the next input field.
        if !self.session.can_select(self.sheet, r, c) && !extend {
            let sheet = self.current();
            let target = sheet
                .cells
                .keys()
                .copied()
                .filter(|&(row, col)| {
                    ((dr == 0 && row == r && (if dc > 0 { col > c } else { col < c }))
                        || (dc == 0 && col == c && (if dr > 0 { row > r } else { row < r })))
                        && !sheet.is_row_hidden(row)
                        && !sheet.is_col_hidden(col)
                        && self.session.can_select(self.sheet, row, col)
                })
                .min_by_key(|&(row, col)| row.abs_diff(r) + col.abs_diff(c));
            if let Some((row, col)) = target {
                self.select(row, col, false);
            }
            return;
        }
        self.select(r, c, extend);
    }

    fn populated(&self, r: u32, c: u32) -> bool {
        self.current()
            .get_cell(r, c)
            .is_some_and(|cell| !cell.value.is_empty() || cell.formula.is_some())
    }

    /// The end of the run of filled cells from `at`, or the next filled cell,
    /// or the edge of the sheet: what Ctrl with an arrow key does.
    fn edge(&self, at: (u32, u32), down: bool, forward: bool) -> (u32, u32) {
        let sheet = self.current();
        let (r, c) = at;
        let filled = |cell: &jadawel_core::Cell| !cell.value.is_empty() || cell.formula.is_some();
        let shown = |i: u32| {
            if down {
                !sheet.is_row_hidden(i)
            } else {
                !sheet.is_col_hidden(i)
            }
        };
        let place = |i: u32| if down { (i, c) } else { (r, i) };
        let from = if down { r } else { c };
        let last = if down { MAX_EXCEL_ROWS } else { MAX_EXCEL_COLS } - 1;
        // The filled cells of the line that are shown, going away from `at`.
        let mut line: Box<dyn Iterator<Item = u32>> = match (down, forward) {
            (true, true) => Box::new(
                sheet
                    .cells
                    .scan_range((r.saturating_add(1), 0)..)
                    .filter(|(&(_, k), cell)| k == c && filled(cell))
                    .map(|(&(i, _), _)| i),
            ),
            (true, false) => Box::new(
                sheet
                    .cells
                    .scan_range(..(r, 0))
                    .rev()
                    .filter(|(&(_, k), cell)| k == c && filled(cell))
                    .map(|(&(i, _), _)| i),
            ),
            (false, true) => Box::new(
                sheet
                    .cells
                    .scan_range((r, c.saturating_add(1))..=(r, u32::MAX))
                    .filter(|(_, cell)| filled(cell))
                    .map(|(&(_, i), _)| i),
            ),
            (false, false) => Box::new(
                sheet
                    .cells
                    .scan_range((r, 0)..(r, c))
                    .rev()
                    .filter(|(_, cell)| filled(cell))
                    .map(|(&(_, i), _)| i),
            ),
        };
        let Some(first) = line.by_ref().find(|&i| shown(i)) else {
            return place(if forward { last } else { 0 });
        };
        // Hidden rows and columns between two cells do not break a run.
        let next_to = |a: u32, b: u32| {
            a.abs_diff(b) == 1 || (a.min(b) + 1..a.max(b)).take(100_000).all(|i| !shown(i))
        };
        let mut end = first;
        if self.populated(r, c) && next_to(from, first) {
            for i in line.filter(|&i| shown(i)) {
                if !next_to(end, i) {
                    break;
                }
                end = i;
            }
        }
        place(end)
    }

    fn jump(&mut self, kind: &str, extend: bool) {
        let s = self.selection();
        let (r, c) = (s.focus_row, s.focus_col);
        let rtl = self.current().right_to_left;
        let (_, height) = self.grid_size();
        // Page down shows the row at the foot of the view, and page up undoes it.
        let page = |down: bool| {
            let l = &self.layout;
            let y = l.row_offset(r);
            if down {
                l.row_at_y(y + height).max(r + 1).min(MAX_EXCEL_ROWS - 1)
            } else {
                let top = (y - height).max(0.);
                let row = l.row_at_y(top);
                let row = row + u32::from(l.row_offset(row) < top);
                row.min(r.saturating_sub(1))
            }
        };
        let (row, col) = match kind {
            "home" => (r, 0),
            "end" => {
                let sheet = self.current();
                let last = sheet
                    .cells
                    .range((r, 0)..=(r, u32::MAX))
                    .rev()
                    .map(|(&(_, k), _)| k)
                    .find(|&k| self.populated(r, k) && !sheet.is_col_hidden(k));
                (r, last.unwrap_or(c))
            }
            "first" => (0, 0),
            "last" => {
                let (rows, cols) = self.used_cells();
                (rows.saturating_sub(1), cols.saturating_sub(1))
            }
            "page-up" => (page(false), c),
            "page-down" => (page(true), c),
            "up" => self.edge((r, c), true, false),
            "down" => self.edge((r, c), true, true),
            "left" => self.edge((r, c), false, rtl),
            "right" => self.edge((r, c), false, !rtl),
            _ => (r, c),
        };
        self.select(row, col, extend);
    }

    /// Rows and columns up to the last filled cell of the active sheet.
    fn used_cells(&mut self) -> (u32, u32) {
        let of = (self.session.revision(), self.sheet);
        if let Some((known, size)) = self.used {
            if known == of {
                return size;
            }
        }
        let mut size = (0, 0);
        for (&(r, c), cell) in self.current().cells.scan() {
            if !cell.value.is_empty() || cell.formula.is_some() {
                size = (r + 1, size.1.max(c + 1));
            }
        }
        self.used = Some((of, size));
        size
    }

    /// The width and height of the used area, as the grid lays it out.
    fn used_size(&mut self) -> (f64, f64) {
        let (mut rows, mut cols) = self.used_cells();
        let sheet = self.current();
        let charts = sheet.charts.iter().map(|chart| &chart.anchor);
        for anchor in charts.chain(sheet.images.iter().map(|image| &image.anchor)) {
            let [x, y, w, h] = self.layout.place_of(anchor);
            let next = |index: u32| index.saturating_add(1);
            rows = rows
                .max(next(self.layout.row_at_y(y + h)))
                .min(MAX_EXCEL_ROWS);
            cols = cols
                .max(next(self.layout.col_at_x(x + w)))
                .min(MAX_EXCEL_COLS);
        }
        (self.layout.col_offset(cols), self.layout.row_offset(rows))
    }

    /// Paste at the selection, then select what was pasted.
    fn paste(&mut self, w: &Window, at: (u32, u32, u32, u32), arg: i32) -> Result<()> {
        use jadawel_core::{PasteOperation, PasteOptions};
        let values = arg % 16 == 1;
        self.session.ensure_editable()?;
        let (r, c, r2, c2) = at;
        let arabic = w.get_ui_rtl();
        let say = |en: &'static str, ar: &'static str| if arabic { ar } else { en };
        let mut notices = Vec::new();
        let ToPaste {
            clip,
            cut,
            stale,
            unread,
        } = self.clip_to_paste()?;
        let mut left_in_place = false;
        let mut misfits = None;
        let range = match cut {
            Some(Cut::Done) => return Err(invalid("Nothing to paste.")),
            Some(Cut::Pending { .. }) if arg != 0 => {
                return Err(invalid(
                    "Cut cells move with everything in them. Copy them to paste only their values.",
                ));
            }
            Some(&Cut::Pending {
                sheet,
                range,
                revision,
            }) if revision == self.session.revision() => {
                w.set_moving_cut(true);
                let moved = self.session.move_range(sheet, range, self.sheet, (r, c))?;
                if let Some(copied) = &mut self.copied {
                    copied.cut = Cut::Done;
                }
                moved
            }
            _ if stale && !values => return Err(invalid(STALE_COPY_MESSAGE)),
            cut => {
                left_in_place = matches!(cut, Some(Cut::Pending { .. }));
                // The dialog encodes mode in bits 0–3, operation in 4–6 and the
                // two modifiers in 7–8. Bit 9 distinguishes a special paste from Ctrl+V.
                let options = PasteOptions {
                    mode: match arg % 16 {
                        1 => PasteMode::Values,
                        2 => PasteMode::Formulas,
                        3 => PasteMode::Formats,
                        4 => PasteMode::Notes,
                        5 => PasteMode::Rules,
                        6 => PasteMode::ColumnWidths,
                        7 => PasteMode::FormulasAndNumberFormats,
                        8 => PasteMode::ValuesAndNumberFormats,
                        9 => PasteMode::Link,
                        10 => PasteMode::Picture,
                        _ => PasteMode::All,
                    },
                    operation: match (arg / 16) % 8 {
                        1 => PasteOperation::Add,
                        2 => PasteOperation::Subtract,
                        3 => PasteOperation::Multiply,
                        4 => PasteOperation::Divide,
                        _ => PasteOperation::None,
                    },
                    skip_blanks: arg & 128 != 0,
                    transpose: arg & 256 != 0,
                };
                let clip = if options.mode == PasteMode::Picture {
                    Rc::new(clip.render_snapshot(
                        self.session.workbook().sheets[self.sheet].right_to_left,
                        options.transpose,
                        |wb, view| {
                            self.renderer
                                .render_sheet_png(wb, 0, view, &RenderTheme::light(), 1.)
                                .map_err(|_| invalid("Cannot add a picture to this drawing."))
                        },
                    )?)
                } else {
                    clip
                };
                let area = jadawel_core::model::MergedRange::clamped(r, c, r2, c2);
                let sheet = self.sheet;
                misfits = self.try_here(arabic, |session| {
                    Ok(vec![
                        session.paste_special(sheet, area, &clip, options)?.range,
                    ])
                })?;
                let report = self.session.paste_special(sheet, area, &clip, options)?;
                if report.formulas_as_values > 0 {
                    let (en, ar) = FORMULAS_AS_RESULTS;
                    notices.push(say(en, ar));
                }
                if report.arrays_as_values > 0 {
                    notices.push(say(
                        "Only part of an array formula was copied, so its results were pasted instead.",
                        "نُسخ جزء فقط من صيغة صفيف، فلُصقت نتائجه بدل الصيغة.",
                    ));
                }
                if report.rules_left > 0 {
                    let (en, ar) = RULES_LEFT;
                    notices.push(say(en, ar));
                }
                if report.rules_kept {
                    let (en, ar) = RULES_KEPT;
                    notices.push(say(en, ar));
                }
                if report.entries_left > 0 {
                    let (en, ar) = ENTRIES_LEFT;
                    notices.push(say(en, ar));
                }
                if unread {
                    notices.push(say(
                        "The full copy could not be read, so only what the cells show was pasted, without any formulas.",
                        "تعذّرت قراءة النسخة الكاملة، فلُصق ما تعرضه الخلايا فقط، من دون أي صيغ.",
                    ));
                }
                report.range
            }
        };
        if left_in_place {
            self.keep_cut_cells();
            notices.push(say(
                "The cells were copied and the originals stayed, because the workbook changed after the cut.",
                "لُصقت نسخة من الخلايا وبقي الأصل في مكانه، لأن المصنف تغيّر بعد القص.",
            ));
        }
        if !notices.is_empty() {
            self.notice = Some(notices.join(" "));
        }
        if let Some(text) = misfits {
            self.add_notice(text);
        }
        self.viewport.selection = Some(SelectionRange {
            anchor_row: range.end_row,
            anchor_col: range.end_col,
            focus_row: range.start_row,
            focus_col: range.start_col,
        });
        Ok(())
    }

    /// Cut cells that have not moved yet stay where they are. They can still be pasted.
    fn keep_cut_cells(&mut self) {
        if let Some(copied) = &mut self.copied {
            if matches!(copied.cut, Cut::Pending { .. }) {
                copied.cut = Cut::No;
            }
        }
    }

    /// Say in the status bar which cells the next paste moves.
    fn sync_cut(&self, w: &Window) {
        let cells = match self.copied.as_ref().map(|copied| &copied.cut) {
            Some(&Cut::Pending {
                range, revision, ..
            }) if revision == self.session.revision() => {
                let first = format_cell_ref(range.start_row, range.start_col);
                let last = format_cell_ref(range.end_row, range.end_col);
                if first == last {
                    first
                } else {
                    format!("{first}:{last}")
                }
            }
            _ => String::new(),
        };
        w.set_cut_cells(cells.into());
    }

    fn clip_to_paste(&self) -> Result<ToPaste<'_>> {
        let content = self.clipboard.read().map_err(|error| {
            tracing::warn!(%error, "could not read the clipboard");
            invalid("Could not paste. The clipboard is not available right now.")
        })?;
        let text = content.text.as_deref().filter(|text| !text.is_empty());
        let html = content.html.as_deref();
        if let Some(copied) = &self.copied {
            let still_there = match html {
                Some(html) => {
                    jadawel_core::clipboard::marker_of(html) == Some(copied.marker.as_str())
                }
                None => {
                    let plain = |text: &str| text.replace('\r', "");
                    content.spreadsheet.is_none() && text.map(plain) == Some(plain(&copied.text))
                }
            };
            if still_there {
                let (cells, tables) = self.session.reference_state();
                let clip = &copied.clip;
                let has_formulas = clip.has_formulas() || clip.has_rule_formulas();
                let stale = (cells != copied.references.0 && has_formulas)
                    || (tables != copied.references.1 && clip.has_table_references());
                return Ok(ToPaste {
                    clip: clip.clone(),
                    cut: Some(&copied.cut),
                    stale,
                    unread: false,
                });
            }
        }
        // From the form that keeps the most to the one that keeps the least.
        let xml = content.spreadsheet.as_deref();
        let full = xml.and_then(|xml| Clip::from_xml_spreadsheet(xml, text));
        let unread = full.is_none() && (xml.is_some() || content.spreadsheet_unread);
        full.or_else(|| Clip::from_html(html?, text))
            .or_else(|| Clip::from_text(text?))
            .map(|clip| ToPaste {
                clip: Rc::new(clip),
                cut: None,
                stale: false,
                unread,
            })
            .ok_or_else(|| {
                invalid(if unread {
                    UNREADABLE_COPY_MESSAGE
                } else {
                    "Nothing to paste."
                })
            })
    }

    /// Copy the selection, and remember it as cut if it is to move. Returns what there
    /// is to say about it.
    fn copy(&mut self, arabic: bool, cut: bool) -> Option<String> {
        self.viewport.selection?;
        let whole = match self.copied_block(arabic) {
            Ok(block) => block,
            Err(message) => return Some(message),
        };
        let (mut rows, mut cols) = whole.clone();
        let up_to = |lines: &mut Vec<std::ops::RangeInclusive<u32>>, last: u32| {
            for lines in lines {
                let from = *lines.start();
                *lines = from..=last.max(from).min(*lines.end());
            }
        };
        let count = |lines: &[std::ops::RangeInclusive<u32>]| -> u64 {
            let counts = lines.iter().map(|l| u64::from(l.end() - l.start()) + 1);
            counts.sum()
        };
        if count(&rows) * count(&cols) > COPY_CELLS as u64 {
            // Whole rows and columns are mostly empty.
            let used = self.used_cells();
            up_to(&mut rows, used.0.saturating_sub(1));
            up_to(&mut cols, used.1.saturating_sub(1));
        }
        let book = self.session.workbook();
        // Whole rows and columns end with the last filled cell.
        let sheet = self.current();
        if self.whole(true).is_some() {
            up_to(&mut rows, sheet.max_row);
        }
        if self.whole(false).is_some() {
            up_to(&mut cols, sheet.max_col);
        }
        let export = sheet.areas_to_tsv(&rows, &cols, book, COPY_CELLS, COPY_BYTES);
        if cut && export.truncated {
            return Some(
                if arabic {
                    "التحديد كبير جدًا ولا يمكن قصّه. حدّد عددًا أقل من الخلايا."
                } else {
                    "The selection is too large to cut. Select fewer cells."
                }
                .into(),
            );
        }
        let mut copied = None;
        let result = if export.truncated {
            self.clipboard.set_text(&export.text)
        } else {
            // What is pasted here also clears cells next to whole rows and columns.
            let clip = Clip::copy_areas(book, sheet, &whole.0, &whole.1);
            let marker = copy_marker();
            let small = count(&rows) * count(&cols) <= COPY_TABLE_CELLS;
            let result = if small {
                let html = if (&rows, &cols) == (&whole.0, &whole.1) {
                    clip.to_html(book, &marker)
                } else {
                    Clip::copy_areas(book, sheet, &rows, &cols).to_html(book, &marker)
                };
                self.clipboard.set_table(&export.text, &html)
            } else {
                self.clipboard.set_text(&export.text)
            };
            copied = Some(Copied {
                marker,
                text: export.text,
                clip: Rc::new(clip),
                references: self.session.reference_state(),
                cut: if cut {
                    // Only one area can be cut.
                    let (r1, c1, r2, c2) = self.selected_cells();
                    Cut::Pending {
                        sheet: self.sheet,
                        range: jadawel_core::model::MergedRange::clamped(r1, c1, r2, c2),
                        revision: self.session.revision(),
                    }
                } else {
                    Cut::No
                },
            });
            result
        };
        if result.is_ok() {
            self.copied = copied;
            self.forget_copied_chart();
        }
        if let Err(error) = result {
            tracing::warn!(%error, "could not copy the selection");
            return Some(
                match (cut, arabic) {
                    (true, true) => "تعذّر القص. الحافظة غير متاحة الآن.",
                    (true, false) => "Could not cut. The clipboard is not available right now.",
                    (false, true) => "تعذّر النسخ. الحافظة غير متاحة الآن.",
                    (false, false) => "Could not copy. The clipboard is not available right now.",
                }
                .into(),
            );
        }
        let (rows, cols) = (export.rows_exported, export.cols_exported);
        export.truncated.then(|| {
            if arabic {
                format!("التحديد كبير جدًا، فنُسخ جزء منه فقط: {rows} × {cols}.")
            } else {
                format!("The selection is too large. Only {rows} × {cols} cells were copied.")
            }
        })
    }

    /// Search the active sheet for `query`. An empty query ends the search.
    fn find(&mut self, w: &Window, query: &str) {
        if let Err(error) = self.commit_here(w) {
            self.finish(w, Err(error));
            return;
        }
        w.global::<crate::FindBar>().set_result("".into());
        self.begin_find(query, replace::options(w));
        self.continue_find(w, true);
        self.finish(w, Ok(()));
    }

    fn begin_find(&mut self, query: &str, options: jadawel_core::model::FindOptions) {
        self.find_timer.stop();
        self.viewport.find_matches.clear();
        self.viewport.current_find_match = None;
        self.search = (!query.is_empty()).then(|| Search {
            query: query.to_owned(),
            options,
            matcher: FindMatcher::with(query, options),
            of: (self.session.revision(), self.sheet),
            cursor: None,
            current: 0,
            done: false,
            capped: false,
            from: self.viewport.selection,
            landed: None,
        });
    }

    /// Scan for one turn. The rest of a large sheet follows on a timer, so
    /// typing and scrolling go on meanwhile. `select` goes to the first match.
    fn continue_find(&mut self, w: &Window, select: bool) {
        let Some(mut search) = self.search.take() else {
            w.set_find_status("".into());
            return;
        };
        let started = Instant::now();
        let before = self.viewport.find_matches.len();
        while !search.done {
            let (hits, next) = self.current().find_cells_batch_with(
                &mut search.matcher,
                self.session.workbook(),
                search.cursor,
                FIND_BATCH_CELLS,
            );
            let found = &mut self.viewport.find_matches;
            let room = MAX_FIND_MATCHES - found.len();
            search.capped = hits.len() > room;
            found.extend(hits.into_iter().take(room));
            search.cursor = next;
            search.done = search.capped || next.is_none();
            if started.elapsed() >= FIND_TURN {
                break;
            }
        }
        let first = (before == 0)
            .then(|| self.viewport.find_matches.first().copied())
            .flatten();
        if let Some((r, c)) = first {
            self.viewport.current_find_match = Some((r, c));
            if select && self.viewport.selection == search.from {
                self.select(r, c, false);
                search.landed = self.viewport.selection;
            }
        }
        if search.done {
            self.find_timer.stop();
        } else if !self.find_timer.running() {
            let (weak, model) = (w.as_weak(), self.this.clone());
            let turn = move || {
                if let (Some(w), Some(e)) = (weak.upgrade(), model.upgrade()) {
                    let mut e = e.borrow_mut();
                    // Never take the cell away from someone who is typing.
                    let select =
                        select && !w.get_inline_edit() && w.get_draft() == w.get_original();
                    let before = e.viewport.find_matches.len();
                    e.continue_find(&w, select);
                    if before == 0 && select && !e.viewport.find_matches.is_empty() {
                        e.sync(&w);
                    } else if before != e.viewport.find_matches.len() {
                        e.paint(&w);
                    }
                }
            };
            self.find_timer
                .start(slint::TimerMode::Repeated, Duration::from_millis(1), turn);
        }
        self.search = Some(search);
        self.show_find_status(w);
    }

    fn show_find_status(&self, w: &Window) {
        let Some(search) = &self.search else {
            w.set_find_status("".into());
            return;
        };
        let total = self.viewport.find_matches.len();
        let current = if total == 0 { 0 } else { search.current + 1 };
        // More may follow while the sheet is still being read.
        let more = if search.done && !search.capped {
            ""
        } else {
            "+"
        };
        w.set_find_status(format!("{current} / {total}{more}").into());
    }

    fn find_step(&mut self, w: &Window, forward: bool) {
        if let Err(error) = self.commit_here(w) {
            self.finish(w, Err(error));
            return;
        }
        // The edit may have changed what matches.
        self.refresh_find(w);
        let selected = self.selection();
        let cell = (selected.focus_row, selected.focus_col);
        // At either end, the search goes on in the other sheets.
        let landed = self.search.as_ref().filter(|s| s.landed == Some(selected));
        let landed = landed.map(|search| search.current);
        let before = |found: &[(u32, u32)]| match (landed, forward) {
            (Some(at), true) => found.len().saturating_sub(at + 1),
            (Some(at), false) => at,
            (None, true) => found.len() - found.partition_point(|&at| at <= cell),
            (None, false) => found.partition_point(|&at| at < cell),
        };
        if self.search.as_ref().is_some_and(|search| search.done)
            && before(&self.viewport.find_matches) == 0
            && self.find_in_other_sheets(w, forward)
        {
            self.finish(w, Ok(()));
            return;
        }
        let found = &self.viewport.find_matches;
        let total = found.len();
        if let Some(search) = self.search.as_mut().filter(|_| total > 0) {
            // The place before or after the selected cell. Matches are in order.
            let next = if search.landed == Some(selected) {
                search.current + if forward { 1 } else { total - 1 }
            } else if forward {
                found.partition_point(|&at| at <= cell)
            } else {
                found.partition_point(|&at| at < cell) + total - 1
            };
            search.current = next % total;
            let (r, c) = found[search.current];
            self.viewport.current_find_match = Some((r, c));
            self.select(r, c, false);
            if let Some(search) = &mut self.search {
                search.landed = self.viewport.selection;
            }
            self.show_find_status(w);
        }
        self.finish(w, Ok(()));
    }

    /// Search again after an edit or on another sheet, leaving the selection.
    fn refresh_find(&mut self, w: &Window) {
        let now = (self.session.revision(), self.sheet);
        let Some(search) = self.search.as_ref().filter(|s| s.of != now) else {
            return;
        };
        let (query, options) = (search.query.clone(), search.options);
        self.begin_find(&query, options);
        self.continue_find(w, false);
        let selected = self.selection();
        let cell = (selected.focus_row, selected.focus_col);
        let found = &self.viewport.find_matches;
        if let Some(search) = self.search.as_mut().filter(|_| !found.is_empty()) {
            // The match in the selected cell, or the one the next step goes to.
            search.current = found.partition_point(|&at| at < cell) % found.len();
            self.viewport.current_find_match = Some(found[search.current]);
            self.show_find_status(w);
        }
    }

    fn grid_size(&self) -> (f64, f64) {
        let v = &self.viewport;
        (
            f64::from(
                v.width / v.zoom
                    - if v.show_headers {
                        self.layout.header_col_width()
                    } else {
                        0.
                    },
            )
            .max(1.),
            f64::from(
                v.height / v.zoom
                    - if v.show_headers {
                        self.layout.header_row_height()
                    } else {
                        0.
                    },
            )
            .max(1.),
        )
    }

    fn reveal(&mut self) {
        fn offset(old: f64, lo: f64, hi: f64, frozen: f64, size: f64) -> f64 {
            if lo < frozen {
                old
            } else {
                old.max(hi - size).min(lo - frozen).max(0.)
            }
        }
        let s = self.selection();
        let (width, height) = self.grid_size();
        let l = &self.layout;
        let v = &mut self.viewport;
        let (r_lo, r_hi, c_lo, c_hi) = if let Some(m) = l.merged_range_at(s.focus_row, s.focus_col)
        {
            (
                l.row_offset(m.start_row),
                l.row_offset(m.end_row.saturating_add(1)),
                l.col_offset(m.start_col),
                l.col_offset(m.end_col.saturating_add(1)),
            )
        } else {
            (
                l.row_offset(s.focus_row),
                l.row_offset(s.focus_row + 1),
                l.col_offset(s.focus_col),
                l.col_offset(s.focus_col + 1),
            )
        };
        v.scroll_x = offset(v.scroll_x, c_lo, c_hi, l.frozen_width(), width);
        v.scroll_y = offset(v.scroll_y, r_lo, r_hi, l.frozen_height(), height);
    }

    /// Whether the workbook has changes that are not in its file, or not yet where it is
    /// shared.
    fn has_changes(&self) -> bool {
        #[cfg(feature = "cloud")]
        if self
            .cloud
            .as_ref()
            .is_some_and(|shared| !shared.can_close())
        {
            return true;
        }
        self.session.is_dirty()
    }

    /// An error if the edits are held, and only then.
    fn tell_held(&self) -> Result<()> {
        if self.session.ensure_complete().is_ok() {
            self.session.ensure_editable()?;
        }
        Ok(())
    }

    /// Show the calculation options that the workbook has.
    fn sync_calculation(&self, w: &Window) {
        use jadawel_core::calculation::Mode;
        let c = self.session.workbook().calculation;
        w.set_calculation_mode(match c.mode {
            Mode::Automatic => 0,
            Mode::AutoNoTable => 1,
            Mode::Manual => 2,
        });
        w.set_iteration(c.iterate);
        w.set_iteration_count(c.count.to_string().into());
        w.set_iteration_delta(c.delta.to_string().into());
        w.set_precision_shown(!c.full_precision);
    }

    fn sync_revision(&mut self, w: &Window) {
        use jadawel_core::calculation::Mode;
        #[cfg(feature = "cloud")]
        self.capture_commit();
        // In the open dialog they are what somebody chooses, until its button.
        if w.get_dialog() != "calculation" {
            self.sync_calculation(w);
        }
        let wb = self.session.workbook();
        let c = wb.calculation;
        let ar = w.get_ui_rtl();
        let mut note = String::new();
        if wb.needs_calculation && c.mode == Mode::Manual {
            note.push_str(if ar { "احسب · " } else { "Calculate · " });
        }
        if !wb.circular_path.is_empty() {
            let path = wb
                .circular_path
                .iter()
                .take(32)
                .map(|&(s, r, col)| {
                    let address =
                        format!("{}{}", jadawel_core::model::col_index_to_name(col), r + 1);
                    if s == self.sheet {
                        address
                    } else {
                        format!("{}!{address}", wb.sheets[s].name)
                    }
                })
                .collect::<Vec<_>>()
                .join(" -> ");
            note.push_str(if ar {
                "مرجع دائري "
            } else {
                "Circular reference "
            });
            note.push_str(&format!("\u{2066}{path}\u{2069} · "));
        }
        w.set_calculation_note(note.into());
        let report = self.session.recalc_report();
        w.set_recalc_incomplete(report.incomplete());
        w.set_unsupported_formulas(report.unsupported_cells != 0);
        w.set_history_limited(self.session.revision() != 0 && !self.session.can_undo());
        w.set_dirty(self.has_changes());
        w.set_can_undo(self.session.can_undo());
        w.set_can_redo(self.session.can_redo());
    }

    fn sync(&mut self, w: &Window) {
        // Whatever was typed is done.
        self.forget_pick(w);
        self.clear_help(w);
        self.adds_up = false;
        self.home = None;
        w.set_home_cell("".into());
        w.set_writes_formula(false);
        self.refresh_find(w);
        self.layout.set_rules(self.session.rules(self.sheet));
        self.sync_rules(w);
        self.sync_entries(w);
        self.sync_old_results(w);
        self.sync_audit(w);
        self.sync_revision(w);
        self.sync_cut(w);
        self.sync_brush(w);
        self.sync_areas(w);
        self.sync_name(w);
        self.sync_charts(w);
        self.sync_slicers(w);
        let areas = match self.viewport.selection {
            Some(_) => self.selected_areas(),
            None => Vec::new(),
        };
        let sheet = self.current();
        let book = self.session.workbook();
        w.set_no_visible_cells(self.viewport.selection.is_none());
        w.set_read_only(
            self.viewport.selection.is_none() || self.session.ensure_editable().is_err(),
        );
        w.set_filter_active(sheet.has_filter());
        w.set_filter_preserved(sheet.auto_filter.as_ref().is_some_and(|f| {
            f.is_preserved()
                || (f.range.end_row - f.range.start_row) as usize
                    > jadawel_core::edit::MAX_RANGE_EDIT_CELLS
        }));
        w.set_sheet_rtl(sheet.right_to_left);
        w.set_frozen(self.frozen());
        w.set_active_sheet(
            book.sheets[..self.sheet]
                .iter()
                .filter(|s| s.is_visible())
                .count() as i32,
        );
        w.set_very_hidden(
            book.sheets
                .iter()
                .any(|s| !s.is_visible() && !s.can_unhide()),
        );
        w.set_hidden_sheets(ModelRc::from(Rc::new(VecModel::from(
            book.sheets
                .iter()
                .filter(|s| s.can_unhide())
                .map(|s| SharedString::from(s.name.as_str()))
                .collect::<Vec<_>>(),
        ))));
        self.sync_sheet_tools(w);
        w.set_sheet_name(sheet.name.as_str().into());
        w.set_sheet_protected(sheet.protected);
        w.set_book_protected(self.session.structure_protected());
        let summary = sheet
            .charts
            .iter()
            .take(16)
            .map(|ch| {
                let kind = charts::kind_name(ch.kind, w.get_ui_rtl());
                let anchor = format_cell_ref(ch.anchor.from_row, ch.anchor.from_col);
                format!(
                    "{kind} {} ({anchor})",
                    ch.display_title(book, sheet).unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join(" · ");
        let pictures = self.picture_summary(w.get_ui_rtl());
        let both = [summary, pictures].into_iter().filter(|s| !s.is_empty());
        w.set_chart_summary(both.collect::<Vec<_>>().join(" · ").into());
        // Preserve the existing sheet list and its scroll position on cell edits.
        let names = w.get_sheets();
        if names.row_count() != book.sheets.iter().filter(|s| s.is_visible()).count()
            || book
                .sheets
                .iter()
                .filter(|s| s.is_visible())
                .enumerate()
                .any(|(i, sheet)| names.row_data(i).as_deref() != Some(sheet.name.as_str()))
        {
            w.set_sheets(ModelRc::from(Rc::new(VecModel::from(
                book.sheets
                    .iter()
                    .filter(|s| s.is_visible())
                    .map(|s| SharedString::from(s.name.as_str()))
                    .collect::<Vec<_>>(),
            ))));
        }
        let (r, c) = self.active();
        let control = self
            .viewport
            .selection
            .and_then(|_| sheet.control(book, r, c, false));
        w.set_control_list(control.as_ref().is_some_and(|s| s.is_list()));
        w.set_control_en(
            control
                .as_ref()
                .map(|s| s.announcement(false))
                .unwrap_or_default()
                .into(),
        );
        w.set_control_ar(
            control
                .as_ref()
                .map(|s| s.announcement(true))
                .unwrap_or_default()
                .into(),
        );
        w.set_merged(self.layout.merged_range_at(r, c).is_some());
        let look = self.viewport.selection.and(self.layout.look(book, r, c));
        let icon = look.as_ref().and_then(|look| look.icon);
        let (place, count) = icon.map_or((0, 0), |icon| icon.place);
        self.sync_sparkline(w);
        w.set_rule_icon(place.into());
        w.set_rule_icons(count.into());
        let bar = look.as_ref().and_then(|look| look.bar);
        w.set_rule_bar_percent(
            bar.map_or(-1, |bar| ((bar.to - bar.from).abs() * 100.).round() as i32),
        );
        w.set_by_rule(look.is_some());
        let old = self.viewport.selection;
        let external = old.and_then(|_| self.external_call(r, c, w.get_ui_rtl()));
        let (note, address) = external.unzip();
        w.set_picture_address(address.flatten().unwrap_or_default().into());
        let old = note.or_else(|| old.and_then(|_| self.old_note(r, c, w.get_ui_rtl())));
        w.set_old_note(old.unwrap_or_default().into());
        let pivot = self
            .viewport
            .selection
            .and_then(|_| book.pivot_ranges(sheet).find(|area| area.contains(r, c)));
        w.set_pivot_editable(
            pivot.is_some() && self.session.pivot_layout(self.sheet, r, c).is_some(),
        );
        w.set_pivot_range(
            pivot
                .map(|area| {
                    format!(
                        "{}:{}",
                        format_cell_ref(area.start_row, area.start_col),
                        format_cell_ref(area.end_row, area.end_col)
                    )
                })
                .unwrap_or_default()
                .into(),
        );
        w.set_discussion(
            self.viewport
                .selection
                .and_then(|_| book.cell_comment(self.sheet, r, c))
                .unwrap_or_default()
                .into(),
        );
        self.sync_narrow_note(w);
        let filled = self.viewport.selection.and_then(|_| sheet.filled_by(r, c));
        let from = filled.filter(|area| (area.start_row, area.start_col) != (r, c));
        w.set_filled_from(
            from.map(|area| format_cell_ref(area.start_row, area.start_col))
                .unwrap_or_default()
                .into(),
        );
        w.set_address(if self.viewport.selection.is_some() {
            format_cell_ref(r, c).into()
        } else {
            "".into()
        });
        let statistics = statistics(book, sheet, &areas);
        w.set_selection_sum(statistics.sum);
        w.set_selection_average(statistics.average);
        w.set_selection_smallest(statistics.smallest);
        w.set_selection_largest(statistics.largest);
        w.set_count(statistics.count);
        let raw = self
            .viewport
            .selection
            .and_then(|_| sheet.get_cell(r, c))
            .map(|cell| {
                if sheet.hides_formula(book, cell) {
                    String::new()
                } else if let Some(picture) = cell.picture() {
                    pictures::told(picture, w.get_ui_rtl())
                } else if cell.formula.is_some() || matches!(cell.value, CellValue::Number(_)) {
                    book.input_text(cell)
                } else {
                    let text = cell.value.to_plain_string();
                    let is_text = matches!(cell.value, CellValue::Text(_) | CellValue::RichText(_));
                    // Keep the leading `'`, or editing the text would turn it into a
                    // formula or a number.
                    if is_text
                        && (book.style(cell.style_id).quote_prefix
                            || book.text_needs_quote_prefix(&text))
                    {
                        format!("'{text}")
                    } else {
                        text
                    }
                }
            })
            .unwrap_or_default();
        w.set_draft(raw.as_str().into());
        w.set_original(raw.into());
        let picture = sheet.get_cell(r, c).and_then(|cell| cell.picture());
        w.set_display_value(if self.viewport.selection.is_some() {
            match picture {
                Some(picture) => pictures::told(picture, w.get_ui_rtl()).into(),
                None => shown_text(book, self.sheet, r, c).into(),
            }
        } else {
            "".into()
        });
        let error = match sheet.get_cell(r, c).map(|cell| &cell.value) {
            Some(CellValue::Error(error))
                if self.viewport.selection.is_some() && picture.is_none() =>
            {
                error.as_str()
            }
            _ => "",
        };
        w.set_cell_error(error.into());
        w.set_zoom((self.viewport.zoom * 100.).round() as i32);
        let style = self.style();
        w.set_bold(style.font.bold);
        w.set_italic(style.font.italic);
        w.set_font_points(style.font.size_pt.round() as i32);
        w.set_font_name(style.font.family.as_ref().into());
        w.set_fill(swatch_index(style.fill.background));
        w.set_ink(swatch_index(style.font.color));
        w.set_alignment(
            ALIGN
                .iter()
                .position(|a| *a == style.alignment.horizontal)
                .unwrap_or(0) as i32,
        );
        let code = self.format_code();
        w.set_format_index(
            FORMATS
                .iter()
                .position(|f| *f == code)
                .unwrap_or(FORMATS.len()) as i32,
        );
        self.sync_format(w);
        self.sync_sizes(w);
        self.sync_table(w);
        self.viewport.filled = filled;
        self.drop_needless_copy(w);
        self.paint(w);
    }

    /// Where the active cell starts and ends on the sheet, from top to bottom.
    fn active_rows(&self) -> (f64, f64) {
        let s = self.selection();
        let merged = self.layout.merged_range_at(s.focus_row, s.focus_col);
        let (first, last) = merged.map_or((s.focus_row, s.focus_row), |m| (m.start_row, m.end_row));
        let end = self.layout.row_offset(last.saturating_add(1));
        (self.layout.row_offset(first), end)
    }

    fn paint(&mut self, w: &Window) {
        let (top, bottom) = self.active_rows();
        let (old, at) = (self.grid_size().1, self.viewport.scroll_y);
        let was_seen = bottom > at && top < at + old;
        self.size_panes(w);
        let (width, height) = self.grid_size();
        // A message under the grid makes it lower. The active cell stays on the screen.
        if was_seen && height < old && top >= self.layout.frozen_height() {
            self.viewport.scroll_y = at.max(bottom - height);
        }
        let (used_w, used_h) = self.used_size();
        let s = self.selection();
        self.layout.set_rules(self.session.rules(self.sheet));
        let old = &self.session.recalc_report().old_results;
        self.layout.set_old_results(self.sheet, old);
        let preview = self.chart_preview();
        let l = &self.layout;
        let v = &mut self.viewport;
        v.scroll_x = v.scroll_x.clamp(0., (l.total_width() - width).max(0.));
        v.scroll_y = v.scroll_y.clamp(0., (l.total_height() - height).max(0.));
        // Scrolled past the last filled cell, the bar still ends at the view.
        let bar = |used: f64, view: f64, at: f64| {
            let whole = used.max(at + view);
            let ratio = if whole > view {
                at / (whole - view)
            } else {
                0.
            };
            ((view / whole) as f32, ratio as f32)
        };
        let (thumb_x, ratio_x) = bar(used_w, width, v.scroll_x);
        let (thumb_y, ratio_y) = bar(used_h, height, v.scroll_y);
        w.set_thumb_x(thumb_x);
        w.set_thumb_y(thumb_y);
        w.set_scroll_x_ratio(ratio_x);
        w.set_scroll_y_ratio(ratio_y);
        let book = self.session.workbook();
        let sheet = &book.sheets[self.sheet];
        let (raw_x, raw_y, raw_w, raw_h) =
            if let Some(m) = l.merged_range_at(s.focus_row, s.focus_col) {
                let x0 = l.col_offset(m.start_col);
                let y0 = l.row_offset(m.start_row);
                let w0 = (l.col_offset(m.end_col.saturating_add(1)) - x0) as f32;
                let h0 = (l.row_offset(m.end_row.saturating_add(1)) - y0) as f32;
                (x0, y0, w0, h0)
            } else {
                (
                    l.col_offset(s.focus_col),
                    l.row_offset(s.focus_row),
                    sheet.col_width_px(s.focus_col),
                    sheet.row_height_px(s.focus_row),
                )
            };
        let x = (if v.show_headers {
            l.header_col_width()
        } else {
            0.
        } + (raw_x
            - if raw_x < l.frozen_width() {
                0.
            } else {
                v.scroll_x
            }) as f32)
            * v.zoom;
        let y = (if v.show_headers {
            l.header_row_height()
        } else {
            0.
        } + (raw_y
            - if raw_y < l.frozen_height() {
                0.
            } else {
                v.scroll_y
            }) as f32)
            * v.zoom;
        let cell_width = (raw_w * v.zoom).max(64.).min(v.width);
        let edge = x + raw_w * v.zoom;
        w.set_series_x(if sheet.right_to_left {
            v.width - edge
        } else {
            edge
        });
        w.set_series_y(y + raw_h * v.zoom);
        w.set_cell_width(cell_width);
        w.set_cell_height((raw_h * v.zoom).max(24.));
        w.set_cell_x(if sheet.right_to_left {
            v.width - x - cell_width
        } else {
            x
        });
        w.set_cell_y(y);
        let mut dl = l.build_display_list_with_preview(
            book,
            sheet,
            v,
            self.renderer.shaper(),
            preview.as_ref(),
        );
        let buttons = dl
            .outline
            .iter()
            .filter(|m| !m.symbol.is_empty())
            .map(|m| {
                let (axis, ar) = if m.columns {
                    ("columns", "الأعمدة")
                } else {
                    ("rows", "الصفوف")
                };
                let (action, en, verb, n) = match m.symbol.as_str() {
                    "+" => ("expand", "Show detail", "إظهار التفاصيل", m.index + 1),
                    "−" => ("collapse", "Hide detail", "إخفاء التفاصيل", m.index + 1),
                    _ => ("level", "Level", "المستوى", m.index),
                };
                crate::OutlineButton {
                    px: m.rect.x,
                    py: m.rect.y,
                    span: m.rect.w,
                    tall: m.rect.h,
                    action: format!("{action}-{}", if m.columns { "cols" } else { "rows" }).into(),
                    target: m.index.to_string().into(),
                    en: format!("{en} {axis} {n}").into(),
                    ar: format!("{verb} {ar} {n}").into(),
                }
            })
            .collect::<Vec<_>>();
        w.set_outline_buttons(ModelRc::from(Rc::new(VecModel::from(buttons))));
        self.audit.draw(self.sheet, l, v, &mut dl);
        self.category_hints = jadawel_render::category_hints(&dl);
        self.cut_numbers.clone_from(&dl.cut_numbers);
        self.sync_narrow_note(w);
        self.place_entries(w);
        self.sync_chart_box(w);
        w.set_chart_hover("".into());
        let pixmap = self.renderer.render(
            &dl,
            &RenderTheme {
                arabic: w.get_ui_rtl(),
                ..editor_theme(w.get_page_dark(), w.get_page_shade())
            },
            w.window().scale_factor(),
        );
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(pixmap.width(), pixmap.height());
        buffer.make_mut_bytes().copy_from_slice(pixmap.data());
        w.set_grid_image(Image::from_rgba8_premultiplied(buffer));
        w.set_frame_truncated(dl.cells_truncated || l.merges_truncated());
        self.paint_views(w);
    }
}

// Index zero restores automatic ink / no fill.
const SWATCHES: [Option<Color>; 7] = [
    None,
    Some(Color::rgb(8, 8, 8)),
    Some(Color::rgb(38, 134, 235)),
    Some(Color::rgb(63, 143, 82)),
    Some(Color::rgb(227, 116, 53)),
    Some(Color::rgb(231, 240, 253)),
    Some(Color::rgb(232, 244, 232)),
];
fn swatch_index(color: Option<Color>) -> i32 {
    SWATCHES
        .iter()
        .position(|c| *c == color)
        .map_or(-1, |i| i as i32)
}

fn editor_theme(dark: bool, shade: i32) -> RenderTheme {
    // Share the dark pages with the other apps. Keep the chart accent independent.
    let page = super::dark_page_theme(shade);
    let gray = |light, night| {
        let v = if dark { night } else { light };
        Color::rgb(v, v, v)
    };
    let pick = |light: Color, night: Color| if dark { night } else { light };
    let blue = Color::rgb(38, 134, 235);
    RenderTheme {
        paper: pick(Color::rgb(255, 255, 255), page.paper),
        header_bg: pick(Color::rgb(245, 247, 250), Color::rgb(33, 37, 45)),
        header_ink: pick(Color::rgb(75, 85, 99), Color::rgb(155, 167, 182)),
        header_border: pick(Color::rgb(220, 226, 234), Color::rgb(51, 57, 67)),
        gridline: pick(Color::rgb(232, 232, 232), page.gridline),
        ink: pick(Color::rgb(8, 8, 8), page.ink),
        header_selected_bg: pick(Color::rgb(214, 246, 235), Color::rgb(23, 57, 49)),
        header_selected_ink: pick(Color::rgb(0, 99, 70), Color::rgb(121, 236, 194)),
        accent: blue,
        hyperlink: pick(blue, page.hyperlink),
        selection_fill: Color::rgba(SELECTION.r, SELECTION.g, SELECTION.b, 31),
        freeze_divider: gray(136, 158),
        ..if dark {
            RenderTheme::dark()
        } else {
            RenderTheme::light()
        }
    }
}

#[cfg(test)]
mod arabic_text_tests {
    use super::*;

    #[test]
    fn editor_format_brackets_are_excel_compatible() {
        let demo = crate::demo_workbook();
        let custom = demo
            .styles
            .iter()
            .filter_map(|style| style.num_fmt_code.as_deref());
        for code in FORMATS.into_iter().chain(custom) {
            for token in code.split('[').skip(1) {
                let (name, _) = token.split_once(']').expect("closed format token");
                assert!(matches!(name, "$-1170000" | "$-1170401" | "Red"), "{code}");
            }
        }
    }

    #[test]
    fn what_is_lost_twice_is_named_once() {
        use jadawel_core::losses::LossKind;
        let demo = crate::demo_workbook();
        let missing = [LossKind::Signature, LossKind::Links, LossKind::Drawings];
        let text = crate::loss_text::for_copy(&demo, ExcelKind::Xlsx, &missing, false);
        assert_eq!(text.matches("Pictures, charts").count(), 1, "{text}");
        assert_eq!(text.matches("Links in cells").count(), 1, "{text}");
        assert_eq!(text.matches("digital signature").count(), 1, "{text}");
        let same = crate::loss_text::for_replacing(&demo, ExcelKind::Xlsx, &missing, false);
        assert_eq!(same.matches("Pictures, charts").count(), 1, "{same}");
        assert_eq!(same.matches("Links in cells").count(), 1, "{same}");
    }

    #[test]
    fn omissions_and_errors_keep_ascii_digits_and_parity() {
        let demo = crate::demo_workbook();
        let en = crate::loss_text::for_copy(&demo, ExcelKind::Xlsx, &[], false);
        let ar = crate::loss_text::for_copy(&demo, ExcelKind::Xlsx, &[], true);
        assert!(
            en.contains("XLSX") && en.contains("Pictures") && !en.contains("Links in cells"),
            "en={en}"
        );
        assert!(
            ar.contains("XLSX") && ar.contains("صور") && !ar.contains("الروابط في الخلايا"),
            "ar={ar}"
        );

        let undo_err = JadawelError::MalformedContent("Undo unavailable".into());
        let ar_undo = editor_error(&undo_err, true);
        for (message, arabic) in [
            (
                jadawel_core::edit::PIVOT_MESSAGE,
                "هذه الخلايا جزء من جدول محوري",
            ),
            (jadawel_core::edit::IN_TABLE_MESSAGE, "لا يوضع المجموع"),
            (jadawel_core::edit::SHEET_END_MESSAGE, "ينتهي الجدول"),
        ] {
            let error = JadawelError::MalformedContent(message.into());
            assert!(editor_error(&error, true).starts_with(arabic));
            assert_eq!(editor_error(&error, false), message);
        }
        assert!(
            ar_undo.contains("128") && ar_undo.contains("16 MiB"),
            "ar={ar_undo}"
        );

        let name_err = JadawelError::MalformedContent("sheet name invalid".into());
        let ar_name = editor_error(&name_err, true);
        assert!(
            ar_name.contains("1") && ar_name.contains("31"),
            "ar={ar_name}"
        );

        let opaque_err = JadawelError::MalformedContent(format!(
            "{} (Sales_2) that cannot be updated safely.",
            jadawel_core::edit::OPAQUE_TABLE_COLLISION_PREFIX
        ));
        let en_opaque = editor_error(&opaque_err, false);
        let ar_opaque = editor_error(&opaque_err, true);
        assert!(en_opaque.contains("Sales_2"), "en={en_opaque}");
        assert!(
            ar_opaque.contains("Sales_2") && ar_opaque.contains("جدول"),
            "ar={ar_opaque}"
        );
    }
}

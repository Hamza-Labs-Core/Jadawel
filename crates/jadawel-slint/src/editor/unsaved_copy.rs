// SPDX-License-Identifier: MPL-2.0
//! Copies of unsaved work, for when the window does not get to close: the app or the
//! computer stops, or the session ends. The next start offers them. The Kit keeps the files
//! and makes them beside the window's thread; this says what is in them.
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};

use jadawel_core::losses::LossKind;
use jadawel_core::recovery as copy;
use jadawel_core::SourceFormat;
use maktab_kit::recovery::{self, About, Failure, Found, Kind, Made, Recovered, Recovery, State};

use super::*;
use crate::{loss_text, RecoveredAnswer};

/// The copies are Excel files. The format goes up when an older version of Jadawel could
/// not read them. Every version reads those of all older ones.
const KIND: Kind = Kind {
    extension: "xlsx",
    format: 1,
};
/// Between two looks at whether there is something to copy.
const ROUND: Duration = Duration::from_secs(2);
/// Prefer an idle moment so the copy rarely overlaps the next edit,
/// but not for more than this many rounds.
const ROUNDS_WITHOUT_PAUSE: u32 = 10;
/// For the last copy, when the window ended by itself.
const AT_THE_END: Duration = Duration::from_secs(10);

thread_local! {
    static FOLDER: RefCell<Option<Option<PathBuf>>> = const { RefCell::new(None) };
}

/// Keep copies of unsaved work in this folder, for the windows that open after this. With
/// `None` there is no place for them, and the window says so. A host that never calls this
/// gets no copies.
pub fn keep_unsaved_work_in(folder: Option<PathBuf>) {
    FOLDER.set(Some(folder));
}

/// The window is gone. If it was closed, its work is saved or discarded. If it ended by
/// itself, as when a desktop on Linux takes the display away, the work gets its last copy.
pub fn keep_last_copy(win: &Window) {
    if !win.invoke_keep_now(AT_THE_END.as_millis() as i64) {
        tracing::warn!("the window ended without a copy of the last changes");
    }
}

/// Something to tell once nothing else is said or asked.
enum Notice {
    /// A copy that only a newer version of the app can read.
    Newer,
    NoCopy(Failure),
}

#[derive(Default)]
pub(super) struct Copies {
    folder: Option<PathBuf>,
    restore_timer: slint::Timer,
    recovery: Option<Recovery>,
    found: Found,
    timer: slint::Timer,
    /// The state at the last look, and how many looks it has been put off.
    seen: Option<(State, u32)>,
    /// The window closes for an update, and its changes are saved or may go.
    let_go: bool,
    notices: VecDeque<Notice>,
    warned: bool,
    /// Of the file as it was opened or saved last.
    stamp: Option<String>,
    /// What the file has, and the copy that was restored has not.
    missing: Vec<LossKind>,
    /// Restored work that was not saved yet. Its file may have lost the download mark.
    restored: bool,
    /// The work was saved since it was opened or restored.
    in_file: bool,
    /// The window was closed, and its changes are saved or discarded.
    closed: bool,
    /// Something typed could not be used when the window was asked to close.
    refused: bool,
    /// The copy for the end of the session brought something typed into the workbook. The
    /// question that comes next says so.
    brought: bool,
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_keep_now(move |left| {
        // What waits for its button is work too, and so is a word that an input method has not
        // finished. What cannot be used is missing.
        let is_whole = weak.upgrade().is_none_or(|w| w.invoke_settle_open());
        // This can come in the middle of a command. The last copy has to do then.
        match (weak.upgrade(), model.try_borrow_mut()) {
            (Some(w), Ok(mut e)) => {
                let left = Duration::from_millis(left.try_into().unwrap_or_default());
                e.keep_now(&w, left) && is_whole
            }
            _ => false,
        }
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_has_unsaved(move || match (weak.upgrade(), model.try_borrow()) {
        (Some(w), Ok(e)) => e.copies.refused || e.has_unsaved_work(&w),
        // In the middle of a command nobody can tell.
        _ => true,
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_tell_offer(move || {
        if let (Some(w), Ok(e)) = (weak.upgrade(), model.try_borrow()) {
            e.tell_offer(&w);
        }
    });
    let model = editor.clone();
    win.on_let_work_go(move || {
        let mut e = model.borrow_mut();
        e.copies.let_go = true;
        e.drop_copy();
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_answer_offer(move |answer| {
        if let Some(w) = weak.upgrade() {
            if w.get_restoring() {
                return;
            }
            let mut e = model.borrow_mut();
            if answer == RecoveredAnswer::Restore {
                e.restore_work(&w, &model);
            } else {
                e.answer_offer(&w, answer);
            }
        }
    });
    let Some(folder) = FOLDER.with_borrow(Clone::clone) else {
        return;
    };
    let mut e = editor.borrow_mut();
    e.start_copies(folder);
    e.offer(win);
    let weak = win.as_weak();
    let model = Rc::downgrade(editor);
    e.copies
        .timer
        .start(slint::TimerMode::Repeated, ROUND, move || {
            if let (Some(w), Some(model)) = (weak.upgrade(), model.upgrade()) {
                // A dialog of the system can run this in the middle of a command.
                if let Ok(mut e) = model.try_borrow_mut() {
                    e.look_at_copies(&w);
                }
            }
        });
}

impl Editor {
    pub(super) fn stop_recovery(&mut self) {
        self.drop_copy();
        self.copies.recovery = None;
    }

    fn start_copies(&mut self, folder: Option<PathBuf>) {
        if self.password.is_some() {
            return;
        }
        let copies = &mut self.copies;
        copies.stamp = self.document.input().map(recovery::stamp);
        if let Some(folder) = &folder {
            copies.found = recovery::found(folder, KIND);
            // Another file waits for a window without one, or for its own.
            copies.found.only_of(self.source.as_deref());
            let own = self.source.as_deref().and_then(Path::file_name);
            let own = own.map(|name| name.to_string_lossy());
            let newer = &copies.found.newer;
            if own.map_or(!newer.is_empty(), |own| newer.iter().any(|n| *n == own)) {
                copies.notices.push_back(Notice::Newer);
            }
            copies.recovery = Recovery::start(folder, KIND);
        }
        if copies.recovery.is_none() {
            copies.warned = true;
            copies.notices.push_back(Notice::NoCopy(Failure::Folder));
        }
        copies.folder = folder;
    }

    /// Something would be lost if the window went away now.
    fn has_unsaved_work(&self, w: &Window) -> bool {
        self.has_changes() || w.get_draft() != w.get_original() || self.chart_state() != 0
    }

    pub(super) fn tell_refused(&mut self, is_refused: bool) {
        self.copies.refused = is_refused;
    }

    pub(super) fn take_brought(&mut self) -> bool {
        std::mem::take(&mut self.copies.brought)
    }

    /// The cell that is being typed in.
    fn typed_cell(&self) -> (usize, (u32, u32)) {
        let home = self.home.as_ref().and_then(point_sheets::Home::cell);
        home.unwrap_or_else(|| (self.sheet, self.active()))
    }

    fn work_state(&self, w: &Window) -> State {
        let draft = w.get_draft();
        let chart = self.chart_state();
        let typed = if draft == w.get_original() {
            chart
        } else {
            let mut hasher = DefaultHasher::new();
            (draft.as_str(), self.typed_cell(), chart).hash(&mut hasher);
            hasher.finish().max(1)
        };
        (self.session.revision(), typed)
    }

    fn about_work(&self, w: &Window) -> About {
        // The text in the window is not the name when that is no Unicode.
        let path = self.source.as_deref();
        let format = path.and_then(|path| self.other_format(path));
        let draft = w.get_draft();
        let typed = (draft != w.get_original()).then(|| {
            let (sheet, (row, col)) = self.typed_cell();
            Typed {
                sheet,
                row,
                col,
                text: draft.into(),
            }
        });
        let more = More {
            is_ods: format.is_some() || path.is_some_and(is_odf),
            mark: self.mark_of_work().noted(),
            view: self.view_state(w),
            typed,
        };
        About {
            path: path.and_then(|path| std::path::absolute(path).ok()),
            stamp: self.copies.stamp.clone(),
            more: more.write(),
        }
    }

    /// Everything a copy needs, for another thread to write it.
    fn copy_maker(&self) -> impl FnOnce() -> std::result::Result<Made, String> + Send + 'static {
        let book = self.session.snapshot();
        let accepted = self.accepted.clone();
        let mut lost = self.copies.missing.clone();
        let kind = self.source.as_deref().and_then(ExcelKind::of);
        // A chart that is being moved, or a text in its pane.
        let charts = self.waiting_in_charts();
        move || {
            let started = std::time::Instant::now();
            let book = Arc::unwrap_or_clone(book);
            tracing::info!(
                ms = started.elapsed().as_millis() as u64,
                "prepared recovery workbook on writer"
            );
            let (book, has_charts) = charts.put_in(book);
            let copy = copy::write(book, kind.unwrap_or_default(), &accepted)
                .map_err(|error| error.to_string())?;
            lost.extend(copy.lost);
            if !has_charts {
                lost.push(LossKind::Other);
            }
            lost.sort_unstable();
            lost.dedup();
            Ok(Made {
                bytes: copy.bytes,
                lost: (!lost.is_empty()).then(|| lost.into_iter().map(copy::loss_name).collect()),
            })
        }
    }

    /// Whether the window closes for an update, with nothing to keep. An update that was
    /// called off gives the window back.
    fn work_may_go(&mut self, w: &Window) -> bool {
        self.copies.let_go &= w.get_update_installing();
        self.copies.let_go
    }

    /// One round: copy what is new, and say or offer what waits.
    fn look_at_copies(&mut self, w: &Window) {
        if self.work_may_go(w) {
            return;
        }
        if self.has_unsaved_work(w) {
            self.copy_after_pause(w);
        } else {
            self.drop_needless_copy(w);
        }
        self.offer(w);
        self.tell_notice(w);
    }

    fn copy_after_pause(&mut self, w: &Window) {
        let state = self.work_state(w);
        let Some(mut recovery) = self.copies.recovery.take() else {
            return;
        };
        match recovery.failed() {
            // One that fails after this is told again.
            None => self.copies.warned = false,
            Some(failure) if !self.copies.warned => {
                self.copies.warned = true;
                self.copies.notices.push_back(Notice::NoCopy(failure));
            }
            Some(_) => {}
        }
        if recovery.is_due(state) {
            let put_off = match self.copies.seen {
                Some((seen, _)) if seen == state => ROUNDS_WITHOUT_PAUSE,
                Some((_, rounds)) => rounds + 1,
                None => 0,
            };
            if put_off >= ROUNDS_WITHOUT_PAUSE {
                recovery.copy(state, self.about_work(w), || self.copy_maker());
                self.copies.seen = None;
            } else {
                self.copies.seen = Some((state, put_off));
            }
        }
        self.copies.recovery = Some(recovery);
    }

    /// The session ends. Whether nothing is missing in the copy when this returns, after no
    /// longer than `left`.
    fn keep_now(&mut self, w: &Window, left: Duration) -> bool {
        if self.copies.closed || self.work_may_go(w) {
            return true;
        }
        let start = Instant::now();
        let is_stored = self.commit_last_chart(w);
        self.copies.refused |= !is_stored;
        if !w.get_unsaved_open() {
            self.copies.brought = w.get_brought_in();
        }
        self.copy_now(w, left.saturating_sub(start.elapsed())) && is_stored
    }

    fn copy_now(&mut self, w: &Window, left: Duration) -> bool {
        if !self.has_unsaved_work(w) {
            return true;
        }
        let Some(mut recovery) = self.copies.recovery.take() else {
            return false;
        };
        let (state, about) = (self.work_state(w), self.about_work(w));
        let kept = recovery.copy_now(state, about, left, || self.copy_maker());
        tracing::info!(kept, "the session ends with unsaved work");
        self.copies.recovery = Some(recovery);
        kept
    }

    /// The work is saved, or undone to what is saved.
    pub(super) fn drop_needless_copy(&mut self, w: &Window) {
        if self.has_unsaved_work(w) {
            return;
        }
        if let Some(recovery) = self.copies.recovery.as_mut().filter(|r| r.is_kept()) {
            recovery.clear();
        }
        self.copies.seen = None;
    }

    /// The work is saved, or not wanted, and the window goes. A copy that is being written
    /// ends first, so that the end of the app does not leave it behind.
    fn drop_copy(&mut self) {
        if let Some(recovery) = &mut self.copies.recovery {
            recovery.clear();
            recovery.finish();
        }
    }

    /// The window is closed, and its changes are saved or discarded.
    pub(super) fn close_copies(&mut self) {
        self.copies.closed = true;
        self.copies.timer.stop();
        self.drop_copy();
    }

    /// The file on the disk has these bytes now, and nothing of it is missing here.
    pub(super) fn is_in_file(&mut self, stamp: String) {
        self.copies.stamp = Some(stamp);
        self.copies.missing.clear();
        self.copies.restored = false;
        self.copies.in_file = true;
        // What was brought in is in the file too, and no news any more.
        self.copies.brought = false;
    }

    /// The bytes that restored work puts in its own file, for [`give_mark`](Self::give_mark)
    /// after the save.
    pub(super) fn restored_bytes(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        self.copies.restored.then(|| bytes.to_vec())
    }

    /// After a save over the own file at `path`, whatever became of it. The file of `restored`
    /// work may have lost the download mark since, and gets it back if it has these bytes.
    /// Later saves leave it as the user has it. If the file was deleted during the save, the
    /// new version is beside its place and is marked as after Save as.
    pub(super) fn give_mark(&self, path: &Path, restored: Option<Vec<u8>>) {
        if let Some(bytes) = restored {
            self.mark.give_back(path, &bytes, &Ok(()));
        }
        if !path.exists() {
            for file in self.document.recovery_files() {
                self.mark.add_to(&file);
            }
        }
    }

    /// The download mark for a copy. Once the work was saved, the file knows it better.
    fn mark_of_work(&self) -> Mark {
        let file = self.source.as_deref().filter(|_| self.copies.in_file);
        file.map_or_else(|| self.mark.clone(), |file| self.mark.now(file))
    }

    /// What the file has and the copy that was restored had not.
    pub(super) fn missing(&self) -> &[LossKind] {
        &self.copies.missing
    }

    /// Offer the first copy that was found, as soon as nothing else is asked. Not over work:
    /// it is restored in this window.
    fn offer(&mut self, w: &Window) {
        if self.tell_offer(w) && w.get_nothing_asked() && !self.has_unsaved_work(w) {
            w.invoke_offer_work();
        }
    }

    /// What is on offer, in the language of the window. Whether there is anything.
    fn tell_offer(&self, w: &Window) -> bool {
        let Some(found) = self.copies.found.offers.first() else {
            return false;
        };
        let arabic = w.get_ui_rtl();
        w.set_offer_name(found.name("").into());
        w.set_offer_when(when_and_where(found, arabic).into());
        let lost = found.lost.iter().flatten();
        let lost: Vec<_> = lost.map(|name| copy::loss_named(name)).collect();
        let note = loss_text::for_recovered(&lost, arabic).unwrap_or_default();
        w.set_offer_note(note.into());
        true
    }

    fn answer_offer(&mut self, w: &Window, answer: RecoveredAnswer) {
        if self.copies.found.offers.is_empty() {
            return;
        }
        match answer {
            RecoveredAnswer::Restore => return,
            RecoveredAnswer::Later => {
                self.copies.found.offers.remove(0);
            }
            RecoveredAnswer::Delete => self.copies.found.offers.remove(0).discard(),
        }
        self.offer(w);
    }

    /// Show the work on offer in this window, as unsaved changes of its file.
    fn restore_work(&mut self, w: &Window, model: &Rc<RefCell<Editor>>) {
        if self.copies.found.offers.is_empty() || self.has_unsaved_work(w) {
            return;
        }
        let found = self.copies.found.offers.remove(0);
        let untitled = if w.get_ui_rtl() {
            "مصنف جديد"
        } else {
            "Untitled"
        };
        let original = Arc::downgrade(&self.session.snapshot());
        let (sender, receiver) = std::sync::mpsc::channel();
        let start = std::time::Instant::now();
        let worker = std::thread::Builder::new()
            .name("restore".into())
            .spawn(move || {
                let book = found
                    .read()
                    .ok()
                    .and_then(|bytes| copy::open(&bytes, &found.name(untitled)).ok());
                tracing::info!(
                    ms = start.elapsed().as_millis() as u64,
                    ok = book.is_some(),
                    "read recovery workbook"
                );
                let _ = sender.send((found, book));
            });
        if worker.is_err() {
            w.set_message(crate::save_text::copy_unread(w.get_ui_rtl()).into());
            self.offer(w);
            return;
        }
        w.set_restoring(true);
        w.set_message(
            if w.get_ui_rtl() {
                "جارٍ استعادة المصنف…"
            } else {
                "Restoring workbook…"
            }
            .into(),
        );
        let model = Rc::downgrade(model);
        let weak = w.as_weak();
        self.copies.restore_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(20),
            move || {
                let (Some(w), Some(model)) = (weak.upgrade(), model.upgrade()) else {
                    return;
                };
                let Ok(mut e) = model.try_borrow_mut() else {
                    return;
                };
                let result = match receiver.try_recv() {
                    Err(std::sync::mpsc::TryRecvError::Empty) => return,
                    other => other.ok(),
                };
                e.copies.restore_timer.stop();
                w.set_restoring(false);
                w.set_message(Default::default());
                // If another document or draft has arrived, leave the copy for next time.
                if !original.ptr_eq(&Arc::downgrade(&e.session.snapshot()))
                    || e.has_unsaved_work(&w)
                {
                    return;
                }
                if let Some((found, Some(book))) = result {
                    if e.show_restored(&w, found, book) {
                        e.copies.found.offers.clear();
                        return;
                    }
                }
                w.set_message(crate::save_text::copy_unread(w.get_ui_rtl()).into());
                e.offer(&w);
            },
        );
    }

    fn show_restored(
        &mut self,
        w: &Window,
        found: Recovered,
        book: jadawel_core::Workbook,
    ) -> bool {
        // Nothing local takes the place of a shared workbook.
        #[cfg(feature = "cloud")]
        if self.cloud.is_some() {
            return false;
        }
        let more = More::read(&found.about.more);
        let mut session = session_for(book, more.is_ods);
        let first = session.workbook().sheets.iter().position(Sheet::is_visible);
        let (Some(first), Ok(())) = (first, session.ensure_editable()) else {
            return false;
        };
        session.mark_unsaved();
        let (path, stamp) = (found.about.path.clone(), found.about.stamp.clone());
        self.document = path.as_deref().map_or_else(Default::default, |path| {
            crate::store::Document::restored(path, stamp.as_deref())
        });
        let lost = found.lost.iter().flatten();
        self.copies.missing = lost.map(|name| copy::loss_named(name)).collect();
        self.mark = Mark::recovered(&more.mark, path.as_deref());
        self.copies.restored = true;
        self.copies.in_file = false;
        self.copies.stamp = stamp;
        self.copies.seen = None;
        self.copies.recovery = Some(found.adopt());
        self.source = path;
        self.show_session(session, first);
        self.describe_file(w);
        self.sync(w);
        if let Some(view) = View::parse(&more.view) {
            self.restore_view(w, &view);
        }
        if let Some(typed) = more.typed {
            self.type_again(w, typed);
        }
        true
    }

    /// Everything that belongs to the workbook starts over with this one.
    fn show_session(&mut self, session: EditSession, sheet: usize) {
        self.session = session;
        self.recorder = Default::default();
        self.picture_readings = Default::default();
        self.accepted = AcceptedLosses::default();
        self.accepted_stale = false;
        self.accepted_ods.clear();
        self.saved_as_format = None;
        self.old_page = 0;
        self.sheet = sheet;
        self.layout = GridLayout::for_editor(self.current());
        self.viewport = Viewport {
            width: self.viewport.width,
            height: self.viewport.height,
            zoom: self.viewport.zoom,
            ..Viewport::default()
        };
        self.category_hints.clear();
        self.cut_numbers.clear();
        self.filter = filter::State::default();
        self.search = None;
        self.find_timer.stop();
        self.copied = None;
        self.notice = None;
        self.info = None;
        self.used = None;
        self.held = None;
        self.places.clear();
        self.shown_slicers = None;
        self.rules = rules::Pane::default();
        self.pick = None;
        self.home = None;
        self.brush = None;
        self.names = None;
        self.areas = areas::Areas::default();
        // These go by the revision too, and every workbook starts with the same one.
        self.entries = entry_rules::State::default();
        self.told_picture = None;
        // So do a selected chart, its pane, and one that was copied.
        self.charts = charts::State::default();
        self.normalize_selection();
    }

    /// Put back what was typed and not entered, in its cell.
    fn type_again(&mut self, w: &Window, typed: Typed) {
        let sheets = &self.session.workbook().sheets;
        if !sheets.get(typed.sheet).is_some_and(Sheet::is_visible) {
            return;
        }
        if typed.sheet != self.sheet {
            self.sheet = typed.sheet;
            self.layout = GridLayout::for_editor(self.current());
        }
        let row = typed.row.min(MAX_EXCEL_ROWS - 1);
        let col = typed.col.min(MAX_EXCEL_COLS - 1);
        self.viewport.selection = Some(SelectionRange::single(row, col));
        self.normalize_selection();
        self.reveal();
        self.sync(w);
        w.set_draft(typed.text.into());
    }

    fn tell_notice(&mut self, w: &Window) {
        if !w.get_message().is_empty() || !w.get_nothing_asked() {
            return;
        }
        let Some(notice) = self.copies.notices.pop_front() else {
            return;
        };
        let arabic = w.get_ui_rtl();
        w.set_message(
            match notice {
                Notice::Newer => {
                    recovery::newer_text(if arabic { "جداول" } else { "Jadawel" }, arabic)
                }
                Notice::NoCopy(failure) => {
                    if let Failure::Document(reason) = &failure {
                        tracing::warn!(%reason, "no copy of unsaved work");
                    }
                    let folder = self.copies.folder.as_deref();
                    let folder = folder.filter(|_| failure == Failure::Folder);
                    crate::save_text::no_copy(folder, arabic)
                }
            }
            .into(),
        );
    }
}

/// The age of a copy, and the folder of its file: files in two folders can have the same
/// name.
fn when_and_where(found: &Recovered, arabic: bool) -> String {
    let ago = recovery::ago(found.when, arabic);
    let path = found.about.path.as_deref();
    let folder = path.and_then(Path::parent).map(Path::to_string_lossy);
    // What could turn the text around it is left out.
    let turns = |c: char| {
        let marks = ['\u{61c}', '\u{200e}', '\u{200f}'];
        let ranges = ['\u{202a}'..='\u{202e}', '\u{2066}'..='\u{2069}'];
        c.is_control() || marks.contains(&c) || ranges.iter().any(|range| range.contains(&c))
    };
    let folder: String = folder
        .iter()
        .flat_map(|f| f.chars())
        .filter(|c| !turns(*c))
        .collect();
    if folder.is_empty() {
        return ago;
    }
    let word = if arabic { "المجلد" } else { "Folder" };
    format!("{ago} · {word}: \u{2068}{folder}\u{2069}")
}

/// A session on a copy, as the window sets up every other one.
fn session_for(mut book: jadawel_core::Workbook, is_ods: bool) -> EditSession {
    if is_ods {
        // A save still leaves the file of the other format alone.
        book.source_format = SourceFormat::Ods;
    }
    let mut session = EditSession::from_workbook(book);
    set_up(&mut session);
    session
}

/// What was typed in a cell and not entered yet.
#[derive(Debug, PartialEq)]
struct Typed {
    sheet: usize,
    row: u32,
    col: u32,
    text: String,
}

/// What the note beside a copy says about the window: a line for the format of the file and
/// its download mark, one for the view, and if something was being typed, one for its cell
/// and the text after it.
#[derive(Debug, Default, PartialEq)]
struct More {
    is_ods: bool,
    mark: String,
    view: String,
    typed: Option<Typed>,
}

impl More {
    fn write(&self) -> String {
        let format = if self.is_ods { "ods" } else { "excel" };
        let mut text = format!("{format} {}\n{}", self.mark, self.view);
        if let Some(typed) = &self.typed {
            let (sheet, row, col) = (typed.sheet, typed.row, typed.col);
            text += &format!("\n{sheet} {row} {col}\n{}", typed.text);
        }
        text
    }

    /// What cannot be read is left out: the workbook itself is in the copy.
    fn read(text: &str) -> Self {
        let mut parts = text.splitn(4, '\n');
        let mut part = || parts.next().unwrap_or_default();
        let (format, view, cell, typed) = (part(), part(), part(), part());
        let (format, mark) = format.split_once(' ').unwrap_or((format, ""));
        let mut numbers = cell.split(' ').map(str::parse::<u32>);
        let mut number = || numbers.next()?.ok();
        let cell = number().zip(number()).zip(number());
        Self {
            is_ods: format == "ods",
            mark: mark.to_owned(),
            view: view.to_owned(),
            typed: cell.map(|((sheet, row), col)| Typed {
                sheet: sheet as usize,
                row,
                col,
                text: typed.to_owned(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_keeps_what_was_typed() {
        for text in ["=SUM(A1+", "", "two\nlines\n", "3 4 5\nنص"] {
            let more = More {
                is_ods: text.is_empty(),
                mark: if text.is_empty() { "" } else { "5b0a" }.into(),
                view: "2 0 1 0 0 0 0 0 0 true true".into(),
                typed: Some(Typed {
                    sheet: 1,
                    row: 2,
                    col: 3,
                    text: text.into(),
                }),
            };
            assert_eq!(More::read(&more.write()), more);
        }
        let more = More {
            view: "view".into(),
            ..Default::default()
        };
        assert_eq!(More::read(&more.write()), more);
        for broken in ["", "excel", "excel\nview\nx y z\ntext", "excel\nview\n1 2"] {
            assert!(More::read(broken).typed.is_none());
        }
        // Without a mark, the line has only the format.
        let old = More::read("ods\nview");
        assert!(old.is_ods && old.mark.is_empty() && old.view == "view");
    }
}

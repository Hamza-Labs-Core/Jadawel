// SPDX-License-Identifier: MPL-2.0
//! Charts on the grid: select, move, resize, copy and delete them, and the pane that changes
//! what they show.
use super::format::{parse_colour, shown, COLOUR_MESSAGE};
use super::*;
use crate::{ChartBox, ChartForm, ChartRow};
use jadawel_core::chart_edit::*;
use jadawel_core::chart_look::LegendPlace;
use jadawel_core::edit::{number_format_is_valid, NUMBER_FORMAT_MESSAGE};
use jadawel_core::layout::{ChartPreview, Rect};
use jadawel_core::model::{ChartKind, Errors, Trend};
use jadawel_core::modern_chart::Bins;
use jadawel_core::rules::typed_number;
use jadawel_core::Workbook;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::panic::{catch_unwind, AssertUnwindSafe};

pub(super) const NO_CHARTS: &str = "There are no charts on this sheet.";
const NUMBER_MESSAGE: &str = "Type a number such as 1500.5, or leave the field empty.";
const STALE_CHART_MESSAGE: &str =
    "The sheet changed after this chart was copied, so it would show other cells. Copy it again.";

/// The kinds that can be drawn and changed, in the order of the list.
pub(super) const KINDS: [ChartKind; 32] = [
    ChartKind::Column,
    ChartKind::Line,
    ChartKind::Area,
    ChartKind::Pie,
    ChartKind::Bar,
    ChartKind::BarStacked,
    ChartKind::BarPercent,
    ChartKind::ColumnStacked,
    ChartKind::ColumnPercent,
    ChartKind::LineStacked,
    ChartKind::LinePercent,
    ChartKind::AreaStacked,
    ChartKind::AreaPercent,
    ChartKind::Scatter,
    ChartKind::ScatterStraight,
    ChartKind::ScatterSmooth,
    ChartKind::Doughnut,
    ChartKind::Radar,
    ChartKind::Bubble,
    ChartKind::StockHlc,
    ChartKind::StockOhlc,
    ChartKind::StockVolumeHlc,
    ChartKind::StockVolumeOhlc,
    ChartKind::Combo,
    ChartKind::Waterfall,
    ChartKind::Histogram,
    ChartKind::Pareto,
    ChartKind::BoxWhisker,
    ChartKind::Treemap,
    ChartKind::Sunburst,
    ChartKind::Funnel,
    ChartKind::RegionMap,
];

/// The short names of the kinds before [`MODERN_START`], for the list in the pane.
const OLD_KINDS: [(&str, &str); MODERN_START] = [
    ("Column", "أعمدة"),
    ("Line", "خطي"),
    ("Area", "مساحي"),
    ("Pie", "دائري"),
    ("Bar", "شريطي"),
    ("Stacked bar", "شريطي مكدس"),
    ("100% stacked bar", "شريطي مكدس ١٠٠٪"),
    ("Stacked column", "أعمدة مكدسة"),
    ("100% stacked column", "أعمدة مكدسة ١٠٠٪"),
    ("Stacked line", "خطي مكدس"),
    ("100% stacked line", "خطي مكدس ١٠٠٪"),
    ("Stacked area", "مساحي مكدس"),
    ("100% stacked area", "مساحي مكدس ١٠٠٪"),
    ("Scatter markers", "مبعثر بنقاط"),
    ("Straight scatter", "مبعثر بخطوط مستقيمة"),
    ("Smooth scatter", "مبعثر بخطوط منحنية"),
    ("Doughnut", "حلقي"),
    ("Radar", "راداري"),
    ("Bubble", "فقاعي"),
    ("High-low-close", "أعلى وأدنى وإغلاق"),
    ("Open-high-low-close", "افتتاح وأعلى وأدنى وإغلاق"),
    ("Volume and HLC", "حجم وأعلى وأدنى وإغلاق"),
    ("Volume and OHLC", "حجم وافتتاح وأعلى وأدنى وإغلاق"),
    ("Column and line, second axis", "أعمدة وخط بمحور ثانٍ"),
];

/// The kinds that a chart can become. Those with the same kind of file are first, because
/// they keep every setting.
fn kinds_for(kind: ChartKind) -> Vec<ChartKind> {
    let (old, new) = KINDS.split_at(MODERN_START);
    if kind.modern() {
        [new, old].concat()
    } else {
        KINDS.to_vec()
    }
}

fn short_name(kind: ChartKind, ar: bool) -> &'static str {
    let at = KINDS.iter().position(|k| *k == kind);
    match at.and_then(|at| OLD_KINDS.get(at).copied()) {
        Some((_, arabic)) if ar => arabic,
        Some((english, _)) => english,
        None => kind_name(kind, ar),
    }
}

const MODERN_START: usize = 24;
const BINS: [Bins; 5] = [
    Bins::Automatic,
    Bins::Count(5),
    Bins::Count(10),
    Bins::Count(20),
    Bins::Category,
];
const TRENDS: [Option<Trend>; 7] = [
    None,
    Some(Trend::Linear),
    Some(Trend::Exponential),
    Some(Trend::Logarithmic),
    Some(Trend::Polynomial(2)),
    Some(Trend::Power),
    Some(Trend::MovingAverage(2)),
];
const LEGENDS: [LegendPlace; 5] = [
    LegendPlace::Hidden,
    LegendPlace::Top,
    LegendPlace::Bottom,
    LegendPlace::Left,
    LegendPlace::Right,
];
/// The formats of the axis. The first one is that of the cells.
const FORMATS: [Option<&str>; 6] = [
    None,
    Some("#,##0"),
    Some("#,##0.00"),
    Some("0%"),
    Some("#,##0,\"K\""),
    Some("[$-2000401]#,##0"),
];

/// How far a key moves an edge, in pixels at 100%, and how far with Ctrl.
const STEP: f64 = 10.;
/// The pointer is on a handle when it is this near.
const NEAR: f32 = 7.;
/// A press that moves less than this only selects.
const CLICK_PX: f32 = 3.;
const LEAST_SIZE: f64 = 32.;
/// A copy in the same place goes this far beside the first one.
const BESIDE: f64 = 20.;

/// What the pointer holds of a chart: all of it, or an edge or a corner.
#[derive(Clone, Copy, PartialEq)]
struct Grip {
    /// -1 for the side where the sheet starts, 1 for the other, 0 for neither.
    across: i8,
    down: i8,
}

const WHOLE: Grip = Grip { across: 0, down: 0 };

/// Pictures and charts share hit testing, resize handles, RTL geometry and key repeat.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Object {
    Chart(usize),
    Picture(usize),
}

impl Object {
    fn place(self, session: &mut EditSession, sheet: usize, place: [f64; 4]) -> Result<()> {
        match self {
            Self::Chart(i) => session.place_chart(sheet, i, place),
            Self::Picture(i) => session.place_picture(sheet, i, place),
        }
    }
}

/// An object on its way to another place or size.
#[derive(Clone, Copy)]
struct Moving {
    object: Object,
    grip: Grip,
    /// Where the pointer took it, or `None` for the keys.
    from: Option<(f32, f32)>,
    was: [f64; 4],
    now: [f64; 4],
    has_moved: bool,
}

struct Copied {
    chart: ChartCopy,
    text: String,
}

#[derive(Default)]
pub(super) struct State {
    selected: Option<usize>,
    picture: Option<(usize, u64)>,
    /// The one that the pane is about.
    shown: Option<usize>,
    /// The sheet, how many charts it had, and the selected cells.
    of: (usize, usize, Option<SelectionRange>),
    moving: Option<Moving>,
    copied: Option<Copied>,
    /// What was typed in the pane and is not in the chart yet.
    typed: Option<(String, i32, String)>,
    /// The selected series, or slice of a pie.
    row: usize,
    /// The form for a new series, while it is open: its name and its values.
    new: Option<(String, String)>,
    /// The type that a chart gets when somebody says yes to losing series.
    asked: Option<(usize, ChartKind)>,
    /// What that form began with.
    began: (String, String),
}

impl State {
    /// The form for a new series has something else than it began with.
    fn has_new(&self) -> bool {
        self.new.as_ref().is_some_and(|new| *new != self.began)
    }
}

/// What is done to a chart and not in the workbook yet, for a copy of the work.
pub(super) struct Waiting {
    sheet: usize,
    place: Option<(Object, [f64; 4])>,
    change: Option<(usize, ChartChange)>,
}

impl Waiting {
    /// The workbook as it would be with this, and whether all of it is there. What does not
    /// fit is left out, and a mistake here costs no more than this.
    pub(super) fn put_in(self, book: Workbook) -> (Workbook, bool) {
        if self.place.is_none() && self.change.is_none() {
            return (book, true);
        }
        let before = book.clone();
        catch_unwind(AssertUnwindSafe(|| self.done_to(book))).unwrap_or((before, false))
    }

    fn done_to(self, book: Workbook) -> (Workbook, bool) {
        let mut session = EditSession::from_workbook(book);
        let sheet = self.sheet;
        let placed = self
            .place
            .map(|(object, place)| object.place(&mut session, sheet, place));
        let changed = self
            .change
            .map(|(chart, change)| session.change_chart(sheet, chart, &change));
        let mut is_all = true;
        for done in [placed, changed].into_iter().flatten() {
            if done.is_err() {
                tracing::info!("a chart in the copy is as it was before");
                is_all = false;
            }
        }
        (session.workbook().clone(), is_all)
    }
}

pub(super) fn in_arabic(message: &str) -> Option<&'static str> {
    Some(match message {
        NO_CHARTS => "لا توجد مخططات في هذه الورقة.",
        NUMBER_MESSAGE => "اكتب رقمًا مثل 1500.5، أو اترك الحقل فارغًا.",
        STALE_CHART_MESSAGE => "تغيّرت الورقة بعد نسخ هذا المخطط، فسيعرض خلايا أخرى. انسخه من جديد.",
        CHART_GONE_MESSAGE => "لم يعد هذا المخطط موجودًا.",
        CHART_FIXED_MESSAGE => "لا يستطيع جداول بعد تغيير هذا الإعداد في هذا النوع من المخططات.",
        CHART_SHARED_MESSAGE => "تشترك ورقتان في هذا المخطط، فلا يمكن تغييره.",
        CHART_CELLS_MESSAGE => {
            "اكتب خلايا في صف واحد أو عمود واحد، مثل B2:B10، فيها رقم واحد على الأقل."
        }
        CHART_LABELS_MESSAGE => {
            "اكتب خلايا في صف واحد أو عمود واحد، مثل A2:A10، أو اترك الحقل فارغًا."
        }
        CHART_RANGE_MESSAGE => "اكتب نطاقًا في صفه الأول وعموده الأول أسماء، وفي باقي خلاياه أرقام.",
        CHART_NEGATIVE_MESSAGE => "لا يعرض المخطط الدائري قيمًا سالبة.",
        CHART_SCALE_MESSAGE => {
            "يجب أن تكون أصغر قيمة للمحور أقل من أكبر قيمة، وأن تكون الخطوة أكبر من 0 وغير صغيرة جدًا."
        }
        CHART_LAST_SERIES_MESSAGE => "يحتاج المخطط إلى سلسلة واحدة على الأقل.",
        CHARTS_FULL_MESSAGE => "تتسع الورقة إلى 128 مخططًا.",
        _ => return None,
    })
}

pub(super) fn kind_name(kind: ChartKind, ar: bool) -> &'static str {
    if !ar {
        return kind.label();
    }
    match kind {
        ChartKind::Line => "مخطط خطي",
        ChartKind::Pie => "مخطط دائري",
        ChartKind::Column => "مخطط أعمدة",
        ChartKind::Area => "مخطط مساحي",
        ChartKind::Bar => "مخطط شريطي",
        ChartKind::BarStacked => "مخطط شريطي مكدس",
        ChartKind::BarPercent => "مخطط شريطي مكدس ١٠٠٪",
        ChartKind::ColumnStacked => "مخطط أعمدة مكدسة",
        ChartKind::ColumnPercent => "مخطط أعمدة مكدسة ١٠٠٪",
        ChartKind::LineStacked => "مخطط خطي مكدس",
        ChartKind::LinePercent => "مخطط خطي مكدس ١٠٠٪",
        ChartKind::AreaStacked => "مخطط مساحي مكدس",
        ChartKind::AreaPercent => "مخطط مساحي مكدس ١٠٠٪",
        ChartKind::Scatter => "مخطط مبعثر بنقاط",
        ChartKind::ScatterStraight => "مخطط مبعثر بخطوط مستقيمة",
        ChartKind::ScatterSmooth => "مخطط مبعثر بخطوط منحنية",
        ChartKind::Doughnut => "مخطط حلقي",
        ChartKind::Radar => "مخطط راداري",
        ChartKind::Bubble => "مخطط فقاعي",
        ChartKind::StockHlc => "مخطط أعلى وأدنى وإغلاق",
        ChartKind::StockOhlc => "مخطط افتتاح وأعلى وأدنى وإغلاق",
        ChartKind::StockVolumeHlc => "مخطط حجم وأعلى وأدنى وإغلاق",
        ChartKind::StockVolumeOhlc => "مخطط حجم وافتتاح وأعلى وأدنى وإغلاق",
        ChartKind::Combo => "مخطط أعمدة وخط بمحور ثانٍ",
        ChartKind::Waterfall => "مخطط شلال",
        ChartKind::Histogram => "مخطط مدرج تكراري",
        ChartKind::Pareto => "مخطط باريتو",
        ChartKind::BoxWhisker => "مخطط صندوق وطرفان",
        ChartKind::Treemap => "مخطط خريطة شجرية",
        ChartKind::Sunburst => "مخطط أشعة الشمس",
        ChartKind::Funnel => "مخطط قمع",
        ChartKind::RegionMap => "خريطة المناطق",
        ChartKind::Surface => "مخطط سطحي",
        _ => "مخطط",
    }
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(rows)))
}

fn names(texts: &[&str]) -> ModelRc<SharedString> {
    model(texts.iter().map(|text| SharedString::from(*text)).collect())
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let chart_box = win.global::<ChartBox>();
    let weak = win.as_weak();
    let e = editor.clone();
    chart_box.on_press(move |x, y| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = e.borrow_mut();
        e.press_chart(&w, x, y)
    });
    let weak = win.as_weak();
    let e = editor.clone();
    chart_box.on_drag(move |x, y| {
        if let Some(w) = weak.upgrade() {
            e.borrow_mut().drag_chart(&w, x, y);
        }
    });
    let weak = win.as_weak();
    let e = editor.clone();
    chart_box.on_release(move || {
        if let Some(w) = weak.upgrade() {
            let mut e = e.borrow_mut();
            if e.charts.moving.is_some() {
                let result = e.commit_here(&w);
                e.finish(&w, result);
            }
        }
    });
    let weak = win.as_weak();
    let e = editor.clone();
    chart_box.on_cancel(move || {
        if let Some(w) = weak.upgrade() {
            let mut e = e.borrow_mut();
            e.charts.moving = None;
            e.paint(&w);
        }
    });
    let e = editor.clone();
    chart_box.on_spot(move |x, y| {
        // The window can ask while an edit is under way.
        let Ok(e) = e.try_borrow() else { return 0 };
        let Some((_, grip)) = e.chart_at(x, y) else {
            return 0;
        };
        let rtl = e.current().right_to_left;
        match (grip.across, grip.down) {
            (0, 0) => 1,
            (0, _) => 2,
            (_, 0) => 3,
            // From the left at the top to the right at the bottom, or the other way.
            (a, d) if (a == d) != rtl => 4,
            _ => 5,
        }
    });
    let weak = win.as_weak();
    let e = editor.clone();
    chart_box.on_run(move |kind| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = e.borrow_mut();
        // An arrow only shows where the chart goes. It is there when the key is let go.
        if e.nudge_chart(&kind) {
            e.paint(&w);
            return true;
        }
        let result = e.commit_here(&w);
        let result = result.and_then(|()| e.run_chart(&w, &kind));
        e.finish(&w, result)
    });

    let form = win.global::<ChartForm>();
    let weak = win.as_weak();
    let e = editor.clone();
    form.on_store(move || {
        let Some(w) = weak.upgrade() else { return true };
        let mut e = e.borrow_mut();
        e.close_chart_pane(&w)
    });
    let weak = win.as_weak();
    let e = editor.clone();
    form.on_run(move |kind, index, value| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = e.borrow_mut();
        let form = w.global::<ChartForm>();
        if let Some(field) = kind.strip_prefix("type-") {
            // Repaint the draft without resetting the field or recording an edit.
            form.set_message("".into());
            let is_other = |typed: &(String, i32, String)| typed.0 != field || typed.1 != index;
            if e.charts.typed.as_ref().is_some_and(is_other) {
                // The other field was left.
                let result = e.commit_here(&w);
                e.finish(&w, result);
            }
            let charts = &mut e.charts;
            match (field, &mut charts.new) {
                ("new-name", Some((name, _))) => *name = value.into(),
                ("new-values", Some((_, values))) => *values = value.into(),
                _ => charts.typed = Some((field.to_owned(), index, value.into())),
            }
            e.paint(&w);
            return true;
        }
        if kind == "close" {
            e.charts.new = None;
        }
        let result = e.commit_here(&w);
        let result = result.and_then(|()| e.run_chart_form(&w, &kind, index, &value));
        form.set_message(match &result {
            Err(error) => editor_error(error, w.get_ui_rtl()).into(),
            Ok(()) => "".into(),
        });
        // The fields show what the chart has.
        form.set_turns(form.get_turns().wrapping_add(1));
        let done = e.finish(&w, result);
        e.sync_charts(&w);
        done
    });
}

impl Editor {
    pub(super) fn has_chart(&self) -> bool {
        self.charts.selected.is_some()
    }

    pub(super) fn chosen_picture(&self) -> Option<usize> {
        let (i, revision) = self.charts.picture?;
        (revision == self.session.revision()
            && self.charts.of.0 == self.sheet
            && i < self.current().images.len())
        .then_some(i)
    }

    pub(super) fn choose_picture(&mut self, at: Option<usize>) {
        self.charts.selected = None;
        self.charts.picture = at.map(|i| (i, self.session.revision()));
        self.charts.of = self.charts_of();
    }

    fn selected_object(&self) -> Option<Object> {
        self.charts
            .selected
            .map(Object::Chart)
            .or_else(|| self.chosen_picture().map(Object::Picture))
    }

    fn object_place(&self, object: Object) -> Option<[f64; 4]> {
        match object {
            Object::Chart(i) => self.chart_place(i),
            Object::Picture(i) => Some(self.layout.place_of(&self.current().images.get(i)?.anchor)),
        }
    }

    fn object_rect(&self, object: Object) -> Option<Rect> {
        let moving = self.charts.moving.filter(|m| m.object == object);
        let place = match moving {
            Some(moving) => moving.now,
            None => self.object_place(object)?,
        };
        Some(self.layout.on_screen(place, &self.viewport))
    }

    fn chart_place(&self, chart: usize) -> Option<[f64; 4]> {
        let chart = self.current().charts.get(chart)?;
        Some(self.layout.place_of(&chart.anchor))
    }

    /// The chart under the pointer, and where it would be held.
    fn chart_at(&self, x: f32, y: f32) -> Option<(Object, Grip)> {
        let (l, v) = (&self.layout, &self.viewport);
        let (side, top) = (
            l.header_col_width() * v.zoom,
            l.header_row_height() * v.zoom,
        );
        let rtl = self.current().right_to_left;
        let is_on_header = if rtl { x > v.width - side } else { x < side };
        if is_on_header || y < top {
            return None;
        }
        // The handles of the selected one are above all others.
        if let Some(object) = self.selected_object() {
            if let Some(grip) = self.object_rect(object).and_then(|r| grip_at(r, x, y, rtl)) {
                return Some((object, grip));
            }
        }
        let charts = (0..self.current().charts.len()).rev().map(Object::Chart);
        let pictures = self
            .current()
            .images
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, img)| !img.is_hidden && img.picture.is_some())
            .map(|(i, _)| Object::Picture(i));
        charts
            .chain(pictures)
            .find(|object| {
                self.object_rect(*object)
                    .is_some_and(|r| r.w >= 1. && r.h >= 1. && holds(r, x, y))
            })
            .map(|object| (object, WHOLE))
    }

    fn press_chart(&mut self, w: &Window, x: f32, y: f32) -> bool {
        // In the last selection a formula may still pick cells.
        let Some((object, grip)) = self.chart_at(x, y) else {
            if self.selected_object().is_some() {
                let result = self.commit_here(w);
                self.choose_picture(None);
                self.finish(w, result);
            }
            return false;
        };
        let result = self.commit_here(w);
        if self.finish(w, result) {
            match object {
                Object::Chart(chart) => self.select_chart(chart),
                Object::Picture(i) => self.choose_picture(Some(i)),
            }
            if self.session.ensure_editable().is_ok() {
                self.charts.moving = self.object_place(object).map(|place| Moving {
                    object,
                    grip,
                    from: Some((x, y)),
                    was: place,
                    now: place,
                    has_moved: false,
                });
            }
            self.sync_charts(w);
        }
        true
    }

    pub(super) fn select_chart(&mut self, chart: usize) {
        if self.charts.shown.is_some_and(|shown| shown != chart) {
            self.charts.shown = Some(chart);
            self.charts.row = 0;
            self.charts.new = None;
        }
        self.charts.picture = None;
        self.charts.selected = Some(chart);
        self.charts.of = self.charts_of();
    }

    fn charts_of(&self) -> (usize, usize, Option<SelectionRange>) {
        let count = self.current().charts.len();
        (self.sheet, count, self.viewport.selection)
    }

    fn drag_chart(&mut self, w: &Window, x: f32, y: f32) {
        let rtl = self.current().right_to_left;
        let zoom = self.viewport.zoom;
        let Some(moving) = &mut self.charts.moving else {
            return;
        };
        let Some((from_x, from_y)) = moving.from else {
            return;
        };
        let (dx, dy) = (x - from_x, y - from_y);
        if !moving.has_moved && dx.hypot(dy) < CLICK_PX {
            return;
        }
        moving.has_moved = true;
        let dx = if rtl { -dx } else { dx };
        let by = (f64::from(dx / zoom), f64::from(dy / zoom));
        moving.now = moved(moving.was, moving.grip, by);
        self.paint(w);
    }

    /// Move or size the selected chart with a key. `false` for other commands.
    fn nudge_chart(&mut self, kind: &str) -> bool {
        let mut words = kind.split('-');
        let (is_size, is_fine) = (kind.contains("size"), kind.contains("fine"));
        let (dx, dy) = match words.next() {
            Some("left") => (-1., 0.),
            Some("right") => (1., 0.),
            Some("up") => (0., -1.),
            Some("down") => (0., 1.),
            _ => return false,
        };
        let Some(object) = self.selected_object() else {
            return true;
        };
        // Then the reason is said below, once.
        if self.session.ensure_editable().is_err() {
            return false;
        }
        let Some(place) = self.object_place(object) else {
            return true;
        };
        let grip = match is_size {
            true => Grip { across: 1, down: 1 },
            false => WHOLE,
        };
        let old = self.charts.moving.filter(|m| m.object == object);
        let mut moving = old.unwrap_or(Moving {
            object,
            grip,
            from: None,
            was: place,
            now: place,
            has_moved: true,
        });
        let step = if is_fine { 1. } else { STEP };
        let dx = if self.current().right_to_left {
            -dx
        } else {
            dx
        };
        moving.now = moved(moving.now, grip, (dx * step, dy * step));
        moving.has_moved = true;
        self.charts.moving = Some(moving);
        true
    }

    /// Put a chart where it was moved, and what was typed in the pane in its chart. Both come
    /// before anything else that is done.
    pub(super) fn commit_charts(&mut self, w: &Window) -> Result<()> {
        let result = self.store_charts();
        if result.is_err() {
            let form = w.global::<ChartForm>();
            form.set_turns(form.get_turns().wrapping_add(1));
        }
        result
    }

    /// Put what was typed in the pane in the chart before the window closes. `false` if it
    /// does not fit. Then the pane says why.
    pub(super) fn commit_chart_pane(&mut self, w: &Window) -> bool {
        if self.charts.typed.is_none() && self.charts.moving.is_none() {
            return true;
        }
        let result = self.commit_charts(w);
        self.tell_chart_pane(w, result)
    }

    /// The same when the pane gives way, also with a series that was typed and not added yet.
    pub(super) fn close_chart_pane(&mut self, w: &Window) -> bool {
        self.tell_brought_in(w);
        self.commit_chart_pane(w) && self.add_typed_series(w)
    }

    /// The question says that something from the pane is in it. A text that is what the chart
    /// has already is not.
    fn tell_brought_in(&self, w: &Window) {
        let typed = self.charts.typed.as_ref().zip(self.charts.shown);
        let is_new = typed.is_some_and(|((field, index, text), chart)| {
            let change = self.typed_change(chart, field, *index as usize, text);
            !matches!(change, Ok(None))
        });
        if is_new || self.charts.has_new() {
            w.set_brought_in(true);
        }
    }

    fn add_typed_series(&mut self, w: &Window) -> bool {
        if !self.charts.has_new() {
            return true;
        }
        let result = self.run_chart_form(w, "add", 0, "");
        self.tell_chart_pane(w, result)
    }

    /// Say in the pane what became of its text, and show the charts. Whether it is done.
    fn tell_chart_pane(&mut self, w: &Window, result: Result<()>) -> bool {
        w.global::<ChartForm>().set_message(match &result {
            Err(error) => editor_error(error, w.get_ui_rtl()).into(),
            Ok(()) => "".into(),
        });
        let is_done = result.is_ok();
        if is_done && w.get_draft() != w.get_original() {
            // What is typed in a cell is asked about next, so it has to stay.
            self.sync_revision(w);
            self.paint(w);
        } else {
            self.finish(w, result);
        }
        self.sync_charts(w);
        is_done
    }

    /// The same when the session ends or the window is asked to close. A text that does not fit
    /// stays, also in its field, and the pane says why.
    pub(super) fn commit_last_chart(&mut self, w: &Window) -> bool {
        self.tell_brought_in(w);
        if self.charts.typed.is_none() && self.charts.moving.is_none() {
            return self.add_typed_series(w);
        }
        let typed = self.charts.typed.clone();
        let result = self.store_charts();
        let is_done = self.tell_chart_pane(w, result);
        if !is_done {
            self.charts.typed = typed;
        }
        is_done && self.add_typed_series(w)
    }

    /// What would be put in the workbook next, if it fits. Nothing changes here.
    pub(super) fn waiting_in_charts(&self) -> Waiting {
        let moving = self.charts.moving;
        let moving = moving.filter(|m| m.has_moved && m.now != m.was);
        let typed = self.charts.typed.as_ref().zip(self.charts.shown);
        let change = typed.and_then(|((field, index, text), chart)| {
            let change = self.typed_change(chart, field, *index as usize, text);
            Some((chart, change.ok()??))
        });
        Waiting {
            sheet: self.sheet,
            place: moving.map(|m| (m.object, m.now)),
            change,
        }
    }

    pub(super) fn chart_preview(&self) -> Option<ChartPreview> {
        let waiting = self.waiting_in_charts();
        if let Some((chart, place)) = waiting.place {
            return Some(match chart {
                Object::Picture(i) => ChartPreview::Picture(i, place),
                Object::Chart(i) => ChartPreview::Place(i, place),
            });
        }
        let (chart, change) = waiting.change.or_else(|| {
            if !self.charts.has_new() || self.charts.typed.is_some() {
                return None;
            }
            let (name, values) = self.charts.new.clone()?;
            Some((self.charts.shown?, ChartChange::AddSeries { name, values }))
        })?;
        // Incomplete ranges and numbers display the last committed chart.
        self.session.preview_chart(self.sheet, chart, &change).ok()
    }

    /// Something is typed for a chart or moved, and is not in the workbook. Unlike in
    /// [`Self::chart_state`], a text that does not fit counts too.
    #[cfg(feature = "cloud")]
    pub(super) fn has_open_chart_edit(&self) -> bool {
        let moving = self.charts.moving;
        let has_moved = moving.is_some_and(|m| m.has_moved && m.now != m.was);
        let is_open = |(field, index, text): &(String, i32, String)| {
            let change = (self.charts.shown)
                .map(|chart| self.typed_change(chart, field, *index as usize, text));
            !matches!(change, Some(Ok(None)))
        };
        has_moved || self.charts.has_new() || self.charts.typed.as_ref().is_some_and(is_open)
    }

    /// A number for what waits, or 0 if nothing does.
    pub(super) fn chart_state(&self) -> u64 {
        // Most looks end here.
        if self.charts.typed.is_none() && self.charts.moving.is_none() {
            return 0;
        }
        let waiting = self.waiting_in_charts();
        if waiting.place.is_none() && waiting.change.is_none() {
            return 0;
        }
        let mut hasher = DefaultHasher::new();
        waiting.sheet.hash(&mut hasher);
        let place = waiting.place;
        let place = place.map(|(chart, place)| (chart, place.map(f64::to_bits)));
        place.hash(&mut hasher);
        self.charts.shown.hash(&mut hasher);
        let typed = self.charts.typed.as_ref();
        typed.filter(|_| waiting.change.is_some()).hash(&mut hasher);
        hasher.finish().max(1)
    }

    fn store_charts(&mut self) -> Result<()> {
        let moving = self.charts.moving.take();
        let moving = moving.filter(|m| m.has_moved && m.now != m.was);
        let typed = self.charts.typed.take();
        if moving.is_none() && typed.is_none() {
            return Ok(());
        }
        let before = self.place();
        let sheet = self.sheet;
        if let Some(Moving { object, now, .. }) = moving {
            object.place(&mut self.session, sheet, now)?;
            match object {
                Object::Chart(i) => self.show_chart_place(i),
                Object::Picture(i) => {
                    self.choose_picture(Some(i));
                    self.show_place(now);
                }
            }
        }
        if let (Some((field, index, text)), Some(chart)) = (typed, self.charts.shown) {
            if let Some(change) = self.typed_change(chart, &field, index as usize, &text)? {
                self.session.change_chart(sheet, chart, &change)?;
            }
        }
        self.remember_place(before);
        Ok(())
    }

    /// What a text in a field of the pane stands for. `None` when it is what the chart has.
    fn typed_change(
        &self,
        chart: usize,
        field: &str,
        index: usize,
        text: &str,
    ) -> Result<Option<ChartChange>> {
        use ChartChange as C;
        let info = self.session.chart_info(self.sheet, chart);
        let info = info.ok_or_else(|| invalid(CHART_GONE_MESSAGE))?;
        let own = || Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let numeric = || match text.trim() {
            "" => Ok(None),
            text => match typed_number(text, crate::region::region()) {
                Some(number) => Ok(Some(number)),
                None => Err(invalid(NUMBER_MESSAGE)),
            },
        };
        let look = &info.look;
        let (min, max, step) = (look.min, look.max, look.step);
        let series = info.series.get(index);
        Ok(match field {
            "error-values" => {
                let current = self.current().charts[chart]
                    .series
                    .get(index)
                    .and_then(|s| s.errors.as_ref());
                let value = || numeric()?.ok_or_else(|| invalid(NUMBER_MESSAGE));
                let updated = match current {
                    Some(Errors::Fixed(_)) => Errors::Fixed(value()?),
                    Some(Errors::Percentage(_)) => Errors::Percentage(value()?),
                    Some(Errors::Deviation(_)) => Errors::Deviation(value()?),
                    Some(Errors::Custom { .. }) => {
                        let (plus, minus) = text
                            .split_once('/')
                            .ok_or_else(|| invalid(NUMBER_MESSAGE))?;
                        let list = |input: &str| {
                            input
                                .split_whitespace()
                                .map(|x| {
                                    typed_number(x, crate::region::region())
                                        .ok_or_else(|| invalid(NUMBER_MESSAGE))
                                })
                                .collect::<Result<Vec<_>>>()
                        };
                        Errors::Custom {
                            plus: list(plus)?,
                            minus: list(minus)?,
                        }
                    }
                    _ => return Ok(None),
                };
                (current != Some(&updated)).then_some(C::ErrorBars(index, Some(updated)))
            }
            "title" => (own() != info.title).then(|| C::Title(own())),
            "across-title" => (own() != look.across.title).then(|| C::AxisTitle(false, own())),
            "up-title" => (own() != look.up.title).then(|| C::AxisTitle(true, own())),
            "min" => {
                let min = numeric()?;
                (min != look.min).then_some(C::Scale { min, max, step })
            }
            "max" => {
                let max = numeric()?;
                (max != look.max).then_some(C::Scale { min, max, step })
            }
            "step" => {
                let step = numeric()?;
                (step != look.step).then_some(C::Scale { min, max, step })
            }
            "format" => {
                let code = own();
                if !code.as_deref().is_none_or(number_format_is_valid) {
                    return Err(invalid(NUMBER_FORMAT_MESSAGE));
                }
                (code != look.format).then_some(C::Format(code))
            }
            "range" => (own() != info.range).then(|| C::Range {
                cells: text.to_owned(),
                in_rows: info.in_rows,
            }),
            "categories" => {
                (text.trim() != info.categories).then(|| C::Categories(text.to_owned()))
            }
            "name" => series
                .filter(|series| series.name_source != text.trim())
                .map(|_| C::SeriesName(index, text.to_owned())),
            "values" => series
                .filter(|series| series.values != text.trim())
                .map(|_| C::SeriesValues(index, text.to_owned())),
            _ => None,
        })
    }

    pub(super) fn run_chart(&mut self, w: &Window, kind: &str) -> Result<()> {
        let ar = w.get_ui_rtl();
        if let Some(i) = self.chosen_picture() {
            match kind {
                "leave" => {
                    self.choose_picture(None);
                    return Ok(());
                }
                "commit" => return Ok(()),
                "delete" => {
                    let before = self.place();
                    self.session.delete_picture(self.sheet, i)?;
                    self.choose_picture(None);
                    self.remember_place(before);
                    return Ok(());
                }
                _ => {}
            }
        }
        let count = self.current().charts.len();
        let chosen = self.charts.selected.filter(|chart| *chart < count);
        match kind {
            "leave" => {
                self.charts.selected = None;
                return Ok(());
            }
            "next" | "previous" | "first" => {
                if count == 0 {
                    return Err(invalid(NO_CHARTS));
                }
                let next = match (chosen, kind) {
                    (Some(chart), "next") => (chart + 1) % count,
                    (Some(chart), "previous") => (chart + count - 1) % count,
                    (Some(chart), _) => chart,
                    (None, _) => 0,
                };
                self.select_chart(next);
                self.show_chart_place(next);
                return Ok(());
            }
            _ => {}
        }
        let Some(chart) = chosen else {
            return Err(invalid(match count {
                0 => NO_CHARTS,
                _ => CHART_GONE_MESSAGE,
            }));
        };
        match kind {
            // A key that was let go: the chart is in its place already.
            "commit" => {}
            "copy" => self.copy_chart(chart, ar)?,
            "cut" => {
                self.session.ensure_editable()?;
                self.copy_chart(chart, ar)?;
                self.remove_chart(chart)?;
            }
            "delete" => self.remove_chart(chart)?,
            "duplicate" => {
                let [x, y, width, height] = self.chart_place(chart).unwrap_or_default();
                let copy = self
                    .session
                    .copy_chart(self.sheet, chart, (width, height))?;
                self.put_chart(&copy, (x + BESIDE, y + BESIDE))?;
            }
            "paste" => {
                if !self.paste_chart()? {
                    return Err(invalid("Nothing to paste."));
                }
            }
            // Nothing in the workbook can change, and this says why.
            _ => self.session.ensure_editable()?,
        }
        Ok(())
    }

    fn remove_chart(&mut self, chart: usize) -> Result<()> {
        let before = self.place();
        self.session.delete_chart(self.sheet, chart)?;
        self.charts.selected = None;
        self.charts.shown = None;
        self.remember_place(before);
        Ok(())
    }

    fn put_chart(&mut self, copy: &ChartCopy, at: (f64, f64)) -> Result<()> {
        let before = self.place();
        let chart = self.session.paste_chart(self.sheet, copy, at)?;
        self.select_chart(chart);
        self.show_chart_place(chart);
        self.remember_place(before);
        Ok(())
    }

    /// Other apps get the names and numbers of the chart.
    fn copy_chart(&mut self, chart: usize, ar: bool) -> Result<()> {
        let [_, _, width, height] = self.chart_place(chart).unwrap_or_default();
        let copy = self
            .session
            .copy_chart(self.sheet, chart, (width, height))?;
        let sheet = self.current();
        let shown = sheet.charts[chart].resolved(self.session.workbook(), sheet);
        let mut text = String::new();
        let clean = |text: &str| text.replace(['\t', '\n', '\r'], " ");
        for series in &shown.series {
            text.push('\t');
            text.push_str(&clean(series.name.as_deref().unwrap_or_default()));
        }
        let first = shown.series.first();
        let points = shown.series.iter().map(|s| s.cached_values.len()).max();
        for at in 0..points.unwrap_or(0) {
            text.push('\n');
            let name = first.and_then(|series| series.cached_categories.get(at));
            text.push_str(&clean(name.map_or("", String::as_str)));
            for series in &shown.series {
                text.push('\t');
                let value = series.cached_values.get(at);
                if let Some(value) = value.filter(|_| !series.missing.contains(&at)) {
                    text.push_str(&value.to_string());
                }
            }
        }
        if self.clipboard.set_text(&text).is_err() {
            tracing::warn!("could not copy the chart");
            // It is still copied for this window, but not over what is on the clipboard.
            return Err(invalid(match ar {
                true => "تعذّر النسخ. الحافظة غير متاحة الآن.",
                false => "Could not copy. The clipboard is not available right now.",
            }));
        }
        self.copied = None;
        self.charts.copied = Some(Copied { chart: copy, text });
        Ok(())
    }

    /// Cells were copied, so the chart is not what the next paste is about.
    pub(super) fn forget_copied_chart(&mut self) {
        self.charts.copied = None;
    }

    /// Paste the chart that was copied here last. `false` if something else is on the
    /// clipboard now.
    pub(super) fn paste_chart(&mut self) -> Result<bool> {
        let Some(copied) = &self.charts.copied else {
            return Ok(false);
        };
        let content = self.clipboard.read().unwrap_or_default();
        let plain = |text: &str| text.replace('\r', "");
        let is_there = content.html.is_none()
            && content.spreadsheet.is_none()
            && content.text.as_deref().map(plain) == Some(plain(&copied.text));
        if !is_there {
            return Ok(false);
        }
        if !copied.chart.fits(&self.session) {
            return Err(invalid(STALE_CHART_MESSAGE));
        }
        let chart = copied.chart.clone();
        let at = match self
            .charts
            .selected
            .and_then(|chart| self.chart_place(chart))
        {
            Some([x, y, ..]) => (x + BESIDE, y + BESIDE),
            None => {
                let (row, col) = self.active();
                (self.layout.col_offset(col), self.layout.row_offset(row))
            }
        };
        self.put_chart(&chart, at)?;
        Ok(true)
    }

    /// Scroll to a chart. Of one that is larger than the grid, its start is seen.
    fn show_chart_place(&mut self, chart: usize) {
        if let Some(place) = self.chart_place(chart) {
            self.show_place(place);
        }
    }

    fn show_place(&mut self, [x, y, width, height]: [f64; 4]) {
        let (view_w, view_h) = self.grid_size();
        let v = &mut self.viewport;
        let to = |old: f64, start: f64, size: f64, view: f64| {
            old.max(start + size - view).min(start).max(0.)
        };
        v.scroll_x = to(v.scroll_x, x, width, view_w);
        v.scroll_y = to(v.scroll_y, y, height, view_h);
    }

    fn run_chart_form(&mut self, w: &Window, kind: &str, index: i32, value: &str) -> Result<()> {
        use ChartChange as C;
        // Anything else that somebody does is a no.
        let asked = self.charts.asked.take();
        match kind {
            "open" => {
                if self.charts.selected.is_none() {
                    self.run_chart(w, "first")?;
                }
                self.charts.shown = self.charts.selected;
                self.charts.row = 0;
                self.charts.new = None;
                return Ok(());
            }
            "close" => {
                self.charts.shown = None;
                return Ok(());
            }
            // What was typed is in the chart now.
            "apply" | "show" => {
                self.charts.asked = asked;
                return Ok(());
            }
            _ => {}
        }
        let sheet = self.sheet;
        let chart = self.charts.shown;
        let info = chart.and_then(|chart| self.session.chart_info(sheet, chart));
        let (chart, info) = (chart.zip(info)).ok_or_else(|| invalid(CHART_GONE_MESSAGE))?;
        let at = index as usize;
        let row = self.charts.row;
        let look = &info.look;
        let count = info.series.len();
        let mut next_row = row;
        let selected = self.current().charts[chart].series.get(row);
        let change = match kind {
            "data-table" => C::DataTable(!look.data_table),
            "trend" | "equation" | "r-squared" => {
                let s = selected.ok_or_else(|| invalid(CHART_GONE_MESSAGE))?;
                let t = if kind == "trend" {
                    TRENDS.get(at).copied().flatten()
                } else {
                    s.trend
                };
                C::Trendline(
                    row,
                    t,
                    s.equation ^ (kind == "equation"),
                    s.r_squared ^ (kind == "r-squared"),
                )
            }
            "errors" => {
                let e = match at {
                    1 => Some(Errors::Fixed(1.)),
                    2 => Some(Errors::Percentage(5.)),
                    3 => Some(Errors::Deviation(1.)),
                    4 => Some(Errors::Standard),
                    5 => {
                        let n = self.points(&info).max(1);
                        Some(Errors::Custom {
                            plus: vec![1.; n],
                            minus: vec![1.; n],
                        })
                    }
                    _ => None,
                };
                C::ErrorBars(row, e)
            }
            "row" => {
                self.charts.row = at;
                return Ok(());
            }
            "new" => {
                self.session.ensure_editable()?;
                self.charts.began = self.series_from_cells();
                self.charts.new = Some(self.charts.began.clone());
                return Ok(());
            }
            "no-new" => {
                self.charts.new = None;
                return Ok(());
            }
            "add" => {
                let (name, values) = self.charts.new.clone().unwrap_or_default();
                next_row = count;
                C::AddSeries { name, values }
            }
            "remove" => {
                next_row = row.min(count.saturating_sub(2));
                C::RemoveSeries(row)
            }
            "up" if row > 0 => {
                next_row = row - 1;
                C::SwapSeries(row - 1)
            }
            "down" if row + 1 < count => {
                next_row = row + 1;
                C::SwapSeries(row)
            }
            "bins" if at < BINS.len() => C::Binning(BINS[at]),
            "subtotal" => C::Subtotal(at),
            "kind" => match kinds_for(info.kind).get(at) {
                Some(kind) if *kind != info.kind => {
                    let lost = self.session.series_lost(sheet, chart, *kind);
                    if lost > 0 {
                        // Nothing brings these back in a file, so somebody has to say yes.
                        tracing::debug!(lost, "asked before a chart loses series");
                        self.charts.asked = Some((chart, *kind));
                        return Ok(());
                    }
                    C::Kind(*kind)
                }
                _ => return Ok(()),
            },
            "kind-yes" => match asked.filter(|(own, _)| *own == chart) {
                Some((_, kind)) => C::Kind(kind),
                None => return Ok(()),
            },
            "kind-no" => return Ok(()),
            "legend" => match LEGENDS.get(at) {
                Some(place) if *place != look.legend => C::Legend(*place),
                _ => return Ok(()),
            },
            "labels" => C::Labels(!self.has_labels(&info)),
            "across" => C::AxisShown(false, look.across.is_hidden),
            "up-axis" => C::AxisShown(true, look.up.is_hidden),
            "grid" => C::Grid(look.has_no_grid),
            "from-right" => C::FromRight(!self.is_from_right(&info)),
            "format" => match FORMATS.get(at) {
                Some(code) => C::Format(code.map(str::to_owned)),
                None => return Ok(()),
            },
            "rows" => {
                let in_rows = at == 1;
                let Some(cells) = info.range.clone() else {
                    return Err(invalid(CHART_RANGE_MESSAGE));
                };
                if in_rows == info.in_rows {
                    return Ok(());
                }
                next_row = 0;
                C::Range { cells, in_rows }
            }
            "selected-cells" => {
                self.one_area()?;
                let (top, left, bottom, right) = self.selected_cells();
                let area = jadawel_core::model::MergedRange::clamped(top, left, bottom, right);
                let area = jadawel_core::edit::used_part(self.current(), area);
                next_row = 0;
                C::Range {
                    cells: range_text(area),
                    in_rows: info.in_rows,
                }
            }
            "color" => {
                let color = parse_colour(value).ok_or_else(|| invalid(COLOUR_MESSAGE))?;
                C::Color(row, color)
            }
            "map-color" => {
                let color = parse_colour(value).ok_or_else(|| invalid(COLOUR_MESSAGE))?;
                let Some(mut colors) = info.map_colors else {
                    return Ok(());
                };
                *colors.get_mut(at).ok_or_else(|| invalid(COLOUR_MESSAGE))? = color;
                C::MapColors(colors)
            }
            _ => return Ok(()),
        };
        let before = self.place();
        self.session.change_chart(sheet, chart, &change)?;
        if kind == "add" {
            self.charts.new = None;
        }
        self.charts.row = next_row;
        self.remember_place(before);
        Ok(())
    }

    /// A color for the selected series, from the dialog.
    pub(super) fn color_chart(&mut self, w: &Window, value: &str) -> Result<()> {
        self.run_chart_form(w, "color", 0, value)
    }

    /// The same for the smallest, the middle or the largest value on a map.
    pub(super) fn color_map(&mut self, w: &Window, at: i32, value: &str) -> Result<()> {
        self.run_chart_form(w, "map-color", at, value)
    }

    /// The selected cells as a new series: its name, if they begin with one, and its values.
    fn series_from_cells(&self) -> (String, String) {
        let (top, left, bottom, right) = self.selected_cells();
        let area = jadawel_core::model::MergedRange::clamped(top, left, bottom, right);
        let area = jadawel_core::edit::used_part(self.current(), area);
        let is_line = area.start_row == area.end_row || area.start_col == area.end_col;
        let is_one = (area.start_row, area.start_col) == (area.end_row, area.end_col);
        if !is_line || is_one {
            return Default::default();
        }
        let first = (self.current().get_cell(area.start_row, area.start_col))
            .is_some_and(|cell| matches!(cell.value, CellValue::Text(_) | CellValue::RichText(_)));
        if !first {
            return (String::new(), range_text(area));
        }
        let mut values = area;
        if area.start_row == area.end_row {
            values.start_col += 1;
        } else {
            values.start_row += 1;
        }
        let name = format_cell_ref(area.start_row, area.start_col);
        (format!("={name}"), range_text(values))
    }

    /// Whether the numbers are at the points, also when the file does not say it.
    fn has_labels(&self, info: &ChartInfo) -> bool {
        let points = info.series.len() * self.points(info);
        let by_itself = matches!(
            info.kind,
            ChartKind::Pie | ChartKind::Treemap | ChartKind::Sunburst | ChartKind::Funnel
        ) || (info.kind == ChartKind::Column && points <= 6);
        info.look.labels.unwrap_or(by_itself)
    }

    fn points(&self, info: &ChartInfo) -> usize {
        let chart = self
            .charts
            .shown
            .and_then(|at| self.current().charts.get(at));
        let first = chart.and_then(|chart| chart.series.first());
        let count = first.map_or(0, |series| series.cached_values.len());
        count.max(info.slices.len())
    }

    fn is_from_right(&self, info: &ChartInfo) -> bool {
        (info.look.from_right).unwrap_or(self.current().right_to_left)
    }

    /// The outline of the selected chart, and what a screen reader says about it.
    pub(super) fn sync_chart_box(&self, w: &Window) {
        let chart_box = w.global::<ChartBox>();
        let ar = w.get_ui_rtl();
        let sheet = self.current();
        let chosen = self.charts.selected.and_then(|at| {
            let chart = sheet.charts.get(at)?;
            Some((at, chart, self.object_rect(Object::Chart(at))?))
        });
        chart_box.set_held(self.charts.moving.is_some_and(|m| m.from.is_some()));
        chart_box.set_picture(self.chosen_picture().is_some());
        if let Some(i) = self.chosen_picture() {
            if let Some(rect) = self.object_rect(Object::Picture(i)) {
                let image = &sheet.images[i];
                let label = image
                    .description
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&image.name);
                let [x, y, width, height] = self
                    .charts
                    .moving
                    .map(|m| m.now)
                    .unwrap_or_else(|| self.layout.place_of(&image.anchor));
                let cell = format_cell_ref(self.layout.row_at_y(y), self.layout.col_at_x(x));
                let size = format!("\u{2066}{cell} · {width:.0} × {height:.0}\u{2069}");
                let kind = if ar { "صورة" } else { "Picture" };
                chart_box.set_at_x(rect.x);
                chart_box.set_at_y(rect.y);
                chart_box.set_width(rect.w);
                chart_box.set_height(rect.h);
                chart_box.set_name(format!("{kind} \u{2068}{label}\u{2069} · {size}").into());
                chart_box.set_note(if self.charts.moving.is_some_and(|m| m.has_moved) {
                    size.into()
                } else {
                    SharedString::default()
                });
                chart_box.set_selected(true);
                return;
            }
        }
        let Some((at, chart, rect)) = chosen else {
            chart_box.set_selected(false);
            chart_box.set_name("".into());
            chart_box.set_note("".into());
            return;
        };
        chart_box.set_at_x(rect.x);
        chart_box.set_at_y(rect.y);
        chart_box.set_width(rect.w);
        chart_box.set_height(rect.h);
        let kind = kind_name(chart.kind, ar);
        let title = chart.display_title(self.session.workbook(), sheet);
        let title = title.map_or_else(String::new, |t| format!(" \u{2068}{t}\u{2069}"));
        let (at, all) = (at + 1, sheet.charts.len());
        let mut name = match ar {
            true => format!("{kind}{title}، {at} من {all}"),
            false => format!("{kind}{title}, {at} of {all}"),
        };
        for (visible, en, arabic) in [
            (
                chart.look.flat,
                "3D shown flat",
                "عرض مسطح لمخطط ثلاثي الأبعاد",
            ),
            (chart.look.data_table, "Data table", "جدول البيانات"),
            (
                chart.series.iter().any(|s| s.secondary),
                "Second axis",
                "محور ثانٍ",
            ),
            (
                chart.series.iter().any(|s| s.trend.is_some()),
                "Trend line",
                "خط اتجاه",
            ),
            (
                chart.series.iter().any(|s| s.errors.is_some()),
                "Error bars",
                "أشرطة الخطأ",
            ),
        ] {
            if visible {
                name.push_str(" · ");
                name.push_str(if ar { arabic } else { en });
            }
        }
        if let Some(Some(description)) =
            jadawel_core::chart_edit::accessibility::chart_descriptions(sheet).get(at - 1)
        {
            name.push_str(&format!(" · \u{2068}{description}\u{2069}"));
        }
        if chart.kind.modern() {
            let resolved = chart.resolved(self.session.workbook(), sheet);
            name.push_str(" · ");
            name.push_str(&jadawel_core::modern_chart::summary(&resolved, ar));
        }
        let note = self.charts.moving.filter(|m| m.has_moved).map(|moving| {
            let [x, y, width, height] = moving.now;
            let cell = format_cell_ref(self.layout.row_at_y(y), self.layout.col_at_x(x));
            let size = format!("\u{2066}{cell} · {width:.0} × {height:.0}\u{2069}");
            name.push_str(if ar {
                "، الموضع والحجم بالبكسل "
            } else {
                ", position and size in pixels "
            });
            name.push_str(&size);
            size
        });
        chart_box.set_name(name.into());
        chart_box.set_note(note.unwrap_or_default().into());
        chart_box.set_selected(true);
    }

    pub(super) fn sync_charts(&mut self, w: &Window) {
        let now = self.charts_of();
        let old = self.charts.of;
        if (now.0, now.1) != (old.0, old.1) {
            // It could be another chart that has the number now.
            self.charts = State {
                copied: self.charts.copied.take(),
                ..State::default()
            };
        } else if now.2 != old.2 {
            // Somebody went to other cells. The pane stays, so that they can be used in it.
            self.charts.selected = None;
            self.charts.picture = None;
        }
        self.charts.of = now;
        self.sync_chart_box(w);
        self.sync_chart_form(w);
    }

    fn sync_chart_form(&mut self, w: &Window) {
        let form = w.global::<ChartForm>();
        let info = self.charts.shown;
        let info = info.and_then(|chart| self.session.chart_info(self.sheet, chart));
        let Some(info) = info else {
            self.charts.shown = None;
            form.set_open(false);
            return;
        };
        let ar = w.get_ui_rtl();
        let say = |en: &'static str, arabic: &'static str| if ar { arabic } else { en };
        form.set_modern(info.kind.modern());
        form.set_map_data(info.kind == ChartKind::RegionMap);
        form.set_can_add(!info.kind.modern() || info.kind == ChartKind::BoxWhisker);
        form.set_histogram(matches!(
            info.kind,
            ChartKind::Histogram | ChartKind::Pareto
        ));
        let kinds = kinds_for(info.kind);
        let kind_names = kinds.iter().map(|kind| short_name(*kind, ar).into());
        form.set_kinds(model(kind_names.collect()));
        let map_colors = info.map_colors.iter().flatten().map(|c| shown(*c));
        form.set_map_colors(model(map_colors.collect()));
        let asked = self.charts.asked;
        let asked = asked.filter(|(chart, _)| self.charts.shown == Some(*chart));
        let lost = asked.map(|(chart, kind)| self.session.series_lost(self.sheet, chart, kind));
        form.set_question(match (asked, lost.filter(|lost| *lost > 0), ar) {
            (Some((_, kind)), Some(lost), true) => slint::format!(
                "نوع «{}» يعرض سلسلة واحدة. سيُحذف من المخطط باقي السلاسل، وعددها {lost}، ولا يمكن استرجاعها بعد حفظ المصنف وفتحه من جديد.",
                kind_name(kind, true)
            ),
            (Some((_, kind)), Some(lost), false) => slint::format!(
                "{} shows only one series. The other {lost} will be removed, and cannot come back after you save and open the workbook again.",
                kind_name(kind, false)
            ),
            _ => "".into(),
        });
        let kind = kinds.iter().position(|kind| *kind == info.kind);
        form.set_kind(kind.map_or(-1, |at| at as i32));
        form.set_kind_name(kind_name(info.kind, ar).into());
        form.set_has_data(info.changeable.data);
        form.set_has_axes(info.changeable.axes);
        let is_pie = info.kind == ChartKind::Pie;
        form.set_is_pie(is_pie);
        form.set_title(info.title.clone().unwrap_or_default().into());
        form.set_range(info.range.clone().unwrap_or_default().into());
        form.set_has_range(info.range.is_some());
        form.set_sides(names(&[
            say("Series in columns", "السلاسل في الأعمدة"),
            say("Series in rows", "السلاسل في الصفوف"),
        ]));
        form.set_side(i32::from(info.in_rows));
        form.set_categories(info.categories.as_str().into());

        let rows: Vec<ChartRow> = match is_pie {
            true => {
                let slices = info.slices.iter().take(200);
                let row = |(name, color): &(String, Color)| ChartRow {
                    text: name.as_str().into(),
                    cells: "".into(),
                    color: shown(*color),
                };
                slices.map(row).collect()
            }
            false => {
                let row = |(at, series): (usize, &SeriesInfo)| ChartRow {
                    text: match series.name.trim() {
                        "" if ar => slint::format!("السلسلة {}", at + 1),
                        "" => slint::format!("Series {}", at + 1),
                        name => name.into(),
                    },
                    cells: series.values.as_str().into(),
                    color: shown(series.color),
                };
                info.series.iter().enumerate().map(row).collect()
            }
        };
        self.charts.row = self.charts.row.min(rows.len().saturating_sub(1));
        let row = self.charts.row;
        form.set_data_table(info.look.data_table);
        let s = self
            .charts
            .shown
            .and_then(|at| self.current().charts.get(at))
            .and_then(|ch| ch.series.get(row));
        let first = self
            .charts
            .shown
            .and_then(|at| self.current().charts.get(at))
            .and_then(|c| c.series.first());
        let bins = first.map(|s| s.modern.bins).unwrap_or_default();
        form.set_binning(
            BINS.iter()
                .position(|b| *b == bins)
                .map_or(-1, |i| i as i32),
        );
        let totals = first
            .filter(|_| info.kind == ChartKind::Waterfall)
            .map(|s| {
                s.cached_values
                    .iter()
                    .take(4096)
                    .enumerate()
                    .map(|(i, v)| {
                        let label = s
                            .cached_categories
                            .get(i)
                            .map(String::as_str)
                            .unwrap_or_default();
                        let mark = if s.modern.subtotals.contains(&i) {
                            "✓ "
                        } else {
                            ""
                        };
                        SharedString::from(format!("{mark}{} · {label} · {v}", i + 1))
                    })
                    .collect()
            })
            .unwrap_or_default();
        form.set_totals(model(totals));
        form.set_analysis(s.is_some_and(|s| s.group.supports_analysis()));
        let t = s.and_then(|s| s.trend);
        form.set_trend(match t {
            Some(Trend::Polynomial(_)) => 4,
            Some(Trend::MovingAverage(_)) => 6,
            _ => TRENDS.iter().position(|v| *v == t).unwrap_or(0) as i32,
        });
        form.set_equation(s.is_some_and(|s| s.equation));
        form.set_r_squared(s.is_some_and(|s| s.r_squared));
        let errors = s.and_then(|s| s.errors.as_ref());
        form.set_errors(match errors {
            None => 0,
            Some(Errors::Fixed(_)) => 1,
            Some(Errors::Percentage(_)) => 2,
            Some(Errors::Deviation(_)) => 3,
            Some(Errors::Standard) => 4,
            Some(Errors::Custom { .. }) => 5,
        });
        form.set_error_values(
            match errors {
                Some(Errors::Fixed(v) | Errors::Percentage(v) | Errors::Deviation(v)) => {
                    v.to_string()
                }
                Some(Errors::Custom { plus, minus }) => {
                    let list = |values: &[f64]| {
                        values
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(" ")
                    };
                    format!("{} / {}", list(plus), list(minus))
                }
                _ => String::new(),
            }
            .into(),
        );
        form.set_selected_index(row as i32);
        form.set_rows(model(rows));
        form.set_series_count(info.series.len() as i32);
        // A pie shows its first series only.
        let series = info.series.get(if is_pie { 0 } else { row });
        form.set_name(series.map_or("", |s| s.name_source.as_str()).into());
        form.set_values(series.map_or("", |s| s.values.as_str()).into());
        form.set_adding(self.charts.new.is_some());
        let (new_name, new_values) = self.charts.new.clone().unwrap_or_default();
        form.set_new_name(new_name.into());
        form.set_new_values(new_values.into());

        let look = &info.look;
        form.set_legends(match ar {
            true => names(&[
                "بلا وسيلة إيضاح",
                "في الأعلى",
                "في الأسفل",
                "على اليسار",
                "على اليمين",
            ]),
            false => names(&["None", "Top", "Bottom", "Left", "Right"]),
        });
        let rtl = self.current().right_to_left;
        // Where it is when the file does not say it.
        let legend = match look.legend {
            LegendPlace::Auto if is_pie && rtl => LegendPlace::Left,
            LegendPlace::Auto if is_pie => LegendPlace::Right,
            LegendPlace::Auto if info.series.len() > 1 => LegendPlace::Bottom,
            LegendPlace::Auto => LegendPlace::Hidden,
            place => place,
        };
        let legend = LEGENDS.iter().position(|place| *place == legend);
        form.set_legend(legend.map_or(0, |at| at as i32));
        form.set_labels(self.has_labels(&info));
        form.set_from_right(self.is_from_right(&info));
        form.set_across_shown(!look.across.is_hidden);
        form.set_across_title(look.across.title.clone().unwrap_or_default().into());
        form.set_up_shown(!look.up.is_hidden);
        form.set_up_title(look.up.title.clone().unwrap_or_default().into());
        let text = |value: Option<f64>| {
            let value = value.map(|value| value.to_string());
            SharedString::from(value.unwrap_or_default())
        };
        form.set_min(text(look.min));
        form.set_max(text(look.max));
        form.set_step(text(look.step));
        form.set_grid(!look.has_no_grid);
        let as_cells = say("As in the cells", "كما في الخلايا");
        form.set_formats(names(&[
            as_cells,
            "1,234",
            "1,234.50",
            "12%",
            "12K",
            "١٬٢٣٤",
        ]));
        let format = FORMATS
            .iter()
            .position(|code| *code == look.format.as_deref());
        form.set_format(format.map_or(-1, |at| at as i32));
        form.set_code(look.format.clone().unwrap_or_default().into());
        form.set_open(true);
    }
}

fn range_text(area: jadawel_core::model::MergedRange) -> String {
    let first = format_cell_ref(area.start_row, area.start_col);
    let last = format_cell_ref(area.end_row, area.end_col);
    if first == last {
        first
    } else {
        format!("{first}:{last}")
    }
}

fn holds(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

fn grip_at(r: Rect, x: f32, y: f32, rtl: bool) -> Option<Grip> {
    let around = Rect::new(r.x - NEAR, r.y - NEAR, r.w + 2. * NEAR, r.h + 2. * NEAR);
    if !holds(around, x, y) {
        return None;
    }
    let side = |at: f32, start: f32, size: f32| -> i8 {
        // The middle handle of an edge is only near its middle.
        if (at - start).abs() <= NEAR {
            -1
        } else if (at - start - size).abs() <= NEAR {
            1
        } else {
            0
        }
    };
    let (across, down) = (side(x, r.x, r.w), side(y, r.y, r.h));
    let across = if rtl { -across } else { across };
    if (across, down) == (0, 0) && !holds(r, x, y) {
        return None;
    }
    Some(Grip { across, down })
}

/// Another place or size. `by` counts from the start of the sheet.
fn moved([x, y, w, h]: [f64; 4], grip: Grip, (dx, dy): (f64, f64)) -> [f64; 4] {
    if grip == WHOLE {
        return [(x + dx).max(0.), (y + dy).max(0.), w, h];
    }
    let edge = |start: f64, size: f64, by: f64, side: i8| match side {
        -1 => {
            let to = (start + by).clamp(0., (start + size - LEAST_SIZE).max(0.));
            (to, start + size - to)
        }
        1 => (start, (size + by).max(LEAST_SIZE)),
        _ => (start, size),
    };
    let (x, w) = edge(x, w, dx, grip.across);
    let (y, h) = edge(y, h, dy, grip.down);
    [x, y, w, h]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edge_moves_and_the_other_one_stays() {
        let start = Grip {
            across: -1,
            down: 0,
        };
        let place = [100., 50., 200., 100.];
        assert_eq!(moved(place, start, (30., 9.)), [130., 50., 170., 100.]);
        assert_eq!(moved(place, start, (500., 0.)), [268., 50., 32., 100.]);
        let corner = Grip { across: 1, down: 1 };
        assert_eq!(moved(place, corner, (-20., 10.)), [100., 50., 180., 110.]);
        assert_eq!(moved(place, WHOLE, (-500., 5.)), [0., 55., 200., 100.]);
    }

    #[test]
    fn the_handle_at_the_left_is_the_end_of_an_arabic_sheet() {
        let r = Rect::new(100., 100., 200., 100.);
        let grip = |rtl| grip_at(r, 102., 150., rtl).unwrap();
        assert_eq!((grip(false).across, grip(false).down), (-1, 0));
        assert_eq!((grip(true).across, grip(true).down), (1, 0));
        assert!(grip_at(r, 200., 150., false) == Some(WHOLE));
        assert!(grip_at(r, 90., 150., false).is_none());
    }

    #[test]
    fn a_chart_that_does_not_fit_costs_the_copy_nothing_else() {
        let mut session = EditSession::new_blank(false);
        session.set_cell_input(0, 0, 0, "kept").unwrap();
        let waiting = Waiting {
            sheet: 0,
            place: Some((Object::Chart(9), [0., 0., 200., 100.])),
            change: None,
        };
        let (book, is_all) = waiting.put_in(session.workbook().clone());
        assert!(!is_all);
        assert_eq!(book.sheets[0].formatted_cell_text(0, 0, &book), "kept");
        let nothing = Waiting {
            sheet: 0,
            place: None,
            change: None,
        };
        assert!(nothing.put_in(book).1);
    }
}

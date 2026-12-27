// SPDX-License-Identifier: MPL-2.0
//! Session-only worksheet auditing. The workbook is never changed by an audit.
use super::old_results::whole;
use super::*;
use crate::{Audit, AuditRow};
use jadawel_core::{
    formula::{
        audit::{self, Target},
        CellCoord,
    },
    model::BorderLineStyle,
    named_places, CellError, DisplayCommand, DisplayList, Workbook,
};

const PRECEDENTS: i32 = 220;
const DEPENDENTS: i32 = 221;
const CLEAR: i32 = 222;
const EVALUATE: i32 = 223;
const ERRORS: i32 = 224;
const CIRCULAR: i32 = 225;
const WATCH: i32 = 226;
const ADD: i32 = 227;
const SHOW: i32 = 228;
const PAGE: usize = 50;

#[derive(Default)]
pub(super) struct State {
    mode: i32,
    watches: Vec<(String, u32, u32)>,
    shown: std::collections::HashSet<String>,
    trace: Option<(CellCoord, bool, Vec<Target>)>,
    rows: Vec<(Target, String)>,
    page: usize,
    cached: Option<(u64, CellCoord, bool)>,
}

impl State {
    pub(super) fn rename(&mut self, old: &str, new: &str) {
        for (name, _, _) in &mut self.watches {
            if name.as_str() == old {
                new.clone_into(name);
            }
        }
        if self.shown.remove(old) {
            self.shown.insert(new.to_owned());
        }
    }

    pub(super) fn forget(&mut self, sheet: &str) {
        self.shown.remove(sheet);
        self.watches.retain(|(name, _, _)| name != sheet);
    }

    pub(super) fn shows(&self, sheet: &Sheet) -> bool {
        self.shown.contains(&sheet.name)
    }

    pub(super) fn draw(
        &self,
        sheet: usize,
        layout: &GridLayout,
        v: &Viewport,
        dl: &mut DisplayList,
    ) {
        let Some((at, forward, targets)) = self.trace.as_ref() else {
            return;
        };
        if sheet != at.0 {
            return;
        }
        let center = |t: Target| {
            let area = layout
                .merged_range_at(t.area.start_row, t.area.start_col)
                .unwrap_or(t.area);
            let rect = layout.audit_rect(area, v);
            (rect.x + rect.w / 2., rect.y + rect.h / 2.)
        };
        let origin = center(Target::cell(*at));
        let edge = if dl.right_to_left { 12. } else { v.width - 12. };
        let mut remote = false;
        for &target in targets.iter().take(1024) {
            let other = target.sheet != sheet;
            let point = if other {
                if remote {
                    continue;
                }
                remote = true;
                (edge, origin.1 + 24.)
            } else {
                let rect = layout.audit_rect(target.area, v);
                let (x, y) = (rect.x, rect.y);
                let (r, b) = (rect.x + rect.w, rect.y + rect.h);
                for (a, z) in [
                    ((x, y), (r, y)),
                    ((r, y), (r, b)),
                    ((r, b), (x, b)),
                    ((x, b), (x, y)),
                ] {
                    line(dl, a, z, BorderLineStyle::Thin);
                }
                center(Target::cell(target.first()))
            };
            let (start, end) = if *forward {
                (origin, point)
            } else {
                (point, origin)
            };
            arrow(dl, start, end, other);
        }
    }
}

type Point = (f32, f32);
fn line(dl: &mut DisplayList, (x1, y1): Point, (x2, y2): Point, style: BorderLineStyle) {
    dl.commands.push(DisplayCommand::StrokeLine {
        x1,
        y1,
        x2,
        y2,
        style,
        color: Color::rgb(38, 134, 235),
        background: None,
    });
}

fn arrow(dl: &mut DisplayList, start: Point, end: Point, remote: bool) {
    let (x, y) = end;
    let (dx, dy) = (x - start.0, y - start.1);
    let len = dx.hypot(dy);
    if len < 1. {
        return;
    }
    let (dx, dy) = (dx / len, dy / len);
    line(
        dl,
        start,
        end,
        if remote {
            BorderLineStyle::MediumDashed
        } else {
            BorderLineStyle::Medium
        },
    );
    for side in [-4., 4.] {
        line(
            dl,
            end,
            (x - 9. * dx + side * dy, y - 9. * dy - side * dx),
            BorderLineStyle::Medium,
        );
    }
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let weak = win.as_weak();
    let model = editor.clone();
    win.global::<Audit>().on_run(move |id, index| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return;
        };
        model.borrow_mut().run_audit(&w, id, index);
    });
}

fn why(error: CellError, ar: bool) -> &'static str {
    use CellError::*;
    let (en, arabic) = match error {
        Div0 => ("The divisor is zero or empty.", "المقسوم عليه صفر أو فارغ."),
        Na => ("A required value is unavailable.", "قيمة مطلوبة غير متاحة."),
        Name => ("Unknown name or function.", "اسم أو دالة غير معروفة."),
        Null => ("The ranges do not intersect.", "النطاقات لا تتقاطع."),
        Num => (
            "Invalid numeric argument or result.",
            "مدخل رقمي أو ناتج غير صالح.",
        ),
        Ref => ("The reference is invalid.", "مرجع غير صالح."),
        Value => ("Unexpected value type.", "نوع القيمة غير مناسب."),
        Circular => (
            "The formula refers back to itself, directly or indirectly.",
            "تشير الصيغة إلى نفسها مباشرة أو عبر خلايا أخرى.",
        ),
        Limit => ("Calculation limit exceeded.", "تجاوز الحساب الحد المسموح."),
        Spill => (
            "The result needs more empty cells.",
            "يحتاج الناتج إلى خلايا فارغة إضافية.",
        ),
        Calc => (
            "The calculation produced no usable result.",
            "لم ينتج الحساب قيمة صالحة.",
        ),
        Unknown => ("The result could not be calculated.", "تعذّر حساب الناتج."),
    };
    if ar {
        arabic
    } else {
        en
    }
}

impl Editor {
    fn run_audit(&mut self, w: &Window, id: i32, index: i32) {
        let (r, c) = self.active();
        let sheet = self.current().name.clone();
        let pane = w.global::<Audit>();
        let ar = w.get_ui_rtl();
        match id {
            SHOW => {
                if !self.audit.shown.remove(&sheet) {
                    self.audit.shown.insert(sheet);
                }
                self.sync_audit(w);
                pane.set_note(
                    if pane.get_showing() {
                        ""
                    } else if ar {
                        "إظهار النتائج "
                    } else {
                        "Showing results "
                    }
                    .into(),
                );
                self.paint(w);
                return;
            }
            CLEAR => {
                self.audit.trace = None;
                pane.set_note(
                    if ar {
                        "أزيلت الأسهم"
                    } else {
                        "Arrows removed"
                    }
                    .into(),
                );
                self.paint(w);
                return;
            }
            0 | 1 => {
                let i = self.audit.page * PAGE + index as usize;
                let Some(&(target, _)) = self.audit.rows.get(i) else {
                    return;
                };
                let (s, row, col) = target.first();
                if id == 1 {
                    if self.audit.mode != WATCH {
                        return;
                    }
                    let name = &self.session.workbook().sheets[s].name;
                    self.audit
                        .watches
                        .retain(|(n, r, c)| n != name || (*r, *c) != (row, col));
                } else {
                    let result = self.commit(w).and_then(|()| {
                        if !self
                            .session
                            .workbook()
                            .sheets
                            .get(s)
                            .is_some_and(Sheet::is_visible)
                        {
                            return Err(invalid("This cell is on a hidden sheet."));
                        }
                        self.sheet = s;
                        self.select_all_of(&[target.area]);
                        Ok(())
                    });
                    self.finish(w, result);
                    return;
                }
            }
            2 => self.audit.page = self.audit.page.saturating_add_signed(index as isize),
            3 => {}
            _ => {
                if id == ADD && !self.audit.watches.contains(&(sheet.clone(), r, c)) {
                    self.audit.watches.push((sheet, r, c));
                }
                self.audit.mode = if id == ADD { WATCH } else { id };
                self.audit.page = 0;
                self.audit.cached = None;
                pane.set_note("".into());
            }
        }
        self.sync_audit(w);
        self.paint(w);
    }

    pub(super) fn sync_audit(&mut self, w: &Window) {
        let pane = w.global::<Audit>();
        let ar = w.get_ui_rtl();
        let (r, c) = self.active();
        let at = (self.sheet, r, c);
        let wb = self.session.workbook();
        let state = &mut self.audit;
        pane.set_note("".into());
        pane.set_showing(state.shows(&wb.sheets[self.sheet]));
        if state
            .cached
            .is_some_and(|key| key.0 != self.session.revision())
        {
            state.trace = None;
        }
        if !pane.get_open() {
            return;
        }
        let focus = match state.mode {
            ERRORS | CIRCULAR => (0, 0, 0),
            PRECEDENTS | DEPENDENTS => state
                .trace
                .as_ref()
                .filter(|_| state.cached.is_some())
                .map_or(at, |trace| trace.0),
            _ => at,
        };
        let key = (self.session.revision(), focus, ar);
        if state.cached != Some(key) || state.mode == WATCH {
            state.cached = Some(key);
            state.rows.clear();
            match state.mode {
                PRECEDENTS | DEPENDENTS => {
                    let forward = state.mode == DEPENDENTS;
                    let targets = if forward {
                        audit::dependents(wb, focus)
                    } else {
                        audit::precedents(wb, focus)
                    };
                    for &t in &targets {
                        let text = if t.sheet != focus.0 {
                            if ar {
                                "ورقة أخرى"
                            } else {
                                "Other sheet"
                            }
                        } else {
                            ""
                        };
                        state.rows.push((t, text.into()));
                    }
                    state.trace = Some((focus, forward, targets));
                }
                EVALUATE => {
                    state.page = 0;
                    state.rows = audit::steps(wb, at)
                        .into_iter()
                        .map(|step| (Target::cell(at), whole(&step)))
                        .collect();
                }
                ERRORS | CIRCULAR => {
                    for (coord, err) in audit::check(wb, state.mode == CIRCULAR) {
                        state.rows.push((
                            Target::cell(coord),
                            format!("{} · {}", whole(err.as_str()), why(err, ar)),
                        ));
                    }
                }
                WATCH => {
                    for (name, row, col) in &state.watches {
                        if let Some(s) = wb.sheet_index_by_name(name) {
                            let coord = (s, *row, *col);
                            state.rows.push((
                                Target::cell(coord),
                                watch(wb, coord, self.source.as_deref(), ar),
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        let size = if state.mode == EVALUATE { 1 } else { PAGE };
        state.page = state.page.min(state.rows.len().saturating_sub(1) / size);
        let start = state.page * size;
        let rows: Vec<_> = state
            .rows
            .iter()
            .skip(start)
            .take(size)
            .map(|(target, detail)| {
                let (s, r, c) = target.first();
                let area = target.area;
                let mut address = format_cell_ref(r, c);
                if (r, c) != (area.end_row, area.end_col) {
                    address.push_str(&format!(":{}", format_cell_ref(area.end_row, area.end_col)));
                }
                let name = &wb.sheets[s].name;
                AuditRow {
                    cell: whole(&format!("{name}!{address}")).into(),
                    value: if matches!(state.mode, EVALUATE | ERRORS | CIRCULAR) {
                        String::new()
                    } else {
                        shown_text(wb, s, r, c)
                    }
                    .into(),
                    detail: detail.as_str().into(),
                }
            })
            .collect();
        pane.set_start(start as i32);
        pane.set_count(state.rows.len() as i32);
        if !pane.get_rows().iter().eq(rows.iter().cloned()) {
            pane.set_rows(ModelRc::new(VecModel::from(rows)));
        }
    }
}

fn watch(wb: &Workbook, (s, r, c): CellCoord, source: Option<&Path>, ar: bool) -> String {
    let sheet = &wb.sheets[s];
    let title = source
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .unwrap_or(&wb.title);
    let target = Target::cell((s, r, c));
    let name = named_places(wb, s)
        .into_iter()
        .find(|(_, places)| {
            matches!(places.as_slice(), [p] if p.sheet == s && p.cells == Some(target.area))
        })
        .map_or_else(|| "—".into(), |(n, _)| n);
    let formula = sheet
        .get_cell(r, c)
        .filter(|cell| cell.formula.is_some() && !sheet.hides_formula(wb, cell))
        .map_or_else(|| "—".into(), |cell| wb.input_text(cell));
    let (book, n, f) = if ar {
        ("المصنف", "الاسم", "الصيغة")
    } else {
        ("Workbook", "Name", "Formula")
    };
    format!(
        "{book} {}\n{n} {}\n{f} {}",
        whole(title),
        whole(&name),
        whole(&formula)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use jadawel_core::{MetricTextMeasurer, SourceFormat};

    #[test]
    fn arrowheads_follow_the_formula_in_both_sheet_directions() {
        for rtl in [false, true] {
            let mut wb = Workbook::new("Trace", SourceFormat::Xlsx);
            let mut sheet = Sheet::new("Data");
            sheet.right_to_left = rtl;
            wb.sheets.push(sheet);
            let sheet = &wb.sheets[0];
            let layout = GridLayout::for_editor(sheet);
            let vp = Viewport {
                zoom: 1.25,
                scroll_x: 15.,
                scroll_y: 5.,
                ..Default::default()
            };
            for forward in [false, true] {
                let mut dl = layout.build_display_list(&wb, sheet, &vp, &MetricTextMeasurer);
                let state = State {
                    trace: Some(((0, 2, 1), forward, vec![Target::cell((0, 3, 3))])),
                    ..Default::default()
                };
                let before = dl.commands.len();
                state.draw(0, &layout, &vp, &mut dl);
                let strokes = &dl.commands[before..];
                assert_eq!(strokes.len(), 7);
                let DisplayCommand::StrokeLine { x1, y1, x2, y2, .. } = &strokes[4] else {
                    panic!("Missing shaft")
                };
                let (from, to) = if forward {
                    ((2, 1), (3, 3))
                } else {
                    ((3, 3), (2, 1))
                };
                assert_eq!(layout.hit_test(*x1, *y1, &vp), Some(from));
                assert_eq!(layout.hit_test(*x2, *y2, &vp), Some(to));
                assert_eq!(x1 < x2, forward != rtl);
                for tip in &strokes[5..] {
                    assert!(matches!(tip,DisplayCommand::StrokeLine{x1,y1,..} if (x1,y1)==(x2,y2)));
                }
            }
        }
    }
}

// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::Accessibility;
use jadawel_core::chart_edit::accessibility::{Finding, Problem};

fn labels(problem: Problem, ar: bool) -> (&'static str, &'static str) {
    match (problem, ar) {
        (Problem::Picture(_), false) => ("Picture without a description", "Add description"),
        (Problem::Picture(_), true) => ("صورة بلا وصف", "إضافة وصف"),
        (Problem::Chart(_), false) => ("Chart without a description", "Add description"),
        (Problem::Chart(_), true) => ("مخطط بلا وصف", "إضافة وصف"),
        (Problem::Merge, false) => ("Merged cells in a table", "Unmerge"),
        (Problem::Merge, true) => ("خلايا مدمجة في جدول", "إلغاء الدمج"),
        (Problem::Contrast, false) => ("Low text contrast", "Change text color"),
        (Problem::Contrast, true) => ("تباين النص ضعيف", "تغيير لون النص"),
        (Problem::Name, false) => ("Generic sheet name", "Rename sheet"),
        (Problem::Name, true) => ("اسم الورقة غير واضح", "تغيير اسم الورقة"),
        (Problem::Direction, false) => ("Arabic on a left-to-right sheet", "Set right-to-left"),
        (Problem::Direction, true) => ("ورقة عربية اتجاهها من اليسار", "تعيين الاتجاه من اليمين"),
    }
}

fn summary(book: &jadawel_core::Workbook, f: Finding, ar: bool) -> SharedString {
    let (why, _) = labels(f.problem, ar);
    let number = match f.problem {
        Problem::Picture(i) | Problem::Chart(i) => format!(" {}", i + 1),
        _ => String::new(),
    };
    let at = old_results::whole(&format!(
        "{}!{}",
        book.sheets[f.sheet].name,
        format_cell_ref(f.row, f.col)
    ));
    format!("{at} · {why}{number}").into()
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let weak = win.as_weak();
    let model = editor.clone();
    let cache = RefCell::new((Vec::<Finding>::new(), None, 0usize));
    win.global::<Accessibility>()
        .on_visit(move |step, fix, input| {
            let Some(w) = weak.upgrade().filter(can_change) else {
                return false;
            };
            let mut editor = model.borrow_mut();
            let pane = w.global::<Accessibility>();
            let ar = w.get_ui_rtl();
            let mut cache = cache.borrow_mut();
            let (findings, revision, selected) = &mut *cache;
            let mut index = *selected;
            let result = (|| {
                editor.commit(&w)?;
                let fresh = *revision == Some(editor.session.revision());
                if let Some(&finding) = findings
                    .get(index)
                    .filter(|_| fix && fresh && !w.get_read_only())
                {
                    if editor.session.workbook().sheets[finding.sheet].can_unhide() {
                        editor.session.show_sheet(finding.sheet)?;
                    } else {
                        editor.session.fix_accessibility(finding, &input)?;
                    }
                    editor.lay_out();
                    editor.notice = Some(
                        if ar {
                            "تم تطبيق التغيير."
                        } else {
                            "Change applied."
                        }
                        .into(),
                    );
                }
                if !fresh || fix || step == 0 {
                    *findings = editor.session.workbook().accessibility_findings();
                    *revision = Some(editor.session.revision());
                }
                index = if step == 0 && !fix {
                    0
                } else {
                    index
                        .saturating_add_signed(step as isize)
                        .min(findings.len().saturating_sub(1))
                };
                *selected = index;
                let start = index / 3 * 3;
                let rows: Vec<_> = findings
                    .iter()
                    .skip(start)
                    .take(3)
                    .map(|f| summary(editor.session.workbook(), *f, ar))
                    .collect();
                pane.set_start(start as i32);
                pane.set_rows(ModelRc::new(VecModel::from(rows)));
                pane.set_count(findings.len() as i32);
                pane.set_position(index as i32);
                let Some(&f) = findings.get(index) else {
                    pane.set_summary(
                        if ar {
                            "لم نجد مشكلات."
                        } else {
                            "No issues found."
                        }
                        .into(),
                    );
                    return Ok(());
                };
                let sheet = &editor.session.workbook().sheets[f.sheet];
                let (_, action) = labels(f.problem, ar);
                pane.set_summary(summary(editor.session.workbook(), f, ar));
                pane.set_repair(action.into());
                pane.set_needs_text(matches!(
                    f.problem,
                    Problem::Picture(_) | Problem::Chart(_) | Problem::Name
                ));
                if sheet.can_unhide() {
                    pane.set_repair(
                        if ar {
                            "إظهار الورقة"
                        } else {
                            "Unhide sheet"
                        }
                        .into(),
                    );
                    pane.set_needs_text(false);
                }
                if !sheet.is_visible() {
                    editor.info = Some(
                        if ar {
                            "الورقة مخفية. أظهرها للانتقال إليها."
                        } else {
                            "Unhide this sheet to go there."
                        }
                        .into(),
                    );
                    return Ok(());
                }
                if editor.sheet != f.sheet {
                    editor.open_sheet(f.sheet);
                }
                editor.select(f.row, f.col, false);
                if let Problem::Chart(chart) = f.problem {
                    editor.select_chart(chart);
                }
                Ok(())
            })();
            editor.finish(&w, result)
        });
}

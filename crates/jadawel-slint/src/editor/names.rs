// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{NameForm, NameItem};
use jadawel_core::{edit::Headings, model::MergedRange};

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let form = win.global::<NameForm>();
    let weak = win.as_weak();
    let model = editor.clone();
    form.on_refresh(move |filter| {
        let Some(w) = weak.upgrade() else { return };
        let e = model.borrow();
        let wb = e.session.workbook();
        let form = w.global::<NameForm>();
        let area = e.viewport.cells_of(e.selection(), e.current());
        form.set_selection(
            format!(
                "={}",
                jadawel_core::formula::reference_on_sheet(&e.current().name, area)
            )
            .into(),
        );
        let mut scopes: Vec<SharedString> = vec![if w.get_ui_rtl() {
            "المصنف"
        } else {
            "Workbook"
        }
        .into()];
        scopes.extend(
            wb.sheets
                .iter()
                .map(|s| SharedString::from(s.name.as_str())),
        );
        let items: Vec<_> = wb
            .managed_names()
            .into_iter()
            .filter(|n| match filter {
                1 => n.error,
                2 => n.scope.is_none(),
                3 => n.scope.is_some(),
                _ => true,
            })
            .map(|n| {
                let scope = n.scope.map_or(0, |i| i + 1);
                NameItem {
                    title: n.name.into(),
                    value: n.value.into(),
                    formula: format!("={}", n.formula).into(),
                    note: n.comment.into(),
                    scope: scope as i32,
                    place: scopes[scope].clone(),
                }
            })
            .collect();
        form.set_scopes(ModelRc::from(Rc::new(VecModel::from(scopes))));
        form.set_items(ModelRc::from(Rc::new(VecModel::from(items))));
    });
    let weak = win.as_weak();
    let model = editor.clone();
    form.on_apply(move |action| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        if w.get_read_only() {
            return false;
        }
        let form = w.global::<NameForm>();
        let mut e = model.borrow_mut();
        let scope = usize::try_from(form.get_scope())
            .ok()
            .and_then(|n| n.checked_sub(1));
        let old = form.get_original();
        let result = match action.as_str() {
            "create" => {
                let sheet = e.sheet;
                let (r, c, y, x) = e.selected_cells();
                e.session.create_names(
                    sheet,
                    MergedRange::clamped(r, c, y, x),
                    Headings {
                        top: form.get_top_edge(),
                        bottom: form.get_bottom_edge(),
                        left: form.get_left_edge(),
                        right: form.get_right_edge(),
                    },
                )
            }
            "delete" => e.session.delete_name(scope, &old),
            "save" => e.session.set_name(
                scope,
                (!old.is_empty()).then_some(old.as_str()),
                &form.get_title(),
                &form.get_formula(),
                &form.get_note(),
            ),
            _ => return false,
        };
        e.finish(&w, result)
    });
}

// SPDX-License-Identifier: MPL-2.0
//! What the windows and cards of the analysis tools have in common.
use super::*;
use jadawel_core::edit::{
    CALCULATED_USED_MESSAGE, FILTER_KEPT_MESSAGE, SHEET_VIEW_KEPT_MESSAGE,
    SHEET_VIEW_TABLE_MESSAGE, SLICER_MESSAGE, TIMELINE_MESSAGE, VIEW_NAME_MESSAGE,
    VIEW_SIZE_MESSAGE,
};
use jadawel_core::{CALCULATED_FORMULA_MESSAGE, CALCULATED_NAME_MESSAGE};

pub(super) fn strings<T: Into<SharedString>>(
    items: impl IntoIterator<Item = T>,
) -> ModelRc<SharedString> {
    let items: Vec<SharedString> = items.into_iter().map(Into::into).collect();
    ModelRc::from(Rc::new(VecModel::from(items)))
}

/// A cell or an item without a value.
pub(super) fn or_blank(name: &str, ar: bool) -> SharedString {
    match (name.trim().is_empty(), ar) {
        (false, _) => name.into(),
        (true, true) => "(فارغ)".into(),
        (true, false) => "(blank)".into(),
    }
}

/// What the engine says about a mistake that somebody can correct, or `other`.
pub(super) fn say(error: &JadawelError, ar: bool, other: (&'static str, &'static str)) -> String {
    if let JadawelError::MalformedContent(message) = error {
        let known = [
            (
                CALCULATED_NAME_MESSAGE,
                "اختر اسمًا جديدًا للحقل لا يستخدمه عمود أو حقل آخر.",
            ),
            (
                CALCULATED_FORMULA_MESSAGE,
                "تحقق من الصيغة وأسماء الحقول فيها.",
            ),
            (
                CALCULATED_USED_MESSAGE,
                "يعرض جدول محوري آخر بالبيانات نفسها هذا الحقل المحسوب.",
            ),
            (
                SLICER_MESSAGE,
                "يحتاج المقسم إلى جدول محوري يمكن تغييره وأحد حقوله.",
            ),
            (
                TIMELINE_MESSAGE,
                "يحتاج المخطط الزمني إلى حقل لا يحتوي إلا على تواريخ.",
            ),
            (
                SHEET_VIEW_KEPT_MESSAGE,
                "في طريقة العرض هذه إعدادات يحتفظ بها جداول ولا يستطيع إظهارها.",
            ),
            (
                SHEET_VIEW_TABLE_MESSAGE,
                "تصفية طريقة العرض هذه على خلايا أصبحت جزءًا من جدول.",
            ),
            (
                FILTER_KEPT_MESSAGE,
                "تستخدم هذه التصفية قواعد يحتفظ بها جداول ولا يستطيع تطبيقها. امسحها ثم أنشئ تصفية أخرى.",
            ),
            (
                VIEW_NAME_MESSAGE,
                "اكتب لطريقة العرض اسمًا لا يزيد على 100 حرف.",
            ),
            (
                VIEW_SIZE_MESSAGE,
                "في إحدى الأوراق صفوف مخفية أكثر مما تتسع له طريقة العرض.",
            ),
        ];
        if let Some((english, arabic)) = known.into_iter().find(|(own, _)| own == message) {
            return (if ar { arabic } else { english }).to_owned();
        }
        if message.contains("Pivot destination contains data") {
            return match ar {
                true => "لا يتسع المكان للجدول، ففيه بيانات. أفرغ الخلايا بجانبه أو تحته.",
                false => "The table needs more room. Clear the cells beside it or below it.",
            }
            .to_owned();
        }
    }
    let is_reason = matches!(
        error,
        JadawelError::SecurityLimit(_) | JadawelError::MalformedContent(_)
    );
    if is_reason {
        return (if ar { other.1 } else { other.0 }).to_owned();
    }
    editor_error(error, ar)
}

impl Editor {
    /// Show what an edit from one of the windows did. The window stays open.
    pub(super) fn show_done(&mut self, w: &Window) {
        self.layout = GridLayout::for_editor(self.current());
        self.normalize_selection();
        self.finish(w, Ok(()));
    }
}

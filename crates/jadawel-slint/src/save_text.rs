// SPDX-License-Identifier: MPL-2.0
//! What saving over the open file tells people.

/// The question before the file loses what `list` names.
pub(crate) fn replacing(list: &str, arabic: bool) -> String {
    let head = if arabic {
        "سيؤدي استبدال الملف إلى فقدان ما يلي منه:"
    } else {
        "Replacing the file will remove this from it:"
    };
    format!("{head}\n{list}")
}

pub(crate) fn stale(arabic: bool) -> &'static str {
    if arabic {
        "قد تكون نتائج الصيغ قديمة."
    } else {
        "Formula results may be out of date."
    }
}

/// Why a file with this extension is never written over.
pub(crate) fn other_format(extension: &str, arabic: bool) -> String {
    if matches!(extension, "xls" | "xlsb") {
        return if arabic {
            format!("يبقى ملف \u{2066}.{extension}\u{2069} الأصلي كما هو. اختر حفظ نسخة بصيغة \u{2066}.xlsx\u{2069}.")
        } else {
            format!("The original .{extension} file stays unchanged. Choose Save a copy to save as .xlsx.")
        };
    }
    if arabic {
        format!("لا يتطابق ملف \u{2066}.{extension}\u{2069} مع الحزمة الأصلية. احفظ نسخة منفصلة بصيغة OpenDocument أو Excel.")
    } else {
        format!("This .{extension} file does not match the original package. Save a separate OpenDocument or Excel copy.")
    }
}

/// A copy of unsaved work that cannot be shown.
pub(crate) fn copy_unread(arabic: bool) -> &'static str {
    if arabic {
        "تعذّرت استعادة العمل. ما زالت النسخة محفوظة، وسيعرضها جداول من جديد عند تشغيله."
    } else {
        "The work could not be restored. The copy is still there, and Jadawel offers it again at the next start."
    }
}

/// Unsaved work has no copy: this folder cannot be written, or the workbook cannot.
pub(crate) fn no_copy(folder: Option<&std::path::Path>, arabic: bool) -> String {
    let because = match (folder, arabic) {
        (Some(folder), false) => format!(
            "because the recovery folder cannot be written to: \u{2066}{}\u{2069}",
            folder.display()
        ),
        (Some(folder), true) => format!(
            "لأن مجلد النسخ الاحتياطية لا يقبل الكتابة: \u{2066}{}\u{2069}",
            folder.display()
        ),
        (None, false) => "because it cannot be written now".into(),
        (None, true) => "لأنه لا يمكن كتابته الآن".into(),
    };
    if arabic {
        format!("لا يمكن الاحتفاظ بنسخة احتياطية من هذا المصنف، {because}. احفظ عملك كثيرًا.")
    } else {
        format!("No recovery copy can be kept of this workbook, {because}. Save your work often.")
    }
}

pub(crate) fn recovered_failed(opening: bool, arabic: bool) -> &'static str {
    match (opening, arabic) {
        (true, false) => "Could not open the other version. It is still beside the file.",
        (true, true) => "تعذّر فتح النسخة الأخرى. ما زالت بجوار الملف.",
        (false, false) => "Could not delete the other version. It is still beside the file.",
        (false, true) => "تعذّر حذف النسخة الأخرى. ما زالت بجوار الملف.",
    }
}

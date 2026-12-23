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
    if arabic {
        format!("لا يحفظ جداول إلا ملفات \u{2066}Excel\u{2069}، لذلك يبقى ملف \u{2066}.{extension}\u{2069} هذا كما هو.")
    } else {
        format!("Jadawel can only save Excel files, so this .{extension} file stays as it is.")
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

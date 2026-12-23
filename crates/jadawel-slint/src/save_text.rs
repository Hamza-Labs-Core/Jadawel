//! What saving over the open file tells people.
use jadawel_core::{write::write_xlsx, EditSession};

/// What the file loses when it is written again from the workbook. It compares
/// the file with a rebuilt one before any edit, so an edit is no loss.
pub(crate) fn lost_by_rebuilding(input: &[u8], arabic: bool) -> String {
    let rebuilt = EditSession::open(input, Some("book.xlsx"), &Default::default())
        .and_then(|session| write_xlsx(session.workbook()));
    maktab_kit::ooxml::Loss::inspect(input, rebuilt.ok().as_deref()).warning(arabic)
}

pub(crate) fn recovered_failed(opening: bool, arabic: bool) -> &'static str {
    match (opening, arabic) {
        (true, false) => "Could not open the other version. It is still beside the file.",
        (true, true) => "تعذّر فتح النسخة الأخرى. ما زالت بجوار الملف.",
        (false, false) => "Could not delete the other version. It is still beside the file.",
        (false, true) => "تعذّر حذف النسخة الأخرى. ما زالت بجوار الملف.",
    }
}

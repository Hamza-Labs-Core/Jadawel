// SPDX-License-Identifier: MPL-2.0
// Jadawel reserves Ctrl+K for hyperlinks, so its label differs from KitText.
pub fn command_label(ui: &jadawel_slint::JadawelEditor) -> &'static str {
    if ui.get_ui_rtl() {
        "بحث أو أمر سريع (Ctrl+Shift+K)"
    } else {
        "Search or run a command (Ctrl+Shift+K)"
    }
}

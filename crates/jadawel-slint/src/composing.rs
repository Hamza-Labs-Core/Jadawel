// SPDX-License-Identifier: MPL-2.0
//! A word that an input method has not finished yet, as with Chinese or Japanese.
//! Slint drops it when the keyboard goes from its field to a question.
use i_slint_core::{
    input::{FocusReason, InternalKeyEvent, KeyEventType},
    items::TextInput,
    window::WindowInner,
};
use slint::platform::WindowEvent;

/// Whether a field lost the keyboard only because another program is in front. Its text is not
/// done then.
pub(crate) fn is_away(window: &slint::Window) -> bool {
    let item = WindowInner::from_pub(window).focus_item.borrow().upgrade();
    item.and_then(|item| item.downcast::<TextInput>())
        .is_some_and(|field| !field.as_pin_ref().has_focus())
}

/// Put the word in its field, as if it was finished. The field keeps the keyboard. It tells about
/// its new text, so nothing of the window may be borrowed.
pub(crate) fn finish(window: &slint::Window) {
    let inner = WindowInner::from_pub(window);
    let Some(item) = inner.focus_item.borrow().upgrade() else {
        return;
    };
    let Some(field) = item.downcast::<TextInput>() else {
        return;
    };
    let word = field.as_pin_ref().preedit_text();
    if word.is_empty() {
        return;
    }
    let mut event = InternalKeyEvent {
        event_type: KeyEventType::CommitComposition,
        ..Default::default()
    };
    event.key_event.text = word;
    window.dispatch_event(WindowEvent::internal(event));
    if inner.focus_item.borrow().upgrade().as_ref() == Some(&item) {
        // The input method starts anew, so that the word does not come twice.
        inner.set_focus_item(&item, false, FocusReason::Programmatic);
        inner.set_focus_item(&item, true, FocusReason::Programmatic);
    }
}

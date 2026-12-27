// SPDX-License-Identifier: MPL-2.0
//! Slint allows one platform per test thread, even when a test opens several windows.
pub fn init() {
    thread_local!(static STARTED: () = i_slint_backend_testing::init_no_event_loop());
    STARTED.with(|()| ());
}

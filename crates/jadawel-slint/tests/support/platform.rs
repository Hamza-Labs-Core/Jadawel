// SPDX-License-Identifier: MPL-2.0
//! Slint allows one backend per test thread. Snapshot windows need a renderer.
use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};

pub fn init_platform(software: bool) {
    thread_local! {
        static READY: std::cell::OnceCell<()> = const { std::cell::OnceCell::new() };
    }
    READY.with(|ready| {
        ready.get_or_init(|| {
            if software {
                slint::platform::set_platform(Box::new(TestingBackend::new(
                    TestingBackendOptions {
                        mock_time: true,
                        threading: false,
                        renderer_name: Some("software".into()),
                    },
                )))
                .unwrap();
            } else {
                i_slint_backend_testing::init_no_event_loop();
            }
        });
    });
}

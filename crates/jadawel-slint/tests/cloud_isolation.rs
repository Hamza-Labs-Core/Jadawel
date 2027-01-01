// SPDX-License-Identifier: MPL-2.0
//! A local workbook does nothing of the cloud, also when those parts are built in.
//! This is the only test of its binary. `tracing` remembers for the whole process whether
//! anybody wants an event, and tests that run beside it without a subscriber can have it
//! remember that nobody does. With one subscriber for all threads, set before anything else
//! runs, no event is missed.
#![cfg(feature = "cloud")]
#[path = "support/shared_workbook.rs"]
mod shared_workbook;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use jadawel_slint::{open_editor_file, EditAction as A};
use shared_workbook::{book, bytes, enter, joined, share, window, FIRST};
use slint::ComponentHandle;
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// Where events and spans of all threads come from. What they say is not read.
#[derive(Clone, Default)]
struct Targets(Arc<Mutex<BTreeSet<&'static str>>>);

impl Targets {
    fn add(&self, metadata: &'static Metadata<'static>) {
        self.0.lock().unwrap().insert(metadata.target());
    }

    /// Those of a crate. Each of its modules has its own.
    fn of(&self, name: &str) -> Vec<&'static str> {
        let all = self.0.lock().unwrap();
        let own = all.iter().filter(|target| target.starts_with(name));
        own.copied().collect()
    }
}

impl Subscriber for Targets {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        self.add(span.metadata());
        // Nothing here tells spans apart.
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        self.add(event.metadata());
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

#[test]
fn a_local_workbook_starts_nothing_of_the_cloud() {
    let targets = Targets::default();
    tracing::subscriber::set_global_default(targets.clone())
        .expect("nothing else in this binary sets a subscriber");
    // Other threads are heard too.
    std::thread::spawn(|| tracing::trace!(target: "another_thread", "heard"))
        .join()
        .unwrap();
    assert_eq!(targets.of("another_thread"), ["another_thread"]);

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("local.xlsx");
    std::fs::write(&file, bytes(&book(&FIRST))).unwrap();
    let copy = dir.path().join("copy.xlsx");
    {
        let w = window();
        open_editor_file(&w, file).unwrap();
        w.show().unwrap();
        w.invoke_focus_grid();
        assert!(enter(&w, 2, 0, "Travel"), "{}", w.get_message());
        assert!(w.invoke_action(A::InsertRow, 0), "{}", w.get_message());
        assert!(w.invoke_action(A::Undo, 0), "{}", w.get_message());
        assert!(!w.get_read_only());
        w.set_parameter(copy.to_string_lossy().as_ref().into());
        assert!(w.invoke_action(A::Save, 0), "{}", w.get_message());
        assert!(!w.get_dirty());
    }
    assert!(
        !targets.of("jadawel").is_empty(),
        "the editor was not heard"
    );
    for name in ["maktab_sdk", "maktab_desktop", "maktab_collab"] {
        assert_eq!(targets.of(name), [""; 0], "{name}");
    }
    // Only the two workbooks: no store, no key and no queue.
    let mut files: Vec<_> = (std::fs::read_dir(dir.path()).unwrap())
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(files, ["copy.xlsx", "local.xlsx"]);

    // The same look finds a document that is shared on purpose.
    let (me, _) = joined();
    let w = window();
    let _shared = share(&w, me);
    assert!(
        !targets.of("maktab_sdk").is_empty(),
        "sharing was not heard"
    );
}

//! What taking a snapshot holds. Its own target: the peak is the process's, so its one test owns it.

use flotilla_schema::{KindRegistry, NewChange, Stored, Timestamp};
use flotilla_schema_sqlite::Store;

#[global_allocator]
static ALLOCATOR: rigging_alloc::PeakAllocator = rigging_alloc::PeakAllocator;

#[derive(Debug, Clone, PartialEq, Eq, Stored)]
#[store(kind = "Note", code = "n1")]
struct Note {
    body: String,
}

const BODY: usize = 2048;

/// The most a snapshot of `records` records held over what was held as it began.
fn held(records: usize) -> i64 {
    let mut kinds = KindRegistry::new();
    kinds.register::<Note>().expect("note");
    let mut store = Store::in_memory("here", kinds).expect("store");
    for batch in 0..records / 100 {
        let mut write = store.write().expect("write");
        for n in 0..100 {
            write.insert(&format!("{batch}-{n}"), &Note { body: "x".repeat(BODY) }, &NewChange::new("test", Timestamp(1))).expect("insert");
        }
        write.commit().expect("commit");
    }
    rigging_alloc::reset_peak();
    let base = rigging_alloc::peak_bytes();
    assert_eq!(store.snapshot_now().expect("snapshot").len(), 1);
    rigging_alloc::peak_bytes() - base
}

// Behaviour: a snapshot holds the same few buffers however large the state is, one of 8 MB here
// against one of 1 MB, and less than either.
#[test]
fn a_snapshot_holds_the_same_whatever_the_state() {
    let (small, large) = (held(500), held(4000));
    assert!(large < (500 * BODY) as i64, "{small} bytes for the small state, {large} for the large");
    assert!((large - small).abs() < 64 * 1024, "{small} bytes for the small state, {large} for the large");
}

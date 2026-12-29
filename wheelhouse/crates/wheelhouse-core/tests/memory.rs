//! What a sidebar holds once built: counted by a global allocator (only in
//! this test binary), from a recorded snapshot and the deltas recorded
//! after it, with everything but the sidebar dropped.
//!
//! `WHEELHOUSE_CATALOG_FIXTURE=snapshot.json WHEELHOUSE_CATALOG_TEMPLATE=sidebar.kdl
//! buck2 run //wheelhouse:wheelhouse-core-test-memory -- --ignored --nocapture`
use wheelhouse_core::{MetadataPatch, Sidebar};

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

fn live() -> i64 {
    rigging_alloc::process().sum().live_bytes()
}

fn patches(json: &str) -> Vec<MetadataPatch> {
    serde_json::from_str(json).unwrap()
}

#[test]
#[ignore]
fn what_a_sidebar_holds() {
    let path = std::env::var("WHEELHOUSE_CATALOG_FIXTURE").expect("WHEELHOUSE_CATALOG_FIXTURE");
    let config = std::fs::read_to_string(std::env::var("WHEELHOUSE_CATALOG_TEMPLATE").expect("WHEELHOUSE_CATALOG_TEMPLATE")).unwrap();
    let snapshot = std::fs::read_to_string(&path).unwrap();
    let deltas = std::fs::read_to_string(std::path::Path::new(&path).with_file_name("deltas.jsonl")).unwrap_or_default();
    let base = live();
    let mut sidebar = Sidebar::new(&config).unwrap();
    let empty = live() - base;
    sidebar.apply(1, "subscription", patches(&snapshot)).unwrap();
    let _ = sidebar.snapshot_shared();
    let after_snapshot = live() - base;
    for (i, line) in deltas.lines().enumerate() {
        let request: serde_json::Value = serde_json::from_str(line).unwrap();
        let patches: Vec<MetadataPatch> = serde_json::from_value(request["patches"].clone()).unwrap();
        sidebar.apply(10 + i as u64, "subscription", patches).unwrap();
        let _ = sidebar.snapshot_shared();
    }
    let after_deltas = live() - base;
    let mb = |bytes: i64| bytes as f64 / 1e6;
    println!(
        "a sidebar holds {:.2} MB empty, {:.2} MB after the snapshot, {:.2} MB after {} deltas",
        mb(empty),
        mb(after_snapshot),
        mb(after_deltas),
        deltas.lines().count()
    );
    // MEMORY_FORGET=1 leaves it held, so heaptrack reports it as leaked,
    // by where it was allocated.
    if std::env::var_os("MEMORY_FORGET").is_some() {
        std::mem::forget(sidebar);
    }
}

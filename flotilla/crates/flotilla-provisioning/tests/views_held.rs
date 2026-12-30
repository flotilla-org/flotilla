//! What the views hold of each kind, over a store already on disk. An isolated target: it counts
//! through the process's allocator, so its one test owns it. Fill a store with
//! `dummy_fleet_load`'s `load_baseline`, then:
//!
//! ```text
//! FLOTILLA_VIEWS_STORE=<engine.sqlite> FLOTILLA_VIEWS_HOME=<its home> \
//!   cargo test -p flotilla-provisioning --locked --test views_held -- --ignored --nocapture
//! ```

use std::{
    path::PathBuf,
    sync::{Arc, Weak},
};

use flotilla_engine_store::{
    store::StoreError,
    stream::{CommitListener, Service},
    views::{LogSource, ResourceLog, StoreLogSource, Tail, Views},
};
use flotilla_provisioning::stored::decided_registry;
use flotilla_schema::{engine::Written, Identity, KindCode};
use flotilla_schema_sqlite::Moment;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

/// The bytes and blocks the process holds.
fn held() -> (i64, i64) {
    let held = rigging_alloc::process().sum();
    (held.live_bytes(), held.live_allocations())
}

/// The store's log, its views reading `kinds` alone.
struct Only {
    of: StoreLogSource,
    kinds: Vec<KindCode>,
}

impl LogSource for Only {
    fn home(&self) -> &str {
        self.of.home()
    }

    fn homes(&self) -> Vec<String> {
        self.of.homes()
    }

    fn kinds(&self) -> &[KindCode] {
        &self.kinds
    }

    fn position(&self, home: &str) -> u64 {
        self.of.position(home)
    }

    fn moment(&self) -> Moment {
        self.of.moment()
    }

    fn tail(&self, moment: &Moment, home: &str, after: u64, limit: u32) -> Result<Tail, StoreError> {
        self.of.tail(moment, home, after, limit)
    }

    fn written(&self, home: &str, kinds: &[KindCode], after: u64, through: u64) -> Result<Vec<Written>, StoreError> {
        self.of.written(home, kinds, after, through)
    }

    fn reaches(&self, home: &str, position: u64) -> Result<bool, StoreError> {
        self.of.reaches(home, position)
    }

    fn on_commit(&self, listener: Weak<CommitListener>) {
        self.of.on_commit(listener)
    }

    fn history(&self, identity: &Identity, read: &mut dyn FnMut(&mut dyn ResourceLog) -> Result<(), StoreError>) -> Result<(), StoreError> {
        self.of.history(identity, read)
    }
}

// Measures the views of a store on disk, kind by kind.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "measurement: run over a store load_baseline has filled"]
async fn what_the_views_hold_of_each_kind() {
    let path = PathBuf::from(std::env::var_os("FLOTILLA_VIEWS_STORE").expect("FLOTILLA_VIEWS_STORE names a store"));
    let home = std::env::var("FLOTILLA_VIEWS_HOME").expect("FLOTILLA_VIEWS_HOME names its home");
    let kinds = Arc::new(decided_registry().expect("registry"));
    // What a view of any store holds once: the kinds' descriptions and plans.
    let before = held();
    let service = Arc::new(Service::open(&path, &home, decided_registry().expect("registry")).expect("store"));
    println!("the store: {:?}", (held().0 - before.0, held().1 - before.1));
    let view = |only: Vec<KindCode>| {
        let before = held();
        let source = Only { of: StoreLogSource::new(service.store(), &kinds), kinds: only };
        let views = Views::open(Arc::new(source), Arc::clone(&kinds)).expect("views");
        ((held().0 - before.0, held().1 - before.1), views)
    };
    // The first opens what the process keeps once.
    drop(view(Vec::new()));
    let (none, _) = view(Vec::new());
    let mut rows = Vec::new();
    for set in kinds.iter() {
        let ((bytes, blocks), views) = view(vec![set.code]);
        let read = views.read().expect("read");
        let records = read.homes().map(|home| read.names(set.code, "", home).count()).sum::<usize>();
        if records > 0 {
            rows.push((bytes - none.0, blocks - none.1, records, set.kind.clone()));
        }
    }
    rows.sort_by(|a, b| b.cmp(a));
    println!("| Kind | Records | Bytes | Blocks | Bytes a record |\n|---|---:|---:|---:|---:|");
    for (bytes, blocks, records, kind) in &rows {
        println!("| {kind} | {records} | {bytes} | {blocks} | {} |", bytes / *records as i64);
    }
    let ((bytes, blocks), _views) = view(kinds.iter().map(|set| set.code).collect());
    println!("| All, sharing their strings | | {} | {} | |", bytes - none.0, blocks - none.1);
}

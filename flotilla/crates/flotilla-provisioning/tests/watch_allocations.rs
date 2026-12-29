//! What a watch of a kind holds and allocates (#5728). An isolated target: it counts through the
//! process's allocator, so its one test owns it.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        atomic::{AtomicIsize, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use flotilla_engine_store::{stream::Service, views::Views};
use flotilla_provisioning::{
    engine::repositories::EngineRepositories,
    stored::{decided_registry, repository::RepositoryRecord},
};
use flotilla_provisioning_testkit::serve;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{engine_records::KindRecords, ReadWatchEvent, Repository, RepositorySpec, RepositoryStatus};
use flotilla_schema::{NewChange, Timestamp, Token, Tokens};
use flotilla_store_testkit::PausedClock;
use futures::StreamExt;

struct Counting;
/// The bytes held now, and every byte allocated.
static HELD: AtomicIsize = AtomicIsize::new(0);
static ALLOCATED: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        HELD.fetch_add(layout.size() as isize, Ordering::Relaxed);
        ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        HELD.fetch_add(size as isize - layout.size() as isize, Ordering::Relaxed);
        ALLOCATED.fetch_add(size, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn spec(index: usize) -> RepositorySpec {
    RepositorySpec::remote(format!("https://github.com/example/app-{index}")).expect("spec")
}

/// What dropping `value` frees.
fn held_by<T>(value: T) -> isize {
    let before = HELD.load(Ordering::Relaxed);
    drop(value);
    before - HELD.load(Ordering::Relaxed)
}

/// What a watch of a kind of `records` records holds, as opened and after a change, and what telling
/// that change allocated.
async fn watched(records: usize) -> (isize, isize, usize) {
    let directory = tempfile::tempdir().expect("temp dir");
    let registry = decided_registry().expect("registry");
    let service = Arc::new(Service::open(&directory.path().join("alpha.sqlite"), "alpha", registry).expect("store"));
    let port = Arc::new(EngineRepositories::open(Arc::clone(&service), Arc::new(PausedClock::start())).expect("repositories"));
    let reads = ResourceReads::new();
    reads.serve_in("flotilla");
    serve(&reads, port.clone());
    let repositories = reads.of::<Repository>().expect("Repository served");
    let written = service.with_store(|store| {
        let mut write = store.write()?;
        let change = write.open_change(&NewChange::new("operator", Timestamp(1)))?;
        for index in 0..records {
            let spec = spec(index);
            write.insert(&spec.key().to_string(), &RepositoryRecord::new(spec).expect("record"), change)?;
        }
        write.commit()
    });
    written.expect("write the records");
    let caught_up = || Tokens::from_iter([Token::new("alpha", service.store().position("alpha"))]);
    Views::of(&service.store()).expect("views").at_least(&caught_up()).await;
    assert_eq!(repositories.local("flotilla").await.expect("list").len(), records);

    // The first watch starts what every watch of the kind shares: it is not the measured one's.
    let shared = repositories.watch("flotilla").await.expect("watch");
    let opened = held_by(repositories.watch("flotilla").await.expect("watch"));

    let mut watch = repositories.watch("flotilla").await.expect("watch");
    // One change to warm what the first allocates once, and the measured one.
    let mut allocated = 0;
    let changed = spec(1).key().to_string();
    for branch in ["first", "second"] {
        let version = port.get(&changed).await.expect("get").expect("held").version;
        let status = RepositoryStatus { default_branch: Some(branch.into()), ..Default::default() };
        port.set_status(&changed, version, &status).await.expect("change");
        Views::of(&service.store()).expect("views").at_least(&caught_up()).await;
        let before = ALLOCATED.load(Ordering::Relaxed);
        let Some(Ok(ReadWatchEvent::Modified(told))) = watch.next().await else { panic!("the change is told") };
        allocated = ALLOCATED.load(Ordering::Relaxed) - before;
        assert_eq!(told.object.metadata.name, changed);
    }
    // It hands on nothing more until the next change, and is at rest.
    tokio::time::timeout(Duration::from_secs(1), watch.next()).await.expect_err("nothing more is told");
    let after = held_by(watch);
    drop(shared);
    (opened, after, allocated)
}

// Behaviour (#5728): a watch holds its place in the logs and none of the kind's records, and telling a
// change allocates what the change takes, however many records the kind has.
#[tokio::test(start_paused = true)]
async fn a_watch_holds_no_record_and_allocates_by_the_change() {
    let (_, _, few) = watched(10).await;
    let (opened, after, many) = watched(10_000).await;
    println!(
        "a watch of 10,000 records holds {opened} bytes opened and {after} after a change; a change allocates {many} bytes, {few} of 10"
    );
    assert!(opened < 1024, "an opened watch holds {opened} bytes");
    assert!(after < 1024, "a watch holds {after} bytes after a change");
    assert!(many < 2 * few, "a change allocates {many} bytes among 10,000 records and {few} among 10");
}

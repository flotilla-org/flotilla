//! An engine-served kind's watch resumes from a listing's position: it delivers each change made
//! since, and is refused as expired when the log no longer holds what followed the position. A
//! watch opened before a list delivers a change committed between the two.

use std::{sync::Arc, time::Duration};

use flotilla_provisioning::engine::kinds::EngineKinds;
use flotilla_provisioning_testkit::{other_home::OtherHome, serve};
use flotilla_read_surface::{Fed, KindReads, ResourceReads};
use flotilla_resources::{
    Clock, FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, InputMeta, ReadWatchEvent, Repository, RepositorySpec, ResourceError,
};
use flotilla_schema_sqlite::stream::Service;
use flotilla_store_testkit::PausedClock;
use futures::StreamExt;

const NS: &str = "flotilla";

/// FulfilmentKind's reads at home `alpha`; the surface serves them while it lives.
fn engine_kinds(directory: &std::path::Path) -> (ResourceReads, KindReads<FulfilmentKind>, Arc<Service>) {
    let mut kinds = flotilla_engine_store::registry().expect("engine kinds");
    flotilla_provisioning::stored::placement::register(&mut kinds).expect("register kinds");
    let service = Arc::new(Service::open(&directory.join("decided.sqlite"), "alpha", kinds).expect("store"));
    let reads = ResourceReads::new();
    reads.serve_in(NS);
    serve(&reads, Arc::new(EngineKinds::open(Arc::clone(&service), Arc::new(PausedClock::start()) as Arc<dyn Clock>).expect("kinds")));
    let kinds = reads.of::<FulfilmentKind>().expect("FulfilmentKind served");
    (reads, kinds, service)
}

fn meta(name: &str) -> InputMeta {
    InputMeta::builder().name(name.to_owned()).build()
}

fn host_direct(host: &str) -> FulfilmentKindSpec {
    FulfilmentKindSpec::builder().host_ref(host.into()).pool("fake-terminals".into()).realisation(FulfilmentRealisation::HostDirect).build()
}

#[tokio::test(start_paused = true)]
async fn a_resume_from_an_engine_kinds_listing_delivers_a_change_made_since() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (_reads, kinds, _) = engine_kinds(directory.path());
    kinds.create(NS, &meta("host-direct-kiwi"), host_direct("kiwi")).await.expect("create");

    let position = kinds.position().await.expect("position");
    kinds.create(NS, &meta("host-direct-feta"), host_direct("feta")).await.expect("create since");
    let mut watch = kinds.follow_from(NS, &position).await.expect("a resume from the listing starts");

    let first = tokio::time::timeout(Duration::from_secs(10), watch.next()).await.expect("an event").expect("watch open").expect("event");
    match first {
        Fed::Event(ReadWatchEvent::Added(kind) | ReadWatchEvent::Modified(kind)) => {
            assert_eq!(kind.object.metadata.name, "host-direct-feta", "the resume names first the change made since the listing")
        }
        Fed::Event(other) => panic!("the change made since the listing arrives as the kind, not {other:?}"),
        Fed::Bookmark(position) => panic!("the change made since the listing arrives before the bookmark {position}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_resume_across_a_snapshot_catch_up_is_refused_as_expired() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (_reads, kinds, service) = engine_kinds(directory.path());
    let beta = OtherHome::open("beta");
    beta.kind("host-direct-beta", &host_direct("beta")).await;
    beta.replicate_to(&service);

    let position = kinds.position().await.expect("position");
    // Beta writes again, and reaches alpha as a snapshot, which logs nothing to read since.
    beta.kind("host-direct-beta-two", &host_direct("beta")).await;
    beta.replicate_to(&service);

    match kinds.follow_from(NS, &position).await {
        Err(ResourceError::WatchExpired { reason, .. }) => {
            assert!(reason.contains("checkpoint") && reason.starts_with("beta"), "the reason names beta's snapshot catch-up: {reason}");
        }
        Err(error) => panic!("a resume across a snapshot is refused as expired, not {error}"),
        Ok(_) => panic!("a resume across a snapshot must not start past beta's change"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_watch_opened_before_a_list_delivers_a_change_committed_between_them() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (_reads, kinds, _) = engine_kinds(directory.path());
    kinds.create(NS, &meta("host-direct-kiwi"), host_direct("kiwi")).await.expect("create");

    let mut watch = kinds.watch(NS).await.expect("watch");
    kinds.create(NS, &meta("host-direct-feta"), host_direct("feta")).await.expect("create between");
    let listed = kinds.local(NS).await.expect("list");
    let names: Vec<_> = listed.iter().map(|kind| kind.metadata.name.as_str()).collect();
    assert!(names.contains(&"host-direct-feta"), "the list holds the change: {names:?}");

    // The watch holds it too, so a caller that missed it in a list taken before the commit still
    // sees it.
    let delivered = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match watch.next().await.expect("watch open").expect("watch event") {
                ReadWatchEvent::Added(kind) | ReadWatchEvent::Modified(kind) if kind.object.metadata.name == "host-direct-feta" => return,
                _ => {}
            }
        }
    })
    .await;
    assert!(delivered.is_ok(), "the change committed after the watch opened arrives as an event");
}

fn remote(repository: &str) -> RepositorySpec {
    RepositorySpec::remote(format!("https://github.com/example/{repository}")).expect("spec")
}

/// What a watch hands on until it has nothing more: each event's name with what it says of it.
async fn said(watch: &mut flotilla_read_surface::FedStream<Repository>) -> Vec<(&'static str, String)> {
    let mut said = Vec::new();
    while let Ok(fed) = tokio::time::timeout(Duration::from_secs(1), watch.next()).await {
        match fed.expect("watch open").expect("event") {
            Fed::Event(ReadWatchEvent::Added(kind)) => said.push(("added", kind.object.metadata.name)),
            Fed::Event(ReadWatchEvent::Modified(kind)) => said.push(("modified", kind.object.metadata.name)),
            Fed::Event(ReadWatchEvent::Deleted(kind)) => said.push(("deleted", kind.object.metadata.name)),
            Fed::Event(ReadWatchEvent::DeletedByName { tombstone, .. }) => said.push(("deleted", tombstone.name)),
            Fed::Bookmark(_) => {}
        }
    }
    said
}

// Behaviour (#5339): a record that turns unreadable is still there, so a watch says nothing of it:
// never that it is deleted. Reading again it is as it then reads, and its deletion is told, also
// where it was unreadable from the start.
#[tokio::test(start_paused = true)]
async fn a_watch_tells_no_deletion_of_a_record_that_turns_unreadable() {
    let records = flotilla_kind_records_testkit::memory_records::<Repository>("alpha");
    let reads = ResourceReads::new();
    reads.serve_in(NS);
    reads.install::<Repository>(records.clone());
    let kinds = reads.of::<Repository>().expect("Repository served");
    records.hold("beta", "held", remote("kiwi"), None);
    records.hold_unreadable("beta", "never-read");
    let position = kinds.position().await.expect("position");
    let mut watch = kinds.follow_from(NS, &position).await.expect("watch");
    assert_eq!(said(&mut watch).await, []);

    records.hold_unreadable("beta", "held");
    assert_eq!(said(&mut watch).await, [], "it is still there");
    assert!(kinds.copies(NS, "held").await.expect_err("it does not read").to_string().contains("held"));
    let mut resumed = kinds.follow_from(NS, &position).await.expect("resume");
    assert_eq!(said(&mut resumed).await, [], "nor is a resumer told it is gone");

    records.hold("beta", "held", remote("feta"), None);
    let [(what, name)] = said(&mut watch).await.try_into().expect("one event");
    assert!(what != "deleted" && name == "held", "{what} {name}");
    records.hold_unreadable("beta", "held");
    records.release("beta", "held");
    records.release("beta", "never-read");
    let gone = [("deleted", "held".to_owned()), ("deleted", "never-read".to_owned())];
    assert_eq!(said(&mut watch).await, gone);
}

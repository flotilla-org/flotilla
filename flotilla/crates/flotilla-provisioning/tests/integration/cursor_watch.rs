//! What a watch tells of an engine-served kind (#5728): it holds its place in each home's log, and
//! what it says happened to a record is what the log says, whichever home wrote it.

use std::{path::Path, sync::Arc, time::Duration};

use flotilla_engine_store::stream::Service;
use flotilla_provisioning::{
    engine::kinds::EngineKinds,
    stored::{decided_registry, placement::FulfilmentKindDefinition},
};
use flotilla_provisioning_testkit::{
    other_home::{replicate_home, replicate_home_tail, OtherHome},
    serve,
};
use flotilla_read_surface::{DynamicWatchRequest, Fed, FedStream, KindReads, ResourceReads};
use flotilla_resources::{
    engine_records::{Happened, KindRecords},
    Clock, FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, ReadWatchEvent, Resource, ResourceError, ResourceProvenance, WatchStart,
};
use flotilla_schema::{Kind, NewChange, Timestamp};
use flotilla_schema_sqlite::Stamp;
use flotilla_schema_sqlite_testkit::later_build::{Cell, LaterBuild};
use flotilla_store_testkit::PausedClock;
use futures::{stream::BoxStream, StreamExt};

const NS: &str = "flotilla";
const HERE: &str = "alpha";

fn clock() -> Arc<dyn Clock> {
    Arc::new(PausedClock::start())
}

/// Home `alpha`'s fulfilment kinds over the store in `directory`, served until it is dropped.
struct Here {
    service: Arc<Service>,
    port: Arc<EngineKinds>,
    surface: ResourceReads,
    kinds: KindReads<FulfilmentKind>,
}

fn open(directory: &Path) -> Here {
    let registry = decided_registry().expect("registry");
    let service = Arc::new(Service::open(&directory.join("alpha.sqlite"), HERE, registry).expect("store"));
    let port = Arc::new(EngineKinds::open(Arc::clone(&service), clock()).expect("kinds"));
    let surface = ResourceReads::new();
    surface.serve_in(NS);
    serve(&surface, port.clone());
    let kinds = surface.of::<FulfilmentKind>().expect("FulfilmentKind served");
    Here { service, port, surface, kinds }
}

/// A kind whose work runs on `host`.
fn on(host: &str) -> FulfilmentKindSpec {
    let kind = FulfilmentKindSpec::builder().host_ref(host.into()).pool("terminals".into());
    kind.realisation(FulfilmentRealisation::HostDirect).build()
}

impl Here {
    async fn hold(&self, name: &str, spec: &FulfilmentKindSpec) {
        self.port.apply(name, None, &Default::default(), &Default::default(), spec).await.expect("write");
    }

    async fn delete(&self, name: &str) {
        self.port.delete(name).await.expect("delete");
    }

    /// Removes a deleted record's identity, as the archive does once its bundle is shipped.
    fn expunge(&self, name: &str) {
        self.service
            .with_store(|store| {
                let mut write = store.write()?;
                let change = write.open_change(&NewChange::new("archive", Timestamp(1)))?;
                let id = write.resolve(FulfilmentKindDefinition::CODE, name, HERE)?.expect("a deleted record keeps its identity");
                write.expunge::<FulfilmentKindDefinition>(id, change)?;
                write.commit()
            })
            .expect("expunge");
    }
}

type Said = (&'static str, String, String);

fn say<R: Resource>(event: ReadWatchEvent<R>) -> Said {
    let (what, name, provenance) = match event {
        ReadWatchEvent::Added(read) => ("added", read.object.metadata.name, read.provenance),
        ReadWatchEvent::Modified(read) => ("modified", read.object.metadata.name, read.provenance),
        ReadWatchEvent::Deleted { tombstone, provenance } => ("deleted", tombstone.name, provenance),
    };
    let home = match provenance {
        ResourceProvenance::Local => HERE.to_owned(),
        ResourceProvenance::Replica { origin_root, .. } => origin_root.to_string(),
    };
    (what, name, home)
}

fn said(what: &'static str, name: &str, home: &str) -> Said {
    (what, name.to_owned(), home.to_owned())
}

/// The items of `stream` until it has nothing more.
async fn drain<T>(stream: &mut BoxStream<'static, Result<T, ResourceError>>) -> Vec<Result<T, ResourceError>> {
    let mut items = Vec::new();
    while let Ok(item) = tokio::time::timeout(Duration::from_secs(1), stream.next()).await {
        items.push(item.expect("the watch stays open"));
    }
    items
}

async fn events<R: Resource>(watch: &mut BoxStream<'static, Result<ReadWatchEvent<R>, ResourceError>>) -> Vec<Said> {
    drain(watch).await.into_iter().map(|event| say(event.expect("event"))).collect()
}

/// What `fed` hands on, without its bookmarks.
async fn fed<R: Resource>(fed: &mut FedStream<R>) -> Vec<Said> {
    let items = drain(fed).await.into_iter().map(|item| item.expect("event"));
    items.filter_map(|item| if let Fed::Event(event) = item { Some(say(event)) } else { None }).collect()
}

// Behaviour (#5728): a record's creation, change and deletion are each told as what they are, at this
// home and at a followed one, each as its home's.
#[tokio::test(start_paused = true)]
async fn a_watch_tells_a_records_creation_change_and_deletion_at_each_home() {
    let directory = tempfile::tempdir().expect("temp dir");
    let here = open(directory.path());
    let beta = OtherHome::open("beta");
    let there = EngineKinds::open(Arc::clone(beta.service()), clock()).expect("beta's kinds");
    let none = Default::default();
    beta.kind("first", &on("first")).await;
    replicate_home(beta.service(), "beta", &here.service);
    let mut watch = here.kinds.watch(NS).await.expect("watch");
    assert_eq!(events(&mut watch).await, [], "what is there already is not told");

    here.hold("app", &on("app")).await;
    assert_eq!(events(&mut watch).await, [said("added", "app", HERE)]);
    here.hold("app", &on("app-moved")).await;
    assert_eq!(events(&mut watch).await, [said("modified", "app", HERE)]);
    here.delete("app").await;
    assert_eq!(events(&mut watch).await, [said("deleted", "app", HERE)]);

    // The same name at another home is that home's record.
    beta.kind("app", &on("app")).await;
    replicate_home_tail(beta.service(), "beta", &here.service);
    assert_eq!(events(&mut watch).await, [said("added", "app", "beta")]);
    there.apply("app", None, &none, &none, &on("app-moved")).await.expect("change");
    replicate_home_tail(beta.service(), "beta", &here.service);
    assert_eq!(events(&mut watch).await, [said("modified", "app", "beta")]);
    there.delete("app").await.expect("delete");
    replicate_home_tail(beta.service(), "beta", &here.service);
    assert_eq!(events(&mut watch).await, [said("deleted", "app", "beta")]);
}

// Behaviour (#5728): what happened between two reads is told together: a record deleted and created
// again was there before and is there now, one created and deleted was never there to be told of, and
// one created and changed is new. The records beside them, read with the same root, are not told of.
#[tokio::test(start_paused = true)]
async fn changes_between_two_reads_are_told_as_one() {
    let directory = tempfile::tempdir().expect("temp dir");
    let here = open(directory.path());
    here.hold("again", &on("again")).await;
    here.hold("gone", &on("gone")).await;
    here.hold("beside", &on("beside")).await;
    let position = here.kinds.position().await.expect("position");
    let mut watch = here.kinds.watch(NS).await.expect("watch");

    here.delete("again").await;
    here.hold("again", &on("again-moved")).await;
    here.hold("passing", &on("passing")).await;
    here.delete("passing").await;
    here.hold("new", &on("new")).await;
    here.hold("new", &on("new-moved")).await;
    here.delete("gone").await;
    let expected = [said("modified", "again", HERE), said("added", "new", HERE), said("deleted", "gone", HERE)];
    assert_eq!(events(&mut watch).await, expected);
    let mut resumed = here.kinds.follow_from(NS, &position).await.expect("resume");
    assert_eq!(fed(&mut resumed).await, expected, "a resume from before them says the same");
}

// Behaviour (#5728): the archive's removal of a record already told as deleted is not told; a reader
// that saw neither is told once.
#[tokio::test(start_paused = true)]
async fn a_deleted_records_archiving_is_not_told_again() {
    let directory = tempfile::tempdir().expect("temp dir");
    let here = open(directory.path());
    here.hold("app", &on("app")).await;
    let position = here.kinds.position().await.expect("position");
    let mut watch = here.kinds.watch(NS).await.expect("watch");
    here.delete("app").await;
    assert_eq!(events(&mut watch).await, [said("deleted", "app", HERE)]);
    here.expunge("app");
    assert_eq!(events(&mut watch).await, []);

    let mut resumed = here.kinds.follow_from(NS, &position).await.expect("resume");
    assert_eq!(fed(&mut resumed).await, [said("deleted", "app", HERE)]);
}

// Behaviour (#5728): once the log no longer reaches back to a watch, it says so and follows on from
// the present, so a watcher that then reads the present state misses nothing; a resume from there is
// refused.
#[tokio::test(start_paused = true)]
async fn a_watch_the_log_no_longer_reaches_back_to_expires_and_follows_on() {
    let directory = tempfile::tempdir().expect("temp dir");
    let here = open(directory.path());
    let beta = OtherHome::open("beta");
    beta.kind("app", &on("app")).await;
    replicate_home(beta.service(), "beta", &here.service);
    let position = here.kinds.position().await.expect("position");
    let mut watch = here.kinds.watch(NS).await.expect("watch");
    let mut changes = here.kinds.record_changes(NS).await.expect("changes");

    // Beta's records arrive whole, and its log up to them does not.
    beta.kind("unseen", &on("unseen")).await;
    replicate_home(beta.service(), "beta", &here.service);
    let told = drain(&mut watch).await;
    assert!(matches!(told[..], [Err(ResourceError::WatchExpired { .. })]), "told once: {told:?}");
    assert!(matches!(drain(&mut changes).await[..], [Err(ResourceError::WatchExpired { .. })]));
    let resumed = here.kinds.follow_from(NS, &position).await;
    assert!(matches!(resumed, Err(ResourceError::WatchExpired { .. })));

    beta.kind("next", &on("next")).await;
    replicate_home_tail(beta.service(), "beta", &here.service);
    assert_eq!(events(&mut watch).await, [said("added", "next", "beta")]);
}

// Behaviour (#5728): a home first followed after the watch opened has its records told as created.
#[tokio::test(start_paused = true)]
async fn a_newly_followed_homes_records_are_told_as_created() {
    let directory = tempfile::tempdir().expect("temp dir");
    let here = open(directory.path());
    let mut watch = here.kinds.watch(NS).await.expect("watch");
    let beta = OtherHome::open("beta");
    beta.kind("app", &on("app")).await;
    replicate_home(beta.service(), "beta", &here.service);
    assert_eq!(events(&mut watch).await, [said("added", "app", "beta")]);
}

// Behaviour (#5728, #5339): a record that does not read is neither changed nor gone, so nothing is
// told of it and the others' changes are; its deletion is told.
#[tokio::test(start_paused = true)]
async fn a_record_that_does_not_read_is_told_only_as_deleted() {
    let directory = tempfile::tempdir().expect("temp dir");
    let here = open(directory.path());
    let file = directory.path().join("beta.sqlite");
    let registry = || decided_registry().expect("registry");
    let beta = || Arc::new(Service::open(&file, "beta", registry()).expect("beta's store"));
    {
        let there = beta();
        let kinds = EngineKinds::open(Arc::clone(&there), clock()).expect("beta's kinds");
        kinds.apply("later", None, &Default::default(), &Default::default(), &on("beta")).await.expect("write");
        replicate_home(&there, "beta", &here.service);
    }
    let position = here.kinds.position().await.expect("position");
    let mut watch = here.kinds.watch(NS).await.expect("watch");
    let mut changes = here.kinds.record_changes(NS).await.expect("changes");

    // Beta's later build writes it in a form this one does not know.
    let mut later = LaterBuild::over(&file, registry());
    let record = later.record("fulfilment_kind", "later");
    later.write("fulfilment_kind", &record, &[("cost_class", Cell::Text("??"))]);
    drop(later);
    let there = beta();
    replicate_home_tail(&there, "beta", &here.service);
    here.kinds.copies(NS, "later").await.expect_err("it does not read");
    here.hold("app", &on("kiwi")).await;
    assert_eq!(events(&mut watch).await, [said("added", "app", HERE)]);
    let mut resumed = here.kinds.follow_from(NS, &position).await.expect("resume");
    assert_eq!(fed(&mut resumed).await, [said("added", "app", HERE)]);

    let deleted = there.with_store(|store| {
        let mut write = store.write()?;
        let change = write.open_change(&NewChange::new("operator", Timestamp(1)))?;
        let id = write.resolve(FulfilmentKindDefinition::CODE, "later", "beta")?.expect("held");
        let version = write.load_snapshot(id)?.expect("held").version;
        write.delete::<FulfilmentKindDefinition>(Stamp { id, version }, change)?;
        write.commit()
    });
    deleted.expect("delete");
    replicate_home_tail(&there, "beta", &here.service);
    assert_eq!(events(&mut watch).await, [said("deleted", "later", "beta")]);
    assert_eq!(fed(&mut resumed).await, [said("deleted", "later", "beta")]);
    let told: Vec<_> = drain(&mut changes).await.into_iter().map(|change| change.expect("change")).collect();
    assert_eq!(told.iter().map(|change| (change.name.as_str(), change.what)).collect::<Vec<_>>(), [
        ("later", Happened::Changed),
        ("app", Happened::Created),
        ("later", Happened::Deleted)
    ]);
}

// Behaviour (#5728): the resource API's watch keeps its events: ADDED and MODIFIED with the record as
// it now reads, DELETED with the record's metadata, each at a version a watch resumes from.
#[tokio::test(start_paused = true)]
async fn the_resource_watch_says_added_modified_and_deleted() {
    let directory = tempfile::tempdir().expect("temp dir");
    let here = open(directory.path());
    let request = DynamicWatchRequest { start: Some(WatchStart::Now), include_replicas: false, bookmarks: false };
    let mut watch = here.surface.watch(NS, "FulfilmentKind", request).await.expect("watch").stream;
    here.hold("app", &on("app")).await;
    let [Ok(added)] = &drain(&mut watch).await[..] else { panic!("one event") };
    assert_eq!((&added["type"], &added["object"]["metadata"]["name"]), (&"ADDED".into(), &"app".into()));
    assert!(added["object"]["spec"].is_object(), "{added}");
    here.hold("app", &on("app-moved")).await;
    let [Ok(modified)] = &drain(&mut watch).await[..] else { panic!("one event") };
    assert_eq!(modified["type"], "MODIFIED");
    assert_ne!(modified["object"]["spec"], added["object"]["spec"]);
    here.delete("app").await;
    let [Ok(deleted)] = &drain(&mut watch).await[..] else { panic!("one event") };
    assert_eq!((&deleted["type"], &deleted["object"]["metadata"]["name"]), (&"DELETED".into(), &"app".into()));
    let version = deleted["object"]["metadata"]["resourceVersion"].as_str().expect("a version");
    here.kinds.follow_from(NS, version).await.expect("a watch resumes from a deletion");
}

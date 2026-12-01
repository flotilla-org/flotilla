//! Project's reads and writes through the store's typed paths (#3824 layer 3b), served by the
//! engine's records, the daemon's only path for the kind. Project's writers (declarations, project
//! operations' conditions, the dispatch reconciler's queue) and readers hold to one contract; it
//! also runs against the plain in-memory store that tests stand in with.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use flotilla_provisioning::engine::projects::EngineProjects;
use flotilla_resources::{
    definition_provenance::{BOOTSTRAP_COMMIT_ANNOTATION, BOOTSTRAP_REPOSITORY_ANNOTATION, DECLARATION_FILE, DECLARATION_FILE_ANNOTATION},
    Clock, DeclarationRefusedCondition, DispatchQueueEntry, InputMeta, Project, ProjectRepositorySpec, ProjectSpec, ProjectStatusPatch,
    RepositoryKey, ResourceError,
};
use flotilla_schema_sqlite::stream::{Follower, Service};
use flotilla_store::{apply_status_patch, watch_resource_kind_including_replicas, ResourceBackend, StoreQuery};
use flotilla_store_memory::InMemoryBackend;
use flotilla_store_testkit::PausedClock;
use futures::StreamExt;

const NS: &str = "flotilla";
const REPOSITORY: &str = "github.com/acme/widgets";

fn spec(name: &str, parent: Option<&str>) -> ProjectSpec {
    ProjectSpec::builder()
        .display_name(name.into())
        .maybe_parent(parent.map(Into::into))
        .repositories(vec![ProjectRepositorySpec {
            charter_store: None,
            repo: RepositoryKey(REPOSITORY.into()),
            alias: None,
            roles: Default::default(),
            subpath: None,
            default_branch: None,
        }])
        .build()
}

/// A time the engine's microseconds hold exactly.
fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000 + seconds, 0).expect("time")
}

fn entry(issue: &str) -> DispatchQueueEntry {
    serde_json::from_value(serde_json::json!({
        "issue": {"source": {"service": "github", "scope": "acme/widgets"}, "id": issue},
        "title": "ready", "issue_as_of": at(1), "ready_observed_at": at(2), "observed_at": at(3), "provenance": "test",
    }))
    .expect("entry")
}

/// The contract. Each step states the behaviour it checks.
async fn contract(backend: &ResourceBackend) {
    let definitions = backend.definitions::<Project>(NS);
    let projects = backend.using::<Project>(NS);
    let mut watch = watch_resource_kind_including_replicas(backend, NS, "Project").await.expect("watch");

    // A declared Project keeps the provenance of its declaration, and its parent.
    definitions.apply(&InputMeta::builder().name("acme".into()).build(), &spec("acme", None)).await.expect("parent");
    let stamps = BTreeMap::from([
        (BOOTSTRAP_REPOSITORY_ANNOTATION.to_owned(), REPOSITORY.to_owned()),
        (BOOTSTRAP_COMMIT_ANNOTATION.to_owned(), "abc".to_owned()),
        (DECLARATION_FILE_ANNOTATION.to_owned(), DECLARATION_FILE.to_owned()),
    ]);
    let meta = InputMeta::builder().name("widgets".into()).annotations(stamps.clone()).build();
    definitions.apply(&meta, &spec("widgets", Some("acme"))).await.expect("declare");
    let read = definitions.get("widgets").await.expect("read");
    assert_eq!(read.spec.parent.as_deref(), Some("acme"));
    assert_eq!(read.metadata.annotations, stamps);
    tokio::time::timeout(Duration::from_secs(10), watch.stream.next()).await.expect("a watch event").expect("open").expect("event");

    // Attach finds a Project by its repository.
    let query = StoreQuery { fields: BTreeMap::from([("spec.repositories[].repo".into(), REPOSITORY.into())]), ..Default::default() };
    let mut found: Vec<String> =
        definitions.query_declared(&query).await.expect("query").into_iter().map(|project| project.metadata.name).collect();
    found.sort();
    assert_eq!(found, ["acme", "widgets"]);

    // Project operations' conditions and the dispatch reconciler's queue are its status, and a
    // watcher sees a change of either alone.
    let refused =
        DeclarationRefusedCondition { entry_path: "ops.yaml".into(), message: "duplicate".into(), since: at(4), observed_at: at(5) };
    let operations = [
        ProjectStatusPatch::ReplaceOperationalEntries { ready: false, message: "duplicate".into() },
        ProjectStatusPatch::DeclarationRefused { condition: Some(refused.clone()) },
    ];
    let queue = [
        ProjectStatusPatch::ReplaceDispatchQueue { queue: vec![entry("7")], attention: None },
        ProjectStatusPatch::DispatchQueueError { message: Some("forge unavailable".into()) },
    ];
    for patches in [&operations[..], &queue[..]] {
        while tokio::time::timeout(Duration::from_millis(1200), watch.stream.next()).await.is_ok() {}
        for patch in patches {
            apply_status_patch(&projects, "widgets", patch).await.expect("status");
        }
        tokio::time::timeout(Duration::from_secs(10), watch.stream.next())
            .await
            .expect("a status change is seen")
            .expect("open")
            .expect("event");
    }
    let status = projects.get("widgets").await.expect("read").status.expect("status");
    assert_eq!(status.declaration_refused, Some(refused));
    assert_eq!(status.operational_entries.map(|entries| (entries.ready, entries.message)), Some((false, "duplicate".into())));
    assert_eq!(status.dispatch_queue, [entry("7")]);
    assert_eq!(status.dispatch_queue_error.as_deref(), Some("forge unavailable"));

    // A spec write keeps the status.
    let current = definitions.get("widgets").await.expect("read");
    let mut edited = current.spec.clone();
    edited.display_name = "Widgets".into();
    definitions.apply(&meta, &edited).await.expect("edit");
    let read = projects.get("widgets").await.expect("read");
    assert_eq!(read.spec.display_name, "Widgets");
    assert_eq!(read.status.expect("status").dispatch_queue, [entry("7")], "a spec write keeps the status");

    // A status write at a version that moved on is refused.
    let stale = current.metadata.resource_version;
    assert!(projects.update_status("widgets", &stale, &Default::default()).await.is_err(), "stale version");

    // The parent of another Project cannot be deleted; a leaf can, and is gone from every read.
    assert!(definitions.delete("acme").await.is_err(), "a parent stays");
    let before: u64 = projects.get("widgets").await.expect("read").metadata.resource_version.parse().expect("numeric version");
    definitions.delete("widgets").await.expect("delete");
    assert!(definitions.get("widgets").await.is_err());
    assert!(backend.including_replicas::<Project>(NS).get("widgets").await.is_err());

    // A Project declared again under the name reads at a version above any of the one before, so
    // no stale version written against the old one matches it.
    definitions.apply(&meta, &spec("widgets", Some("acme"))).await.expect("declare again");
    let again: u64 = projects.get("widgets").await.expect("read").metadata.resource_version.parse().expect("numeric version");
    assert!(again > before, "{again} after {before}");
}

#[tokio::test(start_paused = true)]
async fn the_old_store_keeps_the_project_contract() {
    contract(&ResourceBackend::new(InMemoryBackend::default())).await;
}

fn engine(directory: &std::path::Path) -> (Arc<Service>, ResourceBackend) {
    engine_at(directory, "alpha")
}

fn engine_at(directory: &std::path::Path, home: &str) -> (Arc<Service>, ResourceBackend) {
    let mut kinds = flotilla_schema::KindRegistry::new();
    flotilla_provisioning::stored::project::register(&mut kinds).expect("register");
    // The kind a declaration's change item names.
    flotilla_provisioning::stored::repository::register(&mut kinds).expect("register repositories");
    let service = Arc::new(Service::open(&directory.join(format!("{home}.sqlite")), home, kinds).expect("store"));
    let records = EngineProjects::open(Arc::clone(&service), Arc::new(PausedClock::start()) as Arc<dyn Clock>).expect("open");
    let backend = ResourceBackend::new(InMemoryBackend::default());
    backend.install_engine_records(Arc::new(records));
    (service, backend)
}

#[tokio::test(start_paused = true)]
async fn the_engine_keeps_the_project_contract() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (_, backend) = engine(directory.path());
    contract(&backend).await;
    assert!(backend.store().list_raw(flotilla_store::ResourceKind::of::<Project>(), NS).await.expect("old rows").items.is_empty());
}

// Behaviour (two Project writers): an edit made from a read the Project has moved past, here by
// project operations' conditions, is refused, and the Project keeps what it holds; the port checks
// the version read in its own order of writes.
#[tokio::test(start_paused = true)]
async fn a_project_edited_from_a_read_it_has_moved_past_is_refused() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (_, backend) = engine(directory.path());
    let projects = backend.using::<Project>(NS);
    let meta = InputMeta::builder().name("widgets".into()).build();
    let read = backend.definitions::<Project>(NS).apply(&meta, &spec("widgets", None)).await.expect("declare");
    apply_status_patch(&projects, "widgets", &ProjectStatusPatch::ReplaceOperationalEntries { ready: true, message: "ready".into() })
        .await
        .expect("status");
    let moved = projects.get("widgets").await.expect("read");
    assert_ne!(moved.metadata.resource_version, read.metadata.resource_version, "the conditions move the version");

    let stale = projects.update(&meta, &read.metadata.resource_version, &spec("renamed", None)).await;
    assert!(matches!(stale, Err(ResourceError::Conflict { .. })), "a stale edit is refused: {stale:?}");
    assert_eq!(projects.get("widgets").await.expect("read").spec.display_name, "widgets", "the Project keeps its spec");
    let current =
        projects.update(&meta, &moved.metadata.resource_version, &spec("renamed", None)).await.expect("an edit from the version held");
    assert_eq!(current.spec.display_name, "renamed");
}

// Behaviour (#3824 layer 3b, the 2026-10-26 ruling): the dispatch queue is a judgement, not stored.
// Reopened over the same store, a Project keeps project operations' record and recomputes the queue.
#[tokio::test(start_paused = true)]
async fn the_engine_stores_project_operations_but_not_the_queue() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (service, backend) = engine(directory.path());
    let projects = backend.using::<Project>(NS);
    backend
        .definitions::<Project>(NS)
        .apply(&InputMeta::builder().name("widgets".into()).build(), &spec("widgets", None))
        .await
        .expect("declare");
    for patch in [
        ProjectStatusPatch::ReplaceOperationalEntries { ready: true, message: "ready".into() },
        ProjectStatusPatch::ReplaceDispatchQueue { queue: vec![entry("7")], attention: None },
    ] {
        apply_status_patch(&projects, "widgets", &patch).await.expect("status");
    }
    // An operations record left behind by a delete stopped part-way is not a new Project's.
    flotilla_engine_store::plain::PlainLog::new(service.store())
        .create(
            "gadgets",
            &flotilla_provisioning::stored::project::ProjectOpsRecord {
                refused: None,
                entries: Some(flotilla_provisioning::stored::project::EntriesReadiness { ready: false, message: "stale".into() }),
            },
            &flotilla_engine_store::plain::PendingChange::new(flotilla_schema::NewChange::new(
                "test",
                flotilla_schema::Timestamp::from_datetime(&at(0)),
            )),
        )
        .expect("stale operations record");
    let gadgets =
        backend.definitions::<Project>(NS).apply(&InputMeta::builder().name("gadgets".into()).build(), &spec("gadgets", None)).await;
    assert_eq!(gadgets.expect("declare").status.expect("status").operational_entries, None);

    let reopened = ResourceBackend::new(InMemoryBackend::default());
    reopened
        .install_engine_records(Arc::new(EngineProjects::open(service, Arc::new(PausedClock::start()) as Arc<dyn Clock>).expect("reopen")));
    let status = reopened.using::<Project>(NS).get("widgets").await.expect("read").status.expect("status");
    assert_eq!(status.operational_entries.map(|entries| entries.ready), Some(true));
    assert!(status.dispatch_queue.is_empty());
}

/// One round of `home`'s log as `from` holds it, received by `to`; `relayed` when `from` is not
/// the home and passes it on.
fn round(from: &Service, home: &str, to: &Service, relayed: bool) {
    let mut frames = Vec::new();
    from.serve_home(home, None, flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now()), |frame| {
        frames.push(frame.to_vec());
        Ok(())
    })
    .expect("serve");
    to.with_store(|store| {
        let mut follower = if relayed { Follower::relayed(store) } else { Follower::new(store) };
        follower.receive(home, |sink| frames.iter().try_for_each(|frame| sink(frame)))
    })
    .expect("receive");
}

// Behaviour (look-over A): a Project declared at alpha reaches gamma only through beta. Each hop
// installs it from a snapshot, which carries the change that wrote it, so gamma still reads it as
// declared, with its declaration's provenance.
#[tokio::test(start_paused = true)]
async fn a_project_relayed_through_another_host_keeps_its_declaration_origin() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (alpha, alpha_backend) = engine_at(directory.path(), "alpha");
    let (beta, _) = engine_at(directory.path(), "beta");
    let (gamma, gamma_backend) = engine_at(directory.path(), "gamma");
    let stamps = BTreeMap::from([
        (BOOTSTRAP_REPOSITORY_ANNOTATION.to_owned(), REPOSITORY.to_owned()),
        (BOOTSTRAP_COMMIT_ANNOTATION.to_owned(), "abc".to_owned()),
        (DECLARATION_FILE_ANNOTATION.to_owned(), DECLARATION_FILE.to_owned()),
    ]);
    alpha_backend
        .definitions::<Project>(NS)
        .apply(&InputMeta::builder().name("widgets".into()).annotations(stamps.clone()).build(), &spec("widgets", None))
        .await
        .expect("declare at alpha");

    round(&alpha, "alpha", &beta, false);
    round(&beta, "alpha", &gamma, true);

    let read = gamma_backend.definitions::<Project>(NS).get("widgets").await.expect("read at gamma");
    assert_eq!(read.metadata.annotations, stamps);
}

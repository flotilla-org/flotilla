//! Project's reads and writes through the read surface, served by the engine's records, the
//! daemon's only path for the kind. Project's writers (declarations and project operations'
//! conditions) and readers hold to one contract.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use flotilla_engine_store::stream::Service;
use flotilla_provisioning::engine::{definitions::EngineDefinitions, projects::EngineProjects};
use flotilla_provisioning_testkit::serve;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    definition_provenance::{BOOTSTRAP_COMMIT_ANNOTATION, BOOTSTRAP_REPOSITORY_ANNOTATION, DECLARATION_FILE, DECLARATION_FILE_ANNOTATION},
    Clock, DeclarationRefusedCondition, InputMeta, Project, ProjectRepositorySpec, ProjectSpec, ProjectStatusPatch, RepositoryKey,
    ResourceError,
};
use flotilla_store::{apply_status_patch, kind_ports::ApplyMeta, StoreQuery};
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
            subpaths: Vec::new(),
            default_branch: None,
        }])
        .build()
}

/// A time the engine's microseconds hold exactly.
fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000 + seconds, 0).expect("time")
}

/// The contract. Each step states the behaviour it checks.
async fn contract(reads: &ResourceReads) {
    let projects = reads.listed::<Project>();
    let mut watch = projects.watch(NS).await.expect("watch");

    // A declared Project keeps the provenance of its declaration, and its parent.
    projects.apply(NS, ApplyMeta::named("acme"), spec("acme", None)).await.expect("parent");
    let stamps = BTreeMap::from([
        (BOOTSTRAP_REPOSITORY_ANNOTATION.to_owned(), REPOSITORY.to_owned()),
        (BOOTSTRAP_COMMIT_ANNOTATION.to_owned(), "abc".to_owned()),
        (DECLARATION_FILE_ANNOTATION.to_owned(), DECLARATION_FILE.to_owned()),
    ]);
    let meta = InputMeta::builder().name("widgets".into()).annotations(stamps.clone()).build();
    projects.apply(NS, ApplyMeta::of(&meta), spec("widgets", Some("acme"))).await.expect("declare");
    let read = projects.get(NS, "widgets").await.expect("read");
    assert_eq!(read.spec.parent.as_deref(), Some("acme"));
    assert_eq!(read.metadata.annotations, stamps);
    tokio::time::timeout(Duration::from_secs(10), watch.next()).await.expect("a watch event").expect("open").expect("event");

    // Attach finds a Project by its repository.
    let query = StoreQuery { fields: BTreeMap::from([("spec.repositories[].repo".into(), REPOSITORY.into())]), ..Default::default() };
    let mut found: Vec<String> =
        projects.query(NS, &query).await.expect("query").into_iter().map(|project| project.object.metadata.name).collect();
    found.sort();
    assert_eq!(found, ["acme", "widgets"]);

    // Project operations' conditions are its status, and a watcher sees a change of them.
    let refused =
        DeclarationRefusedCondition { entry_path: "ops.yaml".into(), message: "duplicate".into(), since: at(4), observed_at: at(5) };
    let operations = [
        ProjectStatusPatch::ReplaceOperationalEntries { ready: false, message: "duplicate".into() },
        ProjectStatusPatch::DeclarationRefused { condition: Some(refused.clone()) },
    ];
    while tokio::time::timeout(Duration::from_millis(1200), watch.next()).await.is_ok() {}
    for patch in &operations {
        apply_status_patch(&*projects, NS, "widgets", patch).await.expect("status");
    }
    tokio::time::timeout(Duration::from_secs(10), watch.next()).await.expect("a status change is seen").expect("open").expect("event");
    let status = projects.get(NS, "widgets").await.expect("read").status.expect("status");
    assert_eq!(status.declaration_refused.as_ref(), Some(&refused));
    assert_eq!(status.operational_entries.map(|entries| (entries.ready, entries.message)), Some((false, "duplicate".into())));

    // A spec write keeps the status.
    let current = projects.get(NS, "widgets").await.expect("read");
    let mut edited = current.spec.clone();
    edited.display_name = "Widgets".into();
    projects.apply(NS, ApplyMeta::of(&meta), edited).await.expect("edit");
    let read = projects.get(NS, "widgets").await.expect("read");
    assert_eq!(read.spec.display_name, "Widgets");
    assert_eq!(read.status.expect("status").declaration_refused, Some(refused), "a spec write keeps the status");

    // A status write at a version that moved on is refused.
    let stale = current.metadata.resource_version;
    assert!(projects.set_status(NS, "widgets", &stale, &Default::default()).await.is_err(), "stale version");

    // The parent of another Project cannot be deleted; a leaf can, and is gone from every read.
    assert!(projects.delete(NS, "acme").await.is_err(), "a parent stays");
    let before: u64 = projects.get(NS, "widgets").await.expect("read").metadata.resource_version.parse().expect("numeric version");
    projects.delete(NS, "widgets").await.expect("delete");
    assert!(projects.get(NS, "widgets").await.is_err());
    assert!(projects.get_read(NS, "widgets").await.is_err());

    // A Project declared again under the name reads at a version above any of the one before, so
    // no stale version written against the old one matches it.
    projects.apply(NS, ApplyMeta::of(&meta), spec("widgets", Some("acme"))).await.expect("declare again");
    let again: u64 = projects.get(NS, "widgets").await.expect("read").metadata.resource_version.parse().expect("numeric version");
    assert!(again > before, "{again} after {before}");
}

/// The Project port over `service` served through a read surface, as the composition root serves
/// it, beside the definitions a declaration's cascade reads.
fn surface(service: &Arc<Service>) -> ResourceReads {
    let clock = || Arc::new(PausedClock::start()) as Arc<dyn Clock>;
    let reads = ResourceReads::new();
    reads.serve_in(NS);
    serve(&reads, Arc::new(EngineProjects::open(Arc::clone(service), clock()).expect("projects")));
    serve(&reads, Arc::new(EngineDefinitions::open(Arc::clone(service), clock()).expect("definitions")));
    reads
}

fn engine(directory: &std::path::Path) -> (Arc<Service>, ResourceReads) {
    let home = "alpha";
    let kinds = flotilla_provisioning::stored::decided_registry().expect("decided kinds");
    let service = Arc::new(Service::open(&directory.join(format!("{home}.sqlite")), home, kinds).expect("store"));
    let reads = surface(&service);
    (service, reads)
}

#[tokio::test(start_paused = true)]
async fn the_engine_keeps_the_project_contract() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (_, reads) = engine(directory.path());
    contract(&reads).await;
}

// Behaviour (two Project writers): an edit made from a read the Project has moved past, here by
// project operations' conditions, is refused, and the Project keeps what it holds; the port checks
// the version read in its own order of writes.
#[tokio::test(start_paused = true)]
async fn a_project_edited_from_a_read_it_has_moved_past_is_refused() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (_, reads) = engine(directory.path());
    let projects = reads.keyed::<Project>();
    let meta = InputMeta::builder().name("widgets".into()).build();
    let read = projects.apply(NS, ApplyMeta::of(&meta), spec("widgets", None)).await.expect("declare");
    apply_status_patch(&*projects, NS, "widgets", &ProjectStatusPatch::ReplaceOperationalEntries { ready: true, message: "ready".into() })
        .await
        .expect("status");
    let moved = projects.get(NS, "widgets").await.expect("read");
    assert_ne!(moved.metadata.resource_version, read.metadata.resource_version, "the conditions move the version");

    let stale = projects.update(NS, &meta, &read.metadata.resource_version, spec("renamed", None)).await;
    assert!(matches!(stale, Err(ResourceError::Conflict { .. })), "a stale edit is refused: {stale:?}");
    assert_eq!(projects.get(NS, "widgets").await.expect("read").spec.display_name, "widgets", "the Project keeps its spec");
    let current =
        projects.update(NS, &meta, &moved.metadata.resource_version, spec("renamed", None)).await.expect("an edit from the version held");
    assert_eq!(current.spec.display_name, "renamed");
}

// Behaviour (#3824 layer 3b): reopened over the same store, a Project keeps project operations' record.
#[tokio::test(start_paused = true)]
async fn the_engine_stores_project_operations() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (service, reads) = engine(directory.path());
    let projects = reads.keyed::<Project>();
    projects.apply(NS, ApplyMeta::named("widgets"), spec("widgets", None)).await.expect("declare");
    apply_status_patch(&*projects, NS, "widgets", &ProjectStatusPatch::ReplaceOperationalEntries { ready: true, message: "ready".into() })
        .await
        .expect("status");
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
    let gadgets = projects.apply(NS, ApplyMeta::named("gadgets"), spec("gadgets", None)).await;
    assert_eq!(gadgets.expect("declare").status.expect("status").operational_entries, None);

    drop(projects);
    drop(reads);
    let reopened = surface(&service);
    let status = reopened.keyed::<Project>().get(NS, "widgets").await.expect("read").status.expect("status");
    assert_eq!(status.operational_entries.map(|entries| entries.ready), Some(true));
}

// Behaviour (#5840): a host whose store moved from the kind tables to the log writes again, at the
// same revision, a Project and a Forge its manifest root made before the move, as a build that no
// longer has one of their fields does: each write joins the change that made them, then and after
// a restart from a snapshot.
#[tokio::test(start_paused = true)]
async fn a_record_made_before_the_store_moved_is_written_again_under_its_change() {
    use flotilla_engine_store::store::Store;
    use flotilla_provisioning::{
        engine::manifest_root::EngineManifestRoots,
        stored::{definition::ForgeDefinition, project::ProjectDefinition},
    };
    use flotilla_resources::{
        definitions::{stamp, DefinitionOrigin},
        manifest_roots::{ManifestRoots, RootDeclaration},
        Forge, ForgeKind, ForgeSpec,
    };
    use flotilla_schema::{Kind, KindCode};
    use flotilla_schema_sqlite::moving::copy;
    use flotilla_schema_sqlite_testkit::write_kind_tables;

    const ROOT: &str = "manifest-0011223344556677";
    let forge = |url: &str| ForgeSpec {
        forge_id: "lab".into(),
        kind: ForgeKind::Forgejo,
        hosts: ["lab.example".to_owned()].into(),
        https_url: url.into(),
        git_ssh_host: "lab.example".into(),
    };
    let (labels, annotations) = stamp(&DefinitionOrigin::Manifest {
        root: ROOT.into(),
        source: Some("project-map".into()),
        path: Some("fleet.yaml".into()),
        revision: "r1".into(),
        charter: None,
        materialized_project: None,
    });
    let meta = |name: &str| InputMeta::builder().name(name.into()).labels(labels.clone()).annotations(annotations.clone()).build();
    let changes = |service: &Arc<Service>| {
        let last = |kind: KindCode, name: &str| {
            let read = service.with_store(|store| {
                let mut read = store.read()?;
                let id = read.resolve(kind, name, "alpha")?.expect("stored");
                read.last_change(id)
            });
            read.expect("read").expect("a change").seq
        };
        [last(ProjectDefinition::CODE, "widgets"), last(ForgeDefinition::CODE, "lab")]
    };

    let kinds = flotilla_provisioning::stored::decided_registry().expect("decided kinds");
    let service = Arc::new(Service::over(Store::in_memory("alpha", kinds.clone()).expect("store")));
    let roots = EngineManifestRoots::open(Arc::clone(&service), Arc::new(PausedClock::start()) as Arc<dyn Clock>).expect("roots");
    let declaration =
        RootDeclaration { host: "alpha".into(), path: "/manifests".into(), source: "project-map".into(), binding: None, ops: false };
    roots.declare(NS, ROOT, declaration).await.expect("declare");
    let reads = surface(&service);
    reads.keyed::<Project>().apply(NS, ApplyMeta::of(&meta("widgets")), spec("widgets", None)).await.expect("the project");
    reads.keyed::<Forge>().apply(NS, ApplyMeta::of(&meta("lab")), forge("https://lab.example")).await.expect("the forge");
    let made = changes(&service);
    assert_eq!(made[0], made[1], "one revision, one change");

    let directory = tempfile::tempdir().expect("temp dir");
    let (old, new) = (directory.path().join("decided.sqlite"), directory.path().join("engine.sqlite"));
    service
        .with_store(|store| {
            write_kind_tables(store, || rusqlite::Connection::open(&old).expect("SQLite"));
            Ok(())
        })
        .expect("the earlier build's store");
    assert_eq!(copy(&old, &new, &kinds, &mut |_| {}).expect("moves").differences, []);

    for pass in ["after the move", "after a restart from a snapshot"] {
        let service = Arc::new(Service::open(&new, "alpha", kinds.clone()).expect("the log opens"));
        let reads = surface(&service);
        let project = reads.keyed::<Project>().apply(NS, ApplyMeta::of(&meta("widgets")), spec(pass, None)).await;
        assert_eq!(project.unwrap_or_else(|error| panic!("the project, {pass}: {error}")).spec.display_name, pass);
        let written =
            reads.keyed::<Forge>().apply(NS, ApplyMeta::of(&meta("lab")), forge(&format!("https://{}.example", pass.len()))).await;
        written.unwrap_or_else(|error| panic!("the forge, {pass}: {error}"));
        assert_eq!(changes(&service), made, "{pass}");
        service.with_store(|store| store.snapshot_now()).expect("snapshot");
    }
}

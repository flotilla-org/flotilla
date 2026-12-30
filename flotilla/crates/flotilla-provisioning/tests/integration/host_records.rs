//! Host's reads and writes through the read surface, served by the engine's records, the
//! daemon's only path for the kind: they are the only copy, an observation is written only when a
//! value changes, and a Host reads back with the judgements its readers expect.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use chrono::{DateTime, TimeZone, Utc};
use flotilla_engine_store::stream::Service;
use flotilla_protocol::provider::{EnvironmentClass, ProviderAdvertisement, ProviderKind, ProviderReadiness};
use flotilla_provisioning::{
    engine::hosts::{self, EngineHosts},
    image_inventory::{ImageInventoryIo, ImageInventoryPublisher},
    stored::host::{HostObservation, HostRecord},
};
use flotilla_provisioning_testkit::serve;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    engine_records::{KindRecords, LogPosition, PatchStatus, Record, Since, Ticks, WriteError},
    CapabilityFinding, Clock, ConditionValue, FulfilmentFacts, Host, HostCondition, HostConnection, HostSpec, HostStatus, InputMeta,
    ResourceError, ResourceObject, IMAGE_DIGESTS_CAPABILITY,
};
use flotilla_schema::{Kind, KindCode};
use flotilla_store_testkit::PausedClock;
use futures::stream::BoxStream;
use serde_json::json;

const NS: &str = "flotilla";

fn at(seconds: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000 + seconds, 0).single().expect("time")
}

fn condition(condition_type: &str, value: ConditionValue, message: &str, observed_at: DateTime<Utc>) -> HostCondition {
    HostCondition::builder()
        .condition_type(condition_type)
        .value(value)
        .reason("Probed")
        .message(message)
        .observed_at(observed_at)
        .blocks_forge_observation(false)
        .build()
}

/// What this host's observers report at `time`: the same observation each time, but for the time.
fn observed(time: DateTime<Utc>, free_space: &str) -> HostStatus {
    let provider = ProviderAdvertisement {
        instance: "docker".into(),
        kind: Some(ProviderKind::new(EnvironmentClass::Container, "docker")),
        readiness: ProviderReadiness::Ready,
        ..ProviderAdvertisement::default()
    };
    HostStatus {
        heartbeat_at: Some(time),
        ready: true,
        daemon_generation: Some("g7".into()),
        disk_free_bytes: Some(5),
        admission_free_space_floor_bytes: Some(10),
        description: Some(
            serde_json::from_value(json!({
                "environment_id": "kiwi", "node": {"node_id": "n", "display_name": "kiwi"}, "system": {"arch": "aarch64"}
            }))
            .expect("summary"),
        ),
        conditions: vec![
            condition("Capacity/FreeSpace", ConditionValue::True, free_space, time),
            HostCondition { blocks_readiness: false, ..condition("ResourceStore/ReadRetries", ConditionValue::False, "3 retries", time) },
        ],
        capabilities: BTreeMap::from([
            ("environment_providers".to_owned(), json!([provider])),
            ("agent_adapters".to_owned(), json!(["claude-code"])),
            ("held_credentials".to_owned(), json!(["claude-max"])),
            ("image_digests".to_owned(), json!({"docker": ["sha256:a"]})),
            ("io_pressure".to_owned(), json!({"some": time.timestamp()})),
        ]),
        fulfilment_facts: BTreeMap::from([(
            "docker-on-kiwi".to_owned(),
            FulfilmentFacts {
                gui_session_logged_in: true,
                observed_at: time,
                capabilities: BTreeMap::from([("test:loom".to_owned(), found("Jacquard"))]),
                ..FulfilmentFacts::default()
            },
        )]),
        ..HostStatus::default()
    }
}

fn found(what: &str) -> CapabilityFinding {
    CapabilityFinding { value: ConditionValue::True, reason: "Found".into(), message: what.into() }
}

fn engine(directory: &std::path::Path) -> (Arc<Service>, ResourceReads) {
    let mut kinds = flotilla_schema::KindRegistry::new();
    flotilla_provisioning::stored::host::register(&mut kinds).expect("register");
    let service = Arc::new(Service::open(&directory.join("decided.sqlite"), "alpha", kinds).expect("store"));
    let records = EngineHosts::open(Arc::clone(&service), "kiwi".into(), Arc::new(PausedClock::start()) as Arc<dyn Clock>).expect("open");
    let reads = ResourceReads::new();
    reads.serve_in(NS);
    serve(&reads, Arc::new(records));
    (service, reads)
}

fn last_writer(service: &Service, code: flotilla_schema::KindCode, name: &str) -> Option<String> {
    service
        .with_store(|store| {
            let mut read = store.read()?;
            let id = read.resolve(code, name, "alpha")?.expect("held");
            Ok(read.last_change(id)?.map(|change| change.writer))
        })
        .expect("read")
}

// Behaviour (#3824 layer 4d): an observation is written only when a value changes, never for the
// time alone. The observers' heartbeat, a figure that changes every pass and a diagnostic condition
// write nothing; a condition whose value stands keeps the reason and message it took that value
// with; a changed value is one write, and so is a different thing found of a capability.
#[tokio::test(start_paused = true)]
async fn an_observation_is_written_only_when_a_value_changes() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (service, reads) = engine(directory.path());
    let hosts = reads.keyed::<Host>();
    let host = hosts.create(NS, &InputMeta { name: "kiwi".into(), ..Default::default() }, HostSpec::default()).await.expect("create");

    let first = hosts.set_status(NS, "kiwi", &host.metadata.resource_version, &observed(at(0), "12 GB free")).await.expect("first");
    assert_eq!(last_writer(&service, <HostObservation as Kind>::CODE, "kiwi").as_deref(), Some("host-observer"));
    let mut version = first.metadata.resource_version.clone();
    for pass in 1..=4 {
        let again = hosts.set_status(NS, "kiwi", &version, &observed(at(30 * pass), "11 GB free")).await.expect("again");
        assert_eq!(again.metadata.resource_version, version, "pass {pass} changed nothing recorded, so wrote nothing");
        version = again.metadata.resource_version;
    }
    let read = hosts.get(NS, "kiwi").await.expect("read").status.expect("status");
    let free = read.conditions.iter().find(|condition| condition.condition_type == "Capacity/FreeSpace").expect("kept");
    assert_eq!(free.message, "12 GB free", "a condition whose value stands keeps its message");
    assert!(read.conditions.iter().all(|condition| condition.condition_type != "ResourceStore/ReadRetries"), "diagnostics are metrics");

    let mut flipped = observed(at(150), "0 GB free");
    flipped.conditions[0].value = ConditionValue::False;
    let written = hosts.set_status(NS, "kiwi", &version, &flipped).await.expect("flipped");
    assert_ne!(written.metadata.resource_version, version, "a changed value is written");
    let status = written.status.expect("status");
    let free = status.conditions.iter().find(|condition| condition.condition_type == "Capacity/FreeSpace").expect("kept");
    assert_eq!((free.value, free.message.as_str()), (ConditionValue::False, "0 GB free"));
    assert!(!status.ready, "a blocking condition holds readiness");

    // What was found is a value of its own: another loom in its place is a change.
    let mut swapped = flipped.clone();
    swapped.fulfilment_facts.get_mut("docker-on-kiwi").expect("facts").capabilities.insert("test:loom".into(), found("Dobby"));
    let written = hosts.set_status(NS, "kiwi", &written.metadata.resource_version, &swapped).await.expect("swapped");
    assert_eq!(written.status.expect("status").fulfilment_facts["docker-on-kiwi"].capabilities["test:loom"], found("Dobby"));
}

// Behaviour (#3824 layer 4d): a Host reads back as the old object. Its heartbeat is when its home
// was last heard, now for this home, and it is ready while that is fresh and no condition blocks;
// its capabilities are rebuilt from the observation, an SSH host's markers from its connection;
// its summary carries the architecture, and its disk figures stand in for the floor flag.
#[tokio::test(start_paused = true)]
async fn a_host_reads_back_with_its_judgements() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (_, reads) = engine(directory.path());
    let hosts = reads.keyed::<Host>();
    let host = hosts.create(NS, &InputMeta { name: "kiwi".into(), ..Default::default() }, HostSpec::default()).await.expect("create");
    let before = flotilla_resources::clock::now();
    let written = hosts.set_status(NS, "kiwi", &host.metadata.resource_version, &observed(at(0), "12 GB free")).await.expect("status");
    let status = written.status.expect("status");
    assert!(status.heartbeat_at.is_some_and(|heard| heard >= before), "this home is heard now");
    assert!(status.ready);
    let facts = &status.fulfilment_facts["docker-on-kiwi"];
    assert!(facts.observed_at >= before);
    assert_eq!(facts.capabilities, BTreeMap::from([("test:loom".to_owned(), found("Jacquard"))]));
    assert_eq!(status.daemon_generation.as_deref(), Some("g7"));
    assert_eq!(status.description.and_then(|summary| summary.system.arch).as_deref(), Some("arm64"));
    // The judgement, with no figures invented for it.
    assert_eq!(status.below_free_space_floor, Some(true), "below the floor");
    assert_eq!((status.disk_free_bytes, status.admission_free_space_floor_bytes), (None, None));
    assert_eq!(status.capabilities["agent_adapters"], json!(["claude-code"]));
    assert_eq!(status.capabilities["held_credentials"], json!(["claude-max"]));
    assert_eq!(status.capabilities["image_digests"], json!({"docker": ["sha256:a"]}));
    let providers: Vec<ProviderAdvertisement> =
        serde_json::from_value(status.capabilities["environment_providers"].clone()).expect("providers");
    assert_eq!(providers[0].kind.as_ref().map(|kind| kind.class), Some(EnvironmentClass::Container));
    assert!(!status.capabilities.contains_key("io_pressure"), "metrics are not recorded");

    let ssh = HostSpec {
        connection: HostConnection::SshHost { owning_daemon: "kiwi".into(), destination: "crew@b1".into() },
        ..HostSpec::default()
    };
    let b1 = hosts.create(NS, &InputMeta { name: "b1".into(), ..Default::default() }, ssh).await.expect("an SSH host kiwi owns");
    let b1 = hosts.set_status(NS, "b1", &b1.metadata.resource_version, &HostStatus::default()).await.expect("status");
    let capabilities = b1.status.expect("status").capabilities;
    assert_eq!((capabilities["ssh_host"].clone(), capabilities["owning_daemon"].clone()), (json!(true), json!("kiwi")));
}

// Behaviour (#3824 layer 4d): another home's Host is ready while that home was heard within the
// heartbeat TTL and nothing blocks; never heard, or heard too long ago, it is not.
#[test]
fn another_homes_host_is_ready_while_its_home_is_heard() {
    let observation = HostObservation::default();
    let judged = |heard: Option<DateTime<Utc>>| hosts::status("b1", "beta", &HostSpec::default(), &observation, heard, at(100)).ready;
    assert!(judged(Some(at(70))));
    assert!(!judged(Some(at(30))), "heard 70 s ago");
    assert!(!judged(None), "never heard");
}

// Behaviour (#3824 layer 4d): a Host is written only at its home. A daemon's Host is refused at
// another daemon, an SSH host at any daemon but its owner, and no Host's status is written where
// its Host is not held.
#[tokio::test(start_paused = true)]
async fn a_host_is_written_only_at_its_home() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (service, reads) = engine(directory.path());
    let hosts = reads.keyed::<Host>();
    let meta = |name: &str| InputMeta { name: name.into(), ..Default::default() };
    let error = hosts.create(NS, &meta("feta"), HostSpec::default()).await.expect_err("feta's own daemon is its home");
    assert!(error.to_string().contains("Host feta is written only at its home `feta`"), "{error}");
    let owned = HostSpec {
        connection: HostConnection::SshHost { owning_daemon: "feta".into(), destination: "crew@b2".into() },
        ..HostSpec::default()
    };
    let error = hosts.create(NS, &meta("b2"), owned).await.expect_err("feta owns b2");
    assert!(error.to_string().contains("Host b2 is written only at its home `feta`"), "{error}");
    assert!(hosts.set_status(NS, "feta", "0", &HostStatus::default()).await.is_err());

    let kiwi = hosts.create(NS, &meta("kiwi"), HostSpec { max_vessels: Some(2), ..HostSpec::default() }).await.expect("kiwi's own");
    assert_eq!(kiwi.spec.max_vessels, Some(2));
    assert_eq!(last_writer(&service, <HostRecord as Kind>::CODE, "kiwi").as_deref(), Some("host-spec"));
    hosts.delete(NS, "kiwi").await.expect("delete");
    assert!(hosts.get(NS, "kiwi").await.is_err());
}

// Behaviour (#3824 layer 4d): the daemon's own conditions that block are recorded and judged as
// before. A full file-descriptor table holds readiness, and a quarantined record holds readiness
// and forge observation.
#[tokio::test(start_paused = true)]
async fn the_daemons_blocking_conditions_hold_readiness() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (_, reads) = engine(directory.path());
    let hosts = reads.keyed::<Host>();
    let host = hosts.create(NS, &InputMeta { name: "kiwi".into(), ..Default::default() }, HostSpec::default()).await.expect("create");
    let mut version = host.metadata.resource_version;
    for (blocking, forge) in [
        (
            HostCondition::builder()
                .condition_type("FileDescriptors")
                .value(ConditionValue::False)
                .reason("Exhausted")
                .message("1024 of 1024")
                .observed_at(at(0))
                .blocks_forge_observation(false)
                .build(),
            false,
        ),
        (
            HostCondition {
                blocks_forge_observation: true,
                ..condition("ResourceStore/DecodeQuarantine", ConditionValue::False, "1 record", at(0))
            },
            true,
        ),
    ] {
        let mut status = observed(at(0), "12 GB free");
        status.conditions.push(blocking.clone());
        let written = hosts.set_status(NS, "kiwi", &version, &status).await.expect("status");
        version = written.metadata.resource_version.clone();
        let status = written.status.expect("status");
        assert!(!status.ready, "{} holds readiness", blocking.condition_type);
        let held = status.conditions.iter().find(|condition| condition.condition_type == blocking.condition_type).expect("recorded");
        assert_eq!((held.value, held.blocks_readiness, held.blocks_forge_observation), (ConditionValue::False, true, forge));
    }
}

/// Host's port with a second writer that, once armed, writes its `spec` when it has one and
/// otherwise patches a fulfilment fact in: after the first read of the Host, or before its first
/// status write or patch, whichever comes first. That is between a writer's read and its write.
#[derive(Debug)]
struct SecondWriter {
    inner: Arc<EngineHosts>,
    armed: AtomicBool,
    spec: std::sync::Mutex<Option<HostSpec>>,
}

impl SecondWriter {
    async fn interleave(&self, name: &str) -> Result<(), String> {
        if self.armed.swap(false, Ordering::SeqCst) {
            let spec = self.spec.lock().expect("spec").take();
            if let Some(spec) = spec {
                self.inner.apply(name, None, &BTreeMap::new(), &BTreeMap::new(), &spec).await?;
                return Ok(());
            }
            let fact = FulfilmentFacts { gui_session_logged_in: true, observed_at: at(5), ..FulfilmentFacts::default() };
            let patch = |status: &mut HostStatus| {
                status.fulfilment_facts.insert("dummy-crews".to_owned(), fact.clone());
            };
            self.inner.patch_status(name, &patch).await.expect("Host patches its status")?;
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl KindRecords<Host> for SecondWriter {
    fn codes(&self) -> Vec<KindCode> {
        self.inner.codes()
    }
    fn ticks(&self) -> Ticks {
        self.inner.ticks()
    }
    fn home(&self) -> String {
        self.inner.home()
    }
    async fn get(&self, name: &str) -> Result<Option<Record<Host>>, String> {
        let read = self.inner.get(name).await;
        self.interleave(name).await?;
        read
    }
    async fn list(&self) -> Result<Vec<Record<Host>>, String> {
        self.inner.list().await
    }
    async fn unreadable(&self) -> Result<Vec<flotilla_resources::unreadable::UnreadableRecord>, String> {
        self.inner.unreadable().await
    }

    async fn sources(&self) -> Result<Vec<Record<Host>>, String> {
        self.inner.sources().await
    }
    async fn positioned(&self) -> Result<(Vec<Record<Host>>, LogPosition), String> {
        self.inner.positioned().await
    }
    async fn position(&self) -> Result<LogPosition, String> {
        self.inner.position().await
    }
    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        self.inner.changed_since(position).await
    }
    async fn copies(&self, name: &str) -> Result<Vec<Record<Host>>, String> {
        let read = self.inner.copies(name).await;
        self.interleave(name).await?;
        read
    }
    async fn apply(
        &self,
        name: &str,
        version: Option<u64>,
        labels: &BTreeMap<String, String>,
        annotations: &BTreeMap<String, String>,
        spec: &HostSpec,
    ) -> Result<Record<Host>, WriteError> {
        self.inner.apply(name, version, labels, annotations, spec).await
    }
    async fn set_status(&self, name: &str, version: u64, status: &HostStatus) -> Result<Record<Host>, WriteError> {
        self.interleave(name).await?;
        self.inner.set_status(name, version, status).await
    }
    async fn patch_status(&self, name: &str, patch: &PatchStatus<'_, HostStatus>) -> Option<Result<bool, String>> {
        if let Err(error) = self.interleave(name).await {
            return Some(Err(error));
        }
        self.inner.patch_status(name, patch).await
    }
    async fn delete(&self, name: &str) -> Result<(), String> {
        self.inner.delete(name).await
    }
    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        self.inner.changes().await
    }
}

/// Host `kiwi`, observed once, behind a [`SecondWriter`] not yet armed.
async fn observed_with_second_writer(directory: &std::path::Path) -> (Arc<SecondWriter>, ResourceReads, ResourceObject<Host>) {
    let mut kinds = flotilla_schema::KindRegistry::new();
    flotilla_provisioning::stored::host::register(&mut kinds).expect("register");
    let service = Arc::new(Service::open(&directory.join("decided.sqlite"), "alpha", kinds).expect("store"));
    let inner = Arc::new(EngineHosts::open(service, "kiwi".into(), Arc::new(PausedClock::start()) as Arc<dyn Clock>).expect("open"));
    let port = Arc::new(SecondWriter { inner, armed: AtomicBool::new(false), spec: Default::default() });
    let reads = ResourceReads::new();
    reads.serve_in(NS);
    reads.install::<Host>(port.clone());
    let hosts = reads.keyed::<Host>();
    let host = hosts.create(NS, &InputMeta { name: "kiwi".into(), ..Default::default() }, HostSpec::default()).await.expect("create");
    let first = hosts.set_status(NS, "kiwi", &host.metadata.resource_version, &observed(at(0), "12 GB free")).await.expect("first");
    (port, reads, first)
}

// Behaviour (two Host writers): a writer that reads a Host and writes its whole status back, as the
// image inventory did, loses nothing another writer patched in between. The version it read is
// checked in the port's own order of writes: its write is refused as stale, and the patch stands.
#[tokio::test(start_paused = true)]
async fn a_status_written_back_over_another_writers_patch_is_refused() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (port, reads, first) = observed_with_second_writer(directory.path()).await;
    let hosts = reads.keyed::<Host>();

    let mut edited = first.status.clone().expect("status");
    edited.capabilities.insert("image_digests".to_owned(), json!({"docker": ["sha256:b"]}));
    port.armed.store(true, Ordering::SeqCst);
    let written = hosts.set_status(NS, "kiwi", &first.metadata.resource_version, &edited).await;
    assert!(!port.armed.load(Ordering::SeqCst), "the second writer wrote between the first's read and its write");
    assert!(matches!(written, Err(ResourceError::Conflict { .. })), "the first writer's stale status is refused: {written:?}");
    let facts = hosts.get(NS, "kiwi").await.expect("read").status.expect("status").fulfilment_facts;
    assert!(facts.contains_key("dummy-crews"), "the second writer's patch stands: {:?}", facts.keys().collect::<Vec<_>>());
}

// Behaviour (two Host writers): a writer that reads a Host and writes its spec back loses nothing
// another writer wrote in between. The version it read is checked in the port's own order of
// writes: its write is refused as stale, and the other writer's spec stands.
#[tokio::test(start_paused = true)]
async fn a_spec_written_back_over_another_writers_edit_is_refused() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (port, reads, first) = observed_with_second_writer(directory.path()).await;
    let hosts = reads.keyed::<Host>();

    *port.spec.lock().expect("spec") = Some(HostSpec { display_name: "theirs".into(), ..HostSpec::default() });
    port.armed.store(true, Ordering::SeqCst);
    let ours = HostSpec { display_name: "ours".into(), ..HostSpec::default() };
    let written = hosts.update(NS, &InputMeta { name: "kiwi".into(), ..Default::default() }, &first.metadata.resource_version, ours).await;
    assert!(!port.armed.load(Ordering::SeqCst), "the second writer wrote between the first's read and its write");
    assert!(matches!(written, Err(ResourceError::Conflict { .. })), "the first writer's stale spec is refused: {written:?}");
    assert_eq!(hosts.get(NS, "kiwi").await.expect("read").spec.display_name, "theirs", "the second writer's spec stands");
}

/// One image cache holding `held`.
struct Cache(BTreeSet<String>);

#[async_trait::async_trait]
impl ImageInventoryIo for Cache {
    async fn inventory(&self) -> Result<BTreeSet<String>, String> {
        Ok(self.0.clone())
    }
}

// Behaviour (two Host writers): the image inventory and the fulfilment probe each write only their
// own part of the Host, against it as its port holds it: both stand, whichever writes first.
#[tokio::test(start_paused = true)]
async fn the_image_inventory_and_a_fulfilment_fact_written_together_both_stand() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (port, reads, _) = observed_with_second_writer(directory.path()).await;
    let inventory = ImageInventoryPublisher::builder()
        .io(Arc::new(Cache(BTreeSet::from(["sha256:c".to_owned()]))))
        .hosts(reads.keyed())
        .namespace(NS.into())
        .host("kiwi".into())
        .provider_instance("cache-a".into())
        .registered_instances(BTreeSet::from(["cache-a".to_owned()]))
        .build();
    port.armed.store(true, Ordering::SeqCst);
    inventory.refresh().await.expect("the inventory is written");
    assert!(!port.armed.load(Ordering::SeqCst), "the fulfilment fact was written as the inventory was");
    let status = reads.keyed::<Host>().get(NS, "kiwi").await.expect("read").status.expect("status");
    assert!(
        status.fulfilment_facts.contains_key("dummy-crews"),
        "the fact stands: {:?}",
        status.fulfilment_facts.keys().collect::<Vec<_>>()
    );
    assert_eq!(status.capabilities[IMAGE_DIGESTS_CAPABILITY], json!({"cache-a": ["sha256:c"]}), "the inventory stands");
}

// Behaviour (#4413): the planners' Host port reads one Host by name from the resident records, and
// each change of a Host, its deletion among them, lands on the port's followers by name.
#[tokio::test(start_paused = true)]
async fn the_planners_read_a_host_by_name_and_hear_its_changes() {
    use flotilla_resources::{host_records::HostRecords, lifecycle_reads::RecordChange};
    let directory = tempfile::tempdir().expect("temp dir");
    let mut kinds = flotilla_schema::KindRegistry::new();
    flotilla_provisioning::stored::host::register(&mut kinds).expect("register");
    let service = Arc::new(Service::open(&directory.path().join("decided.sqlite"), "alpha", kinds).expect("store"));
    // The clock follows the runtime's paused time.
    let records = Arc::new(EngineHosts::open(service, "kiwi".into(), Arc::new(PausedClock::start()) as Arc<dyn Clock>).expect("open"));
    let _following = records.follow().expect("follow");
    let mut changes = HostRecords::changes(records.as_ref());
    let ssh = |max_vessels: u32| HostSpec {
        display_name: "feta".into(),
        connection: HostConnection::SshHost { owning_daemon: "kiwi".into(), destination: "crew@b1".into() },
        max_vessels: Some(max_vessels),
        ..HostSpec::default()
    };
    let apply = |spec: HostSpec| {
        let records = Arc::clone(&records);
        async move { records.apply("b1", None, &BTreeMap::new(), &BTreeMap::new(), &spec).await.expect("apply") }
    };
    let changed = RecordChange::Changed { name: "b1".into(), home: "alpha".into() };
    let cap = || HostRecords::get(records.as_ref(), "b1").expect("read").map(|host| host.max_vessels);

    assert_eq!(cap(), None);
    apply(ssh(2)).await;
    assert_eq!(heard(&mut changes).await, changed, "a new host is heard by its name");
    assert_eq!(cap(), Some(Some(2)));
    assert_eq!(HostRecords::get(records.as_ref(), "feta"), Ok(None), "a display name names no host");

    apply(ssh(3)).await;
    assert_eq!(heard(&mut changes).await, changed);
    assert_eq!(cap(), Some(Some(3)));

    records.delete("b1").await.expect("delete");
    assert_eq!(heard(&mut changes).await, changed);
    assert_eq!(cap(), None);
}

// Behaviour (#5506): a home that had gone silent and is heard from again tells the port's followers
// of its hosts, though it wrote nothing: they are ready again. Hearing from one that was not silent
// tells of nothing.
#[tokio::test(start_paused = true)]
async fn a_silent_homes_hosts_are_told_when_it_is_heard_from_again() {
    use flotilla_provisioning_testkit::replicate_home_at;
    use flotilla_resources::{host_records::HostRecords, lifecycle_reads::RecordChange};
    let open = |directory: &tempfile::TempDir, home: &str| {
        let mut kinds = flotilla_schema::KindRegistry::new();
        flotilla_provisioning::stored::host::register(&mut kinds).expect("register");
        Arc::new(Service::open(&directory.path().join("decided.sqlite"), home, kinds).expect("store"))
    };
    let (here_dir, there_dir) = (tempfile::tempdir().expect("temp dir"), tempfile::tempdir().expect("temp dir"));
    let (here, there) = (open(&here_dir, "alpha"), open(&there_dir, "beta"));
    let start = flotilla_resources::clock::now();
    let clock = Arc::new(flotilla_store_testkit::VirtualClock::new(start));
    let at = |seconds: i64| start + chrono::Duration::seconds(seconds);
    let written = EngineHosts::open(Arc::clone(&there), "b1".into(), Arc::clone(&clock) as Arc<dyn Clock>).expect("open");
    let spec = HostSpec { display_name: "feta".into(), ..HostSpec::default() };
    let host = written.apply("b1", None, &BTreeMap::new(), &BTreeMap::new(), &spec).await.expect("apply");
    written.set_status("b1", host.version, &HostStatus::default()).await.expect("observe");
    replicate_home_at(&there, "beta", &here, at(0));

    let records = Arc::new(EngineHosts::open(Arc::clone(&here), "kiwi".into(), Arc::clone(&clock) as Arc<dyn Clock>).expect("open"));
    let _following = records.follow().expect("follow");
    let mut changes = HostRecords::changes(records.as_ref());
    let host = || HostRecords::get(records.as_ref(), "b1").expect("read").expect("held");
    assert!(!host().here && host().status.is_some_and(|status| status.ready));
    assert!(host().silent_at().is_some_and(|silent| silent > at(60) && silent < at(61)), "{:?}", host().silent_at());

    clock.set(at(30));
    replicate_home_at(&there, "beta", &here, at(30));
    let quiet = tokio::time::timeout(std::time::Duration::from_secs(5), changes.recv()).await;
    assert!(quiet.is_err(), "it was not silent: {quiet:?}");

    clock.set(at(200));
    assert!(host().status.is_some_and(|status| !status.ready), "silent");
    replicate_home_at(&there, "beta", &here, at(200));
    assert_eq!(heard(&mut changes).await, RecordChange::Changed { name: "b1".into(), home: "beta".into() });
    assert!(host().status.is_some_and(|status| status.ready), "ready again");
}

/// The next Host change the port tells, within a virtual minute: one that never comes fails the
/// test rather than hanging it.
async fn heard(
    changes: &mut tokio::sync::broadcast::Receiver<flotilla_resources::lifecycle_reads::RecordChange>,
) -> flotilla_resources::lifecycle_reads::RecordChange {
    tokio::time::timeout(std::time::Duration::from_secs(60), changes.recv()).await.expect("a change within the bound").expect("a change")
}

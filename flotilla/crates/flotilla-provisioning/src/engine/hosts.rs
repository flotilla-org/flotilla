//! Host on the engine, its only path.
//!
//! [`EngineHosts`] is the [`KindRecords`] port of Host over the decided store. A Host is two plain
//! records homed at the daemon that writes them: `Host`, the spec, and `HostObservation`, what that
//! daemon last observed there. This home writes its own host's and each SSH host's it owns; every
//! home's are read from the store's views.
//!
//! The port is the observation's single writer at its home. A status written through it is mapped
//! onto the observation and compared with the one held: a value that changed is written, and an
//! unchanged one writes nothing. A condition keeps its reason and message while its value and
//! flags stand. Nothing is written on a timer, and no heartbeat time is stored.
//!
//! A Host reads back as the old object, with the judgements its readers expect: `heartbeat_at` is
//! when its home was last heard (now, for this home), `ready` is a fresh home with no condition
//! blocking readiness, and each observation time is that heartbeat time.

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock, PoisonError,
    },
};

use chrono::{DateTime, Utc};
use flotilla_engine_store::stream::Service;
use flotilla_engine_store::{
    follow::Followed,
    plain::{PendingChange, PlainError, PlainLog},
    views::{Counted, ViewCursor, ViewRead, Views},
};
use flotilla_protocol::{
    provider::{ProviderAdvertisement, ProviderCapabilities, ProviderKind, ProviderReadiness},
    qualified_path::HostId,
    EnvironmentId, HostSummary, NodeId, NodeInfo, SystemInfo,
};
use flotilla_resources::{
    engine_records::{KindRecords, LogPosition, PatchStatus, Record, Since, Stamps, Ticks, UnloggedJournal, WriteError},
    host_records::{HostFacts, HostRecords, ObserverHost, ObserverHosts, HOST_CHANGES},
    lifecycle_reads::RecordChange,
    ownership::Ownership,
    unreadable::UnreadableRecord,
    CapabilityFinding, CredentialExpiry, FulfilmentFacts, HarnessFacts, Host, HostCondition, HostConnection, HostSpec, HostStatus,
    LocalImageInventories, AGENT_ADAPTERS_CAPABILITY, CREDENTIAL_EXPIRY_CAPABILITY, ENVIRONMENT_PROVIDERS_CAPABILITY,
    HELD_CREDENTIALS_CAPABILITY, IMAGE_DIGESTS_CAPABILITY, OWNING_DAEMON_CAPABILITY, PLACEMENT_CAPABILITY, SSH_HOST_CAPABILITY,
    TRANSPORT_CAPABILITY,
};
use flotilla_schema::{read::EngineRead, reads, Kind, KindCode, NewChange, ReadError, Text, Timestamp};
use futures::stream::BoxStream;
use serde_json::{json, Value};

use super::host_observation;
use super::reads::{joined, names_at, resolve, StoreReads};
use super::watch::{EngineWatch, SharedChanges};
use super::{projects, repositories};
use crate::stored::{
    definition::ForgeDefinition,
    host::{Class, Condition, Connection, HostObservation, HostRecord, Readiness, Value as ConditionValue},
};

const KIND: &str = <HostRecord as Kind>::KIND;
const HOST: KindCode = <HostRecord as Kind>::CODE;
const OBSERVATION: KindCode = <HostObservation as Kind>::CODE;

/// How often a write that loses a race to another writer of its name reads and tries again.
const WRITE_ATTEMPTS: usize = 3;

/// The writer of a Host's spec: its seeding, an SSH host's registration, or an operator's apply.
const SPEC_WRITER: &str = "host-spec";
/// The writer of a Host's observation: every observer at its home, through this port.
const OBSERVER: &str = "host-observer";

/// One home's records of one Host.
#[derive(Clone, Debug)]
struct Held {
    /// The Host's spec, its record's version and when it was created.
    host: Option<(HostSpec, u64, DateTime<Utc>)>,
    observation: Option<(Arc<HostObservation>, u64)>,
    /// The capability map the records rebuild.
    capabilities: BTreeMap<String, Value>,
}

impl Held {
    fn new(host: Option<(HostSpec, u64, DateTime<Utc>)>, observation: Option<(Arc<HostObservation>, u64)>) -> Self {
        let capabilities = match (&host, &observation) {
            (Some((spec, _, _)), Some((observation, _))) => capabilities(&spec.connection, observation),
            _ => BTreeMap::new(),
        };
        Self { host, observation, capabilities }
    }

    /// A change token for the writers' version checks, which read it back from this home: it
    /// moves with each write of either record. Delete ends both, and a Host made again starts as
    /// a new object.
    fn version(&self) -> Option<u64> {
        let (_, host_version, _) = self.host.as_ref()?;
        Some(host_version + self.observation.as_ref().map_or(0, |(_, version)| *version))
    }
}

/// Every home's records, by name and home.
type Records = BTreeMap<(String, String), Held>;

/// `home`'s records of Host `name`, as `read` holds them; none while it holds neither. Refused while
/// one of them is unreadable.
fn held(read: &ViewRead, name: &str, home: &str) -> Result<Option<Held>, String> {
    let host = read.found::<HostRecord>(name, home).map_err(|error| error.to_string())?;
    let host = host.map(|found| (found.value.spec(), found.version, found.created_at.to_datetime()));
    let observation = read.found::<HostObservation>(name, home).map_err(|error| error.to_string())?;
    let observation = observation.map(|found| (found.value, found.version));
    Ok((host.is_some() || observation.is_some()).then(|| Held::new(host, observation)))
}

/// Every home's records that read, as `read` holds them.
fn records(read: &ViewRead) -> Records {
    let mut records = Records::new();
    for home in read.homes() {
        for name in names_at::<HostRecord>(read, home).into_iter().chain(names_at::<HostObservation>(read, home)) {
            let key = (name, home.to_owned());
            if records.contains_key(&key) {
                continue;
            }
            if let Ok(Some(held)) = held(read, &key.0, home) {
                records.insert(key, held);
            }
        }
    }
    records
}

/// Every home's records of Host `name`, by name and home. Refused while one of them is unreadable:
/// a Host is one machine's, so which home holds it is not known.
fn named(read: &ViewRead, name: &str) -> Result<Records, String> {
    let mut records = Records::new();
    for home in read.homes() {
        if let Some(held) = held(read, name, home)? {
            records.insert((name.to_owned(), home.to_owned()), held);
        }
    }
    Ok(records)
}

/// The observation `status` maps to, with each condition whose value and flags stand kept as
/// `held` has it.
pub fn observed(spec: &HostSpec, status: &HostStatus, held: Option<&HostObservation>) -> Result<HostObservation, String> {
    let mut observation = host_observation::observation(spec, status)?;
    if let Some(held) = held {
        for (condition_type, condition) in &mut observation.conditions {
            if let Some(kept) = held.conditions.get(condition_type).filter(|kept| stands(kept, condition)) {
                condition.clone_from(kept);
            }
        }
    }
    Ok(observation)
}

/// Whether `observed` leaves `held`'s value and flags as they were.
fn stands(held: &Condition, observed: &Condition) -> bool {
    (held.value, held.blocks_readiness, held.blocks_forge_observation)
        == (observed.value, observed.blocks_readiness, observed.blocks_forge_observation)
}

/// The status `observation` of Host `name` reads back as, held at `home` and last heard from at
/// `heard`, judged at `now`.
pub fn status(
    name: &str,
    home: &str,
    spec: &HostSpec,
    observation: &HostObservation,
    heard: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> HostStatus {
    judged(name, home, spec, observation, capabilities(&spec.connection, observation), heard, now)
}

/// [`status`], with the capability map the observation rebuilds already made.
fn judged(
    name: &str,
    home: &str,
    spec: &HostSpec,
    observation: &HostObservation,
    capabilities: BTreeMap<String, Value>,
    heard: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> HostStatus {
    let observed_at = heard.unwrap_or(DateTime::UNIX_EPOCH);
    let conditions: Vec<HostCondition> = observation
        .conditions
        .iter()
        .map(|(condition_type, condition)| HostCondition {
            condition_type: condition_type.to_string(),
            value: condition.value.into(),
            reason: condition.reason.to_string(),
            message: condition.message.to_string(),
            observed_at,
            blocks_readiness: condition.blocks_readiness,
            blocks_forge_observation: condition.blocks_forge_observation,
        })
        .collect();
    // The summary carries only the architecture, which image builds and their placement read.
    let description = observation.architecture.as_ref().map(|arch| HostSummary {
        environment_id: EnvironmentId::host(HostId::new(name)),
        // A daemon names its own Host with its host name, so the display name is the host name
        // every view keys the host by.
        host_name: Some(flotilla_protocol::HostName::new(spec.display_name.clone())),
        node: NodeInfo::new(NodeId::new(home), spec.display_name.clone()),
        system: SystemInfo { arch: Some(arch.to_string()), ..SystemInfo::default() },
        inventory: Default::default(),
        providers: Vec::new(),
        environments: Vec::new(),
    });
    let mut status = HostStatus {
        description,
        capabilities,
        fulfilment_facts: observation
            .facts
            .iter()
            .map(|(kind, facts)| {
                let facts = FulfilmentFacts {
                    harnesses: facts
                        .harnesses
                        .iter()
                        .map(|(harness, version)| {
                            (harness.to_string(), HarnessFacts { version: version.to_string(), models: BTreeMap::new() })
                        })
                        .collect(),
                    toolchains: facts.toolchains.iter().map(|(name, version)| (name.to_string(), version.to_string())).collect(),
                    capabilities: facts
                        .capabilities
                        .iter()
                        .map(|(name, finding)| {
                            let (reason, message) = (finding.reason.to_string(), finding.message.to_string());
                            (name.to_string(), CapabilityFinding { value: finding.value.into(), reason, message })
                        })
                        .collect(),
                    gui_session_logged_in: facts.gui_session_logged_in,
                    crew_pool_missing: facts.crew_pool_missing,
                    image: None,
                    image_present: None,
                    observed_at,
                };
                (kind.to_string(), facts)
            })
            .collect(),
        agent_adapter_baseline: Some(observation.agent_adapter_baseline.iter().map(Text::to_string).collect()),
        heartbeat_at: heard,
        ready: true,
        daemon_generation: observation.daemon_generation.as_deref().map(String::from),
        interface_versions: observation.interface_versions.as_deref().map(String::from),
        below_free_space_floor: observation.below_free_space_floor,
        conditions,
        ..HostStatus::default()
    };
    status.apply_heartbeat_readiness(now);
    status
}

/// The capability map the observation's child tables, and `connection`'s SSH markers, rebuild.
fn capabilities(connection: &HostConnection, observation: &HostObservation) -> BTreeMap<String, Value> {
    let providers: Vec<ProviderAdvertisement> = observation
        .providers
        .iter()
        .map(|(instance, provider)| ProviderAdvertisement {
            instance: instance.to_string(),
            kind: provider.class.and_then(Class::environment_class).map(|class| ProviderKind::new(class, String::new())),
            capabilities: ProviderCapabilities {
                material_modes: provider.material_modes.clone(),
                checkout_strategies: provider.checkout_strategies.clone(),
                workspace_root: provider.workspace_root.as_str().into(),
                storage_host: provider.storage_host.as_deref().map(String::from),
                ..ProviderCapabilities::default()
            },
            readiness: match &provider.readiness {
                Readiness::Ready => ProviderReadiness::Ready,
                Readiness::MissingTool { reason } => ProviderReadiness::MissingTool { reason: reason.to_string() },
                Readiness::MissingCredential { reason } => ProviderReadiness::MissingCredential { reason: reason.to_string() },
                Readiness::Unknown { reason } => ProviderReadiness::Unknown { reason: reason.to_string() },
            },
            drydock: provider.drydock.as_ref().map(|drydock| flotilla_protocol::provider::PublicationId {
                scope: drydock.scope.to_string(),
                name: drydock.name.to_string(),
            }),
            capture: provider.capture.as_ref().map(|purser| flotilla_protocol::provider::ProviderCapture {
                purser: purser.to_string(),
                unmet: provider.capture_unmet.as_ref().map(ToString::to_string),
            }),
        })
        .collect();
    let expiry: BTreeMap<String, CredentialExpiry> = observation
        .credential_expiry
        .iter()
        .map(|(scope, expiry)| {
            let expiry = CredentialExpiry {
                expires_at: expiry.expires_at.and_then(Timestamp::to_datetime),
                refresh_expires_at: expiry.refresh_expires_at.and_then(Timestamp::to_datetime),
            };
            (scope.to_string(), expiry)
        })
        .collect();
    let images = LocalImageInventories(
        observation
            .image_digests
            .iter()
            .map(|(instance, images)| (instance.to_string(), images.images.iter().map(Text::to_string).collect()))
            .collect(),
    );
    let mut capabilities = BTreeMap::from([
        (ENVIRONMENT_PROVIDERS_CAPABILITY.to_owned(), json!(providers)),
        (AGENT_ADAPTERS_CAPABILITY.to_owned(), json!(observation.agent_adapters)),
        (HELD_CREDENTIALS_CAPABILITY.to_owned(), json!(observation.held_credentials)),
        (CREDENTIAL_EXPIRY_CAPABILITY.to_owned(), json!(expiry)),
        (IMAGE_DIGESTS_CAPABILITY.to_owned(), json!(images)),
    ]);
    if let HostConnection::SshHost { owning_daemon, .. } = connection {
        capabilities.extend([
            (SSH_HOST_CAPABILITY.to_owned(), json!(true)),
            (TRANSPORT_CAPABILITY.to_owned(), json!("ssh")),
            (PLACEMENT_CAPABILITY.to_owned(), json!("host_direct_only")),
            (OWNING_DAEMON_CAPABILITY.to_owned(), json!(owning_daemon)),
        ]);
    }
    capabilities
}

/// The Hosts of the decided store at one home.
pub struct EngineHosts {
    service: Arc<Service>,
    home: String,
    /// The host this home's daemon describes: the Hosts homed here are its own and its SSH hosts'.
    own_host: String,
    log: PlainLog,
    reads: StoreReads,
    // One follower for every watcher of these records on this daemon.
    changes: SharedChanges,
    /// What [`EngineHosts::follow`] finds changed, for the planners' wakes.
    host_changes: tokio::sync::broadcast::Sender<RecordChange>,
    _host_changes_held: rigging_alloc::held::Claim,
    /// The writes of the declarations an observer's election reads, counted from the first
    /// election: a store is opened without its views. See [`ObserverHosts::told`].
    declared: OnceLock<Counted>,
    /// How often the daemons' Hosts an election may choose have changed, and those Hosts, followed
    /// from the first election.
    candidates: Mutex<(u64, Option<Candidates>)>,
    /// How many times [`EngineHosts::follow`] found hosts heard from again.
    heard_again: Arc<AtomicU64>,
    /// Held across a write's read and its edit, so the observers at this home write one at a time.
    writing: tokio::sync::Mutex<()>,
    /// This run, which no change outside the log is counted in: a reading resumes only within it,
    /// as when each home was last heard is this run's judgement.
    unlogged: UnloggedJournal,
    clock: Arc<dyn flotilla_resources::Clock>,
}

impl std::fmt::Debug for EngineHosts {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("EngineHosts").field("home", &self.home).field("own_host", &self.own_host).finish_non_exhaustive()
    }
}

impl EngineHosts {
    /// Opens this home's Host writer over `service`, for the daemon describing `own_host`.
    pub fn open(service: Arc<Service>, own_host: String, clock: Arc<dyn flotilla_resources::Clock>) -> Result<Self, String> {
        let log = PlainLog::new(service.store());
        let home = log.home().to_owned();
        let (host_changes, _host_changes_held) =
            rigging_alloc::held::made("record changes being told", || tokio::sync::broadcast::channel(HOST_CHANGES).0);
        let reads = StoreReads::new(service.store());
        Ok(Self {
            declared: OnceLock::new(),
            candidates: Mutex::default(),
            heard_again: Arc::default(),
            changes: SharedChanges::new(Arc::clone(&service), [HOST, OBSERVATION], "hosts"),
            host_changes,
            _host_changes_held,
            reads,
            service,
            home,
            own_host,
            log,
            writing: tokio::sync::Mutex::new(()),
            unlogged: UnloggedJournal::default(),
            clock,
        })
    }

    /// A reading through `homes`' watermarks, in this run.
    fn positioned_at(&self, homes: BTreeMap<String, u64>) -> LogPosition {
        LogPosition { homes, unlogged: Some(self.unlogged.read()) }
    }

    /// Tells [`HostRecords::changes`] of each write of the Host kinds as the views take it, and of
    /// each host of a home heard from again after it had gone silent. It ends with the port.
    pub fn follow(self: &Arc<Self>) -> Result<tokio::task::JoinHandle<()>, String> {
        let mut watch = EngineWatch::start_hearing(Arc::clone(&self.service), [HOST, OBSERVATION]).map_err(|error| error.to_string())?;
        let hosts = Arc::downgrade(self);
        let mut heard = BTreeMap::new();
        self.heard_again(&mut heard);
        Ok(tokio::spawn(reads::attributed(reads::caller("host follower"), async move {
            loop {
                watch.woken().await;
                let Some(hosts) = hosts.upgrade() else { return };
                for followed in watch.take() {
                    let change = super::record_feed::written(followed);
                    // No follower is no reason to keep them: one may subscribe later.
                    drop(hosts.host_changes.send(change));
                }
                let again = hosts.heard_again(&mut heard);
                if !again.is_empty() {
                    hosts.heard_again.fetch_add(1, Ordering::SeqCst);
                }
                for change in again {
                    drop(hosts.host_changes.send(change));
                }
            }
        })))
    }

    /// The hosts of each other home that had gone silent and is now heard from. `heard` holds when
    /// each home was heard as this last looked, and is brought up to now.
    fn heard_again(&self, heard: &mut BTreeMap<String, Option<DateTime<Utc>>>) -> Vec<RecordChange> {
        let Ok(read) = self.reads.viewed() else { return Vec::new() };
        let now = self.now();
        let fresh = |heard: Option<DateTime<Utc>>| HostStatus { heartbeat_at: heard, ..HostStatus::default() }.heartbeat_is_fresh(now);
        let mut again = Vec::new();
        for home in read.homes().filter(|home| *home != self.home) {
            let at = self.heard(home);
            let before = heard.insert(home.to_owned(), at).flatten();
            if fresh(at) && !fresh(before) {
                let named = names_at::<HostRecord>(&read, home).into_iter();
                again.extend(named.map(|name| RecordChange::Changed { name, home: home.to_owned() }));
            }
        }
        again
    }

    fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// When `home` was last heard: now for this home, else its change stream's watermark.
    fn heard(&self, home: &str) -> Option<DateTime<Utc>> {
        if home == self.home {
            return Some(self.now());
        }
        self.reads.heard(home).ok().filter(|heard| *heard != Timestamp::ZERO).and_then(Timestamp::to_datetime)
    }

    /// `held`, at `home`, as the resource; None for an observation whose Host is gone.
    fn object(&self, name: &str, home: &str, held: &Held) -> Option<Record<Host>> {
        let (spec, _, created_at) = held.host.as_ref()?;
        let status = held
            .observation
            .as_ref()
            .map(|(observation, _)| judged(name, home, spec, observation, held.capabilities.clone(), self.heard(home), self.now()));
        Some(Record {
            name: name.to_owned(),
            home: home.to_owned(),
            version: held.version()?,
            created_at: *created_at,
            labels: BTreeMap::new(),
            annotations: BTreeMap::new(),
            spec: spec.clone(),
            status,
        })
    }

    /// This home's Host `name`: the views hold this home's own writes.
    fn own_object(&self, name: &str) -> Result<Record<Host>, String> {
        held(&self.reads.viewed()?, name, &self.home)?
            .and_then(|held| self.object(name, &self.home, &held))
            .ok_or_else(|| format!("{KIND} {name} is not held at {}", self.home))
    }

    /// Refused unless a Host `spec` describes is homed here: this daemon's own, or an SSH host it owns.
    fn homed_here(&self, name: &str, spec: &HostSpec) -> Result<(), String> {
        match &spec.connection {
            HostConnection::Daemon if name == self.own_host => Ok(()),
            HostConnection::Daemon => Err(Ownership::home(KIND).refusal(name, &[name])),
            HostConnection::SshHost { owning_daemon, .. } if *owning_daemon == self.own_host => Ok(()),
            HostConnection::SshHost { owning_daemon, .. } => Err(Ownership::home(KIND).refusal(name, &[owning_daemon])),
        }
    }

    fn change(&self, writer: &str) -> PendingChange {
        PendingChange::new(NewChange::new(writer, Timestamp::from_datetime(&self.now())))
    }

    fn write_spec(&self, name: &str, value: &HostRecord) -> Result<(), String> {
        for _ in 0..WRITE_ATTEMPTS {
            let change = self.change(SPEC_WRITER);
            let written = match self.log.get::<HostRecord>(name, &self.home).map_err(|error| error.to_string())? {
                Some(current) => self.log.edit(name, current.version, value, &change),
                None => self.log.create(name, value, &change),
            };
            match written {
                Ok(_) => return Ok(()),
                Err(PlainError::Conflict { .. } | PlainError::Exists { .. } | PlainError::Missing { .. }) => continue,
                Err(error) => return Err(format!("write {KIND} {name}: {error}")),
            }
        }
        Err(format!("write {KIND} {name}: lost {WRITE_ATTEMPTS} races with concurrent writers"))
    }

    /// Writes this home's observation of `name` from the status `patch` makes of the one held,
    /// only where the observation it maps to differs from the views': an unchanged status writes
    /// nothing. Whether it wrote. Refused as stale when an `expected` version is given and the
    /// Host has moved from it.
    fn write_status(&self, name: &str, expected: Option<u64>, patch: &PatchStatus<'_, HostStatus>) -> Result<bool, WriteError> {
        for _ in 0..WRITE_ATTEMPTS {
            let (observation, version) = {
                let held = held(&self.reads.viewed()?, name, &self.home)?;
                let Some((held, spec)) = held.as_ref().and_then(|held| Some((held, &held.host.as_ref()?.0))) else {
                    return Err(format!("{KIND} {name} is not held at {}", self.home).into());
                };
                if expected.is_some_and(|expected| held.version() != Some(expected)) {
                    return Err(WriteError::Stale);
                }
                let mut status = match &held.observation {
                    Some((observation, _)) => {
                        judged(name, &self.home, spec, observation, held.capabilities.clone(), self.heard(&self.home), self.now())
                    }
                    None => HostStatus::default(),
                };
                patch(&mut status);
                let observation = observed(spec, &status, held.observation.as_ref().map(|(held, _)| &**held))?;
                match &held.observation {
                    Some((current, _)) if **current == observation => return Ok(false),
                    current => (observation, current.as_ref().map(|(_, version)| *version)),
                }
            };
            let change = self.change(OBSERVER);
            let written = match version {
                Some(version) => self.log.edit(name, version, &observation, &change),
                None => self.log.create(name, &observation, &change),
            };
            match written {
                Ok(_) => return Ok(true),
                Err(PlainError::Conflict { .. } | PlainError::Exists { .. } | PlainError::Missing { .. }) => continue,
                Err(error) => return Err(format!("write {KIND} {name} observation: {error}").into()),
            }
        }
        Err(format!("write {KIND} {name} observation: lost {WRITE_ATTEMPTS} races with concurrent writers").into())
    }
}

impl flotilla_store::ServesKinds for EngineHosts {
    fn kind_ports(self: Arc<Self>) -> Vec<flotilla_resources::engine_records::KindPort> {
        vec![flotilla_resources::engine_records::KindPort::of::<Host>(self.clone())]
    }
}

#[async_trait::async_trait]
impl KindRecords<Host> for EngineHosts {
    fn codes(&self) -> Vec<KindCode> {
        vec![HOST, OBSERVATION]
    }

    fn stamps(&self) -> Stamps {
        Stamps::Dropped
    }

    /// From the shared follower of the log.
    fn ticks(&self) -> Ticks {
        Ticks::Followed
    }

    /// None counted: what moves outside the log is when each home was last heard, from this
    /// home's clock and the change streams' watermarks, which tick no change.
    fn unlogged_changes(&self) -> Option<u64> {
        Some(0)
    }

    fn home(&self) -> String {
        self.home.clone()
    }

    async fn get(&self, name: &str) -> Result<Option<Record<Host>>, String> {
        let records = named(&self.reads.viewed()?, name)?;
        Ok(resolve(&records, &self.home, name).and_then(|(home, held)| self.object(name, home, held)))
    }

    async fn list(&self) -> Result<Vec<Record<Host>>, String> {
        let records = records(&self.reads.viewed()?);
        Ok(super::reads::resolved(&records, &self.home)
            .into_iter()
            .filter_map(|(name, home, held)| self.object(name, home, held))
            .collect())
    }

    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, String> {
        self.reads.unreadable(&[HOST])
    }

    async fn sources(&self) -> Result<Vec<Record<Host>>, String> {
        Ok(self.positioned().await?.0)
    }

    async fn positioned(&self) -> Result<(Vec<Record<Host>>, LogPosition), String> {
        let read = self.reads.viewed()?;
        let records = records(&read).iter().filter_map(|((name, home), held)| self.object(name, home, held)).collect();
        Ok((records, self.positioned_at(read.watermarks())))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        Ok(self.positioned_at(self.reads.viewed()?.watermarks()))
    }

    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        if let Err(reason) = self.unlogged.since(position.unlogged.as_ref()) {
            return Ok(Since::Expired(reason));
        }
        let since = self.reads.joined_since(&[HOST, OBSERVATION], position, |_, home, entry| joined(home, [entry.name.clone()])).await?;
        Ok(match since {
            Since::Changed { changes, through } => Since::Changed { changes, through: self.positioned_at(through.homes) },
            expired => expired,
        })
    }

    /// Every home's Host `name`.
    async fn copies(&self, name: &str) -> Result<Vec<Record<Host>>, String> {
        Ok(named(&self.reads.viewed()?, name)?.iter().filter_map(|((name, home), held)| self.object(name, home, held)).collect())
    }

    async fn apply(
        &self,
        name: &str,
        version: Option<u64>,
        _labels: &BTreeMap<String, String>,
        _annotations: &BTreeMap<String, String>,
        spec: &HostSpec,
    ) -> Result<Record<Host>, WriteError> {
        self.homed_here(name, spec)?;
        let _writing = self.writing.lock().await;
        if version.is_some() {
            let held = held(&self.reads.viewed()?, name, &self.home)?.as_ref().and_then(Held::version);
            WriteError::unless_at(version, held)?;
        }
        self.write_spec(name, &HostRecord::new(spec))?;
        Ok(self.own_object(name)?)
    }

    async fn set_status(&self, name: &str, version: u64, status: &HostStatus) -> Result<Record<Host>, WriteError> {
        let _writing = self.writing.lock().await;
        self.write_status(name, Some(version), &|held: &mut HostStatus| held.clone_from(status))?;
        Ok(self.own_object(name)?)
    }

    /// Patched under this port's write lock against the views, so an unchanged status writes
    /// nothing.
    async fn patch_status(&self, name: &str, patch: &PatchStatus<'_, HostStatus>) -> Option<Result<bool, String>> {
        let _writing = self.writing.lock().await;
        Some(self.write_status(name, None, patch).map_err(|error| error.to_string()))
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        let _writing = self.writing.lock().await;
        let Some(held) = held(&self.reads.viewed()?, name, &self.home)? else { return Ok(()) };
        let change = self.change(SPEC_WRITER);
        let deleted = |result: Result<(), PlainError>| match result {
            Ok(()) | Err(PlainError::Missing { .. }) => Ok(()),
            Err(error) => Err(format!("delete {KIND} {name}: {error}")),
        };
        if let Some((_, version)) = held.observation {
            deleted(self.log.delete::<HostObservation>(name, version, &change))?;
        }
        if let Some((_, version, _)) = held.host {
            deleted(self.log.delete::<HostRecord>(name, version, &change))?;
        }
        Ok(())
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        self.changes.subscribe().map_err(|error| error.to_string())
    }
}

/// The planners' reads: one Host by name, from the views.
impl HostRecords for EngineHosts {
    fn get(&self, name: &str) -> Result<Option<HostFacts>, String> {
        let records = named(&self.reads.viewed()?, name)?;
        Ok(resolve(&records, &self.home, name).and_then(|(home, held)| self.object(name, home, held)).map(|host| HostFacts {
            connection: host.spec.connection,
            max_vessels: host.spec.max_vessels,
            units: host.spec.units,
            here: host.home == self.home,
            home: host.home,
            status: host.status,
            name: host.name,
        }))
    }

    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        self.host_changes.subscribe()
    }
}

/// What an election reads of one daemon's own Host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    /// Whether it has an observation: a home is heard from only once it has made one.
    pub(super) observed: bool,
    /// Whether one of its conditions keeps it from observing forges.
    pub(super) withdrawn: bool,
}

/// The daemon's own Host `name`, homed at `home`, as an election reads it: its connection, its
/// observation's presence and what withdraws it are read in place. None for another host.
pub(super) fn candidate(read: &impl EngineRead, name: &str, home: &str) -> Result<Option<Candidate>, ReadError> {
    let Some(host) = read.get::<HostRecord>(name, home)? else { return Ok(None) };
    if host.get(HostRecord::CONNECTION)? != Connection::DAEMON {
        return Ok(None);
    }
    let mut candidate = Candidate { observed: false, withdrawn: false };
    if let Some(observation) = read.get::<HostObservation>(name, home)? {
        candidate.observed = true;
        for condition in observation.values(HostObservation::CONDITIONS)? {
            candidate.withdrawn |=
                condition.get(Condition::BLOCKS_FORGE_OBSERVATION)? && condition.get(Condition::VALUE)? == ConditionValue::False;
        }
    }
    Ok(Some(candidate))
}

/// The daemons' Hosts an election may choose, by home and name. A Host is read when it is written,
/// and no other time.
struct Candidates {
    cursor: ViewCursor,
    /// Every write of a Host or an observation, and how many of them the last pass had in it.
    written: Counted,
    read: u64,
    of: BTreeMap<(String, String), Candidate>,
}

impl Candidates {
    fn start(views: Views) -> Result<Self, String> {
        let mut cursor = ViewCursor::start(views, [HOST, OBSERVATION]).map_err(|error| error.to_string())?;
        let written = cursor.counted();
        let through = written.current();
        let (read, _) = cursor.pass().map_err(|error| error.to_string())?;
        Ok(Self { cursor, written, read: through, of: Self::every(&read)? })
    }

    /// `name` at `home`; none for one this build cannot read, which is passed over.
    fn at(read: &ViewRead, name: &str, home: &str) -> Result<Option<Candidate>, String> {
        if [HOST, OBSERVATION].into_iter().any(|kind| read.unreadable(kind, name, home).is_some()) {
            return Ok(None);
        }
        match candidate(&read.in_place(), name, home) {
            Err(ReadError::Unreadable { .. }) => Ok(None),
            found => found.map_err(|error| error.to_string()),
        }
    }

    fn every(read: &ViewRead) -> Result<BTreeMap<(String, String), Candidate>, String> {
        let mut of = BTreeMap::new();
        for home in read.homes() {
            for name in read.names(HOST, "", home) {
                if let Some(found) = Self::at(read, name, home)? {
                    of.insert((home.to_owned(), name.to_owned()), found);
                }
            }
        }
        Ok(of)
    }

    /// Reads again the Hosts written since the last pass; every one, where a home's records were
    /// loaded afresh. Whether any changed as an election sees it.
    fn pass(&mut self) -> Result<bool, String> {
        // Counted before the records are read, so a write during the pass is read by the next.
        let written = self.written.current();
        if written == self.read {
            return Ok(false);
        }
        self.read = written;
        let (read, followed) = self.cursor.pass().map_err(|error| error.to_string())?;
        if followed.iter().any(|followed| matches!(followed, Followed::Rescan(_))) {
            let of = Self::every(&read)?;
            let changed = of != self.of;
            self.of = of;
            return Ok(changed);
        }
        let mut changed = false;
        for followed in followed {
            let Followed::Changed(written) = followed else { continue };
            let found = Self::at(&read, &written.name, &written.home)?;
            let key = (written.home, written.name);
            let before = match found {
                Some(found) => self.of.insert(key, found),
                None => self.of.remove(&key),
            };
            changed |= before != found;
        }
        Ok(changed)
    }
}

impl EngineHosts {
    /// `answer` of the election's candidates as of now, every write made here before in them, and of
    /// how often they have changed. A pass that fails is made again from the start, which counts as
    /// a change: what it would have found is not known.
    fn candidates<T>(&self, answer: impl FnOnce(u64, &Candidates) -> T) -> Result<T, String> {
        let mut held = self.candidates.lock().unwrap_or_else(PoisonError::into_inner);
        let (changes, candidates) = &mut *held;
        let (changed, current) = match candidates.take() {
            Some(mut candidates) => (candidates.pass()?, candidates),
            None => (true, Candidates::start(self.reads.views().map_err(|error| error.to_string())?)?),
        };
        *changes += u64::from(changed);
        Ok(answer(*changes, candidates.insert(current)))
    }
}

#[async_trait::async_trait]
impl ObserverHosts for EngineHosts {
    fn observers(&self) -> Result<Vec<ObserverHost>, String> {
        self.candidates(|_, candidates| {
            let of = candidates.of.iter().map(|((home, _), candidate)| ObserverHost {
                heard: candidate.observed.then(|| self.heard(home)).flatten(),
                withdrawn: candidate.withdrawn,
                home: home.clone(),
            });
            of.collect()
        })
    }

    fn told(&self) -> Result<u64, String> {
        let declared = match self.declared.get() {
            Some(declared) => declared,
            None => {
                let kinds = [ForgeDefinition::CODE, repositories::CODE].into_iter().chain(projects::READ_FROM);
                let counted = self.reads.views().map_err(|error| error.to_string())?.count(kinds);
                self.declared.get_or_init(|| counted)
            }
        };
        let hosts = self.candidates(|changes, _| changes)?;
        Ok(declared.current().saturating_add(hosts).saturating_add(self.heard_again.load(Ordering::SeqCst)))
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        KindRecords::changes(self).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observed_at(version: u64) -> Held {
        Held::new(None, Some((Arc::new(HostObservation::default()), version)))
    }

    // Behaviour (#3824 layer 4d): a Host several homes hold reads as this home's records, else
    // the lexically first home's, and never as another name's.
    #[test]
    fn a_host_several_homes_hold_reads_as_this_homes_else_the_first() {
        let records: Records = [("b1", "gamma", 1), ("b1", "alpha", 2), ("b1", "beta", 3), ("b10", "delta", 4)]
            .into_iter()
            .map(|(name, home, version)| ((name.to_owned(), home.to_owned()), observed_at(version)))
            .collect();
        let read = |home: &str, name: &str| {
            resolve(&records, home, name).map(|(owner, held)| (owner.to_owned(), held.observation.as_ref().map(|(_, version)| *version)))
        };
        assert_eq!(read("gamma", "b1"), Some(("gamma".to_owned(), Some(1))));
        assert_eq!(read("delta", "b1"), Some(("alpha".to_owned(), Some(2))), "delta holds only b10");
        assert_eq!(read("alpha", "b10"), Some(("delta".to_owned(), Some(4))));
        assert!(read("alpha", "b2").is_none());
    }
}

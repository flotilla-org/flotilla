//! Host and HostObservation on the engine (#3824 layer 4c). Host is the configured spec;
//! HostObservation is what the host's daemon, or an SSH host's owning daemon, last observed
//! there, written only when it changes. Both are homed at that daemon. Readiness, the age of an
//! observation and free vessel slots are judgements, so neither record stores them.

use std::collections::{BTreeMap, BTreeSet};

use super::SAME_RECORD;
use flotilla_protocol::provider::{CheckoutStrategy, EnvironmentClass, MaterialMode, ProviderAdvertisement, ProviderReadiness};
use flotilla_resources::{
    ConditionValue, FulfilmentFacts, HostCondition, HostConnection, HostSpec, ImageBuildCapacity, ImageBuildReservation,
};
use flotilla_schema::{Described, Kind, KindCode, KindRegistry, RegistryError, Stored, Text, Timestamp};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub enum Connection {
    #[store(code = "dm")]
    Daemon,
    #[store(code = "ss")]
    /// The destination is not carried: its owning daemon reads it from its own profile.
    SshHost { owning_daemon: Text },
}

#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub struct Reservation {
    pub cpu: u32,
    pub disk_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub enum ImageBuilds {
    #[store(code = "no")]
    None,
    #[store(code = "bu")]
    Builder {
        architecture: Text,
        slots: u32,
        #[store(flatten)]
        reservation: Reservation,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "Host", code = "ho")]
pub struct HostRecord {
    pub display_name: Text,
    pub connection: Connection,
    /// None builds on the placement host, as before ImageBuild.
    pub image_builds: Option<ImageBuilds>,
    pub max_vessels: Option<u32>,
    pub single_tenant: bool,
    /// Units its leases may hold together, by capability.
    #[store(child)]
    pub units: BTreeMap<Text, u32>,
}

impl HostRecord {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled { title: "Hosts", holds: "The machines that can run work, how each is reached and how much it may run." },
        Described::Link { table: "host", fields: &[("connection_owning_daemon", "resource.name")] },
        Described::Role { column: "display_name", role: "caption" },
        Described::Role { column: "resource.name", role: "identity" },
        Described::Role { column: "connection_owning_daemon", role: "identity" },
        Described::Heading { column: "display_name", title: "Host" },
        Described::Heading { column: "image_builds", title: "Builds images" },
        Described::Heading { column: "image_builds_slots", title: "Image builds at once" },
        Described::Heading { column: "image_builds_architecture", title: "Architecture" },
    ];
}

impl HostRecord {
    /// `expected_concurrent_rust_crews` is not carried: nothing reads it.
    pub fn new(spec: &HostSpec) -> Self {
        Self {
            display_name: spec.display_name.as_str().into(),
            connection: match &spec.connection {
                HostConnection::Daemon => Connection::Daemon,
                HostConnection::SshHost { owning_daemon, .. } => Connection::SshHost { owning_daemon: owning_daemon.as_str().into() },
            },
            image_builds: spec.image_build_capacity.as_ref().map(|capacity| match capacity {
                ImageBuildCapacity::None => ImageBuilds::None,
                ImageBuildCapacity::Builder { architecture, slots, reservation } => ImageBuilds::Builder {
                    architecture: architecture.as_str().into(),
                    slots: *slots,
                    reservation: Reservation { cpu: reservation.cpu, disk_bytes: reservation.disk_bytes },
                },
            }),
            max_vessels: spec.max_vessels,
            single_tenant: spec.single_tenant,
            units: spec.units.iter().map(|(unit, allowed)| (unit.into(), *allowed)).collect(),
        }
    }

    pub fn spec(&self) -> HostSpec {
        HostSpec {
            display_name: self.display_name.to_string(),
            connection: match &self.connection {
                Connection::Daemon => HostConnection::Daemon,
                Connection::SshHost { owning_daemon } => {
                    HostConnection::SshHost { owning_daemon: owning_daemon.to_string(), destination: String::new() }
                }
            },
            image_build_capacity: self.image_builds.as_ref().map(|builds| match builds {
                ImageBuilds::None => ImageBuildCapacity::None,
                ImageBuilds::Builder { architecture, slots, reservation } => ImageBuildCapacity::Builder {
                    architecture: architecture.to_string(),
                    slots: *slots,
                    reservation: ImageBuildReservation { cpu: reservation.cpu, disk_bytes: reservation.disk_bytes },
                },
            }),
            max_vessels: self.max_vessels,
            units: self.units.iter().map(|(unit, allowed)| (unit.to_string(), *allowed)).collect(),
            single_tenant: self.single_tenant,
            ..HostSpec::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Stored)]
pub enum Value {
    #[store(code = "t")]
    True,
    #[store(code = "f")]
    False,
    #[store(code = "u")]
    Unknown,
}

impl From<ConditionValue> for Value {
    fn from(value: ConditionValue) -> Self {
        match value {
            ConditionValue::True => Value::True,
            ConditionValue::False => Value::False,
            ConditionValue::Unknown => Value::Unknown,
        }
    }
}

impl From<Value> for ConditionValue {
    fn from(value: Value) -> Self {
        match value {
            Value::True => ConditionValue::True,
            Value::False => ConditionValue::False,
            Value::Unknown => ConditionValue::Unknown,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub struct Condition {
    pub value: Value,
    pub reason: Text,
    pub message: Text,
    pub blocks_readiness: bool,
    pub blocks_forge_observation: bool,
}

impl Condition {
    pub fn new(condition: &HostCondition) -> Self {
        Self {
            value: condition.value.into(),
            reason: condition.reason.as_str().into(),
            message: condition.message.as_str().into(),
            blocks_readiness: condition.blocks_readiness,
            blocks_forge_observation: condition.blocks_forge_observation,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Stored, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    #[store(code = "hd")]
    HostDirect,
    #[store(code = "ct")]
    Container,
    #[store(code = "mv")]
    MicroVm,
    #[store(code = "cs")]
    CloudSandbox,
    #[store(code = "dy")]
    Dummy,
}

impl Class {
    /// By the class's serialized name, so no code branches on a descriptive class (ADR 0058).
    pub fn new(class: EnvironmentClass) -> Result<Self, String> {
        serde_json::to_value(class)
            .and_then(serde_json::from_value)
            .map_err(|error| format!("class {class:?} has no stored class: {error}"))
    }

    /// None for a stored class no environment class names any more.
    pub fn environment_class(self) -> Option<EnvironmentClass> {
        serde_json::to_value(self).and_then(serde_json::from_value).ok()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub enum Readiness {
    #[store(code = "rd")]
    Ready,
    #[store(code = "mt")]
    MissingTool { reason: Text },
    #[store(code = "mc")]
    MissingCredential { reason: Text },
    #[store(code = "un")]
    Unknown { reason: Text },
}

impl From<&ProviderReadiness> for Readiness {
    fn from(readiness: &ProviderReadiness) -> Self {
        match readiness {
            ProviderReadiness::Ready => Readiness::Ready,
            ProviderReadiness::MissingTool { reason } => Readiness::MissingTool { reason: reason.as_str().into() },
            ProviderReadiness::MissingCredential { reason } => Readiness::MissingCredential { reason: reason.as_str().into() },
            ProviderReadiness::Unknown { reason } => Readiness::Unknown { reason: reason.as_str().into() },
        }
    }
}

/// The advertisement fields that matching and realisation read.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub struct Provider {
    pub class: Option<Class>,
    pub readiness: Readiness,
    pub workspace_root: Text,
    #[store(cbor)]
    pub material_modes: Vec<MaterialMode>,
    #[store(cbor)]
    pub checkout_strategies: Vec<CheckoutStrategy>,
    /// The drydockd serving a drydock provider.
    #[store(flatten)]
    pub drydock: Option<Drydock>,
    /// The flotilla host name of the machine the provider's host paths are on; none unless it mounts them.
    pub storage_host: Option<Text>,
    /// The Tender scope of the proxy a captured instance's vessels use; none for an open instance.
    pub capture: Option<Text>,
    /// Why a captured instance's vessels cannot be captured here; none when they can.
    pub capture_unmet: Option<Text>,
}

impl Provider {
    /// Refused for a class with no stored class, or a workspace root that is not UTF-8.
    pub fn new(advertisement: &ProviderAdvertisement) -> Result<Self, String> {
        let root = &advertisement.capabilities.workspace_root;
        Ok(Self {
            class: advertisement.kind.as_ref().map(|kind| Class::new(kind.class)).transpose()?,
            readiness: (&advertisement.readiness).into(),
            workspace_root: root.to_str().ok_or_else(|| format!("workspace root {} is not UTF-8", root.display()))?.into(),
            material_modes: advertisement.capabilities.material_modes.clone(),
            checkout_strategies: advertisement.capabilities.checkout_strategies.clone(),
            drydock: advertisement
                .drydock
                .as_ref()
                .map(|drydock| Drydock { scope: drydock.scope.as_str().into(), name: drydock.name.as_str().into() }),
            storage_host: advertisement.capabilities.storage_host.as_deref().map(Text::from),
            capture: advertisement.capture.as_ref().map(|capture| capture.purser.as_str().into()),
            capture_unmet: advertisement.capture.as_ref().and_then(|capture| capture.unmet.as_deref()).map(Text::from),
        })
    }
}

/// A drydockd, by the scope and name of the publication it serves its API under.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub struct Drydock {
    pub scope: Text,
    pub name: Text,
}

#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub struct Expiry {
    pub expires_at: Option<Timestamp>,
    pub refresh_expires_at: Option<Timestamp>,
}

/// One provider instance's image cache.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub struct ProviderImages {
    #[store(child)]
    pub images: BTreeSet<Text>,
}

/// What the probe found of one capability in one kind's crew environment.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub struct Finding {
    pub value: Value,
    pub reason: Text,
    pub message: Text,
}

/// What the probe found for one FulfilmentKind here. Its age is a judgement.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub struct Facts {
    /// The kind's crew terminal pool is missing here, so its crews cannot start; none when the
    /// probe did not say. Records from before it was optional hold 0 or 1 and read as known.
    pub crew_pool_missing: Option<bool>,
    pub gui_session_logged_in: bool,
    /// Version by harness.
    #[store(child)]
    pub harnesses: BTreeMap<Text, Text>,
    /// Version by toolchain.
    #[store(child)]
    pub toolchains: BTreeMap<Text, Text>,
    /// What was found of each capability looked for, by its name.
    #[store(child)]
    pub capabilities: BTreeMap<Text, Finding>,
}

impl Facts {
    pub fn new(facts: &FulfilmentFacts) -> Self {
        Self {
            crew_pool_missing: facts.crew_pool_missing,
            gui_session_logged_in: facts.gui_session_logged_in,
            harnesses: facts.harnesses.iter().map(|(harness, facts)| (harness.into(), facts.version.as_str().into())).collect(),
            toolchains: facts.toolchains.iter().map(|(name, version)| (name.into(), version.into())).collect(),
            capabilities: facts
                .capabilities
                .iter()
                .map(|(name, finding)| {
                    let (reason, message) = (finding.reason.as_str().into(), finding.message.as_str().into());
                    (name.into(), Finding { value: finding.value.into(), reason, message })
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Stored)]
#[store(kind = "HostObservation", code = "ob")]
pub struct HostObservation {
    pub daemon_generation: Option<Text>,
    /// The version ranges the daemon speaks, as `--version` prints them; `flotilla fleet spread`
    /// groups by it.
    pub interface_versions: Option<Text>,
    /// The image architecture (`amd64`, `arm64`); none for an SSH host.
    pub architecture: Option<Text>,
    /// Free disk is below admission's floor; none when either figure is unknown, which placement
    /// and clones treat as unusable. Records from before it was optional (#4142) hold 0 or 1
    /// and read as known.
    /// Moves to an external observation (metrics) after the transition (owner, #3108).
    pub below_free_space_floor: Option<bool>,
    /// Only conditions that can block readiness or forge observation; diagnostics are metrics.
    #[store(child)]
    pub conditions: BTreeMap<Text, Condition>,
    #[store(child)]
    pub providers: BTreeMap<Text, Provider>,
    #[store(child)]
    pub agent_adapters: BTreeSet<Text>,
    /// The adapters of the last daemon generation that did not regress.
    #[store(child)]
    pub agent_adapter_baseline: BTreeSet<Text>,
    #[store(child)]
    pub held_credentials: BTreeSet<Text>,
    #[store(child)]
    pub credential_expiry: BTreeMap<Text, Expiry>,
    /// By provider instance.
    #[store(child)]
    pub image_digests: BTreeMap<Text, ProviderImages>,
    /// By FulfilmentKind name, as text: no reference crosses to the kind.
    #[store(child)]
    pub facts: BTreeMap<Text, Facts>,
}

impl HostObservation {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled {
            title: "Host status",
            holds: "What was last seen of each host: its health, its tools and the credentials it holds.",
        },
        Described::Link { table: "host", fields: SAME_RECORD },
    ];
}

/// Registers Host (`ho`) and HostObservation (`ob`) into `registry`: plain kinds.
pub fn register(registry: &mut KindRegistry) -> Result<(), RegistryError> {
    registry.register::<HostRecord>()?;
    registry.describe_kind::<HostRecord>(HostRecord::DESCRIBED);
    registry.register::<HostObservation>()?;
    registry.describe_kind::<HostObservation>(HostObservation::DESCRIBED);
    registry.describe(
        HostObservation::CODE,
        "host_observation_held_credentials",
        &[Described::Link { table: "credential_spec", fields: &[("value", "resource.name")] }],
    );
    // Shim `retire-host-observation-tender-instance`: an older store still holds the retired
    // column; opening rebuilds the table without it. Retires when no store holds it.
    registry.retire_columns(KindCode::new("ob"), "host_observation", &["tender_instance"]);
    // Shim `retire-host-observation-protocol-fingerprint`: an older store still holds the retired
    // column; opening rebuilds the table without it. Retires when no store holds it.
    registry.retire_columns(KindCode::new("ob"), "host_observation", &["protocol_fingerprint"]);
    // Shim `retire-host-observation-codex-central-login`: an older store still holds the retired
    // column; opening rebuilds the table without it. Retires when no store holds it.
    registry.retire_columns(KindCode::new("ob"), "host_observation", &["codex_central_login"]);
    Ok(())
}

/// Host and HostObservation alone, for their DDL snapshot and the import rehearsal.
pub fn registry() -> Result<KindRegistry, RegistryError> {
    let mut registry = KindRegistry::new();
    register(&mut registry)?;
    Ok(registry)
}

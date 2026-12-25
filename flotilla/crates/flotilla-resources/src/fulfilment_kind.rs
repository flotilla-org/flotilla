use std::{collections::BTreeSet, fmt, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::{resource::define_resource, NoStatusPatch, Platform, ReplicationClass};

// Kinds are authored at their home and replicated read-only; admission's
// placement snapshots are kinds too.
define_resource!(
    FulfilmentKind,
    "fulfilmentkinds",
    FulfilmentKindSpec,
    (),
    NoStatusPatch,
    replication = ReplicationClass::HomeBoundRuntime,
    queryable = &["metadata.name", "spec.host_ref"]
);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FulfilmentGrant(pub String);

impl FulfilmentGrant {
    pub fn platform(value: String) -> Self {
        Self(format!("platform:{value}"))
    }
    pub fn network(value: String) -> Self {
        Self(format!("network:{value}"))
    }
    pub fn toolchain(value: String) -> Self {
        Self(format!("toolchain:{value}"))
    }
    pub fn gui_session() -> Self {
        Self("display:gui-session".into())
    }
    pub fn gpu() -> Self {
        Self("hardware:gpu".into())
    }
    /// A card that can draw through Vulkan, seen from inside a crew's container. It includes
    /// [`Self::gpu`], and a vessel is given the card only when its work asks for it.
    pub fn gpu_vulkan() -> Self {
        Self("gpu:vulkan".into())
    }
    pub fn host_devices() -> Self {
        Self("hardware:host-devices".into())
    }
    pub fn host_account_reach() -> Self {
        Self("account:host".into())
    }
    pub fn container_runtime() -> Self {
        Self("runtime:container".into())
    }
}

impl Serialize for FulfilmentGrant {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for FulfilmentGrant {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let capability = String::deserialize(deserializer)?;
        crate::validate_capability(&capability).map_err(serde::de::Error::custom)?;
        Ok(Self(capability))
    }
}

/// Namespaced capabilities plus typed forms for host-sensitive placement needs.
/// An open vocabulary of capabilities required by work. The string form is
/// also used by issue labels and `convoy start --need`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum CapabilityNeed {
    Platform(String),
    GuiSession,
    /// Any graphics card, one that only computes included.
    Gpu,
    /// A graphics card that can draw through Vulkan, and the image layer that draws with it.
    GpuVulkan,
    HostDevices,
    Network(String),
    HostAccountReach,
    ContainerRuntime,
    Toolchain(String),
    Harness {
        adapter: String,
        minimum_version: String,
    },
    Capability(String),
}

impl FromStr for CapabilityNeed {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let parameter = |prefix: &str| value.strip_prefix(prefix).filter(|part| !part.trim().is_empty()).map(str::to_owned);
        match value {
            "gui_session" | "display:gui-session" => Ok(Self::GuiSession),
            "gpu" | "hardware:gpu" => Ok(Self::Gpu),
            "gpu:vulkan" => Ok(Self::GpuVulkan),
            "host_devices" | "hardware:host-devices" => Ok(Self::HostDevices),
            "host_account_reach" | "account:host" => Ok(Self::HostAccountReach),
            "container_runtime" | "runtime:container" => Ok(Self::ContainerRuntime),
            _ if parameter("platform:").is_some() => {
                let platform = parameter("platform:").expect("checked above");
                if platform != Platform::MATRIX_PLACEHOLDER && platform.parse::<Platform>().is_err() {
                    return Err(format!("unknown platform capability `{platform}`"));
                }
                Ok(Self::Platform(platform))
            }
            _ if parameter("network:").is_some() => Ok(Self::Network(parameter("network:").expect("checked above"))),
            _ if parameter("toolchain:").is_some() => Ok(Self::Toolchain(parameter("toolchain:").expect("checked above"))),
            _ if value.starts_with("harness:") && value.contains(">=") => {
                let (adapter, version) = value["harness:".len()..]
                    .split_once(">=")
                    .ok_or_else(|| format!("invalid capability need `{value}`; expected harness:<adapter>>=<version>"))?;
                if adapter.is_empty() || version.is_empty() {
                    return Err(format!("invalid capability need `{value}`; expected harness:<adapter>>=<version>"));
                }
                Ok(Self::Harness { adapter: adapter.to_string(), minimum_version: version.to_string() })
            }
            _ => {
                crate::validate_capability(value)?;
                Ok(Self::Capability(value.to_string()))
            }
        }
    }
}

impl CapabilityNeed {
    /// Parse a dispatch need. Matrix placeholders belong only in authored roles.
    pub fn parse_ad_hoc(value: &str) -> Result<Self, String> {
        let need = value.parse::<Self>()?;
        if matches!(&need, Self::Platform(platform) if platform == crate::Platform::MATRIX_PLACEHOLDER) {
            return Err("platform:$matrix is only valid on workflow roles or Project role needs".to_string());
        }
        Ok(need)
    }
}

impl fmt::Display for CapabilityNeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Capability(value) => f.write_str(value),
            Self::Platform(value) => write!(f, "platform:{value}"),
            Self::GuiSession => f.write_str("gui_session"),
            Self::Gpu => f.write_str("gpu"),
            Self::GpuVulkan => f.write_str("gpu:vulkan"),
            Self::HostDevices => f.write_str("host_devices"),
            Self::Network(value) => write!(f, "network:{value}"),
            Self::HostAccountReach => f.write_str("host_account_reach"),
            Self::ContainerRuntime => f.write_str("container_runtime"),
            Self::Toolchain(value) => write!(f, "toolchain:{value}"),
            Self::Harness { adapter, minimum_version } => write!(f, "harness:{adapter}>={minimum_version}"),
        }
    }
}

impl Serialize for CapabilityNeed {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.capability_string())
    }
}

impl<'de> Deserialize<'de> for CapabilityNeed {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?.parse().map_err(serde::de::Error::custom)
    }
}

impl CapabilityNeed {
    /// The role need that admission expands over the Project's platform matrix.
    pub fn matrix_placeholder() -> Self {
        Self::Platform(Platform::MATRIX_PLACEHOLDER.to_string())
    }

    pub fn capability_string(&self) -> String {
        match self {
            Self::GuiSession => "display:gui-session".into(),
            Self::Gpu => "hardware:gpu".into(),
            Self::HostDevices => "hardware:host-devices".into(),
            Self::HostAccountReach => "account:host".into(),
            Self::ContainerRuntime => "runtime:container".into(),
            _ => self.to_string(),
        }
    }

    /// Needs that can be verified by read-only commands in a provisioned guest.
    pub fn requires_guest_probe(&self) -> bool {
        matches!(self, Self::Toolchain(_) | Self::Harness { .. })
            || matches!(self, Self::Capability(value) if value.starts_with("harness:"))
    }

    /// Needs an image layer provides, as distinct from host privileges and hardware. A need for
    /// a card to draw with is both: see [`Self::met_by_image`].
    pub fn is_image_need(&self) -> bool {
        match self {
            Self::GuiSession | Self::GpuVulkan | Self::Toolchain(_) | Self::Harness { .. } => true,
            Self::Capability(value) => !value.starts_with("hardware:") && !value.starts_with("gpu:"),
            _ => false,
        }
    }

    /// Whether an image that provides this need meets it whole. The Vulkan layer draws nothing
    /// without a card, so its need is the host's to grant as well.
    pub fn met_by_image(&self) -> bool {
        self.is_image_need() && !matches!(self, Self::GpuVulkan)
    }

    pub fn covered_by(&self, grants: &BTreeSet<FulfilmentGrant>, facts: Option<&crate::FulfilmentFacts>) -> bool {
        match self {
            Self::Capability(value) if value.starts_with("harness:") => facts.is_some_and(|facts| {
                facts
                    .harnesses
                    .iter()
                    .any(|(adapter, harness)| crate::capability_satisfies(&format!("harness:{adapter}@{}", harness.version), value))
            }),
            Self::Capability(value) => grants.iter().any(|grant| crate::capability_satisfies(&grant.0, value)),
            Self::Platform(value) => grants.contains(&FulfilmentGrant::platform(value.clone())),
            Self::GuiSession => grants.contains(&FulfilmentGrant::gui_session()) && facts.is_some_and(|facts| facts.gui_session_logged_in),
            Self::Gpu => effective_grants(grants).contains(&FulfilmentGrant::gpu()),
            Self::GpuVulkan => grants.contains(&FulfilmentGrant::gpu_vulkan()),
            Self::HostDevices => grants.contains(&FulfilmentGrant::host_devices()),
            Self::Network(value) => effective_grants(grants).contains(&FulfilmentGrant::network(value.clone())),
            Self::HostAccountReach => grants.contains(&FulfilmentGrant::host_account_reach()),
            Self::ContainerRuntime => grants.contains(&FulfilmentGrant::container_runtime()),
            Self::Toolchain(value) => facts.is_some_and(|facts| {
                facts.toolchains.iter().any(|(name, version)| {
                    crate::capability_satisfies(&format!("toolchain:{name}@{version}"), &format!("toolchain:{value}"))
                })
            }),
            Self::Harness { adapter, minimum_version } => facts
                .and_then(|facts| facts.harnesses.get(adapter))
                .is_some_and(|harness| version_at_least(&harness.version, minimum_version)),
        }
    }

    pub fn conflicts_with(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Platform(left), Self::Platform(right)) if left != right)
    }
}

/// Normalise implied grants before comparing privilege sets. Host network
/// reach includes scoped network reach, and a card that can draw is a card.
pub fn effective_grants(grants: &BTreeSet<FulfilmentGrant>) -> BTreeSet<FulfilmentGrant> {
    let mut expanded = grants.clone();
    if grants.contains(&FulfilmentGrant::network("host".to_string())) {
        expanded.insert(FulfilmentGrant::network("scoped".to_string()));
    }
    if grants.contains(&FulfilmentGrant::gpu_vulkan()) {
        expanded.insert(FulfilmentGrant::gpu());
    }
    expanded
}

/// The grants least-privilege selection compares. A dedicated, single-tenant
/// host is itself the sandbox boundary (#4002): its host account and host
/// network reach nothing beyond the crew's own machine, so they rank as a
/// contained crew's scoped network. A graphics card reaches only a vessel whose
/// work asks for it, so a kind that offers one gives any other crew no more
/// than a kind without. The kind's grants themselves stay honest.
pub fn least_privilege_grants(grants: &BTreeSet<FulfilmentGrant>, single_tenant: bool) -> BTreeSet<FulfilmentGrant> {
    let mut ranked = effective_grants(grants);
    ranked.remove(&FulfilmentGrant::gpu());
    ranked.remove(&FulfilmentGrant::gpu_vulkan());
    if single_tenant {
        ranked.remove(&FulfilmentGrant::host_account_reach());
        ranked.remove(&FulfilmentGrant::network("host".to_string()));
    }
    ranked
}

/// Compare dotted numeric versions. Unknown suffixes fail closed.
pub fn version_at_least(actual: &str, required: &str) -> bool {
    let parse = |value: &str| value.split('.').map(str::parse::<u64>).collect::<Result<Vec<_>, _>>();
    let (Ok(actual), Ok(required)) = (parse(actual), parse(required)) else { return false };
    let length = actual.len().max(required.len());
    (0..length).map(|index| actual.get(index).copied().unwrap_or(0)).collect::<Vec<_>>()
        >= (0..length).map(|index| required.get(index).copied().unwrap_or(0)).collect::<Vec<_>>()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct FulfilmentKindSpec {
    pub host_ref: String,
    pub pool: String,
    /// Billing class used after the least-privilege cut.
    #[builder(default)]
    pub cost_class: FulfilmentCostClass,
    #[builder(default)]
    #[serde(default)]
    pub grants: BTreeSet<FulfilmentGrant>,
    /// How long a metered crew's vessel may idle between turns, waiting for a delivery, before
    /// it is suspended. Absent: its vessels are never suspended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_suspend_grace_seconds: Option<u64>,
    #[serde(flatten)]
    pub realisation: FulfilmentRealisation,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, flotilla_schema::Stored)]
#[serde(rename_all = "snake_case")]
pub enum FulfilmentCostClass {
    #[default]
    #[store(code = "oi")]
    OwnedIdle,
    #[store(code = "si")]
    SubscriptionIncluded,
    #[store(code = "me")]
    Metered,
}

impl FulfilmentCostClass {
    pub const ALL: [Self; 3] = [Self::OwnedIdle, Self::SubscriptionIncluded, Self::Metered];

    /// The serialized name, which `convoy explain` also displays. A contract
    /// test keeps it equal to serde's `snake_case` name for every variant.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OwnedIdle => "owned_idle",
            Self::SubscriptionIncluded => "subscription_included",
            Self::Metered => "metered",
        }
    }
}

impl fmt::Display for FulfilmentCostClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "realisation", rename_all = "snake_case")]
pub enum FulfilmentRealisation {
    /// A vessel per launch, made by a drydockd's provider instance.
    Drydock {
        drydock: flotilla_protocol::provider::PublicationId,
        /// The instance as the drydockd's `GET /v1/providers` names it.
        provider: String,
        /// `None` is the vessel's composed image; a literal is pinned by digest.
        #[serde(default, deserialize_with = "decode_drydock_image", skip_serializing_if = "Option::is_none")]
        image: Option<crate::PlacementImageSource>,
        /// Passed to the provider as given.
        size: crate::CloudSandboxSize,
    },
    DockerPerVessel {
        /// `None` is the vessel's composed image.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image: Option<crate::PlacementImageSource>,
    },
    HostDirect,
    /// Shim `retired-cloud-sandbox-realisation`: a cloud sandbox kind from before kinds named their
    /// drydockd. It is read, never written or selected. Retires when no stored FulfilmentKind
    /// holds one.
    #[serde(alias = "cloud_sandbox_per_vessel")]
    RetiredCloudSandbox,
}

fn decode_drydock_image<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<crate::PlacementImageSource>, D::Error> {
    let image = Option::<crate::PlacementImageSource>::deserialize(deserializer)?;
    if let Some(crate::PlacementImageSource::Literal(reference)) = &image {
        if !crate::is_digest_pinned_reference(reference) {
            return Err(serde::de::Error::custom(format!("drydock image `{reference}` must be pinned by digest (name@sha256:…)")));
        }
    }
    Ok(image)
}

impl FulfilmentKindSpec {
    /// Bring the observation-derived grants in line with the host's latest
    /// facts: a host-direct kind holds `display:gui-session` exactly while
    /// its probe observes a usable GUI session (#4002). Returns whether the
    /// grants changed.
    pub fn observe_grants(&mut self, facts: &crate::FulfilmentFacts) -> bool {
        if !matches!(self.realisation, FulfilmentRealisation::HostDirect) {
            return false;
        }
        if facts.gui_session_logged_in {
            self.grants.insert(FulfilmentGrant::gui_session())
        } else {
            self.grants.remove(&FulfilmentGrant::gui_session())
        }
    }
}

#[cfg(test)]
mod drydock_tests {
    use super::{FulfilmentKindSpec, FulfilmentRealisation};

    // A drydock kind's literal image is refused when the manifest is read unless it is pinned
    // by digest; a pinned one reads as written.
    #[test]
    fn a_drydock_kind_refuses_a_tag_where_a_digest_is_required() {
        let manifest = |image: &str| {
            serde_json::json!({
                "host_ref": "", "pool": "cleat", "cost_class": "owned_idle", "realisation": "drydock",
                "drydock": {"scope": "drydock:lab", "name": "drydock/api"}, "provider": "feta-docker",
                "image": image, "size": {"cpus": 2, "memory_bytes": 4294967296u64}
            })
        };
        let tagged = serde_json::from_value::<FulfilmentKindSpec>(manifest("ghcr.io/flotilla-org/crew:latest")).unwrap_err();
        assert!(tagged.to_string().contains("must be pinned by digest"), "{tagged}");
        let pinned = format!("ghcr.io/flotilla-org/crew@sha256:{}", "a".repeat(64));
        let spec = serde_json::from_value::<FulfilmentKindSpec>(manifest(&pinned)).expect("a pinned image reads");
        assert!(matches!(spec.realisation, FulfilmentRealisation::Drydock { image: Some(image), .. } if image == pinned.as_str().into()));
    }
}

#[cfg(test)]
mod gpu_tests {
    use std::collections::BTreeSet;

    use super::{least_privilege_grants, CapabilityNeed, FulfilmentGrant};

    // A card that can draw meets a need for any card, and a card that may only compute never meets
    // a need to draw.
    #[test]
    fn a_card_that_draws_meets_both_needs_and_one_that_computes_meets_one() {
        let met = |grant: FulfilmentGrant| {
            let grants = BTreeSet::from([grant]);
            [CapabilityNeed::Gpu, CapabilityNeed::GpuVulkan].map(|need| need.covered_by(&grants, None))
        };
        assert_eq!(met(FulfilmentGrant::gpu_vulkan()), [true, true]);
        assert_eq!(met(FulfilmentGrant::gpu()), [true, false]);
        assert_eq!(met(FulfilmentGrant::platform("linux".into())), [false, false]);
    }

    // The need to draw selects its image layer, yet the image alone never meets it.
    #[test]
    fn an_image_provides_the_drawing_layer_and_never_the_card() {
        let judged = |need: CapabilityNeed| (need.is_image_need(), need.met_by_image());
        assert_eq!(judged(CapabilityNeed::GpuVulkan), (true, false));
        assert_eq!(judged(CapabilityNeed::Gpu), (false, false));
        assert_eq!(judged("display:x11".parse().expect("need")), (true, true));
    }

    // Offering a card costs a host none of its ordinary work: least privilege ranks it as one
    // without.
    #[test]
    fn a_kind_that_offers_a_card_ranks_with_one_that_does_not() {
        let plain = BTreeSet::from([FulfilmentGrant::platform("linux".into()), FulfilmentGrant::network("scoped".into())]);
        for card in [FulfilmentGrant::gpu(), FulfilmentGrant::gpu_vulkan()] {
            let offers = plain.iter().cloned().chain([card]).collect();
            assert_eq!(least_privilege_grants(&offers, false), least_privilege_grants(&plain, false));
        }
    }
}

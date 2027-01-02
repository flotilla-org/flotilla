//! The access layer's per-access status (#3964, #3956 Q4–Q8).
//!
//! An [`AccessDelivery`] is one access relation (#2914) delivered at one place: the
//! home the access layer delivered there, which launch reads, and, per need, the
//! mechanism the planner chose and the content digest that landed. `convoy explain`
//! shows the mechanism per need from it. A delivery that fails records its retry
//! state here, never on the Environment's status.
//!
//! The access is an opaque key: the crew's Role Address (`project/convoy/vessel/role`)
//! until the #3108 cut-over. Delivery reads only its convoy segment, [`convoy_of_access`].
//! It is not an ADR 0066 address, whose grammar puts a role under its convoy and has no
//! vessel segment there.

use std::collections::BTreeMap;

use flotilla_address::RoleAddress;
use flotilla_schema::{Described, KindRegistry, RegistryError, Stored, Text, Timestamp};
use serde::{Deserialize, Serialize};

use crate::{resource::define_resource, status_patch::NoStatusPatch, ReplicationClass};

/// The mechanism a need was delivered through, in the vessel delivery vocabulary
/// (#3956 Q8). Provider volumes will be added as a further variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
#[serde(rename_all = "kebab-case")]
pub enum DeliveryMechanism {
    /// The guest reaches a host path read-only, as it changes.
    #[store(code = "hrl")]
    HostPathReadOnlyLive,
    /// The guest reaches a read-only copy of a host path taken once.
    #[store(code = "hrs")]
    HostPathReadOnlySnapshot,
    /// The guest reaches a host path read-write, as it changes.
    #[store(code = "hwl")]
    HostPathReadWriteLive,
    /// The guest reaches a read-write copy of a host path taken once.
    #[store(code = "hws")]
    HostPathReadWriteSnapshot,
    /// The vessel agent fetched the content by URL.
    #[store(code = "fu")]
    AgentFetchUrl,
    /// The vessel agent fetched the content by its digest into its verified store
    /// (#3909, drydock#86).
    #[store(code = "fd")]
    AgentFetchDigest,
    /// The controller pushed the content through the vessel agent.
    #[store(code = "pu")]
    AgentPush,
}

impl DeliveryMechanism {
    /// The vessel delivery vocabulary's own spelling, as `convoy explain` shows it.
    pub fn label(self) -> &'static str {
        match self {
            Self::HostPathReadOnlyLive => "host-path(ro, live)",
            Self::HostPathReadOnlySnapshot => "host-path(ro, snapshot)",
            Self::HostPathReadWriteLive => "host-path(rw, live)",
            Self::HostPathReadWriteSnapshot => "host-path(rw, snapshot)",
            Self::AgentFetchUrl => "agent-fetch(url)",
            Self::AgentFetchDigest => "agent-fetch(digest)",
            Self::AgentPush => "agent-push",
        }
    }
}

/// One need as it landed at the place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub struct DeliveredNeed {
    pub mechanism: DeliveryMechanism,
    /// The content digest that landed; never the content.
    pub digest: Text,
    pub at: Timestamp,
}

/// The access layer's last failed attempt at the place, and when the next is due.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub struct DeliveryRetry {
    /// The need whose step failed; the needs before it in the plan landed.
    pub need: Text,
    pub attempts: u32,
    /// A bounded diagnostic that never carries delivered material.
    pub error: Text,
    pub next_at: Timestamp,
}

/// One access delivered at one place. One record per (access, place): a replaced
/// vessel's new place gets its own, and the old one is removed with its place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
#[store(kind = "AccessDelivery", code = "ad", index(name = "by_access", eq(access)), index(name = "by_place", eq(place)))]
pub struct AccessDeliverySpec {
    /// The access relation's identity, opaque to delivery. Interned in its own domain (`ra`).
    #[store(intern = "ra")]
    pub access: Text,
    /// Where the access is delivered: the Environment its harness launches in.
    #[store(intern = "pc")]
    pub place: Text,
    /// The harness adapter the access's home is for (`claude-code`, `codex`).
    #[store(intern = "it")]
    pub harness: Text,
    /// The home the access layer delivered at the place. Launch uses exactly this.
    pub home: Text,
    /// Each need delivered, by its name within the access (`home`, `skills`, `account`).
    #[store(child)]
    pub needs: BTreeMap<Text, DeliveredNeed>,
    #[store(flatten)]
    pub retry: Option<DeliveryRetry>,
}

impl AccessDeliverySpec {
    /// What its table is to a person choosing one.
    pub const DESCRIBED: &'static [Described] = &[
        Described::Titled {
            title: "Access delivered",
            holds: "The credentials and files each crew member's environment was given, and how each arrived.",
        },
        Described::Link { table: "environment", fields: &[("place", "resource.name")] },
    ];
}

define_resource!(
    AccessDelivery,
    "accessdeliveries",
    AccessDeliverySpec,
    (),
    NoStatusPatch,
    replication = ReplicationClass::HomeBoundRuntime,
    queryable = &["metadata.name", "spec.access", "spec.place"]
);

/// The access key of a crew's role: its role address, `project/convoy/vessel/role`.
pub fn access_key(project: &str, convoy: &str, vessel: &str, role: &str) -> String {
    crate::crew_role_address(project, convoy, vessel, role)
}

/// The crew member an access key names, its convoy and vessel too; `None` for an opaque key.
fn crew_of_access(access: &str) -> Option<(RoleAddress, String, String)> {
    let mut named: RoleAddress = access.parse().ok()?;
    let (convoy, vessel) = (named.convoy.take()?, named.vessel.take()?);
    Some((named, convoy, vessel))
}

/// The convoy an access key names, if it is one [`access_key`] composes.
pub fn convoy_of_access(access: &str) -> Option<String> {
    crew_of_access(access).map(|(_, convoy, _)| convoy)
}

/// `access` with its convoy segment naming `convoy` instead, composed by [`access_key`]; `None`
/// when `access` is not a key [`access_key`] composes.
pub fn with_convoy(access: &str, convoy: &str) -> Option<String> {
    crew_of_access(access).map(|(named, _, vessel)| access_key(&named.project, convoy, &vessel, &named.role))
}

/// The record name of `access` delivered at `place`: one record per pair. The access is opaque and
/// may hold any character, so the name is a digest of the pair.
pub fn record_name(access: &str, place: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::new().chain_update(access.as_bytes()).chain_update([0]).chain_update(place.as_bytes()).finalize();
    format!("access-{}", &format!("{digest:x}")[..16])
}

/// The generated-table kinds of the access layer's status.
pub fn registry() -> Result<KindRegistry, RegistryError> {
    let mut registry = KindRegistry::new();
    registry.register::<AccessDeliverySpec>()?;
    Ok(registry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_convoy_is_the_second_segment_of_a_four_segment_key() {
        assert_eq!(convoy_of_access(&access_key("flotilla", "demo-4", "implement", "coder")).as_deref(), Some("demo-4"));
        // A standing launch's name holds its address; its key reads back whole.
        let standing = "project:flotilla/convoy:quartermaster#3";
        assert_eq!(convoy_of_access(&access_key("flotilla", standing, "work", "governor")).as_deref(), Some(standing));
        for key in ["", "demo", "a/b/c", "a/b/c/d/e", "a//c/d"] {
            assert_eq!(convoy_of_access(key), None, "{key:?}");
        }
    }

    #[test]
    fn a_key_names_another_convoy_as_access_key_spells_it() {
        let launch = "project:flotilla/convoy:quartermaster#3";
        assert_eq!(
            with_convoy(&access_key("flotilla", "demo", "implement", "coder"), launch),
            Some(access_key("flotilla", launch, "implement", "coder"))
        );
        assert_eq!(with_convoy("a/b/c", "demo#1"), None);
    }
}

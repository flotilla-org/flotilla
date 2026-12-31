//! The observation a Host's status maps to (ADR 0047): the capability keys carried into a
//! HostObservation, and those ignored as read by nothing.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_protocol::provider::ProviderAdvertisement;
use flotilla_resources::{
    image_architecture::canonical_image_architecture, CredentialExpiry, FreeSpace, HostConnection, HostSpec, HostStatus,
    LocalImageInventories, AGENT_ADAPTERS_CAPABILITY, CODEX_CENTRAL_LOGIN_CAPABILITY, CREDENTIAL_EXPIRY_CAPABILITY,
    ENVIRONMENT_PROVIDERS_CAPABILITY, HELD_CREDENTIALS_CAPABILITY, IMAGE_DIGESTS_CAPABILITY, OWNING_DAEMON_CAPABILITY,
    PLACEMENT_CAPABILITY, SSH_HOST_CAPABILITY, TERMINAL_POOLS_CAPABILITY, TRANSPORT_CAPABILITY,
};
use flotilla_schema::{Text, Timestamp};

use crate::stored::host::{Condition, Expiry, Facts, HostObservation, Provider, ProviderImages};

/// The capability keys whose values are not carried: read by nothing, metrics, or carried by the
/// connection.
const IGNORED_CAPABILITIES: [&str; 10] = [
    TERMINAL_POOLS_CAPABILITY,
    "docker",
    "os",
    "io_pressure",
    "store_read_retries",
    "forge_budgets",
    SSH_HOST_CAPABILITY,
    // Shim `agentless-capability-key`: the key older SSH hosts still publish. Retires when no Host
    // status carries it.
    "agentless",
    TRANSPORT_CAPABILITY,
    PLACEMENT_CAPABILITY,
];

/// The capability keys carried into the observation.
const CARRIED_CAPABILITIES: [&str; 7] = [
    ENVIRONMENT_PROVIDERS_CAPABILITY,
    AGENT_ADAPTERS_CAPABILITY,
    HELD_CREDENTIALS_CAPABILITY,
    CREDENTIAL_EXPIRY_CAPABILITY,
    IMAGE_DIGESTS_CAPABILITY,
    CODEX_CENTRAL_LOGIN_CAPABILITY,
    OWNING_DAEMON_CAPABILITY,
];

fn capability<T: serde::de::DeserializeOwned + Default>(status: &HostStatus, key: &str) -> Result<T, String> {
    status
        .capabilities
        .get(key)
        .map(|value| serde_json::from_value(value.clone()).map_err(|error| format!("its `{key}` capability does not decode: {error}")))
        .transpose()
        .map(Option::unwrap_or_default)
}

/// The observation `status` maps to.
pub fn observation(spec: &HostSpec, status: &HostStatus) -> Result<HostObservation, String> {
    for key in status.capabilities.keys() {
        if !IGNORED_CAPABILITIES.contains(&key.as_str()) && !CARRIED_CAPABILITIES.contains(&key.as_str()) {
            return Err(format!("its capability `{key}` is neither carried nor ignored"));
        }
    }
    let owner: Option<String> = capability(status, OWNING_DAEMON_CAPABILITY)?;
    if let (Some(owner), HostConnection::SshHost { owning_daemon, .. }) = (&owner, &spec.connection) {
        if owner != owning_daemon {
            return Err(format!("its `{OWNING_DAEMON_CAPABILITY}` capability names `{owner}`, and its connection `{owning_daemon}`"));
        }
    }
    let mut conditions = BTreeMap::new();
    for condition in &status.conditions {
        // A remote's reachability blocks neither, but the clones that reach it wait on it; a
        // drydockd's says why its instances are not served here, and a fleet's missing homes, this
        // host among them, what cannot be reached here. A host closed to crews has no kinds of its
        // own to say so. One that lacks an agent takes no crews directly.
        let kept = [flotilla_resources::REMOTE_CONDITION_PREFIX, flotilla_resources::DRYDOCKD_CONDITION_PREFIX]
            .iter()
            .any(|prefix| condition.condition_type.starts_with(prefix))
            || [
                flotilla_resources::FLEET_HOMES_CONDITION_TYPE,
                flotilla_resources::CREWS_CLOSED_CONDITION_TYPE,
                flotilla_resources::CAPABILITY_REGRESSION_CONDITION_TYPE,
            ]
            .contains(&condition.condition_type.as_str());
        if !condition.blocks_readiness && !condition.blocks_forge_observation && !kept {
            continue;
        }
        if conditions.insert(Text::from(&condition.condition_type), Condition::new(condition)).is_some() {
            return Err(format!("it holds condition `{}` twice", condition.condition_type));
        }
    }
    let mut providers = BTreeMap::new();
    for advertisement in capability::<Vec<ProviderAdvertisement>>(status, ENVIRONMENT_PROVIDERS_CAPABILITY)? {
        let provider = Provider::new(&advertisement).map_err(|reason| format!("provider `{}`: {reason}", advertisement.instance))?;
        if providers.insert(Text::from(&advertisement.instance), provider).is_some() {
            return Err(format!("it advertises provider instance `{}` twice", advertisement.instance));
        }
    }
    let agent_adapters: BTreeSet<String> = capability(status, AGENT_ADAPTERS_CAPABILITY)?;
    let credential_expiry: BTreeMap<String, CredentialExpiry> = capability(status, CREDENTIAL_EXPIRY_CAPABILITY)?;
    let images: LocalImageInventories = capability(status, IMAGE_DIGESTS_CAPABILITY)?;
    let codex_central_login: Option<bool> = capability(status, CODEX_CENTRAL_LOGIN_CAPABILITY)?;
    let description = status.description.as_ref();
    Ok(HostObservation {
        daemon_generation: status.daemon_generation.as_deref().map(Text::from),
        interface_versions: status.interface_versions.as_deref().map(Text::from),
        architecture: description.and_then(|summary| summary.system.arch.as_deref()).map(|arch| canonical_image_architecture(arch).into()),
        below_free_space_floor: match (status.disk_free_bytes, status.admission_free_space_floor_bytes) {
            // No figures at all: a status read back from the engine and written again carries
            // the judgement it read, which stands.
            (None, None) => status.below_free_space_floor,
            (free_bytes, floor_bytes) => FreeSpace { free_bytes, floor_bytes }.below_floor(),
        },
        codex_central_login,
        conditions,
        providers,
        // Shim `agent-adapter-baseline-fallback`: a status without a baseline compares against its
        // adapters. Retires when every Host status carries a baseline.
        agent_adapter_baseline: status.agent_adapter_baseline.as_ref().unwrap_or(&agent_adapters).iter().map(Text::from).collect(),
        agent_adapters: agent_adapters.into_iter().map(Text::from).collect(),
        held_credentials: capability(status, HELD_CREDENTIALS_CAPABILITY)?,
        credential_expiry: credential_expiry
            .into_iter()
            .map(|(scope, expiry)| {
                let expiry = Expiry {
                    expires_at: expiry.expires_at.as_ref().map(Timestamp::from_datetime),
                    refresh_expires_at: expiry.refresh_expires_at.as_ref().map(Timestamp::from_datetime),
                };
                (scope.into(), expiry)
            })
            .collect(),
        image_digests: images
            .0
            .into_iter()
            .map(|(instance, images)| (instance.into(), ProviderImages { images: images.into_iter().map(Text::from).collect() }))
            .collect(),
        facts: status.fulfilment_facts.iter().map(|(kind, facts)| (kind.into(), Facts::new(facts))).collect(),
    })
}

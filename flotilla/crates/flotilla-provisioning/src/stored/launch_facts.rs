//! EnvironmentLaunchFacts: what one launch of an Environment was given, fixed when it was realised.

use flotilla_engine_store::archive::Companion;
use flotilla_resources::EnvironmentProviderDescriptor;
use flotilla_schema::{Described, Frozen, Stored, Text};

use super::{environment::Environment, SAME_RECORD};

/// The facts fixed for one launch of an Environment: kind code `el`, a plain record named and
/// homed as the launch it describes (`name#n` at the provider's host). The Environment
/// controller writes it in the transaction of that launch's Realise edge and nothing updates
/// it; the next launch is a new Environment record and gets a new one. It archives and
/// expunges with its launch.
///
/// Not here: the container's runtime samples, which are metrics.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "EnvironmentLaunchFacts", code = "el")]
pub struct EnvironmentLaunchFacts {
    /// The image reference the launch ran, as the provider resolved it.
    pub image_ref: Option<Text>,
    /// The local image id (`sha256:…`) the container was created from.
    pub local_image_id: Option<Text>,
    /// The registry digest of that image, when it came from a registry.
    pub registry_digest: Option<Text>,
    /// The limits the provider configured; each absent one is unknown, not unlimited.
    #[store(flatten)]
    pub configured_limits: LaunchLimits,
    /// A cloud provider's descriptor of the backing, stored once by content hash.
    #[store(frozen)]
    pub provider_descriptor: Option<Frozen<EnvironmentProviderDescriptor>>,
}

impl EnvironmentLaunchFacts {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled { title: "Environment details", holds: "The image and the limits each environment was started with." },
        Described::Link { table: "environment", fields: SAME_RECORD },
    ];
}

impl Companion for EnvironmentLaunchFacts {
    type Owner = Environment;
}

/// [`flotilla_protocol::ConfiguredResourceLimits`] as one launch's columns.
#[derive(Clone, Debug, Default, PartialEq, Eq, Stored)]
pub struct LaunchLimits {
    pub cpus: Option<u64>,
    pub cpu_shares: Option<u64>,
    pub build_jobs: Option<u64>,
    pub linker_threads: Option<u64>,
}

//! FulfilmentKind on the engine. The settings a policy carried are code constants in
//! [`flotilla_resources::realisation_settings`], and why a row was written belongs to its change.

use std::collections::BTreeSet;

use flotilla_resources::{
    CloudSandboxSize, FulfilmentCostClass, FulfilmentGrant, FulfilmentKindSpec, FulfilmentRealisation, PlacementImageSource, PublicationId,
};
use flotilla_schema::{Described, KindRegistry, RegistryError, Stored, Text};
use serde::{Deserialize, Serialize};

/// How a kind realises its vessels, with the image it runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KindRealisation {
    Drydock {
        drydock: PublicationId,
        provider: String,
        image: DrydockImage,
        size: CloudSandboxSize,
    },
    /// The vessel's composed image, frozen per vessel at admission.
    DockerComposed,
    DockerLiteral {
        image: String,
    },
    DockerBuilt {
        identity: String,
        image_build_ref: String,
    },
    HostDirect,
    /// Shim `retired-cloud-sandbox-realisation`: rows of the three cloud sandbox realisations kinds
    /// held before they named their drydockd. Read, never written or selected.
    #[serde(alias = "cloud_sandbox_per_vessel", alias = "cloud_sandbox_composed", alias = "cloud_sandbox_built")]
    RetiredCloudSandbox {},
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrydockImage {
    /// The vessel's composed image, frozen per vessel at admission as a digest.
    Composed,
    /// `name@sha256:…`.
    Literal {
        reference: String,
    },
    Built {
        identity: String,
        image_build_ref: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "FulfilmentKind", code = "fk")]
pub struct FulfilmentKindDefinition {
    /// Empty for a kind bound to no host, such as a drydock kind.
    pub host_ref: Text,
    pub pool: Text,
    pub cost_class: FulfilmentCostClass,
    #[store(child)]
    pub grants: BTreeSet<Text>,
    /// One document: admission picks a kind in memory, so no read selects by it.
    #[store(cbor)]
    pub realisation: KindRealisation,
    /// Seconds a metered crew's vessel may idle waiting for a delivery before it is suspended;
    /// absent where its vessels are never suspended. Last, so a row written without it decodes.
    pub idle_suspend_grace_seconds: Option<u64>,
}

impl FulfilmentKindDefinition {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] =
        &[Described::Titled { title: "Places to work", holds: "The ways a vessel can be provided: on which host, how, and at what cost." }];
}

impl FulfilmentKindDefinition {
    pub fn new(spec: &FulfilmentKindSpec) -> Result<Self, String> {
        let realisation = match &spec.realisation {
            FulfilmentRealisation::Drydock { .. } if !spec.host_ref.is_empty() => {
                return Err("a drydock kind names its drydockd, never a host".into())
            }
            FulfilmentRealisation::Drydock { drydock, provider, image, size } => KindRealisation::Drydock {
                drydock: drydock.clone(),
                provider: provider.clone(),
                image: match image {
                    None => DrydockImage::Composed,
                    Some(PlacementImageSource::Literal(reference)) => DrydockImage::Literal { reference: reference.clone() },
                    Some(PlacementImageSource::Built { identity, image_build_ref }) => {
                        DrydockImage::Built { identity: identity.clone(), image_build_ref: image_build_ref.clone() }
                    }
                },
                size: size.clone(),
            },
            FulfilmentRealisation::RetiredCloudSandbox => return Err("a retired cloud sandbox kind is never written".into()),
            FulfilmentRealisation::HostDirect => KindRealisation::HostDirect,
            FulfilmentRealisation::DockerPerVessel { image } => match image {
                None => KindRealisation::DockerComposed,
                Some(PlacementImageSource::Literal(image)) => KindRealisation::DockerLiteral { image: image.clone() },
                Some(PlacementImageSource::Built { identity, image_build_ref }) => {
                    KindRealisation::DockerBuilt { identity: identity.clone(), image_build_ref: image_build_ref.clone() }
                }
            },
        };
        Ok(Self {
            host_ref: spec.host_ref.as_str().into(),
            pool: spec.pool.as_str().into(),
            cost_class: spec.cost_class,
            grants: spec.grants.iter().map(|grant| Text::from(&grant.0)).collect(),
            idle_suspend_grace_seconds: spec.idle_suspend_grace_seconds,
            realisation,
        })
    }

    pub fn spec(&self) -> FulfilmentKindSpec {
        let realisation = match &self.realisation {
            KindRealisation::Drydock { drydock, provider, image, size } => FulfilmentRealisation::Drydock {
                drydock: drydock.clone(),
                provider: provider.clone(),
                image: match image {
                    DrydockImage::Composed => None,
                    DrydockImage::Literal { reference } => Some(PlacementImageSource::Literal(reference.clone())),
                    DrydockImage::Built { identity, image_build_ref } => {
                        Some(PlacementImageSource::Built { identity: identity.clone(), image_build_ref: image_build_ref.clone() })
                    }
                },
                size: size.clone(),
            },
            KindRealisation::RetiredCloudSandbox {} => FulfilmentRealisation::RetiredCloudSandbox,
            KindRealisation::HostDirect => FulfilmentRealisation::HostDirect,
            KindRealisation::DockerComposed => FulfilmentRealisation::DockerPerVessel { image: None },
            KindRealisation::DockerLiteral { image } => {
                FulfilmentRealisation::DockerPerVessel { image: Some(PlacementImageSource::Literal(image.clone())) }
            }
            KindRealisation::DockerBuilt { identity, image_build_ref } => FulfilmentRealisation::DockerPerVessel {
                image: Some(PlacementImageSource::Built { identity: identity.clone(), image_build_ref: image_build_ref.clone() }),
            },
        };
        FulfilmentKindSpec {
            host_ref: self.host_ref.to_string(),
            pool: self.pool.to_string(),
            cost_class: self.cost_class,
            grants: self.grants.iter().map(|grant| FulfilmentGrant(grant.to_string())).collect(),
            idle_suspend_grace_seconds: self.idle_suspend_grace_seconds,
            realisation,
        }
    }
}

pub fn register(registry: &mut KindRegistry) -> Result<(), RegistryError> {
    registry.register::<FulfilmentKindDefinition>()?;
    registry.describe_kind::<FulfilmentKindDefinition>(FulfilmentKindDefinition::DESCRIBED);
    Ok(())
}

pub fn registry() -> Result<KindRegistry, RegistryError> {
    let mut registry = KindRegistry::new();
    register(&mut registry)?;
    Ok(registry)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use flotilla_resources::{CloudSandboxSize, FulfilmentCostClass, FulfilmentRealisation};
    use flotilla_schema::{Decoder, Encoder, Stored};
    use serde::{Deserialize, Serialize};

    use super::{FulfilmentKindDefinition, KindRealisation};

    /// The realisation as the previous generation stored it, under its stored names.
    #[allow(clippy::enum_variant_names)]
    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum PreviousRealisation {
        CloudSandboxPerVessel { sandbox_image: String, size: Option<CloudSandboxSize> },
        CloudSandboxComposed { size: Option<CloudSandboxSize> },
        CloudSandboxBuilt { identity: String, image_build_ref: String, size: Option<CloudSandboxSize> },
    }

    #[derive(Stored)]
    #[store(kind = "FulfilmentKind", code = "fk")]
    struct PreviousDefinition {
        host_ref: String,
        pool: String,
        cost_class: FulfilmentCostClass,
        #[store(child)]
        grants: BTreeSet<String>,
        #[store(cbor)]
        realisation: PreviousRealisation,
        /// A previous generation's record, stored without it, reads with none.
        idle_suspend_grace_seconds: Option<u64>,
    }

    // A cloud sandbox kind's row the previous generation stored decodes as the retired
    // realisation, which reads back as one and is never written again.
    #[test]
    fn a_previous_cloud_sandbox_row_decodes_as_retired() {
        let size = Some(CloudSandboxSize { cpus: 4, memory_bytes: 8 << 30, disk_bytes: Some(10 << 30) });
        for realisation in [
            PreviousRealisation::CloudSandboxPerVessel { sandbox_image: "image@sha256:digest".into(), size: size.clone() },
            PreviousRealisation::CloudSandboxComposed { size: None },
            PreviousRealisation::CloudSandboxBuilt { identity: "identity".into(), image_build_ref: "image-identity-amd64".into(), size },
        ] {
            let previous = PreviousDefinition {
                host_ref: "kiwi".into(),
                pool: "cleat".into(),
                cost_class: FulfilmentCostClass::Metered,
                grants: BTreeSet::from(["platform:linux".to_string()]),
                realisation,
                idle_suspend_grace_seconds: None,
            };
            let decoded: FulfilmentKindDefinition = Decoder::decode(Encoder::encode(&previous).expect("encode")).expect("decode");
            assert_eq!(decoded.realisation, KindRealisation::RetiredCloudSandbox {});
            assert_eq!(decoded.host_ref, "kiwi");
            let spec = decoded.spec();
            assert_eq!(spec.realisation, FulfilmentRealisation::RetiredCloudSandbox);
            assert!(FulfilmentKindDefinition::new(&spec).is_err(), "a retired kind is never written");
        }
    }
}

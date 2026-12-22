use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{image_identity, ImageLayerSpec, ImageLayerTier};

/// Infrastructure failures retry in place at most this many attempts in total.
pub const IMAGE_BUILD_MAX_ATTEMPTS: u32 = 5;

/// `image-<first 40 hex of identity>-<architecture>` for registry delivery.
/// A local build exists only on its builder, so its name also carries the
/// sanitised builder host: `image-<hex>-<architecture>-<host>`.
pub fn image_build_name(identity: &str, architecture: &str, delivery: &ImageDelivery, host_ref: &str) -> String {
    let hex = identity.strip_prefix("sha256:").unwrap_or(identity);
    let name = format!("image-{}-{architecture}", &hex[..hex.len().min(40)]);
    match delivery {
        ImageDelivery::Registry { .. } => name,
        ImageDelivery::Local => {
            let host = host_ref
                .chars()
                .map(|c| c.to_ascii_lowercase())
                .map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() { c } else { '-' })
                .collect::<String>();
            format!("{name}-{}", host.trim_matches('-'))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct ImageBuildSpec {
    /// [`image_identity`] of `layers`.
    pub identity: String,
    /// Canonical architecture: `amd64` or `arm64`.
    pub architecture: String,
    /// Ordered composition: base, shared, project, agent runtime.
    pub layers: Vec<ImageLayerSpec>,
    /// Builder host.
    pub host_ref: String,
    pub delivery: ImageDelivery,
    pub reservation: ImageBuildReservation,
}

impl ImageBuildSpec {
    /// The one name this build may have; see [`image_build_name`].
    pub fn resource_name(&self) -> String {
        image_build_name(&self.identity, &self.architecture, &self.delivery, &self.host_ref)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.architecture.as_str(), "amd64" | "arm64") {
            return Err(format!("image build architecture `{}` must be amd64 or arm64", self.architecture));
        }
        if self.host_ref.is_empty() || self.reservation.cpu == 0 || self.reservation.disk_bytes == 0 {
            return Err("image build needs a host and positive CPU and disk reservation".into());
        }
        if let ImageDelivery::Registry { repository } = &self.delivery {
            if repository.trim().is_empty() || repository.contains(['@', ' ']) {
                return Err("image build registry delivery needs a repository without tag or digest".into());
            }
        }
        if self.layers.first().is_none_or(|layer| layer.tier != ImageLayerTier::Base)
            || self.layers.iter().skip(1).any(|layer| layer.tier == ImageLayerTier::Base)
            || self.layers.windows(2).any(|pair| pair[0].tier > pair[1].tier)
        {
            return Err("image build layers start with one base layer and follow tier order".into());
        }
        let names = self.layers.iter().map(|layer| layer.name.as_str()).collect::<BTreeSet<_>>();
        if names.len() != self.layers.len() {
            return Err("image build layers have distinct names".into());
        }
        for layer in &self.layers {
            layer.validate()?;
        }
        if image_identity(&self.layers) != self.identity {
            return Err("image build identity does not match its layers".into());
        }
        Ok(())
    }
}

/// Where a built image goes. `Local` is single-host mode without a registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImageDelivery {
    Registry { repository: String },
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageBuildReservation {
    pub cpu: u32,
    pub disk_bytes: u64,
}

/// An absent declaration preserves placement-host builds for installations
/// predating ImageBuild. Explicit None forbids building on that host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImageBuildCapacity {
    None,
    Builder { architecture: String, slots: u32, reservation: ImageBuildReservation },
}

/// Infrastructure failures retry with backoff; recipe failures never retry
/// identical inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageBuildFailureClass {
    Infrastructure,
    Recipe,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageBuildFailure {
    pub class: ImageBuildFailureClass,
    pub reason: String,
}

/// One layer's probe outcome on the composed image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageLayerProbe {
    pub layer: String,
    pub outcome: ImageProbeOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageProbeOutcome {
    Passed,
    Failed { reason: String },
    NotRun,
}

/// A placed image's local identity and, when pulled from a registry, its
/// repository digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedImageIdentity {
    pub local_image_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_digest: Option<String>,
}

impl PlacedImageIdentity {
    pub fn validate(&self) -> Result<(), String> {
        if self.local_image_id.trim().is_empty() || self.registry_digest.as_ref().is_some_and(|digest| digest.trim().is_empty()) {
            return Err("placed image identity is empty".into());
        }
        Ok(())
    }
}

/// Stored host inventory. Shim `local-image-inventory-list`: an old host-only list decodes
/// without attributing its contents to an arbitrary provider. Retires when no stored host
/// inventory is a list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct LocalImageInventories(pub BTreeMap<String, BTreeSet<String>>);

impl<'de> Deserialize<'de> for LocalImageInventories {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Record {
            PerCache(BTreeMap<String, BTreeSet<String>>),
            Legacy(BTreeSet<String>),
        }
        Ok(match Record::deserialize(deserializer)? {
            Record::PerCache(caches) => Self(caches),
            Record::Legacy(_digests) => Self::default(),
        })
    }
}

impl LocalImageInventories {
    /// An omitted instance resolves only when exactly one cache is observed.
    pub fn held(&self, instance: Option<&str>) -> Option<&BTreeSet<String>> {
        match instance {
            Some(instance) => self.0.get(instance),
            None if self.0.len() == 1 => self.0.values().next(),
            None => None,
        }
    }
}

pub const IMAGE_DIGESTS_CAPABILITY: &str = "image_digests";

pub fn is_image_digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
}

/// `name@sha256:…`: an image reference pinned by its digest.
pub fn is_digest_pinned_reference(reference: &str) -> bool {
    reference.rsplit_once('@').is_some_and(|(image, digest)| !image.is_empty() && is_image_digest(digest))
}

/// Ordered acquisition cost for an exact digest. Availability is an observation,
/// never permission to substitute a different image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImageAcquisitionCost {
    Held,
    RegistryPull,
    Build,
}

#[cfg(test)]
mod tests;

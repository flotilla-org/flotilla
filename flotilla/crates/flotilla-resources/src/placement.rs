use serde::{Deserialize, Serialize};

/// Reserved name prefix of the Docker kinds seeding writes.
pub const DOCKER_POLICY_NAME_PREFIX: &str = "docker-on-";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockerImagePullPolicy {
    #[default]
    Always,
    IfNotPresent,
    Never,
}

/// A placement-specific literal, or the per-identity composed image admission froze into a
/// prepared snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PlacementImageSource {
    Literal(String),
    /// The vessel's composed image: its identity and the per-identity ImageBuild
    /// (`image-<hex>-<arch>`) that realises it on the placement architecture.
    Built {
        identity: String,
        image_build_ref: String,
    },
}

impl From<String> for PlacementImageSource {
    fn from(image: String) -> Self {
        Self::Literal(image)
    }
}

impl From<&str> for PlacementImageSource {
    fn from(image: &str) -> Self {
        Self::Literal(image.to_string())
    }
}

#[cfg(test)]
mod image_source_tests {
    use super::*;
    use crate::{FulfilmentKindSpec, FulfilmentRealisation};

    fn kind(image: Option<serde_json::Value>) -> serde_json::Value {
        let mut kind = serde_json::json!({"host_ref": "feta", "pool": "lab", "cost_class": "owned_idle", "grants": [], "realisation": "docker_per_vessel"});
        if let Some(image) = image {
            kind["image"] = image;
        }
        kind
    }

    #[test]
    fn image_sources_round_trip() {
        for (image, expected) in [
            (None, None),
            (Some(serde_json::Value::Null), None),
            (
                Some(serde_json::json!("registry.test/crew@sha256:abc")),
                Some(PlacementImageSource::Literal("registry.test/crew@sha256:abc".into())),
            ),
            (
                Some(serde_json::json!({"identity": "sha256:abc", "image_build_ref": "image-abc-amd64"})),
                Some(PlacementImageSource::Built { identity: "sha256:abc".into(), image_build_ref: "image-abc-amd64".into() }),
            ),
        ] {
            let spec: FulfilmentKindSpec = serde_json::from_value(kind(image)).expect("kind decodes");
            assert_eq!(spec.realisation, FulfilmentRealisation::DockerPerVessel { image: expected.clone() });
            let encoded = serde_json::to_value(&spec).expect("encode");
            assert!(encoded.get("image").is_none() == expected.is_none());
            assert_eq!(serde_json::from_value::<FulfilmentKindSpec>(encoded).expect("round-trip"), spec);
        }
    }
}

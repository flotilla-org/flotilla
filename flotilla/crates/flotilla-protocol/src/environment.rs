use std::{fmt, path::PathBuf, str::FromStr};

use rigging_alloc::held::HeapBytes;
use serde::{Deserialize, Serialize};

use crate::qualified_path::HostId;

/// Filesystem-safe identifier for a sandbox environment.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EnvironmentId {
    Host(HostId),
    Provisioned(String),
}

impl EnvironmentId {
    pub fn new(id: impl Into<String>) -> Self {
        Self::Provisioned(id.into())
    }

    pub fn host(host_id: HostId) -> Self {
        Self::Host(host_id)
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Host(host_id) => host_id.as_str(),
            Self::Provisioned(id) => id,
        }
    }

    pub fn canonical_string(&self) -> String {
        match self {
            Self::Host(host_id) => format!("host:{host_id}"),
            Self::Provisioned(id) => format!("prov:{id}"),
        }
    }

    pub fn is_host(&self) -> bool {
        matches!(self, Self::Host(_))
    }

    pub fn host_id(&self) -> Option<&HostId> {
        match self {
            Self::Host(host_id) => Some(host_id),
            Self::Provisioned(_) => None,
        }
    }

    pub(crate) fn qualified_path_component(&self) -> String {
        match self {
            Self::Host(host_id) => format!("host~{}", hex::encode(host_id.as_str())),
            Self::Provisioned(id) => format!("prov~{}", hex::encode(id)),
        }
    }

    pub(crate) fn from_qualified_path_component(component: &str) -> Result<Self, String> {
        if let Some((kind, encoded)) = component.split_once('~') {
            let bytes = hex::decode(encoded).map_err(|err| format!("invalid environment id encoding '{encoded}': {err}"))?;
            let raw = String::from_utf8(bytes).map_err(|err| format!("invalid environment id encoding: {err}"))?;
            match kind {
                "host" => Ok(Self::Host(HostId::new(raw))),
                "prov" => Ok(Self::Provisioned(raw)),
                other => Err(format!("invalid environment id encoding: expected 'host' or 'prov', got '{other}'")),
            }
        } else {
            Ok(Self::Provisioned(component.to_string()))
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        raw.parse()
    }
}

impl fmt::Display for EnvironmentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for EnvironmentId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Host(host_id) => serializer.serialize_str(&format!("host:{host_id}")),
            Self::Provisioned(id) => serializer.serialize_str(&format!("prov:{id}")),
        }
    }
}

impl<'de> Deserialize<'de> for EnvironmentId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        if let Some(host_id) = raw.strip_prefix("host:") {
            if host_id.is_empty() {
                return Err(serde::de::Error::custom("host environment id must not be empty"));
            }
            return Ok(Self::Host(HostId::new(host_id)));
        }
        if let Some(id) = raw.strip_prefix("prov:") {
            return Ok(Self::Provisioned(id.to_string()));
        }
        Ok(Self::Provisioned(raw))
    }
}

impl FromStr for EnvironmentId {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        if let Some(host_id) = raw.strip_prefix("host:") {
            if host_id.is_empty() {
                return Err("host environment id must not be empty".into());
            }
            return Ok(Self::Host(HostId::new(host_id)));
        }
        if let Some(id) = raw.strip_prefix("prov:") {
            return Ok(Self::Provisioned(id.to_string()));
        }
        Ok(Self::Provisioned(raw.to_string()))
    }
}

/// Specification for how to provision a sandbox environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentSpec {
    pub image: ImageSource,
    pub token_env_vars: Vec<String>,
}

/// Source from which to obtain a container image.
///
/// In YAML config, written as a map with one key:
/// ```yaml
/// image:
///   dockerfile: .flotilla/Dockerfile
/// ```
/// or:
/// ```yaml
/// image:
///   registry: ubuntu:24.04
/// ```
///
/// Custom serde impls because serde_yml uses YAML tags (`!dockerfile path`) for
/// externally-tagged enums, which is unfriendly for hand-written config files.
/// These impls produce plain map keys (`dockerfile: path`) instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    Dockerfile(PathBuf),
    Registry(String),
}

impl Serialize for ImageSource {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(1))?;
        match self {
            ImageSource::Dockerfile(path) => map.serialize_entry("dockerfile", path)?,
            ImageSource::Registry(image) => map.serialize_entry("registry", image)?,
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for ImageSource {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use std::collections::HashMap;
        let map: HashMap<String, String> = HashMap::deserialize(deserializer)?;
        if let Some(path) = map.get("dockerfile") {
            Ok(ImageSource::Dockerfile(PathBuf::from(path)))
        } else if let Some(image) = map.get("registry") {
            Ok(ImageSource::Registry(image.clone()))
        } else {
            Err(serde::de::Error::custom("expected 'dockerfile' or 'registry' key in image"))
        }
    }
}

/// Identifier for a built container image.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ImageId(String);

impl ImageId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ImageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Lifecycle status of a sandbox environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "WrittenStatus", into = "WrittenStatus")]
pub enum EnvironmentStatus {
    Building,
    Starting,
    Running,
    Stopped,
    Failed(String),
    /// What the daemon holds does not say, and why. Written as a `Failed` whose reason begins
    /// [`UNKNOWN_STATUS`], so the written form is the one every reader knows.
    Unknown(String),
}

const UNKNOWN_STATUS: &str = "unknown: ";

/// An [`EnvironmentStatus`] as it is sent and stored.
#[derive(Serialize, Deserialize)]
#[serde(rename = "EnvironmentStatus")]
enum WrittenStatus {
    Building,
    Starting,
    Running,
    Stopped,
    Failed(String),
}

impl From<EnvironmentStatus> for WrittenStatus {
    fn from(status: EnvironmentStatus) -> Self {
        match status {
            EnvironmentStatus::Building => Self::Building,
            EnvironmentStatus::Starting => Self::Starting,
            EnvironmentStatus::Running => Self::Running,
            EnvironmentStatus::Stopped => Self::Stopped,
            EnvironmentStatus::Failed(reason) => Self::Failed(reason),
            EnvironmentStatus::Unknown(reason) => Self::Failed(format!("{UNKNOWN_STATUS}{reason}")),
        }
    }
}

impl From<WrittenStatus> for EnvironmentStatus {
    fn from(status: WrittenStatus) -> Self {
        match status {
            WrittenStatus::Building => Self::Building,
            WrittenStatus::Starting => Self::Starting,
            WrittenStatus::Running => Self::Running,
            WrittenStatus::Stopped => Self::Stopped,
            WrittenStatus::Failed(reason) => match reason.strip_prefix(UNKNOWN_STATUS) {
                Some(unknown) => Self::Unknown(unknown.to_owned()),
                None => Self::Failed(reason),
            },
        }
    }
}

/// Kind of managed environment visible in protocol summaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum EnvironmentKind {
    Direct,
    Provisioned,
}

/// Runtime information about a visible managed environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EnvironmentInfo {
    Direct {
        id: EnvironmentId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_id: Option<HostId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        status: EnvironmentStatus,
    },
    Provisioned {
        id: EnvironmentId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        image: ImageId,
        status: EnvironmentStatus,
    },
}

impl EnvironmentInfo {
    pub fn kind(&self) -> EnvironmentKind {
        match self {
            Self::Direct { .. } => EnvironmentKind::Direct,
            Self::Provisioned { .. } => EnvironmentKind::Provisioned,
        }
    }

    pub fn environment_id(&self) -> &EnvironmentId {
        match self {
            Self::Direct { id, .. } | Self::Provisioned { id, .. } => id,
        }
    }

    pub fn display_name(&self) -> Option<&str> {
        match self {
            Self::Direct { display_name, .. } | Self::Provisioned { display_name, .. } => display_name.as_deref(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum EnvironmentInfoTagged {
    Direct {
        id: EnvironmentId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_id: Option<HostId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        status: EnvironmentStatus,
    },
    Provisioned {
        id: EnvironmentId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        image: ImageId,
        status: EnvironmentStatus,
    },
}

impl From<EnvironmentInfoTagged> for EnvironmentInfo {
    fn from(value: EnvironmentInfoTagged) -> Self {
        match value {
            EnvironmentInfoTagged::Direct { id, host_id, display_name, status } => Self::Direct { id, host_id, display_name, status },
            EnvironmentInfoTagged::Provisioned { id, display_name, image, status } => Self::Provisioned { id, display_name, image, status },
        }
    }
}

impl<'de> Deserialize<'de> for EnvironmentInfo {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        EnvironmentInfoTagged::deserialize(deserializer).map(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::assert_roundtrip;

    #[test]
    fn parse_environment_yaml_dockerfile() {
        let yaml = r#"
image:
  dockerfile: .flotilla/Dockerfile
token_env_vars:
  - GITHUB_TOKEN
"#;
        let spec: EnvironmentSpec = serde_yml::from_str(yaml).expect("should parse dockerfile variant");
        assert_eq!(spec.image, ImageSource::Dockerfile(PathBuf::from(".flotilla/Dockerfile")));
        assert_eq!(spec.token_env_vars, vec!["GITHUB_TOKEN"]);
    }

    #[test]
    fn an_unknown_status_is_written_as_every_reader_knows_it() {
        let status = EnvironmentStatus::Unknown("its record does not read".into());
        assert_roundtrip(&status);
        let written = serde_json::to_value(&status).expect("serialize");
        assert_eq!(written, serde_json::json!({"Failed": "unknown: its record does not read"}));
    }

    #[test]
    fn parse_environment_yaml_registry() {
        let yaml = r#"
image:
  registry: ubuntu:24.04
token_env_vars: []
"#;
        let spec: EnvironmentSpec = serde_yml::from_str(yaml).expect("should parse registry variant");
        assert_eq!(spec.image, ImageSource::Registry("ubuntu:24.04".into()));
        assert!(spec.token_env_vars.is_empty());
    }

    #[test]
    fn parse_environment_yaml_no_tokens() {
        let yaml = r#"
image:
  dockerfile: Dockerfile
token_env_vars: []
"#;
        let spec: EnvironmentSpec = serde_yml::from_str(yaml).expect("should parse with empty tokens");
        assert_eq!(spec.image, ImageSource::Dockerfile(PathBuf::from("Dockerfile")));
    }

    #[test]
    fn environment_info_roundtrips_direct_environment_without_image() {
        let info = EnvironmentInfo::Direct {
            id: EnvironmentId::new("env-direct"),
            display_name: Some("ssh-dev".into()),
            host_id: None,
            status: EnvironmentStatus::Running,
        };

        assert_roundtrip(&info);
    }

    #[test]
    fn environment_id_roundtrips_host_variant() {
        let id = EnvironmentId::host(HostId::new("desktop-host"));

        assert_roundtrip(&id);
    }

    #[test]
    fn environment_id_roundtrips_provisioned_value_with_reserved_prefix() {
        let id = EnvironmentId::new("host:looks-like-a-host");

        let json = serde_json::to_string(&id).expect("serialize");
        let decoded: EnvironmentId = serde_json::from_str(&json).expect("deserialize");

        assert_eq!(decoded, id);
        assert!(!decoded.is_host(), "reserved host prefix must not flip a provisioned environment into a host environment");
    }

    #[test]
    fn environment_id_roundtrips_provisioned_value_with_provisioned_prefix() {
        let id = EnvironmentId::new("prov:foo");

        assert_roundtrip(&id);
    }

    #[test]
    fn environment_id_parse_recovers_host_variant_from_canonical_string() {
        assert_eq!(
            EnvironmentId::parse("host:desktop-host").expect("parse host environment id"),
            EnvironmentId::host(HostId::new("desktop-host"))
        );
    }

    #[test]
    fn environment_id_parse_recovers_provisioned_variant_from_canonical_string() {
        assert_eq!(EnvironmentId::parse("prov:builder-1").expect("parse provisioned environment id"), EnvironmentId::new("builder-1"));
    }

    #[test]
    fn environment_info_defaults_optional_display_metadata_and_image_for_direct_environments() {
        let info: EnvironmentInfo = serde_json::from_str(r#"{"kind":"direct","id":"env-direct","status":"Running"}"#)
            .expect("should deserialize direct environment without image");

        assert_eq!(
            info,
            EnvironmentInfo::Direct {
                id: EnvironmentId::new("env-direct"),
                display_name: None,
                host_id: None,
                status: EnvironmentStatus::Running,
            }
        );
    }

    #[test]
    fn environment_info_roundtrips_provisioned_environment_with_image() {
        let info = EnvironmentInfo::Provisioned {
            id: EnvironmentId::new("env-provisioned"),
            display_name: None,
            image: ImageId::new("ubuntu:24.04"),
            status: EnvironmentStatus::Stopped,
        };

        assert_roundtrip(&info);
    }

    #[test]
    fn environment_info_requires_image_for_provisioned_environments() {
        serde_json::from_str::<EnvironmentInfo>(r#"{"kind":"provisioned","id":"env-provisioned","status":"Stopped"}"#)
            .expect_err("provisioned environments should require an image");
    }
}

/// Hard limits in bytes; `swap_bytes` excludes RAM (unlike Docker's CLI flag).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
pub struct EnvironmentMemoryLimits {
    pub memory_bytes: u64,
    pub swap_bytes: u64,
}

/// Persisted evidence, shared by environment, vessel, convoy and explain.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, bon::Builder, HeapBytes)]
pub struct EnvironmentRuntimeObservation {
    /// Inspected CPU configuration; absent in previous-generation records (ADR 0047).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_limits: Option<crate::ConfiguredResourceLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limits: Option<EnvironmentMemoryLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_usage_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_observed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination: Option<EnvironmentTermination>,
    /// Its memory limit where its provider states no swap limit beside it; `memory_limits` states
    /// both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limit_bytes: Option<u64>,
    /// Whether a process in it was killed for memory since it last started, where its provider
    /// says. It may run on: a build can be killed without the environment ending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_of_memory: Option<bool>,
    /// Its main process's exit code, where its provider states one and no fuller `termination`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder, HeapBytes)]
pub struct EnvironmentTermination {
    pub exit_code: i32,
    /// Inferred from the conventional 128+signal exit status, not waitpid evidence.
    pub signal: Option<i32>,
    pub oom_killed: bool,
    pub cause: EnvironmentExitCause,
    pub finished_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentExitCause {
    CgroupOom,
    HostOomd,
    KernelOom,
    Signal,
    NonzeroExit,
    NormalStop,
}

impl std::fmt::Display for EnvironmentTermination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let cause = match self.cause {
            EnvironmentExitCause::CgroupOom => "killed: out of memory (container cgroup)",
            EnvironmentExitCause::HostOomd => "killed: out of memory (systemd-oomd on its host)",
            EnvironmentExitCause::KernelOom => "killed: out of memory (host kernel OOM)",
            EnvironmentExitCause::Signal => "killed by signal (cause unknown)",
            EnvironmentExitCause::NonzeroExit => "container exited unsuccessfully",
            EnvironmentExitCause::NormalStop => "container stopped",
        };
        write!(f, "{cause}; exit code {}", self.exit_code)?;
        if let Some(signal) = self.signal {
            write!(f, "; signal {signal}")?;
        }
        Ok(())
    }
}

impl EnvironmentRuntimeObservation {
    /// A stopped container cannot be sampled. Retain the last successful
    /// sample (with its timestamp), and never replace it with missing data.
    pub fn merge(&mut self, observation: &Self) {
        let replaced = self.container_id.as_ref().zip(observation.container_id.as_ref()).is_some_and(|(old, new)| old != new)
            || self.started_at.as_ref().zip(observation.started_at.as_ref()).is_some_and(|(old, new)| old != new);
        if replaced {
            *self = observation.clone();
            return;
        }
        if observation.container_id.is_some() {
            self.container_id.clone_from(&observation.container_id);
        }
        if observation.started_at.is_some() {
            self.started_at.clone_from(&observation.started_at);
        }
        if observation.configured_limits.is_some() {
            self.configured_limits.clone_from(&observation.configured_limits);
        }
        if observation.memory_limits.is_some() || observation.memory_limit_bytes.is_some() {
            self.memory_limits.clone_from(&observation.memory_limits);
            self.memory_limit_bytes = observation.memory_limit_bytes;
        }
        if observation.memory_usage_bytes.is_some() {
            self.memory_usage_bytes = observation.memory_usage_bytes;
            self.memory_observed_at.clone_from(&observation.memory_observed_at);
        }
        if observation.termination.is_some() {
            self.termination.clone_from(&observation.termination);
        }
        self.out_of_memory = observation.out_of_memory.or(self.out_of_memory);
        // Memory in use shows it running again, whatever its main process last exited with.
        let exited = self.exit_code.filter(|_| observation.memory_usage_bytes.is_none());
        self.exit_code = observation.exit_code.or(exited);
    }

    /// What is known of how it ended, for a loss's reason: its termination, or what its provider
    /// states of memory kills and its exit code. It names no cause the provider did not.
    pub fn ending(&self) -> Option<String> {
        if let Some(termination) = &self.termination {
            return Some(termination.to_string());
        }
        let killed = (self.out_of_memory == Some(true)).then(|| "a process in it was killed for memory since it last started".to_owned());
        let exited = self.exit_code.map(|code| format!("exit code {code}"));
        let known = killed.into_iter().chain(exited).collect::<Vec<_>>();
        (!known.is_empty()).then(|| known.join("; "))
    }
}

#[cfg(test)]
mod observation_incarnation_tests {
    use super::*;

    // A replacement or restart is a new backing incarnation. Its running
    // observation cannot inherit the old container's death or memory sample.
    #[test]
    fn a_new_incarnation_replaces_old_runtime_evidence() {
        for (id, started) in [("new", "first"), ("old", "second")] {
            let mut observation = EnvironmentRuntimeObservation {
                container_id: Some("old".into()),
                started_at: Some("first".into()),
                memory_usage_bytes: Some(123),
                memory_observed_at: Some("old sample".into()),
                termination: Some(
                    EnvironmentTermination::builder()
                        .exit_code(137)
                        .signal(9)
                        .oom_killed(true)
                        .cause(EnvironmentExitCause::CgroupOom)
                        .finished_at("old finish".into())
                        .build(),
                ),
                ..Default::default()
            };
            let replacement =
                EnvironmentRuntimeObservation { container_id: Some(id.into()), started_at: Some(started.into()), ..Default::default() };
            observation.merge(&replacement);
            assert_eq!(observation, replacement);
        }
    }

    // A qualified path carries its environment in hex, so the spelling is fixed (#5270). Any id
    // reads back, whatever separators or multi-byte characters it holds.
    #[hegel::test]
    fn environment_path_components_round_trip(tc: hegel::TestCase) {
        let id = EnvironmentId::Provisioned(tc.draw(hegel::generators::text().max_size(40)));
        assert_eq!(EnvironmentId::from_qualified_path_component(&id.qualified_path_component()), Ok(id));
        assert_eq!(EnvironmentId::Provisioned("a~é".into()).qualified_path_component(), "prov~617ec3a9");
        for malformed in ["prov~6", "prov~6g", "prov~ff", "other~61"] {
            assert!(EnvironmentId::from_qualified_path_component(malformed).is_err(), "{malformed}");
        }
    }
}

//! Build identity shared by CLI diagnostics and the daemon HTTP status endpoint.
use std::sync::OnceLock;

use cleat_protocol::build_info::BuildInfo;
use serde::Deserialize;

/// The identity of this build.
pub fn current() -> BuildInfo {
    BuildInfo {
        version: env!("CARGO_PKG_VERSION").into(),
        git_sha: match env!("CLEAT_GIT_SHA") {
            "unknown" => None,
            sha => Some(sha.into()),
        },
        dirty: env!("CLEAT_GIT_DIRTY").parse().ok(),
        profile: env!("CLEAT_BUILD_PROFILE").into(),
        opt_level: env!("CLEAT_BUILD_OPT_LEVEL").into(),
        target: env!("CLEAT_BUILD_TARGET").into(),
        protocol_version: cleat_protocol::packet::PROTOCOL_VERSION,
        ghostty_vt: cfg!(feature = "ghostty-vt"),
        capabilities: vec!["launch_env_clear".into(), "keyed_send".into()],
    }
}

pub fn version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| current().to_string())
}

/// Older daemons return the root status without build metadata.
#[derive(Debug, Deserialize)]
pub(crate) struct DaemonBuildStatus {
    /// Only a process of the one-root layout says which process it is.
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub build: Option<BuildInfo>,
    #[serde(default = "serving_state")]
    pub drain_state: String,
    #[serde(default)]
    pub session_count: usize,
}

pub(crate) fn serving_state() -> String {
    "serving".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_distinguishes_clean_dirty_and_unknown_builds() {
        let mut build = current();
        build.git_sha = Some("0123456789abcdef".into());
        build.dirty = Some(false);
        assert!(build.to_string().contains("0123456789ab,"));
        build.dirty = Some(true);
        assert!(build.to_string().contains("0123456789ab-dirty,"));
        build.git_sha = None;
        build.dirty = None;
        assert!(build.to_string().contains("unknown (dirty unknown)"));
    }

    // Build JSON is the discovery contract; absent capabilities mean unsupported.
    #[test]
    fn declared_environment_capability_is_discoverable_and_old_builds_decode() {
        let build = current();
        let mut value = serde_json::to_value(&build).unwrap();
        assert!(value["capabilities"].as_array().unwrap().contains(&serde_json::json!("launch_env_clear")));
        assert!(value["capabilities"].as_array().unwrap().contains(&serde_json::json!("keyed_send")));
        value.as_object_mut().unwrap().remove("capabilities");
        assert!(serde_json::from_value::<BuildInfo>(value).unwrap().capabilities.is_empty());
    }

    #[test]
    fn legacy_daemon_status_has_unknown_build() {
        let status: DaemonBuildStatus = serde_json::from_str(r#"{"service":"cleat-session","session":"default","ok":true}"#).unwrap();
        assert!(status.build.is_none());
    }
}

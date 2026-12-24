//! Claude CLI host detector.

use std::path::PathBuf;

use async_trait::async_trait;
use flotilla_discovery_api::EnvironmentAssertion;
use flotilla_discovery_api::{HostDetector, NoAnswer};

use flotilla_discovery_api::detectors::{ask, resolve_binary_path};
use flotilla_provider_runtime::CommandRunner;
use flotilla_provider_runtime::EnvVars;

/// Detects the `claude` CLI, checking PATH first, then known install locations.
pub struct ClaudeDetector;

#[async_trait]
impl HostDetector for ClaudeDetector {
    fn describe(&self) -> String {
        "binary claude".to_owned()
    }

    fn binary(&self) -> Option<&str> {
        Some("claude")
    }

    async fn detect(&self, runner: &dyn CommandRunner, env: &dyn EnvVars) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
        // Generic discovery only looks up executables. Version observation
        // belongs to the provider's isolated fulfilment detection capability.
        if let Some(path) = resolve_binary_path(runner, "claude").await? {
            return Ok(vec![EnvironmentAssertion::binary("claude", path)]);
        }
        if let Some(home) = env.get("HOME") {
            let path = PathBuf::from(home).join(".claude/local/claude");
            if ask(runner, "test", &["-x", &path.to_string_lossy()]).await?.is_some() {
                return Ok(vec![EnvironmentAssertion::binary("claude", &path)]);
            }
        }

        Ok(vec![])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::DiscoveryMockRunner;
    use crate::testing::TestEnvVars;
    use flotilla_paths::path_context::ExecutionEnvironmentPath;

    #[tokio::test]
    async fn claude_detector_found_on_path() {
        let runner = DiscoveryMockRunner::builder()
            .on_run("sh", &["-c", "command -v \"$1\"", "flotilla-binary-discovery", "claude"], Ok("/x/y/claude\n".into()))
            .build();
        let assertions = ClaudeDetector.detect(&runner, &TestEnvVars::default()).await.expect("answered");
        assert_eq!(assertions.len(), 1);
        match &assertions[0] {
            EnvironmentAssertion::BinaryAvailable { name, path, version } => {
                assert_eq!(name, "claude");
                assert_eq!(*path, ExecutionEnvironmentPath::new("/x/y/claude"));
                assert!(version.is_none());
            }
            other => panic!("expected BinaryAvailable, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn claude_detector_fallback_to_home() {
        // Not on PATH, but found at $HOME/.claude/local/claude
        let runner = DiscoveryMockRunner::builder().on_run("test", &["-x", "/test/home/.claude/local/claude"], Ok(String::new())).build();
        let env = TestEnvVars::new([("HOME", "/test/home")]);
        let assertions = ClaudeDetector.detect(&runner, &env).await.expect("answered");
        assert_eq!(assertions.len(), 1);
        match &assertions[0] {
            EnvironmentAssertion::BinaryAvailable { name, path, version } => {
                assert_eq!(name, "claude");
                assert_eq!(*path, ExecutionEnvironmentPath::new("/test/home/.claude/local/claude"));
                assert!(version.is_none());
            }
            other => panic!("expected BinaryAvailable, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn claude_detector_not_found() {
        // No on_run configured → run! returns Err for PATH and HOME fallback
        let runner = DiscoveryMockRunner::builder().build();
        let env = TestEnvVars::new([("HOME", "/nonexistent")]);
        let assertions = ClaudeDetector.detect(&runner, &env).await.expect("answered");
        assert!(assertions.is_empty());
    }

    #[tokio::test]
    async fn claude_detector_no_home_env() {
        // No HOME env var set, not on PATH → empty
        let runner = DiscoveryMockRunner::builder().build();
        let assertions = ClaudeDetector.detect(&runner, &TestEnvVars::default()).await.expect("answered");
        assert!(assertions.is_empty());
    }
}

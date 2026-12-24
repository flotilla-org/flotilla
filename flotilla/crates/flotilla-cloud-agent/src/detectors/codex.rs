//! Codex auth file host detector.
//!
//! Checks whether the Codex auth file (`auth.json`) exists under `$CODEX_HOME`
//! (or `~/.codex` by default), indicating that the user has authenticated with
//! the Codex CLI.

use std::path::PathBuf;

use async_trait::async_trait;
use flotilla_discovery_api::EnvironmentAssertion;
use flotilla_discovery_api::{detectors::ask, HostDetector, NoAnswer};

use flotilla_provider_runtime::CommandRunner;
use flotilla_provider_runtime::EnvVars;

/// Returns the Codex home directory: `$CODEX_HOME` or `$HOME/.codex`.
/// Returns `None` when neither env var is available.
fn codex_home(env: &dyn EnvVars) -> Option<PathBuf> {
    if let Some(val) = env.get("CODEX_HOME") {
        Some(PathBuf::from(val))
    } else {
        env.get("HOME").map(|h| PathBuf::from(h).join(".codex"))
    }
}

/// Detects whether a Codex auth file exists.
pub struct CodexAuthDetector;

#[async_trait]
impl HostDetector for CodexAuthDetector {
    fn describe(&self) -> String {
        "Codex login file".to_owned()
    }

    async fn detect(&self, runner: &dyn CommandRunner, env: &dyn EnvVars) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
        let Some(home) = codex_home(env) else {
            return Ok(vec![]);
        };
        let auth_path = home.join("auth.json");
        // Check existence via runner (test -f) rather than local filesystem
        let Some(path_str) = auth_path.to_str() else {
            return Ok(vec![]); // non-UTF-8 path — can't pass to runner
        };
        let found = ask(runner, "test", &["-f", path_str]).await?;
        Ok(found.map(|_| EnvironmentAssertion::auth_file("codex", auth_path)).into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::testing::{DiscoveryMockRunner, TestEnvVars};

    #[tokio::test]
    async fn codex_auth_detector_found_via_codex_home() {
        let runner = DiscoveryMockRunner::builder().on_run("test", &["-f", "/mock/codex/auth.json"], Ok(String::new())).build();
        let env = TestEnvVars::new([("CODEX_HOME", "/mock/codex")]);
        let assertions = CodexAuthDetector.detect(&runner, &env).await.expect("answered");

        assert_eq!(assertions.len(), 1);
        match &assertions[0] {
            EnvironmentAssertion::AuthFileExists { provider, path } => {
                assert_eq!(provider, "codex");
                assert_eq!(path.as_path(), Path::new("/mock/codex/auth.json"));
            }
            other => panic!("expected AuthFileExists, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn codex_auth_detector_found_via_home() {
        let runner = DiscoveryMockRunner::builder().on_run("test", &["-f", "/mock/home/.codex/auth.json"], Ok(String::new())).build();
        let env = TestEnvVars::new([("HOME", "/mock/home")]);
        let assertions = CodexAuthDetector.detect(&runner, &env).await.expect("answered");

        assert_eq!(assertions.len(), 1);
        match &assertions[0] {
            EnvironmentAssertion::AuthFileExists { provider, path } => {
                assert_eq!(provider, "codex");
                assert_eq!(path.as_path(), Path::new("/mock/home/.codex/auth.json"));
            }
            other => panic!("expected AuthFileExists, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn codex_auth_detector_not_found() {
        // test -f returns false
        let runner = DiscoveryMockRunner::builder().build();
        let env = TestEnvVars::new([("CODEX_HOME", "/mock/codex")]);
        let assertions = CodexAuthDetector.detect(&runner, &env).await.expect("answered");

        assert!(assertions.is_empty());
    }

    #[tokio::test]
    async fn codex_auth_detector_no_home() {
        // Neither CODEX_HOME nor HOME set
        let runner = DiscoveryMockRunner::builder().build();
        let assertions = CodexAuthDetector.detect(&runner, &TestEnvVars::default()).await.expect("answered");

        assert!(assertions.is_empty());
    }
}

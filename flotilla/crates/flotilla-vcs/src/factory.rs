//! Checkout-scoped Git provider factory.

use std::sync::Arc;

use async_trait::async_trait;
use flotilla_discovery_api::provider_config::ProviderConfigView;
use flotilla_discovery_api::EnvironmentBag;
use flotilla_discovery_api::Factory;
use flotilla_discovery_api::ProviderCategory;
use flotilla_discovery_api::ProviderDescriptor;
use flotilla_discovery_api::UnmetRequirement;

use crate::providers::clone::ReferenceCloneStrategy;
use crate::providers::detection::reference_clone_available;
use crate::providers::git_worktree::GitWorktreeStrategy;
use crate::vcs::FlotillaVcs;
use crate::vcs::GitCheckoutStrategy;
use crate::vcs::Vcs;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_provider_runtime::CommandRunner;

pub struct GitVcsFactory;

#[async_trait]
impl Factory for GitVcsFactory {
    type Descriptor = ProviderDescriptor;
    type Output = dyn Vcs;

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::labeled(ProviderCategory::Vcs, "git", "git-cli", "git CLI", "GI", "Checkouts", "checkout")
    }

    async fn probe(
        &self,
        env: &EnvironmentBag,
        config: &dyn ProviderConfigView,
        repo_root: &ExecutionEnvironmentPath,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<dyn Vcs>, Vec<UnmetRequirement>> {
        if env.find_binary("git").is_none() {
            return Err(vec![UnmetRequirement::MissingBinary("git".into())]);
        }

        let reference_available = env.find_env_var("FLOTILLA_ENVIRONMENT_ID").is_some() && reference_clone_available(&*runner).await;
        let strategy = if reference_available {
            GitCheckoutStrategy::ReferenceClone(ReferenceCloneStrategy::new(
                Arc::clone(&runner),
                ExecutionEnvironmentPath::new(crate::providers::clone::REFERENCE_CLONE_DIR),
            ))
        } else {
            let checkout_config = config.resolve_checkout_config(repo_root);
            GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new(checkout_config.path, Arc::clone(&runner))))
        };
        // Despite its name, repo_root can be an inspection subdirectory: the
        // CheckoutVcsResolver constructs this provider before resolving the top level.
        // Preserve Git discovery, including bare repositories; target probes use
        // GitCliBackend::checkout_root separately.
        Ok(Arc::new(FlotillaVcs::new(repo_root.clone(), runner, strategy)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::GitVcsFactory;
    use flotilla_discovery_api::provider_config::{ProviderConfig, ResolvedCheckoutConfig};
    use flotilla_paths::path_context::DaemonHostPath;
    // In-memory configuration view keeps factory tests independent of core persistence.
    struct TestConfig(DaemonHostPath);
    impl TestConfig {
        fn with_base(path: &std::path::Path) -> Self {
            Self(DaemonHostPath::new(path))
        }
    }
    #[async_trait::async_trait]
    impl super::ProviderConfigView for TestConfig {
        fn base_path(&self) -> &DaemonHostPath {
            &self.0
        }
        fn state_dir(&self) -> &DaemonHostPath {
            &self.0
        }
        fn resolve_checkout_config(&self, _: &ExecutionEnvironmentPath) -> ResolvedCheckoutConfig {
            ResolvedCheckoutConfig { path: flotilla_config::default_checkout_path() }
        }
        async fn load_config_for_probe(&self) -> Result<ProviderConfig, String> {
            Ok(ProviderConfig::default())
        }
    }
    use flotilla_discovery_api::EnvironmentAssertion;
    use flotilla_discovery_api::EnvironmentBag;
    use flotilla_discovery_api::Factory;
    use flotilla_discovery_api::UnmetRequirement;
    use flotilla_discovery_testkit::DiscoveryMockRunner;
    use flotilla_paths::path_context::ExecutionEnvironmentPath;

    #[tokio::test]
    async fn git_factory_succeeds_when_binary_available() {
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("git", "/usr/bin/git"));
        let dir = tempfile::tempdir().expect("failed to create tempdir");
        let config = TestConfig::with_base(dir.path());
        let runner = Arc::new(DiscoveryMockRunner::builder().build());
        assert!(GitVcsFactory.probe(&bag, &config, &ExecutionEnvironmentPath::new("/repo"), runner).await.is_ok());
    }

    #[tokio::test]
    async fn environment_reference_selects_clone_strategy() {
        let bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::binary("git", "/usr/bin/git"))
            .with(EnvironmentAssertion::env_var("FLOTILLA_ENVIRONMENT_ID", "env-1"));
        let dir = tempfile::tempdir().expect("config dir");
        let config = TestConfig::with_base(dir.path());
        let runner = Arc::new(
            DiscoveryMockRunner::builder()
                .on_run("git", &["--git-dir", "/ref/repo", "rev-parse", "--git-dir"], Ok("/ref/repo".into()))
                .on_run("ls", &["-1", "/workspace"], Ok(String::new()))
                .build(),
        );
        let vcs = GitVcsFactory.probe(&bag, &config, &ExecutionEnvironmentPath::new("/repo"), runner).await.expect("git provider");
        assert!(vcs.list_checkouts().await.expect("clone checkout enumeration").is_empty());
    }

    #[tokio::test]
    async fn missing_reference_selects_worktree_strategy() {
        let bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::binary("git", "/usr/bin/git"))
            .with(EnvironmentAssertion::env_var("FLOTILLA_ENVIRONMENT_ID", "env-1"));
        let dir = tempfile::tempdir().expect("config dir");
        let config = TestConfig::with_base(dir.path());
        let runner =
            Arc::new(DiscoveryMockRunner::builder().on_run("git", &["worktree", "list", "--porcelain"], Ok(String::new())).build());
        let vcs = GitVcsFactory.probe(&bag, &config, &ExecutionEnvironmentPath::new("/repo"), runner).await.expect("git provider");
        assert!(vcs.list_checkouts().await.expect("worktree checkout enumeration").is_empty());
    }

    #[tokio::test]
    async fn git_factory_fails_without_binary() {
        let bag = EnvironmentBag::new();
        let dir = tempfile::tempdir().expect("failed to create tempdir");
        let config = TestConfig::with_base(dir.path());
        let runner = Arc::new(DiscoveryMockRunner::builder().build());
        let unmet = GitVcsFactory.probe(&bag, &config, &ExecutionEnvironmentPath::new("/repo"), runner).await.err().expect("missing git");
        assert!(unmet.contains(&UnmetRequirement::MissingBinary("git".into())));
    }
}

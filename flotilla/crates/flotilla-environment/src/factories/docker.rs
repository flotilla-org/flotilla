//! Environment provider factory for Docker.

use std::{path::Path, sync::Arc};

use async_trait::async_trait;
use flotilla_discovery_api::detectors::{ask, parse_first_dotted_version, CommandDetector};
use flotilla_discovery_api::provider_config::ProviderConfigView;
use flotilla_discovery_api::EnvironmentBag;
use flotilla_discovery_api::Factory;
use flotilla_discovery_api::ProviderCategory;
use flotilla_discovery_api::ProviderDescriptor;
use flotilla_discovery_api::UnmetRequirement;
use flotilla_discovery_api::{EnvironmentAssertion, HostDetector, NoAnswer};
use flotilla_provider_runtime::EnvVars;

use crate::environment::docker::DockerEnvironmentProvider;
use crate::environment::docker_vessels::DockerVessels;
use crate::environment::runner::DockerEngine;
use crate::environment::EnvironmentProvider;
#[cfg(unix)]
use crate::environment::{agent::client::AgentLink, docker::DockerAgentSettings};
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_provider_runtime::CommandRunner;

/// Finds the Docker CLI, and the engine its commands reach.
pub struct DockerDetector(CommandDetector);

pub fn docker_detector() -> DockerDetector {
    DockerDetector(CommandDetector::new("docker", &["--version"], parse_first_dotted_version))
}

#[async_trait]
impl HostDetector for DockerDetector {
    fn describe(&self) -> String {
        self.0.describe()
    }

    fn binary(&self) -> Option<&str> {
        self.0.binary()
    }

    async fn detect(&self, runner: &dyn CommandRunner, env: &dyn EnvVars) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
        let mut found = self.0.detect(runner, env).await?;
        if !found.is_empty() {
            // Read from the account's configuration alone: no engine has to answer.
            let context = ask(runner, "docker", &["context", "inspect"]).await?;
            let engine = context.and_then(|context| engine_fact(&context, env));
            if engine.is_none() {
                tracing::warn!("`docker context inspect` names no engine: image builds use Docker's default one");
            }
            found.extend(engine);
        }
        Ok(found)
    }
}

/// The engine `docker context inspect` says the account's commands reach, and what chose it, in
/// the order the Docker CLI looks.
fn engine_fact(inspected: &str, env: &dyn EnvVars) -> Option<EnvironmentAssertion> {
    let inspected: serde_json::Value = serde_json::from_str(inspected).ok()?;
    let context = inspected.get(0)?;
    let endpoint = context["Endpoints"]["docker"]["Host"].as_str().filter(|endpoint| !endpoint.is_empty())?;
    let name = context["Name"].as_str().unwrap_or_default();
    let set = |variable: &str| env.get(variable).is_some_and(|value| !value.is_empty());
    let source = if set("DOCKER_HOST") {
        "DOCKER_HOST in flotillad's environment".to_owned()
    } else if set("DOCKER_CONTEXT") {
        format!("the Docker context `{name}`, which DOCKER_CONTEXT in flotillad's environment names")
    } else if name == "default" {
        "Docker's default, as the account has no current Docker context".to_owned()
    } else {
        format!("the account's current Docker context `{name}`")
    };
    let account_certificates = context["TLSMaterial"]["docker"].as_array().is_some_and(|files| !files.is_empty());
    Some(EnvironmentAssertion::ServiceEndpoint { name: "docker".into(), endpoint: endpoint.to_owned(), source, account_certificates })
}

/// The name a host's facts hold the Docker CLI's Buildx plugin under.
pub const BUILDX: &str = "docker-buildx";

/// Finds the Docker CLI's Buildx plugin, which builds images.
pub struct BuildxDetector;

#[async_trait]
impl HostDetector for BuildxDetector {
    fn describe(&self) -> String {
        "docker buildx version".into()
    }

    fn binary(&self) -> Option<&str> {
        Some(BUILDX)
    }

    async fn detect(&self, runner: &dyn CommandRunner, _env: &dyn EnvVars) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
        let found = ask(runner, "docker", &["buildx", "version"]).await?;
        Ok(found.map(|_| EnvironmentAssertion::binary(BUILDX, BUILDX)).into_iter().collect())
    }
}

#[derive(Default)]
pub struct DockerEnvironmentFactory {
    #[cfg(unix)]
    link: Option<Arc<dyn AgentLink>>,
}

#[cfg(unix)]
impl DockerEnvironmentFactory {
    /// Providers whose vessels' agents are reached through `link`.
    pub fn with_agent_link(link: Arc<dyn AgentLink>) -> Self {
        Self { link: Some(link) }
    }
}

#[async_trait]
impl Factory for DockerEnvironmentFactory {
    type Descriptor = ProviderDescriptor;
    type Output = dyn EnvironmentProvider;

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, "docker")
    }

    async fn probe(
        &self,
        env: &EnvironmentBag,
        config: &dyn ProviderConfigView,
        _repo_root: &ExecutionEnvironmentPath,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<dyn EnvironmentProvider>, Vec<UnmetRequirement>> {
        let vessels = config
            .load_docker_vessels_for_probe()
            .await
            .and_then(|table| table.map(DockerVessels::parse).transpose())
            .map_err(|error| vec![UnmetRequirement::MissingConfig(error)])?;
        let build = || {
            let runner = match DockerEngine::of(env) {
                Some(engine) => engine.reached_by(runner.clone()),
                None => runner.clone(),
            };
            let provider = DockerEnvironmentProvider::new(runner).with_vessel_slice(vessels.clone());
            #[cfg(unix)]
            let provider = provider.with_agent_settings(DockerAgentSettings {
                runtime_root: {
                    use sha2::{Digest, Sha256};
                    Path::new("/tmp").join(&format!("fd-{:x}", Sha256::digest(config.state_dir().to_string().as_bytes()))[..23])
                },
                executable: env
                    .find_binary("drydock-agent")
                    .map(|binary| binary.as_path().to_path_buf())
                    .or_else(|| {
                        env.find_binary("flotilla").and_then(|binary| binary.as_path().parent().map(|parent| parent.join("drydock-agent")))
                    })
                    .unwrap_or_else(|| Path::new("/usr/local/bin/drydock-agent").to_path_buf()),
            });
            #[cfg(unix)]
            let provider = match &self.link {
                Some(link) => provider.with_agent_link(link.clone()),
                None => provider,
            };
            Arc::new(provider) as Arc<dyn EnvironmentProvider>
        };
        if env.find_binary("docker").is_some() {
            return Ok(build());
        }
        // Its detector is asking, and tells what it finds.
        if env.is_unanswered("docker") {
            return Err(vec![env.lacks_binary("docker")]);
        }
        match ask(runner.as_ref(), "docker", &["--version"]).await {
            Ok(Some(_)) => Ok(build()),
            Ok(None) => Err(vec![UnmetRequirement::MissingBinary("docker".into())]),
            Err(_) => Err(vec![UnmetRequirement::Unanswered("docker".into())]),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Arc};

    use super::{docker_detector, DockerEnvironmentFactory};
    use crate::environment::runner::DockerEngine;
    use crate::test_config::TestConfig;
    use flotilla_discovery_api::EnvironmentAssertion;
    use flotilla_discovery_api::EnvironmentBag;
    use flotilla_discovery_api::Factory;
    use flotilla_discovery_api::HostDetector;
    use flotilla_discovery_api::UnmetRequirement;
    use flotilla_discovery_testkit::DiscoveryMockRunner;
    use flotilla_discovery_testkit::TestEnvVars;
    use flotilla_paths::path_context::ExecutionEnvironmentPath;
    use flotilla_provider_runtime::ChannelLabel;

    // Behaviour: with the CLI is found the engine its commands reach, and what chose it, whether or
    // not an engine runs; a CLI that names none is found all the same.
    #[tokio::test]
    async fn the_detector_finds_the_engine_and_what_chose_it() {
        let engine = "unix:///run/user/1000/docker.sock";
        let inspected = |name: &str| format!(r#"[{{"Name":"{name}","Metadata":{{}},"Endpoints":{{"docker":{{"Host":"{engine}"}}}}}}]"#);
        for (context, env, source) in [
            (Ok(inspected("rootless")), vec![], Some("the account's current Docker context `rootless`")),
            (Ok(inspected("default")), vec![], Some("Docker's default, as the account has no current Docker context")),
            (
                Ok(inspected("rootless")),
                vec![("DOCKER_CONTEXT", "rootless")],
                Some("the Docker context `rootless`, which DOCKER_CONTEXT in flotillad's environment names"),
            ),
            (Ok(inspected("default")), vec![("DOCKER_HOST", engine)], Some("DOCKER_HOST in flotillad's environment")),
            (Err("context \"gone\": context not found".to_owned()), vec![("DOCKER_CONTEXT", "gone")], None),
            (Ok("[]".to_owned()), vec![], None),
        ] {
            let runner = DiscoveryMockRunner::builder()
                .on_run("docker", &["--version"], Ok("Docker version 29.0.0".into()))
                .on_run("docker", &["context", "inspect"], context)
                .build();
            let found = docker_detector().detect(&runner, &TestEnvVars::new(env)).await.expect("the CLI answers");
            let bag = found.into_iter().fold(EnvironmentBag::new(), EnvironmentBag::with);
            assert!(bag.find_binary("docker").is_some());
            assert_eq!(bag.find_service_endpoint("docker"), source.map(|source| (engine, source, false)));
        }
    }

    // Behaviour: a command with a private configuration is always told the engine. One that reads the
    // account's own is left to its context where that holds the certificates the engine wants.
    #[tokio::test]
    async fn commands_are_told_the_engine_unless_the_context_holds_its_certificates() {
        for (files, told) in [("", true), (r#""ca.pem","cert.pem","key.pem""#, false)] {
            let context =
                format!(r#"[{{"Name":"far","Endpoints":{{"docker":{{"Host":"tcp://far:2376"}}}},"TLSMaterial":{{"docker":[{files}]}}}}]"#);
            let runner = DiscoveryMockRunner::builder()
                .on_run("docker", &["--version"], Ok("Docker version 29.0.0".into()))
                .on_run("docker", &["context", "inspect"], Ok(context))
                .on_run("docker", &["--host", "tcp://far:2376", "ps"], Ok("told".into()))
                .on_run("docker", &["ps"], Ok("left to the context".into()))
                .on_run("docker", &["--host", "tcp://far:2376", "--config", "/private", "ps"], Ok("told".into()))
                .build();
            let found = docker_detector().detect(&runner, &TestEnvVars::new(Vec::<(&str, &str)>::new())).await.expect("the CLI answers");
            let engine = DockerEngine::of(&found.into_iter().fold(EnvironmentBag::new(), EnvironmentBag::with)).expect("an engine");
            let commands = engine.reached_by(Arc::new(runner));
            let run = |args: &'static [&'static str]| commands.run("docker", args, Path::new("/"), &ChannelLabel::Default);
            assert_eq!(run(&["ps"]).await.expect("ps"), if told { "told" } else { "left to the context" });
            assert_eq!(run(&["--config", "/private", "ps"]).await.expect("private"), "told");
        }
    }

    #[tokio::test]
    async fn docker_factory_succeeds_with_binary_in_bag() {
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("docker", "/usr/local/bin/docker"));
        let dir = tempfile::tempdir().expect("tempdir");
        let config = TestConfig::with_base(dir.path());
        let runner = Arc::new(DiscoveryMockRunner::builder().build());
        let result = DockerEnvironmentFactory::default().probe(&bag, &config, &ExecutionEnvironmentPath::new("/repo"), runner).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn docker_factory_succeeds_via_fallback_run() {
        let bag = EnvironmentBag::new(); // no binary in bag
        let dir = tempfile::tempdir().expect("tempdir");
        let config = TestConfig::with_base(dir.path());
        // Runner returns success for `docker --version`
        let runner = Arc::new(DiscoveryMockRunner::builder().on_run("docker", &["--version"], Ok("Docker version 24.0.0".into())).build());
        let result = DockerEnvironmentFactory::default().probe(&bag, &config, &ExecutionEnvironmentPath::new("/repo"), runner).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn docker_factory_fails_without_docker() {
        let bag = EnvironmentBag::new();
        let dir = tempfile::tempdir().expect("tempdir");
        let config = TestConfig::with_base(dir.path());
        // Runner returns error for `docker --version` — docker not available
        let runner =
            Arc::new(DiscoveryMockRunner::builder().on_run("docker", &["--version"], Err("docker: command not found".into())).build());
        let result = DockerEnvironmentFactory::default().probe(&bag, &config, &ExecutionEnvironmentPath::new("/repo"), runner).await;
        let unmet = result.err().expect("should fail without docker");
        assert!(unmet.contains(&UnmetRequirement::MissingBinary("docker".into())));
    }

    // An invalid [docker_vessels] leaves no Docker provider, so no vessel starts
    // outside the slice it names; a valid one keeps the provider available.
    #[tokio::test]
    async fn docker_factory_requires_valid_docker_vessels() {
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("docker", "/usr/local/bin/docker"));
        let dir = tempfile::tempdir().expect("tempdir");
        for (table, valid) in [
            ("slice = 'flotilla-crews.slice'\nmemory_ceiling_gib = 20\n", true),
            ("slice = 'flotilla-crews.slice'\n", false),
            ("slice = 'flotilla-crews'\nmemory_ceiling_gib = 20\n", false),
        ] {
            let config = TestConfig::with_base(dir.path()).with_docker_vessels(toml::from_str(table).expect("table"));
            let runner = Arc::new(DiscoveryMockRunner::builder().build());
            let result = DockerEnvironmentFactory::default().probe(&bag, &config, &ExecutionEnvironmentPath::new("/repo"), runner).await;
            match result {
                Ok(_) => assert!(valid, "{table} should be refused"),
                Err(unmet) => {
                    assert!(!valid, "{table} should be accepted");
                    assert!(matches!(unmet.as_slice(), [UnmetRequirement::MissingConfig(_)]), "{unmet:?}");
                }
            }
        }
    }

    #[tokio::test]
    async fn docker_factory_descriptor() {
        let desc = DockerEnvironmentFactory::default().descriptor();
        assert_eq!(desc.backend, "docker");
        assert_eq!(desc.implementation, "docker");
        assert_eq!(desc.display_name, "docker");
    }
}

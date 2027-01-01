//! Dummy fleet (#3206): fake crews, checkouts and change requests that run
//! through the normal provider seams, so the control plane can be driven to
//! `WORKLOAD.md` scale without containers, agents or forges.
//!
//! The composition root installs a [`DummyFleet`] into its discovery factories
//! when the daemon's `[dummy_fleet]` settings are present, and attaches it to
//! the daemon it built. Nothing in the controllers knows about it:
//!
//! - the dummy environment provider instance (in `flotilla-environment`)
//!   realises the Docker-kind environments of a host whose only per-vessel
//!   provider it is, and marks them as dummy environments; a cloud-sandbox
//!   instance realises cloud-sandbox kinds the same way, and tests act as
//!   either vendor through [`DummyFleet::vendor`];
//! - inside a dummy environment, discovery finds the dummy terminal pool, the
//!   dummy agent adapter and the dummy VCS, and no real tools;
//! - the dummy change-request tracker claims repositories on the dummy forge;
//! - with `[dummy_fleet.shared_forge]`, coders instead open change requests on
//!   a Forgejo forge every rehearsal host shares (#3374), which the ordinary
//!   Forgejo provider observes;
//! - what the fleet stands in for outlives the daemon process, as Docker, cleat
//!   and a forge do: the fleet keeps a state file in the daemon's state
//!   directory, and the next process's fleet restores its vendors' backings,
//!   sessions, crews, checkouts and change requests from it;
//! - the real change-request and VCS providers it keeps are wrapped read-only,
//!   and the daemon's outbound HTTP refuses writes, so stores naming real
//!   forges cannot be written through.

mod adapter;
pub mod catalog;
mod crew;
#[cfg(test)]
mod fake_daemon;
mod fleet;
mod forge;
mod guard;
mod link;
mod shared_forge;
mod stand_in;
mod state;
mod terminal;
mod vcs;

use std::sync::Arc;

use flotilla_discovery::DiscoveryRuntime;

pub use adapter::{DummyAgentAdapter, DUMMY_AGENT_ADAPTER, DUMMY_SCRIPT_ENV};
pub use crew::{CrewScript, CHILD_ANSWER, LAST_TURN_MARKER, SCRIPT_LINE_PREFIX};
pub use fleet::{DummyFleet, DummyFleetSnapshot, DummyVendor};
pub use flotilla_connector_dummy::VERSION as DUMMY_AGENT_VERSION;
pub use flotilla_environment::environment::dummy::{DUMMY_CREW_BINARY, DUMMY_ENVIRONMENT_INSTANCE, DUMMY_FLEET_ENV};
pub use forge::DummyChangeRequestTracker;
pub use state::STATE_FILE;
pub use terminal::{DummyTerminalPool, DUMMY_CLEAT_DAEMON, DUMMY_CLEAT_RUNTIME_ROOT, DUMMY_PRINTS, DUMMY_TERMINAL_POOL};
pub use vcs::DummyVcs;

impl DummyFleet {
    /// Add the dummy factories and make the real ones read-only. Forge and VCS
    /// factories go first so they claim their repositories and environments
    /// ahead of the real providers; each refuses everything outside the dummy fleet.
    pub fn install(self: &Arc<Self>, discovery: &mut DiscoveryRuntime) {
        discovery.http = Arc::new(guard::ReadOnlyHttp(Arc::clone(&discovery.http)));
        let factories = &mut discovery.factories;
        let host = self.forge.host();
        factories.change_requests = std::mem::take(&mut factories.change_requests)
            .into_iter()
            .map(|factory| guard::OffDummyForge::wrap(guard::GuardedFactory::wrap(factory, guard::ReadOnlyChangeRequests::guard), host))
            .collect();
        factories.issue_trackers =
            std::mem::take(&mut factories.issue_trackers).into_iter().map(|factory| guard::OffDummyForge::wrap(factory, host)).collect();
        factories.vcs = std::mem::take(&mut factories.vcs)
            .into_iter()
            .map(|factory| guard::GuardedFactory::wrap(factory, guard::NoPushVcs::guard))
            .collect();
        factories.environment_providers =
            std::mem::take(&mut factories.environment_providers).into_iter().map(stand_in::DockerStoodIn::wrap).collect();
        for vendor in &self.vendor.factories {
            factories.environment_providers.push(Box::new(vendor.clone()));
        }
        factories.change_requests.insert(0, Box::new(forge::DummyChangeRequestFactory { fleet: Arc::clone(self) }));
        factories.vcs.insert(0, Box::new(vcs::DummyVcsFactory { fleet: Arc::clone(self) }));
        factories.terminal_pools.push(Box::new(terminal::DummyTerminalPoolFactory { fleet: Arc::clone(self) }));
        factories.agent_adapters.push(Arc::new(adapter::DummyAgentAdapterFactory {
            long_runner_turns: self.config.agent.long_runner_turns,
            account_access: fleet::account_access(&self.config.agent),
        }));
    }
}

#[cfg(test)]
mod factory_identity_tests {
    use flotilla_config::{dummy_fleet::DummyFleetConfig, ConfigStore};
    use flotilla_discovery_api::{EnvironmentAssertion, EnvironmentBag, Factory, UnmetRequirement};
    use flotilla_environment::environment::dummy::DummyCommandRunner;
    use flotilla_paths::path_context::ExecutionEnvironmentPath;
    use flotilla_provider_runtime::CommandRunner;

    use super::*;

    // Missing and empty identities must be refused at discovery; otherwise
    // environment-scoped destruction cannot find the provider's artifacts.
    #[tokio::test]
    async fn terminal_and_vcs_factories_require_a_nonempty_environment_identity() {
        let fleet = DummyFleet::new(DummyFleetConfig::default());
        let terminal = terminal::DummyTerminalPoolFactory { fleet: Arc::clone(&fleet) };
        let vcs = vcs::DummyVcsFactory { fleet };
        let directory = tempfile::tempdir().expect("configuration");
        let config = ConfigStore::with_base(directory.path().to_path_buf());
        let root = ExecutionEnvironmentPath::new("/workspace");
        let runner: Arc<dyn CommandRunner> = Arc::new(DummyCommandRunner::default());
        for identity in [None, Some(""), Some("env-one")] {
            let mut bag = EnvironmentBag::new().with(EnvironmentAssertion::env_var(DUMMY_FLEET_ENV, "1"));
            if let Some(identity) = identity {
                bag = bag.with(EnvironmentAssertion::env_var("FLOTILLA_ENVIRONMENT_ID", identity));
            }
            let terminal_result = terminal.probe(&bag, &config, &root, Arc::clone(&runner)).await;
            let vcs_result = vcs.probe(&bag, &config, &root, Arc::clone(&runner)).await;
            if identity == Some("env-one") {
                assert!(terminal_result.is_ok());
                assert!(vcs_result.is_ok());
            } else {
                for errors in [terminal_result.err().expect("terminal refusal"), vcs_result.err().expect("VCS refusal")] {
                    assert!(matches!(errors.as_slice(), [UnmetRequirement::MissingEnvVar(name)] if name == "FLOTILLA_ENVIRONMENT_ID"));
                }
            }
        }
    }

    // Behaviour (#4853 D9): the dummy fleet's forge is the dummy change-request tracker's alone.
    // The real forge providers are never probed for it, so a Forgejo provider, which holds no
    // daemon identity there, reports no authentication failure for it. They still serve the
    // forge where its execution is overridden, and every other forge.
    #[tokio::test]
    async fn the_real_forge_providers_are_not_probed_for_the_dummy_forge() {
        let fleet = DummyFleet::new(DummyFleetConfig::default());
        let mut discovery = flotilla_discovery::DiscoveryRuntime::for_process();
        fleet.install(&mut discovery);
        let forge = catalog::forge(&fleet.config.forge_service_url);
        let (owner, name) = catalog::DUMMY_REPOSITORY.split_once('/').expect("owner/name");
        let dummy = EnvironmentBag::new()
            .with(EnvironmentAssertion::remote_host(forge.git_ssh_host.clone(), owner, name, "origin"))
            .with(EnvironmentAssertion::origin_forge(forge.clone()));
        let directory = tempfile::tempdir().expect("configuration");
        let config = ConfigStore::with_base(directory.path().to_path_buf());
        let root = ExecutionEnvironmentPath::new("/workspace");
        let runner: Arc<dyn CommandRunner> = Arc::new(DummyCommandRunner::default());
        let refused = |result: Result<(), Vec<UnmetRequirement>>| matches!(result.as_ref().map_err(Vec::as_slice), Err([UnmetRequirement::MissingRemoteHost(host)]) if host.contains("the dummy fleet's forge"));

        let mut change_requests = discovery.factories.change_requests.iter();
        let first = change_requests.next().expect("the dummy tracker");
        assert!(first.probe(&dummy, &config, &root, Arc::clone(&runner)).await.is_ok(), "the dummy tracker claims its forge");
        for factory in change_requests {
            let result = factory.probe(&dummy, &config, &root, Arc::clone(&runner)).await.map(drop);
            assert!(refused(result), "{} is kept off the dummy forge", factory.descriptor().implementation);
        }
        for factory in &discovery.factories.issue_trackers {
            let result = factory.probe(&dummy, &config, &root, Arc::clone(&runner)).await.map(drop);
            assert!(refused(result), "{} is kept off the dummy forge", factory.descriptor().implementation);
        }

        let overridden = dummy.clone().with(EnvironmentAssertion::ForgeOverride {
            binding: flotilla_config::forge_override::ForgeOverride::Forgejo {
                endpoint_url: "https://rehearsal.invalid/dummy".into(),
                token_path: "/nonexistent/token".into(),
                ca_path: None,
            },
        });
        let elsewhere = EnvironmentBag::new().with(EnvironmentAssertion::remote_host("forgejo.example", "team", "app", "origin"));
        for bag in [&overridden, &elsewhere] {
            for factory in &discovery.factories.issue_trackers {
                let result = factory.probe(bag, &config, &root, Arc::clone(&runner)).await.map(drop);
                assert!(!refused(result), "{} serves other forges", factory.descriptor().implementation);
            }
        }
    }
}

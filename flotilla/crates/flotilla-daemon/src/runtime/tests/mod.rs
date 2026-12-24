use flotilla_discovery_api::EnvironmentAssertion;
use flotilla_discovery_api::EnvironmentBag;
use flotilla_discovery_api::ProviderCategory;
use flotilla_discovery_api::ProviderDescriptor;
use flotilla_protocol::LifecycleReading;
use flotilla_resources::vessel_records::VesselRecords;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::Command as ProcessCommand,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use chrono::Utc;
use flotilla_admission::convoy_ensure::StandingConvoyBackingInspector;
use flotilla_agent::adapter::AgentAdapterRegistry;
use flotilla_change_request::ChangeRequestTracker;
use flotilla_config::ConfigStore;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_core::in_process::DEFAULT_PROVISIONING_NAMESPACE as NAMESPACE;
use flotilla_credentials::crew_git_identity_environment;
use flotilla_credentials::AgentMaterialRegistry;
use flotilla_credentials::CredentialRefreshError;
use flotilla_credentials::CredentialStore;
use flotilla_credentials::CONTAINER_CODEX_HOME;
use flotilla_credentials::FLOTILLA_SKILLS_DIR_ENV;
use flotilla_crew::convoy::ConvoyReconciler;
use flotilla_crew::reconcilers::vessel::VesselPlanning;
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_discovery::registry::ProviderRegistry;
use flotilla_discovery_testkit::fake_discovery_with_provider_set;
use flotilla_discovery_testkit::git_process_discovery;
use flotilla_discovery_testkit::DiscoveryMockRunner;
use flotilla_discovery_testkit::FakeChangeRequest;
use flotilla_discovery_testkit::FakeChangeRequestFactory;
use flotilla_discovery_testkit::FakeDiscoveryProviders;
use flotilla_discovery_testkit::FakeTerminalPool;
use flotilla_discovery_testkit::MergedPrProcessRunner;
use flotilla_discovery_testkit::TestEnvVars;
use flotilla_environment::environment::CreateOpts;
use flotilla_environment::environment::EnvironmentHandle;
use flotilla_environment::environment::EnvironmentProvider;
use flotilla_environment::environment::EnvironmentVariableUpdate;
use flotilla_environment::environment::PreparedEnvironmentAuth;
use flotilla_environment::environment::ProvisionedEnvironment;
use flotilla_environment::environment::ProvisionedMount;
use flotilla_paths::path_context::DaemonHostPath;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::ChangeRequest as ProviderChangeRequest;
use flotilla_protocol::{
    CanonicalHostId, Command, CommandAction, CommandValue, CrewCommandContext, DaemonEvent, EnvironmentId, HostName, HostSummary, ImageId,
    NodeId, PlacementDecision, PlacementTargetHost, TerminalStatus,
};
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandOutput;
use flotilla_provider_runtime::CommandRunner;
use flotilla_provider_runtime::EnvVars;
use flotilla_provider_runtime::ProcessCommandRunner;
use flotilla_provisioning::checkout_runtime::{
    ChangeRequestObservations, CheckoutControllerRuntime, CheckoutRemoval, CheckoutRemovalOutcome, RemovalOwner,
};
use flotilla_provisioning::engine::terminal_actuator::TerminalLiveness;
use flotilla_provisioning::reconcilers::{CloneRuntime, EnvironmentRuntime};
use flotilla_read_surface::ResourceReads;
use flotilla_replay_testkit::Masks;
use flotilla_replay_testkit::ReplayHttpClient;
use flotilla_replay_testkit::Session;
use flotilla_resources::environment_records::EnvironmentRecords;
use flotilla_resources::terminal_reads::{self, TerminalRead};
use flotilla_resources::terminal_records::{TerminalLaunchRequest, TerminalLaunchSource, TerminalRecord};
use flotilla_resources::{
    clone_key, Checkout, CheckoutSpec, CheckoutSpec as ResourceCheckoutSpec, CloneSpec, ConditionValue, Convoy, ConvoyEnsure,
    ConvoyEnsureSpec, ConvoyPhase, ConvoyProvisioningState, ConvoyRepositorySpec, ConvoySpec, ConvoyStatus, CredentialConsumer,
    CredentialLifecycle, CredentialPlacementRequirements, CredentialSource, CredentialSpec, CredentialSpecSpec, CrewSource, CrewSpec,
    EnvironmentSpec, Forge, ForgeSpec, FulfilmentFacts, FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, Host,
    HostDirectEnvironmentSpec, HostSpec, HostStatus, HostStatusPatch, InputMeta, ModelProbeState,
    ObservedCheckoutSpec as ResourceObservedCheckoutSpec, Repository, RepositoryKey, RepositorySpec, RepositoryTrust, Resource,
    ResourceError, Selector, TerminalAttentionState, TerminalBrief, VesselRequirement, WorkPhase, WorkflowTemplate, WorkflowTemplateSpec,
    CREDENTIAL_REFS_ENV, CREDENTIAL_REF_SESSION_TAG, CREDENTIAL_SCOPES_ENV, CREDENTIAL_SCOPES_SESSION_TAG, MANAGED_BY_LABEL,
};
use flotilla_store::kind_ports::{KindKeyed, KindListed};
// Some of these leave socket aliases and read-only trees, which a `tempfile` directory would not remove.
use flotilla_terminal::{
    ScreenActivity, TerminalEnvVars, TerminalPool, TerminalSession as ProviderTerminalSession, TerminalSessionLiveness, TerminalSessionTag,
};
use flotilla_test_support::TestDir as TempDir;
use futures::StreamExt;
use serde_json::json;
use tokio::sync::{Mutex, Notify, RwLock};

use super::{
    credentials::*, discovery::*, docker::*, environments::*, health::*, seed::*, tasks::*, terminal::*, test_git_repo::TestGitRepo, *,
};
use crate::{
    environment_tools::{
        tests::with_fourth_tool, EnvironmentToolProvisioner, CONTAINED_CARGO_SHIM_DIRECTORY, CONTAINED_CARGO_SHIM_PATH,
        CONTAINED_RUSTC_WRAPPER_PATH, ENVIRONMENT_CLEAT_GHOSTTY_LIBRARY_PATH, ENVIRONMENT_CLEAT_LIBRARY_DIR, ENVIRONMENT_CLEAT_PATH,
        ENVIRONMENT_CLEAT_RUNTIME_DIR, ENVIRONMENT_FLOTILLA_PATH, RUSTC_LINKER_WRAPPER,
    },
    resource_manifest::materialize_manifest_root,
    startup::{phase, test_support::GatedCredentialPreflight, PENDING_WARNING_THRESHOLD},
    supervisor::{ControllerSupervision, RestartBudgetExhausted},
};
use daemon_support::*;
use environment_support::*;
use launch_support::*;
use lifecycle_support::*;
use placement_support::*;
use recovery_scenario::*;
use terminal_support::*;

mod account_binding;
mod adopted_checkouts;
mod checkout_removal;
mod cleat_publications;
mod clone_credentials;
mod clone_reads;
mod convoy_lifecycle;
mod credential_delivery;
mod discovery;
mod docker;
#[cfg(unix)]
mod drydock_launch;
mod drydock_publication;
mod engine_turns;
mod environment_reads;
mod environments;
mod forge_identity;
mod front_door_publication;
mod health;
mod heartbeat;
mod issue_tracker_credentials;
mod memory_tests;
mod message;
mod periodic;
mod retention;
mod seed;
mod ssh_host_harness;
mod supervisor_turns;
mod tender_events;
mod terminal;
#[cfg(unix)]
mod vessel_agent;
mod vessel_seats;
mod work_credentials;

fn test_controller_vcs(runner: Arc<dyn CommandRunner>, checkout: &str) -> Arc<dyn flotilla_vcs::vcs::Vcs> {
    use flotilla_vcs::{
        providers::git_worktree::GitWorktreeStrategy,
        vcs::{FlotillaVcs, GitCheckoutStrategy},
    };
    Arc::new(FlotillaVcs::new(
        ExecutionEnvironmentPath::new(checkout),
        Arc::clone(&runner),
        GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new(".".into(), runner))),
    ))
}
mod daemon_support;

mod environment_support;

mod launch_support;

mod lifecycle_support;

mod placement_support;

mod recovery_scenario;

mod terminal_support;

mod vessel_support;

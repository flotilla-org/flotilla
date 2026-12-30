//! GitHub: the real providers over a `gh` that asks [`super::outside`], a project there, convoys on
//! its change requests, and a client with its issue list open.

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_config::dummy_fleet::DummyFleetConfig;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_discovery::DiscoveryRuntime;
use flotilla_discovery_api::detectors::{parse_first_dotted_version, CommandDetector};
use flotilla_dummy_fleet::{catalog::CrewMix, DummyFleet};
use flotilla_github_providers::factories::{change_request::GitHubChangeRequestFactory, issue_tracker::GitHubIssueProviderFactory};
use flotilla_protocol::{
    commands::CommandValue, versions::RESOURCE_API_VERSION, CommandAction, ConvoyContinuation, QueryCursor, QueryId, QueryScope,
    WaitSubscriptionRequest,
};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, ProcessCommandRunner};
use flotilla_resources::{ProjectRepositorySpec, ProjectSpec, Repository, RepositorySpec};
use serde_json::json;
use tokio_util::task::AbortOnDropHandle;

use super::{relay::Run, script};
use crate::{env_or, Operator, NAMESPACE};

pub(crate) const OWNER: &str = "flotilla-load";
pub(crate) const NAME: &str = "flotilla";
/// A page of them all is 2 MB.
pub(super) const PULLS: u64 = 100;
const PROJECT: &str = "load-github";

/// Installs GitHub's providers over a `gh` that prints what the process outside answers.
pub(super) fn install(discovery: &mut DiscoveryRuntime, directory: &Path) {
    let gh = directory.join("gh");
    let socket = directory.join("gh.sock");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\0' \"$@\" | curl -s --fail-with-body --unix-socket '{}' -H 'Expect:' --data-binary @- http://gh/ || exit 1\n",
        socket.display()
    );
    std::fs::write(&gh, script).expect("gh");
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).expect("gh");
    discovery.runner = Arc::new(Host { gh, inner: Arc::clone(&discovery.runner) });
    discovery.observation_credentials = Default::default();
    let detectors = Arc::get_mut(&mut discovery.host_detectors).expect("unshared detectors");
    detectors.push(Box::new(CommandDetector::new("gh", &["--version"], parse_first_dotted_version)));
    discovery.factories.change_requests.push(Box::new(GitHubChangeRequestFactory::default()));
    discovery.factories.issue_trackers.push(Box::new(GitHubIssueProviderFactory::default()));
}

/// Has a dummy VCS clone the GitHub repository too, since the dummy fleet's own clones only what is
/// on its forge. It goes after that one, which claims whatever is inside a dummy vessel.
pub(super) fn install_vcs(discovery: &mut DiscoveryRuntime) {
    let forge_service_url = "https://github.com".to_owned();
    let mut of_github = DiscoveryRuntime::for_process();
    DummyFleet::new(DummyFleetConfig { forge_service_url, ..DummyFleetConfig::default() }).install(&mut of_github);
    discovery.factories.vcs.insert(1, of_github.factories.vcs.remove(0));
}

/// The host's commands, `gh` a process as it is on a host.
struct Host {
    gh: PathBuf,
    inner: Arc<dyn CommandRunner>,
}

impl Host {
    fn of(&self, cmd: &str) -> (&dyn CommandRunner, String) {
        match cmd {
            "gh" => (&ProcessCommandRunner, self.gh.display().to_string()),
            _ => (&*self.inner, cmd.to_owned()),
        }
    }
}

#[async_trait]
impl CommandRunner for Host {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let (runner, cmd) = self.of(cmd);
        runner.run(&cmd, args, cwd, label).await
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        let (runner, cmd) = self.of(cmd);
        runner.run_output(&cmd, args, cwd, label).await
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        let (runner, cmd) = self.of(cmd);
        runner.exists(&cmd, args).await
    }
}

/// Declares the project, and waits until its repository has been read.
pub(super) async fn declare(daemon: &Arc<InProcessDaemon>, operator: &Operator) {
    let repository = RepositorySpec::remote(format!("https://github.com/{OWNER}/{NAME}")).expect("a GitHub repository");
    let key = repository.key();
    let project = ProjectSpec::builder()
        .display_name(PROJECT.into())
        .default_workflow_ref(CrewMix::LongRunner.workflow_name().into())
        .repositories(vec![ProjectRepositorySpec::builder().repo(key.clone()).build()])
        .build();
    let documents = [
        ("Project", PROJECT.to_owned(), serde_json::to_value(&project)),
        ("Repository", key.to_string(), serde_json::to_value(&repository)),
    ];
    for (kind, name, spec) in documents {
        let metadata = json!({ "name": name, "namespace": NAMESPACE });
        let document = json!({ "apiVersion": format!("flotilla.work/{RESOURCE_API_VERSION}"), "kind": kind, "metadata": metadata, "spec": spec.expect("a spec") });
        let applied = operator.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(matches!(applied, Ok(CommandValue::ResourceObject(_))), "apply the GitHub {kind}: {applied:?}");
    }
    let repositories = daemon.resource_reads().keyed::<Repository>();
    let read = async {
        while repositories.get(NAMESPACE, &key.to_string()).await.ok().and_then(|found| found.status?.default_branch).is_none() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), read).await.expect("the GitHub repository's default branch");
}

/// Keeps the project's issues open, as a person's list does.
pub(super) fn watch_issues(daemon: Arc<InProcessDaemon>) -> AbortOnDropHandle<()> {
    AbortOnDropHandle::new(tokio::spawn(async move {
        let client = uuid::Uuid::new_v4();
        let _subscription = daemon.query_subscription(client);
        let query = QueryId::Issues { scope: QueryScope::new(NAMESPACE, PROJECT), search: None, label: None };
        let mut events = daemon.subscribe();
        drop(daemon.subscribe_queries(client, &[QueryCursor { query, since: None }]).await.expect("the issues"));
        while !matches!(events.recv().await, Err(tokio::sync::broadcast::error::RecvError::Closed)) {}
    }))
}

/// Follows the issues the script changes, as `flotilla wait` does: for one to be updated in a century
/// when none will be, so that no wait ends.
pub(super) async fn wait_on_issues(daemon: &InProcessDaemon) {
    let first = env_or("FLOTILLA_LOAD_PULLS", PULLS) + 1;
    for number in first..first + script::ISSUES {
        let leaf = format!("issue/github.com/{OWNER}/{NAME}/{number} .updated-at > 2126-01-01T00:00:00Z").parse().expect("a condition");
        let wait = WaitSubscriptionRequest { namespace: NAMESPACE.into(), leaves: vec![leaf], freshness_demand: None };
        daemon.subscribe_wait(uuid::Uuid::new_v4(), wait).await.expect("a wait");
    }
}

/// Which change request the next convoy is on: each in turn. The script's first convoys each work on
/// a branch it opens one from.
#[derive(Default)]
pub(super) struct Convoys(AtomicU64);

impl Convoys {
    pub(super) fn on_a_change_request(&self, mut start: CommandAction) -> CommandAction {
        if let CommandAction::ConvoyStart { intent } = &mut start {
            let opened = if Run::chosen().is_some() { script::OPENED } else { 0 };
            let nth = self.0.fetch_add(1, Ordering::Relaxed);
            intent.project_ref = PROJECT.into();
            if nth < opened {
                intent.branch = Some(script::opened_branch(nth + 1));
                return start;
            }
            let number = (nth - opened) % env_or("FLOTILLA_LOAD_PULLS", PULLS) + 1;
            intent.branch = None;
            intent.continuation = Some(ConvoyContinuation::ChangeRequest(number.to_string()));
        }
        start
    }
}

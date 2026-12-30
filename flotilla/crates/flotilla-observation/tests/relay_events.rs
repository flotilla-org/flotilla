//! What the observers do with a relay's events, through their public interface: the real GitHub
//! provider over a stand-in for the `gh` process, on stepped time.
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_address::{Address, Forge};
use flotilla_change_request::{observation::ChangeRequestKey, ChangeRequestTracker, MergeCheck, NoMergeCheck};
use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_forge_github::{github::GhApiClient, github_poll::ForgeCache};
use flotilla_github_providers::change_request::GitHubChangeRequest;
use flotilla_observation::{
    change_request_observer::{ChangeRequestObserverReads, ChangeRequestRefreshCadence, ChangeRequestRefresher},
    sources::{ChangeRequestQueryPort, ChangeRequestSourceReads, ProviderChangeRequestObservationSource},
};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner};
use flotilla_resources::{ChangeRequest, ChangeRequestStatus, InputMeta, ObservedChecks, Repository, RepositorySpec};
use serde_json::{json, Value};

const NS: &str = "ops";
const REPOSITORY: &str = "org/repo";

/// One pull request as GitHub has it.
#[derive(Clone)]
struct Pull {
    head: String,
    /// Its one check's conclusion.
    check: &'static str,
    updates: usize,
}

/// GitHub at the `gh` process boundary, with every call made to it.
#[derive(Default)]
struct GitHub {
    pulls: Mutex<BTreeMap<u64, Pull>>,
    calls: Mutex<Vec<String>>,
}

impl GitHub {
    fn with_pulls(numbers: impl IntoIterator<Item = u64>) -> Arc<Self> {
        let pull = |number| (number, Pull { head: format!("{number}-head"), check: "SUCCESS", updates: 0 });
        Arc::new(Self { pulls: Mutex::new(numbers.into_iter().map(pull).collect()), ..Default::default() })
    }

    fn change(&self, number: u64, change: impl FnOnce(&mut Pull)) {
        let mut pulls = self.pulls.lock().expect("pulls");
        change(pulls.get_mut(&number).expect("the pull request"));
    }

    fn pull_of_head(&self, head: &str) -> Pull {
        self.pulls.lock().expect("pulls").values().find(|pull| pull.head == head).expect("a head's pull request").clone()
    }

    fn rest(&self, path: &str) -> Value {
        if let Some(number) = path.strip_prefix("pulls/") {
            let pull = self.pulls.lock().expect("pulls")[&number.parse::<u64>().expect("a number")].clone();
            return json!({"updated_at": pull.updates.to_string(), "head": {"sha": pull.head}});
        }
        let (head, reply) = path.strip_prefix("commits/").and_then(|path| path.split_once('/')).expect("a commit's reply");
        let pull = self.pull_of_head(head);
        if reply == "status" {
            json!({"statuses": []})
        } else {
            json!({"check_runs": [{"conclusion": pull.check}]})
        }
    }

    fn graphql(&self, query: &str) -> Value {
        let pulls = self.pulls.lock().expect("pulls");
        let mut repository = serde_json::Map::new();
        for part in query.split("pullRequest(number:").skip(1) {
            let number: u64 = part.split(')').next().and_then(|number| number.parse().ok()).expect("a number");
            let pull = &pulls[&number];
            let page = json!({"hasNextPage": false, "endCursor": null});
            let contexts = json!({"nodes": [{"databaseId": 1, "name": "ci", "status": "COMPLETED", "conclusion": pull.check}], "pageInfo": page});
            let commit = json!({"oid": pull.head, "committedDate": "2026-12-01T00:00:00Z", "statusCheckRollup": {"contexts": contexts}});
            let answer = json!({
                "title": format!("Pull {number}"), "state": "OPEN", "isDraft": false, "headRefOid": pull.head, "mergeable": "MERGEABLE",
                "commits": {"nodes": [{"commit": commit}]},
            });
            repository.insert(format!("pr{number}"), answer);
        }
        json!({"data": {"repository": repository}})
    }
}

#[async_trait]
impl CommandRunner for GitHub {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(cmd, args, cwd, label).await.map(|output| output.stdout)
    }

    async fn run_output(&self, _: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        let body = if args[1] == "graphql" {
            self.calls.lock().expect("calls").push(args[4].to_owned());
            self.graphql(args[4])
        } else {
            let path = args[2].strip_prefix("repos/org/repo/").expect("this repository");
            self.calls.lock().expect("calls").push(path.to_owned());
            self.rest(path)
        };
        Ok(CommandOutput { stdout: format!("HTTP/2 200 OK\r\n\r\n{body}"), stderr: String::new(), exit_code: Some(0) })
    }

    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        true
    }
}

/// This host's provider of the repository, made anew for each read over what the host holds.
struct Provider {
    github: Arc<GitHub>,
    cache: ForgeCache,
}

#[async_trait]
impl ChangeRequestQueryPort for Provider {
    async fn discover_repository_change_request(&self, _: &str, _: &RepositorySpec) -> Result<Arc<dyn ChangeRequestTracker>, String> {
        let api = GhApiClient::new(self.github.clone()).with_persistence(self.cache.rest.clone());
        let provider = GitHubChangeRequest::new("github".into(), REPOSITORY.into(), Arc::new(api), self.github.clone());
        Ok(Arc::new(provider.with_polls(self.cache.polls.clone())))
    }

    fn merge_check(&self, _: &RepositorySpec) -> Arc<dyn MergeCheck> {
        Arc::new(NoMergeCheck)
    }
}

/// A host that observes the repository on GitHub.
struct Observing {
    home: EngineHome,
    observer: ChangeRequestRefresher,
    _state: tempfile::TempDir,
}

impl Observing {
    async fn start(github: &Arc<GitHub>) -> Self {
        let home = EngineHome::open_in("node", NS);
        let repository = RepositorySpec::remote(format!("https://github.com/{REPOSITORY}")).expect("a repository");
        let meta = InputMeta::builder().name(repository.key().to_string()).build();
        home.keyed::<Repository>().create(NS, &meta, repository).await.expect("the repository");
        let state = tempfile::tempdir().expect("state directory");
        let reads = ChangeRequestSourceReads {
            change_requests: home.listed(),
            repositories: home.listed(),
            convoys: Arc::clone(home.convoys.reads()),
            forges: home.listed(),
            credentials: home.listed(),
        };
        let provider = Provider { github: github.clone(), cache: ForgeCache::under(state.path()) };
        let source = Arc::new(ProviderChangeRequestObservationSource::new(reads, Arc::new(provider)));
        let reads = ChangeRequestObserverReads {
            namespace: NS.into(),
            change_requests: home.listed(),
            convoys: Arc::clone(home.convoys.reads()),
            ownership: home.engine.source_ownership(),
        };
        let observer = ChangeRequestRefresher::new(reads, "node".into(), source, ChangeRequestRefreshCadence::default());
        Self { home, observer, _state: state }
    }

    async fn follow(&self, numbers: impl IntoIterator<Item = u64>) {
        for number in numbers {
            let key = ChangeRequestKey::new(NS, address(number)).expect("a key");
            self.observer.demand(uuid::Uuid::new_v4(), key, None).await.expect("followed");
        }
    }

    /// What this host holds of pull request `number`.
    async fn held(&self, number: u64) -> ChangeRequestStatus {
        let name = flotilla_resources::address::record_name(&address(number)).expect("a record name");
        self.home.keyed::<ChangeRequest>().get(NS, &name).await.expect("a record").status.expect("observed")
    }
}

fn address(number: u64) -> Address {
    Address::change_request(&Forge::github(), REPOSITORY, number).expect("an address")
}

// Behaviour: what is held of a pull request after an event about it was read after the event
// arrived, however lately the pull request was read before it.
#[tokio::test(start_paused = true)]
async fn an_event_is_answered_with_what_was_read_after_it() {
    let github = GitHub::with_pulls([1, 2]);
    let host = Observing::start(&github).await;
    host.observer.set_relay_healthy(true);
    host.follow([1, 2]).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(host.held(1).await.checks.value, Some(ObservedChecks::Pass));

    github.change(1, |pull| pull.check = "FAILURE");
    host.observer.refresh_hint(&address(1)).await.expect("the event is taken");
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(host.held(1).await.checks.value, Some(ObservedChecks::Fail), "the red check the event was about");
}

//! What the observers do with a relay's events and crews' submissions, through their public interface: the real GitHub
//! provider over a stand-in for the `gh` process, on stepped time.
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Once,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_address::{Address, Forge};
use flotilla_change_request::{observation::ChangeRequestKey, ChangeRequestTracker, MergeCheck, NoMergeCheck};
use flotilla_engine_convoys_testkit::{single_agent, EngineHome};
use flotilla_forge_github::{
    forge_budget::{BudgetedRunner, ForgeBudgets},
    github::GhApiClient,
    github_poll::ForgeCache,
};
use flotilla_github_providers::{change_request::GitHubChangeRequest, issue_tracker::GitHubIssueProvider};
use flotilla_issue_tracker::IssueProvider;
use flotilla_observation::{
    change_request_observer::{BranchProbe, ChangeRequestObserverReads, ChangeRequestRefreshCadence, ChangeRequestRefresher, RequestCrews},
    forge_events::{ChangedPart, ForgeEvent, ForgeEvents},
    forge_observation::{ForgeReads, ObservedIssueProvider},
    issue_observer::{IssueKey, IssueObserverReads, IssueRefreshCadence, IssueRefresher},
    sources::{
        ChangeRequestQueryPort, ChangeRequestSourceReads, IssueQueryPort, ProviderChangeRequestObservationSource,
        ProviderIssueObservationSource,
    },
};
use flotilla_protocol::{IssueSource, RepositoryKey};
use flotilla_provider_runtime::{forge_calls, ChannelLabel, CommandOutput, CommandRunner};
use flotilla_resources::{
    convoy::engine::Actor,
    promises::{PromiseKind, PromiseOperation, PromiseSource, Submission},
    ChangeRequest, ChangeRequestStatus, ConvoyRepositorySpec, ConvoySpec, InputMeta, Issue, ObservedChangeRequestState, ObservedChecks,
    ObservedIssueState, ObservedReviewDecision, Repository, RepositorySpec,
};
use serde_json::{json, Value};
use tokio_util::task::AbortOnDropHandle;

const NS: &str = "ops";
const REPOSITORY: &str = "org/repo";
const OTHER: &str = "org/other";

/// One pull request as GitHub has it.
#[derive(Clone)]
struct Pull {
    head: String,
    /// Its one check's conclusion.
    check: &'static str,
    state: &'static str,
    review: Option<&'static str>,
    updates: usize,
}

/// One issue as GitHub has it.
#[derive(Clone)]
struct IssueHeld {
    state: &'static str,
}

/// GitHub at the `gh` process boundary, with every call made to it.
#[derive(Default)]
struct GitHub {
    pulls: Mutex<BTreeMap<u64, Pull>>,
    issues: Mutex<BTreeMap<u64, IssueHeld>>,
    /// How long GitHub takes to answer.
    latency: Mutex<Duration>,
    /// GitHub can't be reached.
    away: AtomicBool,
    calls: Mutex<Vec<String>>,
}

impl GitHub {
    fn with_pulls(numbers: impl IntoIterator<Item = u64>) -> Arc<Self> {
        let pull = |number| (number, Pull { head: format!("{number}-head"), check: "SUCCESS", state: "OPEN", review: None, updates: 0 });
        Arc::new(Self { pulls: Mutex::new(numbers.into_iter().map(pull).collect()), ..Default::default() })
    }

    fn change(&self, number: u64, change: impl FnOnce(&mut Pull)) {
        let mut pulls = self.pulls.lock().expect("pulls");
        let pull = pulls.get_mut(&number).expect("the pull request");
        change(pull);
        pull.updates += 1;
    }

    /// The calls made since they were last taken.
    fn take_calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().expect("calls"))
    }

    fn pull_of_head(&self, head: &str) -> Pull {
        self.pulls.lock().expect("pulls").values().find(|pull| pull.head == head).expect("a head's pull request").clone()
    }

    fn rest(&self, path: &str) -> Value {
        if let Some(number) = path.strip_prefix("pulls/") {
            let pull = self.pulls.lock().expect("pulls")[&number.parse::<u64>().expect("a number")].clone();
            return json!({"updated_at": pull.updates.to_string(), "head": {"sha": pull.head}});
        }
        if let Some(number) = path.strip_prefix("issues/") {
            let issue = self.issues.lock().expect("issues")[&number.parse::<u64>().expect("a number")].clone();
            return json!({"number": number.parse::<u64>().expect("a number"), "title": "Issue", "state": issue.state, "labels": [], "assignees": [],
                "updated_at": "2026-12-01T00:00:00Z", "html_url": "https://github.com/org/repo/issues/1", "body": ""});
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
            let contexts =
                json!({"nodes": [{"databaseId": 1, "name": "ci", "status": "COMPLETED", "conclusion": pull.check}], "pageInfo": page});
            let commit = json!({"oid": pull.head, "committedDate": "2026-12-01T00:00:00Z", "statusCheckRollup": {"contexts": contexts}});
            let answer = json!({
                "title": format!("Pull {number}"), "state": pull.state, "isDraft": false, "headRefOid": pull.head, "mergeable": "MERGEABLE", "reviewDecision": pull.review,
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
        if self.away.load(Ordering::SeqCst) {
            return Err("could not resolve host: api.github.com".into());
        }
        // GitHub answers with what it held when it was asked.
        let body = if args[1] == "graphql" {
            self.calls.lock().expect("calls").push(args[4].to_owned());
            self.graphql(args[4])
        } else {
            let path = args[2].splitn(4, '/').nth(3).expect("a repository's path");
            self.calls.lock().expect("calls").push(args[2].to_owned());
            self.rest(path)
        };
        let latency = *self.latency.lock().expect("latency");
        tokio::time::sleep(latency).await;
        Ok(CommandOutput { stdout: format!("HTTP/2 200 OK\r\n\r\n{body}"), stderr: String::new(), exit_code: Some(0) })
    }

    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        true
    }
}

/// This host's provider of the repository, made anew for each read over what the host holds.
struct Provider {
    runner: Arc<dyn CommandRunner>,
    cache: ForgeCache,
    issues: Arc<dyn IssueProvider>,
}

#[async_trait]
impl ChangeRequestQueryPort for Provider {
    async fn discover_repository_change_request(
        &self,
        _: &str,
        repository: &RepositorySpec,
    ) -> Result<Arc<dyn ChangeRequestTracker>, String> {
        let api = GhApiClient::new(self.runner.clone()).with_persistence(self.cache.rest.clone());
        let scope = [REPOSITORY, OTHER].into_iter().find(|scope| repository.remotes().iter().any(|remote| remote.ends_with(scope)));
        let provider = GitHubChangeRequest::new("github".into(), scope.expect("a repository").into(), Arc::new(api), self.runner.clone());
        Ok(Arc::new(provider.with_polls(self.cache.polls.clone())))
    }

    fn merge_check(&self, _: &RepositorySpec) -> Arc<dyn MergeCheck> {
        Arc::new(NoMergeCheck)
    }
}

#[async_trait]
impl IssueQueryPort for Provider {
    async fn provider_for_source(&self, _: &IssueSource) -> Result<Arc<dyn IssueProvider>, String> {
        Ok(self.issues.clone())
    }
}

/// The branches looked up on GitHub, each of which is found to have none.
#[derive(Default)]
struct Lookups(Mutex<Vec<(String, String)>>);

#[async_trait]
impl BranchProbe for Lookups {
    async fn probe(&self, repository: &Address, branch: &str) -> Result<(), String> {
        self.0.lock().expect("lookups").push((repository.to_string(), branch.to_owned()));
        Ok(())
    }
}

/// A host that observes the repositories on GitHub.
struct Observing {
    home: EngineHome,
    observer: ChangeRequestRefresher,
    issues: IssueRefresher,
    events: ForgeEvents,
    _state: tempfile::TempDir,
}

impl Observing {
    async fn start(github: &Arc<GitHub>) -> Self {
        Self::start_over(github.clone()).await
    }

    async fn start_over(runner: Arc<dyn CommandRunner>) -> Self {
        // A call's caller is the span it is made in, and there are none without a subscriber. This
        // process has these tests alone.
        static SPANS: Once = Once::new();
        SPANS.call_once(|| tracing::subscriber::set_global_default(tracing_subscriber::registry()).expect("the only subscriber"));
        let home = EngineHome::open_in("node", NS);
        for repository in [REPOSITORY, OTHER] {
            let repository = RepositorySpec::remote(format!("https://github.com/{repository}")).expect("a repository");
            let meta = InputMeta::builder().name(repository.key().to_string()).build();
            home.keyed::<Repository>().create(NS, &meta, repository).await.expect("the repository");
        }
        let state = tempfile::tempdir().expect("state directory");
        let crews = Arc::<RequestCrews>::default();
        let reads = ChangeRequestSourceReads {
            change_requests: home.listed(),
            repositories: home.listed(),
            crews: Arc::clone(&crews),
            credentials: home.listed(),
        };
        let ownership = home.engine.source_ownership();
        let issues = ObservedIssueProvider {
            inner: Arc::new(GitHubIssueProvider::new(Arc::new(GhApiClient::new(runner.clone())), runner.clone(), Path::new("/"))),
            reads: ForgeReads::new(ownership.clone(), NS.into()),
        };
        let provider = Arc::new(Provider { runner, cache: ForgeCache::under(state.path()), issues: Arc::new(issues) });
        let source = Arc::new(ProviderChangeRequestObservationSource::new(reads, provider.clone()));
        let reads = ChangeRequestObserverReads {
            namespace: NS.into(),
            change_requests: home.listed(),
            convoys: Arc::clone(home.convoys.reads()),
            ownership: ownership.clone(),
            crews,
        };
        let observer = ChangeRequestRefresher::new(reads, "node".into(), source, ChangeRequestRefreshCadence::default());
        let source =
            ProviderIssueObservationSource { forges: home.listed(), convoys: Arc::clone(home.convoys.reads()), query_port: provider };
        let reads = IssueObserverReads { namespace: NS.into(), issues: home.listed(), ownership };
        let issues = IssueRefresher::new(reads, "node".into(), Arc::new(source), IssueRefreshCadence::default());
        let events = ForgeEvents::new(observer.clone(), issues.clone());
        Self { home, observer, issues, events, _state: state }
    }

    /// An event about pull request `number` of the repository.
    async fn event(&self, number: u64, changed: ChangedPart) {
        self.events.arrived(&ForgeEvent { subject: address(number), changed, head_branch: None }).await;
    }

    async fn follow_other(&self, number: u64) {
        let subject = Address::change_request(&Forge::github(), OTHER, number).expect("an address");
        let key = ChangeRequestKey::new(NS, subject).expect("a key");
        self.observer.demand(uuid::Uuid::new_v4(), key, None).await.expect("followed");
    }

    /// How long until `noticed` is what this host holds, from now.
    async fn until(&self, number: u64, noticed: impl Fn(&ChangeRequestStatus) -> bool) -> Duration {
        let from = tokio::time::Instant::now();
        while !noticed(&self.held(number).await) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        from.elapsed()
    }

    async fn follow(&self, numbers: impl IntoIterator<Item = u64>) {
        for number in numbers {
            let key = ChangeRequestKey::new(NS, address(number)).expect("a key");
            self.observer.demand(uuid::Uuid::new_v4(), key, None).await.expect("followed");
        }
    }

    /// Starts a convoy and follows what convoys want from here on.
    async fn convoy(&self) -> (String, AbortOnDropHandle<()>) {
        self.observer.install_lifecycle_reads(Arc::clone(self.home.convoys.reads())).expect("the convoys");
        let repository = ConvoyRepositorySpec {
            url: format!("https://github.com/{REPOSITORY}"),
            repo_ref: RepositoryKey("repo".into()),
            source_ref: "main".into(),
            target_ref: "main".into(),
            workspace_slug: "repo".into(),
            subpaths: Vec::new(),
        };
        let convoy = ConvoySpec::builder().workflow_ref("dev".into()).project_ref("p".into()).role("work".into());
        let convoy = convoy.r#ref("feature/work".into()).repositories(vec![repository]).build();
        let launch = self.home.admit("work", convoy, single_agent("coder")).await;
        let watching = self.observer.clone();
        let watch = tokio::spawn(async move { watching.watch_convoy_demands(NS).await });
        // The convoys are listed before any submission.
        tokio::time::sleep(Duration::from_secs(1)).await;
        (launch, AbortOnDropHandle::new(watch))
    }

    /// The crew of `launch` submits pull request `number`, as `flotilla crew submit` records it.
    async fn submit(&self, launch: &str, number: u64) {
        let submission = Submission {
            reference: format!("https://github.com/{REPOSITORY}/pull/{number}"),
            metadata: BTreeMap::new(),
            submitted_at: Some(flotilla_resources::clock::now()),
            verdict: None,
        };
        let submit =
            PromiseOperation::Submit { id: format!("pr-{number}"), kind: PromiseKind::Pr, source: PromiseSource::Crew, submission };
        let convoy = self.home.convoy(launch).launch;
        self.home.convoys.path().promise(&convoy, "work", "coder", &submit, Actor::Crew).await.expect("submitted");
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

/// Enough for an event to be answered, and too little for the regular check.
const ANSWERED: Duration = Duration::from_secs(15);

// Behaviour: what is held of a pull request after an event about it was read after the event
// arrived, however lately the pull request was read before it.
#[tokio::test(start_paused = true)]
async fn an_event_is_answered_with_what_was_read_after_it() {
    let github = GitHub::with_pulls([1, 2]);
    let host = Observing::start(&github).await;
    host.follow([1, 2]).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(host.held(1).await.checks.value, Some(ObservedChecks::Pass));

    github.change(1, |pull| pull.check = "FAILURE");
    host.event(1, ChangedPart::Checks).await;
    tokio::time::sleep(ANSWERED).await;
    assert_eq!(host.held(1).await.checks.value, Some(ObservedChecks::Fail), "the red check the event was about");
}

// Behaviour: an event that arrives while its pull request is being read is not answered by that
// read, which may have asked before the change.
#[tokio::test(start_paused = true)]
async fn an_event_during_a_read_is_answered_by_another() {
    let github = GitHub::with_pulls([1]);
    let host = Observing::start(&github).await;
    host.follow([1]).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    *github.latency.lock().expect("latency") = Duration::from_secs(4);
    github.take_calls();
    host.event(1, ChangedPart::Checks).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(github.take_calls().len(), 1, "the event's read is running");

    github.change(1, |pull| pull.check = "FAILURE");
    host.event(1, ChangedPart::Checks).await;
    tokio::time::sleep(ANSWERED).await;
    assert_eq!(host.held(1).await.checks.value, Some(ObservedChecks::Fail));
}

// Behaviour: an event reads its own pull request alone, and only what its kind can have changed.
// What was not read keeps the time it was read before.
#[tokio::test(start_paused = true)]
async fn an_event_reads_only_what_it_can_have_changed() {
    let github = GitHub::with_pulls([1, 2]);
    let host = Observing::start(&github).await;
    host.follow([1, 2]).await;
    tokio::time::sleep(Duration::from_secs(30)).await;
    let before = host.held(1).await;
    github.take_calls();

    host.event(1, ChangedPart::Checks).await;
    tokio::time::sleep(ANSWERED).await;
    let calls = github.take_calls();
    let [query] = calls.as_slice() else { panic!("one read: {calls:?}") };
    assert!(query.contains("pullRequest(number:1)") && !query.contains("pullRequest(number:2)"), "{query}");
    assert!(query.contains("statusCheckRollup") && !query.contains("reviews(") && !query.contains("comments("), "{query}");
    let after = host.held(1).await;
    assert!(after.checks.observed_at > before.checks.observed_at, "the checks were read again");
    let moved = after.mergeable.observed_at - before.mergeable.observed_at;
    assert!(moved.abs() < chrono::Duration::milliseconds(1), "and nothing says the rest was: {moved}");

    github.change(1, |pull| pull.review = Some("CHANGES_REQUESTED"));
    host.event(1, ChangedPart::Reviews).await;
    tokio::time::sleep(ANSWERED).await;
    let calls = github.take_calls();
    let [query] = calls.as_slice() else { panic!("one read: {calls:?}") };
    assert!(query.contains("reviews(") && !query.contains("statusCheckRollup"), "{query}");
    let held = host.held(1).await;
    assert_eq!(held.review_decision.value, Some(ObservedReviewDecision::ChangesRequested));
    assert_eq!(held.checks.value, Some(ObservedChecks::Pass), "the checks held stay");
}

// Behaviour: a part read at another head is not laid over what was held of the last one.
#[tokio::test(start_paused = true)]
async fn an_event_at_a_new_head_reads_the_pull_request_whole() {
    let github = GitHub::with_pulls([1]);
    let host = Observing::start(&github).await;
    host.follow([1]).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    github.change(1, |pull| (pull.head, pull.review) = ("pushed".into(), Some("APPROVED")));
    host.event(1, ChangedPart::Checks).await;
    tokio::time::sleep(ANSWERED).await;
    let held = host.held(1).await;
    assert_eq!(held.head_sha.value.as_deref(), Some("pushed"));
    assert_eq!(held.review_decision.value, Some(ObservedReviewDecision::Approved));
}

// Behaviour: events that arrive while a read waits or runs are answered together, by one read
// after the last of them. Fifty check events over half a minute, on one of ten pull requests
// followed, cost one call for each ten seconds they are spread over, and none for the other nine.
#[tokio::test(start_paused = true)]
async fn a_burst_of_check_events_makes_a_handful_of_calls() {
    let github = GitHub::with_pulls(1..=10);
    let host = Observing::start(&github).await;
    host.follow(1..=10).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    github.take_calls();

    for _ in 0..50 {
        host.event(1, ChangedPart::Checks).await;
    }
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(github.take_calls().len(), 1, "fifty at once are answered together");

    for _ in 0..49 {
        host.event(1, ChangedPart::Checks).await;
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    github.change(1, |pull| pull.check = "FAILURE");
    host.event(1, ChangedPart::Checks).await;
    tokio::time::sleep(Duration::from_secs(20)).await;
    let calls = github.take_calls();
    assert_eq!(calls.len(), 4, "fifty over half a minute: {calls:?}");
    assert!(calls.iter().all(|query| query.matches("pullRequest(").count() == 1 && query.contains("pullRequest(number:1)")));
    assert_eq!(host.held(1).await.checks.value, Some(ObservedChecks::Fail), "the last event was answered too");
}

// Behaviour: a pull request nobody follows is found by its first event when it is from a branch a
// convoy works on, and one from another branch costs nothing.
#[tokio::test(start_paused = true)]
async fn a_new_pull_request_on_a_convoys_branch_is_looked_up_at_its_event() {
    let github = GitHub::with_pulls([]);
    let host = Observing::start(&github).await;
    let lookups = Arc::new(Lookups::default());
    host.observer.install_branch_probe(lookups.clone()).expect("the lookup");
    let (_, _watch) = host.convoy().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let made = || std::mem::take(&mut *lookups.0.lock().expect("lookups"));
    let branch = ("forge:github/repo:org%2Frepo".to_owned(), "feature/work".to_owned());
    assert_eq!(made(), std::slice::from_ref(&branch), "nothing was found when the convoy started");

    let opened = |branch: &str| ForgeEvent { subject: address(7), changed: ChangedPart::Anything, head_branch: Some(branch.into()) };
    host.events.arrived(&opened("feature/other")).await;
    tokio::time::sleep(ANSWERED).await;
    assert_eq!(made(), []);
    host.events.arrived(&opened("feature/work")).await;
    tokio::time::sleep(ANSWERED).await;
    assert_eq!(made(), std::slice::from_ref(&branch), "looked up at the event");
    host.events.missed().await;
    tokio::time::sleep(ANSWERED).await;
    assert_eq!(made(), [branch], "and after a gap, which may have held the event");
}

/// How long one change of pull request 1 that no event says takes to be noticed.
async fn unsaid(github: &GitHub, host: &Observing, check: &'static str) -> Duration {
    let expected = if check == "FAILURE" { ObservedChecks::Fail } else { ObservedChecks::Pass };
    github.change(1, |pull| pull.check = check);
    host.until(1, |held| held.checks.value == Some(expected)).await
}

const ORDINARY: Duration = Duration::from_secs(91);
const SLOWED: Duration = Duration::from_secs(15 * 60 + 1);

// Behaviour: a relay that brings no event of a repository's pull requests leaves them read as
// often as without a relay, whatever else it brings.
#[tokio::test(start_paused = true)]
async fn only_a_repository_whose_events_arrive_is_read_less_often() {
    let github = GitHub::with_pulls([1, 2]);
    let host = Observing::start(&github).await;
    host.follow([1]).await;
    host.follow_other(2).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let calls_in_an_hour = |of: &'static str| {
        let github = github.clone();
        async move {
            github.take_calls();
            tokio::time::sleep(Duration::from_secs(3600)).await;
            github.take_calls().iter().filter(|call| call.starts_with(&format!("repos/{of}/pulls/"))).count()
        }
    };
    let without = calls_in_an_hour(REPOSITORY).await;
    assert_eq!(without, 40, "every 90 seconds");

    // Another repository's event, and one about an issue of this one.
    let subject = Address::change_request(&Forge::github(), OTHER, 2).expect("an address");
    host.events.arrived(&ForgeEvent { subject, changed: ChangedPart::Checks, head_branch: None }).await;
    let subject = Address::issue(&Forge::github(), REPOSITORY, 5).expect("an address");
    host.events.arrived(&ForgeEvent { subject, changed: ChangedPart::Anything, head_branch: None }).await;
    assert_eq!(calls_in_an_hour(REPOSITORY).await, without);
    assert_eq!(calls_in_an_hour(OTHER).await, 4, "every 15 minutes");
    assert!(unsaid(&github, &host, "FAILURE").await <= ORDINARY);
}

// Behaviour: when events stop while the relay stays connected, a merge or a red check is noticed
// by the slow check, within 15 minutes. That shows an event was lost, so from there the
// repository is read as often as without events until one arrives again.
#[tokio::test(start_paused = true)]
async fn a_lost_event_is_noticed_by_the_slow_check_and_ends_it() {
    let github = GitHub::with_pulls([1, 2]);
    let host = Observing::start(&github).await;
    host.follow([1, 2]).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    host.event(1, ChangedPart::Checks).await;
    tokio::time::sleep(Duration::from_secs(200)).await;

    github.change(2, |pull| pull.state = "MERGED");
    let late = unsaid(&github, &host, "FAILURE").await;
    assert!(late > ORDINARY && late <= SLOWED, "{late:?}");
    let merged = |held: &ChangeRequestStatus| held.state.value == Some(ObservedChangeRequestState::Merged);
    assert!(host.until(2, merged).await <= Duration::from_secs(1), "the repository's others are read with it");
    assert!(unsaid(&github, &host, "SUCCESS").await <= ORDINARY, "the next lost event is noticed as without a relay");
}

// Behaviour: a relay away for some minutes: everything followed is read when it goes, and then as
// often as without one, until its events arrive again.
#[tokio::test(start_paused = true)]
async fn a_change_while_the_relay_is_away_is_noticed_as_without_one() {
    let github = GitHub::with_pulls([1, 2]);
    let host = Observing::start(&github).await;
    host.follow([1, 2]).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    host.event(1, ChangedPart::Checks).await;
    tokio::time::sleep(Duration::from_secs(200)).await;

    // Changed after the connection died and before that was noticed.
    github.change(1, |pull| pull.check = "FAILURE");
    host.events.disconnected().await;
    assert!(host.until(1, |held| held.checks.value == Some(ObservedChecks::Fail)).await <= Duration::from_secs(1));
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(unsaid(&github, &host, "SUCCESS").await <= ORDINARY);

    host.event(1, ChangedPart::Checks).await;
    tokio::time::sleep(Duration::from_secs(200)).await;
    assert!(unsaid(&github, &host, "FAILURE").await > ORDINARY, "its events arrive again");
}

// Behaviour: a gap in the events reads everything followed once, in one pass begun after it,
// whatever was read just before.
#[tokio::test(start_paused = true)]
async fn after_a_gap_everything_followed_is_read_once() {
    let github = GitHub::with_pulls(1..=10);
    let host = Observing::start(&github).await;
    host.follow(1..=10).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    for number in 1..=10 {
        github.change(number, |pull| pull.check = "FAILURE");
    }
    github.take_calls();
    host.events.missed().await;
    tokio::time::sleep(ANSWERED).await;
    for number in 1..=10 {
        assert_eq!(host.held(number).await.checks.value, Some(ObservedChecks::Fail), "{number}");
    }
    let calls = github.take_calls();
    assert_eq!(calls.iter().filter(|call| call.contains("/pulls/")).count(), 10, "{calls:?}");
}

// Behaviour: an issue's event is answered with what was read after it, though the issue was read
// within the minute its answer is kept.
#[tokio::test(start_paused = true)]
async fn an_issues_event_is_answered_with_what_was_read_after_it() {
    let github = GitHub::with_pulls([]);
    github.issues.lock().expect("issues").insert(5, IssueHeld { state: "open" });
    let host = Observing::start(&github).await;
    let subject = Address::issue(&Forge::github(), REPOSITORY, 5).expect("an address");
    host.issues.demand(uuid::Uuid::new_v4(), IssueKey::new(NS, subject.clone()).expect("a key"), None).await.expect("followed");
    let held = || async {
        let name = flotilla_resources::address::record_name(&subject).expect("a record name");
        host.home.keyed::<Issue>().get(NS, &name).await.expect("a record").status.expect("observed").state.value
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(held().await, Some(ObservedIssueState::Open));

    github.take_calls();
    github.issues.lock().expect("issues").insert(5, IssueHeld { state: "closed" });
    for _ in 0..50 {
        host.events.arrived(&ForgeEvent { subject: subject.clone(), changed: ChangedPart::Anything, head_branch: None }).await;
    }
    tokio::time::sleep(ANSWERED).await;
    assert_eq!(held().await, Some(ObservedIssueState::Closed));
    assert_eq!(github.take_calls(), ["repos/org/repo/issues/5"], "fifty events, one call");
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(github.take_calls().len(), 1, "the regular check already due, and then the slow one");
}

// Behaviour: submissions of a followed pull request close together are answered by one read of it
// alone, begun after the last; submitting one that nobody follows reads nothing.
#[tokio::test(start_paused = true)]
async fn submissions_close_together_share_one_read_made_after_them() {
    let github = GitHub::with_pulls([1, 2, 3]);
    let host = Observing::start(&github).await;
    let (launch, _watch) = host.convoy().await;
    host.follow([1, 2]).await;
    tokio::time::sleep(Duration::from_secs(30)).await;
    github.take_calls();

    for _ in 0..3 {
        host.submit(&launch, 1).await;
    }
    host.submit(&launch, 3).await;
    github.change(1, |pull| pull.check = "FAILURE");
    host.submit(&launch, 1).await;
    tokio::time::sleep(ANSWERED).await;
    let calls = github.take_calls();
    let [query] = calls.as_slice() else { panic!("one read: {calls:?}") };
    assert!(query.contains("pullRequest(number:1)") && !query.contains("pullRequest(number:2)"), "{query}");
    assert_eq!(host.held(1).await.checks.value, Some(ObservedChecks::Fail));

    // The same reference again, and then nothing: a convoy's other changes ask for no read.
    host.submit(&launch, 1).await;
    tokio::time::sleep(ANSWERED).await;
    assert_eq!(github.take_calls().len(), 1);
}

// Behaviour: a submission is taken while GitHub can't be reached, and is answered once it can.
#[tokio::test(start_paused = true)]
async fn a_submission_made_while_github_is_away_is_read_once_it_is_back() {
    let github = GitHub::with_pulls([1]);
    let host = Observing::start(&github).await;
    let (launch, _watch) = host.convoy().await;
    host.follow([1]).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    github.away.store(true, Ordering::SeqCst);
    host.submit(&launch, 1).await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    github.change(1, |pull| pull.check = "FAILURE");
    github.away.store(false, Ordering::SeqCst);
    let late = host.until(1, |held| held.checks.value == Some(ObservedChecks::Fail)).await;
    assert!(late <= ANSWERED, "{late:?}");
}

// Behaviour: every call to a forge is counted under the job that made it.
#[tokio::test(start_paused = true)]
async fn calls_are_counted_by_the_job_that_makes_them() {
    let github = GitHub::with_pulls([1]);
    github.issues.lock().expect("issues").insert(5, IssueHeld { state: "open" });
    let host = Observing::start_over(Arc::new(BudgetedRunner { inner: github.clone(), budgets: ForgeBudgets::default() })).await;
    host.follow([1]).await;
    let issue = Address::issue(&Forge::github(), REPOSITORY, 5).expect("an address");
    host.issues.demand(uuid::Uuid::new_v4(), IssueKey::new(NS, issue.clone()).expect("a key"), None).await.expect("followed");
    tokio::time::sleep(Duration::from_secs(5)).await;
    host.event(1, ChangedPart::Checks).await;
    host.events.arrived(&ForgeEvent { subject: issue, changed: ChangedPart::Anything, head_branch: None }).await;
    tokio::time::sleep(ANSWERED).await;
    let (launch, _watch) = host.convoy().await;
    host.submit(&launch, 1).await;
    tokio::time::sleep(ANSWERED).await;
    let calls = forge_calls().into_iter().map(|(by, calls)| (by.caller.to_string(), by.budget, calls)).collect::<Vec<_>>();
    let expected = [
        ("issue_event_read", "REST", 1),
        ("issue_observer_read", "REST", 1),
        ("pr_event_read", "GraphQL", 1),
        ("pr_observer_bound_batch", "GraphQL", 1),
        ("pr_observer_bound_batch", "REST", 3),
        ("pr_submission_read", "GraphQL", 1),
    ];
    assert_eq!(calls, expected.map(|(caller, budget, calls)| (caller.to_owned(), budget.to_owned(), calls)));
}

// Behaviour: a regular read that finds a change whose event has arrived and is not answered yet
// takes no event for lost, whether the event came just before the read or while it ran. Its
// repository stays slowed.
#[tokio::test(start_paused = true)]
async fn a_regular_read_beside_a_waiting_event_finds_no_event_lost() {
    for (latency, event_at) in [(Duration::ZERO, 989), (Duration::from_secs(3), 992)] {
        let github = GitHub::with_pulls([1, 2]);
        github.issues.lock().expect("issues").insert(5, IssueHeld { state: "open" });
        let host = Observing::start(&github).await;
        let from = tokio::time::Instant::now();
        let at = |seconds| tokio::time::sleep_until(from + Duration::from_secs(seconds));
        let subject = Address::issue(&Forge::github(), REPOSITORY, 5).expect("an address");
        let issue = ForgeEvent { subject: subject.clone(), changed: ChangedPart::Anything, head_branch: None };
        host.follow([1, 2]).await;
        host.issues.demand(uuid::Uuid::new_v4(), IssueKey::new(NS, subject).expect("a key"), None).await.expect("followed");
        at(5).await;
        host.event(1, ChangedPart::Checks).await;
        host.events.arrived(&issue).await;

        // The slow check falls due 15 minutes after the one 90 seconds in.
        at(989).await;
        *github.latency.lock().expect("latency") = latency;
        github.change(1, |pull| pull.check = "FAILURE");
        github.issues.lock().expect("issues").insert(5, IssueHeld { state: "closed" });
        at(event_at).await;
        host.event(1, ChangedPart::Checks).await;
        host.events.arrived(&issue).await;
        at(1030).await;
        assert_eq!(host.held(1).await.checks.value, Some(ObservedChecks::Fail));
        github.take_calls();
        at(1700).await;
        assert_eq!(github.take_calls(), Vec::<String>::new(), "still slowed, event at {event_at}");
    }
}

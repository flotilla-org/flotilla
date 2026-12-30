//! flotilla's GitHub client and providers read what [`GitHub`] answers, over a runner that hands it
//! `gh`'s arguments and gives back what it printed.

use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_change_request::ChangeRequestTracker;
use flotilla_fake_forge::{
    github::{webhook::About, GitHub, CHECK_RUNS},
    CheckState, FakeForge, ForgeSettings, ItemEdit, NewIssue, NewPull, NewReview, RepoRef, ReviewState, SystemClock,
};
use flotilla_forge_github::github::GhApiClient;
use flotilla_github_providers::{change_request::GitHubChangeRequest, issue_tracker::GitHubIssueProvider};
use flotilla_issue_tracker::IssueProvider;
use flotilla_protocol::{issue_query::IssueQuery, IssueRef, IssueSource};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner};
use flotilla_resources::{ObservedChangeRequestState, ObservedChecks};

/// `gh`, and the status and size of each answer that had a status line.
struct Gh {
    github: GitHub,
    answered: Mutex<Vec<(u16, usize)>>,
}

impl Gh {
    fn take(&self) -> Vec<(u16, usize)> {
        std::mem::take(&mut *self.answered.lock().expect("answers"))
    }
}

#[async_trait]
impl CommandRunner for Gh {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let output = self.run_output(cmd, args, cwd, label).await?;
        match output.exit_code {
            Some(0) => Ok(output.stdout),
            _ => Err(output.stderr),
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        assert_eq!(cmd, "gh");
        let answer = self.github.gh(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>());
        if let Some(status) = answer.stdout.strip_prefix("HTTP/2.0 ").and_then(|rest| rest.get(..3)?.parse().ok()) {
            self.answered.lock().expect("answers").push((status, answer.stdout.len()));
        }
        Ok(CommandOutput { stdout: answer.stdout, stderr: answer.stderr, exit_code: Some(answer.exit_code) })
    }

    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        true
    }
}

const REPOSITORY: &str = "flotilla-org/flotilla";

/// A repository with `pulls` pull requests from branches `work-N`, then `issues` issues labelled
/// `ready`, each with as much to say as flotilla's own have.
fn github(pulls: u64, issues: u64) -> (Arc<FakeForge>, RepoRef, Arc<Gh>) {
    let forge = Arc::new(FakeForge::new("https://github.com", Arc::new(SystemClock)));
    forge.add_forge("github", ForgeSettings { token: "unused".into(), login: "flotilla-crew[bot]".into() }).expect("a forge");
    let repository = RepoRef::new("github", "flotilla-org", "flotilla");
    forge.seed_repository(&repository, "main").expect("a repository");
    let body = "a crew says ".repeat(300);
    for number in 1..=pulls {
        let pull = NewPull {
            title: format!("Change {number}: a title as long as those of our pull requests"),
            body: body.clone(),
            head: format!("work-{number}"),
            base: "main".into(),
            user: None,
            draft: false,
        };
        forge.create_pull(&repository, pull).expect("a pull request");
    }
    for number in 1..=issues {
        let issue = NewIssue {
            title: format!("Issue {number}"),
            body: body.clone(),
            labels: vec!["ready".into()],
            assignees: Vec::new(),
            user: None,
        };
        forge.create_issue(&repository, issue).expect("an issue");
    }
    let gh = Gh { github: GitHub::new(Arc::clone(&forge), "github"), answered: Mutex::default() };
    (forge, repository, Arc::new(gh))
}

fn changes(gh: &Arc<Gh>) -> GitHubChangeRequest {
    GitHubChangeRequest::new("github".into(), REPOSITORY.into(), Arc::new(GhApiClient::new(gh.clone())), gh.clone())
}

// GitHub's page of 100 of flotilla's pull requests was 1,967,008 bytes on 2026-12-30.
#[tokio::test]
async fn a_page_of_100_pull_requests_is_as_large_as_githubs_and_is_not_sent_twice() {
    let (_, _, gh) = github(100, 0);
    let changes = changes(&gh);
    let listed = changes.list_change_requests(100).await.expect("the list");
    assert_eq!(listed.len(), 100);
    let [(200, bytes)] = gh.take()[..] else { panic!("one answer") };
    assert!((1_750_000..2_200_000).contains(&bytes), "{bytes} bytes");

    assert_eq!(changes.list_change_requests(100).await.expect("the list"), listed);
    let [(304, bytes)] = gh.take()[..] else { panic!("one answer, unchanged") };
    assert!(bytes < 1_000, "{bytes} bytes");
}

#[tokio::test]
async fn a_change_request_is_found_by_branch_and_observed_with_its_checks() {
    let (forge, repository, gh) = github(3, 0);
    let polls = tempfile::tempdir().expect("a directory");
    let changes = changes(&gh).with_polls(polls.path().to_path_buf());
    let (id, found) = changes.find_change_request_by_branch("work-2").await.expect("a lookup").expect("found");
    assert_eq!((id.as_str(), &found.title[..9]), ("2", "Change 2:"));
    assert!(changes.find_change_request_by_branch("work-9").await.expect("a lookup").is_none());
    let admitted = changes.get_change_request_for_admission("2").await.expect("admitted");
    assert_eq!((admitted.change_request.branch.as_str(), admitted.base_ref.as_deref()), ("work-2", Some("main")));

    for (checks, seen) in [
        (CheckState::Pending, ObservedChecks::Pending),
        (CheckState::Failure, ObservedChecks::Fail),
        (CheckState::Success, ObservedChecks::Pass),
    ] {
        forge.set_checks(&repository, 2, checks).expect("checks");
        let observed = changes.observe_bound(&[2, 77], &Default::default(), None).await.expect("observed");
        let two = observed[&2].as_ref().expect("the second");
        assert_eq!((two.state.value, two.checks.value), (Some(ObservedChangeRequestState::Open), Some(seen)));
        assert!(observed[&77].is_err(), "there is no such change request");
    }
    gh.take();
    changes.observe_bound(&[2], &Default::default(), None).await.expect("observed");
    let answered = gh.take();
    assert!(!answered.is_empty() && answered.iter().all(|(status, _)| *status == 304), "nothing changed: {answered:?}");
}

#[tokio::test]
async fn issues_are_read_a_page_at_a_time_without_the_pull_requests_among_them() {
    let (forge, repository, gh) = github(10, 120);
    let issues = GitHubIssueProvider::new(Arc::new(GhApiClient::new(gh.clone())), gh.clone(), Path::new("/"));
    let source = IssueSource { service: "https://github.com".into(), scope: REPOSITORY.into() };
    let query = IssueQuery { label: Some("ready".into()), ..IssueQuery::default() };
    let first = issues.query(&source, &query, 1, 100).await.expect("the first page");
    let second = issues.query(&source, &query, 2, 100).await.expect("the second page");
    assert_eq!((first.items.len(), first.has_more, second.items.len(), second.has_more), (100, true, 20, false));

    let all = issues.query(&source, &IssueQuery::default(), 1, 100).await.expect("the first page of everything open");
    let all = all.items.len() + issues.query(&source, &IssueQuery::default(), 2, 100).await.expect("the second").items.len();
    assert_eq!(all, 120, "a pull request is no issue");

    let edit = ItemEdit { title: Some("Said better".into()), ..ItemEdit::default() };
    forge.edit(&repository, 11, edit).expect("an edit");
    let edited = issues.fetch_by_id(&IssueRef { source, id: "11".into() }).await.expect("the issue");
    assert_eq!(edited.title, "Said better");
}

#[tokio::test]
async fn a_commits_checks_pend_until_the_last_of_them_has_ended() {
    let (forge, repository, gh) = github(1, 0);
    let changes = changes(&gh);
    let head = forge.push_head(&repository, 1).expect("a push").pull.expect("a pull request").head_sha;
    for (created, passed, state, seen) in [
        (0, 0, None, None),
        (1, 0, Some(CheckState::Pending), Some(ObservedChecks::Pending)),
        (CHECK_RUNS, 5, Some(CheckState::Pending), Some(ObservedChecks::Pending)),
        (CHECK_RUNS, CHECK_RUNS, Some(CheckState::Failure), Some(ObservedChecks::Fail)),
    ] {
        gh.github.set_check_runs(&head, created, passed);
        if let Some(state) = state {
            forge.set_checks(&repository, 1, state).expect("checks");
        }
        let observed = changes.observe_bound(&[1], &Default::default(), None).await.expect("observed");
        assert_eq!(observed[&1].as_ref().expect("observed").checks.value, seen, "{created} created, {passed} passed");
    }
}

/// Every field `example` has that `sent` lacks.
fn lacking(example: &serde_json::Value, sent: &serde_json::Value, at: &str) -> Vec<String> {
    let Some(example) = example.as_object() else { return Vec::new() };
    let fields = example.iter().flat_map(|(name, value)| match sent.get(name) {
        Some(sent) if sent.is_null() => Vec::new(),
        Some(sent) => lacking(value, sent, &format!("{at}/{name}")),
        None => vec![format!("{at}/{name}")],
    });
    fields.collect()
}

#[test]
fn a_webhook_has_what_the_forge_holds_in_every_field_of_githubs_example() {
    let (forge, repository, gh) = github(2, 1);
    let review = NewReview { user: "reviewer".into(), state: ReviewState::Approved, body: "It holds.".into() };
    let review = forge.add_review(&repository, 2, review).expect("a review");
    let comment = forge.add_comment(&repository, 2, "reviewer", "What of a restart?").expect("a comment");
    forge.set_checks(&repository, 2, CheckState::Failure).expect("checks");
    let head = forge.pull(&repository, 2).expect("the second").pull.expect("a pull request").head_sha;
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/github-webhooks");
    // Each webhook, and of what it says: where, and what.
    let sent = [
        (2, About::Pull, "synchronize", vec![("/pull_request/head/sha", head.as_str()), ("/pull_request/head/ref", "work-2")]),
        (2, About::Review(&review), "submitted", vec![("/review/state", "approved"), ("/review/user/login", "reviewer")]),
        (2, About::Comment(&comment), "created", vec![("/comment/body", "What of a restart?")]),
        (2, About::CheckRun(CHECK_RUNS), "completed", vec![("/check_run/conclusion", "failure"), ("/check_run/head_sha", &head)]),
        (2, About::CheckRun(1), "completed", vec![("/check_run/conclusion", "success")]),
        (2, About::CheckSuite, "completed", vec![("/check_suite/conclusion", "failure"), ("/check_suite/head_branch", "work-2")]),
        (3, About::Issue, "labeled", vec![("/issue/title", "Issue 1"), ("/label/name", "ready")]),
    ];
    for (number, about, action, says) in sent {
        let webhook = gh.github.webhook(&repository, number, about, action).expect("a webhook");
        let example = std::fs::read(examples.join(format!("{}.json", webhook.event))).expect("the example");
        let example = serde_json::from_slice(&example).expect("the example");
        assert_eq!(lacking(&example, &webhook.body, ""), Vec::<String>::new(), "{}", webhook.event);
        for (at, value) in says.into_iter().chain([("/action", action), ("/repository/full_name", REPOSITORY)]) {
            assert_eq!(webhook.body.pointer(at).and_then(|value| value.as_str()), Some(value), "{} {at}", webhook.event);
        }
        // Where the relay's rules for GitHub find what each is about.
        let numbered =
            ["/pull_request/number", "/check_run/pull_requests/0/number", "/check_suite/pull_requests/0/number", "/issue/number"];
        let named = numbered.iter().find_map(|at| webhook.body.pointer(at)?.as_u64());
        assert_eq!(named, Some(number), "{}", webhook.event);
        assert_eq!(webhook.body.pointer("/issue/pull_request").is_some(), matches!(about, About::Comment(_)), "{}", webhook.event);
        assert!(!webhook.body.to_string().contains("Codertocat"), "{} is of the example's repository", webhook.event);
    }
}

#[test]
fn what_the_providers_never_ask_is_refused() {
    let (_, _, gh) = github(1, 0);
    for args in [&["pr", "merge", "1"][..], &["api", "-X", "DELETE", "repos/flotilla-org/flotilla"], &["api", "repos/flotilla-org/other"]] {
        let answer = gh.github.gh(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>());
        assert_ne!(answer.exit_code, 0, "{args:?}: {answer:?}");
    }
}

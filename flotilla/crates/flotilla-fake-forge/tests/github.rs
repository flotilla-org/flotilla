//! flotilla's GitHub client and providers read what [`GitHub`] answers, over a runner that hands it
//! `gh`'s arguments and gives back what it printed.

use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_change_request::ChangeRequestTracker;
use flotilla_fake_forge::{github::GitHub, CheckState, FakeForge, ForgeSettings, ItemEdit, NewIssue, NewPull, RepoRef, SystemClock};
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

#[test]
fn what_the_providers_never_ask_is_refused() {
    let (_, _, gh) = github(1, 0);
    for args in [&["pr", "merge", "1"][..], &["api", "-X", "DELETE", "repos/flotilla-org/flotilla"], &["api", "repos/flotilla-org/other"]] {
        let answer = gh.github.gh(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>());
        assert_ne!(answer.exit_code, 0, "{args:?}: {answer:?}");
    }
}

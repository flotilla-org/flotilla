//! What reading one page of GitHub's replies holds at once, from `gh`'s output to the provider's
//! answer. Its own target, because it installs a process-wide counting allocator.
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_change_request::ChangeRequestTracker;
use flotilla_forge_github::{
    forge_budget::{BudgetedRunner, ForgeBudgets},
    github::{GhApi, GhApiClient},
};
use flotilla_github_providers::{change_request::GitHubChangeRequest, issue_tracker::GitHubIssueProvider};
use flotilla_issue_tracker::IssueProvider;
use flotilla_protocol::IssueSource;
use flotilla_provider_runtime::{gh_api_channel_label, ChannelLabel, CommandOutput, CommandRunner};
use flotilla_replay_testkit::{test_gh_api, test_session, Masks};
use serde_json::Value;

#[global_allocator]
static ALLOCATOR: rigging_alloc::PeakAllocator = rigging_alloc::PeakAllocator;

const ISSUES: &str = "repos/flotilla-org/flotilla/issues?state=all&sort=updated&direction=desc&per_page=100";
const PULLS: &str = "repos/flotilla-org/flotilla/pulls?head=flotilla-org%3Afix%2Fobserver-budget&state=all&per_page=100";

/// The `gh` process, which hands over one reply.
struct Gh(Mutex<Option<String>>);

#[async_trait]
impl CommandRunner for Gh {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(cmd, args, cwd, label).await.map(|output| output.stdout)
    }
    async fn run_output(&self, _: &str, _: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        let stdout = self.0.lock().expect("reply").take().expect("one call");
        Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
    }
    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        false
    }
}

/// The body recorded first in `fixture`, for `endpoint`.
async fn recorded(fixture: &str, endpoint: &str) -> String {
    let session = test_session(&format!("{}/src/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR")), Masks::new());
    test_gh_api(&session).get(endpoint, Path::new("/"), &gh_api_channel_label("GET", endpoint)).await.expect("recorded reply")
}

fn held_since(live: i64) -> usize {
    (rigging_alloc::peak_bytes() - live) as usize
}

/// The most held at once while `read` turns `body` into its answer, `gh`'s output included.
async fn peak<T>(body: &str, read: impl AsyncFnOnce(Arc<GhApiClient>, Arc<dyn CommandRunner>) -> T) -> (T, usize) {
    let live = rigging_alloc::process().sum().live_bytes();
    let reply = format!("HTTP/2.0 200 OK\r\nX-Ratelimit-Remaining: 4999\r\nX-Ratelimit-Resource: core\r\n\r\n{body}");
    let gh = Arc::new(Gh(Mutex::new(Some(reply))));
    let budgets = ForgeBudgets::default();
    let runner: Arc<dyn CommandRunner> = Arc::new(BudgetedRunner { inner: gh, budgets: budgets.clone() });
    rigging_alloc::reset_peak();
    let answer = read(Arc::new(GhApiClient::new(runner.clone())), runner).await;
    let held = held_since(live);
    let row = budgets.rows("host").pop().expect("a REST row");
    assert_eq!((row.budget.as_str(), row.calls, row.reported_cost, row.remaining, row.retry_at), ("REST", 1, 1, Some(4999), None));
    (answer, held)
}

/// The same text beside a tree of all of it, which is the least that reading it loosely holds.
fn text_and_tree(body: &str) -> usize {
    let live = rigging_alloc::process().sum().live_bytes();
    let text = body.to_owned();
    rigging_alloc::reset_peak();
    let _tree: Value = serde_json::from_str(&text).expect("JSON");
    held_since(live)
}

fn report(what: &str, body: &str, held: usize) {
    let mb = |bytes: usize| bytes as f64 / 1e6;
    println!(
        "{what}: {:.2} MB of text; read, {:.2} MB held at once; text and tree, {:.2} MB",
        mb(body.len()),
        mb(held),
        mb(text_and_tree(body))
    );
}

// Behaviour: reading a page holds its text and the fields it is read for, not a second copy of
// the text or a tree of it. One test owns the allocator.
#[tokio::test]
async fn a_page_is_held_once_with_only_the_fields_read_from_it() {
    let issues = recorded("issue_tracker/github_refresh_request_counts.yaml", ISSUES).await;
    let source = IssueSource { service: "https://github.com".into(), scope: "flotilla-org/flotilla".into() };
    let (changes, held) = peak(&issues, async |api, runner| {
        GitHubIssueProvider::new(api, runner, Path::new("/")).list_changed_since(&source, "2000-01-01T00:00:00Z", 100).await
    })
    .await;
    let changes = changes.expect("issues");
    report("a recorded page of issues", &issues, held);
    assert!(!changes.updated.is_empty());
    assert!(held < issues.len() * 3 / 2, "{held} bytes held for {} of text", issues.len());

    // The one recorded pull request a hundred times over, as every one on a page repeats the repository.
    let pull = recorded("change_request/github_head_lookup.yaml", PULLS).await;
    let pull = pull.trim().strip_prefix('[').and_then(|pulls| pulls.strip_suffix(']')).expect("a list");
    let pulls = format!("[{}]", vec![pull; 100].join(","));
    let (requests, held) = peak(&pulls, async |api, runner| {
        GitHubChangeRequest::new("github".into(), "flotilla-org/flotilla".into(), api, runner).list_change_requests(100).await
    })
    .await;
    report("a page of 100 of a recorded pull request", &pulls, held);
    assert_eq!(requests.expect("pull requests").len(), 100);
    assert!(held < pulls.len() * 3 / 2, "{held} bytes held for {} of text", pulls.len());
}

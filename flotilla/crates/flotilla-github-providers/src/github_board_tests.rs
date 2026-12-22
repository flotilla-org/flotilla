use std::{
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_forge_github::cache_directory::CacheDirectory;
use flotilla_forge_github::github::rate_limit_reset;
use flotilla_forge_github::github::GhApiClient;
use flotilla_forge_github::github_poll::PollState;
use flotilla_protocol::IssueSource;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandOutput;
use flotilla_provider_runtime::CommandRunner;
use serde_json::{json, Value};

use super::{GitHubIssueProvider, BOARD_BATCH_SIZE};
use flotilla_issue_tracker::IssueProvider;

// Stand-in for the gh/HTTP boundary. Enforce the actual REST routes and
// bounded GraphQL selection, and return GitHub's connection-shaped responses.
#[derive(bon::Builder)]
struct BoardForge {
    count: usize,
    #[builder(default)]
    calls: AtomicUsize,
    #[builder(default)]
    rest_calls: AtomicUsize,
    #[builder(default)]
    completed: AtomicUsize,
    #[builder(default = 5000)]
    remaining: u64,
    #[builder(default)]
    invalid: Mutex<Option<&'static str>>,
}
impl BoardForge {
    fn new(count: usize) -> Self {
        Self::builder().count(count).build()
    }
}
#[async_trait]
impl CommandRunner for BoardForge {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(cmd, args, cwd, label).await.map(|output| output.stdout)
    }
    async fn run_output(&self, cmd: &str, args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<CommandOutput, String> {
        assert_eq!(cmd, "gh");
        assert_eq!(args[0], "api");
        let body = if args[1] == "--include" {
            self.rest_calls.fetch_add(1, Ordering::SeqCst);
            let endpoint = args[2];
            assert!(endpoint.starts_with("repos/team/repo/"));
            assert!(endpoint.contains("state=open&sort=updated&direction=desc&per_page=100&page="));
            if endpoint.contains("/pulls?") {
                json!([])
            } else {
                let page = endpoint.rsplit("page=").next().expect("page").parse::<usize>().expect("page number");
                let start = (page - 1) * 100;
                let items: Vec<_> = (start..(start + 100).min(self.count))
                    .map(|i| {
                        json!({"number":i+1,"updated_at":"2026-10-08T00:00:00Z","state":"open",
                        "issue_field_values":[
                            {"issue_field_name":"Priority","value":1,"single_select_option":{"name":"High"}},
                            {"issue_field_name":"Weight","value":2.5}
                        ]})
                    })
                    .collect();
                let link = if start + 100 < self.count { "Link: <next>; rel=\"next\"\r\n" } else { "" };
                return Ok(CommandOutput {
                    stdout: format!("HTTP/2 200 OK\r\n{link}\r\n{}", json!(items)),
                    stderr: String::new(),
                    exit_code: Some(0),
                });
            }
        } else {
            assert_eq!(&args[..4], &["api", "graphql", "--include", "-f"]);
            let query = args[4].strip_prefix("query=").expect("query argument");
            assert!(query.contains("repository(owner:\"team\",name:\"repo\")"));
            for field in [
                "rateLimit { cost remaining resetAt }",
                "labels(first:100)",
                "blockedBy(first:100)",
                "closedByPullRequestsReferences(first:100,includeClosedPrs:true)",
                "parent { url }",
                "issueType { name }",
            ] {
                assert!(query.contains(field), "missing native selection: {field}");
            }
            let ids: Vec<usize> = query
                .split("issue(number:")
                .skip(1)
                .map(|part| part.split(')').next().expect("number").parse().expect("numeric id"))
                .collect();
            assert!(!ids.is_empty() && ids.len() <= BOARD_BATCH_SIZE);
            self.calls.fetch_add(1, Ordering::SeqCst);
            // An external request takes time. Paused-clock deadlines cancel a
            // batch after earlier batches have already committed durably.
            tokio::time::sleep(Duration::from_millis(10)).await;
            let mut repository = serde_json::Map::new();
            let invalid = *self.invalid.lock().expect("invalid response");
            for id in ids {
                assert!(id > 0 && id <= self.count);
                let mut detail = json!({
                    "number":id,"title":format!("Issue {id}"),"state":"OPEN",
                    "url":format!("https://github.com/team/repo/issues/{id}"),
                    "updatedAt":"2026-10-08T00:00:00Z","closedAt":null,
                    "labels":{"nodes":[{"name":"ready"}],"pageInfo":{"hasNextPage":false}},
                    "blockedBy":{"totalCount":0,"nodes":[]},
                    "closedByPullRequestsReferences":{"nodes":[],"pageInfo":{"hasNextPage":false}},
                    "parent":null,"issueType":{"name":"Task"}
                });
                if let Some(field) = invalid {
                    detail[field]["pageInfo"]["hasNextPage"] = json!(true);
                }
                repository.insert(format!("issue{id}"), detail);
            }
            self.completed.fetch_add(1, Ordering::SeqCst);
            json!({"data":{"repository":repository,"rateLimit":{"cost":1,"remaining":self.remaining,
                "resetAt":(flotilla_resources::clock::now()+chrono::Duration::hours(1)).to_rfc3339()}}})
        };
        Ok(CommandOutput { stdout: format!("HTTP/2 200 OK\r\n\r\n{body}"), stderr: String::new(), exit_code: Some(0) })
    }
    async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
        false
    }
}
fn source() -> IssueSource {
    IssueSource { service: "https://github.com".into(), scope: "team/repo".into() }
}
fn provider(forge: Arc<dyn CommandRunner>, directory: &Path) -> GitHubIssueProvider {
    GitHubIssueProvider::new(Arc::new(GhApiClient::new(forge.clone()).with_persistence(directory.join("rest"))), forge, Path::new("/"))
        .with_polls(directory.to_path_buf())
}

/// The board as a restarted daemon finds it.
fn stored(directory: &Path) -> PollState {
    CacheDirectory::from(directory.to_path_buf()).read("team/repo").expect("readable").unwrap_or_default()
}

// #2928: deadlines shorter than a full inventory walk must converge after
// repeated refreshes, even with process restarts. Completed batches never repeat.
#[tokio::test(start_paused = true)]
async fn board_deadlines_and_restarts_converge_with_bounded_bulk_calls() {
    let forge = Arc::new(BoardForge::new(125));
    let directory = tempfile::tempdir().expect("durable cache");
    let budgets = flotilla_forge_github::forge_budget::ForgeBudgets::default();
    let metered = Arc::new(flotilla_forge_github::forge_budget::BudgetedRunner { inner: forge.clone(), budgets: budgets.clone() });
    let mut previous = 0;
    let mut timeouts = 0;
    loop {
        let provider = GitHubIssueProvider::new(Arc::new(GhApiClient::new(metered.clone())), metered.clone(), Path::new("/"))
            .with_polls(directory.path().to_path_buf());
        let result = tokio::time::timeout(Duration::from_millis(25), provider.dispatch_board(&source())).await;
        let state = stored(directory.path());
        assert!(state.issues.details().count() > previous, "each interrupted refresh makes durable progress");
        previous = state.issues.details().count();
        if let Ok(board) = result {
            let board = board.expect("complete board");
            assert_eq!(board.issues.len(), 125);
            assert!(state.pending().is_none());
            break;
        }
        timeouts += 1;
        assert!(timeouts < 10, "refresh must converge");
    }
    assert!(timeouts > 0, "deadline must interrupt a full walk");
    assert_eq!(forge.completed.load(Ordering::SeqCst), 125_usize.div_ceil(BOARD_BATCH_SIZE));
    assert_eq!(forge.calls.load(Ordering::SeqCst), 125_usize.div_ceil(BOARD_BATCH_SIZE) + timeouts);
    let row = budgets.rows("test").into_iter().find(|row| row.budget == "GraphQL").expect("GraphQL attempts");
    assert_eq!(row.calls, forge.calls.load(Ordering::SeqCst) as u64);
    assert_eq!(row.reported_cost, forge.completed.load(Ordering::SeqCst) as u64);
    assert_eq!(row.unreported_calls, timeouts as u64);
}

// #4478: the board keeps no reserve of GitHub points. Every batch is read however few points
// remain, until GitHub itself refuses. Generate empty, both sides of batch boundaries, and
// remaining points either side of the reserve that used to stop the read at 100.
#[hegel::test]
fn board_bulk_boundaries_read_every_batch(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(45));
    let remaining = tc.draw(gs::integers::<u64>().min_value(98).max_value(101));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let forge = Arc::new(BoardForge::builder().count(count).remaining(remaining).build());
        let directory = tempfile::tempdir().expect("cache");
        let first = provider(forge.clone(), directory.path());
        let result = first.dispatch_board(&source()).await;
        assert_eq!(forge.calls.load(Ordering::SeqCst), count.div_ceil(BOARD_BATCH_SIZE));
        let state = stored(directory.path());
        assert_eq!(state.issues.details().count(), count);
        assert!(result.is_ok());
        // #3313: fields ride the existing paginated REST inventory. No per-ticket
        // field requests are allowed, including for a large native-detail batch.
        assert_eq!(forge.rest_calls.load(Ordering::SeqCst), count.div_ceil(100).max(1) + 1);
        let board = result.expect("board");
        assert!(first.board_includes_mission_fields());
        for issue in &board.issues {
            assert_eq!(issue.mission_fields.priority, Some(flotilla_protocol::Priority::High));
            assert_eq!(issue.mission_fields.weight.map(f64::from), Some(2.5));
        }
    });
}

// Native windows must be complete before committing a batch. A refusal retains
// its inventory, so a corrected response recovers without recollecting revisions.
#[tokio::test(start_paused = true)]
async fn board_truncated_native_window_is_not_committed() {
    let forge = Arc::new(BoardForge::new(1));
    let directory = tempfile::tempdir().expect("cache");
    for field in ["labels", "closedByPullRequestsReferences"] {
        *forge.invalid.lock().expect("invalid response") = Some(field);
        let provider = provider(forge.clone(), directory.path());
        assert!(provider.dispatch_board(&source()).await.expect_err("truncated window").contains("truncated"));
        let state = stored(directory.path());
        assert!(state.issues.cursor().is_none());
        assert_eq!(state.pending().expect("pending retry").issues.len(), 1);
    }
    *forge.invalid.lock().expect("invalid response") = None;
    assert_eq!(provider(forge, directory.path()).dispatch_board(&source()).await.expect("recovered").issues.len(), 1);
}

// ADR 0047: forge-cache poll state is stored data. The previous generation's
// exact shape remains decodable; new progress fields default to no work.
#[test]
fn board_previous_generation_stored_shape_is_decodable() {
    let old = json!({
        "issues":{"cursor":null,"revisions":{},"details":{},"items":{},"check_revisions":{}},
        "pulls":{"cursor":null,"revisions":{},"details":{},"items":{},"check_revisions":{}}
    });
    let state: PollState = serde_json::from_value(old).expect("previous-generation record");
    assert!(state.pending().is_none());
    let encoded: Value = serde_json::to_value(state).expect("new stored record");
    assert!(encoded.get("pending").is_some());
}

// Scripted stand-in at the gh/HTTP boundary; unlike a permissive mock it
// refuses the wrong REST inventory state, delta cursor, or GraphQL subject set.
struct ScriptForge {
    requests: Mutex<std::collections::VecDeque<(String, String)>>,
    graphql_calls: AtomicUsize,
}
#[async_trait]
impl CommandRunner for ScriptForge {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(cmd, args, cwd, label).await.map(|output| output.stdout)
    }
    async fn run_output(&self, cmd: &str, args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<CommandOutput, String> {
        assert_eq!(cmd, "gh");
        assert_eq!(args[0], "api");
        let (expected, response) = self.requests.lock().expect("requests").pop_front().expect("unexpected request");
        if args[1] == "graphql" {
            self.graphql_calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(&args[..4], &["api", "graphql", "--include", "-f"]);
            let selections: Vec<_> = args[4]
                .split_whitespace()
                .filter(|part| part.starts_with("issue(number:") || part.starts_with("pullRequest(number:"))
                .collect();
            assert_eq!(selections.join(" "), expected);
            assert!(args[4].contains("rateLimit { cost remaining resetAt }"));
        } else {
            assert_eq!(args[1], "--include");
            assert_eq!(args[2], expected);
            if response.contains("304 Not Modified") {
                assert_eq!(args[3], "-H");
                assert!(args[4].starts_with("If-None-Match:"));
            }
        }
        Ok(CommandOutput { stdout: response, stderr: String::new(), exit_code: Some(0) })
    }
    async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
        false
    }
}
fn rest(etag: &str, value: Value) -> String {
    format!("HTTP/2 200 OK\r\nETag: {etag}\r\n\r\n{value}")
}
fn issue_detail(id: u64) -> Value {
    json!({"number":id,"title":format!("Issue {id}"),"state":"OPEN",
        "url":format!("https://github.com/team/repo/issues/{id}"),"updatedAt":"2026-10-08T00:00:00Z",
        "closedAt":null,"labels":{"nodes":[],"pageInfo":{"hasNextPage":false}},
        "blockedBy":{"totalCount":0,"nodes":[]},"closedByPullRequestsReferences":{"nodes":[],"pageInfo":{"hasNextPage":false}},
        "parent":null,"issueType":{"name":"Task"}})
}

// #2928: steady state fetches detail only for changed open revisions. Closing a
// blocker updates A's eligibility without fetching A again; cross-repo blockers
// use conditional REST checks. Only linked closed PR state is fetched.
#[tokio::test]
async fn board_incremental_closures_resolve_cached_blockers_and_linked_prs() {
    let issue_list = "repos/team/repo/issues?state=";
    let pull_list = "repos/team/repo/pulls?state=";
    let listing = |prefix: &str, state: &str| format!("{prefix}{state}&sort=updated&direction=desc&per_page=100&page=1");
    let a = json!({"number":7,"state":"open","updated_at":"2026-10-08T00:00:00Z",
        "issue_field_values":[{"issue_field_name":"Priority","value":1,"single_select_option":{"name":"High"}}]});
    let b = json!({"number":8,"state":"open","updated_at":"2026-10-08T00:00:00Z"});
    let pr = json!({"number":10,"state":"open","updated_at":"2026-10-08T00:00:00Z"});
    let mut changed_a = a.clone();
    changed_a["issue_field_values"][0]["single_select_option"]["name"] = json!("Urgent");
    let closed_b = json!({"number":8,"state":"closed","updated_at":"2026-10-08T00:01:00Z"});
    let closed_pr = json!({"number":10,"state":"closed","updated_at":"2026-10-08T00:01:00Z"});
    let mut detail = issue_detail(7);
    detail["blockedBy"] = json!({"totalCount":2,"nodes":[
        {"url":"https://github.com/team/repo/issues/8","state":"OPEN"},
        {"url":"https://github.com/other/repo/issues/9","state":"OPEN"}
    ]});
    detail["closedByPullRequestsReferences"]["nodes"] = json!([{"url":"https://github.com/team/repo/pull/11"}]);
    let mut b_detail = issue_detail(8);
    b_detail["blockedBy"] = json!({"totalCount":1,"nodes":[{"url":"https://github.com/other/repo/issues/9","state":"OPEN"}]});
    let details = json!({"data":{"rateLimit":{"cost":2,"remaining":4000},"repository":{
        "issue7":detail,"issue8":b_detail,
        "pr10":{"number":10,"state":"OPEN","url":"https://github.com/team/repo/pull/10",
            "mergedAt":null,"mergeStateStatus":"CLEAN","commits":{"nodes":[{"commit":{"statusCheckRollup":{
                "contexts":{"nodes":[{"status":"COMPLETED","conclusion":"SUCCESS"}],"pageInfo":{"hasNextPage":false}}
            }}}]}}
    }}});
    let unchanged = "HTTP/2 304 Not Modified\r\n\r\n".to_string();
    let requests = vec![
        (listing(issue_list, "open"), rest("issues-open", json!([a.clone(), b]))),
        (listing(pull_list, "open"), rest("pulls-open", json!([pr.clone()]))),
        ("issue(number:7) issue(number:8) pullRequest(number:10)".into(), rest("graphql", details)),
        ("repos/other/repo/issues/9".into(), rest("blocker-open", json!({"state":"open"}))),
        ("repos/team/repo/pulls/11".into(), rest("linked", json!({"state":"closed","merged_at":"2026-10-08T00:00:00Z"}))),
        // A is unchanged; B and PR10 close. Their closed revisions require no GraphQL detail.
        (listing(issue_list, "all"), rest("issues-closed", json!([closed_b.clone(), a]))),
        (format!("{}&since=2026-10-07T23%3A59%3A59Z", listing(issue_list, "all")), rest("delta", json!([closed_b, changed_a]))),
        (listing(pull_list, "all"), rest("pulls-closed", json!([closed_pr]))),
        ("repos/other/repo/issues/9".into(), rest("blocker-closed", json!({"state":"closed"}))),
        ("repos/team/repo/pulls/11".into(), unchanged.clone()),
        (listing(issue_list, "all"), unchanged.clone()),
        (listing(pull_list, "all"), unchanged.clone()),
        ("repos/other/repo/issues/9".into(), unchanged.clone()),
        ("repos/team/repo/pulls/11".into(), unchanged),
    ];
    let runner = Arc::new(ScriptForge { requests: Mutex::new(requests.into()), graphql_calls: AtomicUsize::new(0) });
    let budgets = flotilla_forge_github::forge_budget::ForgeBudgets::default();
    let metered = Arc::new(flotilla_forge_github::forge_budget::BudgetedRunner { inner: runner.clone(), budgets: budgets.clone() });
    let directory = tempfile::tempdir().expect("cache");
    let make = || {
        GitHubIssueProvider::new(
            Arc::new(GhApiClient::new(metered.clone()).with_persistence(directory.path().join("rest"))),
            metered.clone(),
            Path::new("/"),
        )
        .with_polls(directory.path().join("board"))
    };
    let first = make().dispatch_board(&source()).await.expect("initial open inventory");
    assert_eq!(first.issues.len(), 2);
    assert_eq!(
        first.issues.iter().find(|issue| issue.id == "7").expect("A").mission_fields.priority,
        Some(flotilla_protocol::Priority::High)
    );
    assert!(first
        .issues
        .iter()
        .find(|issue| issue.id == "7")
        .expect("A")
        .blocked_by
        .iter()
        .all(|blocker| blocker.state == flotilla_protocol::IssueState::Open));
    assert_eq!(first.pull_requests.iter().find(|pr| pr.id == "10").expect("open PR").ci, "success");
    assert_eq!(first.pull_requests.iter().find(|pr| pr.id == "11").expect("linked closed PR").state, "merged");
    // Rediscovery/restart retains details and conditional HTTP bodies.
    let restarted = make();
    let file = || {
        let mut files = std::fs::read_dir(directory.path().join("board")).expect("board files");
        files.next().expect("one board").expect("entry").path()
    };
    for quiet in [false, true] {
        if quiet {
            // #5149: a quiet pass neither reads nor writes the file of a board it holds.
            std::fs::write(file(), "unread").expect("replace");
        }
        let board = restarted.dispatch_board(&source()).await.expect("incremental close/quiet pass");
        assert_eq!(board.issues.len(), 1);
        // A same-second field change updates scoring without another GraphQL read.
        assert_eq!(board.issues[0].mission_fields.priority, Some(flotilla_protocol::Priority::Urgent));
        assert!(board.issues[0].blocked_by.iter().all(|blocker| blocker.state == flotilla_protocol::IssueState::Closed));
        assert_eq!(board.pull_requests.len(), 1, "unlinked closed PR10 is dropped");
        assert_eq!(board.pull_requests[0].id, "11");
        assert_eq!(runner.graphql_calls.load(Ordering::SeqCst), 1, "no timed re-read of unchanged open details");
        if quiet {
            assert_eq!(std::fs::read_to_string(file()).expect("file"), "unread");
        } else {
            // #5149: what closed is dropped from the board's file.
            let left = stored(&directory.path().join("board"));
            assert!(left.issues.item("7").is_some());
            assert!(left.issues.item("8").is_none() && left.issues.detail("8").is_none() && left.issues.revision("8").is_none());
            assert!(left.pulls.item("10").is_none() && left.pulls.revision("10").is_none());
        }
    }
    let row = budgets.rows("test").into_iter().find(|row| row.budget == "GraphQL").expect("shared GraphQL budget");
    assert_eq!((row.calls, row.reported_cost), (1, 2));
    assert_eq!(row.remaining, Some(4000));
    assert!(runner.requests.lock().expect("requests").is_empty());
}

// Primary/secondary limits retain the unfinished inventory and report the retry time GitHub
// gave. Nothing gates the next refresh: it asks GitHub again and resumes the pending revisions
// without replaying the already collected REST inventory.
#[tokio::test(start_paused = true)]
async fn board_rate_limit_reports_githubs_retry_time_and_keeps_the_inventory() {
    for (remaining, message, retry_header) in [(0, "API rate limit exceeded", ""), (4000, "secondary rate limit", "Retry-After: 60\r\n")] {
        let reset = flotilla_resources::clock::now() + chrono::Duration::hours(1);
        let raw = format!(
            "HTTP/2 200 OK\r\nX-RateLimit-Remaining: {remaining}\r\nX-RateLimit-Reset: {}\r\n{retry_header}\r\n{}",
            reset.timestamp(),
            json!({"errors":[{"type":"RATE_LIMITED","message":message}]})
        );
        let requests = vec![
            (
                "repos/team/repo/issues?state=open&sort=updated&direction=desc&per_page=100&page=1".into(),
                rest("issues", json!([{"number":1,"state":"open","updated_at":"2026-10-08T00:00:00Z"}])),
            ),
            ("repos/team/repo/pulls?state=open&sort=updated&direction=desc&per_page=100&page=1".into(), rest("pulls", json!([]))),
            ("issue(number:1)".into(), raw),
            (
                "issue(number:1)".into(),
                rest("recovered", json!({"data":{"rateLimit":{"cost":1,"remaining":4000},"repository":{"issue1":issue_detail(1)}}})),
            ),
        ];
        let runner = Arc::new(ScriptForge { requests: Mutex::new(requests.into()), graphql_calls: AtomicUsize::new(0) });
        let directory = tempfile::tempdir().expect("cache");
        let make = || {
            GitHubIssueProvider::new(Arc::new(GhApiClient::new(runner.clone())), runner.clone(), Path::new("/"))
                .with_polls(directory.path().to_path_buf())
        };
        let first = make();
        let error = first.dispatch_board(&source()).await.expect_err("rate limited");
        let deadline = rate_limit_reset(&error).expect("GitHub's retry time");
        let state = stored(directory.path());
        assert_eq!(state.pending().expect("unfinished inventory").issues.len(), 1);
        assert!(state.issues.details().next().is_none());
        if remaining == 0 {
            assert_eq!(deadline.timestamp(), reset.timestamp());
        } else {
            assert!(
                deadline < flotilla_resources::clock::now() + chrono::Duration::minutes(2),
                "secondary limit uses Retry-After, not hourly reset"
            );
        }
        assert_eq!(make().dispatch_board(&source()).await.expect("GitHub answered the next refresh").issues.len(), 1);
        assert_eq!(runner.graphql_calls.load(Ordering::SeqCst), 2);
        assert!(runner.requests.lock().expect("requests").is_empty());
    }
}

// A limit without a retry time reports none rather than inventing one.
#[tokio::test]
async fn board_rate_limit_without_a_retry_time_reports_none() {
    let raw = format!(
        "HTTP/2 403 Forbidden\r\nX-RateLimit-Remaining: 4000\r\n\r\n{}",
        json!({"errors":[{"type":"RATE_LIMITED","message":"secondary rate limit"}]})
    );
    let requests = vec![
        (
            "repos/team/repo/issues?state=open&sort=updated&direction=desc&per_page=100&page=1".into(),
            rest("issues", json!([{"number":1,"state":"open","updated_at":"2026-10-08T00:00:00Z"}])),
        ),
        ("repos/team/repo/pulls?state=open&sort=updated&direction=desc&per_page=100&page=1".into(), rest("pulls", json!([]))),
        ("issue(number:1)".into(), raw),
    ];
    let runner = Arc::new(ScriptForge { requests: Mutex::new(requests.into()), graphql_calls: AtomicUsize::new(0) });
    let directory = tempfile::tempdir().expect("cache");
    let provider = GitHubIssueProvider::new(Arc::new(GhApiClient::new(runner.clone())), runner.clone(), Path::new("/"))
        .with_polls(directory.path().to_path_buf());
    let error = provider.dispatch_board(&source()).await.expect_err("rate limited");
    assert!(error.contains("retry_source=unavailable, retry_at=unavailable"), "{error}");
    assert_eq!(rate_limit_reset(&error), None);
}

// An empty initial open set still establishes an incremental cursor. Restarted
// quiet polls must not re-read state=open or walk old closed history; a later
// open issue is fetched once through the same delta/ETag path.
#[tokio::test]
async fn board_empty_inventory_enters_incremental_state_across_restart() {
    let listing = |kind: &str, state: &str| format!("repos/team/repo/{kind}?state={state}&sort=updated&direction=desc&per_page=100&page=1");
    let forge = Arc::new(ScriptForge {
        requests: Mutex::new(std::collections::VecDeque::from([
            (listing("issues", "open"), rest("empty-issues", json!([]))),
            (listing("pulls", "open"), rest("empty-pulls", json!([]))),
        ])),
        graphql_calls: AtomicUsize::new(0),
    });
    let directory = tempfile::tempdir().unwrap();
    let first = provider(forge.clone(), directory.path());
    assert!(first.dispatch_board(&source()).await.unwrap().issues.is_empty());
    let state = stored(directory.path());
    let cursor: chrono::DateTime<chrono::Utc> = state.issues.cursor().expect("empty issue cursor").parse().unwrap();
    assert_eq!(state.pulls.cursor(), state.issues.cursor());
    let since =
        urlencoding::encode(&(cursor - chrono::Duration::seconds(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)).into_owned();
    let old = json!({"number":1,"state":"closed","updated_at":(cursor - chrono::Duration::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)});
    let old_page =
        rest("old-history", json!([old])).replace("HTTP/2 200 OK\r\n", "HTTP/2 200 OK\r\nLink: <old-history-page-2>; rel=\"next\"\r\n");
    forge.requests.lock().unwrap().extend([
        (listing("issues", "all"), old_page.clone()),
        (format!("{}&since={since}", listing("issues", "all")), old_page.clone()),
        (listing("pulls", "all"), old_page),
    ]);
    assert!(provider(forge.clone(), directory.path()).dispatch_board(&source()).await.unwrap().issues.is_empty());
    assert_eq!(forge.graphql_calls.load(Ordering::SeqCst), 0);
    let revision = (cursor + chrono::Duration::seconds(2)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let new = json!({"number":7,"state":"open","updated_at":revision});
    let mut detail = issue_detail(7);
    detail["updatedAt"] = json!(revision);
    forge.requests.lock().unwrap().extend([
        (listing("issues", "all"), rest("new-issue", json!([new.clone()]))),
        (format!("{}&since={since}", listing("issues", "all")), rest("new-delta", json!([new]))),
        (listing("pulls", "all"), "HTTP/2 304 Not Modified\r\n\r\n".into()),
        (
            "issue(number:7)".into(),
            rest("new-detail", json!({"data":{"rateLimit":{"cost":1,"remaining":4000},"repository":{"issue7":detail}}})),
        ),
    ]);
    let board = provider(forge.clone(), directory.path()).dispatch_board(&source()).await.unwrap();
    assert_eq!(board.issues.len(), 1);
    assert_eq!(board.issues[0].id, "7");
    assert_eq!(forge.graphql_calls.load(Ordering::SeqCst), 1);
    assert!(forge.requests.lock().unwrap().is_empty());
}

// The contract's updated_at-only detail invalidation deliberately caches board
// CI, even when the forge's checks finish without a PR revision change. Quiet
// polls must not request check endpoints or GraphQL rollups; a PR revision bump
// fetches the latest rollup. Dedicated PR observation remains independently fresh.
#[tokio::test]
async fn board_ci_rollup_waits_for_pr_revision_change() {
    let listing = |kind: &str, state: &str| format!("repos/team/repo/{kind}?state={state}&sort=updated&direction=desc&per_page=100&page=1");
    let pr = json!({"number":10,"state":"open","updated_at":"2026-10-08T00:00:00Z"});
    let graph = |state: &str| {
        rest(
            "rollup",
            json!({"data":{"rateLimit":{"cost":1,"remaining":4000},"repository":{
                "pr10":{"number":10,"state":"OPEN","url":"https://github.com/team/repo/pull/10","mergedAt":null,"mergeStateStatus":"CLEAN",
                    "commits":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"nodes":[{"state":state}],"pageInfo":{"hasNextPage":false}}}}}]}}
            }}}),
        )
    };
    let forge = Arc::new(ScriptForge {
        requests: Mutex::new(std::collections::VecDeque::from([
            (listing("issues", "open"), rest("empty-issues", json!([]))),
            (listing("pulls", "open"), rest("pr-open", json!([pr.clone()]))),
            ("pullRequest(number:10)".into(), graph("PENDING")),
        ])),
        graphql_calls: AtomicUsize::new(0),
    });
    let directory = tempfile::tempdir().unwrap();
    let first = provider(forge.clone(), directory.path());
    assert_eq!(first.dispatch_board(&source()).await.unwrap().pull_requests[0].ci, "pending");
    let state = stored(directory.path());
    let cursor: chrono::DateTime<chrono::Utc> = state.issues.cursor().unwrap().parse().unwrap();
    let since =
        urlencoding::encode(&(cursor - chrono::Duration::seconds(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)).into_owned();
    // The forge now has a successful rollup, but the PR listing revision is
    // unchanged. Any attempt to request fresh detail here fails this script.
    forge.requests.lock().unwrap().extend([
        (listing("issues", "all"), rest("empty-all", json!([]))),
        (format!("{}&since={since}", listing("issues", "all")), rest("empty-delta", json!([]))),
        (listing("pulls", "all"), rest("same-pr", json!([pr.clone()]))),
    ]);
    assert_eq!(provider(forge.clone(), directory.path()).dispatch_board(&source()).await.unwrap().pull_requests[0].ci, "pending");
    assert_eq!(forge.graphql_calls.load(Ordering::SeqCst), 1);
    let mut changed_pr = pr;
    changed_pr["updated_at"] = json!("2026-10-08T00:01:00Z");
    forge.requests.lock().unwrap().extend([
        (listing("issues", "all"), "HTTP/2 304 Not Modified\r\n\r\n".into()),
        (listing("pulls", "all"), rest("changed-pr", json!([changed_pr]))),
        ("pullRequest(number:10)".into(), graph("SUCCESS")),
    ]);
    assert_eq!(provider(forge.clone(), directory.path()).dispatch_board(&source()).await.unwrap().pull_requests[0].ci, "success");
    assert_eq!(forge.graphql_calls.load(Ordering::SeqCst), 2);
    assert!(forge.requests.lock().unwrap().is_empty());
}

// #3313 / ADR 0047: a cache without REST bodies gets one bulk inventory refill,
// retaining unchanged graph details and dropping closed issues, then uses deltas.
#[tokio::test]
async fn board_legacy_rest_inventory_refills_once_without_native_refetch() {
    let listing = |kind, state| format!("repos/team/repo/{kind}?state={state}&sort=updated&direction=desc&per_page=100&page=1");
    let item = json!({"number":7,"state":"open","updated_at":"2026-10-08T00:00:00Z",
        "issue_field_values":[{"issue_field_name":"Priority","value":1,"single_select_option":{"name":"Urgent"}}]});
    let requests = vec![
        (listing("issues", "open"), rest("refill", json!([item.clone()]))),
        (listing("pulls", "open"), rest("pulls", json!([]))),
        (listing("issues", "all"), rest("steady", json!([item.clone()]))),
        (format!("{}&since=2026-10-07T23%3A59%3A59Z", listing("issues", "all")), rest("delta", json!([item]))),
        (listing("pulls", "all"), rest("pulls-all", json!([]))),
        (listing("issues", "all"), "HTTP/2 304 Not Modified\r\n\r\n".into()),
        (listing("pulls", "all"), "HTTP/2 304 Not Modified\r\n\r\n".into()),
    ];
    let runner = Arc::new(ScriptForge { requests: Mutex::new(requests.into()), graphql_calls: AtomicUsize::new(0) });
    let directory = tempfile::tempdir().expect("legacy cache");
    let provider = provider(runner.clone(), directory.path());
    let legacy = |id: u64| {
        let mut detail = issue_detail(id);
        super::normalize_board_detail("issue", &mut detail).expect("cached native shape");
        (id.to_string(), detail)
    };
    let details = Value::Object([7, 8].map(legacy).into_iter().collect());
    let collection = json!({"cursor":"2026-10-08T00:00:00Z","details":details,
        "revisions":{"7":"2026-10-08T00:00:00Z","8":"2026-10-08T00:00:00Z"}});
    let empty = json!({"cursor":null,"details":{},"revisions":{}});
    CacheDirectory::from(directory.path().to_path_buf())
        .write("team/repo", &json!({"issues":collection,"pulls":empty}))
        .expect("stored legacy cache");
    for _ in 0..3 {
        let board = provider.dispatch_board(&source()).await.expect("bulk refill and quiet delta");
        assert_eq!(board.issues.len(), 1);
        assert_eq!(board.issues[0].id, "7");
        assert_eq!(board.issues[0].mission_fields.priority, Some(flotilla_protocol::Priority::Urgent));
    }
    assert_eq!(runner.graphql_calls.load(Ordering::SeqCst), 0);
    assert!(runner.requests.lock().expect("requests").is_empty());
}

// Stand-in for the gh/HTTP boundary: a repository of open pull requests and no issues, whose
// checks GitHub serves 100 at a time. A later page is served only from the commit the first named.
struct CheckForge {
    /// Each pull request's checks' conclusions; pull request N is at index N-1.
    checks: Vec<Vec<&'static str>>,
    graphql_calls: AtomicUsize,
}
impl CheckForge {
    fn page(&self, index: usize, start: usize) -> Value {
        let checks = &self.checks[index];
        let end = (start + 100).min(checks.len());
        let nodes = checks[start..end].iter().map(|conclusion| json!({"status":"COMPLETED","conclusion":conclusion})).collect::<Vec<_>>();
        json!({"contexts":{"nodes":nodes,"pageInfo":{"hasNextPage":end < checks.len(),"endCursor":format!("after-{end}")}}})
    }
}
#[async_trait]
impl CommandRunner for CheckForge {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(cmd, args, cwd, label).await.map(|output| output.stdout)
    }
    async fn run_output(&self, _cmd: &str, args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<CommandOutput, String> {
        let body = if args[1] == "graphql" {
            self.graphql_calls.fetch_add(1, Ordering::SeqCst);
            let mut repository = serde_json::Map::new();
            for index in 0..self.checks.len() {
                let id = index + 1;
                let alias = format!("pr{id}");
                let query = args[4];
                if query.contains(&format!("{alias}: pullRequest(number:{id})")) {
                    assert!(query.contains("commit { oid statusCheckRollup { contexts(first:100) {"));
                    let rollup = if self.checks[index].is_empty() { Value::Null } else { self.page(index, 0) };
                    repository.insert(
                        alias,
                        json!({"number":id,"state":"OPEN","url":format!("https://github.com/team/repo/pull/{id}"),"mergedAt":null,
                            "mergeStateStatus":"CLEAN","commits":{"nodes":[{"commit":{"oid":format!("head-{id}"),"statusCheckRollup":rollup}}]}}),
                    );
                } else if let Some((_, rest)) = query.split_once(&format!("{alias}: object(oid:\"head-{id}\")")) {
                    let start = rest.split_once("contexts(first:100,after:\"after-").expect("a cursor").1;
                    let start = start.split('"').next().expect("a position").parse().expect("a position");
                    repository.insert(alias, json!({"statusCheckRollup":self.page(index, start)}));
                }
            }
            json!({"data":{"rateLimit":{"cost":1,"remaining":4000},"repository":repository}})
        } else if args[2].contains("/pulls?") {
            json!((1..=self.checks.len())
                .map(|id| json!({"number":id,"state":"open","updated_at":"2026-10-08T00:00:00Z"}))
                .collect::<Vec<_>>())
        } else {
            json!([])
        };
        Ok(CommandOutput { stdout: format!("HTTP/2 200 OK\r\n\r\n{body}"), stderr: String::new(), exit_code: Some(0) })
    }
    async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
        false
    }
}

// #5137: a pull request's check facts count every one of its checks, however many pages GitHub
// serves them in, and a batch reads its pull requests' further pages together. Generates one to
// four pull requests with none to four pages of checks, both sides of each page boundary, all
// passing or with one failure anywhere.
#[hegel::test]
fn board_check_facts_cover_every_page_of_checks(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let checks = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(4)))
        .map(|_| {
            let pages = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
            let count = (pages * 100 + tc.draw(gs::integers::<usize>().min_value(0).max_value(2))).saturating_sub(1);
            let mut checks = vec!["SUCCESS"; count];
            if count > 0 && tc.draw(gs::booleans()) {
                checks[tc.draw(gs::integers::<usize>().min_value(0).max_value(count - 1))] = "FAILURE";
            }
            checks
        })
        .collect::<Vec<_>>();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let longest = checks.iter().map(Vec::len).max().expect("a pull request");
        let forge = Arc::new(CheckForge { checks: checks.clone(), graphql_calls: AtomicUsize::new(0) });
        let directory = tempfile::tempdir().expect("cache");
        let board = provider(forge.clone(), directory.path()).dispatch_board(&source()).await.expect("board");
        assert_eq!(board.pull_requests.len(), checks.len());
        for pr in &board.pull_requests {
            let checks = &checks[pr.id.parse::<usize>().expect("number") - 1];
            let expected = if checks.is_empty() {
                "none"
            } else if checks.contains(&"FAILURE") {
                "failure"
            } else {
                "success"
            };
            assert_eq!(pr.ci, expected, "pull request {} with {} checks", pr.id, checks.len());
        }
        assert_eq!(forge.graphql_calls.load(Ordering::SeqCst), longest.div_ceil(100).max(1));
    });
}

// #5149: a board from an older build, holding GitHub's whole items and closed ones, is served as
// it was without reading any native detail again, and keeps only what the board reads.
#[tokio::test]
async fn board_from_an_older_build_is_reduced_without_native_refetch() {
    let listing = |kind, state| format!("repos/team/repo/{kind}?state={state}&sort=updated&direction=desc&per_page=100&page=1");
    let at = "2026-10-08T00:00:00Z";
    let item = |number: u64, state: &str| {
        json!({"number":number,"state":state,"updated_at":at,"body":"a long text","user":{"login":"someone"},
        "issue_field_values":[{"issue_field_name":"Priority","value":1,"single_select_option":{"name":"Low","color":"red"}},
            {"issue_field_name":"Unrelated","value":"text"}]})
    };
    let runs = json!([{"status":"COMPLETED","conclusion":"SUCCESS"},{"status":"COMPLETED","conclusion":"SUCCESS"},{"status":"COMPLETED","conclusion":"FAILURE"}]);
    let mut issue = issue_detail(7);
    super::normalize_board_detail("issue", &mut issue).expect("cached native shape");
    let older = json!({
        "issues":{"cursor":at,"revisions":{"7":at,"8":at},"details":{"7":issue},"items":{"7":item(7,"open"),"8":item(8,"closed")},"check_revisions":{}},
        "pulls":{"cursor":at,"revisions":{"10":at},"items":{"10":item(10,"open")},"check_revisions":{},"details":{"10":{
            "number":10,"state":"OPEN","url":"https://github.com/team/repo/pull/10","mergedAt":null,"mergeStateStatus":"CLEAN",
            "commits":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"nodes":runs}}}}]},"statusCheckRollup":runs}}}
    });
    let requests = vec![
        (listing("issues", "all"), rest("issues", json!([item(7, "open"), item(8, "closed")]))),
        (
            format!("{}&since=2026-10-07T23%3A59%3A59Z", listing("issues", "all")),
            rest("delta", json!([item(7, "open"), item(8, "closed")])),
        ),
        (listing("pulls", "all"), rest("pulls", json!([item(10, "open")]))),
    ];
    let runner = Arc::new(ScriptForge { requests: Mutex::new(requests.into()), graphql_calls: AtomicUsize::new(0) });
    let directory = tempfile::tempdir().expect("cache");
    CacheDirectory::from(directory.path().to_path_buf()).write("team/repo", &older).expect("older cache");
    let board = provider(runner.clone(), directory.path()).dispatch_board(&source()).await.expect("board");
    assert_eq!(board.issues.iter().map(|issue| issue.id.as_str()).collect::<Vec<_>>(), ["7"]);
    assert_eq!(board.issues[0].mission_fields.priority, Some(flotilla_protocol::Priority::Low));
    assert_eq!(board.pull_requests[0].ci, "failure");
    assert_eq!(runner.graphql_calls.load(Ordering::SeqCst), 0);
    let left = serde_json::to_string(&stored(directory.path())).expect("encoded");
    for dropped in ["a long text", "someone", "color", "Unrelated", "commits", "\"8\""] {
        assert!(!left.contains(dropped), "{dropped} is not read, so not kept: {left}");
    }
}

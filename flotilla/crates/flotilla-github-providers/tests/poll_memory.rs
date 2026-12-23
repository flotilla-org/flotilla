//! What a quiet GitHub poll allocates, and what it leaves held on the threads it ran on (#5149).
//! Its own target, because it installs a process-wide counting allocator.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, OnceLock,
    },
};

use async_trait::async_trait;
use flotilla_change_request::ChangeRequestTracker;
use flotilla_discovery_api::{EnvironmentAssertion, EnvironmentBag, Factory};
use flotilla_github_providers::factories::{change_request::GitHubChangeRequestFactory, issue_tracker::GitHubIssueProviderFactory};
use flotilla_issue_tracker::IssueProvider;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::IssueSource;
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner};
use serde_json::{json, Value};

#[path = "../src/change_request_testing.rs"]
#[allow(dead_code)]
mod testing;
use testing::TestConfig;

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static ALLOCATED: AtomicUsize = AtomicUsize::new(0);

fn grew(size: usize) {
    ALLOCATED.fetch_add(size, Ordering::Relaxed);
    PEAK.fetch_max(LIVE.fetch_add(size, Ordering::Relaxed) + size, Ordering::Relaxed);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        grew(size);
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

const MB: usize = 1_000_000;
const PULLS: usize = 771;
const ISSUES: usize = 400;
const BOARD_PULLS: usize = 100;
const THREADS: usize = 32;

/// Stand-in at the `gh` process boundary: GitHub's replies at the sizes feta's have, each with
/// an ETag, answering 304 to a request that names it.
#[derive(Default)]
struct QuietForge {
    pull: OnceLock<String>,
    status: OnceLock<String>,
    checks: OnceLock<String>,
    issues: OnceLock<Vec<String>>,
    pulls: OnceLock<String>,
}

fn filler(bytes: usize) -> String {
    "https://api.github.com/repos/team/repo/actions/runs/1 ".chars().cycle().take(bytes).collect()
}

fn number_after(text: &str, prefix: &str) -> Option<usize> {
    let rest = text.strip_prefix(prefix)?;
    rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())].parse().ok()
}

fn subjects<'a>(query: &'a str, selection: &'a str) -> impl Iterator<Item = usize> + 'a {
    query.split(selection).skip(1).filter_map(|part| part.split(')').next()?.parse().ok())
}

impl QuietForge {
    fn rest(&self, endpoint: &str) -> (&str, bool) {
        let path = endpoint.strip_prefix("repos/team/repo/").expect("this repository");
        if path.contains("/check-runs") {
            // 40 runs at the size GitHub's replies have, about 105 KB in all.
            let body = self.checks.get_or_init(|| {
                let run = json!({"status": "completed", "conclusion": "success", "output": {"text": null}, "urls": filler(2500)});
                json!({"total_count": 40, "check_runs": vec![run; 40]}).to_string()
            });
            return (body, false);
        }
        if path.ends_with("/status") {
            return (self.status.get_or_init(|| json!({"state": "success", "repository": filler(5000)}).to_string()), false);
        }
        if number_after(path, "pulls/").is_some() {
            let body = self.pull.get_or_init(|| {
                json!({"updated_at": "2026-12-20T00:00:00Z", "head": {"sha": "0123456789012345678901234567890123456789"}, "base": filler(20_000)})
                    .to_string()
            });
            return (body, false);
        }
        let listed = |numbers: std::ops::Range<usize>, bytes: usize| {
            json!(numbers
                .map(|number| json!({"number": number, "state": "open", "updated_at": "2026-12-20T00:00:00Z", "body": filler(bytes)}))
                .collect::<Vec<_>>())
            .to_string()
        };
        if path.starts_with("pulls?") {
            return (self.pulls.get_or_init(|| listed(10_000..10_000 + BOARD_PULLS, 20_000)), false);
        }
        assert!(path.starts_with("issues?"), "unexpected read {endpoint}");
        let pages = self.issues.get_or_init(|| (0..ISSUES / 100).map(|page| listed(page * 100 + 1..page * 100 + 101, 8_000)).collect());
        let page = path.split("&page=").nth(1).and_then(|page| page.split('&').next()?.parse::<usize>().ok()).expect("page");
        (&pages[page - 1], page < pages.len())
    }

    fn graphql(query: &str) -> String {
        let mut repository = serde_json::Map::new();
        for number in subjects(query, "pullRequest(number:") {
            // One node answers both the bound observation's selection and the board's.
            let contexts = json!({"nodes": vec![json!({"databaseId": 1, "name": "ci", "url": "https://github.com/team/repo/actions/runs/1",
                "conclusion": "SUCCESS", "status": "COMPLETED"}); 40], "pageInfo": {"hasNextPage": false}});
            repository.insert(
                format!("pr{number}"),
                json!({"number": number, "title": format!("Change {number}"), "state": "OPEN", "isDraft": false, "reviewDecision": null,
                    "url": format!("https://github.com/team/repo/pull/{number}"), "mergedAt": null, "mergeStateStatus": "CLEAN",
                    "headRefOid": "0123456789012345678901234567890123456789", "mergeable": "MERGEABLE", "author": {"login": "crew"},
                    "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": contexts}}}]}}),
            );
        }
        for number in subjects(query, "issue(number:") {
            repository.insert(
                format!("issue{number}"),
                json!({"number": number, "title": format!("Issue {number}"), "state": "OPEN", "updatedAt": "2026-12-20T00:00:00Z",
                    "url": format!("https://github.com/team/repo/issues/{number}"), "closedAt": null,
                    "labels": {"nodes": [{"name": "ready"}], "pageInfo": {"hasNextPage": false}}, "blockedBy": {"totalCount": 0, "nodes": []},
                    "closedByPullRequestsReferences": {"nodes": [], "pageInfo": {"hasNextPage": false}},
                    "parent": null, "issueType": {"name": "Task"}}),
            );
        }
        json!({"data": {"rateLimit": {"cost": 1, "remaining": 4000}, "repository": Value::Object(repository)}}).to_string()
    }
}

#[async_trait]
impl CommandRunner for QuietForge {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(cmd, args, cwd, label).await.map(|output| output.stdout)
    }
    async fn run_output(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        assert_eq!((cmd, args[0]), ("gh", "api"));
        let stdout = if args[1] == "graphql" {
            format!("HTTP/2 200 OK\r\n\r\n{}", Self::graphql(args[4]))
        } else if args.get(4) == Some(&"If-None-Match: quiet") {
            "HTTP/2 304 Not Modified\r\nETag: quiet\r\n\r\n".into()
        } else {
            let (body, more) = self.rest(args[2]);
            let link = if more { "Link: <next>; rel=\"next\"\r\n" } else { "" };
            format!("HTTP/2 200 OK\r\nETag: quiet\r\n{link}\r\n{body}")
        };
        Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
    }
    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        false
    }
}

/// The host as the daemon has it: factories for its life, a provider built for each observation.
struct Host {
    forge: Arc<QuietForge>,
    config: TestConfig,
    environment: EnvironmentBag,
    changes: GitHubChangeRequestFactory,
    issues: GitHubIssueProviderFactory,
}

impl Host {
    async fn pull_pass(&self) {
        let tracker: Arc<dyn ChangeRequestTracker> =
            self.changes.probe(&self.environment, &self.config, &ExecutionEnvironmentPath::new("/"), self.forge.clone()).await.unwrap();
        let numbers = (1..=PULLS as u64).collect::<Vec<_>>();
        assert_eq!(tracker.observe_bound(&numbers, &Default::default(), None).await.expect("observed").len(), PULLS);
    }

    async fn board_pass(&self) {
        let issues: Arc<dyn IssueProvider> =
            self.issues.probe(&self.environment, &self.config, &ExecutionEnvironmentPath::new("/"), self.forge.clone()).await.unwrap();
        let source = IssueSource { service: "https://github.com".into(), scope: "team/repo".into() };
        let board = issues.dispatch_board(&source).await.expect("board");
        assert_eq!((board.issues.len(), board.pull_requests.len()), (ISSUES, BOARD_PULLS));
    }

    fn pass(&self, board: bool) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            if board {
                self.board_pass().await
            } else {
                self.pull_pass().await
            }
        });
    }
}

fn directory_bytes(directory: &Path) -> usize {
    let files = std::fs::read_dir(directory).into_iter().flatten().flatten();
    files.filter_map(|entry| entry.metadata().ok()).filter(|file| file.is_file()).map(|file| file.len() as usize).sum()
}

/// Bytes glibc holds free, and bytes resident. Zero where neither can be read.
fn held() -> (usize, usize) {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        #[repr(C)]
        struct MallInfo {
            fields: [usize; 10],
        }
        extern "C" {
            fn mallinfo2() -> MallInfo;
        }
        // Process-wide counters; takes no input.
        let free = unsafe { mallinfo2() }.fields[8];
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let resident = status.lines().find_map(|line| line.strip_prefix("VmRSS:")?.trim().strip_suffix(" kB")?.parse::<usize>().ok());
        (free, resident.unwrap_or(0) * 1024)
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    (0, 0)
}

struct Measured {
    file: usize,
    allocated: usize,
    peak: usize,
    free_growth: usize,
}

fn measure(host: &Host, board: bool, directory: &Path) -> Measured {
    let name = if board { "board" } else { "pulls" };
    // The first pass collects, and a second settles what the first left to it.
    std::thread::scope(|scope| {
        scope.spawn(|| (0..2).for_each(|_| host.pass(board))).join().unwrap();
    });
    let file = directory_bytes(directory);
    let (allocated, live) = (ALLOCATED.load(Ordering::Relaxed), LIVE.load(Ordering::Relaxed));
    PEAK.store(live, Ordering::Relaxed);
    host.pass(board);
    let allocated = ALLOCATED.load(Ordering::Relaxed) - allocated;
    let peak = PEAK.load(Ordering::Relaxed) - live;
    // One pass on each thread in turn, all still alive when the memory is read, as a daemon's are.
    let before = held();
    let done = std::sync::Barrier::new(THREADS + 1);
    let turn = std::sync::Mutex::new(());
    let after = std::thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(|| {
                {
                    let _turn = turn.lock().unwrap();
                    host.pass(board);
                }
                done.wait();
                done.wait();
            });
        }
        done.wait();
        let after = held();
        done.wait();
        after
    });
    let free_growth = after.0.saturating_sub(before.0);
    let mb = |bytes: usize| bytes as f64 / MB as f64;
    println!(
        "{name}: file {:.2} MB; one quiet pass allocates {:.2} MB, peak {:.2} MB; held after {THREADS} threads: free {:.2} MB, resident {:.2} MB",
        mb(file), mb(allocated), mb(peak), mb(free_growth), mb(after.1.saturating_sub(before.1))
    );
    Measured { file, allocated, peak, free_growth }
}

// #5149: with 771 followed pull requests, and with a full dispatch board, a quiet pass allocates
// a few MB and leaves a few MB on the 32 threads it ran on. One test owns the allocator.
#[test]
fn a_quiet_poll_leaves_little_memory_behind() {
    let state = tempfile::tempdir().unwrap();
    let host =
        Host {
            forge: Arc::new(QuietForge::default()),
            config: TestConfig::new(state.path()),
            environment: EnvironmentBag::new()
                .with(EnvironmentAssertion::binary("gh", "/usr/bin/gh"))
                .with(EnvironmentAssertion::remote_host("github.com", "team", "repo", "origin")),
            changes: GitHubChangeRequestFactory::default(),
            issues: GitHubIssueProviderFactory::default(),
        };
    let cache = state.path().join("forge-cache/github");
    let pulls = measure(&host, false, &cache.join("observations"));
    let board = measure(&host, true, &cache.join("boards"));
    println!("rest: {:.2} MB", directory_bytes(&cache.join("rest")) as f64 / MB as f64);
    assert!(pulls.file <= 11 * MB / 10, "a followed pull request keeps hashes, not replies: {}", pulls.file);
    for (name, measured) in [("pulls", pulls), ("board", board)] {
        assert!(measured.file <= 2 * MB, "{name} file {}", measured.file);
        assert!(measured.allocated <= 10 * MB, "{name} allocated {}", measured.allocated);
        assert!(measured.peak <= 5 * MB, "{name} peak {}", measured.peak);
        assert!(measured.free_growth <= 20 * MB, "{name} held {}", measured.free_growth);
    }
}

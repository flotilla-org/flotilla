//! Shared mock runner for discovery tests.
//!
//! Provides `DiscoveryMockRunner` — a `CommandRunner` that returns canned
//! responses keyed by `(cmd, args)` and tracks which `cwd` paths and
//! `exists` calls were made.

pub mod environment;
pub mod native_process;
#[cfg(target_os = "linux")]
pub mod native_terminal;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command as ProcessCommand,
    sync::{Arc, Mutex, RwLock},
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_change_request::ChangeRequestTracker;
use flotilla_discovery::{DiscoveryRuntime, FactoryRegistry};
use flotilla_discovery_api::provider_config::ProviderConfigView;
use flotilla_discovery_api::EnvironmentBag;
use flotilla_discovery_api::{Factory, ProviderCategory, ProviderDescriptor, UnmetRequirement};
use flotilla_issue_tracker::IssueProvider;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::{
    issue_query::{IssueQuery, IssueResultPage},
    AheadBehind, ChangeRequest, ChangeRequestStatus, Checkout, CommitInfo, Issue, IssueChangeset, IssueRef, IssueSource, IssueState,
    RepoIdentity, TerminalStatus, WorkingTreeStatus,
};
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandOutput;
use flotilla_provider_runtime::CommandRunner;
use flotilla_provider_runtime::EnvVars;
use flotilla_provider_runtime::ProcessCommandRunner;
use flotilla_terminal::{TerminalPool, TerminalSessionLiveness};
use flotilla_vcs::providers::git_worktree::GitWorktreeStrategy;
use flotilla_vcs::providers::VcsInspection;
use flotilla_vcs::vcs::CheckoutVcsResolver;
use flotilla_vcs::vcs::EnumeratedCheckout;
use flotilla_vcs::vcs::FlotillaVcs;
use flotilla_vcs::vcs::GitCheckoutStrategy;
use flotilla_vcs::vcs::Vcs;
use flotilla_vcs::BranchInfo;
use tokio::sync::Mutex as TokioMutex;

struct TestVcsResolver(Arc<dyn CommandRunner>);

#[async_trait]
impl CheckoutVcsResolver for TestVcsResolver {
    async fn vcs_for(&self, _environment: Option<&flotilla_protocol::EnvironmentId>, path: &Path) -> Result<Arc<dyn Vcs>, String> {
        Ok(Arc::new(FlotillaVcs::new(
            ExecutionEnvironmentPath::new(path),
            Arc::clone(&self.0),
            GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new(
                flotilla_config::default_checkout_path(),
                Arc::clone(&self.0),
            ))),
        )))
    }

    async fn vcs_for_env_ref(&self, _env_ref: &str, path: &Path) -> Result<Arc<dyn Vcs>, String> {
        self.vcs_for(None, path).await
    }
}

pub fn test_vcs_resolver(runner: Arc<dyn CommandRunner>) -> Arc<dyn CheckoutVcsResolver> {
    Arc::new(TestVcsResolver(runner))
}

type ResponseMap = HashMap<(String, String), Vec<Result<String, String>>>;

pub struct DiscoveryMockRunnerBuilder {
    responses: ResponseMap,
    tool_exists: HashMap<String, bool>,
    files: HashMap<PathBuf, String>,
    host_directories: bool,
}

pub struct DiscoveryMockRunner {
    responses: Mutex<ResponseMap>,
    tool_exists: HashMap<String, bool>,
    files: Mutex<HashMap<PathBuf, String>>,
    seen_cwds: Mutex<Vec<PathBuf>>,
    exists_calls: Mutex<Vec<(String, String)>>,
    host_directories: bool,
}

/// The directory commands a runner with host directories runs for real.
const DIRECTORY_COMMANDS: &[&str] = &["mkdir", "rmdir", "mv"];

pub struct MergedPrProcessRunner {
    pr_number: u64,
}

impl MergedPrProcessRunner {
    pub fn new(pr_number: u64) -> Self {
        Self { pr_number }
    }

    async fn response(&self, cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let head = ProcessCommandRunner.run("git", &["rev-parse", "HEAD"], cwd, label).await?;
        Ok(format!(
            r#"[{{"number":{},"state":"MERGED","mergedAt":"2026-07-22T00:00:00Z","baseRefName":"main","headRefOid":"{}"}}]"#,
            self.pr_number,
            head.trim()
        ))
    }
}

#[async_trait]
impl CommandRunner for MergedPrProcessRunner {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        if cmd == "gh" {
            self.response(cwd, label).await
        } else {
            ProcessCommandRunner.run(cmd, args, cwd, label).await
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        if cmd == "gh" {
            Ok(CommandOutput { stdout: self.response(cwd, label).await?, stderr: String::new(), exit_code: Some(0) })
        } else {
            ProcessCommandRunner.run_output(cmd, args, cwd, label).await
        }
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        ProcessCommandRunner.exists(cmd, args).await
    }
}

pub struct TestEnvVars {
    vars: HashMap<String, String>,
    host_os: String,
}

impl Default for TestEnvVars {
    fn default() -> Self {
        Self { vars: HashMap::new(), host_os: "linux".to_string() }
    }
}

impl DiscoveryMockRunner {
    pub fn builder() -> DiscoveryMockRunnerBuilder {
        DiscoveryMockRunnerBuilder {
            responses: HashMap::new(),
            tool_exists: HashMap::new(),
            files: HashMap::new(),
            host_directories: false,
        }
    }

    #[allow(dead_code)]
    pub fn saw_cwd(&self, cwd: &Path) -> bool {
        self.seen_cwds.lock().expect("lock poisoned").iter().any(|p| p == cwd)
    }

    #[allow(dead_code)]
    pub fn exists_call_count(&self, cmd: &str) -> usize {
        self.exists_calls.lock().expect("lock poisoned").iter().filter(|(called, _)| called == cmd).count()
    }
}

pub fn init_git_repo(path: &Path) {
    std::fs::create_dir_all(path).expect("create repo dir");
    let status = ProcessCommand::new("git").args(["init", "--initial-branch=main"]).arg(path).status().expect("run git init");
    assert!(status.success(), "git init should succeed");

    let repo = path.to_str().expect("repo path utf8");
    let status =
        ProcessCommand::new("git").args(["-C", repo, "config", "user.name", "Flotilla Tests"]).status().expect("configure git user.name");
    assert!(status.success(), "git config user.name should succeed");

    let status = ProcessCommand::new("git")
        .args(["-C", repo, "config", "user.email", "flotilla@example.com"])
        .status()
        .expect("configure git user.email");
    assert!(status.success(), "git config user.email should succeed");

    std::fs::write(path.join("README.md"), "hello\n").expect("write README");
    let status = ProcessCommand::new("git").args(["-C", repo, "add", "README.md"]).status().expect("run git add");
    assert!(status.success(), "git add should succeed");

    let status = ProcessCommand::new("git").args(["-C", repo, "commit", "-m", "init"]).status().expect("run git commit");
    assert!(status.success(), "git commit should succeed");
}

pub fn init_git_repo_with_remote(path: &Path, remote: &str) -> RepoIdentity {
    init_git_repo(path);
    let repo = path.to_str().expect("repo path utf8");
    let status = ProcessCommand::new("git").args(["-C", repo, "remote", "add", "origin", remote]).status().expect("git remote add origin");
    assert!(status.success(), "git remote add origin should succeed");
    RepoIdentity::from_remote_url(remote).expect("remote should produce repo identity")
}

#[derive(Default)]
pub struct FakeDiscoveryProviders {
    pub checkout_manager: Option<Arc<dyn Vcs>>,
    pub change_request: Option<Arc<dyn ChangeRequestTracker>>,
    pub issue_tracker: Option<Arc<dyn IssueProvider>>,
    pub terminal_pool: Option<Arc<dyn TerminalPool>>,
}

impl FakeDiscoveryProviders {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_checkout_manager(mut self, provider: Arc<dyn Vcs>) -> Self {
        self.checkout_manager = Some(provider);
        self
    }

    pub fn with_change_request(mut self, provider: Arc<dyn ChangeRequestTracker>) -> Self {
        self.change_request = Some(provider);
        self
    }

    pub fn with_issue_tracker(mut self, provider: Arc<dyn IssueProvider>) -> Self {
        self.issue_tracker = Some(provider);
        self
    }

    pub fn with_terminal_pool(mut self, provider: Arc<dyn TerminalPool>) -> Self {
        self.terminal_pool = Some(provider);
        self
    }
}

impl DiscoveryMockRunnerBuilder {
    pub fn on_run(mut self, cmd: &str, args: &[&str], response: Result<String, String>) -> Self {
        let key = (cmd.to_string(), args.join(" "));
        self.responses.entry(key).or_default().push(response);
        self
    }

    pub fn tool_exists(mut self, cmd: &str, exists: bool) -> Self {
        self.tool_exists.insert(cmd.to_string(), exists);
        self
    }

    pub fn with_file(mut self, path: impl Into<PathBuf>, content: impl Into<String>) -> Self {
        self.files.insert(path.into(), content.into());
        self
    }

    /// Directories are the host's own: `mkdir`, `rmdir`, `mv`, `rm -rf` and path
    /// checks reach the real filesystem, as the daemon's own checks of its host do.
    pub fn with_host_directories(mut self) -> Self {
        self.host_directories = true;
        self
    }

    pub fn build(self) -> DiscoveryMockRunner {
        DiscoveryMockRunner {
            responses: Mutex::new(self.responses),
            tool_exists: self.tool_exists,
            files: Mutex::new(self.files),
            seen_cwds: Mutex::new(Vec::new()),
            exists_calls: Mutex::new(Vec::new()),
            host_directories: self.host_directories,
        }
    }
}

impl TestEnvVars {
    pub fn new<K, V, I>(vars: I) -> Self
    where
        K: Into<String>,
        V: Into<String>,
        I: IntoIterator<Item = (K, V)>,
    {
        Self { vars: vars.into_iter().map(|(key, value)| (key.into(), value.into())).collect(), ..Self::default() }
    }

    pub fn with_host_os(mut self, host_os: impl Into<String>) -> Self {
        self.host_os = host_os.into();
        self
    }
}

impl EnvVars for TestEnvVars {
    fn get(&self, key: &str) -> Option<String> {
        self.vars.get(key).cloned()
    }

    fn host_os(&self) -> &str {
        &self.host_os
    }
}

#[async_trait]
impl CommandRunner for DiscoveryMockRunner {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
        self.seen_cwds.lock().expect("lock poisoned").push(cwd.to_path_buf());
        if cmd == "pwd" && args == ["-P"] {
            return Ok(format!("{}\n", cwd.display()));
        }
        let removes_checkout = cmd == "sh" && args.get(2) == Some(&"flotilla-remove-checkout");
        if self.host_directories && (DIRECTORY_COMMANDS.contains(&cmd) || cmd == "rm" && args.starts_with(&["-rf"]) || removes_checkout) {
            return ProcessCommandRunner.run(cmd, args, cwd, _label).await;
        }
        let key = (cmd.to_string(), args.join(" "));
        let mut map = self.responses.lock().expect("lock poisoned");
        if let Some(queue) = map.get_mut(&key) {
            if !queue.is_empty() {
                return queue.remove(0);
            }
        }
        // Process boundary: model runtime exclusion and launch-specific receipt
        // operations against the same in-memory files used by adapter writes.
        // Explicit canned responses above can still inject transport failures.
        // Answer the work-tree probe the way Git would for this directory, so
        // plain-directory fixtures stay plain for repository detection too.
        if cmd == "git" && args == ["rev-parse", "--is-inside-work-tree"] {
            return if cwd.join(".git").exists() {
                Ok("true\n".into())
            } else {
                Err("fatal: not a git repository (or any of the parent directories): .git".into())
            };
        }
        if cmd == "git" && args == ["rev-parse", "--git-path", "info/exclude"] {
            return Ok(".git/info/exclude\n".into());
        }
        // The recorded `.flotilla/` exclusion ignores every runtime path under it.
        if cmd == "git" && args.len() == 4 && args[..3] == ["check-ignore", "--quiet", "--"] && args[3].starts_with(".flotilla/") {
            return Ok(String::new());
        }
        if cmd == "sh" && args.iter().any(|arg| arg.starts_with("set -eu; exclude=")) {
            self.files.lock().expect("lock poisoned").insert(cwd.join(".git/info/exclude"), ".flotilla/\n".into());
            return Ok(String::new());
        }
        if cmd == "sh" && args.get(2) == Some(&"flotilla-agent-exits") {
            let files = self.files.lock().expect("lock poisoned");
            return Ok(args[3..]
                .iter()
                .enumerate()
                .map(|(index, path)| {
                    let value = files.get(Path::new(path)).map_or_else(
                        || "-".to_string(),
                        |value| value.trim().parse::<i32>().map_or_else(|_| "E".to_string(), |value| value.to_string()),
                    );
                    format!("{index}\t{value}\n")
                })
                .collect());
        }
        if cmd == "rm" && args.starts_with(&["-f", "--"]) {
            let mut files = self.files.lock().expect("lock poisoned");
            for path in &args[2..] {
                files.remove(&cwd.join(path));
            }
            return Ok(String::new());
        }
        Err(format!("DiscoveryMockRunner: no response for {cmd} {}", args.join(" ")))
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        match self.run(cmd, args, cwd, label).await {
            Ok(stdout) => Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) }),
            Err(stderr) => Ok(CommandOutput { stdout: String::new(), stderr, exit_code: Some(1) }),
        }
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.exists_calls.lock().expect("lock poisoned").push((cmd.to_string(), args.join(" ")));
        self.tool_exists.get(cmd).copied().unwrap_or(false)
    }

    async fn path_exists(&self, path: &Path) -> Result<bool, String> {
        if self.host_directories {
            return tokio::fs::try_exists(path).await.map_err(|error| error.to_string());
        }
        Ok(true)
    }

    async fn ensure_file(&self, path: &Path, content: &str) -> Result<String, String> {
        let mut files = self.files.lock().expect("lock poisoned");
        Ok(files.entry(path.to_path_buf()).or_insert_with(|| content.to_owned()).clone())
    }

    async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
        self.files.lock().expect("lock poisoned").insert(path.to_path_buf(), content.to_owned());
        Ok(())
    }

    async fn write_file_with_mode(&self, path: &Path, content: &str, _mode: u32) -> Result<(), String> {
        self.write_file(path, content).await
    }

    async fn read_file_to(&self, source: &Path, destination: &Path) -> Result<(), String> {
        tokio::fs::copy(source, destination).await.map(|_| ()).map_err(|error| error.to_string())
    }

    async fn write_file_from(&self, source: &Path, destination: &Path) -> Result<(), String> {
        tokio::fs::copy(source, destination).await.map(|_| ()).map_err(|error| error.to_string())
    }
}
/// Build a `DiscoveryRuntime` that uses no-op env and a minimal fake runner
/// (only responds to `git --version`). Avoids probing ambient host tools.
pub fn fake_discovery(_legacy_mode: bool) -> flotilla_discovery::DiscoveryRuntime {
    minimal_discovery_runtime(std::sync::Arc::new(
        DiscoveryMockRunner::builder().on_run("git", &["--version"], Ok("git version 2.43.0".into())).build(),
    ))
}

pub fn fake_discovery_on_host_os(legacy_mode: bool, host_os: &str) -> flotilla_discovery::DiscoveryRuntime {
    let mut discovery = fake_discovery(legacy_mode);
    discovery.env = std::sync::Arc::new(TestEnvVars::new([("FLOTILLA_PROBE_MODELS", "")]).with_host_os(host_os));
    discovery
}

/// Like [`fake_discovery`], but the host's directories are real and its home is `home`,
/// so checkouts the daemon provisions on its host land under `home`.
pub fn fake_discovery_with_host_directories(home: &Path) -> flotilla_discovery::DiscoveryRuntime {
    let mut discovery = minimal_discovery_runtime(std::sync::Arc::new(
        DiscoveryMockRunner::builder().on_run("git", &["--version"], Ok("git version 2.43.0".into())).with_host_directories().build(),
    ));
    discovery.env = std::sync::Arc::new(TestEnvVars::new([("FLOTILLA_PROBE_MODELS", String::new()), ("HOME", home.display().to_string())]));
    discovery
}

/// Build a `DiscoveryRuntime` whose local environment runs entirely through
/// the given (typically mock) command runner.
pub fn fake_discovery_with_runner(_legacy_mode: bool, runner: std::sync::Arc<dyn CommandRunner>) -> flotilla_discovery::DiscoveryRuntime {
    minimal_discovery_runtime(runner)
}

/// Build a `DiscoveryRuntime` that allows real git commands while still
/// avoiding ambient host-tool probes like gh, Codex, Claude, or cmux.
/// The simulated host owns its blocking-probe budget, so concurrent tests in one
/// process cannot exhaust each other's.
pub fn git_process_discovery(_legacy_mode: bool) -> flotilla_discovery::DiscoveryRuntime {
    let mut discovery = minimal_discovery_runtime(std::sync::Arc::new(flotilla_provider_runtime::ProcessCommandRunner));
    discovery.blocking_probe = flotilla_provider_runtime::blocking_probe::BlockingProbe::isolated();
    discovery
}

// Process boundary: ordinary discovery fixtures model a controller with valid forge credentials.
struct AvailableObservationCredential;
#[async_trait]
impl flotilla_discovery::observation_credentials::ObservationCredentialProbe for AvailableObservationCredential {
    async fn available(&self, _: &dyn CommandRunner, _: &str) -> bool {
        true
    }
}

fn minimal_discovery_runtime(runner: std::sync::Arc<dyn CommandRunner>) -> flotilla_discovery::DiscoveryRuntime {
    // One client for the runtime and its factories, built on its first request: a build loads the
    // TLS root store (~20ms on Linux, seconds the first time in a process on macOS), and most test
    // daemons send no request at all.
    let http: Arc<dyn flotilla_provider_runtime::HttpClient> = Arc::new(flotilla_provider_runtime::LazyHttpClient::default());
    DiscoveryRuntime::builder()
        .http(Arc::clone(&http))
        .observation_credentials(flotilla_discovery::observation_credentials::ObservationCredentials::new(Arc::new(
            AvailableObservationCredential,
        )))
        .runner(runner)
        .env(std::sync::Arc::new(TestEnvVars::new([("FLOTILLA_PROBE_MODELS", "")])))
        .available_space_probe(fixed_available_space_probe())
        .blocking_probe(flotilla_provider_runtime::blocking_probe::BlockingProbe::isolated())
        .host_detectors(std::sync::Arc::new(vec![Box::new(flotilla_discovery_api::detectors::CommandDetector::new(
            "git",
            &["--version"],
            flotilla_discovery_api::detectors::parse_first_dotted_version,
        ))]))
        .repo_detectors(flotilla_discovery::detectors::default_repo_detectors())
        .factories({
            let mut factories = flotilla_discovery::FactoryRegistry::with_http_client(http);
            factories.terminal_pools.push(Box::new(FakeTerminalPoolFactory(Arc::new(FakeTerminalPool::always_running()))));
            factories
        })
        .build()
}
// ---------------------------------------------------------------------------
// Fake providers for integration / E2E tests
// ---------------------------------------------------------------------------

/// A configurable fake issue tracker for integration and E2E tests.
///
/// Pre-seed issues via `add_issues()`, then pass to a `DiscoveryRuntime`
/// via `FakeIssueProviderFactory`. All methods operate on the shared store,
/// so issues added after construction are visible to subsequent calls.
pub struct FakeIssueProvider {
    /// Shared issue store: Vec<(id, Issue)> preserving insertion order.
    pub issues: Arc<TokioMutex<Vec<(String, Issue)>>>,
    /// IDs that were requested via `fetch_by_ids`, for test assertions.
    pub fetched_by_id: Arc<TokioMutex<Vec<Vec<String>>>>,
}

impl Default for FakeIssueProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeIssueProvider {
    pub fn new() -> Self {
        Self { issues: Arc::new(TokioMutex::new(Vec::new())), fetched_by_id: Arc::new(TokioMutex::new(Vec::new())) }
    }

    /// Pre-seed the issue store.
    pub async fn add_issues(&self, issues: Vec<(String, Issue)>) {
        self.issues.lock().await.extend(issues);
    }
}

#[async_trait::async_trait]
impl IssueProvider for FakeIssueProvider {
    fn supports(&self, _source: &IssueSource) -> bool {
        true
    }

    async fn query(&self, source: &IssueSource, params: &IssueQuery, page: u32, count: usize) -> Result<IssueResultPage, String> {
        let store = self.issues.lock().await;
        let mut matching = store
            .iter()
            .filter(|(_, issue)| issue.state == IssueState::Open)
            .filter(|(_, issue)| params.search.as_ref().is_none_or(|query| issue.title.to_lowercase().contains(&query.to_lowercase())))
            .cloned()
            .collect::<Vec<_>>();
        matching.sort_by(|(left_id, left), (right_id, right)| right.as_of.cmp(&left.as_of).then_with(|| left_id.cmp(right_id)));
        let start = (page.saturating_sub(1) as usize) * count;
        let items = matching
            .iter()
            .skip(start)
            .take(count)
            .map(|(id, issue)| {
                let mut issue = issue.clone();
                issue.reference = IssueRef { source: source.clone(), id: id.clone() };
                issue.observed_at = Some(flotilla_resources::clock::now());
                issue
            })
            .collect();
        let has_more = start + count < matching.len();
        Ok(IssueResultPage { items, total: u32::try_from(matching.len()).ok(), has_more })
    }

    async fn fetch_by_id(&self, reference: &IssueRef) -> Result<Issue, String> {
        self.fetched_by_id.lock().await.push(vec![reference.id.clone()]);
        let store = self.issues.lock().await;
        store
            .iter()
            .find(|(id, _)| id == &reference.id)
            .map(|(id, issue)| {
                let mut issue = issue.clone();
                issue.reference = IssueRef { source: reference.source.clone(), id: id.clone() };
                issue.observed_at = Some(flotilla_resources::clock::now());
                issue
            })
            .ok_or_else(|| format!("issue {} not found", reference.id))
    }

    async fn fetch_by_ids(&self, source: &IssueSource, ids: &[String]) -> Result<Vec<Issue>, String> {
        self.fetched_by_id.lock().await.push(ids.to_vec());
        let store = self.issues.lock().await;
        Ok(store
            .iter()
            .filter(|(id, _)| ids.contains(id))
            .map(|(id, issue)| {
                let mut issue = issue.clone();
                issue.reference = IssueRef { source: source.clone(), id: id.clone() };
                issue.observed_at = Some(flotilla_resources::clock::now());
                issue
            })
            .collect())
    }

    async fn list_changed_since(&self, source: &IssueSource, since: &str, count: usize) -> Result<IssueChangeset, String> {
        let since =
            DateTime::parse_from_rfc3339(since).map_err(|error| format!("invalid changed-since cursor: {error}"))?.with_timezone(&Utc);
        let store = self.issues.lock().await;
        let mut changes = store.iter().filter(|(_, issue)| issue.as_of > since).cloned().collect::<Vec<_>>();
        changes.sort_by(|(left_id, left), (right_id, right)| right.as_of.cmp(&left.as_of).then_with(|| left_id.cmp(right_id)));
        let has_more = changes.len() > count;
        let mut updated = Vec::new();
        let mut closed = Vec::new();
        for (id, mut issue) in changes.into_iter().take(count) {
            let reference = IssueRef { source: source.clone(), id };
            if issue.state == IssueState::Open {
                issue.reference = reference;
                issue.observed_at = Some(flotilla_resources::clock::now());
                updated.push(issue);
            } else {
                closed.push(reference);
            }
        }
        Ok(IssueChangeset { updated, closed, has_more })
    }

    async fn open_in_browser(&self, _reference: &IssueRef) -> Result<(), String> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// FakeVcsState — shared state for FakeVcs + FakeCheckoutManager
// ---------------------------------------------------------------------------

/// Shared in-memory VCS state for fake providers.
///
/// Construct with [`FakeVcsStateBuilder`] and share via `Arc<RwLock<FakeVcsState>>`.
/// Both [`FakeVcs`] and [`FakeCheckoutManager`] read from (and write to) this state.
pub struct FakeVcsState {
    pub root: PathBuf,
    pub branches: Vec<BranchInfo>,
    pub remote_branches: Vec<String>,
    pub checkouts: Vec<(PathBuf, Checkout)>,
    pub commit_log: Vec<CommitInfo>,
    /// Per-branch ahead/behind overrides. If absent for a branch, returns `Err`.
    pub ahead_behind: std::collections::HashMap<String, AheadBehind>,
    /// Per-checkout-path working tree overrides. If absent for a path, returns `Err`.
    pub working_tree: std::collections::HashMap<PathBuf, WorkingTreeStatus>,
}

impl FakeVcsState {
    pub fn builder(root: impl Into<PathBuf>) -> FakeVcsStateBuilder {
        FakeVcsStateBuilder::new(root)
    }
}

// ---------------------------------------------------------------------------
// FakeVcsStateBuilder
// ---------------------------------------------------------------------------

pub struct FakeVcsStateBuilder {
    root: PathBuf,
    branches: Vec<BranchInfo>,
    remote_branches: Vec<String>,
    checkouts: Vec<(PathBuf, Checkout)>,
    commit_log: Vec<CommitInfo>,
    ahead_behind: std::collections::HashMap<String, AheadBehind>,
    working_tree: std::collections::HashMap<PathBuf, WorkingTreeStatus>,
}

impl FakeVcsStateBuilder {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            branches: Vec::new(),
            remote_branches: Vec::new(),
            checkouts: Vec::new(),
            commit_log: Vec::new(),
            ahead_behind: std::collections::HashMap::new(),
            working_tree: std::collections::HashMap::new(),
        }
    }

    pub fn root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = root.into();
        self
    }

    pub fn branch(mut self, name: impl Into<String>, is_trunk: bool) -> Self {
        self.branches.push(BranchInfo { name: name.into(), is_trunk });
        self
    }

    pub fn remote_branch(mut self, name: impl Into<String>) -> Self {
        self.remote_branches.push(name.into());
        self
    }

    pub fn checkout(self, branch: impl Into<String>) -> CheckoutBuilder {
        CheckoutBuilder::new(self, branch.into())
    }

    /// Add a [`Checkout`] directly without going through the builder DSL.
    ///
    /// Useful when a test needs full control over the checkout fixture.
    pub fn checkout_raw(mut self, path: impl Into<PathBuf>, checkout: Checkout) -> Self {
        self.checkouts.push((path.into(), checkout));
        self
    }

    pub fn commit(mut self, info: CommitInfo) -> Self {
        self.commit_log.push(info);
        self
    }

    pub fn build(self) -> Arc<RwLock<FakeVcsState>> {
        Arc::new(RwLock::new(FakeVcsState {
            root: self.root,
            branches: self.branches,
            remote_branches: self.remote_branches,
            checkouts: self.checkouts,
            commit_log: self.commit_log,
            ahead_behind: self.ahead_behind,
            working_tree: self.working_tree,
        }))
    }
}

// ---------------------------------------------------------------------------
// CheckoutBuilder — fluent builder for individual Checkout entries
// ---------------------------------------------------------------------------

pub struct CheckoutBuilder {
    parent: FakeVcsStateBuilder,
    branch: String,
    path: Option<PathBuf>,
    is_main: bool,
}

impl CheckoutBuilder {
    fn new(parent: FakeVcsStateBuilder, branch: String) -> Self {
        Self { parent, branch, path: None, is_main: false }
    }

    /// Override the checkout path. Without this, the path defaults to
    /// `root.join(branch.replace('/', "-"))`.
    pub fn path(mut self, path: impl Into<PathBuf>) -> Self {
        self.path = Some(path.into());
        self
    }

    // Fluent builder setter, matching the checkout property.
    #[allow(clippy::wrong_self_convention)]
    pub fn is_main(mut self, yes: bool) -> Self {
        self.is_main = yes;
        self
    }

    pub fn build(mut self) -> FakeVcsStateBuilder {
        let path = self.path.unwrap_or_else(|| self.parent.root.join(self.branch.replace('/', "-")));
        let checkout = Checkout {
            branch: self.branch,
            is_main: self.is_main,
            trunk_ahead_behind: None,
            remote_ahead_behind: None,
            working_tree: None,
            last_commit: None,
            host_name: None,
            environment_id: None,
        };
        self.parent.checkouts.push((path, checkout));
        self.parent
    }
}

// ---------------------------------------------------------------------------
// FakeVcs
// ---------------------------------------------------------------------------

/// In-memory [`VcsInspection`] implementation backed by [`FakeVcsState`].
pub struct FakeVcs {
    state: Arc<RwLock<FakeVcsState>>,
}

impl FakeVcs {
    pub fn new(state: Arc<RwLock<FakeVcsState>>) -> Self {
        Self { state }
    }
}

#[async_trait::async_trait]
impl VcsInspection for FakeVcs {
    async fn resolve_repo_root(&self, path: &ExecutionEnvironmentPath) -> Option<ExecutionEnvironmentPath> {
        let state = self.state.read().expect("FakeVcs state poisoned");
        if path.as_path().starts_with(&state.root) {
            Some(ExecutionEnvironmentPath::new(&state.root))
        } else {
            None
        }
    }

    async fn list_local_branches(&self, _repo_root: &ExecutionEnvironmentPath) -> Result<Vec<BranchInfo>, String> {
        Ok(self.state.read().expect("FakeVcs state poisoned").branches.clone())
    }

    async fn list_remote_branches(&self, _repo_root: &ExecutionEnvironmentPath) -> Result<Vec<String>, String> {
        Ok(self.state.read().expect("FakeVcs state poisoned").remote_branches.clone())
    }

    async fn commit_log(&self, _repo_root: &ExecutionEnvironmentPath, _branch: &str, limit: usize) -> Result<Vec<CommitInfo>, String> {
        Ok(self.state.read().expect("FakeVcs state poisoned").commit_log.iter().take(limit).cloned().collect())
    }

    async fn ahead_behind(&self, _repo_root: &ExecutionEnvironmentPath, branch: &str, _reference: &str) -> Result<AheadBehind, String> {
        let state = self.state.read().expect("FakeVcs state poisoned");
        state.ahead_behind.get(branch).cloned().ok_or_else(|| format!("FakeVcs: ahead_behind not configured for branch {branch:?}"))
    }

    async fn working_tree_status(
        &self,
        _repo_root: &ExecutionEnvironmentPath,
        checkout_path: &ExecutionEnvironmentPath,
    ) -> Result<WorkingTreeStatus, String> {
        let state = self.state.read().expect("FakeVcs state poisoned");
        state
            .working_tree
            .get(checkout_path.as_path())
            .cloned()
            .ok_or_else(|| format!("FakeVcs: working_tree_status not configured for {}", checkout_path))
    }
}

// ---------------------------------------------------------------------------
// FakeCheckoutManager — state-backed, replaces the old TokioMutex version
// ---------------------------------------------------------------------------

/// A configurable fake checkout manager for integration and E2E tests.
///
/// Either construct standalone with [`FakeCheckoutManager::new`] and seed
/// via [`add_checkouts`](FakeCheckoutManager::add_checkouts), or build from a
/// [`FakeVcsState`] via [`FakeCheckoutManager::from_state`] to share state
/// with a [`FakeVcs`].
pub struct FakeCheckoutManager {
    state: Arc<RwLock<FakeVcsState>>,
}

impl Default for FakeCheckoutManager {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeCheckoutManager {
    /// Create a standalone instance backed by an anonymous root at `/fake-repo`.
    pub fn new() -> Self {
        Self { state: FakeVcsState::builder("/fake-repo").build() }
    }

    /// Create an instance sharing state with an existing [`FakeVcsState`].
    pub fn from_state(state: Arc<RwLock<FakeVcsState>>) -> Self {
        Self { state }
    }

    /// Pre-seed the checkout store. Compatible with tests that build
    /// [`Checkout`] structs directly.
    pub async fn add_checkouts(&self, checkouts: Vec<(PathBuf, Checkout)>) {
        self.state.write().expect("FakeCheckoutManager state poisoned").checkouts.extend(checkouts);
    }
}

#[async_trait::async_trait]
impl Vcs for FakeCheckoutManager {
    async fn validate_target(&self, _branch: &str, _intent: flotilla_protocol::CheckoutIntent) -> Result<(), String> {
        Ok(())
    }

    async fn enumerate_checkouts(&self) -> Result<Vec<EnumeratedCheckout>, String> {
        self.list_checkouts().await.map(|checkouts| checkouts.into_iter().map(EnumeratedCheckout::from).collect())
    }

    async fn list_checkouts(&self) -> Result<Vec<(ExecutionEnvironmentPath, Checkout)>, String> {
        Ok(self
            .state
            .read()
            .expect("FakeCheckoutManager state poisoned")
            .checkouts
            .iter()
            .map(|(p, co)| (ExecutionEnvironmentPath::new(p), co.clone()))
            .collect())
    }

    async fn create_checkout(&self, branch: &str, _create_branch: bool) -> Result<(ExecutionEnvironmentPath, Checkout), String> {
        let path = self.state.read().expect("fake VCS state poisoned").root.join(branch);
        let checkout = Checkout {
            branch: branch.to_string(),
            is_main: false,
            trunk_ahead_behind: None,
            remote_ahead_behind: None,
            working_tree: None,
            last_commit: None,
            host_name: None,
            environment_id: None,
        };
        self.state.write().expect("FakeCheckoutManager state poisoned").checkouts.push((path.clone(), checkout.clone()));
        Ok((ExecutionEnvironmentPath::new(path), checkout))
    }

    async fn remove_checkout(&self, branch: &str) -> Result<(), String> {
        self.state.write().expect("FakeCheckoutManager state poisoned").checkouts.retain(|(_, co)| co.branch != branch);
        Ok(())
    }
}

/// A configurable fake change request provider for integration and E2E tests.
///
/// Pre-seed change requests via `add_change_requests()`. Supports
/// `close_change_request` and merged branch tracking.
pub struct FakeChangeRequest {
    pub change_requests: Arc<TokioMutex<Vec<(String, ChangeRequest)>>>,
    pub merged_branches: Arc<TokioMutex<Vec<String>>>,
    pub admission_base_ref: String,
}

pub struct FakeTerminalPool {
    pub sessions: Arc<TokioMutex<Vec<flotilla_terminal::TerminalSession>>>,
    liveness_override: Arc<TokioMutex<Option<Result<TerminalSessionLiveness, String>>>>,
    pub killed: Arc<TokioMutex<Vec<String>>>,
    pub delivered: Arc<TokioMutex<Vec<(String, String, bool)>>>,
    pub ensured: Arc<TokioMutex<Vec<EnsuredTerminalSession>>>,
    pub captured_screens: Arc<TokioMutex<HashMap<String, String>>>,
    attach_preflight_error: Arc<TokioMutex<Option<String>>>,
}

pub struct EnsuredTerminalSession {
    pub session_name: String,
    pub command: String,
    pub cwd: ExecutionEnvironmentPath,
    pub env_vars: flotilla_terminal::TerminalEnvVars,
    pub initial_size: Option<flotilla_terminal::TerminalSize>,
    /// Asked for with [`TerminalPool::ensure_declared_session`]: the command runs in
    /// `sh -c` with exactly `env_vars`, and no login profile (#4173).
    pub declared: bool,
}

impl Default for FakeTerminalPool {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeTerminalPool {
    /// A pool that reports every session running, as one does for sessions a test records without launching.
    pub fn always_running() -> Self {
        let pool = Self::new();
        *pool.liveness_override.try_lock().expect("a new pool is unshared") = Some(Ok(TerminalSessionLiveness::Running));
        pool
    }

    pub fn new() -> Self {
        Self {
            sessions: Arc::new(TokioMutex::new(Vec::new())),
            liveness_override: Arc::new(TokioMutex::new(None)),
            killed: Arc::new(TokioMutex::new(Vec::new())),
            delivered: Arc::new(TokioMutex::new(Vec::new())),
            ensured: Arc::new(TokioMutex::new(Vec::new())),
            captured_screens: Arc::new(TokioMutex::new(HashMap::new())),
            attach_preflight_error: Arc::new(TokioMutex::new(None)),
        }
    }

    pub async fn add_sessions(&self, sessions: Vec<flotilla_terminal::TerminalSession>) {
        self.sessions.lock().await.extend(sessions);
    }

    pub async fn remove_session(&self, session_name: &str) {
        self.sessions.lock().await.retain(|session| session.session_name != session_name);
    }

    pub async fn set_liveness_override(&self, result: Result<TerminalSessionLiveness, String>) {
        *self.liveness_override.lock().await = Some(result);
    }

    pub async fn set_captured_screen(&self, session_name: &str, screen: &str) {
        self.captured_screens.lock().await.insert(session_name.to_string(), screen.to_string());
    }

    pub async fn set_attach_preflight_error(&self, error: impl Into<String>) {
        *self.attach_preflight_error.lock().await = Some(error.into());
    }

    async fn record_session(
        &self,
        session_name: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &flotilla_terminal::TerminalEnvVars,
        initial_size: Option<flotilla_terminal::TerminalSize>,
        declared: bool,
    ) -> Result<(), String> {
        let mut sessions = self.sessions.lock().await;
        if sessions.iter().any(|s| s.session_name == session_name) {
            return Ok(());
        }
        self.ensured.lock().await.push(EnsuredTerminalSession {
            session_name: session_name.to_string(),
            command: command.to_string(),
            cwd: cwd.clone(),
            env_vars: env_vars.clone(),
            initial_size,
            declared,
        });
        sessions.push(flotilla_terminal::TerminalSession {
            session_name: session_name.to_string(),
            status: TerminalStatus::Running,
            command: Some(command.to_string()),
            working_directory: Some(cwd.clone()),
            screen_activity: None,
        });
        Ok(())
    }
}

#[async_trait::async_trait]
impl TerminalPool for FakeTerminalPool {
    async fn session_liveness(&self, session_id: &str) -> Result<TerminalSessionLiveness, String> {
        if let Some(result) = self.liveness_override.lock().await.clone() {
            return result;
        }
        Ok(if self.sessions.lock().await.iter().any(|session| session.session_name == session_id) {
            TerminalSessionLiveness::Running
        } else {
            TerminalSessionLiveness::Stopped
        })
    }

    fn tracks_session_liveness(&self) -> bool {
        true
    }

    async fn list_sessions(&self) -> Result<Vec<flotilla_terminal::TerminalSession>, String> {
        Ok(self.sessions.lock().await.clone())
    }

    async fn ensure_session(
        &self,
        session_name: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &flotilla_terminal::TerminalEnvVars,
        tags: &[flotilla_terminal::TerminalSessionTag],
    ) -> Result<(), String> {
        self.ensure_session_with_size(session_name, command, cwd, env_vars, tags, None).await
    }

    async fn ensure_session_with_size(
        &self,
        session_name: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &flotilla_terminal::TerminalEnvVars,
        _tags: &[flotilla_terminal::TerminalSessionTag],
        initial_size: Option<flotilla_terminal::TerminalSize>,
    ) -> Result<(), String> {
        self.record_session(session_name, command, cwd, env_vars, initial_size, false).await
    }

    async fn ensure_declared_session(
        &self,
        session_name: &str,
        script: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &flotilla_terminal::TerminalEnvVars,
        _tags: &[flotilla_terminal::TerminalSessionTag],
        initial_size: Option<flotilla_terminal::TerminalSize>,
    ) -> Result<(), String> {
        self.record_session(session_name, script, cwd, env_vars, initial_size, true).await
    }

    fn attach_args(
        &self,
        session_name: &str,
        _command: Option<&str>,
        _cwd: &ExecutionEnvironmentPath,
        _env_vars: &flotilla_terminal::TerminalEnvVars,
    ) -> Result<Vec<flotilla_protocol::arg::Arg>, String> {
        Ok(vec![flotilla_protocol::arg::Arg::Literal(format!("attach {session_name}"))])
    }

    async fn preflight_attach(&self, _mode: flotilla_protocol::commands::AttachMode) -> Result<(), String> {
        match self.attach_preflight_error.lock().await.clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn attach_args_for_mode(
        &self,
        session_name: &str,
        _command: Option<&str>,
        _cwd: &ExecutionEnvironmentPath,
        _env_vars: &flotilla_terminal::TerminalEnvVars,
        mode: flotilla_protocol::commands::AttachMode,
    ) -> Result<Vec<flotilla_protocol::arg::Arg>, String> {
        let flag = match mode {
            flotilla_protocol::commands::AttachMode::Shared => "",
            flotilla_protocol::commands::AttachMode::Watch => " --watch",
            flotilla_protocol::commands::AttachMode::Strict => " --strict",
            flotilla_protocol::commands::AttachMode::Take => " --take",
        };
        Ok(vec![flotilla_protocol::arg::Arg::Literal(format!("attach{flag} {session_name}"))])
    }

    async fn kill_session(&self, session_name: &str) -> Result<(), String> {
        self.killed.lock().await.push(session_name.to_string());
        self.sessions.lock().await.retain(|session| session.session_name != session_name);
        Ok(())
    }

    async fn capture_screen(&self, session_name: &str) -> Result<Option<String>, String> {
        Ok(self.captured_screens.lock().await.get(session_name).cloned())
    }

    async fn deliver(&self, session_name: &str, text: &str) -> Result<(), String> {
        self.delivered.lock().await.push((session_name.to_string(), text.to_string(), true));
        Ok(())
    }
}

impl Default for FakeChangeRequest {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeChangeRequest {
    pub fn new() -> Self {
        Self {
            change_requests: Arc::new(TokioMutex::new(Vec::new())),
            merged_branches: Arc::new(TokioMutex::new(Vec::new())),
            admission_base_ref: "main".to_string(),
        }
    }

    pub async fn add_change_requests(&self, crs: Vec<(String, ChangeRequest)>) {
        self.change_requests.lock().await.extend(crs);
    }
}

#[async_trait::async_trait]
impl ChangeRequestTracker for FakeChangeRequest {
    async fn list_change_requests(&self, limit: usize) -> Result<Vec<(String, ChangeRequest)>, String> {
        let store = self.change_requests.lock().await;
        Ok(store.iter().take(limit).cloned().collect())
    }

    async fn get_change_request(&self, id: &str) -> Result<(String, ChangeRequest), String> {
        let store = self.change_requests.lock().await;
        store.iter().find(|(cr_id, _)| cr_id == id).cloned().ok_or_else(|| format!("change request {id} not found"))
    }

    async fn get_change_request_for_admission(
        &self,
        id: &str,
    ) -> Result<flotilla_change_request::ChangeRequestAdmission, flotilla_provider_runtime::ObservationError> {
        let (id, change_request) = self.get_change_request(id).await?;
        Ok(flotilla_change_request::ChangeRequestAdmission { id, change_request, base_ref: Some(self.admission_base_ref.clone()) })
    }

    async fn open_in_browser(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn close_change_request(&self, id: &str) -> Result<(), String> {
        let mut store = self.change_requests.lock().await;
        if let Some((_, cr)) = store.iter_mut().find(|(cr_id, _)| cr_id == id) {
            cr.status = ChangeRequestStatus::Closed;
            Ok(())
        } else {
            Err(format!("change request {id} not found"))
        }
    }

    async fn update_body(&self, id: &str, body: &str) -> Result<(), String> {
        let mut store = self.change_requests.lock().await;
        let (_, request) =
            store.iter_mut().find(|(request_id, _)| request_id == id).ok_or_else(|| format!("change request {id} not found"))?;
        request.body = Some(body.into());
        Ok(())
    }

    async fn merge_change_request(&self, id: &str) -> Result<(), String> {
        let mut store = self.change_requests.lock().await;
        if let Some((_, cr)) = store.iter_mut().find(|(cr_id, _)| cr_id == id) {
            cr.status = ChangeRequestStatus::Merged;
            Ok(())
        } else {
            Err(format!("change request {id} not found"))
        }
    }

    async fn list_merged_branch_names(&self, limit: usize) -> Result<Vec<String>, String> {
        let store = self.merged_branches.lock().await;
        Ok(store.iter().take(limit).cloned().collect())
    }
}

// ---------------------------------------------------------------------------
// Factory wrappers
// ---------------------------------------------------------------------------

/// Factory that always returns a pre-constructed IssueProvider.
pub struct FakeIssueProviderFactory(pub Arc<dyn IssueProvider>);

#[async_trait::async_trait]
impl Factory for FakeIssueProviderFactory {
    type Descriptor = ProviderDescriptor;
    type Output = dyn IssueProvider;

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::labeled_simple(ProviderCategory::IssueProvider, "fake-issues", "Fake Issues", "#", "Issues", "issue")
    }

    async fn probe(
        &self,
        _env: &EnvironmentBag,
        _config: &dyn ProviderConfigView,
        _repo_root: &ExecutionEnvironmentPath,
        _runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<dyn IssueProvider>, Vec<UnmetRequirement>> {
        Ok(Arc::clone(&self.0))
    }
}

// ---------------------------------------------------------------------------
// FakeVcsFactory
// ---------------------------------------------------------------------------

/// Factory that always returns a [`FakeCheckoutManager`] backed by a [`FakeVcsState`].
pub struct FakeVcsFactory {
    state: Arc<RwLock<FakeVcsState>>,
    name: String,
}

impl FakeVcsFactory {
    pub fn new(state: Arc<RwLock<FakeVcsState>>) -> Self {
        let name = {
            let s = state.read().expect("FakeVcsFactory state poisoned");
            format!("fake-checkouts-{}", s.root.display())
        };
        Self { state, name }
    }
}

#[async_trait::async_trait]
impl Factory for FakeVcsFactory {
    type Descriptor = ProviderDescriptor;
    type Output = dyn Vcs;

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::labeled_simple(ProviderCategory::Vcs, &self.name, "Fake Checkouts", "CO", "Checkouts", "checkout")
    }

    async fn probe(
        &self,
        _env: &EnvironmentBag,
        _config: &dyn ProviderConfigView,
        repo_root: &ExecutionEnvironmentPath,
        _runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<dyn Vcs>, Vec<UnmetRequirement>> {
        let state = self.state.read().expect("FakeVcsFactory state poisoned");
        if repo_root.as_path() == state.root {
            Ok(Arc::new(FakeCheckoutManager::from_state(Arc::clone(&self.state))))
        } else {
            Err(vec![UnmetRequirement::NoVcsCheckout])
        }
    }
}

/// Factory that always returns a pre-constructed ChangeRequestTracker.
pub struct FakeChangeRequestFactory(pub Arc<dyn ChangeRequestTracker>);

#[async_trait::async_trait]
impl Factory for FakeChangeRequestFactory {
    type Descriptor = ProviderDescriptor;
    type Output = dyn ChangeRequestTracker;

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::labeled_simple(ProviderCategory::ChangeRequest, "fake-cr", "Fake PRs", "PR", "Pull Requests", "pull request")
    }

    async fn probe(
        &self,
        _env: &EnvironmentBag,
        _config: &dyn ProviderConfigView,
        _repo_root: &ExecutionEnvironmentPath,
        _runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<dyn ChangeRequestTracker>, Vec<UnmetRequirement>> {
        Ok(Arc::clone(&self.0))
    }
}

pub struct FakeTerminalPoolFactory(pub Arc<dyn TerminalPool>);

#[async_trait::async_trait]
impl Factory for FakeTerminalPoolFactory {
    type Descriptor = ProviderDescriptor;
    type Output = dyn TerminalPool;

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::labeled_simple(
            ProviderCategory::TerminalPool,
            "fake-terminals",
            "Fake Terminals",
            "TP",
            "Terminals",
            "terminal",
        )
    }

    async fn probe(
        &self,
        _env: &EnvironmentBag,
        _config: &dyn ProviderConfigView,
        _repo_root: &ExecutionEnvironmentPath,
        _runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<dyn TerminalPool>, Vec<UnmetRequirement>> {
        Ok(Arc::clone(&self.0))
    }
}

/// Build a `DiscoveryRuntime` with fake providers injected.
///
/// The returned runtime has no host/repo detectors (environment assertions
/// are irrelevant since the fake factories always succeed). Suitable for
/// integration tests and RL environments where you want deterministic
/// provider data without probing the real filesystem.
pub fn fake_discovery_with_providers(
    checkout_manager: Option<Arc<dyn Vcs>>,
    change_request: Option<Arc<dyn ChangeRequestTracker>>,
    issue_tracker: Option<Arc<dyn IssueProvider>>,
) -> DiscoveryRuntime {
    fake_discovery_with_provider_set(
        FakeDiscoveryProviders::new()
            .with_checkout_manager_opt(checkout_manager)
            .with_change_request_opt(change_request)
            .with_issue_tracker_opt(issue_tracker),
    )
}

impl FakeDiscoveryProviders {
    fn with_checkout_manager_opt(mut self, provider: Option<Arc<dyn Vcs>>) -> Self {
        self.checkout_manager = provider;
        self
    }

    fn with_change_request_opt(mut self, provider: Option<Arc<dyn ChangeRequestTracker>>) -> Self {
        self.change_request = provider;
        self
    }

    fn with_issue_tracker_opt(mut self, provider: Option<Arc<dyn IssueProvider>>) -> Self {
        self.issue_tracker = provider;
        self
    }
}

/// Internal factory that wraps a pre-built `Arc<dyn Vcs>`.
/// Used by `fake_discovery_with_provider_set` when a caller supplies an
/// `Arc<dyn Vcs>` directly (e.g. from existing tests).
struct ArcVcsFactory(Arc<dyn Vcs>);

#[async_trait::async_trait]
impl Factory for ArcVcsFactory {
    type Descriptor = ProviderDescriptor;
    type Output = dyn Vcs;

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::labeled_simple(ProviderCategory::Vcs, "fake-checkouts", "Fake Checkouts", "CO", "Checkouts", "checkout")
    }

    async fn probe(
        &self,
        _env: &EnvironmentBag,
        _config: &dyn ProviderConfigView,
        _repo_root: &ExecutionEnvironmentPath,
        _runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<dyn Vcs>, Vec<UnmetRequirement>> {
        Ok(Arc::clone(&self.0))
    }
}

pub fn fake_discovery_with_provider_set(providers: FakeDiscoveryProviders) -> DiscoveryRuntime {
    let runner: Arc<dyn CommandRunner> =
        Arc::new(DiscoveryMockRunner::builder().on_run("git", &["--version"], Ok("git version 2.43.0".into())).build());

    let mut vcs: Vec<Box<flotilla_discovery::VcsFactory>> = Vec::new();
    if let Some(cm) = providers.checkout_manager {
        vcs.push(Box::new(ArcVcsFactory(cm)));
    }

    let mut change_request_factories: Vec<Box<flotilla_discovery::ChangeRequestFactory>> = Vec::new();
    if let Some(cr) = providers.change_request {
        change_request_factories.push(Box::new(FakeChangeRequestFactory(cr)));
    }

    let mut issue_tracker_factories: Vec<Box<flotilla_discovery::IssueProviderFactory>> = Vec::new();
    if let Some(it) = providers.issue_tracker {
        issue_tracker_factories.push(Box::new(FakeIssueProviderFactory(it)));
    }

    let mut terminal_pool_factories: Vec<Box<flotilla_discovery::TerminalPoolFactory>> = Vec::new();
    if let Some(pool) = providers.terminal_pool {
        terminal_pool_factories.push(Box::new(FakeTerminalPoolFactory(pool)));
    }

    DiscoveryRuntime::builder()
        .observation_credentials(flotilla_discovery::observation_credentials::ObservationCredentials::new(Arc::new(
            AvailableObservationCredential,
        )))
        .runner(runner)
        .env(Arc::new(TestEnvVars::default()))
        .available_space_probe(fixed_available_space_probe())
        .blocking_probe(flotilla_provider_runtime::blocking_probe::BlockingProbe::isolated())
        .host_detectors(std::sync::Arc::new(vec![]))
        .repo_detectors(vec![])
        .factories(FactoryRegistry {
            vcs,
            change_requests: change_request_factories,
            issue_trackers: issue_tracker_factories,
            cloud_agents: vec![],
            ai_utilities: vec![],
            terminal_pools: terminal_pool_factories,
            environment_providers: vec![Box::new(flotilla_environment::factories::host_direct::HostDirectEnvironmentFactory)],
            agent_adapters: vec![],
        })
        .build()
}

fn fixed_available_space_probe() -> Arc<dyn flotilla_provider_runtime::available_space::AvailableSpaceProbe> {
    struct FixedAvailableSpaceProbe;

    impl flotilla_provider_runtime::available_space::AvailableSpaceProbe for FixedAvailableSpaceProbe {
        fn measure(&self, _path: &Path) -> Option<u64> {
            Some(100 * 1024 * 1024 * 1024)
        }
    }

    Arc::new(FixedAvailableSpaceProbe)
}

/// Build a [`DiscoveryRuntime`] with [`FakeCheckoutManager`]
/// both backed by the given [`FakeVcsState`].
///
/// This is the preferred way to set up a minimal runtime for tests that need
/// VCS and checkout data without running real git processes.
pub fn fake_vcs_discovery(state: Arc<RwLock<FakeVcsState>>) -> DiscoveryRuntime {
    let mut runtime = fake_discovery(false);
    runtime.factories.vcs = vec![Box::new(FakeVcsFactory::new(state))];
    runtime
}

// The contract lives beside the trait; this crate's fake and the provider
// crate's own tests compile it against their respective trait builds.
#[path = "../../flotilla-issue-tracker/src/provider_contract.rs"]
mod provider_contract;
pub use provider_contract::assert_provider_contract;

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use flotilla_discovery::run_host_detectors;
    use flotilla_discovery_api::EnvironmentAssertion;

    use super::*;

    #[tokio::test]
    async fn fake_discovery_uses_only_git_host_detector() {
        let runtime = fake_discovery(false);
        let bag = run_host_detectors(&runtime.host_detectors, &*runtime.runner, &*runtime.env).await;

        assert!(matches!(
            bag.assertions(),
            [EnvironmentAssertion::BinaryAvailable { name, version, .. }]
            if name == "git" && version.as_deref() == Some("2.43.0")
        ));
    }

    #[tokio::test]
    async fn fake_issue_provider_satisfies_the_shared_provider_contract() {
        let provider = FakeIssueProvider::new();
        let source = IssueSource { service: "fake".into(), scope: "owner/repo".into() };
        let mut older = flotilla_protocol_testkit::TestIssue::new("Older").id("opaque-A").build();
        let now = chrono::DateTime::from_timestamp(1_800_000_000, 0).expect("valid timestamp");
        older.as_of = now - Duration::minutes(2);
        let mut newer = flotilla_protocol_testkit::TestIssue::new("Newer").id("opaque-B").build();
        newer.as_of = now - Duration::minutes(1);
        let mut closed = flotilla_protocol_testkit::TestIssue::new("Closed").id("opaque-C").build();
        closed.state = IssueState::Closed;
        closed.as_of = now;
        let cutoff = older.as_of.to_rfc3339();
        provider.add_issues(vec![("opaque-A".into(), older), ("opaque-B".into(), newer), ("opaque-C".into(), closed)]).await;

        assert_provider_contract(&provider, &source, "opaque-A", "1970-01-01T00:00:00Z").await;

        let first = provider.query(&source, &IssueQuery::default(), 1, 1).await.expect("first page");
        assert_eq!(first.items[0].reference.id, "opaque-B");
        assert!(first.has_more);
        let second = provider.query(&source, &IssueQuery::default(), 2, 1).await.expect("second page");
        assert_eq!(second.items[0].reference.id, "opaque-A");
        assert!(!second.has_more);
        let search = provider
            .query(&source, &IssueQuery { search: Some("newer".into()), label: None, match_fields: Default::default() }, 1, 10)
            .await
            .expect("search");
        assert_eq!(search.items[0].reference.id, "opaque-B");

        let changes = provider.list_changed_since(&source, &cutoff, 10).await.expect("cutoff changes");
        assert_eq!(changes.updated.iter().map(|issue| issue.reference.id.as_str()).collect::<Vec<_>>(), vec!["opaque-B"]);
        assert_eq!(changes.closed, vec![IssueRef { source: source.clone(), id: "opaque-C".into() }]);
        assert!(!changes.has_more);
        assert!(provider.list_changed_since(&source, "1970-01-01T00:00:00Z", 1).await.expect("paged changes").has_more);
    }
}

mod peer_overlay;
pub use peer_overlay::HostPeerOverlay;

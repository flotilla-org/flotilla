use std::{path::PathBuf, sync::Arc};

use flotilla_ai_utility::AiUtility;
use flotilla_cloud_agent::CloudAgentService;
use flotilla_cloud_agent::RepoCriteria;
use flotilla_discovery_api::ProviderCategory;
use flotilla_discovery_api::ProviderDescriptor;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_provider_runtime::CommandRunner;
use flotilla_terminal::{TerminalEnvVars, TerminalPool, TerminalSession, TerminalSessionTag};
use flotilla_vcs::providers::write_branch_issue_links;
use flotilla_vcs::vcs::EnumeratedCheckout;
use flotilla_vcs::vcs::Vcs;

use super::{
    build_plan,
    checkout::{resolve_checkout_branch, CheckoutIntent, CheckoutService},
    ExecutorStepResolver, PlannerRefusal, RepoExecutionContext,
};
use crate::provider_data::ProviderData;
use crate::step::StepAction;
use crate::testkits::discovery::test_vcs_resolver;
use crate::testkits::replay::testing::MockRunner;
use flotilla_discovery::registry::ProviderRegistry;
use flotilla_issue_tracker::IssueProvider;
use flotilla_protocol::{Checkout, CloudAgentSession, Issue};
use flotilla_protocol_testkit::event_sink::RecordingEventSink;

fn desc(name: &str) -> ProviderDescriptor {
    ProviderDescriptor::named(ProviderCategory::Vcs, name)
}
use async_trait::async_trait;
use flotilla_protocol::issue_query::IssueQuery;
use flotilla_protocol::issue_query::IssueResultPage;
use flotilla_protocol::qualified_path::HostId;
use flotilla_protocol::CheckoutSelector;
use flotilla_protocol::CheckoutTarget;
use flotilla_protocol::Command;
use flotilla_protocol::CommandAction;
use flotilla_protocol::CommandValue;
use flotilla_protocol::HostName;
use flotilla_protocol::HostPath;
use flotilla_protocol::IssueChangeset;
use flotilla_protocol::IssueRef;
use flotilla_protocol::IssueSource;
use flotilla_protocol::NodeId;
use flotilla_protocol::RepoSelector;
use flotilla_protocol_testkit::TestCheckout;
use flotilla_protocol_testkit::TestIssue;
use flotilla_protocol_testkit::TestSession;

fn hp(path: &str) -> HostPath {
    HostPath::new(HostName::local(), PathBuf::from(path))
}

// -----------------------------------------------------------------------
// Mock providers
// -----------------------------------------------------------------------

/// A mock CheckoutManager that returns a canned checkout or error.
struct MockCheckoutManager {
    validate_result: tokio::sync::Mutex<Option<Result<(), String>>>,
    create_result: tokio::sync::Mutex<Option<Result<(PathBuf, Checkout), String>>>,
    remove_result: tokio::sync::Mutex<Option<Result<(), String>>>,
}

impl MockCheckoutManager {
    fn succeeding(branch: &str, path: &str) -> Self {
        Self {
            validate_result: tokio::sync::Mutex::new(Some(Ok(()))),
            create_result: tokio::sync::Mutex::new(Some(Ok((
                PathBuf::from(path),
                Checkout {
                    branch: branch.to_string(),
                    is_main: false,
                    trunk_ahead_behind: None,
                    remote_ahead_behind: None,
                    working_tree: None,
                    last_commit: None,
                    host_name: None,
                    environment_id: None,
                },
            )))),
            remove_result: tokio::sync::Mutex::new(Some(Ok(()))),
        }
    }

    fn failing(msg: &str) -> Self {
        Self {
            validate_result: tokio::sync::Mutex::new(Some(Err(msg.to_string()))),
            create_result: tokio::sync::Mutex::new(Some(Err(msg.to_string()))),
            remove_result: tokio::sync::Mutex::new(Some(Err(msg.to_string()))),
        }
    }
}

#[async_trait]
impl Vcs for MockCheckoutManager {
    async fn validate_target(&self, _branch: &str, _intent: CheckoutIntent) -> Result<(), String> {
        self.validate_result.lock().await.take().expect("validate_target called more than expected")
    }

    async fn enumerate_checkouts(&self) -> Result<Vec<EnumeratedCheckout>, String> {
        self.list_checkouts().await.map(|checkouts| checkouts.into_iter().map(EnumeratedCheckout::from).collect())
    }

    async fn list_checkouts(&self) -> Result<Vec<(ExecutionEnvironmentPath, Checkout)>, String> {
        Ok(vec![])
    }
    async fn create_checkout(&self, _branch: &str, _create_branch: bool) -> Result<(ExecutionEnvironmentPath, Checkout), String> {
        self.create_result
            .lock()
            .await
            .take()
            .expect("create_checkout called more than expected")
            .map(|(p, co)| (ExecutionEnvironmentPath::new(p), co))
    }
    async fn remove_checkout(&self, _branch: &str) -> Result<(), String> {
        self.remove_result.lock().await.take().expect("remove_checkout called more than expected")
    }
}

/// A mock ChangeRequestTracker provider.
/// In-memory fake for the external issue-source API boundary.
struct MockIssueProvider {
    fetched_by_id: tokio::sync::Mutex<Vec<Vec<String>>>,
    fetched_issues: Vec<(String, Issue)>,
}

impl MockIssueProvider {
    fn with_fetched_issues(fetched_issues: Vec<(String, Issue)>) -> Self {
        Self { fetched_by_id: tokio::sync::Mutex::new(Vec::new()), fetched_issues }
    }
}

#[async_trait]
impl IssueProvider for MockIssueProvider {
    fn supports(&self, _source: &IssueSource) -> bool {
        true
    }

    async fn query(&self, _source: &IssueSource, _params: &IssueQuery, _page: u32, _count: usize) -> Result<IssueResultPage, String> {
        Ok(IssueResultPage { items: vec![], total: Some(0), has_more: false })
    }

    async fn fetch_by_id(&self, reference: &IssueRef) -> Result<Issue, String> {
        self.fetched_by_id.lock().await.push(vec![reference.id.clone()]);
        self.fetched_issues
            .iter()
            .find(|(id, _)| id == &reference.id)
            .map(|(_, issue)| issue.clone())
            .ok_or_else(|| format!("issue {} not found", reference.id))
    }

    async fn fetch_by_ids(&self, source: &IssueSource, ids: &[String]) -> Result<Vec<Issue>, String> {
        self.fetched_by_id.lock().await.push(ids.to_vec());
        Ok(self
            .fetched_issues
            .iter()
            .filter(|(id, _)| ids.iter().any(|requested| requested == id))
            .map(|(id, issue)| {
                let mut issue = issue.clone();
                issue.reference = IssueRef { source: source.clone(), id: id.clone() };
                issue
            })
            .collect())
    }

    async fn list_changed_since(&self, _source: &IssueSource, _since: &str, _count: usize) -> Result<IssueChangeset, String> {
        Ok(IssueChangeset { updated: vec![], closed: vec![], has_more: false })
    }

    async fn open_in_browser(&self, _reference: &IssueRef) -> Result<(), String> {
        Ok(())
    }
}

/// A mock CloudAgentService provider.
struct MockCloudAgent {
    archive_result: tokio::sync::Mutex<Result<(), String>>,
    attach_command: String,
}

impl MockCloudAgent {
    fn succeeding() -> Self {
        Self { archive_result: tokio::sync::Mutex::new(Ok(())), attach_command: "mock-attach-cmd".to_string() }
    }

    fn failing(msg: &str) -> Self {
        Self { archive_result: tokio::sync::Mutex::new(Err(msg.to_string())), attach_command: "mock-attach-cmd".to_string() }
    }
}

#[async_trait]
impl CloudAgentService for MockCloudAgent {
    async fn list_sessions(&self, _criteria: &RepoCriteria) -> Result<Vec<(String, CloudAgentSession)>, String> {
        Ok(vec![])
    }
    async fn archive_session(&self, _session_id: &str) -> Result<(), String> {
        let result = self.archive_result.lock().await;
        result.clone()
    }
    async fn attach_command(&self, session_id: &str) -> Result<String, String> {
        Ok(format!("{} {session_id}", self.attach_command))
    }
}

/// A mock AiUtility provider.
struct MockAiUtility {
    result: tokio::sync::Mutex<Result<String, String>>,
    contexts: tokio::sync::Mutex<Vec<String>>,
}

impl MockAiUtility {
    fn succeeding(name: &str) -> Self {
        Self { result: tokio::sync::Mutex::new(Ok(name.to_string())), contexts: Default::default() }
    }

    fn failing(msg: &str) -> Self {
        Self { result: tokio::sync::Mutex::new(Err(msg.to_string())), contexts: Default::default() }
    }
}

#[async_trait]
impl AiUtility for MockAiUtility {
    async fn generate_branch_name(&self, context: &str) -> Result<String, String> {
        self.contexts.lock().await.push(context.to_string());
        let result = self.result.lock().await;
        result.clone()
    }
}

// -----------------------------------------------------------------------
// Helper to build test fixtures
// -----------------------------------------------------------------------

fn empty_registry() -> ProviderRegistry {
    ProviderRegistry::new()
}

fn empty_data() -> ProviderData {
    ProviderData::default()
}

fn repo_root() -> ExecutionEnvironmentPath {
    ExecutionEnvironmentPath::new("/tmp/test-repo")
}

fn runner_ok() -> MockRunner {
    MockRunner::new(vec![])
}

fn repo_selector() -> RepoSelector {
    RepoSelector::Path(repo_root().into_path_buf())
}

fn local_command(action: CommandAction) -> Command {
    Command::builder().action(action).build()
}

fn local_host() -> HostName {
    HostName::local()
}

fn node_id(name: &str) -> NodeId {
    NodeId::new(name)
}

fn local_node_id() -> NodeId {
    node_id("local-node")
}

fn local_host_id() -> HostId {
    HostId::new("test-local-host-id")
}

fn repo_identity() -> flotilla_protocol::RepoIdentity {
    flotilla_protocol::RepoIdentity { authority: "github.com".into(), path: "owner/repo".into() }
}

fn fresh_checkout_action(branch: &str) -> CommandAction {
    CommandAction::Checkout { repo: repo_selector(), target: CheckoutTarget::FreshBranch(branch.to_string()), issue_ids: vec![] }
}

fn existing_branch_checkout_action(branch: &str) -> CommandAction {
    CommandAction::Checkout { repo: repo_selector(), target: CheckoutTarget::Branch(branch.to_string()), issue_ids: vec![] }
}

fn remove_checkout_action(branch: &str) -> CommandAction {
    CommandAction::RemoveCheckout { checkout: CheckoutSelector::Query(branch.to_string()) }
}

fn assert_error_contains(result: CommandValue, expected_substring: &str) {
    match result {
        CommandValue::Error { message } => {
            assert!(message.contains(expected_substring), "expected error containing {expected_substring:?}, got {message:?}");
        }
        other => panic!("expected Error, got {:?}", other),
    }
}

fn assert_error_eq(result: CommandValue, expected: &str) {
    match result {
        CommandValue::Error { message } => assert_eq!(message, expected),
        other => panic!("expected Error, got {:?}", other),
    }
}

fn assert_refusal_contains(refusal: PlannerRefusal, expected_substring: &str) {
    let message = refusal.message();
    assert!(message.contains(expected_substring), "expected refusal containing {expected_substring:?}, got {message:?}");
}

fn assert_checkout_created_branch(result: CommandValue, expected_branch: &str) {
    match result {
        CommandValue::CheckoutCreated { branch, .. } => {
            assert_eq!(branch, expected_branch);
        }
        other => panic!("expected CheckoutCreated, got {:?}", other),
    }
}

fn assert_checkout_removed_branch(result: CommandValue, expected_branch: &str) {
    match result {
        CommandValue::CheckoutRemoved { branch } => {
            assert_eq!(branch, expected_branch);
        }
        other => panic!("expected CheckoutRemoved, got {:?}", other),
    }
}

fn assert_branch_name_generated(result: CommandValue, expected_name: &str, expected_issue_ids: &[(&str, &str)]) {
    match result {
        CommandValue::BranchNameGenerated { name, issue_ids } => {
            assert_eq!(name, expected_name);
            let expected_issue_ids: Vec<_> =
                expected_issue_ids.iter().map(|(provider, id)| (provider.to_string(), id.to_string())).collect();
            assert_eq!(issue_ids, expected_issue_ids);
        }
        other => panic!("expected BranchNameGenerated, got {:?}", other),
    }
}

fn assert_ok(result: CommandValue) {
    assert!(matches!(result, CommandValue::Ok));
}

// -----------------------------------------------------------------------
// Tests: ArchiveSession
// -----------------------------------------------------------------------

#[tokio::test]
async fn archive_session_uses_provider_from_session_ref() {
    let mut registry = empty_registry();
    registry.cloud_agents.insert("claude", desc("claude"), Arc::new(MockCloudAgent::failing("wrong provider")));
    registry.cloud_agents.insert("cursor", desc("cursor"), Arc::new(MockCloudAgent::succeeding()));
    let mut data = empty_data();
    data.sessions.insert("sess-1".to_string(), TestSession::new("test session").with_session_ref("cursor", "sess-1").build());
    let runner = runner_ok();

    let result =
        run_build_plan_to_completion(CommandAction::ArchiveSession { session_id: "sess-1".to_string() }, registry, data, runner).await;

    assert_ok(result);
}

// -----------------------------------------------------------------------
// Tests: CreateCheckout
// -----------------------------------------------------------------------
#[tokio::test]
async fn create_checkout_no_manager() {
    let registry = empty_registry();
    let runner = MockRunner::new(vec![Err("missing".to_string()), Err("missing".to_string())]);

    let result = run_build_plan_to_completion(fresh_checkout_action("feat-x"), registry, empty_data(), runner).await;

    assert_error_contains(result, "No VCS provider available");
}

#[tokio::test]
async fn create_checkout_success() {
    let mut registry = empty_registry();
    registry.vcs.insert("wt", desc("wt"), Arc::new(MockCheckoutManager::succeeding("feat-x", "/repo/wt-feat-x")));
    let runner = MockRunner::new(vec![Err("missing".to_string()), Err("missing".to_string())]);

    let result = run_build_plan_to_completion(fresh_checkout_action("feat-x"), registry, empty_data(), runner).await;

    assert_checkout_created_branch(result, "feat-x");
}

#[tokio::test]
async fn create_checkout_with_issue_ids_writes_git_config() {
    let mut registry = empty_registry();
    registry.vcs.insert("wt", desc("wt"), Arc::new(MockCheckoutManager::succeeding("feat-x", "/repo/wt-feat-x")));
    // Two validation probes (branch absent locally/remotely), then the git config write.
    let runner = MockRunner::new(vec![Err("missing".to_string()), Err("missing".to_string()), Ok(String::new())]);

    let result = run_build_plan_to_completion(
        CommandAction::Checkout {
            repo: repo_selector(),
            target: CheckoutTarget::FreshBranch("feat-x".to_string()),
            issue_ids: vec![("github".to_string(), "42".to_string())],
        },
        registry,
        empty_data(),
        runner,
    )
    .await;

    assert_checkout_created_branch(result, "feat-x");
}

#[tokio::test]
async fn create_checkout_failure() {
    let mut registry = empty_registry();
    registry.vcs.insert("wt", desc("wt"), Arc::new(MockCheckoutManager::failing("branch already exists")));
    let runner = MockRunner::new(vec![Err("missing".to_string()), Err("missing".to_string())]);

    let result = run_build_plan_to_completion(fresh_checkout_action("feat-x"), registry, empty_data(), runner).await;

    assert_error_eq(result, "branch already exists");
}

// -----------------------------------------------------------------------
// Tests: RemoveCheckout
// -----------------------------------------------------------------------

#[tokio::test]
async fn remove_checkout_no_manager() {
    let registry = empty_registry();
    let mut data = empty_data();
    data.checkouts.insert(hp("/repo/wt-old").into(), TestCheckout::new("old").build());
    let runner = runner_ok();

    let result = run_build_plan_to_completion(remove_checkout_action("old"), registry, data, runner).await;

    assert_error_contains(result, "No VCS provider available");
}

#[tokio::test]
async fn remove_checkout_success() {
    let mut registry = empty_registry();
    registry.vcs.insert("wt", desc("wt"), Arc::new(MockCheckoutManager::succeeding("old", "/repo/wt-old")));
    let mut data = empty_data();
    data.checkouts.insert(hp("/repo/wt-old").into(), TestCheckout::new("old").build());
    let runner = runner_ok();

    let result = run_build_plan_to_completion(remove_checkout_action("old"), registry, data, runner).await;

    assert_checkout_removed_branch(result, "old");
}

#[tokio::test]
async fn remove_checkout_failure() {
    let mut registry = empty_registry();
    registry.vcs.insert("wt", desc("wt"), Arc::new(MockCheckoutManager::failing("cannot remove trunk")));
    let mut data = empty_data();
    data.checkouts.insert(hp("/repo/wt-main").into(), TestCheckout::new("main").build());
    let runner = runner_ok();

    let result = run_build_plan_to_completion(remove_checkout_action("main"), registry, data, runner).await;

    assert_error_eq(result, "cannot remove trunk");
}

// -----------------------------------------------------------------------
// Tests: RemoveCheckout — terminal lifecycle independence
// -----------------------------------------------------------------------

// Terminal-provider boundary double: expose a live session at the checkout and record kills.
struct MockTerminalPool {
    killed: tokio::sync::Mutex<Vec<String>>,
}

#[async_trait]
impl TerminalPool for MockTerminalPool {
    async fn list_sessions(&self) -> Result<Vec<TerminalSession>, String> {
        Ok(vec![TerminalSession::builder()
            .session_name("existing-session".into())
            .status(flotilla_protocol::TerminalStatus::Running)
            .working_directory(ExecutionEnvironmentPath::new("/repo/wt-feat-x"))
            .build()])
    }
    async fn ensure_session(
        &self,
        _session_name: &str,
        _cmd: &str,
        _cwd: &ExecutionEnvironmentPath,
        _env_vars: &TerminalEnvVars,
        _tags: &[TerminalSessionTag],
    ) -> Result<(), String> {
        Ok(())
    }
    fn attach_args(
        &self,
        session_name: &str,
        _cwd: &ExecutionEnvironmentPath,
        _env_vars: &TerminalEnvVars,
    ) -> Result<Vec<flotilla_protocol::arg::Arg>, String> {
        Ok(vec![flotilla_protocol::arg::Arg::Literal(format!("attach:{session_name}"))])
    }
    async fn kill_session(&self, session_name: &str) -> Result<(), String> {
        self.killed.lock().await.push(session_name.to_string());
        Ok(())
    }
}

// #2918: removing a checkout leaves its live terminal for the TerminalSession lifecycle to manage.
#[tokio::test]
async fn remove_checkout_preserves_terminal_sessions() {
    let mock_pool = Arc::new(MockTerminalPool { killed: tokio::sync::Mutex::new(vec![]) });

    let mut registry = empty_registry();
    registry.vcs.insert("wt", desc("wt"), Arc::new(MockCheckoutManager::succeeding("feat-x", "/repo/wt-feat-x")));
    registry.terminal_pools.insert("cleat", desc("cleat"), Arc::clone(&mock_pool) as Arc<dyn TerminalPool>);
    let mut data = empty_data();
    data.checkouts.insert(hp("/repo/wt-feat-x").into(), TestCheckout::new("feat-x").build());

    let runner = runner_ok();
    let result = run_build_plan_to_completion(remove_checkout_action("feat-x"), registry, data, runner).await;

    assert_checkout_removed_branch(result, "feat-x");
    assert!(mock_pool.killed.lock().await.is_empty(), "TerminalSession lifecycle owns terminal teardown");
}

// -----------------------------------------------------------------------
// Tests: FetchCheckoutStatus
// -----------------------------------------------------------------------

#[tokio::test]
async fn fetch_checkout_status_carries_each_failed_read() {
    let registry = empty_registry();
    // fetch_checkout_status runs multiple git/gh commands concurrently via
    // tokio::join!. Provide enough error responses for all subprocess calls:
    //   - git rev-parse (upstream) -> Err
    //   - git rev-parse (origin/HEAD) -> Err
    //   - git status --porcelain -> Err
    //   - gh pr view -> Err
    let runner = MockRunner::new(vec![Err("err".to_string()), Err("err".to_string()), Err("err".to_string()), Err("err".to_string())]);

    let result = run_build_plan_to_completion(
        CommandAction::FetchCheckoutStatus {
            branch: "feat".to_string(),
            checkout_path: Some(PathBuf::from("/repo/wt")),
            change_request_id: Some("42".to_string()),
        },
        registry,
        empty_data(),
        runner,
    )
    .await;

    match result {
        CommandValue::CheckoutStatus(info) => {
            assert_eq!(info.branch, "feat");
            assert!(info.unpushed_commits_error.as_deref().is_some_and(|error| error.contains("could not determine base branch")));
            assert_eq!(info.uncommitted_files_error.as_deref(), Some("err"));
            assert_eq!(info.change_request_error.as_deref(), Some("err"));
            assert!(!info.has_uncommitted);
        }
        other => panic!("expected CheckoutStatus, got {other:?}"),
    }
}

#[tokio::test]
async fn fetch_checkout_status_populates_uncommitted_files() {
    let registry = empty_registry();
    let runner = MockRunner::new(vec![
        Err("err".to_string()),
        Err("err".to_string()),
        Ok(" M src/main.rs\n?? TODO.txt\n".to_string()),
        Err("err".to_string()),
    ]);

    let result = run_build_plan_to_completion(
        CommandAction::FetchCheckoutStatus {
            branch: "feat".to_string(),
            checkout_path: Some(PathBuf::from("/repo/wt")),
            change_request_id: None,
        },
        registry,
        empty_data(),
        runner,
    )
    .await;

    match result {
        CommandValue::CheckoutStatus(info) => {
            assert!(info.has_uncommitted);
            assert_eq!(info.uncommitted_files, vec![" M src/main.rs".to_string(), "?? TODO.txt".to_string(),]);
        }
        other => panic!("expected CheckoutStatus, got {other:?}"),
    }
}

// -----------------------------------------------------------------------
// Tests: OpenChangeRequest
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// Tests: CloseChangeRequest
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// Tests: MergeChangeRequest
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// Tests: ArchiveSession
// -----------------------------------------------------------------------

#[tokio::test]
async fn archive_session_not_found() {
    let registry = empty_registry();
    let runner = runner_ok();

    let result = run_build_plan_to_completion(
        CommandAction::ArchiveSession { session_id: "nonexistent".to_string() },
        registry,
        empty_data(),
        runner,
    )
    .await;

    assert_error_contains(result, "session not found");
}

#[tokio::test]
async fn archive_session_no_agent_provider() {
    let registry = empty_registry();
    let mut data = empty_data();
    data.sessions.insert("sess-1".to_string(), TestSession::new("test session").with_session_ref("claude", "sess-1").build());
    let runner = runner_ok();

    let result =
        run_build_plan_to_completion(CommandAction::ArchiveSession { session_id: "sess-1".to_string() }, registry, data, runner).await;

    assert_error_contains(result, "No coding agent provider: claude");
}

#[tokio::test]
async fn archive_session_success() {
    let mut registry = empty_registry();
    registry.cloud_agents.insert("claude", desc("claude"), Arc::new(MockCloudAgent::succeeding()));
    let mut data = empty_data();
    data.sessions.insert("sess-1".to_string(), TestSession::new("test session").with_session_ref("claude", "sess-1").build());
    let runner = runner_ok();

    let result =
        run_build_plan_to_completion(CommandAction::ArchiveSession { session_id: "sess-1".to_string() }, registry, data, runner).await;

    assert_ok(result);
}

#[tokio::test]
async fn archive_session_agent_fails() {
    let mut registry = empty_registry();
    registry.cloud_agents.insert("claude", desc("claude"), Arc::new(MockCloudAgent::failing("archive failed")));
    let mut data = empty_data();
    data.sessions.insert("sess-1".to_string(), TestSession::new("test session").with_session_ref("claude", "sess-1").build());
    let runner = runner_ok();

    let result =
        run_build_plan_to_completion(CommandAction::ArchiveSession { session_id: "sess-1".to_string() }, registry, data, runner).await;

    assert_error_eq(result, "archive failed");
}

// -----------------------------------------------------------------------
// Tests: GenerateBranchName
// -----------------------------------------------------------------------

#[tokio::test]
async fn generate_branch_name_ai_success() {
    let mut registry = empty_registry();
    registry.ai_utilities.insert("claude", desc("claude"), Arc::new(MockAiUtility::succeeding("feat/add-login")));
    registry.issue_trackers.insert(
        "github",
        desc("github"),
        Arc::new(MockIssueProvider::with_fetched_issues(vec![("42".into(), TestIssue::new("Add login feature").build())])),
    );
    let data = empty_data();
    let runner = runner_ok();

    let result =
        run_build_plan_to_completion(CommandAction::GenerateBranchName { issue_keys: vec!["42".to_string()] }, registry, data, runner)
            .await;

    assert_branch_name_generated(result, "feat/add-login", &[("github", "42")]);
}

#[tokio::test]
async fn generate_branch_name_ai_failure_uses_fallback() {
    let mut registry = empty_registry();
    registry.ai_utilities.insert("claude", desc("claude"), Arc::new(MockAiUtility::failing("API error")));
    let data = empty_data();
    let runner = runner_ok();

    let result =
        run_build_plan_to_completion(CommandAction::GenerateBranchName { issue_keys: vec!["42".to_string()] }, registry, data, runner)
            .await;

    assert_branch_name_generated(result, "issue-42", &[("issues", "42")]);
}

#[tokio::test]
async fn generate_branch_name_no_ai_provider_uses_fallback() {
    let registry = empty_registry();
    let data = empty_data();
    let runner = runner_ok();

    let result =
        run_build_plan_to_completion(CommandAction::GenerateBranchName { issue_keys: vec!["7".to_string()] }, registry, data, runner).await;

    // No issue tracker registered, defaults to "issues"
    assert_branch_name_generated(result, "issue-7", &[("issues", "7")]);
}

#[tokio::test]
async fn generate_branch_name_multiple_issues() {
    let mut registry = empty_registry();
    registry.ai_utilities.insert("claude", desc("claude"), Arc::new(MockAiUtility::succeeding("feat/login-and-signup")));
    registry.issue_trackers.insert(
        "github",
        desc("github"),
        Arc::new(MockIssueProvider::with_fetched_issues(vec![
            ("1".into(), TestIssue::new("Login feature").build()),
            ("2".into(), TestIssue::new("Signup feature").build()),
        ])),
    );
    let data = empty_data();
    let runner = runner_ok();

    let result = run_build_plan_to_completion(
        CommandAction::GenerateBranchName { issue_keys: vec!["1".to_string(), "2".to_string()] },
        registry,
        data,
        runner,
    )
    .await;

    assert_branch_name_generated(result, "feat/login-and-signup", &[("github", "1"), ("github", "2")]);
}

#[tokio::test]
async fn generate_branch_name_fetches_missing_issue_details() {
    let mut registry = empty_registry();
    let ai = Arc::new(MockAiUtility::succeeding("feat/from-fetched-issue"));
    registry.ai_utilities.insert("claude", desc("claude"), ai.clone());
    let fetched_issue = TestIssue::new("Fix login redirect").with_labels(vec!["bug".into(), "auth".into()]).build();
    registry.issue_trackers.insert(
        "github",
        desc("github"),
        Arc::new(MockIssueProvider::with_fetched_issues(vec![("42".to_string(), fetched_issue)])),
    );
    let data = empty_data();
    let runner = runner_ok();

    let result =
        run_build_plan_to_completion(CommandAction::GenerateBranchName { issue_keys: vec!["42".to_string()] }, registry, data, runner)
            .await;

    // On-demand source details (including labels) become the AI branch-naming context.
    assert_eq!(ai.contexts.lock().await.as_slice(), ["Fix login redirect #42 [bug, auth]"]);
    assert_branch_name_generated(result, "feat/from-fetched-issue", &[("github", "42")]);
}

#[tokio::test]
async fn generate_branch_name_unknown_issue_key_uses_requested_ids() {
    let registry = empty_registry();
    let data = empty_data();
    let runner = runner_ok();

    let result = run_build_plan_to_completion(
        CommandAction::GenerateBranchName { issue_keys: vec!["nonexistent".to_string()] },
        registry,
        data,
        runner,
    )
    .await;

    assert_branch_name_generated(result, "issue-nonexistent", &[("issues", "nonexistent")]);
}

#[tokio::test]
async fn generate_branch_name_unknown_issue_key_still_uses_ai_context() {
    let mut registry = empty_registry();
    registry.ai_utilities.insert("claude", desc("claude"), Arc::new(MockAiUtility::succeeding("feat/from-placeholder")));
    let data = empty_data();
    let runner = runner_ok();

    let result = run_build_plan_to_completion(
        CommandAction::GenerateBranchName { issue_keys: vec!["nonexistent".to_string()] },
        registry,
        data,
        runner,
    )
    .await;

    assert_branch_name_generated(result, "feat/from-placeholder", &[("issues", "nonexistent")]);
}

// -----------------------------------------------------------------------
// Tests: Daemon-level commands rejected
// -----------------------------------------------------------------------

#[tokio::test]
async fn daemon_level_commands_return_error() {
    let daemon_commands = vec![
        CommandAction::ConvoyWorkForceComplete { convoy: "convoy-a".to_string(), work: "implement".to_string(), message: None },
        CommandAction::TrackRepoPath { path: PathBuf::from("/repo") },
        CommandAction::UntrackRepo { repo: RepoSelector::Path(PathBuf::from("/repo")) },
        CommandAction::Refresh { repo: None },
    ];

    for cmd in daemon_commands {
        let result = run_build_plan(cmd, empty_registry(), empty_data(), runner_ok()).await;
        match result {
            Err(refusal) => assert_refusal_contains(refusal, "daemon-level command"),
            Ok(_) => panic!("expected Err for daemon-level command"),
        }
    }
}

// -----------------------------------------------------------------------
// Helper to run build_plan with Arc-wrapped arguments
// -----------------------------------------------------------------------

async fn run_build_plan(
    action: CommandAction,
    _registry: ProviderRegistry,
    providers_data: ProviderData,
    _runner: MockRunner,
) -> Result<crate::step::StepPlan, PlannerRefusal> {
    build_plan(local_command(action), Arc::new(providers_data), local_host()).await
}

async fn run_build_plan_to_completion(
    action: CommandAction,
    registry: ProviderRegistry,
    providers_data: ProviderData,
    runner: MockRunner,
) -> CommandValue {
    run_build_plan_to_completion_with(action, registry, providers_data, runner, repo_root()).await
}

async fn run_build_plan_to_completion_with(
    action: CommandAction,
    registry: ProviderRegistry,
    providers_data: ProviderData,
    runner: MockRunner,
    root: ExecutionEnvironmentPath,
) -> CommandValue {
    use tokio_util::sync::CancellationToken;

    use crate::step::run_step_plan;

    let local_host = local_host();
    let repo = RepoExecutionContext { identity: repo_identity(), root };
    let registry = Arc::new(registry);
    let providers_data = Arc::new(providers_data);
    let runner: Arc<dyn CommandRunner> = Arc::new(runner);

    let vcs_resolver: Arc<dyn flotilla_vcs::vcs::CheckoutVcsResolver> = match registry.vcs.preferred() {
        Some(vcs) => Arc::new(flotilla_vcs::vcs::FixedVcsResolver(vcs.clone())),
        None if matches!(action, CommandAction::Checkout { .. } | CommandAction::RemoveCheckout { .. }) => {
            Arc::new(flotilla_vcs::vcs::FixedVcsResolver(Arc::new(MockCheckoutManager::failing("No VCS provider available"))))
        }
        None => test_vcs_resolver(runner.clone()),
    };
    let plan = build_plan(local_command(action), Arc::clone(&providers_data), local_host.clone()).await;

    match plan {
        Err(refusal) => refusal.into_command_value(),
        Ok(step_plan) => {
            let (cancel, tx) = (CancellationToken::new(), Arc::new(RecordingEventSink::default()));
            let resolver = ExecutorStepResolver {
                repo,
                registry,
                providers_data,
                runner: runner.clone(),
                vcs_resolver,
                local_host: local_host.clone(),
                local_host_id: local_host_id(),
            };
            run_step_plan(step_plan, 1, local_node_id(), repo_identity(), repo_root(), cancel, tx, &resolver).await
        }
    }
}

// -----------------------------------------------------------------------
// Tests: build_plan
// -----------------------------------------------------------------------

#[tokio::test]
async fn build_plan_create_checkout_returns_steps() {
    let mut registry = empty_registry();
    registry.vcs.insert("wt", desc("wt"), Arc::new(MockCheckoutManager::succeeding("feat-x", "/repo/wt-feat-x")));
    let data = empty_data();
    let runner = runner_ok();

    let plan = run_build_plan(fresh_checkout_action("feat-x"), registry, data, runner).await;

    match plan {
        Ok(step_plan) => {
            assert_eq!(step_plan.steps.len(), 1, "checkout needs no personal workspace");
            assert_eq!(step_plan.steps[0].description, "Create checkout for branch feat-x");
        }
        Err(_) => panic!("expected Ok, got Err"),
    }
}

#[tokio::test]
async fn checkout_command_succeeds_without_workspace_manager() {
    let mut registry = empty_registry();
    registry.vcs.insert("wt", desc("wt"), Arc::new(MockCheckoutManager::succeeding("feat-x", "/repo/wt-feat-x")));

    let result = run_build_plan_to_completion(existing_branch_checkout_action("feat-x"), registry, empty_data(), runner_ok()).await;

    assert_checkout_created_branch(result, "feat-x");
}

#[tokio::test]
async fn build_plan_create_checkout_skips_existing() {
    let mut registry = empty_registry();
    registry.vcs.insert("wt", desc("wt"), Arc::new(MockCheckoutManager::succeeding("feat-x", "/repo/wt-feat-x")));
    let mut data = empty_data();
    // Pre-populate with an existing checkout for the branch
    data.checkouts.insert(hp("/repo/wt-feat-x").into(), TestCheckout::new("feat-x").build());
    let runner = runner_ok();

    let plan = run_build_plan(fresh_checkout_action("feat-x"), registry, data, runner).await;

    match plan {
        Ok(step_plan) => {
            assert_eq!(step_plan.steps.len(), 1, "checkout needs no personal workspace");
            assert_eq!(step_plan.steps[0].description, "Create checkout for branch feat-x");
        }
        Err(_) => panic!("expected Ok, got Err"),
    }
}

#[tokio::test]
async fn checkout_plan_ends_after_checkout() {
    let mut registry = empty_registry();
    registry.vcs.insert("wt", desc("wt"), Arc::new(MockCheckoutManager::succeeding("feat-x", "/repo/wt-feat-x")));

    let plan = run_build_plan(fresh_checkout_action("feat-x"), registry, empty_data(), runner_ok()).await;

    match plan {
        Ok(step_plan) => {
            assert_eq!(step_plan.steps.len(), 1, "checkout ends after creating the checkout");
            assert_eq!(step_plan.steps[0].description, "Create checkout for branch feat-x");
        }
        Err(_) => panic!("expected Ok"),
    }
}

#[tokio::test]
async fn build_plan_remove_checkout_returns_steps() {
    let mut registry = empty_registry();
    registry.vcs.insert("wt", desc("wt"), Arc::new(MockCheckoutManager::succeeding("old", "/repo/wt-old")));
    let mut data = empty_data();
    data.checkouts.insert(hp("/repo/wt-old").into(), TestCheckout::new("old").build());
    let runner = runner_ok();

    let plan = run_build_plan(remove_checkout_action("old"), registry, data, runner).await;

    match plan {
        Ok(step_plan) => {
            // At least 1 step: remove checkout
            assert!(!step_plan.steps.is_empty(), "expected at least 1 step");
        }
        Err(_) => panic!("expected Ok, got Err"),
    }
}

#[tokio::test]
async fn build_plan_archive_session_returns_steps() {
    let mut registry = empty_registry();
    registry.cloud_agents.insert("claude", desc("claude"), Arc::new(MockCloudAgent::succeeding()));
    let mut data = empty_data();
    data.sessions.insert("sess-1".to_string(), TestSession::new("test session").with_session_ref("claude", "sess-1").build());
    let runner = runner_ok();

    let plan = run_build_plan(CommandAction::ArchiveSession { session_id: "sess-1".to_string() }, registry, data, runner).await;

    match plan {
        Ok(step_plan) => {
            assert_eq!(step_plan.steps.len(), 1, "expected a single archive step");
            assert_eq!(step_plan.steps[0].description, "Archive session sess-1");
        }
        Err(_) => panic!("expected Ok, got Err"),
    }
}

#[tokio::test]
async fn build_plan_generate_branch_name_returns_steps() {
    let mut registry = empty_registry();
    registry.ai_utilities.insert("claude", desc("claude"), Arc::new(MockAiUtility::succeeding("feat/add-login")));
    let data = empty_data();
    let runner = runner_ok();

    let plan = run_build_plan(CommandAction::GenerateBranchName { issue_keys: vec!["42".to_string()] }, registry, data, runner).await;

    match plan {
        Ok(step_plan) => {
            assert_eq!(step_plan.steps.len(), 1, "expected a single branch-name step");
            assert_eq!(step_plan.steps[0].description, "Generate branch name");
        }
        Err(_) => panic!("expected Ok, got Err"),
    }
}

#[tokio::test]
async fn build_plan_archive_session_missing_session_returns_error() {
    let registry = empty_registry();
    let runner = runner_ok();

    let result =
        run_build_plan_to_completion(CommandAction::ArchiveSession { session_id: "missing".to_string() }, registry, empty_data(), runner)
            .await;

    assert_error_contains(result, "session not found");
}

#[tokio::test]
async fn build_plan_generate_branch_name_without_ai_returns_fallback() {
    let data = empty_data();
    let runner = runner_ok();

    let result = run_build_plan_to_completion(
        CommandAction::GenerateBranchName { issue_keys: vec!["42".to_string()] },
        empty_registry(),
        data,
        runner,
    )
    .await;

    assert_branch_name_generated(result, "issue-42", &[("issues", "42")]);
}

// -----------------------------------------------------------------------
// Tests: environment checkout plan
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// Tests: resolve_checkout_branch
// -----------------------------------------------------------------------

#[test]
fn resolve_checkout_branch_path_found() {
    let mut data = empty_data();
    data.checkouts.insert(hp("/repo/wt-feat").into(), TestCheckout::new("feat-branch").build());
    let local_host = HostName::local();

    let result = resolve_checkout_branch(&CheckoutSelector::Path(PathBuf::from("/repo/wt-feat")), &data, &local_host);

    assert_eq!(result.expect("path lookup should succeed"), "feat-branch");
}

#[test]
fn resolve_checkout_branch_path_not_found() {
    let data = empty_data();
    let local_host = HostName::local();

    let result = resolve_checkout_branch(&CheckoutSelector::Path(PathBuf::from("/nonexistent")), &data, &local_host);

    assert!(result.is_err());
    assert!(result.unwrap_err().contains("checkout not found"));
}

#[test]
fn resolve_checkout_branch_query_exact_match() {
    let mut data = empty_data();
    data.checkouts.insert(hp("/repo/wt-feat").into(), TestCheckout::new("feat-login").build());
    let local_host = HostName::local();

    let result = resolve_checkout_branch(&CheckoutSelector::Query("feat-login".to_string()), &data, &local_host);

    assert_eq!(result.expect("exact query should match"), "feat-login");
}

#[test]
fn resolve_checkout_branch_query_substring_match() {
    let mut data = empty_data();
    data.checkouts.insert(hp("/repo/wt-feat").into(), TestCheckout::new("feat-login-page").build());
    let local_host = HostName::local();

    let result = resolve_checkout_branch(&CheckoutSelector::Query("login".to_string()), &data, &local_host);

    assert_eq!(result.expect("substring query should match"), "feat-login-page");
}

#[test]
fn resolve_checkout_branch_query_not_found() {
    let mut data = empty_data();
    data.checkouts.insert(hp("/repo/wt-feat").into(), TestCheckout::new("feat-login").build());
    let local_host = HostName::local();

    let result = resolve_checkout_branch(&CheckoutSelector::Query("nonexistent".to_string()), &data, &local_host);

    assert!(result.is_err());
    assert!(result.unwrap_err().contains("checkout not found"));
}

#[test]
fn resolve_checkout_branch_query_ambiguous() {
    let mut data = empty_data();
    data.checkouts.insert(hp("/repo/wt-feat-a").into(), TestCheckout::new("feat-a").build());
    data.checkouts.insert(hp("/repo/wt-feat-b").into(), TestCheckout::new("feat-b").build());
    let local_host = HostName::local();

    let result = resolve_checkout_branch(&CheckoutSelector::Query("feat".to_string()), &data, &local_host);

    assert!(result.is_err());
    assert!(result.unwrap_err().contains("ambiguous"));
}

// -----------------------------------------------------------------------
// Tests: write_branch_issue_links
// -----------------------------------------------------------------------

#[tokio::test]
async fn write_branch_issue_links_single_provider_multiple_issues() {
    let runner = MockRunner::new(vec![Ok(String::new())]);
    let issue_ids = vec![("github".to_string(), "10".to_string()), ("github".to_string(), "20".to_string())];

    write_branch_issue_links(repo_root().as_path(), "feat-x", &issue_ids, &runner).await.expect("issue links written");

    assert_eq!(runner.remaining(), 0, "single provider should consume exactly 1 response");
}

#[tokio::test]
async fn write_branch_issue_links_multiple_providers() {
    let runner = MockRunner::new(vec![Ok(String::new()), Ok(String::new())]);
    let issue_ids = vec![("github".to_string(), "10".to_string()), ("jira".to_string(), "PROJ-5".to_string())];

    write_branch_issue_links(repo_root().as_path(), "feat-x", &issue_ids, &runner).await.expect("issue links written");

    assert_eq!(runner.remaining(), 0, "two providers should consume exactly 2 responses");
}

#[tokio::test]
async fn write_branch_issue_links_surfaces_git_error() {
    let runner = MockRunner::new(vec![Err("git config failed".to_string())]);
    let issue_ids = vec![("github".to_string(), "10".to_string())];

    let error = write_branch_issue_links(repo_root().as_path(), "feat-x", &issue_ids, &runner).await.expect_err("git error is returned");

    assert!(error.contains("git config failed"), "{error}");
}

#[tokio::test]
async fn write_branch_issue_links_empty_is_noop() {
    let runner = MockRunner::new(vec![]);

    write_branch_issue_links(repo_root().as_path(), "feat-x", &[], &runner).await.expect("no links to write");

    assert_eq!(runner.remaining(), 0, "empty issue_ids should make zero calls");
}

// -----------------------------------------------------------------------
// Tests: CheckoutService validation delegation
// -----------------------------------------------------------------------

#[tokio::test]
async fn checkout_service_validate_target_uses_checkout_manager() {
    let mut registry = ProviderRegistry::new();
    registry.vcs.insert("checkout", desc("checkout"), Arc::new(MockCheckoutManager::succeeding("feat-x", "/tmp/feat-x")));
    let service = CheckoutService::new(registry.vcs.preferred().expect("fixture VCS").as_ref());

    let result = service.validate_target(&repo_root(), "new-branch", CheckoutIntent::FreshBranch).await;

    assert!(result.is_ok());
}

#[tokio::test]
async fn checkout_service_validate_target_propagates_checkout_manager_error() {
    let mut registry = ProviderRegistry::new();
    registry.vcs.insert("checkout", desc("checkout"), Arc::new(MockCheckoutManager::failing("branch already exists: existing")));
    let service = CheckoutService::new(registry.vcs.preferred().expect("fixture VCS").as_ref());

    let result = service.validate_target(&repo_root(), "existing", CheckoutIntent::FreshBranch).await;

    assert!(result.is_err());
    assert!(result.unwrap_err().contains("already exists"));
}

// -----------------------------------------------------------------------
// Tests: ExecutorStepResolver
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// Tests: Environment lifecycle actions
// -----------------------------------------------------------------------

// A checkout creates code and optional issue links, never a personal workspace. Generate
// fresh/existing branches and empty/nonempty issue lists; the returned checkout intent survives.
#[hegel::test]
fn checkout_plans_are_headless(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let fresh = tc.draw(gs::booleans());
    let linked = tc.draw(gs::booleans());
    let branch = "headless-checkout";
    let issue_ids = if linked { vec![("github".into(), "42".into())] } else { vec![] };
    let cmd = Command::builder()
        .action(CommandAction::Checkout {
            repo: repo_selector(),
            target: if fresh { CheckoutTarget::FreshBranch(branch.into()) } else { CheckoutTarget::Branch(branch.into()) },
            issue_ids: issue_ids.clone(),
        })
        .build();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let plan = runtime.block_on(build_plan(cmd, Arc::new(empty_data()), local_host())).expect("checkout plan");
    let checkout = plan.steps.iter().find(|step| matches!(step.action, StepAction::CreateCheckout { .. })).expect("checkout step");
    match &checkout.action {
        StepAction::CreateCheckout { branch: actual, create_branch, intent, issue_ids: actual_issues } => {
            assert_eq!(actual, branch);
            assert_eq!(*create_branch, fresh);
            assert_eq!(*intent, if fresh { CheckoutIntent::FreshBranch } else { CheckoutIntent::ExistingBranch });
            assert_eq!(actual_issues, &issue_ids);
        }
        _ => unreachable!(),
    }
    assert_eq!(plan.steps.len(), 1 + usize::from(linked));
    assert!(plan.steps.iter().all(|step| matches!(step.action, StepAction::CreateCheckout { .. } | StepAction::LinkIssuesToBranch { .. })));
}

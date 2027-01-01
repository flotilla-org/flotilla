//! Checkout-scoped VCS operations used by reconcilers and other control-plane callers.
//!
//! The command runner is injected so the same implementation works on the host,
//! inside a provisioned environment, and across command transports.

use std::{
    collections::BTreeMap,
    fmt,
    path::{Component, Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, SystemTime},
};

use async_trait::async_trait;
use flotilla_protocol::CheckoutIntent;
use flotilla_resources::{canonicalize_repo_url, CheckoutBranchProvenance};
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::providers::clone::ReferenceCloneStrategy;
use crate::providers::git_worktree::GitWorktreeStrategy;
use crate::providers::CloneProvisioner;
use crate::providers::GitCloneProvisioner;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::Checkout;
use flotilla_provider_runtime::command_channel_label;
use flotilla_provider_runtime::CommandOutput;
use flotilla_provider_runtime::CommandRunner;

mod abandoned;
pub use abandoned::prune_abandoned_work;

fn revision_cache(cache: &Path, repo: &str) -> PathBuf {
    cache.join(format!("{:x}", Sha256::digest(repo.as_bytes())))
}

/// A child of a cache root is a revision cache only when its name has the
/// digest form above and it holds the files a completed fetch leaves behind.
/// Anything else (including a misconfigured root's own contents) is never retired.
fn is_revision_cache(name: &str, directory: &Path) -> bool {
    name.len() == 64
        && name.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && directory.join("FETCH_HEAD").is_file()
        && directory.join("objects").is_dir()
}

/// Create the bare object cache and recover known transaction locks. Callers
/// hold the cache's exclusion, so a lock found here belongs to no live fetch.
/// Recover only known transaction locks, never arbitrary pack temporaries or
/// recursively discovered files.
async fn prepare_object_cache(directory: &Path, runner: &Arc<dyn CommandRunner>) -> Result<(), String> {
    tokio::fs::create_dir_all(directory).await.map_err(|error| error.to_string())?;
    for name in ["shallow.lock", "FETCH_HEAD.lock", "packed-refs.lock", "config.lock", "HEAD.lock"] {
        let path = directory.join(name);
        match tokio::fs::remove_file(&path).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("recover stale Git lock {}: {error}", path.display())),
        }
    }
    GitCliBackend::new(directory, &**runner).run(&["init", "--bare", "."]).await.map(|_| ())
}

fn object_cache_lock(directory: &Path) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<flotilla_provider_runtime::weak_registry::WeakRegistry<PathBuf, tokio::sync::Mutex<()>>> = OnceLock::new();
    LOCKS.get_or_init(Default::default).get(directory)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VcsCheck {
    True(Vec<String>),
    False(Vec<String>),
    Unknown(Vec<String>),
}

/// Two commits to merge, `head` into `base`, each with the ref `remote` serves it under, so a
/// repository that lacks either commit can fetch it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeTreeCheck<'a> {
    pub remote: &'a str,
    pub base: &'a str,
    pub base_ref: &'a str,
    pub head: &'a str,
    pub head_ref: &'a str,
}

/// What Git's three-way merge of two commits does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeTreeOutcome {
    Clean,
    /// The paths whose contents or names conflict.
    Conflicting {
        paths: Vec<String>,
    },
}

pub enum WorktreeAdd<'a> {
    ExistingLocal { target: &'a str, branch: &'a str },
    TrackingRemote { target: &'a str, branch: &'a str },
    NewBranch { target: &'a str, branch: &'a str, base: &'a str },
    Detached { target: &'a str, branch: &'a str },
}

/// Creation refusals are terminal; protection failures must retry the same target.
/// Converting a String defaults to Creation. Backends must explicitly classify
/// failures after materialisation as Protection to retain retryable recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckoutMaterialisationError {
    Creation(String),
    Protection(String),
}

impl fmt::Display for CheckoutMaterialisationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Creation(error) => write!(f, "{error}"),
            Self::Protection(error) => write!(f, "checkout registration protection failed: {error}"),
        }
    }
}
impl std::error::Error for CheckoutMaterialisationError {}

impl From<String> for CheckoutMaterialisationError {
    fn from(error: String) -> Self {
        Self::Creation(error)
    }
}

/// Absolute Git paths resolved by Git, rather than inferred from worktree names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeMetadata {
    pub common_dir: PathBuf,
    pub admin_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalCloneIntent {
    NewBranch,
    ContinueBranch,
    ShareConvoyBranch,
}

#[derive(bon::Builder)]
pub struct LocalCloneRequest<'a> {
    pub source: &'a str,
    pub url: &'a str,
    pub branch: &'a str,
    pub base_ref: Option<&'a str>,
    pub target: &'a str,
    pub intent: LocalCloneIntent,
}

pub struct CheckoutMaterialisation {
    pub commit: Option<String>,
    pub provenance: CheckoutBranchProvenance,
}

/// How a checkout was removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckoutRemoval {
    Removed,
    /// Work that existed nowhere else was saved first, where `reference` names it in the clone
    /// that outlives the checkout.
    SavedAndRemoved {
        reference: String,
    },
}

/// Whose checkout a removal removes, naming where any work it saves goes, and what has landed.
#[derive(Clone, Copy)]
pub struct RemovalContext<'a> {
    /// What the checkout was held for: its convoy, or `standalone`.
    pub owner: &'a str,
    /// The checkout's own name.
    pub checkout: &'a str,
    /// The head at which a change request flotilla observed as merged was merged: the commits it
    /// holds are in the target branch, though its remote branch may be gone.
    pub merged_head: Option<&'a str>,
    /// The clone that outlives a removed clone, reached through its own runner, when the removal
    /// cannot write to one itself: an environment's reference clone is mounted read-only.
    pub keeper: Option<SavedWorkKeeper<'a>>,
}

impl std::fmt::Debug for RemovalContext<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RemovalContext")
            .field("owner", &self.owner)
            .field("checkout", &self.checkout)
            .field("merged_head", &self.merged_head)
            .field("keeper", &self.keeper.map(|keeper| keeper.clone))
            .finish()
    }
}

/// A clone that outlives the checkouts removed from an environment and keeps their saved work:
/// the daemon host's clone behind an environment's read-only reference mount, or its own clone of
/// the repository where an environment has none.
#[derive(Clone, Copy)]
pub struct SavedWorkKeeper<'a> {
    /// Runs Git where the keeping clone is, and receives files copied out of the environment.
    pub runner: &'a dyn CommandRunner,
    /// The keeping clone: its root, or its Git directory.
    pub clone: &'a Path,
}

/// The branch the remote at `url` names as its HEAD, read without a clone through `runner`, which
/// carries whatever identity the remote asks for; `None` when the remote names none.
pub async fn remote_default_branch(runner: &dyn CommandRunner, url: &str) -> Result<Option<String>, String> {
    let args = ["ls-remote", "--symref", url, "HEAD"];
    let advertised = runner.run("git", &args, Path::new("/"), &command_channel_label("git", &args)).await?;
    // `ref: refs/heads/main<TAB>HEAD` names the branch HEAD points at.
    Ok(advertised.lines().find_map(|line| {
        let (target, name) = line.strip_prefix("ref: ")?.split_once('\t')?;
        (name == "HEAD").then(|| target.strip_prefix("refs/heads/")).flatten().map(str::to_owned)
    }))
}

/// Prune expired checkout archive folders beneath one Flotilla-owned archive root.
///
/// Shim `checkout-archive-folder-sweep` (#5094): removal no longer writes archive folders (#5077);
/// this sweep clears those written before, and goes once they are past
/// `checkout_archive_retention_days` (see docs/compatibility-shims.md).
pub async fn prune_checkout_archives(runner: &dyn CommandRunner, archive_root: &Path, retention_days: u64) -> Result<(), String> {
    if !runner.path_exists(archive_root).await? {
        return Ok(());
    }
    let root = archive_root.to_str().ok_or_else(|| "archive root is not UTF-8".to_string())?;
    let minutes = retention_days.saturating_mul(24 * 60).to_string();
    let expired = runner
        .run(
            "find",
            &[root, "!", "-path", root, "-type", "d", "-prune", "-mmin", &format!("+{minutes}"), "-print0"],
            Path::new("/"),
            &flotilla_provider_runtime::ChannelLabel::Default,
        )
        .await?;
    for path in expired.split('\0').filter(|path| !path.is_empty()) {
        runner.run("rm", &["-rf", "--", path], Path::new("/"), &flotilla_provider_runtime::ChannelLabel::Default).await?;
    }
    Ok(())
}

/// Per-root remote sweep budget used by the hourly retention task.
pub const REMOTE_CHECKOUT_ARCHIVE_SWEEP_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const REMOTE_ARCHIVE_KILL_GRACE: Duration = Duration::from_secs(5);
const REMOTE_ARCHIVE_CLIENT_GRACE: Duration = Duration::from_secs(10);

/// Bound a remote root's entire sweep in its execution environment (a shim with
/// [`prune_checkout_archives`]). GNU
/// `timeout` supervises the shell, find, and rm in one process group, including
/// a hard kill if a child ignores TERM. A client deadline alone can orphan
/// remote processes when an SSH or container connection is cancelled.
pub async fn prune_remote_checkout_archives(
    runner: &dyn CommandRunner,
    archive_root: &Path,
    retention_days: u64,
    deadline: Duration,
) -> Result<(), String> {
    if deadline.is_zero() {
        return Err("remote archive sweep deadline must be positive; GNU timeout disables its deadline at zero".to_string());
    }
    let root = archive_root.to_str().ok_or_else(|| "archive root is not UTF-8".to_string())?;
    let minutes = retention_days.saturating_mul(24 * 60).to_string();
    let seconds = format!("{}s", deadline.as_secs_f64());
    let kill_after = format!("--kill-after={}s", REMOTE_ARCHIVE_KILL_GRACE.as_secs());
    let script = r#"[ -d "$1" ] || exit 0
find "$1" ! -path "$1" -type d -prune -mmin "+$2" -exec rm -rf -- {} +"#;
    runner
        .run_with_timeout(
            "timeout",
            &[&kill_after, &seconds, "sh", "-c", script, "flotilla-archive-sweep", root, &minutes],
            Path::new("/"),
            &flotilla_provider_runtime::ChannelLabel::Default,
            deadline + REMOTE_ARCHIVE_CLIENT_GRACE,
        )
        .await
        .map_err(|error| {
            format!(
                "remote archive retention sweep failed (requires GNU timeout with --kill-after; install coreutils in the target environment): {error}"
            )
        })
        .map(|_| ())
}

/// Read operations needed while discovering and inspecting a checkout.
pub enum VcsQuery<'a> {
    TopLevel,
    AbbrevHead,
    SymbolicHead,
    Head,
    GitCommonDir,
    ListRemotes,
    ConfigGet(&'a str),
    ConfigGetAll(&'a str),
    RemoteUrl(&'a str),
    Show(&'a str),
    RemoteRefs(&'a str),
    IsAncestor { ancestor: &'a str, descendant: &'a str },
    UpstreamOf(&'a str),
    DefaultRemoteBranch,
    LogOneline(&'a str),
    StatusPorcelain,
}

/// Repository facts used by consumers without exposing command arguments.
pub enum RepositoryRead<'a> {
    CheckoutRoot,
    CurrentBranch,
    SymbolicBranch,
    HeadRevision,
    /// The commit a full ref name, such as `refs/remotes/origin/main`, points at.
    RefRevision(&'a str),
    SharedMetadataDir,
    RemoteNames,
    ConfiguredRemoteUrls(&'a str),
    TrackedRemote(&'a str),
    EffectiveRemoteUrl(&'a str),
    FileAtRevision(&'a str),
    AdvertisedRefs(&'a str),
    IsAncestor {
        ancestor: &'a str,
        descendant: &'a str,
    },
    UpstreamOf(&'a str),
    CommitLog(&'a str),
    WorkingTreeChanges,
}

/// Discovers a provider for the checkout containing a path.
#[async_trait]
pub trait CheckoutVcsResolver: Send + Sync {
    async fn vcs_for(&self, environment: Option<&flotilla_protocol::EnvironmentId>, path: &Path) -> Result<Arc<dyn Vcs>, String>;

    /// Resolve the VCS in the environment a resource's `env_ref` names. An
    /// `env_ref` is an Environment resource name, not an environment id, so
    /// there is no default: environment-aware resolvers must map it through the
    /// environment manager's one resolution, and an unknown one is an error.
    async fn vcs_for_env_ref(&self, env_ref: &str, path: &Path) -> Result<Arc<dyn Vcs>, String>;
}

pub struct FixedVcsResolver(pub Arc<dyn Vcs>);

#[async_trait]
impl CheckoutVcsResolver for FixedVcsResolver {
    async fn vcs_for(&self, _environment: Option<&flotilla_protocol::EnvironmentId>, _path: &Path) -> Result<Arc<dyn Vcs>, String> {
        Ok(Arc::clone(&self.0))
    }

    async fn vcs_for_env_ref(&self, _env_ref: &str, _path: &Path) -> Result<Arc<dyn Vcs>, String> {
        Ok(Arc::clone(&self.0))
    }
}

impl VcsQuery<'_> {
    fn args(&self) -> Vec<&str> {
        match self {
            Self::TopLevel => vec!["rev-parse", "--show-toplevel"],
            Self::AbbrevHead => vec!["rev-parse", "--abbrev-ref", "HEAD"],
            Self::SymbolicHead => vec!["symbolic-ref", "--short", "HEAD"],
            Self::Head => vec!["rev-parse", "HEAD"],
            Self::GitCommonDir => vec!["rev-parse", "--git-common-dir"],
            Self::ListRemotes => vec!["remote"],
            Self::ConfigGet(key) => vec!["config", "--get", key],
            Self::ConfigGetAll(key) => vec!["config", "--get-all", key],
            Self::RemoteUrl(remote) => vec!["remote", "get-url", remote],
            Self::Show(reference) => vec!["show", reference],
            Self::RemoteRefs(remote) => vec!["ls-remote", "--refs", remote],
            Self::IsAncestor { ancestor, descendant } => vec!["merge-base", "--is-ancestor", ancestor, descendant],
            Self::UpstreamOf(reference) => vec!["rev-parse", "--abbrev-ref", reference],
            Self::DefaultRemoteBranch => vec!["rev-parse", "--abbrev-ref", "origin/HEAD"],
            Self::LogOneline(range) => vec!["log", range, "--oneline"],
            Self::StatusPorcelain => vec!["status", "--porcelain"],
        }
    }

    pub fn description(&self) -> String {
        self.args().join(" ")
    }
}

/// Git backend's report of checkout branch ownership, without exposing its ref layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutOwnership {
    Missing,
    PreExisting,
    Advanced,
    CheckedOutElsewhere,
    /// Owned branch has no commits beyond its recorded bootstrap commit.
    OwnedAtBase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutSharing {
    Shared,
    Independent,
}

/// Checkout identity facts for observation, without status or commit enrichment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumeratedCheckout {
    pub path: ExecutionEnvironmentPath,
    /// Branch name, or the existing synthetic detached-HEAD label.
    pub git_ref: String,
    pub is_main: bool,
}

impl EnumeratedCheckout {
    /// Adapt identity facts for consumers of provider data without inventing enrichment.
    pub fn into_provider_checkout(self) -> (ExecutionEnvironmentPath, Checkout) {
        (
            self.path,
            Checkout {
                branch: self.git_ref,
                is_main: self.is_main,
                trunk_ahead_behind: None,
                remote_ahead_behind: None,
                working_tree: None,
                last_commit: None,
                host_name: None,
                environment_id: None,
            },
        )
    }
}

impl From<(ExecutionEnvironmentPath, Checkout)> for EnumeratedCheckout {
    fn from((path, checkout): (ExecutionEnvironmentPath, Checkout)) -> Self {
        Self { path, git_ref: checkout.branch, is_main: checkout.is_main }
    }
}

/// A VCS backend bound to one checkout path in its execution environment.
#[async_trait]
pub trait VcsBackend: Send + Sync {
    async fn validate_target(&self, branch: &str, intent: CheckoutIntent) -> Result<(), String>;
    /// List checkout identity facts without per-checkout enrichment.
    async fn enumerate_checkouts(&self) -> Result<Vec<EnumeratedCheckout>, String>;
    async fn list_checkouts(&self) -> Result<Vec<(ExecutionEnvironmentPath, Checkout)>, String>;
    async fn create_checkout(&self, branch: &str, create_branch: bool) -> Result<(ExecutionEnvironmentPath, Checkout), String>;
    async fn remove_checkout(&self, branch: &str) -> Result<(), String>;
    async fn branch_ownership(&self, branch: &str, sharing: CheckoutSharing) -> Result<CheckoutOwnership, String>;
    async fn delete_owned_branch(&self, branch: &str) -> Result<(), String>;
    async fn embedded_repositories(&self) -> Result<Vec<EmbeddedRepository>, String>;
    async fn head_is_ancestor_of(&self, descendant: &str) -> Result<CommandOutput, String>;
    async fn head_upstream(&self) -> Result<CommandOutput, String>;
    async fn remote_branches_containing_head(&self) -> Result<CommandOutput, String>;
    async fn unpushed_count(&self, upstream: Option<&str>) -> Result<CommandOutput, String>;
    /// Return porcelain status while preserving the command's exit status and stderr.
    async fn working_tree_status(&self, include_ignored: bool) -> Result<CommandOutput, String>;
    async fn remote_url(&self, remote: &str) -> Result<String, String>;
    async fn remote_heads(&self, remote: &str, reference: &str) -> Result<String, String>;
    async fn remote_ref(&self, remote: &str, reference: &str) -> Result<CommandOutput, String>;
    async fn default_remote_branch(&self, remote: &str) -> Result<CommandOutput, String>;
    async fn commit_count(&self, range: &str) -> Result<CommandOutput, String>;
    async fn ref_exists(&self, reference: &str) -> bool;
    async fn fetch(&self, remote: &str, refspec: &str) -> Result<(), String>;
    async fn worktree_add(&self, add: WorktreeAdd<'_>) -> Result<(), String>;
    async fn create_worktree(
        &self,
        branch: &str,
        base_ref: Option<&str>,
        target: &str,
        registration_reason: &str,
    ) -> Result<CheckoutMaterialisation, String>;
    async fn worktree_registration(&self, target: &str, operation: CheckoutRegistration<'_>) -> Result<(), String>;
    async fn worktree_prune(&self) -> Result<(), String>;
    async fn worktree_list(&self) -> Result<String, String>;
    async fn read_ref(&self, reference: &str) -> Result<CommandOutput, String>;
    async fn resolve_ref(&self, reference: &str) -> Result<String, String>;
    async fn update_ref(&self, reference: &str, commit: &str) -> Result<(), String>;
    async fn delete_ref(&self, reference: &str) -> Result<(), String>;
    async fn delete_branch(&self, branch: &str) -> Result<(), String>;
    async fn common_dir(&self) -> Result<String, String>;
    async fn current_branch(&self) -> Result<String, String>;
    async fn switch_create(&self, branch: &str, track: Option<&str>) -> Result<(), String>;
    async fn clone_repo(&self, url: &str, target: &str, branch: Option<&str>) -> Result<(), String>;
    async fn head_commit_text(&self) -> Result<String, String>;
    async fn query(&self, query: VcsQuery<'_>) -> Result<String, String>;
    async fn grep_operational_entries(&self, commit: &str) -> Result<CommandOutput, String>;
    async fn git_path(&self, name: &str) -> Result<CommandOutput, String>;
}

/// Registration protection for a managed checkout. Independent clones have no registration.
#[derive(Debug, Clone, Copy)]
pub enum CheckoutRegistration<'a> {
    Protect { reason: &'a str },
    Release,
}

/// Generic marker for providers without revision fetching.
pub const REVISION_FETCH_UNAVAILABLE: &str = "revision fetching is unavailable";

/// Generic timeout marker; callers add their own source context.
pub const REVISION_FETCH_TIMEOUT: &str = "revision fetch exceeded 60 seconds";

/// A file in an immutable tree. Blob I/O is deferred until the consumer asks
/// for it, so generic tree enumeration does not force reads of unrelated files.
#[async_trait]
pub trait RevisionedFile: Send + Sync {
    /// The blob's byte length, known without reading it, so consumers can
    /// refuse oversized inputs before any blob I/O.
    fn size(&self) -> u64;
    /// Whether the tree records the blob as executable (`100755`).
    fn executable(&self) -> bool {
        false
    }
    async fn read(&self) -> Result<Vec<u8>, String>;
}

/// Generic tree entries distinguish regular blobs from symlinks and submodules.
/// Consumers choose which regular files to read and how to interpret their bytes.
pub enum TreeEntry {
    File(Arc<dyn RevisionedFile>),
    Symlink,
    Submodule,
}

/// A credential for one exact-commit fetch: a file holding the token value,
/// read by Git's credential helper so the value never enters argv or the
/// environment. The guard travels with the fetch and is dropped only once Git
/// has exited, even when the caller's future is dropped first.
pub struct GitCredentialFile {
    path: PathBuf,
    _guard: Box<dyn Send + Sync>,
}

impl GitCredentialFile {
    pub fn new(path: PathBuf, guard: impl Send + Sync + 'static) -> Self {
        Self { path, _guard: Box::new(guard) }
    }

    /// `token` in a private file of its own, removed with the credential.
    #[cfg(unix)]
    pub async fn holding(token: String) -> Result<Self, String> {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let write = move || {
            let directory = tempfile::Builder::new()
                .prefix("flotilla-git-token-")
                .tempdir()
                .map_err(|error| format!("create token directory: {error}"))?;
            let path = directory.path().join("token");
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .and_then(|mut file| file.write_all(token.as_bytes()))
                .map_err(|error| format!("write token file: {error}"))?;
            Ok(Self::new(path, directory))
        };
        tokio::task::spawn_blocking(flotilla_provider_runtime::carry(write)).await.map_err(|error| format!("token file task: {error}"))?
    }

    /// Refused: only Unix keeps the file private to its owner by mode. No daemon runs elsewhere.
    #[cfg(not(unix))]
    pub async fn holding(_token: String) -> Result<Self, String> {
        Err("a token file needs a Unix host".into())
    }

    /// The command Git asks for the credential, with GitHub's username for an App token
    /// (<https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/authenticating-as-a-github-app-installation>).
    fn helper(&self) -> Result<String, String> {
        let path = self.path.to_str().filter(|path| !path.contains('\'') && !path.contains('\n'));
        let path = path.ok_or("credential file path is not representable")?;
        Ok(format!("!f() {{ test \"$1\" = get || exit 0; printf 'username=x-access-token\\npassword=%s\\n' \"$(cat '{path}')\"; }}; f"))
    }
}

/// A token Git signs in to one repository with.
#[derive(Clone)]
pub struct GitToken {
    /// The credential as errors name it.
    pub credential: String,
    pub value: String,
}

/// The tokens a provider's branch fetches sign in with, in place of the host's Git credentials.
#[async_trait]
pub trait GitTokens: Send + Sync {
    /// The token `repo` (as the fetch names it) is fetched with, or `None` for a repository the
    /// host's own Git credentials fetch. An error is why there is no token for one that needs it:
    /// nothing is fetched, and no other credential is tried.
    async fn token(&self, repo: &str) -> Result<Option<GitToken>, String>;
    /// The server no longer accepts `token`.
    async fn rejected(&self, token: &GitToken);
}

/// The scheme and host of `repo`, which its credential is scoped to.
fn server_of(repo: &str) -> Result<&str, String> {
    let after_scheme = repo.find("://").map(|at| at + 3).ok_or("a token signs in to an HTTPS repository only")?;
    Ok(repo[after_scheme..].find('/').map_or(repo, |end| &repo[..after_scheme + end]))
}

/// Why an exact commit could not be made local. Only `Unavailable` and
/// `Refused` are positive evidence; anything unclassified is `Transient`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitFetchError {
    /// Every advertised branch and tag was fetched and the commit is not
    /// reachable from them, or the server refuses fetches by SHA.
    Unavailable(String),
    /// The server refused the request's authority.
    Refused(String),
    Transient(String),
    /// The fallback fetch of every advertised branch and tag failed for a
    /// transient reason. Repeating that whole fetch at once rarely helps, so
    /// callers should not retry it immediately.
    FallbackFailed(String),
}

impl std::fmt::Display for CommitFetchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(message) | Self::Refused(message) | Self::Transient(message) | Self::FallbackFailed(message) => {
                formatter.write_str(message)
            }
        }
    }
}

fn is_auth_failure(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    [
        "authentication failed",
        "authorization failed",
        "could not read username",
        "could not read password",
        "401 unauthorized",
        "403 forbidden",
        "requested url returned error: 401",
        "requested url returned error: 403",
        "permission denied (publickey)",
        "repository not found",
    ]
    .iter()
    .any(|pattern| stderr.contains(pattern))
        || stderr.lines().any(|line| line.starts_with("remote:") && (line.contains("permission denied") || line.contains("access denied")))
}

/// Whether the server turned the credential itself away, rather than what it may read.
fn is_token_rejection(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    ["authentication failed", "requested url returned error: 401"].iter().any(|pattern| stderr.contains(pattern))
}

/// Refusals of a want for an unadvertised object; these select the fallback.
fn is_unadvertised_want_refusal(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    ["not our ref", "unadvertised object", "couldn't find remote ref", "could not find remote ref"]
        .iter()
        .any(|pattern| stderr.contains(pattern))
}

/// Bounded, single-line diagnostic text from Git's stderr.
fn bounded_git_error(error: &str) -> String {
    const LIMIT: usize = 4096;
    let error = error.trim();
    if error.len() <= LIMIT {
        return error.to_string();
    }
    let mut end = LIMIT;
    while !error.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &error[..end])
}

#[derive(bon::Builder)]
struct GitRevisionedFile {
    runner: Arc<dyn CommandRunner>,
    directory: PathBuf,
    revision: String,
    name: String,
    size: u64,
    executable: bool,
}

#[async_trait]
impl RevisionedFile for GitRevisionedFile {
    fn size(&self) -> u64 {
        self.size
    }

    fn executable(&self) -> bool {
        self.executable
    }

    async fn read(&self) -> Result<Vec<u8>, String> {
        let lock = object_cache_lock(&self.directory);
        let _guard = lock.lock().await;
        // The cache guard protects this shared scratch path through write,
        // read and cleanup. Keep all blob I/O inside its lifetime.
        let output = self.directory.join("flotilla-tree-blob");
        let contents = async {
            self.runner.run_to_file("git", &["show", &format!("{}:{}", self.revision, self.name)], &self.directory, &output).await?;
            tokio::fs::read(&output).await.map_err(|error| error.to_string())
        }
        .await;
        let _ = tokio::fs::remove_file(&output).await;
        contents
    }
}

/// Flotilla operations bound to one checkout, independent of its VCS or storage medium.
#[async_trait]
pub trait Vcs: Send + Sync {
    /// Fetch a branch into an object cache and resolve it to an immutable commit.
    /// The reader waits at most 60 seconds once it owns the cache; lock wait
    /// is excluded. Cancellation leaves a writer owning exclusion until Git
    /// exits, bounded by a separate five-minute command deadline plus cleanup.
    async fn fetch_revision(&self, _cache: &Path, _repo: &str, _branch: &str) -> Result<String, String> {
        Err(REVISION_FETCH_UNAVAILABLE.into())
    }

    /// Remove the object caches under `cache` whose last fetch predates
    /// `unused_since`, returning the retired directories. Providers without
    /// revision fetching keep no caches to retire.
    async fn retire_revision_caches(&self, _cache: &Path, _unused_since: SystemTime) -> Result<Vec<PathBuf>, String> {
        Ok(Vec::new())
    }

    /// Read every entry under a path at an immutable revision, relative to that path.
    /// Non-regular entries have no contents; regular blobs expose lazy, byte-preserving reads.
    async fn files_at_revision(
        &self,
        _cache: &Path,
        _repo: &str,
        _revision: &str,
        _path: &str,
    ) -> Result<BTreeMap<String, TreeEntry>, String> {
        Err("revision tree inspection is unavailable".into())
    }

    /// Make one exact commit local in the object cache for `repo`, without
    /// changing what any branch resolves to. A cached commit costs no network
    /// and records the cache's use. Servers that refuse fetches by SHA are
    /// served by fetching every advertised branch and tag, unfiltered, so that
    /// later tree reads never need the network or the credential again.
    async fn fetch_commit(
        &self,
        _cache: &Path,
        _repo: &str,
        _commit: &str,
        _credential: Option<GitCredentialFile>,
    ) -> Result<(), CommitFetchError> {
        Err(CommitFetchError::Refused(REVISION_FETCH_UNAVAILABLE.into()))
    }

    async fn read_repository(&self, _path: &Path, _read: RepositoryRead<'_>) -> Result<String, String> {
        Err("repository inspection is unavailable".into())
    }
    async fn operational_entry_paths(&self, _path: &Path, _revision: &str) -> Result<CommandOutput, String> {
        Err("operational entry inspection is unavailable".into())
    }
    async fn validate_target(&self, branch: &str, intent: CheckoutIntent) -> Result<(), String>;
    /// List checkout identity facts without per-checkout enrichment.
    async fn enumerate_checkouts(&self) -> Result<Vec<EnumeratedCheckout>, String>;
    async fn list_checkouts(&self) -> Result<Vec<(ExecutionEnvironmentPath, Checkout)>, String>;
    async fn create_checkout(&self, branch: &str, create_branch: bool) -> Result<(ExecutionEnvironmentPath, Checkout), String>;
    async fn remove_checkout(&self, branch: &str) -> Result<(), String>;
    /// Providers without shared administrative registrations have nothing to protect.
    async fn checkout_registration(&self, _target: &str, _operation: CheckoutRegistration<'_>) -> Result<(), String> {
        Ok(())
    }
    async fn worktree_metadata(&self, _target: &Path) -> Result<WorktreeMetadata, String> {
        Err("worktree metadata inspection is unavailable".into())
    }
    async fn materialise_checkout(
        &self,
        _branch: &str,
        _base_ref: Option<&str>,
        _target: &str,
        _registration_reason: &str,
    ) -> Result<CheckoutMaterialisation, CheckoutMaterialisationError> {
        Err("checkout materialisation is unavailable".to_string().into())
    }
    /// Explicitly continue the current remote tip; never create a fresh branch.
    async fn continue_checkout(
        &self,
        _branch: &str,
        _target: &str,
        _reason: &str,
    ) -> Result<CheckoutMaterialisation, CheckoutMaterialisationError> {
        Err("branch continuation is unavailable".to_string().into())
    }
    async fn continue_fresh_clone(&self, _url: &str, _branch: &str, _target: &str) -> Result<CheckoutMaterialisation, String> {
        Err("branch continuation is unavailable".into())
    }
    /// Whether a linked checkout's gitdir pointer names a missing registration.
    /// This filesystem probe also works when Git cannot open the checkout.
    async fn orphaned_worktree(&self, _target: &str) -> Result<bool, String> {
        Ok(false)
    }

    /// Removes the checkout of `branch` at `target`. Source edits and commits that exist nowhere
    /// else are saved first, as `context` names them (see [`CheckoutRemoval::SavedAndRemoved`]);
    /// a crew's outputs are not saved. When saving fails the checkout stays. Which branch it is on
    /// does not matter. A target already gone may have been set aside by an earlier removal that
    /// failed partway: removed means its tree set aside and its registration are gone too.
    async fn remove_materialised_checkout(
        &self,
        _branch: &str,
        _target: &str,
        _context: &RemovalContext<'_>,
    ) -> Result<CheckoutRemoval, String> {
        Err("checkout removal is unavailable".into())
    }
    async fn is_clean(&self) -> VcsCheck {
        VcsCheck::Unknown(vec!["checkout cleanliness is unavailable".into()])
    }
    async fn unpushed_commits(&self, _merged_head: Option<&str>) -> VcsCheck {
        VcsCheck::Unknown(vec!["unpushed commit inspection is unavailable".into()])
    }
    async fn head_in_history_of(&self, _revision: &str) -> Result<bool, String> {
        Err("checkout revision ancestry inspection is unavailable".into())
    }
    /// Merge `check.head` into `check.base` in this repository's object store, fetching their
    /// refs first when either commit is missing. Reads and writes no branch, index or working
    /// tree. An error when a commit cannot be had, such as a ref that moved past it.
    async fn merge_tree(&self, _check: MergeTreeCheck<'_>) -> Result<MergeTreeOutcome, String> {
        Err("merge inspection is unavailable".into())
    }
    async fn current_branch(&self) -> Result<String, String> {
        Err("current branch inspection is unavailable".into())
    }

    async fn clone_repository(&self, _url: &str, _target: &Path) -> Result<(), String> {
        Err("repository cloning is unavailable".into())
    }

    async fn inspect_clone(&self, _target: &Path) -> Result<Option<String>, String> {
        Err("clone inspection is unavailable".into())
    }

    async fn clone_origin(&self, _target: &Path) -> Result<String, String> {
        Err("clone origin inspection is unavailable".into())
    }

    /// Own a writable host clone, hardlinking objects only on the same filesystem.
    /// The optional message reports the full-copy degraded condition.
    async fn local_clone_is_clean(&self, _target: &str) -> VcsCheck {
        VcsCheck::Unknown(vec!["local clone cleanliness inspection is unavailable".into()])
    }

    /// Removes the clone at `target` as [`Vcs::remove_materialised_checkout`] removes a checkout,
    /// judging its own worktree's files and every commit its refs and worktrees hold. Removed means
    /// neither the clone nor the tree an earlier removal set aside is left.
    async fn remove_clone(&self, _target: &str, _context: &RemovalContext<'_>) -> Result<CheckoutRemoval, String> {
        Err("clone removal is unavailable".into())
    }

    /// Whether the clone at `target` holds work [`Vcs::remove_clone`] would save, judged as it judges
    /// it, and changing nothing. A clone that cannot be read, as one that is not there, is an error.
    async fn clone_holds_unsaved(&self, _target: &str, _merged_head: Option<&str>) -> Result<bool, String> {
        Err("clone inspection is unavailable".into())
    }

    async fn materialise_local_clone(&self, _request: LocalCloneRequest<'_>) -> Result<(CheckoutMaterialisation, Option<String>), String> {
        Err("local clone materialisation is unavailable".into())
    }

    async fn materialise_fresh_clone(
        &self,
        _url: &str,
        _branch: &str,
        _base_ref: Option<&str>,
        _target: &str,
    ) -> Result<CheckoutMaterialisation, String> {
        Err("fresh clone materialisation is unavailable".into())
    }

    async fn remote_ref_digest(&self, _remote: &str, _reference: &str) -> Result<Option<String>, String> {
        Err("remote ref inspection is unavailable".into())
    }

    /// Count commits relative to the checkout's base. A remote-tracking base
    /// reflects the most recent fetch; this operation does not fetch it.
    async fn commits_beyond_base(&self, _base_ref: Option<&str>) -> Result<(String, usize), String> {
        Err("base comparison is unavailable".into())
    }

    async fn exclude_file_path(&self) -> Result<Option<PathBuf>, String> {
        Err("checkout exclude path is unavailable".into())
    }

    /// Whether the checkout's effective ignore rules exclude this path.
    async fn path_is_ignored(&self, _path: &Path) -> Result<bool, String> {
        Err("checkout ignore inspection is unavailable".into())
    }

    /// Whether this path is inside a version-controlled work tree. A plain
    /// directory (such as a multi-repository workspace root) answers `false`;
    /// an inspection failure is an error. VCS implementations without the
    /// probe answer `true`, so callers keep their strict checkout path.
    async fn inside_work_tree(&self) -> Result<bool, String> {
        Ok(true)
    }
}

/// Git CLI backend with a checkout strategy selected by discovery.
pub enum GitCheckoutStrategy {
    Worktree(Box<GitWorktreeStrategy>),
    ReferenceClone(ReferenceCloneStrategy),
}

pub struct FlotillaVcs {
    checkout: ExecutionEnvironmentPath,
    runner: Arc<dyn CommandRunner>,
    strategy: GitCheckoutStrategy,
    explicit_checkout: bool,
    tokens: Option<Arc<dyn GitTokens>>,
}

impl FlotillaVcs {
    /// Address a repository through Git discovery: `checkout` may be a subdirectory
    /// or a bare repository. Factory callers include repository inspection before
    /// the non-bare top-level path is known, so this is not an exact-root contract.
    pub fn new(checkout: ExecutionEnvironmentPath, runner: Arc<dyn CommandRunner>, strategy: GitCheckoutStrategy) -> Self {
        Self { checkout, runner, strategy, explicit_checkout: false, tokens: None }
    }

    /// Branch fetches of the repositories `tokens` has a token for sign in with it alone.
    pub fn with_tokens(mut self, tokens: Option<Arc<dyn GitTokens>>) -> Self {
        self.tokens = tokens;
        self
    }

    /// A provider for revision object caches only: fetching, tree reads and
    /// retention address caches by path and never consult a checkout.
    pub fn object_cache(runner: Arc<dyn CommandRunner>) -> Self {
        let strategy = GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new("unused".into(), Arc::clone(&runner))));
        Self::new(ExecutionEnvironmentPath::new("/"), runner, strategy)
    }

    /// A provider that makes a fresh clone through `runner`, such as one whose
    /// Git carries a clone's delivered credentials (#4218). A fresh clone
    /// addresses its target by path and never consults a checkout.
    pub fn fresh_clone(runner: Arc<dyn CommandRunner>) -> Self {
        Self::object_cache(runner)
    }

    fn cli(&self) -> GitCliBackend<'_> {
        let backend = if self.explicit_checkout {
            GitCliBackend::explicit_checkout(self.checkout.as_path(), &*self.runner)
        } else {
            GitCliBackend::new(self.checkout.as_path(), &*self.runner)
        };
        backend.with_strategy(&self.strategy)
    }

    // The base provider has the same discovery contract for controller operations.
    // Explicit -C keeps transport cwd independent; it does not assert a checkout root.
    fn controller_cli(&self) -> GitCliBackend<'_> {
        GitCliBackend::explicit_checkout(self.checkout.as_path(), &*self.runner).with_strategy(&self.strategy)
    }
}

#[async_trait]
impl Vcs for FlotillaVcs {
    async fn fetch_revision(&self, cache: &Path, repo: &str, branch: &str) -> Result<String, String> {
        // Before the cache is touched: without its token, nothing is fetched.
        let signed_in = match &self.tokens {
            Some(tokens) => tokens.token(repo).await?.map(|token| (Arc::clone(tokens), token)),
            None => None,
        };
        let directory = revision_cache(cache, repo);
        let guard = object_cache_lock(&directory).lock_owned().await;
        let runner = Arc::clone(&self.runner);
        let repo = repo.to_string();
        let branch = branch.to_string();
        // A source read has a shorter deadline than a fetch. Its cancellation
        // must not SIGKILL Git mid-write or release exclusion before Git exits.
        // The owned task finishes the transaction even if its reader goes away.
        let fetch = tokio::spawn(flotilla_provider_runtime::carry_task(async move {
            let _guard = guard;
            prepare_object_cache(&directory, &runner).await?;
            let backend = GitCliBackend::new(&directory, &*runner);
            // This private object cache is mutated only under this exclusion.
            // Every fetch retains it until the command exits, so a shallow lock
            // found here cannot belong to any live fetch owned by this daemon.
            // Production charter caches live under the daemon's private state
            // directory; flotillad-lifecycle.lock excludes a second daemon for
            // that state directory. Standalone validation uses a separate
            // inspector cache. Do not use this cache as an operator-managed
            // Git repository.
            backend.run(&["check-ref-format", &format!("refs/heads/{branch}")]).await?;
            // A hard writer deadline covers every transport and credential
            // helper. The local runner sends SIGTERM, escalates if needed, and
            // reaps Git before returning, while this task still owns exclusion.
            let reference = format!("refs/heads/{branch}");
            let fetch = [
                "-c",
                "http.lowSpeedLimit=1",
                "-c",
                "http.lowSpeedTime=60",
                "fetch",
                "--depth=1",
                "--no-tags",
                // No detached maintenance writer may outlive the fetch
                // and keep a transaction lock after exclusion is released.
                "--no-auto-maintenance",
                "--",
                &repo,
                &reference,
            ];
            let deadline = Duration::from_secs(300);
            match signed_in {
                None => backend.run_with_timeout(&fetch, deadline).await.map(drop)?,
                Some((tokens, token)) => {
                    let file = GitCredentialFile::holding(token.value.clone()).await?;
                    if let Err(error) = backend.run_signed_in(&fetch, &repo, &file, deadline).await {
                        // Git redacts what it signs in with; a token never leaves here even if it did not.
                        let error = bounded_git_error(&error.replace(&token.value, "<token>"));
                        if is_token_rejection(&error) {
                            tokens.rejected(&token).await;
                        }
                        return Err(if is_auth_failure(&error) {
                            format!("{repo} refused {}: {error}", token.credential)
                        } else {
                            format!("fetch {repo} with {}: {error}", token.credential)
                        });
                    }
                }
            }
            Ok(backend.resolve_ref("FETCH_HEAD^{commit}").await?.trim().to_string())
        }));
        // Timing out the reader detaches the task; it does not abort the writer.
        tokio::time::timeout(Duration::from_secs(60), fetch)
            .await
            .map_err(|_| REVISION_FETCH_TIMEOUT.to_string())?
            .map_err(|error| format!("revision fetch task: {error}"))?
    }

    // FETCH_HEAD's mtime is the last use: every source read fetches first.
    // The cache lock is process-local, so another process reading the same
    // cache is not excluded. Such a reader fetches first, refreshing FETCH_HEAD,
    // so retiring under it requires a read that straddles the whole retention
    // window; the reader then fails once and the next read refetches.
    async fn retire_revision_caches(&self, cache: &Path, unused_since: SystemTime) -> Result<Vec<PathBuf>, String> {
        let mut entries = match tokio::fs::read_dir(cache).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("read cache {}: {error}", cache.display())),
        };
        let mut retired = Vec::new();
        while let Some(entry) = entries.next_entry().await.map_err(|error| format!("read cache {}: {error}", cache.display()))? {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let directory = entry.path();
            if !entry.file_type().await.map_err(|error| error.to_string())?.is_dir() {
                continue;
            }
            // A removal interrupted after its rename leaves only this tombstone.
            if name.strip_prefix('.').and_then(|rest| rest.strip_suffix(".retiring")).is_some_and(|digest| digest.len() == 64) {
                tokio::fs::remove_dir_all(&directory).await.map_err(|error| format!("remove {}: {error}", directory.display()))?;
                continue;
            }
            if !is_revision_cache(&name, &directory) {
                continue;
            }
            let lock = object_cache_lock(&directory);
            let _guard = lock.lock().await;
            let last_fetch = match tokio::fs::metadata(directory.join("FETCH_HEAD")).await.and_then(|metadata| metadata.modified()) {
                Ok(modified) => modified,
                // Retired concurrently by another sweep.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("inspect {}: {error}", directory.display())),
            };
            if last_fetch >= unused_since {
                continue;
            }
            // Rename under the lock, so a failed removal never leaves a
            // partial object store at the path the next fetch reuses.
            let tombstone = cache.join(format!(".{name}.retiring"));
            tokio::fs::rename(&directory, &tombstone).await.map_err(|error| format!("retire {}: {error}", directory.display()))?;
            tokio::fs::remove_dir_all(&tombstone).await.map_err(|error| format!("remove {}: {error}", tombstone.display()))?;
            retired.push(directory);
        }
        Ok(retired)
    }

    async fn fetch_commit(
        &self,
        cache: &Path,
        repo: &str,
        commit: &str,
        credential: Option<GitCredentialFile>,
    ) -> Result<(), CommitFetchError> {
        if commit.len() != 40 || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(CommitFetchError::Refused(format!("{commit} is not a full commit SHA")));
        }
        let directory = revision_cache(cache, repo);
        let guard = object_cache_lock(&directory).lock_owned().await;
        let runner = Arc::clone(&self.runner);
        let repo = repo.to_string();
        let commit = commit.to_string();
        // As for branch fetches, the owned task finishes the transaction and
        // keeps exclusion and the credential until Git exits.
        let fetch = tokio::spawn(flotilla_provider_runtime::carry_task(async move {
            let _guard = guard;
            prepare_object_cache(&directory, &runner).await.map_err(CommitFetchError::Transient)?;
            let backend = GitCliBackend::new(&directory, &*runner);
            if backend.run(&["cat-file", "-e", &format!("{commit}^{{commit}}")]).await.is_ok() {
                // FETCH_HEAD's mtime is the cache's last use (see retirement).
                let fetch_head = directory.join("FETCH_HEAD");
                let touched = tokio::fs::OpenOptions::new().create(true).append(true).open(fetch_head).await;
                let touched = match touched {
                    Ok(file) => file.into_std().await.set_modified(SystemTime::now()),
                    Err(error) => Err(error),
                };
                touched.map_err(|error| CommitFetchError::Transient(format!("record use of cache for {repo}: {error}")))?;
                return Ok(());
            }
            let helper = match &credential {
                Some(credential) => format!("credential.helper={}", credential.helper().map_err(CommitFetchError::Refused)?),
                None => String::new(),
            };
            // An empty helper first clears every ambient helper; only the
            // explicit credential file may answer.
            let mut prefix = vec!["-c", "credential.helper=", "-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=60"];
            if credential.is_some() {
                prefix.extend(["-c", helper.as_str()]);
            }
            let fetch = |refspecs: Vec<String>, shallow: bool| {
                let mut args = prefix.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
                args.extend(["fetch", "--no-tags", "--no-auto-maintenance"].map(String::from));
                if shallow {
                    args.push("--depth=1".into());
                }
                args.extend(["--".into(), repo.clone()]);
                args.extend(refspecs);
                let backend = &backend;
                async move {
                    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
                    backend.run_with_timeout(&args, Duration::from_secs(300)).await
                }
            };
            let classify = |error: String| {
                if is_auth_failure(&error) {
                    CommitFetchError::Refused(format!("{repo} refused the fetch: {}", bounded_git_error(&error)))
                } else {
                    CommitFetchError::Transient(format!("fetch {commit} from {repo}: {}", bounded_git_error(&error)))
                }
            };
            match fetch(vec![commit.clone()], true).await {
                Ok(_) if backend.run(&["cat-file", "-e", &format!("{commit}^{{commit}}")]).await.is_ok() => return Ok(()),
                Ok(_) => return Err(CommitFetchError::Transient(format!("fetch of {commit} from {repo} did not deliver it"))),
                Err(error) if is_unadvertised_want_refusal(&error) => {}
                Err(error) => return Err(classify(error)),
            }
            warn!(repository = %repo, commit = %commit, "server refuses fetch by SHA; fetching every advertised branch and tag");
            fetch(vec!["+refs/heads/*:refs/flotilla/heads/*".into(), "+refs/tags/*:refs/flotilla/tags/*".into()], false).await.map_err(
                |error| match classify(error) {
                    CommitFetchError::Transient(error) => CommitFetchError::FallbackFailed(error),
                    refused => refused,
                },
            )?;
            if backend.run(&["cat-file", "-e", &format!("{commit}^{{commit}}")]).await.is_ok() {
                Ok(())
            } else {
                Err(CommitFetchError::Unavailable(format!(
                    "{repo} could not serve pinned revision {commit} (not reachable from any advertised branch or tag, and the server refuses fetch by SHA)"
                )))
            }
        }));
        fetch.await.map_err(|error| CommitFetchError::Transient(format!("commit fetch task: {error}")))?
    }

    async fn files_at_revision(&self, cache: &Path, repo: &str, revision: &str, path: &str) -> Result<BTreeMap<String, TreeEntry>, String> {
        let directory = revision_cache(cache, repo);
        let lock = object_cache_lock(&directory);
        let _guard = lock.lock().await;
        let backend = GitCliBackend::new(&directory, &*self.runner);
        let normalized_path: PathBuf = Path::new(path).components().filter(|part| matches!(part, Component::Normal(_))).collect();
        let prefix = normalized_path.to_str().ok_or("tree path is not UTF-8")?;
        // `--long` reports blob sizes; a pathspec keeps large unrelated trees out of the listing.
        let mut args = vec!["ls-tree", "-r", "-z", "--long", revision];
        if !prefix.is_empty() {
            args.extend(["--", prefix]);
        }
        let tree = backend.run(&args).await?;
        let mut files = BTreeMap::new();
        for entry in tree.split('\0').filter(|entry| !entry.is_empty()) {
            let (meta, name) = entry.split_once('\t').ok_or("invalid tree entry")?;
            let relative = if prefix.is_empty() {
                name
            } else {
                let Some(relative) = name.strip_prefix(prefix).and_then(|name| name.strip_prefix('/')) else {
                    continue;
                };
                relative
            };
            let contents = if meta.starts_with("100644 blob ") || meta.starts_with("100755 blob ") {
                let executable = meta.starts_with("100755 ");
                let size = meta.split_whitespace().nth(3).and_then(|size| size.parse().ok()).ok_or("invalid tree entry size")?;
                TreeEntry::File(Arc::new(
                    GitRevisionedFile::builder()
                        .runner(Arc::clone(&self.runner))
                        .directory(directory.clone())
                        .revision(revision.to_string())
                        .name(name.to_string())
                        .size(size)
                        .executable(executable)
                        .build(),
                ))
            } else if meta.starts_with("160000 ") {
                TreeEntry::Submodule
            } else {
                TreeEntry::Symlink
            };
            files.insert(relative.to_string(), contents);
        }
        Ok(files)
    }

    async fn read_repository(&self, path: &Path, read: RepositoryRead<'_>) -> Result<String, String> {
        let backend = GitCliBackend::new(path, &*self.runner);
        let query = match read {
            RepositoryRead::CheckoutRoot => VcsQuery::TopLevel,
            RepositoryRead::CurrentBranch => VcsQuery::AbbrevHead,
            RepositoryRead::SymbolicBranch => VcsQuery::SymbolicHead,
            RepositoryRead::HeadRevision => VcsQuery::Head,
            RepositoryRead::RefRevision(reference) => {
                return backend.resolve_ref(&format!("{reference}^{{commit}}")).await;
            }
            RepositoryRead::SharedMetadataDir => VcsQuery::GitCommonDir,
            RepositoryRead::RemoteNames => VcsQuery::ListRemotes,
            RepositoryRead::ConfiguredRemoteUrls(remote) => {
                return backend.query(VcsQuery::ConfigGetAll(&format!("remote.{remote}.url"))).await;
            }
            RepositoryRead::TrackedRemote(branch) => {
                return backend.query(VcsQuery::ConfigGet(&format!("branch.{branch}.remote"))).await;
            }
            RepositoryRead::EffectiveRemoteUrl(remote) => VcsQuery::RemoteUrl(remote),
            RepositoryRead::FileAtRevision(reference) => VcsQuery::Show(reference),
            RepositoryRead::AdvertisedRefs(remote) => VcsQuery::RemoteRefs(remote),
            RepositoryRead::IsAncestor { ancestor, descendant } => VcsQuery::IsAncestor { ancestor, descendant },
            RepositoryRead::UpstreamOf(reference) => VcsQuery::UpstreamOf(reference),
            RepositoryRead::CommitLog(range) => VcsQuery::LogOneline(range),
            RepositoryRead::WorkingTreeChanges => VcsQuery::StatusPorcelain,
        };
        backend.query(query).await
    }

    async fn operational_entry_paths(&self, path: &Path, revision: &str) -> Result<CommandOutput, String> {
        GitCliBackend::new(path, &*self.runner).grep_operational_entries(revision).await
    }
    async fn validate_target(&self, branch: &str, intent: CheckoutIntent) -> Result<(), String> {
        self.cli().validate_target(branch, intent).await
    }

    async fn enumerate_checkouts(&self) -> Result<Vec<EnumeratedCheckout>, String> {
        self.cli().enumerate_checkouts().await
    }

    async fn list_checkouts(&self) -> Result<Vec<(ExecutionEnvironmentPath, Checkout)>, String> {
        self.cli().list_checkouts().await
    }

    async fn create_checkout(&self, branch: &str, create_branch: bool) -> Result<(ExecutionEnvironmentPath, Checkout), String> {
        self.cli().create_checkout(branch, create_branch).await
    }

    async fn remove_checkout(&self, branch: &str) -> Result<(), String> {
        self.cli().remove_checkout(branch).await
    }

    async fn checkout_registration(&self, target: &str, operation: CheckoutRegistration<'_>) -> Result<(), String> {
        if matches!(self.strategy, GitCheckoutStrategy::ReferenceClone(_)) {
            return Ok(());
        }
        self.controller_cli().worktree_registration(target, operation).await
    }

    async fn worktree_metadata(&self, target: &Path) -> Result<WorktreeMetadata, String> {
        let backend = GitCliBackend::checkout_root(target, &*self.runner);
        let common_dir = PathBuf::from(backend.common_dir().await?.trim());
        let admin_dir = PathBuf::from(backend.run(&["rev-parse", "--path-format=absolute", "--git-dir"]).await?.trim());
        if !common_dir.is_absolute() || !admin_dir.is_absolute() || admin_dir == common_dir {
            return Err(format!("checkout {} is not a linked Git worktree with absolute metadata paths", target.display()));
        }
        Ok(WorktreeMetadata { common_dir, admin_dir })
    }

    async fn materialise_checkout(
        &self,
        branch: &str,
        base_ref: Option<&str>,
        target: &str,
        registration_reason: &str,
    ) -> Result<CheckoutMaterialisation, CheckoutMaterialisationError> {
        match &self.strategy {
            GitCheckoutStrategy::Worktree(_) => {
                let result = self.controller_cli().create_worktree(branch, base_ref, target, registration_reason).await?;
                self.checkout_registration(target, CheckoutRegistration::Protect { reason: registration_reason })
                    .await
                    .map_err(CheckoutMaterialisationError::Protection)?;
                Ok(result)
            }
            GitCheckoutStrategy::ReferenceClone(strategy) => {
                strategy.materialise_checkout(branch, base_ref, target).await.map_err(Into::into)
            }
        }
    }

    async fn continue_checkout(
        &self,
        branch: &str,
        target: &str,
        reason: &str,
    ) -> Result<CheckoutMaterialisation, CheckoutMaterialisationError> {
        if let GitCheckoutStrategy::ReferenceClone(strategy) = &self.strategy {
            return self.continue_fresh_clone(strategy.remote_url().await?.trim(), branch, target).await.map_err(Into::into);
        }
        let cli = self.controller_cli();
        if self.runner.path_exists(Path::new(target)).await? {
            let mut recovered = cli.create_worktree(branch, None, target, reason).await?;
            GitCliBackend::checkout_root(Path::new(target), &*self.runner)
                .run(&["branch", "--set-upstream-to", &format!("origin/{branch}"), branch])
                .await
                .map_err(CheckoutMaterialisationError::Protection)?;
            cli.delete_ref(&bootstrap_branch_ref(branch)).await.map_err(CheckoutMaterialisationError::Protection)?;
            self.checkout_registration(target, CheckoutRegistration::Protect { reason })
                .await
                .map_err(CheckoutMaterialisationError::Protection)?;
            recovered.provenance = CheckoutBranchProvenance::PreExisting;
            return Ok(recovered);
        }
        // Fetch failure is fatal: continuation must never fall back to a stale tip.
        let remote_ref = format!("refs/remotes/origin/{branch}");
        cli.fetch("origin", &format!("+refs/heads/{branch}:{remote_ref}")).await?;
        let local_ref = format!("refs/heads/{branch}");
        if cli.ref_exists(&local_ref).await {
            let ancestry = cli.output(&["merge-base", "--is-ancestor", &local_ref, &remote_ref]).await?;
            if !ancestry.success() {
                return Err(
                    format!("local branch {branch} has commits outside the remote tip; preserve or push them before continuing").into()
                );
            }
        }
        // -B moves a stale, unoccupied local branch forward. Git still refuses
        // any physical worktree holding it; never override that safety check.
        cli.run(&["worktree", "add", "--lock", "--reason", reason, "-B", branch, target, &remote_ref]).await?;
        let target_cli = GitCliBackend::checkout_root(Path::new(target), &*self.runner);
        target_cli
            .run(&["branch", "--set-upstream-to", &format!("origin/{branch}"), branch])
            .await
            .map_err(CheckoutMaterialisationError::Protection)?;
        cli.delete_ref(&bootstrap_branch_ref(branch)).await.map_err(CheckoutMaterialisationError::Protection)?;
        self.checkout_registration(target, CheckoutRegistration::Protect { reason })
            .await
            .map_err(CheckoutMaterialisationError::Protection)?;
        Ok(CheckoutMaterialisation {
            commit: Some(target_cli.head_commit_text().await?.trim().to_string()),
            provenance: CheckoutBranchProvenance::PreExisting,
        })
    }

    async fn continue_fresh_clone(&self, url: &str, branch: &str, target: &str) -> Result<CheckoutMaterialisation, String> {
        if self.runner.path_exists(Path::new(target)).await? {
            // Reuse validates origin and branch, preserving the crew's unpushed work.
            return self.materialise_fresh_clone(url, branch, None, target).await;
        }
        let staging = format!("{target}.flotilla-clone-partial");
        remove_checkout_tree(&*self.runner, &staging).await?;
        let prepare = async {
            GitCliBackend::new(Path::new("/"), &*self.runner).clone_repo(url, &staging, Some(branch)).await?;
            let cli = GitCliBackend::checkout_root(Path::new(&staging), &*self.runner);
            // --branch can also select a tag; a continued branch must be remote-tracked.
            let remote_ref = format!("refs/remotes/origin/{branch}");
            if !cli.ref_exists(&remote_ref).await {
                return Err(format!("remote branch {branch} does not exist"));
            }
            cli.run(&["branch", "--set-upstream-to", &format!("origin/{branch}"), branch]).await?;
            cli.head_commit_text().await.map(|commit| commit.trim().to_string())
        }
        .await;
        let commit = match prepare {
            Ok(commit) => commit,
            Err(error) => return Err(cleanup_clone_path(&*self.runner, &staging, error).await),
        };
        if let Err(error) =
            self.runner.run("mv", &[&staging, target], Path::new("/"), &command_channel_label("mv", &[&staging, target])).await
        {
            return Err(cleanup_clone_path(&*self.runner, &staging, error).await);
        }
        Ok(CheckoutMaterialisation { commit: Some(commit), provenance: CheckoutBranchProvenance::PreExisting })
    }

    async fn orphaned_worktree(&self, target: &str) -> Result<bool, String> {
        let entry = Path::new(target).join(".git");
        let entry = entry.to_str().ok_or_else(|| "git entry is not UTF-8".to_string())?;
        let output = self.runner.run_output("cat", &["--", entry], Path::new("/"), &command_channel_label("cat", &["--", entry])).await?;
        if !output.success() {
            // A directory, unreadable pointer or transient failure is not proof
            // of an orphan. Preserve the caller's existing refusal/retry policy.
            return Ok(false);
        }
        let Some(pointer) = output.stdout.trim().strip_prefix("gitdir: ") else { return Ok(false) };
        if pointer.is_empty() {
            return Ok(false);
        }
        // Relative gitdir pointers are relative to the .git file, in the
        // runner's filesystem world, never the daemon's working directory.
        let admin = Path::new(target).join(pointer);
        Ok(!self.runner.path_exists(&admin).await?)
    }

    async fn remove_materialised_checkout(
        &self,
        branch: &str,
        target: &str,
        context: &RemovalContext<'_>,
    ) -> Result<CheckoutRemoval, String> {
        if matches!(self.strategy, GitCheckoutStrategy::ReferenceClone(_)) {
            return self.remove_clone(target, context).await;
        }
        let path = Path::new(target);
        // A tree set aside by an earlier attempt was judged before it was moved.
        let aside = aside_path(target);
        let mut saved = None;
        let present = self.runner.path_exists(path).await?;
        if present {
            match abandoned::unsaved(&*self.runner, path, &[], context.merged_head, &[]).await {
                Ok(unsaved) if !unsaved.any() => unsaved.log_skipped_only(target),
                // Refs under refs/flotilla are shared by every worktree of the clone, so the ref
                // made here is the clone's. Saving that fails leaves the checkout in place.
                Ok(unsaved) => {
                    let reference = abandoned::abandoned_ref(context);
                    abandoned::save(&*self.runner, path, &unsaved, &reference).await?;
                    warn!(checkout = %target, %reference, "checkout work that existed nowhere else saved before its removal");
                    saved = Some(reference);
                }
                // A pruned registration leaves Git unable to read the work, so what it holds
                // cannot be told apart: it is neither saved nor removed.
                Err(error) => match self.orphaned_worktree(target).await {
                    Ok(true) => {
                        return Err(format!(
                            "checkout {target} cannot be inspected: its Git admin directory is missing; recover its files and remove it"
                        ))
                    }
                    // Not a Git checkout: nothing in it is Git's to keep.
                    Ok(false) if error.contains("not a git repository") => {}
                    Ok(false) => return Err(error),
                    Err(probe) => return Err(format!("{error}; orphaned worktree probe failed: {probe}")),
                },
            }
        } else if self.checkout.as_path() == path || !self.runner.path_exists(self.checkout.as_path()).await? {
            remove_checkout_tree(&*self.runner, &aside).await?;
            return Ok(CheckoutRemoval::Removed);
        }
        // Discovered at the worktree itself, as one whose clone's record is gone is: its clone is
        // the one Git names.
        let found;
        let clone = if self.checkout.as_path() == path {
            let common = GitCliBackend::checkout_root(path, &*self.runner).common_dir().await?;
            found = Path::new(common.trim()).parent().ok_or_else(|| format!("{target}'s clone has no root"))?.to_path_buf();
            found.as_path()
        } else {
            self.checkout.as_path()
        };
        let clone_path = clone.to_str().ok_or_else(|| "clone path is not valid UTF-8".to_string())?;
        let admin = GitCliBackend::explicit_checkout(clone, &*self.runner).with_strategy(&self.strategy);
        admin.set_aside_worktree(target, &aside).await?;
        // Its registration and branch go before the tree set aside does, so a deletion that fails
        // leaves only that tree, which a retry deletes whether or not it can find the clone.
        admin.worktree_prune().await?;
        // A branch the convoy made, holding nothing beyond the base it was made from, goes with
        // it; any other stays in the clone.
        if admin.branch_ownership(branch, CheckoutSharing::Shared).await? == CheckoutOwnership::OwnedAtBase {
            admin.delete_owned_branch(branch).await?;
        }
        remove_checkout_tree(&*self.runner, &aside).await?;
        remove_empty_worktree_parents(&*self.runner, clone_path, target).await?;
        Ok(match saved {
            Some(reference) => CheckoutRemoval::SavedAndRemoved { reference },
            None => CheckoutRemoval::Removed,
        })
    }

    async fn is_clean(&self) -> VcsCheck {
        match self.cli().working_tree_status(false).await {
            Ok(output) if output.success() => {
                let mut details = output.stdout.lines().filter(|line| !is_brief_status(line)).map(str::to_string).collect::<Vec<_>>();
                match self.cli().embedded_repositories().await {
                    Ok(repositories) => details.extend(repositories.into_iter().map(|repository| repository.to_string())),
                    Err(error) => {
                        details.push(error);
                        return VcsCheck::Unknown(details);
                    }
                }
                if details.is_empty() {
                    VcsCheck::True(Vec::new())
                } else {
                    VcsCheck::False(details)
                }
            }
            Ok(output) => VcsCheck::Unknown(vec![non_empty_output_or("git status failed", &output.stderr)]),
            Err(error) => VcsCheck::Unknown(vec![format!("git status could not run: {error}")]),
        }
    }

    async fn unpushed_commits(&self, merged_head: Option<&str>) -> VcsCheck {
        if let Some(head_sha) = merged_head {
            let ancestor = self.cli().head_is_ancestor_of(head_sha).await;
            if ancestor.is_ok_and(|output| output.success()) {
                return VcsCheck::True(vec![format!("HEAD is preserved by merged change request head {head_sha}")]);
            }
        }

        // Pushed means pushed to the branch's own name on origin, whatever upstream the branch
        // tracks: a branch made from origin/main tracking it is not pushed by being behind it.
        let branch = match self.cli().current_branch().await {
            Ok(branch) if !branch.trim().is_empty() => branch.trim().to_string(),
            _ => return self.unpushed_without_upstream().await,
        };
        let remote = format!("origin/{branch}");
        if !self.cli().ref_exists(&format!("refs/remotes/{remote}")).await {
            return VcsCheck::False(vec![format!("{remote} does not exist: the branch is not pushed")]);
        }
        self.parse_unpushed_count(self.cli().unpushed_count(Some(&remote)).await)
    }

    async fn head_in_history_of(&self, revision: &str) -> Result<bool, String> {
        let result = self.cli().head_is_ancestor_of(revision).await?;
        if result.success() {
            Ok(true)
        } else if result.stderr.trim().is_empty() {
            // `git merge-base --is-ancestor` exits 1 without diagnostics when
            // the commits exist but HEAD is not an ancestor.
            Ok(false)
        } else {
            Err(result.stderr.trim().to_string())
        }
    }

    async fn merge_tree(&self, check: MergeTreeCheck<'_>) -> Result<MergeTreeOutcome, String> {
        self.controller_cli().merge_tree(check).await
    }

    async fn current_branch(&self) -> Result<String, String> {
        self.cli().current_branch().await
    }

    async fn clone_repository(&self, url: &str, target: &Path) -> Result<(), String> {
        GitCloneProvisioner::new(Arc::clone(&self.runner)).clone_repo(url, &ExecutionEnvironmentPath::new(target)).await
    }

    async fn inspect_clone(&self, target: &Path) -> Result<Option<String>, String> {
        Ok(GitCloneProvisioner::new(Arc::clone(&self.runner)).inspect_clone(&ExecutionEnvironmentPath::new(target)).await?.default_branch)
    }

    async fn clone_origin(&self, target: &Path) -> Result<String, String> {
        GitCliBackend::checkout_root(target, &*self.runner).remote_url("origin").await
    }

    async fn local_clone_is_clean(&self, target: &str) -> VcsCheck {
        let inspect = async {
            let local = GitCliBackend::checkout_root(Path::new(target), &*self.runner);
            let root = local.run(&["rev-parse", "--show-toplevel"]).await?;
            let physical_root = self.runner.run("pwd", &["-P"], Path::new(root.trim()), &command_channel_label("pwd", &["-P"])).await?;
            let root = Path::new(physical_root.trim());
            let listing = local.run(&["worktree", "list", "--porcelain", "-z"]).await?;
            let mut paths = Vec::new();
            for path in listing.split('\0').filter_map(|field| field.strip_prefix("worktree ")) {
                let physical = self.runner.run("pwd", &["-P"], Path::new(path), &command_channel_label("pwd", &["-P"])).await?;
                paths.push(physical.trim().to_string());
            }
            let mut changes = Vec::new();
            for path in &paths {
                if !Path::new(path).starts_with(root) {
                    return Err(format!("preserving local clone {target}: worktree {path} is outside the vessel directory"));
                }
                let mut args = vec![
                    "status".to_string(),
                    "--porcelain".into(),
                    "-z".into(),
                    "--untracked-files=all".into(),
                    "--".into(),
                    ".".into(),
                    ":(exclude).flotilla/briefs".into(),
                ];
                for child in &paths {
                    if path != child {
                        if let Ok(relative) = Path::new(child).strip_prefix(path) {
                            // Registered nested worktrees are inspected separately; unrelated
                            // untracked files beside them remain visible in the parent status.
                            let relative = relative
                                .components()
                                .map(|component| component.as_os_str().to_string_lossy())
                                .collect::<Vec<_>>()
                                .join("/");
                            args.push(format!(":(exclude,literal){relative}"));
                        }
                    }
                }
                let refs = args.iter().map(String::as_str).collect::<Vec<_>>();
                let status = GitCliBackend::checkout_root(Path::new(path), &*self.runner).run(&refs).await?;
                if !status.is_empty() {
                    changes.push(format!("dirty local clone worktree {path}"));
                }
            }
            Ok::<_, String>(changes)
        }
        .await;
        match inspect {
            Ok(changes) if changes.is_empty() => VcsCheck::True(Vec::new()),
            Ok(changes) => VcsCheck::False(changes),
            Err(error) => VcsCheck::Unknown(vec![error]),
        }
    }

    async fn remove_clone(&self, target: &str, context: &RemovalContext<'_>) -> Result<CheckoutRemoval, String> {
        let path = Path::new(target);
        // A tree set aside by an earlier attempt was judged before it was moved.
        let aside = aside_path(target);
        if !self.runner.path_exists(path).await? {
            remove_checkout_tree(&*self.runner, &aside).await?;
            return Ok(CheckoutRemoval::Removed);
        }
        // A clone that never landed in a provider-made workspace root leaves it empty.
        let list = ["-A", "--", target];
        let empty = self
            .runner
            .run("ls", &list, Path::new("/"), &command_channel_label("ls", &list))
            .await
            .is_ok_and(|entries| entries.trim().is_empty());
        let mut saved = None;
        if !empty {
            let CloneHoldings { tips, nested } = self.clone_holdings(path).await?;
            let mut unsaved = abandoned::unsaved(&*self.runner, path, &tips, context.merged_head, &nested).await?;
            for at in &nested {
                let within = within(&nested, at);
                let worktree = path.join(at);
                let theirs = abandoned::unsaved(&*self.runner, &worktree, &[], context.merged_head, &within).await?;
                if theirs.any() {
                    let commit = abandoned::snapshot(&*self.runner, &worktree, &theirs).await?;
                    unsaved.absorb(at, theirs, commit);
                }
            }
            if unsaved.any() {
                // The clone goes with the checkout: its saved work must be held by one that stays,
                // the keeper the daemon names (an environment's reference mount is read-only).
                let reference = abandoned::abandoned_ref(context);
                match context.keeper {
                    Some(keeper) => {
                        let commit = abandoned::save(&*self.runner, path, &unsaved, &reference).await?;
                        abandoned::carry_saved(&*self.runner, path, &keeper, &reference, &commit).await?;
                    }
                    None => {
                        return Err(format!(
                            "clone {target} holds work that exists nowhere else, and no clone outlives it to hold that work (its host names no managed clone of the repository); it stays"
                        ))
                    }
                }
                warn!(checkout = %target, %reference, "checkout work that existed nowhere else saved before its removal");
                saved = Some(reference);
            } else {
                unsaved.log_skipped_only(target);
            }
        }
        set_aside(&*self.runner, target, &aside).await?;
        remove_checkout_tree(&*self.runner, &aside).await?;
        Ok(match saved {
            Some(reference) => CheckoutRemoval::SavedAndRemoved { reference },
            None => CheckoutRemoval::Removed,
        })
    }

    async fn clone_holds_unsaved(&self, target: &str, merged_head: Option<&str>) -> Result<bool, String> {
        let path = Path::new(target);
        let CloneHoldings { tips, nested } = self.clone_holdings(path).await?;
        if abandoned::unsaved(&*self.runner, path, &tips, merged_head, &nested).await?.any() {
            return Ok(true);
        }
        for at in &nested {
            if abandoned::unsaved(&*self.runner, &path.join(at), &[], merged_head, &within(&nested, at)).await?.any() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn materialise_local_clone(&self, request: LocalCloneRequest<'_>) -> Result<(CheckoutMaterialisation, Option<String>), String> {
        let LocalCloneRequest { source, url, branch, base_ref, target, intent } = request;
        if Path::new(source) == Path::new(target) {
            return Err("local clone source and target must differ".into());
        }
        let target_lock = object_cache_lock(Path::new(target));
        let _target_guard = target_lock.lock().await;
        if self.runner.path_exists(Path::new(target)).await? {
            // Existing-target validation inspects only this clone's origin, branch
            // and HEAD. It never fetches, resets the base, or probes the old source.
            let mut result = self.materialise_fresh_clone(url, branch, base_ref, target).await?;
            let local = GitCliBackend::checkout_root(Path::new(target), &*self.runner);
            let marker = local.run(&["config", "--get", "flotilla.createdForConvoy"]).await.ok();
            if marker.as_deref().map(str::trim) == Some(branch) {
                result.provenance = CheckoutBranchProvenance::CreatedForConvoy;
            }
            let mode = local.run(&["config", "--get", "flotilla.localCloneObjects"]).await.ok();
            let degraded = match mode.as_deref().map(str::trim) {
                Some("hardlinked") => None,
                Some("copied") => {
                    Some("local clone objects copied: managed Clone and vessel workspace are on different filesystems".into())
                }
                None => Some("local clone object-sharing mode is unknown for this pre-existing target".into()),
                Some(mode) => return Err(format!("invalid local clone object-sharing mode {mode} at {target}")),
            };
            return Ok((result, degraded));
        }
        let parent = Path::new(target).parent().ok_or("local clone target has no parent")?;
        let parent_text = parent.to_str().ok_or("local clone parent is not UTF-8")?;
        self.runner.run("mkdir", &["-p", parent_text], Path::new("/"), &command_channel_label("mkdir", &["-p", parent_text])).await?;
        let hardlinks = self.runner.same_filesystem(Path::new(source), parent).await?;
        let degraded =
            (!hardlinks).then(|| "local clone objects copied: managed Clone and vessel workspace are on different filesystems".to_string());
        let source_lock = object_cache_lock(Path::new(source));
        let _source_guard = source_lock.lock().await;
        let source_backend = GitCliBackend::checkout_root(Path::new(source), &*self.runner);
        source_backend.run(&["fetch", "--prune", "origin", "+refs/heads/*:refs/remotes/origin/*"]).await?;
        let remote_branch_exists = branch != "HEAD" && source_backend.ref_exists(&format!("refs/remotes/origin/{branch}")).await;
        if intent == LocalCloneIntent::ContinueBranch && !remote_branch_exists {
            return Err(format!("continuation branch {branch} does not exist on origin"));
        }
        if intent == LocalCloneIntent::NewBranch && remote_branch_exists {
            // The forced fetch above supplies both this existence check and the
            // verified ref. Keep the source lock through the staging ref import.
            source_backend.verify_remote_adoption(branch, base_ref).await?;
        }
        let staging = format!("{target}.flotilla-clone-partial");
        remove_checkout_tree(&*self.runner, &staging).await?;
        let prepare = async {
            let mut args = vec!["clone", "--local", "--no-checkout"];
            if !hardlinks {
                args.push("--no-hardlinks");
            }
            args.extend(["--", source, &staging]);
            source_backend.run(&args).await?;
            let local = GitCliBackend::checkout_root(Path::new(&staging), &*self.runner);
            local.run(&["remote", "set-url", "origin", url]).await?;
            // clone --local advertises source local heads as origin refs. They
            // are not publication evidence on the repository's real origin.
            let copied_refs = local.run(&["for-each-ref", "--format=%(refname)", "refs/remotes/origin"]).await?;
            for reference in copied_refs.lines() {
                local.run(&["update-ref", "--no-deref", "-d", reference]).await?;
            }
            // Import only freshly fetched origin refs, without a second network fetch.
            local.run(&["fetch", "--no-tags", "--", source, "+refs/remotes/origin/*:refs/remotes/origin/*"]).await?;
            let continuation_base = format!("origin/{branch}");
            let inherited = remote_branch_exists;
            let base = if inherited { continuation_base.as_str() } else { base_ref.unwrap_or("origin/HEAD") };
            let base = base.strip_prefix("refs/heads/").unwrap_or(base);
            let remote_base = format!("refs/remotes/origin/{base}");
            let base = if local.ref_exists(&remote_base).await { remote_base.as_str() } else { base };
            local.run(&["checkout", "--detach", base]).await?;
            // The source's checked-out local branch may contain unpublished desk
            // work. It remains in the managed Clone; it is not vessel-owned work.
            let copied_heads = local.run(&["for-each-ref", "--format=%(refname)", "refs/heads"]).await?;
            for reference in copied_heads.lines() {
                local.run(&["update-ref", "-d", reference]).await?;
            }
            if branch != "HEAD" {
                local.run(&["checkout", "--no-track", "-B", branch, base]).await?;
                local.run(&["config", &format!("branch.{branch}.remote"), "origin"]).await?;
                local.run(&["config", &format!("branch.{branch}.merge"), &format!("refs/heads/{branch}")]).await?;
            }
            local.run(&["config", "push.default", "current"]).await?;
            local.run(&["config", "flotilla.localCloneObjects", if hardlinks { "hardlinked" } else { "copied" }]).await?;
            if !remote_branch_exists && branch != "HEAD" {
                local.run(&["config", "flotilla.createdForConvoy", branch]).await?;
            }
            let version = local.run(&["version"]).await?;
            let supports_relative = version
                .split_whitespace()
                .nth(2)
                .and_then(|version| {
                    let mut parts = version.split('.');
                    Some((parts.next()?.parse::<u32>().ok()?, parts.next()?.parse::<u32>().ok()?))
                })
                .is_some_and(|version| version >= (2, 48));
            if supports_relative {
                local.run(&["config", "worktree.useRelativePaths", "true"]).await?;
            }
            local.head_commit_text().await
        }
        .await;
        let commit = match prepare {
            Ok(commit) => commit.trim().to_string(),
            Err(error) => return Err(cleanup_clone_path(&*self.runner, &staging, error).await),
        };
        if let Err(error) =
            self.runner.run("mv", &[&staging, target], Path::new("/"), &command_channel_label("mv", &[&staging, target])).await
        {
            return Err(cleanup_clone_path(&*self.runner, &staging, error).await);
        }
        Ok((
            CheckoutMaterialisation {
                commit: Some(commit),
                provenance: if remote_branch_exists || branch == "HEAD" {
                    CheckoutBranchProvenance::PreExisting
                } else {
                    CheckoutBranchProvenance::CreatedForConvoy
                },
            },
            degraded,
        ))
    }

    async fn materialise_fresh_clone(
        &self,
        url: &str,
        branch: &str,
        base_ref: Option<&str>,
        target: &str,
    ) -> Result<CheckoutMaterialisation, String> {
        // A cloud vessel's provider makes its workspace root, the single
        // repository's clone target, before the clone: an empty directory is
        // no clone, so it is replaced.
        let rmdir = ["--", target];
        if self.runner.path_exists(Path::new(target)).await?
            && !self.runner.run_output("rmdir", &rmdir, Path::new("/"), &command_channel_label("rmdir", &rmdir)).await?.success()
        {
            let origin = self
                .clone_origin(Path::new(target))
                .await
                .map_err(|error| format!("checkout target {target} already exists but is not a reusable clone: {error}"))?;
            let same_origin = origin.trim() == url
                || canonicalize_repo_url(origin.trim())
                    .ok()
                    .zip(canonicalize_repo_url(url).ok())
                    .is_some_and(|(origin, expected)| origin == expected);
            if !same_origin {
                return Err(format!("checkout target {target} already exists with origin {}, expected {url}", origin.trim()));
            }
            let target_backend = GitCliBackend::checkout_root(Path::new(target), &*self.runner);
            if branch != "HEAD" {
                let current = target_backend
                    .current_branch()
                    .await
                    .map_err(|error| format!("checkout target {target} already exists but its branch cannot be resolved: {error}"))?;
                if current.trim() != branch {
                    return Err(format!("checkout target {target} already exists on branch {}, expected {branch}", current.trim()));
                }
            }
            return Ok(CheckoutMaterialisation {
                commit: Some(target_backend.head_commit_text().await?.trim().to_string()),
                provenance: CheckoutBranchProvenance::PreExisting,
            });
        }
        let staging = format!("{target}.flotilla-clone-partial");
        remove_checkout_tree(&*self.runner, &staging).await?;
        let clone_ref = base_ref.unwrap_or(branch);
        let prepare = async {
            GitCliBackend::new(Path::new("/"), &*self.runner).clone_repo(url, &staging, (clone_ref != "HEAD").then_some(clone_ref)).await?;
            let staging_backend = GitCliBackend::checkout_root(Path::new(&staging), &*self.runner);
            // This check relies on cloning all remote heads. If cloning becomes
            // single-branch/shallow, fetch the requested branch explicitly first.
            if branch != "HEAD" && staging_backend.ref_exists(&format!("refs/remotes/origin/{branch}")).await {
                staging_backend.verify_remote_adoption(branch, base_ref).await?;
            }
            if clone_ref != branch {
                let remote_ref = format!("refs/remotes/origin/{branch}");
                let track = format!("origin/{branch}");
                staging_backend.switch_create(branch, staging_backend.ref_exists(&remote_ref).await.then_some(track.as_str())).await?;
            }
            staging_backend.head_commit_text().await.map(|commit| commit.trim().to_string())
        }
        .await;
        let commit = match prepare {
            Ok(commit) => commit,
            Err(error) => return Err(cleanup_clone_path(&*self.runner, &staging, error).await),
        };
        if let Err(error) =
            self.runner.run("mv", &[&staging, target], Path::new("/"), &command_channel_label("mv", &[&staging, target])).await
        {
            return Err(cleanup_clone_path(&*self.runner, &staging, format!("publish fresh clone: {error}")).await);
        }
        Ok(CheckoutMaterialisation { commit: Some(commit), provenance: CheckoutBranchProvenance::PreExisting })
    }

    async fn remote_ref_digest(&self, remote: &str, reference: &str) -> Result<Option<String>, String> {
        let output = self.cli().remote_ref(remote, reference).await?;
        if !output.success() {
            return Err(non_empty_output_or("remote ref inspection failed", &output.stderr));
        }
        Ok(output.stdout.lines().find_map(|line| {
            let mut fields = line.split_whitespace();
            let digest = fields.next()?;
            (fields.next()? == reference).then(|| digest.to_string())
        }))
    }

    async fn commits_beyond_base(&self, base_ref: Option<&str>) -> Result<(String, usize), String> {
        let local_base_ref = base_ref.filter(|reference| !reference.starts_with("origin/") && !reference.starts_with("refs/"));
        let mut base_ref = match base_ref {
            // Checkout specs name the default branch, while a host clone's
            // local branch may remain at its original provisioning commit.
            Some(base_ref) if base_ref.starts_with("origin/") || base_ref.starts_with("refs/") => base_ref.to_string(),
            Some(base_ref) => format!("origin/{base_ref}"),
            None => {
                let output = self.cli().default_remote_branch("origin").await?;
                if !output.success() || output.stdout.trim().is_empty() {
                    return Err(non_empty_output_or("the base ref could not be determined", &output.stderr));
                }
                output.stdout.trim().to_string()
            }
        };
        let mut output = self.cli().commit_count(&format!("{base_ref}..HEAD")).await?;
        let fallback = match (output.success(), local_base_ref) {
            (false, Some(local_base_ref)) => self.cli().remote_url("origin").await.is_err().then_some(local_base_ref),
            _ => None,
        };
        if let Some(local_base_ref) = fallback {
            // A local-only checkout has no remote-tracking branch. Preserve
            // its local base comparison without masking a broken origin ref.
            base_ref = local_base_ref.to_string();
            output = self.cli().commit_count(&format!("{base_ref}..HEAD")).await?;
        }
        if !output.success() {
            return Err(non_empty_output_or(&format!("could not compare branch with base ref {base_ref}"), &output.stderr));
        }
        let count = output
            .stdout
            .trim()
            .parse::<usize>()
            .map_err(|_| format!("could not parse commit count beyond {base_ref}: {}", output.stdout.trim()))?;
        Ok((base_ref, count))
    }

    async fn exclude_file_path(&self) -> Result<Option<PathBuf>, String> {
        let output = self.cli().git_path("info/exclude").await?;
        Ok((output.success() && !output.stdout.trim().is_empty()).then(|| PathBuf::from(output.stdout.trim())))
    }

    async fn inside_work_tree(&self) -> Result<bool, String> {
        let output = self.cli().output(&["rev-parse", "--is-inside-work-tree"]).await?;
        if output.success() {
            // `false` means inside a bare repository or a `.git` directory: not a
            // plain directory, so it is refused rather than treated as one.
            return match output.stdout.trim() {
                "true" => Ok(true),
                other => Err(format!("work tree inspection returned `{other}`")),
            };
        }
        if output.stderr.contains("not a git repository") {
            return Ok(false);
        }
        Err(format!("work tree inspection failed: {}", output.stderr.trim()))
    }

    async fn path_is_ignored(&self, path: &Path) -> Result<bool, String> {
        let path = path.to_str().ok_or("ignore path is not UTF-8")?;
        let output = self.cli().output(&["check-ignore", "--quiet", "--", path]).await?;
        if !output.success() && !output.stderr.trim().is_empty() {
            return Err(format!("checkout ignore inspection failed: {}", output.stderr.trim()));
        }
        Ok(output.success())
    }
}

pub(crate) async fn cleanup_clone_path(runner: &dyn CommandRunner, path: &str, error: String) -> String {
    match remove_checkout_tree(runner, path).await {
        Ok(()) => error,
        Err(cleanup_error) => format!("{error}; additionally failed to remove partial checkout: {cleanup_error}"),
    }
}

#[derive(Clone, Copy)]
enum GitAddressing {
    Discover,
    ExplicitCheckout,
    CheckoutRoot,
}

enum RegistrationState {
    Missing,
    Unlocked,
    Locked(String),
}

/// Universal Git CLI implementation. The runner determines the command transport.
pub struct GitCliBackend<'a> {
    checkout: &'a Path,
    runner: &'a dyn CommandRunner,
    strategy: Option<&'a GitCheckoutStrategy>,
    addressing: GitAddressing,
}

impl<'a> GitCliBackend<'a> {
    pub fn new(checkout: &'a Path, runner: &'a dyn CommandRunner) -> Self {
        Self { checkout, runner, strategy: None, addressing: GitAddressing::Discover }
    }

    /// Preserve `git -C <checkout>` addressing and normal repository discovery.
    pub fn explicit_checkout(checkout: &'a Path, runner: &'a dyn CommandRunner) -> Self {
        Self { checkout, runner, strategy: None, addressing: GitAddressing::ExplicitCheckout }
    }

    /// Address this exact non-bare checkout root, never an enclosing repository.
    /// Git accepts both a `.git` directory and a linked-worktree `.git` file.
    pub fn checkout_root(checkout: &'a Path, runner: &'a dyn CommandRunner) -> Self {
        Self { checkout, runner, strategy: None, addressing: GitAddressing::CheckoutRoot }
    }

    fn with_strategy(mut self, strategy: &'a GitCheckoutStrategy) -> Self {
        self.strategy = Some(strategy);
        self
    }

    async fn registration_state(&self, target: &str) -> Result<RegistrationState, String> {
        // NUL-delimited porcelain preserves paths and reasons, independent of locale.
        let listing = self.run(&["worktree", "list", "--porcelain", "-z"]).await?;
        let mut identity = format!("worktree {target}");
        if !listing.split("\0\0").any(|record| record.split('\0').next() == Some(identity.as_str())) {
            // Git stores physical paths. Resolve an existing ancestor through the
            // owning runner, also when the worktree itself has disappeared.
            let target_path = Path::new(target);
            let mut ancestor = target_path.parent().unwrap_or(Path::new("/"));
            let mut suffix = target_path.file_name().into_iter().collect::<Vec<_>>();
            while !self.runner.path_exists(ancestor).await? {
                let Some(name) = ancestor.file_name() else { break };
                suffix.push(name);
                let Some(parent) = ancestor.parent() else { break };
                ancestor = parent;
            }
            let physical = self.runner.run("pwd", &["-P"], ancestor, &command_channel_label("pwd", &["-P"])).await?;
            let mut resolved = PathBuf::from(physical.trim_end_matches('\n'));
            for name in suffix.into_iter().rev() {
                resolved.push(name);
            }
            identity = format!("worktree {}", resolved.display());
        }
        for record in listing.split("\0\0") {
            let mut fields = record.split('\0');
            if fields.next() != Some(identity.as_str()) {
                continue;
            }
            for field in fields {
                if field == "locked" {
                    return Ok(RegistrationState::Locked(String::new()));
                }
                if let Some(reason) = field.strip_prefix("locked ") {
                    return Ok(RegistrationState::Locked(reason.into()));
                }
            }
            return Ok(RegistrationState::Unlocked);
        }
        Ok(RegistrationState::Missing)
    }

    /// Adoption verifies mutable branch bases against origin and refuses an
    /// unavailable origin. Explicit commit IDs and non-branch refs resolve locally.
    async fn adoption_base(&self, branch: &str, base: &str, has_origin: bool) -> Result<String, String> {
        let short =
            base.strip_prefix("refs/remotes/origin/").or_else(|| base.strip_prefix("origin/")).or_else(|| base.strip_prefix("refs/heads/"));
        // Heuristic: full-length hexadecimal bases resolve locally without fetching.
        let immutable_commit = matches!(base.len(), 40 | 64) && base.bytes().all(|byte| byte.is_ascii_hexdigit());
        let short = short.or_else(|| (!base.starts_with("refs/") && !immutable_commit).then_some(base));
        let reference = if let Some(short) = short {
            let remote = format!("refs/remotes/origin/{short}");
            if has_origin {
                self.fetch("origin", &format!("+refs/heads/{short}:{remote}"))
                    .await
                    .map_err(|error| format!("verify checkout branch {branch} base {base}: {error}"))?;
            }
            if self.ref_exists(&remote).await {
                remote
            } else {
                base.to_string()
            }
        } else {
            base.to_string()
        };
        self.resolve_ref(&reference).await.map(|commit| commit.trim().to_string())
    }

    /// A pre-existing remote ref is reusable only when all its commits are
    /// reachable from the freshly verified checkout base. Never claim ownership.
    pub(crate) async fn verify_remote_adoption(&self, branch: &str, base_ref: Option<&str>) -> Result<(), String> {
        let remote_ref = format!("refs/remotes/origin/{branch}");
        let base = base_ref.ok_or_else(|| existing_checkout_branch_error(branch, Some(&remote_ref)))?;
        let base = self.adoption_base(branch, base, true).await?;
        let count = self.run(&["rev-list", "--count", &format!("{base}..{remote_ref}")]).await?;
        let count = count.trim().parse::<usize>().map_err(|_| format!("invalid commit count for {remote_ref}: {count}"))?;
        if count != 0 {
            return Err(format!(
                "remote branch {branch} ({remote_ref}) has {count} commits beyond base {base}; preserve its work before reusing it"
            ));
        }
        Ok(())
    }

    async fn merge_tree(&self, check: MergeTreeCheck<'_>) -> Result<MergeTreeOutcome, String> {
        for commit in [check.base, check.head] {
            if commit.len() < 7 || !commit.chars().all(|character| character.is_ascii_hexdigit()) {
                return Err(format!("{commit:?} is not a commit id"));
            }
        }
        for reference in [check.base_ref, check.head_ref] {
            if !reference.starts_with("refs/") {
                return Err(format!("{reference:?} is not a full ref name"));
            }
        }
        if !(self.has_commit(check.base).await? && self.has_commit(check.head).await?) {
            // Into no ref and no FETCH_HEAD: other fetches here may run at the same time.
            self.run(&["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", check.remote, check.base_ref, check.head_ref]).await?;
            for (end, commit, reference) in [("base", check.base, check.base_ref), ("head", check.head, check.head_ref)] {
                if !self.has_commit(commit).await? {
                    return Err(format!("{end} commit {commit} is not at {reference} on {}: it moved", check.remote));
                }
            }
        }
        let output = self.output(&["merge-tree", "--write-tree", "--name-only", "--no-messages", check.base, check.head]).await?;
        match output.exit_code {
            Some(0) => Ok(MergeTreeOutcome::Clean),
            // The first line is the merged tree; each later line names a conflicted path.
            Some(1) => Ok(MergeTreeOutcome::Conflicting {
                paths: output.stdout.lines().skip(1).filter(|line| !line.is_empty()).map(str::to_string).collect(),
            }),
            _ => Err(non_empty_output_or("Git could not merge the commits", &output.stderr)),
        }
    }

    async fn has_commit(&self, commit: &str) -> Result<bool, String> {
        Ok(self.output(&["cat-file", "-e", &format!("{commit}^{{commit}}")]).await?.success())
    }

    async fn verified_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
        let output = self.output(&["merge-base", "--is-ancestor", ancestor, descendant]).await?;
        match output.exit_code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(non_empty_output_or("could not verify Git ancestry", &output.stderr)),
        }
    }

    /// Releases the registration of the worktree at `target` and moves its tree to `aside`, for
    /// the caller to delete and then prune the registration. `git worktree remove` deletes the
    /// registration even when deleting the tree failed partway, leaving a tree Git can no longer
    /// read; a move leaves either the worktree as it was or the whole tree aside.
    async fn set_aside_worktree(&self, target: &str, aside: &str) -> Result<(), String> {
        let reason = match self.registration_state(target).await? {
            RegistrationState::Missing => None,
            RegistrationState::Locked(reason) => Some(reason),
            RegistrationState::Unlocked => {
                Some(format!("flotilla-managed: recovery/{}", Path::new(target).file_name().unwrap_or_default().to_string_lossy()))
            }
        };
        let target_exists = self.runner.path_exists(Path::new(target)).await?;
        if reason.is_some() {
            self.worktree_registration(target, CheckoutRegistration::Release).await?;
        }
        // An out-of-band directory deletion leaves only the registration;
        // the caller's prune completes that cleanup after releasing it.
        if !target_exists {
            return Ok(());
        }
        if let Err(error) = set_aside(self.runner, target, aside).await {
            if let Some(reason) = reason {
                if let Err(restore) = self.worktree_registration(target, CheckoutRegistration::Protect { reason: &reason }).await {
                    return Err(format!("{error}; registration protection restoration failed: {restore}"));
                }
            }
            return Err(error);
        }
        Ok(())
    }

    async fn run(&self, args: &[&str]) -> Result<String, String> {
        if !matches!(self.addressing, GitAddressing::Discover) {
            let checkout = self.checkout.to_str().ok_or_else(|| "checkout path is not valid UTF-8".to_string())?;
            let mut command = vec!["-C", checkout];
            if matches!(self.addressing, GitAddressing::CheckoutRoot) {
                command.push("--git-dir=.git");
            }
            command.extend_from_slice(args);
            self.runner.run("git", &command, Path::new("/"), &command_channel_label("git", &command)).await
        } else {
            self.runner.run("git", args, self.checkout, &command_channel_label("git", args)).await
        }
    }

    async fn run_with_timeout(&self, args: &[&str], timeout: Duration) -> Result<String, String> {
        // Object-cache commands use discovery addressing, within the private
        // bare repository. Keep this narrow instead of duplicating -C assembly.
        if !matches!(self.addressing, GitAddressing::Discover) {
            return Err("bounded Git transaction requires discovery addressing".into());
        }
        self.runner.run_with_timeout("git", args, self.checkout, &command_channel_label("git", args), timeout).await
    }

    /// [`Self::run_with_timeout`] for a command that signs in to `repo` with `credential` and with
    /// nothing else this host holds. A helper in Git's configuration is one of several places a
    /// host keeps a credential: `.netrc`, an `http.extraHeader` and a `url.<base>.insteadOf` are
    /// others. So Git runs with no configuration but the cache's and with a home that holds the
    /// token file alone. `env` sets that up, since its arguments are only names and paths.
    async fn run_signed_in(&self, args: &[&str], repo: &str, credential: &GitCredentialFile, timeout: Duration) -> Result<String, String> {
        if !matches!(self.addressing, GitAddressing::Discover) {
            return Err("bounded Git transaction requires discovery addressing".into());
        }
        let home = credential.path.parent().and_then(Path::to_str).ok_or("credential file path is not representable")?;
        let home = format!("HOME={home}");
        let helper = format!("credential.{}.helper={}", server_of(repo)?, credential.helper()?);
        let mut command = Vec::new();
        for name in ["GIT_ASKPASS", "SSH_ASKPASS", "GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS", "GIT_TRACE_REDACT"] {
            command.extend(["-u", name]);
        }
        command.extend([&home, "GIT_CONFIG_GLOBAL=/dev/null", "GIT_CONFIG_NOSYSTEM=1", "GIT_TERMINAL_PROMPT=0", "git", "-c", &helper]);
        command.extend_from_slice(args);
        self.runner.run_with_timeout("env", &command, self.checkout, &command_channel_label("git", args), timeout).await
    }

    async fn output(&self, args: &[&str]) -> Result<CommandOutput, String> {
        if !matches!(self.addressing, GitAddressing::Discover) {
            let checkout = self.checkout.to_str().ok_or_else(|| "checkout path is not valid UTF-8".to_string())?;
            let mut command = vec!["-C", checkout];
            if matches!(self.addressing, GitAddressing::CheckoutRoot) {
                command.push("--git-dir=.git");
            }
            command.extend_from_slice(args);
            self.runner.run_output("git", &command, Path::new("/"), &command_channel_label("git", &command)).await
        } else {
            self.runner.run_output("git", args, self.checkout, &command_channel_label("git", args)).await
        }
    }
}

#[async_trait]
impl VcsBackend for GitCliBackend<'_> {
    async fn validate_target(&self, branch: &str, intent: CheckoutIntent) -> Result<(), String> {
        match self.strategy.ok_or("checkout strategy unavailable")? {
            GitCheckoutStrategy::Worktree(strategy) => {
                strategy.validate_target(&ExecutionEnvironmentPath::new(self.checkout), branch, intent).await
            }
            GitCheckoutStrategy::ReferenceClone(strategy) => {
                strategy.validate_target(&ExecutionEnvironmentPath::new(self.checkout), branch, intent).await
            }
        }
    }

    async fn enumerate_checkouts(&self) -> Result<Vec<EnumeratedCheckout>, String> {
        if let Some(GitCheckoutStrategy::ReferenceClone(strategy)) = self.strategy {
            return strategy.enumerate_checkouts().await;
        }
        // Reading worktree identity needs no creation strategy; unlike enriched listing,
        // bare CLI backends can enumerate directly with their injected runner.
        let output = self.run(&["worktree", "list", "--porcelain"]).await?;
        Ok(GitWorktreeStrategy::parse_porcelain(&output)
            .into_iter()
            .enumerate()
            .map(|(index, (path, git_ref))| EnumeratedCheckout { path: ExecutionEnvironmentPath::new(path), git_ref, is_main: index == 0 })
            .collect())
    }

    async fn list_checkouts(&self) -> Result<Vec<(ExecutionEnvironmentPath, Checkout)>, String> {
        match self.strategy.ok_or("checkout strategy unavailable")? {
            GitCheckoutStrategy::Worktree(strategy) => strategy.list_checkouts(&ExecutionEnvironmentPath::new(self.checkout)).await,
            GitCheckoutStrategy::ReferenceClone(strategy) => strategy.list_checkouts(&ExecutionEnvironmentPath::new(self.checkout)).await,
        }
    }

    async fn create_checkout(&self, branch: &str, create_branch: bool) -> Result<(ExecutionEnvironmentPath, Checkout), String> {
        match self.strategy.ok_or("checkout strategy unavailable")? {
            GitCheckoutStrategy::Worktree(strategy) => {
                strategy.create_checkout(&ExecutionEnvironmentPath::new(self.checkout), branch, create_branch).await
            }
            GitCheckoutStrategy::ReferenceClone(strategy) => {
                strategy.create_checkout(&ExecutionEnvironmentPath::new(self.checkout), branch, create_branch).await
            }
        }
    }

    async fn remove_checkout(&self, branch: &str) -> Result<(), String> {
        match self.strategy.ok_or("checkout strategy unavailable")? {
            GitCheckoutStrategy::Worktree(strategy) => {
                strategy.remove_checkout(&ExecutionEnvironmentPath::new(self.checkout), branch).await
            }
            GitCheckoutStrategy::ReferenceClone(strategy) => {
                strategy.remove_checkout(&ExecutionEnvironmentPath::new(self.checkout), branch).await
            }
        }
    }

    async fn branch_ownership(&self, branch: &str, sharing: CheckoutSharing) -> Result<CheckoutOwnership, String> {
        let branch_ref = format!("refs/heads/{branch}");
        let bootstrap_ref = bootstrap_branch_ref(branch);
        let head = self.read_ref(&branch_ref).await?;
        if !head.success() {
            self.delete_ref(&bootstrap_ref).await?;
            return Ok(CheckoutOwnership::Missing);
        }
        let bootstrap = self.read_ref(&bootstrap_ref).await?;
        if !bootstrap.success() {
            return Ok(CheckoutOwnership::PreExisting);
        }
        if head.stdout.trim() != bootstrap.stdout.trim() {
            // Rewinding to an ancestor adds no commits beyond the recorded base.
            if !self.verified_ancestor(head.stdout.trim(), bootstrap.stdout.trim()).await? {
                self.delete_ref(&bootstrap_ref).await?;
                return Ok(CheckoutOwnership::Advanced);
            }
        }
        if sharing == CheckoutSharing::Shared && self.worktree_list().await?.lines().any(|line| line == format!("branch {branch_ref}")) {
            return Ok(CheckoutOwnership::CheckedOutElsewhere);
        }
        Ok(CheckoutOwnership::OwnedAtBase)
    }

    async fn delete_owned_branch(&self, branch: &str) -> Result<(), String> {
        self.delete_branch(branch).await?;
        self.delete_ref(&bootstrap_branch_ref(branch)).await
    }

    async fn embedded_repositories(&self) -> Result<Vec<EmbeddedRepository>, String> {
        inspect_embedded_repositories(self.runner, self.checkout).await
    }

    async fn head_is_ancestor_of(&self, descendant: &str) -> Result<CommandOutput, String> {
        self.output(&["merge-base", "--is-ancestor", "HEAD", descendant]).await
    }

    async fn head_upstream(&self) -> Result<CommandOutput, String> {
        self.output(&["rev-parse", "--abbrev-ref", "@{upstream}"]).await
    }

    async fn remote_branches_containing_head(&self) -> Result<CommandOutput, String> {
        self.output(&["branch", "--remotes", "--contains", "HEAD"]).await
    }

    async fn unpushed_count(&self, upstream: Option<&str>) -> Result<CommandOutput, String> {
        match upstream {
            Some(upstream) => self.output(&["rev-list", "--count", &format!("{upstream}..HEAD")]).await,
            None => self.output(&["rev-list", "--count", "HEAD", "--not", "--remotes"]).await,
        }
    }

    async fn working_tree_status(&self, include_ignored: bool) -> Result<CommandOutput, String> {
        let args: &[&str] = if include_ignored {
            &["status", "--porcelain", "--untracked-files=all", "--ignored=matching", "--", "."]
        } else {
            &["status", "--porcelain"]
        };
        self.output(args).await
    }

    async fn remote_url(&self, remote: &str) -> Result<String, String> {
        self.run(&["remote", "get-url", remote]).await
    }

    async fn remote_heads(&self, remote: &str, reference: &str) -> Result<String, String> {
        self.run(&["ls-remote", "--heads", remote, reference]).await
    }

    async fn remote_ref(&self, remote: &str, reference: &str) -> Result<CommandOutput, String> {
        self.output(&["ls-remote", "--refs", remote, reference]).await
    }

    async fn default_remote_branch(&self, remote: &str) -> Result<CommandOutput, String> {
        let reference = format!("{remote}/HEAD");
        self.output(&["rev-parse", "--abbrev-ref", &reference]).await
    }

    async fn commit_count(&self, range: &str) -> Result<CommandOutput, String> {
        self.output(&["rev-list", "--count", range]).await
    }

    async fn ref_exists(&self, reference: &str) -> bool {
        self.run(&["show-ref", "--verify", "--quiet", reference]).await.is_ok()
    }

    async fn fetch(&self, remote: &str, refspec: &str) -> Result<(), String> {
        self.run(&["fetch", remote, refspec]).await.map(|_| ())
    }

    async fn worktree_add(&self, add: WorktreeAdd<'_>) -> Result<(), String> {
        let args = match add {
            WorktreeAdd::ExistingLocal { target, branch } => vec!["worktree", "add", "--force", target, branch],
            WorktreeAdd::TrackingRemote { target, branch } => {
                let remote = format!("origin/{branch}");
                return self.run(&["worktree", "add", "-b", branch, "--track", target, &remote]).await.map(|_| ());
            }
            WorktreeAdd::NewBranch { target, branch, base } => vec!["worktree", "add", "-b", branch, target, base],
            WorktreeAdd::Detached { target, branch } => vec!["worktree", "add", "--detach", target, branch],
        };
        self.run(&args).await.map(|_| ())
    }

    async fn create_worktree(
        &self,
        branch: &str,
        base_ref: Option<&str>,
        target: &str,
        registration_reason: &str,
    ) -> Result<CheckoutMaterialisation, String> {
        if self.runner.path_exists(Path::new(target)).await? {
            let target_vcs = GitCliBackend::checkout_root(Path::new(target), self.runner);
            let target_common_dir = target_vcs
                .common_dir()
                .await
                .map_err(|error| format!("checkout target {target} already exists but is not a reusable git worktree: {error}"))?;
            let clone_common_dir = self.common_dir().await?;
            if target_common_dir.trim() != clone_common_dir.trim() {
                return Err(format!("checkout target {target} already exists but belongs to a different git repository"));
            }
            let current_branch = target_vcs.current_branch().await;
            if current_branch.as_deref().map(str::trim) != Ok(branch) {
                let target_commit = target_vcs.head_commit_text().await?;
                let expected_commit = self.resolve_ref(branch).await?;
                if target_commit.trim() != expected_commit.trim() {
                    return Err(format!("checkout target {target} already exists at a different ref than {branch}"));
                }
            }
            let provenance = if self.ref_exists(&bootstrap_branch_ref(branch)).await {
                CheckoutBranchProvenance::CreatedForConvoy
            } else {
                CheckoutBranchProvenance::PreExisting
            };
            return Ok(CheckoutMaterialisation { commit: Some(target_vcs.head_commit_text().await?.trim().to_string()), provenance });
        }

        let local_ref = format!("refs/heads/{branch}");
        let remote_ref = format!("refs/remotes/origin/{branch}");
        let local_exists = self.ref_exists(&local_ref).await;
        let has_origin = !local_exists && self.remote_url("origin").await.is_ok();
        if has_origin {
            let remote_head = format!("refs/heads/{branch}");
            let advertised = self
                .remote_heads("origin", &remote_head)
                .await
                .map_err(|error| format!("inspect remote convoy branch {branch}: {error}"))?;
            if !advertised.trim().is_empty() {
                self.fetch("origin", &format!("+{remote_head}:{remote_ref}")).await?;
            }
        }
        let remote_exists = self.ref_exists(&remote_ref).await;
        if local_exists {
            let base = base_ref.ok_or_else(|| existing_checkout_branch_error(branch, None))?;
            let has_origin = self.remote_url("origin").await.is_ok();
            let base = self.adoption_base(branch, base, has_origin).await?;
            if !self.verified_ancestor(&local_ref, &base).await? {
                return Err(format!(
                    "checkout branch {branch} has commits beyond base {base}; preserve or push its work before reusing it"
                ));
            }
            if has_origin && !self.remote_heads("origin", &local_ref).await?.trim().is_empty() {
                self.fetch("origin", &format!("+{local_ref}:{remote_ref}")).await?;
            }
            if self.ref_exists(&remote_ref).await {
                self.verify_remote_adoption(branch, Some(&base)).await?;
            }
            // Git refuses physical holders without --force; adoption never
            // moves the branch and never claims ownership of a pre-existing ref.
            self.run(&["worktree", "add", "--lock", "--reason", registration_reason, target, branch]).await?;
            let provenance = if self.ref_exists(&bootstrap_branch_ref(branch)).await {
                CheckoutBranchProvenance::CreatedForConvoy
            } else {
                CheckoutBranchProvenance::PreExisting
            };
            return Ok(CheckoutMaterialisation {
                commit: Some(GitCliBackend::checkout_root(Path::new(target), self.runner).head_commit_text().await?.trim().to_string()),
                provenance,
            });
        }
        if remote_exists {
            if !has_origin {
                return Err(existing_checkout_branch_error(branch, Some(&remote_ref)));
            }
            self.verify_remote_adoption(branch, base_ref).await?;
            self.run(&["worktree", "add", "--lock", "--reason", registration_reason, "-b", branch, target, &remote_ref]).await?;
            return Ok(CheckoutMaterialisation {
                commit: Some(GitCliBackend::checkout_root(Path::new(target), self.runner).head_commit_text().await?.trim().to_string()),
                provenance: CheckoutBranchProvenance::PreExisting,
            });
        }
        let provenance = if !local_exists && !remote_exists && base_ref.is_some() {
            CheckoutBranchProvenance::CreatedForConvoy
        } else {
            CheckoutBranchProvenance::PreExisting
        };

        if let Some(base_ref) = base_ref {
            let remote_base_ref = format!("refs/remotes/origin/{base_ref}");
            if has_origin {
                // A force refspec catches a rebased or force-pushed base branch.
                let refspec = format!("+{base_ref}:refs/remotes/origin/{base_ref}");
                if let Err(error) = self.fetch("origin", &refspec).await {
                    warn!(%base_ref, %error, "fetch convoy base ref failed; falling back to local ref for branch-off");
                }
            }
            let resolved_base_ref =
                if self.ref_exists(&remote_base_ref).await { format!("origin/{base_ref}") } else { base_ref.to_string() };
            // The new branch tracks nothing: its base is where it starts, not where it is pushed.
            self.run(&[
                "worktree",
                "add",
                "--lock",
                "--reason",
                registration_reason,
                "--no-track",
                "-b",
                branch,
                target,
                &resolved_base_ref,
            ])
            .await?;
        } else {
            self.run(&["worktree", "add", "--lock", "--reason", registration_reason, "--detach", target, branch]).await?;
        }

        let commit = Some(GitCliBackend::checkout_root(Path::new(target), self.runner).head_commit_text().await?.trim().to_string());
        if provenance == CheckoutBranchProvenance::CreatedForConvoy {
            let bootstrap_commit = commit.as_deref().ok_or_else(|| format!("resolve bootstrap commit for {branch}"))?;
            self.update_ref(&bootstrap_branch_ref(branch), bootstrap_commit).await?;
        }
        Ok(CheckoutMaterialisation { commit, provenance })
    }

    async fn worktree_registration(&self, target: &str, operation: CheckoutRegistration<'_>) -> Result<(), String> {
        match operation {
            CheckoutRegistration::Protect { reason } => {
                // Lock a known registration before repairing backlinks. In
                // particular, a transient repair failure must not expose a
                // reusable checkout to sibling prune.
                if matches!(self.registration_state(target).await?, RegistrationState::Unlocked) {
                    self.run(&["worktree", "lock", "--reason", reason, target]).await?;
                }
                if self.runner.path_exists(Path::new(target)).await? {
                    self.run(&["worktree", "repair", target]).await?;
                }
                match self.registration_state(target).await? {
                    RegistrationState::Locked(_) => Ok(()),
                    RegistrationState::Unlocked => self.run(&["worktree", "lock", "--reason", reason, target]).await.map(|_| ()),
                    RegistrationState::Missing => Err(format!("checkout registration missing for {target}")),
                }
            }
            CheckoutRegistration::Release => match self.registration_state(target).await? {
                RegistrationState::Locked(_) => self.run(&["worktree", "unlock", target]).await.map(|_| ()),
                RegistrationState::Missing | RegistrationState::Unlocked => Ok(()),
            },
        }
    }

    async fn worktree_prune(&self) -> Result<(), String> {
        self.run(&["worktree", "prune"]).await.map(|_| ())
    }

    async fn worktree_list(&self) -> Result<String, String> {
        self.run(&["worktree", "list", "--porcelain"]).await
    }

    async fn read_ref(&self, reference: &str) -> Result<CommandOutput, String> {
        self.output(&["rev-parse", "--verify", reference]).await
    }

    async fn resolve_ref(&self, reference: &str) -> Result<String, String> {
        self.run(&["rev-parse", reference]).await
    }

    async fn update_ref(&self, reference: &str, commit: &str) -> Result<(), String> {
        self.run(&["update-ref", reference, commit]).await.map(|_| ())
    }

    async fn delete_ref(&self, reference: &str) -> Result<(), String> {
        self.run(&["update-ref", "-d", reference]).await.map(|_| ())
    }

    async fn delete_branch(&self, branch: &str) -> Result<(), String> {
        self.run(&["branch", "--delete", "--force", branch]).await.map(|_| ())
    }

    async fn common_dir(&self) -> Result<String, String> {
        self.run(&["rev-parse", "--path-format=absolute", "--git-common-dir"]).await
    }

    async fn current_branch(&self) -> Result<String, String> {
        self.run(&["symbolic-ref", "--quiet", "--short", "HEAD"]).await
    }

    async fn switch_create(&self, branch: &str, track: Option<&str>) -> Result<(), String> {
        match track {
            Some(remote) => self.run(&["switch", "-c", branch, "--track", remote]).await.map(|_| ()),
            None => self.run(&["switch", "-c", branch]).await.map(|_| ()),
        }
    }

    async fn clone_repo(&self, url: &str, target: &str, branch: Option<&str>) -> Result<(), String> {
        match branch {
            Some(branch) => self.run(&["clone", "--branch", branch, url, target]).await.map(|_| ()),
            None => self.run(&["clone", url, target]).await.map(|_| ()),
        }
    }

    async fn head_commit_text(&self) -> Result<String, String> {
        self.run(&["rev-parse", "HEAD"]).await
    }

    async fn query(&self, query: VcsQuery<'_>) -> Result<String, String> {
        self.run(&query.args()).await
    }

    async fn grep_operational_entries(&self, commit: &str) -> Result<CommandOutput, String> {
        self.output(&["grep", "-Il", "-e", "^kind:[[:space:]]", commit, "--"]).await
    }

    async fn git_path(&self, name: &str) -> Result<CommandOutput, String> {
        self.output(&["rev-parse", "--git-path", name]).await
    }
}

/// What a clone holds that its removal judges.
struct CloneHoldings {
    /// Every local ref, stashes and tags among them, and each worktree's HEAD, detached or not;
    /// never work an earlier removal saved.
    tips: Vec<String>,
    /// The other worktrees inside it, relative to it, as a subagent's: they go with it, each
    /// judged on its own.
    nested: Vec<String>,
}

/// Those of a clone's `nested` worktrees inside the one at `at`, relative to that.
fn within(nested: &[String], at: &str) -> Vec<String> {
    nested.iter().filter_map(|other| other.strip_prefix(&format!("{at}/"))).map(str::to_owned).collect()
}

impl FlotillaVcs {
    async fn clone_holdings(&self, clone: &Path) -> Result<CloneHoldings, String> {
        let local = GitCliBackend::checkout_root(clone, &*self.runner);
        let listing = local.run(&["worktree", "list", "--porcelain", "-z"]).await?;
        let refs = local.run(&["for-each-ref", "--format=%(refname)"]).await?;
        let mut tips = refs
            .lines()
            .filter(|reference| !reference.is_empty())
            .filter(|reference| !reference.starts_with("refs/remotes/") && !reference.starts_with(abandoned::ABANDONED_REFS))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        tips.extend(listing.split('\0').filter_map(|field| field.strip_prefix("HEAD ")).map(str::to_owned));
        let physical = |at: PathBuf| async move {
            let args = ["-P"];
            self.runner.run("pwd", &args, &at, &command_channel_label("pwd", &args)).await.map(|path| path.trim().to_owned())
        };
        let root = physical(clone.to_path_buf()).await?;
        let mut nested = Vec::new();
        for worktree in listing.split('\0').filter_map(|field| field.strip_prefix("worktree ")) {
            let worktree = physical(PathBuf::from(worktree)).await?;
            if let Ok(relative) = Path::new(&worktree).strip_prefix(&root) {
                if !relative.as_os_str().is_empty() {
                    nested.push(relative.to_string_lossy().into_owned());
                }
            }
        }
        Ok(CloneHoldings { tips, nested })
    }

    async fn unpushed_without_upstream(&self) -> VcsCheck {
        match self.cli().remote_branches_containing_head().await {
            Ok(output) if output.success() && !output.stdout.trim().is_empty() => VcsCheck::True(Vec::new()),
            Ok(output) if output.success() => self.parse_unpushed_count(self.cli().unpushed_count(None).await),
            Ok(output) => {
                VcsCheck::Unknown(vec![non_empty_output_or("could not inspect remote branches for pushed check", &output.stderr)])
            }
            Err(error) => VcsCheck::Unknown(vec![format!("could not inspect remote branches for pushed check: {error}")]),
        }
    }

    fn parse_unpushed_count(&self, result: Result<CommandOutput, String>) -> VcsCheck {
        match result {
            Ok(output) if output.success() => match output.stdout.trim().parse::<usize>() {
                Ok(0) => VcsCheck::True(Vec::new()),
                Ok(count) => VcsCheck::False(vec![format!("{count} unpushed commit{}", if count == 1 { "" } else { "s" })]),
                Err(_) => VcsCheck::Unknown(vec![format!("could not parse unpushed commit count: {}", output.stdout.trim())]),
            },
            Ok(output) => VcsCheck::Unknown(vec![non_empty_output_or("git rev-list failed", &output.stderr)]),
            Err(error) => VcsCheck::Unknown(vec![format!("git rev-list could not run: {error}")]),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, bon::Builder)]
pub struct EmbeddedRepository {
    path: PathBuf,
    branch: String,
    local_commits: Option<usize>,
    uncommitted_entries: Option<usize>,
}

impl fmt::Display for EmbeddedRepository {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let local_commits = self.local_commits.map_or_else(
            || "local commits unknown".to_string(),
            |count| format!("{count} local commit{}", if count == 1 { "" } else { "s" }),
        );
        write!(formatter, "embedded repository {}/ (branch {}, {local_commits}", self.path.display(), self.branch)?;
        if let Some(count) = self.uncommitted_entries.filter(|count| *count > 0) {
            write!(formatter, ", {count} uncommitted entr{}", if count == 1 { "y" } else { "ies" })?;
        }
        write!(formatter, ")")
    }
}

async fn inspect_embedded_repositories(runner: &dyn CommandRunner, checkout_path: &Path) -> Result<Vec<EmbeddedRepository>, String> {
    let find_args = [".", "-path", "./.git", "-prune", "-o", "-mindepth", "2", "-name", ".git", "-print", "-prune"];
    let output = runner
        .run_output("find", &find_args, checkout_path, &command_channel_label("find", &find_args))
        .await
        .map_err(|error| format!("embedded repository scan could not run: {error}"))?;
    if !output.success() {
        return Err(non_empty_output_or("embedded repository scan failed", &output.stderr));
    }

    let mut paths = output
        .stdout
        .lines()
        .filter_map(|git_path| Path::new(git_path).parent())
        .filter_map(|repository_path| repository_path.strip_prefix(".").ok())
        .filter(|repository_path| !repository_path.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .collect::<Vec<_>>();
    paths.sort();
    paths.dedup();

    let mut repositories = Vec::new();
    for path in paths {
        let path_arg = path.to_string_lossy();
        let ignored = embedded_git_output(runner, checkout_path, &["check-ignore", "--quiet", "--", &path_arg])
            .await
            .is_ok_and(|output| output.success());
        let repository = inspect_embedded_repository(runner, checkout_path, path).await;
        if !ignored || repository.local_commits != Some(0) {
            repositories.push(repository);
        }
    }
    Ok(repositories)
}

async fn inspect_embedded_repository(runner: &dyn CommandRunner, checkout_path: &Path, path: PathBuf) -> EmbeddedRepository {
    let path_arg = path.to_string_lossy();
    let branch = match embedded_git_output(runner, checkout_path, &["-C", &path_arg, "symbolic-ref", "--short", "-q", "HEAD"]).await {
        Ok(output) if output.success() && !output.stdout.trim().is_empty() => output.stdout.trim().to_string(),
        _ => match embedded_git_output(runner, checkout_path, &["-C", &path_arg, "rev-parse", "--short", "HEAD"]).await {
            Ok(output) if output.success() && !output.stdout.trim().is_empty() => format!("detached at {}", output.stdout.trim()),
            _ => "unknown".to_string(),
        },
    };
    let local_commits =
        embedded_git_output(runner, checkout_path, &["-C", &path_arg, "rev-list", "--count", "HEAD", "--all", "--not", "--remotes"])
            .await
            .ok()
            .filter(|output| output.success())
            .and_then(|output| output.stdout.trim().parse().ok());
    let uncommitted_entries = embedded_git_output(runner, checkout_path, &["-C", &path_arg, "status", "--porcelain"])
        .await
        .ok()
        .filter(|output| output.success())
        .map(|output| output.stdout.lines().count());
    EmbeddedRepository::builder()
        .path(path)
        .branch(branch)
        .maybe_local_commits(local_commits)
        .maybe_uncommitted_entries(uncommitted_entries)
        .build()
}

async fn embedded_git_output(runner: &dyn CommandRunner, checkout_path: &Path, args: &[&str]) -> Result<CommandOutput, String> {
    runner.run_output("git", args, checkout_path, &command_channel_label("git", args)).await
}

/// Whether a `git status --porcelain` line names a generated brief, which is not work.
fn is_brief_status(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("?? .flotilla/briefs/") || trimmed.starts_with(".flotilla/briefs/")
}

fn non_empty_output_or(fallback: &str, output: &str) -> String {
    let output = output.trim();
    if output.is_empty() {
        fallback.to_string()
    } else {
        output.to_string()
    }
}

pub(crate) fn existing_checkout_branch_error(branch: &str, tracking_ref: Option<&str>) -> String {
    match tracking_ref {
        Some(reference) => format!("checkout branch {branch} conflicts with remote-tracking ref {reference} (possibly stale); inspect with git branch -r and git fetch --prune, or choose a fresh branch name"),
        None => format!("checkout branch {branch} already exists locally; choose a fresh branch name"),
    }
}

fn bootstrap_branch_ref(branch: &str) -> String {
    format!("refs/flotilla/bootstrap/{branch}")
}

/// Where a judged checkout's tree waits for its deletion, beside the checkout.
fn aside_path(target: &str) -> String {
    format!("{target}.flotilla-removing")
}

/// Moves the tree at `target` to `aside` whole, so a deletion that fails partway leaves the
/// checkout's own path either as it was or gone.
async fn set_aside(runner: &dyn CommandRunner, target: &str, aside: &str) -> Result<(), String> {
    let args = ["--", target, aside];
    runner.run("mv", &args, Path::new("/"), &command_channel_label("mv", &args)).await.map(|_| ())
}

/// `$0` of the checkout-removal script, which a dummy environment recognises by it.
const REMOVE_CHECKOUT_TREE: &str = "flotilla-remove-checkout";

/// Remove a checkout tree. Builds and tests leave directories without an owner write bit, which
/// `rm` cannot empty, so the tree is made writable first; a path owned by someone else still fails
/// in `rm` and is reported.
pub async fn remove_checkout_tree(runner: &dyn CommandRunner, target: &str) -> Result<(), String> {
    const SCRIPT: &str = r#"[ -L "$1" ] || chmod -R u+rwX -- "$1" 2>/dev/null; rm -rf -- "$1""#;
    let rm_args = ["-c", SCRIPT, REMOVE_CHECKOUT_TREE, target];
    runner.run("sh", &rm_args, Path::new("/"), &command_channel_label("sh", &rm_args)).await?;
    for predicate in ["-e", "-L"] {
        let args = [predicate, target];
        let remaining = runner.run_output("test", &args, Path::new("/"), &command_channel_label("test", &args)).await?;
        if remaining.success() {
            return Err(format!("checkout cleanup reported success but path remains: {target}"));
        }
    }
    Ok(())
}

async fn remove_empty_worktree_parents(runner: &dyn CommandRunner, clone_path: &str, target: &str) -> Result<(), String> {
    let Some(checkout_root) = Path::new(clone_path).parent() else {
        return Ok(());
    };
    let Some(mut parent) = Path::new(target).parent() else {
        return Ok(());
    };
    while parent != checkout_root && parent.starts_with(checkout_root) {
        let path = parent.to_string_lossy();
        let rmdir_args = [&*path];
        match runner.run_output("rmdir", &rmdir_args, Path::new("/"), &command_channel_label("rmdir", &rmdir_args)).await {
            Ok(output) if output.success() => {}
            Ok(_) => {
                let test_args = ["-e", &*path];
                let exists = runner.run_output("test", &test_args, Path::new("/"), &command_channel_label("test", &test_args)).await?;
                if exists.success() {
                    break;
                }
            }
            Err(error) => return Err(format!("remove empty checkout parent {}: {error}", parent.display())),
        }
        let Some(next) = parent.parent() else {
            break;
        };
        parent = next;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Whose checkout a test removes; nothing it holds has landed through a change request.
    const TEARDOWN: RemovalContext<'static> = RemovalContext { owner: "convoy-test", checkout: "work", merged_head: None, keeper: None };
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::fixture_path;
    use flotilla_replay_testkit as replay;
    use flotilla_replay_testkit::testing::TimeoutOnlyRunner;

    // The remote's HEAD names its default branch, whatever it is called; a remote whose HEAD
    // names no branch has none.
    #[tokio::test]
    async fn a_remotes_default_branch_is_the_branch_its_head_names() {
        let temp = tempfile::tempdir().expect("tempdir");
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git").args(args).current_dir(temp.path()).status().expect("git");
            assert!(status.success(), "{args:?}");
        };
        git(&["init", "-q", "-b", "trunk", "source"]);
        git(&["-C", "source", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "seed"]);
        git(&["clone", "-q", "--bare", "source", "remote.git"]);
        let url = temp.path().join("remote.git").to_string_lossy().into_owned();
        let runner = flotilla_provider_runtime::ProcessCommandRunner;
        assert_eq!(remote_default_branch(&runner, &url).await.expect("ls-remote").as_deref(), Some("trunk"));

        git(&["-C", "remote.git", "symbolic-ref", "HEAD", "refs/heads/absent"]);
        assert_eq!(remote_default_branch(&runner, &url).await.expect("ls-remote"), None);
    }

    // A subprocess double holds fetch open. Cache contention must not consume
    // its 60-second reader deadline. The detached writer retains exclusion
    // until its separate hard command deadline and cleanup have completed.
    #[tokio::test]
    async fn revision_fetch_deadline_excludes_cache_lock_wait() {
        struct HeldFetch {
            started: tokio::sync::Notify,
            release: tokio::sync::Notify,
        }
        #[async_trait]
        impl CommandRunner for HeldFetch {
            async fn run(
                &self,
                _cmd: &str,
                args: &[&str],
                _cwd: &Path,
                _label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<String, String> {
                if args.contains(&"fetch") {
                    self.started.notify_one();
                    self.release.notified().await;
                }
                Ok("commit".into())
            }
            async fn run_output(
                &self,
                _cmd: &str,
                _args: &[&str],
                _cwd: &Path,
                _label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<CommandOutput, String> {
                unreachable!("fetch uses run")
            }
            async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
                true
            }
        }
        let cache = tempfile::tempdir().expect("cache");
        let repo = "https://example.test/repository";
        let directory = revision_cache(cache.path(), repo);
        tokio::fs::create_dir_all(&directory).await.expect("cache directory");
        let lock = object_cache_lock(&directory);
        let guard = lock.lock().await;
        let runner = Arc::new(HeldFetch { started: tokio::sync::Notify::new(), release: tokio::sync::Notify::new() });
        let vcs = test_fl(cache.path(), runner.clone(), true);
        let cache_path = cache.path().to_path_buf();
        tokio::time::pause();
        let task = tokio::spawn(async move { vcs.fetch_revision(&cache_path, repo, "main").await });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(61)).await;
        assert!(!task.is_finished(), "lock contention is outside the fetch deadline");
        drop(guard);
        runner.started.notified().await;
        tokio::time::advance(Duration::from_secs(59) + Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        assert!(!task.is_finished(), "fetch retains its full 60-second budget");
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert!(task.is_finished(), "the reader must expire after 60 seconds");
        assert_eq!(task.await.expect("fetch task").expect_err("fetch deadline"), "revision fetch exceeded 60 seconds");
        assert!(lock.try_lock().is_err(), "a timed-out reader must leave the running writer excluded");
        tokio::time::advance(Duration::from_secs(241)).await;
        let guard = tokio::time::timeout(Duration::from_secs(1), lock.lock()).await.expect("hard writer deadline releases exclusion");
        drop(guard);
        runner.release.notify_one();
        let vcs = FlotillaVcs::object_cache(runner);
        assert_eq!(vcs.fetch_revision(cache.path(), repo, "main").await.expect("fetch after hard deadline"), "commit");
    }

    // A cancelled charter read must not interrupt Git while it owns shallow.lock.
    // The injected command runner stands in for the Git subprocess boundary.
    #[tokio::test]
    async fn cancelled_revision_fetch_keeps_cache_excluded_until_git_finishes() {
        struct Fetch {
            started: tokio::sync::Notify,
            release: tokio::sync::Notify,
        }
        #[async_trait]
        impl CommandRunner for Fetch {
            async fn run(&self, _: &str, args: &[&str], _: &Path, _: &flotilla_provider_runtime::ChannelLabel) -> Result<String, String> {
                if args.contains(&"fetch") {
                    self.started.notify_one();
                    self.release.notified().await;
                }
                Ok("commit".into())
            }
            async fn run_output(
                &self,
                _: &str,
                _: &[&str],
                _: &Path,
                _: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<CommandOutput, String> {
                unreachable!()
            }
            async fn exists(&self, _: &str, _: &[&str]) -> bool {
                true
            }
        }
        let cache = tempfile::tempdir().unwrap();
        let directory = revision_cache(cache.path(), "repo");
        tokio::fs::create_dir_all(&directory).await.unwrap();
        tokio::fs::write(directory.join("shallow.lock"), "leftover").await.unwrap();
        let runner = Arc::new(Fetch { started: tokio::sync::Notify::new(), release: tokio::sync::Notify::new() });
        let vcs = FlotillaVcs::object_cache(runner.clone());
        let path = cache.path().to_owned();
        let task = tokio::spawn(async move { vcs.fetch_revision(&path, "repo", "main").await });
        runner.started.notified().await;
        assert!(!directory.join("shallow.lock").exists(), "leftover lock is recovered before fetching");
        tokio::fs::write(directory.join("shallow.lock"), "live").await.unwrap();
        task.abort();
        let _ = task.await;
        let lock = object_cache_lock(&directory);
        assert!(lock.try_lock().is_err(), "the running fetch still owns the cache after caller cancellation");
        assert_eq!(tokio::fs::read_to_string(directory.join("shallow.lock")).await.unwrap(), "live");
        runner.release.notify_one();
        let _guard = lock.lock().await;
    }

    fn git_text(cwd: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git").args(args).current_dir(cwd).output().expect("spawn git");
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).expect("git output").trim().to_string()
    }

    fn commit_file(repo: &Path, name: &str, contents: &str) -> String {
        std::fs::write(repo.join(name), contents).expect("fixture file");
        git(repo, &["add", "."]);
        git(repo, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-q", "-m", name]);
        git_text(repo, &["rev-parse", "HEAD"])
    }

    // #2743: revision caches hold the fetched tip only, and advancing,
    // rewinding or replacing the branch head still resolves to the new tip.
    #[tokio::test]
    async fn revision_fetch_is_shallow_and_follows_rewritten_heads() {
        let source = tempfile::tempdir().expect("source");
        let cache = tempfile::tempdir().expect("cache");
        git(source.path(), &["init", "-q", "-b", "main"]);
        for index in 0..3 {
            commit_file(source.path(), "charter.yaml", &format!("generation {index}"));
        }
        let repo = source.path().to_str().expect("repository path");
        let vcs = test_fl(cache.path(), Arc::new(flotilla_provider_runtime::ProcessCommandRunner), true);
        let directory = revision_cache(cache.path(), repo);
        let depth = |tip: &str| git_text(&directory, &["rev-list", "--count", tip]);

        let tip = vcs.fetch_revision(cache.path(), repo, "main").await.expect("first fetch");
        assert_eq!(tip, git_text(source.path(), &["rev-parse", "HEAD"]));
        assert_eq!(depth(&tip), "1", "the cache holds no history behind the tip");

        let advanced = commit_file(source.path(), "charter.yaml", "advanced");
        assert_eq!(vcs.fetch_revision(cache.path(), repo, "main").await.expect("advanced head"), advanced);
        assert_eq!(depth(&advanced), "1");

        git(source.path(), &["reset", "-q", "--hard", "HEAD~2"]);
        let rewound = git_text(source.path(), &["rev-parse", "HEAD"]);
        assert_eq!(vcs.fetch_revision(cache.path(), repo, "main").await.expect("rewound head"), rewound);

        git(source.path(), &["checkout", "-q", "--orphan", "replacement"]);
        let unrelated = commit_file(source.path(), "other.yaml", "unrelated");
        git(source.path(), &["branch", "-q", "-f", "main", "replacement"]);
        assert_eq!(vcs.fetch_revision(cache.path(), repo, "main").await.expect("unrelated head"), unrelated);
        let files = vcs.files_at_revision(cache.path(), repo, &unrelated, ".").await.expect("tip tree");
        assert_eq!(files.keys().collect::<Vec<_>>(), ["charter.yaml", "other.yaml"]);
    }

    // #2743: tree entries carry blob sizes before any blob is read, and a
    // subtree listing excludes similarly prefixed siblings.
    #[tokio::test]
    async fn revision_tree_entries_report_sizes() {
        let source = tempfile::tempdir().expect("source");
        let cache = tempfile::tempdir().expect("cache");
        git(source.path(), &["init", "-q", "-b", "main"]);
        std::fs::create_dir_all(source.path().join("ops/nested")).expect("subtree");
        std::fs::create_dir_all(source.path().join("ops-other")).expect("sibling");
        std::fs::write(source.path().join("ops/nested/a.yaml"), "x".repeat(1234)).expect("sized file");
        std::fs::write(source.path().join("ops-other/b.yaml"), "sibling").expect("sibling file");
        commit_file(source.path(), "ops/empty.md", "");
        let repo = source.path().to_str().expect("repository path");
        let vcs = test_fl(cache.path(), Arc::new(flotilla_provider_runtime::ProcessCommandRunner), true);
        let tip = vcs.fetch_revision(cache.path(), repo, "main").await.expect("fetch");
        let files = vcs.files_at_revision(cache.path(), repo, &tip, "./ops/").await.expect("subtree");
        let sizes = files
            .iter()
            .map(|(name, entry)| match entry {
                TreeEntry::File(file) => (name.as_str(), file.size()),
                TreeEntry::Symlink | TreeEntry::Submodule => panic!("regular file"),
            })
            .collect::<Vec<_>>();
        assert_eq!(sizes, [("empty.md", 0), ("nested/a.yaml", 1234)]);
    }

    /// Git subprocess boundary: the real CLI, forced to protocol v0 when
    /// `protocol_v0` holds. A v0 server without `allowReachableSHA1InWant`
    /// refuses wants for unadvertised objects, as some self-hosted forges do.
    struct RecordingGit {
        protocol_v0: bool,
        arguments: std::sync::Mutex<Vec<String>>,
    }

    impl RecordingGit {
        fn new(protocol_v0: bool) -> Arc<Self> {
            Arc::new(Self { protocol_v0, arguments: Default::default() })
        }

        fn arguments<'a>(&self, cmd: &str, args: &'a [&'a str]) -> Vec<&'a str> {
            self.arguments.lock().expect("arguments").extend(args.iter().map(|arg| arg.to_string()));
            let mut forwarded = Vec::new();
            if cmd == "git" && self.protocol_v0 {
                forwarded.extend(["-c", "protocol.version=0"]);
            }
            forwarded.extend_from_slice(args);
            forwarded
        }
    }

    #[async_trait]
    impl CommandRunner for RecordingGit {
        async fn run(
            &self,
            cmd: &str,
            args: &[&str],
            cwd: &Path,
            label: &flotilla_provider_runtime::ChannelLabel,
        ) -> Result<String, String> {
            flotilla_provider_runtime::ProcessCommandRunner.run(cmd, &self.arguments(cmd, args), cwd, label).await
        }

        async fn run_with_timeout(
            &self,
            cmd: &str,
            args: &[&str],
            cwd: &Path,
            label: &flotilla_provider_runtime::ChannelLabel,
            timeout: Duration,
        ) -> Result<String, String> {
            flotilla_provider_runtime::ProcessCommandRunner.run_with_timeout(cmd, &self.arguments(cmd, args), cwd, label, timeout).await
        }

        async fn run_output(
            &self,
            cmd: &str,
            args: &[&str],
            cwd: &Path,
            label: &flotilla_provider_runtime::ChannelLabel,
        ) -> Result<CommandOutput, String> {
            flotilla_provider_runtime::ProcessCommandRunner.run_output(cmd, &self.arguments(cmd, args), cwd, label).await
        }

        async fn run_to_file(&self, cmd: &str, args: &[&str], cwd: &Path, destination: &Path) -> Result<(), String> {
            flotilla_provider_runtime::ProcessCommandRunner.run_to_file(cmd, &self.arguments(cmd, args), cwd, destination).await
        }

        async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
            flotilla_provider_runtime::ProcessCommandRunner.exists(cmd, args).await
        }
    }

    // #3663: a frozen pin is fetched exactly, whatever its branch now names;
    // once local it is served from the cache without the network, and a pin
    // the server cannot serve is a permanent `Unavailable`, not transient.
    #[tokio::test]
    async fn exact_commit_fetch_serves_old_pins_and_refuses_unservable_ones() {
        let source = tempfile::tempdir().expect("source");
        let cache = tempfile::tempdir().expect("cache");
        git(source.path(), &["init", "-q", "-b", "main"]);
        let old = commit_file(source.path(), "skill.md", "old");
        commit_file(source.path(), "skill.md", "new");
        let repo = source.path().to_str().expect("repository path").to_string();
        let vcs = test_fl(cache.path(), RecordingGit::new(false), true);

        vcs.fetch_commit(cache.path(), &repo, &old, None).await.expect("old pin");
        let missing = "0".repeat(40);
        assert!(matches!(vcs.fetch_commit(cache.path(), &repo, &missing, None).await, Err(CommitFetchError::Unavailable(_))));

        std::fs::remove_dir_all(source.path()).expect("remove remote");
        vcs.fetch_commit(cache.path(), &repo, &old, None).await.expect("cached pin needs no remote");
        let files = vcs.files_at_revision(cache.path(), &repo, &old, ".").await.expect("cached tree");
        let TreeEntry::File(file) = &files["skill.md"] else { panic!("regular file") };
        assert_eq!(file.read().await.expect("blob"), b"old");
    }

    // #3663: a server that refuses fetch by SHA still serves a pin reachable
    // from an advertised branch or tag; an orphaned pin is `Unavailable`.
    #[tokio::test]
    async fn refused_sha_wants_fall_back_to_advertised_branches_and_tags() {
        let source = tempfile::tempdir().expect("source");
        let cache = tempfile::tempdir().expect("cache");
        git(source.path(), &["init", "-q", "-b", "main"]);
        // The pin sits behind the tag, so only the tag's history reaches it.
        let tagged = commit_file(source.path(), "skill.md", "behind the tag");
        let release = commit_file(source.path(), "skill.md", "release");
        git(source.path(), &["tag", "release", &release]);
        let orphaned = commit_file(source.path(), "skill.md", "orphaned");
        git(source.path(), &["reset", "-q", "--hard", &release]);
        git(source.path(), &["checkout", "-q", "--orphan", "replacement"]);
        commit_file(source.path(), "other.md", "unrelated");
        git(source.path(), &["branch", "-q", "-D", "main"]);
        let repo = format!("file://{}", source.path().display());
        let vcs = test_fl(cache.path(), RecordingGit::new(true), true);

        vcs.fetch_commit(cache.path(), &repo, &tagged, None).await.expect("tag-reachable pin");
        assert!(matches!(vcs.fetch_commit(cache.path(), &repo, &orphaned, None).await, Err(CommitFetchError::Unavailable(_))));
    }

    // #3663: a private fetch answers Git from the credential file alone. The
    // token value never appears in argv, and the file's guard is released
    // once the fetch has finished.
    #[tokio::test]
    async fn credential_file_stays_out_of_argv_and_is_released_after_the_fetch() {
        let source = tempfile::tempdir().expect("source");
        let cache = tempfile::tempdir().expect("cache");
        git(source.path(), &["init", "-q", "-b", "main"]);
        let pin = commit_file(source.path(), "skill.md", "private");
        let token = "ghs_test_token_value";
        let directory = tempfile::tempdir().expect("credential directory");
        let path = directory.path().join("token");
        std::fs::write(&path, token).expect("token file");
        let held = directory.path().to_path_buf();
        let runner = RecordingGit::new(false);
        let vcs = test_fl(cache.path(), runner.clone(), true);

        let credential = GitCredentialFile::new(path, directory);
        vcs.fetch_commit(cache.path(), source.path().to_str().expect("path"), &pin, Some(credential)).await.expect("fetch");
        assert!(!held.exists(), "credential directory outlived the fetch");
        assert!(runner.arguments.lock().expect("arguments").iter().all(|argument| !argument.contains(token)));
    }

    // #3663: dropping the caller's future after the fetch has started does
    // not leak the credential: the fetch task owns its guard and releases it
    // once Git has exited.
    #[tokio::test(start_paused = true)]
    async fn a_dropped_fetch_still_releases_its_credential() {
        let source = tempfile::tempdir().expect("source");
        let cache = tempfile::tempdir().expect("cache");
        git(source.path(), &["init", "-q", "-b", "main"]);
        let pin = commit_file(source.path(), "skill.md", "private");
        let directory = tempfile::tempdir().expect("credential directory");
        std::fs::write(directory.path().join("token"), "token").expect("token file");
        let held = directory.path().to_path_buf();
        let vcs = test_fl(cache.path(), Arc::new(flotilla_provider_runtime::ProcessCommandRunner), true);
        let repo = source.path().to_str().expect("path").to_string();

        let credential = GitCredentialFile::new(held.join("token"), directory);
        let mut fetch = Box::pin(vcs.fetch_commit(cache.path(), &repo, &pin, Some(credential)));
        // One poll takes the uncontended cache lock and spawns the fetch task.
        assert!(futures::poll!(fetch.as_mut()).is_pending());
        drop(fetch);
        for _ in 0..200 {
            if !held.exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("credential directory outlived the abandoned fetch");
    }

    // #3663: tree entries keep what skill delivery must police: the
    // executable bit, and symlinks and submodules as distinct kinds.
    #[tokio::test]
    async fn tree_entries_distinguish_executables_symlinks_and_submodules() {
        let source = tempfile::tempdir().expect("source");
        let cache = tempfile::tempdir().expect("cache");
        git(source.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(source.path().join("run.sh"), "#!/bin/sh\n").expect("script");
        std::fs::set_permissions(source.path().join("run.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).expect("mode");
        std::os::unix::fs::symlink("run.sh", source.path().join("link")).expect("symlink");
        let first = commit_file(source.path(), "plain.md", "plain");
        git(source.path(), &["update-index", "--add", "--cacheinfo", &format!("160000,{first},module")]);
        git(source.path(), &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-q", "-m", "module"]);
        let pin = git_text(source.path(), &["rev-parse", "HEAD"]);
        let repo = source.path().to_str().expect("path");
        let vcs = test_fl(cache.path(), Arc::new(flotilla_provider_runtime::ProcessCommandRunner), true);
        vcs.fetch_commit(cache.path(), repo, &pin, None).await.expect("fetch");

        let files = vcs.files_at_revision(cache.path(), repo, &pin, ".").await.expect("tree");
        let kinds = files
            .iter()
            .map(|(name, entry)| {
                let kind = match entry {
                    TreeEntry::File(file) if file.executable() => "executable",
                    TreeEntry::File(_) => "file",
                    TreeEntry::Symlink => "symlink",
                    TreeEntry::Submodule => "submodule",
                };
                (name.as_str(), kind)
            })
            .collect::<Vec<_>>();
        assert_eq!(kinds, [("link", "symlink"), ("module", "submodule"), ("plain.md", "file"), ("run.sh", "executable")]);
    }

    /// The instant retention tests measure from; fetch times are stamped relative to it.
    fn retention_epoch() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    fn age_fetch(directory: &Path, age: Duration) {
        let file = std::fs::File::options().write(true).open(directory.join("FETCH_HEAD")).expect("FETCH_HEAD");
        file.set_modified(retention_epoch() - age).expect("age FETCH_HEAD");
    }

    // #2743: retention removes only identified caches unused since the cutoff;
    // fresh caches, foreign directories and files survive, and a retired cache
    // is refetched transparently on the next read.
    #[tokio::test]
    async fn revision_cache_retention_retires_only_stale_caches() {
        let stale_source = tempfile::tempdir().expect("stale source");
        let fresh_source = tempfile::tempdir().expect("fresh source");
        let cache = tempfile::tempdir().expect("cache");
        let vcs = test_fl(cache.path(), Arc::new(flotilla_provider_runtime::ProcessCommandRunner), true);
        let mut tips = Vec::new();
        for source in [&stale_source, &fresh_source] {
            git(source.path(), &["init", "-q", "-b", "main"]);
            let tip = commit_file(source.path(), "charter.yaml", "contents");
            let repo = source.path().to_str().expect("repository path");
            assert_eq!(vcs.fetch_revision(cache.path(), repo, "main").await.expect("fetch"), tip);
            tips.push(tip);
        }
        let stale_repo = stale_source.path().to_str().expect("repository path");
        let stale = revision_cache(cache.path(), stale_repo);
        let fresh = revision_cache(cache.path(), fresh_source.path().to_str().expect("repository path"));
        age_fetch(&stale, Duration::from_secs(3600));
        age_fetch(&fresh, Duration::ZERO);
        // Foreign entries: a non-digest name with fetch files, a digest-named
        // directory that never completed a fetch, a plain file and an unrelated tree.
        let foreign = cache.path().join("checkout");
        std::fs::create_dir_all(foreign.join("objects")).expect("foreign directory");
        std::fs::write(foreign.join("FETCH_HEAD"), "").expect("foreign FETCH_HEAD");
        age_fetch(&foreign, Duration::from_secs(3600));
        let incomplete = cache.path().join("f".repeat(64));
        std::fs::create_dir_all(incomplete.join("objects")).expect("incomplete cache");
        std::fs::write(cache.path().join("a".repeat(64)), "file").expect("plain file");
        let tombstone = cache.path().join(format!(".{}.retiring", "b".repeat(64)));
        std::fs::create_dir_all(tombstone.join("objects")).expect("interrupted retirement");

        let retired = vcs.retire_revision_caches(cache.path(), retention_epoch() - Duration::from_secs(60)).await.expect("retire");
        assert_eq!(retired, std::slice::from_ref(&stale));
        assert!(!stale.exists() && !tombstone.exists());
        assert!(fresh.join("FETCH_HEAD").is_file());
        assert!(foreign.join("FETCH_HEAD").is_file() && incomplete.is_dir() && cache.path().join("a".repeat(64)).is_file());

        assert_eq!(vcs.fetch_revision(cache.path(), stale_repo, "main").await.expect("refetch"), tips[0]);
        let files = vcs.files_at_revision(cache.path(), stale_repo, &tips[0], ".").await.expect("refetched tree");
        assert!(files.contains_key("charter.yaml"));
        assert!(vcs.retire_revision_caches(&cache.path().join("missing"), retention_epoch()).await.expect("absent root").is_empty());
    }

    // Behaviour (run 4 R4-4): a clone that predates a pull request fetches its head and the
    // moved base by ref, then merges them without its working tree: a conflict names its
    // paths, a clean merge is clean, and a head that moved past the asked-for commit is an
    // error, never clean. The clone's branch, working tree and FETCH_HEAD are untouched.
    #[tokio::test]
    async fn a_merge_check_fetches_what_it_lacks_and_reads_conflicts_from_commits() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path();
        let commit = |repo: &str, file: &str, contents: &str, message: &str| {
            std::fs::write(root.join(repo).join(file), contents).expect("write");
            git(&root.join(repo), &["add", file]);
            git(&root.join(repo), &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", message]);
            let output =
                std::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(root.join(repo)).output().expect("rev-parse");
            String::from_utf8(output.stdout).expect("utf8").trim().to_string()
        };
        git(root, &["init", "-q", "-b", "main", "work"]);
        commit("work", "shared.txt", "one\n", "seed");
        git(root, &["clone", "-q", "--bare", "work", "remote.git"]);
        git(root, &["clone", "-q", "remote.git", "clone"]);
        let clone_head = commit("clone", "local.txt", "local\n", "local work in the clone's tree");

        // Two pull requests from the seed, then the base moves under them.
        git(&root.join("work"), &["switch", "-q", "-c", "conflicts"]);
        let conflicting = commit("work", "shared.txt", "theirs\n", "edit shared");
        git(&root.join("work"), &["switch", "-q", "-c", "clean", "main"]);
        let clean = commit("work", "other.txt", "other\n", "edit other");
        git(&root.join("work"), &["switch", "-q", "main"]);
        let base = commit("work", "shared.txt", "ours\n", "base moves");
        git(&root.join("work"), &["push", "-q", "../remote.git", "main", "conflicts:refs/pull/1/head", "clean:refs/pull/2/head"]);

        let clone = root.join("clone");
        let vcs = test_fl(&clone, Arc::new(flotilla_provider_runtime::ProcessCommandRunner), true);
        fn check<'a>(base: &'a str, head: &'a str, head_ref: &'a str) -> MergeTreeCheck<'a> {
            MergeTreeCheck { remote: "origin", base, base_ref: "refs/heads/main", head, head_ref }
        }
        assert_eq!(
            vcs.merge_tree(check(&base, &conflicting, "refs/pull/1/head")).await.expect("conflicting merge"),
            MergeTreeOutcome::Conflicting { paths: vec!["shared.txt".into()] }
        );
        assert_eq!(vcs.merge_tree(check(&base, &clean, "refs/pull/2/head")).await.expect("clean merge"), MergeTreeOutcome::Clean);

        // The head moved on the remote: the asked-for commit is not there to fetch.
        let moved = "0123456789abcdef0123456789abcdef01234567";
        let error = vcs.merge_tree(check(&base, moved, "refs/pull/2/head")).await.expect_err("an absent head is not judged");
        assert!(error.contains("moved"), "{error}");
        // No remote to fetch from: an error, not a guess.
        git(&clone, &["remote", "set-url", "origin", root.join("gone.git").to_str().expect("path")]);
        assert!(vcs.merge_tree(check(&base, moved, "refs/pull/2/head")).await.is_err());

        let output = std::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&clone).output().expect("rev-parse");
        assert_eq!(String::from_utf8(output.stdout).expect("utf8").trim(), clone_head);
        let status = std::process::Command::new("git").args(["status", "--porcelain"]).current_dir(&clone).output().expect("status");
        assert!(status.stdout.is_empty(), "{}", String::from_utf8_lossy(&status.stdout));
        assert!(!clone.join(".git/FETCH_HEAD").exists());
    }

    fn git(cwd: &Path, args: &[&str]) {
        let output = std::process::Command::new("git").args(args).current_dir(cwd).output().expect("spawn git");
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    }

    // Git subprocess boundary: real Git verifies hardlinks, tracking, retries and nested worktrees.
    // Filesystem seam cases cover the two placement outcomes without a second mount or Docker.
    #[tokio::test]
    async fn hardlinked_local_clone_owns_git_and_preserves_subagent_work() {
        local_clone_owns_git_and_preserves_subagent_work(true, false).await;
    }
    #[tokio::test]
    async fn copied_local_clone_owns_git_and_preserves_subagent_work() {
        local_clone_owns_git_and_preserves_subagent_work(false, false).await;
    }
    // Symlink spellings must not turn owned worktrees into outside-directory refusals.
    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_local_clone_can_reclaim_its_owned_worktrees() {
        local_clone_owns_git_and_preserves_subagent_work(true, true).await;
    }
    async fn local_clone_owns_git_and_preserves_subagent_work(same_filesystem: bool, symlinked: bool) {
        struct FilesystemCase {
            same: std::sync::atomic::AtomicBool,
            calls: std::sync::atomic::AtomicUsize,
        }

        #[async_trait]
        impl CommandRunner for FilesystemCase {
            async fn same_filesystem(&self, _source: &Path, _destination: &Path) -> Result<bool, String> {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(self.same.load(std::sync::atomic::Ordering::SeqCst))
            }
            async fn run(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<String, String> {
                flotilla_provider_runtime::ProcessCommandRunner.run(cmd, args, cwd, label).await
            }
            async fn run_output(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<CommandOutput, String> {
                flotilla_provider_runtime::ProcessCommandRunner.run_output(cmd, args, cwd, label).await
            }
            async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
                flotilla_provider_runtime::ProcessCommandRunner.exists(cmd, args).await
            }
        }
        fn read_git(cwd: &Path, args: &[&str]) -> String {
            let result = std::process::Command::new("git").args(args).current_dir(cwd).output().expect("git");
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            String::from_utf8(result.stdout).expect("text").trim().to_string()
        }
        let dir = tempfile::tempdir().expect("directory");
        let remote = dir.path().join("remote");
        std::fs::create_dir(&remote).expect("remote directory");
        git(&remote, &["init", "--bare", "-b", "main"]);
        let writer = dir.path().join("writer");
        git(dir.path(), &["clone", remote.to_str().unwrap(), writer.to_str().unwrap()]);
        git(&writer, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
        git(&writer, &["push", "origin", "main"]);
        let source = dir.path().join("managed");
        git(dir.path(), &["clone", remote.to_str().unwrap(), source.to_str().unwrap()]);
        let old_commit = read_git(&source, &["rev-parse", "HEAD"]);
        git(&source, &["switch", "-c", "source-only"]);
        git(
            &source,
            &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "unpublished source work"],
        );

        git(&writer, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "new base"]);
        git(&writer, &["push", "origin", "main"]);
        let current_base = read_git(&writer, &["rev-parse", "HEAD"]);
        let workspace = dir.path().join("convoy-test");
        #[cfg(unix)]
        if symlinked {
            let physical = dir.path().join("physical");
            std::fs::create_dir(&physical).expect("physical directory");
            std::os::unix::fs::symlink(&physical, &workspace).expect("workspace symlink");
        }
        #[cfg(not(unix))]
        let _ = symlinked;
        let target = workspace.join("vessel");
        let runner = Arc::new(FilesystemCase {
            same: std::sync::atomic::AtomicBool::new(same_filesystem),
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let vcs = test_fl(&source, runner.clone(), true);
        let (result, degraded) = vcs
            .materialise_local_clone(LocalCloneRequest {
                source: source.to_str().unwrap(),
                url: remote.to_str().unwrap(),
                branch: "crew",
                base_ref: Some("main"),
                target: target.to_str().unwrap(),
                intent: LocalCloneIntent::NewBranch,
            })
            .await
            .expect("local clone");
        assert_eq!(result.commit.as_deref(), Some(current_base.as_str()), "fetched origin wins over stale local main");
        assert_eq!(result.provenance, CheckoutBranchProvenance::CreatedForConvoy);
        assert_eq!(degraded.is_some(), !same_filesystem);
        assert!(target.join(".git").is_dir());
        assert!(!target.join(".git/objects/info/alternates").exists());
        assert_eq!(read_git(&target, &["for-each-ref", "--format=%(refname)", "refs/heads"]), "refs/heads/crew");
        assert!(
            read_git(&target, &["for-each-ref", "--format=%(refname)", "refs/remotes/origin/source-only"]).is_empty(),
            "source local heads must not masquerade as published branches"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let object = format!(".git/objects/{}/{}", &old_commit[..2], &old_commit[2..]);
            let original = std::fs::metadata(source.join(&object)).expect("source object");
            let cloned = std::fs::metadata(target.join(&object)).expect("cloned object");
            assert_eq!(original.ino() == cloned.ino(), same_filesystem);
        }
        // Retry must retain the original object mode even if the placement changed,
        // and must not require the original source or make a filesystem probe.
        runner.same.store(!same_filesystem, std::sync::atomic::Ordering::SeqCst);
        let (retry, retry_degraded) = vcs
            .materialise_local_clone(LocalCloneRequest {
                source: "/missing/managed-source",
                url: remote.to_str().unwrap(),
                branch: "crew",
                base_ref: Some("main"),
                target: target.to_str().unwrap(),
                intent: LocalCloneIntent::NewBranch,
            })
            .await
            .expect("retry preserves provenance");
        assert_eq!(retry.provenance, CheckoutBranchProvenance::CreatedForConvoy);
        assert_eq!(retry.commit, result.commit);
        assert_eq!(retry_degraded, degraded);
        assert_eq!(runner.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        runner.same.store(same_filesystem, std::sync::atomic::Ordering::SeqCst);

        assert_eq!(read_git(&target, &["config", "branch.crew.remote"]), "origin");
        assert_eq!(read_git(&target, &["config", "branch.crew.merge"]), "refs/heads/crew");
        assert_eq!(read_git(&target, &["remote", "get-url", "origin"]), remote.to_str().unwrap());
        git(&target, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "published"]);
        git(&target, &["push"]);
        let late = dir.path().join("convoy-test/late");
        let (shared, _) = vcs
            .materialise_local_clone(
                LocalCloneRequest::builder()
                    .source(source.to_str().unwrap())
                    .url(remote.to_str().unwrap())
                    .branch("crew")
                    .base_ref("main")
                    .target(late.to_str().unwrap())
                    .intent(LocalCloneIntent::ShareConvoyBranch)
                    .build(),
            )
            .await
            .expect("late vessel shares its convoy's published branch");
        assert_eq!(shared.provenance, CheckoutBranchProvenance::PreExisting);
        assert_eq!(shared.commit.as_deref(), Some(read_git(&target, &["rev-parse", "HEAD"]).as_str()));
        git(
            &target,
            &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "first vessel advances"],
        );
        git(&target, &["push"]);
        git(&late, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "late vessel diverges"]);
        let rejected = std::process::Command::new("git").arg("push").current_dir(&late).output().expect("late push");
        assert!(!rejected.status.success(), "divergent shared branch push must retain normal Git protection");
        let continued = dir.path().join("convoy-test/continued");
        let (continuation, _) = vcs
            .materialise_local_clone(LocalCloneRequest {
                source: source.to_str().unwrap(),
                url: remote.to_str().unwrap(),
                branch: "crew",
                base_ref: Some("main"),
                target: continued.to_str().unwrap(),
                intent: LocalCloneIntent::ContinueBranch,
            })
            .await
            .expect("continue remote branch in an owned local clone");
        assert_eq!(continuation.provenance, CheckoutBranchProvenance::PreExisting);
        assert_eq!(continuation.commit.as_deref(), Some(read_git(&target, &["rev-parse", "HEAD"]).as_str()));
        let refused = dir.path().join("convoy-test/refused");
        let conflict = vcs
            .materialise_local_clone(LocalCloneRequest {
                source: source.to_str().unwrap(),
                url: remote.to_str().unwrap(),
                branch: "crew",
                base_ref: Some("main"),
                target: refused.to_str().unwrap(),
                intent: LocalCloneIntent::NewBranch,
            })
            .await
            .err()
            .expect("remote branch conflict");
        assert!(conflict.contains("commits beyond base"), "{conflict}");
        assert!(conflict.contains("refs/remotes/origin/crew"), "{conflict}");
        assert!(!refused.exists());
    }

    fn test_fl(cwd: &Path, runner: Arc<dyn CommandRunner>, explicit: bool) -> FlotillaVcs {
        let strategy = GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new(
            flotilla_config::default_checkout_path(),
            Arc::clone(&runner),
        )));
        let mut vcs = FlotillaVcs::new(ExecutionEnvironmentPath::new(cwd), runner, strategy);
        vcs.explicit_checkout = explicit;
        vcs
    }

    // #2873: explicit continuation follows the current remote tip, configures
    // pushes onto that branch, and preserves the branch on retry and teardown.
    #[tokio::test]
    async fn explicit_continuation_tracks_remote_tip_and_pushes() {
        // Process boundary fake: fail upstream setup after real Git creates the locked worktree.
        struct RefuseUpstream;
        #[async_trait]
        impl CommandRunner for RefuseUpstream {
            async fn run(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<String, String> {
                if args.contains(&"--set-upstream-to") {
                    return Err("temporary upstream failure".into());
                }
                flotilla_provider_runtime::ProcessCommandRunner.run(cmd, args, cwd, label).await
            }
            async fn run_output(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<CommandOutput, String> {
                flotilla_provider_runtime::ProcessCommandRunner.run_output(cmd, args, cwd, label).await
            }
            async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
                flotilla_provider_runtime::ProcessCommandRunner.exists(cmd, args).await
            }
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let remote = dir.path().join("remote");
        std::fs::create_dir(&remote).expect("remote dir");
        git(&remote, &["init", "--bare", "-b", "main"]);
        let root = dir.path().join("clone");
        git(dir.path(), &["clone", remote.to_str().expect("remote"), root.to_str().expect("clone")]);
        git(&root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
        git(&root, &["push", "origin", "main"]);
        git(&root, &["switch", "-c", "continued"]);
        git(&root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "old convoy"]);
        git(&root, &["push", "origin", "continued"]);
        git(&root, &["switch", "main"]);
        // Advance the forge after the shared clone's tracking ref was cached.
        let writer = dir.path().join("writer");
        git(dir.path(), &["clone", "--branch", "continued", remote.to_str().expect("remote"), writer.to_str().expect("writer")]);
        git(&writer, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "new remote tip"]);
        git(&writer, &["push"]);
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let vcs = test_fl(&root, runner.clone(), true);
        for fresh in [false, true] {
            let advertised = GitCliBackend::new(&root, &*runner).remote_heads("origin", "refs/heads/continued").await.expect("tip");
            let expected = advertised.split_whitespace().next().expect("remote SHA");
            let target = dir.path().join(if fresh { "fresh" } else { "worktree" });
            let target_str = target.to_str().expect("target");
            if !fresh {
                let failing = test_fl(&root, Arc::new(RefuseUpstream), true);
                assert!(
                    matches!(
                        failing.continue_checkout("continued", target_str, "managed continuation").await,
                        Err(CheckoutMaterialisationError::Protection(_))
                    ),
                    "post-add failures must remain retryable"
                );
                let admin = root.join(".git/worktrees/worktree");
                assert!(admin.join("locked").exists(), "partial creation must remain protected");
                // Preserve crew work across retry while repairing the upstream and registration.
                std::fs::write(target.join("user-work"), "keep me").expect("user work");
            }
            let materialised = if fresh {
                vcs.continue_fresh_clone(remote.to_str().expect("remote"), "continued", target_str).await.expect("continue clone")
            } else {
                vcs.continue_checkout("continued", target_str, "managed continuation").await.expect("continue worktree")
            };
            assert_eq!(materialised.commit.as_deref().map(str::trim), Some(expected.trim()));
            assert_eq!(materialised.provenance, CheckoutBranchProvenance::PreExisting);
            if !fresh {
                assert_eq!(std::fs::read_to_string(target.join("user-work")).expect("preserved work"), "keep me");
                assert!(root.join(".git/worktrees/worktree/locked").exists(), "retry must restore registration protection");
                std::fs::remove_file(target.join("user-work")).expect("remove test work before teardown");
            }

            let backend = GitCliBackend::checkout_root(&target, &*runner);
            assert_eq!(backend.head_upstream().await.expect("upstream").stdout.trim(), "origin/continued");
            git(
                &target,
                &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "replacement crew"],
            );
            git(&target, &["push"]);
            let pushed = backend.head_commit_text().await.expect("pushed tip");
            let remote_tip = backend.remote_heads("origin", "refs/heads/continued").await.expect("remote tip");
            assert!(remote_tip.starts_with(pushed.trim()));
            if !fresh {
                let retry = vcs.continue_checkout("continued", target_str, "managed continuation").await.expect("retry");
                assert_eq!(retry.commit.as_deref(), Some(pushed.trim()));
                assert_eq!(retry.provenance, CheckoutBranchProvenance::PreExisting);
            }
            // Advance the expected tip for the next replacement checkout.
            git(&root, &["fetch", "origin"]);
        }
        let occupied_target = dir.path().join("occupied-replacement");
        assert!(
            vcs.continue_checkout("continued", occupied_target.to_str().expect("path"), "managed").await.is_err(),
            "a physical holder must be preserved"
        );
        assert!(!occupied_target.exists());
        let missing = dir.path().join("missing");
        assert!(vcs.continue_checkout("missing", missing.to_str().expect("path"), "managed").await.is_err());
        assert!(!missing.exists(), "missing remote branch must not create local work");
        let worktree = dir.path().join("worktree");
        assert_eq!(
            vcs.remove_materialised_checkout("continued", worktree.to_str().expect("path"), &TEARDOWN).await.expect("cleanup"),
            CheckoutRemoval::Removed,
            "a continued branch's pushed work needs no archive"
        );
        assert!(GitCliBackend::new(&root, &*runner).ref_exists("refs/heads/continued").await);
        git(&root, &["switch", "continued"]);
        git(&root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "unpushed rescue"]);
        git(&root, &["switch", "main"]);
        let divergent = dir.path().join("divergent");
        let error =
            vcs.continue_checkout("continued", divergent.to_str().expect("path"), "managed").await.err().expect("preserve divergence");
        assert!(error.to_string().contains("commits outside the remote tip"));
        assert!(!divergent.exists());
    }

    // #3340: an unoccupied leftover branch with no commits beyond the base can
    // be adopted, while unique commits and physical worktree holders are kept.
    #[tokio::test]
    async fn leftover_branch_adoption_and_teardown_contract() {
        for behind in [false, true] {
            for unique in [false, true] {
                for occupied in [false, true] {
                    let dir = tempfile::tempdir().expect("tempdir");
                    let root = dir.path();
                    git(root, &["init", "-b", "main"]);
                    git(root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
                    git(root, &["branch", "governor"]);
                    if unique {
                        git(root, &["switch", "governor"]);
                        git(
                            root,
                            &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "unique work"],
                        );
                        git(root, &["switch", "main"]);
                    }
                    if behind {
                        git(
                            root,
                            &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "advance base"],
                        );
                    }
                    if occupied {
                        git(root, &["worktree", "add", root.join("holder").to_str().expect("holder"), "governor"]);
                    }
                    let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
                    let vcs = test_fl(root, runner.clone(), true);
                    let target = root.join("new");
                    let path = target.to_str().expect("path");
                    let result = vcs.materialise_checkout("governor", Some("main"), path, "managed").await;
                    if unique || occupied {
                        let error = result.err().expect("unsafe adoption refuses").to_string();
                        assert!(error.contains("governor"), "{error}");
                        if unique {
                            assert!(error.contains("commits beyond"), "{error}");
                        }
                        assert!(!target.exists());
                    } else {
                        let created = result.expect("adopt leftover branch");
                        assert_eq!(created.provenance, CheckoutBranchProvenance::PreExisting);
                        assert_eq!(
                            vcs.materialise_checkout("governor", Some("main"), path, "managed").await.expect("retry").commit,
                            created.commit
                        );
                        // No remote holds its commits: they are saved.
                        assert!(matches!(
                            vcs.remove_materialised_checkout("governor", path, &TEARDOWN).await.expect("teardown"),
                            CheckoutRemoval::SavedAndRemoved { .. }
                        ));
                    }
                    assert!(
                        GitCliBackend::new(root, &*runner).ref_exists("refs/heads/governor").await,
                        "adopted or refused branches retain ownership"
                    );
                }
            }
        }
    }

    // #3815: every materialisation path adopts remote-only branches with zero
    // commits beyond base, preserving their tip and ownership; advanced refs refuse.
    #[tokio::test]
    async fn remote_only_leftover_materialisation_contract() {
        // Exhaustive small scenario matrix: all strategies, zero/one/two unique
        // commits, and a branch behind base. Real Git is the boundary under test.
        for path in ["worktree", "local", "reference", "fresh"] {
            for ahead in 0..=2 {
                for behind in [false, true] {
                    let dir = tempfile::tempdir().unwrap();
                    let remote = dir.path().join("remote.git");
                    let source = dir.path().join("source");
                    git(dir.path(), &["init", "--bare", "-b", "main", remote.to_str().unwrap()]);
                    git(dir.path(), &["clone", remote.to_str().unwrap(), source.to_str().unwrap()]);
                    let commit = |message: &str| {
                        git(
                            &source,
                            &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", message],
                        )
                    };
                    commit("initial");
                    git(&source, &["branch", "governor"]);
                    if behind {
                        commit("new base");
                    }
                    git(&source, &["push", "origin", "main"]);
                    git(&source, &["switch", "governor"]);
                    for _ in 0..ahead {
                        commit("unique work");
                    }
                    git(&source, &["push", "origin", "governor"]);
                    let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
                    let cli = GitCliBackend::new(&source, &*runner);
                    let tip = cli.resolve_ref("governor").await.unwrap().trim().to_string();
                    git(&source, &["switch", "main"]);
                    git(&source, &["branch", "-D", "governor"]);
                    git(&source, &["update-ref", "-d", "refs/remotes/origin/governor"]);
                    let vcs = if path == "reference" {
                        FlotillaVcs::new(
                            ExecutionEnvironmentPath::new(&source),
                            runner.clone(),
                            GitCheckoutStrategy::ReferenceClone(ReferenceCloneStrategy::new(
                                runner.clone(),
                                ExecutionEnvironmentPath::new(source.join(".git")),
                            )),
                        )
                    } else {
                        test_fl(&source, runner.clone(), true)
                    };
                    let target = dir.path().join("checkout");
                    let target = target.to_str().unwrap();
                    let result: Result<CheckoutMaterialisation, String> = match path {
                        "local" => vcs
                            .materialise_local_clone(LocalCloneRequest {
                                source: source.to_str().unwrap(),
                                url: remote.to_str().unwrap(),
                                branch: "governor",
                                base_ref: Some("main"),
                                target,
                                intent: LocalCloneIntent::NewBranch,
                            })
                            .await
                            .map(|(result, _)| result),
                        "fresh" => vcs.materialise_fresh_clone(remote.to_str().unwrap(), "governor", Some("main"), target).await,
                        _ => vcs.materialise_checkout("governor", Some("main"), target, "managed").await.map_err(|e| e.to_string()),
                    };
                    if ahead == 0 {
                        let result = result.unwrap_or_else(|e| panic!("{path}: {e}"));
                        assert_eq!(result.commit.as_deref(), Some(tip.as_str()), "{path}: keep remote tip");
                        assert_eq!(result.provenance, CheckoutBranchProvenance::PreExisting, "{path}");
                        assert_eq!(
                            GitCliBackend::checkout_root(Path::new(target), &*runner).current_branch().await.unwrap().trim(),
                            "governor"
                        );
                    } else {
                        let error = result.err().expect("advanced branch must refuse");
                        assert!(error.contains(&format!("{ahead} commits beyond base")), "{path}: {error}");
                        assert!(error.contains("refs/remotes/origin/governor"), "{path}: {error}");
                        assert!(!Path::new(target).exists(), "{path}: refusal leaves no checkout");
                        assert!(!Path::new(&format!("{target}.flotilla-clone-partial")).exists(), "{path}: refusal cleans staging");
                    }
                }
            }
        }
    }

    // A cloud provider makes the workspace root that a single repository is
    // cloned into: an empty target directory takes the clone, any other
    // existing non-clone still refuses.
    #[tokio::test]
    async fn fresh_clone_takes_an_empty_target_directory() {
        let dir = tempfile::tempdir().unwrap();
        let remote = dir.path().join("remote.git");
        let source = dir.path().join("source");
        git(dir.path(), &["init", "--bare", "-b", "main", remote.to_str().unwrap()]);
        git(dir.path(), &["clone", remote.to_str().unwrap(), source.to_str().unwrap()]);
        git(&source, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
        git(&source, &["push", "origin", "main"]);
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let vcs = test_fl(&source, runner.clone(), true);
        for occupied in [false, true] {
            let target = dir.path().join(format!("workspace-{occupied}"));
            std::fs::create_dir(&target).unwrap();
            if occupied {
                std::fs::write(target.join("notes"), "kept").unwrap();
            }
            let result = vcs.materialise_fresh_clone(remote.to_str().unwrap(), "convoy", Some("main"), target.to_str().unwrap()).await;
            if occupied {
                let error = result.err().expect("an occupied non-clone refuses");
                assert!(error.contains("not a reusable clone"), "{error}");
                assert!(target.join("notes").exists(), "refusal keeps the directory's contents");
            } else {
                result.expect("an empty directory takes the clone");
                assert_eq!(GitCliBackend::checkout_root(&target, &*runner).current_branch().await.unwrap().trim(), "convoy");
            }
        }
    }

    // A clone that never landed leaves a provider-made workspace root empty, which is removed;
    // a root holding files Git does not know cannot be judged, so it stays and the removal fails.
    #[tokio::test]
    async fn an_empty_clone_target_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let vcs = test_fl(dir.path(), runner, true);
        let target = dir.path().join("workspace");
        std::fs::create_dir(&target).unwrap();
        std::fs::create_dir(dir.path().join("kept")).unwrap();
        std::fs::write(dir.path().join("kept/notes"), "kept").unwrap();
        assert_eq!(vcs.remove_clone(target.to_str().unwrap(), &TEARDOWN).await, Ok(CheckoutRemoval::Removed));
        assert!(!target.exists());
        assert!(vcs.remove_clone(dir.path().join("kept").to_str().unwrap(), &TEARDOWN).await.is_err());
        assert!(dir.path().join("kept/notes").exists());
    }

    // A clone goes with its checkout, so its work that exists nowhere else is saved in the clone
    // that outlives it: its own new and changed files, never its ignored ones, on its HEAD, with
    // every commit its other refs and worktrees hold no remote has, and each nested worktree's
    // own files on its HEAD (#3090), as further parents. With no clone to outlive it, it stays. Once its work is published and
    // clean it goes with nothing saved.
    #[tokio::test]
    async fn an_unpublished_clones_work_is_saved_in_the_clone_that_outlives_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let remote = root.join("remote.git");
        git(&root, &["init", "--bare", "-b", "main", remote.to_str().unwrap()]);
        let target = root.join("workspace");
        git(&root, &["clone", remote.to_str().unwrap(), target.to_str().unwrap()]);
        let commit = |at: &Path, message: &str| {
            git(at, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", message])
        };
        commit(&target, "initial");
        git(&target, &["push", "origin", "main"]);
        std::fs::write(target.join(".gitignore"), "target/\nagents/\n").unwrap();
        git(&target, &["add", ".gitignore"]);
        commit(&target, "ignore build output");
        git(&target, &["push", "origin", "main"]);
        let keeper = root.join("keeper.git");
        git(&root, &["clone", "--bare", remote.to_str().unwrap(), keeper.to_str().unwrap()]);
        let agent = target.join("agents/one");
        git(&target, &["worktree", "add", "--detach", agent.to_str().unwrap(), "HEAD"]);
        commit(&agent, "detached work");
        std::fs::write(agent.join("notes"), "subagent work").unwrap();
        std::fs::create_dir(target.join("target")).unwrap();
        std::fs::write(target.join("target/big.bin"), "build output").unwrap();
        std::fs::write(target.join("draft"), "main work").unwrap();
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let detached = git_text(&agent, &["rev-parse", "HEAD"]);

        let alone = test_fl(&root, Arc::clone(&runner), true);
        assert_eq!(alone.clone_holds_unsaved(target.to_str().unwrap(), None).await, Ok(true));
        assert!(alone.remove_clone(target.to_str().unwrap(), &TEARDOWN).await.is_err(), "nothing outlives it to hold its work");
        assert!(target.join("draft").exists(), "it stays");

        let strategy =
            GitCheckoutStrategy::ReferenceClone(ReferenceCloneStrategy::new(Arc::clone(&runner), ExecutionEnvironmentPath::new(&keeper)));
        let vcs = FlotillaVcs::new(ExecutionEnvironmentPath::new(&root), Arc::clone(&runner), strategy);
        let host = flotilla_provider_runtime::ProcessCommandRunner;
        let keeping = RemovalContext { keeper: Some(SavedWorkKeeper { runner: &host, clone: &keeper }), ..TEARDOWN };
        let CheckoutRemoval::SavedAndRemoved { reference } = vcs.remove_clone(target.to_str().unwrap(), &keeping).await.expect("removal")
        else {
            panic!("unpublished work is saved")
        };
        assert!(!target.exists());
        let kept = |args: &[&str]| {
            let mut command = vec!["--git-dir", keeper.to_str().unwrap()];
            command.extend_from_slice(args);
            std::process::Command::new("git").args(&command).output().unwrap()
        };
        assert_eq!(String::from_utf8(kept(&["show", &format!("{reference}:draft")]).stdout).unwrap(), "main work");
        assert!(!kept(&["cat-file", "-e", &format!("{reference}:target/big.bin")]).status.success(), "ignored output is not work");
        assert!(
            !kept(&["cat-file", "-e", &format!("{reference}:agents/one/notes")]).status.success(),
            "another worktree's files are its own"
        );
        assert!(kept(&["merge-base", "--is-ancestor", &detached, &reference]).status.success(), "the detached commit is kept");
        let parents = String::from_utf8(kept(&["rev-parse", &format!("{reference}^@")]).stdout).unwrap();
        assert!(
            parents.lines().any(|parent| kept(&["show", &format!("{parent}:notes")]).stdout == b"subagent work"),
            "the subagent's work is a commit on its own HEAD: {parents}"
        );

        let published = root.join("published");
        git(&root, &["clone", remote.to_str().unwrap(), published.to_str().unwrap()]);
        std::fs::create_dir(published.join("target")).unwrap();
        // A branch never pushed holds nothing until it has a commit; a stash holds work no branch does.
        git(&published, &["switch", "-c", "unpushed"]);
        let unsaved = || alone.clone_holds_unsaved(published.to_str().unwrap(), None);
        assert_eq!(unsaved().await, Ok(false));
        std::fs::write(published.join(".gitignore"), "target/\n").unwrap();
        git(&published, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "stash"]);
        assert_eq!(unsaved().await, Ok(true));
        git(&published, &["stash", "drop"]);
        assert_eq!(unsaved().await, Ok(false));
        assert_eq!(alone.remove_clone(published.to_str().unwrap(), &TEARDOWN).await, Ok(CheckoutRemoval::Removed));
        assert!(!published.exists());
    }

    // A vessel that dies while its clone is looked at kills the look's Git: that says nothing of the
    // clone, whose unpushed branch is then not taken for none. Nor does a clone that is not found.
    #[tokio::test]
    async fn a_look_at_a_clone_that_is_cut_short_finds_nothing_out() {
        struct KilledAtPeel;
        #[async_trait]
        impl CommandRunner for KilledAtPeel {
            async fn run(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<String, String> {
                flotilla_provider_runtime::ProcessCommandRunner.run(cmd, args, cwd, label).await
            }
            async fn run_output(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<CommandOutput, String> {
                if args.contains(&"--verify") {
                    return Ok(CommandOutput { stdout: String::new(), stderr: String::new(), exit_code: Some(137) });
                }
                flotilla_provider_runtime::ProcessCommandRunner.run_output(cmd, args, cwd, label).await
            }
            async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
                flotilla_provider_runtime::ProcessCommandRunner.exists(cmd, args).await
            }
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let remote = dir.path().join("remote.git");
        git(dir.path(), &["init", "--bare", "-b", "main", remote.to_str().expect("path")]);
        let clone = dir.path().join("clone");
        git(dir.path(), &["clone", remote.to_str().expect("path"), clone.to_str().expect("path")]);
        let commit = |message: &str| {
            git(&clone, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", message])
        };
        commit("initial");
        git(&clone, &["push", "origin", "main"]);
        git(&clone, &["switch", "-c", "side"]);
        commit("unpushed");
        git(&clone, &["switch", "main"]);
        let whole = test_fl(dir.path(), Arc::new(flotilla_provider_runtime::ProcessCommandRunner), true);
        let killed = test_fl(dir.path(), Arc::new(KilledAtPeel), true);
        assert_eq!(whole.clone_holds_unsaved(clone.to_str().expect("path"), None).await, Ok(true));
        killed.clone_holds_unsaved(clone.to_str().expect("path"), None).await.expect_err("cut short");
        whole.clone_holds_unsaved(dir.path().join("none").to_str().expect("path"), None).await.expect_err("not there");
    }

    // #3340: adoption compares with the fetched base, not a stale local main.
    #[tokio::test]
    async fn leftover_branch_adoption_fetches_remote_base() {
        for base_form in ["main", "origin/main", "refs/heads/main", "refs/remotes/origin/main", "commit"] {
            for remote_unique in [false, true] {
                let dir = tempfile::tempdir().expect("tempdir");
                let source = dir.path().join("source");
                let remote = dir.path().join("remote.git");
                std::fs::create_dir(&source).expect("source");
                git(dir.path(), &["init", "--bare", remote.to_str().expect("remote")]);
                git(&source, &["init", "-b", "main"]);
                for message in ["initial", "remote base"] {
                    git(&source, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", message]);
                }
                git(&source, &["remote", "add", "origin", remote.to_str().expect("remote")]);
                git(&source, &["push", "origin", "main"]);
                git(&source, &["branch", "governor"]);
                git(&source, &["reset", "--hard", "HEAD^"]);
                git(&source, &["update-ref", "-d", "refs/remotes/origin/main"]);
                let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
                let vcs = test_fl(&source, runner.clone(), true);
                let commit = GitCliBackend::new(&source, &*runner).resolve_ref("governor").await.expect("governor tip");
                let supplied_base = if base_form == "commit" { commit.trim() } else { base_form };
                if remote_unique {
                    git(&source, &["switch", "-c", "remote-work", "governor"]);
                    git(
                        &source,
                        &[
                            "-c",
                            "user.name=Test",
                            "-c",
                            "user.email=test@example.com",
                            "commit",
                            "--allow-empty",
                            "-m",
                            "remote unique work",
                        ],
                    );
                    git(&source, &["push", "origin", "HEAD:governor"]);
                    git(&source, &["switch", "main"]);
                    git(&source, &["update-ref", "-d", "refs/remotes/origin/governor"]);
                }
                let target = dir.path().join("checkout");
                let result = vcs.materialise_checkout("governor", Some(supplied_base), target.to_str().expect("target"), "managed").await;
                if remote_unique {
                    let error = result.err().expect("remote unique work must refuse adoption").to_string();
                    assert!(error.contains("remote branch governor") && error.contains("commits beyond"), "{error}");
                    assert!(!target.exists());
                } else {
                    let result = result.expect("adopt using the supplied base form");
                    assert_eq!(result.commit.as_deref(), Some(commit.trim()));
                    assert_eq!(result.provenance, CheckoutBranchProvenance::PreExisting);
                }
                assert_eq!(
                    GitCliBackend::new(&source, &*runner).resolve_ref("governor").await.expect("unchanged branch").trim(),
                    commit.trim()
                );
            }
        }
    }

    // Ownership inspection errors must be retryable without deleting the marker;
    // only a verified non-ancestor result may downgrade a branch to unowned.
    #[tokio::test]
    async fn branch_ownership_keeps_marker_when_ancestry_probe_fails() {
        // Git process boundary: inject fatal and signal-style ancestry failures.
        struct AncestryFailure(Option<i32>);
        #[async_trait]
        impl CommandRunner for AncestryFailure {
            async fn run(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<String, String> {
                flotilla_provider_runtime::ProcessCommandRunner.run(cmd, args, cwd, label).await
            }
            async fn run_output(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<CommandOutput, String> {
                if cmd == "git" && args.contains(&"merge-base") {
                    return Ok(CommandOutput { stdout: String::new(), stderr: "ancestry probe unavailable".into(), exit_code: self.0 });
                }
                flotilla_provider_runtime::ProcessCommandRunner.run_output(cmd, args, cwd, label).await
            }
            async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
                flotilla_provider_runtime::ProcessCommandRunner.exists(cmd, args).await
            }
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        git(root, &["init", "-b", "main"]);
        for message in ["initial", "base"] {
            git(root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", message]);
        }
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let vcs = test_fl(root, runner.clone(), true);
        let target = root.join("checkout");
        vcs.materialise_checkout("governor", Some("main"), target.to_str().expect("target"), "managed").await.expect("create");
        git(&target, &["reset", "--hard", "HEAD^"]);
        for code in [Some(128), None] {
            let failing = AncestryFailure(code);
            let error = GitCliBackend::new(root, &failing)
                .branch_ownership("governor", CheckoutSharing::Independent)
                .await
                .expect_err("probe error must propagate");
            assert!(error.contains("ancestry probe unavailable"), "{error}");
            assert!(
                GitCliBackend::new(root, &*runner).ref_exists(&bootstrap_branch_ref("governor")).await,
                "failed inspection must retain ownership"
            );
        }
        assert_eq!(
            GitCliBackend::new(root, &*runner)
                .branch_ownership("governor", CheckoutSharing::Independent)
                .await
                .expect("retry real ancestry"),
            CheckoutOwnership::OwnedAtBase
        );
    }

    // #3340: teardown cleans an untouched convoy-created branch even when the checkout
    // switched branches or its directory disappeared already.
    #[tokio::test]
    async fn teardown_removes_owned_leftover_branches() {
        for rewound in [false, true] {
            for missing in [false, true] {
                for switched in [false, true] {
                    let dir = tempfile::tempdir().expect("tempdir");
                    let root = dir.path();
                    git(root, &["init", "-b", "main"]);
                    git(root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
                    git(root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "base"]);
                    let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
                    let vcs = test_fl(root, runner.clone(), true);
                    let target = root.join("checkout");
                    let path = target.to_str().expect("path");
                    vcs.materialise_checkout("governor", Some("main"), path, "managed").await.expect("materialise");
                    if rewound {
                        git(&target, &["reset", "--hard", "HEAD^"]);
                    }
                    if switched {
                        git(&target, &["switch", "--detach"]);
                    }
                    if missing {
                        std::fs::remove_dir_all(&target).expect("remove checkout out of band");
                    }
                    vcs.remove_materialised_checkout("governor", path, &TEARDOWN).await.expect("teardown");
                    let cli = GitCliBackend::new(root, &*runner);
                    assert!(!cli.ref_exists("refs/heads/governor").await, "untouched owned branch must be deleted");
                    assert!(!cli.ref_exists(&bootstrap_branch_ref("governor")).await, "ownership marker must be deleted");
                    assert!(!target.exists());
                    assert_eq!(
                        vcs.remove_materialised_checkout("governor", path, &TEARDOWN).await.expect("repeat"),
                        CheckoutRemoval::Removed
                    );
                }
            }
        }
    }

    // #3340: removing a checkout keeps a branch with unique commits, one it did not make, or one
    // another worktree holds; its saved work holds the checkout's commits.
    #[tokio::test]
    async fn teardown_keeps_branches_it_may_not_delete() {
        for unique in [false, true] {
            for owned in [false, true] {
                for elsewhere in [false, true] {
                    if !unique && owned && !elsewhere {
                        continue;
                    }
                    let dir = tempfile::tempdir().expect("tempdir");
                    let root = dir.path();
                    git(root, &["init", "-b", "main"]);
                    git(root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
                    let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
                    let vcs = test_fl(root, runner.clone(), true);
                    let target = root.join("checkout");
                    let path = target.to_str().expect("path");
                    vcs.materialise_checkout("governor", Some("main"), path, "managed").await.expect("create");
                    if !owned {
                        git(root, &["update-ref", "-d", &bootstrap_branch_ref("governor")]);
                    }
                    if unique {
                        git(
                            &target,
                            &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "unique work"],
                        );
                    }
                    if elsewhere {
                        git(root, &["worktree", "add", "--force", root.join("holder").to_str().expect("holder"), "governor"]);
                    }
                    // No remote holds its commits and it has no loose files: they are saved at its HEAD.
                    let head = git_text(&target, &["rev-parse", "HEAD"]);
                    let result = vcs.remove_materialised_checkout("governor", path, &TEARDOWN).await.expect("remove");
                    let CheckoutRemoval::SavedAndRemoved { reference } = result else { panic!("saved work expected") };
                    assert_eq!(git_text(root, &["rev-parse", &reference]), head);
                    assert!(GitCliBackend::new(root, &*runner).ref_exists("refs/heads/governor").await);
                    assert!(!target.exists());
                }
            }
        }
    }

    // #2698/#3340: unique commits on an existing branch are never adopted,
    // whether unoccupied or held by another worktree.
    #[tokio::test]
    async fn convoy_checkout_refuses_reused_branch() {
        for occupied in [false, true] {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path();
            git(root, &["init", "-b", "main"]);
            git(root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
            git(root, &["switch", "-c", "reused"]);
            git(root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "old convoy tip"]);
            git(root, &["switch", "main"]);
            if occupied {
                git(root, &["worktree", "add", root.join("old").to_str().expect("old path"), "reused"]);
            }
            let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
            let vcs = test_fl(root, runner, true);
            let target = root.join("new");
            let error = vcs
                .materialise_checkout("reused", Some("main"), target.to_str().expect("target"), "flotilla-managed: convoy/new")
                .await
                .err()
                .expect("existing branch must be refused");
            assert!(error.to_string().contains("reused"), "conflict must name the branch: {error}");
            assert!(!target.exists(), "refusal must not create a checkout");
        }
    }

    // New Checkouts refuse reused branch names even without a base, but detached
    // snapshots of HEAD or a commit do not adopt a branch and remain supported.
    #[tokio::test]
    async fn detached_checkout_supports_commits_without_reusing_branches() {
        let dir = tempfile::tempdir().expect("tempdir");
        git(dir.path(), &["init", "-b", "main"]);
        git(dir.path(), &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
        let runner = flotilla_provider_runtime::ProcessCommandRunner;
        let backend = GitCliBackend::new(dir.path(), &runner);
        let commit = backend.head_commit_text().await.expect("commit");
        for (index, branch) in ["HEAD", commit.trim()].into_iter().enumerate() {
            let target = dir.path().join(format!("detached-{index}"));
            let result = backend
                .create_worktree(branch, None, target.to_str().expect("path"), "managed detached snapshot")
                .await
                .expect("detached snapshot");
            assert_eq!(result.provenance, CheckoutBranchProvenance::PreExisting);
            let detached = GitCliBackend::checkout_root(&target, &runner);
            assert!(detached.current_branch().await.is_err(), "detached snapshot has no symbolic branch");
            assert_eq!(detached.head_commit_text().await.expect("snapshot commit").trim(), commit.trim());
        }
        assert!(backend
            .create_worktree("main", None, dir.path().join("reused").to_str().expect("path"), "managed")
            .await
            .err()
            .expect("branch reuse")
            .contains("main"));
        backend.update_ref("refs/remotes/origin/stale", commit.trim()).await.expect("stale tracking ref");
        let error = backend
            .create_worktree("stale", Some("main"), dir.path().join("stale").to_str().expect("path"), "managed")
            .await
            .err()
            .expect("stale ref refusal");
        assert!(error.contains("refs/remotes/origin/stale") && error.contains("possibly stale"), "{error}");
    }

    #[tokio::test]
    async fn untouched_sibling_checkouts_compare_with_remote_main_when_host_clones_are_stale() {
        let temp = tempfile::tempdir().expect("create tempdir");
        for repository in ["first", "second"] {
            let root = temp.path().join(repository);
            std::fs::create_dir(&root).expect("create repository root");
            let remote = root.join("remote.git");
            let source = root.join("source");
            let host_clone = root.join("host-clone");
            git(&root, &["init", "--bare", remote.to_str().expect("remote path")]);
            std::fs::create_dir(&source).expect("create source");
            git(&source, &["init", "-b", "main"]);
            git(&source, &["config", "user.email", "test@example.com"]);
            git(&source, &["config", "user.name", "Test"]);
            std::fs::write(source.join("README.md"), "initial\n").expect("write initial file");
            git(&source, &["add", "README.md"]);
            git(&source, &["commit", "-m", "initial"]);
            git(&source, &["remote", "add", "origin", remote.to_str().expect("remote path")]);
            git(&source, &["push", "origin", "main"]);
            git(&root, &["clone", "-b", "main", remote.to_str().expect("remote path"), host_clone.to_str().expect("clone path")]);
            std::fs::write(source.join("README.md"), "advanced\n").expect("advance source");
            git(&source, &["commit", "-am", "advance remote main"]);
            git(&source, &["push", "origin", "main"]);
            git(&host_clone, &["fetch", "origin", "main"]);
            git(
                &host_clone,
                &["worktree", "add", "-b", "untouched", root.join("checkout").to_str().expect("checkout path"), "origin/main"],
            );

            let checkout = root.join("checkout");
            let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
            let vcs = test_fl(&checkout, runner, true);
            assert_eq!(vcs.commits_beyond_base(Some("main")).await.expect("compare against remote main"), ("origin/main".to_string(), 0));
        }
    }

    #[tokio::test]
    async fn local_only_checkout_compares_with_local_base() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let repo = temp.path();
        git(repo, &["init", "-b", "main"]);
        git(repo, &["config", "user.email", "test@example.com"]);
        git(repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("README.md"), "initial\n").expect("write initial file");
        git(repo, &["add", "README.md"]);
        git(repo, &["commit", "-m", "initial"]);
        git(repo, &["switch", "-c", "untouched"]);

        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let vcs = test_fl(repo, runner, true);
        assert_eq!(vcs.commits_beyond_base(Some("main")).await.expect("compare local-only base"), ("main".to_string(), 0));
        assert_eq!(
            vcs.commits_beyond_base(Some("refs/heads/main")).await.expect("compare explicit local ref"),
            ("refs/heads/main".to_string(), 0)
        );
    }

    #[tokio::test]
    async fn explicit_remote_base_is_used_without_rewriting() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let repo = temp.path();
        git(repo, &["init", "-b", "main"]);
        git(repo, &["config", "user.email", "test@example.com"]);
        git(repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("README.md"), "initial\n").expect("write initial file");
        git(repo, &["add", "README.md"]);
        git(repo, &["commit", "-m", "initial"]);
        git(repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);

        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let vcs = test_fl(repo, runner, true);
        assert_eq!(
            vcs.commits_beyond_base(Some("origin/main")).await.expect("compare explicit remote base"),
            ("origin/main".to_string(), 0)
        );
        assert_eq!(
            vcs.commits_beyond_base(Some("refs/remotes/origin/main")).await.expect("compare explicit remote ref"),
            ("refs/remotes/origin/main".to_string(), 0)
        );
    }

    #[tokio::test]
    async fn missing_tracking_ref_with_origin_does_not_fall_back_to_local_base() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let repo = temp.path();
        git(repo, &["init", "-b", "main"]);
        git(repo, &["config", "user.email", "test@example.com"]);
        git(repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("README.md"), "initial\n").expect("write initial file");
        git(repo, &["add", "README.md"]);
        git(repo, &["commit", "-m", "initial"]);
        git(repo, &["remote", "add", "origin", "https://example.com/repo.git"]);

        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let vcs = test_fl(repo, runner, true);
        assert!(vcs.commits_beyond_base(Some("main")).await.is_err());
    }

    #[tokio::test]
    async fn checkout_scoped_status_contract() {
        let live = if replay::is_live() {
            let dir = tempfile::tempdir().expect("tempdir");
            let repo = dir.path().to_path_buf();
            git(&repo, &["init", "-b", "main"]);
            git(&repo, &["config", "user.email", "test@example.com"]);
            git(&repo, &["config", "user.name", "Test"]);
            std::fs::write(repo.join("README.md"), "initial\n").expect("write tracked file");
            git(&repo, &["add", "README.md"]);
            git(&repo, &["commit", "-m", "initial"]);
            std::fs::write(repo.join(".gitignore"), "*.ignored\n").expect("write ignore file");
            std::fs::write(repo.join("draft.ignored"), "ignored\n").expect("write ignored file");
            Some((dir, repo))
        } else {
            None
        };
        let repo = live.as_ref().map(|(_, repo)| repo.clone()).unwrap_or_else(|| PathBuf::from("/test/repo"));
        let mut masks = replay::Masks::new();
        masks.add(repo.to_str().expect("utf8 repo path"), "{repo}");
        let session = replay::test_session(&fixture_path("vcs", "git_cli_status.yaml"), masks);
        let runner = replay::test_runner(&session);
        let vcs = GitCliBackend::new(&repo, &*runner);

        let status = vcs.working_tree_status(true).await.expect("status");
        assert!(status.success());
        assert!(status.stdout.contains("draft.ignored"));
        session.finish();
    }

    #[tokio::test]
    async fn clean_contract_filters_briefs_and_scans_embedded_repositories() {
        let live = if replay::is_live() {
            let dir = tempfile::tempdir().expect("tempdir");
            let repo = dir.path().to_path_buf();
            git(&repo, &["init", "-b", "main"]);
            git(&repo, &["config", "user.email", "test@example.com"]);
            git(&repo, &["config", "user.name", "Test"]);
            std::fs::create_dir_all(repo.join(".flotilla/briefs")).expect("brief dir");
            std::fs::write(repo.join(".flotilla/config"), "tracked\n").expect("tracked config");
            std::fs::write(repo.join(".gitignore"), "embedded/\n").expect("ignore embedded repo");
            git(&repo, &["add", ".flotilla/config", ".gitignore"]);
            git(&repo, &["commit", "-m", "initial"]);
            std::fs::write(repo.join(".flotilla/briefs/coder.md"), "generated\n").expect("write brief");
            Some((dir, repo))
        } else {
            None
        };
        let repo = live.as_ref().map(|(_, repo)| repo.clone()).unwrap_or_else(|| PathBuf::from("/test/repo"));
        let mut masks = replay::Masks::new();
        masks.add(repo.to_str().expect("utf8 repo path"), "{repo}");
        let session = replay::test_session(&fixture_path("vcs", "git_cli_clean_embedded.yaml"), masks);
        let runner = replay::test_runner(&session);
        let vcs = test_fl(&repo, runner.clone(), false);

        assert_eq!(vcs.is_clean().await, VcsCheck::True(Vec::new()));
        if live.is_some() {
            let embedded = repo.join("embedded");
            std::fs::create_dir(&embedded).expect("embedded dir");
            git(&embedded, &["init", "-b", "main"]);
            git(&embedded, &["config", "user.email", "test@example.com"]);
            git(&embedded, &["config", "user.name", "Test"]);
            std::fs::write(embedded.join("work.txt"), "local\n").expect("embedded file");
            git(&embedded, &["add", "work.txt"]);
            git(&embedded, &["commit", "-m", "local work"]);
        }
        match vcs.is_clean().await {
            VcsCheck::False(details) => assert!(details.iter().any(|detail| detail.contains("embedded repository embedded/"))),
            other => panic!("embedded local commit must make checkout dirty: {other:?}"),
        }
        session.finish();
    }

    #[tokio::test]
    async fn unpushed_contract_judges_the_branch_on_origin_and_merged_head() {
        let live = if replay::is_live() {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path().to_path_buf();
            let remote = root.join("remote.git");
            let repo = root.join("repo");
            git(&root, &["init", "--bare", remote.to_str().expect("remote path")]);
            std::fs::create_dir(&repo).expect("repo dir");
            git(&repo, &["init", "-b", "main"]);
            git(&repo, &["config", "user.email", "test@example.com"]);
            git(&repo, &["config", "user.name", "Test"]);
            std::fs::write(repo.join("README.md"), "initial\n").expect("initial file");
            git(&repo, &["add", "README.md"]);
            git(&repo, &["commit", "-m", "initial"]);
            git(&repo, &["remote", "add", "origin", remote.to_str().expect("remote path")]);
            git(&repo, &["push", "origin", "main"]);
            git(&repo, &["fetch", "origin", "main"]);
            Some((dir, repo))
        } else {
            None
        };
        let repo = live.as_ref().map(|(_, repo)| repo.clone()).unwrap_or_else(|| PathBuf::from("/test/repo"));
        let mut masks = replay::Masks::new();
        masks.add(repo.to_str().expect("utf8 repo path"), "{repo}");
        let session = replay::test_session(&fixture_path("vcs", "git_cli_unpushed.yaml"), masks);
        let runner = replay::test_runner(&session);
        let vcs = test_fl(&repo, runner.clone(), false);

        assert_eq!(vcs.unpushed_commits(None).await, VcsCheck::True(Vec::new()));
        if live.is_some() {
            std::fs::write(repo.join("local.txt"), "local\n").expect("local file");
            git(&repo, &["add", "local.txt"]);
            git(&repo, &["commit", "-m", "local"]);
        }
        assert_eq!(vcs.unpushed_commits(None).await, VcsCheck::False(vec!["1 unpushed commit".to_string()]));
        if live.is_some() {
            git(&repo, &["branch", "--set-upstream-to", "origin/main"]);
        }
        assert_eq!(vcs.unpushed_commits(None).await, VcsCheck::False(vec!["1 unpushed commit".to_string()]));
        match vcs.unpushed_commits(Some("HEAD")).await {
            VcsCheck::True(details) => assert_eq!(details.len(), 1),
            other => panic!("merged head must short-circuit upstream state: {other:?}"),
        }
        // A branch made from origin/main and tracking it is judged against its own name on
        // origin: unpushed while that is absent, pushed once it holds the head, though the head
        // stays ahead of the main it tracks.
        if live.is_some() {
            git(&repo, &["switch", "--track", "-c", "feature", "origin/main"]);
            std::fs::write(repo.join("feature.txt"), "feature\n").expect("feature file");
            git(&repo, &["add", "feature.txt"]);
            git(&repo, &["commit", "-m", "feature"]);
        }
        assert_eq!(
            vcs.unpushed_commits(None).await,
            VcsCheck::False(vec!["origin/feature does not exist: the branch is not pushed".to_string()])
        );
        if live.is_some() {
            git(&repo, &["push", "origin", "feature"]);
        }
        assert_eq!(vcs.unpushed_commits(None).await, VcsCheck::True(Vec::new()));
        session.finish();
    }

    #[tokio::test]
    async fn worktree_and_ref_contract_preserves_controller_options() {
        let live = if replay::is_live() {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path().to_path_buf();
            let remote = root.join("remote.git");
            let repo = root.join("repo");
            git(&root, &["init", "--bare", remote.to_str().expect("remote path")]);
            std::fs::create_dir(&repo).expect("repo dir");
            git(&repo, &["init", "-b", "main"]);
            git(&repo, &["config", "user.email", "test@example.com"]);
            git(&repo, &["config", "user.name", "Test"]);
            std::fs::write(repo.join("README.md"), "initial\n").expect("initial file");
            git(&repo, &["add", "README.md"]);
            git(&repo, &["commit", "-m", "initial"]);
            git(&repo, &["remote", "add", "origin", remote.to_str().expect("remote path")]);
            git(&repo, &["push", "origin", "main"]);
            git(&repo, &["switch", "-c", "feature/remote"]);
            std::fs::write(repo.join("feature.txt"), "remote\n").expect("feature file");
            git(&repo, &["add", "feature.txt"]);
            git(&repo, &["commit", "-m", "remote feature"]);
            git(&repo, &["push", "origin", "feature/remote"]);
            git(&repo, &["switch", "main"]);
            git(&repo, &["branch", "-D", "feature/remote"]);
            Some((dir, root))
        } else {
            None
        };
        let root = live.as_ref().map(|(_, root)| root.clone()).unwrap_or_else(|| PathBuf::from("/test"));
        let repo = root.join("repo");
        let new_worktree = root.join("new-worktree");
        let tracked_worktree = root.join("tracked-worktree");
        let detached_worktree = root.join("detached-worktree");
        let mut masks = replay::Masks::new();
        masks.add(root.to_str().expect("utf8 root"), "{root}");
        let session = replay::test_session(&fixture_path("vcs", "git_cli_worktree_ref.yaml"), masks);
        let runner = replay::test_runner(&session);
        let vcs = GitCliBackend::explicit_checkout(&repo, &*runner);

        assert!(vcs.ref_exists("refs/heads/main").await);
        assert!(!vcs.remote_url("origin").await.expect("origin URL").trim().is_empty());
        assert!(!vcs.remote_heads("origin", "refs/heads/feature/remote").await.expect("remote heads").trim().is_empty());
        vcs.fetch("origin", "+main:refs/remotes/origin/main").await.expect("force fetch base");
        vcs.worktree_add(WorktreeAdd::NewBranch {
            target: new_worktree.to_str().expect("new worktree path"),
            branch: "convoy/new",
            base: "origin/main",
        })
        .await
        .expect("add convoy worktree");
        let commit = GitCliBackend::explicit_checkout(&new_worktree, &*runner).head_commit_text().await.expect("worktree HEAD");
        vcs.update_ref("refs/flotilla/bootstrap/convoy/new", commit.trim()).await.expect("bootstrap ref");
        assert!(vcs.read_ref("refs/flotilla/bootstrap/convoy/new").await.expect("read bootstrap ref").success());
        assert!(vcs.worktree_list().await.expect("worktree list").contains("convoy/new"));
        if live.is_some() {
            std::fs::remove_dir_all(&new_worktree).expect("remove worktree");
        }
        vcs.worktree_prune().await.expect("prune worktree");
        vcs.delete_branch("convoy/new").await.expect("delete owned branch");
        vcs.delete_ref("refs/flotilla/bootstrap/convoy/new").await.expect("delete bootstrap ref");
        vcs.worktree_add(WorktreeAdd::TrackingRemote {
            target: tracked_worktree.to_str().expect("tracked path"),
            branch: "feature/remote",
        })
        .await
        .expect("track remote worktree");
        vcs.worktree_add(WorktreeAdd::Detached { target: detached_worktree.to_str().expect("detached path"), branch: "main" })
            .await
            .expect("detached worktree");
        session.finish();
    }

    // Base providers discover enclosing repositories from subdirectories and accept bare
    // repositories, while exact target addressing rejects both. This matrix
    // covers directory roots, linked .git files, subdirectories, and nested bare repositories
    // using real Git because its discovery behavior is the contract.
    #[tokio::test]
    async fn base_repository_discovery_and_exact_checkout_roots_have_distinct_contracts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        git(root, &["init", "-b", "main"]);
        git(root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
        let subdir = root.join("subdir");
        std::fs::create_dir(&subdir).expect("subdirectory");
        let bare = root.join("bare.git");
        git(root, &["clone", "--bare", ".", bare.to_str().expect("bare path")]);
        let linked = root.join("linked");
        git(root, &["worktree", "add", "-b", "linked", linked.to_str().expect("linked path")]);
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        for (path, branch, exact) in
            [(root, "main", true), (linked.as_path(), "linked", true), (subdir.as_path(), "main", false), (bare.as_path(), "main", false)]
        {
            for explicit in [false, true] {
                let provider = test_fl(path, Arc::clone(&runner), explicit);
                assert_eq!(provider.current_branch().await.expect("provider discovery").trim(), branch);
                assert_eq!(provider.controller_cli().current_branch().await.expect("controller discovery").trim(), branch);
            }
            let target_branch = GitCliBackend::checkout_root(path, &*runner).current_branch().await;
            if exact {
                assert_eq!(target_branch.expect("exact checkout").trim(), branch);
            } else {
                assert!(target_branch.is_err(), "exact addressing must not discover {path:?}");
            }
        }
    }

    // #4202: a registration whose worktree is gone, which git would prune, is no checkout; the main and
    // the other linked worktree are.
    #[tokio::test]
    async fn a_prunable_registration_is_no_checkout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("physical directory").join("repo");
        std::fs::create_dir(&root).expect("repository");
        git(&root, &["init", "-b", "main"]);
        git(&root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
        for branch in ["kept", "gone"] {
            git(&root, &["worktree", "add", "-b", branch, &format!("../{branch}")]);
        }
        std::fs::remove_dir_all(root.with_file_name("gone")).expect("remove the worktree behind git's back");
        let runner = flotilla_provider_runtime::ProcessCommandRunner;
        let checkouts = GitCliBackend::new(&root, &runner).enumerate_checkouts().await.expect("checkouts");
        let named = checkouts.iter().map(|checkout| (checkout.git_ref.as_str(), checkout.is_main)).collect::<Vec<_>>();
        assert_eq!(named, [("main", true), ("kept", false)]);
    }

    // Reusing a reference-clone target requires its own .git entry; a missing
    // entry beneath a valid enclosing repository must never adopt the parent's branch.
    #[tokio::test]
    async fn reference_clone_materialisation_rejects_missing_git_entry_under_enclosing_repository() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        git(root, &["init", "-b", "main"]);
        git(root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
        let target = root.join("stale-target");
        std::fs::create_dir(&target).expect("stale target");
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let strategy = GitCheckoutStrategy::ReferenceClone(ReferenceCloneStrategy::new(
            Arc::clone(&runner),
            ExecutionEnvironmentPath::new(root.join(".git")),
        ));
        let provider = FlotillaVcs::new(ExecutionEnvironmentPath::new(root), runner, strategy);
        assert!(provider
            .materialise_checkout("main", None, target.to_str().expect("target path"), "flotilla-managed: convoy/main")
            .await
            .is_err());
        assert!(!target.join(".git").exists(), "failed adoption must leave the target untouched");
        assert_eq!(provider.current_branch().await.expect("parent branch").trim(), "main");
    }

    // A failure after checkout creation must remove the incomplete reference
    // clone, including failures reading HEAD or recording bootstrap ownership.
    #[tokio::test]
    async fn reference_clone_materialisation_cleans_finalisation_failures() {
        // Git process boundary: fail each finalisation command; all other Git
        // and filesystem operations run against a real local remote.
        struct FailFinalisation(&'static str);
        #[async_trait]
        impl CommandRunner for FailFinalisation {
            async fn run(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<String, String> {
                if cmd == "git"
                    && ((self.0 == "head" && args.ends_with(&["rev-parse", "HEAD"]))
                        || (self.0 == "bootstrap" && args.contains(&"update-ref")))
                {
                    return Err(format!("injected {} failure", self.0));
                }
                flotilla_provider_runtime::ProcessCommandRunner.run(cmd, args, cwd, label).await
            }
            async fn run_output(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<CommandOutput, String> {
                flotilla_provider_runtime::ProcessCommandRunner.run_output(cmd, args, cwd, label).await
            }
            async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
                flotilla_provider_runtime::ProcessCommandRunner.exists(cmd, args).await
            }
        }
        for step in ["head", "bootstrap"] {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("source");
            let remote = dir.path().join("remote.git");
            let target = dir.path().join("checkout");
            git(dir.path(), &["init", "--bare", "-b", "main", remote.to_str().unwrap()]);
            git(dir.path(), &["clone", remote.to_str().unwrap(), source.to_str().unwrap()]);
            git(&source, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "base"]);
            git(&source, &["push", "origin", "main"]);
            let strategy =
                ReferenceCloneStrategy::new(Arc::new(FailFinalisation(step)), ExecutionEnvironmentPath::new(source.join(".git")));
            let error =
                strategy.materialise_checkout("crew", Some("main"), target.to_str().unwrap()).await.err().expect("injected failure");
            assert!(error.contains(&format!("injected {step} failure")), "{error}");
            assert!(!target.exists(), "{step}: incomplete checkout must be cleaned");
        }
    }

    // A reference clone goes with its checkout; its work is saved in the reference that stays.
    #[tokio::test]
    async fn reference_clone_teardown_saves_dirty_work_in_the_reference() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let remote = root.join("remote.git");
        let source = root.join("source");
        let target = root.join("clone");
        git(root, &["init", "--bare", remote.to_str().expect("remote path")]);
        std::fs::create_dir(&source).expect("source directory");
        git(&source, &["init", "-b", "main"]);
        git(&source, &["config", "user.email", "test@example.com"]);
        git(&source, &["config", "user.name", "Test"]);
        std::fs::write(source.join("README.md"), "initial\n").expect("initial file");
        git(&source, &["add", "README.md"]);
        git(&source, &["commit", "-m", "initial"]);
        git(&source, &["remote", "add", "origin", remote.to_str().expect("remote path")]);
        git(&source, &["push", "origin", "main"]);

        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let strategy = GitCheckoutStrategy::ReferenceClone(ReferenceCloneStrategy::new(
            Arc::clone(&runner),
            ExecutionEnvironmentPath::new(source.join(".git")),
        ));
        let vcs = FlotillaVcs::new(ExecutionEnvironmentPath::new(&source), runner, strategy);
        let target = target.to_str().expect("target path");
        let materialised = vcs
            .materialise_checkout("feature/new", Some("main"), target, "flotilla-managed: convoy/new")
            .await
            .expect("reference clone materialised");
        assert_eq!(materialised.provenance, CheckoutBranchProvenance::CreatedForConvoy);
        let dirty_file = Path::new(target).join("untracked.txt");
        std::fs::write(&dirty_file, "keep me\n").expect("dirty file");
        let host = flotilla_provider_runtime::ProcessCommandRunner;
        let reference_dir = source.join(".git");
        let keeping = RemovalContext { keeper: Some(SavedWorkKeeper { runner: &host, clone: &reference_dir }), ..TEARDOWN };
        let CheckoutRemoval::SavedAndRemoved { reference } =
            vcs.remove_materialised_checkout("feature/new", target, &keeping).await.expect("save dirty clone")
        else {
            panic!("a dirty clone's work is saved")
        };
        // The reference clone outlives the clone it lent its objects to.
        assert_eq!(git_text(&source, &["show", &format!("{reference}:untracked.txt")]), "keep me");
        assert!(!Path::new(target).exists());
        assert_eq!(vcs.remove_materialised_checkout("feature/new", target, &TEARDOWN).await.expect("gone"), CheckoutRemoval::Removed);
    }

    // An environment mounts its reference clone read-only (#5098): a reference clone's work is
    // carried out of the environment into the host clone behind that mount, which keeps it, and
    // the checkout goes, however many environments of the repository are removed at once.
    #[tokio::test]
    async fn a_reference_clones_work_is_kept_by_the_host_clone_behind_a_read_only_mount() {
        // Process boundary fake: the environment's runner, which cannot write the reference.
        struct ReadOnlyReference {
            reference: String,
        }
        #[async_trait]
        impl CommandRunner for ReadOnlyReference {
            async fn run(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<String, String> {
                let output = self.run_output(cmd, args, cwd, label).await?;
                if output.success() {
                    Ok(output.stdout)
                } else {
                    Err(output.stderr)
                }
            }
            async fn run_output(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<CommandOutput, String> {
                let writes = ["fetch", "update-ref", "commit-tree", "write-tree"].iter().any(|write| args.contains(write));
                if writes && args.contains(&self.reference.as_str()) {
                    return Err(format!("{cmd}: {}: Read-only file system", self.reference));
                }
                flotilla_provider_runtime::ProcessCommandRunner.run_output(cmd, args, cwd, label).await
            }
            async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
                flotilla_provider_runtime::ProcessCommandRunner.exists(cmd, args).await
            }
            async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
                flotilla_provider_runtime::ProcessCommandRunner.write_file(path, content).await
            }
            async fn read_file_to(&self, source: &Path, destination: &Path) -> Result<(), String> {
                std::fs::copy(source, destination).map(|_| ()).map_err(|error| error.to_string())
            }
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let remote = dir.path().join("remote.git");
        let source = dir.path().join("source");
        git(dir.path(), &["init", "--bare", remote.to_str().expect("remote path")]);
        std::fs::create_dir(&source).expect("source directory");
        git(&source, &["init", "-b", "main"]);
        commit(&source, "initial");
        git(&source, &["remote", "add", "origin", remote.to_str().expect("remote path")]);
        git(&source, &["push", "origin", "main"]);
        let reference_dir = source.join(".git");
        let environment: Arc<dyn CommandRunner> =
            Arc::new(ReadOnlyReference { reference: reference_dir.to_str().expect("reference path").to_owned() });
        let strategy = GitCheckoutStrategy::ReferenceClone(ReferenceCloneStrategy::new(
            Arc::clone(&environment),
            ExecutionEnvironmentPath::new(&reference_dir),
        ));
        let vcs = FlotillaVcs::new(ExecutionEnvironmentPath::new(&source), Arc::clone(&environment), strategy);
        // Two crews of one repository, each in its own environment over the same reference.
        let crews = ["work", "aide"].map(|crew| {
            let target = dir.path().join(format!("environment-{crew}"));
            (crew, format!("feature/{crew}"), target.to_str().expect("target path").to_owned())
        });
        for (crew, branch, target) in &crews {
            vcs.materialise_checkout(branch, Some("main"), target, "flotilla-managed: convoy").await.expect("reference clone");
            let target = Path::new(target);
            std::fs::write(target.join("unpushed.txt"), format!("{crew}'s unpushed commit\n")).expect("unpushed file");
            git(target, &["add", "unpushed.txt"]);
            commit(target, "unpushed");
            std::fs::write(target.join("untracked.txt"), format!("{crew}'s work\n")).expect("dirty file");
        }
        let objects_before = objects(&source);

        // Without a keeper the work has nowhere to go, and the clone stays.
        let (_, branch, target) = &crews[0];
        let refused = vcs.remove_materialised_checkout(branch, target, &TEARDOWN).await.expect_err("nowhere to keep it");
        assert!(refused.contains("no clone outlives it"), "{refused}");
        assert!(Path::new(target).exists());

        // Both are removed at once, into the one host clone that keeps both.
        let host = flotilla_provider_runtime::ProcessCommandRunner;
        // It is named by its Git directory, as a reference mount's host path is, or by its root, as a
        // managed clone is (#5106).
        let keepers = [&reference_dir, &source].map(|clone| SavedWorkKeeper { runner: &host, clone });
        let context = |index: usize| RemovalContext { checkout: crews[index].0, keeper: Some(keepers[index]), ..TEARDOWN };
        let contexts = [context(0), context(1)];
        let (first, second) = tokio::join!(
            vcs.remove_materialised_checkout(&crews[0].1, &crews[0].2, &contexts[0]),
            vcs.remove_materialised_checkout(&crews[1].1, &crews[1].2, &contexts[1]),
        );
        for ((crew, _, target), removed) in crews.iter().zip([first, second]) {
            let CheckoutRemoval::SavedAndRemoved { reference } = removed.expect("kept by the host clone") else {
                panic!("{crew}'s work is saved")
            };
            assert!(!Path::new(target).exists());
            assert_eq!(git_text(&source, &["show", &format!("{reference}:untracked.txt")]), format!("{crew}'s work"));
            assert_eq!(git_text(&source, &["show", &format!("{reference}:unpushed.txt")]), format!("{crew}'s unpushed commit"));
        }
        assert!(
            objects(&source).is_superset(&objects_before) && objects(&source).len() > objects_before.len(),
            "the commits the host clone lacked were carried into it"
        );
        let leftovers = std::fs::read_dir(&reference_dir)
            .expect("reference")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains("flotilla-removal"))
            .count();
        assert_eq!(leftovers, 0, "the carried bundles are removed");
    }

    // Builds and tests leave directories without an owner write bit inside a checkout; releasing
    // it must still remove the tree.
    #[tokio::test]
    async fn checkout_removal_deletes_read_only_directories() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let remote = root.join("remote.git");
        let source = root.join("source");
        let target = root.join("clone");
        git(root, &["init", "--bare", remote.to_str().expect("remote path")]);
        std::fs::create_dir(&source).expect("source directory");
        git(&source, &["init", "-b", "main"]);
        git(&source, &["config", "user.email", "test@example.com"]);
        git(&source, &["config", "user.name", "Test"]);
        std::fs::write(source.join(".gitignore"), "target/\n").expect("ignore file");
        git(&source, &["add", ".gitignore"]);
        git(&source, &["commit", "-m", "initial"]);
        git(&source, &["remote", "add", "origin", remote.to_str().expect("remote path")]);
        git(&source, &["push", "origin", "main"]);

        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let strategy = GitCheckoutStrategy::ReferenceClone(ReferenceCloneStrategy::new(
            Arc::clone(&runner),
            ExecutionEnvironmentPath::new(source.join(".git")),
        ));
        let vcs = FlotillaVcs::new(ExecutionEnvironmentPath::new(&source), runner, strategy);
        let target = target.to_str().expect("target path");
        vcs.materialise_checkout("feature/new", Some("main"), target, "flotilla-managed: convoy/new").await.expect("materialised");
        let unpacked = Path::new(target).join("target/store/opt");
        std::fs::create_dir_all(&unpacked).expect("unpacked directory");
        std::fs::write(unpacked.join("agent"), "binary").expect("unpacked file");
        std::fs::set_permissions(&unpacked, std::fs::Permissions::from_mode(0o555)).expect("read-only directory");

        assert_eq!(vcs.remove_materialised_checkout("feature/new", target, &TEARDOWN).await.expect("remove"), CheckoutRemoval::Removed);
        assert!(!Path::new(target).exists());
    }

    // A worktree whose admin directory was pruned cannot be read by Git: its removal fails,
    // keeping every file, until a person recovers them.
    #[tokio::test]
    async fn orphaned_worktree_teardown_preserves_unverifiable_contents() {
        // Runner boundary: fail the filesystem probe after Git has failed on
        // the pruned registration. Both diagnostic causes must be retained.
        struct FailOrphanProbeRunner;
        #[async_trait]
        impl CommandRunner for FailOrphanProbeRunner {
            async fn run(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<String, String> {
                flotilla_provider_runtime::ProcessCommandRunner.run(cmd, args, cwd, label).await
            }
            async fn run_output(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<CommandOutput, String> {
                if cmd == "cat" {
                    return Err("orphan probe unavailable".into());
                }
                flotilla_provider_runtime::ProcessCommandRunner.run_output(cmd, args, cwd, label).await
            }
            async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
                flotilla_provider_runtime::ProcessCommandRunner.exists(cmd, args).await
            }
        }
        for relative in [false, true] {
            for dirty in [false, true] {
                let dir = tempfile::tempdir().expect("tempdir");
                let source = dir.path().join("source");
                let target = dir.path().join("checkout");
                std::fs::create_dir(&source).expect("source");
                git(&source, &["init", "-b", "main"]);
                std::fs::write(source.join("README.md"), "initial\n").expect("tracked file");
                git(&source, &["add", "."]);
                git(&source, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "initial"]);
                let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
                let vcs = test_fl(&source, runner, true);
                let path = target.to_str().expect("path");
                vcs.materialise_checkout("convoy/work", Some("main"), path, "managed").await.expect("materialise");
                let metadata = vcs.worktree_metadata(&target).await.expect("metadata");
                if relative {
                    let name = metadata.admin_dir.file_name().expect("admin name").to_str().expect("name");
                    std::fs::write(target.join(".git"), format!("gitdir: ../source/.git/worktrees/{name}\n")).expect("relative pointer");
                }
                std::fs::remove_dir_all(metadata.admin_dir).expect("prune worktree admin directory");
                if dirty {
                    std::fs::write(target.join("README.md"), "changed\n").expect("tracked change");
                    std::fs::write(target.join("untracked"), "keep me").expect("untracked file");
                }
                let failing = test_fl(&source, Arc::new(FailOrphanProbeRunner), true);
                let normal_error =
                    failing.remove_materialised_checkout("convoy/work", path, &TEARDOWN).await.expect_err("normal probes fail");
                assert!(
                    normal_error
                        .split_once("; orphaned worktree probe failed: ")
                        .is_some_and(|(git, probe)| git.contains("fatal:") && probe == "orphan probe unavailable"),
                    "both normal failures must be retained: {normal_error}"
                );
                for _ in 0..2 {
                    let error = vcs.remove_materialised_checkout("convoy/work", path, &TEARDOWN).await.expect_err("an orphan stays");
                    assert!(error.contains("Git admin directory is missing"), "{error}");
                    assert_eq!(
                        std::fs::read_to_string(target.join("README.md")).expect("preserved contents"),
                        if dirty { "changed\n" } else { "initial\n" }
                    );
                    assert_eq!(target.join("untracked").exists(), dirty);
                }
            }
        }
    }

    // #2682: Git allocates distinct admin names for colliding target basenames.
    // Mount planning must use those actual names and preserve host backlinks.
    #[tokio::test]
    async fn worktree_metadata_resolves_colliding_admin_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Git reports physical paths. Exercise an aliased temp root on Linux
        // too, then build expectations from the same canonical fixture root.
        #[cfg(unix)]
        let root = {
            let physical = dir.path().join("physical");
            std::fs::create_dir(&physical).expect("physical root");
            let alias = dir.path().join("alias");
            std::os::unix::fs::symlink(&physical, &alias).expect("aliased temp root");
            alias.canonicalize().expect("physical temp root")
        };
        #[cfg(not(unix))]
        let root = dir.path().canonicalize().expect("physical temp root");
        let source = root.join("source");
        std::fs::create_dir(&source).expect("source");
        git(&source, &["init", "-b", "main"]);
        git(&source, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
        let vcs = test_fl(&source, Arc::new(flotilla_provider_runtime::ProcessCommandRunner), true);
        let mut admins = Vec::new();
        for index in 0..2 {
            let parent = root.join(format!("vessel-{index}"));
            std::fs::create_dir(&parent).expect("parent");
            let target = parent.join("checkout");
            vcs.materialise_checkout(&format!("branch-{index}"), Some("main"), target.to_str().expect("target"), "managed")
                .await
                .expect("create");
            let metadata = vcs.worktree_metadata(&target).await.expect("typed metadata");
            assert_eq!(metadata.common_dir, source.join(".git"));
            assert_eq!(
                std::fs::read_to_string(metadata.admin_dir.join("gitdir")).expect("backlink").trim(),
                target.join(".git").to_str().expect("backlink path")
            );
            assert_eq!(
                std::fs::read_to_string(target.join(".git")).expect("pointer").trim(),
                format!("gitdir: {}", metadata.admin_dir.display())
            );
            admins.push(metadata.admin_dir);
        }
        assert_ne!(admins[0], admins[1], "same basename must not alias admin overlays");
        assert!(vcs.worktree_metadata(&source).await.is_err(), "independent clone has no linked registration");
        assert!(vcs.worktree_metadata(&root.join("absent")).await.is_err(), "missing checkout fails closed");
    }

    // #2688: a post-add protection failure leaves a locked registration,
    // and retry preserves both branch provenance and user work on reused targets.
    #[tokio::test]
    async fn creation_protection_failure_is_recoverable() {
        // Process boundary fake: only registration repair fails; Git is real.
        struct RefuseRepair {
            before_lock: bool,
        }
        #[async_trait]
        impl CommandRunner for RefuseRepair {
            async fn run(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<String, String> {
                if args.windows(2).any(|pair| pair == if self.before_lock { ["worktree", "list"] } else { ["worktree", "repair"] }) {
                    return Err("temporary repair failure".into());
                }
                flotilla_provider_runtime::ProcessCommandRunner.run(cmd, args, cwd, label).await
            }
            async fn run_output(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<CommandOutput, String> {
                flotilla_provider_runtime::ProcessCommandRunner.run_output(cmd, args, cwd, label).await
            }
            async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
                flotilla_provider_runtime::ProcessCommandRunner.exists(cmd, args).await
            }
        }
        // Inject both before protection can lock and during later repair.
        // An already-unlocked reused checkout is covered at the repair seam;
        // it had no pre-existing protection to preserve before locking.
        for (reuse_protection, before_lock) in [(None, false), (None, true), (Some(false), false), (Some(true), false), (Some(true), true)]
        {
            let reused = reuse_protection.is_some();
            let dir = tempfile::tempdir().expect("tempdir");
            let source = dir.path().join("source");
            let target = dir.path().join("managed");
            std::fs::create_dir(&source).expect("source");
            git(&source, &["init", "-b", "main"]);
            git(&source, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
            let target_str = target.to_str().expect("target");
            if reused {
                if reuse_protection == Some(true) {
                    git(&source, &["worktree", "add", "--lock", "--reason", "existing protection", "-b", "convoy/work", target_str]);
                } else {
                    git(&source, &["worktree", "add", "-b", "convoy/work", target_str]);
                }
                std::fs::write(target.join("user-work"), "keep me").expect("user work");
            }
            let failing = test_fl(&source, Arc::new(RefuseRepair { before_lock }), true);
            assert!(
                matches!(
                    failing.materialise_checkout("convoy/work", Some("main"), target_str, "managed").await,
                    Err(CheckoutMaterialisationError::Protection(_))
                ),
                "protection errors must remain distinguishable for controller retry"
            );
            let admin = source.join(".git/worktrees/managed");
            assert!(admin.join("locked").exists(), "failed creation must remain protected");
            let hidden = dir.path().join("hidden");
            std::fs::rename(&target, &hidden).expect("hide target");
            git(&source, &["worktree", "prune", "--expire", "now"]);
            assert!(admin.exists(), "sibling prune must preserve failed creation");
            std::fs::rename(hidden, &target).expect("restore target");
            let vcs = test_fl(&source, Arc::new(flotilla_provider_runtime::ProcessCommandRunner), true);
            let recovered = vcs.materialise_checkout("convoy/work", Some("main"), target_str, "managed").await.expect("retry");
            assert_eq!(
                recovered.provenance,
                if reused { CheckoutBranchProvenance::PreExisting } else { CheckoutBranchProvenance::CreatedForConvoy }
            );
            if reused {
                assert_eq!(std::fs::read_to_string(target.join("user-work")).expect("user work survives"), "keep me");
            }
            // No remote holds its commits: they are saved.
            assert!(matches!(
                vcs.remove_materialised_checkout("convoy/work", target_str, &TEARDOWN).await.expect("cleanup"),
                CheckoutRemoval::SavedAndRemoved { .. }
            ));
        }
    }

    // Issue #2675: managed registrations survive a sibling's prune, recover
    // host-path drift and an absent lock, and remain removable by teardown.
    #[tokio::test]
    async fn managed_registration_survives_prune_and_reconcile_then_teardown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("physical temp root");
        let source = root.join("source");
        let target = root.join("managed");
        let sibling = root.join("sibling");
        std::fs::create_dir(&source).expect("source");
        git(&source, &["init", "-b", "main"]);
        git(&source, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "initial"]);
        let vcs = test_fl(&source, Arc::new(flotilla_provider_runtime::ProcessCommandRunner), true);
        let target_str = target.to_str().expect("target");
        vcs.materialise_checkout("convoy/work", Some("main"), target_str, "flotilla-managed: convoy/work").await.expect("materialise");
        let admin = source.join(".git/worktrees/managed");
        assert!(admin.join("locked").exists(), "creation protects registration");
        assert_eq!(std::fs::read_to_string(admin.join("locked")).expect("lock reason").trim(), "flotilla-managed: convoy/work");
        git(&source, &["worktree", "add", "-b", "sibling", sibling.to_str().expect("sibling")]);
        let hidden = root.join("unmounted");
        std::fs::rename(&target, &hidden).expect("simulate missing sibling mount");
        git(&sibling, &["worktree", "prune", "--expire", "now"]);
        assert!(admin.exists(), "prune preserves unavailable managed registration");
        std::fs::rename(&hidden, &target).expect("restore mount");
        git(&source, &["worktree", "unlock", target_str]);
        std::fs::write(admin.join("gitdir"), "/workspace/.git\n").expect("simulate contained repair");
        for _ in 0..2 {
            vcs.checkout_registration(target_str, CheckoutRegistration::Protect { reason: "flotilla-managed: convoy/work" })
                .await
                .expect("reconcile registration");
            assert!(admin.join("locked").exists(), "reconcile restores lock idempotently");
            assert_eq!(
                std::fs::read_to_string(admin.join("gitdir")).expect("gitdir").trim(),
                target.join(".git").to_str().expect("host gitdir")
            );
        }
        #[cfg(unix)]
        {
            // Intentionally alias the parent of a checkout whose fixture root
            // is already physical, independently of the temp root spelling.
            let alias = root.join("alias");
            std::os::unix::fs::symlink(&root, &alias).expect("parent alias");
            let aliased_target = alias.join("managed");
            vcs.checkout_registration(aliased_target.to_str().expect("aliased path"), CheckoutRegistration::Release)
                .await
                .expect("release through path alias");
            vcs.checkout_registration(
                aliased_target.to_str().expect("aliased path"),
                CheckoutRegistration::Protect { reason: "flotilla-managed: convoy/work" },
            )
            .await
            .expect("protect through path alias");
            assert!(admin.join("locked").exists(), "path aliases preserve protection");
        }
        // Boundary fake: refuse the move that removal starts with, and localize Git's lock
        // diagnostics. All state reads and successful mutations use the real Git process.
        struct RefuseRemoval;
        #[async_trait]
        impl CommandRunner for RefuseRemoval {
            async fn run(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<String, String> {
                if cmd == "mv" {
                    return Err("déplacement refusé".into());
                }
                flotilla_provider_runtime::ProcessCommandRunner.run(cmd, args, cwd, label).await
            }
            async fn run_output(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &flotilla_provider_runtime::ChannelLabel,
            ) -> Result<CommandOutput, String> {
                let mut output = flotilla_provider_runtime::ProcessCommandRunner.run_output(cmd, args, cwd, label).await?;
                if !output.success() && args.windows(2).any(|pair| pair == ["worktree", "lock"] || pair == ["worktree", "unlock"]) {
                    output.stderr = "message Git localisé".into();
                }
                Ok(output)
            }
            async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
                flotilla_provider_runtime::ProcessCommandRunner.exists(cmd, args).await
            }
        }
        let refusing = test_fl(&source, Arc::new(RefuseRemoval), true);
        refusing
            .checkout_registration(target_str, CheckoutRegistration::Protect { reason: "flotilla-managed: convoy/work" })
            .await
            .expect("idempotence does not depend on localized Git diagnostics");
        assert!(refusing.remove_materialised_checkout("convoy/work", target_str, &TEARDOWN).await.is_err());
        assert!(admin.join("locked").exists(), "failed teardown restores registration protection");
        assert_eq!(std::fs::read_to_string(admin.join("locked")).expect("restored reason").trim(), "flotilla-managed: convoy/work");

        // A locked registration is released before its tree goes. No remote holds its commits,
        // so they are saved.
        assert!(matches!(
            vcs.remove_materialised_checkout("convoy/work", target_str, &TEARDOWN).await.expect("teardown"),
            CheckoutRemoval::SavedAndRemoved { .. }
        ));
        assert!(!target.exists());
        assert!(!admin.exists());
        test_fl(&source, Arc::new(RefuseRemoval), true)
            .checkout_registration(target_str, CheckoutRegistration::Release)
            .await
            .expect("absent release is locale independent");
    }

    #[tokio::test]
    async fn convoy_worktree_on_a_pushed_different_branch_can_be_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let remote = root.join("remote.git");
        let source = root.join("source");
        let target = root.join("checkout");
        git(root, &["init", "--bare", remote.to_str().expect("remote path")]);
        std::fs::create_dir(&source).expect("source directory");
        git(&source, &["init", "-b", "main"]);
        git(&source, &["config", "user.email", "test@example.com"]);
        git(&source, &["config", "user.name", "Test"]);
        std::fs::write(source.join("README.md"), "initial\n").expect("initial file");
        git(&source, &["add", "README.md"]);
        git(&source, &["commit", "-m", "initial"]);
        git(&source, &["remote", "add", "origin", remote.to_str().expect("remote path")]);
        git(&source, &["push", "origin", "main"]);
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let vcs = test_fl(&source, runner, true);
        let target = target.to_str().expect("target path");
        vcs.materialise_checkout("convoy/work", Some("main"), target, "flotilla-managed: convoy/work")
            .await
            .expect("create convoy worktree");
        git(Path::new(target), &["switch", "-c", "research/result"]);
        std::fs::write(Path::new(target).join("README.md"), "research\n").expect("research result");
        git(Path::new(target), &["add", "README.md"]);
        git(Path::new(target), &["commit", "-m", "research result"]);
        git(Path::new(target), &["push", "origin", "research/result"]);

        assert_eq!(
            vcs.remove_materialised_checkout("convoy/work", target, &TEARDOWN).await.expect("remove pushed checkout"),
            CheckoutRemoval::Removed
        );
        assert!(!Path::new(target).exists());
    }

    /// A clone at `root/source` with `main` on its remote, and a worktree of it on `convoy/work`
    /// at `root/checkout`, made through `runner`.
    async fn pushed_worktree(root: &Path, runner: Arc<dyn CommandRunner>) -> (FlotillaVcs, PathBuf, String) {
        let remote = root.join("remote.git");
        let source = root.join("source");
        git(root, &["init", "--bare", remote.to_str().expect("remote path")]);
        std::fs::create_dir(&source).expect("source directory");
        git(&source, &["init", "-b", "main"]);
        git(&source, &["config", "user.email", "test@example.com"]);
        git(&source, &["config", "user.name", "Test"]);
        std::fs::write(source.join("README.md"), "initial\n").expect("initial file");
        std::fs::write(source.join("gone.txt"), "deleted later\n").expect("initial file");
        git(&source, &["add", "README.md", "gone.txt"]);
        git(&source, &["commit", "-m", "initial"]);
        git(&source, &["remote", "add", "origin", remote.to_str().expect("remote path")]);
        git(&source, &["push", "origin", "main"]);
        let vcs = test_fl(&source, runner, true);
        let target = root.join("checkout").to_str().expect("target path").to_string();
        vcs.materialise_checkout("convoy/work", Some("main"), &target, "flotilla-managed: convoy/work").await.expect("worktree");
        (vcs, source, target)
    }

    /// Every object the repository at `repo` holds.
    fn objects(repo: &Path) -> std::collections::BTreeSet<String> {
        git_text(repo, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]).lines().map(str::to_owned).collect()
    }

    /// The saved-work refs the repository at `repo` holds.
    fn saved_refs(repo: &Path) -> Vec<String> {
        git_text(repo, &["for-each-ref", "--format=%(refname)", "refs/flotilla/abandoned/"]).lines().map(str::to_owned).collect()
    }

    /// A cargo build directory's tag, which marks it as a cache.
    fn tag_cache(directory: &Path, signature: &str) {
        std::fs::create_dir_all(directory).expect("cache directory");
        std::fs::write(directory.join("CACHEDIR.TAG"), format!("{signature}\n# This file is a cache directory tag.\n")).expect("tag");
    }

    const CACHEDIR: &str = "Signature: 8a477f597d28d172789f06886806bc55";

    fn commit(at: &Path, message: &str) {
        git(at, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-q", "--allow-empty", "-m", message]);
    }

    // #5077: a crew whose commits are all on the remote, or in the head flotilla observed a
    // change request merge at though its remote branch is gone, loses nothing when removed: its
    // tagged build directory and generated briefs are outputs, not edits. Nothing is saved and
    // nothing is read into the shared clone. A commit made after the merged head is still unsaved
    // work, kept at HEAD.
    #[tokio::test]
    async fn published_work_beside_a_tagged_build_directory_is_removed_with_nothing_saved() {
        for (how, after_merge) in [("pushed", false), ("squash-merged", false), ("squash-merged", true)] {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path().canonicalize().expect("physical temp root");
            let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
            let (vcs, source, target) = pushed_worktree(&root, runner).await;
            let checkout = Path::new(&target);
            std::fs::write(checkout.join("README.md"), "the change\n").expect("edit");
            git(checkout, &["add", "README.md"]);
            commit(checkout, "the change");
            let merged = git_text(checkout, &["rev-parse", "HEAD"]);
            if how == "pushed" {
                git(checkout, &["push", "origin", "convoy/work"]);
            }
            let build = checkout.join("target-coder");
            tag_cache(&build, CACHEDIR);
            std::fs::create_dir_all(build.join("debug")).expect("build output");
            std::fs::write(build.join("debug/flotilla"), vec![7; 2 * 1024 * 1024]).expect("binary");
            std::fs::write(build.join("debug/small.d"), "deps").expect("small output");
            std::fs::create_dir_all(checkout.join(".flotilla/briefs")).expect("briefs");
            std::fs::write(checkout.join(".flotilla/briefs/coder.md"), "brief").expect("brief");
            if after_merge {
                std::fs::write(checkout.join("README.md"), "after the merge\n").expect("edit");
                git(checkout, &["add", "README.md"]);
                commit(checkout, "after the merge");
            }
            let head = git_text(checkout, &["rev-parse", "HEAD"]);
            let before = objects(&source);
            let context = RemovalContext { merged_head: (how == "squash-merged").then_some(merged.as_str()), ..TEARDOWN };

            let outcome = vcs.remove_materialised_checkout("convoy/work", &target, &context).await.expect("removal");
            assert!(!checkout.exists());
            if after_merge {
                let CheckoutRemoval::SavedAndRemoved { reference } = outcome else {
                    panic!("{how}: the later commit is saved: {outcome:?}")
                };
                assert_eq!(git_text(&source, &["rev-parse", &reference]), head, "{how}: with no loose files the ref is HEAD");
                assert_eq!(objects(&source), before, "{how}: saving HEAD reads nothing new into the clone");
            } else {
                assert_eq!(outcome, CheckoutRemoval::Removed, "{how}");
                assert_eq!(objects(&source), before, "{how}: nothing is read into the shared clone");
                assert!(saved_refs(&source).is_empty(), "{how}");
            }
        }
    }

    // #5077: saved work is one commit on the checkout's HEAD, with its commits, every change to
    // a tracked file (edits and deletions) and its new files, executable modes and symbolic links
    // as they were: `git checkout <ref>` brings it back.
    #[cfg(unix)]
    #[tokio::test]
    async fn saved_work_comes_back_with_its_modes_and_links() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("physical temp root");
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let (vcs, source, target) = pushed_worktree(&root, runner).await;
        let checkout = Path::new(&target);
        std::fs::write(checkout.join("README.md"), "committed locally\n").expect("tracked file");
        git(checkout, &["add", "README.md"]);
        commit(checkout, "unpushed work");
        let head = git_text(checkout, &["rev-parse", "HEAD"]);
        std::fs::write(checkout.join("README.md"), "uncommitted\n").expect("edit");
        std::fs::remove_file(checkout.join("gone.txt")).expect("deletion");
        std::fs::create_dir(checkout.join("src")).expect("source directory");
        std::fs::write(checkout.join("src/tool.sh"), "#!/bin/sh\necho tool\n").expect("new source file");
        std::fs::set_permissions(checkout.join("src/tool.sh"), std::fs::Permissions::from_mode(0o755)).expect("executable");
        std::os::unix::fs::symlink("../README.md", checkout.join("src/readme")).expect("symbolic link");
        std::fs::write(checkout.join(".gitignore"), "target/\n").expect("ignore build output");
        std::fs::create_dir(checkout.join("target")).expect("build directory");
        std::fs::write(checkout.join("target/out.bin"), "ignored").expect("ignored output");

        let CheckoutRemoval::SavedAndRemoved { reference } =
            vcs.remove_materialised_checkout("convoy/work", &target, &TEARDOWN).await.expect("removal")
        else {
            panic!("work at risk is saved")
        };
        assert!(!checkout.exists());
        assert_eq!(git_text(&source, &["rev-parse", &format!("{reference}^")]), head, "one commit on its HEAD");
        let restored = root.join("restored");
        git(&source, &["worktree", "add", "--detach", restored.to_str().expect("path"), &reference]);
        assert_eq!(std::fs::read_to_string(restored.join("README.md")).expect("edit"), "uncommitted\n");
        assert!(!restored.join("gone.txt").exists(), "the deletion is kept");
        let tool = std::fs::metadata(restored.join("src/tool.sh")).expect("new file");
        assert_eq!(tool.permissions().mode() & 0o111, 0o111, "its mode is kept");
        assert_eq!(std::fs::read_link(restored.join("src/readme")).expect("link"), Path::new("../README.md"));
        assert!(!restored.join("target/out.bin").exists(), "ignored files are not work");
    }

    // #5077: a new file over 1 MB is an output, not an edit: it is never read into Git. A commit
    // made for other work names it with its size; when it is all there is, nothing is saved.
    #[tokio::test]
    async fn new_files_over_a_megabyte_are_never_read_into_git() {
        let size = 2 * 1024 * 1024;
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("physical temp root");
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let (vcs, source, target) = pushed_worktree(&root, runner).await;
        let checkout = Path::new(&target);
        git(checkout, &["push", "origin", "convoy/work"]);
        std::fs::write(checkout.join("big.bin"), vec![9; size]).expect("large new file");
        let limit = usize::try_from(abandoned::MAX_NEW_FILE_BYTES).expect("limit");
        std::fs::write(checkout.join("limit.bin"), vec![8; limit]).expect("new file at the limit");
        std::fs::write(checkout.join("README.md"), "edited\n").expect("edit");
        let blob = git_text(checkout, &["hash-object", "big.bin"]);

        let CheckoutRemoval::SavedAndRemoved { reference } =
            vcs.remove_materialised_checkout("convoy/work", &target, &TEARDOWN).await.expect("removal")
        else {
            panic!("the edit is saved")
        };
        assert!(!objects(&source).contains(&blob), "the large file is never read into Git");
        let message = git_text(&source, &["log", "-1", "--format=%B", &reference]);
        assert!(message.contains(&format!("big.bin ({size} bytes)")), "{message}");
        assert!(!message.contains("limit.bin"), "{message}");
        git(&source, &["cat-file", "-e", &format!("{reference}:limit.bin")]);

        // A large new file alone saves nothing.
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("physical temp root");
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let (vcs, source, target) = pushed_worktree(&root, runner).await;
        git(Path::new(&target), &["push", "origin", "convoy/work"]);
        std::fs::write(Path::new(&target).join("big.bin"), vec![9; size]).expect("large new file");
        let before = objects(&source);
        assert_eq!(vcs.remove_materialised_checkout("convoy/work", &target, &TEARDOWN).await.expect("removal"), CheckoutRemoval::Removed);
        assert_eq!(objects(&source), before);
        assert!(saved_refs(&source).is_empty());
    }

    // #5077: only a cache tag that starts with its signature hides a directory, wherever it is;
    // a change to a tracked file inside a tagged directory is still an edit.
    #[tokio::test]
    async fn only_a_signed_cache_tag_hides_a_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("physical temp root");
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let (vcs, source, target) = pushed_worktree(&root, runner).await;
        let checkout = Path::new(&target);
        tag_cache(&checkout.join("cache"), CACHEDIR);
        std::fs::write(checkout.join("cache/tracked.txt"), "tracked\n").expect("tracked file");
        git(checkout, &["add", "cache"]);
        commit(checkout, "a tracked file in a cache");
        git(checkout, &["push", "origin", "convoy/work"]);
        std::fs::write(checkout.join("cache/tracked.txt"), "changed\n").expect("tracked change");
        std::fs::write(checkout.join("cache/new.txt"), "output").expect("cache output");
        tag_cache(&checkout.join("fake"), "Signature: not the cache directory signature");
        std::fs::write(checkout.join("fake/notes.txt"), "work").expect("work in an unsigned directory");
        tag_cache(&checkout.join("open/inner"), CACHEDIR);
        std::fs::write(checkout.join("open/inner/out.txt"), "output").expect("nested cache output");
        std::fs::write(checkout.join("open/lib.rs"), "fn main() {}").expect("work beside a nested cache");

        let CheckoutRemoval::SavedAndRemoved { reference } =
            vcs.remove_materialised_checkout("convoy/work", &target, &TEARDOWN).await.expect("removal")
        else {
            panic!("work at risk is saved")
        };
        let has = |path: &str| {
            std::process::Command::new("git")
                .args(["cat-file", "-e", &format!("{reference}:{path}")])
                .current_dir(&source)
                .status()
                .expect("git")
                .success()
        };
        assert_eq!(git_text(&source, &["show", &format!("{reference}:cache/tracked.txt")]), "changed");
        assert!(!has("cache/new.txt"), "a tagged directory's new files are output");
        assert!(has("fake/notes.txt") && has("fake/CACHEDIR.TAG"), "an unsigned tag hides nothing");
        assert!(has("open/lib.rs"));
        assert!(!has("open/inner/out.txt") && !has("open/inner/CACHEDIR.TAG"), "a nested tagged directory is hidden");
    }

    // #5077: when saving fails, the checkout stays, as it was.
    #[tokio::test]
    async fn a_checkout_whose_work_cannot_be_saved_stays() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("physical temp root");
        let runner = Arc::new(Blocked { program: "git", at: "update-ref".into(), blocked: false.into() });
        let (vcs, _, target) = checkout_with_work(&root, runner.clone()).await;
        runner.blocked.store(true, std::sync::atomic::Ordering::SeqCst);
        vcs.remove_materialised_checkout("convoy/work", &target, &TEARDOWN).await.expect_err("the ref cannot be written");
        assert_eq!(std::fs::read_to_string(Path::new(&target).join("README.md")).expect("work stays"), "uncommitted\n");
        assert!(git_text(Path::new(&target), &["status", "--porcelain"]).contains("README.md"));
    }

    // #5077: saved work ages from when it was saved: the sweep deletes a ref past its retention
    // and keeps a newer one, whatever its commit's own date.
    #[tokio::test]
    async fn the_sweep_deletes_saved_work_past_its_retention_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("physical temp root");
        let clone = root.join("clone");
        git(&root, &["init", "-q", "-b", "main", clone.to_str().expect("path")]);
        let old_commit = std::process::Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "old"])
            .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")
            .current_dir(&clone)
            .status()
            .expect("git");
        assert!(old_commit.success());
        let head = git_text(&clone, &["rev-parse", "HEAD"]);
        let now = SystemTime::now();
        let saved = |name: &str, days_ago: u64| {
            let at = now - Duration::from_secs(days_ago * 24 * 60 * 60);
            let seconds = at.duration_since(SystemTime::UNIX_EPOCH).expect("epoch").as_secs();
            let status = std::process::Command::new("git")
                .args(["update-ref", "--create-reflog", "-m", "saved", &format!("refs/flotilla/abandoned/convoy-a/{name}"), &head])
                .env("GIT_COMMITTER_DATE", format!("@{seconds} +0000"))
                .current_dir(&clone)
                .status()
                .expect("git");
            assert!(status.success());
        };
        saved("expired", 15);
        saved("recent", 13);
        let runner = flotilla_provider_runtime::ProcessCommandRunner;

        let deleted = prune_abandoned_work(&runner, &clone, 14, now).await.expect("sweep");
        assert_eq!(deleted, vec!["refs/flotilla/abandoned/convoy-a/expired".to_string()]);
        assert_eq!(saved_refs(&clone), vec!["refs/flotilla/abandoned/convoy-a/recent".to_string()]);
        assert!(prune_abandoned_work(&runner, &root.join("gone"), 14, now).await.expect("no clone").is_empty());
    }

    // Each owner and checkout name, whatever its characters, names a valid ref of its own.
    #[test]
    fn every_owner_and_checkout_names_a_valid_ref() {
        let names = ["convoy-38e2#117453", "a b", "..", ".hidden", "x.lock", "a..b", "", "@{", "trailing.", "ü/ñ", "a:b?c*d[e]\\f~g^h"];
        for owner in names {
            for checkout in names {
                let reference = abandoned::abandoned_ref(&RemovalContext { owner, checkout, merged_head: None, keeper: None });
                assert_eq!(reference.matches('/').count(), 4, "{reference}");
                let checked = std::process::Command::new("git").args(["check-ref-format", &reference]).status().expect("git");
                assert!(checked.success(), "{owner:?}/{checkout:?} names {reference}");
            }
        }
    }
    // Boundary fake: while `blocked`, the removal step `program` runs on `at` fails, or Git's
    // subcommand `at` does. The removal script first deletes the tree's `.git`, as a deletion that
    // meets a busy file partway does.
    // Everything else is the real process.
    struct Blocked {
        program: &'static str,
        at: String,
        blocked: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl CommandRunner for Blocked {
        async fn run(
            &self,
            cmd: &str,
            args: &[&str],
            cwd: &Path,
            label: &flotilla_provider_runtime::ChannelLabel,
        ) -> Result<String, String> {
            if self.blocked.load(std::sync::atomic::Ordering::SeqCst) && cmd == self.program {
                if cmd == "mv" && args.get(1) == Some(&self.at.as_str()) {
                    return Err(format!("mv: cannot move '{}': Device or resource busy", self.at));
                }
                if cmd == "sh" && args.last() == Some(&self.at.as_str()) {
                    let _ = std::fs::remove_file(Path::new(&self.at).join(".git"));
                    return Err(format!("rm: cannot remove '{}': Device or resource busy", self.at));
                }
                if cmd == "git" && args.contains(&self.at.as_str()) {
                    return Err(format!("git {}: refused", self.at));
                }
            }
            flotilla_provider_runtime::ProcessCommandRunner.run(cmd, args, cwd, label).await
        }
        async fn run_output(
            &self,
            cmd: &str,
            args: &[&str],
            cwd: &Path,
            label: &flotilla_provider_runtime::ChannelLabel,
        ) -> Result<CommandOutput, String> {
            flotilla_provider_runtime::ProcessCommandRunner.run_output(cmd, args, cwd, label).await
        }
        async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
            flotilla_provider_runtime::ProcessCommandRunner.write_file(path, content).await
        }
        async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
            flotilla_provider_runtime::ProcessCommandRunner.exists(cmd, args).await
        }
    }

    /// A clone at `root/source` with a pushed `main` and an unpushed worktree at `root/checkout`
    /// holding uncommitted work, removed through `runner`.
    async fn checkout_with_work(root: &Path, runner: Arc<dyn CommandRunner>) -> (FlotillaVcs, PathBuf, String) {
        let (vcs, source, target) = pushed_worktree(root, runner).await;
        std::fs::write(Path::new(&target).join("README.md"), "uncommitted\n").expect("dirty tracked file");
        (vcs, source, target)
    }

    // Whether the checkout is addressed through its clone or at the worktree itself, as one whose
    // clone's record is gone is.
    #[tokio::test]
    async fn a_removal_that_failed_partway_succeeds_once_its_cause_is_gone() {
        for at_worktree in [false, true] {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path().canonicalize().expect("physical temp root");
            let at = format!("{}.flotilla-removing", root.join("checkout").display());
            let runner = Arc::new(Blocked { program: "sh", at, blocked: true.into() });
            let (vcs, source, target) = checkout_with_work(&root, runner.clone()).await;
            let vcs = if at_worktree { test_fl(Path::new(&target), runner.clone(), true) } else { vcs };

            for _ in 0..2 {
                let error = vcs.remove_materialised_checkout("convoy/work", &target, &TEARDOWN).await.expect_err("busy");
                assert!(error.contains("Device or resource busy"), "{error}");
            }
            runner.blocked.store(false, std::sync::atomic::Ordering::SeqCst);
            assert_eq!(vcs.remove_materialised_checkout("convoy/work", &target, &TEARDOWN).await.expect("retry"), CheckoutRemoval::Removed);
            assert!(!Path::new(&target).exists());
            assert!(!Path::new(&runner.at).exists());
            assert!(!root.join("source/.git/worktrees/checkout").exists(), "its registration is pruned");
            assert!(!root.join("source/.git/refs/heads/convoy/work").exists(), "the branch it made at its base goes with it");
            // Its work was saved before its tree was first set aside.
            let [reference] = saved_refs(&source).try_into().expect("one save");
            assert_eq!(git_text(&source, &["show", &format!("{reference}:README.md")]), "uncommitted");
        }
    }

    // A clone moved aside whole by a removal whose deletion then failed partway is removed by the
    // next try once the cause is gone, though its own path was already gone.
    #[tokio::test]
    async fn a_clones_removal_that_failed_partway_succeeds_once_its_cause_is_gone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("physical temp root");
        let remote = root.join("remote.git");
        git(&root, &["init", "--bare", "-b", "main", remote.to_str().expect("remote path")]);
        let target = root.join("workspace");
        git(&root, &["clone", remote.to_str().expect("remote path"), target.to_str().expect("target path")]);
        git(&target, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "pushed"]);
        git(&target, &["push", "origin", "main"]);
        let at = format!("{}.flotilla-removing", target.display());
        let runner = Arc::new(Blocked { program: "sh", at, blocked: true.into() });
        let vcs = test_fl(&root, runner.clone(), true);
        let target = target.to_str().expect("target path");

        for _ in 0..2 {
            let error = vcs.remove_clone(target, &TEARDOWN).await.expect_err("busy");
            assert!(error.contains("Device or resource busy"), "{error}");
            assert!(!Path::new(target).exists() && Path::new(&runner.at).exists(), "its tree waits aside");
        }
        runner.blocked.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(vcs.remove_clone(target, &TEARDOWN).await.expect("retry"), CheckoutRemoval::Removed);
        assert!(!Path::new(&runner.at).exists());
    }

    // #5077: a removal that fails after saving leaves one save, which a repeat over unchanged work
    // keeps as it is; changed work replaces it under the same ref. The checkout's own index is
    // never touched.
    #[tokio::test]
    async fn a_repeated_removal_makes_no_second_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("physical temp root");
        let at = root.join("checkout").display().to_string();
        let runner = Arc::new(Blocked { program: "mv", at, blocked: true.into() });
        let (vcs, source, target) = checkout_with_work(&root, runner.clone()).await;
        std::fs::write(Path::new(&target).join("new.txt"), "new\n").expect("new file");

        let mut saves = std::collections::BTreeSet::new();
        for _ in 0..3 {
            vcs.remove_materialised_checkout("convoy/work", &target, &TEARDOWN).await.expect_err("busy");
            let [reference] = saved_refs(&source).try_into().expect("one save");
            saves.insert(git_text(&source, &["rev-parse", &reference]));
        }
        assert_eq!(saves.len(), 1, "unchanged work is saved once: {saves:?}");
        assert_eq!(git_text(Path::new(&target), &["diff", "--cached", "--name-only"]), "", "its index is its own");
        assert!(git_text(Path::new(&target), &["status", "--porcelain"]).contains("?? new.txt"));
        std::fs::write(Path::new(&target).join("later.txt"), "written after\n").expect("more work");
        vcs.remove_materialised_checkout("convoy/work", &target, &TEARDOWN).await.expect_err("busy");
        runner.blocked.store(false, std::sync::atomic::Ordering::SeqCst);
        let CheckoutRemoval::SavedAndRemoved { reference } =
            vcs.remove_materialised_checkout("convoy/work", &target, &TEARDOWN).await.expect("removal")
        else {
            panic!("work is saved")
        };
        assert_eq!(saved_refs(&source), vec![reference.clone()]);
        assert_eq!(git_text(&source, &["show", &format!("{reference}:later.txt")]), "written after");
        assert!(!Path::new(&target).exists());
    }

    #[tokio::test]
    async fn clean_pushed_checkout_is_removed_with_nothing_saved() {
        assert_clean_pushed_checkout_is_removed_with_nothing_saved(None).await;
    }

    #[tokio::test]
    #[ignore = "manual large ignored target acceptance run"]
    async fn clean_pushed_checkout_live_large_ignored_target() {
        assert_clean_pushed_checkout_is_removed_with_nothing_saved(Some(8)).await;
    }

    async fn assert_clean_pushed_checkout_is_removed_with_nothing_saved(live_gib: Option<u64>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let remote = root.join("remote.git");
        let source = root.join("source");
        let target = root.join("checkout");
        git(root, &["init", "--bare", remote.to_str().expect("remote path")]);
        std::fs::create_dir(&source).expect("source directory");
        git(&source, &["init", "-b", "main"]);
        git(&source, &["config", "user.email", "test@example.com"]);
        git(&source, &["config", "user.name", "Test"]);
        std::fs::write(source.join("README.md"), "initial\n").expect("initial file");
        std::fs::write(source.join(".gitignore"), "target/\n").expect("ignore build output");
        git(&source, &["add", "README.md", ".gitignore"]);
        git(&source, &["commit", "-m", "initial"]);
        git(&source, &["remote", "add", "origin", remote.to_str().expect("remote path")]);
        git(&source, &["push", "origin", "main"]);
        let runner: Arc<dyn CommandRunner> = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let vcs = test_fl(&source, runner, true);
        let target = target.to_str().expect("target path");
        vcs.materialise_checkout("convoy/work", Some("main"), target, "flotilla-managed: convoy/work")
            .await
            .expect("create convoy worktree");
        std::fs::create_dir(Path::new(target).join("target")).expect("build directory");
        let ignored_output = Path::new(target).join("target/big.bin");
        if let Some(gib) = live_gib {
            let allocated = std::process::Command::new("fallocate")
                .args(["-l", &format!("{gib}G")])
                .arg(&ignored_output)
                .status()
                .expect("allocate live build output");
            assert!(allocated.success());
        } else {
            std::fs::write(&ignored_output, vec![42; 1024 * 1024]).expect("build output");
        }
        // Live-only: a real multi-GiB allocation, timed against the real clock.
        let started = std::time::Instant::now();
        let outcome = vcs.remove_materialised_checkout("convoy/work", target, &TEARDOWN).await.expect("removal");
        if live_gib.is_some() {
            println!("clean checkout teardown with large ignored target finished in {:?}", started.elapsed());
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "large ignored output must not delay teardown");
        }
        assert_eq!(outcome, CheckoutRemoval::Removed, "its commits are on the remote and its ignored output is not work");
        assert!(saved_refs(&source).is_empty());
        assert!(!Path::new(target).exists());
    }

    #[tokio::test]
    async fn archive_retention_uses_a_remote_and_client_deadline() {
        let runner = TimeoutOnlyRunner::new(Ok(String::new()));
        prune_remote_checkout_archives(&runner, Path::new("/archives"), 14, std::time::Duration::from_secs(300))
            .await
            .expect("bounded sweep");
        let calls = runner.calls.lock().expect("calls");
        assert_eq!(calls.len(), 1, "one deadline covers the whole root");
        assert_eq!(calls[0].0, "timeout", "deadline must run inside the target environment");
        assert!(calls[0].3 > std::time::Duration::from_secs(300), "client allows remote cleanup to finish");
    }

    #[tokio::test]
    async fn remote_archive_retention_failure_names_the_required_supervisor() {
        let runner = TimeoutOnlyRunner::new(Err("timeout: not found".into()));
        let error = prune_remote_checkout_archives(&runner, Path::new("/archives"), 14, std::time::Duration::from_secs(300))
            .await
            .expect_err("missing supervisor refuses an unbounded sweep");
        assert!(error.contains("GNU timeout"), "dependency should be named: {error}");
        assert!(error.contains("install coreutils"), "operator should have an actionable remedy: {error}");
        assert!(error.contains("timeout: not found"), "original command error should be preserved: {error}");
    }

    #[tokio::test]
    async fn remote_archive_retention_rejects_a_deadline_that_disables_the_supervisor() {
        let runner = TimeoutOnlyRunner::new(Ok(String::new()));
        assert!(prune_remote_checkout_archives(&runner, Path::new("/archives"), 14, std::time::Duration::ZERO).await.is_err());
        assert!(runner.calls.lock().expect("calls").is_empty(), "GNU timeout treats zero as an unbounded operation");
    }

    #[tokio::test]
    async fn archive_retention_removes_expired_directories_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let archive_root = dir.path().join(".flotilla-archives");
        let old = archive_root.join("old");
        let recent = archive_root.join("recent");
        std::fs::create_dir_all(&old).expect("old archive");
        std::fs::create_dir(&recent).expect("recent archive");
        let past = "200001010000.00".to_string();
        let touched = std::process::Command::new("touch").args(["-t", &past]).arg(&old).status().expect("age archive");
        assert!(touched.success());
        prune_checkout_archives(&flotilla_provider_runtime::ProcessCommandRunner, &archive_root, 14).await.expect("prune archive root");
        assert!(!old.exists());
        assert!(recent.exists());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn remote_archive_deadline_stops_find_and_rm_and_allows_the_next_root() {
        use std::os::unix::fs::PermissionsExt;

        use flotilla_provider_runtime::host_environment::{HostEnvironment, HostSupply};
        use flotilla_provider_runtime::ssh_runner::SshCommandRunner;
        use flotilla_provider_runtime::ChannelLabel;
        use flotilla_provider_runtime::ProcessCommandRunner;

        // Execute the remote command locally the way sshd does, preserving the
        // real SSH decorator and process runner. The remote shell takes its
        // PATH from the host's declared supplies, never a login profile (#3722).
        // No live host or SSH credentials are required.
        struct LoopbackSshRunner(PathBuf);
        #[async_trait]
        impl CommandRunner for LoopbackSshRunner {
            async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
                assert_eq!(cmd, "ssh");
                let home = format!("HOME={}", self.0.display());
                ProcessCommandRunner.run("env", &[&home, "sh", "-c", args.last().expect("remote command")], cwd, label).await
            }
            async fn run_output(&self, _: &str, _: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
                Err("unused output seam".into())
            }
            async fn exists(&self, _: &str, _: &[&str]) -> bool {
                false
            }
        }

        // The two blocked commands use separate roots and run concurrently.
        let case = |blocked_command: &'static str| async move {
            let dir = tempfile::tempdir().expect("tempdir");
            let bin = dir.path().join("bin");
            std::fs::create_dir(&bin).expect("bin");
            let root = dir.path().join("archives");
            let old = root.join("old");
            std::fs::create_dir_all(&old).expect("old archive");
            let marker = dir.path().join("orphan-finished");
            let started = dir.path().join("command-started");
            let shim = bin.join(blocked_command);
            std::fs::write(
                &shim,
                format!(
                    "#!/bin/sh\nprintf started > {}\nsleep 2\nprintf orphan > {}\n",
                    flotilla_protocol::arg::shell_quote(started.to_str().expect("started path")),
                    flotilla_protocol::arg::shell_quote(marker.to_str().expect("marker path"))
                ),
            )
            .expect("blocked command");
            std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("executable shim");
            let past = "200001010000.00".to_string();
            assert!(std::process::Command::new("touch").args(["-t", &past]).arg(&old).status().expect("age archive").success());
            let shims = HostEnvironment::new(vec![HostSupply {
                name: "shims".into(),
                path: vec![bin.to_str().expect("bin path").to_string()],
                env: Vec::new(),
            }])
            .expect("shim supply");
            let runner =
                SshCommandRunner::new("loopback", false, Arc::new(LoopbackSshRunner(dir.path().to_path_buf()))).with_environment(shims);
            assert!(prune_remote_checkout_archives(&runner, &root, 14, Duration::from_secs(1)).await.is_err());
            assert!(started.exists(), "the {blocked_command} command must actually have started before cancellation");
            // Real subprocess timing: the shim's own two-second sleep must not outlive the cancellation.
            tokio::time::sleep(Duration::from_millis(2200)).await;
            assert!(!marker.exists(), "timed-out {blocked_command} must not continue on the remote host");
            std::fs::remove_file(shim).expect("unblock commands");
            prune_remote_checkout_archives(&runner, &root, 14, std::time::Duration::from_secs(5)).await.expect("next sweep succeeds");
            assert!(!old.exists());
        };
        tokio::join!(case("find"), case("rm"));
    }

    #[tokio::test]
    async fn a_worktree_off_its_branch_on_published_commits_is_removed() {
        let live = if replay::is_live() {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path().to_path_buf();
            let remote = root.join("remote.git");
            let repo = root.join("repo");
            git(&root, &["init", "--bare", remote.to_str().expect("remote path")]);
            std::fs::create_dir(&repo).expect("repo dir");
            git(&repo, &["init", "-b", "main"]);
            git(&repo, &["config", "user.email", "test@example.com"]);
            git(&repo, &["config", "user.name", "Test"]);
            std::fs::write(repo.join("README.md"), "initial\n").expect("initial file");
            git(&repo, &["add", "README.md"]);
            git(&repo, &["commit", "-m", "initial"]);
            git(&repo, &["remote", "add", "origin", remote.to_str().expect("remote path")]);
            git(&repo, &["push", "origin", "main"]);
            Some((dir, root))
        } else {
            None
        };
        let root = live.as_ref().map(|(_, root)| root.clone()).unwrap_or_else(|| PathBuf::from("/test"));
        let repo = root.join("repo");
        let target = root.join("convoy-new");
        let target = target.to_str().expect("target path");
        let mut masks = replay::Masks::new();
        masks.add(root.to_str().expect("root path"), "{root}");
        let session = replay::test_session(&fixture_path("vcs", "git_cli_convoy_worktree.yaml"), masks);
        let runner = replay::test_runner(&session);
        let vcs = test_fl(&repo, runner.clone(), true);

        let prepared =
            vcs.materialise_checkout("convoy/new", Some("main"), target, "flotilla-managed: convoy/new").await.expect("prepare worktree");
        assert_eq!(prepared.provenance, CheckoutBranchProvenance::CreatedForConvoy);
        assert_eq!(prepared.commit.as_deref().map(str::len), Some(40));
        // Off its branch, on a commit the remote holds: the branch it is on does not matter.
        if replay::is_live() {
            git(Path::new(target), &["checkout", "--detach", "origin/main"]);
        }
        assert_eq!(
            vcs.remove_materialised_checkout("convoy/new", target, &TEARDOWN).await.expect("remove worktree"),
            CheckoutRemoval::Removed
        );
        session.finish();
    }
}

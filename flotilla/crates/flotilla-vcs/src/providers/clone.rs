use std::sync::Arc;

#[cfg(test)]
use async_trait::async_trait;
use flotilla_resources::CheckoutBranchProvenance;
use tracing::info;

use crate::vcs::existing_checkout_branch_error;
use crate::vcs::CheckoutMaterialisation;
use crate::vcs::EnumeratedCheckout;
use crate::vcs::GitCliBackend;
use crate::vcs::VcsBackend;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::Checkout;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandRunner;

/// A `CheckoutManager` for sandbox/container environments that uses
/// `git clone --reference` from a read-only reference repo (typically
/// bind-mounted at `/ref/repo`).
///
/// Instead of git worktrees (which require a shared `.git` directory),
/// this creates independent clones under `/workspace/<branch>` that
/// share objects with the reference repo for fast, space-efficient setup.
pub struct ReferenceCloneStrategy {
    runner: Arc<dyn CommandRunner>,
    reference_dir: ExecutionEnvironmentPath,
}

/// Where an environment mounts the reference clone its checkouts borrow objects from.
pub const REFERENCE_CLONE_DIR: &str = "/ref/repo";

const WORKSPACE_ROOT: &str = "/workspace";

impl ReferenceCloneStrategy {
    pub fn new(runner: Arc<dyn CommandRunner>, reference_dir: ExecutionEnvironmentPath) -> Self {
        Self { runner, reference_dir }
    }

    /// The clone this one borrows objects from, which outlives it.
    pub(crate) fn reference_dir(&self) -> &std::path::Path {
        self.reference_dir.as_path()
    }

    fn ref_dir_str(&self) -> Result<&str, String> {
        self.reference_dir.as_path().to_str().ok_or_else(|| "reference dir path is not valid UTF-8".to_string())
    }

    /// Get the remote URL from the reference repo.
    pub(crate) async fn remote_url(&self) -> Result<String, String> {
        let ref_dir = self.ref_dir_str()?;
        let url = self
            .runner
            .run("git", &["--git-dir", ref_dir, "remote", "get-url", "origin"], self.reference_dir.as_path(), &ChannelLabel::Default)
            .await?;
        Ok(url.trim().to_string())
    }

    /// Resolve the reference repo's current HEAD commit so fresh branch creation
    /// does not depend on the remote advertising a usable symbolic HEAD.
    async fn reference_head_commit(&self) -> Result<String, String> {
        let ref_dir = self.ref_dir_str()?;
        let commit = self
            .runner
            .run("git", &["--git-dir", ref_dir, "rev-parse", "HEAD"], self.reference_dir.as_path(), &ChannelLabel::Default)
            .await?;
        Ok(commit.trim().to_string())
    }

    /// Sanitize a branch name for use as a directory name.
    /// Uses `%2F` encoding for `/` to avoid collisions (e.g. `feat/foo` vs `feat-foo`).
    fn sanitize_branch(branch: &str) -> String {
        branch.replace('/', "%2F")
    }
}

impl ReferenceCloneStrategy {
    pub(crate) async fn materialise_checkout(
        &self,
        branch: &str,
        base_ref: Option<&str>,
        target: &str,
    ) -> Result<CheckoutMaterialisation, String> {
        let reference_dir = self.ref_dir_str()?;
        let target_path = std::path::Path::new(target);
        if self.runner.path_exists(target_path).await? {
            let backend = GitCliBackend::checkout_root(target_path, &*self.runner);
            if backend.current_branch().await?.trim() != branch {
                return Err(format!("checkout target {target} already exists on a different branch"));
            }
            let provenance = if backend.ref_exists(&format!("refs/flotilla/bootstrap/{branch}")).await {
                CheckoutBranchProvenance::CreatedForConvoy
            } else {
                CheckoutBranchProvenance::PreExisting
            };
            return Ok(CheckoutMaterialisation { commit: Some(backend.head_commit_text().await?.trim().to_string()), provenance });
        }

        let remote_url = self.remote_url().await?;
        let local_ref = format!("refs/heads/{branch}");
        let local_exists = self
            .runner
            .run(
                "git",
                &["--git-dir", reference_dir, "show-ref", "--verify", "--quiet", &local_ref],
                std::path::Path::new("/"),
                &ChannelLabel::Default,
            )
            .await
            .is_ok();
        if local_exists {
            return Err(existing_checkout_branch_error(branch, None));
        }
        let base = base_ref.ok_or_else(|| format!("branch {branch} does not exist and no base ref was supplied"))?;
        self.runner
            .run(
                "git",
                &["clone", "--reference", reference_dir, "--no-checkout", &remote_url, target],
                std::path::Path::new("/"),
                &ChannelLabel::Default,
            )
            .await?;
        let backend = GitCliBackend::checkout_root(target_path, &*self.runner);
        let remote_ref = format!("refs/remotes/origin/{branch}");
        // This check relies on cloning all remote heads. If cloning becomes
        // single-branch/shallow, fetch the requested branch explicitly first.
        let adopted = backend.ref_exists(&remote_ref).await;
        let prepare = async {
            if adopted {
                backend.verify_remote_adoption(branch, Some(base)).await?;
            }
            let base = if adopted { remote_ref.clone() } else { format!("origin/{base}") };
            self.runner
                .run("git", &["-C", target, "checkout", "-b", branch, &base], std::path::Path::new("/"), &ChannelLabel::Default)
                .await?;
            let commit = backend.head_commit_text().await?.trim().to_string();
            if !adopted {
                self.runner
                    .run(
                        "git",
                        &["-C", target, "update-ref", &format!("refs/flotilla/bootstrap/{branch}"), &commit],
                        std::path::Path::new("/"),
                        &ChannelLabel::Default,
                    )
                    .await?;
            }
            Ok::<String, String>(commit)
        }
        .await;
        let commit = match prepare {
            Ok(commit) => commit,
            Err(error) => return Err(crate::vcs::cleanup_clone_path(&*self.runner, target, error).await),
        };
        Ok(CheckoutMaterialisation {
            commit: Some(commit),
            provenance: if adopted { CheckoutBranchProvenance::PreExisting } else { CheckoutBranchProvenance::CreatedForConvoy },
        })
    }

    pub(crate) async fn validate_target(
        &self,
        _repo_root: &ExecutionEnvironmentPath,
        branch: &str,
        intent: flotilla_protocol::CheckoutIntent,
    ) -> Result<(), String> {
        super::validate_checkout_target_in_git_dir(self.reference_dir.as_path(), std::path::Path::new("/"), branch, intent, &*self.runner)
            .await
    }

    pub(crate) async fn enumerate_checkouts(&self) -> Result<Vec<EnumeratedCheckout>, String> {
        // List directories under /workspace/
        let output = self
            .runner
            .run("ls", &["-1", WORKSPACE_ROOT], std::path::Path::new(WORKSPACE_ROOT), &ChannelLabel::Default)
            .await
            .unwrap_or_default();

        let mut checkouts = Vec::new();
        for entry in output.lines() {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let dir = format!("{WORKSPACE_ROOT}/{entry}");
            let dir_path = std::path::Path::new(&dir);

            // Require a checkout root; a child of another repository is not a clone.
            // Keep the explicit gitdir aligned with GitCliBackend::checkout_root.
            let is_git = self
                .runner
                .run("git", &["-C", &dir, "--git-dir=.git", "rev-parse", "--is-inside-work-tree"], dir_path, &ChannelLabel::Default)
                .await
                .is_ok();

            if !is_git {
                continue;
            }

            // Get the branch name
            let branch = self
                .runner
                .run("git", &["-C", &dir, "--git-dir=.git", "rev-parse", "--abbrev-ref", "HEAD"], dir_path, &ChannelLabel::Default)
                .await
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| entry.to_string());

            checkouts.push(EnumeratedCheckout { path: ExecutionEnvironmentPath::new(dir), git_ref: branch, is_main: false });
        }

        Ok(checkouts)
    }

    pub(crate) async fn list_checkouts(
        &self,
        _repo_root: &ExecutionEnvironmentPath,
    ) -> Result<Vec<(ExecutionEnvironmentPath, Checkout)>, String> {
        self.enumerate_checkouts().await.map(|checkouts| checkouts.into_iter().map(EnumeratedCheckout::into_provider_checkout).collect())
    }

    pub(crate) async fn create_checkout(
        &self,
        _repo_root: &ExecutionEnvironmentPath,
        branch: &str,
        create_branch: bool,
    ) -> Result<(ExecutionEnvironmentPath, Checkout), String> {
        let remote_url = self.remote_url().await?;
        let sanitized = Self::sanitize_branch(branch);
        let checkout_dir = format!("{WORKSPACE_ROOT}/{sanitized}");
        let ref_dir = self.ref_dir_str()?;

        info!(%branch, %checkout_dir, %create_branch, "clone: creating checkout");

        if create_branch {
            self.validate_target(_repo_root, branch, flotilla_protocol::CheckoutIntent::FreshBranch).await?;
            let start_point = self.reference_head_commit().await?;

            // Fresh branch: clone without checkout, then create the branch from
            // the reference repo's resolved HEAD commit instead of trusting the
            // remote's symbolic HEAD configuration.
            self.runner
                .run(
                    "git",
                    &["clone", "--reference", ref_dir, "--no-checkout", &remote_url, &checkout_dir],
                    std::path::Path::new("/"),
                    &ChannelLabel::Default,
                )
                .await?;

            self.runner
                .run(
                    "git",
                    &["-C", &checkout_dir, "checkout", "-b", branch, &start_point],
                    std::path::Path::new(&checkout_dir),
                    &ChannelLabel::Default,
                )
                .await?;
        } else {
            // Existing branch: clone with -b
            self.runner
                .run(
                    "git",
                    &["clone", "--reference", ref_dir, "-b", branch, &remote_url, &checkout_dir],
                    std::path::Path::new("/"),
                    &ChannelLabel::Default,
                )
                .await?;
        }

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

        Ok((ExecutionEnvironmentPath::new(checkout_dir), checkout))
    }

    pub(crate) async fn remove_checkout(&self, _repo_root: &ExecutionEnvironmentPath, branch: &str) -> Result<(), String> {
        let sanitized = Self::sanitize_branch(branch);
        let checkout_dir = format!("{WORKSPACE_ROOT}/{sanitized}");
        info!(%branch, %checkout_dir, "clone: removing checkout");

        self.runner.run("rm", &["-rf", &checkout_dir], std::path::Path::new("/"), &ChannelLabel::Default).await?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        fs,
        path::{Path, PathBuf},
        sync::Mutex,
    };

    use tempfile::TempDir;

    use super::*;
    use crate::providers::checkout_test_support::git;
    use crate::vcs::FlotillaVcs;
    use crate::vcs::GitCheckoutStrategy;
    use crate::vcs::Vcs;
    use flotilla_provider_runtime::ChannelLabel;
    use flotilla_provider_runtime::CommandOutput;
    use flotilla_provider_runtime::CommandRunner;
    use flotilla_provider_runtime::ProcessCommandRunner;

    /// A test runner that records all (cmd, args) calls and returns queued responses.
    struct RecordingRunner {
        responses: Mutex<VecDeque<Result<String, String>>>,
        calls: Mutex<Vec<(String, Vec<String>)>>,
    }

    impl RecordingRunner {
        fn new(responses: Vec<Result<String, String>>) -> Self {
            Self { responses: Mutex::new(responses.into()), calls: Mutex::new(Vec::new()) }
        }

        fn calls(&self) -> Vec<(String, Vec<String>)> {
            self.calls.lock().expect("calls lock").clone()
        }
    }

    #[async_trait]
    impl CommandRunner for RecordingRunner {
        async fn run(&self, cmd: &str, args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
            self.calls.lock().expect("calls lock").push((cmd.into(), args.iter().map(|a| (*a).into()).collect()));
            self.responses.lock().expect("responses lock").pop_front().expect("RecordingRunner: no more responses")
        }

        async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
            match self.run(cmd, args, cwd, label).await {
                Ok(stdout) => Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) }),
                Err(stderr) => Ok(CommandOutput { stdout: String::new(), stderr, exit_code: Some(1) }),
            }
        }

        async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
            true
        }
    }

    /// Executes real git commands while remapping the logical `/workspace` paths
    /// used by `ReferenceCloneStrategy` into a writable temp directory for tests.
    struct WorkspaceMappingRunner {
        inner: ProcessCommandRunner,
        workspace_root: PathBuf,
    }

    impl WorkspaceMappingRunner {
        fn new(workspace_root: PathBuf) -> Self {
            Self { inner: ProcessCommandRunner, workspace_root }
        }

        fn map_path(&self, path: &Path) -> PathBuf {
            Self::map_workspace_path(path.to_string_lossy().as_ref(), &self.workspace_root)
        }

        fn map_arg(&self, arg: &str) -> String {
            Self::map_workspace_path(arg, &self.workspace_root).to_string_lossy().into_owned()
        }

        fn map_workspace_path(raw: &str, workspace_root: &Path) -> PathBuf {
            if raw == WORKSPACE_ROOT {
                return workspace_root.to_path_buf();
            }

            if let Some(rest) = raw.strip_prefix(&format!("{WORKSPACE_ROOT}/")) {
                return workspace_root.join(rest);
            }

            PathBuf::from(raw)
        }
    }

    #[async_trait]
    impl CommandRunner for WorkspaceMappingRunner {
        async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
            let mapped_args: Vec<String> = args.iter().map(|arg| self.map_arg(arg)).collect();
            let mapped_arg_refs: Vec<&str> = mapped_args.iter().map(String::as_str).collect();
            self.inner.run(cmd, &mapped_arg_refs, &self.map_path(cwd), label).await
        }

        async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
            let mapped_args: Vec<String> = args.iter().map(|arg| self.map_arg(arg)).collect();
            let mapped_arg_refs: Vec<&str> = mapped_args.iter().map(String::as_str).collect();
            self.inner.run_output(cmd, &mapped_arg_refs, &self.map_path(cwd), label).await
        }

        async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
            self.inner.exists(cmd, args).await
        }
    }

    fn setup_real_clone_repo() -> (TempDir, PathBuf, PathBuf) {
        // Fixed under /tmp rather than the ambient TMPDIR: WorkspaceMappingRunner
        // rewrites any path prefixed with the WORKSPACE_ROOT sentinel ("/workspace"),
        // so a fixture rooted under a TMPDIR pointed inside a `/workspace` checkout
        // (as recommended for the Codex sandbox) would collide with that sentinel.
        let dir = tempfile::Builder::new().prefix("flotilla-clone-fixture-").tempdir_in("/tmp").expect("failed to create tempdir");
        let base = dir.path().canonicalize().expect("failed to canonicalize tempdir");
        let remote = base.join("origin.git");
        let reference = base.join("reference");
        let workspace_root = base.join("workspace-root");

        git(&base, &["init", "--bare", remote.to_str().expect("non-UTF-8 path")]);
        git(&base, &["clone", remote.to_str().expect("non-UTF-8 path"), reference.to_str().expect("non-UTF-8 path")]);
        git(&reference, &["config", "user.email", "test@test.com"]);
        git(&reference, &["config", "user.name", "Test"]);

        fs::write(reference.join("README.md"), "# Test\n").expect("failed to write README");
        git(&reference, &["add", "README.md"]);
        git(&reference, &["commit", "-m", "Initial commit"]);
        git(&reference, &["branch", "-M", "main"]);
        git(&reference, &["push", "origin", "main"]);

        fs::create_dir(&workspace_root).expect("failed to create workspace root");

        (dir, reference.join(".git"), workspace_root)
    }

    #[tokio::test]
    async fn create_checkout_existing_branch() {
        let runner = Arc::new(RecordingRunner::new(vec![
            // remote_url: git --git-dir /ref/repo remote get-url origin
            Ok("https://github.com/org/repo.git\n".into()),
            // git clone --reference /ref/repo -b feat https://github.com/org/repo.git /workspace/feat
            Ok(String::new()),
        ]));

        let mgr = ReferenceCloneStrategy::new(runner.clone(), ExecutionEnvironmentPath::new("/ref/repo"));
        let (path, checkout) =
            mgr.create_checkout(&ExecutionEnvironmentPath::new("/ref/repo"), "feat", false).await.expect("create_checkout should succeed");

        assert_eq!(path, ExecutionEnvironmentPath::new("/workspace/feat"));
        assert_eq!(checkout.branch, "feat");
        assert!(!checkout.is_main);

        let calls = runner.calls();
        assert_eq!(calls.len(), 2);

        // First call: get remote URL
        assert_eq!(calls[0].0, "git");
        assert!(calls[0].1.contains(&"remote".to_string()));
        assert!(calls[0].1.contains(&"get-url".to_string()));

        // Second call: git clone --reference ... -b branch
        assert_eq!(calls[1].0, "git");
        assert!(calls[1].1.contains(&"clone".to_string()));
        assert!(calls[1].1.contains(&"--reference".to_string()));
        assert!(calls[1].1.contains(&"-b".to_string()));
        assert!(calls[1].1.contains(&"feat".to_string()));
    }

    #[tokio::test]
    async fn create_checkout_fresh_branch() {
        let runner = Arc::new(RecordingRunner::new(vec![
            // remote_url: git --git-dir /ref/repo remote get-url origin
            Ok("https://github.com/org/repo.git\n".into()),
            // show-ref local — not found
            Err("".to_string()),
            // show-ref remote — not found
            Err("".to_string()),
            // git --git-dir /ref/repo rev-parse HEAD
            Ok("abc123\n".to_string()),
            // git clone --reference /ref/repo --no-checkout ... /workspace/my-feature
            Ok(String::new()),
            // git -C /workspace/my-feature checkout -b my-feature abc123
            Ok(String::new()),
        ]));

        let mgr = ReferenceCloneStrategy::new(runner.clone(), ExecutionEnvironmentPath::new("/ref/repo"));
        let (path, checkout) = mgr
            .create_checkout(&ExecutionEnvironmentPath::new("/ref/repo"), "my-feature", true)
            .await
            .expect("create_checkout should succeed");

        assert_eq!(path, ExecutionEnvironmentPath::new("/workspace/my-feature"));
        assert_eq!(checkout.branch, "my-feature");

        let calls = runner.calls();
        assert_eq!(calls.len(), 6);

        // First call: get remote URL
        assert_eq!(calls[0].0, "git");
        assert!(calls[0].1.contains(&"get-url".to_string()));

        // Second + third calls: show-ref checks
        assert_eq!(calls[1].0, "git");
        assert!(calls[1].1.contains(&"show-ref".to_string()));
        assert_eq!(calls[2].0, "git");
        assert!(calls[2].1.contains(&"show-ref".to_string()));

        // Fourth call: git --git-dir /ref/repo rev-parse HEAD
        assert_eq!(calls[3].0, "git");
        assert!(calls[3].1.contains(&"rev-parse".to_string()));
        assert!(calls[3].1.contains(&"HEAD".to_string()));

        // Fifth call: git clone --reference ... --no-checkout
        assert_eq!(calls[4].0, "git");
        assert!(calls[4].1.contains(&"clone".to_string()));
        assert!(calls[4].1.contains(&"--no-checkout".to_string()));
        assert!(!calls[4].1.contains(&"-b".to_string()));

        // Sixth call: git checkout -b
        assert_eq!(calls[5].0, "git");
        assert!(calls[5].1.contains(&"checkout".to_string()));
        assert!(calls[5].1.contains(&"-b".to_string()));
        assert!(calls[5].1.contains(&"my-feature".to_string()));
        assert!(calls[5].1.contains(&"abc123".to_string()));
    }

    #[tokio::test]
    async fn create_checkout_fresh_branch_populates_working_tree() {
        let (_dir, reference_git_dir, workspace_root) = setup_real_clone_repo();
        let runner = Arc::new(WorkspaceMappingRunner::new(workspace_root.clone()));
        let mgr = ReferenceCloneStrategy::new(runner.clone(), ExecutionEnvironmentPath::new(reference_git_dir.clone()));

        let (_path, checkout) = mgr
            .create_checkout(&ExecutionEnvironmentPath::new(reference_git_dir), "my-feature", true)
            .await
            .expect("create_checkout should succeed");

        assert_eq!(checkout.branch, "my-feature");

        let checkout_dir = workspace_root.join("my-feature");
        assert!(checkout_dir.join("README.md").exists(), "fresh branch checkout should populate the working tree");

        let status =
            runner.run("git", &["status", "--short"], &checkout_dir, &ChannelLabel::Default).await.expect("git status should succeed");
        assert!(status.trim().is_empty(), "fresh branch checkout should be clean, got: {status:?}");
    }

    #[tokio::test]
    async fn create_checkout_fresh_branch_rejects_existing_remote_branch() {
        let runner = Arc::new(RecordingRunner::new(vec![
            Ok("https://github.com/org/repo.git\n".to_string()), // git remote get-url
            Err("".to_string()),                                 // show-ref local — not found
            Ok("".to_string()),                                  // show-ref remote — found!
        ]));
        let mgr = ReferenceCloneStrategy::new(runner.clone(), ExecutionEnvironmentPath::new("/ref/repo"));

        let result = mgr.create_checkout(&ExecutionEnvironmentPath::new("/workspace"), "existing-branch", true).await;

        assert!(result.is_err());
        assert!(result.unwrap_err().contains("already exists"));
    }

    #[tokio::test]
    async fn create_checkout_sanitizes_slashes() {
        let runner = Arc::new(RecordingRunner::new(vec![Ok("https://github.com/org/repo.git\n".into()), Ok(String::new())]));

        let mgr = ReferenceCloneStrategy::new(runner.clone(), ExecutionEnvironmentPath::new("/ref/repo"));
        let (path, _) = mgr
            .create_checkout(&ExecutionEnvironmentPath::new("/ref/repo"), "feature/deep/branch", false)
            .await
            .expect("create_checkout should succeed");

        assert_eq!(path, ExecutionEnvironmentPath::new("/workspace/feature%2Fdeep%2Fbranch"));
    }

    #[tokio::test]
    async fn remove_checkout_calls_rm() {
        let runner = Arc::new(RecordingRunner::new(vec![
            // rm -rf /workspace/my-feature
            Ok(String::new()),
        ]));

        let mgr = ReferenceCloneStrategy::new(runner.clone(), ExecutionEnvironmentPath::new("/ref/repo"));
        mgr.remove_checkout(&ExecutionEnvironmentPath::new("/ref/repo"), "my-feature").await.expect("remove_checkout should succeed");

        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "rm");
        assert_eq!(calls[0].1, vec!["-rf", "/workspace/my-feature"]);
    }

    // Glue: both APIs retain independent clone membership and branch labels without enrichment.
    #[tokio::test]
    async fn list_checkouts_finds_git_repos() {
        for lightweight in [false, true] {
            let runner = Arc::new(RecordingRunner::new(vec![
                // ls -1 /workspace/
                Ok("feat-a\nfeat-b\nnot-a-repo\n".into()),
                // git -C /workspace/feat-a rev-parse --is-inside-work-tree
                Ok("true\n".into()),
                // git -C /workspace/feat-a rev-parse --abbrev-ref HEAD
                Ok("feat/a\n".into()),
                // git -C /workspace/feat-b rev-parse --is-inside-work-tree
                Ok("true\n".into()),
                // git -C /workspace/feat-b rev-parse --abbrev-ref HEAD
                Ok("feat/b\n".into()),
                // git -C /workspace/not-a-repo rev-parse --is-inside-work-tree
                Err("fatal: not a git repository".into()),
            ]));

            let mgr = ReferenceCloneStrategy::new(runner.clone(), ExecutionEnvironmentPath::new("/ref/repo"));
            let vcs = FlotillaVcs::new(
                ExecutionEnvironmentPath::new("/workspace/feat-a"),
                runner.clone(),
                GitCheckoutStrategy::ReferenceClone(mgr),
            );
            let checkouts = if lightweight {
                vcs.enumerate_checkouts().await.expect("enumerate clones")
            } else {
                vcs.list_checkouts().await.expect("list clones").into_iter().map(EnumeratedCheckout::from).collect()
            };
            assert_eq!(
                checkouts,
                vec![
                    EnumeratedCheckout {
                        path: ExecutionEnvironmentPath::new("/workspace/feat-a"),
                        git_ref: "feat/a".into(),
                        is_main: false
                    },
                    EnumeratedCheckout {
                        path: ExecutionEnvironmentPath::new("/workspace/feat-b"),
                        git_ref: "feat/b".into(),
                        is_main: false
                    },
                ]
            );
            assert_eq!(runner.calls().len(), 6, "listing, root probes, and branch queries only");
        }
    }
}

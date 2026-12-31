use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    process::Command as ProcessCommand,
    sync::{atomic::AtomicBool, Arc, Mutex as StdMutex},
};

use async_trait::async_trait;
const NAMESPACE: &str = "flotilla";
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::LifecycleReading;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandOutput;
use flotilla_provider_runtime::CommandRunner;
use flotilla_provider_runtime::ProcessCommandRunner;
use flotilla_provisioning_testkit::{replicate_home_at, EngineReads};
use flotilla_resources::{
    environment_records::{EnvironmentRecord, EnvironmentRecords},
    CheckoutBranchProvenance, EnvironmentSpec, HostDirectEnvironmentSpec,
};
use tempfile::TempDir;

use super::*;
use crate::{
    reconcilers::{clone::runtime::clone_staging_path, runtime_tests::FailFirstCloneProcessRunner},
    test_git_repo::TestGitRepo,
};

#[tokio::test]
async fn checkout_runtime_creates_convoy_branch_from_snapshotted_base() {
    let temp = TempDir::new().expect("tempdir");
    let clone = TestGitRepo::init(temp.path().join("clone")).with_initial_commit();
    let target = temp.path().join("workspace/flotilla");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    runtime
        .create_worktree(
            clone.path().to_str().expect("utf-8 clone path"),
            "feature/multi-repo",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("worktree should create");

    let branch = ProcessCommand::new("git")
        .args(["-C", target.to_str().expect("utf-8 target path"), "branch", "--show-current"])
        .output()
        .expect("git should run");
    assert!(branch.status.success());
    assert_eq!(String::from_utf8(branch.stdout).expect("utf-8 branch").trim(), "feature/multi-repo");
}

#[tokio::test]
async fn checkout_runtime_branches_convoy_off_fetched_origin_tip_when_local_base_is_stale() {
    let temp = TempDir::new().expect("tempdir");
    let origin = TestGitRepo::init(temp.path().join("origin")).with_initial_commit();
    let origin_path = origin.path().to_str().expect("utf-8 origin path");

    let clone_path_buf = temp.path().join("clone");
    let clone_path = clone_path_buf.to_str().expect("utf-8 clone path");
    assert!(ProcessCommand::new("git").args(["clone", origin_path, clone_path]).status().expect("git clone should run").success());

    // Advance origin's main past what the shared clone saw at clone time; nothing
    // ever fetches or fast-forwards a shared clone's local main on its own.
    fs::write(origin.path().join("advance.txt"), "advance\n").expect("write advance file");
    assert!(ProcessCommand::new("git").args(["-C", origin_path, "add", "advance.txt"]).status().expect("git add should run").success());
    assert!(ProcessCommand::new("git")
        .args(["-C", origin_path, "commit", "-m", "advance main"])
        .status()
        .expect("git commit should run")
        .success());
    let origin_tip = ProcessCommand::new("git").args(["-C", origin_path, "rev-parse", "main"]).output().expect("git rev-parse should run");
    let origin_tip = String::from_utf8(origin_tip.stdout).expect("utf-8 rev").trim().to_string();

    let target = temp.path().join("workspace/flotilla");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    runtime
        .create_worktree(clone_path, "feature/fresh-from-origin", Some("main"), target.to_str().expect("utf-8 target path"))
        .await
        .expect("worktree should create");

    let head = ProcessCommand::new("git")
        .args(["-C", target.to_str().expect("utf-8 target path"), "rev-parse", "HEAD"])
        .output()
        .expect("git rev-parse should run");
    let head = String::from_utf8(head.stdout).expect("utf-8 head").trim().to_string();

    assert_eq!(head, origin_tip, "fresh convoy branch should start from the fetched origin tip, not the shared clone's stale local main");
}

#[tokio::test]
async fn checkout_runtime_branches_off_a_force_pushed_origin_base_ref() {
    let temp = TempDir::new().expect("tempdir");
    let origin = TestGitRepo::init(temp.path().join("origin")).with_initial_commit();
    let origin_path = origin.path().to_str().expect("utf-8 origin path");

    let clone_path_buf = temp.path().join("clone");
    let clone_path = clone_path_buf.to_str().expect("utf-8 clone path");
    assert!(ProcessCommand::new("git").args(["clone", origin_path, clone_path]).status().expect("git clone should run").success());

    // Rewrite origin's main to a commit that is not a descendant of what the shared
    // clone cached at clone time, simulating a rebase/force-push of the base branch.
    // A plain (non-force) fetch cannot fast-forward onto this and must be rejected.
    assert!(ProcessCommand::new("git")
        .args(["-C", origin_path, "commit", "--amend", "-m", "rewritten root commit"])
        .status()
        .expect("git commit --amend should run")
        .success());
    let origin_tip = ProcessCommand::new("git").args(["-C", origin_path, "rev-parse", "main"]).output().expect("git rev-parse should run");
    let origin_tip = String::from_utf8(origin_tip.stdout).expect("utf-8 rev").trim().to_string();
    let cached_tip = ProcessCommand::new("git")
        .args(["-C", clone_path, "rev-parse", "refs/remotes/origin/main"])
        .output()
        .expect("git rev-parse should run");
    let cached_tip = String::from_utf8(cached_tip.stdout).expect("utf-8 rev").trim().to_string();
    assert_ne!(origin_tip, cached_tip, "the rewrite should actually diverge from what the clone cached");

    let target = temp.path().join("workspace/flotilla");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    runtime
        .create_worktree(clone_path, "feature/onto-rewritten-base", Some("main"), target.to_str().expect("utf-8 target path"))
        .await
        .expect("worktree should create");

    let head = ProcessCommand::new("git")
        .args(["-C", target.to_str().expect("utf-8 target path"), "rev-parse", "HEAD"])
        .output()
        .expect("git rev-parse should run");
    let head = String::from_utf8(head.stdout).expect("utf-8 head").trim().to_string();

    assert_eq!(
        head, origin_tip,
        "a force-updating fetch should land on the rewritten origin tip, not the clone's cached pre-rewrite tracking ref"
    );
}

#[tokio::test]
async fn checkout_runtime_falls_back_to_local_base_ref_when_fetch_fails() {
    let temp = TempDir::new().expect("tempdir");
    // A reachable but empty origin: `git remote get-url` and `ls-remote` for the
    // (nonexistent) convoy branch succeed, but fetching `main` fails because origin
    // never advertises it — exercising the same fetch-error path as an offline host.
    let origin = TestGitRepo::init(temp.path().join("origin"));
    let clone =
        TestGitRepo::init(temp.path().join("clone")).with_initial_commit().with_origin(origin.path().to_str().expect("utf-8 origin path"));
    let target = temp.path().join("workspace/flotilla");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    runtime
        .create_worktree(
            clone.path().to_str().expect("utf-8 clone path"),
            "feature/offline",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("worktree should still create when fetching the base ref fails");

    let branch = ProcessCommand::new("git")
        .args(["-C", target.to_str().expect("utf-8 target path"), "branch", "--show-current"])
        .output()
        .expect("git should run");
    assert_eq!(String::from_utf8(branch.stdout).expect("utf-8 branch").trim(), "feature/offline");
}

#[tokio::test]
async fn checkout_runtime_recovers_a_worktree_after_its_completion_is_lost() {
    let temp = TempDir::new().expect("tempdir");
    let clone = TestGitRepo::init(temp.path().join("clone")).with_initial_commit();
    let target = temp.path().join("workspace/flotilla");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    let first = runtime
        .create_worktree(
            clone.path().to_str().expect("utf-8 clone path"),
            "feature/redrive",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("first worktree actuation should succeed");
    let recovered = runtime
        .create_worktree(
            clone.path().to_str().expect("utf-8 clone path"),
            "feature/redrive",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("redrive should recover the worktree already created on disk");

    assert_eq!(recovered, first);
}

// #2610: teardown removes only empty convoy parents, and logs retained contents.
// Thread-local log capture must remain on this current-thread runtime.
#[tokio::test(flavor = "current_thread")]
async fn convoy_parent_cleanup_contract() {
    for extra in [None, Some("another-checkout"), Some("unexpected-file")] {
        let temp = TempDir::new().expect("tempdir");
        let parent = temp.path().join("convoy-contract");
        let target = parent.join("branch/repository");
        let clone = TestGitRepo::init(temp.path().join("clone")).with_initial_commit();
        let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };
        assert!(!parent.exists(), "materialisation must recreate missing convoy parents");
        runtime
            .create_worktree(
                clone.path().to_str().expect("test fixture operation succeeds"),
                "feature/cleanup",
                Some("main"),
                target.to_str().expect("test fixture operation succeeds"),
            )
            .await
            .expect("test fixture operation succeeds");
        fs::write(target.join("uncommitted.txt"), "save this").expect("test fixture operation succeeds");
        if let Some(extra) = extra {
            let extra_path = parent.join(extra);
            if extra == "another-checkout" {
                runtime
                    .create_worktree(
                        clone.path().to_str().expect("clone path"),
                        "feature/sibling",
                        Some("main"),
                        extra_path.to_str().expect("sibling path"),
                    )
                    .await
                    .expect("create sibling checkout");
            } else {
                fs::write(&extra_path, "keep me").expect("test fixture operation succeeds");
            }
        }
        let log = tempfile::NamedTempFile::new().expect("test fixture operation succeeds");
        let subscriber =
            tracing_subscriber::fmt().with_ansi(false).with_writer(log.reopen().expect("test fixture operation succeeds")).finish();
        let _logging = tracing::dispatcher::set_default(&flotilla_log_testkit::dispatch(subscriber));
        let outcome = runtime
            .remove_checkout(
                &CheckoutRemoval::Worktree {
                    clone_path: clone.path().to_str().expect("test fixture operation succeeds").into(),
                    branch: "feature/cleanup".into(),
                    target_path: target.to_str().expect("test fixture operation succeeds").into(),
                },
                &owner(),
            )
            .await
            .expect("test fixture operation succeeds");
        let CheckoutRemovalOutcome::Saved { reference } = outcome else { panic!("uncommitted work is saved first") };
        assert!(git_succeeds(clone.path(), &["cat-file", "-e", &format!("{reference}:uncommitted.txt")]));
        assert!(!target.exists());
        assert_eq!(parent.exists(), extra.is_some());
        if let Some(extra) = extra {
            // #4853: the refusal names what the parent still holds.
            let logs = fs::read_to_string(log.path()).expect("test fixture operation succeeds");
            assert!(
                logs.contains("convoy-contract") && logs.contains("keeping convoy checkout parent while it holds other entries"),
                "{logs}"
            );
            assert!(logs.contains(&format!("entries={extra}")), "{logs}");
            assert!(!logs.contains("cleanup refusal"), "a parent its siblings still hold is no refusal: {logs}");
        }
        if extra == Some("another-checkout") {
            // The last sibling's removal removes the parent the first one kept.
            runtime
                .remove_checkout(
                    &CheckoutRemoval::Worktree {
                        clone_path: clone.path().to_str().expect("clone path").into(),
                        branch: "feature/sibling".into(),
                        target_path: parent.join("another-checkout").to_str().expect("sibling path").into(),
                    },
                    &owner(),
                )
                .await
                .expect("remove the sibling checkout");
            assert!(!parent.exists(), "the last checkout's removal removes the convoy parent");
        }
    }
}

/// This home's live environments as the engine reads them, or the error its listing fails with.
struct LiveEnvironments(Result<Vec<EnvironmentRecord>, String>);

impl LiveEnvironments {
    /// Host-direct environments, each `(name, host, root)`.
    fn host_direct<'a>(environments: impl IntoIterator<Item = (&'a str, &'a str, &'a Path)>) -> Self {
        let record = |(name, host, root): (&str, &str, &Path)| EnvironmentRecord {
            name: name.into(),
            home: "home".into(),
            spec: EnvironmentSpec {
                cloud_sandbox: None,
                provider_address: None,
                host_direct: Some(HostDirectEnvironmentSpec {
                    host_ref: host.into(),
                    repo_default_dir: root.to_str().expect("root path").into(),
                }),
                docker: None,
            },
            vessel: None,
            requested_at: chrono::DateTime::UNIX_EPOCH,
            reading: LifecycleReading::Ready { identity: root.to_str().expect("root path").into() },
            launch: None,
            power: None,
        };
        Self(Ok(environments.into_iter().map(record).collect()))
    }
}

impl EnvironmentRecords for LiveEnvironments {
    fn codes(&self) -> Vec<flotilla_schema::KindCode> {
        Vec::new()
    }

    fn get(&self, _: &str, _: Option<&str>) -> Result<Option<EnvironmentRecord>, String> {
        unreachable!("the sweep reads live environments only")
    }

    fn archived(&self, _: &str) -> Result<bool, String> {
        unreachable!("the sweep reads live environments only")
    }

    fn find(&self, _: &str) -> Result<Option<EnvironmentRecord>, String> {
        unreachable!("the sweep reads live environments only")
    }

    fn observations(&self) -> &flotilla_resources::environment_records::EnvironmentObservations {
        unreachable!("the sweep reads live environments only")
    }

    fn live(&self) -> Result<Vec<EnvironmentRecord>, String> {
        self.0.clone()
    }

    fn every(&self) -> Result<Vec<EnvironmentRecord>, String> {
        self.0.clone()
    }

    fn held(&self, _: &str) -> Result<Vec<EnvironmentRecord>, String> {
        unreachable!("the sweep reads live environments only")
    }

    fn request(&self, _: &str, _: &EnvironmentSpec, _: Option<&str>) -> Result<bool, String> {
        unreachable!("the sweep requests nothing")
    }
}

/// The launches this store holds, at every home, or the error their listing fails with.
struct Launches(Result<Vec<String>, String>, flotilla_resources::convoy_records::ConvoyMemory);

impl Launches {
    fn named(names: &[&str]) -> Self {
        Self(Ok(names.iter().map(|name| (*name).to_owned()).collect()), Default::default())
    }

    fn record(name: &str) -> flotilla_resources::convoy_records::ConvoyRecord {
        use flotilla_resources::convoy::admission::AdmissionDocument;
        let snapshot = flotilla_resources::WorkflowSnapshot {
            cascade: None,
            exit: None,
            turn_delivery: Default::default(),
            stall_nudges: Default::default(),
            supervision: None,
            vessels: Vec::new(),
        };
        let (launch_of, launch) = flotilla_resources::convoy::engine::split_launch(name).expect("a launch name");
        flotilla_resources::convoy_records::ConvoyRecord {
            started_by: None,
            title: None,
            name: name.into(),
            home: "elsewhere".into(),
            version: 1,
            launch_of: launch_of.into(),
            launch,
            project: "another-project".into(),
            workflow_ref: Some("test".into()),
            stored_role: None,
            wanted: None,
            failures: 0,
            last_failure_at: None,
            admission: Some(Arc::new(AdmissionDocument {
                workflow_snapshot: snapshot,
                placement_decision: None,
                placement_policy: None,
                role: String::new(),
                standing: None,
                naming: None,
                dispatching_principal_ref: Some(flotilla_protocol::PrincipalRef { namespace: NAMESPACE.into(), name: "robert".into() }),
                continuation: None,
                inputs: Default::default(),
                repositories: Vec::new(),
                r#ref: None,
                adopted_checkout_refs: Default::default(),
                subjects: Vec::new(),
                instruction: None,
                workflow_template: None,
                placement_snapshot: None,
                vessel_placements: Default::default(),
                brief_artifacts: false,
                adopted_checkout: None,
                provenance: Default::default(),
            })),
            admitted_at: flotilla_resources::clock::now(),
            ended: None,
            retired: false,
            seats: Default::default(),
            promises: Default::default(),
            subjects: Vec::new(),
            unlinked: Vec::new(),
            features: Vec::new(),
        }
    }
}

impl flotilla_resources::convoy_records::ConvoyRecords for Launches {
    fn codes(&self) -> Vec<flotilla_schema::KindCode> {
        Vec::new()
    }
    fn home(&self) -> &str {
        "home"
    }

    fn get(&self, _: &str, _: Option<&str>) -> Result<Option<flotilla_resources::convoy_records::ConvoyRecord>, String> {
        unreachable!("the sweep lists every launch")
    }
    fn newest(&self, _: &str, _: &str, _: Option<&str>) -> Result<Option<flotilla_resources::convoy_records::ConvoyRecord>, String> {
        unreachable!("the sweep lists every launch")
    }
    fn holds(&self, _: &str, _: Option<&str>) -> Result<Option<flotilla_resources::convoy_records::LaunchHolds>, String> {
        unreachable!("the sweep lists every launch")
    }
    fn newest_holding(&self, _: &str, _: Option<&str>) -> Result<Option<flotilla_resources::convoy_records::ConvoyRecord>, String> {
        unreachable!("the sweep lists every launch")
    }
    fn over(&self, _: &str) -> Result<Option<(String, flotilla_resources::convoy_records::Over)>, String> {
        unreachable!("the sweep lists every launch")
    }
    fn holds_vessel(&self, _: &dyn Fn(&str, &str) -> Result<bool, String>) -> Result<bool, String> {
        unreachable!("the sweep lists every launch")
    }
    fn at(&self, _: &str) -> Result<flotilla_resources::convoy_records::ConvoyListing, String> {
        unreachable!("the sweep lists every launch")
    }
    fn every(&self) -> Result<flotilla_resources::convoy_records::ConvoyListing, String> {
        self.0.clone().map(|names| flotilla_resources::convoy_records::ConvoyListing {
            records: names.iter().map(|name| Self::record(name)).collect(),
            unreadable: Vec::new(),
        })
    }
    fn memory(&self) -> &flotilla_resources::convoy_records::ConvoyMemory {
        &self.1
    }
}

// #2610: another home's launch protects its shared host root, using the same path-safe
// directory name as checkout provisioning. Roots belonging to another host are never swept by
// this daemon.
#[tokio::test]
async fn empty_convoy_sweep_respects_other_homes_and_hosts() {
    let temp = TempDir::new().expect("test fixture operation succeeds");
    let local = temp.path().join("local");
    let remote = temp.path().join("remote");
    let live = flotilla_resources::convoy::engine::launch_slug("convoy-live#3");
    fs::create_dir_all(local.join(&live)).expect("test fixture operation succeeds");
    fs::create_dir_all(local.join("convoy-gone")).expect("test fixture operation succeeds");
    fs::create_dir_all(remote.join("convoy-gone")).expect("test fixture operation succeeds");
    let environments = LiveEnvironments::host_direct([("local-env", "local", local.as_path()), ("remote-env", "remote", remote.as_path())]);
    sweep_host_empty_convoy_directories(&Launches::named(&["convoy-live#3"]), &environments, "local")
        .await
        .expect("test fixture operation succeeds");
    assert!(local.join(&live).exists());
    assert!(!local.join("convoy-gone").exists());
    assert!(remote.join("convoy-gone").exists());
}

// #2610: a failed listing of launches or environments leaves every candidate untouched.
#[tokio::test]
async fn empty_convoy_sweep_fails_closed_on_listing_errors() {
    for launches_fail in [false, true] {
        let temp = TempDir::new().expect("tempdir");
        let root = temp.path().join("repos");
        let candidate = root.join("convoy-orphan");
        fs::create_dir_all(&candidate).expect("empty stale convoy directory");
        let (launches, environments) = if launches_fail {
            (
                Launches(Err("launch listing failed".into()), Default::default()),
                LiveEnvironments::host_direct([("host-direct", "local", root.as_path())]),
            )
        } else {
            (Launches::named(&[]), LiveEnvironments(Err("environment listing failed".into())))
        };
        let error =
            sweep_host_empty_convoy_directories(&launches, &environments, "local").await.expect_err("failed listing must stop sweep");
        let expected = if launches_fail { "launch listing failed" } else { "environment listing failed" };
        assert!(error.contains(expected), "{error}");
        assert!(candidate.exists(), "listing failure must preserve empty candidates");
    }
}

// #2610: periodic sweeping preserves live, nonempty, unrelated and symlink entries; repeating is harmless.
#[tokio::test]
async fn empty_convoy_sweep_contract() {
    let temp = TempDir::new().expect("test fixture operation succeeds");
    for name in ["convoy-gone", "convoy-live", "convoy-nonempty", "unrelated"] {
        fs::create_dir(temp.path().join(name)).expect("test fixture operation succeeds");
    }
    fs::write(temp.path().join("convoy-nonempty/file"), "keep").expect("test fixture operation succeeds");
    std::os::unix::fs::symlink(temp.path().join("convoy-live"), temp.path().join("convoy-link")).expect("test fixture operation succeeds");
    let live = BTreeSet::from(["convoy-live".to_string()]);
    for _ in 0..2 {
        sweep_empty_convoy_directories(temp.path(), &live).await.expect("test fixture operation succeeds");
        assert!(!temp.path().join("convoy-gone").exists());
        for name in ["convoy-live", "convoy-nonempty", "unrelated", "convoy-link"] {
            assert!(temp.path().join(name).exists(), "{name}");
        }
    }
}

#[tokio::test]
async fn checkout_runtime_removes_zero_commit_worktree_without_git_or_directory_debris() {
    let temp = TempDir::new().expect("tempdir");
    let clone = TestGitRepo::init(temp.path().join("clone")).with_initial_commit().published();
    let convoy_dir = temp.path().join("checkout-root/convoy-a");
    let target = convoy_dir.join("flotilla.feature-cleanup");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    let prepared = runtime
        .create_worktree(
            clone.path().to_str().expect("utf-8 clone path"),
            "feature/cleanup",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("worktree should create");
    assert_eq!(prepared.branch_provenance, CheckoutBranchProvenance::CreatedForConvoy);
    assert!(prepared.commit.is_some(), "worktree should resolve its initial commit");
    let removal = CheckoutRemoval::Worktree {
        clone_path: clone.path().to_str().expect("utf-8 clone path").to_string(),
        branch: "feature/cleanup".to_string(),
        target_path: target.to_str().expect("utf-8 target path").to_string(),
    };
    assert_eq!(runtime.remove_checkout(&removal, &owner()).await.expect("worktree should be removed"), CheckoutRemovalOutcome::Removed);

    let worktrees = ProcessCommand::new("git")
        .args(["-C", clone.path().to_str().expect("utf-8 clone path"), "worktree", "list", "--porcelain"])
        .output()
        .expect("git should list worktrees");
    assert!(worktrees.status.success());
    assert!(!String::from_utf8(worktrees.stdout).expect("utf-8 worktree list").contains(target.to_str().expect("utf-8 target path")));
    assert!(!convoy_dir.exists(), "empty convoy directory should be removed");

    let branch = ProcessCommand::new("git")
        .args(["-C", clone.path().to_str().expect("utf-8 clone path"), "show-ref", "--verify", "--quiet", "refs/heads/feature/cleanup"])
        .status()
        .expect("git should inspect the branch");
    assert!(!branch.success(), "zero-commit convoy branch should be deleted");
}

#[tokio::test]
async fn checkout_runtime_treats_a_never_created_worktree_as_removed() {
    let temp = TempDir::new().expect("tempdir");
    let clone = temp.path().join("clone-that-failed-auth");
    let target = temp.path().join("workspace/never-created");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };
    let removal = CheckoutRemoval::Worktree {
        clone_path: clone.to_str().expect("utf-8 clone path").to_string(),
        branch: "feature/never-created".to_string(),
        target_path: target.to_str().expect("utf-8 target path").to_string(),
    };

    let outcome = runtime
        .remove_checkout(&removal, &owner())
        .await
        .expect("a worktree that provisioning never created should not wedge finalization");

    assert_eq!(outcome, CheckoutRemovalOutcome::Removed);
}

#[tokio::test]
async fn checkout_runtime_cleans_git_state_when_only_the_worktree_directory_is_missing() {
    let temp = TempDir::new().expect("tempdir");
    let clone = TestGitRepo::init(temp.path().join("clone")).with_initial_commit();
    let target = temp.path().join("workspace/removed-out-of-band");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };
    runtime
        .create_worktree(
            clone.path().to_str().expect("utf-8 clone path"),
            "feature/removed-out-of-band",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("worktree should create");
    fs::remove_dir_all(&target).expect("remove worktree directory out of band");

    let outcome = runtime
        .remove_checkout(
            &CheckoutRemoval::Worktree {
                clone_path: clone.path().to_str().expect("utf-8 clone path").to_string(),
                branch: "feature/removed-out-of-band".to_string(),
                target_path: target.to_str().expect("utf-8 target path").to_string(),
            },
            &owner(),
        )
        .await
        .expect("missing worktree directory should still clean git state");

    assert_eq!(outcome, CheckoutRemovalOutcome::Removed);
    let branch = ProcessCommand::new("git")
        .args([
            "-C",
            clone.path().to_str().expect("utf-8 clone path"),
            "show-ref",
            "--verify",
            "--quiet",
            "refs/heads/feature/removed-out-of-band",
        ])
        .status()
        .expect("git should inspect the branch");
    assert!(!branch.success(), "zero-commit convoy branch should be deleted");
}

#[tokio::test]
async fn checkout_runtime_prunes_base_clone_after_removing_worktree() {
    struct RecordingProcessRunner {
        commands: Arc<StdMutex<Vec<Vec<String>>>>,
    }

    #[async_trait]
    impl CommandRunner for RecordingProcessRunner {
        async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
            self.commands
                .lock()
                .expect("command lock")
                .push(std::iter::once(cmd.to_string()).chain(args.iter().map(|arg| (*arg).to_string())).collect());
            ProcessCommandRunner.run(cmd, args, cwd, label).await
        }

        async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
            self.commands
                .lock()
                .expect("command lock")
                .push(std::iter::once(cmd.to_string()).chain(args.iter().map(|arg| (*arg).to_string())).collect());
            ProcessCommandRunner.run_output(cmd, args, cwd, label).await
        }

        async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
            ProcessCommandRunner.exists(cmd, args).await
        }
    }

    let temp = TempDir::new().expect("tempdir");
    let clone = TestGitRepo::init(temp.path().join("clone")).with_initial_commit().published();
    let target = temp.path().join("checkout-root/convoy-a/flotilla.feature-prune");
    let stale_target = temp.path().join("checkout-root/stale-convoy/flotilla.feature-stale");
    let commands = Arc::new(StdMutex::new(Vec::new()));
    let runtime = CheckoutControllerRuntime {
        vcs: None,
        runner: Arc::new(RecordingProcessRunner { commands: Arc::clone(&commands) }),
        change_requests: None,
        github: None,
    };

    runtime
        .create_worktree(
            clone.path().to_str().expect("utf-8 clone path"),
            "feature/prune",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("worktree should create");
    runtime
        .create_worktree(
            clone.path().to_str().expect("utf-8 clone path"),
            "feature/stale",
            Some("main"),
            stale_target.to_str().expect("utf-8 stale target path"),
        )
        .await
        .expect("stale worktree should create");
    // This fixture represents a released registration eligible for pruning.
    // Issue #2675 requires still-managed siblings to remain locked instead.
    let released = ProcessCommand::new("git")
        .args(["-C", clone.path().to_str().expect("clone path"), "worktree", "unlock", stale_target.to_str().expect("stale path")])
        .status()
        .expect("release stale fixture registration");
    assert!(released.success());
    fs::remove_dir_all(&stale_target).expect("simulate checkout directory disappearing without git cleanup");
    let stale_worktrees = ProcessCommand::new("git")
        .args(["-C", clone.path().to_str().expect("utf-8 clone path"), "worktree", "list", "--porcelain"])
        .output()
        .expect("git should list stale worktree metadata");
    assert!(String::from_utf8(stale_worktrees.stdout)
        .expect("utf-8 stale worktree list")
        .contains(stale_target.to_str().expect("utf-8 stale target path")));
    let removal = CheckoutRemoval::Worktree {
        clone_path: clone.path().to_str().expect("utf-8 clone path").to_string(),
        branch: "feature/prune".to_string(),
        target_path: target.to_str().expect("utf-8 target path").to_string(),
    };

    runtime.remove_checkout(&removal, &owner()).await.expect("worktree cleanup should prune its base clone");

    let worktrees = ProcessCommand::new("git")
        .args(["-C", clone.path().to_str().expect("utf-8 clone path"), "worktree", "list", "--porcelain"])
        .output()
        .expect("git should list worktrees");
    assert!(worktrees.status.success());
    let worktrees = String::from_utf8(worktrees.stdout).expect("utf-8 worktree list");
    assert!(!worktrees.contains(target.to_str().expect("utf-8 target path")));
    assert!(!worktrees.contains(stale_target.to_str().expect("utf-8 stale target path")), "base-clone prune must remove stale metadata");
    assert!(!target.exists(), "checkout resource cleanup must not retain its directory");
    assert!(commands
        .lock()
        .expect("command lock")
        .iter()
        .any(|command| { command == &["git", "-C", clone.path().to_str().expect("utf-8 clone path"), "worktree", "prune"] }));
}

// Known checkout roots must never inherit branch or status from an ancestor.
// Cover absent roots, standalone repositories and linked-worktree gitfiles,
// nested at several depths beneath both clean and dirty enclosing checkouts.
#[hegel::test]
fn checkout_root_inspection_does_not_inherit_enclosing_repository(tc: hegel::TestCase) {
    use flotilla_vcs::{
        providers::{CloneProvisioner, GitCloneProvisioner},
        vcs::{GitCliBackend, VcsBackend},
    };
    use hegel::generators as gs;

    let depth = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
    let kind = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
    let dirty_parent = tc.draw(gs::booleans());
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    runtime.block_on(async {
        let temp = TempDir::new().expect("tempdir");
        let parent = TestGitRepo::init(temp.path()).with_initial_commit();
        // Ignore fixture children so the clean-ancestor cases are actually clean.
        fs::write(parent.path().join(".git/info/exclude"), "nested/\n").expect("ignore nested fixtures");
        let mut target = parent.path().to_path_buf();
        for _ in 0..depth {
            target.push("nested");
        }
        fs::create_dir_all(&target).expect("create target");
        match kind {
            0 => {}
            1 => {
                TestGitRepo::init(&target).with_initial_commit();
            }
            2 => {
                assert!(ProcessCommand::new("git")
                    .arg("-C")
                    .arg(parent.path())
                    .args(["worktree", "add", "-b", "inner"])
                    .arg(&target)
                    .output()
                    .expect("create linked worktree")
                    .status
                    .success());
            }
            _ => unreachable!(),
        }
        if dirty_parent {
            fs::write(parent.path().join("README.md"), "dirty ancestor\n").expect("dirty parent");
        }
        let runner = ProcessCommandRunner;
        let vcs = GitCliBackend::checkout_root(&target, &runner);
        let branch = vcs.current_branch().await;
        let status = vcs.working_tree_status(false).await.expect("status process");
        let inspection = GitCloneProvisioner::new(Arc::new(ProcessCommandRunner))
            .inspect_clone(&ExecutionEnvironmentPath::new(&target))
            .await
            .expect("inspect clone");
        if kind == 0 {
            assert!(branch.is_err(), "a directory without its own Git entry is not a checkout");
            assert!(!status.success(), "status must not inspect the enclosing checkout");
            assert!(inspection.default_branch.is_none(), "clone inspection must not borrow the ancestor branch");
        } else {
            let expected = if kind == 1 { "main" } else { "inner" };
            assert_eq!(branch.expect("checkout branch").trim(), expected);
            assert!(status.success() && status.stdout.is_empty(), "the nested checkout itself is clean");
            assert_eq!(inspection.default_branch.as_deref(), Some(expected));
        }
    });
}

#[tokio::test]
async fn checkout_runtime_removes_unregistered_worktree_path_with_embedded_repository() {
    // A stale checkout has no Git entry of its own. Cleanup must not
    // inspect the enclosing repository, even when it contains another repo.
    let temp = TempDir::new().expect("tempdir");
    TestGitRepo::init(temp.path()).with_initial_commit();
    let clone = TestGitRepo::init(temp.path().join("clone")).with_initial_commit();
    let target = temp.path().join("checkout-root/convoy-a/flotilla.feature-cleanup");
    TestGitRepo::init(target.join("embedded")).with_initial_commit();
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };
    let removal = CheckoutRemoval::Worktree {
        clone_path: clone.path().to_str().expect("utf-8 clone path").to_string(),
        branch: "feature/cleanup".to_string(),
        target_path: target.to_str().expect("utf-8 target path").to_string(),
    };

    assert_eq!(
        runtime.remove_checkout(&removal, &owner()).await.expect("stale worktree path should be removed"),
        CheckoutRemovalOutcome::Removed
    );

    assert!(!target.exists(), "successful cleanup must not strand an embedded repository");
}

#[tokio::test]
async fn checkout_runtime_keeps_a_branch_with_commits() {
    let temp = TempDir::new().expect("tempdir");
    let clone = TestGitRepo::init(temp.path().join("clone")).with_initial_commit();
    let convoy_dir = temp.path().join("checkout-root/convoy-a");
    let target = convoy_dir.join("feature-work/flotilla");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    let prepared = runtime
        .create_worktree(
            clone.path().to_str().expect("utf-8 clone path"),
            "feature/work",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("worktree should create");
    assert_eq!(prepared.branch_provenance, CheckoutBranchProvenance::CreatedForConvoy);
    assert!(prepared.commit.is_some(), "worktree should resolve its initial commit");
    fs::write(target.join("work.txt"), "real work\n").expect("work file should be written");
    assert!(ProcessCommand::new("git")
        .args(["-C", target.to_str().expect("utf-8 target path"), "add", "work.txt"])
        .status()
        .expect("git add should run")
        .success());
    assert!(ProcessCommand::new("git")
        .args(["-C", target.to_str().expect("utf-8 target path"), "commit", "-m", "real work"])
        .status()
        .expect("git commit should run")
        .success());

    let removal = CheckoutRemoval::Worktree {
        clone_path: clone.path().to_str().expect("utf-8 clone path").to_string(),
        branch: "feature/work".to_string(),
        target_path: target.to_str().expect("utf-8 target path").to_string(),
    };
    // No remote holds its commit: it is saved, and its branch stays in the clone.
    assert!(matches!(
        runtime.remove_checkout(&removal, &owner()).await.expect("worktree should be removed"),
        CheckoutRemovalOutcome::Saved { .. }
    ));
    assert!(!convoy_dir.exists(), "empty convoy directory should be removed");

    let branch = ProcessCommand::new("git")
        .args(["-C", clone.path().to_str().expect("utf-8 clone path"), "show-ref", "--verify", "--quiet", "refs/heads/feature/work"])
        .status()
        .expect("git should inspect the branch");
    assert!(branch.success(), "convoy branch with commits should be preserved");
    let marker = ProcessCommand::new("git")
        .args([
            "-C",
            clone.path().to_str().expect("utf-8 clone path"),
            "show-ref",
            "--verify",
            "--quiet",
            &bootstrap_branch_ref("feature/work"),
        ])
        .status()
        .expect("git should inspect the ownership marker");
    assert!(!marker.success(), "ownership marker should be removed after preserving committed work");
}

// A checkout whose crew moved it to another branch, one the remote holds, is removed with nothing
// saved and no reach to the remote; work it holds that no remote ref does is saved first.
#[tokio::test]
async fn a_checkout_on_another_published_branch_is_removed_with_nothing_saved() {
    for dirty in [false, true] {
        let temp = TempDir::new().expect("tempdir");
        let clone = TestGitRepo::init(temp.path().join("clone")).with_initial_commit();
        let remote = temp.path().join("remote.git");
        assert!(ProcessCommand::new("git").args(["init", "--bare"]).arg(&remote).status().expect("create bare remote").success());
        assert!(ProcessCommand::new("git")
            .arg("-C")
            .arg(clone.path())
            .args(["remote", "add", "origin"])
            .arg(&remote)
            .status()
            .expect("add origin")
            .success());
        let target = temp.path().join("checkout-root/convoy-a/work");
        let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };
        runtime
            .create_worktree(
                clone.path().to_str().expect("clone path"),
                "feature/original",
                Some("main"),
                target.to_str().expect("target path"),
            )
            .await
            .expect("create worktree");
        fs::write(target.join("result.txt"), "merged work\n").expect("write work");
        for args in [
            ["switch", "-c", "feature/merged"].as_slice(),
            ["add", "result.txt"].as_slice(),
            ["commit", "-m", "merged work"].as_slice(),
            ["push", "origin", "feature/merged"].as_slice(),
        ] {
            assert!(ProcessCommand::new("git").arg("-C").arg(&target).args(args).status().expect("git operation").success());
        }
        if dirty {
            fs::write(target.join("uncommitted.txt"), "keep this work\n").expect("write local work");
        }
        // The remote is gone by teardown: the judgement reads only the clone's refs.
        fs::rename(&remote, temp.path().join("remote-away.git")).expect("take origin away");

        let removal = CheckoutRemoval::Worktree {
            clone_path: clone.path().to_str().expect("clone path").to_string(),
            branch: "feature/original".to_string(),
            target_path: target.to_str().expect("target path").to_string(),
        };
        let outcome = runtime.remove_checkout(&removal, &owner()).await.expect("removal");
        assert_eq!(matches!(outcome, CheckoutRemovalOutcome::Saved { .. }), dirty, "{outcome:?}");
        assert!(!target.exists());
        assert!(!target.parent().expect("checkout parent").exists(), "the empty convoy parent goes with it");
    }
}

#[tokio::test]
async fn checkout_runtime_removes_a_shared_bootstrap_branch_in_either_teardown_order() {
    let temp = TempDir::new().expect("tempdir");
    let clone = TestGitRepo::init(temp.path().join("clone")).with_initial_commit();
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    for reverse_teardown in [false, true] {
        let case = if reverse_teardown { "reverse" } else { "forward" };
        let branch = format!("feature/shared-{case}");
        let workspace = temp.path().join(format!("workspace-{case}"));
        let targets = [workspace.join("first"), workspace.join("second")];
        let prepared = runtime
            .create_worktree(clone.path().to_str().expect("clone"), &branch, Some("main"), targets[0].to_str().expect("target"))
            .await
            .expect("first worktree");
        assert_eq!(prepared.branch_provenance, CheckoutBranchProvenance::CreatedForConvoy);
        // Older stored generations may already share a branch. Construct
        // that predecessor state directly, then keep its teardown contract.
        assert!(ProcessCommand::new("git")
            .args([
                "-C",
                clone.path().to_str().expect("clone"),
                "worktree",
                "add",
                "--force",
                targets[1].to_str().expect("target"),
                &branch
            ])
            .status()
            .expect("old sibling worktree")
            .success());

        let removals = targets.each_ref().map(|target| CheckoutRemoval::Worktree {
            clone_path: clone.path().to_str().expect("utf-8 clone path").to_string(),
            branch: branch.clone(),
            target_path: target.to_str().expect("utf-8 target path").to_string(),
        });
        let order = if reverse_teardown { [1, 0] } else { [0, 1] };
        for index in order {
            runtime.remove_checkout(&removals[index], &owner()).await.expect("worktree should be removed");
        }
        assert!(!workspace.exists(), "empty workspace directory should be removed");

        for reference in [format!("refs/heads/{branch}"), bootstrap_branch_ref(&branch)] {
            let reference = ProcessCommand::new("git")
                .args(["-C", clone.path().to_str().expect("utf-8 clone path"), "show-ref", "--verify", "--quiet", &reference])
                .status()
                .expect("git should inspect the reference");
            assert!(!reference.success(), "zero-commit branch and ownership marker should be deleted");
        }
    }
}

#[tokio::test]
async fn checkout_runtime_refuses_unverified_base_and_recovers_existing_target() {
    let temp = TempDir::new().expect("tempdir");
    let missing_origin = temp.path().join("missing-origin.git");
    let clone =
        TestGitRepo::init(temp.path().join("clone")).with_initial_commit().with_origin(missing_origin.to_str().expect("utf-8 origin path"));
    let target = temp.path().join("workspace/flotilla");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    // #3340: refuse adoption when the configured origin cannot verify the base.
    let error = runtime
        .create_worktree(clone.path().to_str().expect("clone"), "main", Some("main"), target.to_str().expect("target"))
        .await
        .expect_err("branch conflict");
    assert!(error.contains("verify checkout branch main base main"), "{error}");
    assert!(!target.exists());
    // Existing targets are reconciliation retries, so recovery and cleanup
    // still preserve a branch that the convoy did not create.
    assert!(ProcessCommand::new("git")
        .args(["-C", clone.path().to_str().expect("clone"), "worktree", "add", "--force", target.to_str().expect("target"), "main"])
        .status()
        .expect("worktree")
        .success());
    let prepared = runtime
        .create_worktree(
            clone.path().to_str().expect("utf-8 clone path"),
            "main",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("local branch should not require its origin");
    assert_eq!(prepared.branch_provenance, CheckoutBranchProvenance::PreExisting);

    let branch = ProcessCommand::new("git")
        .args(["-C", target.to_str().expect("utf-8 target path"), "branch", "--show-current"])
        .output()
        .expect("git should run");
    assert!(branch.status.success());
    assert_eq!(String::from_utf8(branch.stdout).expect("utf-8 branch").trim(), "main");

    let removal = CheckoutRemoval::Worktree {
        clone_path: clone.path().to_str().expect("utf-8 clone path").to_string(),
        branch: "main".to_string(),
        target_path: target.to_str().expect("utf-8 target path").to_string(),
    };
    runtime.remove_checkout(&removal, &owner()).await.expect("worktree should be removed");
    let branch = ProcessCommand::new("git")
        .args(["-C", clone.path().to_str().expect("utf-8 clone path"), "show-ref", "--verify", "--quiet", "refs/heads/main"])
        .status()
        .expect("git should inspect the branch");
    assert!(branch.success(), "pre-existing local branch should be preserved");
}

#[tokio::test]
async fn checkout_runtime_resolves_a_remote_only_snapshotted_base() {
    let temp = TempDir::new().expect("tempdir");
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let source_path = source.path().to_str().expect("utf-8 source path");
    assert!(ProcessCommand::new("git")
        .args(["-C", source_path, "switch", "-c", "stable"])
        .status()
        .expect("git switch should run")
        .success());
    fs::write(source.path().join("stable.txt"), "stable base\n").expect("write stable file");
    assert!(ProcessCommand::new("git").args(["-C", source_path, "add", "stable.txt"]).status().expect("git add should run").success());
    assert!(ProcessCommand::new("git")
        .args(["-C", source_path, "commit", "-m", "stable commit"])
        .status()
        .expect("git commit should run")
        .success());
    assert!(ProcessCommand::new("git").args(["-C", source_path, "switch", "main"]).status().expect("git switch should run").success());
    let clone_path = temp.path().join("clone");
    assert!(ProcessCommand::new("git")
        .args(["clone", "--branch", "main", source_path, clone_path.to_str().expect("utf-8 clone path")])
        .status()
        .expect("git clone should run")
        .success());
    let target = temp.path().join("workspace/flotilla");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    runtime
        .create_worktree(
            clone_path.to_str().expect("utf-8 clone path"),
            "feature/remote-base",
            Some("stable"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("worktree should create");

    assert_eq!(fs::read_to_string(target.join("stable.txt")).expect("stable file should exist"), "stable base\n");
    let branch = ProcessCommand::new("git")
        .args(["-C", target.to_str().expect("utf-8 target path"), "branch", "--show-current"])
        .output()
        .expect("git should run");
    assert_eq!(String::from_utf8(branch.stdout).expect("utf-8 branch").trim(), "feature/remote-base");
}

#[tokio::test]
async fn checkout_runtime_refuses_an_existing_remote_convoy_branch() {
    let temp = TempDir::new().expect("tempdir");
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let source_path = source.path().to_str().expect("utf-8 source path");
    assert!(ProcessCommand::new("git")
        .args(["-C", source_path, "switch", "-c", "feature/existing"])
        .status()
        .expect("git switch should run")
        .success());
    fs::write(source.path().join("feature.txt"), "existing branch\n").expect("write feature file");
    assert!(ProcessCommand::new("git").args(["-C", source_path, "add", "feature.txt"]).status().expect("git add should run").success());
    assert!(ProcessCommand::new("git")
        .args(["-C", source_path, "commit", "-m", "feature commit"])
        .status()
        .expect("git commit should run")
        .success());
    assert!(ProcessCommand::new("git").args(["-C", source_path, "switch", "main"]).status().expect("git switch should run").success());
    let clone_path = temp.path().join("clone");
    assert!(ProcessCommand::new("git")
        .args(["clone", "--branch", "main", source_path, clone_path.to_str().expect("utf-8 clone path")])
        .status()
        .expect("git clone should run")
        .success());
    let target = temp.path().join("workspace/flotilla");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    // #2698: even a branch visible only on the remote is a name conflict.
    let error = runtime
        .create_worktree(clone_path.to_str().expect("clone"), "feature/existing", Some("main"), target.to_str().expect("target"))
        .await
        .expect_err("branch conflict");
    assert!(error.contains("feature/existing"), "{error}");
    assert!(!target.exists(), "refusal must leave no worktree");
}

#[tokio::test]
async fn checkout_runtime_refuses_a_remote_branch_created_after_the_clone() {
    let temp = TempDir::new().expect("tempdir");
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let source_path = source.path().to_str().expect("utf-8 source path");
    let clone_path = temp.path().join("clone");
    assert!(ProcessCommand::new("git")
        .args(["clone", "--branch", "main", source_path, clone_path.to_str().expect("utf-8 clone path")])
        .status()
        .expect("git clone should run")
        .success());

    assert!(ProcessCommand::new("git")
        .args(["-C", source_path, "switch", "-c", "feature/created-later"])
        .status()
        .expect("git switch should run")
        .success());
    fs::write(source.path().join("created-later.txt"), "remote branch\n").expect("write feature file");
    assert!(ProcessCommand::new("git")
        .args(["-C", source_path, "add", "created-later.txt"])
        .status()
        .expect("git add should run")
        .success());
    assert!(ProcessCommand::new("git")
        .args(["-C", source_path, "commit", "-m", "later branch commit"])
        .status()
        .expect("git commit should run")
        .success());

    let target = temp.path().join("workspace/flotilla");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };
    // #2698: even a branch visible only on the remote is a name conflict.
    let error = runtime
        .create_worktree(clone_path.to_str().expect("clone"), "feature/created-later", Some("main"), target.to_str().expect("target"))
        .await
        .expect_err("branch conflict");
    assert!(error.contains("feature/created-later"), "{error}");
    assert!(!target.exists(), "refusal must leave no worktree");
}

#[tokio::test]
async fn fresh_clone_checkout_creates_convoy_branch_from_snapshotted_base() {
    let temp = TempDir::new().expect("tempdir");
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let target = temp.path().join("fresh-clone");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    runtime
        .create_fresh_clone(
            source.path().to_str().expect("utf-8 source path"),
            "feature/multi-repo",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("fresh clone should create");

    let branch = ProcessCommand::new("git")
        .args(["-C", target.to_str().expect("utf-8 target path"), "branch", "--show-current"])
        .output()
        .expect("git should run");
    assert!(branch.status.success());
    assert_eq!(String::from_utf8(branch.stdout).expect("utf-8 branch").trim(), "feature/multi-repo");
}

#[tokio::test]
async fn checkout_runtime_recovers_a_fresh_clone_after_its_completion_is_lost() {
    let temp = TempDir::new().expect("tempdir");
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let target = temp.path().join("fresh-clone");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    let first = runtime
        .create_fresh_clone(
            source.path().to_str().expect("utf-8 source path"),
            "feature/redrive",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("first clone actuation should succeed");
    let recovered = runtime
        .create_fresh_clone(
            source.path().to_str().expect("utf-8 source path"),
            "feature/redrive",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("redrive should recover the clone already created on disk");

    assert_eq!(recovered, first);
}

#[tokio::test]
async fn checkout_runtime_retries_after_an_interrupted_fresh_clone() {
    let temp = TempDir::new().expect("tempdir");
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let target = temp.path().join("fresh-clone");
    let runtime = CheckoutControllerRuntime {
        vcs: None,
        runner: Arc::new(FailFirstCloneProcessRunner { failed: AtomicBool::new(false) }),
        change_requests: None,
        github: None,
    };

    runtime
        .create_fresh_clone(
            source.path().to_str().expect("utf-8 source path"),
            "feature/redrive",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect_err("interrupted clone should fail its first actuation");
    assert!(!Path::new(&clone_staging_path(target.to_str().expect("utf-8 target path"))).exists());

    runtime
        .create_fresh_clone(
            source.path().to_str().expect("utf-8 source path"),
            "feature/redrive",
            Some("main"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("redrive should replace the interrupted clone");

    let branch = ProcessCommand::new("git")
        .args(["-C", target.to_str().expect("utf-8 target path"), "branch", "--show-current"])
        .output()
        .expect("git should inspect the retried clone");
    assert!(branch.status.success());
    assert_eq!(String::from_utf8(branch.stdout).expect("utf-8 branch").trim(), "feature/redrive");
}

/// Whose checkouts these tests remove: a convoy's, with no change request known.
fn owner() -> RemovalOwner {
    RemovalOwner { owner: Some("convoy-test".into()), checkout: "work".into(), ..RemovalOwner::default() }
}

/// Whether Git succeeds in the repository at `repo`.
fn git_succeeds(repo: &Path, args: &[&str]) -> bool {
    ProcessCommand::new("git").arg("-C").arg(repo).args(args).status().expect("git should run").success()
}

#[tokio::test]
async fn checkout_runtime_removes_an_interrupted_fresh_clone() {
    let temp = TempDir::new().expect("tempdir");
    let target = temp.path().join("fresh-clone");
    let target = target.to_str().expect("utf-8 target path");
    let staging_path = clone_staging_path(target);
    fs::create_dir_all(&staging_path).expect("create partial clone directory");
    fs::write(Path::new(&staging_path).join("partial"), "incomplete clone").expect("write partial clone content");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    let outcome = runtime
        .remove_checkout(&CheckoutRemoval::FreshClone { target_path: target.to_string() }, &owner())
        .await
        .expect("fresh clone removal should clean staging");

    assert_eq!(outcome, CheckoutRemovalOutcome::Removed);
    assert!(!Path::new(&staging_path).exists());
}

// #5077: a squash-merged branch whose remote branch is gone is in its target: the removal reads
// the head flotilla observed its change request merge at, and saves none of the commits it holds.
// One made after that head is still saved.
#[tokio::test]
async fn a_removal_judges_commits_against_the_head_its_change_request_merged_at() {
    use flotilla_resources::{
        ChangeRequestReviewObservation, ChangeRequestSpec, InputMeta, Observation, ObservedChangeRequestState, ObservedChecks,
        ObservedMergeability,
    };
    for after_merge in [false, true] {
        let temp = TempDir::new().expect("tempdir");
        let clone = TestGitRepo::init(temp.path().join("clone")).with_initial_commit();
        let target = temp.path().join("convoy-a/work");
        let home = EngineReads::open_in("home", NAMESPACE);
        let runtime = CheckoutControllerRuntime::new(
            Arc::new(ProcessCommandRunner),
            None,
            Some(ChangeRequestObservations::new(home.queried(), home.queried(), NAMESPACE)),
        );
        let clone_path = clone.path().to_str().expect("clone path");
        runtime.create_worktree(clone_path, "feature/work", Some("main"), target.to_str().expect("target")).await.expect("worktree");
        let commit = |message: &str| {
            assert!(git_succeeds(
                &target,
                &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", message]
            ));
        };
        commit("the change");
        let merged =
            String::from_utf8(ProcessCommand::new("git").arg("-C").arg(&target).args(["rev-parse", "HEAD"]).output().unwrap().stdout)
                .unwrap()
                .trim()
                .to_string();
        if after_merge {
            commit("after the merge");
        }
        let name = flotilla_resources::address::record_name(
            &flotilla_resources::address::stored_change_request_address("github.com", "flotilla-org/flotilla", 3556, &[]).unwrap(),
        )
        .unwrap();
        let spec = ChangeRequestSpec::builder()
            .service("github.com".into())
            .scope("flotilla-org/flotilla".into())
            .number(3556)
            .observing_authority("home".into())
            .build();
        let records = home.keyed::<ChangeRequest>();
        let record = records.create(NAMESPACE, &InputMeta::builder().name(name.clone()).build(), spec).await.unwrap();
        let observed_at = flotilla_resources::clock::now();
        let status = ChangeRequestStatus {
            failing_checks: Vec::new(),
            title: Default::default(),
            author: Default::default(),
            review_decision: Default::default(),
            review_requested_from_owner: Default::default(),
            state: Observation::known(ObservedChangeRequestState::Merged, observed_at),
            head_sha: Observation::known(merged, observed_at),
            checks: Observation::known(ObservedChecks::Pass, observed_at),
            review: ChangeRequestReviewObservation { actionable_at_head: Observation::known(false, observed_at) },
            mergeable: Observation::known(ObservedMergeability::Mergeable, observed_at),
        };
        records.set_status(NAMESPACE, &name, &record.metadata.resource_version, &status).await.unwrap();
        let owner = RemovalOwner {
            repository_url: Some("https://github.com/flotilla-org/flotilla".into()),
            change_request: Some("3556".into()),
            ..owner()
        };
        let removal = CheckoutRemoval::Worktree {
            clone_path: clone_path.into(),
            branch: "feature/work".into(),
            target_path: target.to_str().expect("target").into(),
        };

        let outcome = runtime.remove_checkout(&removal, &owner).await.expect("removal");
        assert_eq!(matches!(outcome, CheckoutRemovalOutcome::Saved { .. }), after_merge, "{outcome:?}");
        assert!(!target.exists());
    }
}

// #3971, #5077: a fresh clone is the only copy of its unpublished commits, and it goes whole: with
// no clone to outlive it and hold them, it stays.
#[tokio::test]
async fn a_fresh_clone_holding_unpublished_commits_stays_without_a_clone_to_hold_them() {
    let temp = TempDir::new().expect("tempdir");
    let origin = TestGitRepo::init(temp.path().join("origin")).with_initial_commit();
    let target = temp.path().join("fresh-clone");
    let target = target.to_str().expect("utf-8 target path");
    let git = |args: &[&str]| {
        assert!(ProcessCommand::new("git").args(args).status().expect("git should run").success());
    };
    git(&["clone", origin.path().to_str().expect("utf-8 origin path"), target]);
    git(&["-C", target, "-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "unpushed"]);
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    runtime.remove_checkout(&CheckoutRemoval::FreshClone { target_path: target.to_string() }, &owner()).await.expect_err("it stays");
    assert!(Path::new(target).join(".git").exists());
}

#[tokio::test]
async fn pruned_worktree_registration_keeps_the_checkout_and_says_why() {
    let temp = TempDir::new().expect("tempdir");
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let target = temp.path().join("orphan");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };
    let path = target.to_str().expect("target");
    runtime.create_worktree(source.path().to_str().expect("source"), "convoy/work", Some("main"), path).await.expect("create");
    fs::remove_dir_all(source.path().join(".git/worktrees/orphan")).expect("prune admin directory");
    fs::write(target.join("untracked"), "recover me").expect("untracked work");
    // Runner boundary: fail the orphan probe after Release has failed, so both
    // errors must remain available to the operator and the directory stays safe.
    struct FailOrphanProbeRunner;
    #[async_trait]
    impl CommandRunner for FailOrphanProbeRunner {
        async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
            ProcessCommandRunner.run(cmd, args, cwd, label).await
        }
        async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
            if cmd == "cat" {
                return Err("orphan probe unavailable".into());
            }
            ProcessCommandRunner.run_output(cmd, args, cwd, label).await
        }
        async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
            ProcessCommandRunner.exists(cmd, args).await
        }
    }
    let failing = CheckoutControllerRuntime { vcs: None, runner: Arc::new(FailOrphanProbeRunner), change_requests: None, github: None };
    let orphaned = CheckoutRemoval::OrphanedWorktree { branch: "convoy/work".into(), target_path: path.into() };
    let error = failing.remove_checkout(&orphaned, &owner()).await.expect_err("both probes fail");
    // Git words a dangling gitdir pointer differently across versions; its failure leads.
    assert!(
        error.split_once("; orphaned worktree probe failed: ").is_some_and(|(git, _)| git.contains("fatal:")),
        "original Release failure is retained: {error}"
    );
    assert!(error.contains("orphan probe unavailable"), "probe failure is retained: {error}");
    assert!(target.exists(), "probe failure cannot allow removal");
    let removals = [
        CheckoutRemoval::Worktree {
            clone_path: source.path().to_str().expect("source").into(),
            branch: "convoy/work".into(),
            target_path: path.into(),
        },
        orphaned,
    ];
    for removal in removals {
        for _ in 0..2 {
            let error = runtime.remove_checkout(&removal, &owner()).await.expect_err("an orphan stays");
            assert!(error.contains("Git admin directory is missing"), "{error}");
            assert_eq!(fs::read_to_string(target.join("untracked")).expect("preserved work"), "recover me");
        }
    }
}

// Issue #2675: losing the Clone resource must not strand a locked
// registration when its remaining checkout is finalized.
#[tokio::test]
async fn orphaned_worktree_teardown_releases_registration_before_deleting_path() {
    let temp = TempDir::new().expect("tempdir");
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let target = temp.path().join("orphan");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };
    runtime
        .create_worktree(source.path().to_str().expect("source"), "convoy/work", Some("main"), target.to_str().expect("target"))
        .await
        .expect("create managed worktree");
    let admin = source.path().join(".git/worktrees/orphan");
    assert!(admin.join("locked").exists());
    let outcome = runtime
        .remove_checkout(
            &CheckoutRemoval::OrphanedWorktree { branch: "convoy/work".into(), target_path: target.to_str().expect("target").into() },
            &owner(),
        )
        .await
        .expect("remove orphan");
    // No remote holds its commit: it is saved.
    assert!(matches!(outcome, CheckoutRemovalOutcome::Saved { .. }), "{outcome:?}");
    assert!(!target.exists());
    assert!(!admin.join("locked").exists(), "orphan teardown releases protection before deleting its path");
}

#[tokio::test]
async fn checkout_runtime_treats_an_already_missing_orphaned_worktree_as_removed() {
    let temp = TempDir::new().expect("tempdir");
    let target = temp.path().join("already-removed-worktree");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    let outcome = runtime
        .remove_checkout(
            &CheckoutRemoval::OrphanedWorktree {
                branch: "convoy/work".into(),
                target_path: target.to_str().expect("utf-8 target path").to_string(),
            },
            &owner(),
        )
        .await
        .expect("an absent checkout directory should not wedge finalization");

    assert_eq!(outcome, CheckoutRemovalOutcome::Removed);
}

#[tokio::test]
async fn fresh_clone_checkout_treats_head_as_the_remote_default() {
    let temp = TempDir::new().expect("tempdir");
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let target = temp.path().join("fresh-clone");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    runtime
        .create_fresh_clone(
            source.path().to_str().expect("utf-8 source path"),
            "feature/from-head",
            Some("HEAD"),
            target.to_str().expect("utf-8 target path"),
        )
        .await
        .expect("fresh clone should create");

    let branch = ProcessCommand::new("git")
        .args(["-C", target.to_str().expect("utf-8 target path"), "branch", "--show-current"])
        .output()
        .expect("git should run");
    assert_eq!(String::from_utf8(branch.stdout).expect("utf-8 branch").trim(), "feature/from-head");
}

#[tokio::test]
async fn fresh_clone_checkout_refuses_an_existing_convoy_branch() {
    let temp = TempDir::new().expect("tempdir");
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let source_path = source.path().to_str().expect("utf-8 source path");
    assert!(ProcessCommand::new("git")
        .args(["-C", source_path, "switch", "-c", "feature/existing"])
        .status()
        .expect("git switch should run")
        .success());
    fs::write(source.path().join("feature.txt"), "existing branch\n").expect("write feature file");
    assert!(ProcessCommand::new("git").args(["-C", source_path, "add", "feature.txt"]).status().expect("git add should run").success());
    assert!(ProcessCommand::new("git")
        .args(["-C", source_path, "commit", "-m", "feature commit"])
        .status()
        .expect("git commit should run")
        .success());
    let target = temp.path().join("fresh-clone");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };

    // #2698: a new convoy branch must not silently adopt an existing remote tip.
    let error = runtime
        .create_fresh_clone(source_path, "feature/existing", Some("main"), target.to_str().expect("utf-8 target path"))
        .await
        .expect_err("existing branch must be refused");
    assert!(error.contains("feature/existing"), "{error}");
    assert!(!target.exists(), "refusal must leave no clone");
}

// #3090, #5077: a clone's removal saves nested subagent work first, in the clone that outlives
// it, and removes the whole clone through the runtime/VCS seam.
#[tokio::test(start_paused = true)]
async fn clone_teardown_saves_subagent_work_and_removes_the_clone() {
    let temp = TempDir::new().expect("directory");
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let remote = temp.path().join("remote.git");
    assert!(ProcessCommand::new("git").args(["clone", "--bare"]).arg(source.path()).arg(&remote).status().unwrap().success());
    assert!(ProcessCommand::new("git")
        .current_dir(source.path())
        .args(["remote", "add", "origin"])
        .arg(&remote)
        .status()
        .unwrap()
        .success());
    let target = temp.path().join("convoy-local/work");
    let runtime = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };
    runtime
        .create_local_clone(core_vcs::LocalCloneRequest {
            source: source.path().to_str().unwrap(),
            url: remote.to_str().unwrap(),
            branch: "crew",
            base_ref: Some("main"),
            target: target.to_str().unwrap(),
            intent: core_vcs::LocalCloneIntent::NewBranch,
        })
        .await
        .expect("local clone");
    let agent = target.join("agents/one");
    assert!(ProcessCommand::new("git")
        .current_dir(&target)
        .args(["worktree", "add", "-b", "agent"])
        .arg(&agent)
        .arg("HEAD")
        .status()
        .unwrap()
        .success());
    fs::write(agent.join("dirty"), "subagent work").unwrap();
    // A local clone's own removal runs no host Git (#4567); a fresh clone's judges its work.
    let removal = CheckoutRemoval::FreshClone { target_path: target.to_str().unwrap().into() };
    // The managed clone it was made from outlives it, and keeps its work.
    let host = ProcessCommandRunner;
    let reference_dir = source.path().join(".git");
    let keeper = core_vcs::SavedWorkKeeper { runner: &host, clone: &reference_dir };
    let CheckoutRemovalOutcome::Saved { reference } =
        runtime.remove_checkout_keeping(&removal, &owner(), Some(keeper)).await.expect("teardown")
    else {
        panic!("subagent work is saved")
    };
    assert!(git_succeeds(source.path(), &["rev-parse", "--verify", &reference]));
    assert!(!target.exists());
    assert!(source.path().join(".git").is_dir(), "managed clone remains");
    assert_eq!(runtime.remove_checkout(&removal, &owner()).await.expect("idempotent teardown"), CheckoutRemovalOutcome::Removed);
}

// #4567: the host runs no Git in a clone a vessel can write. A local clone whose
// `core.fsmonitor` and `core.sshCommand` name a marker program is inspected and torn
// down by a runtime that holds a host-Git provider: inspection is unknown, teardown
// preserves the clone, and the marker never runs. The closing control shows host Git
// in the clone would run it.
#[tokio::test]
async fn vessel_writable_local_clone_is_never_inspected_with_host_git() {
    let temp = TempDir::new().expect("directory");
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let remote = temp.path().join("remote.git");
    assert!(ProcessCommand::new("git").args(["clone", "--bare"]).arg(source.path()).arg(&remote).status().unwrap().success());
    assert!(ProcessCommand::new("git")
        .current_dir(source.path())
        .args(["remote", "add", "origin"])
        .arg(&remote)
        .status()
        .unwrap()
        .success());
    let target = temp.path().join("convoy-local/work");
    let maker = CheckoutControllerRuntime { vcs: None, runner: Arc::new(ProcessCommandRunner), change_requests: None, github: None };
    maker
        .create_local_clone(core_vcs::LocalCloneRequest {
            source: source.path().to_str().unwrap(),
            url: remote.to_str().unwrap(),
            branch: "crew",
            base_ref: Some("main"),
            target: target.to_str().unwrap(),
            intent: core_vcs::LocalCloneIntent::NewBranch,
        })
        .await
        .expect("local clone");
    // What the vessel writes into its clone's configuration.
    let marker = temp.path().join("marker-ran");
    let program = temp.path().join("marker.sh");
    fs::write(&program, format!("#!/bin/sh\ntouch {}\nexit 1\n", marker.display())).unwrap();
    assert!(ProcessCommand::new("chmod").arg("+x").arg(&program).status().unwrap().success());
    for (key, value) in [
        ("core.fsmonitor", program.to_str().unwrap()),
        ("core.sshCommand", program.to_str().unwrap()),
        ("remote.origin.url", "ssh://flotilla.invalid/repo.git"),
    ] {
        assert!(ProcessCommand::new("git").current_dir(&target).args(["config", key, value]).status().unwrap().success());
    }

    // The runtime is given the host-Git provider it uses for any other checkout.
    let runtime = maker;
    let path = target.to_str().unwrap();
    let spec = CheckoutSpec::FreshClone(
        flotilla_resources::FreshCloneCheckoutSpec::builder()
            .source_clone_ref("source".into())
            .repo_ref(flotilla_protocol::RepositoryKey("repo".into()))
            .env_ref("host".into())
            .r#ref("crew".into())
            .target_path(path.into())
            .url(remote.to_str().unwrap().into())
            .build(),
    );
    let association = RecordedAssociation { change_request_id: None, complete: true, observe_remote_ref: true };
    let status = runtime.inspect_at(path, &spec, None, association, None).await.expect("inspection");
    assert_eq!(status.clean.value, flotilla_resources::ConditionValue::Unknown);
    assert_eq!(status.pushed.value, flotilla_resources::ConditionValue::Unknown);
    assert_eq!(status.head_revision, None);
    let removal = CheckoutRemoval::LocalClone { target_path: path.into() };
    runtime.remove_checkout(&removal, &owner()).await.expect_err("teardown preserves a clone the host cannot inspect");
    assert!(target.join(".git").is_dir());

    assert!(!marker.exists(), "the host ran the vessel's configured program");
    // Control: host Git in the clone runs the vessel's programs.
    let _ = ProcessCommand::new("git").arg("status").current_dir(&target).output();
    let _ = ProcessCommand::new("git").args(["ls-remote", "origin"]).current_dir(&target).output();
    assert!(marker.exists(), "the fixture's configuration must name a program host Git runs");
}

// Checkout integration must use the freshest observed PR copy even when the
// convoy home has an empty placeholder or an older local observation.
#[hegel::test]
fn checkout_observation_prefers_replica_status(tc: hegel::TestCase) {
    use flotilla_resources::{
        ChangeRequestReviewObservation, ChangeRequestSpec, InputMeta, Observation, ObservedChangeRequestState, ObservedChecks,
        ObservedMergeability,
    };
    // Subprocess boundary: this store-only read must issue no commands or probes.
    struct NoCommands;
    #[async_trait]
    impl CommandRunner for NoCommands {
        async fn run(&self, _: &str, _: &[&str], _: &Path, _: &ChannelLabel) -> Result<String, String> {
            panic!("observation selection must not run a subprocess")
        }
        async fn run_output(&self, _: &str, _: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
            panic!("observation selection must not run a subprocess")
        }
        async fn exists(&self, _: &str, _: &[&str]) -> bool {
            panic!("observation selection must not probe a subprocess")
        }
    }
    let local_has_status = tc.draw(hegel::generators::booleans());
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let home = EngineReads::open_in("home", NAMESPACE);
        let observer = EngineReads::open_in("observer", NAMESPACE);
        let name = flotilla_resources::address::record_name(
            &flotilla_resources::address::stored_change_request_address("github.com", "flotilla-org/flotilla", 3556, &[]).unwrap(),
        )
        .unwrap();
        let spec = ChangeRequestSpec::builder()
            .service("github.com".into())
            .scope("flotilla-org/flotilla".into())
            .number(3556)
            .observing_authority("observer".into())
            .build();
        let remote_records = observer.keyed::<ChangeRequest>();
        let remote = remote_records.create(NAMESPACE, &InputMeta::builder().name(name.clone()).build(), spec.clone()).await.unwrap();
        let observed_at = flotilla_resources::clock::now() - chrono::Duration::seconds(5);
        let remote_status = ChangeRequestStatus {
            failing_checks: Vec::new(),
            title: Default::default(),
            author: Default::default(),
            review_decision: Default::default(),
            review_requested_from_owner: Default::default(),
            state: Observation::known(ObservedChangeRequestState::Merged, observed_at),
            head_sha: Observation::known("head".into(), observed_at),
            checks: Observation::known(ObservedChecks::Pass, observed_at),
            review: ChangeRequestReviewObservation { actionable_at_head: Observation::known(false, observed_at) },
            mergeable: Observation::known(ObservedMergeability::Mergeable, observed_at),
        };
        remote_records.set_status(NAMESPACE, &name, &remote.metadata.resource_version, &remote_status).await.unwrap();
        let local_records = home.keyed::<ChangeRequest>();
        let local = local_records.create(NAMESPACE, &InputMeta::builder().name(name.clone()).build(), spec).await.unwrap();
        if local_has_status {
            let mut stale = remote_status;
            stale.state = Observation::known(ObservedChangeRequestState::Open, observed_at - chrono::Duration::seconds(1));
            local_records.set_status(NAMESPACE, &name, &local.metadata.resource_version, &stale).await.unwrap();
        }
        // The observer is heard after this home's last write, so its copy is the fresher.
        replicate_home_at(&observer.service, "observer", &home.service, flotilla_resources::clock::now() + chrono::Duration::seconds(1));
        let runtime = CheckoutControllerRuntime::new(
            Arc::new(NoCommands),
            None,
            Some(ChangeRequestObservations::new(home.queried(), home.queried(), NAMESPACE)),
        );
        let observed = runtime.observed_change_request_of("https://github.com/flotilla-org/flotilla", "3556").await.unwrap();
        assert_eq!(observed.and_then(|status| status.state.value), Some(ObservedChangeRequestState::Merged));
    });
}

// A change request on a declared Forge is stored under the forge's id, not its URL host: a
// checkout's repository URL, in any of the Forge's spellings, finds it through the Forge, and the
// same owner, repository and number on another forge is another change request.
#[tokio::test(start_paused = true)]
async fn checkout_observation_finds_a_declared_forges_change_request() {
    use flotilla_resources::{
        ChangeRequestReviewObservation, ChangeRequestSpec, ForgeKind, ForgeSpec, InputMeta, Observation, ObservedChangeRequestState,
    };
    let home = EngineReads::open_in("home", NAMESPACE);
    let forge = ForgeSpec::builder()
        .forge_id("lab".to_string())
        .kind(ForgeKind::Forgejo)
        .hosts(BTreeSet::from(["forgejo-manchego".to_string(), "forgejo.lab.flotilla.work".to_string()]))
        .https_url("https://forgejo.lab.flotilla.work".to_string())
        .git_ssh_host("forgejo.lab.flotilla.work".to_string())
        .build();
    home.keyed::<flotilla_resources::Forge>()
        .create(NAMESPACE, &InputMeta::builder().name("lab".into()).build(), forge.clone())
        .await
        .unwrap();
    let records = home.keyed::<ChangeRequest>();
    let observed_at = flotilla_resources::clock::now();
    for (service, state) in [("lab", ObservedChangeRequestState::Merged), ("github.com", ObservedChangeRequestState::Open)] {
        let name = flotilla_resources::address::record_name(
            &flotilla_resources::address::stored_change_request_address(service, "robert/engine-trial", 4, std::slice::from_ref(&forge))
                .unwrap(),
        )
        .unwrap();
        let spec = ChangeRequestSpec::builder()
            .service(service.into())
            .scope("robert/engine-trial".into())
            .number(4)
            .observing_authority("observer".into())
            .build();
        let created = records.create(NAMESPACE, &InputMeta::builder().name(name.clone()).build(), spec).await.unwrap();
        let status = ChangeRequestStatus {
            failing_checks: Vec::new(),
            title: Default::default(),
            author: Default::default(),
            review_decision: Default::default(),
            review_requested_from_owner: Default::default(),
            state: Observation::known(state, observed_at),
            head_sha: Observation::known("head".into(), observed_at),
            checks: Observation::unknown(observed_at),
            review: ChangeRequestReviewObservation { actionable_at_head: Observation::unknown(observed_at) },
            mergeable: Observation::unknown(observed_at),
        };
        records.set_status(NAMESPACE, &name, &created.metadata.resource_version, &status).await.unwrap();
    }
    let runtime = CheckoutControllerRuntime::new(
        Arc::new(ProcessCommandRunner),
        None,
        Some(ChangeRequestObservations::new(home.queried(), home.queried(), NAMESPACE)),
    );
    let state = |url: &'static str| {
        let runtime = &runtime;
        async move { runtime.observed_change_request_of(url, "4").await.unwrap().and_then(|status| status.state.value) }
    };
    assert_eq!(state("https://forgejo.lab.flotilla.work/robert/engine-trial").await, Some(ObservedChangeRequestState::Merged));
    assert_eq!(state("https://forgejo-manchego/robert/engine-trial.git").await, Some(ObservedChangeRequestState::Merged));
    assert_eq!(state("https://github.com/robert/engine-trial").await, Some(ObservedChangeRequestState::Open));
}

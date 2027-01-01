//! Checkouts inside a dummy environment, and a host's clones and worktrees of
//! repositories on the dummy forge. Materialising a clone or worktree
//! succeeds at once with a revision derived from the target path; the work is
//! clean and pushed but for the configured shares, whose work removal saves first as
//! Git does, and its head is in the history of any merged request. A checkout holds no commits beyond its base: a crew's work lives
//! in the change request it opens on the dummy forge. Nothing is read from or
//! written to disk beyond the empty directory each clone or checkout is.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crate::{fleet::Counter, state::Event, DummyFleet};
use async_trait::async_trait;
use flotilla_discovery_api::{
    provider_config::ProviderConfigView, EnvironmentBag, Factory, ProviderCategory, ProviderDescriptor, UnmetRequirement,
};
use flotilla_environment::environment::dummy::{dummy_draw, DUMMY_FLEET_ENV};
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::{Checkout, CheckoutIntent};
use flotilla_provider_runtime::{ChannelLabel, CommandRunner};
use flotilla_resources::CheckoutBranchProvenance;
use flotilla_vcs::vcs::{
    CheckoutMaterialisation, CheckoutMaterialisationError, CheckoutRemoval, EnumeratedCheckout, RemovalContext, RepositoryRead, Vcs,
    VcsCheck, WorktreeMetadata,
};

pub struct DummyVcs {
    fleet: Arc<DummyFleet>,
    environment: String,
    root: PathBuf,
    runner: Arc<dyn CommandRunner>,
    /// The dummy-forge repository a host checkout is of; none inside a dummy environment.
    origin: Option<String>,
}

/// The environment a host's dummy-forge checkouts are recorded under.
const HOST_CHECKOUTS: &str = "host";

/// The branch each dummy checkout was materialised on, by environment and path, and how many of
/// each one's removals failed.
#[derive(Default)]
pub(crate) struct DummyCheckouts(Mutex<HashMap<(String, PathBuf), String>>, Mutex<HashMap<(String, PathBuf), u32>>);

impl DummyCheckouts {
    pub(crate) fn destroy_environment(&self, fleet: &DummyFleet, environment: &str) {
        fleet.record(&Event::CheckoutsDestroyed { environment: environment.into() });
        self.lock().retain(|(owner, _), _| owner != environment);
    }

    pub(crate) fn remaining_for(&self, convoy: &str, environments: &HashSet<String>) -> Vec<String> {
        let prefix = format!("dummy/{convoy}/");
        self.lock()
            .iter()
            .filter(|((environment, _), branch)| environments.contains(environment) || branch.starts_with(&prefix))
            .map(|((environment, path), _)| format!("live checkout {environment}:{}", path.display()))
            .collect()
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(String, PathBuf), String>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl DummyVcs {
    /// A checkout is an empty directory at its target: its host or environment sees it there.
    async fn record(&self, branch: &str, target: &str) -> Result<(), String> {
        self.run(&["mkdir", "-p", target]).await?;
        let off_branch = dummy_draw(self.fleet.config.seed, "checkout-off-branch", target) < self.fleet.config.vcs.off_branch_rate;
        let branch = &if off_branch { format!("{branch}-merged") } else { branch.to_owned() };
        let (environment, path) = (self.environment.clone(), PathBuf::from(target));
        self.fleet.record(&Event::Checkout { environment: environment.clone(), path: path.clone(), branch: branch.into() });
        self.fleet.checkouts.lock().insert((environment, path), branch.to_string());
        Ok(())
    }

    /// Refuses a worktree of a host repository's branch another of its worktrees has, as git
    /// does, until that one is removed (#4851 O6).
    fn refuse_branch_in_use(&self, branch: &str, target: &str) -> Result<(), CheckoutMaterialisationError> {
        if self.origin.is_none() {
            return Ok(());
        }
        let drawn = format!("{branch}-merged");
        let recorded = self.fleet.checkouts.lock();
        let used = recorded.iter().find(|((environment, path), recorded)| {
            *environment == self.environment && path != Path::new(target) && (*recorded == branch || **recorded == drawn)
        });
        match used {
            Some(((_, path), _)) => Err(CheckoutMaterialisationError::Creation(format!(
                "fatal: '{branch}' is already used by worktree at '{}'",
                path.display()
            ))),
            None => Ok(()),
        }
    }

    /// Whether a checkout is recorded at `path` here.
    fn recorded(&self, path: &Path) -> bool {
        self.fleet.checkouts.lock().contains_key(&(self.environment.clone(), path.to_path_buf()))
    }

    /// Deletes the tree at `aside`, which was the checkout at `target`.
    async fn remove(&self, aside: &str, target: &str) -> Result<(), String> {
        self.run(&["rm", "-rf", "--", aside]).await?;
        self.fleet.record(&Event::CheckoutRemoved { environment: self.environment.clone(), path: target.into() });
        self.fleet.checkouts.lock().remove(&(self.environment.clone(), PathBuf::from(target)));
        Ok(())
    }

    async fn run(&self, command: &[&str]) -> Result<(), String> {
        self.runner.run(command[0], &command[1..], Path::new("/"), &ChannelLabel::Default).await.map(|_| ())
    }

    fn branch(&self, path: &Path) -> String {
        self.fleet.checkouts.lock().get(&(self.environment.clone(), path.to_path_buf())).cloned().unwrap_or_else(|| "main".into())
    }

    fn revision(path: &str) -> String {
        format!("{:040x}", (dummy_draw(0, "revision", path) * 1e15) as u64)
    }

    fn materialised(target: &str, provenance: CheckoutBranchProvenance) -> CheckoutMaterialisation {
        CheckoutMaterialisation { commit: Some(Self::revision(target)), provenance }
    }

    /// This VCS's checkouts, as `git worktree list` gives a repository's: the root, then those
    /// it made, by path.
    fn checkouts(&self) -> Vec<EnumeratedCheckout> {
        let recorded = self.fleet.checkouts.lock();
        let mut paths = recorded
            .iter()
            .filter(|((environment, _), _)| *environment == self.environment)
            .map(|((_, path), branch)| (path.clone(), branch.clone()))
            .collect::<Vec<_>>();
        if !paths.iter().any(|(path, _)| *path == self.root) {
            paths.push((
                self.root.clone(),
                recorded.get(&(self.environment.clone(), self.root.clone())).cloned().unwrap_or_else(|| "main".into()),
            ));
        }
        drop(recorded);
        paths.sort();
        paths
            .into_iter()
            .map(|(path, branch)| EnumeratedCheckout {
                is_main: path == self.root,
                path: ExecutionEnvironmentPath::new(path),
                git_ref: branch,
            })
            .collect()
    }

    /// Whether the checkout at `path` is one the configured share left with uncommitted changes.
    fn dirty(&self, path: &Path) -> bool {
        dummy_draw(self.fleet.config.seed, "checkout-dirty", &path.to_string_lossy()) < self.fleet.config.vcs.dirty_rate
    }

    /// Whether the checkout at `path` is one the configured share left with unpushed commits.
    fn unpushed(&self, path: &Path) -> bool {
        dummy_draw(self.fleet.config.seed, "checkout-unpushed", &path.to_string_lossy()) < self.fleet.config.vcs.unpushed_rate
    }

    /// The working tree at `path`, as `git status --porcelain` reads it.
    fn status(&self, path: &Path) -> VcsCheck {
        if self.dirty(path) {
            VcsCheck::False(vec![" M src/dummy_change.rs".into()])
        } else {
            VcsCheck::True(Vec::new())
        }
    }
}

#[async_trait]
impl Vcs for DummyVcs {
    async fn read_repository(&self, path: &Path, read: RepositoryRead<'_>) -> Result<String, String> {
        match read {
            RepositoryRead::HeadRevision => Ok(Self::revision(&path.to_string_lossy())),
            RepositoryRead::CheckoutRoot => Ok(self.root.to_string_lossy().into_owned()),
            RepositoryRead::CurrentBranch | RepositoryRead::SymbolicBranch => Ok(self.branch(path)),
            _ => Err("the dummy VCS records only checkout roots, branches and revisions".into()),
        }
    }

    async fn validate_target(&self, _branch: &str, _intent: CheckoutIntent) -> Result<(), String> {
        Ok(())
    }

    async fn enumerate_checkouts(&self) -> Result<Vec<EnumeratedCheckout>, String> {
        Ok(self.checkouts())
    }

    async fn list_checkouts(&self) -> Result<Vec<(ExecutionEnvironmentPath, Checkout)>, String> {
        Ok(self.checkouts().into_iter().map(EnumeratedCheckout::into_provider_checkout).collect())
    }

    async fn create_checkout(&self, _branch: &str, _create_branch: bool) -> Result<(ExecutionEnvironmentPath, Checkout), String> {
        Err("dummy checkouts are materialised by the checkout controller".into())
    }

    async fn remove_checkout(&self, _branch: &str) -> Result<(), String> {
        Ok(())
    }

    async fn materialise_checkout(
        &self,
        branch: &str,
        _base_ref: Option<&str>,
        target: &str,
        _registration_reason: &str,
    ) -> Result<CheckoutMaterialisation, CheckoutMaterialisationError> {
        self.refuse_branch_in_use(branch, target)?;
        self.record(branch, target).await?;
        Ok(Self::materialised(target, CheckoutBranchProvenance::CreatedForConvoy))
    }

    async fn continue_checkout(
        &self,
        branch: &str,
        target: &str,
        _reason: &str,
    ) -> Result<CheckoutMaterialisation, CheckoutMaterialisationError> {
        self.refuse_branch_in_use(branch, target)?;
        self.record(branch, target).await?;
        Ok(Self::materialised(target, CheckoutBranchProvenance::PreExisting))
    }

    async fn continue_fresh_clone(&self, _url: &str, branch: &str, target: &str) -> Result<CheckoutMaterialisation, String> {
        self.record(branch, target).await?;
        Ok(Self::materialised(target, CheckoutBranchProvenance::PreExisting))
    }

    async fn materialise_fresh_clone(
        &self,
        _url: &str,
        branch: &str,
        _base_ref: Option<&str>,
        target: &str,
    ) -> Result<CheckoutMaterialisation, String> {
        if let Some(error) = &self.fleet.config.vcs.clone_error {
            return Err(error.clone());
        }
        self.record(branch, target).await?;
        Ok(Self::materialised(target, CheckoutBranchProvenance::CreatedForConvoy))
    }

    /// As the Git worktree provider removes one: a checkout with uncommitted changes or commits
    /// not on the forge has its work saved first, under the ref `context` names, then its tree is
    /// moved aside whole and deleted there.
    /// Which branch it is on does not matter. The configured deletions fail after the move, as
    /// one that meets a file another user owns does, so the next try finds only the tree aside.
    async fn remove_materialised_checkout(
        &self,
        _branch: &str,
        target: &str,
        context: &RemovalContext<'_>,
    ) -> Result<CheckoutRemoval, String> {
        let path = Path::new(target);
        let aside = format!("{target}.flotilla-removing");
        let mut saved = None;
        if self.runner.path_exists(path).await? {
            if self.recorded(path) && (self.dirty(path) || self.unpushed(path)) {
                saved = Some(format!("refs/flotilla/abandoned/{}/{}", context.owner, context.checkout));
            }
            self.run(&["mv", "--", target, &aside]).await?;
            // Nothing is saved from a vessel that refuses the move, as one whose link is down does.
            if saved.is_some() {
                self.fleet.count(Counter::CheckoutsSaved);
            }
        }
        if self.runner.path_exists(Path::new(&aside)).await? {
            let mut failed = self.fleet.checkouts.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let failed = failed.entry((self.environment.clone(), path.to_path_buf())).or_default();
            if *failed < self.fleet.config.vcs.failed_removals {
                *failed += 1;
                return Err(format!("rm: cannot remove '{aside}/target': Permission denied"));
            }
        }
        self.remove(&aside, target).await?;
        Ok(match saved {
            Some(reference) => CheckoutRemoval::SavedAndRemoved { reference },
            None => CheckoutRemoval::Removed,
        })
    }

    /// As Git removes one: its unsaved work goes with it unless a clone that outlives it keeps
    /// that work, so without a keeper it stays.
    async fn remove_clone(&self, target: &str, context: &RemovalContext<'_>) -> Result<CheckoutRemoval, String> {
        let path = Path::new(target);
        let unsaved = self.recorded(path) && (self.dirty(path) || self.unpushed(path));
        if unsaved && context.keeper.is_none() && self.runner.path_exists(path).await? {
            return Err(format!(
                "clone {target} holds work that exists nowhere else, and no clone outlives it to hold that work; it stays"
            ));
        }
        self.remove_materialised_checkout("", target, context).await
    }

    async fn clone_holds_unsaved(&self, target: &str, _merged_head: Option<&str>) -> Result<bool, String> {
        let path = Path::new(target);
        // Asked of the vessel, as Git is: one that is stopped refuses it.
        self.run(&["test", "-d", target]).await?;
        Ok(self.dirty(path) || self.unpushed(path))
    }

    async fn is_clean(&self) -> VcsCheck {
        self.status(&self.root)
    }

    async fn unpushed_commits(&self, merged_head: Option<&str>) -> VcsCheck {
        // Every dummy head is in the history of a merged request, as `head_in_history_of` says.
        if let Some(head_sha) = merged_head {
            return VcsCheck::True(vec![format!("HEAD is preserved by merged change request head {head_sha}")]);
        }
        if self.unpushed(&self.root) {
            let branch = self.branch(&self.root);
            return VcsCheck::False(vec![format!("1 commit on {branch} is not pushed to origin/{branch}")]);
        }
        VcsCheck::True(Vec::new())
    }

    /// A dummy checkout is a plain directory: it commits nothing a harness's runtime files must be
    /// excluded from.
    async fn inside_work_tree(&self) -> Result<bool, String> {
        Ok(false)
    }

    async fn head_in_history_of(&self, _revision: &str) -> Result<bool, String> {
        Ok(true)
    }

    async fn clone_repository(&self, _url: &str, target: &Path) -> Result<(), String> {
        if let Some(error) = &self.fleet.config.vcs.clone_error {
            return Err(error.clone());
        }
        self.run(&["mkdir", "-p", &target.to_string_lossy()]).await
    }

    /// A dummy checkout's administration lives beside it; nothing reads it but the mounts
    /// a dummy environment ignores.
    async fn worktree_metadata(&self, target: &Path) -> Result<WorktreeMetadata, String> {
        let common_dir = target.join(".dummy-vcs");
        let admin_dir = common_dir.join("worktrees").join(target.file_name().unwrap_or_default());
        Ok(WorktreeMetadata { common_dir, admin_dir })
    }

    async fn clone_origin(&self, _target: &Path) -> Result<String, String> {
        self.origin.clone().ok_or_else(|| "a dummy environment's checkouts have no origin".into())
    }

    async fn inspect_clone(&self, _target: &Path) -> Result<Option<String>, String> {
        Ok(Some("main".into()))
    }

    async fn local_clone_is_clean(&self, target: &str) -> VcsCheck {
        self.status(Path::new(target))
    }

    async fn remote_ref_digest(&self, _remote: &str, reference: &str) -> Result<Option<String>, String> {
        Ok(Some(Self::revision(reference)))
    }

    async fn commits_beyond_base(&self, base_ref: Option<&str>) -> Result<(String, usize), String> {
        let base_ref = base_ref.unwrap_or("origin/main");
        if dummy_draw(self.fleet.config.seed, "checkout-unjudged", &self.root.to_string_lossy()) < self.fleet.config.vcs.unjudged_rate {
            return Err(format!("the dummy VCS could not compare the branch with {base_ref}"));
        }
        Ok((base_ref.to_string(), 0))
    }
}

/// Claims every checkout inside a dummy environment and, elsewhere, those of
/// repositories on the dummy forge. Install it ahead of the Git factory.
pub struct DummyVcsFactory {
    pub(crate) fleet: Arc<DummyFleet>,
}

#[async_trait]
impl Factory for DummyVcsFactory {
    type Descriptor = ProviderDescriptor;
    type Output = dyn Vcs;

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::labeled(ProviderCategory::Vcs, "dummy", "dummy", "Dummy VCS", "DV", "Checkouts", "checkout")
    }

    async fn probe(
        &self,
        env: &EnvironmentBag,
        _config: &dyn ProviderConfigView,
        repo_root: &ExecutionEnvironmentPath,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<dyn Vcs>, Vec<UnmetRequirement>> {
        let root = repo_root.as_path().to_path_buf();
        if env.find_env_var(DUMMY_FLEET_ENV).is_none() {
            let forge = self.fleet.forge.host();
            let (owner, name, _) = env.find_remote_host(forge).ok_or_else(|| {
                vec![UnmetRequirement::MissingEnvVar(DUMMY_FLEET_ENV.into()), UnmetRequirement::MissingRemoteHost(forge.into())]
            })?;
            let origin = format!("{}/{owner}/{name}", self.fleet.config.forge_service_url.trim_end_matches('/'));
            return Ok(Arc::new(DummyVcs {
                fleet: Arc::clone(&self.fleet),
                // A host's checkouts are recorded by repository, so each lists only its own.
                environment: format!("{HOST_CHECKOUTS}:{owner}/{name}"),
                root,
                runner,
                origin: Some(origin),
            }));
        }
        let environment = env
            .find_env_var("FLOTILLA_ENVIRONMENT_ID")
            .filter(|id| !id.is_empty())
            .ok_or_else(|| vec![UnmetRequirement::MissingEnvVar("FLOTILLA_ENVIRONMENT_ID".into())])?
            .to_string();
        Ok(Arc::new(DummyVcs { fleet: Arc::clone(&self.fleet), environment, root, runner, origin: None }))
    }
}
#[cfg(test)]
mod cleanup_tests {
    use super::*;

    // Destroying one container removes all its checkouts while preserving others.
    #[test]
    fn environment_destruction_removes_only_its_checkouts() {
        let fleet = DummyFleet::new(flotilla_config::dummy_fleet::DummyFleetConfig::default());
        let checkouts = &fleet.checkouts;
        checkouts.lock().insert(("one".into(), "/workspace/one".into()), "dummy/convoy-a/main".into());
        checkouts.lock().insert(("two".into(), "/workspace/two".into()), "dummy/convoy-b/main".into());
        assert_eq!(checkouts.remaining_for("convoy-a", &HashSet::new()).len(), 1);
        checkouts.destroy_environment(&fleet, "one");
        checkouts.destroy_environment(&fleet, "one");
        assert!(checkouts.remaining_for("convoy-a", &HashSet::new()).is_empty());
        assert_eq!(checkouts.remaining_for("convoy-b", &HashSet::new()).len(), 1);
    }
}

#[cfg(test)]
mod ownership_tests {
    use flotilla_config::dummy_fleet::DummyFleetConfig;
    use hegel::generators as gs;

    use super::*;

    // Hyphenated convoy names can be prefixes of other names. Cleanup must
    // identify their exact catalogue environments, even on non-dummy branches.
    #[hegel::test]
    fn cleanup_distinguishes_convoys_whose_names_extend_each_other(tc: hegel::TestCase) {
        let number = tc.draw(gs::integers::<u32>().min_value(0).max_value(100_000));
        let convoy = format!("load-{number}");
        let other = format!("{convoy}-2");
        let fleet = DummyFleet::new(DummyFleetConfig::default());
        fleet.checkouts.lock().insert((format!("env-{convoy}-coder"), "/own".into()), "main".into());
        fleet.checkouts.lock().insert((format!("env-{other}-coder"), "/other".into()), "main".into());
        let remaining = fleet.remaining_for(&convoy);
        assert_eq!(remaining.len(), 1, "{remaining:?}");
        assert!(remaining[0].ends_with(":/own"));
        assert_eq!(fleet.remaining_for(&other).len(), 1);
    }
}

#[cfg(test)]
mod host_tests {
    use flotilla_config::{dummy_fleet::DummyFleetConfig, ConfigStore};
    use flotilla_discovery_api::EnvironmentAssertion;
    use flotilla_environment::environment::dummy::DummyCommandRunner;
    use flotilla_provider_runtime::{CommandRewrite, RefusableCall};

    use super::*;

    /// A vessel's runner whose link is down for its first `refused` moves.
    struct Silent {
        vessel: DummyCommandRunner,
        refused: std::sync::atomic::AtomicU64,
    }

    #[async_trait]
    impl CommandRewrite for Silent {
        const REFUSED: &'static [RefusableCall] = &[];

        fn inner(&self) -> &dyn CommandRunner {
            &self.vessel
        }

        async fn rewrite(&self, cmd: &str, args: &[&str]) -> Result<(String, Vec<String>), String> {
            use std::sync::atomic::Ordering::SeqCst;
            if cmd == "mv" && self.refused.try_update(SeqCst, SeqCst, |left| left.checked_sub(1)).is_ok() {
                return Err("operation was canceled".into());
            }
            Ok((cmd.to_owned(), args.iter().map(|arg| (*arg).to_owned()).collect()))
        }
    }

    // A removal tried again and again in a vessel that does not answer saves its work once, when it does.
    #[tokio::test]
    async fn work_is_saved_once_however_often_its_vessel_did_not_answer() {
        let directory = tempfile::tempdir().expect("configuration");
        let config = ConfigStore::with_base(directory.path().to_path_buf());
        let fleet = DummyFleet::new(DummyFleetConfig {
            vcs: flotilla_config::dummy_fleet::DummyVcsConfig { unpushed_rate: 1.0, ..Default::default() },
            ..DummyFleetConfig::default()
        });
        let factory = DummyVcsFactory { fleet: Arc::clone(&fleet) };
        let runner = Arc::new(Silent { vessel: DummyCommandRunner::default(), refused: 3.into() });
        let root = ExecutionEnvironmentPath::new("/workspace/fleet");
        let vcs = factory.probe(&vessel_bag("one"), &config, &root, runner).await.unwrap_or_else(|_| panic!("claimed"));
        let (branch, target) = ("dummy/convoy/aide", "/workspace/aide");
        vcs.materialise_checkout(branch, Some("main"), target, "test").await.expect("worktree");
        let context = RemovalContext { owner: "convoy-aide", checkout: "aide", merged_head: None, keeper: None };
        for _ in 0..3 {
            vcs.remove_materialised_checkout(branch, target, &context).await.expect_err("it does not answer");
            assert_eq!(fleet.snapshot().checkouts_saved, 0);
        }
        vcs.remove_materialised_checkout(branch, target, &context).await.expect("removal");
        assert_eq!(fleet.snapshot().checkouts_saved, 1);
    }

    // On a host, the dummy VCS claims a repository on the dummy forge, named by the
    // remote its record gives, and nothing else; its checkouts are directories there.
    #[tokio::test]
    async fn on_a_host_the_dummy_vcs_claims_only_dummy_forge_repositories() {
        let factory = DummyVcsFactory { fleet: DummyFleet::new(DummyFleetConfig::default()) };
        let directory = tempfile::tempdir().expect("configuration");
        let config = ConfigStore::with_base(directory.path().to_path_buf());
        let root = ExecutionEnvironmentPath::new("/repos/fleet");
        let runner = Arc::new(DummyCommandRunner::default());
        let other = EnvironmentBag::new().with(EnvironmentAssertion::remote_host("github.com", "dummy", "fleet", "origin"));
        assert!(factory.probe(&EnvironmentBag::new(), &config, &root, runner.clone()).await.is_err());
        assert!(factory.probe(&other, &config, &root, runner.clone()).await.is_err());
        let dummy = EnvironmentBag::new().with(EnvironmentAssertion::remote_host("forge.dummy.invalid", "dummy", "fleet", "origin"));
        let Ok(vcs) = factory.probe(&dummy, &config, &root, runner.clone()).await else { panic!("claimed") };
        assert_eq!(vcs.clone_origin(Path::new("/repos/fleet")).await, Ok("https://forge.dummy.invalid/dummy/fleet".into()));
        vcs.materialise_checkout("dummy/convoy/work", Some("main"), "/repos/convoy/work", "test").await.expect("materialised");
        assert!(runner.path_exists(Path::new("/repos/convoy/work")).await.expect("exists"));
        let context = RemovalContext { owner: "convoy", checkout: "work", merged_head: None, keeper: None };
        vcs.remove_materialised_checkout("dummy/convoy/work", "/repos/convoy/work", &context).await.expect("removed");
        assert!(!runner.path_exists(Path::new("/repos/convoy/work")).await.expect("exists"));
    }

    fn vessel_bag(environment: &str) -> EnvironmentBag {
        EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var(flotilla_environment::environment::dummy::DUMMY_FLEET_ENV, "1"))
            .with(EnvironmentAssertion::env_var("FLOTILLA_ENVIRONMENT_ID", environment))
    }

    // The dummy VCS lists its repository's checkouts as `git worktree list` does: the root, marked
    // main, then those it made there, and none of another environment's or another repository's.
    #[tokio::test]
    async fn the_dummy_vcs_lists_its_own_checkouts() {
        let fleet = DummyFleet::new(DummyFleetConfig::default());
        let factory = DummyVcsFactory { fleet: Arc::clone(&fleet) };
        let directory = tempfile::tempdir().expect("configuration");
        let config = ConfigStore::with_base(directory.path().to_path_buf());
        let runner = Arc::new(DummyCommandRunner::default());
        let probe = |bag: EnvironmentBag, root: &'static str| {
            let (factory, config, runner) = (&factory, &config, runner.clone());
            async move { factory.probe(&bag, config, &ExecutionEnvironmentPath::new(root), runner).await.unwrap_or_else(|_| panic!("claimed")) }
        };
        let one = probe(vessel_bag("one"), "/workspace/fleet").await;
        let two = probe(vessel_bag("two"), "/workspace/fleet").await;
        one.continue_fresh_clone("https://forge.dummy.invalid/dummy/fleet", "dummy/convoy-a/coder", "/workspace/fleet")
            .await
            .expect("clone");
        one.materialise_checkout("dummy/convoy-a/aide", Some("main"), "/workspace/aide", "test").await.expect("worktree");
        two.materialise_checkout("dummy/convoy-b/coder", Some("main"), "/workspace/other", "test").await.expect("worktree");

        let listed = one.enumerate_checkouts().await.expect("listed");
        let summary =
            listed.iter().map(|c| (c.path.as_path().to_string_lossy().into_owned(), c.git_ref.clone(), c.is_main)).collect::<Vec<_>>();
        assert_eq!(
            summary,
            vec![
                ("/workspace/aide".into(), "dummy/convoy-a/aide".into(), false),
                ("/workspace/fleet".into(), "dummy/convoy-a/coder".into(), true),
            ]
        );
        assert_eq!(one.list_checkouts().await.expect("listed").len(), 2);

        // On a host, two repositories' checkouts are each listed by their own repository.
        let host =
            |name: &str| EnvironmentBag::new().with(EnvironmentAssertion::remote_host("forge.dummy.invalid", "dummy", name, "origin"));
        let fleet_repo = probe(host("fleet"), "/repos/fleet").await;
        let other_repo = probe(host("other"), "/repos/other").await;
        fleet_repo.materialise_checkout("dummy/convoy-c/coder", Some("main"), "/repos/convoy-c", "test").await.expect("worktree");
        let paths = |listed: Vec<EnumeratedCheckout>| listed.into_iter().map(|c| c.path.as_path().to_path_buf()).collect::<Vec<_>>();
        assert_eq!(
            paths(fleet_repo.enumerate_checkouts().await.expect("fleet")),
            vec![PathBuf::from("/repos/convoy-c"), "/repos/fleet".into()]
        );
        assert_eq!(paths(other_repo.enumerate_checkouts().await.expect("other")), vec![PathBuf::from("/repos/other")]);
    }

    // At the configured shares a checkout reports uncommitted changes and unpushed commits, as
    // `git status` and a branch ahead of its own name on origin do, for the checkout's life; a
    // merged request's head still holds an unpushed branch, and its removal saves either first.
    #[tokio::test]
    async fn checkouts_report_dirt_and_unpushed_commits_at_the_configured_shares() {
        let check = |check: VcsCheck| match check {
            VcsCheck::True(_) => Some(true),
            VcsCheck::False(details) => {
                assert!(!details.is_empty(), "a failed check says why");
                Some(false)
            }
            VcsCheck::Unknown(_) => None,
        };
        let directory = tempfile::tempdir().expect("configuration");
        let config = ConfigStore::with_base(directory.path().to_path_buf());
        let root = ExecutionEnvironmentPath::new("/workspace/fleet");
        for (dirty_rate, unpushed_rate) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)] {
            let settings = DummyFleetConfig {
                vcs: flotilla_config::dummy_fleet::DummyVcsConfig { dirty_rate, unpushed_rate, ..Default::default() },
                ..DummyFleetConfig::default()
            };
            let fleet = DummyFleet::new(settings);
            let factory = DummyVcsFactory { fleet: Arc::clone(&fleet) };
            let runner = Arc::new(DummyCommandRunner::default());
            let vcs = factory.probe(&vessel_bag("one"), &config, &root, runner).await.unwrap_or_else(|_| panic!("claimed"));
            assert_eq!(check(vcs.is_clean().await), Some(dirty_rate == 0.0));
            assert_eq!(check(vcs.is_clean().await), Some(dirty_rate == 0.0), "the same checkout answers the same");
            assert_eq!(check(vcs.unpushed_commits(None).await), Some(unpushed_rate == 0.0));
            assert_eq!(check(vcs.unpushed_commits(Some("abc123")).await), Some(true));
            assert_eq!(check(vcs.local_clone_is_clean("/workspace/fleet").await), Some(dirty_rate == 0.0));

            let (branch, target) = ("dummy/convoy/aide", "/workspace/aide");
            vcs.materialise_checkout(branch, Some("main"), target, "test").await.expect("worktree");
            let context = RemovalContext { owner: "convoy-aide", checkout: "aide", merged_head: None, keeper: None };
            let removed = vcs.remove_materialised_checkout(branch, target, &context).await.expect("removal");
            let published = dirty_rate == 0.0 && unpushed_rate == 0.0;
            assert_eq!(matches!(removed, CheckoutRemoval::SavedAndRemoved { .. }), !published, "{removed:?}");
            assert_eq!(fleet.snapshot().checkouts_saved, u64::from(!published));
            assert_eq!(
                vcs.remove_materialised_checkout(branch, target, &context).await.expect("removal"),
                CheckoutRemoval::Removed,
                "it is gone"
            );
        }
    }
}

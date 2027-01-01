//! A host's checkout work (#3108): making, inspecting and removing checkouts through the
//! environment's VCS, for the engine's Checkout controller, and the host's sweep of empty convoy
//! directories.

use std::{collections::BTreeSet, path::Path, sync::Arc};

use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandRunner;
use flotilla_resources::{
    address::{remote_change_request_address, stored_change_request_address},
    ChangeRequest, ChangeRequestStatus, CheckoutBranchProvenance, CheckoutIntegrationStatus, CheckoutSpec, Forge, LandedEvidence,
    ObservedChangeRequestState,
};
use flotilla_store::{kind_ports::KindQueried, StoreQuery};
use flotilla_vcs::checkout_integration::{
    inspect_recorded_checkout_integration, ChangeRequestIntegrationInput, GithubRepositoryReader, RecordedAssociation,
};
use flotilla_vcs::providers::vessel_owned::VesselOwnedCheckout;
use flotilla_vcs::vcs as core_vcs;
use flotilla_vcs::vcs::Vcs;
use tracing::{debug, info, warn};

use crate::reconcilers::clone::runtime::{clone_staging_path, controller_vcs};

/// How a checkout is removed: a worktree from its clone, a worktree whose clone is gone, or a
/// clone of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckoutRemoval {
    Worktree { clone_path: String, branch: String, target_path: String },
    OrphanedWorktree { branch: String, target_path: String },
    FreshClone { target_path: String },
    LocalClone { target_path: String },
}

/// What a removal did with the checkout's work: nothing needed keeping, or work that existed
/// nowhere else was saved first, where `reference` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckoutRemovalOutcome {
    Removed,
    Saved { reference: String },
}

/// Whose checkout a removal removes, which names any work it saves, and the change request its
/// holder associates with its branch, whose merge may already hold that work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemovalOwner {
    /// Its convoy; none for a standalone checkout.
    pub owner: Option<String>,
    /// The checkout's name.
    pub checkout: String,
    pub repository_url: Option<String>,
    /// The change request, by its forge number.
    pub change_request: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedCheckout {
    pub commit: Option<String>,
    pub branch_provenance: CheckoutBranchProvenance,
}

/// Diagnostic identity shared by convoy and standalone registration callers.
pub fn managed_checkout_reason(owner: Option<&str>, checkout: &str) -> String {
    format!("flotilla-managed: {}/{}", owner.unwrap_or("standalone"), checkout)
}

pub struct CheckoutControllerRuntime {
    runner: Arc<dyn CommandRunner>,
    vcs: Option<Arc<dyn Vcs>>,
    change_requests: Option<ChangeRequestObservations>,
    github: Option<(Arc<dyn CommandRunner>, String)>,
}

/// Where a checkout's inspection reads the change request its branch is associated with: the
/// replicated observations in `namespace`, and the Forges its repository URL resolves through.
#[derive(Clone)]
pub struct ChangeRequestObservations {
    forges: Arc<dyn KindQueried<Forge>>,
    change_requests: Arc<dyn KindQueried<ChangeRequest>>,
    namespace: String,
}

impl ChangeRequestObservations {
    pub fn new(forges: Arc<dyn KindQueried<Forge>>, change_requests: Arc<dyn KindQueried<ChangeRequest>>, namespace: &str) -> Self {
        Self { forges, change_requests, namespace: namespace.to_owned() }
    }
}

/// Selects the VCS discovery path used by the daemon’s environment-routing adapter.
pub fn removal_source_path(removal: &CheckoutRemoval) -> &str {
    match removal {
        CheckoutRemoval::Worktree { clone_path, .. } => clone_path,
        CheckoutRemoval::LocalClone { target_path }
        | CheckoutRemoval::FreshClone { target_path }
        | CheckoutRemoval::OrphanedWorktree { target_path, .. } => target_path,
    }
}

/// Where the checkout `removal` removes stands.
pub fn removal_target_path(removal: &CheckoutRemoval) -> &str {
    match removal {
        CheckoutRemoval::LocalClone { target_path }
        | CheckoutRemoval::FreshClone { target_path }
        | CheckoutRemoval::OrphanedWorktree { target_path, .. }
        | CheckoutRemoval::Worktree { target_path, .. } => target_path,
    }
}

impl CheckoutControllerRuntime {
    fn local_runner(&self) -> Result<Arc<dyn CommandRunner>, String> {
        Ok(Arc::clone(&self.runner))
    }

    /// The replicated observation of change request `id` of the repository at `url`.
    async fn observed_change_request_of(&self, url: &str, id: &str) -> Result<Option<ChangeRequestStatus>, String> {
        let Some(observations) = &self.change_requests else { return Ok(None) };
        let Ok(number) = id.parse::<u64>() else { return Ok(None) };
        let numbered = StoreQuery {
            fields: std::collections::BTreeMap::from([("spec.number".to_owned(), number.to_string())]),
            include_replicas: true,
            ..StoreQuery::default()
        };
        let copies = observations.change_requests.query(&observations.namespace, &numbered).await.map_err(|error| error.to_string())?;
        // Records name their repository by forge id, never by URL host: both sides resolve to
        // addresses through the Forges they name.
        let named = std::iter::once(url).chain(copies.iter().map(|record| record.object.spec.service.as_str()));
        let forges =
            flotilla_store::forges_named(&*observations.forges, &observations.namespace, named).await.map_err(|error| error.to_string())?;
        let Ok(wanted) = remote_change_request_address(url, number, &forges) else { return Ok(None) };
        // A demanded local placeholder may precede the observing host's copy.
        // Match the subject first, then use the shared whole-observation selection.
        Ok(flotilla_resources::pick_replica_read(
            copies.into_iter().filter(|record| {
                let spec = &record.object.spec;
                spec.number == number
                    && stored_change_request_address(&spec.service, &spec.scope, number, &forges).is_ok_and(|address| address == wanted)
            }),
            |record| (&record.object, matches!(record.provenance, flotilla_resources::ResourceProvenance::Local)),
        )
        .and_then(|record| record.object.status))
    }
}

/// A private local clone (#3102), whose whole Git directory its vessel can write. The host runs
/// no Git in it, since its configuration is the vessel's to choose (#4567): it is inspected
/// through [`VesselOwnedCheckout`] until inspection runs in the vessel (#4606).
fn is_local_clone(spec: &CheckoutSpec) -> bool {
    matches!(spec, CheckoutSpec::FreshClone(spec) if spec.source_clone_ref.is_some())
}

impl CheckoutControllerRuntime {
    pub async fn create_worktree(
        &self,
        clone_path: &str,
        branch: &str,
        base_ref: Option<&str>,
        target_path: &str,
    ) -> Result<PreparedCheckout, String> {
        let vcs = controller_vcs(&self.vcs, &self.runner, clone_path)?;
        let materialisation = vcs
            .materialise_checkout(
                branch,
                base_ref,
                target_path,
                &managed_checkout_reason(None, Path::new(target_path).file_name().unwrap_or_default().to_string_lossy().as_ref()),
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(PreparedCheckout { commit: materialisation.commit, branch_provenance: materialisation.provenance })
    }

    pub async fn create_fresh_clone(
        &self,
        repo_url: &str,
        branch: &str,
        base_ref: Option<&str>,
        target_path: &str,
    ) -> Result<PreparedCheckout, String> {
        let vcs = controller_vcs(&self.vcs, &self.runner, target_path)?;
        let materialisation = vcs.materialise_fresh_clone(repo_url, branch, base_ref, target_path).await?;
        Ok(PreparedCheckout { commit: materialisation.commit, branch_provenance: materialisation.provenance })
    }

    pub async fn create_local_clone(&self, request: core_vcs::LocalCloneRequest<'_>) -> Result<(PreparedCheckout, Option<String>), String> {
        let vcs = controller_vcs(&self.vcs, &self.runner, request.source)?;
        let (result, message) = vcs.materialise_local_clone(request).await?;
        Ok((PreparedCheckout { commit: result.commit, branch_provenance: result.provenance }, message))
    }

    pub async fn remove_checkout(&self, removal: &CheckoutRemoval, owner: &RemovalOwner) -> Result<CheckoutRemovalOutcome, String> {
        self.remove_checkout_keeping(removal, owner, None).await
    }

    /// [`Self::remove_checkout`], with `keeper` holding the work of a removed clone when this
    /// runtime cannot write to a clone that outlives it (an environment's read-only reference).
    pub async fn remove_checkout_keeping(
        &self,
        removal: &CheckoutRemoval,
        owner: &RemovalOwner,
        keeper: Option<core_vcs::SavedWorkKeeper<'_>>,
    ) -> Result<CheckoutRemovalOutcome, String> {
        let merged_head = self.merged_head(owner).await;
        let context = core_vcs::RemovalContext {
            owner: owner.owner.as_deref().unwrap_or("standalone"),
            checkout: &owner.checkout,
            merged_head: merged_head.as_deref(),
            keeper,
        };
        self.remove_checkout_impl(removal, &context).await
    }

    /// Whether the clone at `path`, `owner`'s checkout, holds work its removal would save.
    pub async fn clone_holds_unsaved(&self, path: &str, owner: &RemovalOwner) -> Result<bool, String> {
        let merged_head = self.merged_head(owner).await;
        controller_vcs(&self.vcs, &self.runner, path)?.clone_holds_unsaved(path, merged_head.as_deref()).await
    }

    /// The head the forge merged of `owner`'s change request, as flotilla observed it: commits after
    /// it are still unsaved.
    async fn merged_head(&self, owner: &RemovalOwner) -> Option<String> {
        let observed = match (&owner.repository_url, &owner.change_request) {
            (Some(url), Some(id)) => self.observed_change_request_of(url, id).await.unwrap_or_else(|error| {
                warn!(checkout = %owner.checkout, %error, "a checkout's change request could not be read; its commits are judged against its remote alone");
                None
            }),
            _ => None,
        };
        observed.filter(|status| status.state.value == Some(ObservedChangeRequestState::Merged)).and_then(|status| status.head_sha.value)
    }

    /// Inspects the checkout of `spec` at `path` for settlement, as the engine's Checkout
    /// controller releases it: against the change request its holder associates with its branch
    /// (`association`), whose replicated observation of the repository at `repository_url` is
    /// read, and the landing evidence held from an earlier inspection.
    pub async fn inspect_at(
        &self,
        path: &str,
        spec: &CheckoutSpec,
        repository_url: Option<&str>,
        association: RecordedAssociation<'_>,
        landed_evidence: Option<&LandedEvidence>,
    ) -> Result<CheckoutIntegrationStatus, String> {
        let runner = self.local_runner()?;
        let vcs = if is_local_clone(spec) { Arc::new(VesselOwnedCheckout) } else { controller_vcs(&self.vcs, &self.runner, path)? };
        let observed = match (repository_url, association.change_request_id) {
            (Some(url), Some(id)) => self.observed_change_request_of(url, id).await?,
            _ => None,
        };
        Ok(inspect_recorded_checkout_integration(
            &*runner,
            vcs.as_ref(),
            Path::new(path),
            spec,
            association,
            ChangeRequestIntegrationInput {
                status: observed.as_ref(),
                landed_evidence,
                github: self.github.as_ref().map(|(runner, repository)| GithubRepositoryReader { runner: &**runner, repository }),
            },
        )
        .await)
    }

    async fn remove_checkout_impl(
        &self,
        removal: &CheckoutRemoval,
        context: &core_vcs::RemovalContext<'_>,
    ) -> Result<CheckoutRemovalOutcome, String> {
        let runner = self.local_runner()?;
        let removed = match removal {
            // The host runs no Git in a vessel-writable clone: its work cannot be judged here, so
            // it is never set aside, and one that is not there is removed.
            CheckoutRemoval::LocalClone { target_path } => {
                if runner.path_exists(Path::new(target_path)).await? {
                    VesselOwnedCheckout.remove_clone(target_path, context).await?
                } else {
                    core_vcs::CheckoutRemoval::Removed
                }
            }
            CheckoutRemoval::FreshClone { target_path } => {
                let removed = controller_vcs(&self.vcs, &self.runner, target_path)?.remove_clone(target_path, context).await?;
                flotilla_vcs::vcs::remove_checkout_tree(&*runner, &clone_staging_path(utf8_path(target_path)?)).await?;
                removed
            }
            // The Clone resource may be gone while the linked checkout and its shared
            // registration remain: the VCS found at the checkout removes it from its clone.
            CheckoutRemoval::OrphanedWorktree { branch, target_path } => {
                let target = Path::new(target_path);
                if runner.path_exists(&target.join(".git")).await? || !runner.path_exists(target).await? {
                    controller_vcs(&self.vcs, &self.runner, target_path)?.remove_materialised_checkout(branch, target_path, context).await?
                } else {
                    flotilla_vcs::vcs::remove_checkout_tree(&*runner, utf8_path(target_path)?).await?;
                    core_vcs::CheckoutRemoval::Removed
                }
            }
            CheckoutRemoval::Worktree { branch, target_path, .. } => {
                controller_vcs(&self.vcs, &self.runner, removal_source_path(removal))?
                    .remove_materialised_checkout(branch, target_path, context)
                    .await?
            }
        };
        cleanup_convoy_checkout_parents(&*runner, Path::new(removal_target_path(removal))).await;
        Ok(match removed {
            core_vcs::CheckoutRemoval::Removed => CheckoutRemovalOutcome::Removed,
            core_vcs::CheckoutRemoval::SavedAndRemoved { reference } => CheckoutRemovalOutcome::Saved { reference },
        })
    }
}

// Managed checkout provisioning names the parent after the Convoy resource:
// <repository root>/<convoy name>/<branch>[/<repository>]. Removal receives only
// the target path, so this uses that convention rather than an owner lookup.
// A legacy path with another convoy-prefixed ancestor may match it too; only
// empty directories up to that ancestor can be pruned, never its parent.
// rmdir is atomic with respect to emptiness, so concurrent files cannot be lost.
async fn cleanup_convoy_checkout_parents(runner: &dyn CommandRunner, target: &Path) {
    let Some(convoy_dir) = target
        .ancestors()
        .skip(1)
        .find(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("convoy-")))
    else {
        return;
    };
    let convoy_ref = convoy_dir.file_name().expect("matched convoy directory has a file name").to_string_lossy();
    for parent in target.ancestors().skip(1) {
        let path = parent.to_string_lossy();
        match runner.run_output("rmdir", &["--", &path], Path::new("/"), &ChannelLabel::Default).await {
            Ok(output) if output.success() => {}
            result => {
                // If the existence probe fails, keep the parent and stop:
                // uncertainty must never authorize further pruning.
                if runner.path_exists(parent).await.unwrap_or(true) {
                    // #4853: a multi-repository convoy's parent holds one checkout per repository,
                    // each released on its own; every removal but the last finds the others still
                    // there, and the last removes the parent. Name what is left, so a parent that
                    // outlives its convoy says why.
                    match remaining_entries(runner, parent).await {
                        Some(entries) if !entries.is_empty() => {
                            info!(%convoy_ref, path = %parent.display(), entries = %entries.join(", "),
                                "keeping convoy checkout parent while it holds other entries");
                        }
                        _ => {
                            let error = match result {
                                Ok(output) => output.stderr,
                                Err(error) => error,
                            };
                            warn!(%convoy_ref, path = %parent.display(), %error, "keeping convoy checkout parent after cleanup refusal");
                        }
                    }
                    break;
                }
            }
        }
        if parent == convoy_dir {
            break;
        }
    }
}

/// The names `path` holds, read through `runner`; `None` when unreadable.
async fn remaining_entries(runner: &dyn CommandRunner, path: &Path) -> Option<Vec<String>> {
    let listed = path.to_string_lossy();
    let output = runner.run_output("ls", &["-A", "--", &listed], Path::new("/"), &ChannelLabel::Default).await.ok()?;
    if !output.success() {
        return None;
    }
    Some(output.stdout.lines().filter(|name| !name.is_empty()).map(str::to_owned).collect())
}

pub async fn sweep_host_empty_convoy_directories(
    convoys: &dyn flotilla_resources::convoy_records::ConvoyRecords,
    environments: &dyn flotilla_resources::environment_records::EnvironmentRecords,
    host: &str,
) -> Result<(), String> {
    // Repository roots are shared by every home's convoys: include each launch this store holds,
    // and fail closed on any listing error before touching the filesystem. A launch is held
    // before its checkouts are requested, so provisioning starts after it is listed here.
    // A late Git materialisation after the launch is gone recreates missing parents;
    // rmdir can race only while empty and cannot remove materialised files.
    // A launch that cannot be read is still held: its roots are kept too.
    let live =
        convoys.unretired()?.iter().map(|convoy| flotilla_resources::convoy::engine::launch_slug(&convoy.name)).collect::<BTreeSet<_>>();
    // The host's own environments are homed here, and never released.
    let mut roots = BTreeSet::new();
    for environment in environments.live()? {
        if let Some(direct) = environment.spec.host_direct {
            if direct.host_ref == host {
                roots.insert(direct.repo_default_dir);
            }
        }
    }
    for root in roots {
        sweep_empty_convoy_directories(Path::new(&root), &live).await?;
    }
    Ok(())
}

// These roots belong to this daemon's host-direct environments, so local fs
// access is appropriate. Teardown instead uses the checkout environment runner.
async fn sweep_empty_convoy_directories(root: &Path, live: &BTreeSet<String>) -> Result<(), String> {
    let mut entries = match tokio::fs::read_dir(root).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    while let Some(entry) = entries.next_entry().await.map_err(|error| error.to_string())? {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Managed roots reserve this prefix for convoy directories. An empty
        // user-created directory with the same prefix is indistinguishable.
        if !name.starts_with("convoy-") || live.contains(&name) || !entry.file_type().await.map_err(|error| error.to_string())?.is_dir() {
            continue;
        }
        // Never recurse: nonempty leftovers (even empty child directories) and
        // symlinks are preserved, as required by the never-nonempty contract.
        if let Err(error) = tokio::fs::remove_dir(entry.path()).await {
            match error.kind() {
                std::io::ErrorKind::NotFound => {}
                std::io::ErrorKind::DirectoryNotEmpty => debug!(convoy_ref = %name, %error, "keeping nonempty stale convoy directory"),
                _ => warn!(convoy_ref = %name, path = %entry.path().display(), %error, "could not remove stale convoy directory"),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
fn bootstrap_branch_ref(branch: &str) -> String {
    format!("refs/flotilla/bootstrap/{branch}")
}

pub fn utf8_path(path: &str) -> Result<&str, String> {
    if Path::new(path).to_str().is_some() {
        Ok(path)
    } else {
        Err(format!("path is not valid utf-8: {path}"))
    }
}
impl CheckoutControllerRuntime {
    /// Read the checkout's GitHub `repository` (`owner/name`) on `runner`, this host's runner of
    /// the credential granted to read it.
    pub fn with_github(mut self, runner: Arc<dyn CommandRunner>, repository: String) -> Self {
        self.github = Some((runner, repository));
        self
    }

    pub fn new(runner: Arc<dyn CommandRunner>, vcs: Option<Arc<dyn Vcs>>, change_requests: Option<ChangeRequestObservations>) -> Self {
        Self { runner, vcs, change_requests, github: None }
    }
    pub fn vcs(&self, checkout: &str) -> Result<Arc<dyn Vcs>, String> {
        controller_vcs(&self.vcs, &self.runner, checkout)
    }
}

#[cfg(test)]
mod tests;

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Barrier,
};

use flotilla_provisioning_testkit::{EngineReads, ENGINE_NAMESPACE as NS};
use flotilla_resources::{
    DefaultBranchObservation, DefaultBranchProvenance, InputMeta, Repository, RepositorySpec, RepositoryStatus, ResourceError,
    ResourceObject, StatusPatch,
};
use flotilla_store::kind_ports::KindKeyed;
use tokio::sync::Notify;

/// Observes a default branch, as a repository reconciler does.
enum ObservePatch {
    Observe(&'static str),
    ObserveAfterConcurrentUpdate { update_started: Arc<Notify>, update_finished: Arc<Barrier>, update_triggered: Arc<AtomicBool> },
}

fn observation(branch: &str) -> DefaultBranchObservation {
    DefaultBranchObservation { branch: branch.to_owned(), provenance: DefaultBranchProvenance::LocalTrunk }
}

impl StatusPatch<RepositoryStatus> for ObservePatch {
    fn apply(&self, status: &mut RepositoryStatus) {
        match self {
            Self::Observe(branch) => status.default_branch_observations.push(observation(branch)),
            Self::ObserveAfterConcurrentUpdate { update_started, update_finished, update_triggered } => {
                if !update_triggered.swap(true, Ordering::SeqCst) {
                    update_started.notify_one();
                    update_finished.wait();
                }
                status.default_branch_observations.push(observation("patched"));
            }
        }
    }
}

fn observed(repository: &ResourceObject<Repository>) -> Vec<&str> {
    repository.status.iter().flat_map(|status| status.default_branch_observations.iter().map(|observed| observed.branch.as_str())).collect()
}

fn retired(repository: &ResourceObject<Repository>) -> Result<(), ResourceError> {
    match observed(repository).contains(&"retired") {
        true => Err(ResourceError::other("repository is retired")),
        false => Ok(()),
    }
}

/// A Repository written through the engine's port.
async fn repository(engine: &EngineReads) -> (Arc<dyn KindKeyed<Repository>>, String) {
    let repositories = engine.keyed::<Repository>();
    let spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla.git").expect("remote");
    let name = spec.key().to_string();
    repositories.create(NS, &InputMeta::builder().name(name.clone()).build(), spec).await.expect("create repository");
    (repositories, name)
}

// A patch applies to the stored status as it stands, each write moving the record's version.
#[tokio::test]
async fn a_patch_applies_to_the_stored_status() {
    let engine = EngineReads::open("home-a");
    let (repositories, name) = repository(&engine).await;
    let created = repositories.get(NS, &name).await.expect("read");
    let first = flotilla_store::apply_status_patch_checked(&*repositories, NS, &name, &ObservePatch::Observe("main"), |_| Ok(()))
        .await
        .expect("first patch");
    assert_eq!(observed(&first), ["main"]);
    let second = flotilla_store::apply_status_patch_checked(&*repositories, NS, &name, &ObservePatch::Observe("trunk"), |_| Ok(()))
        .await
        .expect("second patch");
    assert_eq!(observed(&second), ["main", "trunk"]);
    assert_ne!(first.metadata.resource_version, created.metadata.resource_version);
    assert_ne!(second.metadata.resource_version, first.metadata.resource_version);
}

// The patch blocks one runtime worker at a synchronous barrier while the second worker lands the
// concurrent update that makes its resourceVersion stale; the retry checks the fresh record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checked_status_patch_revalidates_after_conflict_before_retrying() {
    let engine = EngineReads::open("home-a");
    let (repositories, name) = repository(&engine).await;
    flotilla_store::apply_status_patch_checked(&*repositories, NS, &name, &ObservePatch::Observe("main"), |_| Ok(())).await.expect("seed");

    let update_started = Arc::new(Notify::new());
    let update_finished = Arc::new(Barrier::new(2));
    let update_triggered = Arc::new(AtomicBool::new(false));
    let concurrent_update = {
        let repositories = Arc::clone(&repositories);
        let name = name.clone();
        let update_started = Arc::clone(&update_started);
        let update_finished = Arc::clone(&update_finished);
        tokio::spawn(async move {
            update_started.notified().await;
            let current = repositories.get(NS, &name).await.expect("concurrent get");
            let mut status = current.status.clone().unwrap_or_default();
            status.default_branch_observations.push(observation("retired"));
            repositories.set_status(NS, &name, &current.metadata.resource_version, &status).await.expect("concurrent status update");
            update_finished.wait();
        })
    };

    let patch = ObservePatch::ObserveAfterConcurrentUpdate { update_started, update_finished, update_triggered };
    let result = flotilla_store::apply_status_patch_checked(&*repositories, NS, &name, &patch, retired).await;
    concurrent_update.await.expect("concurrent task should finish");

    assert_eq!(result.expect_err("retry should reject the concurrent retired state"), ResourceError::other("repository is retired"));
    let current = repositories.get(NS, &name).await.expect("final get");
    assert_eq!(observed(&current), ["main", "retired"]);
}

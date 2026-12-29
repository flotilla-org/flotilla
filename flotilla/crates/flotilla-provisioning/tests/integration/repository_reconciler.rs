use std::sync::Arc;

use async_trait::async_trait;
use flotilla_provisioning::reconcilers::{ForgeDefaultBranchResolver, RepositoryObserver};
use flotilla_provisioning_testkit::Ending;
use flotilla_resources::{
    discovered_checkouts::{DiscoveredCheckout, DiscoveredCheckouts},
    CheckoutSpec, CheckoutWorktreeSpec, CloneSpec, EnvironmentSpec, ForgeIdentity, FreshCloneCheckoutSpec, HostDirectEnvironmentSpec,
    LifecycleAuthority, ObservedCheckoutSpec, RepositoryCheckoutKind, RepositorySpec,
};

struct FixedForgeDefaultBranch(&'static str);

#[async_trait]
impl ForgeDefaultBranchResolver for FixedForgeDefaultBranch {
    async fn default_branch(&self, _forge: &ForgeIdentity) -> Result<Option<String>, String> {
        Ok(Some(self.0.to_string()))
    }
}

#[tokio::test]
async fn repository_status_groups_typed_checkout_associations_by_explicit_host() {
    let discovered = DiscoveredCheckouts::default();
    let repository_spec = RepositorySpec::remote("https://github.com/org/repo.git").expect("repository spec");
    let repository_key = repository_spec.key();
    let store = flotilla_provisioning_testkit::CheckoutFixture::default().store;
    let environments = flotilla_provisioning_testkit::EnvironmentFixture::over("home", Arc::clone(&store));
    let clones = flotilla_provisioning_testkit::CloneFixture::over("home", Arc::clone(&store));
    let checkouts = flotilla_provisioning_testkit::CheckoutFixture::over("home", Arc::clone(&store))
        .serving(Arc::clone(&environments.environments) as _, Arc::clone(&clones.clones) as _);
    environments.request(
        "env-host-a",
        &EnvironmentSpec {
            host_direct: Some(HostDirectEnvironmentSpec { host_ref: "host-a".to_string(), repo_default_dir: "/repos".to_string() }),
            ..Default::default()
        },
        None,
    );
    // A checkout the engine made, and one it made as a transient fresh clone (#3108).
    checkouts.request(
        "managed-worktree",
        &CheckoutSpec::Worktree(CheckoutWorktreeSpec {
            repo_ref: repository_key.clone(),
            env_ref: "env-host-a".to_string(),
            r#ref: "feature".to_string(),
            base_ref: None,
            target_path: "/repos/repo.feature".to_string(),
            clone_ref: "clone-a#1".to_string(),
        }),
        None,
    );
    checkouts.request(
        "transient-clone",
        &CheckoutSpec::FreshClone(FreshCloneCheckoutSpec {
            source_clone_ref: None,
            repo_ref: repository_key.clone(),
            env_ref: "env-host-a".to_string(),
            r#ref: "main".to_string(),
            base_ref: None,
            target_path: "/workspace".to_string(),
            url: "https://github.com/org/repo.git".to_string(),
        }),
        None,
    );
    discovered.replace(
        &repository_key,
        vec![DiscoveredCheckout {
            name: "observed-main".to_string(),
            repo_slug: "org/repo".to_string(),
            spec: ObservedCheckoutSpec {
                repo_ref: repository_key.clone(),
                host_ref: "host-b".to_string(),
                r#ref: "trunk".to_string(),
                path: "/work/repo".to_string(),
                is_main: true,
            },
        }],
    );
    clones.put_named_ready(
        "clone-a",
        &CloneSpec {
            repo_ref: repository_key.clone(),
            url: "https://github.com/org/repo.git".to_string(),
            env_ref: "env-host-a".to_string(),
            path: "/repos/repo".to_string(),
        },
        Some("main"),
    );

    let reconciler = RepositoryObserver::new(discovered, checkouts.reads.clone())
        .with_forge_default_branch_resolver(Arc::new(FixedForgeDefaultBranch("stable")));
    let status = reconciler.observe(&repository_key.to_string(), &repository_spec).await.expect("status projection");

    assert_eq!(status.checkouts_by_host["host-a"][0].checkout_ref, "managed-worktree");
    assert_eq!(status.checkouts_by_host["host-a"][0].kind, RepositoryCheckoutKind::Worktree);
    assert_eq!(status.checkouts_by_host["host-a"][1].kind, RepositoryCheckoutKind::FreshClone);
    assert_eq!(status.checkouts_by_host["host-b"][0].checkout_ref, "observed-main");
    assert_eq!(status.checkouts_by_host["host-b"][0].authority, LifecycleAuthority::Observed);
    assert_eq!(status.default_branch.as_deref(), Some("stable"), "forge metadata outranks remote symbolic HEAD and local trunk");
    assert!(!status.diagnostics.is_empty(), "branch disagreement should be retained as a diagnostic");
}

#[tokio::test]
async fn repository_with_no_checkouts_projects_empty_status_without_deletion() {
    let discovered = DiscoveredCheckouts::default();
    let spec = RepositorySpec::remote("https://github.com/org/empty.git").expect("repository spec");

    let store = flotilla_provisioning_testkit::CheckoutFixture::default().store;
    let environments = flotilla_provisioning_testkit::EnvironmentFixture::over("home", Arc::clone(&store));
    let clones = flotilla_provisioning_testkit::CloneFixture::over("home", Arc::clone(&store));
    let checkouts = flotilla_provisioning_testkit::CheckoutFixture::over("home", Arc::clone(&store))
        .serving(Arc::clone(&environments.environments) as _, Arc::clone(&clones.clones) as _);
    let reconciler = RepositoryObserver::new(discovered, checkouts.reads.clone());
    let status = reconciler.observe(&spec.key().to_string(), &spec).await.expect("status projection");

    assert!(status.checkouts_by_host.is_empty());
    assert_eq!(status.default_branch, None);
}

// Behaviour: a repository is observed again at each change of its checkouts, and reads the ones that
// have not ended: what it decodes does not grow with those that have.
#[tokio::test]
async fn observing_a_repository_reads_no_ended_checkout() {
    let repository = RepositorySpec::remote("https://github.com/org/repo.git").expect("repository spec");
    let key = repository.key();
    let observed_with = async |ended: usize| {
        let store = flotilla_provisioning_testkit::CheckoutFixture::default().store;
        let environments = flotilla_provisioning_testkit::EnvironmentFixture::over("home", Arc::clone(&store));
        let clones = flotilla_provisioning_testkit::CloneFixture::over("home", Arc::clone(&store));
        let checkouts = flotilla_provisioning_testkit::CheckoutFixture::over("home", Arc::clone(&store))
            .serving(Arc::clone(&environments.environments) as _, Arc::clone(&clones.clones) as _);
        let host = HostDirectEnvironmentSpec { host_ref: "host-a".to_string(), repo_default_dir: "/repos".to_string() };
        environments.request("env-host-a", &EnvironmentSpec { host_direct: Some(host), ..Default::default() }, None);
        let request = |name: &str| {
            let spec = CheckoutWorktreeSpec {
                repo_ref: key.clone(),
                env_ref: "env-host-a".to_string(),
                r#ref: name.to_string(),
                base_ref: None,
                target_path: format!("/repos/{name}"),
                clone_ref: "clone-a#1".to_string(),
            };
            checkouts.request(name, &CheckoutSpec::Worktree(spec), None)
        };
        for n in 0..ended {
            let name = format!("ended-{n}");
            checkouts.finish(&request(&name), Ending::Lost(&format!("/repos/{name}")));
        }
        request("live");
        let observer = RepositoryObserver::new(DiscoveredCheckouts::default(), checkouts.reads.clone());
        let name = key.to_string();
        let (status, counts) = flotilla_schema::reads::measure(observer.observe(&name, &repository)).await;
        let held = status.expect("status projection").checkouts_by_host.remove("host-a").expect("the live checkout");
        assert_eq!(held.into_iter().map(|checkout| checkout.checkout_ref).collect::<Vec<_>>(), ["live"]);
        counts.values().map(|kind| kind.decoded).sum::<u64>()
    };
    let few = observed_with(1).await;
    assert!(few > 0, "the live checkout is read");
    assert_eq!(observed_with(40).await, few);
}

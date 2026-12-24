use flotilla_discovery_api::{EnvironmentAssertion, EnvironmentBag};
use flotilla_orchestration_testkit::InProcessDiscoveryExt;
use flotilla_provider_runtime::ProcessCommandRunner;
use flotilla_resources::{discovered_checkouts::DiscoveredCheckout, ObservedCheckoutSpec, RepositoryKey};

use super::*;

// #4202: removing a checkout from this host removes this host's discovery of it as part of the
// same operation, though the removal names it through an alias. One at the same path in another
// environment is no checkout of this host's, and a failed removal removes no discovery.
#[tokio::test]
async fn a_removed_checkout_is_no_longer_discovered() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"removal-discovery-test\"\n").expect("daemon config");
    let config = Arc::new(flotilla_config::ConfigStore::with_base(temp.path()));
    let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
    engine_environments(&daemon);
    for environment in ["local-env", "vessel-env"] {
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("git", "/usr/bin/git"));
        daemon
            .register_direct_environment_for_test(EnvironmentId::new(environment), Arc::new(ProcessCommandRunner), bag, None)
            .expect("register environment");
    }
    let state = ControllerRuntimeState::new(Arc::clone(&daemon), config, pooled_registry(), None, "local".into(), "local-env".into());
    let runtime = RoutingCheckoutRuntime { state: Arc::new(state), change_requests: None };

    let checkouts = temp.path().canonicalize().expect("physical directory").join("checkouts");
    let (kept, removed) = (checkouts.join("kept"), checkouts.join("removed"));
    std::fs::create_dir_all(&removed).expect("checkout");
    let alias = temp.path().join("alias");
    std::os::unix::fs::symlink(&checkouts, &alias).expect("alias");
    let repository = RepositoryKey("widgets".into());
    let found = [&kept, &removed].map(|path| DiscoveredCheckout {
        name: path.display().to_string(),
        repo_slug: "acme/widgets".into(),
        spec: ObservedCheckoutSpec::builder()
            .r#ref("feature".into())
            .path(path.display().to_string())
            .repo_ref(repository.clone())
            .host_ref("local".into())
            .is_main(false)
            .build(),
    });
    let discovered = daemon.discovered_checkouts();
    discovered.replace(&repository, found.to_vec());

    let removal = CheckoutRemoval::OrphanedWorktree { branch: "feature".into(), target_path: alias.join("removed").display().to_string() };
    let owner = RemovalOwner::default();
    runtime.remove_checkout_in("missing-env", &removal, &owner).await.expect_err("no such environment");
    runtime.remove_checkout_in("vessel-env", &removal, &owner).await.expect("removed in the vessel");
    assert_eq!(discovered.all().len(), 2);

    std::fs::create_dir_all(&removed).expect("checkout");
    runtime.remove_checkout_in("local-env", &removal, &owner).await.expect("removed from this host");
    assert!(!removed.exists());
    assert_eq!(discovered.all().into_iter().map(|checkout| checkout.spec.path).collect::<Vec<_>>(), [kept.display().to_string()]);
}

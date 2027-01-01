use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use flotilla_config::ConfigStore;
use flotilla_protocol::HostName;
use flotilla_provisioning_testkit::EngineReads;
use flotilla_resources::{
    ConvoyRepositorySpec, CredentialConsumer, CredentialExpiry, CredentialGrant, CredentialGrantSelector, CredentialGrantSpec,
    CredentialLifecycle, CredentialPlacementRequirements, CredentialSource, CredentialSpec, CredentialSpecSpec, CrewSource, CrewSpec,
    FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, Host as ResourceHost, HostSpec, HostStatus, Repository, RepositorySpec,
    RepositoryTrust, Selector, VesselRequirement, WorkflowTemplateSpec,
};

use super::support::{
    account_access, create_docker_placement, grant_codex_login, put_host, read_host, set_host_credential_expiry, test_meta,
};
use crate::in_process::InProcessDaemon;
use crate::testkits::discovery::fake_discovery;
use flotilla_admission::account_access::validate_account_access;
use flotilla_admission::convoy_admission::{resolve_workflow_credentials, validate_workflow_credentials, GithubAccess};

#[tokio::test(start_paused = true)]
async fn docker_placement_refuses_instance_readiness_before_selection() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"test-machine\"\n").expect("daemon config");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("local"))
            .await;
    create_docker_placement(&daemon, "docker-kiwi", "kiwi", BTreeSet::new()).await;
    let workflow = WorkflowTemplateSpec::builder()
        .vessels(vec![VesselRequirement::builder().name("work".to_string()).crew(Vec::new()).build()])
        .build();

    // Both pinned and default admission use instance readiness rather than
    // host-wide Docker/OS booleans. Providers own prerequisite explanations.
    for missing in ["runtime unavailable", "Linux host required"] {
        let host = read_host(&daemon, "kiwi").await;
        let mut status = host.status.expect("status");
        let mut providers = flotilla_discovery_testkit::environment::ready_placement_advertisements();
        providers[1].readiness = flotilla_protocol::provider::ProviderReadiness::MissingTool { reason: missing.into() };
        status.capabilities.insert(flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(), serde_json::json!(providers));
        status.capabilities.insert("docker".into(), serde_json::json!(true));
        status.capabilities.insert("os".into(), serde_json::json!("linux"));
        put_host(&daemon, "kiwi", &host.spec, &status).await;

        for policy in [Some("docker-kiwi"), None] {
            let error = daemon
                .admission
                .resolve_created_convoy_placement("flotilla", "flotilla", &[], &BTreeMap::new(), &workflow, policy, GithubAccess::AsGranted)
                .await
                .expect_err("ineligible host must refuse admission");
            assert!(error.contains("kiwi: fixture-1"), "{error}");
            assert!(error.contains(missing), "{error}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn grant_resolution_scopes_roles_trust_and_permissions_independently_of_isolation() {
    let resources = EngineReads::open("root-a");
    let own = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("own repository");
    let fork = RepositorySpec::remote("https://github.com/example/flotilla")
        .expect("fork repository")
        .with_upstream("https://github.com/flotilla-org/flotilla", flotilla_resources::RepositoryRelation::Fork)
        .expect("upstream");
    for repository in [&own, &fork] {
        resources
            .keyed::<Repository>()
            .create("flotilla", &test_meta(&repository.key().to_string()), repository.clone())
            .await
            .expect("create repository");
    }
    resources
        .keyed::<CredentialSpec>()
        .create(
            "flotilla",
            &test_meta("github-app"),
            CredentialSpecSpec {
                consumer: CredentialConsumer::GithubApp {
                    actor_login: None,
                    installation_id: Some(1),
                    installation_repository: None,
                    permissions: Some(BTreeMap::from([
                        ("contents".to_string(), "write".to_string()),
                        ("actions".to_string(), "read".to_string()),
                    ])),
                },
                source: CredentialSource::GithubApp { app_id_path: "app-id".into(), private_key_path: "key".into() },
                lifecycle: CredentialLifecycle::Refreshable,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("declaration");
    for (name, roles, trust, permissions) in [
        (
            "coder-contents",
            BTreeSet::from(["coder".to_string()]),
            Some(RepositoryTrust::Own),
            BTreeMap::from([("contents".to_string(), "write".to_string())]),
        ),
        (
            "coder-actions",
            BTreeSet::from(["coder".to_string()]),
            Some(RepositoryTrust::Own),
            BTreeMap::from([("actions".to_string(), "write".to_string())]),
        ),
        ("reviewer", BTreeSet::from(["reviewer".to_string()]), None, BTreeMap::from([("contents".to_string(), "read".to_string())])),
    ] {
        resources
            .keyed::<CredentialGrant>()
            .create(
                "flotilla",
                &test_meta(name),
                CredentialGrantSpec::builder()
                    .selector(
                        CredentialGrantSelector::builder()
                            .projects(BTreeSet::from(["flotilla".to_string()]))
                            .roles(roles)
                            .maybe_repository_trust(trust)
                            .build(),
                    )
                    .credentials(BTreeSet::from(["github-app".to_string()]))
                    .permissions(BTreeMap::from([("github-app".to_string(), permissions)]))
                    .build(),
            )
            .await
            .expect("grant");
    }
    let resolve = |role: &str, repository: &RepositorySpec| {
        let role = role.to_string();
        let repository = repository.clone();
        let resources = resources.reads.clone();
        async move {
            let mut workflow = WorkflowTemplateSpec::builder()
                .vessels(vec![VesselRequirement::builder()
                    .name("work".to_string())
                    .crew(vec![CrewSpec::builder().role(role).source(CrewSource::Tool { command: "true".to_string() }).build()])
                    .build()])
                .build();
            let repositories = [ConvoyRepositorySpec::builder()
                .url("https://github.com/flotilla-org/flotilla".to_string())
                .repo_ref(repository.key())
                .source_ref("main".to_string())
                .target_ref("work".to_string())
                .workspace_slug("flotilla".to_string())
                .subpaths(Vec::new())
                .build()];
            resolve_workflow_credentials(
                &account_access(&resources),
                "flotilla",
                Some("flotilla"),
                &repositories,
                &mut workflow,
                GithubAccess::AsGranted,
            )
            .await
            .expect("resolve grants");
            workflow.vessels.remove(0)
        }
    };
    let contained = resolve("coder", &own).await;
    let direct = resolve("coder", &own).await;
    assert_eq!(contained.credential_refs, direct.credential_refs);
    assert_eq!(contained.credential_permissions, direct.credential_permissions);
    assert_eq!(
        contained.credential_permissions["github-app"],
        BTreeMap::from([("contents".to_string(), "write".to_string()), ("actions".to_string(), "read".to_string()),])
    );
    let reviewer = resolve("reviewer", &own).await;
    assert_eq!(reviewer.credential_permissions["github-app"], BTreeMap::from([("contents".to_string(), "read".to_string())]));
    let fork_coder = resolve("coder", &fork).await;
    assert!(fork_coder.credential_refs.is_empty());
}

// Owner ruling #2491: admission keeps the maximum for unlisted-only grants,
// unions and caps explicit grants, and refuses mixed modes with named evidence.
#[tokio::test(start_paused = true)]
async fn admission_refuses_mixed_grant_permissions_and_preserves_homogeneous_modes() {
    #[derive(Clone, Copy, Debug)]
    enum Mode {
        Unlisted,
        UnlistedNoCap,
        Explicit,
        Mixed,
        EmptyExplicit,
    }
    for mode in [Mode::Unlisted, Mode::UnlistedNoCap, Mode::Explicit, Mode::Mixed, Mode::EmptyExplicit] {
        let resources = EngineReads::open("root-a");
        resources
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &test_meta("app"),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::GithubApp {
                        actor_login: None,
                        installation_id: Some(1),
                        installation_repository: None,
                        permissions: match mode {
                            Mode::UnlistedNoCap => None,
                            _ => Some(BTreeMap::from([("contents".into(), "write".into()), ("actions".into(), "read".into())])),
                        },
                    },
                    source: CredentialSource::GithubApp { app_id_path: "app-id".into(), private_key_path: "key".into() },
                    lifecycle: CredentialLifecycle::Refreshable,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("spec");
        for name in ["base", "elevation"] {
            let listed = match mode {
                Mode::Unlisted | Mode::UnlistedNoCap => false,
                Mode::Explicit | Mode::EmptyExplicit => true,
                Mode::Mixed => name == "elevation",
            };
            let permissions = if matches!(mode, Mode::EmptyExplicit) {
                BTreeMap::new()
            } else if name == "base" {
                BTreeMap::from([("contents".into(), "read".into())])
            } else {
                BTreeMap::from([("actions".into(), "write".into()), ("workflows".into(), "write".into())])
            };
            resources
                .keyed::<CredentialGrant>()
                .create(
                    "flotilla",
                    &test_meta(name),
                    CredentialGrantSpec::builder()
                        .selector(CredentialGrantSelector::builder().build())
                        .credentials(BTreeSet::from(["app".into()]))
                        .permissions(if listed { BTreeMap::from([("app".into(), permissions)]) } else { BTreeMap::new() })
                        .build(),
                )
                .await
                .expect("grant");
        }
        let mut workflow = WorkflowTemplateSpec::builder()
            .vessels(vec![VesselRequirement::builder().name("work".into()).crew(Vec::new()).build()])
            .build();
        let result =
            resolve_workflow_credentials(&account_access(&resources), "flotilla", None, &[], &mut workflow, GithubAccess::AsGranted).await;
        if matches!(mode, Mode::Mixed) {
            assert_eq!(
                result.expect_err("mixed grant admission refused"),
                concat!(
                    "vessel `work`: credential `app` mixes permissions listed by grant `elevation` ",
                    "with unlisted permissions in grant `base`; make grant `base` explicit for credential `app`"
                )
            );
        } else {
            result.expect("homogeneous grants admitted");
            let expected = match mode {
                Mode::Unlisted => Some(BTreeMap::from([("contents".into(), "write".into()), ("actions".into(), "read".into())])),
                Mode::Explicit => Some(BTreeMap::from([("contents".into(), "read".into()), ("actions".into(), "read".into())])),
                Mode::UnlistedNoCap => None,
                Mode::EmptyExplicit => Some(BTreeMap::new()),
                Mode::Mixed => unreachable!("the mixed case asserts refusal above"),
            };
            assert_eq!(workflow.vessels[0].credential_permissions.get("app"), expected.as_ref(), "{mode:?}");
        }
    }
}

// #5468: a crew that only reads GitHub keeps what a grant for its role lets it read, and is not given
// a GitHub.com token nothing can narrow; another forge's is not GitHub's, and stays.
#[tokio::test(start_paused = true)]
async fn read_only_admission_narrows_the_app_and_withholds_what_it_cannot_narrow() {
    let resources = EngineReads::open("root-a");
    let app =
        CredentialConsumer::GithubApp { actor_login: None, installation_id: Some(1), installation_repository: None, permissions: None };
    let git = |host: &str| CredentialConsumer::GitHttpToken { host: host.into(), username: "crew".into() };
    for (name, consumer) in [("app", app), ("gh", CredentialConsumer::Gh), ("hub", git("github.com")), ("lab", git("forgejo.example"))] {
        let spec = CredentialSpecSpec::builder()
            .consumer(consumer)
            .source(CredentialSource::Env { name: "TOKEN".into() })
            .lifecycle(CredentialLifecycle::Static)
            .build();
        resources.keyed::<CredentialSpec>().create("flotilla", &test_meta(name), spec).await.expect("spec");
    }
    let granted = [("actions", "write"), ("contents", "write"), ("issues", "read"), ("workflows", "write")];
    let granted = granted.map(|(name, level)| (name.to_string(), level.to_string()));
    let grant = CredentialGrantSpec::builder()
        .selector(CredentialGrantSelector::builder().roles(BTreeSet::from(["worker".into()])).build())
        .credentials(["app", "gh", "hub", "lab"].map(String::from).into())
        .permissions(BTreeMap::from([("app".into(), BTreeMap::from(granted.clone()))]))
        .build();
    resources.keyed::<CredentialGrant>().create("flotilla", &test_meta("worker"), grant).await.expect("grant");
    for (github, refs, permissions) in [
        (GithubAccess::AsGranted, vec!["app", "gh", "hub", "lab"], BTreeMap::from(granted)),
        (
            GithubAccess::ReadOnly,
            vec!["app", "lab"],
            ["actions", "contents", "issues", "metadata"].map(|name| (name.to_string(), "read".to_string())).into(),
        ),
    ] {
        let worker = CrewSpec::builder().role("worker".into()).source(CrewSource::Tool { command: "true".into() }).build();
        let mut workflow = WorkflowTemplateSpec::builder()
            .vessels(vec![VesselRequirement::builder().name("work".into()).crew(vec![worker]).build()])
            .build();
        resolve_workflow_credentials(&account_access(&resources), "flotilla", None, &[], &mut workflow, github).await.expect("admitted");
        let vessel = &workflow.vessels[0];
        assert_eq!(vessel.credential_refs.iter().map(String::as_str).collect::<Vec<_>>(), refs, "{github:?}");
        assert_eq!(vessel.credential_permissions.get("app"), Some(&permissions), "{github:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn contained_claude_requires_and_accepts_a_project_selected_oauth_grant() {
    let resources = EngineReads::open("root-a");
    resources
        .keyed::<CredentialSpec>()
        .create(
            "flotilla",
            &test_meta("claude-max"),
            CredentialSpecSpec {
                consumer: CredentialConsumer::ClaudeOauth { account_email: "ops@example.com".into() },
                source: CredentialSource::Env { name: "CLAUDE_MAX_TOKEN".into() },
                lifecycle: CredentialLifecycle::Static,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("create Claude credential declaration");
    let workflow = WorkflowTemplateSpec::builder()
        .vessels(vec![VesselRequirement::builder()
            .name("work".to_string())
            .crew(vec![CrewSpec::builder()
                .role("coder".to_string())
                .source(CrewSource::Agent {
                    selector: Selector {
                        capability: "code".to_string(),
                        adapter: Some("claude-code".to_string()),
                        model: None,
                        shape: None,
                    },
                    prompt: None,
                    brief_template: None,
                })
                .build()])
            .build()])
        .build();

    // #3907: the requirement resolves through grants; with none, admission refuses.
    let error = validate_account_access(&account_access(&resources), "flotilla", Some("flotilla"), &[], &workflow, None)
        .await
        .expect_err("contained Claude must not reach interactive login without OAuth");
    assert_eq!(
        error,
        "agent adapter `claude-code` for role `coder` requires `claude:subscription`, but no CredentialGrant authorizes a credential that supplies it"
    );

    resources
        .keyed::<CredentialGrant>()
        .create(
            "flotilla",
            &test_meta("claude-max-contained"),
            CredentialGrantSpec::builder()
                .selector(CredentialGrantSelector::builder().projects(BTreeSet::from(["flotilla".to_string()])).build())
                .credentials(BTreeSet::from(["claude-max".to_string()]))
                .build(),
        )
        .await
        .expect("create project-selected Claude grant");
    let mut with_grant = workflow;
    resolve_workflow_credentials(&account_access(&resources), "flotilla", Some("flotilla"), &[], &mut with_grant, GithubAccess::AsGranted)
        .await
        .expect("resolve matching Claude grant");
    assert!(with_grant.vessels[0].credential_refs.is_empty(), "a subscription credential is never vessel-wide");

    create_docker_placement(&resources, "docker-claude", "host-a", BTreeSet::from(["claude-max".to_string()])).await;
    let placement = resources.keyed::<FulfilmentKind>().get("flotilla", "docker-claude").await.expect("get placement");
    validate_workflow_credentials(&*resources.listed::<ResourceHost>(), "flotilla", &with_grant, Some(&placement))
        .await
        .expect("matching held OAuth grant admits contained Claude");
    let alternatives =
        validate_account_access(&account_access(&resources), "flotilla", Some("flotilla"), &[], &with_grant, Some(&placement))
            .await
            .expect("matching held OAuth grant admits contained Claude");
    assert_eq!(alternatives[0].usable().into_iter().map(|name| name.0.as_str()).collect::<Vec<_>>(), ["claude-max"]);
    create_docker_placement(&resources, "docker-bare", "host-b", BTreeSet::new()).await;
    let bare = resources.keyed::<FulfilmentKind>().get("flotilla", "docker-bare").await.expect("get placement");
    assert_eq!(
        validate_account_access(&account_access(&resources), "flotilla", Some("flotilla"), &[], &with_grant, Some(&bare))
            .await
            .expect_err("unheld"),
        "role `coder` has no usable credential for `claude:subscription`: `claude-max`: host `host-b` does not hold it"
    );
}

#[tokio::test(start_paused = true)]
async fn harness_bound_credential_reaches_only_vessels_running_that_harness() {
    let resources = EngineReads::open("root-a");
    resources
        .keyed::<CredentialSpec>()
        .create(
            "flotilla",
            &test_meta("claude-max"),
            CredentialSpecSpec {
                consumer: CredentialConsumer::ClaudeOauth { account_email: "ops@example.com".into() },
                source: CredentialSource::Env { name: "CLAUDE_MAX_TOKEN".into() },
                lifecycle: CredentialLifecycle::Static,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("create Claude credential declaration");
    resources
        .keyed::<CredentialGrant>()
        .create(
            "flotilla",
            &test_meta("claude-max-contained"),
            CredentialGrantSpec::builder()
                .selector(CredentialGrantSelector::builder().projects(BTreeSet::from(["flotilla".to_string()])).build())
                .credentials(BTreeSet::from(["claude-max".to_string()]))
                .build(),
        )
        .await
        .expect("create project-selected grant");
    grant_codex_login(&resources, "flotilla").await;
    let vessel = |name: &str, adapter: &str| {
        VesselRequirement::builder()
            .name(name.to_string())
            .crew(vec![CrewSpec::builder()
                .role("coder".to_string())
                .source(CrewSource::Agent {
                    selector: Selector { capability: "code".to_string(), adapter: Some(adapter.to_string()), model: None, shape: None },
                    prompt: None,
                    brief_template: None,
                })
                .build()])
            .build()
    };
    let mut workflow = WorkflowTemplateSpec::builder().vessels(vec![vessel("claude", "claude-code"), vessel("codex", "codex")]).build();
    resolve_workflow_credentials(&account_access(&resources), "flotilla", Some("flotilla"), &[], &mut workflow, GithubAccess::AsGranted)
        .await
        .expect("resolve grants");
    // #3907: an account requirement is per requester, never vessel-wide, and only its own
    // harness's credentials supply it.
    assert!(workflow.vessels[0].credential_refs.is_empty());
    let alternatives = validate_account_access(&account_access(&resources), "flotilla", Some("flotilla"), &[], &workflow, None)
        .await
        .expect("alternatives");
    let supplied = alternatives.iter().map(|alternative| {
        let credentials = alternative.candidates.keys().map(|name| name.0.to_string()).collect::<Vec<_>>();
        (alternative.requester.vessel.as_str(), credentials)
    });
    let expected = [("claude", vec!["claude-max".to_string()]), ("codex", vec!["codex-a".to_string()])];
    assert_eq!(supplied.collect::<Vec<_>>(), expected);
    assert!(workflow.vessels[1].credential_refs.is_empty());
    assert!(workflow.vessels[1].credential_scopes.is_empty());
    create_docker_placement(&resources, "docker-claude", "host-a", BTreeSet::from(["claude-max".to_string()])).await;
    let placement = resources.keyed::<FulfilmentKind>().get("flotilla", "docker-claude").await.expect("get placement");
    validate_workflow_credentials(&*resources.listed::<ResourceHost>(), "flotilla", &workflow, Some(&placement))
        .await
        .expect("codex vessel admits without the Claude credential");
    // The regression scenario: the placement holds no Claude credential at all.
    let mut codex_only = workflow.clone();
    codex_only.vessels.remove(0);
    create_docker_placement(&resources, "docker-codex", "host-b", BTreeSet::new()).await;
    let bare = resources.keyed::<FulfilmentKind>().get("flotilla", "docker-codex").await.expect("get placement");
    validate_workflow_credentials(&*resources.listed::<ResourceHost>(), "flotilla", &codex_only, Some(&bare))
        .await
        .expect("codex vessel admits on a placement without the Claude credential");
}

#[tokio::test(start_paused = true)]
async fn docker_placement_selects_credentials_for_the_effective_contained_stance() {
    let resources = EngineReads::open("root-a");
    resources
        .keyed::<CredentialSpec>()
        .create(
            "flotilla",
            &test_meta("github-crew-pr"),
            CredentialSpecSpec {
                consumer: CredentialConsumer::Gh,
                source: CredentialSource::Env { name: "GITHUB_TOKEN".into() },
                lifecycle: CredentialLifecycle::Static,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("create GitHub credential declaration");
    resources
        .keyed::<CredentialGrant>()
        .create(
            "flotilla",
            &test_meta("github-contained"),
            CredentialGrantSpec::builder()
                .selector(CredentialGrantSelector::builder().projects(BTreeSet::from(["flotilla".to_string()])).build())
                .credentials(BTreeSet::from(["github-crew-pr".to_string()]))
                .build(),
        )
        .await
        .expect("create contained GitHub grant");
    create_docker_placement(&resources, "docker-crew", "host-a", BTreeSet::from(["github-crew-pr".to_string()])).await;
    let placement = resources.keyed::<FulfilmentKind>().get("flotilla", "docker-crew").await.expect("get Docker placement");
    let mut workflow = WorkflowTemplateSpec::builder()
        .vessels(vec![VesselRequirement::builder().name("work".to_string()).crew(Vec::new()).build()])
        .build();

    resolve_workflow_credentials(&account_access(&resources), "flotilla", Some("flotilla"), &[], &mut workflow, GithubAccess::AsGranted)
        .await
        .expect("resolve credentials against effective stance");

    assert_eq!(workflow.vessels[0].credential_refs, BTreeSet::from(["github-crew-pr".to_string()]));
    validate_workflow_credentials(&*resources.listed::<ResourceHost>(), "flotilla", &workflow, Some(&placement))
        .await
        .expect("contained grant held by the placement admits dispatch");
}

#[tokio::test(start_paused = true)]
async fn project_grant_entitlement_is_independent_of_vessel_stance() {
    let resources = EngineReads::open("root-a");
    resources
        .keyed::<CredentialSpec>()
        .create(
            "flotilla",
            &test_meta("github-crew-pr"),
            CredentialSpecSpec {
                consumer: CredentialConsumer::Gh,
                source: CredentialSource::Env { name: "GITHUB_TOKEN".into() },
                lifecycle: CredentialLifecycle::Static,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("create GitHub credential declaration");
    let workflow = WorkflowTemplateSpec::builder()
        .vessels(vec![VesselRequirement::builder().name("work".to_string()).crew(Vec::new()).build()])
        .build();

    resources
        .keyed::<CredentialGrant>()
        .create(
            "flotilla",
            &test_meta("github-project"),
            CredentialGrantSpec::builder()
                .selector(CredentialGrantSelector::builder().projects(BTreeSet::from(["flotilla".to_string()])).build())
                .credentials(BTreeSet::from(["github-crew-pr".to_string()]))
                .build(),
        )
        .await
        .expect("create project grant");

    let mut host_direct = workflow.clone();

    resolve_workflow_credentials(&account_access(&resources), "flotilla", Some("flotilla"), &[], &mut host_direct, GithubAccess::AsGranted)
        .await
        .expect("resolve host-direct grant");

    let mut contained = workflow;
    resolve_workflow_credentials(&account_access(&resources), "flotilla", Some("flotilla"), &[], &mut contained, GithubAccess::AsGranted)
        .await
        .expect("resolve contained grant");
    assert_eq!(host_direct.vessels[0].credential_refs, BTreeSet::from(["github-crew-pr".to_string()]));
    assert_eq!(host_direct.vessels[0].credential_refs, contained.vessels[0].credential_refs);
}

#[tokio::test(start_paused = true)]
async fn remote_placement_uses_replicated_host_capabilities() {
    let resources = EngineReads::open("kiwi-root");
    let now = flotilla_resources::clock::now();
    // Feta's daemon reports its own Host at its home; kiwi hears it.
    let feta = resources.other_home("feta-root");
    feta.host(
        "feta-host",
        &HostSpec { display_name: "feta".to_string(), connection: Default::default(), ..HostSpec::default() },
        Some(&HostStatus {
            capabilities: [(
                flotilla_resources::HELD_CREDENTIALS_CAPABILITY.to_string(),
                serde_json::json!(BTreeSet::from(["claude-max".to_string()])),
            )]
            .into_iter()
            .collect(),
            heartbeat_at: Some(now - chrono::Duration::seconds(1)),
            ready: true,
            daemon_generation: Some("fresh-feta-generation".to_string()),
            daemon_started_at: Some(now - chrono::Duration::minutes(1)),
            ..HostStatus::default()
        }),
    )
    .await;
    resources.receive(&feta);

    let sources = resources.listed::<ResourceHost>().listed("flotilla").await.expect("list host sources");
    assert_eq!(sources.len(), 1, "a Host should have only its home-authored source");

    let placement = resources
        .keyed::<FulfilmentKind>()
        .create(
            "flotilla",
            &test_meta("feta-docker"),
            FulfilmentKindSpec::builder()
                .host_ref("feta-host".to_string())
                .pool("fake-terminals".to_string())
                .realisation(FulfilmentRealisation::DockerPerVessel {
                    image: Some(flotilla_resources::PlacementImageSource::Literal("crew:latest".to_string())),
                })
                .build(),
        )
        .await
        .expect("create feta placement");
    let mut workflow = WorkflowTemplateSpec::builder()
        .vessels(vec![VesselRequirement::builder().name("work".to_string()).crew(Vec::new()).build()])
        .build();
    workflow.vessels[0].credential_refs = BTreeSet::from(["claude-max".to_string()]);

    validate_workflow_credentials(&*resources.listed::<ResourceHost>(), "flotilla", &workflow, Some(&placement))
        .await
        .expect("kiwi-to-feta admission should use feta's fresh self-report");

    workflow.vessels[0].credential_refs.insert("github-crew-pr".to_string());
    let error = validate_workflow_credentials(&*resources.listed::<ResourceHost>(), "flotilla", &workflow, Some(&placement))
        .await
        .expect_err("a real missing credential should still refuse admission");
    assert_eq!(
        error,
        "workflow requires credential `github-crew-pr`, which placement `feta-docker` host `feta` generation `fresh-feta-generation` does not hold"
    );
}

#[tokio::test(start_paused = true)]
async fn trusted_claude_requires_and_accepts_a_project_selected_oauth_grant() {
    let resources = EngineReads::open("root-a");
    resources
        .keyed::<CredentialSpec>()
        .create(
            "flotilla",
            &test_meta("claude-max"),
            CredentialSpecSpec {
                consumer: CredentialConsumer::ClaudeOauth { account_email: "ops@example.com".into() },
                source: CredentialSource::Env { name: "CLAUDE_MAX_TOKEN".into() },
                lifecycle: CredentialLifecycle::Static,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("create Claude credential declaration");
    let workflow = WorkflowTemplateSpec::builder()
        .vessels(vec![VesselRequirement::builder()
            .name("work".to_string())
            .crew(vec![CrewSpec::builder()
                .role("coder".to_string())
                .source(CrewSource::Agent {
                    selector: Selector {
                        capability: "code".to_string(),
                        adapter: Some("claude-code".to_string()),
                        model: None,
                        shape: None,
                    },
                    prompt: None,
                    brief_template: None,
                })
                .build()])
            .build()])
        .build();

    // #3907: the requirement resolves through grants; with none, admission refuses.
    let error = validate_account_access(&account_access(&resources), "flotilla", Some("flotilla"), &[], &workflow, None)
        .await
        .expect_err("trusted Claude must not reach ambient login without delivered OAuth");
    assert_eq!(
        error,
        "agent adapter `claude-code` for role `coder` requires `claude:subscription`, but no CredentialGrant authorizes a credential that supplies it"
    );

    resources
        .keyed::<CredentialGrant>()
        .create(
            "flotilla",
            &test_meta("claude-max-trusted"),
            CredentialGrantSpec::builder()
                .selector(CredentialGrantSelector::builder().projects(BTreeSet::from(["flotilla".to_string()])).build())
                .credentials(BTreeSet::from(["claude-max".to_string()]))
                .build(),
        )
        .await
        .expect("create project-selected trusted Claude grant");
    let mut with_grant = workflow;
    resolve_workflow_credentials(&account_access(&resources), "flotilla", Some("flotilla"), &[], &mut with_grant, GithubAccess::AsGranted)
        .await
        .expect("resolve matching trusted Claude grant");
    assert!(with_grant.vessels[0].credential_refs.is_empty(), "a subscription credential is never vessel-wide");

    create_docker_placement(&resources, "host-claude", "host-a", BTreeSet::from(["claude-max".to_string()])).await;
    let placement = resources.keyed::<FulfilmentKind>().get("flotilla", "host-claude").await.expect("get placement");
    let expired_ambient = CredentialExpiry::builder().refresh_expires_at("2026-07-30T00:00:00Z".parse().expect("timestamp")).build();
    set_host_credential_expiry(
        &resources,
        "host-a",
        BTreeMap::from([(flotilla_resources::AMBIENT_CLAUDE_CREDENTIAL_SCOPE.to_string(), expired_ambient)]),
    )
    .await;
    validate_workflow_credentials(&*resources.listed::<ResourceHost>(), "flotilla", &with_grant, Some(&placement))
        .await
        .expect("delivered OAuth admits trusted Claude despite an expired ambient login");
    validate_account_access(&account_access(&resources), "flotilla", Some("flotilla"), &[], &with_grant, Some(&placement))
        .await
        .expect("delivered OAuth admits trusted Claude despite an expired ambient login");
}

#[tokio::test(start_paused = true)]
async fn dispatch_against_an_expired_credential_is_refused_with_the_credential_and_host_named() {
    let resources = EngineReads::open("root-a");
    resources
        .keyed::<CredentialSpec>()
        .create(
            "flotilla",
            &test_meta("claude-max"),
            CredentialSpecSpec {
                consumer: CredentialConsumer::ClaudeOauth { account_email: "ops@example.com".into() },
                source: CredentialSource::Env { name: "CLAUDE_MAX_TOKEN".into() },
                lifecycle: CredentialLifecycle::Static,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("create Claude credential declaration");
    let mut workflow = WorkflowTemplateSpec::builder()
        .vessels(vec![VesselRequirement::builder()
            .name("work".to_string())
            .crew(vec![CrewSpec::builder()
                .role("coder".to_string())
                .source(CrewSource::Agent {
                    selector: Selector {
                        capability: "code".to_string(),
                        adapter: Some("claude-code".to_string()),
                        model: None,
                        shape: None,
                    },
                    prompt: None,
                    brief_template: None,
                })
                .build()])
            .build()])
        .build();
    workflow.vessels[0].credential_refs = BTreeSet::from(["claude-max".to_string()]);
    create_docker_placement(&resources, "docker-claude", "host-a", BTreeSet::from(["claude-max".to_string()])).await;
    let placement = resources.keyed::<FulfilmentKind>().get("flotilla", "docker-claude").await.expect("get placement");

    let near_expiry = CredentialExpiry::builder().refresh_expires_at(flotilla_resources::clock::now() + chrono::Duration::days(3)).build();
    set_host_credential_expiry(&resources, "host-a", BTreeMap::from([("claude-max".to_string(), near_expiry)])).await;
    validate_workflow_credentials(&*resources.listed::<ResourceHost>(), "flotilla", &workflow, Some(&placement))
        .await
        .expect("near-expiry material still admits dispatch");

    let expired = CredentialExpiry::builder()
        .expires_at("2020-01-01T00:00:00Z".parse().expect("timestamp"))
        .refresh_expires_at("2020-02-01T00:00:00Z".parse().expect("timestamp"))
        .build();
    set_host_credential_expiry(&resources, "host-a", BTreeMap::from([("claude-max".to_string(), expired)])).await;
    let error = validate_workflow_credentials(&*resources.listed::<ResourceHost>(), "flotilla", &workflow, Some(&placement))
        .await
        .expect_err("expired credential must refuse dispatch");
    assert_eq!(error, "credential `claude-max` expired on host `host-a` on 2020-02-01 — refresh its material before dispatching");
}

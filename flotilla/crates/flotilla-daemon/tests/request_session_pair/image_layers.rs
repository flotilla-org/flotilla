use flotilla_resources::{
    image_build_name, image_build_records::ImageBuildRecords, single_agent_workflow_spec, FulfilmentGrant, FulfilmentRealisation,
    ImageDelivery, ImageLayer, ImageLayerSource, ImageLayerSpec, ImageLayerTier, PlacementImageSource, Project, ResourceObject,
};

use super::*;

fn layer(name: &str, tier: ImageLayerTier, provides: &[&str]) -> ImageLayerSpec {
    ImageLayerSpec::builder()
        .name(name.into())
        .version("1.0.0".into())
        .tier(tier)
        // Not stdlib: the shipped stdlib layers are built in (#3824 layer 2a); an installation
        // layer of a stdlib name takes its place.
        .source(ImageLayerSource::Installation)
        .maybe_from((tier == ImageLayerTier::Base).then(|| format!("ubuntu@sha256:{}", "a".repeat(64))))
        .fragment(format!("FROM ${{BASE}}\nRUN echo {name}\n"))
        .provides(provides.iter().map(|value| (*value).into()).collect())
        .probe("true".into())
        .build()
}

/// The composed image a convoy's vessel placement froze.
async fn frozen_image(reads: &ResourceReads, convoy: &ResourceObject<Convoy>) -> PlacementImageSource {
    let snapshot = flotilla_resources::vessel_placement_pin(convoy, "work")
        .map(|pin| pin.kind_ref)
        .unwrap_or_else(|| convoy.metadata.annotations[flotilla_resources::PLACEMENT_SNAPSHOT_ANNOTATION].clone());
    let kind = reads.keyed::<FulfilmentKind>().get("flotilla", &snapshot).await.expect("placement snapshot");
    let FulfilmentRealisation::DockerPerVessel { image } = kind.spec.realisation else {
        panic!("the composed kind freezes as a Docker kind: {:?}", kind.spec.realisation);
    };
    image.expect("admission freezes the composed image")
}

// Behaviour (ADR 0062): a composed policy resolves each vessel's image at
// admission on the placement host. ConvoyStart's `--need display:x11`
// resolves by provides lookup; two convoys and a ConvoyCreate whose leg
// declares the same need share ONE ImageBuild named by identity; an
// unresolvable need refuses routing with no convoy; the issuer authors nothing.
async fn composed_image_routing_row(issuer: usize, satisfiable: bool) {
    // The fake provider stands in for the external issue tracker. Both routing
    // and admission resolve the same source-qualified issue through real ports.
    let source = IssueSource { service: "https://github.com".into(), scope: "flotilla-org/flotilla".into() };
    let reference = IssueRef { source: source.clone(), id: "3397".into() };
    let mut hosts = Vec::new();
    // The daemons' homes, removed when the scenario ends.
    let mut config_dirs = Vec::new();
    for name in ["image-home", "image-issuer"] {
        let provider = Arc::new(flotilla_discovery_testkit::FakeIssueProvider::new());
        let mut issue = TestIssue::new("Triage label").id("3397").with_labels(vec!["needs:multi-host".into()]).build();
        issue.reference = reference.clone();
        provider.add_issues(vec![(reference.id.clone(), issue)]).await;
        let discovery = fake_discovery_with_provider_set(FakeDiscoveryProviders::new().with_issue_tracker(provider));
        let config_dir = tempfile::tempdir().unwrap();
        let config = test_config_store(config_dir.path().to_path_buf());
        config_dirs.push(config_dir);
        let daemon = InProcessDaemon::new(vec![], config, discovery, HostName::new(name)).await;
        // Composed with its engine, as the runtime composes a daemon: its convoys are the engine's
        // launches, read through its views (#3108).
        engine(&daemon);
        hosts.push(daemon);
    }
    // Each daemon reads its image builds on the engine it was composed with above (#3108).
    let engines: Vec<_> = hosts.iter().map(|host| engine(host.as_ref())).collect();
    let home = Arc::clone(&hosts[0]);
    seed_host_capacity(&home, 100 * 1024 * 1024 * 1024, 20 * 1024 * 1024 * 1024).await;
    home.set_local_placement_capabilities(&BTreeSet::from(["codex".into()]), &["cleat".into()]).await;
    let host_id = home.local_host_id().expect("home identity").to_string();
    let reads = home.resource_reads();
    let host = reads.keyed::<Host>().get("flotilla", &host_id).await.expect("host");
    let mut status = host.status.expect("status");
    status.description = Some(
        flotilla_protocol::HostSummary::builder()
            .environment_id(flotilla_protocol::EnvironmentId::new(&host_id))
            .node(flotilla_protocol::NodeInfo::new(flotilla_protocol::NodeId::new(&host_id), host_id.clone()))
            .system(flotilla_protocol::SystemInfo { arch: Some("x86_64".into()), ..Default::default() })
            .build(),
    );
    status.capabilities.insert("docker".into(), serde_json::json!(true));
    status.capabilities.insert("os".into(), serde_json::json!("linux"));
    reads.keyed::<Host>().set_status("flotilla", &host_id, &host.metadata.resource_version, &status).await.expect("Docker capacity");
    let kind = FulfilmentKindSpec::builder()
        .host_ref(host_id.clone())
        .pool("cleat".into())
        .grants(BTreeSet::from([FulfilmentGrant::platform("linux".into()), FulfilmentGrant::network("scoped".into())]))
        .realisation(FulfilmentRealisation::DockerPerVessel { image: None })
        .build();
    reads
        .keyed::<FulfilmentKind>()
        .create("flotilla", &InputMeta::builder().name("composed-docker".into()).build(), kind)
        .await
        .expect("kind");
    let catalogue = [
        layer("base-ubuntu-24.04", ImageLayerTier::Base, &["os:ubuntu"]),
        layer("display-x11", ImageLayerTier::Shared, &["display:x11"]),
        layer("crew-utilities", ImageLayerTier::AgentRuntime, &["crew:utilities"]),
        layer("harness-codex", ImageLayerTier::AgentRuntime, &["harness:codex", "harness:codex@0.160.0"]),
        layer("harness-claude", ImageLayerTier::AgentRuntime, &["harness:claude"]),
    ];
    for spec in &catalogue {
        reads
            .keyed::<ImageLayer>()
            .apply("flotilla", ApplyMeta::named(spec.resource_name()), spec.clone().into())
            .await
            .expect("layer definition");
    }
    // Two legs: the first resolves, the second needs a capability nobody
    // provides; admission must refuse without leaving the first's build.
    let mut two_legs = single_agent_workflow_spec();
    let mut demo = two_legs.vessels[0].clone();
    demo.name = "demo".into();
    demo.crew[0].role = "demo".into();
    demo.needs = BTreeSet::from(["display:missing".parse().expect("leg need")]);
    two_legs.vessels.push(demo);
    reads
        .keyed::<WorkflowTemplate>()
        .create("flotilla", &InputMeta::builder().name("two-legs".into()).build(), two_legs)
        .await
        .expect("two-leg workflow");
    let mut display_workflow = single_agent_workflow_spec();
    display_workflow.vessels[0].needs = BTreeSet::from(["display:x11".parse().expect("leg need")]);
    reads
        .keyed::<WorkflowTemplate>()
        .create("flotilla", &InputMeta::builder().name("display-workflow".into()).build(), display_workflow)
        .await
        .expect("leg-need workflow");
    // The project is defined at the home alone, so the home admits its convoys.
    {
        let host = &home;
        seed_trusted_remote_convoy_project(host, "flotilla").await;
        let projects = host.resource_reads().keyed::<Project>();
        let mut project = projects.get("flotilla", "flotilla").await.unwrap();
        let mut binding = flotilla_resources::IssueSourceBindingSpec::from(source.clone());
        binding.alias = Some("flotilla".into());
        project.spec.issue_source_bindings = vec![binding];
        projects
            .update("flotilla", &InputMeta::builder().name("flotilla".into()).build(), &project.metadata.resource_version, project.spec)
            .await
            .unwrap();
    }
    let mesh = spawn_in_memory_request_mesh(hosts).await.expect("mesh");
    let issuing = Arc::clone(&mesh.hosts[issuer]);
    eventually(Duration::from_secs(5), Duration::from_millis(10), "image catalogue and placement replicate", || async {
        let issuer = mesh.hosts[issuer].resource_reads();
        let mut replicated = issuer.keyed::<Host>().get_read("flotilla", &host_id).await.is_ok()
            && issuer.keyed::<FulfilmentKind>().get_read("flotilla", "composed-docker").await.is_ok();
        for spec in &catalogue {
            replicated &= issuer.keyed::<ImageLayer>().get("flotilla", &spec.resource_name()).await.is_ok();
        }
        replicated && project_copies(&issuing).await == 1
    })
    .await;
    let need = if satisfiable { "display:x11" } else { "display:missing" };
    let start = |name: &str| CommandAction::ConvoyStart {
        intent: Box::new(
            ConvoyStartIntent::builder()
                .project_ref("flotilla".into())
                .name(name.into())
                .branch(format!("test/{name}"))
                .needs(vec![need.into()])
                .issues(vec![flotilla_protocol::IssueSelector::Reference(reference.clone())])
                .auto_attach(flotilla_protocol::ConvoyAutoAttach::Never)
                .build(),
        ),
    };
    let target = mesh.hosts[issuer].resolve_command_target(&start("composed-work"), None).await;
    // Admission, and its placement, run at the project's home.
    assert_eq!(
        target.expect("route to the project's home").host,
        if issuer == 0 { TargetHost::Local } else { TargetHost::Node(home.node_id().clone()) }
    );
    if !satisfiable {
        let mut events = mesh.hosts[issuer].subscribe();
        let command_id = mesh.clients[issuer]
            .execute(Command::builder().action(start("composed-work")).build())
            .await
            .expect("dispatch composed admission");
        let result = await_command_result(&mut events, command_id).await;
        let CommandValue::Error { message } = result else { panic!("an unresolvable need refuses admission: {result:?}") };
        assert!(message.contains("unresolvable image need `display:missing`"), "{message}");
        for (host, engine) in mesh.hosts.iter().zip(&engines) {
            assert!(host.resource_reads().listed::<Convoy>().local("flotilla").await.expect("convoys").is_empty());
            assert!(engine.image_builds.demands().is_empty());
        }
        return;
    }
    let mut events = mesh.hosts[issuer].subscribe();
    let command_id =
        mesh.clients[issuer].execute(Command::builder().action(start("composed-work")).build()).await.expect("dispatch composed admission");
    let result = await_command_result(&mut events, command_id).await;
    let CommandValue::ConvoyStarted { warnings, .. } = result else { panic!("{result:?}") };
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("3397") && warnings[0].contains("needs:multi-host"), "{warnings:?}");
    let convoys = reads.listed::<Convoy>().local("flotilla").await.expect("convoys");
    assert_eq!(convoys.len(), 1);
    assert!(!convoys[0].metadata.annotations.contains_key("flotilla.work/frozen-image-layers"), "the retired annotation is never written");
    let PlacementImageSource::Built { identity, image_build_ref } = frozen_image(&reads, &convoys[0]).await else {
        panic!("composed placement freezes a Built source");
    };
    assert_eq!(image_build_ref, image_build_name(&identity, "amd64", &ImageDelivery::Local, &host_id));
    assert_eq!(
        engines[0].image_builds.demands(),
        std::slice::from_ref(&image_build_ref),
        "admission demands the identity's build before accepting the convoy"
    );
    let build = engines[0].image_builds.builds.demanded(&image_build_ref).expect("read demand").expect("demanded build");
    assert_eq!(
        build.layers.iter().map(|layer| layer.name.as_str()).collect::<Vec<_>>(),
        ["base-ubuntu-24.04", "display-x11", "crew-utilities", "harness-codex"]
    );
    assert_eq!((build.host_ref.as_str(), &build.delivery), (host_id.as_str(), &ImageDelivery::Local));

    let command_id = mesh.clients[issuer].execute(Command::builder().action(start("composed-work-second")).build()).await.expect("second");
    assert!(matches!(await_command_result(&mut events, command_id).await, CommandValue::ConvoyStarted { .. }));
    let convoys = reads.listed::<Convoy>().local("flotilla").await.expect("both admitted");
    assert_eq!(convoys.len(), 2);
    for convoy in &convoys {
        assert!(
            matches!(frozen_image(&reads, convoy).await, PlacementImageSource::Built { identity: ref other, .. } if *other == identity)
        );
    }
    assert_eq!(engines[0].image_builds.demands().len(), 1, "a shared build");

    // ConvoyCreate freezes the same composition: the leg's need matches the
    // dispatched need, so it reuses the identity's build.
    let mut create_events = mesh.hosts[0].subscribe();
    let create = CommandAction::ConvoyCreate {
        name: "created-composed-work".into(),
        workflow_ref: "display-workflow".into(),
        inputs: Vec::new(),
        r#ref: Some("test/created-composed-work".into()),
        project_ref: "flotilla".into(),
        placement_policy: Some("composed-docker".into()),
        adopted_checkout: None,
    };
    let command_id = mesh.clients[0].execute(Command::builder().action(create).build()).await.expect("create admission");
    let result = await_command_result(&mut create_events, command_id).await;
    assert!(matches!(result, CommandValue::ConvoyCreated { .. }), "{result:?}");
    let created = reads
        .listed::<Convoy>()
        .local("flotilla")
        .await
        .expect("created convoy")
        .into_iter()
        .find(|convoy| convoy.spec.role == "created-composed-work")
        .expect("created role");
    assert_eq!(frozen_image(&reads, &created).await, PlacementImageSource::Built { identity, image_build_ref });
    assert_eq!(engines[0].image_builds.demands().len(), 1, "a shared create build");

    // Refusal atomicity: admission resolves every vessel before creating any
    // build, so a refused second leg leaves no build for the first.
    let mut two_leg_events = mesh.hosts[0].subscribe();
    let two_legs = CommandAction::ConvoyStart {
        intent: Box::new(
            ConvoyStartIntent::builder()
                .project_ref("flotilla".into())
                .name("two-legs".into())
                .branch("test/two-legs".into())
                .workflow_ref("two-legs".into())
                .auto_attach(flotilla_protocol::ConvoyAutoAttach::Never)
                .build(),
        ),
    };
    let command_id = mesh.hosts[0].execute(Command::builder().action(two_legs).build()).await.expect("two-leg admission");
    let result = await_command_result(&mut two_leg_events, command_id).await;
    assert!(matches!(result, CommandValue::Error { ref message } if message.contains("display:missing")), "{result:?}");
    assert_eq!(engines[0].image_builds.demands().len(), 1, "no orphan builds");

    assert!(engines[1].image_builds.demands().is_empty(), "the issuer demands no build");
    assert!(mesh.hosts[1].resource_reads().listed::<Convoy>().local("flotilla").await.expect("issuer authored convoys").is_empty());
}

const COMPOSED_IMAGE_ROWS: [(usize, bool); 4] = [(1, true), (0, true), (1, false), (0, false)];

#[tokio::test]
async fn composed_image_routing_pinned_rows() {
    for (issuer, satisfiable) in COMPOSED_IMAGE_ROWS {
        composed_image_routing_row(issuer, satisfiable).await;
    }
}

// Both issuer locations and resolvable/unresolvable dispatched needs, again on
// a paused clock. The four rows are the whole domain, so enumerate them.
#[test]
fn composed_image_routing_rows_on_a_paused_clock() {
    for (issuer, satisfiable) in COMPOSED_IMAGE_ROWS {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .expect("runtime")
            .block_on(composed_image_routing_row(issuer, satisfiable));
    }
}

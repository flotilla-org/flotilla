use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use flotilla_config::ConfigStore;
use flotilla_environment::environment::{
    EnvironmentHandle, EnvironmentProvider, EnvironmentProvisionError, PrepareOpts, PreparedEnvironment, ProvisionOpts,
};
use flotilla_protocol::{
    provider::{EnvironmentClass, ProviderAdvertisement, ProviderKind, ProviderReadiness, PublicationId, Room, RoomAsk},
    EnvironmentId, HostName, PlacementDecision,
};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    CapabilityNeed, CloudSandboxSize, ConvoySpec, EnvironmentSpec, FulfilmentFacts, FulfilmentGrant, FulfilmentKind, FulfilmentKindSpec,
    FulfilmentRealisation, HarnessFacts, Host as ResourceHost, HostSpec, HostStatus, InputMeta, PlacementImageSource, VesselRequirement,
    WorkflowTemplateSpec,
};

use super::support::{create_docker_placement, held, host_direct_kind, put_host, read_host, test_meta};
use crate::in_process::{InProcessDaemon, ServedProviders};
use crate::testkits::discovery::fake_discovery;
use flotilla_admission::{convoy_admission::PlacementResolution, support::placement_target_host};

#[tokio::test(start_paused = true)]
async fn capability_admission_resolves_display_name_kind_and_policy_host_refs() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"canonical-admission-test\"\n").expect("daemon config");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("udder"))
            .await;
    let resources = daemon.resource_reads();
    let host_id = daemon.local_host_id().expect("host id").to_string();
    let hosts = resources.listed::<ResourceHost>();
    let host = hosts
        .create(
            "flotilla",
            &test_meta(&host_id),
            HostSpec { display_name: "udder".into(), connection: Default::default(), ..HostSpec::default() },
        )
        .await
        .expect("host");
    hosts
        .set_status(
            "flotilla",
            &host_id,
            &host.metadata.resource_version,
            &HostStatus {
                capabilities: [(
                    flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(),
                    serde_json::json!(flotilla_discovery_testkit::environment::ready_placement_advertisements()),
                )]
                .into_iter()
                .collect(),
                heartbeat_at: Some(flotilla_resources::clock::now()),
                ready: true,
                fulfilment_facts: BTreeMap::from([(
                    "udder-kind".into(),
                    FulfilmentFacts { gui_session_logged_in: true, observed_at: flotilla_resources::clock::now(), ..Default::default() },
                )]),
                ..Default::default()
            },
        )
        .await
        .expect("host facts");
    for name in ["collision-a", "collision-b"] {
        let spec = HostSpec { display_name: "collision".into(), connection: Default::default(), ..HostSpec::default() };
        put_host(&daemon, name, &spec, &HostStatus::default()).await;
    }
    resources
        .keyed::<FulfilmentKind>()
        .create(
            "flotilla",
            &test_meta("a-collision"),
            FulfilmentKindSpec::builder()
                .host_ref("collision".to_string())
                .pool("fake-terminals".to_string())
                .grants(BTreeSet::from([FulfilmentGrant::gui_session()]))
                .realisation(FulfilmentRealisation::HostDirect)
                .build(),
        )
        .await
        .expect("ambiguous kind");
    resources
        .keyed::<FulfilmentKind>()
        .create(
            "flotilla",
            &test_meta("udder-kind"),
            FulfilmentKindSpec::builder()
                .host_ref("udder".to_string())
                .pool("fake-terminals".to_string())
                .grants(BTreeSet::from([FulfilmentGrant::gui_session()]))
                .realisation(FulfilmentRealisation::HostDirect)
                .build(),
        )
        .await
        .expect("legacy kind");

    let (placement, _) = daemon
        .admission
        .resolve_capability_placement(
            "flotilla",
            "project",
            &[],
            &WorkflowTemplateSpec::builder().vessels(Vec::new()).build(),
            &BTreeSet::from([CapabilityNeed::GuiSession]),
            &flotilla_protocol::ConvoyStartIntent::builder().project_ref("project".to_string()).build(),
        )
        .await
        .expect("display-name kind should admit");
    let allocation = placement.allocation.expect("allocation");
    assert_eq!(allocation.candidates[0].host, host_id);
    assert!(allocation.candidates[0].host_ready);
}

#[tokio::test(start_paused = true)]
async fn fulfilment_list_joins_host_facts_and_fleet_health_shows_local_kinds() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"fulfilment-join\"\n").expect("daemon config");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("local-host"))
            .await;
    let resources = daemon.resource_reads();
    super::test_engine(&daemon);
    let host_id = daemon.local_host_id().expect("local host ID").to_string();
    let kinds = resources.listed::<FulfilmentKind>();
    for (name, host_ref) in [("local-kind", host_id.as_str()), ("unmatched-kind", "absent-host")] {
        kinds
            .create(
                "flotilla",
                &test_meta(name),
                FulfilmentKindSpec::builder()
                    .host_ref(host_ref.to_string())
                    .pool("cleat".to_string())
                    .grants(BTreeSet::from([FulfilmentGrant::platform("linux".to_string())]))
                    .realisation(FulfilmentRealisation::HostDirect)
                    .build(),
            )
            .await
            .expect("create kind");
    }
    let before = daemon.read_projections().fulfilment_list(&daemon.provisioning_namespace().await).await.expect("list before heartbeat");
    assert_eq!(before.kinds.len(), 2);
    assert!(before.kinds.iter().all(|kind| kind.harnesses.is_empty() && kind.gui_session_logged_in.is_none()));

    let hosts = resources.listed::<ResourceHost>();
    let host = hosts
        .create(
            "flotilla",
            &test_meta(&host_id),
            HostSpec { display_name: "local-host".to_string(), connection: Default::default(), ..HostSpec::default() },
        )
        .await
        .expect("create host");
    hosts
        .set_status(
            "flotilla",
            &host_id,
            &host.metadata.resource_version,
            &HostStatus {
                capabilities: [(
                    flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(),
                    serde_json::json!(flotilla_discovery_testkit::environment::ready_placement_advertisements()),
                )]
                .into_iter()
                .collect(),
                heartbeat_at: Some(flotilla_resources::clock::now()),
                ready: true,
                fulfilment_facts: BTreeMap::from([(
                    "local-kind".to_string(),
                    FulfilmentFacts {
                        harnesses: BTreeMap::from([(
                            "claude-code".to_string(),
                            HarnessFacts { version: "2.1.282".to_string(), ..Default::default() },
                        )]),
                        gui_session_logged_in: true,
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
        )
        .await
        .expect("publish facts");
    let listed = daemon.read_projections().fulfilment_list(&daemon.provisioning_namespace().await).await.expect("list facts");
    assert_eq!(listed.kinds.iter().find(|kind| kind.name == "local-kind").expect("local kind").harnesses["claude-code"].version, "2.1.282");
    assert!(listed.kinds.iter().find(|kind| kind.name == "unmatched-kind").expect("unmatched kind").harnesses.is_empty());
    let fleet = daemon.fleet_health_internal().await.expect("fleet health");
    let local = fleet.hosts.iter().find(|host| host.host == HostName::new("local-host")).expect("local host row");
    assert_eq!(local.fulfilments.len(), 1);
    assert_eq!(local.fulfilments[0].name, "local-kind");
    assert_eq!(local.fulfilments[0].gui_session_logged_in, Some(true));
}

#[tokio::test(start_paused = true)]
async fn resource_host_routing_refuses_unresolved_host_ref() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"local-host\"\n").expect("daemon config");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("local-host"))
            .await;

    let error = daemon
        .canonical_host_id_internal("flotilla", "unregistered-host-id")
        .await
        .expect_err("unknown host refs must not cross the canonical identity boundary");

    assert_eq!(error, "references unknown host `unregistered-host-id`");
}

#[tokio::test(start_paused = true)]
async fn self_targeted_admission_resolves_display_name_policy_to_live_local_host() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"local-host\"\n").expect("daemon config");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("local-host"))
            .await;
    let resources = daemon.resource_reads();
    let host_id = daemon.local_host_id().expect("local host identity").to_string();
    let hosts = resources.listed::<ResourceHost>();
    let local = hosts
        .create(
            "flotilla",
            &test_meta(&host_id),
            HostSpec { display_name: "local-host".to_string(), connection: Default::default(), ..HostSpec::default() },
        )
        .await
        .expect("authoritative local host");
    hosts
        .set_status(
            "flotilla",
            &host_id,
            &local.metadata.resource_version,
            &HostStatus {
                capabilities: [(
                    flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(),
                    serde_json::json!(flotilla_discovery_testkit::environment::ready_placement_advertisements()),
                )]
                .into_iter()
                .collect(),
                disk_free_bytes: Some(100 * 1024 * 1024 * 1024),
                admission_free_space_floor_bytes: Some(20 * 1024 * 1024 * 1024),
                ..HostStatus::default()
            },
        )
        .await
        .expect("publish live local capacity");
    let policy = host_direct_kind(&resources, "self-targeted", "local-host").await;

    let target = placement_target_host(&*resources.listed::<ResourceHost>(), "flotilla", &policy)
        .await
        .expect("resolve display-name host reference");
    assert_eq!(target.reference.as_str(), host_id);
}

#[tokio::test(start_paused = true)]
async fn capability_admission_places_on_ssh_hosts_only_when_pinned() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"ssh-host-owner\"\n").expect("daemon config");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("udder"))
            .await;
    let resources = daemon.resource_reads();
    put_host(
        &daemon,
        "ssh-host",
        &HostSpec {
            display_name: "beaufort".into(),
            connection: flotilla_resources::HostConnection::SshHost {
                owning_daemon: "ssh-host-owner".into(),
                destination: "crew@beaufort.example".into(),
            },
            ..HostSpec::default()
        },
        &HostStatus {
            capabilities: [(
                flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(),
                serde_json::json!(flotilla_discovery_testkit::environment::ready_placement_advertisements()),
            )]
            .into_iter()
            .collect(),
            heartbeat_at: Some(flotilla_resources::clock::now()),
            ready: true,
            fulfilment_facts: BTreeMap::from([(
                "host-direct-ssh-host".into(),
                FulfilmentFacts { observed_at: flotilla_resources::clock::now(), ..Default::default() },
            )]),
            ..Default::default()
        },
    )
    .await;
    resources
        .keyed::<FulfilmentKind>()
        .create(
            "flotilla",
            &test_meta("host-direct-ssh-host"),
            FulfilmentKindSpec::builder()
                .host_ref("ssh-host".to_string())
                .pool("cleat".to_string())
                .realisation(FulfilmentRealisation::HostDirect)
                .build(),
        )
        .await
        .expect("SSH host kind");
    let workflow = WorkflowTemplateSpec::builder().vessels(Vec::new()).build();
    let unpinned = flotilla_protocol::ConvoyStartIntent::builder().project_ref("project".to_string()).build();
    let pinned = flotilla_protocol::ConvoyStartIntent::builder()
        .project_ref("project".to_string())
        .placement_policy("host-direct-ssh-host".to_string())
        .build();

    let refused =
        match daemon.admission.resolve_capability_placement("flotilla", "project", &[], &workflow, &BTreeSet::new(), &unpinned).await {
            Ok((placement, _)) => {
                assert!(placement.selected.is_none(), "an unpinned convoy must not land on an SSH host");
                placement.refused_candidates.into_iter().map(|candidate| candidate.reason).collect::<Vec<_>>().join("\n")
            }
            Err(error) => error,
        };
    assert!(refused.contains("SSH host takes only convoys that pin its placement"), "{refused}");

    let (placement, _) = daemon
        .admission
        .resolve_capability_placement("flotilla", "project", &[], &workflow, &BTreeSet::new(), &pinned)
        .await
        .expect("a pinned convoy is admitted");
    assert_eq!(placement.selected.expect("pinned placement").metadata.name, "host-direct-ssh-host");

    // A harness delivered to no host must be installed on it.
    let mut unpinned_harness = flotilla_resources::single_agent_workflow_spec();
    let flotilla_resources::CrewSource::Agent { selector, .. } = &mut unpinned_harness.vessels[0].crew[0].source else {
        panic!("an agent")
    };
    selector.adapter = Some("installed-only".into());
    let refused = daemon
        .admission
        .resolve_capability_placement("flotilla", "project", &[], &unpinned_harness, &BTreeSet::new(), &pinned)
        .await
        .expect_err("pinning does not let an SSH host run an agent it lacks");
    assert!(refused.contains("agent adapter `installed-only`"), "{refused}");
}

// Health uses the event-maintained Aggregator projection, never Convoy bodies.
// Background watchers are excluded: this counts this request's reads only.
#[tokio::test(start_paused = true)]
async fn fleet_health_does_not_materialize_convoy_inventory() {
    use flotilla_store::load_metrics::measure;
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"health-cost\"\n").unwrap();
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("local-host"))
            .await;
    super::test_engine(&daemon);
    let remote = flotilla_engine_convoys_testkit::EngineHome::open("remote");
    for index in 0..320 {
        remote
            .admit(
                &format!("remote-{index}"),
                ConvoySpec::builder().workflow_ref("scratch".into()).project_ref("flotilla".into()).build(),
                flotilla_engine_convoys_testkit::single_agent("coder"),
            )
            .await;
    }
    flotilla_provisioning_testkit::replicate_home(remote.service(), "remote", &daemon.decided_store());
    for _ in 0..2 {
        let (response, reads) = measure(daemon.fleet_health_internal()).await;
        response.unwrap();
        for kind in ["Convoy", "Convoy port"] {
            let counts = reads.get(kind).copied().unwrap_or_default();
            assert_eq!((counts.keyed, counts.index, counts.whole_kind), (0, 0, 0), "health must not read Convoys: {reads:?}");
        }
    }
}

// Independent in-process daemon harnesses must not compete for the production
// process-wide eight-call admission budget. Hold nine real checks in-flight
// until every injected measurement has started, then release them together.
#[tokio::test(start_paused = true)]
async fn parallel_daemons_have_independent_free_space_probe_capacity() {
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    struct HeldSpaceProbe {
        entered: tokio::sync::mpsc::UnboundedSender<()>,
        gate: Arc<(Mutex<bool>, Condvar)>,
    }
    impl flotilla_provider_runtime::available_space::AvailableSpaceProbe for HeldSpaceProbe {
        fn measure(&self, _path: &std::path::Path) -> Option<u64> {
            self.entered.send(()).unwrap();
            let (lock, ready) = &*self.gate;
            let released = lock.lock().unwrap();
            // Bound cleanup even if a regression prevents all callers entering.
            let _guard = ready.wait_timeout_while(released, Duration::from_secs(10), |released| !*released).unwrap();
            Some(100 * 1024 * 1024 * 1024)
        }
    }

    let (entered, mut started) = tokio::sync::mpsc::unbounded_channel();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let mut daemons = Vec::new();
    let mut dirs = Vec::new();
    for index in 0..9 {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("daemon.toml"), format!("machine_id = \"probe-host-{index}\"\n")).unwrap();
        let mut discovery = if index % 2 == 0 {
            fake_discovery(false)
        } else {
            flotilla_discovery_testkit::fake_discovery_with_provider_set(Default::default())
        };
        discovery.available_space_probe = Arc::new(HeldSpaceProbe { entered: entered.clone(), gate: Arc::clone(&gate) });
        daemons.push(Arc::new(
            InProcessDaemon::new(
                Vec::new(),
                Arc::new(ConfigStore::with_base(temp.path())),
                discovery,
                HostName::new(format!("host-{index}")),
            )
            .await,
        ));
        dirs.push(temp);
    }
    // Cover both shared harness constructors.
    {
        let mut checks = tokio::task::JoinSet::new();
        for daemon in &daemons {
            let daemon = Arc::clone(daemon);
            checks.spawn(async move {
                daemon.admission.free_space_bytes().await.map(|bytes| {
                    assert_eq!(bytes, Some(100 * 1024 * 1024 * 1024));
                })
            });
        }
        let all_started = tokio::time::timeout(Duration::from_secs(4), async {
            for _ in 0..9 {
                started.recv().await.unwrap();
            }
        })
        .await;
        let (lock, ready) = &*gate;
        *lock.lock().unwrap() = true;
        ready.notify_all();
        let mut results = Vec::new();
        while let Some(result) = checks.join_next().await {
            results.push(result.unwrap());
        }
        assert!(all_started.is_ok(), "all nine independent probes must start: {results:?}");
        assert!(results.iter().all(Result::is_ok), "{results:?}");
    }
}

/// An SSH host, owned by `ssh-host-owner`, with its policy and
/// host-direct kind, optionally declaring a vessel cap (#3793).
async fn ssh_host(daemon: &InProcessDaemon, name: &str, max_vessels: Option<u32>) {
    let kind = format!("host-direct-{name}");
    put_host(
        daemon,
        name,
        &HostSpec {
            display_name: name.into(),
            connection: flotilla_resources::HostConnection::SshHost {
                owning_daemon: "ssh-host-owner".into(),
                destination: format!("crew@{name}.example"),
            },
            max_vessels,
            ..HostSpec::default()
        },
        &HostStatus {
            capabilities: [(
                flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(),
                serde_json::json!(flotilla_discovery_testkit::environment::ready_placement_advertisements()),
            )]
            .into_iter()
            .collect(),
            heartbeat_at: Some(flotilla_resources::clock::now()),
            ready: true,
            fulfilment_facts: BTreeMap::from([(
                kind.clone(),
                FulfilmentFacts { observed_at: flotilla_resources::clock::now(), ..Default::default() },
            )]),
            ..Default::default()
        },
    )
    .await;
    daemon
        .resource_reads()
        .keyed::<FulfilmentKind>()
        .create(
            "flotilla",
            &test_meta(&kind),
            FulfilmentKindSpec::builder()
                .host_ref(name.to_string())
                .pool("cleat".to_string())
                .realisation(FulfilmentRealisation::HostDirect)
                .build(),
        )
        .await
        .expect("SSH host kind");
}

async fn ssh_host_owner(temp: &tempfile::TempDir) -> Arc<InProcessDaemon> {
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"ssh-host-owner\"\n").expect("daemon config");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("udder"))
            .await;
    super::test_engine(&daemon);
    daemon
}

/// Admits convoy `name` on `daemon` with `decision`, as admission records it; returns the launch.
async fn admit_placed(daemon: &InProcessDaemon, name: &str, decision: PlacementDecision) -> String {
    let spec = ConvoySpec::builder().workflow_ref("missing".to_string()).project_ref("flotilla".to_string()).build();
    let mut convoy = flotilla_engine_convoys_testkit::convoy(name, spec, flotilla_engine_convoys_testkit::single_agent("coder"));
    convoy.admission_mut().expect("started").placement_decision = Some(decision);
    super::support::admit_convoy(daemon, convoy).await
}

// #3793 acceptance: three SSH hosts that each declare `max_vessels = 1`
// take unpinned convoys, one per host. A fourth is still admitted, onto a
// host its allocation records as full: the host's home holds its lease.
#[tokio::test(start_paused = true)]
async fn capped_ssh_hosts_spread_unpinned_convoys_and_admit_beyond_their_cap() {
    let temp = tempfile::tempdir().expect("tempdir");
    let daemon = ssh_host_owner(&temp).await;
    let resources = daemon.resource_reads();
    for name in ["b1", "b2", "b3"] {
        ssh_host(&daemon, name, Some(1)).await;
    }
    let workflow = WorkflowTemplateSpec::builder().vessels(Vec::new()).build();
    let unpinned = flotilla_protocol::ConvoyStartIntent::builder().project_ref("project".to_string()).build();
    let engine = super::test_engine(&daemon);
    let mut placed: Vec<(String, PlacementDecision)> = Vec::new();
    for index in 0..4 {
        if index == 3 {
            // The first three provision: their vessels, not their admissions,
            // now hold the slots.
            for (name, decision) in &placed {
                let vessel = engine.vessels.request(name, "work", decision.target_host.reference.as_str());
                engine.vessels.ready(&vessel, &format!("{name}-environment"));
            }
        }
        let (placement, _) = daemon
            .admission
            .resolve_capability_placement("flotilla", "project", &[], &workflow, &BTreeSet::new(), &unpinned)
            .await
            .expect("a capped SSH host takes an unpinned convoy");
        let selected = placement.selected.expect("unpinned placement");
        // Admission records the decision on the convoy it creates.
        let decision = PlacementDecision {
            provider_instance: None,
            provider_storage_host: None,
            provider_capture: None,
            minimal_alternatives: Vec::new(),
            escalation_reason: None,
            kind: selected.metadata.name.clone(),
            target_host: placement_target_host(&*resources.listed::<ResourceHost>(), "flotilla", &selected).await.expect("target host"),
            refused_candidates: placement.refused_candidates,
            viable_not_selected: placement.viable_not_selected,
            allocation: placement.allocation,
            provider_workspace_root: None,
        };
        let name = admit_placed(&daemon, &format!("convoy-{index}"), decision.clone()).await;
        placed.push((name, decision));
    }
    let hosts = placed.iter().map(|(_, decision)| decision.target_host.reference.to_string()).collect::<Vec<_>>();
    assert_eq!(hosts[..3].iter().collect::<BTreeSet<_>>().len(), 3, "the first three spread over three hosts: {hosts:?}");
    let allocation = placed[3].1.allocation.as_ref().expect("fourth allocation");
    let chosen = allocation.candidates.iter().find(|candidate| candidate.kind == allocation.chosen_kind).expect("chosen candidate");
    assert_eq!((chosen.free_vessel_slots, chosen.max_vessels, chosen.available), (Some(0), Some(1), false), "{allocation:?}");
}

/// What placing an unpinned convoy on `b1`, the only host, answers for its free slots, and the
/// vessel and convoy records read to say so.
async fn free_slots(daemon: &InProcessDaemon) -> (Option<u32>, [flotilla_store::load_metrics::KindReadCounts; 2]) {
    let workflow = WorkflowTemplateSpec::builder().vessels(Vec::new()).build();
    let unpinned = flotilla_protocol::ConvoyStartIntent::builder().project_ref("project".to_string()).build();
    let (placement, reads) = flotilla_store::load_metrics::measure(daemon.admission.resolve_capability_placement(
        "flotilla",
        "project",
        &[],
        &workflow,
        &BTreeSet::new(),
        &unpinned,
    ))
    .await;
    let allocation = placement.expect("the only host takes the convoy").0.allocation.expect("allocation");
    let host = allocation.candidates.iter().find(|candidate| candidate.kind == "host-direct-b1").expect("b1");
    (host.free_vessel_slots, ["Vessel", "Convoy"].map(|kind| reads[kind]))
}

/// The decision that places a convoy on `b1`.
fn placed_on_b1() -> PlacementDecision {
    PlacementDecision {
        provider_instance: None,
        provider_storage_host: None,
        provider_capture: None,
        minimal_alternatives: Vec::new(),
        escalation_reason: None,
        kind: "host-direct-b1".into(),
        target_host: flotilla_protocol::PlacementTargetHost {
            reference: flotilla_protocol::CanonicalHostId::resolved("b1".to_string()),
            display_name: "b1".into(),
        },
        refused_candidates: Vec::new(),
        viable_not_selected: Vec::new(),
        allocation: None,
        provider_workspace_root: None,
    }
}

// A vessel holds its slot until it is released, whether or not its convoy is over; one that was
// lost holds it while its convoy is live, as its work's next launch takes it, and no longer. What
// admission reads to say so does not grow with the vessels and convoys that ended.
#[tokio::test(start_paused = true)]
async fn admission_counts_the_slots_held_without_reading_ended_vessels() {
    use flotilla_resources::vessel_records::VesselStep;
    let temp = tempfile::tempdir().expect("tempdir");
    let daemon = ssh_host_owner(&temp).await;
    ssh_host(&daemon, "b1", Some(10)).await;
    let engine = super::test_engine(&daemon);
    let lost = || VesselStep::Lost { reason: "gone".into() };
    let admit = |name: String| {
        let daemon = Arc::clone(&daemon);
        async move { admit_placed(&daemon, &name, placed_on_b1()).await }
    };
    let launched = |convoy: &str| {
        let vessel = engine.vessels.request(convoy, "work", "b1");
        engine.vessels.ready(&vessel, &format!("{vessel}-environment"));
        vessel
    };
    // What still holds the ended convoy; one that nothing holds has retired when this answers. An
    // abandoned one retires some time after, and until then admission reads it.
    let end = |convoy: String| {
        let convoys = super::support::convoy_engine(&daemon);
        let convoy = held(&daemon.lifecycle_reads(), &convoy).launch;
        async move { convoys.delete(&convoy).await.expect("ended") }
    };
    assert_eq!(free_slots(&daemon).await.0, Some(10));

    admit("waiting".into()).await;
    assert_eq!(free_slots(&daemon).await.0, Some(9), "an admission holds a slot before its vessel is created");
    let running = admit("running".into()).await;
    let first = launched(&running);
    assert_eq!(free_slots(&daemon).await.0, Some(8));
    engine.vessels.step(&first, lost());
    assert_eq!(free_slots(&daemon).await.0, Some(8), "a live convoy's lost vessel holds its slot");
    launched(&running);
    assert_eq!(free_slots(&daemon).await.0, Some(8), "its next launch takes that slot, not another");
    let ending = admit("ending".into()).await;
    launched(&ending);
    assert!(!end(ending).await.is_empty(), "its vessel holds the convoy");
    assert_eq!(free_slots(&daemon).await.0, Some(7), "an ended convoy's vessel holds its slot until it is released");

    let mut reads = Vec::new();
    for ended in [2, 30] {
        for n in 0..ended {
            let convoy = admit(format!("ended-{ended}-{n}")).await;
            let vessel = launched(&convoy);
            engine.vessels.step(&vessel, if n % 2 == 0 { VesselStep::Released } else { lost() });
            assert_eq!(end(convoy).await, BTreeSet::new(), "nothing holds an ended vessel's convoy");
        }
        let (held, read) = free_slots(&daemon).await;
        assert_eq!(held, Some(7), "ended convoys' ended vessels hold nothing");
        reads.push(read);
    }
    let [few, many] = reads.try_into().expect("two counts");
    assert!(few.iter().all(|read| read.rows > 0 && read.whole_kind == 0), "the records read are counted: {few:?}");
    assert_eq!(many, few, "the records read do not grow with ended vessels");
}

// #3793: a host without `max_vessels` keeps the pin-only rule, even beside a
// capped host that takes the unpinned convoy.
#[tokio::test(start_paused = true)]
async fn uncapped_ssh_host_still_refuses_unpinned_convoys() {
    let temp = tempfile::tempdir().expect("tempdir");
    let daemon = ssh_host_owner(&temp).await;
    ssh_host(&daemon, "b1", Some(1)).await;
    ssh_host(&daemon, "b9", None).await;
    let workflow = WorkflowTemplateSpec::builder().vessels(Vec::new()).build();
    let unpinned = flotilla_protocol::ConvoyStartIntent::builder().project_ref("project".to_string()).build();
    let (placement, _) = daemon
        .admission
        .resolve_capability_placement("flotilla", "project", &[], &workflow, &BTreeSet::new(), &unpinned)
        .await
        .expect("the capped host takes the convoy");
    assert_eq!(placement.selected.expect("placement").metadata.name, "host-direct-b1");
    let refusal = placement.refused_candidates.iter().find(|refusal| refusal.kind == "host-direct-b9").expect("b9 refused");
    assert_eq!(refusal.reason, "SSH host takes only convoys that pin its placement");
}

// #3793: among otherwise equal hosts, placement prefers the one with the most
// free slots, so two convoys on two hosts of cap 2 land one on each.
#[tokio::test(start_paused = true)]
async fn placement_prefers_the_capped_host_with_most_free_slots() {
    let temp = tempfile::tempdir().expect("tempdir");
    let daemon = ssh_host_owner(&temp).await;
    let resources = daemon.resource_reads();
    ssh_host(&daemon, "b1", Some(2)).await;
    ssh_host(&daemon, "b2", Some(2)).await;
    let workflow = WorkflowTemplateSpec::builder().vessels(Vec::new()).build();
    let unpinned = flotilla_protocol::ConvoyStartIntent::builder().project_ref("project".to_string()).build();
    let mut hosts = Vec::new();
    for index in 0..2 {
        let (placement, _) = daemon
            .admission
            .resolve_capability_placement("flotilla", "project", &[], &workflow, &BTreeSet::new(), &unpinned)
            .await
            .expect("placement");
        let selected = placement.selected.expect("unpinned placement");
        let target_host = placement_target_host(&*resources.listed::<ResourceHost>(), "flotilla", &selected).await.expect("target host");
        hosts.push(target_host.reference.to_string());
        let decision = PlacementDecision {
            provider_instance: None,
            provider_storage_host: None,
            provider_capture: None,
            minimal_alternatives: Vec::new(),
            escalation_reason: None,
            kind: selected.metadata.name.clone(),
            target_host,
            refused_candidates: Vec::new(),
            viable_not_selected: Vec::new(),
            allocation: placement.allocation,
            provider_workspace_root: None,
        };
        admit_placed(&daemon, &format!("convoy-{index}"), decision).await;
    }
    assert_eq!(hosts, ["b1", "b2"], "the second convoy goes to the host with more free slots");
}

// #3793: a convoy waits until all its vessels on a host fit, so a host whose
// cap is smaller than the vessels it would hold is refused rather than left
// to wait forever.
#[tokio::test(start_paused = true)]
async fn capped_ssh_host_refuses_a_convoy_with_more_vessels_than_its_cap() {
    let temp = tempfile::tempdir().expect("tempdir");
    let daemon = ssh_host_owner(&temp).await;
    ssh_host(&daemon, "b1", Some(1)).await;
    let vessel = |name: &str| flotilla_resources::VesselRequirement::builder().name(name.to_string()).crew(Vec::new()).build();
    let workflow = WorkflowTemplateSpec::builder().vessels(vec![vessel("first"), vessel("second")]).build();
    let unpinned = flotilla_protocol::ConvoyStartIntent::builder().project_ref("project".to_string()).build();
    let refused = daemon
        .admission
        .resolve_capability_placement("flotilla", "project", &[], &workflow, &BTreeSet::new(), &unpinned)
        .await
        .expect_err("two vessels cannot fit a cap of one");
    assert!(refused.contains("convoy needs 2 vessels here, more than the host's cap of 1"), "{refused}");
}

/// A daemon host holding its Docker crew image, with the Docker kind derived
/// as feta's is, optionally declaring a Docker vessel cap (#4002).
async fn docker_host(daemon: &InProcessDaemon, name: &str, max_vessels: Option<u32>) {
    let kind = format!("docker-{name}");
    create_docker_placement(daemon, &kind, name, BTreeSet::new()).await;
    let host = read_host(daemon, name).await;
    let mut status = host.status.expect("Docker host status");
    status.capabilities.insert(flotilla_resources::IMAGE_DIGESTS_CAPABILITY.into(), serde_json::json!({"fixture-1": ["crew:latest"]}));
    put_host(daemon, name, &HostSpec { max_vessels, ..host.spec }, &status).await;
}

/// A capped SSH host box whose host-direct kind is derived as b1's is,
/// with or without the single-tenant declaration (#4002).
async fn dedicated_box(daemon: &InProcessDaemon, name: &str, max_vessels: u32, single_tenant: bool) {
    ssh_host(daemon, name, Some(max_vessels)).await;
    let host = read_host(daemon, name).await;
    put_host(daemon, name, &HostSpec { single_tenant, ..host.spec }, &host.status.expect("box status")).await;
    let kinds = daemon.resource_reads().listed::<FulfilmentKind>();
    let kind = kinds.get("flotilla", &format!("host-direct-{name}")).await.expect("box kind");
    kinds
        .update(
            "flotilla",
            &InputMeta::from(&kind.metadata),
            &kind.metadata.resource_version,
            FulfilmentKindSpec {
                grants: BTreeSet::from([
                    FulfilmentGrant::platform("linux".to_string()),
                    FulfilmentGrant::host_account_reach(),
                    FulfilmentGrant::network("host".to_string()),
                ]),
                ..kind.spec.clone()
            },
        )
        .await
        .expect("box grants");
}

/// Admit one convoy, pinned or not, and record its decision, as admission does. Returns the
/// launch and its decision.
async fn admit(daemon: &InProcessDaemon, resources: &ResourceReads, name: &str, pin: Option<&str>) -> (String, PlacementDecision) {
    let workflow = WorkflowTemplateSpec::builder().vessels(Vec::new()).build();
    let intent = flotilla_protocol::ConvoyStartIntent::builder()
        .project_ref("project".to_string())
        .maybe_placement_policy(pin.map(str::to_string))
        .build();
    let (placement, alternatives) = daemon
        .admission
        .resolve_capability_placement("flotilla", "project", &[], &workflow, &BTreeSet::new(), &intent)
        .await
        .expect("the convoy is admitted without escalation");
    let selected = placement.selected.expect("unpinned placement");
    let decision = PlacementDecision {
        provider_instance: None,
        provider_storage_host: None,
        provider_capture: None,
        minimal_alternatives: alternatives,
        escalation_reason: None,
        kind: selected.metadata.name.clone(),
        target_host: placement_target_host(&*resources.listed::<ResourceHost>(), "flotilla", &selected).await.expect("target host"),
        refused_candidates: placement.refused_candidates,
        viable_not_selected: placement.viable_not_selected,
        allocation: placement.allocation,
        provider_workspace_root: None,
    };
    (admit_placed(daemon, name, decision.clone()).await, decision)
}

fn allocation_candidate<'a>(decision: &'a PlacementDecision, kind: &str) -> &'a flotilla_protocol::FulfilmentAllocationCandidate {
    let allocation = decision.allocation.as_ref().expect("allocation");
    allocation.candidates.iter().find(|candidate| candidate.kind == kind).unwrap_or_else(|| panic!("{kind} in {allocation:?}"))
}

// #4002: a box declared single-tenant ranks as contained, so it is a minimal
// alternative beside the Docker kind. An undeclared box keeps its honest host
// reach and stays a strict superset.
#[tokio::test(start_paused = true)]
async fn declared_single_tenant_box_is_a_minimal_alternative_and_an_undeclared_one_is_not() {
    let temp = tempfile::tempdir().expect("tempdir");
    let daemon = ssh_host_owner(&temp).await;
    let resources = daemon.resource_reads();
    docker_host(&daemon, "feta", None).await;
    dedicated_box(&daemon, "b1", 1, true).await;
    dedicated_box(&daemon, "b2", 1, false).await;
    let (_, decision) = admit(&daemon, &resources, "convoy", None).await;
    let feta = allocation_candidate(&decision, "docker-feta");
    let declared = allocation_candidate(&decision, "host-direct-b1");
    let undeclared = allocation_candidate(&decision, "host-direct-b2");
    assert_eq!((feta.minimal, feta.single_tenant), (true, false));
    assert_eq!((declared.minimal, declared.single_tenant), (true, true));
    assert_eq!((undeclared.minimal, undeclared.single_tenant), (false, false));
    let kind = resources.keyed::<FulfilmentKind>().get("flotilla", "host-direct-b1").await.expect("b1 kind");
    assert!(kind.spec.grants.contains(&FulfilmentGrant::host_account_reach()), "the grants stay honest: {:?}", kind.spec.grants);
}

// #4002: at its cap, a capped Docker host overflows unpinned work to a
// single-tenant box with a free slot.
#[tokio::test(start_paused = true)]
async fn capped_docker_host_at_its_cap_overflows_to_a_box() {
    let temp = tempfile::tempdir().expect("tempdir");
    let daemon = ssh_host_owner(&temp).await;
    let resources = daemon.resource_reads();
    docker_host(&daemon, "feta", Some(1)).await;
    dedicated_box(&daemon, "b1", 1, true).await;
    // The first convoy fills feta's one slot.
    admit(&daemon, &resources, "first", Some("docker-feta")).await;
    let (_, second) = admit(&daemon, &resources, "second", None).await;
    assert_eq!(second.kind, "host-direct-b1");
    let feta = allocation_candidate(&second, "docker-feta");
    assert_eq!((feta.free_vessel_slots, feta.max_vessels, feta.available), (Some(0), Some(1), false));
}

// #4002: when every contained candidate is at its cap, the convoy is still
// admitted, as for a full SSH host: the host's home holds its lease.
#[tokio::test(start_paused = true)]
async fn all_candidates_full_still_admits_the_convoy() {
    let temp = tempfile::tempdir().expect("tempdir");
    let daemon = ssh_host_owner(&temp).await;
    let resources = daemon.resource_reads();
    docker_host(&daemon, "feta", Some(1)).await;
    dedicated_box(&daemon, "b1", 1, true).await;
    for (name, pin) in [("first", "docker-feta"), ("second", "host-direct-b1")] {
        admit(&daemon, &resources, name, Some(pin)).await;
    }
    let (launch, third) = admit(&daemon, &resources, "third", None).await;
    let allocation = third.allocation.as_ref().expect("allocation");
    assert!(allocation.candidates.iter().all(|candidate| !candidate.available), "{allocation:?}");
    assert_eq!(third.kind, "docker-feta", "equal candidates break ties by name");
    held(&daemon.lifecycle_reads(), &launch);
}

/// A drydock instance that says this of its room.
struct Saying(Room);

#[async_trait::async_trait]
impl EnvironmentProvider for Saying {
    flotilla_discovery_testkit::injected_environment_provider!();
    async fn room(&self, _: &RoomAsk) -> Room {
        self.0.clone()
    }
    async fn prepare(&self, _: &EnvironmentSpec, _: &PrepareOpts) -> Result<PreparedEnvironment, EnvironmentProvisionError> {
        unreachable!("admission makes nothing")
    }
    async fn provision(
        &self,
        _: EnvironmentId,
        _: &PreparedEnvironment,
        _: ProvisionOpts,
    ) -> Result<EnvironmentHandle, EnvironmentProvisionError> {
        unreachable!("admission makes nothing")
    }
    async fn list(&self) -> Result<Vec<EnvironmentHandle>, String> {
        Ok(Vec::new())
    }
    async fn destroy(&self, _: &str) -> Result<(), String> {
        unreachable!("admission made nothing")
    }
}

/// The drydock instances a host serves, by what each says of its room.
struct Served(BTreeMap<&'static str, Room>);

impl ServedProviders for Served {
    fn provider(&self, instance: &str) -> Option<Arc<dyn EnvironmentProvider>> {
        Some(Arc::new(Saying(self.0.get(instance)?.clone())))
    }
}

/// This daemon's host, capped at `max_vessels`, driving a drydockd whose instances say `rooms` of
/// their room, with a drydock kind for each.
async fn drydock_host(daemon: &InProcessDaemon, max_vessels: Option<u32>, rooms: &[(&'static str, Room)]) {
    let drydock = PublicationId { scope: "drydock:lab".into(), name: "drydock/api".into() };
    let advertised = rooms.iter().map(|(instance, _)| ProviderAdvertisement {
        instance: (*instance).into(),
        kind: Some(ProviderKind::new(EnvironmentClass::CloudSandbox, "reference")),
        capabilities: flotilla_discovery_testkit::environment::injected_capabilities(),
        readiness: ProviderReadiness::Ready,
        drydock: Some(drydock.clone()),
        ..Default::default()
    });
    let advertised = serde_json::json!(advertised.collect::<Vec<_>>());
    let status = HostStatus {
        capabilities: [(flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(), advertised)].into(),
        heartbeat_at: Some(flotilla_resources::clock::now()),
        ready: true,
        ..Default::default()
    };
    let host = daemon.local_host_id().expect("host id").to_string();
    put_host(daemon, &host, &HostSpec { display_name: "udder".into(), max_vessels, ..HostSpec::default() }, &status).await;
    for (instance, _) in rooms {
        let realisation = FulfilmentRealisation::Drydock {
            drydock: drydock.clone(),
            provider: (*instance).into(),
            image: Some(PlacementImageSource::Literal(format!("example.test/crew@sha256:{}", "a".repeat(64)))),
            size: CloudSandboxSize { cpus: 1, memory_bytes: 1 << 30, disk_bytes: None },
        };
        let kind = FulfilmentKindSpec::builder().host_ref(String::new()).pool("cleat".to_string()).realisation(realisation).build();
        daemon.resource_reads().keyed::<FulfilmentKind>().create("flotilla", &test_meta(instance), kind).await.expect("drydock kind");
    }
    daemon.install_served_providers(Arc::new(Served(rooms.iter().cloned().collect())));
}

/// Where a convoy of one vessel is placed, pinned to `pin` or not.
async fn place(daemon: &InProcessDaemon, pin: Option<&str>) -> Result<PlacementResolution, String> {
    let vessel = VesselRequirement::builder().name("work".to_string()).crew(Vec::new()).build();
    let workflow = WorkflowTemplateSpec::builder().vessels(vec![vessel]).build();
    let intent = flotilla_protocol::ConvoyStartIntent::builder()
        .project_ref("project".to_string())
        .maybe_placement_policy(pin.map(str::to_string))
        .build();
    let placed = daemon.admission.resolve_capability_placement("flotilla", "project", &[], &workflow, &BTreeSet::new(), &intent).await;
    placed.map(|(placement, _)| placement).map_err(|error| error.to_string())
}

// #6076: among drydock kinds, admission chooses one whose drydockd says it has room, before one that
// cannot tell, before one that is full for now, whatever the order of their names; one that could
// never take the vessel is refused. What the host's own cap leaves free does not enter it.
#[tokio::test(start_paused = true)]
async fn placement_asks_each_drydock_whether_it_has_room() {
    let full = ("a-full", Room::No { reason: "4 GiB free, 6 GiB asked".into(), lasting: false });
    let small = ("b-small", Room::No { reason: "2 GiB in all, 6 GiB asked".into(), lasting: true });
    let silent = ("c-silent", Room::Unknown { reason: "no quota".into() });
    let free = ("d-free", Room::Yes);
    for (rooms, chosen) in [
        (vec![full.clone(), small.clone(), silent.clone(), free], "d-free"),
        (vec![full.clone(), small.clone(), silent], "c-silent"),
        (vec![full, small], "a-full"),
    ] {
        let temp = tempfile::tempdir().expect("tempdir");
        let daemon = ssh_host_owner(&temp).await;
        drydock_host(&daemon, Some(0), &rooms).await;
        let placed = place(&daemon, None).await.expect("placed");
        assert_eq!(placed.selected.as_ref().expect("a kind").metadata.name, chosen);
        let refused = placed.refused_candidates.iter().map(|refused| (refused.kind.as_str(), refused.reason.as_str()));
        assert_eq!(refused.collect::<Vec<_>>(), [("b-small", "2 GiB in all, 6 GiB asked")]);
        let allocation = placed.allocation.as_ref().expect("allocation");
        assert!(allocation.candidates.iter().all(|kind| (kind.max_vessels, kind.free_vessel_slots) == (None, None)), "{allocation:?}");
        let passed = placed.viable_not_selected.iter().find(|other| other.kind == "a-full");
        assert_eq!(passed.is_some_and(|other| other.reason.ends_with("no room: 4 GiB free, 6 GiB asked")), chosen != "a-full");
        // Pinned, a full one is still taken, to wait for room; one that can never take it is not.
        place(&daemon, Some("a-full")).await.expect("a pin to a full drydock");
        let refused = place(&daemon, Some("b-small")).await.expect_err("a pin to one too small");
        assert!(refused.contains("2 GiB in all"), "{refused}");
    }
}

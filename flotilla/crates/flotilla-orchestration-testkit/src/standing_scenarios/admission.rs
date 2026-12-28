//! Admission scenarios using the shared daemon harness.

use super::*;
use flotilla_resources::convoy_notes::NotePatch;

pub async fn two_origins_admit_identical_placements_without_authorship_collision() {
    assert_independent_placement_snapshots(false).await;
    assert_independent_placement_snapshots(true).await;
}

pub async fn rebooted_standing_governor_admits_one_replacement_vessel_without_a_second_convoy() {
    use flotilla_admission::reconcilers::vessel_requests::VesselRequests;
    use flotilla_resources::vessel_records::{VesselRecords, VesselStep};

    let (daemon, _reads, clock, temp) = standing_fixture().await;
    daemon.standing_pass().await.expect("admit standing governor");
    let convoy_name = open_generation(&daemon).launch.name;
    // Admission froze the governor's workflow; its work's phases are derived from its launches.
    // The governor's work runs in its first launch, which a host reboot loses with its container.
    let requests = |daemon: &InProcessDaemon| {
        VesselRequests::new(
            std::sync::Arc::new(flotilla_admission::reconcilers::vessel_requests::EngineConvoyWorks::new(
                daemon.lifecycle_reads(),
                Default::default(),
            )),
            daemon.lifecycle_reads(),
            // The host the governor's work is placed on: the standing agent's.
            flotilla_protocol::CanonicalHostId::resolved("standing-agent-host"),
        )
    };
    let requested = requests(&daemon).sync_once(flotilla_resources::clock::now()).await.expect("launch the governor").requested;
    assert_eq!(requested.len(), 1, "one launch of the governor's work");
    let first = requested[0].clone();
    let vessels = &engine(&daemon).vessels;
    vessels.ready(&first, "env-governor");
    vessels.step(&first, VesselStep::Lost { reason: "Docker container stopped after host reboot".to_string() });
    assert!(daemon.lifecycle_reads().checkouts().and_then(|checkouts| checkouts.here()).expect("checkouts here").is_empty());
    drop(daemon);
    let restarted = start_daemon(temp.path(), "local", clock.clone()).await;

    // #2875: the replacement waits out the backoff from the loss, rather than relaunching at
    // every pass; then exactly one launch replaces it.
    let lost_at = engine(&restarted).vessels.vessels.get(&first, None).expect("read").expect("lost launch").since;
    let waiting = requests(&restarted).sync_once(lost_at + chrono::Duration::seconds(29)).await.expect("backing off");
    assert!(waiting.requested.is_empty(), "no replacement inside the backoff");
    let replaced = requests(&restarted).sync_once(lost_at + chrono::Duration::seconds(30)).await.expect("replace");
    assert_eq!(replaced.requested.len(), 1, "one replacement launch");
    assert_ne!(replaced.requested[0], first);
    let repeated = requests(&restarted).sync_once(lost_at + chrono::Duration::seconds(31)).await.expect("replacement held");
    assert!(repeated.requested.is_empty(), "the live replacement is kept");

    restarted.standing_pass().await.expect("the role remains steady after restart");
    assert_eq!(generations(&restarted).len(), 1);
    assert_ne!(generation(&restarted, &convoy_name).phase, ConvoyPhase::Failed);
}

pub async fn declaration_refusal_staleness_uses_the_daemon_clock_at_the_24_hour_boundary() {
    let (daemon, reads, clock, _temp) = standing_fixture().await;
    apply_resource_status_patch(
        &*reads.keyed::<Project>(),
        "flotilla",
        "standing-project",
        &flotilla_resources::ProjectStatusPatch::DeclarationRefused {
            condition: Some(flotilla_resources::DeclarationRefusedCondition {
                entry_path: "broken.md".into(),
                message: "invalid declaration".into(),
                since: clock.now(),
                observed_at: clock.now(),
            }),
        },
    )
    .await
    .expect("record refusal");
    let stale = || async {
        let reads = flotilla_projections::read_projections::ProjectionReads::live(&daemon.resource_reads());
        flotilla_projections::read_projections::ReadProjections::list_projects(&reads, "flotilla", daemon.clock().now())
            .await
            .expect("project list")
            .projects
            .into_iter()
            .find(|project| project.name == "standing-project")
            .expect("project")
            .declaration_stale
    };
    assert!(!stale().await);
    clock.advance(chrono::Duration::hours(24) - chrono::Duration::seconds(1));
    assert!(!stale().await);
    clock.advance(chrono::Duration::seconds(1));
    assert!(stale().await);
    assert!(daemon
        .fleet_list_internal()
        .await
        .expect("attention without a refresh")
        .declaration_attention
        .iter()
        .any(|row| row.message.ends_with("(stale)")));
}

pub async fn a_changed_declaration_is_shown_without_replacing_work() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    daemon.standing_pass().await.expect("admit initial configuration");
    let running = open_generation(&daemon).launch;
    assert!(running.changes().is_empty(), "it runs what is declared");
    assert_eq!(running.configuration(), Some(&declared_role().configuration), "its admission records what it was started with");

    let changed = declare_changed(&daemon, |configuration| configuration.escalation_reason = Some("needs a desk".into())).await;
    assert_eq!(changed, ["quartermaster@standing-project: its settings changed"]);
    let attentions = || async { daemon.fleet_list_internal().await.expect("public fleet listing").declaration_attention };
    for _ in 0..2 {
        daemon.standing_pass().await.expect("observe drift");
        let drifted = open_generation(&daemon).launch;
        assert_eq!(drifted.name, running.name, "running work must remain intact");
        assert_eq!(drifted.changes(), ["reason for its placement: was not set, now needs a desk"]);
        let told = attentions().await;
        assert_eq!(told.len(), 1, "one drift attention, not raised again: {told:?}");
        assert!(told[0].message.contains("Reason for its placement"), "{told:?}");
    }

    // The entry put back, nothing has drifted.
    declare_changed(&daemon, |_| {}).await;
    daemon.standing_pass().await.expect("the drift is over");
    assert!(attentions().await.is_empty());
}

pub async fn a_roll_applies_the_declared_settings_in_place() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    daemon.standing_pass().await.expect("initial admission");
    let running = open_generation(&daemon).launch.name;
    declare_changed(&daemon, |configuration| configuration.escalation_reason = Some("needs a desk".into())).await;
    let rolled = daemon.roll_standing(&running).await.expect("operator rolls the changed role");
    // The roll relaunches the crew in the role's one convoy (#4957).
    assert!(rolled.starts_with(&format!("quartermaster@standing-project relaunched convoy {running} in place as launch ")), "{rolled}");
    let convoy = open_generation(&daemon).launch;
    assert_eq!(convoy.name, running, "the role keeps its convoy");
    assert_eq!(convoy.wanted, None, "the convoy runs the declared configuration");
    let configuration = convoy.configuration().expect("its admission records what it runs");
    assert_eq!(configuration.escalation_reason.as_deref(), Some("needs a desk"));
    let again = daemon.roll_standing(&running).await.expect("a repeated roll changes nothing");
    assert!(again.contains("already runs its declared settings"), "{again}");
    assert!(open_attentions(&daemon).await.is_empty(), "attention cleared");
}

pub async fn drift_names_each_change_and_an_invalid_roll_keeps_the_running_convoy() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    daemon.standing_pass().await.expect("initial admission");
    let running = open_generation(&daemon).launch.name;
    declare_changed(&daemon, |configuration| {
        configuration.workflow_ref = "missing-workflow".into();
        configuration.placement_policy = Some("missing-policy".into());
        configuration.repositories.push(RepositoryKey("missing-repository".into()));
        configuration.agent_overrides = vec![flotilla_protocol::AgentOverride {
            capability: "governor".into(),
            adapter: Some("codex".into()),
            model: Some("new-model".into()),
            shape: None,
        }];
    })
    .await;
    daemon.standing_pass().await.expect("report drift while keeping running work");
    let changes = open_generation(&daemon).launch.changes().join("; ");
    for expected in ["repository added", "workflow", "placement", "agent for governor"] {
        assert!(changes.contains(expected), "missing {expected} in {changes:?}");
    }
    assert!(daemon.roll_standing(&running).await.is_err());
    assert_eq!(open_generation(&daemon).launch.name, running, "an invalid roll must not end current work");
    assert_eq!(generations(&daemon).len(), 1);
}

pub async fn standing_role_applies_agent_overrides_to_the_admitted_workflow_snapshot() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    declare_changed(&daemon, |configuration| {
        configuration.agent_overrides = vec![flotilla_protocol::AgentOverride {
            capability: "governor".to_string(),
            adapter: Some("codex".to_string()),
            model: Some("gpt-strong".to_string()),
            shape: None,
        }];
    })
    .await;

    let workflow = admitted_standing_workflow(&daemon).await;
    let CrewSource::Agent { selector, .. } = &workflow.vessels[0].crew[0].source else { panic!("governor must remain an agent") };
    assert_eq!(selector.adapter.as_deref(), Some("codex"));
    assert_eq!(selector.model.as_deref(), Some("gpt-strong"));
}

pub async fn standing_role_without_agent_overrides_preserves_the_workflow_selector() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;

    let workflow = admitted_standing_workflow(&daemon).await;
    let CrewSource::Agent { selector, .. } = &workflow.vessels[0].crew[0].source else { panic!("governor must remain an agent") };
    assert_eq!(selector.adapter.as_deref(), Some("codex"));
    assert_eq!(selector.model, None);
}

pub async fn a_role_opened_again_writes_a_new_brief_artifact() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    let writer = Arc::new(RecordingBriefArtifacts::default());
    daemon.set_brief_artifact_writer(writer.clone()).await;
    daemon.standing_pass().await.expect("initial admission");
    let first = open_generation(&daemon).launch.name;
    abandon_generation(&daemon, &first).await;
    daemon.roll_standing(&first).await.expect("open the role again");
    let second = open_generation(&daemon).launch.name;
    assert_ne!(first, second);
    let writes = writer.writes.lock().await;
    assert_eq!(writes.iter().map(|(convoy, _, _)| convoy.as_str()).collect::<Vec<_>>(), [first.as_str(), second.as_str()]);
    for (convoy, role, body) in writes.iter() {
        assert_eq!(role, "governor");
        assert!(String::from_utf8_lossy(body).contains(convoy));
        let admitted = generation(&daemon, convoy);
        assert!(admitted.launch.admission.as_ref().expect("started").brief_artifacts);
    }
}

pub async fn admission_rejects_agent_roles_reused_across_vessels_before_writing_briefs() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    let writer = Arc::new(RecordingBriefArtifacts::default());
    daemon.set_brief_artifact_writer(writer.clone()).await;
    let agent = || {
        CrewSpec::builder()
            .role("coder".to_string())
            .source(CrewSource::Agent { selector: Selector::for_capability("coding"), prompt: None, brief_template: None })
            .build()
    };
    let workflow = WorkflowTemplateSpec::builder()
        .vessels(vec![
            VesselRequirement::builder().name("implement".to_string()).crew(vec![agent()]).build(),
            VesselRequirement::builder().name("verify".to_string()).crew(vec![agent()]).build(),
        ])
        .build();
    let spec = ConvoySpec::builder().workflow_ref("workflow".to_string()).project_ref("flotilla".to_string()).build();
    let convoy = flotilla_engine_convoys_testkit::convoy("convoy-ambiguous", spec, flotilla_engine_convoys_testkit::single_agent("coder"));
    let error = daemon.admission().write_admission_briefs("flotilla", &convoy, &workflow).await.expect_err("duplicate role");
    assert!(error.contains("agent role `coder` occurs in vessels `implement` and `verify`"), "{error}");
    assert!(writer.writes.lock().await.is_empty(), "admission must not publish a partial set of briefs");
}

pub async fn a_replicated_placement_change_retries_a_refused_start() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    declare_changed(&daemon, |configuration| configuration.placement_policy = Some("remote-policy".into())).await;
    let refused_once = || async {
        daemon.standing_pass().await.expect_err("the start is refused");
        assert!(daemon.standing_pass().await.expect("nothing changed").is_empty(), "the refusal waits out its backoff");
    };
    refused_once().await;
    // The kind is declared at another root and arrives through its log, on a host this one has not
    // heard of.
    let mut spec = FulfilmentKindSpec::builder()
        .host_ref("other-host".to_string())
        .pool("fake-terminals".to_string())
        .realisation(FulfilmentRealisation::HostDirect)
        .build();
    other_home(&daemon, "other-root").kind("remote-policy", &spec).await;
    replicate_other_home(&daemon, "other-root");
    refused_once().await;
    spec.cost_class = flotilla_resources::FulfilmentCostClass::Metered;
    other_home(&daemon, "other-root").kind("remote-policy", &spec).await;
    replicate_other_home(&daemon, "other-root");
    refused_once().await;
}

pub async fn a_role_whose_project_is_gone_reports_it() {
    let (daemon, reads, _clock, _temp) = standing_fixture().await;
    reads.listed::<Project>().delete("flotilla", "standing-project").await.expect("remove its project");

    let error = daemon.standing_pass().await.expect_err("the role must remain visible");
    assert_eq!(error, "quartermaster@standing-project: Project/standing-project is absent");
    assert!(!open_generation(&daemon).launch.started());
}

pub async fn a_running_role_opens_no_other_convoy() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    daemon.standing_pass().await.expect("initial admission");
    let running = open_generation(&daemon).launch.name;
    assert!(declare_changed(&daemon, |_| {}).await.is_empty(), "the same set changes nothing");
    assert!(daemon.standing_pass().await.expect("its convoy runs").is_empty());
    assert_eq!(generations(&daemon).len(), 1);
    assert_eq!(open_generation(&daemon).launch.name, running);
}

/// An ordinary convoy open at a declared role's address, its project and role, becomes the role's
/// (#4958), and no other opens beside it. An ad hoc conversation is promoted to standing so.
pub async fn an_ordinary_convoy_at_the_address_is_adopted() {
    let (daemon, _reads, _clock, _temp) = standing_project_at("local", true, standing_epoch()).await;
    flotilla_engine_convoys_testkit::launch(
        &daemon.convoy_engine_path(),
        flotilla_engine_convoys_testkit::convoy(
            "foreign-generation",
            ConvoySpec::builder()
                .workflow_ref("quartermaster".to_string())
                .role("quartermaster".to_string())
                .generation(1)
                .project_ref("standing-project".to_string())
                .build(),
            flotilla_engine_convoys_testkit::single_agent("governor"),
        ),
    )
    .await;

    let foreign = open_generation(&daemon).launch.name;
    assert_eq!(declare_changed(&daemon, |_| {}).await, [format!("quartermaster@standing-project: adopting convoy {foreign}")]);
    let outcomes = daemon.standing_pass().await.expect("the role adopts the convoy at its address");
    assert!(outcomes.iter().any(|outcome| outcome.contains("adopted by standing role quartermaster@standing-project")), "{outcomes:?}");
    let convoy = open_generation(&daemon).launch;
    assert_eq!((convoy.name.as_str(), convoy.standing()), (foreign.as_str(), true), "no convoy opens beside it");
    assert!(daemon.standing_pass().await.expect("its convoy runs").is_empty(), "the role keeps it");

    // Ended, it stays ended like any other the role held.
    abandon_generation(&daemon, &foreign).await;
    assert!(declare_changed(&daemon, |_| {}).await.is_empty());
    assert!(generations(&daemon).iter().all(|convoy| convoy.is_over()));
}

pub async fn project_snapshot_refuses_conflicting_observed_default_branches() {
    let (daemon, reads, _clock, _temp) = standing_fixture().await;
    let repository_spec = RepositorySpec::remote("https://github.com/acme/cross-root").expect("repository spec");
    let repository_key = repository_spec.key();
    reads
        .listed::<Repository>()
        .create("flotilla", &test_meta(&repository_key.to_string()), repository_spec.clone())
        .await
        .expect("repository without a local status observation");
    // Root A's Repository and Project are homed there, and reach this daemon through its log.
    let root_a = other_home(&daemon, "root-a");
    root_a.repository(&repository_key.to_string(), &repository_spec).await;
    root_a
        .repository_status(
            &repository_key.to_string(),
            &RepositoryStatus { default_branch: Some("main".to_string()), ..Default::default() },
        )
        .await;
    root_a
        .project(
            "cross-root-project",
            &BTreeMap::new(),
            &BTreeMap::new(),
            &ProjectSpec::builder()
                .display_name("Cross Root Project".to_string())
                .repositories(vec![ProjectRepositorySpec {
                    charter_store: None,
                    repo: repository_key.clone(),
                    alias: None,
                    roles: BTreeSet::from([ProjectRepositoryRole::Code]),
                    subpath: None,
                    subpaths: Vec::new(),
                    default_branch: None,
                }])
                .build(),
        )
        .await;
    replicate_other_home(&daemon, "root-a");
    daemon.snapshot_project_repositories("flotilla", "cross-root-project", None).await.expect("one observed default branch");

    let root_c = other_home(&daemon, "root-c");
    root_c.repository(&repository_key.to_string(), &repository_spec).await;
    root_c
        .repository_status(
            &repository_key.to_string(),
            &RepositoryStatus { default_branch: Some("trunk".to_string()), ..Default::default() },
        )
        .await;
    replicate_other_home(&daemon, "root-c");

    let error = daemon
        .snapshot_project_repositories("flotilla", "cross-root-project", None)
        .await
        .expect_err("different observations must fail admission closed");
    assert!(error.contains("conflicting observed default branches"), "unexpected readiness error: {error}");
}

pub async fn an_abandoned_role_stays_ended_until_its_entry_changes() {
    let (daemon, _reads, clock, _temp) = standing_fixture().await;
    daemon.standing_pass().await.expect("initial admission");
    let first_ref = open_generation(&daemon).launch.name;
    let first = generation(&daemon, &first_ref);
    let workflow_snapshot_ref =
        first.launch.admission.as_ref().expect("started").workflow_template.clone().expect("workflow archive pointer");

    let principal = PrincipalRef::implicit_for_namespace("flotilla");
    daemon.crew().abandon(&first_ref, "operator requested replacement", Some(&principal)).await.expect("abandon generation");

    // This note stands for a reconcile that read the generation while it was still active and lost
    // the write race to the abandon command. A note at the convoy's home cannot resurrect it.
    let late = NotePatch::RecordBranchSubjectScan { at: clock.now() };
    flotilla_store::note_convoy(&daemon.convoy_engine_path(), daemon.lifecycle_reads().as_ref(), &first_ref, &late)
        .expect("stale reconcile write");

    // Git still declares it: it stays ended.
    assert!(declare_changed(&daemon, |_| {}).await.is_empty());
    assert!(daemon.standing_pass().await.expect("nothing to do").is_empty());
    assert!(generations(&daemon).iter().all(|convoy| convoy.is_over()));
    // Its changed entry opens it again.
    declare_changed(&daemon, |configuration| configuration.escalation_reason = Some("needs a desk".into())).await;
    daemon.standing_pass_with(&VerifiedDeadBacking).await.expect("start the role again");

    let abandoned = generation(&daemon, &first_ref);
    assert_eq!(abandoned.launch.launch, first.launch.launch);
    assert_eq!(abandoned.phase, ConvoyPhase::Abandoned);
    assert_eq!(abandoned.message(), Some("operator requested replacement"));
    assert_eq!(abandoned.launch.admission.as_ref().expect("started").workflow_template, Some(workflow_snapshot_ref));
    assert!(open_generation(&daemon).launch.launch > first.launch.launch);
}

pub async fn standing_role_does_not_capture_another_projects_bare_workflow_but_accepts_a_global_builtin() {
    let (daemon, reads, clock, _temp) = standing_fixture().await;
    let own_name = flotilla_charter::ops_entry::materialized_workflow_name("standing-project", "quartermaster");
    let own = reads.listed::<WorkflowTemplate>().get("flotilla", &own_name).await.expect("own workflow");
    reads.listed::<WorkflowTemplate>().delete("flotilla", &own_name).await.expect("remove own workflow");
    let repository_key = reads.listed::<Repository>().local("flotilla").await.expect("repositories")[0].spec.key();
    reads
        .listed::<WorkflowTemplate>()
        .apply(
            "flotilla",
            ApplyMeta::of(
                &InputMeta::builder()
                    .name("quartermaster".to_string())
                    .annotations(project_ops_stamps("other-project", &repository_key))
                    .build(),
            ),
            own.spec.clone(),
        )
        .await
        .expect("other project's workflow");

    let error = daemon.standing_pass().await.expect_err("cross-project bare name must not resolve");
    assert!(error.contains("workflow template quartermaster is materialized by another project"), "unexpected error: {error}");

    reads
        .listed::<WorkflowTemplate>()
        .apply("flotilla", ApplyMeta::of(&test_meta("quartermaster")), own.spec.clone())
        .await
        .expect("global builtin workflow");
    clock.advance(ChronoDuration::minutes(1));
    assert_eq!(
        daemon.standing_pass().await.expect("global workflow admits"),
        vec![format!("quartermaster@standing-project: started convoy {}", open_generation(&daemon).name())]
    );
}

// #2719: local standing presence inherits fleet shape, freezes it for explain,
// and delivers local charter prose and its source commit in the brief artifact.
pub async fn standing_presence_inherits_role_shape_and_delivers_charter_artifact() {
    use flotilla_resources::{FleetDesignation, FleetDesignationSpec, RoleDefinition};

    let (daemon, reads, _, _temp) = standing_fixture().await;
    let projects = reads.listed::<Project>();
    let fleet = ProjectSpec::builder()
        .display_name("Fleet".into())
        .role_definitions(BTreeMap::from([
            ("quartermaster".into(), RoleDefinition { workflow: Some("quartermaster".into()), ..Default::default() }),
            (
                "governor".into(),
                RoleDefinition {
                    agent: Some("codex".into()),
                    brief_template: Some("{% block operating_instructions %}Fleet governor template{% endblock %}".into()),
                    ..Default::default()
                },
            ),
        ]))
        .build();
    projects.apply("flotilla", ApplyMeta::of(&test_meta("fleet")), fleet.clone()).await.expect("fleet");
    reads
        .listed::<FleetDesignation>()
        .apply(
            "flotilla",
            ApplyMeta::of(&test_meta("fleet")),
            FleetDesignationSpec {
                fleet: None,
                project: "fleet".into(),
                image_cache: None,
                homes: vec!["0".repeat(64)],
                people: Vec::new(),
            },
        )
        .await
        .expect("fleet designation");
    let mut project = projects.get("flotilla", "standing-project").await.expect("project");
    project.spec.default_workflow_ref.clear();
    project.spec.charter_prose.insert("governor".into(), "Govern the child project from this delivered charter.".into());
    // Declared by its repository's charter at commit charter-2719: a declaration's origin is its
    // repository and that commit together.
    let mut meta = InputMeta::from(&project.metadata);
    let repository = project.spec.repositories[0].repo.to_string();
    meta.annotations.insert(flotilla_charter::project_declaration::BOOTSTRAP_REPOSITORY_ANNOTATION.into(), repository);
    meta.annotations.insert(flotilla_charter::project_declaration::BOOTSTRAP_COMMIT_ANNOTATION.into(), "charter-2719".into());
    projects.apply("flotilla", ApplyMeta::of(&meta), project.spec.clone()).await.expect("local charter");
    // Declared with no workflow of its own, it runs its role's.
    declare_changed(&daemon, |configuration| configuration.workflow_ref.clear()).await;
    let surface = daemon.resource_reads();
    let declared = surface.keyed::<Project>().get("flotilla", "standing-project").await.expect("project");
    let sources =
        flotilla_store::CascadeSources { projects: surface.keyed(), designations: surface.keyed(), crew_defaults: surface.queried() };
    let live = sources.cascade("flotilla", "standing-project", &declared.spec).await.expect("project explain");
    assert_eq!(live.settings["roles.governor.brief_template"].layer, "project:fleet");
    let writer = Arc::new(RecordingBriefArtifacts::default());
    daemon.set_brief_artifact_writer(writer.clone()).await;
    let frozen = admitted_standing_workflow(&daemon).await;
    let cascade = frozen.cascade.as_ref().expect("frozen defaults");
    assert_eq!(cascade.settings["roles.quartermaster.workflow"].layer, "project:fleet");
    let writes = writer.writes.lock().await;
    let (_, role, body) = &writes[0];
    assert_eq!(role, "governor");
    let rendered = String::from_utf8_lossy(body);
    assert!(rendered.contains("Fleet governor template"));
    assert!(rendered.contains("Govern the child project from this delivered charter."));
    assert!(rendered.contains("Charter revision: `charter-2719`"));
    let explanation = daemon.explain_convoy_internal(Some("flotilla"), &writes[0].0).await.expect("explain");
    assert_eq!(explanation.cascade.as_ref().expect("cascade")["charter_commit"], "charter-2719");
    project.spec.charter_prose.insert("governor".into(), "Later prose".into());
    projects.apply("flotilla", ApplyMeta::of(&meta), project.spec.clone()).await.expect("charter change");
    let explanation = daemon.explain_convoy_internal(Some("flotilla"), &writes[0].0).await.expect("frozen explain");
    assert_eq!(
        explanation.cascade.expect("frozen cascade")["charter"]["governor"],
        "Govern the child project from this delivered charter."
    );
}

// Admission's artifact address is convoy/role/subject, so duplicate agent roles
// across vessels must refuse before any write can replace another vessel's brief.
pub async fn admission_refuses_same_role_briefs_before_writing_any_artifact() {
    let (daemon, _, _, _temp) = standing_fixture().await;
    let writer = Arc::new(RecordingBriefArtifacts::default());
    daemon.set_brief_artifact_writer(writer.clone()).await;
    let mut workflow = flotilla_resources::single_agent_workflow_spec();
    let mut second = workflow.vessels[0].clone();
    second.name = "second".into();
    workflow.vessels.push(second);
    let spec = ConvoySpec::builder().workflow_ref("same-role".into()).project_ref("flotilla".into()).build();
    let convoy = flotilla_engine_convoys_testkit::convoy("same-role", spec, flotilla_engine_convoys_testkit::single_agent("coder"));
    let error = daemon.admission().write_admission_briefs("flotilla", &convoy, &workflow).await.expect_err("collision refused");
    assert!(error.contains("convoy-wide unique roles"));
    assert!(writer.writes.lock().await.is_empty(), "refusal is before all artifact writes");
}

/// Only the project's home takes its declared roles and starts them (#3397): three hosts each hold a
/// copy of the Project, and `passes` visits them in any order. `refused` declares a missing
/// workflow, so the home's start is refused.
pub async fn a_standing_role_has_one_acting_home(refused: bool, passes: &[usize]) {
    let home = standing_project_at("kiwi", true, standing_epoch()).await;
    let peer_a = standing_project_at("feta", false, standing_epoch()).await;
    let peer_b = standing_project_at("udder", false, standing_epoch()).await;
    let hosts = [&home, &peer_a, &peer_b];
    // Each peer registers its own, later, Project copy: the earliest copy, kiwi's, names the home.
    let project = home.1.listed::<Project>().get("flotilla", PROJECT).await.expect("home project");
    for peer in [&peer_a, &peer_b] {
        peer.2.advance(chrono::Duration::seconds(1));
        peer.1
            .listed::<Project>()
            .create("flotilla", &InputMeta::from(&project.metadata), project.spec.clone())
            .await
            .expect("each host registers its own Project copy");
    }
    let mut role = declared_role();
    if refused {
        role.configuration.workflow_ref = "missing-workflow".into();
    }
    home.0.declare_standing(PROJECT, std::slice::from_ref(&role)).await.expect("the home takes the declared set");
    for peer in [&peer_a, &peer_b] {
        flotilla_provisioning_testkit::replicate_home(&home.0.decided_store(), home.0.node_id().as_str(), &peer.0.decided_store());
        let error = peer.0.declare_standing(PROJECT, std::slice::from_ref(&role)).await.expect_err("only the home takes it");
        assert!(error.contains("is not homed at"), "{error}");
    }
    let opened = open_generation(&home.0).launch.name;
    for &index in passes {
        let daemon = &hosts[index].0;
        let result = daemon.standing_pass().await;
        if index != 0 {
            assert!(result.expect("another host has no work").is_empty());
            assert!(open_attentions(daemon).await.is_empty(), "nor anything to tell");
            assert!(generations(daemon).is_empty(), "nor a convoy of its own");
        } else if refused {
            // The first pass refuses; later passes may wait out its backoff.
            assert!(result.as_ref().map_or(true, |changes| changes.is_empty()), "home refusal/backoff: {result:?}");
        } else {
            result.expect("home admission or steady state");
        }
    }
    for (index, host) in hosts.iter().enumerate() {
        let tried = refused && index == 0 && passes.contains(&0);
        assert_eq!(host.0.standing().not_started(&opened).is_some(), tried, "only the home tries to start it: host {index}");
    }
    assert_eq!(open_generation(&home.0).launch.started(), !refused && passes.contains(&0));
}

//! Admission scenarios using the shared daemon harness.

use super::*;

pub async fn two_origins_admit_identical_placements_without_authorship_collision(factory: &dyn EnsureScenarioController) {
    assert_independent_placement_snapshots(factory, false).await;
    assert_independent_placement_snapshots(factory, true).await;
}

pub async fn rebooted_standing_governor_admits_one_replacement_vessel_without_a_second_convoy(factory: &dyn EnsureScenarioController) {
    use flotilla_admission::reconcilers::vessel_requests::VesselRequests;
    use flotilla_resources::vessel_records::{VesselRecords, VesselStep};

    let (daemon, _reads, clock, temp) = standing_ensure_fixture(factory).await;
    configure_standing_ensure_agent(&daemon, Vec::new()).await;
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("admit standing governor");
    let convoy_name = quartermaster(&daemon).await.convoy_ref.expect("governor convoy");
    // Admission froze the governor's workflow; its work's phases are derived from its launches.
    // The governor's work runs in its first launch, which a host reboot loses with its container.
    let requests = |daemon: &InProcessDaemon| {
        VesselRequests::new(
            std::sync::Arc::new(flotilla_admission::reconcilers::vessel_requests::EngineConvoyWorks::new(
                daemon.lifecycle_reads(),
                "flotilla",
            )),
            daemon.lifecycle_reads(),
            // The host the governor's work is placed on: the standing agent's.
            flotilla_protocol::CanonicalHostId::resolved("standing-agent-host"),
            [],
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
    restarted.install_convoy_ensure_reconciler(factory.create(&restarted)).await;
    let convoys = restarted.resource_reads().listed::<ResourceConvoy>();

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

    restarted.reconcile_convoy_ensures_once("flotilla").await.expect("ensure remains steady after restart");
    assert_eq!(convoys.local("flotilla").await.expect("convoys").len(), 1);
    assert_ne!(convoys.get("flotilla", &convoy_name).await.expect("convoy").status.expect("status").phase, ConvoyPhase::Failed);
}

pub async fn declaration_refusal_staleness_uses_the_daemon_clock_at_the_24_hour_boundary(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, clock, _temp) = standing_ensure_fixture(factory).await;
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
        daemon
            .list_projects_internal()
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

pub async fn standing_ensure_records_admitted_config_and_surfaces_drift_without_replacing_work(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, _clock, _temp) = standing_ensure_fixture(factory).await;
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("admit initial configuration");
    let ensures = reads.listed::<ConvoyEnsure>();
    let first = ensures.get("flotilla", "quartermaster").await.expect("ensure");
    let admitted = quartermaster(&daemon).await;
    let running = admitted.convoy_ref.clone().expect("running convoy");
    assert_eq!(admitted.last_failure, None, "the admitted configuration is the declared one");
    let generation = reads.listed::<ResourceConvoy>().get("flotilla", &running).await.expect("running generation");
    assert!(
        generation.status.as_ref().and_then(|status| status.ensure_admission.as_ref()).is_some(),
        "its generation records the configuration that admitted it"
    );
    let mut changed = first.spec.clone();
    changed.presents_as = Some("project".into());
    ensures.apply("flotilla", ApplyMeta::of(&InputMeta::from(&first.metadata)), changed.clone()).await.expect("change declaration");
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("observe drift");
    let drifted = quartermaster(&daemon).await;
    assert_eq!(drifted.convoy_ref, admitted.convoy_ref, "running work must remain intact");
    let drift = drifted.last_failure.expect("drift is shown");
    assert!(drift.starts_with("ConfigDrift: ") && drift.contains("presentation"), "{drift}");
    let fleet = daemon.fleet_list_internal().await.expect("public fleet listing");
    assert!(fleet.declaration_attention.iter().any(|row| row.message.contains("presentation")));
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("drift attention persists across refreshes");
    let fleet = daemon.fleet_list_internal().await.expect("public fleet listing");
    assert_eq!(fleet.declaration_attention.len(), 1, "one drift attention, not raised again");

    // Its running convoy gone, nothing admitted has drifted: the next pass clears the drift.
    // On the engine a convoy ends rather than going: an operator abandons it.
    abandon_generation(&daemon, &running).await;
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("restart the absent generation");
    let fleet = daemon.fleet_list_internal().await.expect("public fleet listing");
    assert!(fleet.declaration_attention.is_empty(), "{:?}", fleet.declaration_attention);
}

pub async fn ensure_reconciliation_recovers_a_roll_interrupted_after_retirement(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, clock, _temp) = standing_ensure_fixture(factory).await;
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("initial admission");
    let ensures = reads.listed::<ConvoyEnsure>();
    let first = ensures.get("flotilla", "quartermaster").await.expect("ensure");
    let old_ref = quartermaster(&daemon).await.convoy_ref.expect("active generation");
    let mut next = first.spec.clone();
    next.presents_as = Some("project".into());
    ensures.apply("flotilla", ApplyMeta::of(&InputMeta::from(&first.metadata)), next.clone()).await.expect("change config");
    let desired = ensures.get("flotilla", "quartermaster").await.expect("desired ensure");
    daemon.prepare_ensured_convoy("flotilla", &desired).await.expect("prepare replacement");
    daemon.abandon_convoy_internal("flotilla", &old_ref, "simulate crash after retirement", None).await.expect("retire old work");
    // No successor was committed: the next ordinary passes must recover it.
    daemon.reconcile_convoy_ensures_once_with_backing_inspector("flotilla", &VerifiedDeadBacking).await.expect("schedule recovery");
    clock.advance(chrono::Duration::minutes(3));
    daemon.reconcile_convoy_ensures_once_with_backing_inspector("flotilla", &VerifiedDeadBacking).await.expect("recover admission");
    let recovered = quartermaster(&daemon).await;
    let current = recovered.convoy_ref.expect("a recovered generation");
    assert_ne!(current, old_ref);
    assert_eq!(recovered.last_failure, None, "no drift: the recovered generation was admitted as declared");
}

pub async fn explicit_ensure_roll_applies_current_config_in_place(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, _clock, _temp) = standing_ensure_fixture(factory).await;
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("initial admission");
    let ensures = reads.listed::<ConvoyEnsure>();
    let old = ensures.get("flotilla", "quartermaster").await.expect("ensure");
    let old_ref = quartermaster(&daemon).await.convoy_ref.expect("running convoy");
    let mut next = old.spec.clone();
    next.presents_as = Some("project".into());
    ensures.apply("flotilla", ApplyMeta::of(&InputMeta::from(&old.metadata)), next.clone()).await.expect("desired configuration");
    let rolled = daemon.roll_convoy_ensure("flotilla", "quartermaster").await.expect("operator rolls drifted ensure");
    // The roll relaunches the crew in the role's one convoy (#4957).
    assert!(rolled.starts_with(&format!("ConvoyEnsure/quartermaster relaunched convoy {old_ref} in place as launch ")), "{rolled}");
    let rolled_role = quartermaster(&daemon).await;
    assert_eq!(rolled_role.convoy_ref.as_deref(), Some(old_ref.as_str()), "the role keeps its convoy");
    assert_eq!(rolled_role.last_failure, None, "the convoy runs the declared configuration");
    let convoy = reads.listed::<ResourceConvoy>().get("flotilla", &old_ref).await.expect("the rolled convoy");
    assert!(!convoy.status.as_ref().expect("status").phase.is_terminal(), "the rolled convoy stays open");
    assert_eq!(convoy.metadata.annotations.get(PRESENTS_AS_ANNOTATION).map(String::as_str), Some("project"));
    assert_eq!(
        convoy.status.as_ref().and_then(|status| status.ensure_admission.as_ref()).map(|config| config.presents_as.as_deref()),
        Some(Some("project"))
    );
    let again = daemon.roll_convoy_ensure("flotilla", "quartermaster").await.expect("repeated roll is a no-op without drift");
    assert!(again.contains("no configuration drift"), "{again}");
    assert_eq!(quartermaster(&daemon).await.convoy_ref.as_deref(), Some(old_ref.as_str()));
    assert!(open_attentions(&daemon).await.is_empty(), "attention cleared");
}

pub async fn ensure_drift_names_config_changes_and_invalid_roll_keeps_the_current_generation(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, _clock, _temp) = standing_ensure_fixture(factory).await;
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("initial admission");
    let ensures = reads.listed::<ConvoyEnsure>();
    let first = ensures.get("flotilla", "quartermaster").await.expect("ensure");
    let first_ref = quartermaster(&daemon).await.convoy_ref.expect("convoy");
    let mut changed = first.spec.clone();
    changed.workflow_ref = "missing-workflow".into();
    changed.placement_policy = Some("missing-policy".into());
    changed.repositories.push(RepositoryKey("missing-repository".into()));
    changed.agent_overrides = vec![flotilla_protocol::AgentOverride {
        capability: "governor".into(),
        adapter: "codex".into(),
        model: Some("new-model".into()),
        shape: None,
    }];
    ensures.apply("flotilla", ApplyMeta::of(&InputMeta::from(&first.metadata)), changed.clone()).await.expect("change declaration");
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("report drift while keeping running work");
    let changes = quartermaster(&daemon).await.last_failure.expect("drift");
    assert!(changes.starts_with("ConfigDrift: "), "{changes}");
    for expected in ["repository added", "workflow", "placement", "agents"] {
        assert!(changes.contains(expected), "missing {expected} in {changes:?}");
    }
    assert!(daemon.roll_convoy_ensure("flotilla", "quartermaster").await.is_err());
    let current = reads.listed::<ResourceConvoy>().get("flotilla", &first_ref).await.expect("original generation remains");
    assert!(!current.status.expect("status").phase.is_terminal(), "invalid replacement must not end current work");
    assert_eq!(reads.listed::<ResourceConvoy>().local("flotilla").await.expect("generations").len(), 1);
}

pub async fn standing_ensure_applies_agent_overrides_to_the_admitted_workflow_snapshot(factory: &dyn EnsureScenarioController) {
    let (daemon, _reads, _clock, _temp) = standing_ensure_fixture(factory).await;
    configure_standing_ensure_agent(
        &daemon,
        vec![flotilla_protocol::AgentOverride {
            capability: "governor".to_string(),
            adapter: "codex".to_string(),
            model: Some("fable".to_string()),
            shape: None,
        }],
    )
    .await;

    let workflow = admitted_standing_workflow(&daemon).await;
    let CrewSource::Agent { selector, .. } = &workflow.vessels[0].crew[0].source else { panic!("governor must remain an agent") };
    assert_eq!(selector.adapter.as_deref(), Some("codex"));
    assert_eq!(selector.model.as_deref(), Some("fable"));
}

pub async fn standing_ensure_without_agent_overrides_preserves_the_workflow_selector(factory: &dyn EnsureScenarioController) {
    let (daemon, _reads, _clock, _temp) = standing_ensure_fixture(factory).await;
    configure_standing_ensure_agent(&daemon, Vec::new()).await;

    let workflow = admitted_standing_workflow(&daemon).await;
    let CrewSource::Agent { selector, .. } = &workflow.vessels[0].crew[0].source else { panic!("governor must remain an agent") };
    assert_eq!(selector.adapter.as_deref(), Some("codex"));
    assert_eq!(selector.model, None);
}

pub async fn standing_readmission_writes_a_new_brief_artifact(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, clock, _temp) = standing_ensure_fixture(factory).await;
    configure_standing_ensure_agent(&daemon, Vec::new()).await;
    let writer = Arc::new(RecordingBriefArtifacts::default());
    daemon.set_brief_artifact_writer(writer.clone()).await;
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("initial admission");
    let first = fail_ensured_generation(&daemon).await;
    daemon.reconcile_convoy_ensures_once_with_backing_inspector("flotilla", &VerifiedDeadBacking).await.expect("record dead generation");
    clock.advance(ChronoDuration::seconds(30));
    daemon.reconcile_convoy_ensures_once_with_backing_inspector("flotilla", &VerifiedDeadBacking).await.expect("readmit governor");
    let writes = writer.writes.lock().await;
    assert_eq!(writes.len(), 2);
    assert_eq!(writes[0].0, first);
    assert_ne!(writes[0].0, writes[1].0);
    for (convoy, role, body) in writes.iter() {
        assert_eq!(role, "governor");
        assert!(String::from_utf8_lossy(body).contains(convoy));
        let admitted = reads.listed::<ResourceConvoy>().get("flotilla", convoy).await.expect("admitted convoy");
        assert!(admitted.metadata.annotations.contains_key(BRIEF_ARTIFACTS_ANNOTATION));
    }
}

pub async fn admission_rejects_agent_roles_reused_across_vessels_before_writing_briefs(factory: &dyn EnsureScenarioController) {
    let (daemon, _reads, _clock, _temp) = standing_ensure_fixture(factory).await;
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
    let error = daemon.write_admission_briefs("flotilla", "convoy-ambiguous", &spec, &workflow).await.expect_err("duplicate role");
    assert!(error.contains("agent role `coder` occurs in vessels `implement` and `verify`"), "{error}");
    assert!(writer.writes.lock().await.is_empty(), "admission must not publish a partial set of briefs");
}

pub async fn ensure_dependency_fingerprint_tracks_replicated_placement_changes(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, _clock, _temp) = standing_ensure_fixture(factory).await;
    let mut ensure = reads.listed::<ConvoyEnsure>().get("flotilla", "quartermaster").await.expect("ensure");
    ensure.spec.placement_policy = Some("remote-policy".to_string());
    let absent = factory.dependency_hash(&daemon, "flotilla", &ensure).await.expect("absent fingerprint");
    // The kind is declared at another root and arrives through its log.
    let mut spec = FulfilmentKindSpec::builder()
        .host_ref("other-host".to_string())
        .pool("fake-terminals".to_string())
        .realisation(FulfilmentRealisation::HostDirect)
        .build();
    other_home(&daemon, "other-root").kind("remote-policy", &spec).await;
    replicate_other_home(&daemon, "other-root");
    let present = factory.dependency_hash(&daemon, "flotilla", &ensure).await.expect("replica fingerprint");
    assert_ne!(absent, present, "arrival must invalidate an admission refusal");
    spec.cost_class = flotilla_resources::FulfilmentCostClass::Metered;
    other_home(&daemon, "other-root").kind("remote-policy", &spec).await;
    replicate_other_home(&daemon, "other-root");
    assert_ne!(present, factory.dependency_hash(&daemon, "flotilla", &ensure).await.expect("changed fingerprint"));
}

pub async fn replicated_ensure_is_not_reconciled_away_from_its_project_home(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, _clock, _temp) = standing_ensure_fixture(factory).await;
    let project = reads.listed::<Project>().get("flotilla", "standing-project").await.expect("local project");
    let ensure = reads.listed::<ConvoyEnsure>().get("flotilla", "quartermaster").await.expect("local ensure");

    reads.listed::<ConvoyEnsure>().delete("flotilla", "quartermaster").await.expect("remove local ensure");
    reads.listed::<Project>().delete("flotilla", "standing-project").await.expect("remove local project");

    // The Project and the ensure are homed at the remote root and reach this daemon through that home's log.
    other_home(&daemon, "remote-root")
        .stamped_definition::<ConvoyEnsure>("quartermaster", &ensure.metadata.annotations, &ensure.spec)
        .await;
    project_at_other_home(&daemon, "remote-root", &project).await;

    assert!(reads.listed::<Project>().get("flotilla", "standing-project").await.is_ok(), "replicated project should be visible");
    assert!(reads.listed::<ConvoyEnsure>().get("flotilla", "quartermaster").await.is_ok(), "replicated ensure should be visible");
    assert!(daemon.reconcile_convoy_ensures_once("flotilla").await.expect("skip remote ensure").is_empty());
    assert!(reads.listed::<ResourceConvoy>().local("flotilla").await.expect("local convoys").is_empty());
}

pub async fn orphaned_ensure_reports_its_absent_parent_project(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, _clock, _temp) = standing_ensure_fixture(factory).await;
    reads.listed::<Project>().delete("flotilla", "standing-project").await.expect("remove parent project");

    let error = daemon.reconcile_convoy_ensures_once("flotilla").await.expect_err("orphaned ensure must remain visible");
    assert_eq!(error, "ConvoyEnsure/quartermaster: parent Project/standing-project is absent");
    assert!(reads.listed::<ResourceConvoy>().local("flotilla").await.expect("local convoys").is_empty());
}

pub async fn statusless_ensured_generation_is_live_even_when_address_labels_are_missing(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, _clock, _temp) = standing_ensure_fixture(factory).await;
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("initial admission");

    let convoy_ref = quartermaster(&daemon).await.convoy_ref.expect("admitted generation");
    let convoys = reads.listed::<ResourceConvoy>();
    // On the engine a generation's address labels are derived from its launch, so they cannot
    // be missing; nothing is stored on the ensure (#3108), so its generation is found from its
    // ensured-from annotation alone.
    assert!(
        daemon.reconcile_convoy_ensures_once("flotilla").await.expect("its generation runs").is_empty(),
        "a running generation admits no other"
    );
    assert_eq!(convoys.local("flotilla").await.expect("convoys").len(), 1);
    assert_eq!(quartermaster(&daemon).await.convoy_ref, Some(convoy_ref));
}

/// A live convoy at the ensure's address, its project and role, that no ensure admitted is adopted
/// as the role's convoy (#4958): it carries the ensure from then on, and no other is admitted
/// beside it. An ad hoc conversation is promoted to standing so.
pub async fn foreign_generation_at_ensure_address_is_adopted(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, _clock, _temp) = standing_ensure_fixture(factory).await;
    // A generation at the ensure's address that no ensure admitted.
    flotilla_engine_convoys_testkit::launch(
        &daemon.convoy_engine_path(),
        flotilla_engine_convoys_testkit::convoy(
            "flotilla",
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

    let outcomes = daemon.reconcile_convoy_ensures_once("flotilla").await.expect("the role adopts the convoy at its address");
    assert!(outcomes.iter().any(|outcome| outcome.contains("adopted convoy foreign-generation")), "{outcomes:?}");
    let convoys = reads.listed::<ResourceConvoy>().local("flotilla").await.expect("convoys");
    assert_eq!(convoys.len(), 1, "no convoy is admitted beside it");
    assert_eq!(convoys[0].metadata.annotations.get(flotilla_resources::ENSURED_FROM_ANNOTATION).map(String::as_str), Some("quartermaster"));
    assert!(daemon.reconcile_convoy_ensures_once("flotilla").await.expect("its convoy runs").is_empty(), "the role keeps it");
}

pub async fn project_snapshot_refuses_conflicting_observed_default_branches(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, _clock, _temp) = standing_ensure_fixture(factory).await;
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

pub async fn abandoned_ensure_generation_survives_a_stale_reconcile_write_and_is_superseded(factory: &dyn EnsureScenarioController) {
    let (daemon, reads, clock, _temp) = standing_ensure_fixture(factory).await;
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("initial ensure");
    let first_ref = quartermaster(&daemon).await.convoy_ref.expect("first convoy ref");
    let convoys = reads.listed::<ResourceConvoy>();
    let first = convoys.get("flotilla", &first_ref).await.expect("first generation");
    let workflow_snapshot_ref =
        first.metadata.annotations.get(flotilla_resources::WORKFLOW_SNAPSHOT_ANNOTATION).cloned().expect("workflow archive pointer");

    let principal = PrincipalRef::implicit_for_namespace("flotilla");
    daemon
        .abandon_convoy_internal("flotilla", &first_ref, "operator requested replacement", Some(&principal))
        .await
        .expect("abandon generation");

    // This patch represents a reconcile that read the generation while it was
    // still active and lost the optimistic write race to the abandon command.
    // Retrying it against the newer status must not resurrect the generation.
    // On the engine that write is a note at the convoy's home, which cannot change its phase.
    flotilla_store::note_convoy(
        &daemon.convoy_engine_path(),
        &*convoys,
        "flotilla",
        &first_ref,
        &controller_patches::roll_up_phase(ConvoyPhase::Active, Some(clock.now()), None),
    )
    .await
    .expect("stale reconcile write");

    // ConvoyEnsure B (decision 78(3)): an operator's abandon is not a strike, so nothing backs off
    // and the pass that observes it supersedes it.
    assert_eq!(
        daemon.reconcile_convoy_ensures_once("flotilla").await.expect("supersede abandoned generation"),
        vec!["started quartermaster@standing-project"]
    );

    let generations = convoys.local("flotilla").await.expect("standing generations");
    assert_eq!(generations.len(), 2);
    let abandoned = generations.iter().find(|convoy| convoy.metadata.name == first_ref).expect("abandoned history");
    let abandoned_status = abandoned.status.as_ref().expect("abandoned status");
    assert_eq!(abandoned.spec.generation, first.spec.generation);
    assert_eq!(abandoned_status.phase, ConvoyPhase::Abandoned);
    // The engine's view gives the operator's reason as the abandonment's message.
    assert_eq!(abandoned_status.message.as_deref(), Some("operator requested replacement"));
    assert_eq!(abandoned.metadata.annotations.get(flotilla_resources::WORKFLOW_SNAPSHOT_ANNOTATION), Some(&workflow_snapshot_ref));
    assert!(generations.iter().any(|convoy| convoy.spec.generation > first.spec.generation && convoy.metadata.name != first_ref));
}

pub async fn standing_ensure_does_not_capture_another_projects_bare_workflow_but_accepts_a_global_builtin(
    factory: &dyn EnsureScenarioController,
) {
    let (daemon, reads, clock, _temp) = standing_ensure_fixture(factory).await;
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

    let error = daemon.reconcile_convoy_ensures_once("flotilla").await.expect_err("cross-project bare name must not resolve");
    assert!(error.contains("workflow template quartermaster is materialized by another project"), "unexpected error: {error}");

    reads
        .listed::<WorkflowTemplate>()
        .apply("flotilla", ApplyMeta::of(&test_meta("quartermaster")), own.spec.clone())
        .await
        .expect("global builtin workflow");
    clock.advance(ChronoDuration::minutes(1));
    assert_eq!(
        daemon.reconcile_convoy_ensures_once("flotilla").await.expect("global workflow admits"),
        vec!["started quartermaster@standing-project"]
    );
}

// #2719: local standing presence inherits fleet shape, freezes it for explain,
// and delivers local charter prose and its source commit in the brief artifact.
pub async fn standing_presence_inherits_role_shape_and_delivers_charter_artifact(factory: &dyn EnsureScenarioController) {
    use flotilla_resources::{FleetDesignation, FleetDesignationSpec, RoleDefinition};

    let (daemon, reads, _, _temp) = standing_ensure_fixture(factory).await;
    configure_standing_ensure_agent(&daemon, Vec::new()).await;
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
            FleetDesignationSpec { fleet: None, project: "fleet".into(), image_cache: None, homes: Vec::new(), people: Vec::new() },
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
    let ensures = reads.listed::<ConvoyEnsure>();
    let mut ensure = ensures.get("flotilla", "quartermaster").await.expect("presence");
    ensure.spec.workflow_ref.clear();
    ensures
        .apply("flotilla", ApplyMeta::of(&InputMeta::from(&ensure.metadata)), ensure.spec.clone())
        .await
        .expect("presence only workflow");
    let live = daemon.explain_project_internal("standing-project").await.expect("project explain");
    assert_eq!(live["cascade"]["settings"]["roles.governor.brief_template"]["layer"], "project:fleet");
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
pub async fn admission_refuses_same_role_briefs_before_writing_any_artifact(factory: &dyn EnsureScenarioController) {
    let (daemon, _, _, _temp) = standing_ensure_fixture(factory).await;
    let writer = Arc::new(RecordingBriefArtifacts::default());
    daemon.set_brief_artifact_writer(writer.clone()).await;
    let mut workflow = flotilla_resources::single_agent_workflow_spec();
    let mut second = workflow.vessels[0].clone();
    second.name = "second".into();
    workflow.vessels.push(second);
    let spec = ConvoySpec::builder().workflow_ref("same-role".into()).project_ref("flotilla".into()).build();
    let error = daemon.write_admission_briefs("flotilla", "same-role", &spec, &workflow).await.expect_err("collision refused");
    assert!(error.contains("convoy-wide unique roles"));
    assert!(writer.writes.lock().await.is_empty(), "refusal is before all artifact writes");
}

// #3397 / ADR 0064: only the definition home acts on a driverless ensure.
// Each peer has a local Project and a later local ensure copy,
// so neither kind's local presence establishes the acting host.
/// Only the project's home reconciles its project's ensure: three hosts each hold a copy of the
/// Project and the ensure, and `passes` visits them in any order. `refused` points the ensure at a
/// missing workflow, so the home's attempt is refused rather than admitted.
pub async fn ensure_has_one_acting_home(factory: &dyn EnsureScenarioController, refused: bool, passes: &[usize]) {
    type EnsureFixture = (Arc<InProcessDaemon>, ResourceReads, Arc<VirtualClock>, tempfile::TempDir);
    let home = standing_ensure_fixture_for(factory, "kiwi", true).await;
    let peer_a = standing_ensure_fixture_for(factory, "feta", false).await;
    let peer_b = standing_ensure_fixture_for(factory, "udder", false).await;
    let hosts = [&home, &peer_a, &peer_b];
    let replicate = |from: &EnsureFixture, to: &EnsureFixture| {
        flotilla_provisioning_testkit::replicate_home(&from.0.decided_store(), from.0.node_id().as_str(), &to.0.decided_store());
    };
    // Each peer registers its own, later, Project copy: the earliest copy, kiwi's, names the home.
    let project = home.1.listed::<Project>().get("flotilla", "standing-project").await.expect("home project");
    for peer in [&peer_a, &peer_b] {
        peer.2.advance(chrono::Duration::seconds(1));
        peer.1
            .listed::<Project>()
            .create("flotilla", &InputMeta::from(&project.metadata), project.spec.clone())
            .await
            .expect("each host registers its own Project copy");
    }
    if refused {
        let ensures = home.1.listed::<ConvoyEnsure>();
        let ensure = ensures.get("flotilla", "quartermaster").await.expect("home ensure");
        let mut spec = ensure.spec.clone();
        spec.workflow_ref = "missing-workflow".into();
        ensures.apply("flotilla", ApplyMeta::of(&InputMeta::from(&ensure.metadata)), spec).await.expect("refused ensure config");
    }
    for peer in [&peer_a, &peer_b] {
        replicate(&home, peer);
        let copy = peer.1.listed::<ConvoyEnsure>().get("flotilla", "quartermaster").await.expect("replicated ensure");
        let mut meta = InputMeta::from(&copy.metadata);
        meta.labels.insert("local-copy".into(), peer.0.node_id().to_string());
        peer.1.keyed::<ConvoyEnsure>().create("flotilla", &meta, copy.spec.clone()).await.expect("a local copy confers nothing");
    }
    let mut before = Vec::new();
    for host in hosts {
        before.push(
            serde_json::to_value(host.1.listed::<ConvoyEnsure>().local("flotilla").await.expect("local ensures")).expect("encode ensures"),
        );
    }
    for &index in passes {
        let (daemon, reads, _, _) = hosts[index];
        let result = daemon.reconcile_convoy_ensures_once("flotilla").await;
        if index == 0 {
            if refused {
                // The first pass refuses; later passes may wait for backoff.
                assert!(result.as_ref().map_or(true, |changes| changes.is_empty()), "home refusal/backoff: {result:?}");
            } else {
                result.expect("home admission or steady state");
            }
            continue;
        }
        assert!(result.expect("non-home has no stall").is_empty());
        assert_eq!(
            serde_json::to_value(reads.listed::<ConvoyEnsure>().local("flotilla").await.expect("local ensures")).expect("encode ensures"),
            before[index],
            "non-home writes no status or retry state"
        );
        assert!(open_attentions(daemon).await.is_empty(), "non-home raises no stall");
        assert!(reads.listed::<ResourceConvoy>().local("flotilla").await.expect("convoys").is_empty(), "non-home never admits");
    }
    if refused {
        for (index, host) in hosts.iter().enumerate() {
            let reading = quartermaster(&host.0).await;
            assert_eq!(
                reading.next_attempt.is_some(),
                index == 0 && passes.contains(&0),
                "only home attempts refused admission: host {index}"
            );
        }
    } else if passes.contains(&0) {
        assert_eq!(home.1.listed::<ResourceConvoy>().local("flotilla").await.expect("home convoys").len(), 1);
    }
}

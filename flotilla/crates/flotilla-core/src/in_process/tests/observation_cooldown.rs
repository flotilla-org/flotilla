use flotilla_resources::{convoy::engine::Actor, promises};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use flotilla_resources::{ConvoyRepositorySpec, ConvoySpec, CrewWorkPhase};

use super::observation_support::{rest_admission_fixture, RestAdmissionLookup, RestAdmissionReply};
use super::support::{admit, claim_crew, convoy_engine, ensure_vessel, held, stall_test_daemon, stall_workflow_snapshot, test_meta};

// #2202, #3108: the forge observer's branch probe is the only forge read. Each
// repository's probe records what it finds; a failed probe records nothing.
// Subject discovery then reads those records and never reaches the forge.
#[tokio::test(start_paused = true)]
async fn convoy_branch_discovery_reads_only_the_probes_records() {
    // Every pair of found, absent, ordinary failure, and classified limit, with
    // and without repositories.
    let replies = [RestAdmissionReply::Success, RestAdmissionReply::Absent, RestAdmissionReply::Ordinary, RestAdmissionReply::Limited];
    for first in replies {
        for second in replies {
            for empty in [false, true] {
                convoy_branch_discovery_case([first, second], empty).await;
            }
        }
    }
}

async fn convoy_branch_discovery_case(outcomes: [RestAdmissionReply; 2], empty: bool) {
    let fixture = rest_admission_fixture(outcomes, RestAdmissionLookup::Branch).await;
    let snapshots = fixture
        .keys
        .iter()
        .enumerate()
        .map(|(index, key)| ConvoyRepositorySpec {
            repo_ref: key.clone(),
            url: format!("https://github.com/team/repo{index}"),
            source_ref: "main".into(),
            target_ref: "main".into(),
            workspace_slug: format!("repo{index}"),
            subpaths: Vec::new(),
        })
        .collect::<Vec<_>>();
    let spec = ConvoySpec::builder()
        .project_ref("flotilla".into())
        .workflow_ref("workflow".into())
        .repositories(if empty { Vec::new() } else { snapshots })
        .r#ref("feature/wanted".into())
        .build();
    let lifecycles = fixture.daemon.lifecycle_reads();
    let launch = admit(&fixture.daemon, "refresh-reuse", spec, flotilla_engine_convoys_testkit::single_agent("coder")).await;
    for (key, outcome) in fixture.keys.iter().zip(outcomes) {
        let (repository, _) = fixture.daemon.repository_address_of("flotilla", key).await.expect("repository address");
        let probed = fixture.daemon.observe_change_request_branch(&repository, "feature/wanted").await;
        let failed = matches!(outcome, RestAdmissionReply::Ordinary | RestAdmissionReply::Limited);
        assert_eq!(probed.is_err(), failed, "{outcome:?}: {probed:?}");
    }
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 2, "one probe per repository");
    fixture.daemon.discover_convoy_branch_subjects("flotilla", &launch, "feature/wanted").await.expect("discovery reads only records");
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 2, "discovery does not read the forge");
    let expected_found = if empty { 0 } else { outcomes.iter().filter(|reply| **reply == RestAdmissionReply::Success).count() };
    let convoy = held(&lifecycles, &launch);
    assert_eq!(convoy.launch.subjects.len(), expected_found);
    assert!(convoy.notes.branch_subject_scan_error.is_none());
}

// #3586: a PR-less role settles its ledger promise from its own artifact without
// a completion claim. Another crew's artifact never keeps that promise.
#[tokio::test(start_paused = true)]
async fn prless_decision_ledger_promise_settles_without_a_claim() {
    let (daemon, resources, _temp, watch, engine) = stall_test_daemon().await;
    let lifecycles = daemon.lifecycle_reads();
    let mut crew = claim_crew("coder");
    crew.promises = vec![flotilla_resources::TemplatePromise::decision_ledger("coder")];
    let mut snapshot = stall_workflow_snapshot(vec![crew]);
    snapshot.exit = Some(flotilla_resources::ExitDeclaration::Claim(flotilla_resources::ClaimExit));
    // Admission opens the ledger promise the frozen workflow declares.
    let launch = admit(
        &daemon,
        "ledger-claim",
        ConvoySpec::builder()
            .project_ref("flotilla".into())
            .workflow_ref("test".into())
            .subjects(vec![flotilla_resources::DeclaredSubject {
                subject: flotilla_protocol::Subject {
                    kind: flotilla_protocol::SubjectKind::Issue,
                    source: flotilla_protocol::IssueSource { service: "forgejo.example".into(), scope: "owner/repo".into() },
                    id: "42".into(),
                },
                relationship: flotilla_protocol::Relationship::WorksOn,
                issue: None,
                change_request: None,
            }])
            .build(),
        snapshot,
    )
    .await;
    ensure_vessel(&engine, &launch, "work");
    let due = |observed: &BTreeMap<String, flotilla_resources::ResourceObject<flotilla_resources::Artifact>>| {
        let (now, stale_after) = (flotilla_resources::clock::now(), std::time::Duration::from_secs(30));
        promises::due_observations(&held(&lifecycles, &launch), &BTreeMap::new(), observed, &[], now, stale_after)
    };
    let artifacts = resources.listed::<flotilla_resources::Artifact>();
    let mut observed = BTreeMap::new();
    for producer in ["reviewer", "coder"] {
        assert!(due(&observed).is_empty(), "no artifact of the coder's yet");
        let name = flotilla_resources::address::artifact_slot_record_name(&launch, producer, "decision-ledger", &launch).unwrap();
        let artifact = artifacts
            .create(
                "flotilla",
                &test_meta(&name),
                flotilla_resources::ArtifactSpec::builder()
                    .convoy(launch.clone())
                    .producer(producer.into())
                    .kind("decision-ledger".into())
                    .subject(launch.clone())
                    .digest(flotilla_resources::artifact::blob_digest_of(b"ledger"))
                    .size(1)
                    .media_type("text/markdown".into())
                    .expires_at(flotilla_resources::clock::now() + chrono::Duration::days(1))
                    .build(),
            )
            .await
            .unwrap();
        observed.insert(name, artifact);
    }
    // The submission, then its verdict: each is due once the edge before it is recorded.
    while let Some(observation) = due(&observed).into_iter().next() {
        convoy_engine(&daemon)
            .promise(&held(&lifecycles, &launch).launch, &observation.vessel, &observation.role, &observation.operation, Actor::Observer)
            .await
            .expect("the observation is recorded");
    }
    let settled = held(&lifecycles, &launch);
    assert!(promises::pending(&settled.launch.promises, "work", "coder").is_empty());
    let done = &settled.crew["work"]["coder"];
    assert_eq!(done.phase, CrewWorkPhase::Done);
    assert_eq!(done.completion_authority, flotilla_resources::WorkCompletionAuthority::Promises);
    watch.abort();
}

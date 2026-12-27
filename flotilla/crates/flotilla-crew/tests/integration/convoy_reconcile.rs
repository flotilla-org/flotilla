use std::{collections::BTreeMap, sync::Arc, time::Duration};

use flotilla_engine_convoys_testkit::{convoy, workflow, EngineHome};
use flotilla_protocol::{IssueSource, Relationship, Subject, SubjectKind};
use flotilla_resources::{
    convoy::{
        engine::Actor,
        reconcile::{evaluate_landing_settlement_with_disposition, LandingSettlement},
    },
    convoy_reads::ConvoyRead,
    convoy_records::{ConvoyEnd, ConvoyNotes, Ending as ConvoyEnding},
    evaluate_landing_settlement, BoundChangeRequest, ChangeRequest, ChangeRequestReviewObservation, ChangeRequestSpec, ChangeRequestStatus,
    CheckoutSpec, ConvoyPhase, ConvoyRepositorySpec, ConvoySpec, DeclaredSubject, DiscoveredSubject, ExitDeclaration, Observation,
    ObservedChangeRequestState, ObservedCheckoutSpec, ObservedChecks, ObservedMergeability, RepositoryKey, ResourceObject,
    SubjectDiscovery, SubjectDiscoverySource, UnmetSettlementExpectation,
};

use flotilla_provisioning_testkit::{CheckoutFixture, Ending, VesselsFixture};
use flotilla_resources::checkout_records::{latest_launches, CheckoutRecord, CheckoutRecords as _, Inspection, Landed};
use flotilla_resources::vessel_records::{VesselRecords as _, VesselStep};
use flotilla_store_testkit::fixtures as common;

use crate::common::{cr_name, kept, running};
use common::timestamp;

/// A convoy of project `flotilla` that declares nothing more.
fn bare_spec() -> ConvoySpec {
    ConvoySpec::builder().project_ref("flotilla".into()).workflow_ref("review-and-fix".into()).build()
}

/// The repository `url`, whose work from `source_ref` lands on main, held as `repo-a`.
fn repository(url: &str, source_ref: &str) -> ConvoyRepositorySpec {
    ConvoyRepositorySpec::builder()
        .url(url.to_string())
        .repo_ref(RepositoryKey("repo-a".to_string()))
        .source_ref(source_ref.to_string())
        .target_ref("main".to_string())
        .workspace_slug("repo-a".to_string())
        .subpaths(Vec::new())
        .build()
}

/// Launch `launch` of `spec`, whose crews in `implement` and `review` kept every promise: it is
/// Landing, and leaves by `exit`.
fn landing(launch: &str, spec: ConvoySpec, exit: Option<ExitDeclaration>) -> ConvoyRead {
    let mut frozen = workflow(common::valid_workflow_template_spec().vessels);
    frozen.exit = exit;
    let landing = running(kept(convoy(launch, spec, frozen)), ConvoyNotes::default());
    assert_eq!(landing.phase, ConvoyPhase::Landing);
    landing
}

/// Change request `number` of `scope` on github.com.
fn change_request(scope: &str, number: u64) -> Subject {
    Subject {
        kind: SubjectKind::ChangeRequest,
        source: IssueSource { service: "github.com".into(), scope: scope.into() },
        id: number.to_string(),
    }
}

/// Links `subject` to `convoy` as what it produces.
fn link(convoy: &mut ConvoyRead, subject: Subject) {
    let sources = vec![SubjectDiscovery { source: SubjectDiscoverySource::Operator, at: timestamp(30) }];
    convoy.launch.subjects.push(DiscoveredSubject { subject, relationship: Relationship::Produces, sources });
}

/// The engine's checkouts for one convoy at home `home`: engine Convoy `convoy` admitted there,
/// whose checkouts the convoy reads.
fn engine_checkouts(home: &str, convoy: &str) -> CheckoutFixture {
    let checkouts = CheckoutFixture::at(home);
    checkouts.open_convoy(convoy);
    checkouts
}

/// An adopted checkout of `repo_ref` on `branch` at `path`, held for `convoy` and realised, its
/// branch inspected as `inspection` says: its launch.
fn put_inspected(
    checkouts: &CheckoutFixture,
    convoy: &str,
    name: &str,
    (repo_ref, branch, path): (&RepositoryKey, &str, &str),
    inspection: Inspection,
) -> String {
    let launch = checkouts.put_ready(
        name,
        &CheckoutSpec::Observed(ObservedCheckoutSpec {
            r#ref: branch.to_string(),
            path: path.to_string(),
            repo_ref: repo_ref.clone(),
            host_ref: checkouts.home.clone(),
            is_main: false,
        }),
        Some(&checkouts.holder(convoy)),
    );
    checkouts.checkouts.inspected(&launch, inspection).expect("inspection written");
    launch
}

/// Each checkout's latest launch `checkouts` holds, by name.
fn held_checkouts(checkouts: &CheckoutFixture) -> BTreeMap<String, CheckoutRecord> {
    latest_launches(checkouts.checkouts.here().expect("checkouts"))
}

fn merged_change_request_status(observed_at: chrono::DateTime<chrono::Utc>) -> ChangeRequestStatus {
    ChangeRequestStatus {
        failing_checks: Vec::new(),
        title: Default::default(),
        author: Default::default(),
        review_decision: Default::default(),
        review_requested_from_owner: Default::default(),
        state: Observation::known(ObservedChangeRequestState::Merged, observed_at),
        head_sha: Observation::known("abc123".to_string(), observed_at),
        checks: Observation::known(ObservedChecks::Pass, observed_at),
        review: ChangeRequestReviewObservation { actionable_at_head: Observation::known(false, observed_at) },
        mergeable: Observation::known(ObservedMergeability::Mergeable, observed_at),
    }
}

/// The change requests the forge observation found, by record name, as a judgement reads them.
type ChangeRequests = BTreeMap<String, ResourceObject<ChangeRequest>>;

/// Change request `number` of `scope` on github.com, observed by `authority` as `status`, under
/// its record name.
fn observed(change_requests: &mut ChangeRequests, (scope, number): (&str, u64), authority: &str, status: ChangeRequestStatus) -> String {
    let name = cr_name("github.com", scope, number);
    let spec = ChangeRequestSpec::builder()
        .service("github.com".into())
        .scope(scope.into())
        .number(number)
        .observing_authority(authority.into())
        .build();
    let record = ResourceObject { metadata: common::object_meta(&name, "flotilla", "1"), spec, status: Some(status) };
    change_requests.insert(name.clone(), record);
    name
}

/// A landing convoy whose checkout's inspection judged it `landed` (absent: no checkout), its
/// landed evidence naming `observed_target_ref`; `failing` its home's inspections have failed
/// since, so the evidence is no longer confirmed.
fn settled_with_checkout(landed: Option<Option<bool>>, observed_target_ref: Option<&str>, failing: bool) -> LandingSettlement {
    let checkouts = engine_checkouts("host-a", "convoy-a");
    let mut spec = bare_spec();
    spec.repositories = vec![repository("https://github.com/example/repo-a", "main")];
    let mut source = landing(&checkouts.launch("convoy-a"), spec, Some(ExitDeclaration::standard_table()));
    source.notes.branch_subject_scan_at = Some(timestamp(40));

    // Each of the launch's vessels is live.
    let vessels = launch_vessels(&source, VesselsAre::Live);

    if let Some(landed) = landed {
        let launch = put_inspected(
            &checkouts,
            "convoy-a",
            "checkout-a",
            (&RepositoryKey("repo-a".to_string()), "feature/lifecycle", "/tmp/checkout-a"),
            Inspection {
                landed,
                landed_evidence: observed_target_ref.map(|target_ref| Landed {
                    change_request: 42,
                    merged_at: None,
                    target_ref: Some(target_ref.to_string()),
                    head_in_merged_head: false,
                }),
                ..Inspection::default()
            },
        );
        if failing {
            checkouts.checkouts.inspection_failed(&launch).expect("inspection failure recorded");
        }
    }

    landing_judgement(&ChangeRequests::new(), &source, &checkouts, &vessels, timestamp(40))
}

/// What has become of a launch's vessels.
#[derive(Clone, Copy)]
enum VesselsAre {
    Live,
    /// Each was launched and its home has released it.
    Ended,
    /// None has been created yet.
    NotCreated,
}

/// The vessel launches of each work `convoy`'s frozen workflow declares, at home `host-a`, as
/// `state` says.
fn launch_vessels(convoy: &ConvoyRead, state: VesselsAre) -> VesselsFixture {
    let vessels = VesselsFixture::at("host-a");
    if matches!(state, VesselsAre::NotCreated) {
        return vessels;
    }
    for requirement in &convoy.workflow().vessels {
        let launch = vessels.request(convoy.name(), &requirement.name, "host-a");
        if matches!(state, VesselsAre::Ended) {
            vessels.step(&launch, VesselStep::Released);
        }
    }
    vessels
}

/// The settlement judgement the convoy controller makes of `convoy` at `now`: from its vessel
/// launches in `vessels`, the checkouts held for it and the change requests observed, with the
/// controller's default windows. A disposition is what the controller delivers the launch with.
fn landing_judgement(
    change_requests: &ChangeRequests,
    convoy: &ConvoyRead,
    checkouts: &CheckoutFixture,
    vessels: &VesselsFixture,
    now: chrono::DateTime<chrono::Utc>,
) -> LandingSettlement {
    let launches = vessels.vessels.of_convoy(convoy.name()).expect("vessel launches");
    evaluate_landing_settlement_with_disposition(
        convoy,
        &held_checkouts(checkouts),
        &launches,
        change_requests,
        &[],
        Duration::from_secs(180),
        now,
    )
}

#[test]
fn landing_convoy_with_no_declared_exit_never_settles() {
    let convoy = landing("standing#1", bare_spec(), None);

    let settlement = evaluate_landing_settlement_with_disposition(
        &convoy,
        &BTreeMap::new(),
        &[],
        &BTreeMap::new(),
        &[],
        Duration::from_secs(180),
        timestamp(40),
    );

    assert_eq!(settlement.disposition, None, "an absent exit must not synthesize a delivery");
}

#[test]
fn missing_change_request_is_reported_once_across_terminal_exit_entries() {
    let repo_ref = RepositoryKey("repo-a".to_string());
    let mut spec = bare_spec();
    spec.repositories = vec![repository("https://github.com/flotilla-org/flotilla", "feature/missing-observation")];
    spec.declare_subjects(
        Vec::new(),
        Some(BoundChangeRequest::builder().id("1624".to_string()).repository_ref(repo_ref).title("merged change".to_string()).build()),
    )
    .expect("subjects");
    let convoy = landing("missing-observation#1", spec, Some(ExitDeclaration::standard_table()));

    let evaluation =
        evaluate_landing_settlement(&convoy, &BTreeMap::new(), &[], &BTreeMap::new(), &[], Duration::from_secs(180), timestamp(40));

    assert_eq!(
        evaluation
            .unmet
            .iter()
            .filter(|expectation| matches!(expectation, UnmetSettlementExpectation::MissingChangeRequest { .. }))
            .count(),
        1,
        "merged and closed exit entries must not duplicate the same missing observation"
    );
}

// Merged observations remain terminal at any age; reopenable states expire.
#[hegel::test]
fn landing_many_old_merged_observations(tc: hegel::TestCase) {
    // Cover fan-out beyond the live 16-PR convoy and ages across the expiry boundary.
    let count = tc.draw(hegel::generators::integers::<usize>().min_value(16).max_value(32));
    let age = tc.draw(hegel::generators::integers::<i64>().min_value(181).max_value(86400));
    let now = timestamp(40);
    let observed_at = now - chrono::Duration::seconds(age);
    let subjects = (1..=count)
        .map(|number| DeclaredSubject {
            subject: Subject {
                kind: SubjectKind::ChangeRequest,
                source: IssueSource { service: "github.com".into(), scope: "flotilla-org/flotilla".into() },
                id: number.to_string(),
            },
            relationship: Relationship::Produces,
            issue: None,
            change_request: None,
        })
        .collect();
    let spec = ConvoySpec::builder().project_ref("flotilla".into()).workflow_ref("interactive".to_string()).subjects(subjects).build();
    let convoy = landing("many-merged#1", spec, Some(ExitDeclaration::standard_table()));
    let mut records: BTreeMap<_, _> = (1..=count)
        .map(|number| {
            let name = cr_name("github.com", "flotilla-org/flotilla", number as u64);
            (
                name.clone(),
                ResourceObject::<ChangeRequest> {
                    metadata: common::object_meta(&name, "flotilla", "1"),
                    spec: ChangeRequestSpec::builder()
                        .service("github.com".to_string())
                        .scope("flotilla-org/flotilla".to_string())
                        .number(number as u64)
                        .observing_authority("host-a".to_string())
                        .build(),
                    status: Some(merged_change_request_status(observed_at)),
                },
            )
        })
        .collect();
    let evaluate =
        |records: &BTreeMap<_, _>| evaluate_landing_settlement(&convoy, &BTreeMap::new(), &[], records, &[], Duration::from_secs(180), now);
    let evaluation = evaluate(&records);
    assert!(evaluation.satisfied, "old merged observations must settle: {:?}", evaluation.unmet);
    assert!(evaluation.unmet.is_empty(), "explain must not report merged observations as stale");
    // The satisfied exit must drive delivery.
    let settlement =
        evaluate_landing_settlement_with_disposition(&convoy, &BTreeMap::new(), &[], &records, &[], Duration::from_secs(180), now);
    assert!(settlement.disposition.is_some(), "the satisfied exit yields the disposition the launch is delivered with");
    // An unmatched exit explains a false condition, never stale Merged evidence.
    let mut closed_only = convoy.clone();
    if let Some(ExitDeclaration::Table(entries)) = &mut Arc::make_mut(&mut closed_only.launch.admission).workflow_snapshot.exit {
        entries.retain(|disposition, _| disposition == "closed-unmerged");
    }
    let unmatched = evaluate_landing_settlement(&closed_only, &BTreeMap::new(), &[], &records, &[], Duration::from_secs(180), now);
    assert!(!unmatched.satisfied);
    assert_eq!(unmatched.unmet.len(), count);
    assert!(unmatched.unmet.iter().all(|unmet| matches!(unmet, UnmetSettlementExpectation::ChangeRequestConditionFalse { .. })));
    for state in [ObservedChangeRequestState::Open, ObservedChangeRequestState::Closed] {
        records.values_mut().next().expect("record").status.as_mut().expect("status").state = Observation::known(state, observed_at);
        let evaluation = evaluate(&records);
        assert!(!evaluation.satisfied);
        assert!(matches!(evaluation.unmet.as_slice(), [UnmetSettlementExpectation::StaleChangeRequest { .. }]));
    }
}

#[test]
fn landing_requires_each_active_subject_to_reach_either_world_terminal() {
    let now = timestamp(40);
    let subjects = [
        (change_request("flotilla-org/flotilla", 2372), Relationship::Produces),
        (change_request("flotilla-org/flotilla", 2394), Relationship::Produces),
        (change_request("flotilla-org/cleat", 281), Relationship::Adopts),
        (change_request("flotilla-org/flotilla", 2339), Relationship::Produces),
        (change_request("flotilla-org/flotilla", 2339), Relationship::Supersedes),
    ];
    let spec = flotilla_resources::ConvoySpec::builder()
        .project_ref("flotilla".into())
        .workflow_ref("interactive".to_string())
        .subjects(
            subjects
                .into_iter()
                .map(|(subject, relationship)| flotilla_resources::DeclaredSubject {
                    subject,
                    relationship,
                    issue: None,
                    change_request: None,
                })
                .collect(),
        )
        .build();
    let convoy = landing("multi-cr#1", spec, Some(ExitDeclaration::standard_table()));
    let mut records = BTreeMap::new();
    for (scope, number, state) in [
        ("flotilla-org/flotilla", 2372, ObservedChangeRequestState::Merged),
        ("flotilla-org/flotilla", 2394, ObservedChangeRequestState::Closed),
        ("flotilla-org/cleat", 281, ObservedChangeRequestState::Merged),
    ] {
        let name = cr_name("github.com", scope, number);
        let mut status = merged_change_request_status(now);
        status.state = Observation::known(state, now);
        records.insert(
            name.clone(),
            flotilla_resources::ResourceObject::<ChangeRequest> {
                metadata: common::object_meta(&name, "flotilla", "1"),
                spec: ChangeRequestSpec::builder()
                    .service("github.com".to_string())
                    .scope(scope.to_string())
                    .number(number)
                    .observing_authority("host-a".to_string())
                    .build(),
                status: Some(status),
            },
        );
    }
    let evaluate =
        |records: &BTreeMap<_, _>| evaluate_landing_settlement(&convoy, &BTreeMap::new(), &[], records, &[], Duration::from_secs(180), now);
    let evaluation = evaluate(&records);
    assert!(evaluation.satisfied, "mixed merged and closed subjects are all terminal");
    // The recorded subject set includes every evaluated active subject, with
    // merged and closed states, and excludes superseded references.
    assert_eq!(evaluation.subjects.len(), 3);
    assert_eq!(evaluation.subjects.iter().filter(|subject| subject.state == Some(ObservedChangeRequestState::Merged)).count(), 2);
    assert_eq!(evaluation.subjects.iter().filter(|subject| subject.state == Some(ObservedChangeRequestState::Closed)).count(), 1);
    records.remove(&cr_name("github.com", "flotilla-org/cleat", 281));
    assert!(!evaluate(&records).satisfied, "a second repository still blocks landing");
}

#[test]
fn landing_waits_for_a_branch_scan_or_a_known_subject_before_treating_an_empty_subject_set_as_no_pr() {
    let mut spec = bare_spec();
    spec.repositories = vec![repository("https://github.com/flotilla-org/flotilla", "feature/no-pr")];
    spec.adopted_checkout_refs.insert(RepositoryKey("repo-a".to_string()), "checkout-a".to_string());
    let convoy = landing("no-pr#1", spec, Some(ExitDeclaration::standard_table()));
    let evaluate = |convoy: &ConvoyRead| {
        evaluate_landing_settlement(convoy, &BTreeMap::new(), &[], &BTreeMap::new(), &[], Duration::from_secs(180), timestamp(40))
    };
    assert!(matches!(evaluate(&convoy).unmet.as_slice(), [UnmetSettlementExpectation::SubjectDiscoveryPending { .. }]));
    let mut scanned = convoy;
    scanned.notes.branch_subject_scan_error = Some("forge lookup unavailable".to_string());
    assert!(matches!(
        evaluate(&scanned).unmet.as_slice(),
        [UnmetSettlementExpectation::SubjectDiscoveryPending { error: Some(error), .. }] if error == "forge lookup unavailable"
    ));
    let mut known = scanned.clone();
    link(&mut known, change_request("flotilla-org/flotilla", 42));
    scanned.notes.branch_subject_scan_at = Some(timestamp(40));
    for judged in [known, scanned] {
        let unmet = evaluate(&judged).unmet;
        assert!(!unmet.iter().any(|unmet| matches!(unmet, UnmetSettlementExpectation::SubjectDiscoveryPending { .. })), "{unmet:?}");
    }
}

// Behaviour: a change request the convoy produced whose address does not resolve (its Forge is
// undeclared) cannot be judged landed, so it holds settlement, and the settlement says which one
// and why: under either exit, and whether or not another of its change requests resolves.
#[test]
fn a_change_request_without_an_address_holds_settlement_and_says_why() {
    let addressed = ("github.com", "flotilla-org/flotilla", "42");
    let unaddressed = ("forgejo.lab.example", "team/repo", "3");
    for exit in
        [flotilla_resources::ExitDeclaration::standard_table(), flotilla_resources::ExitDeclaration::Claim(flotilla_resources::ClaimExit)]
    {
        for subjects in [vec![addressed, unaddressed], vec![unaddressed]] {
            let mut convoy = landing("unaddressed#1", bare_spec(), Some(exit.clone()));
            for (service, scope, id) in &subjects {
                let source = IssueSource { service: (*service).into(), scope: (*scope).into() };
                link(&mut convoy, Subject { kind: SubjectKind::ChangeRequest, source, id: (*id).into() });
            }
            let settlement =
                evaluate_landing_settlement(&convoy, &BTreeMap::new(), &[], &BTreeMap::new(), &[], Duration::from_secs(180), timestamp(40));
            assert!(!settlement.satisfied, "{exit:?} {subjects:?}");
            assert!(
                matches!(
                    settlement.unmet.as_slice(),
                    [UnmetSettlementExpectation::InvalidCondition { subject, message }]
                        if subject == "change_request/forgejo.lab.example/team/repo#3" && message.contains("no address")
                ),
                "{exit:?} {subjects:?}: {:?}",
                settlement.unmet
            );
        }
    }
}

// A historical scan error is diagnostic once a produced PR is known; without
// subjects, discovery still gates Landing. Exercise both through the controller's judgement.
#[tokio::test(start_paused = true)]
async fn stale_branch_scan_error_only_holds_landing_without_subjects() {
    for known_subject in [false, true] {
        let checkouts = engine_checkouts("host-a", "stale-scan");
        let mut spec = bare_spec();
        spec.repositories = vec![repository("https://github.com/flotilla-org/flotilla", "main")];
        spec.r#ref = Some("feature/stale-scan".to_string());
        // The launch holds its checkout, not yet inspected as landed.
        put_inspected(
            &checkouts,
            "stale-scan",
            "checkout-a",
            (&spec.repositories[0].repo_ref, "feature/stale-scan", "/tmp/checkout-a"),
            Inspection::default(),
        );
        let mut current = landing(&checkouts.launch("stale-scan"), spec, Some(ExitDeclaration::standard_table()));
        current.notes.branch_subject_scan_error = Some("lookup exceeded 10 pages".into());
        if known_subject {
            link(&mut current, change_request("flotilla-org/flotilla", 42));
        }
        let mut requests = ChangeRequests::new();
        observed(&mut requests, ("flotilla-org/flotilla", 42), "host-a", merged_change_request_status(timestamp(40)));
        let settlement = landing_judgement(&requests, &current, &checkouts, &VesselsFixture::default(), timestamp(40));
        let discovery_pending =
            settlement.evaluation.unmet.iter().any(|unmet| matches!(unmet, UnmetSettlementExpectation::SubjectDiscoveryPending { .. }));
        if known_subject {
            // Settling also waits for the discovered PR's promise to be kept; the old scan error
            // no longer holds it.
            assert!(!discovery_pending, "a known subject is not held by the old scan error: {:?}", settlement.evaluation.unmet);
        } else {
            assert!(discovery_pending, "no subjects must still wait for discovery: {:?}", settlement.evaluation.unmet);
            assert_eq!(settlement.disposition, None);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn landing_discharges_checkout_without_change_request_despite_false_landed_condition() {
    let settlement = settled_with_checkout(Some(Some(false)), None, false);

    assert_eq!(settlement.disposition.as_deref(), Some("merged"));
}

#[tokio::test(start_paused = true)]
async fn landing_with_settled_change_request_becomes_landed() {
    let settlement = settled_with_checkout(Some(Some(true)), Some("main"), false);

    assert_eq!(settlement.disposition.as_deref(), Some("merged"));
}

#[tokio::test(start_paused = true)]
async fn landing_on_a_different_target_records_a_fact_and_still_becomes_landed() {
    let settlement = settled_with_checkout(Some(Some(true)), Some("release"), false);

    // The landed target that differs from the declared one no longer becomes a stored fact: the
    // engine's delivery carries no target mismatch (#3108 C4').
    assert_eq!(settlement.disposition.as_deref(), Some("merged"));
}

#[tokio::test(start_paused = true)]
async fn landing_without_checkout_evidence_stays_landing() {
    let settlement = settled_with_checkout(None, None, false);

    assert_eq!(settlement.disposition, None);
}

#[tokio::test(start_paused = true)]
async fn landing_discharges_checkout_without_change_request_despite_stale_landed_evidence() {
    let settlement = settled_with_checkout(Some(Some(true)), None, true);

    assert_eq!(settlement.disposition.as_deref(), Some("merged"));
}

struct TerminalChangeRequestReconcile {
    evaluation: flotilla_resources::SettlementEvaluation,
    /// The controller's judgement: its vessels, held checkouts and change requests.
    settlement: LandingSettlement,
    /// The convoy, and the change requests observed.
    convoy: ConvoyRead,
    change_requests: ChangeRequests,
    /// The engine's checkouts the convoy reads, and the launch of `checkout-a` when present.
    checkouts: CheckoutFixture,
    checkout_launch: Option<String>,
    /// The launch's vessel launches.
    vessels: VesselsFixture,
}

async fn reconcile_terminal_bound_change_request(
    checkout_present: bool,
    vessels_are: VesselsAre,
    untouched_checkout: bool,
) -> TerminalChangeRequestReconcile {
    let checkouts = engine_checkouts("host-a", "convoy-a");
    let repo_ref = RepositoryKey("repo-a".to_string());

    let mut spec = bare_spec();
    spec.repositories = vec![repository("https://github.com/example/repo-a", "main")];
    if untouched_checkout {
        let context_repo_ref = RepositoryKey("repo-context".to_string());
        spec.repositories.push(
            flotilla_resources::ConvoyRepositorySpec::builder()
                .url("https://example.com/repo-context".to_string())
                .repo_ref(context_repo_ref)
                .source_ref("main".to_string())
                .target_ref("main".to_string())
                .workspace_slug("repo-context".to_string())
                .subpaths(Vec::new())
                .build(),
        );
    }
    spec.declare_subjects(
        Vec::new(),
        Some(
            BoundChangeRequest::builder()
                .id("42".to_string())
                .repository_ref(repo_ref.clone())
                .title("bound terminal change request".to_string())
                .build(),
        ),
    )
    .expect("subjects");
    let source = landing(&checkouts.launch("convoy-a"), spec, Some(ExitDeclaration::standard_table()));

    let not_landed = Inspection { landed: Some(false), ..Inspection::default() };
    let checkout_launch = checkout_present.then(|| {
        put_inspected(&checkouts, "convoy-a", "checkout-a", (&repo_ref, "feature/bound-cr", "/tmp/checkout-a"), not_landed.clone())
    });
    if untouched_checkout {
        put_inspected(
            &checkouts,
            "convoy-a",
            "checkout-context",
            (&RepositoryKey("repo-context".to_string()), "main", "/tmp/checkout-context"),
            not_landed,
        );
    }

    let mut change_requests = ChangeRequests::new();
    observed(&mut change_requests, ("example/repo-a", 42), "host-a", merged_change_request_status(timestamp(40)));

    let vessels = launch_vessels(&source, vessels_are);

    let evaluation = evaluate_landing_settlement(
        &source,
        &held_checkouts(&checkouts),
        &vessels.vessels.of_convoy(source.name()).expect("vessel launches"),
        &change_requests,
        &[],
        Duration::from_secs(180),
        timestamp(40),
    );
    let settlement = landing_judgement(&change_requests, &source, &checkouts, &vessels, timestamp(40));
    TerminalChangeRequestReconcile { evaluation, settlement, convoy: source, change_requests, checkouts, checkout_launch, vessels }
}

#[tokio::test(start_paused = true)]
async fn terminal_bound_change_request_settles_checkout_without_own_landed_evidence() {
    let TerminalChangeRequestReconcile { settlement, .. } = reconcile_terminal_bound_change_request(true, VesselsAre::Live, false).await;

    assert_eq!(settlement.disposition.as_deref(), Some("merged"));
}

// #3710: a merged record older than the observer TTL still settles Landing;
// no refresh of its checks or reviews is necessary.
#[tokio::test(start_paused = true)]
async fn landing_settles_on_merged_record_older_than_stale_after() {
    let TerminalChangeRequestReconcile { convoy, mut change_requests, checkouts, vessels, .. } =
        reconcile_terminal_bound_change_request(true, VesselsAre::Live, false).await;
    let old = timestamp(40) - chrono::Duration::hours(1);
    for record in change_requests.values_mut() {
        let status = record.status.as_mut().expect("status");
        status.state.observed_at = old;
        status.checks.observed_at = old;
        status.review.actionable_at_head.observed_at = old;
    }
    let settlement = landing_judgement(&change_requests, &convoy, &checkouts, &vessels, timestamp(40));
    assert!(settlement.disposition.is_some(), "{:?}", settlement.evaluation.unmet);
}

#[tokio::test(start_paused = true)]
async fn terminal_bound_change_request_discharges_missing_checkout_after_vessel_teardown() {
    let TerminalChangeRequestReconcile { settlement, .. } = reconcile_terminal_bound_change_request(false, VesselsAre::Ended, false).await;

    assert_eq!(settlement.disposition.as_deref(), Some("merged"));
    // The expectation is named as dropped, with each released vessel that could have read it.
    let [discharge] = settlement.evaluation.discharged.as_slice() else {
        panic!("one discharged expectation: {:?}", settlement.evaluation.discharged)
    };
    assert_eq!(discharge.expectation, UnmetSettlementExpectation::MissingCheckout { checkout: "repo-a".into() });
    let mut ended = discharge
        .ended_vessels
        .iter()
        .map(|vessel| (flotilla_resources::convoy::launch_of(&vessel.launch), vessel.reading.as_str()))
        .collect::<Vec<_>>();
    ended.sort();
    assert_eq!(ended, [("convoy-a-implement", "Released"), ("convoy-a-review", "Released")]);
}

#[tokio::test(start_paused = true)]
async fn terminal_bound_change_request_keeps_missing_checkout_expectation_for_live_vessel() {
    let TerminalChangeRequestReconcile { settlement, .. } = reconcile_terminal_bound_change_request(false, VesselsAre::Live, false).await;

    assert_eq!(settlement.disposition, None);
}

// A vessel not created yet has not ended: absent is not an end, so the unread checkout still
// holds Landing.
#[tokio::test(start_paused = true)]
async fn terminal_bound_change_request_keeps_missing_checkout_expectation_before_any_vessel_is_created() {
    let TerminalChangeRequestReconcile { settlement, .. } =
        reconcile_terminal_bound_change_request(false, VesselsAre::NotCreated, false).await;

    assert_eq!(settlement.disposition, None);
    assert_eq!(settlement.evaluation.unmet, [UnmetSettlementExpectation::MissingCheckout { checkout: "repo-a".into() }]);
    assert!(settlement.evaluation.discharged.is_empty());
}

// A held checkout only requested, never realised, is not there yet: with its vessel live and the
// bound change request merged, it still holds Landing.
#[tokio::test(start_paused = true)]
async fn terminal_bound_change_request_keeps_requested_checkout_expectation_for_live_vessel() {
    let TerminalChangeRequestReconcile { convoy, change_requests, checkouts, vessels, .. } =
        reconcile_terminal_bound_change_request(false, VesselsAre::Live, false).await;
    checkouts.request(
        "checkout-a",
        &CheckoutSpec::Observed(ObservedCheckoutSpec {
            r#ref: "feature/bound-cr".to_string(),
            path: "/tmp/checkout-a".to_string(),
            repo_ref: RepositoryKey("repo-a".to_string()),
            host_ref: checkouts.home.clone(),
            is_main: false,
        }),
        Some(&checkouts.holder("convoy-a")),
    );
    let settlement = landing_judgement(&change_requests, &convoy, &checkouts, &vessels, timestamp(40));

    assert_eq!(settlement.disposition, None);
    assert_eq!(settlement.evaluation.unmet, [UnmetSettlementExpectation::MissingCheckout { checkout: "checkout-a".into() }]);
}

// A held checkout realised before it ended stands: the bound change request settles the launch
// while its vessel is still live.
#[tokio::test(start_paused = true)]
async fn terminal_bound_change_request_settles_with_an_ended_inspected_checkout_for_live_vessel() {
    let TerminalChangeRequestReconcile { convoy, change_requests, checkouts, checkout_launch, vessels, .. } =
        reconcile_terminal_bound_change_request(true, VesselsAre::Live, false).await;
    checkouts.finish(&checkout_launch.expect("checkout launch"), Ending::Lost("gone"));
    let settlement = landing_judgement(&change_requests, &convoy, &checkouts, &vessels, timestamp(40));

    assert_eq!(settlement.disposition.as_deref(), Some("merged"), "{:?}", settlement.evaluation.unmet);
}

#[tokio::test(start_paused = true)]
async fn merged_change_request_discharges_present_context_checkout_without_change_request() {
    let TerminalChangeRequestReconcile { evaluation, settlement, .. } =
        reconcile_terminal_bound_change_request(true, VesselsAre::Live, true).await;

    assert!(evaluation.satisfied, "the untouched context checkout must not block the merged exit: {:?}", evaluation.unmet);
    assert!(evaluation.unmet.is_empty());
    assert_eq!(settlement.disposition.as_deref(), Some("merged"), "the merged disposition settles the convoy");
}

#[tokio::test(start_paused = true)]
async fn federated_open_checkout_holds_landing_on_authority_host() {
    let remote_checkouts = engine_checkouts("feta", "cross-host");
    let mut spec = bare_spec();
    spec.r#ref = Some("feature/open-pr".to_string());
    spec.repositories.push(repository("https://github.com/flotilla-org/flotilla", "feature/open-pr"));
    let mut current = landing(&remote_checkouts.launch("cross-host"), spec, Some(ExitDeclaration::standard_table()));

    put_inspected(
        &remote_checkouts,
        "cross-host",
        "remote-checkout",
        (&RepositoryKey("repo-a".to_string()), "feature/open-pr", "/remote/worktree"),
        Inspection { landed: Some(false), change_request: Some(42), ..Inspection::default() },
    );
    // The forge observation found the change request open.
    let open = ChangeRequestStatus {
        state: Observation::known(ObservedChangeRequestState::Open, timestamp(40)),
        ..merged_change_request_status(timestamp(40))
    };
    // What the controller reads: the remote checkout held for the launch, and the observed record.
    let mut change_requests = ChangeRequests::new();
    observed(&mut change_requests, ("flotilla-org/flotilla", 42), "feta", open);
    let state_of = |subject: &Subject| {
        let address = flotilla_resources::address::subject_address(subject, &[]).ok()?;
        change_requests.get(&flotilla_resources::address::record_name(&address)?)?.status.as_ref()?.state.value
    };
    let subjects = flotilla_resources::observed_change_request_subjects(&current, &held_checkouts(&remote_checkouts), &[], &state_of)
        .expect("remote checkout evidence");
    assert_eq!(subjects.len(), 1, "the remote checkout's change request is found on its branch");
    // The controller links it; the convoy then reads it as a produced subject, observed as a
    // submission.
    for subject in subjects {
        link(&mut current, subject);
    }
    let due = flotilla_resources::promises::due_observations(
        &current,
        &change_requests,
        &BTreeMap::new(),
        &[],
        timestamp(40),
        Duration::from_secs(180),
    );
    assert!(
        matches!(due.as_slice(), [due] if matches!(due.operation, flotilla_resources::promises::PromiseOperation::Submit { .. })),
        "the discovered PR is observed as a submission before exit evaluation"
    );
    let settlement = landing_judgement(&change_requests, &current, &remote_checkouts, &VesselsFixture::default(), timestamp(40));
    assert_eq!(settlement.disposition, None, "an open remote change request must hold Landing");
}

// #2613: settlement is terminal once merge has been recognised. Collecting the
// evidence afterwards must not undo it; without recognition, absence still holds.
#[tokio::test(start_paused = true)]
async fn collected_merge_evidence_preserves_settlement() {
    // Every combination of both deletion orders and recognised/unrecognised merge.
    for recognise_merge in [false, true] {
        for checkout_first in [false, true] {
            let TerminalChangeRequestReconcile { settlement, mut convoy, mut change_requests, checkouts, checkout_launch, .. } =
                reconcile_terminal_bound_change_request(true, VesselsAre::Live, false).await;
            if recognise_merge {
                // The engine delivered the launch: it reads Landed with the disposition.
                let disposition = settlement.disposition.clone().expect("merged exit");
                convoy.launch.ended = Some(ConvoyEnding::Held(ConvoyEnd::Delivered { disposition }, timestamp(40)));
                convoy = running(convoy.launch, convoy.notes);
                assert_eq!(convoy.phase, ConvoyPhase::Landed);
            }
            if !recognise_merge {
                let name = cr_name("github.com", "example/repo-a", 42);
                let status = change_requests.get_mut(&name).and_then(|record| record.status.as_mut()).expect("CR status");
                status.state = Observation::known(ObservedChangeRequestState::Open, timestamp(40));
            }
            for delete_checkout in [checkout_first, !checkout_first] {
                if delete_checkout {
                    // Its home releases it: the launch ends.
                    checkouts.finish(checkout_launch.as_deref().expect("checkout present"), Ending::Released);
                } else {
                    change_requests.remove(&cr_name("github.com", "example/repo-a", 42)).expect("collect CR");
                }
                let checkout_objects = held_checkouts(&checkouts);
                let evaluation = evaluate_landing_settlement(
                    &convoy,
                    &checkout_objects,
                    &[],
                    &change_requests,
                    &[],
                    Duration::from_secs(180),
                    timestamp(40),
                );
                if recognise_merge {
                    assert!(evaluation.satisfied, "Landed settlement must survive collection: {:?}", evaluation.unmet);
                    assert!(evaluation.unmet.is_empty());
                } else {
                    assert!(!evaluation.satisfied, "unrecognised merge cannot discharge missing evidence");
                    let judgement = landing_judgement(&change_requests, &convoy, &checkouts, &VesselsFixture::default(), timestamp(40));
                    assert_eq!(judgement.disposition, None, "an unrecognised merge is not delivered");
                }
            }
        }
    }
}

// ADR 0061 / #2979: the first merged PR must not settle a three-PR crew.
// Duplicate observation cannot settle after a partial merge; the promises keep
// their states and submission evidence without any completion command.
#[tokio::test(start_paused = true)]
async fn three_pr_promises_hold_completion_and_landing() {
    use flotilla_resources::promises::{
        due_observations, DispatchPromise, PromiseKind, PromiseOperation, PromiseSource, PromiseState, Submission,
    };
    // Span settlement before launch, during active work, and after interruption,
    // with each number of duplicate observations.
    for vessel_is in [None, Some(false), Some(true)] {
        for duplicates in 1..=3usize {
            let home = EngineHome::open_in("host-a", "flotilla");
            let mut declared = flotilla_resources::implement_review_workflow_spec();
            declared.vessels[0].crew.retain(|crew| crew.role == "coder");
            declared.vessels[0].crew[0].completion_conditions.clear();
            declared.vessels[0].crew[0].promises.clear();
            declared.vessels[0].crew[0].deliverer = false;
            let mut frozen = workflow(declared.vessels);
            frozen.exit = declared.exit;
            let mut spec = bare_spec();
            spec.promises = (1..=3)
                .map(|number| DispatchPromise {
                    label: format!("B{number}"),
                    kind: PromiseKind::Pr,
                    vessel: "work".into(),
                    role: "coder".into(),
                })
                .collect();
            let launch = home.admit("three-pr", spec, frozen).await;
            if let Some(lost) = vessel_is {
                let vessels = &home.engine.engine.vessels;
                let vessel = vessels.request(&launch, "work", "host-a");
                vessels.ready(&vessel, "env");
                if lost {
                    vessels.step(&vessel, VesselStep::Lost { reason: "gone".into() });
                }
            }
            let engine = home.convoys.path();
            let mut requests = ChangeRequests::new();
            // The controller's observer: each pass observes what the records settle.
            let observe = async |requests: &ChangeRequests, at| loop {
                let current = home.convoy(&launch);
                let due = due_observations(&current, requests, &BTreeMap::new(), &[], at, Duration::from_secs(180));
                if due.is_empty() {
                    return current;
                }
                for due in due {
                    engine.promise(&current.launch, &due.vessel, &due.role, &due.operation, Actor::Observer).await.expect("observed");
                }
            };
            for number in 1..=3 {
                let submission = Submission {
                    reference: format!("cr/github.com/flotilla-org/flotilla/{number}"),
                    metadata: BTreeMap::new(),
                    submitted_at: Some(timestamp(30)),
                    verdict: None,
                };
                observed(&mut requests, ("flotilla-org/flotilla", number), "host-a", merged_change_request_status(timestamp(40)));
                let submit =
                    PromiseOperation::Submit { id: format!("B{number}"), kind: PromiseKind::Pr, source: PromiseSource::Crew, submission };
                let held = home.convoy(&launch).launch;
                engine.promise(&held, "work", "coder", &submit, Actor::Crew).await.expect("submit");
                for _ in 0..=duplicates {
                    let current = observe(&requests, timestamp(55)).await;
                    let promises = &current.launch.promises["work"]["coder"];
                    assert_eq!(promises.iter().filter(|promise| promise.state == PromiseState::Kept).count(), number as usize);
                    let evidence = evaluate_landing_settlement(
                        &current,
                        &BTreeMap::new(),
                        &[],
                        &requests,
                        &[],
                        Duration::from_secs(180),
                        timestamp(55),
                    );
                    assert_eq!(evidence.satisfied, number == 3);
                    assert_eq!(evidence.promises.len(), 3);
                }
            }
            let settled = observe(&requests, timestamp(65)).await;
            assert_eq!(settled.phase, ConvoyPhase::Landing);
        }
    }
}

// Behaviour: a repository whose change request landed on a target other than the one it
// declared is a target mismatch; one that landed on its declared target, or has no landing
// evidence, is not.
#[tokio::test]
async fn a_landing_on_another_target_is_a_target_mismatch() {
    let mut spec = bare_spec();
    spec.repositories = vec![repository("https://github.com/example/repo-a", "main")];
    let convoy = landing("convoy-a#1", spec, Some(ExitDeclaration::standard_table()));
    for (observed, mismatched) in [(Some("release"), true), (Some("main"), false), (None, false)] {
        let checkouts = engine_checkouts("host-a", "convoy-a");
        put_inspected(
            &checkouts,
            "convoy-a",
            "checkout-a",
            (&RepositoryKey("repo-a".to_string()), "feature/lifecycle", "/tmp/checkout-a"),
            Inspection {
                landed: Some(true),
                landed_evidence: Some(Landed {
                    change_request: 42,
                    merged_at: None,
                    target_ref: observed.map(str::to_owned),
                    head_in_merged_head: true,
                }),
                ..Inspection::default()
            },
        );
        let mismatches = flotilla_resources::convoy::reconcile::target_mismatches(&convoy, &held_checkouts(&checkouts));
        if mismatched {
            assert_eq!(mismatches.len(), 1, "{observed:?}");
            assert_eq!(
                (
                    mismatches[0].change_request_id.as_str(),
                    mismatches[0].declared_target_ref.as_str(),
                    mismatches[0].observed_target_ref.as_str()
                ),
                ("42", "main", "release")
            );
        } else {
            assert!(mismatches.is_empty(), "{observed:?}: {mismatches:?}");
        }
    }
}

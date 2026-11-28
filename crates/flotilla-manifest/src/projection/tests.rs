use flotilla_store_memory::InMemoryBackend;
use std::collections::BTreeMap;

use flotilla_protocol::{
    result_set::{AwarenessCounts, AwarenessEntry, AwarenessKind, AwarenessNode, AwarenessState, CleatEndpoint, CrewMemberSummary},
    EnvironmentKind, HostName, IssueRef, IssueSource, RepoKey, RepositoryKey, ResourceRef,
};
use flotilla_resources::{
    ChangeRequestReviewObservation, ChangeRequestStatus, Observation, ObservedChangeRequestState, ObservedChecks, ObservedMergeability,
    ObservedReviewDecision,
};

use super::*;
use crate::{
    entity,
    keys::{
        KEY_CHANGE_REQUEST_NUMBER, KEY_CONVOY, KEY_CONVOY_NAME, KEY_COUNT_CHECKOUTS, KEY_COUNT_ISSUES, KEY_COUNT_TOTAL, KEY_DISPLAY_LABEL,
        KEY_DISPLAY_LABEL_MEDIUM, KEY_DISPLAY_LABEL_SHORT, KEY_ENTITY_ID, KEY_ENTITY_KIND, KEY_PRIMARY_ACTION_RECIPE,
        KEY_PRIMARY_ACTION_TARGET, KEY_ROLE, KEY_ROLE_HOLD, KEY_ROLE_NAME, KEY_SOURCE, KEY_STATUS_ATTENTION, KEY_STATUS_STATE,
        KEY_SUMMARY_TEXT, KEY_VESSEL, KEY_WORKSPACE_PRIMARY_STATE, KEY_WORKSPACE_PRIMARY_TARGET, SEGMENT_PROJECT, SEGMENT_REPO,
    },
    recipe::{FlotillaRecipes, ViewerBinding, ViewerBindings},
};

fn mint() -> FlotillaRecipes {
    FlotillaRecipes::new("flotilla")
}

fn convoy_ref(namespace: &str, name: &str) -> ResourceRef {
    ResourceRef::new("flotilla/v1", "Convoy", namespace, name).on_host(HostName::new("kiwi"))
}

#[bon::builder]
fn vessel(convoy: &ResourceRef, name: &str, phase: WorkPhase, materialize: Option<&str>) -> VesselRow {
    VesselRow::builder()
        .readiness(Readiness {
            state: if materialize.is_some() { ReadinessState::Ready } else { ReadinessState::Unknown },
            blockers: Vec::new(),
        })
        .resource(convoy.subresource(format!("vessels/{name}")))
        .name(name)
        .phase(phase)
        .host(HostName::new("feta"))
        .maybe_materialize(materialize.map(str::to_owned))
        .build()
}

fn find_entity<'a>(patches: &'a [MetadataPatch], entity: &EntityRef) -> &'a MetadataPatch {
    patches.iter().find(|patch| patch.target == MetadataTarget::Entity(entity.clone())).unwrap_or_else(|| panic!("no patch for {entity:?}"))
}

fn text(patch: &MetadataPatch, key: &str) -> String {
    match &patch.set.get(key).unwrap_or_else(|| panic!("no {key} on {:?}", patch.target)).value {
        MetadataValue::Text(value) => value.clone(),
        other => panic!("{key} is not text: {other:?}"),
    }
}

fn catalog_input(convoys: &[ConvoyRow]) -> CatalogInput<'_> {
    CatalogInput { subjects: None, awareness: None, convoys, independents: &[], standing_roles: &[], project_repositories: &[] }
}

#[derive(bon::Builder)]
struct ReadinessCase {
    name: &'static str,
    state: Option<ObservedChangeRequestState>,
    checks: Option<ObservedChecks>,
    mergeable: Option<ObservedMergeability>,
    review_decision: Option<ObservedReviewDecision>,
    actionable: Option<bool>,
    landed: bool,
    expected: ChangeRequestReadiness,
}

#[test]
fn change_request_readiness_precedence_and_unknown_evidence() {
    use ChangeRequestReadiness as Readiness;
    use ObservedChangeRequestState as State;
    use ObservedChecks as Checks;
    use ObservedMergeability as Mergeability;
    use ObservedReviewDecision as Review;

    let cases = [
        ReadinessCase::builder()
            .name("closed beats failures")
            .state(State::Closed)
            .checks(Checks::Fail)
            .mergeable(Mergeability::Conflicting)
            .review_decision(Review::ChangesRequested)
            .actionable(true)
            .landed(false)
            .expected(Readiness::Closed)
            .build(),
        ReadinessCase::builder()
            .name("merged awaiting landing")
            .state(State::Merged)
            .checks(Checks::Fail)
            .mergeable(Mergeability::Conflicting)
            .review_decision(Review::ChangesRequested)
            .actionable(true)
            .landed(false)
            .expected(Readiness::MergedNotLanded)
            .build(),
        ReadinessCase::builder()
            .name("merged and landed")
            .state(State::Merged)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .actionable(false)
            .landed(true)
            .expected(Readiness::Closed)
            .build(),
        ReadinessCase::builder()
            .name("draft beats conflict")
            .state(State::Draft)
            .checks(Checks::Fail)
            .mergeable(Mergeability::Conflicting)
            .review_decision(Review::ChangesRequested)
            .actionable(true)
            .landed(false)
            .expected(Readiness::Draft)
            .build(),
        ReadinessCase::builder()
            .name("conflict beats failing CI")
            .state(State::Open)
            .checks(Checks::Fail)
            .mergeable(Mergeability::Conflicting)
            .review_decision(Review::ChangesRequested)
            .actionable(true)
            .landed(false)
            .expected(Readiness::Conflicting)
            .build(),
        ReadinessCase::builder()
            .name("failing CI beats review")
            .state(State::Open)
            .checks(Checks::Fail)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::ChangesRequested)
            .actionable(true)
            .landed(false)
            .expected(Readiness::CiFailing)
            .build(),
        ReadinessCase::builder()
            .name("actionable feedback")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .actionable(true)
            .landed(false)
            .expected(Readiness::AwaitingReviewResponse)
            .build(),
        ReadinessCase::builder()
            .name("changes requested")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::ChangesRequested)
            .actionable(false)
            .landed(false)
            .expected(Readiness::AwaitingReviewResponse)
            .build(),
        ReadinessCase::builder()
            .name("review required")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Required)
            .actionable(false)
            .landed(false)
            .expected(Readiness::ReviewRequired)
            .build(),
        ReadinessCase::builder()
            .name("approved")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .actionable(false)
            .landed(false)
            .expected(Readiness::ReadyToMerge)
            .build(),
        ReadinessCase::builder()
            .name("no review required")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::None)
            .actionable(false)
            .landed(false)
            .expected(Readiness::ReadyToMerge)
            .build(),
        ReadinessCase::builder()
            .name("pending checks")
            .state(State::Open)
            .checks(Checks::Pending)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .actionable(false)
            .landed(false)
            .expected(Readiness::ChecksPending)
            .build(),
        // Run 4 R4-4: Forgejo's unknown mergeability while checks run names no review.
        ReadinessCase::builder()
            .name("pending checks, unknown mergeability, no review")
            .state(State::Open)
            .checks(Checks::Pending)
            .maybe_mergeable(None)
            .review_decision(Review::None)
            .actionable(false)
            .landed(false)
            .expected(Readiness::ChecksPending)
            .build(),
        ReadinessCase::builder()
            .name("a review response beats pending checks")
            .state(State::Open)
            .checks(Checks::Pending)
            .maybe_mergeable(None)
            .review_decision(Review::Approved)
            .actionable(true)
            .landed(false)
            .expected(Readiness::AwaitingReviewResponse)
            .build(),
        ReadinessCase::builder()
            .name("pending checks beat a required review")
            .state(State::Open)
            .checks(Checks::Pending)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Required)
            .actionable(false)
            .landed(false)
            .expected(Readiness::ChecksPending)
            .build(),
        ReadinessCase::builder()
            .name("unknown checks")
            .state(State::Open)
            .maybe_checks(None)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .actionable(false)
            .landed(false)
            .expected(Readiness::Unknown)
            .build(),
        ReadinessCase::builder()
            .name("unknown mergeability")
            .state(State::Open)
            .checks(Checks::Pass)
            .maybe_mergeable(None)
            .review_decision(Review::Approved)
            .actionable(false)
            .landed(false)
            .expected(Readiness::Unknown)
            .build(),
        ReadinessCase::builder()
            .name("unknown review decision")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .maybe_review_decision(None)
            .actionable(false)
            .landed(false)
            .expected(Readiness::Unknown)
            .build(),
        ReadinessCase::builder()
            .name("unknown feedback")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .maybe_actionable(None)
            .landed(false)
            .expected(Readiness::Unknown)
            .build(),
        ReadinessCase::builder()
            .name("unknown state")
            .maybe_state(None)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .actionable(false)
            .landed(false)
            .expected(Readiness::Unknown)
            .build(),
    ];
    for case in cases {
        let status = ChangeRequestStatus {
            title: Observation::default(),
            author: Observation::default(),
            review_decision: Observation { value: case.review_decision, ..Observation::default() },
            review_requested_from_owner: Observation::default(),
            state: Observation { value: case.state, ..Observation::default() },
            head_sha: Observation::default(),
            checks: Observation { value: case.checks, ..Observation::default() },
            review: ChangeRequestReviewObservation { actionable_at_head: Observation { value: case.actionable, ..Observation::default() } },
            mergeable: Observation { value: case.mergeable, ..Observation::default() },
        };
        assert_eq!(change_request_readiness(&status, case.landed), case.expected, "{}", case.name);
    }
}

#[test]
fn change_request_readiness_uses_adr_wire_values() {
    use ChangeRequestReadiness as Readiness;

    for (readiness, expected) in [
        (Readiness::ReadyToMerge, "ready_to_merge"),
        (Readiness::AwaitingReviewResponse, "awaiting_review_response"),
        (Readiness::ChecksPending, "checks_pending"),
        (Readiness::ReviewRequired, "review_required"),
        (Readiness::Unknown, "unknown"),
        (Readiness::CiFailing, "ci_failing"),
        (Readiness::Conflicting, "conflicting"),
        (Readiness::Draft, "draft"),
        (Readiness::MergedNotLanded, "merged_not_landed"),
        (Readiness::Closed, "closed"),
    ] {
        assert_eq!(readiness.as_str(), expected);
    }
}

/// The host-path facts publications replaced (#4401); nothing writes them any more.
const RETIRED_DIRECT_KEYS: [&str; 4] =
    ["action.primary.direct.transport", "action.primary.direct.host", "action.primary.direct.runtime_root", "action.primary.direct.daemon"];

const PUBLICATION_KEYS: [&str; 4] = [
    KEY_PRIMARY_DIRECT_PUBLICATION_SCOPE,
    KEY_PRIMARY_DIRECT_PUBLICATION_NAME,
    KEY_PRIMARY_DIRECT_PUBLICATION_LABEL,
    KEY_PRIMARY_DIRECT_SESSION,
];

/// The scope a host's Tender instance publishes its own endpoints under, as a viewer binds it.
const FETA_INSTANCE: &str = "tender/f3e7";

fn bound(scope: &str, name: &str) -> ViewerBinding {
    ViewerBinding { scope: scope.to_owned(), name: name.to_owned(), reachable: Ok(()) }
}

/// A viewer whose Tender instance reaches the test vessels' and feta's Cleat publications.
fn with_tender() -> FlotillaRecipes {
    mint().with_bindings(ViewerBindings::new(Ok(vec![
        bound("vessel/convoy-remote-coder#3", "cleat/work"),
        bound("vessel/convoy-ssh-coder#1", "cleat/b1"),
        bound(FETA_INSTANCE, "cleat/feta/default"),
    ])))
}

/// A running vessel `coder` of convoy `remote`, placed as Vessel `convoy-remote-coder#3`, whose
/// session cleat daemon generation `work@3` holds.
fn placed_convoy() -> ConvoyRow {
    let reference = convoy_ref("dev", "remote");
    let mut terminal = vessel().convoy(&reference).name("coder").phase(WorkPhase::Running).materialize("terminal-remote-coder").call();
    terminal.vessel_resource =
        Some(ResourceRef::new("flotilla/v1", "Vessel", "dev", "convoy-remote-coder#3").on_host(HostName::new("feta")));
    terminal.cleat_endpoint = Some(CleatEndpoint {
        runtime_root: "/var/lib/flotilla/cleat".to_owned(),
        daemon: "work@3".to_owned(),
        session: "session-42".to_owned(),
    });
    terminal.environment_kind = Some(EnvironmentKind::Direct);
    ConvoyRow::builder()
        .home(reference.host.clone().expect("test convoy is homed"))
        .resource(reference)
        .name("remote")
        .project_ref("flotilla")
        .workflow_ref("implement")
        .phase(ConvoyPhase::Active)
        .message("waiting for a reviewer")
        .vessels(vec![terminal])
        .build()
}

// #4401: a vessel's Cleat daemon is named by its Tender publication, `vessel/<Vessel name>` and
// `cleat/<logical daemon>`, whatever its environment and whichever machine carries it, beside
// the session and the recipe. No host path is written for any of them.
#[test]
fn a_vessels_cleat_daemon_is_named_by_its_publication_wherever_it_runs() {
    let vessel_entity = entity::vessel("kiwi", "remote", "coder").expect("valid address");
    for (kind, carried_by) in [
        (Some(EnvironmentKind::Direct), None),
        (Some(EnvironmentKind::Direct), Some("b1")),
        (Some(EnvironmentKind::Provisioned), None),
        (Some(EnvironmentKind::Provisioned), Some("b1")),
        (None, None),
    ] {
        let mut convoy = placed_convoy();
        convoy.vessels[0].environment_kind = kind;
        convoy.vessels[0].carried_by = carried_by.map(HostName::new);
        let catalog = project_catalog(&catalog_input(&[convoy]), &with_tender());
        let patches = catalog.reassert_patches();
        let patch = find_entity(&patches, &vessel_entity);
        let case = format!("{kind:?} carried by {carried_by:?}");
        assert_eq!(text(patch, KEY_PRIMARY_DIRECT_PUBLICATION_SCOPE), "vessel/convoy-remote-coder#3", "{case}");
        assert_eq!(text(patch, KEY_PRIMARY_DIRECT_PUBLICATION_NAME), "cleat/work", "{case}");
        assert_eq!(text(patch, KEY_PRIMARY_DIRECT_PUBLICATION_LABEL), "cleat", "{case}");
        assert_eq!(text(patch, KEY_PRIMARY_DIRECT_SESSION), "session-42", "{case}");
        assert_eq!(text(patch, KEY_PRIMARY_ACTION_RECIPE), "'flotilla' attach --host 'feta' 'terminal-remote-coder'", "{case}");
        assert!(!patch.set.contains_key(KEY_PRIMARY_DIRECT_REASON), "{case}");
        for patch in &patches {
            for key in RETIRED_DIRECT_KEYS {
                assert!(
                    !patch.set.contains_key(key) && !patch.unset.iter().any(|unset| unset == key),
                    "{case}: {key} on {:?}",
                    patch.target
                );
            }
        }
    }
}

// A viewer whose Tender instance cannot reach the publication cannot bind it: with no Tender,
// with one not paired with the publisher's, or with a Binding whose publisher is gone, the reason
// says so, the recipe stays, and none of the publication's facts are written.
#[test]
fn a_viewer_that_cannot_reach_the_publication_says_why() {
    let vessel_entity = entity::vessel("kiwi", "remote", "coder").expect("valid address");
    let viewer = |listing| mint().with_bindings(ViewerBindings::new(listing));
    let unreachable =
        ViewerBinding { reachable: Err("its publisher is unavailable".to_owned()), ..bound("vessel/convoy-remote-coder#3", "cleat/work") };
    for (viewer, reason) in [
        (mint(), "no Tender instance reachable from this viewer"),
        (viewer(Err("no Tender instance reachable at /run/user/1000/tender/control".to_owned())), "no Tender instance reachable at"),
        (viewer(Ok(vec![bound(FETA_INSTANCE, "cleat/feta/default")])), "this viewer's Tender instance has no Binding of vessel/"),
        (
            viewer(Ok(vec![unreachable])),
            "this viewer's Tender instance cannot reach vessel/convoy-remote-coder#3:cleat/work: its publisher",
        ),
    ] {
        let catalog = project_catalog(&catalog_input(&[placed_convoy()]), &viewer);
        let patch = find_entity(&catalog.reassert_patches(), &vessel_entity).clone();
        assert!(text(&patch, KEY_PRIMARY_DIRECT_REASON).starts_with(reason), "{patch:?}");
        assert!(text(&patch, KEY_PRIMARY_DIRECT_REASON).ends_with("; use flotilla attach"), "{patch:?}");
        assert!(patch.set.contains_key(KEY_PRIMARY_ACTION_RECIPE));
        for key in PUBLICATION_KEYS {
            assert!(!patch.set.contains_key(key), "{reason}: {key}");
        }
    }
}

/// A live independent session `scratch` on feta, held by its daemon generation `default@2`.
fn independent(endpoint: bool) -> IndependentRow {
    IndependentRow::builder()
        .resource(ResourceRef::new("flotilla/v1", "TerminalSession", "dev", "scratch").on_host(HostName::new("feta")))
        .name("scratch")
        .host(HostName::new("feta"))
        .attach("scratch")
        .maybe_cleat_endpoint(endpoint.then(|| CleatEndpoint {
            runtime_root: "/run/cleat".to_owned(),
            daemon: "default@2".to_owned(),
            session: "scratch".to_owned(),
        }))
        .phase(SessionPhase::Running)
        .build()
}

fn independent_patch(row: IndependentRow, viewer: &FlotillaRecipes) -> MetadataPatch {
    let input = CatalogInput {
        subjects: None,
        awareness: None,
        convoys: &[],
        independents: &[row],
        standing_roles: &[],
        project_repositories: &[],
    };
    find_entity(&project_catalog(&input, viewer).reassert_patches(), &entity::session("feta", "scratch")).clone()
}

// A session in no vessel attaches directly too: its daemon is published under its host's own
// Tender scope, named for the host, and the viewer takes the scope from its Binding of it.
#[test]
fn an_independent_session_is_named_by_its_hosts_publication() {
    let patch = independent_patch(independent(true), &with_tender());
    assert_eq!(text(&patch, KEY_PRIMARY_DIRECT_PUBLICATION_SCOPE), FETA_INSTANCE);
    assert_eq!(text(&patch, KEY_PRIMARY_DIRECT_PUBLICATION_NAME), "cleat/feta/default");
    assert_eq!(text(&patch, KEY_PRIMARY_DIRECT_PUBLICATION_LABEL), "cleat");
    assert_eq!(text(&patch, KEY_PRIMARY_DIRECT_SESSION), "scratch");
    assert!(!patch.set.contains_key(KEY_PRIMARY_DIRECT_REASON));

    let elsewhere = mint().with_bindings(ViewerBindings::new(Ok(vec![
        bound(FETA_INSTANCE, "cleat/feta/default"),
        bound("tender/0a9c", "cleat/feta/default"),
    ])));
    for (row, viewer, reason) in [
        (independent(false), with_tender(), "no observed Cleat daemon endpoint"),
        (independent(true), mint(), "no Tender instance reachable"),
        (independent(true), elsewhere, "this viewer's Tender instance has Bindings of cleat/feta/default in a host's own scope from more"),
    ] {
        let patch = independent_patch(row, &viewer);
        assert!(text(&patch, KEY_PRIMARY_DIRECT_REASON).starts_with(reason), "{patch:?}");
        for key in PUBLICATION_KEYS {
            assert!(!patch.set.contains_key(key), "{reason}: {key}");
        }
    }
}

// The publication's facts leave together, with a reason in their place, when the endpoint is
// no longer observed or the vessel is not placed; the recipe leaves with its session.
#[test]
fn publication_facts_are_withdrawn_together() {
    let vessel_entity = entity::vessel("kiwi", "remote", "coder").expect("valid address");
    let published = project_catalog(&catalog_input(&[placed_convoy()]), &with_tender());

    let mut endpoint_lost = placed_convoy();
    endpoint_lost.vessels[0].cleat_endpoint = None;
    let mut unplaced = placed_convoy();
    unplaced.vessels[0].vessel_resource = None;
    for (convoy, reason) in [(endpoint_lost, "no observed Cleat daemon endpoint"), (unplaced, "vessel is not placed")] {
        let projected = project_catalog(&catalog_input(&[convoy]), &with_tender());
        let diff = projected.diff_patches(&published);
        let patch = find_entity(&diff, &vessel_entity);
        for key in PUBLICATION_KEYS {
            assert!(patch.unset.contains(&key.to_owned()), "{reason}: {key}");
        }
        assert!(text(patch, KEY_PRIMARY_DIRECT_REASON).starts_with(reason));
        assert!(!patch.unset.contains(&KEY_PRIMARY_ACTION_RECIPE.to_owned()));
    }

    let mut withdrawn = placed_convoy();
    withdrawn.vessels[0].materialize = None;
    withdrawn.vessels[0].cleat_endpoint = None;
    let projected = project_catalog(&catalog_input(&[withdrawn]), &with_tender());
    let diff = projected.diff_patches(&published);
    let withdrawal = find_entity(&diff, &vessel_entity);
    assert!(withdrawal.unset.contains(&KEY_PRIMARY_DIRECT_PUBLICATION_SCOPE.to_owned()));
    assert!(withdrawal.unset.contains(&KEY_PRIMARY_ACTION_RECIPE.to_owned()));
}

// #4021: a vessel on an SSH host opens through its acting daemon's recipe; the machine it runs
// on is information. Its daemon is reached directly by its publication, never by that machine.
#[test]
fn vessel_on_another_machine_attaches_through_its_acting_daemon_only() {
    use crate::keys::{KEY_READINESS_ATTACH_AVAILABLE, KEY_VESSEL_CARRIED_BY, KEY_VESSEL_HOST};
    let reference = convoy_ref("dev", "ssh");
    let mut terminal = vessel().convoy(&reference).name("coder").phase(WorkPhase::Running).materialize("terminal-ssh-coder").call();
    terminal.host = HostName::new("udder");
    terminal.carried_by = Some(HostName::new("b1"));
    terminal.vessel_resource = Some(ResourceRef::new("flotilla/v1", "Vessel", "dev", "convoy-ssh-coder#1"));
    terminal.cleat_endpoint =
        Some(CleatEndpoint { runtime_root: "/run/cleat".to_owned(), daemon: "b1@1".to_owned(), session: "session-7".to_owned() });
    let convoy = ConvoyRow::builder()
        .home(reference.host.clone().expect("test convoy is homed"))
        .resource(reference)
        .name("ssh")
        .project_ref("flotilla")
        .workflow_ref("implement")
        .phase(ConvoyPhase::Active)
        .vessels(vec![terminal])
        .build();
    let catalog = project_catalog(&catalog_input(&[convoy]), &with_tender());

    let patches = catalog.reassert_patches();
    for target in [entity::vessel("kiwi", "ssh", "coder").expect("valid address"), entity::convoy("kiwi", "ssh").expect("valid address")] {
        let patch = find_entity(&patches, &target);
        assert_eq!(text(patch, KEY_PRIMARY_ACTION_RECIPE), "'flotilla' attach --host 'udder' 'terminal-ssh-coder'");
        assert_eq!(patch.set[KEY_READINESS_ATTACH_AVAILABLE].value, MetadataValue::Bool(true));
        assert_eq!(text(patch, KEY_PRIMARY_DIRECT_PUBLICATION_SCOPE), "vessel/convoy-ssh-coder#1", "{target:?}");
        assert_eq!(text(patch, KEY_PRIMARY_DIRECT_PUBLICATION_NAME), "cleat/b1", "{target:?}");
    }
    let vessel = find_entity(&patches, &entity::vessel("kiwi", "ssh", "coder").expect("valid address"));
    assert_eq!(text(vessel, KEY_VESSEL_HOST), "udder");
    assert_eq!(text(vessel, KEY_VESSEL_CARRIED_BY), "b1");
}

#[test]
fn raw_catalog_is_entities_only_with_canonical_flat_facts() {
    let reference = convoy_ref("dev", "cutover");
    let convoy = ConvoyRow::builder()
        .home(reference.clone().host.clone().expect("test convoy is homed"))
        .resource(reference.clone())
        .name("cutover")
        .workflow_ref("implement")
        .phase(ConvoyPhase::Active)
        .project_ref("project/dev/platform")
        .repo(RepoKey("github.com:flotilla-org/flotilla".to_owned()))
        .subjects(vec![flotilla_protocol::result_set::ConvoySubjectRow {
            subject: flotilla_protocol::Subject {
                kind: flotilla_protocol::SubjectKind::ChangeRequest,
                source: flotilla_protocol::IssueSource { service: "github.com".into(), scope: "flotilla-org/flotilla".into() },
                id: "1044".into(),
            },
            relationship: flotilla_protocol::Relationship::Produces,
            declared: false,
            short: "flotilla!1044".into(),
            url: Some("https://github.com/flotilla-org/flotilla/pull/1044".into()),
            repository_key: Some(RepositoryKey("repo-flotilla".to_owned())),
        }])
        .vessels(vec![vessel().convoy(&reference).name("coder").phase(WorkPhase::Running).materialize("terminal-cutover-coder").call()])
        .build();

    let patches = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: None,
            convoys: &[convoy],
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    )
    .reassert_patches();

    assert!(
        patches.iter().all(|patch| matches!(patch.target, MetadataTarget::Entity(_))),
        "the connector emits no pre-built group targets"
    );
    let convoy_entity = entity::convoy("kiwi", "cutover").expect("valid address");
    let vessel_entity = entity::vessel("kiwi", "cutover", "coder").expect("valid address");
    let convoy_patch = find_entity(&patches, &convoy_entity);
    let vessel_patch = find_entity(&patches, &vessel_entity);

    assert_eq!(text(convoy_patch, KEY_ENTITY_KIND), "convoy");
    assert_eq!(text(convoy_patch, KEY_ENTITY_ID), convoy_entity.id);
    assert_eq!(text(convoy_patch, SEGMENT_PROJECT), "project:platform");
    assert_eq!(text(convoy_patch, SEGMENT_REPO), "github.com:flotilla-org/flotilla");
    assert_eq!(text(convoy_patch, KEY_CONVOY), "host:kiwi/convoy:cutover");
    assert!(!convoy_patch.set.contains_key(KEY_CHANGE_REQUEST_NUMBER));
    assert_eq!(text(vessel_patch, KEY_VESSEL), "host:kiwi/convoy:cutover/vessel:coder");
    assert_eq!(
        text(convoy_patch, KEY_PRIMARY_ACTION_TARGET),
        "session:feta/terminal-cutover-coder",
        "the one-vessel convoy and vessel point at the same live target"
    );
    assert_eq!(text(vessel_patch, KEY_PRIMARY_ACTION_TARGET), "session:feta/terminal-cutover-coder");
    assert_eq!(text(vessel_patch, KEY_PRIMARY_ACTION_RECIPE), "'flotilla' attach --host 'feta' 'terminal-cutover-coder'");
    assert!(patches.iter().all(|patch| text(patch, KEY_SOURCE) == "flotilla"), "every entity carries producer provenance");
}

#[test]
fn long_entity_labels_publish_stable_semantic_tiers() {
    let reference = convoy_ref("dev", "convoy-0123456789abcdef");
    let convoy = ConvoyRow::builder()
        .home(reference.clone().host.clone().expect("test convoy is homed"))
        .resource(reference.clone())
        .name("grouping-live-session")
        .workflow_ref("implement")
        .phase(ConvoyPhase::Active)
        .project_ref("project/dev/platform-observability-tools")
        .vessels(vec![vessel().convoy(&reference).name("publish-release-notes").phase(WorkPhase::Running).call()])
        .build();
    let independent = IndependentRow::builder()
        .resource(ResourceRef::new("flotilla/v1", "TerminalSession", "dev", "governor").on_host(HostName::new("feta")))
        .name("governor")
        .host(HostName::new("feta"))
        .phase(SessionPhase::Running)
        .build();

    let catalog = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: None,
            convoys: &[convoy],
            independents: &[independent],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    );
    let first = catalog.reassert_patches();
    let second = catalog.reassert_patches();
    assert_eq!(first, second, "re-assertion must reuse the same label facts");

    let cases = [
        (entity::project("platform-observability-tools").expect("valid address"), "platform-observability-tools", "po-tools", "pot"),
        (entity::convoy("kiwi", &reference.name).expect("valid address"), "grouping-live-session", "gl-session", "gls"),
        (
            entity::vessel("kiwi", &reference.name, "publish-release-notes").expect("valid address"),
            "publish-release-notes",
            "pr-notes",
            "prn",
        ),
        (entity::session("feta", "governor"), "governor", "governor", "g"),
    ];
    for (entity, full, medium, short) in cases {
        let patch = find_entity(&first, &entity);
        assert_eq!(text(patch, KEY_DISPLAY_LABEL), full);
        assert_eq!(text(patch, KEY_DISPLAY_LABEL_MEDIUM), medium);
        assert_eq!(text(patch, KEY_DISPLAY_LABEL_SHORT), short);
    }
}

#[test]
fn awareness_issues_are_recipe_less_entities_with_source_plus_id_identity() {
    let issue_ref = IssueRef {
        source: IssueSource { service: "https://github.com".to_owned(), scope: "flotilla-org/flotilla".to_owned() },
        id: "982".to_owned(),
    };
    let issue = AwarenessEntry::builder()
        .id("issue/flotilla-org/flotilla/982".to_owned())
        .kind(AwarenessKind::Issue)
        .label("#982 entities-only cutover".to_owned())
        .state(AwarenessState::Waiting)
        .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
        .issue_refs(vec![issue_ref.clone()])
        .build();
    let node = AwarenessNode::builder()
        .id("project/dev/platform".to_owned())
        .kind(AwarenessKind::Project)
        .label("platform".to_owned())
        .scope(flotilla_protocol::QueryScope::new("dev", "platform"))
        .state(AwarenessState::Waiting)
        .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
        .counts(AwarenessCounts::builder().total(1).issues(1).build())
        .entries(vec![issue])
        .build();

    let patches = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: Some(&[node]),
            convoys: &[],
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    )
    .reassert_patches();
    let issue_patch = find_entity(&patches, &issue_entity("github", issue_ref.source.scope, issue_ref.id));
    let project_patch = find_entity(&patches, &entity::project("platform").expect("valid address"));
    assert_eq!(text(issue_patch, KEY_ENTITY_KIND), "issue");
    assert_eq!(
        project_patch.set[KEY_COUNT_ISSUES].value,
        MetadataValue::Integer(1),
        "counts stay on the project entity, not copied onto the issue"
    );
    assert!(!issue_patch.set.contains_key(KEY_COUNT_ISSUES));
    assert!(!issue_patch.set.contains_key(KEY_PRIMARY_ACTION_RECIPE));
    assert!(!issue_patch.set.contains_key(KEY_DISPLAY_LABEL_MEDIUM));
    assert!(!issue_patch.set.contains_key(KEY_DISPLAY_LABEL_SHORT));
}

#[test]
fn awareness_convoy_labels_ignore_legacy_subject_annotations() {
    let convoy = AwarenessEntry::builder()
        .id("convoy/dev/landing".to_owned())
        .kind(AwarenessKind::Convoy)
        .label("landing · PR #1044".to_owned())
        .refs(vec![convoy_ref("dev", "landing")])
        .state(AwarenessState::Active)
        .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
        .annotations(std::collections::HashMap::from([
            (KEY_CONVOY_NAME.to_owned(), "landing".to_owned()),
            (KEY_CHANGE_REQUEST_NUMBER.to_owned(), "1044".to_owned()),
        ]))
        .build();
    let node = AwarenessNode::builder()
        .id("project/dev/platform".to_owned())
        .kind(AwarenessKind::Project)
        .label("platform".to_owned())
        .scope(flotilla_protocol::QueryScope::new("dev", "platform"))
        .state(AwarenessState::Active)
        .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
        .counts(AwarenessCounts::builder().total(1).convoys(1).build())
        .entries(vec![convoy])
        .build();

    let row = ConvoyRow::builder()
        .home(convoy_ref("dev", "landing").host.clone().expect("test convoy is homed"))
        .resource(convoy_ref("dev", "landing"))
        .name("landing")
        .workflow_ref("implement")
        .project_ref("platform")
        .build();
    let patches = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: Some(&[node]),
            convoys: std::slice::from_ref(&row),
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    )
    .reassert_patches();
    let convoy = find_entity(&patches, &entity::convoy("kiwi", "landing").expect("valid address"));
    assert_eq!(text(convoy, KEY_DISPLAY_LABEL), "landing");
    assert_eq!(text(convoy, KEY_DISPLAY_LABEL_MEDIUM), "landing");
    assert_eq!(text(convoy, KEY_DISPLAY_LABEL_SHORT), "l");
    assert_eq!(text(convoy, KEY_SUMMARY_TEXT), "landing · PR #1044");
    assert_eq!(text(convoy, KEY_CONVOY_NAME), "landing");
    assert!(!convoy.set.contains_key(KEY_CHANGE_REQUEST_NUMBER));

    let project = find_entity(&patches, &entity::project("platform").expect("valid address"));
    assert_eq!(text(project, KEY_SUMMARY_TEXT), "1 entries · 0 issues · 0 vessels · 0 checkouts");
    assert_eq!(project.set[KEY_COUNT_TOTAL].value, MetadataValue::Integer(1));
    assert_eq!(project.set[KEY_COUNT_CHECKOUTS].value, MetadataValue::Integer(0));
}

#[test]
fn truncated_awareness_summary_reports_exact_omitted_count() {
    let node = AwarenessNode::builder()
        .id("project/dev/platform".to_owned())
        .kind(AwarenessKind::Project)
        .label("platform".to_owned())
        .scope(flotilla_protocol::QueryScope::new("dev", "platform"))
        .state(AwarenessState::Active)
        .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
        .counts(AwarenessCounts::builder().total(5).convoys(5).build())
        .entries(vec![
            AwarenessEntry::builder()
                .id("convoy/dev/one".to_owned())
                .kind(AwarenessKind::Convoy)
                .label("one".to_owned())
                .state(AwarenessState::Active)
                .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
                .build(),
            AwarenessEntry::builder()
                .id("convoy/dev/two".to_owned())
                .kind(AwarenessKind::Convoy)
                .label("two".to_owned())
                .state(AwarenessState::Done)
                .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
                .build(),
        ])
        .build();

    let patches = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: Some(&[node]),
            convoys: &[],
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    )
    .reassert_patches();
    let project = find_entity(&patches, &entity::project("platform").expect("valid address"));
    assert!(text(project, KEY_SUMMARY_TEXT).ends_with("+3 more"));
}

#[test]
fn same_role_remote_governors_project_as_distinct_catalog_entities() {
    let governor = |resource_name: &str, project: &str| {
        ConvoyRow::builder()
            .resource(convoy_ref("flotilla", resource_name).on_host(HostName::new("udder")))
            .home(HostName::new("udder"))
            .name("governor")
            .workflow_ref("standing-governor")
            .phase(ConvoyPhase::Active)
            .project_ref(project)
            .build()
    };
    let awareness = |resource_name: &str, project: &str| {
        AwarenessNode::builder()
            .id(format!("project/flotilla/{project}"))
            .kind(AwarenessKind::Project)
            .label(project.to_owned())
            .scope(flotilla_protocol::QueryScope::new("flotilla", project))
            .state(AwarenessState::Active)
            .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
            .counts(AwarenessCounts::builder().total(1).convoys(1).build())
            .entries(vec![AwarenessEntry::builder()
                .id(format!("convoy/flotilla/{resource_name}"))
                .kind(AwarenessKind::Convoy)
                .label("governor".to_owned())
                .refs(vec![convoy_ref("flotilla", resource_name).on_host(HostName::new("udder"))])
                .state(AwarenessState::Active)
                .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
                .annotations(std::collections::HashMap::from([(KEY_CONVOY_NAME.to_owned(), "governor".to_owned())]))
                .build()])
            .build()
    };
    let convoys = [governor("governor-andamento-01234567", "andamento"), governor("governor-wheelhouse-89abcdef", "wheelhouse")];
    let awareness = [awareness("governor-andamento-01234567", "andamento"), awareness("governor-wheelhouse-89abcdef", "wheelhouse")];

    let patches = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: Some(&awareness),
            convoys: &convoys,
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    )
    .reassert_patches();
    for (resource_name, project) in [("governor-andamento-01234567", "andamento"), ("governor-wheelhouse-89abcdef", "wheelhouse")] {
        let governor = find_entity(&patches, &entity::convoy("udder", resource_name).expect("valid address"));
        assert_eq!(text(governor, SEGMENT_PROJECT), format!("project:{project}"));
        assert_eq!(text(governor, KEY_CONVOY), format!("host:udder/convoy:{resource_name}"));
        assert_eq!(text(governor, KEY_CONVOY_NAME), "governor");
    }
}

#[test]
fn empty_project_is_an_idle_zero_count_latent_that_opens_its_scoped_view() {
    let node = AwarenessNode::builder()
        .id("project/dev/empty".to_owned())
        .kind(AwarenessKind::Project)
        .label("empty".to_owned())
        .scope(flotilla_protocol::QueryScope::new("dev", "empty"))
        .state(AwarenessState::Idle)
        .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
        .build();

    let patches = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: Some(&[node]),
            convoys: &[],
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    )
    .reassert_patches();
    let project = find_entity(&patches, &entity::project("empty").expect("valid address"));

    assert_eq!(text(project, KEY_STATUS_STATE), "idle");
    assert_eq!(project.set[KEY_COUNT_TOTAL].value, MetadataValue::Integer(0));
    assert_eq!(text(project, KEY_PRIMARY_ACTION_RECIPE), "'flotilla' view 'project/dev/empty'");
}

#[test]
fn awareness_children_use_their_convoys_canonical_origin() {
    let issue_ref = IssueRef {
        source: IssueSource { service: "https://github.com".to_owned(), scope: "flotilla-org/flotilla".to_owned() },
        id: "982".to_owned(),
    };
    let issue = AwarenessEntry::builder()
        .id("issue/flotilla-org/flotilla/982".to_owned())
        .kind(AwarenessKind::Issue)
        .label("#982 entities-only cutover".to_owned())
        .state(AwarenessState::Waiting)
        .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
        .issue_refs(vec![issue_ref.clone()])
        .build();
    let node = AwarenessNode::builder()
        .id("convoy/dev/cutover".to_owned())
        .kind(AwarenessKind::Convoy)
        .label("cutover".to_owned())
        .refs(vec![convoy_ref("dev", "cutover")])
        .state(AwarenessState::Waiting)
        .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
        .counts(AwarenessCounts::builder().total(1).issues(1).build())
        .entries(vec![issue])
        .build();
    let reference = convoy_ref("dev", "cutover");
    let convoy = ConvoyRow::builder()
        .home(reference.host.clone().expect("test convoy is homed"))
        .resource(reference)
        .name("cutover")
        .project_ref("flotilla")
        .workflow_ref("implement")
        .phase(ConvoyPhase::Active)
        .build();

    let patches = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: Some(&[node]),
            convoys: &[convoy],
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    )
    .reassert_patches();
    let issue_patch = find_entity(&patches, &issue_entity("github", issue_ref.source.scope, issue_ref.id));

    assert_eq!(text(issue_patch, KEY_CONVOY), "host:kiwi/convoy:cutover");
}

#[test]
fn awareness_repository_group_does_not_masquerade_as_project() {
    let independent = AwarenessEntry::builder()
        .id("independent/dev/governor".to_owned())
        .kind(AwarenessKind::Independent)
        .label("governor".to_owned())
        .refs(vec![ResourceRef::new("flotilla/v1", "TerminalSession", "dev", "governor").on_host(HostName::new("feta"))])
        .state(AwarenessState::Active)
        .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
        .annotations(std::collections::HashMap::from([(SEGMENT_REPO.to_owned(), "flotilla-org/flotilla".to_owned())]))
        .build();
    let node = AwarenessNode::builder()
        .id("repo/opaque-repository-key".to_owned())
        .kind(AwarenessKind::Project)
        .label("github.com/flotilla-org/flotilla".to_owned())
        .state(AwarenessState::Active)
        .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
        .entries(vec![independent])
        .build();
    let row = IndependentRow::builder()
        .resource(ResourceRef::new("flotilla/v1", "TerminalSession", "dev", "governor").on_host(HostName::new("feta")))
        .name("governor")
        .host(HostName::new("feta"))
        .attach("governor")
        .phase(SessionPhase::Running)
        .build();

    let patches = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: Some(&[node]),
            convoys: &[],
            independents: &[row],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    )
    .reassert_patches();

    find_entity(&patches, &entity::repo("flotilla-org/flotilla"));
    let independent = find_entity(&patches, &entity::session("feta", "governor"));
    assert_eq!(text(independent, KEY_DISPLAY_LABEL), "governor");
    assert_eq!(text(independent, KEY_DISPLAY_LABEL_MEDIUM), "governor");
    assert_eq!(text(independent, KEY_DISPLAY_LABEL_SHORT), "g");
    assert!(
        patches.iter().all(|patch| !matches!(&patch.target, MetadataTarget::Entity(entity) if entity.kind == "project")),
        "repository-only awareness must not mint a project entity"
    );
}

#[test]
fn independent_session_uses_the_canonical_session_ref() {
    let row = IndependentRow::builder()
        .resource(ResourceRef::new("flotilla/v1", "TerminalSession", "dev", "scratch").on_host(HostName::new("feta")))
        .name("scratch")
        .host(HostName::new("feta"))
        .attach("scratch")
        .phase(SessionPhase::Running)
        .build();
    let patches = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: None,
            convoys: &[],
            independents: &[row],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    )
    .reassert_patches();
    let session = entity::session("feta", "scratch");
    let patch = find_entity(&patches, &session);
    assert_eq!(text(patch, KEY_SESSION), session.id);
    assert_eq!(text(patch, KEY_PRIMARY_ACTION_TARGET), "session:feta/scratch");
}

#[test]
fn catalog_diff_unsets_removed_entity_facts() {
    let reference = convoy_ref("dev", "cutover");
    let with_message = ConvoyRow::builder()
        .home(reference.clone().host.clone().expect("test convoy is homed"))
        .resource(reference.clone())
        .name("cutover")
        .project_ref("flotilla")
        .workflow_ref("implement")
        .phase(ConvoyPhase::Failed)
        .message("boom")
        .build();
    let without_message = ConvoyRow::builder()
        .home(reference.host.clone().expect("test convoy is homed"))
        .resource(reference)
        .name("cutover")
        .project_ref("flotilla")
        .workflow_ref("implement")
        .phase(ConvoyPhase::Active)
        .build();
    let previous = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: None,
            convoys: &[with_message],
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    );
    let current = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: None,
            convoys: &[without_message],
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    );
    let diff = current.diff_patches(&previous);
    let patch = find_entity(&diff, &entity::convoy("kiwi", "cutover").expect("valid address"));
    assert!(patch.unset.contains(&KEY_CONVOY_MESSAGE.to_owned()));
}

#[test]
fn badges_preserve_normalized_status_and_attention() {
    assert_eq!(convoy_badge(Some(ConvoyPhase::Pending), false), Badge { state: BadgeState::Waiting, attention: false });
    assert_eq!(convoy_badge(Some(ConvoyPhase::Active), false), Badge { state: BadgeState::Active, attention: false });
    assert_eq!(convoy_badge(Some(ConvoyPhase::Failed), false), Badge { state: BadgeState::Failed, attention: true });
    assert_eq!(convoy_badge(None, false), Badge { state: BadgeState::Waiting, attention: true });
    assert_eq!(work_badge(WorkPhase::Ready), Badge { state: BadgeState::Waiting, attention: true });
    assert_eq!(session_badge(SessionPhase::Running), Badge { state: BadgeState::Active, attention: false });
}

#[test]
fn an_unreadable_convoy_asks_for_attention_with_its_reason_and_no_phase() {
    let unreadable = ConvoyRow::builder()
        .home(convoy_ref("dev", "broken").host.clone().expect("test convoy is homed"))
        .resource(convoy_ref("dev", "broken"))
        .name("broken")
        .project_ref("flotilla")
        .workflow_ref("implement")
        .unreadable("admission document does not decode")
        .build();
    let patches = project_catalog(&catalog_input(&[unreadable]), &mint()).reassert_patches();
    let patch = find_entity(&patches, &entity::convoy("kiwi", "broken").expect("valid address"));

    assert_eq!(text(patch, KEY_STATUS_STATE), "waiting");
    assert_eq!(patch.set.get(KEY_STATUS_ATTENTION).map(|fact| &fact.value), Some(&MetadataValue::Bool(true)));
    assert_eq!(text(patch, KEY_SUMMARY_TEXT), "unreadable: admission document does not decode");
    assert!(!patch.set.contains_key(crate::keys::KEY_CONVOY_PHASE), "{patch:?}");
}

// A name the address grammar refuses is an error on that record: its convoy and
// vessels have no entity, and the records beside it still publish.
#[test]
fn a_record_with_a_name_the_grammar_refuses_is_skipped_not_fatal() {
    let row = |name: &str| {
        let reference = convoy_ref("dev", name);
        ConvoyRow::builder()
            .home(HostName::new("kiwi"))
            .resource(reference.clone())
            .name(name)
            .project_ref("flotilla")
            .workflow_ref("implement")
            .phase(ConvoyPhase::Active)
            .vessels(vec![vessel().convoy(&reference).name("coder").phase(WorkPhase::Running).materialize("terminal-x").call()])
            .build()
    };
    let rows = [row(""), row("fine")];
    let patches = project_catalog(&catalog_input(&rows), &mint()).reassert_patches();

    find_entity(&patches, &entity::convoy("kiwi", "fine").expect("valid address"));
    let convoys = patches.iter().filter(|patch| matches!(&patch.target, MetadataTarget::Entity(entity) if entity.kind == "convoy")).count();
    assert_eq!(convoys, 1, "only the record with a valid name has an entity");
}

#[test]
fn convoy_summary_surfaces_status_message_ahead_of_progress() {
    let reference = convoy_ref("dev", "waiting");
    let convoy = ConvoyRow::builder()
        .home(reference.clone().host.clone().expect("test convoy is homed"))
        .resource(reference.clone())
        .name("waiting")
        .project_ref("flotilla")
        .workflow_ref("implement")
        .phase(ConvoyPhase::Pending)
        .message("2 in pool, all leased")
        .vessels(vec![vessel().convoy(&reference).name("coder").phase(WorkPhase::Pending).call()])
        .build();
    let patches = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: None,
            convoys: &[convoy],
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    )
    .reassert_patches();
    let patch = find_entity(&patches, &entity::convoy("kiwi", "waiting").expect("valid address"));

    assert_eq!(text(patch, KEY_STATUS_STATE), "waiting");
    assert_eq!(text(patch, KEY_SUMMARY_TEXT), "2 in pool, all leased");
}

#[test]
fn crew_roles_remain_a_flat_fact() {
    let reference = convoy_ref("dev", "cutover");
    let mut coder = vessel().convoy(&reference).name("coder").phase(WorkPhase::Running).call();
    coder.crew = vec![CrewMemberSummary {
        session: None,
        adapter: None,
        model: None,
        role: "coder".to_owned(),
        command_preview: "codex".to_owned(),
        requested_stance: None,
        effective_stance: None,
        agent_session: None,
    }];
    let convoy = ConvoyRow::builder()
        .home(reference.host.clone().expect("test convoy is homed"))
        .resource(reference)
        .name("cutover")
        .project_ref("flotilla")
        .workflow_ref("implement")
        .phase(ConvoyPhase::Active)
        .vessels(vec![coder])
        .build();
    let patches = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: None,
            convoys: &[convoy],
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    )
    .reassert_patches();
    let patch = find_entity(&patches, &entity::vessel("kiwi", "cutover", "coder").expect("valid address"));
    assert_eq!(patch.set[KEY_CREW_ROLES].value, MetadataValue::StringList(vec!["coder".to_owned()]));
}

#[test]
fn awareness_retains_exact_convoy_phase_for_visibility_controls() {
    for phase in [ConvoyPhase::Active, ConvoyPhase::Landed, ConvoyPhase::Abandoned, ConvoyPhase::Failed] {
        let reference = convoy_ref("dev", "governor-old");
        let convoy = ConvoyRow::builder()
            .home(reference.clone().host.clone().expect("test convoy is homed"))
            .resource(reference.clone())
            .name("governor".to_owned())
            .project_ref("flotilla")
            .workflow_ref("standing-governor")
            .phase(phase)
            .vessels(vec![vessel().convoy(&reference).name("govern").phase(WorkPhase::Running).call()])
            .build();
        let entry = AwarenessEntry::builder()
            .id("convoy/dev/governor-old".to_owned())
            .kind(AwarenessKind::Convoy)
            .label("governor".to_owned())
            .refs(vec![reference.clone()])
            .state(AwarenessState::Idle)
            .phase(AwarenessPhase::Convoy(phase))
            .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
            .build();
        let vessel = AwarenessEntry::builder()
            .id("vessel/dev/governor-old/govern".to_owned())
            .kind(AwarenessKind::Vessel)
            .label("govern".to_owned())
            .refs(vec![reference.subresource("vessels/govern")])
            .state(AwarenessState::Idle)
            .as_of(flotilla_protocol::result_set::Timestamp::UNIX_EPOCH)
            .build();
        let rows = [convoy];
        for subject in [&entry, &vessel] {
            let (_, facts) = awareness_entry_entity(subject, &rows, &[], &[]).expect("published entity facts");
            assert!(facts.contains(&(KEY_CONVOY_PHASE, MetadataValue::text(phase.as_str()))));
        }
        assert!(awareness_entry_entity(&entry, &[], &[], &[]).is_none(), "an entry whose row is absent has no known home");
    }
}

#[test]
fn only_older_terminal_role_generations_are_superseded() {
    let rows = [
        ("old", "p", "governor", 1, ConvoyPhase::Failed),
        ("latest", "p", "governor", 2, ConvoyPhase::Failed),
        ("live-old", "p", "governor", 1, ConvoyPhase::Active),
        ("other-project", "q", "governor", 1, ConvoyPhase::Failed),
        ("other-role", "p", "worker", 1, ConvoyPhase::Failed),
    ]
    .into_iter()
    .map(|(name, project, role, generation, phase)| {
        ConvoyRow::builder()
            .home(convoy_ref("dev", name).host.clone().expect("test convoy is homed"))
            .resource(convoy_ref("dev", name))
            .name(role)
            .project_ref(project)
            .address_role(role)
            .generation(generation)
            .phase(phase)
            .workflow_ref("standing")
            .build()
    })
    .collect::<Vec<_>>();
    let mut catalog = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: None,
            convoys: &rows,
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    );
    // A detached vessel in Attention must receive the same visibility fact.
    catalog.assert_entity(
        entity::vessel("kiwi", "old", "govern").expect("valid address"),
        vec![(KEY_CONVOY, MetadataValue::text(entity::convoy("kiwi", "old").expect("valid address").id))],
        None,
    );
    mark_superseded_convoys(&mut catalog, &rows);
    for row in &rows {
        let patches = catalog.reassert_patches();
        let facts = find_entity(&patches, &entity::convoy("kiwi", &row.resource.name).expect("valid address"));
        assert_eq!(facts.set["flotilla.convoy.superseded"].value, MetadataValue::Bool(row.resource.name == "old"));
    }
    let patches = catalog.reassert_patches();
    assert_eq!(
        find_entity(&patches, &entity::vessel("kiwi", "old", "govern").expect("valid address")).set["flotilla.convoy.superseded"].value,
        MetadataValue::Bool(true)
    );
}

#[test]
fn raw_role_generations_keep_vessel_identity_and_activation_targets_distinct() {
    let rows = [("convoy-old", 1, ConvoyPhase::Failed), ("convoy-new", 2, ConvoyPhase::Active)]
        .into_iter()
        .map(|(name, generation, phase)| {
            let reference = convoy_ref("dev", name);
            ConvoyRow::builder()
                .home(reference.clone().host.clone().expect("test convoy is homed"))
                .resource(reference.clone())
                .name("governor")
                .project_ref("project/dev/p")
                .address_role("governor")
                .generation(generation)
                .phase(phase)
                .workflow_ref("standing")
                .vessels(vec![vessel()
                    .convoy(&reference)
                    .name("govern")
                    .phase(WorkPhase::Running)
                    .materialize(&format!("terminal-{name}"))
                    .call()])
                .build()
        })
        .collect::<Vec<_>>();
    let patches = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: None,
            convoys: &rows,
            independents: &[],
            standing_roles: &[],
            project_repositories: &[],
        },
        &mint(),
    )
    .reassert_patches();
    for row in &rows {
        let convoy = entity::convoy("kiwi", &row.resource.name).expect("valid address");
        let vessel = entity::vessel("kiwi", &row.resource.name, "govern").expect("valid address");
        let convoy_patch = find_entity(&patches, &convoy);
        let vessel_patch = find_entity(&patches, &vessel);
        assert_eq!(text(convoy_patch, KEY_DISPLAY_LABEL), "governor");
        assert_eq!(text(vessel_patch, KEY_CONVOY), convoy.id);
        assert_eq!(text(convoy_patch, KEY_PRIMARY_ACTION_TARGET), format!("session:feta/terminal-{}", row.resource.name));
        assert_eq!(text(vessel_patch, KEY_PRIMARY_ACTION_TARGET), format!("session:feta/terminal-{}", row.resource.name));
        for patch in [convoy_patch, vessel_patch] {
            assert_eq!(patch.set["flotilla.convoy.superseded"].value, MetadataValue::Bool(row.generation == 1));
        }
    }
}

fn standing_role(project: &str, role: &str) -> StandingRoleRow {
    StandingRoleRow::builder()
        .resource(ResourceRef::new("flotilla.work/v1", "ConvoyEnsure", "dev", format!("ensure-{project}-{role}")))
        .project_ref(project)
        .role(role)
        .build()
}

#[bon::builder]
fn attempt(name: &str, role: &str, generation: u64, phase: ConvoyPhase, ensured_from: Option<&str>, vessels: Option<usize>) -> ConvoyRow {
    let reference = convoy_ref("dev", name);
    let vessels = (0..vessels.unwrap_or(1))
        .map(|index| {
            vessel()
                .convoy(&reference)
                .name(&format!("govern{}", if index == 0 { String::new() } else { index.to_string() }))
                .phase(WorkPhase::Running)
                .materialize(&format!("terminal-{name}-{index}"))
                .call()
        })
        .collect();
    ConvoyRow::builder()
        .home(reference.host.clone().expect("test convoy is homed"))
        .resource(reference)
        .name(role)
        .project_ref("p")
        .address_role(role)
        .maybe_ensured_from(ensured_from.map(str::to_owned))
        .generation(generation)
        .phase(phase)
        .workflow_ref("standing")
        .vessels(vessels)
        .build()
}

fn role_catalog(roles: &[StandingRoleRow], convoys: &[ConvoyRow]) -> Catalog {
    project_catalog(
        &CatalogInput { subjects: None, awareness: None, convoys, independents: &[], standing_roles: roles, project_repositories: &[] },
        &mint(),
    )
}

fn role_entity_for(project: &str, role: &str) -> EntityRef {
    entity::role(project, role).expect("valid address")
}

#[test]
fn live_standing_role_resolves_its_current_vessel_behind_a_stable_intent() {
    let role = standing_role("p", "governor");
    let convoys =
        [attempt().name("convoy-a").role("governor").generation(1).phase(ConvoyPhase::Active).ensured_from("ensure-p-governor").call()];
    let patches = role_catalog(&[role], &convoys).reassert_patches();

    let entity = role_entity_for("p", "governor");
    let facts = find_entity(&patches, &entity);
    let vessel = entity::vessel("kiwi", "convoy-a", "govern").expect("valid address");
    assert_eq!(text(facts, KEY_ENTITY_KIND), "role");
    assert_eq!(text(facts, SEGMENT_PROJECT), entity::project("p").expect("valid address").id);
    assert_eq!(text(facts, KEY_ROLE_NAME), "governor");
    assert_eq!(text(facts, KEY_PRIMARY_ACTION_TARGET), "session:feta/terminal-convoy-a-0");
    assert_eq!(text(facts, KEY_WORKSPACE_PRIMARY_STATE), "ready");
    assert_eq!(text(facts, KEY_WORKSPACE_PRIMARY_TARGET), vessel.action_target());
    assert!(text(facts, KEY_PRIMARY_ACTION_RECIPE).contains("terminal-convoy-a-0"));
    assert_eq!(text(facts, KEY_STATUS_STATE), "active");
    // The role must not create grouping segments of its backing attempt.
    assert!(!facts.set.contains_key(KEY_CONVOY) && !facts.set.contains_key(KEY_VESSEL));

    for attempt in [entity::convoy("kiwi", "convoy-a").expect("valid address"), vessel] {
        let facts = find_entity(&patches, &attempt);
        assert_eq!(text(facts, KEY_ROLE), entity.id);
        assert_eq!(facts.set[KEY_CONVOY_STANDING].value, MetadataValue::Bool(true));
    }
}

#[test]
fn replacement_generation_changes_the_resolved_target_but_not_the_intent() {
    let role = standing_role("p", "governor");
    let old = attempt().name("convoy-a").role("governor").generation(1).phase(ConvoyPhase::Failed).ensured_from("ensure-p-governor").call();
    let new = attempt().name("convoy-b").role("governor").generation(2).phase(ConvoyPhase::Active).ensured_from("ensure-p-governor").call();
    let live_old =
        attempt().name("convoy-a").role("governor").generation(1).phase(ConvoyPhase::Active).ensured_from("ensure-p-governor").call();
    let before = role_catalog(std::slice::from_ref(&role), &[live_old]);
    let after = role_catalog(std::slice::from_ref(&role), &[old, new]);

    let entity = role_entity_for("p", "governor");
    let patches = after.reassert_patches();
    let facts = find_entity(&patches, &entity);
    assert_eq!(text(facts, KEY_WORKSPACE_PRIMARY_STATE), "ready");
    assert_eq!(
        text(facts, KEY_WORKSPACE_PRIMARY_TARGET),
        entity::vessel("kiwi", "convoy-b", "govern").expect("valid address").action_target()
    );
    assert_eq!(text(facts, KEY_STATUS_STATE), "active", "a superseded failure is not the role's state");

    let diff = after.diff_patches(&before);
    let role_diff = find_entity(&diff, &entity);
    assert!(role_diff.set.contains_key(KEY_WORKSPACE_PRIMARY_TARGET));
    // Recipe targets track the current session; the role entity retains its stable identity.
    assert_eq!(text(role_diff, KEY_PRIMARY_ACTION_TARGET), "session:feta/terminal-convoy-b-0");
}

#[test]
fn standing_role_between_generations_is_held_without_attention() {
    let role = standing_role("p", "governor");
    let failed =
        attempt().name("convoy-a").role("governor").generation(1).phase(ConvoyPhase::Failed).ensured_from("ensure-p-governor").call();
    let patches = role_catalog(&[role], &[failed]).reassert_patches();
    let facts = find_entity(&patches, &role_entity_for("p", "governor"));
    assert_eq!(text(facts, KEY_WORKSPACE_PRIMARY_STATE), "held");
    assert_eq!(text(facts, KEY_STATUS_STATE), "waiting");
    assert!(!facts.set.contains_key(KEY_STATUS_ATTENTION));
    assert!(!facts.set.contains_key(KEY_WORKSPACE_PRIMARY_TARGET));
    assert!(!facts.set.contains_key(KEY_PRIMARY_ACTION_RECIPE));
}

#[test]
fn held_standing_role_without_an_attempt_remains_visible_and_asks_for_attention() {
    let mut role = standing_role("p", "governor");
    role.hold = Some(StandingRoleHold::RestartLimit);
    role.last_failure = Some("crew exited".to_owned());
    let patches = role_catalog(&[role], &[]).reassert_patches();
    let facts = find_entity(&patches, &role_entity_for("p", "governor"));
    assert_eq!(text(facts, KEY_WORKSPACE_PRIMARY_STATE), "held");
    assert_eq!(text(facts, KEY_ROLE_HOLD), "restart_limit");
    assert_eq!(text(facts, KEY_STATUS_STATE), "failed");
    assert_eq!(facts.set[KEY_STATUS_ATTENTION].value, MetadataValue::Bool(true));
    assert_eq!(text(facts, KEY_SUMMARY_TEXT), "crew exited");
}

// Behaviour: a held role whose attempt is still live publishes both its hold and the attempt's
// attach.
#[test]
fn held_standing_role_with_a_live_attempt_shows_the_hold_and_the_attach() {
    let mut role = standing_role("p", "governor");
    role.hold = Some(StandingRoleHold::BackingUnverified);
    let live =
        attempt().name("convoy-a").role("governor").generation(1).phase(ConvoyPhase::Active).ensured_from("ensure-p-governor").call();
    let patches = role_catalog(&[role], &[live]).reassert_patches();
    let facts = find_entity(&patches, &role_entity_for("p", "governor"));
    assert_eq!(text(facts, KEY_ROLE_HOLD), "backing_unverified");
    assert_eq!(text(facts, KEY_WORKSPACE_PRIMARY_STATE), "ready");
    assert_eq!(
        text(facts, KEY_WORKSPACE_PRIMARY_TARGET),
        entity::vessel("kiwi", "convoy-a", "govern").expect("valid address").action_target()
    );
    assert_eq!(text(facts, KEY_PRIMARY_ACTION_TARGET), "session:feta/terminal-convoy-a-0");
}

#[test]
fn live_attempt_without_a_single_attachable_vessel_stays_held() {
    let role = standing_role("p", "governor");
    let convoys = [attempt()
        .name("convoy-a")
        .role("governor")
        .generation(1)
        .phase(ConvoyPhase::Active)
        .ensured_from("ensure-p-governor")
        .vessels(2)
        .call()];
    let patches = role_catalog(&[role], &convoys).reassert_patches();
    let facts = find_entity(&patches, &role_entity_for("p", "governor"));
    assert_eq!(text(facts, KEY_WORKSPACE_PRIMARY_STATE), "held");
    assert_eq!(text(facts, KEY_STATUS_STATE), "active");
}

#[test]
fn two_standing_roles_on_one_project_are_distinct_entities() {
    let roles = [standing_role("p", "governor"), standing_role("p", "quartermaster")];
    let convoys = [
        attempt().name("convoy-g").role("governor").generation(1).phase(ConvoyPhase::Active).ensured_from("ensure-p-governor").call(),
        attempt()
            .name("convoy-q")
            .role("quartermaster")
            .generation(1)
            .phase(ConvoyPhase::Active)
            .ensured_from("ensure-p-quartermaster")
            .call(),
    ];
    let patches = role_catalog(&roles, &convoys).reassert_patches();
    for (role, convoy) in [("governor", "convoy-g"), ("quartermaster", "convoy-q")] {
        let facts = find_entity(&patches, &role_entity_for("p", role));
        assert_eq!(
            text(facts, KEY_WORKSPACE_PRIMARY_TARGET),
            entity::vessel("kiwi", convoy, "govern").expect("valid address").action_target()
        );
    }
}

#[test]
fn task_convoy_sharing_a_role_name_is_not_standing() {
    let role = standing_role("p", "governor");
    let task = attempt().name("convoy-task").role("governor").generation(1).phase(ConvoyPhase::Active).call();
    let patches = role_catalog(&[role], std::slice::from_ref(&task)).reassert_patches();
    let facts = find_entity(&patches, &entity::convoy("kiwi", "convoy-task").expect("valid address"));
    assert!(!facts.set.contains_key(KEY_ROLE));
    assert!(!facts.set.contains_key(KEY_CONVOY_STANDING));
    let role = find_entity(&patches, &role_entity_for("p", "governor"));
    assert_eq!(text(role, KEY_WORKSPACE_PRIMARY_STATE), "held", "a task convoy never backs the role");
}

#[test]
fn removed_declaration_retracts_the_role_but_keeps_its_attempts_standing() {
    let role = standing_role("p", "governor");
    let convoys =
        [attempt().name("convoy-a").role("governor").generation(1).phase(ConvoyPhase::Active).ensured_from("ensure-p-governor").call()];
    let declared = role_catalog(&[role], &convoys);
    let removed = role_catalog(&[], &convoys);

    let diff = removed.diff_patches(&declared);
    let retracted = find_entity(&diff, &role_entity_for("p", "governor"));
    assert!(retracted.set.keys().all(|key| key == KEY_SOURCE));
    assert!(retracted.unset.iter().any(|key| key == KEY_WORKSPACE_PRIMARY_STATE));

    let patches = removed.reassert_patches();
    let convoy = find_entity(&patches, &entity::convoy("kiwi", "convoy-a").expect("valid address"));
    assert_eq!(convoy.set[KEY_CONVOY_STANDING].value, MetadataValue::Bool(true));
    assert!(!convoy.set.contains_key(KEY_ROLE), "an unknown declaration is not confirmed");
}

fn membership_project(name: &str, members: &[(&str, Option<&str>, Option<&str>)]) -> ProjectRepositoriesRow {
    ProjectRepositoriesRow {
        parent: None,
        resource: ResourceRef::new("flotilla.work/v1", "Project", "dev", name),
        display_name: format!("{name} display"),
        repositories: members
            .iter()
            .map(|(key, slug, subpath)| flotilla_protocol::ProjectRepositoryMembership {
                key: RepositoryKey((*key).to_owned()),
                slug: slug.map(str::to_owned),
                subpath: subpath.map(str::to_owned),
            })
            .collect(),
    }
}

#[test]
fn definitions_publish_multiple_shared_and_subpath_memberships_without_work() {
    let projects = [
        membership_project("alpha", &[("repo-shared", Some("github.com:org/shared"), None), ("repo-docs", None, Some("docs"))]),
        membership_project("beta", &[("repo-shared", Some("github.com:org/shared"), Some("src"))]),
        membership_project("empty", &[]),
    ];
    let catalog = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: None,
            convoys: &[],
            independents: &[],
            standing_roles: &[],
            project_repositories: &projects,
        },
        &mint(),
    );
    let patches = catalog.reassert_patches();
    assert_eq!(
        patches
            .iter()
            .filter(|patch| matches!(&patch.target, MetadataTarget::Entity(entity) if entity.kind == "project_repository"))
            .count(),
        3
    );
    let shared_alpha = entity::project_repository("alpha", "repo-shared", None);
    let shared_beta = entity::project_repository("beta", "repo-shared", Some("src"));
    assert_ne!(shared_alpha, shared_beta);
    assert_eq!(text(find_entity(&patches, &shared_alpha), KEY_MEMBERSHIP_REPOSITORY_KEY), "repo-shared");
    assert_eq!(text(find_entity(&patches, &shared_beta), KEY_MEMBERSHIP_SUBPATH), "src");
    assert_eq!(
        text(find_entity(&patches, &entity::project_repository("alpha", "repo-docs", Some("docs"))), KEY_MEMBERSHIP_SUBPATH),
        "docs"
    );
    assert!(matches!(
        find_entity(&patches, &entity::project("empty").expect("valid address")).set[KEY_PROJECT_REPOSITORY_COUNT].value,
        MetadataValue::Integer(0)
    ));
    assert!(patches.iter().all(
        |patch| !matches!(&patch.target, MetadataTarget::Entity(entity) if entity.kind == "repo" && patch.set.contains_key(SEGMENT_PROJECT))
    ));
}

#[test]
fn membership_removal_retracts_relation_while_project_remains() {
    let before = [membership_project("alpha", &[("repo-a", Some("github.com:org/a"), None)])];
    let after = [membership_project("alpha", &[])];
    let workspace = ConvoyRow::builder()
        .home(convoy_ref("dev", "open-workspace").host.clone().expect("test convoy is homed"))
        .resource(convoy_ref("dev", "open-workspace"))
        .name("open-workspace")
        .workflow_ref("implement")
        .phase(ConvoyPhase::Active)
        .project_ref("project/dev/alpha")
        .repo(RepoKey("github.com:org/a".to_owned()))
        .build();
    let first = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: None,
            convoys: std::slice::from_ref(&workspace),
            independents: &[],
            standing_roles: &[],
            project_repositories: &before,
        },
        &mint(),
    );
    let second = project_catalog(
        &CatalogInput {
            subjects: None,
            awareness: None,
            convoys: std::slice::from_ref(&workspace),
            independents: &[],
            standing_roles: &[],
            project_repositories: &after,
        },
        &mint(),
    );
    let relation = entity::project_repository("alpha", "repo-a", None);
    let patch = find_entity(&second.diff_patches(&first), &relation).clone();
    assert!(patch.unset.contains(&KEY_MEMBERSHIP_REPOSITORY_KEY.to_owned()));
    assert!(second
        .reassert_patches()
        .iter()
        .any(|patch| patch.target == MetadataTarget::Entity(entity::convoy("kiwi", "open-workspace").expect("valid address"))));
    assert_eq!(
        text(find_entity(&second.reassert_patches(), &entity::project("alpha").expect("valid address")), KEY_PROJECT_NAME),
        "alpha display"
    );
}

#[test]
fn shared_repository_entity_is_independent_of_convoy_generation_order() {
    let convoys = ["first", "second"].map(|name| {
        ConvoyRow::builder()
            .home(convoy_ref("dev", name).host.clone().expect("test convoy is homed"))
            .resource(convoy_ref("dev", name))
            .name(name)
            .workflow_ref("implement")
            .phase(ConvoyPhase::Active)
            .project_ref(if name == "first" { "project/dev/alpha" } else { "project/dev/beta" })
            .repo(RepoKey("github.com:org/shared".to_owned()))
            .build()
    });
    let input = |rows: &[ConvoyRow]| {
        project_catalog(
            &CatalogInput {
                subjects: None,
                awareness: None,
                convoys: rows,
                independents: &[],
                standing_roles: &[],
                project_repositories: &[],
            },
            &mint(),
        )
    };
    let forward = input(&convoys);
    let backward = input(&[convoys[1].clone(), convoys[0].clone()]);
    let repo = entity::repo("github.com:org/shared");
    let forward_patch = find_entity(&forward.reassert_patches(), &repo).clone();
    let backward_patch = find_entity(&backward.reassert_patches(), &repo).clone();
    assert_eq!(forward_patch.set, backward_patch.set);
    assert!(!forward_patch.set.contains_key(SEGMENT_PROJECT));
}

#[test]
fn live_role_carries_its_attempts_vessel_attention() {
    let role = standing_role("p", "governor");
    let mut live =
        attempt().name("convoy-a").role("governor").generation(1).phase(ConvoyPhase::Active).ensured_from("ensure-p-governor").call();
    let quiet = role_catalog(std::slice::from_ref(&role), std::slice::from_ref(&live)).reassert_patches();
    assert!(!find_entity(&quiet, &role_entity_for("p", "governor")).set.contains_key(KEY_STATUS_ATTENTION));

    live.phase = Some(ConvoyPhase::Interrupted);
    let interrupted = role_catalog(std::slice::from_ref(&role), std::slice::from_ref(&live)).reassert_patches();
    let interrupted_role = find_entity(&interrupted, &role_entity_for("p", "governor"));
    let interrupted_convoy = find_entity(&interrupted, &entity::convoy("kiwi", "convoy-a").expect("valid address"));
    assert!(!interrupted_role.set.contains_key(KEY_STATUS_ATTENTION));
    assert!(!interrupted_convoy.set.contains_key(KEY_STATUS_ATTENTION));
    assert_eq!(text(interrupted_role, KEY_STATUS_STATE), "waiting");
    live.phase = Some(ConvoyPhase::Active);

    live.vessels[0].surface_state =
        flotilla_protocol::result_set::SurfaceState::StalledHandled { rung: flotilla_protocol::result_set::HandledRung::Nudge };
    live.surface_state = live.vessels[0].surface_state;
    let handled = role_catalog(std::slice::from_ref(&role), std::slice::from_ref(&live)).reassert_patches();
    let handled_facts = find_entity(&handled, &role_entity_for("p", "governor"));
    assert!(!handled_facts.set.contains_key(KEY_STATUS_ATTENTION));
    assert_eq!(text(handled_facts, KEY_SURFACE_STATE), "stalled_handled");
    assert_eq!(text(handled_facts, KEY_SURFACE_RUNG), "nudge");

    live.vessels[0].surface_state = flotilla_protocol::result_set::SurfaceState::NeedsYou;
    live.surface_state = live.vessels[0].surface_state;
    let waiting = role_catalog(&[role], &[live]).reassert_patches();
    let facts = find_entity(&waiting, &role_entity_for("p", "governor"));
    assert_eq!(facts.set[KEY_STATUS_ATTENTION].value, MetadataValue::Bool(true));
    assert_eq!(text(facts, KEY_STATUS_STATE), "active", "attention does not replace the attempt's state");
}

#[test]
fn replicated_subjects_publish_entities_edges_and_reference_labels() {
    use flotilla_protocol::{Relationship, RepositoryAlias, Subject, SubjectKind};
    use flotilla_resources::{ChangeRequest, ChangeRequestSpec, Forge, ForgeKind, ForgeSpec, InputMeta};
    use flotilla_store::ResourceBackend;
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    let record = runtime.block_on(async {
        backend
            .using::<ChangeRequest>("flotilla")
            .create(
                &InputMeta::builder().name("cr-42".into()).build(),
                &ChangeRequestSpec::builder()
                    .service("github".into())
                    .scope("org/flotilla".into())
                    .number(42)
                    .observing_authority("kiwi".into())
                    .build(),
            )
            .await
            .expect("record")
    });
    let forges = runtime.block_on(async {
        let mut forges = Vec::new();
        // Independently authored legacy input may still overlap after federation.
        // The exact Forge ID must win, irrespective of input order.
        for id in ["aaa", "github"] {
            let backend = ResourceBackend::new(InMemoryBackend::default());
            let object = backend
                .using::<Forge>("flotilla")
                .create(
                    &InputMeta::builder().name(id.into()).build(),
                    &ForgeSpec::builder()
                        .forge_id(id.into())
                        .kind(ForgeKind::Github)
                        .hosts(["github.com".into(), "github".into()].into_iter().collect())
                        .https_url("https://github.com".into())
                        .git_ssh_host("github.com".into())
                        .build(),
                )
                .await
                .expect("forge");
            forges.push(object);
        }
        forges
    });
    let source = IssueSource { service: "github".into(), scope: "org/flotilla".into() };
    let subject = Subject { kind: SubjectKind::ChangeRequest, source: source.clone(), id: "42".into() };
    let mut convoy = ConvoyRow::builder()
        .home(convoy_ref("flotilla", "ship-it").host.clone().expect("test convoy is homed"))
        .resource(convoy_ref("flotilla", "ship-it"))
        .name("ship-it")
        .project_ref("flotilla")
        .workflow_ref("workflow/dev")
        .phase(ConvoyPhase::Active)
        .build();
    convoy.subjects.push(flotilla_protocol::result_set::ConvoySubjectRow {
        subject: subject.clone(),
        relationship: Relationship::Produces,
        declared: false,
        short: "flotilla!42".into(),
        url: None,
        repository_key: None,
    });
    let observations = SubjectCatalogInput {
        change_requests: vec![record],
        forges,
        references: flotilla_protocol::ReferenceContext {
            repositories: vec![RepositoryAlias {
                project: Some("flotilla".into()),
                alias: "f".into(),
                source,
                web_base: "https://github.com".into(),
                forge_alias: None,
            }],
        },
        ..Default::default()
    };
    let convoys = [convoy];
    let mut input = catalog_input(&convoys);
    input.awareness = Some(&[]);
    input.subjects = Some(&observations);
    let patches = project_catalog(&input, &mint()).reassert_patches();
    let cr = cr_entity("github", "org/flotilla", "42");
    let patch = find_entity(&patches, &cr);
    assert_eq!(patch.set["flotilla.forge"].value, MetadataValue::EntityRefs(vec![entity::forge(&forge_named("github"))]));
    assert!(!patch.set.contains_key("flotilla.change_request.state"));
    assert_eq!(text(patch, KEY_DISPLAY_LABEL), "f!42");
    assert_eq!(text(patch, KEY_DISPLAY_LABEL_SHORT), "f!42");
    assert_eq!(text(patch, "flotilla.change_request.readiness"), "unknown");
    let convoy = find_entity(&patches, &entity::convoy("kiwi", "ship-it").expect("valid address"));
    assert_eq!(text(convoy, KEY_DISPLAY_LABEL), "ship-it");
    assert_eq!(convoy.set["flotilla.subject.produces"].value, MetadataValue::EntityRefs(vec![cr]));
}

#[test]
fn subject_window_and_successive_role_attempts_exclude_unlinked_records() {
    use flotilla_protocol::{Relationship, Subject, SubjectKind};
    use flotilla_resources::{ChangeRequest, ChangeRequestSpec, InputMeta};
    use flotilla_store::ResourceBackend;
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    let mut record = runtime
        .block_on(
            backend.using::<ChangeRequest>("flotilla").create(
                &InputMeta::builder().name("cr-42".into()).build(),
                &ChangeRequestSpec::builder()
                    .service("github.com".into())
                    .scope("org/flotilla".into())
                    .number(42)
                    .observing_authority("kiwi".into())
                    .build(),
            ),
        )
        .expect("record");
    let now = "2026-10-02T12:00:00Z".parse().expect("time");
    record.status = Some(ChangeRequestStatus {
        title: Observation::known("ship it".into(), now),
        author: Observation::default(),
        state: Observation::known(ObservedChangeRequestState::Open, now),
        checks: Observation::default(),
        mergeable: Observation::default(),
        head_sha: Observation::default(),
        review: ChangeRequestReviewObservation { actionable_at_head: Observation::default() },
        review_decision: Observation::default(),
        review_requested_from_owner: Observation::default(),
    });
    let subject = Subject {
        kind: SubjectKind::ChangeRequest,
        source: IssueSource { service: "github.com".into(), scope: "org/flotilla".into() },
        id: "42".into(),
    };
    let mut old = ConvoyRow::builder()
        .home(convoy_ref("flotilla", "old").host.clone().expect("test convoy is homed"))
        .resource(convoy_ref("flotilla", "old"))
        .name("old")
        .project_ref("flotilla")
        .workflow_ref("workflow/dev")
        .phase(ConvoyPhase::Landed)
        .finished_at("2026-10-01T12:00:00Z".parse().expect("time"))
        .ensured_from("governor")
        .generation(1)
        .build();
    old.subjects.push(flotilla_protocol::result_set::ConvoySubjectRow {
        subject,
        relationship: Relationship::Produces,
        declared: false,
        short: "flotilla!42".into(),
        url: None,
        repository_key: None,
    });
    let observations = SubjectCatalogInput { change_requests: vec![record.clone()], now: Some(now), ..Default::default() };
    let mut input = catalog_input(&[]);
    input.subjects = Some(&observations);
    let unlinked = project_catalog(&input, &mint()).reassert_patches();
    let cr = cr_entity("github.com", "org/flotilla", "42");
    assert!(
        !unlinked.iter().any(|patch| patch.target == MetadataTarget::Entity(cr.clone())),
        "unlinked records are outside this projection"
    );
    let rows = [old.clone()];
    input.convoys = &rows;
    let expired = project_catalog(&input, &mint()).reassert_patches();
    assert!(!expired.iter().any(|patch| patch.target == MetadataTarget::Entity(cr.clone())));
    let recent = SubjectCatalogInput {
        now: Some("2026-10-02T11:59:59Z".parse().expect("within window")),
        change_requests: vec![record.clone()],
        ..Default::default()
    };
    input.subjects = Some(&recent);
    let within_window = project_catalog(&input, &mint());
    assert!(within_window.reassert_patches().iter().any(|patch| patch.target == MetadataTarget::Entity(cr.clone())));
    input.subjects = Some(&observations);
    let withdrawal = project_catalog(&input, &mint()).diff_patches(&within_window);
    assert!(find_entity(&withdrawal, &cr).unset.contains(&"flotilla.subject_of".into()));
    let mut current = old;
    current.resource = convoy_ref("flotilla", "new");
    current.name = "new".into();
    current.phase = Some(ConvoyPhase::Active);
    current.generation = 2;
    let rows = [rows[0].clone(), current];
    let roles = [StandingRoleRow::builder()
        .resource(ResourceRef::new("flotilla.work/v1", "ConvoyEnsure", "flotilla", "governor"))
        .project_ref("flotilla/platform")
        .role("governor")
        .strikes(2)
        .build()];
    input.convoys = &rows;
    input.standing_roles = &roles;
    let patches = project_catalog(&input, &mint()).reassert_patches();
    let role = find_entity(&patches, &entity::role("platform", "governor").expect("valid address"));
    assert_eq!(
        role.set["flotilla.role.current_attempt"].value,
        MetadataValue::EntityRefs(vec![entity::convoy("kiwi", "new").expect("valid address")])
    );
    assert_eq!(role.set["flotilla.subject.produces"].value, MetadataValue::EntityRefs(vec![cr.clone()]));
    assert_eq!(
        find_entity(&patches, &cr).set["flotilla.subject_of"].value,
        MetadataValue::EntityRefs(vec![
            entity::convoy("kiwi", "new").expect("valid address"),
            entity::role("platform", "governor").expect("valid address")
        ])
    );
}

#[test]
fn standing_attempt_edges_and_crew_sessions_survive_re_admission() {
    let mut role = standing_role("p", "governor");
    role.strikes = 2;
    role.next_attempt = Some("2026-10-02T12:00:00Z".parse().expect("backoff time"));
    let live_old = attempt().name("old").role("governor").generation(1).phase(ConvoyPhase::Active).ensured_from("ensure-p-governor").call();
    let before = role_catalog(std::slice::from_ref(&role), std::slice::from_ref(&live_old));
    let patches = before.reassert_patches();
    let facts = find_entity(&patches, &role_entity_for("p", "governor"));
    assert_eq!(
        facts.set["flotilla.role.current_attempt"].value,
        MetadataValue::EntityRefs(vec![entity::convoy("kiwi", "old").expect("valid address")])
    );
    assert_eq!(facts.set["flotilla.role.crew_sessions"].value, MetadataValue::EntityRefs(vec![entity::session("feta", "terminal-old-0")]));
    assert_eq!(facts.set["flotilla.role.restart_count"].value, MetadataValue::Integer(2));
    assert_eq!(text(facts, "flotilla.role.desired_state"), "running");
    let mut old = live_old;
    old.phase = Some(ConvoyPhase::Failed);
    let new = attempt().name("new").role("governor").generation(2).phase(ConvoyPhase::Active).ensured_from("ensure-p-governor").call();
    let after = role_catalog(std::slice::from_ref(&role), &[new, old.clone()]);
    let diff = after.diff_patches(&before);
    let facts = find_entity(&diff, &role_entity_for("p", "governor"));
    assert_eq!(
        facts.set["flotilla.role.current_attempt"].value,
        MetadataValue::EntityRefs(vec![entity::convoy("kiwi", "new").expect("valid address")])
    );
    assert_eq!(
        facts.set["flotilla.role.attempts"].value,
        MetadataValue::EntityRefs(vec![
            entity::convoy("kiwi", "old").expect("valid address"),
            entity::convoy("kiwi", "new").expect("valid address")
        ])
    );
    let between = role_catalog(&[role], &[old]);
    let diff = between.diff_patches(&after);
    let facts = find_entity(&diff, &role_entity_for("p", "governor"));
    assert!(facts.unset.contains(&"flotilla.role.current_attempt".into()));
    assert!(facts.unset.contains(&"flotilla.role.crew_sessions".into()));
}

#[tokio::test]
async fn replicated_declared_and_discovered_subjects_publish_the_same_multi_repo_graph() {
    use flotilla_protocol::{NodeId, ReferenceContext, Relationship, RepositoryAlias, Subject, SubjectKind};
    use flotilla_resources::{
        convoy_subject_rows, ChangeRequest, ChangeRequestSpec, Convoy, ConvoySpec, ConvoyStatus, DeclaredSubject, Forge, ForgeKind,
        ForgeSpec, InputMeta, Issue, IssueSpec, IssueStatus, ObservedIssueState, Resource, ResourceObject, SubjectDiscoverySource,
        WatchEvent,
    };
    use flotilla_store::ResourceBackend;
    async fn create<T: Resource>(backend: &ResourceBackend, name: &str, spec: &T::Spec) -> ResourceObject<T> {
        backend.using::<T>("flotilla").create(&InputMeta::builder().name(name.into()).build(), spec).await.expect("create fixture")
    }
    let author = ResourceBackend::new(InMemoryBackend::default());
    let replica = ResourceBackend::new(InMemoryBackend::default());
    let now = "2026-10-02T12:00:00Z".parse().expect("time");
    let gh = create::<Forge>(
        &author,
        "github",
        &ForgeSpec::builder()
            .forge_id("github".into())
            .kind(ForgeKind::Github)
            .hosts(["github.com".into()].into_iter().collect())
            .https_url("https://github.com".into())
            .git_ssh_host("github.com".into())
            .build(),
    )
    .await;
    let lab = create::<Forge>(
        &author,
        "lab",
        &ForgeSpec::builder()
            .forge_id("lab".into())
            .kind(ForgeKind::Forgejo)
            .hosts(["forge.example".into()].into_iter().collect())
            .https_url("https://forge.example/git/".into())
            .git_ssh_host("forge.example".into())
            .build(),
    )
    .await;
    let first_source = IssueSource { service: "github.com".into(), scope: "org/flotilla".into() };
    let second_source = IssueSource { service: "lab".into(), scope: "team/cleat".into() };
    let first = Subject { kind: SubjectKind::ChangeRequest, source: first_source.clone(), id: "42".into() };
    let second = Subject { kind: SubjectKind::ChangeRequest, source: second_source.clone(), id: "281".into() };
    let issue = Subject { kind: SubjectKind::Issue, source: second_source.clone(), id: "7".into() };
    let references = ReferenceContext {
        repositories: vec![
            RepositoryAlias {
                project: Some("flotilla".into()),
                alias: "c".into(),
                source: first_source,
                web_base: "https://github.com".into(),
                forge_alias: None,
            },
            RepositoryAlias {
                project: Some("wheelhouse".into()),
                alias: "c".into(),
                source: second_source,
                web_base: "https://forge.example/git".into(),
                forge_alias: Some("lab".into()),
            },
        ],
    };
    let mut requests = Vec::new();
    for (name, subject) in [("first", &first), ("second", &second)] {
        let record = create::<ChangeRequest>(
            &author,
            name,
            &ChangeRequestSpec::builder()
                .service(subject.source.service.clone())
                .scope(subject.source.scope.clone())
                .number(subject.id.parse().expect("number"))
                .observing_authority("kiwi".into())
                .build(),
        )
        .await;
        let status = ChangeRequestStatus {
            title: Observation::known(format!("Ship {name}"), now),
            author: Observation::known("alice".into(), now),
            state: Observation::known(ObservedChangeRequestState::Open, now),
            checks: Observation::known(ObservedChecks::Pass, now),
            mergeable: Observation::known(ObservedMergeability::Mergeable, now),
            head_sha: Observation::known("abc123".into(), now),
            review: ChangeRequestReviewObservation { actionable_at_head: Observation::known(false, now) },
            review_decision: Observation::known(ObservedReviewDecision::Approved, now),
            review_requested_from_owner: Observation::known(true, now),
        };
        let record = author
            .using::<ChangeRequest>("flotilla")
            .update_status(name, &record.metadata.resource_version, &status)
            .await
            .expect("observe request");
        replica
            .replica_writer::<ChangeRequest>(NodeId::new("kiwi"), "flotilla")
            .apply(WatchEvent::Added(record.clone()), now)
            .await
            .expect("replicate request");
        requests.push(record);
    }
    let issue_record = create::<Issue>(
        &author,
        "issue",
        &IssueSpec::builder().service("lab".into()).scope("team/cleat".into()).number(7).observing_authority("kiwi".into()).build(),
    )
    .await;
    let issue_record = author
        .using::<Issue>("flotilla")
        .update_status(
            "issue",
            &issue_record.metadata.resource_version,
            &IssueStatus {
                title: Observation::known("Make it work".into(), now),
                assignees: Observation::known(vec!["alice".into()], now),
                state: Observation::known(ObservedIssueState::Open, now),
                labels: Observation::known(vec!["ready".into()], now),
                updated_at: Observation::known(now, now),
            },
        )
        .await
        .expect("observe issue");
    replica
        .replica_writer::<Issue>(NodeId::new("kiwi"), "flotilla")
        .apply(WatchEvent::Added(issue_record.clone()), now)
        .await
        .expect("replicate issue");
    for forge in [&gh, &lab] {
        replica
            .replica_writer::<Forge>(NodeId::new("kiwi"), "flotilla")
            .apply(WatchEvent::Added(forge.clone()), now)
            .await
            .expect("replicate forge");
    }
    let convoy = create::<Convoy>(
        &author,
        "ship-it",
        &ConvoySpec::builder()
            .workflow_ref("dev".into())
            .project_ref("flotilla".into())
            .subjects(vec![
                DeclaredSubject { subject: first.clone(), relationship: Relationship::Produces, issue: None, change_request: None },
                DeclaredSubject { subject: issue.clone(), relationship: Relationship::WorksOn, issue: None, change_request: None },
            ])
            .build(),
    )
    .await;
    let mut status = ConvoyStatus { phase: flotilla_resources::ConvoyPhase::Active, ..Default::default() };
    status.discover_subject(first, Relationship::Produces, SubjectDiscoverySource::Claim, now);
    status.discover_subject(second, Relationship::Produces, SubjectDiscoverySource::Branch, now);
    let convoy = author
        .using::<Convoy>("flotilla")
        .update_status("ship-it", &convoy.metadata.resource_version, &status)
        .await
        .expect("discover subjects");
    replica
        .replica_writer::<Convoy>(NodeId::new("kiwi"), "flotilla")
        .apply(WatchEvent::Added(convoy.clone()), now)
        .await
        .expect("replicate convoy");
    let project = |convoy: &ResourceObject<Convoy>, observations: &SubjectCatalogInput| {
        let rows = [ConvoyRow::builder()
            .home(convoy_ref("flotilla", "ship-it").host.clone().expect("test convoy is homed"))
            .resource(convoy_ref("flotilla", "ship-it"))
            .name("ship-it")
            .workflow_ref("dev")
            .phase(ConvoyPhase::Active)
            .project_ref("project/dev/platform")
            .subjects(convoy_subject_rows(convoy, &references))
            .build()];
        let mut input = catalog_input(&rows);
        input.subjects = Some(observations);
        project_catalog(&input, &mint())
    };
    let local_observations = SubjectCatalogInput {
        change_requests: requests,
        issues: vec![issue_record],
        forges: vec![gh, lab],
        references: references.clone(),
        now: Some(now),
        ..Default::default()
    };
    let remote_observations = SubjectCatalogInput {
        change_requests: replica
            .including_replicas::<ChangeRequest>("flotilla")
            .list()
            .await
            .expect("replicated requests")
            .items
            .into_iter()
            .map(|item| item.object)
            .collect(),
        issues: replica
            .including_replicas::<Issue>("flotilla")
            .list()
            .await
            .expect("replicated issues")
            .items
            .into_iter()
            .map(|item| item.object)
            .collect(),
        forges: replica
            .including_replicas::<Forge>("flotilla")
            .list()
            .await
            .expect("replicated forges")
            .items
            .into_iter()
            .map(|item| item.object)
            .collect(),
        references: references.clone(),
        now: Some(now),
        ..Default::default()
    };
    let remote_convoy = replica.including_replicas::<Convoy>("flotilla").get("ship-it").await.expect("replicated convoy").object;
    let local = project(&convoy, &local_observations);
    assert_eq!(local, project(&remote_convoy, &remote_observations));
    let patches = local.reassert_patches();
    let convoy = find_entity(&patches, &entity::convoy("kiwi", "ship-it").expect("valid address"));
    assert_eq!(
        convoy.set["flotilla.subject.produces"].value,
        MetadataValue::EntityRefs(vec![cr_entity("github.com", "org/flotilla", "42"), cr_entity("lab", "team/cleat", "281")])
    );
    let first = find_entity(&patches, &cr_entity("github.com", "org/flotilla", "42"));
    // Replicated subjects join the same shared project on every host.
    assert_eq!(text(first, SEGMENT_PROJECT), "project:platform");
    assert_eq!(text(first, KEY_DISPLAY_LABEL), "flotilla/c!42");
    assert_eq!(text(first, "flotilla.change_request.title"), "Ship first");
    assert_eq!(text(first, "flotilla.change_request.readiness"), "ready_to_merge");
    assert_eq!(text(first, "flotilla.change_request.checks"), "pass");
    assert_eq!(text(first, "flotilla.change_request.author.observed_at"), "2026-10-02T12:00:00+00:00");
    assert_eq!(first.set["flotilla.forge"].value, MetadataValue::EntityRefs(vec![entity::forge(&forge_named("github"))]));
    let issue = find_entity(&patches, &issue_entity("lab", "team/cleat", "7"));
    assert_eq!(text(issue, SEGMENT_PROJECT), "project:platform");
    assert_eq!(text(issue, KEY_DISPLAY_LABEL_SHORT), "wheelhouse/c#7");
    assert_eq!(issue.set["flotilla.issue.labels"].value, MetadataValue::StringList(vec!["ready".into()]));
    assert_eq!(issue.set["flotilla.issue.assignees"].value, MetadataValue::StringList(vec!["alice".into()]));
    assert_eq!(
        issue.set["flotilla.subject_of.works_on"].value,
        MetadataValue::EntityRefs(vec![entity::convoy("kiwi", "ship-it").expect("valid address")])
    );
    let forge = find_entity(&patches, &entity::forge(&forge_named("lab")));
    assert_eq!(text(forge, "flotilla.forge.web_url"), "https://forge.example/git");
    assert_eq!(text(forge, "flotilla.forge.change_request_url_template"), "{web_url}/{scope}/pulls/{number}");
}

// Behaviour (#2454): both subject kinds publish the unique linking project,
// independently of awareness and host; zero or multiple projects publish none.
#[hegel::test]
fn subject_project_is_unambiguous(tc: hegel::TestCase) {
    use flotilla_protocol::{result_set::ConvoySubjectRow, Relationship, Subject, SubjectKind};
    use flotilla_resources::{ChangeRequest, ChangeRequestSpec, InputMeta, Issue, IssueSpec};
    use flotilla_store::ResourceBackend;
    use hegel::generators as gs;

    // Empty through repeated and conflicting projects, missing project refs,
    // all relationship kinds, remote/local origins, and role disagreement.
    // Convoy project 3 means no reference; roles always name a project in 0..=2.
    let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(6));
    let with_role = tc.draw(gs::booleans());
    let source = IssueSource { service: "github".into(), scope: "org/repo".into() };
    let subjects = [
        Subject { kind: SubjectKind::ChangeRequest, source: source.clone(), id: "42".into() },
        Subject { kind: SubjectKind::Issue, source: source.clone(), id: "42".into() },
    ];
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    let observations = runtime.block_on(async {
        SubjectCatalogInput {
            change_requests: vec![backend
                .using::<ChangeRequest>("dev")
                .create(
                    &InputMeta::builder().name("cr".into()).build(),
                    &ChangeRequestSpec::builder()
                        .service("github".into())
                        .scope("org/repo".into())
                        .number(42)
                        .observing_authority("kiwi".into())
                        .build(),
                )
                .await
                .expect("request")],
            issues: vec![backend
                .using::<Issue>("dev")
                .create(
                    &InputMeta::builder().name("issue".into()).build(),
                    &IssueSpec::builder()
                        .service("github".into())
                        .scope("org/repo".into())
                        .number(42)
                        .observing_authority("kiwi".into())
                        .build(),
                )
                .await
                .expect("issue")],
            ..Default::default()
        }
    });
    let mut expected = std::collections::BTreeSet::new();
    let mut convoys = Vec::new();
    for index in 0..count {
        let project = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
        let relationship =
            [Relationship::Produces, Relationship::Adopts, Relationship::WorksOn, Relationship::Supersedes, Relationship::References]
                [tc.draw(gs::integers::<usize>().min_value(0).max_value(4))];
        let resource = convoy_ref("dev", &format!("convoy-{index}"));
        let mut convoy = ConvoyRow::builder()
            .home(resource.host.clone().expect("test convoy is homed"))
            .resource(resource)
            .name(format!("convoy-{index}"))
            .project_ref(format!("project/dev/p{project}"))
            .workflow_ref("dev")
            .phase(ConvoyPhase::Active)
            .build();
        expected.insert(format!("project:p{project}"));
        convoy.subjects = subjects
            .iter()
            .map(|subject| ConvoySubjectRow {
                subject: subject.clone(),
                relationship,
                declared: false,
                short: "42".into(),
                url: None,
                repository_key: None,
            })
            .collect();
        if with_role && index == 0 {
            convoy.ensured_from = Some("ensure".into());
        }
        // Every generated linker has a twin on the other host origin. Their
        // identical project must deduplicate rather than become ambiguity.
        let mut twin = convoy.clone();
        twin.resource.name = format!("peer-{index}");
        twin.name = format!("peer-{index}");
        twin.resource.host = Some(HostName::new("udder"));
        twin.ensured_from = None;
        convoys.extend([convoy, twin]);
    }
    let roles = if with_role && count > 0 {
        let project = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
        expected.insert(format!("project:p{project}"));
        vec![StandingRoleRow::builder()
            .resource(ResourceRef::new("flotilla.work/v1", "ConvoyEnsure", "dev", "ensure"))
            .project_ref(format!("project/dev/p{project}"))
            .role("governor")
            .strikes(0)
            .build()]
    } else {
        vec![]
    };
    let awareness = [AwarenessNode::builder()
        .id("project/dev/p0".to_owned())
        .kind(AwarenessKind::Project)
        .label("p0".to_owned())
        .state(AwarenessState::Waiting)
        .as_of(Timestamp::UNIX_EPOCH)
        .counts(AwarenessCounts::builder().total(1).issues(1).build())
        .entries(vec![AwarenessEntry::builder()
            .id("issue/org/repo/42".to_owned())
            .kind(AwarenessKind::Issue)
            .label("issue".to_owned())
            .state(AwarenessState::Waiting)
            .as_of(Timestamp::UNIX_EPOCH)
            .issue_refs(vec![IssueRef { source, id: "42".into() }])
            .build()])
        .build()];
    for nodes in [None, Some(&[][..]), Some(&awareness[..])] {
        let mut input = catalog_input(&convoys);
        input.subjects = Some(&observations);
        input.standing_roles = &roles;
        input.awareness = nodes;
        let patches = project_catalog(&input, &mint()).reassert_patches();
        // Unlinked records are outside subject projection; awareness may
        // independently publish the issue, but must not publish a request.
        if count == 0 {
            assert!(!patches.iter().any(|patch| patch.target == MetadataTarget::Entity(cr_entity("github", "org/repo", "42"))));
            continue;
        }
        for subject in &subjects {
            let target = match subject.kind {
                SubjectKind::ChangeRequest => cr_entity("github", "org/repo", "42"),
                SubjectKind::Issue => issue_entity(&subject.source.service, &subject.source.scope, "42"),
            };
            let actual = find_entity(&patches, &target).set.get(SEGMENT_PROJECT).map(|value| &value.value);
            let wanted = (expected.len() == 1).then(|| MetadataValue::text(expected.first().expect("unique project")));
            assert_eq!(actual, wanted.as_ref());
        }
    }
}

// Behaviour (#2471): duplicate subject names select one complete observation,
// independently of arrival order, and preserve the union of convoy history.
#[hegel::test]
fn duplicate_request_subjects_have_one_observation(tc: hegel::TestCase) {
    use flotilla_protocol::Relationship;
    use flotilla_resources::{select_change_requests, ChangeRequest, ChangeRequestSpec, ChangeRequestSubjectHistory, InputMeta};
    use flotilla_store::ResourceBackend;
    use hegel::generators as gs;

    // Cover empty/single/many records, equal and unequal timestamps, multiple
    // authorities, known/unknown fields, unrelated subject numbers, and rotations.
    let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(6));
    let offset = tc.draw(gs::integers::<usize>().min_value(0).max_value(6));
    let now: Timestamp = "2026-10-02T12:00:00Z".parse().expect("time");
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    let mut records = Vec::new();
    let mut expected = BTreeMap::new();
    for index in 0..count {
        let stamp = tc.draw(gs::integers::<i64>().min_value(0).max_value(2));
        let authority = tc.draw(gs::integers::<usize>().min_value(0).max_value(2)).to_string();
        let number = tc.draw(gs::integers::<u64>().min_value(42).max_value(43));
        let known = tc.draw(gs::booleans());
        let canonical = index == 0 && tc.draw(gs::booleans());
        let name = if canonical {
            flotilla_resources::address::record_name(
                &flotilla_resources::address::stored_change_request_address("github", "org/repo", number, &[])
                    .expect("change request address"),
            )
            .expect("record name")
        } else {
            format!("duplicate-{index}")
        };
        let mut record = runtime
            .block_on(
                backend.using::<ChangeRequest>("dev").create(
                    &InputMeta::builder().name(name.clone()).build(),
                    &ChangeRequestSpec::builder()
                        .service("github".into())
                        .scope("org/repo".into())
                        .number(number)
                        .observing_authority(authority.clone())
                        .subject_of(vec![ChangeRequestSubjectHistory::builder()
                            .namespace("dev".into())
                            .convoy(format!("convoy-{index}"))
                            .origin("kiwi".into())
                            .relationship(Relationship::Produces)
                            .role("coder".into())
                            .last_seen(now)
                            .build()])
                        .build(),
                ),
            )
            .expect("record");
        let at = now + std::time::Duration::from_secs(stamp as u64);
        record.status = Some(ChangeRequestStatus {
            title: if known { Observation::known(name.clone(), at) } else { Observation::unknown(at) },
            author: Observation::default(),
            state: Observation::known(ObservedChangeRequestState::Open, at),
            checks: Observation::unknown(at),
            mergeable: Observation::unknown(at),
            head_sha: Observation::unknown(at),
            review: ChangeRequestReviewObservation { actionable_at_head: Observation::unknown(at) },
            review_decision: Observation::unknown(at),
            review_requested_from_owner: Observation::unknown(at),
        });
        record.spec.subject_of.push(
            ChangeRequestSubjectHistory::builder()
                .namespace("dev".into())
                .convoy("shared-producer".into())
                .origin("kiwi".into())
                .relationship(Relationship::Produces)
                .role("coder".into())
                .last_seen(at)
                .build(),
        );
        let rank = (stamp, authority, canonical, name);
        let winner = expected.entry(number).or_insert((rank.clone(), record.status.clone()));
        if rank > winner.0 {
            *winner = (rank, record.status.clone());
        }
        records.push(record);
    }
    let selected = select_change_requests(&records);
    // The returned source tag is the exact winner, even when observations tie.
    for (_, (object, index)) in
        flotilla_resources::select_change_request_sources(records.iter().enumerate().map(|(index, object)| (object, index)))
    {
        assert_eq!(object.metadata.name, records[index].metadata.name);
        assert_eq!(object.status, records[index].status);
    }
    for (subject, record) in &selected {
        let number = subject.id.parse::<u64>().expect("number");
        assert_eq!(record.status, expected[&number].1);
        assert_eq!(record.spec.subject_of.len(), records.iter().filter(|record| record.spec.number == number).count() + 1);
        let latest = records
            .iter()
            .filter(|record| record.spec.number == number)
            .flat_map(|record| &record.spec.subject_of)
            .filter(|entry| entry.convoy == "shared-producer")
            .map(|entry| entry.last_seen)
            .max()
            .expect("producer history");
        assert_eq!(
            record.spec.subject_of.iter().find(|entry| entry.convoy == "shared-producer").expect("merged history").last_seen,
            latest
        );
    }
    let convoys = [42, 43].map(|number| {
        let mut row = ConvoyRow::builder()
            .home(convoy_ref("dev", "live").host.clone().expect("test convoy is homed"))
            .resource(convoy_ref("dev", "live"))
            .name("live")
            .project_ref("flotilla")
            .workflow_ref("dev")
            .phase(ConvoyPhase::Active)
            .build();
        row.subjects.push(flotilla_protocol::result_set::ConvoySubjectRow {
            subject: flotilla_protocol::Subject {
                kind: flotilla_protocol::SubjectKind::ChangeRequest,
                source: IssueSource { service: "github".into(), scope: "org/repo".into() },
                id: number.to_string(),
            },
            relationship: Relationship::Produces,
            declared: false,
            short: number.to_string(),
            url: None,
            repository_key: None,
        });
        row
    });
    let observations = SubjectCatalogInput { change_requests: records.clone(), ..Default::default() };
    let mut input = catalog_input(&convoys);
    input.subjects = Some(&observations);
    let patches = project_catalog(&input, &mint()).reassert_patches();
    for (number, (_, status)) in &expected {
        let patch = find_entity(&patches, &cr_entity("github", "org/repo", number.to_string()));
        let expected_title = status.as_ref().expect("status").title.value.as_deref();
        assert_eq!(
            patch.set.get("flotilla.change_request.title").and_then(|value| match &value.value {
                MetadataValue::Text(text) => Some(text.as_str()),
                _ => None,
            }),
            expected_title
        );
    }
    records.reverse();
    if count > 0 {
        records.rotate_left(offset % count);
    }
    assert_eq!(
        serde_json::to_value(select_change_requests(&records).into_values().collect::<Vec<_>>()).expect("json"),
        serde_json::to_value(selected.into_values().collect::<Vec<_>>()).expect("json")
    );
}

// Behaviour (ADR 0051): an open produced request outlives its deleted convoy,
// preserves reverse links, and vanishes when merged/closed. Unknown is retained
// conservatively by storage but is not presented as an observed open orphan.
#[test]
fn orphaned_request_keeps_departed_convoy_edge_until_terminal() {
    use flotilla_protocol::Relationship;
    use flotilla_resources::{ChangeRequest, ChangeRequestSpec, ChangeRequestSubjectHistory, InputMeta};
    use flotilla_store::ResourceBackend;
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    let now = "2026-10-02T12:00:00Z".parse().expect("time");
    let mut record = runtime
        .block_on(
            backend.using::<ChangeRequest>("dev").create(
                &InputMeta::builder().name("noncanonical".into()).build(),
                &ChangeRequestSpec::builder()
                    .service("github".into())
                    .scope("org/repo".into())
                    .number(42)
                    .observing_authority("node".into())
                    .subject_of(vec![ChangeRequestSubjectHistory::builder()
                        .namespace("dev".into())
                        .convoy("departed".into())
                        .origin("kiwi".into())
                        .relationship(Relationship::Produces)
                        .role("coder".into())
                        .last_seen(now)
                        .build()])
                    .build(),
            ),
        )
        .expect("record");
    let cr = cr_entity("github", "org/repo", "42");
    for state in [
        ObservedChangeRequestState::Open,
        ObservedChangeRequestState::Draft,
        ObservedChangeRequestState::Merged,
        ObservedChangeRequestState::Closed,
    ] {
        record.status = Some(ChangeRequestStatus {
            title: Observation::default(),
            author: Observation::default(),
            state: Observation::known(state, now),
            checks: Observation::default(),
            mergeable: Observation::default(),
            head_sha: Observation::default(),
            review: ChangeRequestReviewObservation { actionable_at_head: Observation::default() },
            review_decision: Observation::default(),
            review_requested_from_owner: Observation::default(),
        });
        let observations = SubjectCatalogInput { change_requests: vec![record.clone()], now: Some(now), ..Default::default() };
        let mut input = catalog_input(&[]);
        input.subjects = Some(&observations);
        let catalog = project_catalog(&input, &mint());
        let patches = catalog.reassert_patches();
        if matches!(state, ObservedChangeRequestState::Open | ObservedChangeRequestState::Draft) {
            let patch = find_entity(&patches, &cr);
            assert_eq!(patch.set["flotilla.orphaned"].value, MetadataValue::Bool(true));
            assert_eq!(
                patch.set["flotilla.subject_of.produces"].value,
                MetadataValue::EntityRefs(vec![entity::convoy("kiwi", "departed").expect("valid address")])
            );
        } else {
            assert!(!patches.iter().any(|patch| patch.target == MetadataTarget::Entity(cr.clone())));
        }
    }
}

// Behaviour (#2508, ADR 0051): both subject kinds resolve github.com to a
// presentation-only default, while every declared covering Forge wins.
#[hegel::test]
fn builtin_github_forge_resolves_subjects(tc: hegel::TestCase) {
    use flotilla_protocol::{result_set::ConvoySubjectRow, Relationship, Subject, SubjectKind};
    use flotilla_resources::{ChangeRequestSpec, ForgeKind, ForgeSpec, InputMeta, IssueSpec};
    use flotilla_store::ResourceBackend;
    use hegel::generators as gs;

    // Cover absent, unrelated, installation-URL and host-alias
    // declarations, empty through duplicate links, and number boundaries.
    let awareness = tc.draw(gs::booleans());
    let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
    let number = tc.draw(gs::integers::<u32>().min_value(1).max_value(u32::MAX));
    // Forge resource IDs are DNS labels, so github.com cannot be an exact ID.
    // Every valid covering mode is drawn.
    #[derive(Clone, Copy, Debug)]
    enum Coverage {
        Absent,
        Unrelated,
        InstallationUrl,
        HostAlias,
    }
    let mode = [Coverage::Absent, Coverage::Unrelated, Coverage::InstallationUrl, Coverage::HostAlias]
        [tc.draw(gs::integers::<usize>().min_value(0).max_value(3))];
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let mut observations = runtime.block_on(async {
        SubjectCatalogInput {
            change_requests: vec![backend
                .using::<ChangeRequest>("dev")
                .create(
                    &InputMeta::builder().name("cr".into()).build(),
                    &ChangeRequestSpec::builder()
                        .service("github.com".into())
                        .scope("org/repo".into())
                        .number(number.into())
                        .observing_authority("kiwi".into())
                        .build(),
                )
                .await
                .expect("change request")],
            issues: vec![backend
                .using::<Issue>("dev")
                .create(
                    &InputMeta::builder().name("issue".into()).build(),
                    &IssueSpec::builder()
                        .service("github.com".into())
                        .scope("org/repo".into())
                        .number(number.into())
                        .observing_authority("kiwi".into())
                        .build(),
                )
                .await
                .expect("issue")],
            ..Default::default()
        }
    });
    let source = IssueSource { service: "github.com".into(), scope: "org/repo".into() };
    let subjects = [
        Subject { kind: SubjectKind::ChangeRequest, source: source.clone(), id: number.to_string() },
        Subject { kind: SubjectKind::Issue, source, id: number.to_string() },
    ];
    let mut convoy = ConvoyRow::builder()
        .home(convoy_ref("dev", "work").host.clone().expect("test convoy is homed"))
        .resource(convoy_ref("dev", "work"))
        .name("work")
        .project_ref("flotilla")
        .workflow_ref("dev")
        .phase(ConvoyPhase::Active)
        .build();
    convoy.subjects = (0..count)
        .flat_map(|_| {
            subjects.iter().map(|subject| ConvoySubjectRow {
                subject: subject.clone(),
                relationship: Relationship::Produces,
                declared: false,
                short: subject.id.clone(),
                url: None,
                repository_key: None,
            })
        })
        .collect();
    let convoys = [convoy];
    let build = |observations: &SubjectCatalogInput| {
        let mut input = catalog_input(&convoys);
        input.subjects = Some(observations);
        if awareness {
            input.awareness = Some(&[]);
        }
        project_catalog(&input, &mint())
    };
    let declaration = match mode {
        Coverage::Absent => None,
        Coverage::Unrelated => Some(("lab", "https://lab.example", "lab.example", ForgeKind::Github)),
        Coverage::InstallationUrl => Some(("declared", "https://github.com/", "declared.example", ForgeKind::Github)),
        Coverage::HostAlias => Some(("declared", "https://declared.example", "github.com", ForgeKind::Forgejo)),
    };
    if let Some((id, url, host, kind)) = declaration {
        observations.forges.push(runtime.block_on(async {
            backend
                .using::<Forge>("dev")
                .create(
                    &InputMeta::builder().name(id.into()).build(),
                    &ForgeSpec::builder()
                        .forge_id(id.into())
                        .kind(kind)
                        .hosts([host.into()].into_iter().collect())
                        .https_url(url.into())
                        .git_ssh_host(host.into())
                        .build(),
                )
                .await
                .expect("forge")
        }));
    }
    let catalog = build(&observations);
    let patches = catalog.reassert_patches();
    // A github.com subject resolves to the built-in forge whichever Forge claims the host.
    let expected_id = "forge:github";
    let forge = EntityRef::new("forge", expected_id);
    let facts = find_entity(&patches, &forge);
    assert_eq!(text(facts, "flotilla.forge.kind"), "github", "{mode:?}");
    assert_eq!(text(facts, "flotilla.forge.web_url"), "https://github.com", "{mode:?}");
    assert_eq!(text(facts, "flotilla.forge.change_request_url_template"), "{web_url}/{scope}/pull/{number}", "{mode:?}");
    assert_eq!(text(facts, "flotilla.forge.issue_url_template"), "{web_url}/{scope}/issues/{number}", "{mode:?}");
    for subject in &subjects {
        let target = match subject.kind {
            SubjectKind::ChangeRequest => cr_entity("github.com", "org/repo", &subject.id),
            SubjectKind::Issue => issue_entity(&subject.source.service, &subject.source.scope, &subject.id),
        };
        if count == 0 {
            assert!(!patches.iter().any(|patch| patch.target == MetadataTarget::Entity(target.clone())));
            continue;
        }
        let patch = find_entity(&patches, &target);
        assert_eq!(text(patch, "flotilla.subject.service"), "github.com", "{mode:?}");
        assert_eq!(text(patch, "flotilla.subject.scope"), "org/repo", "{mode:?}");
        assert_eq!(text(patch, "flotilla.subject.number"), subject.id, "{mode:?}");
        // The serialized PM connector payload is the consumer's contract.
        let wire = serde_json::to_value(patch).expect("wire patch");
        assert_eq!(
            wire["set"]["flotilla.forge"]["value"],
            serde_json::json!({
                "type": "entity-refs", "value": [{"provider": "", "kind": "forge", "id": expected_id}]
            }),
            "{mode:?}"
        );
    }
    if matches!(mode, Coverage::InstallationUrl | Coverage::HostAlias) {
        find_entity(&patches, &EntityRef::new("forge", "forge:declared"));
    }
    // Projection never creates a Forge resource for the fallback.
    let stored = runtime.block_on(backend.using::<Forge>("dev").list()).expect("stored forges");
    assert_eq!(stored.items.len(), usize::from(!matches!(mode, Coverage::Absent)), "{mode:?}");
}

// #1961: PM facts keep Active lifecycle, structured blockers and attachment
// capability independent; a recovery diff replaces the blocked explanation.
#[hegel::test]
fn catalog_readiness_explains_unavailable_attachment_and_clears_on_recovery(tc: hegel::TestCase) {
    use flotilla_protocol::result_set::ReadinessBlocker;
    use hegel::generators as gs;

    use crate::keys::{KEY_READINESS_ATTACH_AVAILABLE, KEY_READINESS_BLOCKERS, KEY_READINESS_STATE};
    let states = [ReadinessState::Provisioning, ReadinessState::Blocked, ReadinessState::Failed];
    let state = states[tc.draw(gs::integers::<usize>().min_value(0).max_value(2))];
    let awareness_mode = tc.draw(gs::booleans());
    let provisioning = convoy_ref("dev", "provisioning");
    let entries = [
        ("convoy/dev/provisioning", AwarenessKind::Convoy, provisioning.clone()),
        ("vessel/dev/provisioning/coder", AwarenessKind::Vessel, provisioning.subresource("vessels/coder")),
    ]
    .into_iter()
    .map(|(id, kind, reference)| {
        AwarenessEntry::builder()
            .id(id.into())
            .kind(kind)
            .refs(vec![reference])
            .label("coder".into())
            .state(AwarenessState::Active)
            .as_of(Timestamp::UNIX_EPOCH)
            .build()
    })
    .collect();
    let nodes = [AwarenessNode::builder()
        .id("project/dev/p".into())
        .kind(AwarenessKind::Project)
        .label("p".into())
        .scope(flotilla_protocol::QueryScope::new("dev", "p"))
        .state(AwarenessState::Active)
        .as_of(Timestamp::UNIX_EPOCH)
        .counts(AwarenessCounts::default())
        .entries(entries)
        .build()];
    let reference = convoy_ref("dev", "provisioning");
    let mut work = vessel().convoy(&reference).name("coder").phase(WorkPhase::Running).call();
    work.readiness = Readiness {
        state,
        blockers: vec![ReadinessBlocker {
            resource: ResourceRef::new("flotilla.work/v1", "Checkout", "dev", "ops").on_host(work.host.clone()),
            phase: "Preparing".into(),
            reason: "Forgejo authentication refused".into(),
        }],
    };
    let mut convoy = ConvoyRow::builder()
        .home(reference.host.clone().expect("test convoy is homed"))
        .resource(reference)
        .name("governor")
        .project_ref("flotilla")
        .workflow_ref("governor")
        .phase(ConvoyPhase::Active)
        .vessels(vec![work])
        .build();
    let mut input = catalog_input(std::slice::from_ref(&convoy));
    input.awareness = awareness_mode.then_some(nodes.as_slice());
    let before = project_catalog(&input, &mint());
    let convoy_entity = entity::convoy("kiwi", "provisioning").expect("valid address");
    let vessel_entity = entity::vessel("kiwi", "provisioning", "coder").expect("valid address");
    let patches = before.reassert_patches();
    for entity in [&convoy_entity, &vessel_entity] {
        let facts = find_entity(&patches, entity);
        assert_eq!(text(facts, KEY_CONVOY_PHASE), "active");
        assert_eq!(text(facts, KEY_READINESS_STATE), state.as_str());
        assert_eq!(facts.set[KEY_READINESS_ATTACH_AVAILABLE].value, MetadataValue::Bool(false));
        let MetadataValue::StringList(blockers) = &facts.set[KEY_READINESS_BLOCKERS].value else {
            panic!("structured blockers");
        };
        let decoded: ReadinessBlocker = serde_json::from_str(&blockers[0]).expect("blocker JSON");
        assert_eq!(decoded, convoy.vessels[0].readiness.blockers[0]);
        assert!(!facts.set.contains_key(KEY_PRIMARY_ACTION_RECIPE));
        assert_ne!(text(facts, KEY_STATUS_STATE), "active");
    }
    convoy.vessels[0].readiness = Readiness { state: ReadinessState::Ready, blockers: Vec::new() };
    convoy.vessels[0].materialize = Some("terminal-provisioning-coder".into());
    let convoys = [convoy];
    let mut input = catalog_input(&convoys);
    input.awareness = awareness_mode.then_some(nodes.as_slice());
    let after = project_catalog(&input, &mint());
    let patches = after.diff_patches(&before);
    for entity in [&convoy_entity, &vessel_entity] {
        let facts = find_entity(&patches, entity);
        assert_eq!(text(facts, KEY_READINESS_STATE), "ready");
        assert_eq!(facts.set[KEY_READINESS_BLOCKERS].value, MetadataValue::StringList(Vec::new()));
        assert_eq!(facts.set[KEY_READINESS_ATTACH_AVAILABLE].value, MetadataValue::Bool(true));
        assert!(facts.set.contains_key(KEY_PRIMARY_ACTION_RECIPE));
    }
}

#[test]
fn catalog_readiness_multi_vessel_attachment_and_unknown_evidence() {
    use crate::keys::{KEY_READINESS_ATTACH_AVAILABLE, KEY_READINESS_BLOCKERS, KEY_READINESS_STATE};
    let reference = convoy_ref("dev", "provisioning");
    let mut work = vessel().convoy(&reference).name("coder").phase(WorkPhase::Running).call();
    work.readiness = Readiness::default();
    let mut convoy = ConvoyRow::builder()
        .home(reference.host.clone().expect("test convoy is homed"))
        .resource(reference)
        .name("governor")
        .project_ref("flotilla")
        .workflow_ref("governor")
        .phase(ConvoyPhase::Active)
        .vessels(vec![work])
        .build();
    let patches = project_catalog(&catalog_input(std::slice::from_ref(&convoy)), &mint()).reassert_patches();
    let facts = find_entity(&patches, &entity::convoy("kiwi", "provisioning").expect("valid address"));
    assert_eq!(text(facts, KEY_CONVOY_PHASE), "active");
    assert_eq!(text(facts, KEY_READINESS_STATE), "unknown");
    assert_eq!(text(facts, KEY_STATUS_STATE), "waiting");
    assert_eq!(facts.set[KEY_READINESS_BLOCKERS].value, MetadataValue::StringList(Vec::new()));
    convoy.vessels[0].readiness.state = ReadinessState::Ready;
    convoy.vessels[0].materialize = Some("terminal-coder".into());
    let mut second = convoy.vessels[0].clone();
    second.name = "reviewer".into();
    second.materialize = Some("terminal-reviewer".into());
    convoy.vessels.push(second);
    let patches = project_catalog(&catalog_input(&[convoy]), &mint()).reassert_patches();
    let facts = find_entity(&patches, &entity::convoy("kiwi", "provisioning").expect("valid address"));
    assert_eq!(text(facts, KEY_READINESS_STATE), "ready");
    assert_eq!(facts.set[KEY_READINESS_ATTACH_AVAILABLE].value, MetadataValue::Bool(false));
    assert!(!facts.set.contains_key(KEY_PRIMARY_ACTION_RECIPE));
    for name in ["coder", "reviewer"] {
        let facts = find_entity(&patches, &entity::vessel("kiwi", "provisioning", name).expect("valid address"));
        assert_eq!(facts.set[KEY_READINESS_ATTACH_AVAILABLE].value, MetadataValue::Bool(true));
        assert!(facts.set.contains_key(KEY_PRIMARY_ACTION_RECIPE));
    }
}

// Contract #2650: the catalog preserves placement configuration as raw facts,
// and unknown facts stay absent. Generate both stances, unknown/known models,
// minimal/nonminimal allocations, empty/nonempty alternatives and quota bounds.
#[hegel::test]
fn placement_catalog_preserves_raw_facts(tc: hegel::TestCase) {
    use flotilla_protocol::{
        CanonicalHostId, ConfiguredResourceLimits, FulfilmentAllocation, FulfilmentAllocationCandidate, PlacementDecision,
        PlacementTargetHost,
    };

    use crate::keys::*;
    let contained = tc.draw(hegel::generators::booleans());
    let known_model = tc.draw(hegel::generators::booleans());
    let minimal = tc.draw(hegel::generators::booleans());
    let jobs = tc.draw(hegel::generators::integers::<usize>().min_value(1).max_value(64));
    let alternatives = if tc.draw(hegel::generators::booleans()) { vec!["another-policy".to_owned()] } else { vec![] };
    let viable = alternatives
        .iter()
        .map(|policy| {
            flotilla_protocol::PlacementViableCandidate::builder()
                .kind(policy.clone())
                .target_host(
                    PlacementTargetHost::builder().reference(CanonicalHostId::resolved("host-kiwi")).display_name("kiwi".into()).build(),
                )
                .reason("available but not chosen".to_string())
                .build()
        })
        .collect::<Vec<_>>();
    let reference = convoy_ref("dev", "placement");
    let mut row = vessel().convoy(&reference).name("work").phase(WorkPhase::Running).call();
    row.environment_ref = Some("env-work".into());
    row.effective_stance = Some(if contained { "contained" } else { "host-direct" }.into());
    let kind = if contained { "docker-crew-image-feta" } else { "host-direct-feta" };
    row.placement_decision = Some(
        PlacementDecision::builder()
            .kind("policy-work".into())
            .target_host(
                PlacementTargetHost::builder().reference(CanonicalHostId::resolved("host-feta")).display_name("feta".into()).build(),
            )
            .minimal_alternatives(alternatives.clone())
            .viable_not_selected(viable.clone())
            .allocation(FulfilmentAllocation {
                chosen_kind: kind.into(),
                reservation_reason: None,
                candidates: vec![FulfilmentAllocationCandidate {
                    kind: kind.into(),
                    host: "host-feta".into(),
                    cost_class: "cheap".into(),
                    host_ready: true,
                    sleeping_until: None,
                    free_vessel_slots: Some(1),
                    max_vessels: None,
                    single_tenant: false,
                    reserved_for_platform: false,
                    minimal,
                    available: true,
                }],
            })
            .build(),
    );
    row.configured_limits = Some(ConfiguredResourceLimits {
        cpus: contained.then_some(jobs),
        cpu_shares: None,
        build_jobs: Some(jobs),
        linker_threads: Some(jobs),
    });
    row.image_ref = contained.then(|| "crew:latest".into());
    row.local_image_id = contained.then(|| "sha256:abcdef1234567890".into());
    row.crew = vec![CrewMemberSummary {
        role: "coder".into(),
        command_preview: "codex".into(),
        requested_stance: None,
        effective_stance: None,
        session: Some("feta/session-work".into()),
        adapter: Some("codex".into()),
        model: known_model.then(|| "gpt-6.1-sol".into()),
        agent_session: None,
    }];
    let convoy = ConvoyRow::builder()
        .home(reference.host.clone().expect("test convoy is homed"))
        .resource(reference)
        .name("placement")
        .project_ref("flotilla")
        .workflow_ref("code")
        .phase(ConvoyPhase::Active)
        .placement_decision(row.placement_decision.clone().expect("recorded placement decision"))
        .vessels(vec![row])
        .build();
    let patches = project_catalog(&catalog_input(&[convoy]), &mint()).reassert_patches();
    let patch = find_entity(&patches, &entity::vessel("kiwi", "placement", "work").expect("valid address"));
    assert_eq!(text(patch, KEY_VESSEL_KIND), kind);
    assert_eq!(text(patch, KEY_VESSEL_POLICY), "policy-work");
    assert_eq!(text(patch, KEY_VESSEL_ENV), "env-work");
    assert_eq!(text(patch, KEY_VESSEL_HOST_REF), "host-feta");
    assert_eq!(text(patch, KEY_VESSEL_HOST_NAME), "feta");
    assert_eq!(text(patch, KEY_VESSEL_STANCE), if contained { "contained" } else { "host-direct" });
    assert_eq!(text(patch, KEY_VESSEL_COST_CLASS), "cheap");
    assert_eq!(patch.set[KEY_VESSEL_MINIMAL].value, MetadataValue::Bool(minimal));
    assert_eq!(patch.set[KEY_VESSEL_MINIMAL_ALTERNATIVES].value, MetadataValue::StringList(alternatives));
    assert_eq!(
        serde_json::from_str::<Vec<flotilla_protocol::PlacementViableCandidate>>(&text(patch, KEY_VESSEL_ALTERNATIVES))
            .expect("structured placement alternatives"),
        viable
    );
    let convoy_patch = find_entity(&patches, &entity::convoy("kiwi", "placement").expect("valid address"));
    for (convoy_key, vessel_key) in [
        (KEY_CONVOY_POLICY, KEY_VESSEL_POLICY),
        (KEY_CONVOY_KIND, KEY_VESSEL_KIND),
        (KEY_CONVOY_HOST_REF, KEY_VESSEL_HOST_REF),
        (KEY_CONVOY_HOST_NAME, KEY_VESSEL_HOST_NAME),
        (KEY_CONVOY_COST_CLASS, KEY_VESSEL_COST_CLASS),
        (KEY_CONVOY_MINIMAL, KEY_VESSEL_MINIMAL),
        (KEY_CONVOY_ALTERNATIVES, KEY_VESSEL_ALTERNATIVES),
        (KEY_CONVOY_MINIMAL_ALTERNATIVES, KEY_VESSEL_MINIMAL_ALTERNATIVES),
    ] {
        assert_eq!(convoy_patch.set[convoy_key].value, patch.set[vessel_key].value);
    }

    assert_eq!(patch.set[KEY_VESSEL_BUILD_JOBS].value, MetadataValue::Integer(jobs as i64));
    assert_eq!(patch.set[KEY_VESSEL_LINKER_THREADS].value, MetadataValue::Integer(jobs as i64));
    assert_eq!(patch.set.contains_key(KEY_VESSEL_CPUS), contained);
    assert_eq!(patch.set.contains_key(KEY_VESSEL_IMAGE_REF), contained);
    assert_eq!(patch.set.contains_key(KEY_VESSEL_IMAGE_DIGEST), contained);
    if contained {
        assert_eq!(text(patch, KEY_VESSEL_IMAGE_SHORT_DIGEST), "abcdef123456");
    }
    let crew = find_entity(&patches, &entity::session("feta", "session-work"));
    assert_eq!(text(crew, KEY_CREW_ADAPTER), "codex");
    assert_eq!(crew.set.contains_key(KEY_CREW_MODEL), known_model);
    if known_model {
        assert_eq!(text(crew, KEY_CREW_MODEL), "gpt-6.1-sol");
    }
}

// Missing placement, launch and quota evidence must not invent defaults.
#[test]
fn placement_catalog_omits_unknown_facts() {
    use crate::keys::*;
    let reference = convoy_ref("dev", "unknown");
    let row = vessel().convoy(&reference).name("work").phase(WorkPhase::Pending).call();
    let convoy = ConvoyRow::builder()
        .home(reference.host.clone().expect("test convoy is homed"))
        .resource(reference)
        .name("unknown")
        .project_ref("flotilla")
        .workflow_ref("code")
        .phase(ConvoyPhase::Pending)
        .vessels(vec![row])
        .build();
    let patches = project_catalog(&catalog_input(&[convoy]), &mint()).reassert_patches();
    let patch = find_entity(&patches, &entity::vessel("kiwi", "unknown", "work").expect("valid address"));
    for key in [
        KEY_VESSEL_KIND,
        KEY_VESSEL_POLICY,
        KEY_VESSEL_ENV,
        KEY_VESSEL_STANCE,
        KEY_VESSEL_IMAGE_REF,
        KEY_VESSEL_CPUS,
        KEY_VESSEL_BUILD_JOBS,
        KEY_VESSEL_LINKER_THREADS,
    ] {
        assert!(!patch.set.contains_key(key), "unknown {key} must be absent");
    }
}

// Known launch fields override environment fields; unknown launch fields must
// preserve recorded configuration, especially a contained vessel's CPU quota.
#[hegel::test]
fn launch_limits_preserve_unoverridden_environment_fields(tc: hegel::TestCase) {
    use flotilla_protocol::ConfiguredResourceLimits;
    // Exhaust all 256 optional-field combinations for generated quota values,
    // including zero and normal bounds; each run exercises quota preservation.
    let values: Vec<usize> = (0..8).map(|_| tc.draw(hegel::generators::integers::<usize>().min_value(0).max_value(64))).collect();
    for mask in 0..256 {
        let field = |index: usize| (mask & (1 << index) != 0).then_some(values[index]);
        let environment = ConfiguredResourceLimits { cpus: field(0), cpu_shares: field(6), build_jobs: field(1), linker_threads: field(2) };
        let launch = ConfiguredResourceLimits { cpus: field(3), cpu_shares: field(7), build_jobs: field(4), linker_threads: field(5) };
        let merged = environment.clone().with_overrides(launch.clone());
        for (prior, applied, observed) in [
            (environment.cpus, launch.cpus, merged.cpus),
            (environment.cpu_shares, launch.cpu_shares, merged.cpu_shares),
            (environment.build_jobs, launch.build_jobs, merged.build_jobs),
            (environment.linker_threads, launch.linker_threads, merged.linker_threads),
        ] {
            assert_eq!(observed, applied.or(prior));
        }
    }
}

// #2718: Project parents are raw entity metadata, usable by tree and flat
// surfaces. Removing a parent retracts the previous fact on catalog diff.
#[test]
fn project_parent_is_raw_catalog_metadata() {
    let mut child = membership_project("child", &[]);
    child.parent = Some(ResourceRef::new("flotilla.work/v1", "Project", "dev", "root"));
    let projects = [membership_project("root", &[]), child];
    let build = |projects: &[ProjectRepositoriesRow]| {
        project_catalog(
            &CatalogInput {
                subjects: None,
                awareness: None,
                convoys: &[],
                independents: &[],
                standing_roles: &[],
                project_repositories: projects,
            },
            &mint(),
        )
    };
    let before = build(&projects);
    let patches = before.reassert_patches();
    let child_entity = entity::project("child").expect("valid address");
    assert_eq!(
        text(find_entity(&patches, &child_entity), crate::keys::KEY_PROJECT_PARENT),
        entity::project("root").expect("valid address").id
    );
    assert!(!find_entity(&patches, &entity::project("root").expect("valid address")).set.contains_key(crate::keys::KEY_PROJECT_PARENT));
    let after = build(&[membership_project("root", &[]), membership_project("child", &[])]);
    assert!(after.diff_patches(&before).iter().any(|patch| patch.target == MetadataTarget::Entity(child_entity.clone())
        && patch.unset.contains(&crate::keys::KEY_PROJECT_PARENT.to_string())));
}

// #2767: a live standing governor keeps its own identity and state when two
// abandoned namesakes remain as history, in both PM catalog input paths.
#[hegel::test]
fn running_governor_survives_two_abandoned_namesakes(tc: hegel::TestCase) {
    use hegel::generators as gs;

    use crate::keys::{KEY_ROLE_ATTEMPTS, KEY_ROLE_CURRENT_ATTEMPT};

    // Generation offsets include zero and vary without changing the role identity.
    // Exhaust all six input orders and both raw-row and awareness projections.
    let generation = tc.draw(gs::integers::<u64>().min_value(0).max_value(32));
    let role = standing_role("p", "governor");
    let rows = [
        attempt()
            .name("old-a")
            .role("governor")
            .generation(generation)
            .phase(ConvoyPhase::Abandoned)
            .ensured_from(&role.resource.name)
            .call(),
        attempt()
            .name("old-b")
            .role("governor")
            .generation(generation + 1)
            .phase(ConvoyPhase::Abandoned)
            .ensured_from(&role.resource.name)
            .call(),
        attempt()
            .name("live")
            .role("governor")
            .generation(generation + 2)
            .phase(ConvoyPhase::Active)
            .ensured_from(&role.resource.name)
            .call(),
    ];
    for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let rows = order.map(|index| rows[index].clone());
        let entries = rows
            .iter()
            .map(|row| {
                AwarenessEntry::builder()
                    .id(format!("convoy/dev/{}", row.resource.name))
                    .kind(AwarenessKind::Convoy)
                    .label("governor".to_owned())
                    .refs(vec![row.resource.clone()])
                    .maybe_phase(row.phase.map(AwarenessPhase::Convoy))
                    .annotations(std::collections::HashMap::from([(KEY_CONVOY_NAME.to_owned(), row.name.clone())]))
                    .state(if row.is_ended() { AwarenessState::Cancelled } else { AwarenessState::Active })
                    .as_of(Timestamp::UNIX_EPOCH)
                    .build()
            })
            .collect();
        let nodes = [AwarenessNode::builder()
            .id("project/dev/p".to_owned())
            .kind(AwarenessKind::Project)
            .label("p".to_owned())
            .state(AwarenessState::Active)
            .as_of(Timestamp::UNIX_EPOCH)
            .counts(AwarenessCounts::builder().total(3).convoys(3).build())
            .entries(entries)
            .build()];
        for awareness in [None, Some(nodes.as_slice())] {
            let input = CatalogInput { awareness, standing_roles: std::slice::from_ref(&role), ..catalog_input(&rows) };
            let patches = project_catalog(&input, &mint()).reassert_patches();
            let live_entity = entity::convoy("kiwi", "live").expect("valid address");
            let live = find_entity(&patches, &live_entity);
            assert_eq!(text(live, KEY_CONVOY), live_entity.id);
            assert_eq!(text(live, KEY_CONVOY_NAME), "governor");
            assert_eq!(text(live, KEY_STATUS_STATE), "active");
            assert_eq!(text(live, KEY_CONVOY_PHASE), "active");
            assert_eq!(live.set[KEY_CONVOY_SUPERSEDED].value, MetadataValue::Bool(false));
            for name in ["old-a", "old-b"] {
                let old_entity = entity::convoy("kiwi", name).expect("valid address");
                let old = find_entity(&patches, &old_entity);
                assert_eq!(text(old, KEY_CONVOY), old_entity.id);
                assert_eq!(text(old, KEY_CONVOY_NAME), "governor");
                assert_eq!(text(old, KEY_CONVOY_PHASE), "abandoned");
                assert_eq!(old.set[KEY_CONVOY_SUPERSEDED].value, MetadataValue::Bool(true));
            }
            // The stable address lifts the live attempt, while preserving history edges.
            let standing = find_entity(&patches, &role_entity(&role).expect("role entity"));
            assert_eq!(text(standing, KEY_STATUS_STATE), "active");
            assert_eq!(text(standing, KEY_CONVOY_PHASE), "active");
            assert_eq!(standing.set[KEY_ROLE_CURRENT_ATTEMPT].value, MetadataValue::EntityRefs(vec![live_entity]));
            // History edges intentionally sort by generation, independent of input order.
            assert_eq!(
                standing.set[KEY_ROLE_ATTEMPTS].value,
                MetadataValue::EntityRefs(
                    ["old-a", "old-b", "live"].map(|name| entity::convoy("kiwi", name).expect("valid address")).to_vec()
                )
            );
        }
    }
}

// Recipe-shape v1 preserves raw addresses and arguments (including shell and
// Windows metacharacters); only commands expose argv, and legacy strings remain.
#[hegel::test]
fn structured_action_facts_preserve_addresses_and_raw_arguments(tc: hegel::TestCase) {
    use hegel::generators as gs;

    // Empty, whitespace, quoting, Unicode, Windows paths, and shell syntax;
    // zero to twelve arguments crosses single-digit indices and permits duplicates.
    let values =
        ["", "plain", "with spaces", "quote's\"", "$HOME;$(exit)", "C:\\Program Files\\flotilla.exe", "雪\nline", "refs/heads/topic"];
    let executable = values[tc.draw(gs::integers::<usize>().min_value(0).max_value(values.len() - 1))];
    let reference = values[tc.draw(gs::integers::<usize>().min_value(0).max_value(values.len() - 1))];
    let host = HostName::new("feta");
    let mint = FlotillaRecipes::new(executable);
    let view = ViewAddress::Project { namespace: "dev".to_owned(), name: "platform".to_owned() };
    let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(12));
    let argv: Vec<String> =
        (0..count).map(|_| values[tc.draw(gs::integers::<usize>().min_value(0).max_value(values.len() - 1))].to_owned()).collect();
    let cases = [
        (mint.attach(reference, &host).expect("attach"), "attach", format!("session:feta/{reference}"), None),
        (mint.scoped_view(&view).expect("view"), "view", "view:project/dev/platform".to_owned(), None),
        (Recipe::command("command:test", argv.clone()), "command", "command:test".to_owned(), Some(argv)),
    ];
    for (recipe, kind, target, expected_argv) in cases {
        let entity = entity::session("feta", "test");
        let mut catalog = Catalog::default();
        catalog.assert_entity(entity.clone(), action_facts(&recipe, "pane"), None);
        let patches = catalog.reassert_patches();
        let facts = find_entity(&patches, &entity);
        assert_eq!(text(facts, KEY_PRIMARY_ACTION_KIND), kind);
        assert_eq!(text(facts, KEY_PRIMARY_ACTION_TARGET), target);
        assert!(facts.set.contains_key(KEY_PRIMARY_ACTION_RECIPE), "legacy recipe survives for one generation");
        let arguments: BTreeMap<_, _> = facts.set.iter().filter(|(key, _)| key.starts_with("action.primary.argv.")).collect();
        assert_eq!(arguments.len(), expected_argv.as_ref().map_or(0, Vec::len));
        if let Some(argv) = expected_argv {
            for (index, argument) in argv.iter().enumerate() {
                assert_eq!(text(facts, &format!("action.primary.argv.{index}")), *argument);
            }
        }
        assert!(facts.set.values().all(|update| update.ttl_ms == Some(CATALOG_TTL_MS)));
    }
}

// Glue: legacy formatting must retain the exact pre-roll POSIX spelling for all
// three built-in recipes, including quotes in paths and executable names.
#[test]
fn structured_actions_keep_legacy_recipe_spelling() {
    let mint = FlotillaRecipes::new("/opt/$current;flotilla's build");
    let host = HostName::new("feta");
    let cases = [
        (mint.attach("session", &host).expect("attach"), "'/opt/$current;flotilla'\\''s build' attach --host 'feta' 'session'"),
        (
            mint.scoped_view(&ViewAddress::Project { namespace: "dev".to_owned(), name: "p".to_owned() }).expect("view"),
            "'/opt/$current;flotilla'\\''s build' view 'project/dev/p'",
        ),
    ];
    for (recipe, expected) in cases {
        let facts: BTreeMap<_, _> = action_facts(&recipe, "pane").into_iter().collect();
        assert_eq!(facts[KEY_PRIMARY_ACTION_RECIPE], MetadataValue::text(expected));
    }
}

// Catalog replacement retracts obsolete argv facts when a command shrinks or
// becomes an address-only action; viewers must never retain stale arguments.
#[test]
fn structured_action_diff_retracts_obsolete_arguments() {
    let entity = entity::session("feta", "test");
    let catalog_for = |recipe: Recipe| {
        let mut catalog = Catalog::default();
        catalog.assert_entity(entity.clone(), action_facts(&recipe, "pane"), None);
        catalog
    };
    let long = catalog_for(Recipe::command("command:test", vec!["flotilla".to_owned(), "one".to_owned(), "two".to_owned()]));
    let short = catalog_for(Recipe::command("command:test", vec!["flotilla".to_owned()]));
    let patches = short.diff_patches(&long);
    let diff = find_entity(&patches, &entity);
    assert!(diff.unset.contains(&"action.primary.argv.1".to_owned()));
    assert!(diff.unset.contains(&"action.primary.argv.2".to_owned()));
    assert!(!diff.unset.contains(&"action.primary.argv.0".to_owned()));
    let attach = catalog_for(mint().attach("test", &HostName::new("feta")).expect("attach"));
    let patches = attach.diff_patches(&short);
    let diff = find_entity(&patches, &entity);
    assert!(diff.unset.contains(&"action.primary.argv.0".to_owned()));
    assert_eq!(text(diff, KEY_PRIMARY_ACTION_KIND), "attach");
    assert_eq!(text(diff, KEY_PRIMARY_ACTION_TARGET), "session:feta/test");
}

// Canonical targets keep host/ref and host/path boundaries unambiguous even
// though HostName itself is permissive: slash-containing hosts get no recipe.
#[test]
fn structured_recipe_mint_refuses_ambiguous_hosts() {
    let host = HostName::new("host/ambiguous");
    assert!(mint().attach("refs/heads/topic", &host).is_none());
}

// #2758: the catalog exposes raw holds, latest ledger and pending/stuck messages;
// empty input retracts the facts. Every combination of absent/present hold and
// ledger, waiting reason and message phase, with duplicate observation order and
// unrelated convoy/namespace records.
#[tokio::test]
async fn convoy_inbox_facts_are_raw_and_retractable() {
    use crate::keys::{KEY_CONVOY_HELD, KEY_CONVOY_HOLDS, KEY_CONVOY_LEDGER, KEY_CONVOY_PENDING_MESSAGES, KEY_CONVOY_STUCK_MESSAGES};
    use flotilla_resources::{
        Artifact, ArtifactSpec, Convoy, ConvoyAttention, ConvoySpec, ConvoyStatus, InputMeta, Message, MessagePhase, MessageRelation,
        MessageSpec, MessageStatus,
    };
    use flotilla_store::ResourceBackend;
    let phases = [
        MessagePhase::Accepted,
        MessagePhase::WaitingOnReferences,
        MessagePhase::Deliverable,
        MessagePhase::Delivered,
        MessagePhase::Satisfied,
        MessagePhase::Answered,
        MessagePhase::OutcomeMet,
        MessagePhase::Expired,
        MessagePhase::Superseded,
        MessagePhase::DeadLettered,
    ];
    let mut cases = Vec::new();
    for held in [false, true] {
        for ledger in [false, true] {
            for waiting_reason in [false, true] {
                for phase in phases {
                    cases.push((held, ledger, waiting_reason, phase));
                }
            }
        }
    }
    for (held, ledger, waiting_reason, phase) in cases {
        let backend = ResourceBackend::new(InMemoryBackend::default());
        let mut convoy = backend
            .using::<Convoy>("dev")
            .create(
                &InputMeta::builder().name("inbox".into()).build(),
                &ConvoySpec::builder().workflow_ref("single-agent".into()).project_ref("dev".into()).build(),
            )
            .await
            .expect("convoy");
        let mut status = ConvoyStatus::default();
        let workflow = flotilla_resources::single_agent_workflow_spec();
        status.workflow_snapshot = Some(flotilla_resources::WorkflowSnapshot {
            cascade: None,
            exit: workflow.exit,
            turn_delivery: workflow.turn_delivery,
            vessels: workflow.vessels,
            stall_nudges: workflow.stall_nudges,
            supervision: workflow.supervision,
        });
        if held {
            status.turn_deliveries.insert(
                "checks-settled".into(),
                flotilla_resources::TurnDeliveryStatus {
                    hold: Some(ConvoyAttention {
                        source: "checks-settled".into(),
                        reason: "limit".into(),
                        raised_at: "2026-10-07T12:00:00Z".parse().expect("time"),
                    }),
                    ..Default::default()
                },
            );
        }
        convoy.status = Some(status);
        let row = ConvoyRow::builder()
            .home(convoy_ref("dev", "inbox").host.clone().expect("test convoy is homed"))
            .resource(convoy_ref("dev", "inbox"))
            .name("inbox")
            .project_ref("flotilla")
            .workflow_ref("single-agent")
            .phase(ConvoyPhase::Active)
            .build();
        let mut records = SubjectCatalogInput { convoys: vec![convoy], ..Default::default() };
        let now: Timestamp = "2026-10-07T12:00:00Z".parse().expect("time");
        if ledger {
            for (name, at) in [("older", now - std::time::Duration::from_secs(1)), ("latest", now)] {
                let artifact = backend
                    .using::<Artifact>("dev")
                    .create(
                        &InputMeta::builder().name(name.into()).build(),
                        &ArtifactSpec::builder()
                            .convoy("inbox".into())
                            .producer("coder".into())
                            .kind("decision-ledger".into())
                            .subject("inbox".into())
                            .digest(flotilla_resources::artifact::blob_digest_of(b"ledger"))
                            .size(1)
                            .media_type("text/markdown".into())
                            .recorded_at(at)
                            .expires_at(now + std::time::Duration::from_secs(86400))
                            .build(),
                    )
                    .await
                    .expect("artifact");
                records.artifacts.insert(0, artifact);
            }
        }
        let mut message = backend
            .using::<Message>("dev")
            .create(
                &InputMeta::builder().name("signal".into()).build(),
                &MessageSpec::builder()
                    .sender("system:test".into())
                    .receiver("p/inbox/work/coder".into())
                    .relation(MessageRelation::System)
                    .body("held".into())
                    .build(),
            )
            .await
            .expect("message");
        message.status = Some(MessageStatus { phase, reason: waiting_reason.then(|| "raw reason".into()), ..Default::default() });
        records.messages.push(message.clone());
        message.metadata.namespace = "other".into();
        records.messages.push(message);
        let rows = [row];
        let mut input = catalog_input(&rows);
        input.subjects = Some(&records);
        let catalog = project_catalog(&input, &mint());
        let patches = catalog.reassert_patches();
        let target = entity::convoy("kiwi", "inbox").expect("valid address");
        let facts = find_entity(&patches, &target);
        assert_eq!(facts.set[KEY_CONVOY_HELD].value, MetadataValue::Bool(held));
        let MetadataValue::StringList(holds) = &facts.set[KEY_CONVOY_HOLDS].value else { panic!("hold facts") };
        assert_eq!(holds.len(), usize::from(held));
        if held {
            assert_eq!(serde_json::from_str::<serde_json::Value>(&holds[0]).expect("hold")["reason"], "limit");
        }
        assert_eq!(facts.set.contains_key(KEY_CONVOY_LEDGER), ledger);
        if ledger {
            assert_eq!(text(facts, KEY_CONVOY_LEDGER), "artifact/latest");
        }
        let MetadataValue::StringList(pending) = &facts.set[KEY_CONVOY_PENDING_MESSAGES].value else { panic!("pending") };
        assert_eq!(pending.len(), usize::from(!phase.is_terminal()));
        let MetadataValue::StringList(stuck) = &facts.set[KEY_CONVOY_STUCK_MESSAGES].value else { panic!("stuck") };
        assert_eq!(stuck.len(), usize::from(phase == MessagePhase::DeadLettered || (phase.is_waiting() && waiting_reason)));
        let empty = SubjectCatalogInput::default();
        input.subjects = Some(&empty);
        let cleared = project_catalog(&input, &mint());
        let changes = cleared.diff_patches(&catalog);
        if ledger {
            assert!(find_entity(&changes, &target).unset.contains(&KEY_CONVOY_LEDGER.to_string()));
        }
        let cleared_patches = cleared.reassert_patches();
        assert_eq!(find_entity(&cleared_patches, &target).set[KEY_CONVOY_HELD].value, MetadataValue::Bool(false));
    }
}

fn forge_named(service: &str) -> flotilla_address::Forge {
    match service {
        "github" | "github.com" => flotilla_address::Forge::github(),
        other => flotilla_address::Forge::new(other, flotilla_address::ForgeKind::Forgejo).expect("a valid forge id"),
    }
}

fn cr_entity(service: &str, scope: impl AsRef<str>, number: impl AsRef<str>) -> EntityRef {
    let address =
        flotilla_resources::address::stored_change_request_address(service, scope.as_ref(), number.as_ref().parse().expect("number"), &[])
            .expect("a resolvable service");
    entity::change_request(&address)
}

fn issue_entity(service: &str, scope: impl AsRef<str>, number: impl AsRef<str>) -> EntityRef {
    let address = flotilla_resources::address::stored_issue_address(service, scope.as_ref(), number.as_ref().parse().expect("number"), &[])
        .expect("a resolvable service");
    entity::issue(&address)
}

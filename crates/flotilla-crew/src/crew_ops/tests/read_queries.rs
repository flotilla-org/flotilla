use super::*;
use flotilla_protocol::CrewCommandContext;
use flotilla_resources::checkout_records::{CheckoutHolder, CheckoutRecord, CheckoutRecords as _, Inspection, Landed};

/// The coder's context in the fixture convoy's vessel.
fn command_context(held: &Held) -> CrewCommandContext {
    CrewCommandContext {
        crew_id: None,
        namespace: Some("flotilla".into()),
        convoy: Some(held.launch.clone()),
        vessel_ref: Some(held.vessel.clone()),
        role: Some("coder".into()),
    }
}

// Completion evidence prefers a local Artifact over the same name from any
// replica origin. Query ordering must not change the durable ledger digest.
#[tokio::test(start_paused = true)]
async fn completion_advisory_does_not_write_claim_evidence() {
    let (crew, surface, _probe, held) = fixture(CrewWorkPhase::Working).await;
    let launch = held.launch.as_str();
    let name = flotilla_resources::address::record_name(
        &flotilla_resources::address::artifact_address(launch, "coder", "decision-ledger", launch).expect("artifact address"),
    )
    .expect("record name");
    let local = surface
        .keyed::<flotilla_resources::Artifact>()
        .create(
            "flotilla",
            &InputMeta::builder().name(name.clone()).build(),
            flotilla_resources::ArtifactSpec::builder()
                .convoy(launch.into())
                .producer("coder".into())
                .kind("decision-ledger".into())
                .subject(launch.into())
                .digest(flotilla_resources::artifact::blob_digest_of(b"local"))
                .size(0)
                .media_type("text/markdown".into())
                .expires_at(flotilla_resources::clock::now() + chrono::Duration::days(1))
                .build(),
        )
        .await
        .expect("local artifact");
    let mut replica = local.spec;
    replica.digest = flotilla_resources::artifact::blob_digest_of(b"replica");
    let remote = held.engine.home.engine.other_home("remote");
    remote.artifact(&name, &replica).await;
    held.engine.home.engine.receive(&remote);
    crew.complete(
        &command_context(&held),
        None,
        None,
        Some(flotilla_protocol::PrincipalRef { namespace: "flotilla".into(), name: "operator".into() }),
    )
    .await
    .expect("complete");
    let convoy = held.convoy().await;
    assert!(convoy.status.expect("status").crew_work["work"]["coder"].decision_ledger_digest.is_none());
}

// Inspection boundary fake: explicit deletion obtains newly observed checkout facts, written to
// the engine as an inspection of the checkout's home writes them.
struct FreshDeleteInspection(std::sync::atomic::AtomicUsize, Arc<flotilla_provisioning::engine::checkouts::EngineCheckouts>);
#[async_trait::async_trait]
impl crate::ports::CheckoutIntegrationInspector for FreshDeleteInspection {
    async fn inspect_now(&self, _: &str, checkout: &CheckoutRecord) -> Result<(), String> {
        let inspection = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // A later inspection that cannot judge the landing keeps the earlier evidence.
        let landed_evidence = (inspection == 0).then(|| Landed {
            change_request: 42,
            merged_at: Some(flotilla_resources::clock::now()),
            target_ref: Some("main".into()),
            head_in_merged_head: true,
        });
        let landed = landed_evidence.as_ref().map(|_| true);
        self.1
            .inspected(&checkout.name, Inspection { clean: Some(true), pushed: Some(true), landed, landed_evidence, ..Default::default() })
            .map(|_| ())
    }
}

/// An Active convoy that adopted checkout `checkout`, held for its launch, realised and never
/// inspected; returns the checkout's launch.
async fn active_delete_fixture() -> (Arc<CrewService>, ResourceReads, String, Held) {
    let spec = ConvoySpec::builder()
        .project_ref("flotilla".into())
        .workflow_ref("workflow".into())
        .role("crew".into())
        .adopted_checkout_refs(BTreeMap::from([(flotilla_protocol::RepositoryKey("repo".into()), "checkout".into())]))
        .build();
    let (crew, surface, _, held) = spec_fixture(CrewWorkPhase::Working, spec).await;
    assert_eq!(held.convoy().await.status.expect("status").phase, ConvoyPhase::Active);
    let launch = held.engine.fixture().checkouts.put_ready(
        "checkout",
        &flotilla_resources::CheckoutSpec::Observed(
            flotilla_resources::ObservedCheckoutSpec::builder()
                .r#ref("topic".into())
                .path("/checkout".into())
                .repo_ref(flotilla_protocol::RepositoryKey("repo".into()))
                .host_ref("home".into())
                .is_main(false)
                .build(),
        ),
        Some(&CheckoutHolder::Convoy(held.launch.clone())),
    );
    (crew, surface, launch, held)
}

// Process/VCS boundary stand-in: a transient failure must not publish fallback evidence.
struct FailedDeleteInspection;
#[async_trait::async_trait]
impl crate::ports::CheckoutIntegrationInspector for FailedDeleteInspection {
    async fn inspect_now(&self, _: &str, _: &CheckoutRecord) -> Result<(), String> {
        Err("VCS temporarily unavailable".into())
    }
}
// An Active checkout requires a wired inspector; transient inspection failure
// refuses deletion and leaves its prior observation untouched.
#[tokio::test(start_paused = true)]
async fn active_teardown_refuses_unset_or_failing_inspector() {
    for configured in [false, true] {
        let (crew, _reads, launch, held) = active_delete_fixture().await;
        if configured {
            crew.set_checkout_inspector(Arc::new(FailedDeleteInspection));
        }
        let error = crew.teardown("flotilla", &held.launch, false).await.expect_err("inspection is required");
        assert!(
            error.contains(if configured {
                "fresh inspection failed for checkout checkout: VCS temporarily unavailable"
            } else {
                "inspector not configured"
            }),
            "{error}"
        );
        let checkout = held.engine.fixture().checkouts.record(&launch);
        assert_eq!(checkout.inspection(), None, "no inspection is written for a failed one");
        assert!(checkout.is_ready(), "the checkout is preserved");
    }
}

// Landing evidence is judged by when its values were last confirmed, as settlement judges them,
// not by when they were inspected: an inspection unchanged since it was written is not rewritten,
// so its record's inspection time, away from its home or after a restart, is when it last changed.
// The gate passes evidence inspected long ago and confirmed since, and refuses evidence not
// confirmed within its lifetime; an operator's delete of an ended convoy asks for such a checkout
// afresh, once, and reads fresh evidence as it is.
#[tokio::test(start_paused = true)]
async fn landing_evidence_is_as_old_as_its_confirmation() {
    let (crew, _reads, launch, held) = active_delete_fixture().await;
    let inspector = Arc::new(FreshDeleteInspection(0.into(), Arc::clone(&held.engine.fixture().checkouts.checkouts)));
    let inspections = || inspector.0.load(std::sync::atomic::Ordering::SeqCst);
    held.engine
        .fixture()
        .checkouts
        .checkouts
        .inspected(
            &launch,
            Inspection {
                landed: Some(true),
                landed_evidence: Some(Landed {
                    change_request: 42,
                    merged_at: Some(flotilla_resources::clock::now()),
                    target_ref: None,
                    head_in_merged_head: true,
                }),
                ..Default::default()
            },
        )
        .expect("inspection");
    held.engine.end(&held.launch, ConvoyPhase::Failed).await;
    crew.set_checkout_inspector(inspector.clone());
    let convoy = held.convoy().await;
    let checkouts = crew.held_checkouts(&convoy).await.expect("held");

    crew.verify_convoy_teardown_gate_for_checkouts(&convoy, &checkouts, false).await.expect("fresh evidence");
    crew.teardown("flotilla", &held.launch, false).await.expect("fresh evidence");
    assert_eq!(inspections(), 0, "fresh evidence is read as it is");

    let inspected = checkouts[0].integration.as_ref().expect("inspected").inspected_at;
    tokio::time::advance(std::time::Duration::from_secs(60 * 60)).await;
    let inspected_long_ago = crew.held_checkouts(&convoy).await.expect("held");
    assert_eq!(inspected_long_ago[0].integration.as_ref().expect("inspected").inspected_at, inspected, "unchanged since");
    crew.verify_convoy_teardown_gate_for_checkouts(&convoy, &inspected_long_ago, false).await.expect("evidence confirmed since");

    let error = crew.verify_convoy_teardown_gate_for_checkouts(&convoy, &checkouts, false).await.expect_err("stale evidence");
    assert!(error.contains("checkout: Landed evidence is missing or stale"), "{error}");
    assert_eq!(inspections(), 0, "the gate asks for no inspection");
    crew.teardown("flotilla", &held.launch, false).await.expect("inspected afresh");
    assert_eq!(inspections(), 1, "the delete asks for the stale checkout once");
}

// A convoy that expects no change request judges its checkouts without reading a forge, so a
// repository whose remote no Forge declares (the fleet canary's `file://` upstream) still has its
// teardown sanctioned once its checkout is released.
#[tokio::test(start_paused = true)]
async fn a_forge_free_repository_needs_no_forge_to_tear_down() {
    let spec = ConvoySpec::builder()
        .project_ref("flotilla".into())
        .workflow_ref("workflow".into())
        .role("crew".into())
        .repositories(vec![flotilla_resources::ConvoyRepositorySpec {
            url: "file:///tmp/canary/upstream.git".into(),
            repo_ref: flotilla_protocol::RepositoryKey("repo".into()),
            source_ref: "main".into(),
            target_ref: "main".into(),
            workspace_slug: "upstream".into(),
            subpaths: Vec::new(),
        }])
        .adopted_checkout_refs(BTreeMap::from([(flotilla_protocol::RepositoryKey("repo".into()), "checkout".into())]))
        .build();
    let (crew, _reads, _, held) = spec_fixture(CrewWorkPhase::Done, spec).await;
    let launch = held.engine.fixture().checkouts.put_ready(
        "checkout",
        &flotilla_resources::CheckoutSpec::Observed(
            flotilla_resources::ObservedCheckoutSpec::builder()
                .r#ref("topic".into())
                .path("/checkout".into())
                .repo_ref(flotilla_protocol::RepositoryKey("repo".into()))
                .host_ref("home".into())
                .is_main(false)
                .build(),
        ),
        Some(&CheckoutHolder::Convoy(held.launch.clone())),
    );
    held.engine.end(&held.launch, ConvoyPhase::Landed).await;
    held.engine.fixture().checkouts.finish(&launch, flotilla_provisioning_testkit::Ending::Released);
    let convoy = held.convoy().await;
    let checkouts = crew.held_checkouts(&convoy).await.expect("held");

    crew.verify_convoy_teardown_gate_for_checkouts(&convoy, &checkouts, false).await.expect("no forge is needed");
}

// #3710: each manual Active-convoy delete forces one fresh checkout inspection,
// including a second request inside the normal evidence freshness horizon.
#[tokio::test(start_paused = true)]
async fn manual_active_convoy_delete_inspects_checkout_once_per_request() {
    let (crew, _reads, launch, held) = active_delete_fixture().await;
    let convoy = held.launch.as_str();
    assert!(crew.teardown("flotilla", convoy, false).await.expect_err("missing inspector").contains("inspector not configured"));
    let checkouts = &held.engine.fixture().checkouts;
    let inspector = Arc::new(FreshDeleteInspection(0.into(), Arc::clone(&checkouts.checkouts)));
    crew.set_checkout_inspector(inspector.clone());
    crew.teardown("flotilla", convoy, false).await.expect("fresh delete evidence");
    crew.teardown("flotilla", convoy, false).await.expect("second explicit inspection");
    assert_eq!(inspector.0.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(checkouts.record(&launch).inspection().and_then(|inspection| inspection.landed), Some(true));
}

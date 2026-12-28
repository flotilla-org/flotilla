//! Teardown scenarios using the shared daemon harness.

use super::*;
use flotilla_engine_messages::sweep::OpenMessages;
use flotilla_resources::attentions::{Attention, Fact};

pub async fn concurrent_convoy_phase_change_prevents_operator_abandonment() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    let name = launch_convoy(
        &daemon,
        "abandon-race",
        ConvoySpec::builder().project_ref("flotilla".into()).workflow_ref("workflow".to_string()).build(),
        ConvoyPhase::Active,
    )
    .await;
    // A running convoy's work has its vessel, which holds it once it ends.
    engine(&daemon).vessels.request(&name, "work", "local");

    // On the engine the convoy's edges are serialized: a landing that wins the race ends it, and
    // the abandonment is then refused, and changes nothing.
    let racing = Arc::clone(&daemon);
    let racing_name = name.clone();
    let refused = daemon
        .crew()
        .abandon_convoy_internal_with_hook(&name, "operator abandons", None, || async move {
            let current = generation(&racing, &racing_name).launch;
            let engine = convoy_engine(&racing);
            let scope = flotilla_resources::convoy::engine::VerdictScope { vessel: "work".to_string(), role: None };
            engine.keep_by_verdict(&current, &scope, "operator", "concurrent landing won").await.expect("keep the work");
            engine.deliver(&current, "claim", &landed(&*engine)).await.expect("concurrent landing");
        })
        .await
        .expect_err("an ended convoy refuses");
    assert!(refused.contains("already ended (delivered: claim)"), "{refused}");

    let current = generation(&daemon, &name);
    assert_eq!(current.phase, ConvoyPhase::Landed);
}

/// Ends the role's running convoy failed and changes its entry, which opens it again. Returns the
/// ended convoy and the opened one.
async fn end_and_open_again(daemon: &InProcessDaemon) -> (String, String) {
    let failed = open_generation(daemon).launch.name;
    fail_generation(daemon, &failed, "clone failed before the work environment was provisioned").await;
    declare_changed(daemon, |configuration| configuration.escalation_reason = Some("needs a desk".into())).await;
    (failed, open_generation(daemon).launch.name)
}

pub async fn a_roll_starts_a_role_past_its_last_convoys_teardown() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    daemon.standing_pass().await.expect("initial admission");
    let (failed, opened) = end_and_open_again(&daemon).await;
    assert_ne!(failed, opened);

    assert!(daemon.standing_pass_with(&RecordlessBacking).await.expect("the start waits for a person").is_empty());
    assert!(!open_generation(&daemon).launch.started());
    assert_eq!(open_holds(&daemon).await.len(), 1);

    let outcome = daemon.roll_standing(&opened).await.expect("a roll acknowledges the missing records");
    assert_eq!(outcome, format!("quartermaster@standing-project: started convoy {opened}"));
    assert!(open_holds(&daemon).await.is_empty());
}

pub async fn a_roll_waits_for_a_pass_inspecting_backing_and_starts_one_convoy() {
    struct PausedBacking {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    #[async_trait]
    impl StandingConvoyBackingInspector for PausedBacking {
        async fn verify_backing_dead(&self, _convoy: &ConvoyRecord) -> Result<(), String> {
            self.entered.notify_one();
            self.release.notified().await;
            Err("backing is still live".to_string())
        }
    }

    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    daemon.standing_pass().await.expect("initial admission");
    let (_, opened) = end_and_open_again(&daemon).await;
    let backing = Arc::new(PausedBacking { entered: Default::default(), release: Default::default() });
    let periodic = tokio::spawn({
        let daemon = Arc::clone(&daemon);
        let backing = Arc::clone(&backing);
        async move { daemon.standing_pass_with(&*backing).await }
    });
    backing.entered.notified().await;

    let mut rolled = Box::pin(daemon.roll_standing(&opened));
    assert!(futures::poll!(&mut rolled).is_pending(), "a roll waits for the pass");
    backing.release.notify_one();
    periodic.await.expect("periodic task").expect("record the hold");
    rolled.await.expect("the roll");
    daemon.standing_pass_with(&RecordlessBacking).await.expect("a later pass");

    let live = open_generation(&daemon);
    assert_eq!((live.name(), live.launch.started()), (opened.as_str(), true));
    assert_eq!(daemon.standing().not_started(&opened), None, "the earlier pass must not overwrite the roll");
    assert!(open_holds(&daemon).await.is_empty());
}

pub async fn standing_backing_inspection_holds_empty_evidence_after_provisioning_started() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    daemon.standing_pass().await.expect("initial admission");
    let convoy_ref = open_generation(&daemon).launch.name;
    // Provisioning started: its work launched a vessel, which holds no environment yet.
    engine(&daemon).vessels.request(&convoy_ref, "work", "local");
    fail_generation(&daemon, &convoy_ref, "post-provisioning failure").await;
    let convoy = generation(&daemon, &convoy_ref);

    let refusal =
        daemon.verify_backing_dead(&convoy.launch).await.expect_err("missing backing evidence after provisioning must remain conservative");

    assert_eq!(refusal, "no backing environment evidence is available");

    declare_changed(&daemon, |configuration| configuration.escalation_reason = Some("needs a desk".into())).await;
    assert!(daemon.standing_pass().await.expect("hold without backing evidence").is_empty());
    let opened = open_generation(&daemon);
    assert!(!opened.launch.started());
    let held = daemon.standing().not_started(opened.name()).expect("why it has not started");
    assert!(held.reason.contains("no backing environment evidence is available"), "{held:?}");
    assert_eq!(held.next_attempt, None, "it waits for a person or its backing, not a time");
}

pub async fn a_role_waits_while_its_last_convoys_backing_is_live_then_starts() {
    let (daemon, _reads, clock, _temp) = standing_fixture().await;
    daemon.standing_pass().await.expect("initial admission");
    let first_ref = open_generation(&daemon).launch.name;
    let first = generation(&daemon, &first_ref);
    // Admission froze its workflow: its vessel, `work`, names the environment held for it.
    fail_generation(&daemon, &first_ref, "provider registry unavailable").await;
    // Its live backing environment, held on the engine for the work's launch.
    let environments = engine(&daemon);
    let vessel = environments.vessels.request(&first_ref, "work", "local");
    environments.environments.put_ready(
        "quartermaster-work",
        &ResourceEnvironmentSpec {
            cloud_sandbox: None,
            provider_address: None,
            host_direct: None,
            docker: Some(flotilla_resources::DockerEnvironmentSpec {
                image_build_ref: None,
                host_ref: "local".to_string(),
                image: "standing:latest".to_string(),
                declared_agent_adapters: BTreeSet::new(),
                required_agent_adapters: BTreeSet::new(),
                pull_policy: Default::default(),
                mounts: Vec::new(),
                env: BTreeMap::new(),
                devices: Vec::new(),
            }),
        },
        Some(&vessel),
        "live-container",
        Default::default(),
    );

    declare_changed(&daemon, |configuration| configuration.escalation_reason = Some("needs a desk".into())).await;
    assert!(daemon.standing_pass().await.expect("hold live backing").is_empty());
    clock.advance(ChronoDuration::hours(1));
    assert!(daemon.standing_pass().await.expect("continue holding").is_empty());
    assert_eq!(generation(&daemon, &first_ref).phase, ConvoyPhase::Failed, "failed convoy and its live container must survive");
    let opened = open_generation(&daemon);
    assert!(!opened.launch.started());
    let held = daemon.standing().not_started(opened.name()).expect("why it has not started");
    assert!(held.reason.contains("not verified dead"), "{held:?}");
    assert_eq!(open_holds(&daemon).await.len(), 1, "the live backing holds it for a person");

    // Its container stopped: on the engine the environment vanished, failed.
    environments
        .environments
        .finish("quartermaster-work", flotilla_provisioning_testkit::Ending::Failed("Docker container live-container is not running"));
    assert_eq!(
        daemon.standing_pass().await.expect("start over dead backing"),
        [format!("quartermaster@standing-project: started convoy {}", opened.name())]
    );
    assert!(open_generation(&daemon).launch.launch > first.launch.launch);
    assert!(open_holds(&daemon).await.is_empty());
}

pub async fn convoy_teardown_removes_its_managed_children() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    daemon.standing_pass().await.expect("initial admission");
    let convoy_ref = open_generation(&daemon).launch.name;
    // Convoy teardown ends the convoy and its managed children: its vessel's launch is released by
    // the vessel requester once the convoy has ended; its sessions are the engine's, released then too.
    let launch = engine(&daemon).vessels.request(&convoy_ref, "work", "local");
    // Attentions about the convoy, its vessel and its role end with them.
    let attentions = daemon.attentions();
    let now = flotilla_resources::clock::now();
    for attention in [
        Attention::new(Fact::Hold { convoy: convoy_ref.clone() }, "held", now),
        Attention::credential_refresh(&convoy_ref, "work", BTreeMap::from([("github".into(), "expired".into())]), now),
        Attention::new(
            Fact::DeliveryHeld { session: "quartermaster-work".into(), convoy: convoy_ref.clone(), role: "tool".into() },
            "held",
            now,
        ),
    ] {
        attentions.raise("flotilla", &attention).await.expect("raise");
    }
    assert_eq!(open_attentions(&daemon).await.len(), 3, "one message per attention");

    daemon.crew().withdraw("flotilla", &convoy_ref, "no longer declared").await.expect("convoy teardown");

    // Its hold ends with the teardown; the message sweep its end wakes withdraws the rest.
    let messages = daemon.message_primitives();
    flotilla_engine_messages_testkit::sweep(&messages, "flotilla", &mut OpenMessages::default()).await.expect("sweep");
    assert!(open_attentions(&daemon).await.is_empty(), "no attention is left about the withdrawn convoy");

    // The convoy ends and is never deleted (#3108).
    let convoy = generation(&daemon, &convoy_ref);
    assert_eq!(convoy.phase, ConvoyPhase::Abandoned);
    // The convoys as the daemon reads them, homed at its node, where its launches are held.
    let requests = flotilla_admission::reconcilers::vessel_requests::VesselRequests::new(
        std::sync::Arc::new(flotilla_admission::reconcilers::vessel_requests::EngineConvoyWorks::new(
            daemon.lifecycle_reads(),
            Default::default(),
        )),
        daemon.lifecycle_reads(),
        flotilla_protocol::CanonicalHostId::resolved("local"),
    );
    let pass = requests.sync_once(flotilla_resources::clock::now()).await.expect("vessel requests");
    assert_eq!(pass.released, vec![launch], "a withdrawn convoy's vessel is released");
}

pub async fn a_withdrawn_convoy_ends_while_its_checkout_is_live() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    daemon.standing_pass().await.expect("initial admission");
    let convoy_ref = open_generation(&daemon).launch.name;
    // A checkout the convoy's launch holds on the engine, made for it and not yet removed.
    let holder = flotilla_resources::checkout_records::CheckoutHolder::Convoy(convoy_ref.clone());
    engine(&daemon).checkouts.put_ready(
        "checkout-at-risk",
        &ResourceCheckoutSpec::Worktree(
            flotilla_resources::CheckoutWorktreeSpec::builder()
                .repo_ref(RepositoryKey("repo-a".into()))
                .env_ref("host-direct-host-test".into())
                .r#ref("feature/work".into())
                .target_path("/tmp/checkout-at-risk".into())
                .clone_ref("clone".into())
                .build(),
        ),
        Some(&holder),
    );

    // The convoy ends, and the checkout is released by its controller.
    daemon.crew().withdraw("flotilla", &convoy_ref, "no longer declared").await.expect("withdraw");
    assert_eq!(generation(&daemon, &convoy_ref).phase, ConvoyPhase::Abandoned);
}

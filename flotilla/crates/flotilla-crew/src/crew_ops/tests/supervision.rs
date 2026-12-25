use flotilla_resources::ResumeIntent;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_protocol::{CrewCommandContext, PrincipalRef, ResourceRef, StallReason};
use flotilla_resources::{
    convoy::engine::{EngineConvoyPath, EngineConvoys},
    convoy_notes::NotePatch,
    convoy_reads::{self, ConvoyRead},
    lifecycle_reads::LifecycleReads,
    ConvoyPhase, CrewWorkPhase, HoldAct, WorkflowSnapshot,
};
use tokio::sync::RwLock;

use super::{catalog, fixture, prelude_fixture, shaped_fixture, Crewed, Held};
use crate::crew_ops::{CrewService, CrewSupervisionRequest, CrewTurnDeliveryActuator, ResolvedCrewContext};
use crate::ports::WorkCredentialReconciler;

/// A second vessel `review`, crewed by agent `reviewer` owing a decision ledger when `owes`.
fn with_review(owes: bool) -> impl FnOnce(&mut WorkflowSnapshot) {
    move |snapshot| {
        let mut review = snapshot.vessels[0].clone();
        review.name = "review".into();
        review.crew[0].role = "reviewer".into();
        review.crew[0].promises = if owes { vec![flotilla_resources::TemplatePromise::decision_ledger("reviewer")] } else { Vec::new() };
        snapshot.vessels.push(review);
    }
}

/// Agent `member` beside the coder in `work`.
fn with_member(snapshot: &mut WorkflowSnapshot, member: &str) {
    let mut crew = snapshot.vessels[0].crew[0].clone();
    crew.role = member.into();
    crew.promises = Vec::new();
    snapshot.vessels[0].crew.push(crew);
}

// Every combination of receiver home, publication outcome, receiver phase and repeat count.
#[tokio::test(start_paused = true)]
async fn cross_vessel_handoff_publishes_typed_messages() {
    for remote in [false, true] {
        for publication_fails in [false, true] {
            for receiver_phase in [CrewWorkPhase::Done, CrewWorkPhase::Pending] {
                for repeats in 1..=3 {
                    cross_vessel_handoff_case(remote, publication_fails, receiver_phase, repeats).await;
                }
            }
        }
    }
}

async fn cross_vessel_handoff_case(remote: bool, publication_fails: bool, receiver_phase: CrewWorkPhase, repeats: usize) {
    use flotilla_engine_messages_testkit::EngineMessagesHome;
    use flotilla_resources::{MessageReference, MessageRelation};

    use crate::leaf_engine::ResourceIntentPublisher;
    // Stand-in for the cross-host resource mutation endpoint; admission is the receiver home's.
    struct ReceiverHome {
        messages: EngineMessagesHome,
        fail: bool,
    }
    #[async_trait]
    impl ResourceIntentPublisher for ReceiverHome {
        async fn publish(self: Arc<Self>, namespace: &str, document: serde_json::Value) -> Result<ResourceRef, String> {
            if self.fail {
                return Err("receiver publication unavailable".into());
            }
            assert_eq!(document["kind"], "Message");
            let intent: flotilla_messaging::Intent = serde_json::from_value(document["spec"].clone()).expect("Message intent");
            let name = document["metadata"]["name"].as_str().expect("message name");
            let admitted = self.messages.primitives().admit(name, &intent).await.map_err(|error| error.to_string())?;
            Ok(ResourceRef::new("flotilla.work/v1", "Message", namespace, admitted.record))
        }
    }
    let (crew, surface, probe, held) = shaped_fixture(CrewWorkPhase::Working, with_review(receiver_phase == CrewWorkPhase::Done)).await;
    probe.fail.store(false, Ordering::SeqCst);
    let launch = held.launch.clone();
    if receiver_phase == CrewWorkPhase::Done {
        held.engine.keep(&launch, "review", "reviewer").await;
    }
    assert_eq!(held.convoy().crew["review"]["reviewer"].phase, receiver_phase);
    // A remote receiver home keeps its own Message store; it reads the same declarations.
    let messages = if remote {
        EngineMessagesHome::open_reading("remote", "flotilla", &surface, Arc::clone(held.engine.convoys().reads()))
    } else {
        let messages = EngineMessagesHome::over(Arc::clone(held.messages().service()), "flotilla", &surface);
        messages.primitives().install_lifecycle_reads(Arc::clone(held.engine.convoys().reads())).expect("lifecycle reads");
        messages
    };
    let home = Arc::new(ReceiverHome { messages, fail: publication_fails });
    let publisher: Arc<dyn ResourceIntentPublisher> = home.clone();
    if remote || publication_fails {
        crew.set_resource_intent_publisher(Arc::downgrade(&publisher));
    }
    let context = CrewCommandContext::builder().convoy(launch.clone()).vessel_ref(held.vessel.clone()).role("coder".into()).build();
    let convoy = held.convoy();
    let carry = MessageReference::ControlRecord {
        resource: ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", &launch),
        revision: convoy.revision(),
    };
    // What the handoff carries, typed: the convoy at its revision, which the view spells as `carry`.
    let carried = flotilla_address::Reference {
        address: flotilla_resources::convoy::engine::convoy_reference_address(&launch, "flotilla").expect("convoy address"),
        revision: flotilla_address::Revision::new(convoy.revision()).expect("revision"),
    };
    let reviewer = held.receiver("review", "reviewer");
    let short = format!("{launch}/review/reviewer");
    if publication_fails {
        let before = held.convoy();
        for _ in 0..repeats {
            crew.handoff_with(&context, &short, "review this", vec![carried.clone()], &[], &catalog(&surface))
                .await
                .expect_err("receiver publication fails");
            assert_eq!(held.convoy(), before);
            assert!(home.messages.views().await.expect("inbox").is_empty());
        }
        return;
    }
    for index in 0..repeats {
        let target = if index % 2 == 0 { short.as_str() } else { reviewer.as_str() };
        crew.handoff_with(&context, target, "review this", vec![carried.clone()], &[], &catalog(&surface)).await.expect("handoff");
        // The handoff delivers the reviewer its task: it is wanted running, and its vessel starts it.
        assert!(held.convoy().crew["review"]["reviewer"].task_assigned);
        // The crew's view of a local Message spells its receiver by the vessel that holds it.
        let records: Vec<_> = home.messages.views().await.expect("receiver inbox").into_iter().map(|read| read.object).collect();
        assert_eq!(records.len(), index + 1, "each handoff is distinct even when its body repeats");
        for record in records {
            assert_eq!(record.spec.sender, held.receiver("work", "coder"));
            assert_eq!(record.spec.receiver, reviewer);
            assert_eq!(record.spec.relation, MessageRelation::Peer);
            assert_eq!(record.spec.references, vec![carry.clone()]);
            assert_eq!(record.spec.body, "review this");
        }
    }
    for invalid in [format!("{launch}/missing/reviewer"), "other/review/reviewer".into(), "principal:operator".into(), "coder".into()] {
        crew.handoff(&context, &invalid, "review", &catalog(&surface)).await.expect_err("invalid crew target");
    }
    crew.handoff(&context, &short, "", &catalog(&surface)).await.expect_err("empty handoff");
    assert_eq!(home.messages.views().await.expect("inbox").len(), repeats);
}

// b0's relaunch: the reviewer's session of a superseded vessel launch gave up (its environment
// was not registered after a restart) beside its successor's live session. A handoff reaches the
// live one. With only the given-up session, the handoff is refused: its crew cannot be revived.
#[tokio::test(start_paused = true)]
async fn a_handoff_passes_a_given_up_launch_for_its_relaunch() {
    use flotilla_provisioning_testkit::TerminalsFixture;
    use flotilla_resources::vessel_records::VesselStep;

    // Stages the reviewer's credentials: the fixture's probe stages only for the coder's resume.
    struct Stages;
    #[async_trait]
    impl WorkCredentialReconciler for Stages {
        async fn reconcile(&self, _: &str, _: &str) -> Result<(), String> {
            Ok(())
        }
    }
    let (crew, reads, _probe, held) = shaped_fixture(CrewWorkPhase::Working, with_review(false)).await;
    *crew.work_credential_reconciler.write().await = Some(Arc::new(Stages));
    let engine = &held.engine;
    let first = engine.vessel(&held.launch, "review", "resume-env");
    let gave_up = engine.fixture().terminals.request(&TerminalsFixture::agent(&first, "reviewer", "resume-env"));
    engine.fixture().terminals.give_up(&gave_up, "provider registry unavailable for environment resume-env");
    let context = CrewCommandContext::builder().convoy(held.launch.clone()).vessel_ref(held.vessel.clone()).role("coder".into()).build();
    let target = format!("{}/review/reviewer", held.launch);
    let error = crew.handoff(&context, &target, "review this", &catalog(&reads)).await.expect_err("a lone given-up holder");
    assert!(error.contains("failed provisioning and cannot be revived"), "{error}");

    engine.fixture().vessels.step(&first, VesselStep::Lost { reason: "its environment disappeared".into() });
    let relaunched = engine.vessel(&held.launch, "review", "resume-env");
    assert_ne!(relaunched, first);
    engine.launch_session(&TerminalsFixture::agent(&relaunched, "reviewer", "resume-env"));
    crew.handoff(&context, &target, "review this", &catalog(&reads)).await.expect("the relaunch's live session holds the role");
}

// Behaviour: a handoff no holder will come for is refused, and its sender's seat stalls with the
// refusal as its report (source Crew, reason Other), so the sender's supervision hears of it.
#[tokio::test(start_paused = true)]
async fn a_handoff_no_holder_will_come_for_stalls_its_sender() {
    use flotilla_provisioning_testkit::TerminalsFixture;

    let (crew, reads, _probe, held) = shaped_fixture(CrewWorkPhase::Working, with_review(false)).await;
    let engine = &held.engine;
    let reviewer = engine.vessel(&held.launch, "review", "resume-env");
    let gave_up = engine.fixture().terminals.request(&TerminalsFixture::agent(&reviewer, "reviewer", "resume-env"));
    engine.fixture().terminals.give_up(&gave_up, "provider registry unavailable for environment resume-env");
    let context = CrewCommandContext::builder().convoy(held.launch.clone()).vessel_ref(held.vessel.clone()).role("coder".into()).build();
    let target = format!("{}/review/reviewer", held.launch);
    let error = crew.handoff(&context, &target, "review this", &catalog(&reads)).await.expect_err("no holder will come");
    assert!(error.contains("failed provisioning and cannot be revived"), "{error}");

    let convoy = held.convoy();
    assert_eq!(convoy.crew["work"]["coder"].phase, CrewWorkPhase::Stalled);
    let stalled = convoy.notes.stalls.about(Some(("work", "coder"))).cloned().expect("the sender's own stall");
    assert_eq!(stalled.source, flotilla_resources::StallEvidenceSource::Crew);
    assert_eq!(stalled.reason, Some(flotilla_protocol::StallReason::Other));
    assert!(stalled.leaves.iter().any(|leaf| leaf.field_path == ".crew.coder.phase"), "{stalled:?}");
    assert!(stalled.evidence.contains("cannot be delivered") && stalled.evidence.contains(&error), "{}", stalled.evidence);
}

// Behaviour: a system turn no holder will come for goes to the operator: a turn-rules turn to a
// crew whose work is done and that holds no session relaunches nothing, so it is refused, and the
// operator is told once however often the rule fires.
#[tokio::test(start_paused = true)]
async fn a_system_turn_no_holder_will_come_for_tells_the_operator() {
    let (crew, _reads, _probe, held) = shaped_fixture(CrewWorkPhase::Working, with_review(true)).await;
    held.engine.keep(&held.launch, "review", "reviewer").await;
    assert_eq!(held.convoy().crew["review"]["reviewer"].phase, CrewWorkPhase::Done);
    let request = crate::leaf_engine::CrewTurnIntent::builder()
        .namespace("flotilla".into())
        .convoy(held.launch.clone())
        .source("review".into())
        .vessel("review".into())
        .role("reviewer".into())
        .brief("address review".into())
        .subject_revision("head".into())
        .sender(crate::leaf_engine::Party::fleet("turn-rules"))
        .build();
    for _ in 0..2 {
        let error = crew.deliver_turn(&request).await.expect_err("no holder will come");
        assert!(error.contains("relaunches nothing"), "{error}");
    }
    let told: Vec<_> = held
        .messages()
        .views()
        .await
        .expect("inbox")
        .into_iter()
        .map(|read| read.object.spec)
        .filter(|message| message.body.contains("cannot be delivered"))
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].receiver.contains("operator"), "{}", told[0].receiver);
    assert!(told[0].body.contains("review/reviewer"), "{}", told[0].body);
    let convoy = held.convoy();
    assert_eq!(convoy.crew["work"]["coder"].phase, CrewWorkPhase::Working, "a system sender stalls no seat");
}

// An authenticated operator can send supervisor guidance to crew that has no stall.
#[tokio::test(start_paused = true)]
async fn operator_supervision_messages_working_crew() {
    let (crew, surface, _probe, held) = fixture(CrewWorkPhase::Working).await;
    let principal = PrincipalRef { namespace: "flotilla".into(), name: "operator-alice".into() };
    crew.supervise(
        CrewSupervisionRequest {
            namespace: "flotilla",
            convoy_name: &held.launch,
            vessel: "work",
            role: "coder",
            operation: flotilla_protocol::CrewSupervisionAction::Resume,
            message: "please follow up",
            actor_crew_id: None,
            principal: Some(&principal),
        },
        &catalog(&surface),
    )
    .await
    .expect("operator guidance");
    let messages = surface.listed::<flotilla_resources::Message>().local("flotilla").await.expect("inbox");
    assert_eq!(messages.len(), 1);
    // The engine stores a person as the role they send in; the principal goes to the trace. The
    // project's charter declares no role they hold, so it is their own fleet role (#4720).
    assert_eq!(messages[0].spec.sender, "fleet:lab/role:operator");
    let viewed = held.messages().views().await.expect("inbox");
    assert_eq!(viewed[0].object.spec.receiver, held.receiver("work", "coder"));
    assert_eq!(messages[0].spec.relation, flotilla_resources::MessageRelation::Supervisor);
    assert_eq!(messages[0].spec.body, "please follow up");
    assert!(held.convoy().stalled().is_none());
}

/// Supervision by the operator alone, the last rung.
fn operator_supervision(snapshot: &mut WorkflowSnapshot) {
    snapshot.supervision = Some(vec![flotilla_resources::SupervisionTarget::Operator]);
}

// Every governor ruling is a Message reply to the exact crew's open escalation.
#[hegel::test]
#[ignore = "engine admission refuses principal: supervision addresses; see decisions 03:20"]
fn governor_rulings_reply_to_the_source_escalation(tc: hegel::TestCase) {
    use flotilla_protocol::CrewSupervisionAction;
    use flotilla_resources::{MessageRelation, StallRung, StallSupervisor};
    use hegel::generators as gs;
    let escalation_visible = tc.draw(gs::booleans());
    // All three rulings reply to the source escalation. Escalate additionally
    // admits the next recipient using the real turn-delivery actuator and inbox.
    let action = match tc.draw(gs::integers::<usize>().min_value(0).max_value(2)) {
        0 => CrewSupervisionAction::Resume,
        1 => CrewSupervisionAction::Fail,
        _ => CrewSupervisionAction::Escalate,
    };
    tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime").block_on(async {
        let (crew, reads, probe, held) = shaped_fixture(CrewWorkPhase::Working, operator_supervision).await;
        probe.fail.store(false, Ordering::SeqCst);
        crew.set_turn_delivery_actuator(Arc::new(CrewTurnDeliveryActuator { crew: Arc::downgrade(&crew) })).await;
        let (governor, governor_crew) = held.admit_crewed("governor", "governor", "watch", "governor", "governor-session").await;
        let convoy = held.stall(|stalled| {
            stalled.rung = StallRung::Governor;
            stalled.supervisor = Some(StallSupervisor { convoy: governor.clone(), vessel: "watch".into(), role: "governor".into() });
        });
        let coder = held.receiver("work", "coder");
        let governor_address = flotilla_resources::crew_role_address("flotilla", &governor, "watch", "governor");
        let mut escalation = flotilla_messaging::Intent::new(
            flotilla_resources::convoy::engine::role_inbox(&coder).expect("the coder's seat"),
            flotilla_resources::convoy::engine::role_inbox(&governor_address).expect("the governor's seat"),
            MessageRelation::Supervisor,
            "blocked",
        );
        escalation.expectation = flotilla_messaging::IntentExpectation::Reply;
        escalation.references = vec![flotilla_messaging::IntentReference::new(
            flotilla_resources::convoy::engine::convoy_reference_address(&held.launch, "flotilla").expect("the convoy's address"),
            flotilla_address::Revision::new(convoy.revision()).expect("revision"),
        )];
        let messages = held.messages().messages();
        if escalation_visible {
            messages.admit("source-escalation", &escalation).await.expect("escalation");
        }
        // No visible escalation and no supervision index must produce an unlinked ruling,
        // rather than inventing a record ID.
        crew.supervise(
            CrewSupervisionRequest {
                namespace: "flotilla",
                convoy_name: &held.launch,
                vessel: "work",
                role: "coder",
                operation: action,
                message: "ruling",
                actor_crew_id: Some(&governor_crew),
                principal: None,
            },
            &catalog(&reads),
        )
        .await
        .expect("governor ruling");
        let records = held.messages().views().await.expect("messages");
        assert_eq!(records.len(), 1 + usize::from(escalation_visible) + usize::from(action == CrewSupervisionAction::Escalate));
        let reply = records
            .iter()
            .map(|record| &record.object)
            .find(|record| record.metadata.name != "source-escalation" && record.spec.receiver == coder)
            .expect("ruling Message");
        assert_eq!(reply.spec.sender, governor_address);
        assert_eq!(reply.spec.receiver, coder);
        assert_eq!(reply.spec.in_reply_to.as_deref(), escalation_visible.then_some("source-escalation"));
        assert_eq!(reply.spec.relation, MessageRelation::Supervisor);
        let convoy = held.convoy();
        match action {
            CrewSupervisionAction::Resume => assert_eq!(convoy.crew["work"]["coder"].phase, CrewWorkPhase::Working),
            CrewSupervisionAction::Fail => assert_eq!(convoy.crew["work"]["coder"].phase, CrewWorkPhase::Failed),
            CrewSupervisionAction::Escalate => assert_eq!(convoy.stalled().expect("escalated stall").rung, StallRung::Operator),
        }
    });
}

// A durable ruling survives its convoy ending after publication as a notification; Message
// delivery never applies Fail/Escalate workflow transitions itself.
#[tokio::test(start_paused = true)]
#[ignore = "engine admission refuses principal: supervision addresses; see decisions 03:20"]
async fn supervisor_decision_survives_authority_disappearing_after_publication() {
    use flotilla_messaging::EngineMessages;

    use crate::leaf_engine::ResourceIntentPublisher;
    // Boundary stand-in: the receiver admits intent, then an operator abandons the convoy before
    // the supervisor's state change can apply to it.
    struct ReceiverAndTeardown {
        reads: Arc<dyn LifecycleReads>,
        messages: Arc<dyn EngineMessages>,
        engine: Arc<dyn EngineConvoys>,
        launch: String,
    }
    #[async_trait]
    impl ResourceIntentPublisher for ReceiverAndTeardown {
        async fn publish(self: Arc<Self>, namespace: &str, document: serde_json::Value) -> Result<ResourceRef, String> {
            let name = document["metadata"]["name"].as_str().expect("name").to_string();
            let intent: flotilla_messaging::Intent = serde_json::from_value(document["spec"].clone()).expect("intent");
            self.messages.admit(&name, &intent).await.map_err(|error| error.to_string())?;
            let convoy = convoy_reads::held(self.reads.as_ref(), &self.launch)?;
            self.engine.abandon(&convoy.launch, "operator", "torn down").await?;
            Ok(ResourceRef::new("flotilla.work/v1", "Message", namespace, name))
        }
    }
    for action in [flotilla_protocol::CrewSupervisionAction::Fail, flotilla_protocol::CrewSupervisionAction::Escalate] {
        let (crew, surface, probe, held) = shaped_fixture(CrewWorkPhase::Working, operator_supervision).await;
        held.stall(|stalled| stalled.rung = flotilla_resources::StallRung::Governor);
        probe.fail.store(false, Ordering::SeqCst);
        crew.set_turn_delivery_actuator(Arc::new(super::super::CrewTurnDeliveryActuator { crew: Arc::downgrade(&crew) })).await;
        let messages = held.messages().messages();
        let publisher: Arc<dyn ResourceIntentPublisher> = Arc::new(ReceiverAndTeardown {
            reads: held.engine.reads(),
            messages: messages.clone(),
            engine: held.engine.engine(),
            launch: held.launch.clone(),
        });
        crew.set_resource_intent_publisher(Arc::downgrade(&publisher));
        let principal = PrincipalRef::implicit_for_namespace("flotilla");
        crew.supervise(
            CrewSupervisionRequest {
                namespace: "flotilla",
                convoy_name: &held.launch,
                vessel: "work",
                role: "coder",
                operation: action,
                message: "durable ruling",
                actor_crew_id: None,
                principal: Some(&principal),
            },
            &catalog(&surface),
        )
        .await
        .expect_err("the ruling cannot apply to an ended convoy");
        let records = held.messages().views().await.expect("decisions");
        assert_eq!(records.len(), if action == flotilla_protocol::CrewSupervisionAction::Escalate { 2 } else { 1 });
        let ruling =
            records.iter().map(|record| &record.object).find(|record| record.spec.body == "durable ruling").expect("durable ruling");
        assert_eq!(ruling.spec.receiver, held.receiver("work", "coder"));
        assert_eq!(ruling.spec.expectation, flotilla_resources::MessageExpectation::None);
    }
}

// #2758: holds persist on the convoy and admit exactly one plain supervisor
// Message, plus one notice to the held crew (#3565), across retries, with no forge
// collaborator available. Cover local and project supervisors, no PR binding, and
// retries carrying newer head identities.
#[hegel::test]
fn hold_state_and_single_supervisor_message(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let local_supervisor = tc.draw(gs::booleans());
    let address_supervisor = tc.draw(gs::booleans());
    let retries = tc.draw(gs::integers::<usize>().min_value(1).max_value(5));
    tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime").block_on(async {
        let (crew, _reads, _, held) = shaped_fixture(CrewWorkPhase::Done, |snapshot| {
            if local_supervisor {
                with_member(snapshot, "bosun");
            }
            if address_supervisor {
                snapshot.supervision =
                    Some(vec![flotilla_resources::SupervisionTarget::Address { address: "project:flotilla/role:attended".into() }]);
            }
        })
        .await;
        if local_supervisor {
            held.crew_session("bosun", "bosun-session");
            held.assign("work", "bosun");
            assert_eq!(held.convoy().crew["work"]["bosun"].phase, CrewWorkPhase::Working);
        }
        let mut request = crate::leaf_engine::CrewTurnIntent::builder()
            .namespace("flotilla".into()).convoy(held.launch.clone()).source("checks-settled".into())
            .vessel("work".into()).role("coder".into()).brief("continue".into())
            .subject_revision("head-one".into()).sender(crate::leaf_engine::Party::fleet("turn-rules")).build();
        for retry in 0..retries {
            request.subject_revision = format!("head-{retry}");
            crew.execute_turn_delivery_hold(&request, &HoldAct::State, "episode limit").await.expect("hold");
        }
        let convoy = held.convoy();
        assert_eq!(convoy.notes.attention.expect("attention").reason, "episode limit");
        let messages: Vec<_> =
            held.messages().views().await.expect("messages").into_iter().map(|read| read.object).collect();
        assert_eq!(messages.len(), 2, "retries cannot duplicate the supervisor signal or the crew notice");
        // #3565: the held crew is told why its wakes stopped.
        let coder = held.receiver("work", "coder");
        let notice = messages.iter().find(|message| message.spec.receiver == coder).expect("crew notice");
        assert_eq!(notice.spec.relation, flotilla_resources::MessageRelation::System);
        assert!(notice.spec.body.contains("`checks-settled` turns for you are held") && notice.spec.body.contains("episode limit"));
        let message = messages.iter().find(|message| message.spec.receiver != coder).expect("supervisor signal");
        let expected = if address_supervisor {
            "project:flotilla/role:attended".to_owned()
        } else if local_supervisor {
            held.receiver("work", "bosun")
        } else {
            "flotilla/governor".to_owned()
        };
        assert_eq!(message.spec.receiver, expected);
        assert_eq!(message.spec.relation, flotilla_resources::MessageRelation::System);
        assert_eq!(message.spec.expectation, flotilla_resources::MessageExpectation::None);
        assert!(message.spec.body.contains("episode limit"));
        assert!(matches!(message.spec.references.last(), Some(flotilla_resources::MessageReference::ControlRecord { resource, .. }) if resource.name == held.launch));
    });
}

/// The Message rows loaded and converted by a repeated hold, both its messages already sent,
/// with `count` other messages open to the held coder.
async fn read_by_a_repeated_hold(count: usize) -> (u64, u64) {
    let (crew, _reads, _, held) = fixture(CrewWorkPhase::Done).await;
    let primitives = held.messages().primitives();
    for index in 0..count {
        let intent = flotilla_messaging::Intent::new(
            flotilla_engine_messages_testkit::party("system:turn-rules"),
            flotilla_resources::convoy::engine::role_inbox(&held.receiver("work", "coder")).expect("the coder's inbox"),
            flotilla_resources::MessageRelation::System,
            format!("open {index}"),
        );
        primitives.admit(&format!("open-{index}"), &intent).await.expect("admit an open message");
    }
    let request = crate::leaf_engine::CrewTurnIntent::builder()
        .namespace("flotilla".into())
        .convoy(held.launch.clone())
        .source("checks-settled".into())
        .vessel("work".into())
        .role("coder".into())
        .brief("continue".into())
        .subject_revision("head".into())
        .sender(crate::leaf_engine::Party::fleet("turn-rules"))
        .build();
    crew.execute_turn_delivery_hold(&request, &HoldAct::State, "episode limit").await.expect("hold");
    let (held, reads) =
        flotilla_store::load_metrics::measure(crew.execute_turn_delivery_hold(&request, &HoldAct::State, "episode limit")).await;
    held.expect("repeated hold");
    reads.get("Message").map_or((0, 0), |counts| (counts.rows, counts.converted))
}

// Behaviour: a repeated hold finds its crew notice and supervisor signal by their identities,
// loading and converting neither, whatever else the crew holds.
#[tokio::test(start_paused = true)]
async fn a_repeated_hold_finds_its_messages_without_converting_them() {
    assert_eq!(read_by_a_repeated_hold(5).await, (0, 0), "five other messages");
    assert_eq!(read_by_a_repeated_hold(60).await, (0, 0), "sixty other messages");
}

// All terminal convoy outcomes refuse resume and turn admission with an explicit
// continuation path. Refusal leaves the convoy and Message inbox unchanged.
#[tokio::test(start_paused = true)]
async fn terminal_convoys_refuse_resume_and_turn_delivery() {
    for phase in [ConvoyPhase::Landed, ConvoyPhase::Failed, ConvoyPhase::Abandoned] {
        let (crew, surface, probe, held) = fixture(CrewWorkPhase::Done).await;
        held.engine.end(&held.launch, phase).await;
        let settled = held.convoy();
        assert_eq!(settled.phase, phase);
        let error =
            crew.resume("flotilla", &held.launch, "resume", Some("work"), Some("coder")).await.expect_err("terminal resume refuses");
        assert!(error.contains("--continue-pr") && error.contains("new generation"), "{error}");
        let request = crate::leaf_engine::CrewTurnIntent::builder()
            .namespace("flotilla".into())
            .convoy(held.launch.clone())
            .source("review".into())
            .vessel("work".into())
            .role("coder".into())
            .brief("address review".into())
            .subject_revision("head".into())
            .sender(crate::leaf_engine::Party::fleet("turn-rules"))
            .build();
        let error = crew.deliver_turn(&request).await.expect_err("terminal delivery refuses");
        assert!(error.contains("--continue-pr") && error.contains("new generation"), "{error}");
        let after = held.convoy();
        assert_eq!(after, settled);
        assert!(surface.listed::<flotilla_resources::Message>().local("flotilla").await.expect("inbox").is_empty());
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
    }
}

// Lost backing is recoverable work, not a provisioning failure. Resume explains
// the unavailable rehydration path and never queues input or stages credentials.
#[tokio::test(start_paused = true)]
async fn lost_vessel_resume_explains_rehydration() {
    let (crew, surface, probe, held) = fixture(CrewWorkPhase::Working).await;
    held.engine.fixture().vessels.step(&held.vessel, flotilla_resources::vessel_records::VesselStep::Lost { reason: "host reboot".into() });
    let context = ResolvedCrewContext {
        namespace: "flotilla".into(),
        convoy: held.launch.clone(),
        vessel_ref: held.vessel.clone(),
        vessel: "work".into(),
        caller_role: "coder".into(),
        caller_session: None,
    };
    let convoy = held.convoy();
    let view = crew.crew_state(&context, &convoy).await.expect("crew state");
    assert_eq!(view.members[0].state, "lost");
    assert_eq!(view.members[0].reason.as_deref(), Some("lost, recoverable: host reboot"));
    // The lost vessel interrupts its work: the view derives it from the vessel's record.
    assert_eq!(convoy.phase, ConvoyPhase::Interrupted);
    assert_eq!(convoy.crew["work"]["coder"].phase, CrewWorkPhase::Interrupted);
    // A new daemon service has no remembered interruption. It must refuse resume from the lost
    // vessel's record.
    let restarted = CrewService::builder()
        .reads(held.engine.crew_reads())
        .accounts(Arc::clone(&held.engine.home.engine.ports.accounts))
        .leaf_subscriptions(crew.leaf_subscriptions.clone())
        .lifecycle_reads(Arc::clone(held.engine.convoys().reads()))
        .work_credential_reconciler(RwLock::new(Some(probe.clone() as Arc<dyn WorkCredentialReconciler>)))
        .clock(crew.clock.clone())
        .provisioning_namespace(crew.provisioning_namespace.clone())
        .config(crew.config.clone())
        .host_name(crew.host_name.clone())
        .brief_artifact_writer(crew.brief_artifact_writer.clone())
        .capability_cards(crate::crew_capabilities::CapabilityCardTracker::with_message_path(held.engine.message_path()))
        .message_path(held.engine.message_path())
        .convoy_engine(held.engine.path())
        .build();
    restarted.set_resource_intent_publisher(Arc::downgrade(&held.publisher));
    drop(crew);
    let before = held.convoy();
    let error = restarted.resume("flotilla", &held.launch, "resume", Some("work"), Some("coder")).await.expect_err("no rehydration");
    assert!(error.contains("lost, recoverable") && error.contains("host reboot") && error.contains("#2872"), "{error}");
    assert!(!error.contains("failed provisioning"), "{error}");
    let after = held.convoy();
    assert_eq!(after, before);
    assert!(surface.listed::<flotilla_resources::Message>().local("flotilla").await.expect("inbox").is_empty());
    assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
}

// Settled sessions retain their outcome, and settled crew work does not become lost merely
// because its vessel later loses backing. The crew phase is the view's, as the engine derives it
// for the seat from the seat's records.
#[tokio::test(start_paused = true)]
async fn settled_crew_on_a_lost_vessel_keeps_its_outcome() {
    for (session_ending, crew_phase, expected) in [
        (Some("exited"), CrewWorkPhase::Interrupted, "stopped"),
        (Some("failed"), CrewWorkPhase::Interrupted, "failed"),
        (None, CrewWorkPhase::Done, "active"),
        (None, CrewWorkPhase::Failed, "active"),
        (None, CrewWorkPhase::HandedBack, "active"),
        (None, CrewWorkPhase::Interrupted, "lost"),
    ] {
        let (crew, _reads, _probe, held) = fixture(CrewWorkPhase::Working).await;
        held.engine
            .fixture()
            .vessels
            .step(&held.vessel, flotilla_resources::vessel_records::VesselStep::Lost { reason: "host reboot".into() });
        match session_ending {
            Some("exited") => held.engine.fixture().terminals.exited(&held.session, "agent exited with code 0"),
            Some(_) => held.engine.fixture().terminals.failed(&held.session, "agent launch rejected"),
            None => {}
        }
        let context = ResolvedCrewContext {
            namespace: "flotilla".into(),
            convoy: held.launch.clone(),
            vessel_ref: held.vessel.clone(),
            vessel: "work".into(),
            caller_role: "coder".into(),
            caller_session: None,
        };
        let mut convoy = held.convoy();
        convoy.crew.get_mut("work").expect("work").get_mut("coder").expect("coder").phase = crew_phase;
        let view = crew.crew_state(&context, &convoy).await.expect("view");
        assert_eq!(view.members[0].state, expected, "{session_ending:?}, {crew_phase:?}");
        // A failed session says why it failed (#5169), a lost one why it is lost, any other nothing.
        let reason = view.members[0].reason.as_deref();
        match expected {
            "lost" => assert!(reason.is_some_and(|reason| reason.contains("host reboot")), "{reason:?}"),
            "failed" => assert_eq!(reason, Some("agent launch rejected")),
            _ => assert_eq!(reason, None),
        }
    }
}

// Escalating without a receiver must refuse and preserve the current owner's stall.
#[tokio::test(start_paused = true)]
async fn escalation_without_receiver_preserves_owner() {
    let (crew, reads, _, held) = fixture(CrewWorkPhase::Working).await;
    let before = held.stall(|stalled| {
        stalled.rung = flotilla_resources::StallRung::Governor;
        stalled.supervision_index = Some(1);
        stalled.supervisor =
            Some(flotilla_resources::StallSupervisor { convoy: "governor".into(), vessel: "watch".into(), role: "governor".into() });
    });
    let result = crew
        .supervise(
            CrewSupervisionRequest {
                namespace: "flotilla",
                convoy_name: &held.launch,
                vessel: "work",
                role: "coder",
                operation: flotilla_protocol::CrewSupervisionAction::Escalate,
                message: "raise this",
                actor_crew_id: None,
                principal: Some(&PrincipalRef { namespace: "flotilla".into(), name: "alice".into() }),
            },
            &catalog(&reads),
        )
        .await;
    assert!(
        matches!(result, Ok(flotilla_protocol::CommandValue::CrewEscalationRefused { rung: flotilla_resources::StallRung::Operator, .. })),
        "missing receiver must refuse: {result:?}"
    );
    assert_eq!(held.convoy(), before);
}

// Escalation either transfers the obligation to a bound receiver, or refuses
// without changing ownership. Repeated judgments must not return it to the caller.
#[hegel::test(suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn escalation_admission_and_ownership(tc: hegel::TestCase) {
    use hegel::generators as gs;
    // Span absent/present bindings, delivery failure/success, legacy cursors,
    // and duplicate escalation plus subsequent judge passes.
    let bound = tc.draw(gs::booleans());
    let reachable = tc.draw(gs::booleans());
    let cursor = tc.draw(gs::booleans());
    let operator = tc.draw(gs::booleans());
    let conflict = tc.draw(gs::booleans());
    let collocated = tc.draw(gs::booleans());
    let missing_terminal = tc.draw(gs::booleans());
    let repeats = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("runtime")
        .block_on(run_escalation_scenarios(bound, reachable, cursor, operator, conflict, collocated, missing_terminal, repeats));
}

use crate::leaf_engine::{CrewTurnAdmission, CrewTurnIntent, TurnDeliveryActuator};
use flotilla_resources::{Message, MessageExpectation, MessageRelation, StallRung, StallSupervisor, SupervisionTarget};
// Boundary fake: receiver-home publication may be unreachable. Successful
// admissions go through the home's Message path, not an accepting mock.
struct Delivery {
    reads: Arc<dyn LifecycleReads>,
    messages: Arc<dyn flotilla_messaging::EngineMessages>,
    path: EngineConvoyPath,
    launch: String,
    reachable: bool,
    conflict: bool,
    /// Resume the coder at the publication boundary, as a concurrent operator would.
    resume_coder: bool,
}
#[async_trait]
impl TurnDeliveryActuator for Delivery {
    async fn hold(&self, _: &CrewTurnIntent, _: &HoldAct, _: &str) -> Result<(), String> {
        panic!("escalation must not hold a receiver")
    }
    async fn deliver(&self, request: &CrewTurnIntent) -> Result<CrewTurnAdmission, String> {
        if !self.reachable {
            return Err("receiver home offline".into());
        }
        // The fixture's convoy declares no project: a person holds their role in the namespace's.
        let (messages, namespace) = (self.messages.as_ref(), request.namespace.as_str());
        let inbox = request.receiver.as_ref().expect("resolved receiver").inbox(messages, namespace, namespace).await?;
        let sender = request.sender.inbox(messages, namespace, namespace).await?;
        let name = flotilla_resources::message_record_name(inbox.as_str(), sender.as_str(), &request.source);
        let intent = crate::crew_ops::turn_intent(request, sender, inbox);
        let record = self.messages.admit(&name, &intent).await.map_err(|error| error.to_string())?;
        if request.convoy == self.launch && request.vessel == "work" && request.role == "deputy" {
            // The receiver's home delivers it the turn: its task is noted.
            flotilla_store::note_convoy(
                &self.path,
                self.reads.as_ref(),
                &self.launch,
                &NotePatch::ResumeCrewWork {
                    vessel: request.vessel.clone(),
                    role: request.role.clone(),
                    resumed_at: flotilla_resources::clock::now(),
                    brief_id: Some(record.record.clone()),
                    intent: ResumeIntent::Reopen,
                },
            )
            .expect("local receiver activation");
        }
        // Inject a concurrent source-authority ruling at the publication
        // boundary; escalation must not overwrite it when committing ownership.
        if self.conflict {
            let source = convoy_reads::held(self.reads.as_ref(), &self.launch).expect("the launch");
            let engine = &self.path;
            engine.fail_seat(&source.launch, "work", "coder", "operator", "concurrent ruling").await.expect("concurrent ruling");
        }
        if self.resume_coder {
            flotilla_store::note_convoy(
                &self.path,
                self.reads.as_ref(),
                &self.launch,
                &NotePatch::ResumeCrewWork {
                    vessel: "work".into(),
                    role: "coder".into(),
                    resumed_at: flotilla_resources::clock::now(),
                    brief_id: None,
                    intent: ResumeIntent::Reopen,
                },
            )
            .expect("concurrent resume");
        }
        Ok(CrewTurnAdmission {
            new_turn: true,
            rung: flotilla_resources::TurnDeliveryRung::WarmSession,
            message: ResourceRef::new("flotilla.work/v1", "Message", &request.namespace, record.record),
        })
    }
}
#[allow(clippy::too_many_arguments)]
async fn run_escalation_scenarios(
    bound: bool,
    reachable: bool,
    cursor: bool,
    operator: bool,
    conflict: bool,
    collocated: bool,
    missing_terminal: bool,
    repeats: usize,
) {
    // Pin every admission outcome, in addition to generated legacy cursors
    // and repeat counts, so the small development profile cannot miss one.
    for (bound, reachable, cursor, operator, conflict, collocated, missing_terminal) in [
        (false, true, false, false, false, false, false),
        (true, false, true, false, false, false, false),
        (true, true, false, false, false, false, false),
        (true, true, true, true, false, false, false),
        (false, true, true, true, false, false, false),
        (true, false, false, true, false, false, false),
        (true, true, true, false, true, false, false),
        (true, true, true, false, false, true, false),
        (true, true, true, false, false, true, true),
        (bound, reachable, cursor, operator, conflict, collocated && !operator && !conflict, missing_terminal),
    ] {
        // A person is told, not delivered a turn, so no delivery fails or races the ruling.
        let (reachable, conflict) = (reachable || operator, conflict && !operator);
        // A bound next governor is a working convoy at the home; an unbound one names a convoy
        // the home has never admitted.
        let next = Crewed { name: "next", role: "governor", work: "watch", member: "governor", session: "next-session" };
        let prelude = if bound && !operator && !collocated { std::slice::from_ref(&next) } else { &[] };
        let (crew, surface, _, held) = prelude_fixture(CrewWorkPhase::Working, prelude, |snapshot, admitted| {
            let next = admitted.first().map_or("next#1", |(launch, _)| launch.as_str());
            let next = flotilla_resources::crew_role_address("flotilla", next, "watch", "governor");
            escalation_shape(snapshot, operator, collocated, bound, if operator { "principal:operator" } else { &next })
        })
        .await;
        let next = held.prelude.first().map(|(launch, _)| launch.clone());
        let receiver = if operator {
            "principal:operator".to_owned()
        } else if collocated {
            held.receiver("work", "deputy")
        } else {
            flotilla_resources::crew_role_address("flotilla", next.as_deref().unwrap_or("next#1"), "watch", "governor")
        };
        crew.set_turn_delivery_actuator(Arc::new(Delivery {
            reads: held.engine.reads(),
            messages: held.messages().messages(),
            path: held.engine.path(),
            launch: held.launch.clone(),
            reachable,
            conflict,
            resume_coder: false,
        }))
        .await;
        let bosun = seed_escalation_stall(&held, cursor, operator).await;
        if collocated && bound && !missing_terminal {
            held.crew_session("deputy", "deputy-session");
        }
        let before = held.convoy().stalled().cloned();
        let result = crew
            .supervise(
                CrewSupervisionRequest {
                    namespace: "flotilla",
                    convoy_name: &held.launch,
                    vessel: "work",
                    role: "coder",
                    operation: flotilla_protocol::CrewSupervisionAction::Escalate,
                    message: "please handle this",
                    actor_crew_id: Some(&bosun),
                    principal: None,
                },
                &catalog(&surface),
            )
            .await;
        let after = held.convoy().stalled().cloned();
        let records: Vec<_> = held.messages().views().await.expect("messages").into_iter().map(|read| read.object).collect();
        if bound && reachable && conflict {
            assert!(result.is_err(), "a concurrent ruling must refuse the ownership transfer: {result:?}");
            // The ruling failed the coder's seat and so the launch: its view shows no stall, and
            // the home's note of it is the stall as it was.
            assert_eq!(after, None);
            assert_eq!(held.engine.engine().memory().get(&held.launch).stalls.oldest().cloned(), before);
            assert_eq!(held.convoy().crew["work"]["coder"].message.as_deref(), Some("concurrent ruling"));
            assert_eq!(records.len(), 2, "both admitted escalation and durable ruling survive the failed transfer");
            assert_ruling_unlinked(&records, &held);
            continue;
        }
        let result = result.expect("typed outcome");
        let owner = if collocated { held.launch.clone() } else { next.clone().unwrap_or_default() };
        if bound && reachable && (!collocated || !missing_terminal) {
            assert_escalation_transferred(&result, &after, &records, &receiver, operator, &owner);
            assert_ruling_unlinked(&records, &held);
            if collocated {
                assert_eq!(held.convoy().crew["work"]["deputy"].phase, CrewWorkPhase::Working);
                continue;
            }
            for _ in 0..repeats {
                let duplicate = crew
                    .supervise(
                        CrewSupervisionRequest {
                            namespace: "flotilla",
                            convoy_name: &held.launch,
                            vessel: "work",
                            role: "coder",
                            operation: flotilla_protocol::CrewSupervisionAction::Escalate,
                            message: "repeat",
                            actor_crew_id: Some(&bosun),
                            principal: None,
                        },
                        &catalog(&surface),
                    )
                    .await;
                assert!(duplicate.is_err(), "the old supervisor no longer owns the stall");
                held.reconcile_stalls(&crew).await.expect("judge");
                let judged = held.convoy().stalled().cloned().expect("still stalled");
                if operator {
                    assert!(judged.supervisor.is_none());
                    assert_eq!(judged.rung, StallRung::Operator);
                } else {
                    assert_eq!(judged.supervisor.as_ref().expect("owner").convoy, owner);
                }
                assert_eq!(surface.listed::<Message>().local("flotilla").await.expect("messages").len(), 2);
            }
        } else {
            assert_escalation_refused(&result, &after, &before, &records, operator, collocated);
        }
    }
}

// A collocated deputy's activation clears the coder's stall, which the seat's view derives its
// Stalled phase from; a concurrent change to the coder's seat still refuses the transfer.
#[tokio::test(start_paused = true)]
async fn collocated_escalation_refuses_a_concurrent_change_to_the_seat() {
    for (conflict, resume_coder) in [(true, false), (false, true)] {
        let (crew, surface, _, held) =
            prelude_fixture(CrewWorkPhase::Working, &[], |snapshot, _| escalation_shape(snapshot, false, true, true, "")).await;
        crew.set_turn_delivery_actuator(Arc::new(Delivery {
            reads: held.engine.reads(),
            messages: held.messages().messages(),
            path: held.engine.path(),
            launch: held.launch.clone(),
            reachable: true,
            conflict,
            resume_coder,
        }))
        .await;
        let bosun = seed_escalation_stall(&held, true, false).await;
        held.crew_session("deputy", "deputy-session");
        let result = crew
            .supervise(
                CrewSupervisionRequest {
                    namespace: "flotilla",
                    convoy_name: &held.launch,
                    vessel: "work",
                    role: "coder",
                    operation: flotilla_protocol::CrewSupervisionAction::Escalate,
                    message: "please handle this",
                    actor_crew_id: Some(&bosun),
                    principal: None,
                },
                &catalog(&surface),
            )
            .await;
        let error = result.expect_err("a concurrent change to the coder's seat refuses the transfer");
        assert!(error.contains("stall changed during escalation"), "{error}");
        let convoy = held.convoy();
        assert!(convoy.stalled().is_none_or(|stall| stall.supervisor.as_ref().is_none_or(|owner| owner.role != "deputy")));
        let records: Vec<_> = held.messages().views().await.expect("messages").into_iter().map(|read| read.object).collect();
        assert_ruling_unlinked(&records, &held);
    }
}

/// The workflow an escalation scenario's convoy is admitted with: the coder settles an ordinary
/// convoy obligation, and bosun supervises it before the next target (`receiver`, a collocated
/// deputy, or the operator).
fn escalation_shape(snapshot: &mut WorkflowSnapshot, operator: bool, collocated: bool, bound: bool, receiver: &str) {
    // This scenario escalates an ordinary convoy settlement obligation.
    snapshot.exit = Some(flotilla_resources::ExitDeclaration::standard_table());
    snapshot.vessels[0].crew[0].completion_conditions = vec![flotilla_resources::CompletionCondition::artifact_exists(
        "coder",
        "decision-ledger",
        flotilla_resources::ArtifactSubjectBinding::Convoy,
    )];
    with_member(snapshot, "bosun");
    if collocated && bound {
        with_member(snapshot, "deputy");
    }
    snapshot.supervision = Some(vec![
        SupervisionTarget::ConvoyCrew { vessel: "work".into(), role: "bosun".into() },
        if operator && !bound {
            SupervisionTarget::Operator
        } else if collocated {
            SupervisionTarget::ConvoyCrew { vessel: "work".into(), role: "deputy".into() }
        } else {
            SupervisionTarget::Address { address: receiver.into() }
        },
    ]);
}

/// The coder's stall, owned by its working bosun at the bosun rung; returns the bosun's crew id.
async fn seed_escalation_stall(held: &Held, cursor: bool, operator: bool) -> String {
    let bosun = held.crew_session("bosun", "bosun-session");
    held.assign("work", "bosun");
    let launch = held.launch.clone();
    held.stall(|stall| {
        // Mixed inferred leaves can put a non-crew leaf first. The request still
        // identifies its stalled actor, so operator escalation must retain that maker.
        if operator {
            let mut inferred = stall.leaves[0].clone();
            inferred.field_path = ".phase".into();
            stall.leaves.insert(0, inferred);
        }
        stall.rung = StallRung::Bosun;
        stall.supervision_index = cursor.then_some(0);
        stall.supervisor = Some(StallSupervisor { convoy: launch.clone(), vessel: "work".into(), role: "bosun".into() });
        stall.maker = Some(flotilla_resources::LeafMaker::Supervisor { convoy: launch, vessel: "work".into(), role: "bosun".into() });
    });
    bosun
}

// A stall's recorded escalation that no read reaches leaves the supervisor's Resume unlinked
// rather than refused.
#[tokio::test(start_paused = true)]
async fn resume_with_an_unreadable_recorded_escalation_goes_unlinked() {
    let (crew, reads, probe, held) =
        shaped_fixture(CrewWorkPhase::Working, |snapshot| escalation_shape(snapshot, false, false, true, "principal:operator")).await;
    probe.fail.store(false, Ordering::SeqCst);
    let bosun = seed_escalation_stall(&held, true, false).await;
    held.stall(|stall| {
        stall.supervision_message =
            Some(flotilla_protocol::ResourceRef::new("flotilla.work/v1", "Message", "flotilla", "escalation-never-sent"));
    });
    crew.supervise(
        CrewSupervisionRequest {
            namespace: "flotilla",
            convoy_name: &held.launch,
            vessel: "work",
            role: "coder",
            operation: flotilla_protocol::CrewSupervisionAction::Resume,
            message: "carry on",
            actor_crew_id: Some(&bosun),
            principal: None,
        },
        &catalog(&reads),
    )
    .await
    .expect("the ruling is admitted without its link");
    let records = held.messages().views().await.expect("messages");
    assert_ruling_unlinked(&records.into_iter().map(|record| record.object).collect::<Vec<_>>(), &held);
}

// Glue: resolution errors retain their command-error channel rather than claiming
// a receiver is absent. The shared resolver validates this address before admission.
#[tokio::test(start_paused = true)]
async fn escalation_resolution_error_is_not_a_receiver_refusal() {
    let (crew, surface, _, held) =
        shaped_fixture(CrewWorkPhase::Working, |snapshot| escalation_shape(snapshot, false, false, true, "invalid-address")).await;
    seed_escalation_stall(&held, true, false).await;
    let before = held.convoy();
    let error = crew
        .leaf_subscriptions
        .escalate_stall(
            "flotilla",
            &before,
            ("principal:operator", &crate::leaf_engine::Party::Person("operator".into())),
            "handle this",
            "work",
            "coder",
        )
        .await
        .err()
        .expect("lookup error must not become a typed refusal");
    assert!(error.contains("invalid"), "{error}");
    assert_eq!(held.convoy(), before);
    assert!(surface.listed::<Message>().local("flotilla").await.expect("messages").is_empty());
}

// A successful command names the durable recipient and transfers the owner/cursor.
fn assert_escalation_transferred(
    result: &flotilla_protocol::CommandValue,
    after: &Option<flotilla_resources::StalledCondition>,
    records: &[flotilla_resources::ResourceObject<Message>],
    receiver: &str,
    operator: bool,
    owner: &str,
) {
    let flotilla_protocol::CommandValue::CrewEscalated { receiver: actual } = result else {
        panic!("successful transfer must name its receiver: {result:?}");
    };
    assert_eq!(actual, receiver);
    let stall = after.as_ref().expect("stall");
    if operator {
        assert!(stall.supervisor.is_none());
        assert_eq!(stall.rung, StallRung::Operator);
        assert_eq!(stall.maker, Some(flotilla_resources::LeafMaker::Actor { vessel: "work".into(), role: "coder".into() }));
    } else {
        assert_eq!(stall.supervisor.as_ref().expect("owner").convoy, owner);
    }
    assert_eq!(stall.supervision_index, Some(1));
    assert_eq!(records.len(), 2);
    let escalation = records.iter().find(|record| record.spec.receiver == receiver).expect("next receiver Message");
    let expected = match operator {
        true => (MessageRelation::System, MessageExpectation::None),
        false => (MessageRelation::Supervisor, MessageExpectation::Reply),
    };
    assert_eq!((escalation.spec.relation, &escalation.spec.expectation), (expected.0, &expected.1));
    assert!(escalation.spec.body.contains("please handle this"), "in the escalation's own words: {}", escalation.spec.body);
}

// A legacy cursor (one an import carried) names an escalation that was never sent: the
// supervisor's ruling is admitted without a link rather than refused.
fn assert_ruling_unlinked(records: &[flotilla_resources::ResourceObject<Message>], held: &Held) {
    let ruling = records.iter().find(|record| record.spec.receiver == held.receiver("work", "coder")).expect("the ruling to the coder");
    assert_eq!(ruling.spec.in_reply_to, None);
}

// Receiver refusal preserves the existing owner and creates no notifications.
fn assert_escalation_refused(
    result: &flotilla_protocol::CommandValue,
    after: &Option<flotilla_resources::StalledCondition>,
    before: &Option<flotilla_resources::StalledCondition>,
    records: &[flotilla_resources::ResourceObject<Message>],
    operator: bool,
    collocated: bool,
) {
    let expected_rung = if operator {
        StallRung::Operator
    } else if collocated {
        StallRung::Bosun
    } else {
        StallRung::Governor
    };
    assert!(matches!(result, flotilla_protocol::CommandValue::CrewEscalationRefused { rung, .. } if *rung == expected_rung));
    assert_eq!(after, before);
    assert!(records.is_empty());
}

// Behaviour (#3587 layer 7): a send's awaiting-reply record is a stall when it supervises a
// stalled crew, else the kind its expectation names; a send expecting nothing records nothing.
#[test]
fn awaiting_records_take_the_stall_or_the_expectations_kind() {
    use flotilla_messaging::IntentExpectation;
    let outcome =
        IntentExpectation::Outcome { condition: "project:p/convoy:c/role:coder .phase == Done".parse().expect("a canonical condition") };
    let stall = flotilla_messaging::StallOf { about: "p/c/work/coder".into(), report: None, reason: None, proposed_disposition: None };
    let seat: flotilla_address::Address = "project:p/convoy:c/role:coder".parse().expect("a seat");
    let session: flotilla_address::Address = "host:h/session:outside-1".parse().expect("a session");
    assert_eq!(super::super::awaiting_kind(&IntentExpectation::Nothing, Some(&stall), &seat), None);
    assert_eq!(super::super::awaiting_kind(&IntentExpectation::Reply, Some(&stall), &seat), Some("stall"));
    assert_eq!(super::super::awaiting_kind(&IntentExpectation::Reply, None, &seat), Some("reply"));
    assert_eq!(super::super::awaiting_kind(&outcome, None, &seat), Some("outcome"));
    // The same question asked of the session that started the convoy stands beside the stall's
    // record rather than replacing it (#5459).
    assert_eq!(super::super::awaiting_kind(&IntentExpectation::Reply, Some(&stall), &session), Some("question"));
    assert_eq!(super::super::awaiting_kind(&IntentExpectation::Reply, None, &session), Some("reply"));
}

// Resume names the environment's recorded loss even before the vessel status
// catches up, including a session previously misclassified as failed.
#[hegel::test]
fn lost_environment_resume_reports_cause(tc: hegel::TestCase) {
    use flotilla_provisioning_testkit::Ending;
    use flotilla_resources::{EnvironmentSpec, HostDirectEnvironmentSpec};
    let failed_session = tc.draw(hegel::generators::booleans());
    let provisioning_failed = tc.draw(hegel::generators::booleans());
    tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime").block_on(async {
        let (crew, _reads, probe, held) = fixture(CrewWorkPhase::Working).await;
        let environments = &held.engine.fixture().environments;
        let spec = EnvironmentSpec {
            host_direct: Some(HostDirectEnvironmentSpec { host_ref: "host".into(), repo_default_dir: "/repo".into() }),
            ..Default::default()
        };
        environments.request("resume-env", &spec, None);
        // The home's probe ends the launch with what it saw: failed, or lost to an OOM kill.
        if provisioning_failed {
            environments.finish("resume-env", Ending::Failed("cgroup_oom"));
        } else {
            environments.lose("resume-env", "cgroup_oom");
        }
        if failed_session {
            held.engine.fixture().terminals.failed(&held.session, "cgroup_oom");
        } else {
            held.engine.fixture().terminals.lost(&held.session, "cgroup_oom");
        }
        let error = crew.resume("flotilla", &held.launch, "resume", Some("work"), Some("coder")).await.expect_err("lost backing");
        assert!(error.contains("cgroup_oom"), "{error}");
        if provisioning_failed {
            assert!(error.contains("failed provisioning"), "{error}");
        } else {
            assert!(error.contains("lost, recoverable") && error.contains("#2872"), "{error}");
            assert!(!error.contains("failed provisioning"), "{error}");
        }
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
    });
}

// A terminal failure with no evidence of provisioning failure must not be
// described as failed provisioning (glue: refusal text from session status).
#[tokio::test(start_paused = true)]
async fn failed_session_resume_does_not_invent_provisioning_failure() {
    let (crew, _reads, _probe, held) = fixture(CrewWorkPhase::Working).await;
    held.engine.fixture().terminals.failed(&held.session, "agent launch rejected");
    let error = crew.resume("flotilla", &held.launch, "resume", Some("work"), Some("coder")).await.expect_err("failed session");
    assert!(error.contains("agent launch rejected"), "{error}");
    assert!(!error.contains("failed provisioning"), "{error}");
}

// d10: a stall escalated past the crew rungs sits at the operator rung, its supervision
// exhausted and no supervisor recorded, yet its supervision turns still reach the Project's
// governor, by the default ladder's governor rung. Whoever supervision reaches may rule on it:
// the governor's resume is accepted, while a crew supervision does not reach is refused.
#[tokio::test(start_paused = true)]
async fn the_governor_resumes_a_stall_escalated_past_the_crew_rungs() {
    use flotilla_protocol::CrewSupervisionAction;
    use flotilla_resources::{StallRung, StallSupervisor};
    let (crew, surface, probe, held) = fixture(CrewWorkPhase::Working).await;
    probe.fail.store(false, Ordering::SeqCst);
    crew.set_turn_delivery_actuator(Arc::new(CrewTurnDeliveryActuator { crew: Arc::downgrade(&crew) })).await;
    let (governor, governor_crew) = held.admit_crewed("governor", "governor", "watch", "governor", "governor-session").await;
    let (_, bystander_crew) = held.admit_crewed("bystander", "reviewer", "watch", "reviewer", "bystander-session").await;
    let convoy = held.stall(|stalled| {
        stalled.rung = StallRung::Operator;
        stalled.supervision_exhausted = true;
        stalled.supervision_index = Some(2);
        stalled.supervisor = None;
    });

    // Delivery's rule: the escalated stall's turns reach the governor, and not the bystander.
    let projects = surface.listed::<flotilla_resources::Project>().listed("flotilla").await.expect("projects");
    let convoys = convoy_reads::listed(held.engine.reads().as_ref()).expect("convoys").convoys;
    let declarations = flotilla_store::CascadeDeclarations::load(&catalog(&surface), "flotilla").await.expect("declarations");
    let receivers = flotilla_messaging::MessageReceiverSnapshot::load(held.engine.reads().as_ref()).expect("receivers");
    let reaches = |seat: StallSupervisor| {
        crate::leaf_engine::supervises(&receivers, &declarations, "flotilla", &projects, &convoys, Some(&convoy), &seat).expect("ladder")
    };
    assert!(reaches(StallSupervisor { convoy: governor.clone(), vessel: "watch".into(), role: "governor".into() }));

    fn resume<'a>(convoy_name: &'a str, actor: &'a str) -> CrewSupervisionRequest<'a> {
        CrewSupervisionRequest {
            namespace: "flotilla",
            convoy_name,
            vessel: "work",
            role: "coder",
            operation: CrewSupervisionAction::Resume,
            message: "Carry on.",
            actor_crew_id: Some(actor),
            principal: None,
        }
    }
    for (actor, refusal) in
        [(bystander_crew.as_str(), "supervision does not reach the bystander"), ("unrelated-crew", "a crew with no seat")]
    {
        let error = crew.supervise(resume(&held.launch, actor), &catalog(&surface)).await.expect_err(refusal);
        assert!(error.contains("does not own this supervision rung"), "{refusal}: {error}");
    }
    let accepted = crew.supervise(resume(&held.launch, &governor_crew), &catalog(&surface)).await.expect("the governor's resume");
    assert_eq!(accepted, flotilla_protocol::CommandValue::Ok);
}

// d10's stuck long-runners: a peer's handoff to a stalled crew gives it work but no guidance, so
// its stall stays for its supervisors to answer.
#[tokio::test(start_paused = true)]
async fn a_peer_handoff_leaves_its_receivers_stall_for_guidance() {
    use flotilla_protocol::StallReason;
    let (crew, reads, probe, held) = shaped_fixture(CrewWorkPhase::Working, |snapshot| with_member(snapshot, "aide")).await;
    probe.fail.store(false, Ordering::SeqCst);
    let context =
        |role: &str| CrewCommandContext::builder().convoy(held.launch.clone()).vessel_ref(held.vessel.clone()).role(role.into()).build();
    crew.stall(&context("coder"), StallReason::Other, None, "a command kept failing".into()).await.expect("the coder stalls");
    let stall = |convoy: &ConvoyRead| convoy.notes.stalls.about(Some(("work", "coder"))).cloned();
    let stalled = stall(&held.convoy()).expect("the coder's stall");

    crew.handoff(&context("aide"), &format!("{}/work/coder", held.launch), "Done.", &catalog(&reads)).await.expect("the aide's handoff");
    let convoy = held.convoy();
    assert!(convoy.crew["work"]["coder"].task_assigned, "the handoff gives the coder its work");
    assert_eq!(stall(&convoy), Some(stalled), "a peer's turn is not guidance: the stall stays as it was");
    assert_eq!(convoy.crew["work"]["coder"].phase, CrewWorkPhase::Stalled);
}

// d10's 58 escalations left awaiting the governor: a stall the operator's resume ends withdraws
// its supervision's awaiting record, and so the supervision message the governor holds.
#[tokio::test(start_paused = true)]
async fn a_stall_resumed_by_the_operator_withdraws_its_escalation() {
    use flotilla_engine_messages::sweep::OpenMessages;
    use flotilla_protocol::CrewSupervisionAction;
    let (crew, reads, probe, held) = fixture(CrewWorkPhase::Working).await;
    probe.fail.store(false, Ordering::SeqCst);
    crew.set_turn_delivery_actuator(Arc::new(CrewTurnDeliveryActuator { crew: Arc::downgrade(&crew) })).await;
    held.admit_crewed("governor", "governor", "watch", "governor", "governor-session").await;
    let context = CrewCommandContext::builder().convoy(held.launch.clone()).vessel_ref(held.vessel.clone()).role("coder".into()).build();
    crew.stall(&context, StallReason::Other, None, "a command kept failing".into()).await.expect("the coder stalls");
    held.reconcile_stalls(&crew).await.expect("judge");
    let primitives = held.messages().primitives();
    let subject = primitives.roles("flotilla").await.expect("roles").stall_subject(&held.receiver("work", "coder")).expect("subject");
    assert!(primitives.awaiting().stalled(&subject).expect("read"), "the coder's supervision awaits a reply");
    let escalations = || async {
        let views = held.messages().views().await.expect("messages");
        views.into_iter().map(|read| read.object).filter(|message| message.spec.relation == MessageRelation::Supervisor).collect::<Vec<_>>()
    };
    let sent = escalations().await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(!sent[0].status.as_ref().is_some_and(|status| status.phase.is_terminal()), "{sent:?}");
    let mut open = OpenMessages::default();
    held.messages().sweep(&mut open).await.expect("sweep");

    let principal = PrincipalRef::implicit_for_namespace("flotilla");
    crew.supervise(
        CrewSupervisionRequest {
            namespace: "flotilla",
            convoy_name: &held.launch,
            vessel: "work",
            role: "coder",
            operation: CrewSupervisionAction::Resume,
            message: "Carry on.",
            actor_crew_id: None,
            principal: Some(&principal),
        },
        &catalog(&reads),
    )
    .await
    .expect("the operator's resume");
    held.reconcile_stalls(&crew).await.expect("judge");
    assert!(!primitives.awaiting().stalled(&subject).expect("read"), "the resumed stall's record is withdrawn");
    assert_eq!(held.messages().sweep(&mut open).await.expect("sweep").sender_withdrew, 1);
    let withdrawn = escalations().await;
    assert!(withdrawn[0].status.as_ref().is_some_and(|status| status.phase.is_terminal()), "the escalation is withdrawn: {withdrawn:?}");
}

// Behaviour: a stall outlives a restart from the moment its command returns, before any judge has
// seen it, with a supervising crew or with a person: the answer that is the first thing after the
// start is taken, and a judge that comes first finds the crew stalled.
#[tokio::test(start_paused = true)]
async fn a_stall_only_just_declared_outlives_a_restart() {
    use flotilla_protocol::CrewSupervisionAction;
    let governor = Crewed { name: "governor", role: "governor", work: "watch", member: "governor", session: "governor-session" };
    for (supervised, judged_first) in [(true, false), (true, true), (false, false), (false, true)] {
        let case = format!("supervised: {supervised}, judged first: {judged_first}");
        let prelude = if supervised { std::slice::from_ref(&governor) } else { &[] };
        let (crew, reads, probe, held) = prelude_fixture(CrewWorkPhase::Working, prelude, |_, _| {}).await;
        probe.fail.store(false, Ordering::SeqCst);
        crew.set_turn_delivery_actuator(Arc::new(CrewTurnDeliveryActuator { crew: Arc::downgrade(&crew) })).await;
        let context =
            CrewCommandContext::builder().convoy(held.launch.clone()).vessel_ref(held.vessel.clone()).role("coder".into()).build();
        crew.stall(&context, StallReason::Decision, None, "Which way?".into()).await.expect("the coder stalls");

        let crew = held.restarted(&probe).await;
        let stall = || held.convoy().notes.stalls.about(Some(("work", "coder"))).cloned();
        assert!(stall().is_none(), "{case}: a restarted home's notes are empty");
        if judged_first {
            held.reconcile_stalls(&crew).await.expect("judge");
            let stall = stall().unwrap_or_else(|| panic!("{case}: the stall is noted again"));
            assert_eq!(stall.supervisor.map(|supervisor| supervisor.role), supervised.then(|| "governor".to_owned()), "{case}");
            assert_eq!(held.convoy().crew["work"]["coder"].phase, CrewWorkPhase::Stalled, "{case}");
        }
        let principal = PrincipalRef::implicit_for_namespace("flotilla");
        let answer = CrewSupervisionRequest {
            namespace: "flotilla",
            convoy_name: &held.launch,
            vessel: "work",
            role: "coder",
            operation: CrewSupervisionAction::Resume,
            message: "Go left.",
            actor_crew_id: None,
            principal: Some(&principal),
        };
        let answered = crew.supervise(answer, &catalog(&reads)).await;
        assert_eq!(answered, Ok(flotilla_protocol::CommandValue::Ok), "{case}");
        held.reconcile_stalls(&crew).await.expect("judge");
        assert_eq!(stall(), None, "{case}: an answered stall does not come back");
    }
}

/// The crew's own delivery, but what `slow`'s crew sends waits until it is let go: a supervisor's
/// vessel that is slow to wake, or its home to answer.
struct SlowSend {
    delivery: CrewTurnDeliveryActuator,
    slow: String,
    sends: std::sync::atomic::AtomicUsize,
    sending: tokio::sync::Notify,
    let_go: tokio::sync::Semaphore,
}

impl SlowSend {
    fn by(crew: &Arc<CrewService>, launch: &str) -> Arc<Self> {
        Arc::new(Self {
            delivery: CrewTurnDeliveryActuator { crew: Arc::downgrade(crew) },
            slow: launch.to_owned(),
            sends: Default::default(),
            sending: Default::default(),
            let_go: tokio::sync::Semaphore::new(0),
        })
    }
}

#[async_trait]
impl TurnDeliveryActuator for SlowSend {
    async fn hold(&self, request: &CrewTurnIntent, act: &HoldAct, reason: &str) -> Result<(), String> {
        self.delivery.hold(request, act, reason).await
    }
    async fn deliver(&self, request: &CrewTurnIntent) -> Result<CrewTurnAdmission, String> {
        if matches!(&request.sender, crate::leaf_engine::Party::Seat { convoy, .. } if *convoy == self.slow) {
            self.sends.fetch_add(1, Ordering::SeqCst);
            self.sending.notify_one();
            let _let_go = self.let_go.acquire().await.expect("let go");
        }
        self.delivery.deliver(request).await
    }
}

// Behaviour: a supervisor slow to be told of one crew's stall holds up that crew's convoy alone. A
// resume, an answer, a stall and the judge's pass in other convoys finish meanwhile; and the crew
// that ran its command twice has its stall noted once and told once.
#[tokio::test(start_paused = true)]
async fn a_slow_send_holds_up_its_own_convoys_stalls_alone() {
    use flotilla_protocol::{CommandValue, CrewSupervisionAction};
    let crewed = |name, role, member, session| Crewed { name, role, work: "work", member, session };
    let prelude = [
        crewed("governor", "governor", "governor", "governor-session"),
        crewed("resumed", "resumed", "coder", "resumed-session"),
        crewed("answered", "answered", "coder", "answered-session"),
        crewed("stalling", "stalling", "coder", "stalling-session"),
        crewed("judged", "judged", "coder", "judged-session"),
    ];
    let (crew, reads, probe, held) = prelude_fixture(CrewWorkPhase::Working, &prelude, |_, _| {}).await;
    probe.fail.store(false, Ordering::SeqCst);
    let slow = SlowSend::by(&crew, &held.launch);
    crew.set_turn_delivery_actuator(slow.clone()).await;
    let [_, resumed, answered, stalling, judged] =
        held.prelude.iter().map(|(launch, _)| launch.clone()).collect::<Vec<_>>().try_into().expect("five launches");
    let stall = |launch: &str| stall_coder(&crew, &held, launch);
    let noted = |launch: &str| held.engine.view(launch).notes.stalls.about(Some(("work", "coder"))).cloned();
    stall(&answered).await.expect("the answered crew stalls");
    held.engine.patch(&judged, &untold("coder"));

    let waiting = tokio::spawn(stall(&held.launch));
    slow.sending.notified().await;
    let again = tokio::spawn(stall(&held.launch));
    assert_eq!(noted(&held.launch), None, "it is noted once it is told");

    let principal = PrincipalRef::implicit_for_namespace("flotilla");
    let answer = |launch| CrewSupervisionRequest {
        namespace: "flotilla",
        convoy_name: launch,
        vessel: "work",
        role: "coder",
        operation: CrewSupervisionAction::Resume,
        message: "Go left.",
        actor_crew_id: None,
        principal: Some(&principal),
    };
    let minute = std::time::Duration::from_secs(60);
    let meanwhile = "it does not wait for another convoy's send";
    let resume = crew.resume("flotilla", &resumed, "Carry on.", Some("work"), Some("coder"));
    tokio::time::timeout(minute, resume).await.expect(meanwhile).expect("the resume");
    let catalog = catalog(&reads);
    let ruled = tokio::time::timeout(minute, crew.supervise(answer(&answered), &catalog)).await.expect(meanwhile);
    assert_eq!(ruled, Ok(CommandValue::Ok));
    tokio::time::timeout(minute, stall(&stalling)).await.expect(meanwhile).expect("another crew stalls");
    tokio::time::timeout(minute, held.reconcile_stalls(&crew)).await.expect(meanwhile).expect("judge");
    let supervised = |launch: &str| noted(launch).map(|stall| stall.supervisor.is_some());
    assert_eq!([&answered, &stalling, &judged].map(|launch| supervised(launch)), [None, Some(true), Some(true)]);
    assert!(!waiting.is_finished() && !again.is_finished() && noted(&held.launch).is_none(), "the slow send still waits");

    slow.let_go.add_permits(1);
    for command in [waiting, again] {
        command.await.expect("the command ran").expect("the coder stalls");
    }
    held.reconcile_stalls(&crew).await.expect("judge");
    assert_eq!(supervised(&held.launch), Some(true));
    assert_eq!(slow.sends.load(Ordering::SeqCst), 1, "its supervisor is told once");
}

// Behaviour: the judge passes by a convoy whose crew is still being heard, and judges it as soon as
// that ends, though it ends with nothing noted: here the crew's work settled meanwhile.
#[tokio::test(start_paused = true)]
async fn the_judge_comes_back_to_a_convoy_whose_declaration_ended() {
    let governor = Crewed { name: "governor", role: "governor", work: "watch", member: "governor", session: "governor-session" };
    let (crew, _reads, probe, held) = prelude_fixture(CrewWorkPhase::Working, &[governor], |snapshot, _| {
        with_member(snapshot, "aide");
        snapshot.vessels[0].crew[0].promises = vec![flotilla_resources::TemplatePromise::decision_ledger("coder")];
    })
    .await;
    probe.fail.store(false, Ordering::SeqCst);
    let slow = SlowSend::by(&crew, &held.launch);
    crew.set_turn_delivery_actuator(slow.clone()).await;
    held.crew_session("aide", "aide-session");
    held.assign("work", "aide");
    let woken = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (names, mut wakes) = (Arc::clone(&woken), crew.leaf_subscriptions.reconciler_wakes("flotilla".into()));
    let judge = tokio::spawn(async move {
        while let Some(name) = futures::StreamExt::next(&mut wakes).await {
            names.lock().expect("woken").push(name.expect("the judge runs"));
        }
    });
    let context = CrewCommandContext::builder().convoy(held.launch.clone()).vessel_ref(held.vessel.clone()).role("coder".into()).build();
    let stalling = Arc::clone(&crew);
    let stalling = tokio::spawn(async move { stalling.stall(&context, StallReason::Decision, None, "Which way?".into()).await });
    slow.sending.notified().await;

    held.engine.keep(&held.launch, "work", "coder").await;
    held.engine.patch(&held.launch, &untold("aide"));
    let supervised = || held.convoy().notes.stalls.about(Some(("work", "aide"))).map(|stall| stall.supervisor.is_some());
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(supervised(), Some(false), "it is passed by while the declaration waits");
    assert!(woken.lock().expect("woken").is_empty());

    slow.let_go.add_permits(2);
    stalling.await.expect("the command ran").expect("the coder's command");
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(woken.lock().expect("woken").as_slice(), std::slice::from_ref(&held.launch), "the declaration's end wakes the judge");
    assert_eq!(supervised(), Some(true), "the judge has told the aide's stall");
    assert!(held.convoy().notes.stalls.about(Some(("work", "coder"))).is_none(), "settled work owes no answer");
    judge.abort();
}

// Behaviour: a pass waiting on one convoy's send does not judge the others from what it read before
// it: what a crew declares meanwhile, in place of an earlier stall, stands.
#[tokio::test(start_paused = true)]
async fn a_stall_declared_during_a_slow_pass_stands() {
    let crewed = |name, member, session| Crewed { name, role: name, work: "work", member, session };
    let prelude = [
        crewed("governor", "governor", "governor-session"),
        crewed("one", "coder", "one-session"),
        crewed("two", "coder", "two-session"),
        crewed("three", "coder", "three-session"),
        crewed("four", "coder", "four-session"),
        crewed("five", "coder", "five-session"),
    ];
    let (crew, _reads, probe, held) = prelude_fixture(CrewWorkPhase::Working, &prelude, |_, _| {}).await;
    probe.fail.store(false, Ordering::SeqCst);
    let slow = SlowSend::by(&crew, &held.launch);
    crew.set_turn_delivery_actuator(slow.clone()).await;
    let others: Vec<_> = held.prelude[1..].iter().map(|(launch, _)| launch.clone()).collect();
    for launch in others.iter().chain([&held.launch]) {
        held.engine.patch(launch, &untold("coder"));
    }
    let judging = Arc::clone(&crew);
    let pass = tokio::spawn(async move { judging.reconcile_crew_stalls_once("flotilla").await });
    slow.sending.notified().await;
    // Each stall is named by when it began.
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    for launch in &others {
        stall_coder(&crew, &held, launch).await.expect("another crew stalls");
    }
    slow.let_go.add_permits(1);
    pass.await.expect("the pass ran").expect("judge");
    for launch in &others {
        let stall = held.engine.view(launch).notes.stalls.about(Some(("work", "coder"))).cloned().expect("its stall");
        assert_eq!(stall.evidence, "Which way?", "{launch}");
    }
}

/// The coder of convoy `launch` runs `crew stall` with a question.
fn stall_coder(
    crew: &Arc<CrewService>,
    held: &Held,
    launch: &str,
) -> impl std::future::Future<Output = Result<(), String>> + Send + 'static {
    let vessels = flotilla_resources::vessel_reads::of_convoy(held.engine.reads().as_ref(), launch).expect("vessels");
    let context =
        CrewCommandContext::builder().convoy(launch.to_owned()).vessel_ref(vessels[0].name().to_owned()).role("coder".into()).build();
    let crew = Arc::clone(crew);
    async move { crew.stall(&context, StallReason::Decision, None, "Which way?".into()).await }
}

/// The stall `role` of `work` declared, noted with nobody told.
fn untold(role: &str) -> NotePatch {
    NotePatch::StallCrew {
        vessel: "work".into(),
        role: role.into(),
        at: flotilla_resources::clock::now(),
        reason: StallReason::Decision,
        proposed_disposition: None,
        message: "Told to nobody yet.".into(),
    }
}

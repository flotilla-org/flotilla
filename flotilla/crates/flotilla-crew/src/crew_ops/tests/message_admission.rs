use crate::crew_ops::MessageAttribution;
use flotilla_resources::ResumeIntent;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_protocol::ResourceRef;
use flotilla_resources::terminal_records::TerminalRecords as _;
use flotilla_resources::{
    Convoy as ResourceConvoy, ConvoyStatusPatch, CrewWorkPhase, TerminalAttentionState, TerminalSession as ResourceTerminalSession,
    TerminalSessionPhase as ResourceTerminalSessionPhase,
};
use flotilla_store::note_convoy;

use super::{fixture, StagingProbe};
use crate::ports::WorkCredentialReconciler;

#[tokio::test(start_paused = true)]
async fn turn_admission_returns_the_canonical_suppressed_message() {
    use flotilla_resources::Message;

    use crate::leaf_engine::{CrewTurnIntent, Party};
    let (crew, surface, probe, held) = fixture(CrewWorkPhase::Working).await;
    probe.fail.store(false, Ordering::SeqCst);
    let request = CrewTurnIntent::builder()
        .namespace("flotilla".into())
        .convoy(held.launch.clone())
        .source("first".into())
        .vessel("work".into())
        .role("coder".into())
        .brief("reply to this subject".into())
        .subject_revision("revision".into())
        .sender(Party::fleet("turn-rules"))
        .references(vec![super::convoy_subject(&held.launch, "revision")])
        .expectation(flotilla_messaging::IntentExpectation::Reply)
        .build();
    let first = crew.deliver_turn(&request).await.expect("first admission");
    let coder = flotilla_resources::crew_role_address("flotilla", &held.launch, "work", "coder");
    held.messages().deliver_turn(&coder, &first.message.name, "session").await;
    let before = held.convoy().await.status;
    let staging_calls = probe.calls.load(Ordering::SeqCst);
    let mut successor = request.clone();
    successor.source = "second".into();
    successor.brief = "duplicate turn".into();
    let suppressed = crew.deliver_turn(&successor).await.expect("suppression admission");
    assert!(first.new_turn);
    assert!(!suppressed.new_turn);
    assert_eq!(suppressed.message, first.message);
    assert_eq!(held.convoy().await.status, before, "suppression must not reopen workflow state for an absent new turn");
    assert_eq!(probe.calls.load(Ordering::SeqCst), staging_calls);
    assert_eq!(surface.listed::<Message>().local("flotilla").await.expect("inbox").len(), 1);
}

// A queued follow-up continues workflow only after Message acceptance evidence;
// the authority watch consumes its reference without creating another input.
#[tokio::test(start_paused = true)]
async fn follow_up_reference_releases_from_message_evidence() {
    use flotilla_resources::Message;
    let (crew, surface, _probe, held) = fixture(CrewWorkPhase::Working).await;
    crew.resume("flotilla", &held.launch, "continue after this turn", Some("work"), Some("coder")).await.unwrap();
    let coder = || async { held.convoy().await.status.unwrap().crew_work["work"]["coder"].clone() };
    let pending = coder().await.pending_follow_up.unwrap();
    crew.reconcile_pending_supervisor_turns_once("flotilla").await.unwrap();
    assert_eq!(coder().await.pending_follow_up.as_ref(), Some(&pending));
    let receiver = flotilla_resources::crew_role_address("flotilla", &held.launch, "work", "coder");
    held.messages().deliver_turn(&receiver, &pending.name, "session").await;
    crew.reconcile_pending_supervisor_turns_once("flotilla").await.unwrap();
    let state = coder().await;
    assert!(state.pending_follow_up.is_none());
    assert_eq!(state.resume_brief_id.as_deref(), Some(pending.name.as_str()));
    // The crew's current brief is the Message its resume names.
    let messages = surface.listed::<Message>().local("flotilla").await.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!((messages[0].metadata.name.as_str(), messages[0].spec.body.as_str()), (pending.name.as_str(), "continue after this turn"));
}

/// The Message rows loaded and converted while one turn about the convoy is delivered to a coder
/// whose inbox holds `count` open messages about nothing.
async fn read_by_one_turn(count: usize) -> (u64, u64) {
    use flotilla_messaging::Intent;
    use flotilla_resources::MessageRelation;

    use crate::leaf_engine::CrewTurnIntent;
    let (crew, _reads, probe, held) = fixture(CrewWorkPhase::Working).await;
    probe.fail.store(false, Ordering::SeqCst);
    let primitives = held.messages().primitives();
    let coder = flotilla_resources::convoy::engine::role_inbox(&held.receiver("work", "coder")).expect("the coder's inbox");
    for index in 0..count {
        let intent = Intent::new(
            flotilla_engine_messages_testkit::party("system:turn-rules"),
            coder.clone(),
            MessageRelation::System,
            format!("open {index}"),
        );
        primitives.admit(&format!("open-{index}"), &intent).await.expect("admit an open message");
    }
    let request = CrewTurnIntent::builder()
        .namespace("flotilla".into())
        .convoy(held.launch.clone())
        .source("measured".into())
        .vessel("work".into())
        .role("coder".into())
        .brief("about the convoy".into())
        .subject_revision("revision".into())
        .sender(crate::leaf_engine::Party::fleet("turn-rules"))
        .references(vec![super::convoy_subject(&held.launch, "revision")])
        .build();
    let (admission, reads) = flotilla_store::load_metrics::measure(crew.deliver_turn(&request)).await;
    assert!(admission.expect("deliver the turn").new_turn, "nothing open supersedes the turn");
    reads.get("Message").map_or((0, 0), |counts| (counts.rows, counts.converted))
}

// Behaviour: delivering a turn reads the coder's open messages as the engine holds them to find
// one the turn supersedes, converting none to the old shape.
#[tokio::test(start_paused = true)]
async fn a_turn_finds_what_it_supersedes_without_converting_open_messages() {
    let (small, large) = (read_by_one_turn(5).await, read_by_one_turn(60).await);
    assert_eq!((small.1, large.1), (0, 0), "no open message is converted: {small:?} {large:?}");
    assert_eq!(large.0 - small.0, 55, "each open message is loaded once: {small:?} {large:?}");
}

/// The Message rows loaded and converted while follow-ups delivered to `count` other convoys'
/// coders continue their work.
async fn read_by_follow_ups(count: usize) -> (u64, u64) {
    use flotilla_messaging::Intent;
    use flotilla_resources::MessageRelation;
    let (crew, _reads, _probe, held) = fixture(CrewWorkPhase::Working).await;
    // A role holds one live convoy, so each follow-up's convoy is of a role of its own.
    let spec = |index: usize| flotilla_resources::ConvoySpec { role: format!("other-{index}"), ..super::crew_spec() };
    let primitives = held.messages().primitives();
    let mut followed = Vec::new();
    for index in 0..count {
        let launch =
            held.engine.admit(&format!("other-{index}"), spec(index), flotilla_engine_convoys_testkit::single_agent("coder")).await;
        let receiver = flotilla_resources::crew_role_address("flotilla", &launch, "work", "coder");
        let name = format!("follow-up-{index}");
        // The operator sends as the operator role of the crew's project.
        let mut intent = Intent::new(
            flotilla_engine_messages_testkit::party("project:flotilla/role:operator"),
            flotilla_resources::convoy::engine::role_inbox(&receiver).expect("the coder's inbox"),
            MessageRelation::Supervisor,
            format!("continue {index}"),
        );
        intent.principal = Some("operator".into());
        primitives.admit(&name, &intent).await.expect("admit the follow-up");
        held.messages().deliver_turn(&receiver, &name, "session").await;
        let mut status = held.engine.view(&launch).await.status.unwrap_or_default();
        let coder = flotilla_resources::CrewWorkState::builder()
            .phase(CrewWorkPhase::Working)
            .pending_follow_up(ResourceRef::new("flotilla.work/v1", "Message", "flotilla", &name))
            .build();
        status.crew_work.entry("work".into()).or_default().insert("coder".into(), coder);
        flotilla_resources::convoy::engine::set_notes(&held.engine.path(), &launch, &status);
        followed.push((launch, name));
    }
    let (reconciled, reads) = flotilla_store::load_metrics::measure(crew.reconcile_pending_supervisor_turns_once("flotilla")).await;
    reconciled.expect("reconcile");
    for (launch, name) in &followed {
        let coder = held.engine.view(launch).await.status.expect("status").crew_work["work"]["coder"].clone();
        assert!(coder.pending_follow_up.is_none(), "{launch}'s follow-up is consumed");
        assert_eq!(coder.resume_brief_id.as_deref(), Some(name.as_str()), "{launch}'s work continues from its follow-up");
    }
    reads.get("Message").map_or((0, 0), |counts| (counts.rows, counts.converted))
}

// Behaviour: continuing delivered follow-ups loads each once, converting none to the old shape.
#[tokio::test(start_paused = true)]
async fn follow_ups_are_read_once_each_without_converting_them() {
    assert_eq!(read_by_follow_ups(5).await, (5, 0), "five follow-ups");
    assert_eq!(read_by_follow_ups(60).await, (60, 0), "sixty follow-ups");
}

// Receiver admission can suppress a turn before its Message has replicated to
// the producer. The acknowledgement must restore speculative workflow activation.
#[tokio::test(start_paused = true)]
async fn remote_suppression_restores_workflow_before_replication() {
    use flotilla_engine_messages_testkit::EngineMessagesHome;
    use flotilla_messaging::{Intent, IntentExpectation};
    use flotilla_resources::MessageRelation;

    use crate::leaf_engine::{CrewTurnIntent, ResourceIntentPublisher};
    // Boundary stand-in for the ordinary cross-host resource mutation endpoint: the receiver home
    // admits, and reports itself as the admitting home.
    struct ReceiverPublisher(EngineMessagesHome);
    #[async_trait]
    impl ResourceIntentPublisher for ReceiverPublisher {
        async fn publish(self: Arc<Self>, namespace: &str, document: serde_json::Value) -> Result<ResourceRef, String> {
            Ok(self.publish_admitted(namespace, document).await?.0)
        }
        async fn publish_admitted(
            self: Arc<Self>,
            namespace: &str,
            document: serde_json::Value,
        ) -> Result<(ResourceRef, Option<String>), String> {
            assert_eq!(document["kind"], "Message");
            let intent: flotilla_messaging::Intent = serde_json::from_value(document["spec"].clone()).unwrap();
            let name = document["metadata"]["name"].as_str().unwrap();
            let admitted = self.0.primitives().admit(name, &intent).await.map_err(|error| error.to_string())?;
            Ok((ResourceRef::new("flotilla.work/v1", "Message", namespace, admitted.record), Some(admitted.home)))
        }
    }
    let (crew, surface, probe, held) = fixture(CrewWorkPhase::Done).await;
    probe.fail.store(false, Ordering::SeqCst);
    // The receiver home keeps its own Message store; it reads the same declarations.
    let inbox = EngineMessagesHome::open_reading("remote", "flotilla", &surface, Arc::clone(held.engine.convoys().reads()));
    let mut existing = Intent::new(
        flotilla_engine_messages_testkit::party("system:turn-rules"),
        flotilla_resources::convoy::engine::role_inbox(&held.receiver("work", "coder")).expect("the coder's inbox"),
        MessageRelation::System,
        "prior open request",
    );
    existing.references = vec![super::convoy_subject(&held.launch, "revision")];
    existing.expectation = IntentExpectation::Reply;
    inbox.primitives().admit("canonical", &existing).await.unwrap();
    inbox.deliver_turn(&held.receiver("work", "coder"), "canonical", "session").await;
    let publisher = Arc::new(ReceiverPublisher(inbox));
    let publisher_port: Arc<dyn ResourceIntentPublisher> = publisher.clone();
    crew.set_resource_intent_publisher(Arc::downgrade(&publisher_port));
    let before = held.convoy().await.status;
    let request = CrewTurnIntent::builder()
        .namespace("flotilla".into())
        .convoy(held.launch.clone())
        .source("second".into())
        .vessel("work".into())
        .role("coder".into())
        .brief("duplicate request".into())
        .subject_revision("revision".into())
        .sender(crate::leaf_engine::Party::fleet("turn-rules"))
        .references(vec![super::convoy_subject(&held.launch, "revision")])
        .expectation(flotilla_messaging::IntentExpectation::Reply)
        .build();
    let admission = crew.deliver_turn(&request).await.unwrap();
    assert!(!admission.new_turn);
    assert_eq!(admission.message.name, "canonical");
    assert_eq!(held.convoy().await.status, before);
    assert_eq!(publisher.0.views().await.unwrap().len(), 1);
    assert!(held.messages().views().await.unwrap().is_empty());
    // The sender awaits the message that answered for its turn, at the home that holds it.
    let primitives = held.messages().primitives();
    let sender = primitives.inbox_for("flotilla", "system:turn-rules").await.unwrap();
    let awaited: Vec<_> =
        primitives.awaiting().open_from(&sender).unwrap().into_iter().map(|record| record.spec().message.clone()).collect();
    assert_eq!(awaited.len(), 1, "{awaited:?}");
    assert!(awaited[0].name.ends_with("canonical") && awaited[0].home == "remote", "{awaited:?}");
}

// Failed durable admission must not reopen settled work: a receiver collision, a different intent
// already admitted under the turn's name, through the real crew service.
#[tokio::test(start_paused = true)]
async fn turn_admission_errors_restore_the_owned_activation() {
    use crate::leaf_engine::CrewTurnIntent;
    struct AdmissionCollision {
        probe: Arc<StagingProbe>,
        primitives: Arc<flotilla_engine_messages::MessagePrimitives>,
        receiver: String,
    }
    #[async_trait]
    impl WorkCredentialReconciler for AdmissionCollision {
        async fn reconcile(&self, namespace: &str, environment: &str) -> Result<(), String> {
            self.probe.reconcile(namespace, environment).await?;
            let receiver = self.receiver.as_str();
            // The turn's name: its producer key, from the turn-rules role to the coder's inbox.
            let inbox = self.primitives.inbox_for(namespace, receiver).await?;
            let turn_rules = self.primitives.inbox_for(namespace, "system:turn-rules").await?;
            let name = flotilla_resources::message_record_name(inbox.as_str(), turn_rules.as_str(), "turn-delivery:failure:failure-head");
            // Another producer's intent, sent as turn-rules, under the same name.
            let spec = flotilla_messaging::Intent::new(turn_rules, inbox, flotilla_resources::MessageRelation::System, "concurrent intent");
            self.primitives.admit(&name, &spec).await.map_err(|error| error.to_string())?;
            Ok(())
        }
    }
    let (crew, _reads, probe, held) = fixture(CrewWorkPhase::Done).await;
    probe.fail.store(false, Ordering::SeqCst);
    *crew.work_credential_reconciler.write().await = Some(Arc::new(AdmissionCollision {
        probe: probe.clone(),
        primitives: Arc::clone(held.messages().primitives()),
        receiver: held.receiver("work", "coder"),
    }));
    let before = held.convoy().await.status;
    let request = CrewTurnIntent::builder()
        .namespace("flotilla".into())
        .convoy(held.launch.clone())
        .source("failure".into())
        .vessel("work".into())
        .role("coder".into())
        .subject_revision("failure-head".into())
        .brief("continue".into())
        .sender(crate::leaf_engine::Party::fleet("turn-rules"))
        .build();
    let error = crew.deliver_turn(&request).await.expect_err("durable admission fails");
    assert!(error.contains("different intent"), "{error}");
    assert!(probe.calls.load(Ordering::SeqCst) > 0, "exercise activation before admission");
    assert_eq!(held.convoy().await.status, before, "after failed admission");
    let records = held.messages().views().await.expect("receiver inbox");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].object.spec.body, "concurrent intent");
}

#[tokio::test(start_paused = true)]
async fn resume_and_withdraw_wait_for_follow_up_replication() {
    for withdraw in [false, true] {
        let (crew, surface, _, held) = fixture(CrewWorkPhase::Done).await;
        let convoys = surface.keyed::<ResourceConvoy>();
        note_convoy(
            &held.engine.path(),
            &*convoys,
            "flotilla",
            &held.launch,
            &ConvoyStatusPatch::QueueMessageFollowUp {
                vessel: "work".into(),
                role: "coder".into(),
                message: Some(ResourceRef::new("flotilla.work/v1", "Message", "flotilla", "not-replicated")),
            },
        )
        .await
        .expect("pending continuation");
        let before = held.convoy().await.status;
        let error = if withdraw {
            crew.withdraw_pending_brief("flotilla", &held.launch).await.expect_err("withdraw awaits replication")
        } else {
            crew.convoy_resume_with_sender_internal(
                "flotilla",
                &held.launch,
                "replacement",
                (None, None),
                MessageAttribution::operator(None),
                ResumeIntent::Reopen,
            )
            .await
            .expect_err("resume awaits replication")
        };
        assert!(error.contains("follow-up Message awaits replication"), "{error}");
        assert_eq!(held.convoy().await.status, before, "unchanged workflow");
        assert!(surface.listed::<flotilla_resources::Message>().local("flotilla").await.expect("inbox").is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn fresh_idle_admission_keeps_delivery_evidence_receiver_owned() {
    for unconfirmed in [false, true] {
        let (crew, surface, probe, held) = fixture(CrewWorkPhase::Working).await;
        probe.fail.store(false, Ordering::SeqCst);
        // The session's home observes it freshly idle, holding a typed turn unconfirmed or not.
        let now = flotilla_resources::clock::now();
        held.engine.fixture().terminals.terminals.observations().update(&held.session, |observation| {
            observation.attention = Some(flotilla_resources::TerminalAttention {
                state: TerminalAttentionState::Idle,
                as_of: now,
                source: flotilla_resources::TerminalAttentionSource::Screen,
            });
            observation.delivery_unconfirmed_since = unconfirmed.then_some(now);
        });
        let sessions = surface.keyed::<ResourceTerminalSession>();
        let status = sessions.get("flotilla", "session").await.expect("freshly idle session").status;
        assert_eq!(status.as_ref().map(|status| status.phase), Some(ResourceTerminalSessionPhase::Running));
        crew.resume("flotilla", &held.launch, "next admitted brief", None, None).await.expect("admit at idle boundary");
        assert_eq!(sessions.get("flotilla", "session").await.expect("unchanged receiver evidence").status, status);
        let records = surface.listed::<flotilla_resources::Message>().local("flotilla").await.expect("inbox");
        assert_eq!(records.len(), 1);
        assert!(records[0].status.as_ref().expect("admission status").resolved_receiver.is_none());
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1, "workflow resumes but does not deliver");
    }
}

// A live capability source is queried on every orientation, and changes create
// superseding system Messages without delivering duplicate launch observations.

// A repeated resume finishes its first send: a message admitted to a working crew member whose
// follow-up was never noted is noted, so its delivery still reopens the work.
#[tokio::test(start_paused = true)]
async fn a_repeated_resume_notes_the_follow_up_its_first_send_left() {
    let (crew, _surface, _probe, held) = fixture(CrewWorkPhase::Working).await;
    let attribution = MessageAttribution { invocation: Some("invocation-1".into()), ..MessageAttribution::operator(None) };
    let selected = crew.resume_selection("flotilla", &held.launch, (None, None)).await.expect("one crew member");
    let intent = crew.supervisor_intent("flotilla", &selected, &held.launch, attribution.clone(), "continue").await.expect("intent");
    let message = super::super::intent_record_name(&intent, &attribution.resume_key());
    crew.publish_message_intent("flotilla", &message, &intent).await.expect("first send admitted");
    let repeat = crew
        .convoy_resume_with_sender_internal("flotilla", &held.launch, "continue", (None, None), attribution, ResumeIntent::Reopen)
        .await
        .expect("repeat");
    assert_eq!(repeat, super::super::ConvoyResumeOutcome::Repeated);
    let coder = held.convoy().await.status.unwrap().crew_work["work"]["coder"].clone();
    assert_eq!(coder.pending_follow_up.map(|reference| reference.name), Some(message));
}

// A late repeat changes nothing once its message no longer owes a follow-up: a delivered message
// is not noted to reopen the work again, and a later sender's queued follow-up stays.
#[tokio::test(start_paused = true)]
async fn a_late_repeated_resume_leaves_the_follow_ups_after_it() {
    for delivered in [true, false] {
        let (crew, _surface, _probe, held) = fixture(CrewWorkPhase::Working).await;
        let coder = || async { held.convoy().await.status.unwrap().crew_work["work"]["coder"].clone() };
        let first = MessageAttribution { invocation: Some("invocation-a".into()), ..MessageAttribution::operator(None) };
        let selected = crew.resume_selection("flotilla", &held.launch, (None, None)).await.expect("one crew member");
        let intent = crew.supervisor_intent("flotilla", &selected, &held.launch, first.clone(), "first").await.expect("intent");
        let message = super::super::intent_record_name(&intent, &first.resume_key());
        crew.publish_message_intent("flotilla", &message, &intent).await.expect("first send admitted");
        let later = if delivered {
            let receiver = flotilla_resources::crew_role_address("flotilla", &held.launch, "work", "coder");
            held.messages().deliver_turn(&receiver, &message, "session").await;
            None
        } else {
            let other = MessageAttribution {
                sender: "fleet:turn-rules".into(),
                party: crate::leaf_engine::Party::fleet("turn-rules"),
                ..MessageAttribution::operator(None)
            };
            crew.convoy_resume_with_sender_internal("flotilla", &held.launch, "second", (None, None), other, ResumeIntent::Reopen)
                .await
                .expect("second resume queued");
            Some(coder().await.pending_follow_up.expect("the second resume's follow-up"))
        };
        crew.convoy_resume_with_sender_internal("flotilla", &held.launch, "first", (None, None), first, ResumeIntent::Reopen)
            .await
            .expect("repeat");
        assert_eq!(coder().await.pending_follow_up, later, "delivered: {delivered}");
    }
}

//! A reference to a crew seat is spelled as the session holding it (#3108), read through the
//! engine's convoy, vessel and terminal records: the convoy's snapshot names the seat's work, the
//! work's newest vessel launch at each home names its sessions, wherever the vessel is homed.

use std::sync::Arc;

use flotilla_address::{Address, Kind, Revision};
use flotilla_engine_convoys_testkit::{convoy, single_agent, EngineConvoysHome};
use flotilla_engine_messages_testkit::{designate_fleet, intent, EngineMessagesHome};
use flotilla_messaging::IntentReference;
use flotilla_protocol::ResourceRef;
use flotilla_provisioning_testkit::{EngineFixture, OtherHome, TerminalsFixture};
use flotilla_resources::{vessel_records::VesselLaunchRequest, ConvoySpec, MessageReference, MessageRelation};
use flotilla_store::ResourceBackend;
use flotilla_store_memory::InMemoryBackend;

const NAMESPACE: &str = "flotilla";

/// A home holding convoy `crew`, whose coder's vessel and session are launched at `home`'s own
/// store, or at a third home whose log arrives here, beside `others` other convoys' vessels at
/// each home.
struct Seated {
    messages: EngineMessagesHome,
    here: EngineFixture,
    inbox: Address,
    session: String,
    _convoys: EngineConvoysHome,
    _stores: (OtherHome, OtherHome),
    _placed: EngineFixture,
}

async fn seated(at_third: bool, others: usize) -> Seated {
    let store = OtherHome::open("home");
    let third = OtherHome::open("third");
    let here = EngineFixture::over_service(store.service());
    let placed = EngineFixture::over_service(third.service());
    let backend = ResourceBackend::new(InMemoryBackend::default());
    designate_fleet(&backend, NAMESPACE).await;
    let convoys =
        EngineConvoysHome::over(store.service(), NAMESPACE, &backend, Arc::new(flotilla_store_testkit::PausedClock::start()), here.reads());
    let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(NAMESPACE.into()).build();
    let crew = convoys.launch(convoy(NAMESPACE, "crew", spec, single_agent("coder"))).await;
    let (fixture, host) = if at_third { (&placed, "third") } else { (&here, "home") };
    let vessel = fixture.vessels.request_for(&VesselLaunchRequest {
        convoy: crew.clone(),
        convoy_home: store.home().into(),
        work: "work".into(),
        host: host.into(),
    });
    let launch = fixture.terminals.request(&TerminalsFixture::agent(&vessel, "coder", "env"));
    let session = fixture.terminals.record(&launch).session_name().to_owned();
    for other in 0..others {
        for (fixture, host) in [(&placed, "third"), (&here, "home")] {
            fixture.vessels.request_for(&VesselLaunchRequest {
                convoy: format!("other-{other}"),
                convoy_home: store.home().into(),
                work: "work".into(),
                host: host.into(),
            });
        }
    }
    third.replicate_to(store.service());
    let messages = EngineMessagesHome::over(Arc::clone(store.service()), NAMESPACE, &backend);
    messages.primitives().install_lifecycle_reads(Arc::clone(convoys.reads())).expect("lifecycle reads");
    let inbox = Address::project(NAMESPACE)
        .and_then(|project| project.child(Kind::Convoy, &crew))
        .and_then(|convoy| convoy.child(Kind::Role, "coder"))
        .expect("the coder's inbox");
    Seated { messages, here, inbox, session, _convoys: convoys, _stores: (store, third), _placed: placed }
}

impl Seated {
    /// Admits a message to the coder whose references name the coder's own seat, `subject` marking
    /// it the subject, and reads its view.
    async fn view_naming_the_seat(&self, subject: bool) -> flotilla_resources::MessageSpec {
        let primitives = self.messages.primitives();
        let mut card = intent("system:capabilities", &self.inbox.to_string(), MessageRelation::System, "## Your capabilities\n");
        let revision = Revision::new("capabilities@7".to_owned()).expect("revision");
        card.references = vec![if subject {
            IntentReference::subject(self.inbox.clone(), revision)
        } else {
            IntentReference::new(self.inbox.clone(), revision)
        }];
        primitives.admit("card", &card).await.expect("the card is admitted");
        let view = primitives.read_view(NAMESPACE, "card", self.inbox.clone()).await.expect("view").expect("the card's view");
        view.object.spec
    }

    fn seat(&self) -> MessageReference {
        MessageReference::ControlRecord {
            resource: ResourceRef::new("flotilla.work/v1", "TerminalSession", NAMESPACE, &self.session),
            revision: "capabilities@7".into(),
        }
    }
}

// Behaviour: a capability card about a crew session's seat is spelled with the session holding
// the seat as its subject.
#[tokio::test(start_paused = true)]
async fn a_capability_card_is_about_its_sessions_seat() {
    let seated = seated(false, 0).await;
    let spec = seated.view_naming_the_seat(true).await;
    assert_eq!(spec.subject, Some(seated.seat()));
}

// Behaviour: a seat whose vessel is homed at a third home is spelled as its session, read there
// as that home's log arrives here.
#[tokio::test(start_paused = true)]
async fn a_seat_whose_vessel_is_homed_at_a_third_home_is_spelled() {
    let seated = seated(true, 0).await;
    let spec = seated.view_naming_the_seat(false).await;
    assert_eq!(spec.references, vec![seated.seat()]);
}

// Read cost: spelling the seat reads its vessel's launches by key, whatever the number of other
// convoys' vessels at the homes.
#[tokio::test(start_paused = true)]
async fn a_seats_vessel_reads_do_not_grow_with_other_convoys() {
    let mut reads = Vec::new();
    for others in [0, 32] {
        let seated = seated(true, others).await;
        // The held joins fill at their first read, as a running daemon's already have.
        seated.view_naming_the_seat(false).await;
        let before = seated.here.vessels.vessels.launches_read();
        let primitives = seated.messages.primitives();
        primitives.read_view(NAMESPACE, "card", seated.inbox.clone()).await.expect("view").expect("the card's view");
        reads.push(seated.here.vessels.vessels.launches_read() - before);
    }
    assert_eq!(reads[0], reads[1], "the reads do not grow with the other convoys' vessels: {reads:?}");
}

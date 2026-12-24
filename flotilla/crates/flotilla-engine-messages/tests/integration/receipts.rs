//! What a home that catches up from a snapshot knows of who received a message.

use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_engine_messages_testkit::{agent_session_request, designate_fleet, intent};
use flotilla_resources::MessageRelation;
use flotilla_schema::Timestamp;
use flotilla_state_machines::{machines::message::MessageRef, Transport};

const NAMESPACE: &str = "flotilla";
const RECEIVER: &str = "flotilla/convoy/work/coder";

// Behaviour: a message its own home still shows as pending, of two a session there has a receipt
// for one: a home given both by snapshot knows which was received, and would type the other alone.
#[tokio::test(start_paused = true)]
async fn a_snapshot_tells_which_messages_still_pending_at_their_own_home_were_received() {
    let (alpha, beta) = (EngineHome::open_in("alpha", NAMESPACE), EngineHome::open_in("beta", NAMESPACE));
    designate_fleet(beta.reads(), NAMESPACE).await;
    let sender = beta.messages.primitives();
    let session = sender.register("coder#1", agent_session_request(), Timestamp(0)).await.expect("session");
    let inbox = sender.inbox_for(NAMESPACE, RECEIVER).await.expect("inbox");
    let mut messages = Vec::new();
    for record in ["received", "waiting"] {
        sender.admit(record, &intent("flotilla/checks", RECEIVER, MessageRelation::System, record)).await.expect("admitted");
        let (name, home) = sender.locate_in(&inbox, record).expect("locate").expect("admitted");
        messages.push(MessageRef::new(name, home));
    }
    sender.receive(&session, &messages[0], Transport::Turn).await.expect("received");

    beta.replicate_to(&alpha);

    let unreceived = messages.iter().map(|message| alpha.messages.primitives().unreceived(message).expect("receipts"));
    assert_eq!(unreceived.collect::<Vec<_>>(), [false, true]);
}

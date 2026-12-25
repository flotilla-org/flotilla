//! A message another home held and deleted is not located here: its identity outlasts its record, so a
//! lookup must read the message at its home rather than take the identity as held.

use flotilla_address::Address;
use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_engine_messages_testkit::designate_fleet;
use flotilla_schema::{Identity, Kind};
use flotilla_state_machines::{machines::message::Message, Resource};

const NAMESPACE: &str = "flotilla";

#[tokio::test]
async fn a_deleted_messages_identity_is_not_a_held_message() {
    let home = EngineHome::open_in("home-a", NAMESPACE);
    designate_fleet(home.reads(), NAMESPACE).await;
    let inbox: Address = "project:flotilla/role:coder".parse().expect("inbox");
    let id = Address::message(&inbox, "request").expect("message address").as_str().to_owned();
    // Home A follows home B and holds the identity of a message deleted there.
    home.service()
        .with_store(|store| {
            let mut write = store.write()?;
            write.reset_replica("home-b")?;
            write.restore_identity(&Identity { kind: <Resource<Message> as Kind>::CODE, name: id.clone(), home: "home-b".into() }, 2)?;
            write.finish_snapshot("home-b", 2)?;
            write.commit()
        })
        .expect("the copy");
    assert!(home.service().homes().contains(&"home-b".to_owned()), "home A follows home B");

    let primitives = home.messages.primitives();
    assert_eq!(primitives.locate_in(&inbox, "request").expect("exact"), None, "a deleted message found by its identity is not held");
}

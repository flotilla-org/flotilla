//! A message's framing names the records it is about, each read through the engine's port for its
//! kind by key or through an index.

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_resources::{Convoy, ResourceObject};

// Behaviour: a message about a commit names the repository the commit is in, the declared
// repository whose address is the commit's repository, found among the repositories on its forge.
#[tokio::test(start_paused = true)]
async fn a_message_about_a_commit_names_its_repository() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet
        .wait("a stalled crew", |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.name == name && convoy.status.as_ref().is_some_and(|status| status.stalled.is_some())
        })
        .await;
    let forge = catalog::forge(&fleet.get::<flotilla_resources::Forge>(catalog::DUMMY_FORGE_ID).await.expect("dummy forge").spec.https_url);
    let repository = catalog::repository(&forge).expect("the dummy repository").key().0;
    let project = flotilla_address::Address::project("fleet").expect("the fleet project");
    let inbox = flotilla_resources::convoy::engine::seat_address(&project, &name, "coder").expect("the coder's seat");
    let commit = flotilla_resources::address::repository_address(&catalog::repository_url(&forge), std::slice::from_ref(&forge))
        .and_then(|repository| {
            repository.child(flotilla_address::Kind::Commit, "0123456789abcdef0123456789abcdef01234567").map_err(|error| error.to_string())
        })
        .expect("the commit's address")
        .to_string();
    let document = serde_json::json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "Message",
        "metadata": { "name": "about-a-commit", "namespace": NAMESPACE },
        "spec": {
            "sender": "project:fleet/role:operator",
            "inbox": inbox.to_string(),
            "relation": "supervisor",
            "body": "Look at this commit.",
            "references": [{ "address": commit, "revision": "0123456789abcdef0123456789abcdef01234567", "subject": true }],
            "principal": "alice",
        },
    });
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the message is admitted: {applied:?}");

    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: name.clone() };
    let CommandValue::ConvoyExplanation(explained) = fleet.execute(explain).await else { panic!("an explanation") };
    let message = explained.messages.iter().find(|message| message.name == "about-a-commit").expect("the message, in explain");
    let subject = message.subject.as_ref().expect("a subject");
    assert_eq!(subject["kind"], "commit", "{subject}");
    assert_eq!(subject["repository"]["name"], repository.as_str(), "the commit's repository record: {subject}");
}

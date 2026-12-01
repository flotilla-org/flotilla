//! Work about a record runs at its owner: the owner is found from the replicated records, and
//! another host's front door is reached through Tender.

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_protocol::result_set::FRONT_DOOR_PUBLICATION_NAME;
use flotilla_resources::Host;

// A host's front door, once published through its Tender instance, is recorded on its Host as that
// instance's scope, where another host finds its Binding.
#[tokio::test(start_paused = true)]
async fn a_host_records_the_tender_instance_its_front_door_is_published_through() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    let scope = loop {
        let published = daemon.publications().await;
        if let Some(entry) = published.iter().find(|entry| entry.publication.id.name == FRONT_DOOR_PUBLICATION_NAME) {
            break entry.publication.id.scope.0.clone();
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    };
    daemon
        .wait::<Host>("its Tender instance recorded", |record| {
            record.status.as_ref().and_then(|status| status.tender_instance.as_deref()) == Some(scope.as_str())
        })
        .await;
}

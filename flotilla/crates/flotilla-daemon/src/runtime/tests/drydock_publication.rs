//! The own scope of this host's Tender instance, read from a real Tender daemon.

use flotilla_test_support::TestSocketDir;

use super::{cleat_publications::TestTender, *};
use crate::runtime::{
    drydock_publication::{spawn_own_scope, OwnScope},
    health::RuntimeHealth,
    tender_link::TenderLink,
};

// Behaviour (#5445): a daemon that starts before its Tender says that no drydock kind reaches the
// publications under the host's own scope; Tender's start, however late, names the scope and
// clears that, with no restart of the daemon. The scope stands while Tender is down again.
#[tokio::test]
async fn a_tender_that_starts_late_names_its_scope() {
    let dir = TestSocketDir::new();
    let mut tender = TestTender::start(&dir.path().join("t")).await;
    let scope = tender.scope().await.0;
    tender.stop().await;

    let health = RuntimeHealth::default();
    let link = TenderLink::new(Ok(tender.paths.runtime.clone()), health.clone());
    let named = tokio::sync::watch::Sender::new(None);
    let read = named.subscribe();
    let own = Arc::new(OwnScope::new(link, health.clone(), named, Arc::new(ProviderRegistry::new())));
    let _following = tokio_util::task::AbortOnDropHandle::new(spawn_own_scope(own));
    let told = || tokio::time::timeout(Duration::from_secs(10), health.heartbeat_now.notified());
    let missing = async || health.conditions().await.iter().any(|condition| condition.condition_type == "Drydockd/Publication");

    told().await.expect("the missing scope is published");
    assert!(missing().await);
    assert_eq!(*read.borrow(), None);

    tender.restart().await;
    while missing().await {
        told().await.expect("Tender's start is seen");
    }
    assert_eq!(*read.borrow(), Some(scope.clone()));

    tender.stop().await;
    assert_eq!(*read.borrow(), Some(scope));
    assert!(!missing().await);
}

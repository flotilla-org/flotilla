//! What the views say they hold is what dropping them frees. An isolated target: the parts' figures
//! and the allocator's counts are the whole process's, so its one test owns it.

use std::sync::Arc;

use flotilla_engine_store::{registry, views::Views, StoreLog};
use flotilla_quint_testkit::agent_session::agent_session_request;
use flotilla_schema::Timestamp;
use flotilla_schema_sqlite::stream::Service;
use flotilla_state_machines::{
    machines::agent_session::{AgentSession, MemoryAgentSessionWorld},
    Home,
};
use rigging_alloc::held;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

// Behaviour: the change index and the kinds' descriptions are what the views claim of their own;
// the names in the index are the store's.
#[tokio::test]
async fn the_views_claim_what_dropping_them_frees() {
    let dir = tempfile::tempdir().expect("tempdir");
    let service = Arc::new(Service::open(&dir.path().join("a.db"), "a", registry().expect("registry")).expect("service"));
    let sessions = Home::<AgentSession, StoreLog>::with_log("a", StoreLog::new(service.store())).expect("session home");
    for n in 0..3_000_u32 {
        let name = format!("session-{:032x}", n.wrapping_mul(0x9e37_79b9));
        sessions.create(&name, agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(1)).expect("session");
    }
    let views = Views::of(&service.store()).expect("views");
    views.caught_up().await;
    let index = held::report().parts.iter().find(|part| part.name == "change index").map_or(0, |part| part.bytes);
    assert!(index > 100_000, "{index} bytes of 3000 names' changes");
    let (live, claimed) = (|| rigging_alloc::process().sum().live_bytes(), || held::report().claimed());
    let before = (claimed(), live());
    drop(views);
    let (claimed, freed) = (before.0 - claimed(), before.1 - live());
    assert!((claimed - freed).abs() * 10 <= freed, "claimed {claimed}, freed {freed}");
}

//! Registering a crew session that is already registered hands nothing to the blocking pool: the
//! Message loop registers every live holder on every pass, so a repeat must not queue behind the
//! session record's writer. A session not yet registered still writes its record there.

use flotilla_engine_messages_testkit::agent_session_request;
use std::future::Future;
use std::sync::Arc;
use std::task::Poll;

use flotilla_engine_messages_testkit::{designate_fleet, EngineMessagesHome};
use flotilla_provisioning_testkit::EngineReads;
use flotilla_resources::Clock;
use flotilla_schema::Timestamp;
use flotilla_store_testkit::PausedClock;

const NAMESPACE: &str = "flotilla";

/// `work`'s output once the runtime's other tasks have all had their turns, with no time passing;
/// none while it still waits. A busy blocking pool holds paused time still, so a wait on it could
/// never time out.
async fn without_the_clock<T>(work: impl Future<Output = T>) -> Option<T> {
    let mut work = std::pin::pin!(work);
    for _ in 0..64 {
        if let Poll::Ready(output) = futures::poll!(&mut work) {
            return Some(output);
        }
        tokio::task::yield_now().await;
    }
    None
}

#[test]
fn a_registered_session_registers_again_without_the_blocking_pool() {
    // One blocking thread, so a test task holding it leaves none for a register.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .max_blocking_threads(1)
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        let clock = Arc::new(PausedClock::start());
        let engine = EngineReads::open_with("home-a", NAMESPACE, Arc::clone(&clock) as Arc<dyn Clock>);
        designate_fleet(&engine, NAMESPACE).await;
        let home =
            EngineMessagesHome::over_with_clock(Arc::clone(&engine.service), NAMESPACE, &engine, Arc::clone(&clock) as Arc<dyn Clock>);
        let primitives = home.primitives();
        let now = || Timestamp::from_datetime(&clock.now());
        let first = primitives.register("session-a", agent_session_request(), now()).await.expect("register");

        let (release, held) = std::sync::mpsc::channel::<()>();
        let occupant = tokio::task::spawn_blocking(move || held.recv());

        let again = without_the_clock(primitives.register("session-a", agent_session_request(), now()))
            .await
            .expect("a registered session registers again while the blocking pool is busy")
            .expect("register again");
        assert_eq!(again, first, "the same consumer");

        let new = without_the_clock(primitives.register("session-b", agent_session_request(), now())).await;
        assert!(new.is_none(), "a new session waits for the blocking pool to write its record");

        release.send(()).expect("release the blocking thread");
        occupant.await.expect("occupant").expect("released");
        let registered = primitives.register("session-b", agent_session_request(), now()).await.expect("register a new session");
        assert_eq!(registered, primitives.consumer("session-b"));
    });
}

// A session let go of as a consumer, as an ended one is, is not registered, and nothing is counted
// of it; registered again, it is the same consumer.
#[tokio::test(start_paused = true)]
async fn an_ended_session_is_let_go_of_as_a_consumer() {
    let clock = Arc::new(PausedClock::start());
    let engine = EngineReads::open_with("home-a", NAMESPACE, Arc::clone(&clock) as Arc<dyn Clock>);
    designate_fleet(&engine, NAMESPACE).await;
    let home = EngineMessagesHome::over_with_clock(Arc::clone(&engine.service), NAMESPACE, &engine, Arc::clone(&clock) as Arc<dyn Clock>);
    let primitives = home.primitives();
    let now = || Timestamp::from_datetime(&clock.now());
    let counted = || primitives.inbox().residency_blocking().control_bytes;
    let before = counted();
    let first = primitives.register("session-a", agent_session_request(), now()).await.expect("register");
    assert!(counted() > before);
    primitives.unregister("session-a").await.expect("unregister");
    assert_eq!((primitives.registered("session-a"), counted()), (false, before));
    primitives.unregister("session-a").await.expect("one not registered is let go of already");
    assert_eq!(primitives.register("session-a", agent_session_request(), now()).await.expect("register again"), first);
}

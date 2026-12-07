//! A session two writers create at once is created once (#4662): with no per-kind lock, both can
//! read it absent, and the one whose create lands second finds it there and succeeds.

use std::sync::{Arc, Barrier};

use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_engine_messages_testkit::agent_session_request;
use flotilla_schema::Timestamp;

// Behaviour (#4662): two concurrent ensures of one session both succeed, and one session exists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_concurrent_creates_of_a_session_yield_one_and_both_succeed() {
    let home = EngineHome::open("home-a");
    let sessions = Arc::clone(home.messages.primitives().sessions());
    for round in 0..200 {
        let name = format!("session-{round}");
        let barrier = Arc::new(Barrier::new(2));
        let creates: Vec<_> = (0..2)
            .map(|_| {
                let (sessions, barrier, name) = (Arc::clone(&sessions), Arc::clone(&barrier), name.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    sessions.ensure(&name, agent_session_request(), Timestamp(0))
                })
            })
            .collect();
        let created: Vec<bool> = creates.into_iter().map(|create| create.join().expect("joined").expect("both succeed")).collect();
        assert_eq!(created.iter().filter(|created| **created).count(), 1, "{name}: one create made it: {created:?}");
    }
    let (created, live) = sessions.live();
    assert_eq!((created, live.len()), (200, 200), "one session per name, each created once");
}

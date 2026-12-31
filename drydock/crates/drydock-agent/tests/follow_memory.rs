//! What following a file holds at both ends, the agent's and its client's. Its
//! own target, because it installs a process-wide counting allocator.
mod support;
use std::{io::Write, time::Duration};
use support::*;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

fn holds() -> i64 {
    rigging_alloc::held::report().total.expect("counted")
}

// Behaviour: a file followed through the agent is followed whole when megabytes
// are added after a quiet time, and while it waits, before and after, the agent
// and the client together hold little more than the connection did. What they
// keep of h2's queue grows with how much was ever waiting in it, never with
// the bytes themselves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_follow_that_waits_holds_next_to_nothing() {
    const FIRST: usize = 1_000;
    let h = harness(true, "test-build").await;
    let path = h.vessel().join("log");
    let bytes = pattern(7, 5_000_000);
    std::fs::write(&path, &bytes[..FIRST]).unwrap();
    h.client.head(&path).await.unwrap();
    let before = holds();
    let mut follow = h.client.follow_file(&path, 0, None).await.unwrap();
    let mut at = 0;
    for (end, most) in [(FIRST, 64 * 1024), (bytes.len(), 256 * 1024)] {
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(&bytes[at.max(FIRST)..end]).unwrap();
        while at < end {
            let more = follow.chunk().await.unwrap().expect("the follow still open");
            assert!(more == bytes[at..at + more.len()], "from {at}");
            at += more.len();
        }
        assert!(tokio::time::timeout(Duration::from_millis(250), follow.chunk()).await.is_err(), "nothing more to read");
        let held = holds() - before;
        println!("caught up at {at}: {held} bytes held");
        assert!(held < most, "{held}");
    }
}

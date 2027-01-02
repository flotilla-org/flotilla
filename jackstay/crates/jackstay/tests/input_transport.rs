//! Input over a local connection: a Unix socket, or a Windows named pipe.
use std::{
    thread,
    time::{Duration, Instant},
};

use jackstay::{
    input::{transport::*, *},
    local::Stream,
};

#[path = "support/clock.rs"]
mod clock;
use clock::SteppedClock;

#[cfg(unix)]
fn pair() -> (Stream, Stream) {
    Stream::pair().unwrap()
}

#[cfg(windows)]
fn pair() -> (Stream, Stream) {
    jackstay::local::pipe_pair().unwrap()
}
fn wait<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(start.elapsed() < clock::HANG);
        thread::sleep(Duration::from_millis(2));
    }
}
#[test]
fn socket_text_completion_and_disconnect_cleanup_are_executor_acknowledged() {
    let target = Target::new(Config::default()).unwrap();
    let (a, b) = pair();
    let _server = Server::start(target.clone(), a).unwrap();
    let client = Client::connect(b, Mode::Cooperative).unwrap();
    let text = "é🙂".repeat(100);
    let sequence = client.send(Event::Text(text.clone())).unwrap();
    let work = wait(|| target.next());
    assert_eq!(work.operation, Operation::Event(Event::Text(text)));
    assert!(client.poll().is_none());
    target.complete(work.id, Outcome::Executed).unwrap();
    assert_eq!(
        wait(|| client.poll()),
        Status::Completed {
            sequence,
            outcome: Outcome::Executed
        }
    );
    client.close();
    let work = wait(|| target.next());
    assert!(matches!(work.operation, Operation::Cleanup { .. }));
    assert!(client.poll().is_none());
    target.complete(work.id, Outcome::Executed).unwrap();
    assert_eq!(
        wait(|| client.poll()),
        Status::Closed {
            reason: Reason::Disconnect,
            clean: true
        }
    );
    assert!(target.idle());
}
// An application that neither presents a frame nor polls stays the controller well past the idle
// timeout: the two connection workers' heartbeats keep it alive.
#[test]
fn worker_heartbeats_keep_idle_controller_alive_without_frame_or_application_polling() {
    let clock = SteppedClock::new(2);
    let config = Config {
        idle_timeout: Duration::from_millis(150),
        ..Config::default()
    };
    let target = Target::with_clock(config, clock.clone()).unwrap();
    let (a, b) = pair();
    let _server = Server::start(target.clone(), a).unwrap();
    let client = Client::connect_with_clock(b, Mode::Cooperative, clock.clone()).unwrap();
    clock.advance(Duration::from_millis(400));
    assert!(target.next().is_none());
    client.send(Event::Text("still alive".into())).unwrap();
    let w = clock.until(|| target.next());
    target.complete(w.id, Outcome::Executed).unwrap();
    assert!(matches!(clock.until(|| client.poll()), Status::Completed { .. }));
    clock.release();
    drop(client);
    assert!(matches!(
        wait(|| target.next()).operation,
        Operation::Cleanup {
            reason: Reason::Disconnect,
            ..
        }
    ));
}

#[test]
fn maximum_text_survives_json_escaping_and_invalid_input_does_not_close_session() {
    let t = Target::new(Config::default()).unwrap();
    let (a, b) = pair();
    let _server = Server::start(t.clone(), a).unwrap();
    let c = Client::connect(b, Mode::Cooperative).unwrap();
    assert_eq!(c.send(Event::Text("x".repeat(16385))), Err(Error::Invalid));
    let text = "\0".repeat(16384);
    c.send(Event::Text(text.clone())).unwrap();
    let work = wait(|| t.next());
    assert_eq!(work.operation, Operation::Event(Event::Text(text)));
    t.complete(work.id, Outcome::Executed).unwrap();
    assert!(matches!(
        wait(|| c.poll()),
        Status::Completed {
            outcome: Outcome::Executed,
            ..
        }
    ));
}

fn motion(x: f64) -> Event {
    Event::Motion(Position { revision: 1, x, y: 1.0 })
}
// The executor is behind when the owner leaves: nothing it was sent is cancelled,
// and cleanup starts only after every outcome.
#[test]
fn finish_closes_after_every_sent_event_has_an_outcome() {
    let target = Target::new(Config::default()).unwrap();
    let (a, b) = pair();
    let _server = Server::start(target.clone(), a).unwrap();
    let client = Client::connect(b, Mode::Cooperative).unwrap();
    client.send(Event::Text("typed".into())).unwrap();
    for x in 1..=5 {
        client.send(motion(f64::from(x))).unwrap();
    }
    client.send(Event::Text("last".into())).unwrap();
    assert_eq!(client.unsettled(), 7);
    client.finish();
    assert_eq!(client.send(Event::Text("late".into())), Err(Error::Closed));
    assert_eq!(client.reset(), Err(Error::Closed));
    let work = wait(|| target.next());
    assert_eq!(work.operation, Operation::Event(Event::Text("typed".into())));
    // Superseded motions settle without completing.
    wait(|| (client.unsettled() == 3).then_some(()));
    target.complete(work.id, Outcome::Executed).unwrap();
    let work = wait(|| target.next());
    assert_eq!(work.operation, Operation::Event(motion(5.0)));
    target.complete(work.id, Outcome::Unsupported).unwrap();
    let work = wait(|| target.next());
    assert_eq!(work.operation, Operation::Event(Event::Text("last".into())));
    target.complete(work.id, Outcome::Executed).unwrap();
    let work = wait(|| target.next());
    assert!(matches!(work.operation, Operation::Cleanup { .. }));
    assert_eq!(client.unsettled(), 0);
    target.complete(work.id, Outcome::Executed).unwrap();
    let closed = wait(|| client.poll().filter(|status| matches!(status, Status::Closed { .. })));
    assert_eq!(
        closed,
        Status::Closed {
            reason: Reason::Disconnect,
            clean: true
        }
    );
}
// Input cancelled by a reset stays cancelled, and finishing does not wait for it.
#[test]
fn finish_does_not_wait_for_input_a_reset_cancelled() {
    let clock = SteppedClock::new(2);
    let target = Target::with_clock(Config::default(), clock.clone()).unwrap();
    let (a, b) = pair();
    let _server = Server::start(target.clone(), a).unwrap();
    let client = Client::connect_with_clock(b, Mode::Cooperative, clock.clone()).unwrap();
    // What the client queued is with the target: one step to send it, and one to receive it.
    let delivered = || clock.advance(Duration::from_millis(10));
    client.send(Event::Text("running".into())).unwrap();
    let running = clock.until(|| target.next());
    client.send(Event::Text("cancelled".into())).unwrap();
    delivered();
    client.reset().unwrap();
    assert_eq!(client.unsettled(), 0);
    // A reset cancels what the executor has not begun when it arrives, so it must arrive first.
    delivered();
    target.complete(running.id, Outcome::Executed).unwrap();
    let work = clock.until(|| target.next());
    assert!(matches!(work.operation, Operation::Cleanup { .. }), "{work:?}");
    target.complete(work.id, Outcome::Executed).unwrap();
    clock.until(|| client.poll().filter(|status| matches!(status, Status::Reset { .. })));
    // The cancelled events' late results must not settle this one.
    client.send(Event::Text("fresh".into())).unwrap();
    assert_eq!(client.unsettled(), 1);
    client.finish();
    let work = clock.until(|| target.next());
    assert_eq!(work.operation, Operation::Event(Event::Text("fresh".into())));
    target.complete(work.id, Outcome::Executed).unwrap();
    let work = clock.until(|| target.next());
    assert!(matches!(work.operation, Operation::Cleanup { .. }), "{work:?}");
    clock.release();
}
// A lost source leaves the count of what it never answered.
#[test]
fn events_a_lost_source_never_answered_stay_unsettled() {
    let target = Target::new(Config::default()).unwrap();
    let (a, b) = pair();
    let server = Server::start(target.clone(), a).unwrap();
    let client = Client::connect(b, Mode::Cooperative).unwrap();
    client.send(Event::Text("lost".into())).unwrap();
    let _held = wait(|| target.next());
    client.finish();
    drop(server);
    assert!(matches!(wait(|| client.poll()), Status::Closed { clean: false, .. }));
    assert_eq!(client.unsettled(), 1);
}

// Worker ticks must not expand a slow-polling presenter's consecutive motion
// results into an overflowing client queue. Real local transport and heartbeats
// span many ticks while the executor remains paused.
#[test]
fn slow_polling_motion_burst_aggregates_client_results() {
    let clock = SteppedClock::new(2);
    let config = Config {
        max_events: 4,
        max_bytes: 384,
        ..Config::default()
    };
    let target = Target::with_clock(config, clock.clone()).unwrap();
    let (a, b) = pair();
    let _server = Server::start(target.clone(), a).unwrap();
    let client = Client::connect_with_clock(b, Mode::Cooperative, clock.clone()).unwrap();
    let mut last = 0;
    for x in 1..=40 {
        last = client
            .send(Event::Motion(Position {
                revision: 1,
                x: x as f64,
                y: 1.0,
            }))
            .unwrap();
        // A slow producer spreads replies across worker ticks without flooding
        // the independent producer-side send queue.
        clock.advance(Duration::from_millis(30));
    }
    let mut superseded = 0;
    while superseded < 39 {
        match clock.until(|| client.poll()) {
            Status::Coalesced { count } => superseded += count,
            other => panic!("unexpected motion burst result: {other:?}"),
        }
    }
    assert_eq!(superseded, 39);
    let work = clock.until(|| target.next());
    assert_eq!(work.sequence, last);
    assert_eq!(
        work.operation,
        Operation::Event(Event::Motion(Position {
            revision: 1,
            x: 40.0,
            y: 1.0
        }))
    );
    target.complete(work.id, Outcome::Executed).unwrap();
    assert_eq!(
        clock.until(|| client.poll()),
        Status::Completed {
            sequence: last,
            outcome: Outcome::Executed
        }
    );
    clock.release();
}

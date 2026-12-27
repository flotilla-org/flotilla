//! Verbs and reads, against a clock and a server the tests hold.

use std::time::Duration;

use binnacle_described::{Backoff, CommandRequest, Event, Follow, HostRequest, VERB_RETRIES};
use binnacle_surface::{Brought, Call, Calls};

const SECOND: Duration = Duration::from_secs(1);

fn calls() -> Calls {
    Calls::new(Backoff::default(), Follow::default(), 1)
}

fn follow(invocation: &str) -> HostRequest {
    HostRequest::FollowCommand(CommandRequest {
        invocation: invocation.into(),
        command: "c".into(),
    })
}

/// Goes on to the next call sent, and when.
fn next(calls: &mut Calls, now: &mut Duration) -> Call {
    loop {
        if let Some(call) = calls.poll_call() {
            return call;
        }
        *now = calls.due().expect("something is due");
        calls.tick(*now);
    }
}

// A verb with no answer, whether the connection broke, the time ran out or the server failed, is
// sent again a bounded number of times and then given up, once.
#[test]
fn a_verb_without_an_answer_is_tried_again_then_lost() {
    let (mut calls, mut now) = (calls(), Duration::ZERO);
    calls.invoke(7, follow("run"), now);
    let mut sent = 0;
    while calls.due().is_some() {
        let call = next(&mut calls, &mut now);
        sent += 1;
        match sent {
            1 => calls.lost(call.number, "it broke", now),
            2 => {
                now += SECOND * 10;
                calls.tick(now);
                // The host still has it, and would have two of the run.
                assert_eq!(calls.poll_dropped(), Some(call.number));
            }
            _ => calls.answered(call.number, 503, b"busy".to_vec(), now),
        }
        // An answer that comes late, or twice, is not taken.
        calls.answered(call.number, 200, Vec::new(), now);
    }
    assert_eq!(sent, VERB_RETRIES + 1);
    let Some((7, Brought::Event(Event::Lost { invocation, .. }))) = calls.poll_brought() else {
        panic!("it is lost");
    };
    assert_eq!(invocation, "run");
    assert_eq!((calls.poll_brought(), calls.poll_dropped()), (None, None));
}

// Any answer under 500 is the verb's outcome, a refusal too: its source reads it.
#[test]
fn a_refusal_is_a_verbs_answer() {
    let (mut calls, mut now) = (calls(), Duration::ZERO);
    calls.invoke(1, follow("run"), now);
    let call = next(&mut calls, &mut now);
    calls.answered(call.number, 409, b"no".to_vec(), now);
    let answered = Event::Answered {
        invocation: "run".into(),
        status: 409,
        body: b"no".to_vec(),
    };
    assert_eq!(calls.poll_brought(), Some((1, Brought::Event(answered))));
    assert_eq!(calls.due(), None);
}

// A run is followed for `within` from its first follow, however often its command is read.
#[test]
fn a_run_is_not_followed_for_ever() {
    let (mut calls, mut now) = (calls(), Duration::ZERO);
    let gave_up = loop {
        calls.invoke(1, follow("run"), now);
        if let Some((_, Brought::Event(event))) = calls.poll_brought() {
            assert!(matches!(event, Event::Lost { .. }));
            break now;
        }
        let call = next(&mut calls, &mut now);
        calls.answered(call.number, 200, Vec::new(), now);
        calls.poll_brought().expect("the command's record");
    };
    assert_eq!(gave_up, Follow::default().within);
}

// A read goes on until it is served, each refusal told, and what a closed key asked for brings
// nothing.
#[test]
fn a_read_is_asked_until_it_is_served() {
    let (mut calls, mut now) = (calls(), Duration::ZERO);
    calls.read(1, "/tables", Duration::ZERO, now);
    calls.read(2, "/", Duration::ZERO, now);
    let first = next(&mut calls, &mut now);
    let closed = next(&mut calls, &mut now);
    assert_eq!((first.method, first.path.as_str()), ("GET", "/tables"));
    calls.close(2);
    calls.answered(closed.number, 200, Vec::new(), now);
    calls.answered(first.number, 401, b"sign in".to_vec(), now);
    let refused = Brought::Refused {
        status: 401,
        body: b"sign in".to_vec(),
    };
    assert_eq!(calls.poll_brought(), Some((1, refused)));
    let again = next(&mut calls, &mut now);
    assert_eq!(now, SECOND);
    calls.answered(again.number, 200, b"{}".to_vec(), now);
    assert_eq!(
        calls.poll_brought(),
        Some((1, Brought::Read(b"{}".to_vec())))
    );
    assert_eq!((calls.poll_brought(), calls.due()), (None, None));
}

// A server known to answer again is asked at once for what it refused, and not for what was to be
// read later.
#[test]
fn a_refused_read_need_not_wait() {
    let (mut calls, mut now) = (calls(), Duration::ZERO);
    calls.read(1, "/tables", Duration::ZERO, now);
    for _ in 0..4 {
        let call = next(&mut calls, &mut now);
        calls.answered(call.number, 401, Vec::new(), now);
    }
    calls.read(2, "/later", SECOND, now);
    calls.hasten(now);
    assert_eq!(
        calls.poll_call().map(|call| call.path),
        Some("/tables".into())
    );
    assert_eq!(calls.poll_call(), None);
}

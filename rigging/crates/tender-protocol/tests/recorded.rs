//! What a daemon from before this crate sent, with fixed keys and nonces: each
//! message still reads, and comes out as the same bytes. Daemons of any age must
//! go on reading each other.

use serde::{Serialize, de::DeserializeOwned};
use tender_protocol::{Challenge, Error, Frames, Greeting, Key, NotProven, Request, Response, decode, encode};
use tender_types::{Availability, BindingState, UnavailableReason};

/// A message a line: its name, its length in hex, and its JSON.
const RECORDED: &str = include_str!("fixtures/peer-protocol.txt");

/// Each recorded message: its name and its frame.
fn recorded() -> impl Iterator<Item = (&'static str, Vec<u8>)> {
    RECORDED.lines().map(|line| {
        let mut parts = line.splitn(3, ' ');
        let mut part = || parts.next().expect("name, length and JSON");
        let (name, length, json) = (part(), part(), part());
        let length = u32::from_str_radix(length, 16).expect("a length").to_be_bytes();
        (name, [&length[..], json.as_bytes()].concat())
    })
}

fn frame(name: &str) -> Vec<u8> {
    recorded().find(|(recorded, _)| *recorded == name).unwrap_or_else(|| panic!("no {name}")).1
}

fn body(frame: &[u8]) -> Vec<u8> {
    let (mut frames, (length, body)) = (Frames::default(), frame.split_at(4));
    assert_eq!(frames.take(length), Ok(None));
    frames.take(body).expect("a frame").expect("a whole one")
}

/// Reads `frame`, and writes it again as it was.
fn read<T: DeserializeOwned + Serialize>(name: &str, frame: &[u8]) -> T {
    let message = decode(&body(frame)).unwrap_or_else(|error| panic!("{name}: {error}"));
    assert_eq!(encode(&message).expect("written"), frame, "{name}");
    message
}

#[test]
fn both_halves_of_the_handshake() {
    let (host, caller) = (Key::from_secret([1; 32]), Key::from_secret([2; 32]));
    let (greeting, caller_side) = Greeting::new([3; 32]).expect("greeting");
    assert_eq!(greeting, frame("client-nonce"));
    let (answer, host_side) = Challenge::new(&host, [4; 32], &body(&greeting)).expect("answer");
    assert_eq!(answer, frame("host-proof"));
    let proof = caller_side.prove(&caller, &host.fingerprint(), &body(&answer)).expect("the host's key");
    assert_eq!(proof, frame("caller-proof"));
    let proven = host_side.verify(&body(&proof)).expect("the caller's key");
    assert_eq!((proven.key, proven.fingerprint), (caller.public_key(), caller.fingerprint()));
}

// A proof counts for the key expected, and for the one conversation it was made in.
#[test]
fn a_proof_is_for_one_key_and_one_conversation() {
    let (host, other, caller) = (Key::from_secret([1; 32]), Key::from_secret([5; 32]), Key::from_secret([2; 32]));
    let answer = body(&frame("host-proof"));
    let greeting = |nonce| Greeting::new([nonce; 32]).expect("greeting").1;
    let wrong = greeting(3).prove(&caller, &other.fingerprint(), &answer);
    assert_eq!(wrong, Err(NotProven::WrongKey { answered: host.fingerprint() }));
    assert_eq!(greeting(9).prove(&caller, &host.fingerprint(), &answer), Err(NotProven::NotSigned));
    let (_, host_side) = Challenge::new(&host, [9; 32], &body(&frame("client-nonce"))).expect("answer");
    assert_eq!(host_side.verify(&body(&frame("caller-proof"))), Err(NotProven::NotSigned));
}

// Naming each kind here, with no `_`, is what makes a new one need recording.
#[test]
fn every_request_and_answer() {
    let mut names = Vec::new();
    for (name, frame) in recorded() {
        if name.starts_with("request/") {
            names.push(name);
            let kind = match read::<Request>(name, &frame) {
                Request::Publish(request) if request.audience.is_none() => "request/publish-to-group",
                Request::Publish(_) => "request/publish",
                Request::Accept(_) => "request/accept",
                Request::Browse => "request/browse",
                Request::Watch => "request/watch",
                Request::Connect(_) => "request/connect",
                Request::Bind(_) => "request/bind",
                Request::Disconnect(_) => "request/disconnect",
                Request::Withdraw(_) => "request/withdraw",
                Request::Relay { .. } => "request/relay",
                Request::Link => "request/link",
                Request::Adopt(_) => "request/adopt",
            };
            assert_eq!(kind, name);
        } else if name.starts_with("response/") {
            names.push(name);
            let kind = match read::<Response>(name, &frame) {
                Response::Lease(_) => "response/lease",
                Response::Publications(list) if list.is_empty() => "response/publications/none",
                Response::Publications(list) => {
                    let states: Vec<_> = list.iter().map(|publication| publication.availability).collect();
                    assert_eq!(states[..3], [Availability::Available, Availability::Withdrawn, Availability::Unavailable]);
                    "response/publications"
                }
                Response::Binding(binding) => match binding.state {
                    BindingState::Available { route } if route.via.is_some() => "response/binding/available-by-relay",
                    BindingState::Available { .. } => "response/binding/available",
                    BindingState::Unavailable { reason, .. } => match reason {
                        UnavailableReason::PublisherUnavailable => "response/binding/no-publisher",
                        UnavailableReason::Withdrawn => "response/binding/withdrawn",
                        UnavailableReason::RouteUnavailable => "response/binding/no-route",
                    },
                    BindingState::Revoked => "response/binding/revoked",
                },
                Response::Open => "response/open",
                Response::Accepted { via: None, .. } => "response/accepted",
                Response::Accepted { via: Some(_), .. } => "response/accepted-by-relay",
                Response::Done => "response/done",
                Response::Error(error) => match error {
                    Error::IdentityMismatch => "response/error/IdentityMismatch",
                    Error::UntrustedIntermediary => "response/error/UntrustedIntermediary",
                    Error::Denied => "response/error/Denied",
                    Error::GrantExpired => "response/error/GrantExpired",
                    Error::UnknownPublication => "response/error/UnknownPublication",
                    Error::Unavailable => "response/error/Unavailable",
                    Error::Withdrawn => "response/error/Withdrawn",
                    Error::LivePublisher => "response/error/LivePublisher",
                    Error::StaleGeneration => "response/error/StaleGeneration",
                    Error::Deadline => "response/error/Deadline",
                    Error::Storage => "response/error/Storage",
                },
            };
            assert_eq!(kind, name);
        }
    }
    assert_eq!(names.len(), 36);
}

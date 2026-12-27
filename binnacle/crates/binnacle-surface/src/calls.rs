use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Duration;

use binnacle_described::{Backoff, Event, Follow, HostRequest, Unserved, VERB_RETRIES, jitter};

/// How long a request may take before it is taken for lost.
const TIMEOUT: Duration = Duration::from_secs(10);
/// How long a read waits before it is asked again, doubling to the most.
const FIRST_READ_WAIT: Duration = Duration::from_secs(1);
const MOST_READ_WAIT: Duration = Duration::from_secs(30);

/// A request for the host to send, on the origin the surface is on, with
/// the credentials the socket has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    /// What its answer is given back by.
    pub number: u64,
    pub method: &'static str,
    pub path: String,
    /// JSON.
    pub body: Option<Vec<u8>>,
}

/// What came of a request.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Brought {
    /// A verb's, for its source.
    Event(Event),
    /// A read's body, once it was served.
    Read(Vec<u8>),
    /// The server refused a read; it is asked again.
    Refused { status: u16, body: Vec<u8> },
}

/// Runs of verbs and reads of paths, each for a key: sent, tried again when
/// no answer comes, and given up as the HTTP transport does.
pub struct Calls {
    backoff: Backoff,
    follow: Follow,
    random: u64,
    calls: BTreeMap<u64, Pending>,
    /// When each run was first followed, and last.
    following: HashMap<String, (Duration, Duration)>,
    next: u64,
    asks: VecDeque<Call>,
    dropped: VecDeque<u64>,
    brought: VecDeque<(u64, Brought)>,
}

struct Pending {
    what: What,
    path: String,
    phase: Phase,
    failures: u32,
}

enum What {
    /// Of this invocation; with a body for a run, none to follow one.
    Verb(String, Option<Vec<u8>>),
    Read,
}

#[derive(Clone, Copy)]
enum Phase {
    /// To be sent at this time.
    Waiting(Duration),
    /// Sent as this number at this time.
    Sent(u64, Duration),
}

impl Calls {
    /// `seed` spreads its waits: any number, different for each client.
    pub fn new(backoff: Backoff, follow: Follow, seed: u64) -> Calls {
        Calls {
            backoff,
            follow,
            random: seed,
            calls: BTreeMap::new(),
            following: HashMap::new(),
            next: 1,
            asks: VecDeque::new(),
            dropped: VecDeque::new(),
            brought: VecDeque::new(),
        }
    }

    /// Sends a verb's `request` for `key`: one event comes.
    pub fn invoke(&mut self, key: u64, request: HostRequest, now: Duration) {
        self.close(key);
        let (invocation, path, body, at) = match request {
            HostRequest::InvokeVerb(verb) => {
                let (path, body) = (verb.path(), verb.body());
                (verb.invocation, path, Some(body), now)
            }
            HostRequest::FollowCommand(command) => {
                if !self.follows(&command.invocation, now) {
                    let why = format!("no outcome within {:?}", self.follow.within);
                    self.lose(key, command.invocation, why);
                    return;
                }
                let path = command.path();
                (command.invocation, path, None, now + self.follow.every)
            }
            request => {
                let unserved = Event::Unserved(Unserved::Request(request));
                self.brought.push_back((key, Brought::Event(unserved)));
                return;
            }
        };
        let what = What::Verb(invocation, body);
        self.start(key, what, path, at, now);
    }

    /// Reads `path` for `key` after `wait`, again until the server serves
    /// it.
    pub fn read(&mut self, key: u64, path: &str, wait: Duration, now: Duration) {
        self.close(key);
        self.start(key, What::Read, path.to_owned(), now + wait, now);
    }

    /// Drops what is asked for `key`.
    pub fn close(&mut self, key: u64) {
        self.calls.remove(&key);
        self.brought.retain(|(of, _)| *of != key);
    }

    /// The server answered call `number`.
    pub fn answered(&mut self, number: u64, status: u16, body: Vec<u8>, now: Duration) {
        let Some(key) = self.sent(number) else { return };
        let served = (200..300).contains(&status);
        match &self.calls[&key].what {
            What::Read if served => self.brought.push_back((key, Brought::Read(body))),
            What::Read => {
                self.brought
                    .push_back((key, Brought::Refused { status, body }));
                return self.again(key, now);
            }
            What::Verb(..) if status >= 500 => {
                let body = String::from_utf8_lossy(&body);
                return self.lost(
                    number,
                    &format!("the server answered {status}: {}", body.trim()),
                    now,
                );
            }
            What::Verb(invocation, _) => {
                let invocation = invocation.clone();
                let event = Event::Answered {
                    invocation,
                    status,
                    body,
                };
                self.brought.push_back((key, Brought::Event(event)));
            }
        }
        self.calls.remove(&key);
    }

    /// No answer came to call `number`, and why.
    pub fn lost(&mut self, number: u64, why: &str, now: Duration) {
        let Some(key) = self.sent(number) else { return };
        let call = &self.calls[&key];
        match &call.what {
            What::Verb(invocation, _) if call.failures >= VERB_RETRIES => {
                let invocation = invocation.clone();
                self.calls.remove(&key);
                self.lose(key, invocation, why.to_owned());
            }
            _ => self.again(key, now),
        }
    }

    /// Does what is due at `now`.
    pub fn tick(&mut self, now: Duration) {
        let late = |call: &Pending| match call.phase {
            Phase::Sent(number, since) if since + TIMEOUT <= now => Some(number),
            _ => None,
        };
        for number in self.calls.values().filter_map(late).collect::<Vec<_>>() {
            self.dropped.push_back(number);
            self.lost(number, &format!("no answer within {TIMEOUT:?}"), now);
        }
        let due = |call: &Pending| matches!(call.phase, Phase::Waiting(at) if at <= now);
        for call in self.calls.values_mut().filter(|call| due(call)) {
            let number = self.next;
            self.next += 1;
            call.phase = Phase::Sent(number, now);
            let (method, body) = match &call.what {
                What::Verb(_, Some(body)) => ("POST", Some(body.clone())),
                _ => ("GET", None),
            };
            let path = call.path.clone();
            self.asks.push_back(Call {
                number,
                method,
                path,
                body,
            });
        }
    }

    /// When [`Calls::tick`] next has something to do, if nothing comes.
    pub fn due(&self) -> Option<Duration> {
        let due = |call: &Pending| match call.phase {
            Phase::Waiting(at) => at,
            Phase::Sent(_, since) => since + TIMEOUT,
        };
        self.calls.values().map(due).min()
    }

    /// The next call to abort, before any other is sent: it ran out of time,
    /// and may be sent again under another number.
    pub fn poll_dropped(&mut self) -> Option<u64> {
        self.dropped.pop_front()
    }

    /// The server is known to answer again: a read it refused, or that was
    /// lost, is sent now and not after its wait.
    pub fn hasten(&mut self, now: Duration) {
        for call in self.calls.values_mut() {
            if let (What::Read, Phase::Waiting(_), 1..) = (&call.what, call.phase, call.failures) {
                call.phase = Phase::Waiting(now);
                call.failures = 0;
            }
        }
        self.tick(now);
    }

    /// The next request to send.
    pub fn poll_call(&mut self) -> Option<Call> {
        self.asks.pop_front()
    }

    /// The next thing that came, and the key it is for.
    pub fn poll_brought(&mut self) -> Option<(u64, Brought)> {
        self.brought.pop_front()
    }

    fn start(&mut self, key: u64, what: What, path: String, at: Duration, now: Duration) {
        let phase = Phase::Waiting(at);
        self.calls.insert(
            key,
            Pending {
                what,
                path,
                phase,
                failures: 0,
            },
        );
        self.tick(now);
    }

    /// The key call `number` is still awaited for.
    fn sent(&self, number: u64) -> Option<u64> {
        let of = |call: &Pending| matches!(call.phase, Phase::Sent(sent, _) if sent == number);
        self.calls
            .iter()
            .find(|(_, call)| of(call))
            .map(|(&key, _)| key)
    }

    fn lose(&mut self, key: u64, invocation: String, why: String) {
        let lost = Event::Lost { invocation, why };
        self.brought.push_back((key, Brought::Event(lost)));
    }

    /// `key`'s call failed: it is sent again after a wait.
    fn again(&mut self, key: u64, now: Duration) {
        let Some(call) = self.calls.get_mut(&key) else {
            return;
        };
        let doubled = 2u32.pow(call.failures.min(16));
        call.failures += 1;
        let wait = match call.what {
            What::Read => (FIRST_READ_WAIT * doubled).min(MOST_READ_WAIT),
            What::Verb(..) => {
                let delay = self.backoff.initial.saturating_mul(doubled);
                jitter(&mut self.random, delay.min(self.backoff.max))
            }
        };
        call.phase = Phase::Waiting(now + wait);
    }

    /// Notes that run `invocation` is followed at `now`: false, and
    /// forgotten, once it has been followed for long enough.
    fn follows(&mut self, invocation: &str, now: Duration) -> bool {
        let within = self.follow.within;
        let began = self
            .following
            .get(invocation)
            .map_or(now, |&(began, _)| began);
        // A run not followed for as long has its outcomes, or was given up.
        self.following
            .retain(|_, (_, last)| now.saturating_sub(*last) < within);
        if now.saturating_sub(began) >= within {
            self.following.remove(invocation);
            return false;
        }
        self.following.insert(invocation.to_owned(), (began, now));
        true
    }
}

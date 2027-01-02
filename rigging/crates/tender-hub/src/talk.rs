//! What a caller and the hub say to each other apart from the stream: the
//! greeting, what the caller wants, and the hub's answers, each a message of JSON.

use std::{
    collections::BTreeSet,
    error::Error,
    fmt::{self, Display, Formatter},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tender_protocol::{Challenge, Greeting, Key, NotProven};
use tender_types::{Fingerprint, reason::NoStream};

use crate::NotUnderstood;

/// A caller's question whether the hub is still there, and the hub's answer.
pub const STILL_THERE: &[u8] = &[4];
/// A caller has read one message of a [`Ask::Home`] or [`Ask::Watch`] connection.
pub const HEARD: &[u8] = &[5];
/// The most machines one watch may name.
pub const MAX_WATCHED: usize = 128;
/// The most keys one home may accept.
pub const MAX_KEYS: usize = 500;
/// The most homes a fleet may have at a hub.
pub const MAX_HOMES: usize = 64;

/// A frame's length, which a whole message needs none of.
const LENGTH: usize = 4;

/// What a connection is for, said once the caller's key is proven.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub enum Ask {
    /// Stay connected as a home that accepts these keys, to be told who wants it.
    /// [`Answer::Told`] answers it. For a caller that is no home [`Answer::NotApproved`]
    /// does, and `Told` once it is one, when it asks again.
    Home(BTreeSet<Fingerprint>),
    /// Which of these homes are connected and accept the caller, now and at each change.
    Watch(BTreeSet<Fingerprint>),
    /// A stream to this home.
    Reach(Fingerprint),
    /// A stream to whoever a [`Answer::Wanted`] was about.
    Take(u64),
}

impl Ask {
    pub fn write(&self) -> Vec<u8> {
        write(self)
    }
}

/// What a home says on its [`Ask::Home`] connection. [`Answer::Told`] answers each.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub enum Tell {
    /// Every key that this home accepts, in place of what it said before.
    Accepts(BTreeSet<Fingerprint>),
    /// A person says that this key is a home of the fleet too.
    AddHome(Fingerprint),
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub enum Answer {
    /// The last [`Tell`] counts from here on.
    Told,
    /// Someone wants a stream to this home: [`Ask::Take`] gives it.
    Wanted { ticket: u64 },
    /// Those of a watch's homes that are connected and accept its key.
    Connected(BTreeSet<Fingerprint>),
    /// Instead of that, while every one of a watch's homes is connected and none accepts
    /// its key. Or the fleet has no such home as the caller. The connection stays, to
    /// say when that changes.
    NotApproved,
    /// The last thing said before the hub closes the connection.
    Refused(Refused),
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Refused {
    /// The home that was asked for is connected and doesn't accept the key.
    NotApproved,
    /// It isn't known whether that home would accept the key.
    NotConnected,
    TooMany,
}

impl From<Refused> for NoStream {
    fn from(refused: Refused) -> Self {
        match refused {
            Refused::NotApproved => Self::NotApproved,
            Refused::NotConnected => Self::NotConnected,
            Refused::TooMany => Self::TooMany,
        }
    }
}

impl Display for Refused {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotApproved => "the key is not approved",
            Self::NotConnected => "that machine is not connected",
            Self::TooMany => "too many connections",
        })
    }
}

impl Error for Refused {}

pub(crate) fn write(message: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(message).expect("names, numbers and lists are JSON")
}

pub(crate) fn read<T: DeserializeOwned>(message: &[u8]) -> Result<T, NotUnderstood> {
    serde_json::from_slice(message).map_err(|_| NotUnderstood)
}

impl Tell {
    pub fn write(&self) -> Vec<u8> {
        write(self)
    }
}

impl Answer {
    pub fn read(message: &[u8]) -> Result<Self, NotUnderstood> {
        read(message)
    }

    pub(crate) fn write(&self) -> Vec<u8> {
        write(self)
    }
}

/// A caller's side of the greeting.
pub struct Hello(Greeting);

impl Hello {
    /// The message to send first. `nonce` is random, and never used again.
    pub fn new(nonce: [u8; 32]) -> (Vec<u8>, Self) {
        let (frame, greeting) = Greeting::to_hub(nonce);
        (frame[LENGTH..].to_vec(), Self(greeting))
    }

    /// Checks that the hub at `place` gave `answer`, and gives the two messages
    /// that prove `key` and say what it wants.
    pub fn ask(self, key: &Key, place: &Fingerprint, answer: &[u8], ask: &Ask) -> Result<[Vec<u8>; 2], NotProven> {
        let proof = self.0.prove(key, place, answer)?;
        Ok([proof[LENGTH..].to_vec(), write(ask)])
    }
}

/// The hub's side of it, once it has answered.
pub(crate) fn challenge(key: &Key, nonce: [u8; 32], greeting: &[u8]) -> Result<(Vec<u8>, Challenge), NotUnderstood> {
    let (frame, challenge) = Challenge::by_hub(key, nonce, greeting).map_err(|_| NotUnderstood)?;
    Ok((frame[LENGTH..].to_vec(), challenge))
}

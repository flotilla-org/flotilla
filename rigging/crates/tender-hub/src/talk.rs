//! What a caller and the hub say to each other apart from the stream: the
//! greeting, what the caller wants, and the hub's answers, each a message of JSON.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt::{self, Display, Formatter},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tender_protocol::{Challenge, Greeting, Key, NotProven};
use tender_types::{Fingerprint, hub::Members, reason::NoStream};

use crate::NotUnderstood;

/// A caller's question whether the hub is still there, and the hub's answer.
pub const STILL_THERE: &[u8] = &[4];
/// A caller has read one message of a [`Ask::Home`] or [`Ask::Watch`] connection.
pub const HEARD: &[u8] = &[5];
/// The most machines one watch may name.
pub const MAX_WATCHED: usize = 128;
/// The most keys a fleet may have at a hub, with those that are out.
pub const MAX_KEYS: usize = 500;

/// A frame's length, which a whole message needs none of.
const LENGTH: usize = 4;

/// What a connection is for, said once the caller's key is proven.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub enum Ask {
    /// Stay connected as a home, to be told who wants it and to say who is in.
    Home,
    /// Which of these homes are connected, now and at each change.
    Watch(BTreeSet<Fingerprint>),
    /// A stream to this home.
    Reach(Fingerprint),
    /// A stream to whoever a [`Answer::Wanted`] was about.
    Take(u64),
}

/// What a home says on its [`Ask::Home`] connection. [`Answer::Told`] answers each.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub enum Tell {
    /// What has changed in the home's own list since it last told the hub. A key
    /// that is out stays out, whoever says it is in.
    Changes { into: Members, out: Members },
    /// A person says that these may come back.
    LetBack(BTreeSet<Fingerprint>),
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub enum Answer {
    /// The first answer to a home. Another `store` than before means that the hub
    /// has forgotten what it was told.
    Welcome {
        store: String,
    },
    /// Every key of the fleet that is out, to its homes: now and at each change.
    Out(BTreeSet<Fingerprint>),
    /// The last [`Tell`] is kept.
    Told,
    /// Someone wants a stream to this home: [`Ask::Take`] gives it.
    Wanted {
        ticket: u64,
    },
    /// Those of a watch's homes that are connected.
    Connected(BTreeSet<Fingerprint>),
    /// The last thing said before the hub closes the connection.
    Refused(Refused),
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Refused {
    NotApproved,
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

/// One key's row in the hub's store.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    pub key: Fingerprint,
    pub home: bool,
    pub out: bool,
}

pub(crate) type List = BTreeMap<Fingerprint, Entry>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Entry {
    pub home: bool,
    pub out: bool,
}

//! Each end proves its key to the other before anything is asked. The caller
//! knows the host's key beforehand; the host learns the caller's here.

use std::{
    error::Error,
    fmt::{self, Display, Formatter},
};

use serde::{Deserialize, Serialize};
use tender_types::{Fingerprint, PublicKey};

use crate::{
    Key, NotAFrame, decode, encode,
    key::{fingerprint, signed},
};

/// What the signed bytes start with. The protocol has nothing to do with SSH:
/// the name is from when only SSH carried it. It stays, because an older
/// daemon checks signatures over these bytes and would refuse any other.
const LABEL: &[u8] = b"tender-ssh-v1";
const CALLER: &[u8] = b"caller";

/// An end's key and its signature. Another kind of key would be a field beside these.
#[derive(Serialize, Deserialize)]
struct Proof {
    key: [u8; 32],
    nonce: [u8; 32],
    signature: Vec<u8>,
}

fn transcript(caller_nonce: &[u8; 32], host_nonce: &[u8; 32], host_key: &[u8; 32]) -> Vec<u8> {
    [LABEL, caller_nonce, host_nonce, host_key].concat()
}

/// A key whose holder took part in this conversation. That it is genuine says
/// nothing of whether it is trusted, which is for the host to decide.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Proven {
    pub key: PublicKey,
    pub fingerprint: Fingerprint,
}

/// Why the far end's key is not proven.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NotProven {
    Unreadable(NotAFrame),
    /// Another key than the one expected, which `answered` gave as its own.
    WrongKey {
        answered: Fingerprint,
    },
    /// The key it gave did not sign this conversation.
    NotSigned,
}

impl Display for NotProven {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(error) => error.fmt(f),
            Self::WrongKey { answered } => write!(f, "another instance answered: {}", answered.0),
            Self::NotSigned => f.write_str("the far end did not prove its key"),
        }
    }
}

impl Error for NotProven {}

impl From<NotAFrame> for NotProven {
    fn from(error: NotAFrame) -> Self {
        Self::Unreadable(error)
    }
}

/// The caller's half, once its greeting is made.
pub struct Greeting {
    nonce: [u8; 32],
}

impl Greeting {
    /// The frame to send first. `nonce` is random, and never used again.
    pub fn new(nonce: [u8; 32]) -> Result<(Vec<u8>, Self), NotAFrame> {
        Ok((encode(&nonce)?, Self { nonce }))
    }

    /// Checks the host's answer, and gives the frame that proves `key` to it.
    /// The [`crate::Request`] follows that frame.
    pub fn prove(self, key: &Key, host: &Fingerprint, challenge: &[u8]) -> Result<Vec<u8>, NotProven> {
        let challenge: Proof = decode(challenge)?;
        let answered = fingerprint(&challenge.key);
        if &answered != host {
            return Err(NotProven::WrongKey { answered });
        }
        let transcript = transcript(&self.nonce, &challenge.nonce, &challenge.key);
        if !signed(&challenge.key, &transcript, &challenge.signature) {
            return Err(NotProven::NotSigned);
        }
        let signature = key.sign(&[CALLER, &transcript].concat()).to_vec();
        Ok(encode(&Proof { key: key.public(), nonce: self.nonce, signature })?)
    }
}

/// The host's half, once it has answered a greeting.
pub struct Challenge {
    transcript: Vec<u8>,
}

impl Challenge {
    /// Answers a caller's greeting with the frame that proves `key`. `nonce` is
    /// random, and never used again.
    pub fn new(key: &Key, nonce: [u8; 32], greeting: &[u8]) -> Result<(Vec<u8>, Self), NotAFrame> {
        let transcript = transcript(&decode(greeting)?, &nonce, &key.public());
        let proof = Proof { key: key.public(), nonce, signature: key.sign(&transcript).to_vec() };
        Ok((encode(&proof)?, Self { transcript }))
    }

    /// Who the caller is, from its proof.
    pub fn verify(self, proof: &[u8]) -> Result<Proven, NotProven> {
        let proof: Proof = decode(proof)?;
        if !signed(&proof.key, &[CALLER, &self.transcript].concat(), &proof.signature) {
            return Err(NotProven::NotSigned);
        }
        Ok(Proven { key: PublicKey::from_bytes(&proof.key), fingerprint: fingerprint(&proof.key) })
    }
}

//! Each end proves its key to the other before anything is asked. The caller
//! knows the host's key beforehand; the host learns the caller's here.

use std::{
    error::Error,
    fmt::{self, Display, Formatter},
};

use serde::{Deserialize, Serialize};
use tender_types::Fingerprint;

use crate::{
    Key, NotAFrame, decode, encode,
    key::{fingerprint, signed},
};

/// What the signed bytes start with. The protocol has nothing to do with SSH:
/// the name is from when only SSH carried it. It stays, because an older
/// daemon checks signatures over these bytes and would refuse any other.
const MACHINE: &[u8] = b"tender-ssh-v1";
/// The same to a hub, so that a proof made to one never stands for the other.
const HUB: &[u8] = b"tender-hub-v1";
const CALLER: &[u8] = b"caller";

/// An end's key and its signature. Another kind of key would be a field beside these.
#[derive(Serialize, Deserialize)]
struct Proof {
    key: [u8; 32],
    nonce: [u8; 32],
    signature: Vec<u8>,
}

fn transcript(label: &[u8], caller_nonce: &[u8; 32], host_nonce: &[u8; 32], host_key: &[u8; 32]) -> Vec<u8> {
    [label, caller_nonce, host_nonce, host_key].concat()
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
    label: &'static [u8],
    nonce: [u8; 32],
}

impl Greeting {
    /// The frame to send first. `nonce` is random, and never used again.
    pub fn new(nonce: [u8; 32]) -> (Vec<u8>, Self) {
        Self::labelled(MACHINE, nonce)
    }

    /// As [`Greeting::new`], to a hub.
    pub fn to_hub(nonce: [u8; 32]) -> (Vec<u8>, Self) {
        Self::labelled(HUB, nonce)
    }

    fn labelled(label: &'static [u8], nonce: [u8; 32]) -> (Vec<u8>, Self) {
        (encode(&nonce).expect("32 numbers fit in a frame"), Self { label, nonce })
    }

    /// Checks the host's answer, and gives what the caller's own key must sign.
    /// A key that never leaves its store signs it there, in its own time.
    pub fn check(self, host: &Fingerprint, challenge: &[u8]) -> Result<ToSign, NotProven> {
        let challenge: Proof = decode(challenge)?;
        let answered = fingerprint(&challenge.key);
        if &answered != host {
            return Err(NotProven::WrongKey { answered });
        }
        let transcript = transcript(self.label, &self.nonce, &challenge.nonce, &challenge.key);
        if !signed(&challenge.key, &transcript, &challenge.signature) {
            return Err(NotProven::NotSigned);
        }
        Ok(ToSign { message: [CALLER, &transcript].concat(), nonce: self.nonce })
    }

    /// [`Greeting::check`] and [`ToSign::signed`] at once, with a key at hand.
    pub fn prove(self, key: &Key, host: &Fingerprint, challenge: &[u8]) -> Result<Vec<u8>, NotProven> {
        let to_sign = self.check(host, challenge)?;
        let signature = key.sign(to_sign.message());
        Ok(to_sign.signed(key.public_bytes(), signature)?)
    }
}

/// The caller's half, once the host's key is proven.
pub struct ToSign {
    message: Vec<u8>,
    nonce: [u8; 32],
}

impl ToSign {
    pub fn message(&self) -> &[u8] {
        &self.message
    }

    /// The frame that proves the Ed25519 `key` to the host, given its signature
    /// of [`ToSign::message`]. The [`crate::Request`] follows that frame.
    pub fn signed(self, key: [u8; 32], signature: [u8; 64]) -> Result<Vec<u8>, NotAFrame> {
        encode(&Proof { key, nonce: self.nonce, signature: signature.to_vec() })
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
        Self::labelled(MACHINE, key, nonce, greeting)
    }

    /// As [`Challenge::new`], by a hub.
    pub fn by_hub(key: &Key, nonce: [u8; 32], greeting: &[u8]) -> Result<(Vec<u8>, Self), NotAFrame> {
        Self::labelled(HUB, key, nonce, greeting)
    }

    fn labelled(label: &[u8], key: &Key, nonce: [u8; 32], greeting: &[u8]) -> Result<(Vec<u8>, Self), NotAFrame> {
        let transcript = transcript(label, &decode(greeting)?, &nonce, &key.public_bytes());
        let proof = Proof { key: key.public_bytes(), nonce, signature: key.sign(&transcript).to_vec() };
        Ok((encode(&proof)?, Self { transcript }))
    }

    /// Who the caller is, from its proof. That its key is genuine says nothing of
    /// whether it is trusted, which is for the host to decide.
    pub fn verify(self, proof: &[u8]) -> Result<Fingerprint, NotProven> {
        let proof: Proof = decode(proof)?;
        if !signed(&proof.key, &[CALLER, &self.transcript].concat(), &proof.signature) {
            return Err(NotProven::NotSigned);
        }
        Ok(fingerprint(&proof.key))
    }
}

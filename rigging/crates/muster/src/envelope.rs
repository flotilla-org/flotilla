//! DSSE 1.0 envelopes signed with Ed25519.

use std::{collections::BTreeSet, fmt};

use ed25519_dalek::{Signer, SigningKey};
use flotilla_cbor::{Bytes, Limits};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{ChangeId, Key, Refusal};

/// A payload is small: a long device list is a few kilobytes.
pub(crate) const LIMITS: Limits = Limits { max_message: 64 * 1024, max_depth: 16, max_elements: 1024, max_byte_string: 64 * 1024 };

/// A DSSE envelope. The payload is kept and copied exactly as signed, never re-encoded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signed {
    pub payload_type: String,
    pub payload: Bytes,
    pub signatures: Vec<Signature>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signature {
    pub key: Key,
    pub sig: Bytes,
}

impl Signed {
    /// The SHA-256 of what was signed. A change's id, or what an offer is known by.
    pub fn id(&self) -> ChangeId {
        ChangeId::of(&signed_bytes(&self.payload_type, &self.payload.0))
    }

    /// The payload, once every key in `signers(payload)` is known to have signed it and no other
    /// has. The signatures are checked over the received bytes before anything is done with them.
    pub(crate) fn open<T: Content>(&self, payload_type: &str, signers: impl FnOnce(&T) -> Result<Vec<Key>, Refusal>) -> Result<T, Refusal> {
        if self.payload_type != payload_type {
            return Err(Refusal::PayloadType(self.payload_type.clone()));
        }
        let signed_by = self.signed_by()?;
        let payload: T = flotilla_cbor::from_slice(&self.payload.0, &LIMITS).map_err(|error| Refusal::Unreadable(error.to_string()))?;
        // One content has one encoding, so no two readers can take the same bytes differently.
        if payload.understood() && !flotilla_cbor::to_vec(&payload, &LIMITS).is_ok_and(|bytes| bytes == self.payload.0) {
            return Err(Refusal::OddlyEncoded);
        }
        exactly(signed_by, signers(&payload)?)?;
        Ok(payload)
    }

    /// The keys that signed these bytes. One bad signature spoils them all.
    fn signed_by(&self) -> Result<BTreeSet<&Key>, Refusal> {
        let message = signed_bytes(&self.payload_type, &self.payload.0);
        let mut signed_by = BTreeSet::new();
        for Signature { key, sig } in &self.signatures {
            let bad = || Refusal::BadSignature(key.clone());
            let signature = ed25519_dalek::Signature::from_slice(&sig.0).map_err(|_| bad())?;
            key.verifying()?.verify_strict(&message, &signature).map_err(|_| bad())?;
            if !signed_by.insert(key) {
                return Err(Refusal::ExtraSignature(key.clone()));
            }
        }
        Ok(signed_by)
    }
}

fn exactly(mut signed_by: BTreeSet<&Key>, signers: Vec<Key>) -> Result<(), Refusal> {
    for key in signers {
        if !signed_by.remove(&key) {
            key.verifying()?;
            return Err(Refusal::NotSignedBy(key));
        }
    }
    signed_by.first().map_or(Ok(()), |key| Err(Refusal::ExtraSignature((*key).clone())))
}

/// What a payload says.
pub(crate) trait Content: Serialize + DeserializeOwned {
    /// Whether this build can write it again. A kind of change it doesn't know it can't.
    fn understood(&self) -> bool {
        true
    }
}

/// DSSE's pre-authentication encoding.
fn signed_bytes(payload_type: &str, payload: &[u8]) -> Vec<u8> {
    let mut bytes = format!("DSSEv1 {} {payload_type} {} ", payload_type.len(), payload.len()).into_bytes();
    bytes.extend_from_slice(payload);
    bytes
}

/// A payload waiting for its signatures. The keys may be held elsewhere, such as in a keychain or
/// by Tender: sign [`Unsigned::message`] there and bring the result to [`Unsigned::with`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsigned {
    payload_type: &'static str,
    payload: Vec<u8>,
    signers: Vec<Key>,
}

impl Unsigned {
    pub(crate) fn new<T: Serialize>(payload_type: &'static str, payload: &T, signers: Vec<Key>) -> Result<Self, Refusal> {
        let payload = flotilla_cbor::to_vec(payload, &LIMITS).map_err(|error| Refusal::Unreadable(error.to_string()))?;
        Ok(Self { payload_type, payload, signers })
    }

    /// The keys that must all sign.
    pub fn signers(&self) -> &[Key] {
        &self.signers
    }

    pub fn payload_type(&self) -> &str {
        self.payload_type
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// The bytes each of them signs.
    pub fn message(&self) -> Vec<u8> {
        signed_bytes(self.payload_type, &self.payload)
    }

    /// One of the signatures it needs, by a key held here.
    pub fn signature(&self, key: &SecretKey) -> Signature {
        Signature { key: key.key(), sig: Bytes(key.0.sign(&self.message()).to_vec()) }
    }

    /// The envelope with these signatures, if they are the ones it needs.
    pub fn with(self, signatures: Vec<Signature>) -> Result<Signed, Refusal> {
        let signed = Signed { payload_type: self.payload_type.to_owned(), payload: Bytes(self.payload), signatures };
        exactly(signed.signed_by()?, self.signers)?;
        Ok(signed)
    }

    /// Signs with keys held here.
    pub fn sign(self, keys: &[&SecretKey]) -> Result<Signed, Refusal> {
        let signatures = keys.iter().map(|key| self.signature(key)).collect();
        self.with(signatures)
    }
}

/// An Ed25519 private key, erased from memory when dropped.
#[derive(Clone)]
pub struct SecretKey(SigningKey);

impl SecretKey {
    /// The key made from 32 random bytes.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(SigningKey::from_bytes(&seed))
    }

    pub fn key(&self) -> Key {
        Key::ed25519(&self.0.verifying_key())
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretKey(of {})", self.key())
    }
}

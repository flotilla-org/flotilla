use std::fmt;

use ed25519_dalek::VerifyingKey;
use rigging_address::{Address, Kind};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Refusal;

pub const PERSON: Kind = Kind::new("person");
pub const DEVICE: Kind = Kind::new("device");
pub const AGENT: Kind = Kind::new("agent");
pub const SERVICE: Kind = Kind::new("service");

/// Text that is not the id it was read as.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{text:?} is not {wanted}")]
pub struct InvalidId {
    text: String,
    wanted: &'static str,
}

/// A text newtype that is checked however it is made, serde included.
macro_rules! checked_text {
    ($(#[$doc:meta])* $name:ident, $wanted:literal, $check:expr) => {
        $(#[$doc])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidId;
            fn try_from(text: String) -> Result<Self, InvalidId> {
                let check: fn(&str) -> bool = $check;
                if check(&text) { Ok(Self(text)) } else { Err(InvalidId { text, wanted: $wanted }) }
            }
        }

        impl std::str::FromStr for $name {
            type Err = InvalidId;
            fn from_str(text: &str) -> Result<Self, InvalidId> {
                text.to_owned().try_into()
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self.0)
            }
        }
    };
}

fn is_digest(text: &str) -> bool {
    text.len() == 64 && is_lower_hex(text)
}

pub(crate) fn is_lower_hex(text: &str) -> bool {
    text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

checked_text! {
    /// A change's id: the SHA-256 of the exact bytes that were signed.
    ChangeId, "a change's id: 64 lowercase hex digits", is_digest
}

checked_text! {
    /// The SHA-256 of a key's raw bytes, as Tender names its instances.
    Fingerprint, "a key's fingerprint: 64 lowercase hex digits", is_digest
}

checked_text! {
    /// What a person is called in one fleet. Too short to be mistaken for an id.
    ShortName, "a short name: 1 to 32 of a-z, 0-9 and -, starting with a letter", |text| {
        (1..=32).contains(&text.len())
            && text.starts_with(|c: char| c.is_ascii_lowercase())
            && text.bytes().all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
    }
}

checked_text! {
    /// A public key, `<algorithm>:<hex>`. The key fixes the algorithm, so no message ever chooses
    /// how it is checked. A key of an algorithm this build doesn't know can be read, and every
    /// change that uses one is refused.
    Key, "a key: <algorithm>:<lowercase hex>", |text| {
        text.split_once(':').is_some_and(|(algorithm, hex)| {
            !algorithm.is_empty()
                && algorithm.bytes().all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
                && !hex.is_empty()
                && hex.len() <= 8192
                && hex.len() % 2 == 0
                && is_lower_hex(hex)
        })
    }
}

impl ChangeId {
    pub(crate) fn of(signed_bytes: &[u8]) -> Self {
        Self(hex(&Sha256::digest(signed_bytes)))
    }
}

impl Key {
    pub(crate) fn ed25519(key: &VerifyingKey) -> Self {
        Self(format!("ed25519:{}", hex(key.as_bytes())))
    }

    /// The key as one that can check signatures.
    ///
    /// A point of small order would accept a signature nobody made, and a point with a second
    /// spelling would give one key two fingerprints. Both are refused.
    pub(crate) fn verifying(&self) -> Result<VerifyingKey, Refusal> {
        let Some(("ed25519", hex)) = self.0.split_once(':') else { return Err(Refusal::UnknownAlgorithm(self.clone())) };
        let bad = || Refusal::BadKey(self.clone());
        let bytes: [u8; 32] = unhex(hex).try_into().map_err(|_| bad())?;
        let key = VerifyingKey::from_bytes(&bytes).map_err(|_| bad())?;
        if key.is_weak() || key.to_edwards().compress().to_bytes() != bytes {
            return Err(bad());
        }
        Ok(key)
    }

    pub fn fingerprint(&self) -> Fingerprint {
        let (_, digits) = self.0.split_once(':').expect("a checked key");
        Fingerprint(hex(&Sha256::digest(unhex(digits))))
    }
}

/// A person: the id of the first change in their device list.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PersonId(pub ChangeId);

impl PersonId {
    pub fn address(&self) -> Address {
        address(PERSON, self.0.as_str())
    }

    /// The person's device whose key this is.
    pub fn device_address(&self, key: &Key) -> Address {
        self.address().child(DEVICE, key.fingerprint().as_str()).expect("a fingerprint is a segment value")
    }

    /// The person `address` names, if it is a person's address and nothing more.
    pub fn from_address(address: &Address) -> Option<Self> {
        let whole = address.kind() == PERSON && address.segments().len() == 1 && address.about().is_none();
        whole.then(|| address.name().parse().ok().map(Self)).flatten()
    }
}

impl fmt::Display for PersonId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A fleet: the id of the first change in its roster.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FleetId(pub ChangeId);

impl fmt::Display for FleetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

pub(crate) fn address(kind: Kind<'_>, id: &str) -> Address {
    Address::root(kind, id).expect("an id is a segment value")
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
        write!(text, "{byte:02x}").expect("writing to a string");
        text
    })
}

/// The bytes of checked hex.
fn unhex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .chunks(2)
        .map(|pair| pair.iter().fold(0, |byte, digit| byte << 4 | (*digit as char).to_digit(16).expect("checked hex") as u8))
        .collect()
}

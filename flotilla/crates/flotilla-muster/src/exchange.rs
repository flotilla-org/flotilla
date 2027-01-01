//! What two machines tell each other about people. Whoever asks says what it has and gives what it
//! thinks the other lacks; the answer says what the other has and gives what the asker lacks. Each
//! side checks every change it is given, whoever gave it.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_cbor::Limits;
use muster::{ChangeId, FleetId, Have, PersonId, Signed};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

/// Where a home takes an [`Exchange`], as CBOR, by POST.
pub const EXCHANGE_PATH: &str = "/v1/people/exchange";

/// The most one message holds: a fleet's whole roster and its people's device lists many times over.
pub const BODY_LIMIT: usize = 16 * 1024 * 1024;

const LIMITS: Limits = Limits { max_message: BODY_LIMIT, max_depth: 24, max_elements: 1 << 20, max_byte_string: 64 * 1024 };

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exchange {
    #[serde(default)]
    pub have: Have,
    #[serde(default)]
    pub changes: Vec<Signed>,
    /// Asks for all the home holds, whatever fleet it is of. Only its own account is told.
    #[serde(default)]
    pub everything: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exchanged {
    #[serde(default)]
    pub have: Have,
    #[serde(default)]
    pub changes: Vec<Signed>,
    /// What it was given and did not keep.
    #[serde(default)]
    pub not_kept: Vec<NotKept>,
    #[serde(default)]
    pub fleet: FleetSays,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotKept {
    pub id: ChangeId,
    pub why: String,
}

/// What a home's charter says of its fleet, for a person's machine to go by.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetSays {
    #[serde(default)]
    pub name: Option<String>,
    /// The fleet's homes, by their instances' fingerprints: which fleet of its name it is.
    #[serde(default)]
    pub home_instances: BTreeSet<String>,
    /// None before the fleet has moved: its charter still lists its people itself.
    #[serde(default)]
    pub roster: Option<FleetId>,
    #[serde(default)]
    pub names_before: BTreeMap<String, PersonId>,
    /// The people the charter itself lists, each with their instances' fingerprints.
    #[serde(default)]
    pub listed: BTreeMap<String, Vec<String>>,
    /// The fleet's homes, for a person's machine to trust: it dials one, and reaches the rest
    /// through it. Those whose key this home knows.
    #[serde(default)]
    pub homes: Vec<FleetHome>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetHome {
    pub name: String,
    /// Its Tender instance's public key, in hex.
    pub key: String,
}

/// Who gives and asks, which decides what is taken from them and what they are told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asker {
    /// This machine's own account: it keeps its person's list here, and copies of other fleets'.
    Account,
    /// A home or a person of the fleet.
    Member,
    /// Someone this home trusts and can't name, as it has lost the fleet's roster. What they give is
    /// checked as any change is, and they are told which roster that is and nothing else.
    GivingBack,
}

pub fn encode<T: Serialize>(message: &T) -> Result<Vec<u8>, String> {
    flotilla_cbor::to_vec(message, &LIMITS).map_err(|error| error.to_string())
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    flotilla_cbor::from_slice(bytes, &LIMITS).map_err(|error| error.to_string())
}

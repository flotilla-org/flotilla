//! The records, exactly as they are signed.

use std::collections::BTreeSet;

use rigging_address::Address;
use serde::{Deserialize, Serialize};

use crate::{ChangeId, FleetId, Key, PersonId, ShortName, Signed};

/// "I agree to be added here", signed by whoever is being added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer<T> {
    /// The person or fleet it is for; no other accepts it.
    pub to: ChangeId,
    /// 16 random bytes in hex. Each offer is used once.
    pub nonce: String,
    pub offer: T,
}

/// What an [`Offer`] can hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OfferedThing {
    Device(Device),
    /// The membership, and the device of theirs that signs the offer.
    Membership(Membership, Key),
    Worker(Worker),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    /// Every fleet the person joins can see it.
    pub label: String,
    /// Signs changes.
    pub key: Key,
    /// Other keys the device connects with, such as its Tender instance's. Each signs the
    /// device's first change or offer too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen_as: Vec<Key>,
}

impl Device {
    pub fn keys(&self) -> impl Iterator<Item = &Key> {
        [&self.key].into_iter().chain(&self.seen_as)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Membership {
    pub person: PersonId,
    pub name: ShortName,
}

/// An agent or a service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Worker {
    pub kind: WorkerKind,
    pub label: String,
    /// A person or a project.
    pub works_for: Address,
    pub keys: Vec<Key>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkerKind {
    Agent,
    Service,
}

/// One change to a person's device list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceChange {
    /// Whose list; none only in the first change.
    pub list: Option<PersonId>,
    /// The newest changes its author had seen.
    pub after: BTreeSet<ChangeId>,
    /// Who made it: a device's key, or the recovery code's.
    pub by: Key,
    /// The author's clock; shown, never used to decide anything.
    pub at: String,
    pub action: DeviceAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum DeviceAction {
    /// `code` is the recovery code's public key.
    Begin {
        device: Device,
        code: Key,
    },
    /// Holds an `Offer<Device>`.
    AddDevice {
        offer: Signed,
    },
    RemoveDevice {
        device: Key,
    },
    /// Replaces the whole list and the code. Each entry holds an `Offer<Device>`.
    Recover {
        devices: Vec<Signed>,
        code: Key,
    },
    /// A kind of change this build doesn't know. It is kept and passed on, and changes nothing.
    #[serde(other, skip_serializing)]
    Unknown,
}

/// One change to a fleet's roster.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RosterChange {
    /// Whose roster; none only in the first change.
    pub roster: Option<FleetId>,
    /// The newest changes its author had seen.
    pub after: BTreeSet<ChangeId>,
    pub by: Author,
    /// The author's clock; shown, never used to decide anything.
    pub at: String,
    pub action: RosterAction,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Author {
    pub person: PersonId,
    pub device: Key,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum RosterAction {
    Begin {
        label: String,
        nonce: String,
        first: Membership,
    },
    /// Holds an `Offer<Membership>`, signed by one of the person's devices.
    AddPerson {
        offer: Signed,
    },
    RenamePerson {
        person: PersonId,
        name: ShortName,
    },
    RemovePerson {
        person: PersonId,
    },
    /// Holds an `Offer<Worker>`, signed by each of its keys.
    AddWorker {
        offer: Signed,
    },
    RemoveWorker {
        worker: ChangeId,
    },
    /// "We take their device list as of here."
    Settle {
        person: PersonId,
        heads: BTreeSet<ChangeId>,
    },
    /// A kind of change this build doesn't know. It is kept and passed on, and changes nothing.
    #[serde(other, skip_serializing)]
    Unknown,
}

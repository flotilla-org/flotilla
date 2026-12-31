//! Muster: which person, agent or service does this key belong to?
//!
//! It keeps two kinds of record, both made of signed changes: a person's **device list** and a
//! fleet's **roster**. `DESIGN.md` beside this crate says why they have the shapes they do.
//!
//! - [`Keeper`] holds the records. It checks every change it is given ([`Keeper::receive`]),
//!   answers [`Keeper::who`], drafts new changes, and works out what another keeper lacks
//!   ([`Keeper::have`], [`Keeper::lacking`]).
//! - [`Store`] is what the program using this provides; [`MemoryStore`] is one, and [`contract`]
//!   tests any other.
//! - Nothing here reads a clock, draws random numbers, or touches a network. The caller passes
//!   the time and the randomness in.
//!
//! ```
//! use muster::{Device, Keeper, MemoryStore, RecoveryCode, SecretKey, begin_person};
//!
//! let kiwi = SecretKey::from_seed([1; 32]); // 32 random bytes in earnest
//! let code = RecoveryCode::from_entropy([2; 16]);
//! let device = Device { label: "kiwi".into(), key: kiwi.key(), seen_as: vec![] };
//! let begin = begin_person(device, &code.secret().key(), "2027-01-04T10:01:00Z")?.sign(&[&kiwi])?;
//!
//! let mut keeper = Keeper::open(MemoryStore::default())?;
//! let receipts = keeper.receive(vec![begin])?;
//! assert!(receipts[0].outcome.is_held());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod code;
pub mod contract;
mod devices;
mod envelope;
mod graph;
mod ids;
mod keeper;
mod open;
mod records;
mod refusal;
mod roster;
mod rules;
mod store;

pub use code::{NotACode, RecoveryCode};
pub use envelope::{SecretKey, Signature, Signed, Unsigned};
pub use ids::{AGENT, ChangeId, DEVICE, Fingerprint, FleetId, InvalidId, Key, PERSON, PersonId, SERVICE, ShortName};
pub use keeper::{Have, Keeper, OpenError, Outcome, Receipt, WaitingFor, Who, begin_fleet, begin_person};
pub use open::{About, check_number};
pub use records::{
    Author, Device, DeviceAction, DeviceChange, Membership, Offer, OfferedThing, RosterAction, RosterChange, Worker, WorkerKind,
};
pub use refusal::Refusal;
pub use roster::{Choices, Member, Standing, Unsettled, WorkerEntry};
pub use store::{Held, MemoryStore, Record, Store};

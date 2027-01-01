//! A fleet's people, as Muster has them (#5370): the changes a home or a person's machine holds in
//! `muster.sqlite`, who a Tender key belongs to, what a person is called, and the exchange that
//! gives each machine what it lacks. It reaches no network: the daemon and `flotilla-people` carry
//! an [`Exchange`] between machines.

mod ask;
mod exchange;
mod people;

pub use ask::{ask, Unanswered};
pub use exchange::{decode, encode, Asker, Exchange, Exchanged, FleetHome, FleetSays, NotKept, BODY_LIMIT, EXCHANGE_PATH};
pub use muster;
pub use muster_sqlite::FILE_NAME;
pub use people::{roster_label, Caller, Charter, FleetPerson, People, Records, TrustedKeys};

//! Who calls on the main socket. Tender connects to the published main socket from a client socket
//! of its own, one per connection, and names the instance behind it out of band. A process of this
//! machine connects without binding a name, and keeps the main socket's authentication.
//!
//! The fleet's designation says who an instance is (#4981): a home's daemon is a host caller, and
//! a person's instance is that person, through that instance. Any other instance is refused, and
//! so is every instance while the designation lists no home (#5372).

use std::path::{Path, PathBuf};

use flotilla_protocol::CallerHost;
use tokio::net::UnixStream;

use crate::{
    fleet_members::{FleetMembers, Member},
    runtime::tender_link::TenderControl,
};

/// The caller on one connection to the main socket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MainSocketCaller {
    /// A process of this machine.
    Local,
    /// Another host's flotillad, through this host's front door.
    Host(CallerHost),
    /// A person of the fleet, through one of their Tender instances.
    Person(CallerPerson),
    /// An instance this host's Tender trusts, while this host has lost the roster that would say
    /// whose it is. It may give that back, and nothing else ([`GIVES_BACK_ONLY`]).
    GivingBack(CallerHost),
}

/// Why an instance that may only give the fleet's people back is refused anything else.
pub const GIVES_BACK_ONLY: &str =
    "this home has lost its fleet's roster, so it knows none of its people: `flotilla people sync` gives it back";

/// A person of the fleet, and the instance, as this host's Tender names it, they call through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallerPerson {
    /// What records say of them: their Muster id, or before the fleet's move their name.
    pub person: String,
    /// What to call them.
    pub name: String,
    pub via: CallerHost,
}

impl MainSocketCaller {
    /// How the caller is shown on its connection's span: `host:<name>`, or `<person> via <instance>`.
    pub fn label(&self) -> Option<String> {
        match self {
            Self::Local => None,
            Self::Host(host) => Some(format!("host:{}", host.name)),
            Self::Person(person) => Some(format!("{} via {}", person.name, person.via.name)),
            Self::GivingBack(host) => Some(format!("not known via {}", host.name)),
        }
    }
}

impl MainSocketCaller {
    /// Runs `connection`, the serving of this caller's connection, so that every span of it names a
    /// Tender caller: `caller=host:<name>` or `caller=<person> via <instance>`.
    pub async fn serving<F: std::future::Future>(&self, connection: F) -> F::Output {
        match self.label() {
            Some(caller) => tracing::Instrument::instrument(connection, tracing::info_span!("tender_caller", %caller)).await,
            None => connection.await,
        }
    }
}

/// The caller on `stream`, a connection to the main socket, or why it is refused. A connection from
/// a named socket is Tender's: `tender`, this account's Tender runtime directory, names the instance
/// behind it, and `members` says who that instance is to the fleet.
pub async fn main_socket_caller(
    stream: &UnixStream,
    tender: &Result<PathBuf, String>,
    members: &FleetMembers,
) -> Result<MainSocketCaller, String> {
    let peer = stream.peer_addr().map_err(|error| format!("the caller's socket address is unavailable: {error}"))?;
    match peer.as_pathname() {
        None => Ok(MainSocketCaller::Local),
        Some(socket) => named_caller(socket, tender, members).await,
    }
}

async fn named_caller(socket: &Path, tender: &Result<PathBuf, String>, members: &FleetMembers) -> Result<MainSocketCaller, String> {
    let unnamed = |why: String| format!("the caller at {} is refused: {why}", socket.display());
    let runtime = tender.as_ref().map_err(|reason| unnamed(format!("this host reaches no Tender instance to name it ({reason})")))?;
    // Tender is another process: the runtime waits on it as its own work.
    let _busy = rigging_process::busy::busy();
    let control = TenderControl::open(runtime).map_err(unnamed)?;
    let caller = control
        .caller(socket)
        .await
        .map_err(|error| unnamed(format!("this host's Tender instance did not answer who it is ({error})")))?
        .ok_or_else(|| unnamed("this host's Tender instance names no caller there".to_owned()))?;
    let trusted =
        control.trusted().await.map_err(|error| unnamed(format!("this host's Tender instance did not list its members ({error})")))?;
    let named = trusted.into_iter().find(|member| member.fingerprint == caller.instance).map(|member| member.instance.name);
    let fingerprint = caller.instance.0;
    let trusted = named.is_some();
    let instance = CallerHost { name: named.unwrap_or_else(|| fingerprint.clone()), instance: fingerprint.clone() };
    match members.member(&fingerprint).await {
        Ok(Member::Home) => Ok(MainSocketCaller::Host(instance)),
        Ok(Member::Person(person)) => Ok(MainSocketCaller::Person(CallerPerson { person: person.id, name: person.name, via: instance })),
        Err(_) if trusted && members.takes_back().await.map_err(unnamed)? => Ok(MainSocketCaller::GivingBack(instance)),
        Err(reason) => Err(unnamed(reason)),
    }
}

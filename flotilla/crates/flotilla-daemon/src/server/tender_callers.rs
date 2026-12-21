//! Who calls on the main socket. Tender connects to the published main socket from a client socket
//! of its own, one per connection, and names the instance behind it out of band. A process of this
//! machine connects without binding a name, and keeps the main socket's authentication.
//!
//! The fleet's designation says who an instance is (#4981): a home's daemon is a host caller, and
//! a person's instance is that person, through that instance. Any other instance is refused.

use std::path::{Path, PathBuf};

use flotilla_protocol::CallerHost;
use flotilla_resources::FleetMember;
use tokio::net::UnixStream;

use crate::{fleet_members::FleetMembers, runtime::tender_link::TenderControl};

/// The caller on one connection to the main socket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MainSocketCaller {
    /// A process of this machine.
    Local,
    /// Another host's flotillad, through this host's front door.
    Host(CallerHost),
    /// A person of the fleet, through one of their Tender instances.
    Person(CallerPerson),
}

/// A person of the fleet, and the instance, as this host's Tender names it, they call through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallerPerson {
    pub person: String,
    pub via: CallerHost,
}

impl MainSocketCaller {
    /// How the caller is shown on its connection's span: `host:<name>`, or `<person> via <instance>`.
    pub fn label(&self) -> Option<String> {
        match self {
            Self::Local => None,
            Self::Host(host) => Some(format!("host:{}", host.name)),
            Self::Person(person) => Some(format!("{} via {}", person.person, person.via.name)),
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
    let members_now = members.designation().await.map_err(unnamed)?;
    let trusted =
        control.trusted().await.map_err(|error| unnamed(format!("this host's Tender instance did not list its members ({error})")))?;
    let named = trusted.into_iter().find(|member| member.fingerprint == caller.instance).map(|member| member.instance.name);
    let fingerprint = caller.instance.0;
    let Some(designation) = members_now else {
        // Shim `undesignated-front-door` (see `fleet_members`): with no home listed, every member
        // of the Trusted Group is a host, as before #4981.
        let name = named.ok_or_else(|| unnamed(format!("instance {fingerprint} is no member of this host's Trusted Group")))?;
        return Ok(MainSocketCaller::Host(CallerHost { name, instance: fingerprint }));
    };
    let member = designation
        .member(&fingerprint)
        .ok_or_else(|| unnamed(format!("instance {fingerprint} is neither a home nor a person's instance of this fleet")))?;
    let instance = CallerHost { name: named.unwrap_or_else(|| fingerprint.clone()), instance: fingerprint.clone() };
    Ok(match member {
        FleetMember::Home => MainSocketCaller::Host(instance),
        FleetMember::Person(person) => MainSocketCaller::Person(CallerPerson { person: person.to_owned(), via: instance }),
    })
}

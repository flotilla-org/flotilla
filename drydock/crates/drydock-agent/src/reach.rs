//! "Try these destinations": the agent attempts each target as the user it
//! runs as and reports, per target, what happened. Nothing is configured per
//! provider and no script is injected; the caller supplies the targets.
//! Callers are trusted: the route is on the agent's control socket, which only
//! drydockd reaches, and it will probe any host:port and any resolver named.
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

#[cfg(unix)]
mod probe;
#[cfg(unix)]
pub use probe::attempt;
#[cfg(unix)]
pub(crate) use probe::try_destinations;

/// The longest a single target may take, whatever the request asks.
pub const MAX_TIMEOUT_MS: u64 = 60_000;
/// How long each target gets when the request names no timeout.
pub const DEFAULT_TIMEOUT_MS: u64 = 5_000;

/// One thing to try. On the wire: `{"tcp": {"host": "example.com", "port": 443}}`
/// or `{"dns": {"name": "example.com", "resolver": "1.1.1.1:53"}}`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// Open a TCP connection to `host:port`, resolving `host` first when it
    /// is a name.
    Tcp { host: String, port: u16 },
    /// Look up `name`'s addresses, through the vessel's own resolver, or
    /// through `resolver` when given. A named resolver is asked for A
    /// records only, so an IPv6-only name reports as not resolved there.
    Dns {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolver: Option<SocketAddr>,
    },
}

/// The body of `POST /destinations/attempts`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attempt {
    pub targets: Vec<Target>,
    /// How long each target gets, in milliseconds. Absent: 5000. At most 60000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// What happened to one target.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// A TCP connection opened, or a DNS answer carried an address.
    Reached,
    /// The peer actively refused the connection (or the resolver's port was closed).
    Refused,
    /// Nothing answered within the timeout.
    TimedOut,
    /// The name has no address: the resolver said so, or no resolver could be asked.
    NameNotResolved,
    /// Any other failure, such as an unreachable network; `detail` says which.
    Failed,
}

/// The typed result for one target.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attempted {
    pub target: Target,
    pub outcome: Outcome,
    pub elapsed_ms: u64,
    /// For TCP, the address connected or last tried; for DNS, the first
    /// address the lookup returned. Absent when none was reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The reply: which user the agent ran the attempts as, and one result per
/// target, in request order.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attempts {
    pub user: Identity,
    pub results: Vec<Attempted>,
}

/// The user the agent runs as (the effective user).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Identity {
    pub uid: u32,
    /// Absent when the passwd database has no entry for the uid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

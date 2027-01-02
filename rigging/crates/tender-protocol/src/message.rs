use std::{
    collections::BTreeSet,
    error::Error as StdError,
    fmt::{self, Display, Formatter},
};

use serde::{Deserialize, Serialize};
use tender_types::{BindingState, Fingerprint, Label, Publication, PublicationId};

/// What a caller asks, once both keys are proven.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum Request {
    Publish(PublishRequest),
    Accept(Lease),
    Browse,
    Watch,
    Connect(PublicationId),
    Bind(PublicationId),
    Disconnect(Lease),
    Withdraw(Lease),
    /// Carry the stream to `host`. The requester authenticated as itself; once
    /// the stream opens, the original caller authenticates end to end.
    Relay {
        host: Fingerprint,
        hops: u8,
    },
    /// Hold this stream as a link between the two instances: after `Open`
    /// both ends write link frames on it.
    Link,
    /// The stream the end that accepted a link asked its dialer for with this
    /// token. After `Open` the requester serves it, and the end that asked
    /// is the client.
    Adopt(u64),
}

/// The host's answer. To [`Request::Watch`] it gives one `Publications` after another.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum Response {
    Lease(Lease),
    Publications(Vec<Publication>),
    Binding(Binding),
    Open,
    /// An `Accept` opened: the caller and its relay, as the host
    /// authenticated them. Raw bytes follow, as after `Open`.
    Accepted {
        caller: Fingerprint,
        via: Option<Fingerprint>,
    },
    Done,
    Error(Error),
}

/// Publishing an identity whose publisher is unavailable or withdrawn takes it
/// over, under the caller's own grant; a live incumbent always wins.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PublishRequest {
    pub id: PublicationId,
    pub label: Label,
    pub display: String,
    /// `None` is the host's Trusted Group. Either way the grant's ceiling applies.
    pub audience: Option<BTreeSet<Fingerprint>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Lease {
    pub id: PublicationId,
    pub generation: u64,
    pub publisher: Fingerprint,
}

/// A Local Endpoint for a publication, keyed by its identity and the instance
/// that bound it, and shared by every local client of that instance. A
/// takeover or new route keeps the endpoint.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Binding {
    pub publication: PublicationId,
    pub local_endpoint: String,
    pub state: BindingState,
}

/// Why a host refuses. Its words are the protocol's own.
#[derive(Serialize, Deserialize, Debug, Clone, Eq, PartialEq)]
pub enum Error {
    IdentityMismatch,
    UntrustedIntermediary,
    Denied,
    GrantExpired,
    UnknownPublication,
    Unavailable,
    Withdrawn,
    LivePublisher,
    StaleGeneration,
    Deadline,
    Storage,
}

impl Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl StdError for Error {}

//! What a transport brings back for a source's requests, whichever one
//! serves them.

use std::time::Duration;

use crate::message::{DecodeError, Message};
use crate::scope::HostRequest;

/// What a watch brings, for the host to feed its source.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Event {
    /// A message: give it to `source.receive`.
    Message(Message),
    /// Bytes that are not a message; the stream goes on. A live change
    /// they carried is lost, so the source may differ from the server
    /// until its next Resync: show the host's user, or count it.
    Undecodable(DecodeError),
    /// The stream ended, cleanly, with an I/O error once it had opened or
    /// silent for too long: call `source.ended()`, and serve the
    /// request it makes.
    Ended,
    /// An attempt did not open the stream, and the next goes after `wait`:
    /// the `attempt`th failure in a row. `status` is the server's 5xx and
    /// `body` the start of its answer; with no `status`, the connection was
    /// refused or timed out, and `body` says which.
    Retrying {
        attempt: u32,
        wait: Duration,
        status: Option<u16>,
        body: Vec<u8>,
    },
    /// The server answered with a status that is not a success (and not
    /// one retried), or the attempts ran out (with
    /// the last failure's status, `None` if it had none, and body): the
    /// watch is not open, and is not opened again. Call `source.refused()`,
    /// and serve the request it makes: only where it makes none is the
    /// table refused.
    Failed { status: Option<u16>, body: Vec<u8> },
    /// The server's answer to a verb's request for run `invocation`:
    /// give it to `source.verb_answered`.
    Answered {
        invocation: String,
        status: u16,
        body: Vec<u8>,
    },
    /// No answer came to a verb's request for run `invocation`, and none
    /// will: `why` says what failed. Call `source.verb_lost`.
    Lost { invocation: String, why: String },
    /// The transport sent nothing, and will not: the request is not one it
    /// serves, or the options cannot make it.
    Unserved(Unserved),
}

/// Why the transport did not send a request.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Unserved {
    /// A request this transport does not serve, handed back.
    Request(HostRequest),
    /// The base URL is not `http://host[:port][/prefix]`, or has userinfo
    /// (credentials go apart from it), or its prefix is not a valid path.
    Endpoint,
    /// The credential is not a valid HTTP header value.
    Auth,
    /// A Unix socket, where there are none: never on a Unix platform.
    Unix,
    /// A named pipe, where there are none: anywhere but Windows.
    Pipe,
}

impl std::fmt::Display for Unserved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unserved::Request(request) => write!(f, "the transport does not serve {request:?}"),
            Unserved::Endpoint => f.write_str(
                "the base URL must be http://host[:port][/prefix], with no userinfo (credentials go in Auth)",
            ),
            Unserved::Auth => f.write_str("the credential is not a valid HTTP header value"),
            Unserved::Unix => f.write_str("no Unix sockets here"),
            Unserved::Pipe => f.write_str("no named pipes here"),
        }
    }
}

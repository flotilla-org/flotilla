//! Opening a consumer's links and selecting a producer's tracks.

use crate::{
    affordances,
    ffi::{JS_STATUS_ERROR, JS_STATUS_INVALID_ARGUMENT, JS_STATUS_UNSUPPORTED, JsStatus},
    ffi_handshake, ffi_input,
    ffi_local::{self, JsLocalConnection},
    handshake::{self, Kind, Selected},
    input::{
        Mode,
        transport::{Client, ConnectError},
    },
    local::{self, Endpoint, PeerIdentity, Scope, Stream, Transport},
};

/// An open connection to a producer. A Local Endpoint connection carries the
/// server's verified identity; an absolute socket path does not.
pub struct Link {
    pub stream: Stream,
    pub peer: Option<PeerIdentity>,
}

impl Link {
    /// Hand the link to a C setup call that takes a `js_local_connection`.
    /// Only a verified Local Endpoint connection converts.
    pub fn into_ffi(self) -> Option<*mut JsLocalConnection> {
        let peer = self.peer?;
        Some(Box::into_raw(Box::new(JsLocalConnection {
            stream: self.stream,
            peer,
            video_bell: None,
        })))
    }
}

/// Parse an address: a Local Endpoint name, optionally prefixed `session:`
/// (`user:`, the default scope, is also accepted). Names cannot contain ':',
/// so the prefix is unambiguous.
fn endpoint(address: &str, session: bool) -> Result<Endpoint, JsStatus> {
    let (scope, name) = if let Some(name) = address.strip_prefix("session:") {
        (Scope::Session, name)
    } else {
        (Scope::User, address.strip_prefix("user:").unwrap_or(address))
    };
    if name.is_empty() {
        return Err(JS_STATUS_INVALID_ARGUMENT);
    }
    let scope = if session { Scope::Session } else { scope };
    Endpoint::new(scope, name, Transport::LocalStream).map_err(|_| JS_STATUS_INVALID_ARGUMENT)
}

/// Connect to `address`. Jackstay verifies a Local Endpoint's server (ADR
/// 0011). On Unix an absolute socket path is also accepted, the form
/// existing path-bound publications use, unless the link must be
/// session-scoped.
pub fn open(address: &str, session: bool) -> Result<Link, JsStatus> {
    if address.is_empty() {
        return Err(JS_STATUS_INVALID_ARGUMENT);
    }
    #[cfg(unix)]
    if address.starts_with('/') && !session {
        let stream = std::os::unix::net::UnixStream::connect(address).map_err(|_| JS_STATUS_ERROR)?;
        crate::socket_options::suppress_sigpipe(&stream).map_err(|_| JS_STATUS_ERROR)?;
        return Ok(Link { stream, peer: None });
    }
    let connection = local::connect(&endpoint(address, session)?).map_err(|error| ffi_local::status(&error))?;
    let peer = connection.peer().clone();
    Ok(Link {
        stream: connection.into_stream(),
        peer: Some(peer),
    })
}

/// Which of a producer's tracks to take.
#[derive(Clone, Copy, Debug)]
pub struct Want {
    /// The video track, required.
    pub video: bool,
    /// The input track, for cooperative control.
    pub input: bool,
    /// The affordances track.
    pub affordances: bool,
}

/// What the track handshake admitted.
#[derive(Default)]
pub struct Tracks {
    /// The media connection, for setup, when video was selected.
    pub media: Option<Link>,
    pub input: Option<Client>,
    /// Why no input client came back: `JS_STATUS_EMPTY` when none was
    /// selected or offered.
    pub input_status: JsStatus,
    pub affordances: Option<affordances::Host>,
}

/// The v3 track handshake: the producer offers its tracks and this selects
/// the first of each kind wanted. Playback tracks wait for an audio output
/// (docs/design/web-views.md). With nothing to select, the offer is declined
/// and nothing is kept.
pub fn select_tracks(link: Link, want: Want) -> Result<Tracks, handshake::Error> {
    let offered = handshake::connect(link.stream)?;
    let mut selection: Vec<Selected> = Vec::with_capacity(3);
    let (mut video, mut input, mut affordances) = (false, false, false);
    for track in &offered.offer().tracks {
        let (taken, required, write) = match track.kind {
            Kind::Video if want.video && !video => (&mut video, true, false),
            Kind::Input if want.input && !input => (&mut input, false, true),
            Kind::Affordances if want.affordances && !affordances => (&mut affordances, false, false),
            _ => continue,
        };
        *taken = true;
        selection.push(Selected {
            id: track.id,
            required,
            write,
            form: None,
        });
    }
    if want.video && !video {
        return Err(handshake::Error::Protocol("no video track offered"));
    }
    let mut tracks = Tracks {
        input_status: crate::ffi::JS_STATUS_EMPTY,
        ..Tracks::default()
    };
    if selection.is_empty() {
        return Ok(tracks);
    }
    let connected = offered.select(&selection, Mode::Cooperative)?;
    tracks.input_status = match (&connected.input, connected.input_error) {
        (_, Some(error)) => ffi_input::status(error),
        (Some(_), None) => crate::ffi::JS_STATUS_OK,
        (None, None) => crate::ffi::JS_STATUS_EMPTY,
    };
    tracks.input = connected.input;
    tracks.affordances = connected.affordances;
    tracks.media = video.then_some(Link {
        stream: connected.media,
        peer: link.peer,
    });
    Ok(tracks)
}

/// A handshake failure as the C ABI reports it; a missing video track is
/// unsupported.
pub fn handshake_status(error: handshake::Error) -> JsStatus {
    match error {
        handshake::Error::Protocol("no video track offered") => JS_STATUS_UNSUPPORTED,
        error => ffi_handshake::status(error),
    }
}

/// Request cooperative control on a separate input link.
pub fn connect_input(link: Link) -> Result<Client, JsStatus> {
    Client::connect(link.stream, Mode::Cooperative).map_err(|error| match error {
        ConnectError::Admission(error) => ffi_input::status(error),
        ConnectError::Transport(_) => JS_STATUS_ERROR,
    })
}

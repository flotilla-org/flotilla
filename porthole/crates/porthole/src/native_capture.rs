//! Consumer side of a Windows native capture session's attach endpoint.
//!
//! `POST /capture-sessions/surfaces/{id}?native=true` on Windows returns a
//! [`NativeCaptureInfo`] with transport
//! [`NATIVE_ATTACH_TRANSPORT_WINDOWS_LOCAL_ENDPOINT`]: a Jackstay Local
//! Endpoint name in `Session` scope and a per-session attach token. [`open`]
//! connects (verifying the server is this user's process in this logon
//! session), presents the token, selects the session's video track (Jackstay
//! handshake v3) and returns the media stream, which then carries Jackstay's
//! D3D11 setup (`D3d11SetupClient::from_stream`) or CPU setup
//! (`CpuSetupClient::from_stream`), as the returned publication says.

use jackstay::local::{self, Endpoint, Scope, Stream, Transport};
use porthole_protocol::capture_sessions::{
    NATIVE_ATTACH_TRANSPORT_WINDOWS_LOCAL_ENDPOINT, NativeAttachError, NativeCaptureInfo, WindowsNativePublication, exchange_native_attach,
};

/// Why a native attach did not open.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("not a Windows native capture endpoint (transport {0})")]
    Transport(u32),
    #[error("native attach endpoint: {0}")]
    Endpoint(#[from] local::Error),
    #[error("native attach I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("native attach protocol: {0}")]
    Protocol(String),
    #[error("native attach track selection: {0}")]
    Handshake(#[from] jackstay::handshake::Error),
    /// The session refused: wrong token, closed or failed session, or the
    /// connection limit. The message is the daemon's.
    #[error("native attach rejected: {0}")]
    Rejected(String),
}

/// An opened attach connection with its video track selected, ready for
/// Jackstay setup.
#[derive(Debug)]
pub struct Opened {
    pub publication: WindowsNativePublication,
    /// Advances when device loss replaces the session's publication.
    pub epoch: u64,
    pub stream: Stream,
}

/// Connect to a Windows native capture session and present its token.
pub fn open(session_id: &str, native: &NativeCaptureInfo) -> Result<Opened, OpenError> {
    if native.transport_kind != NATIVE_ATTACH_TRANSPORT_WINDOWS_LOCAL_ENDPOINT {
        return Err(OpenError::Transport(native.transport_kind));
    }
    let endpoint = Endpoint::new(Scope::Session, &native.endpoint, Transport::LocalStream)?;
    let mut stream = local::connect(&endpoint)?.into_stream();
    let (publication, epoch) = exchange_native_attach(&mut stream, session_id, &native.attach_token).map_err(|error| match error {
        NativeAttachError::Io(error) => OpenError::Io(error),
        NativeAttachError::Protocol(message) => OpenError::Protocol(message),
        NativeAttachError::Rejected(message) => OpenError::Rejected(message),
    })?;
    Ok(Opened {
        publication,
        epoch,
        stream: crate::capture_tracks::select_video(stream)?,
    })
}

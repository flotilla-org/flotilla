//! Connections to the daemons this process can find and start: those under a
//! runtime root.

use std::path::Path;

use cleat_client::{
    blocking::connect,
    handshake::{Connected, REMOTE_OUTPUT_CONTEXT},
    transport::{ByteStream, Open},
};
use cleat_protocol::packet::{DirectorySnapshot, PacketSubscribeRequest};

use crate::{
    output_admission,
    platform::ipc::{try_connect_session_stream, SessionStream},
    runtime::RuntimeLayout,
    session::connect_daemon,
};

/// Opens the socket of a runtime layout's daemon.
pub(crate) struct RuntimeDaemon(pub(crate) RuntimeLayout);

impl RuntimeDaemon {
    fn connect(&self) -> Result<SessionStream, String> {
        connect_daemon(&self.0).map_err(|err| format!("connect {}: {err}", self.0.socket_path().display()))
    }
}

impl Open for RuntimeDaemon {
    fn kind(&self) -> &'static str {
        "runtime"
    }

    fn open(&self) -> Result<ByteStream, String> {
        self.connect().and_then(|stream| ByteStream::local(stream).map_err(|err| format!("share the daemon's socket: {err}")))
    }

    fn output_context(&self) -> Result<String, String> {
        output_admission::client_header()
    }

    /// Hosts on the daemon's machine have always seen this on stderr.
    fn warned(&self, warning: &str) {
        print_warning(warning);
    }
}

fn print_warning(warning: &str) {
    eprintln!("cleat: warning: {warning}");
}

/// Open a packet connection to a layout's daemon, for a command-line client.
pub(crate) fn connect_packet_stream(layout: &RuntimeLayout, selectors: &[String]) -> Result<(SessionStream, DirectorySnapshot), String> {
    let daemon = RuntimeDaemon(layout.clone());
    let subscribe = PacketSubscribeRequest { selectors: selectors.to_vec(), ..Default::default() };
    connect_command_line(|| daemon.connect(), &subscribe, &output_admission::client_header()?)
}

/// Connect without runtime discovery, session metadata, startup, or recovery.
pub(crate) fn connect_packet_endpoint(socket_path: &Path) -> Result<(SessionStream, DirectorySnapshot), String> {
    let open = || try_connect_session_stream(socket_path).map_err(|err| format!("connect {}: {err}", socket_path.display()));
    connect_command_line(open, &PacketSubscribeRequest::default(), REMOTE_OUTPUT_CONTEXT)
}

/// For a command-line client: the admission warning goes to stderr.
pub(crate) fn connect_command_line(
    open: impl FnMut() -> Result<SessionStream, String>,
    subscribe: &PacketSubscribeRequest,
    output_context: &str,
) -> Result<(SessionStream, DirectorySnapshot), String> {
    let (stream, Connected { directory, warning, .. }) = connect(open, subscribe, output_context)?;
    if let Some(warning) = &warning {
        print_warning(warning);
    }
    Ok((stream, directory))
}

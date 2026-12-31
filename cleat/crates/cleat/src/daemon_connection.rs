//! Connections to the daemons this process can find and start: those under a
//! runtime root.

use std::path::Path;

use cleat_client::{
    blocking::connect,
    handshake::{Connected, HandshakeError, REMOTE_OUTPUT_CONTEXT},
    transport::{ByteStream, Open},
};
use cleat_protocol::packet::{DirectorySnapshot, PacketSubscribeRequest};

use crate::{
    deadline::{self, Bounded},
    output_admission,
    platform::ipc::{try_connect_session_stream, SessionStream},
    runtime::RuntimeLayout,
    session::{connect_daemon, AttachError},
};

/// Opens the socket of a runtime layout's daemon.
pub(crate) struct RuntimeDaemon(pub(crate) RuntimeLayout);

impl RuntimeDaemon {
    fn connect(&self) -> Result<SessionStream, String> {
        let _limit = deadline::begin(format!("connecting to daemon {}", self.0.daemon_name()), deadline::limit());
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

/// Open a packet connection to a layout's daemon, for a command-line client that has heard from it
/// already: one that no longer answers may be connected later.
pub(crate) fn connect_packet_stream(
    layout: &RuntimeLayout,
    selectors: &[String],
) -> Result<(SessionStream, DirectorySnapshot), AttachError> {
    let _limit = deadline::begin(format!("connecting to daemon {}", layout.daemon_name()), deadline::limit());
    let daemon = RuntimeDaemon(layout.clone());
    let subscribe = PacketSubscribeRequest { selectors: selectors.to_vec(), ..Default::default() };
    connect_command_line(|| daemon.connect(), &subscribe, &output_admission::client_header()?).map_err(unanswered)
}

/// Connect without runtime discovery, session metadata, startup, or recovery. What carries the
/// socket to its daemon may be restarting, so one that does not answer may be connected later.
pub(crate) fn connect_packet_endpoint(socket_path: &Path) -> Result<(SessionStream, DirectorySnapshot), AttachError> {
    let open = || try_connect_session_stream(socket_path).map_err(|err| format!("connect {}: {err}", socket_path.display()));
    connect_command_line(open, &PacketSubscribeRequest::default(), REMOTE_OUTPUT_CONTEXT).map_err(unanswered)
}

/// A daemon that refused has settled it. One that went away, or is silent, has not.
fn unanswered(err: HandshakeError) -> AttachError {
    match err {
        HandshakeError::Failed(reason) => AttachError::Other(reason),
        err @ (HandshakeError::Unreached(_) | HandshakeError::Superseded) => AttachError::Reconnect(err.into_reason()),
    }
}

/// For a command-line client: the admission warning goes to stderr.
pub(crate) fn connect_command_line(
    mut open: impl FnMut() -> Result<SessionStream, String>,
    subscribe: &PacketSubscribeRequest,
    output_context: &str,
) -> Result<(SessionStream, DirectorySnapshot), HandshakeError> {
    let (Bounded(stream), Connected { directory, warning, .. }) = connect(|| open().map(Bounded), subscribe, output_context)?;
    if let Some(warning) = &warning {
        print_warning(warning);
    }
    Ok((stream, directory))
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        sync::{mpsc, Arc, Mutex},
        thread,
        time::{Duration, Instant},
    };

    use cleat_client::connection::Connection;
    use cleat_protocol::packet::{
        ControlHello, PacketFrame, CHANNEL_CONTROL, MSG_CONTROL_DIRECTORY_SNAPSHOT, MSG_CONTROL_HELLO, PROTOCOL_VERSION,
    };

    use super::*;
    use crate::platform::ipc::{bind_session_listener, SessionListener};

    const SOON: Duration = Duration::from_secs(10);

    fn accept(listener: &SessionListener) -> SessionStream {
        let deadline = Instant::now() + SOON;
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("accept: {err}"),
            }
        };
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let length = head.lines().find_map(|line| line.strip_prefix("Content-Length: ")).unwrap();
        stream.read_exact(&mut vec![0; length.parse().unwrap()]).unwrap();
        let hello = ControlHello { version: PROTOCOL_VERSION, min_supported_version: PROTOCOL_VERSION };
        let directory = DirectorySnapshot { daemon: None, sessions: Vec::new() };
        stream.write_all(b"HTTP/1.1 101 Switching Protocols\r\nx-cleat-output-admission: 1\r\n\r\n").unwrap();
        PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_HELLO, &hello).unwrap().write(&mut stream).unwrap();
        PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_DIRECTORY_SNAPSHOT, &directory).unwrap().write(&mut stream).unwrap();
        stream
    }

    /// The reader is about to read, not reading, when its stream is closed. A
    /// pipe on Windows cancels only what is under way unless it remembers.
    #[test]
    fn a_shutdown_ends_a_reader_that_is_between_reads() {
        let root = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(root.path().to_path_buf());
        std::fs::create_dir_all(layout.socket_path().parent().unwrap()).unwrap();
        let listener = bind_session_listener(&layout.socket_path()).unwrap();
        let (woken, wakes) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let wake = Arc::new(move || {
            let _ = woken.send(());
            let _ = released.lock().unwrap().recv();
        });
        let connection = Connection::open(Box::new(RuntimeDaemon(layout)), Vec::new(), wake);
        let daemon = accept(&listener);
        wakes.recv_timeout(SOON).unwrap();
        let (done, ended) = mpsc::channel();
        thread::spawn(move || {
            connection.shutdown();
            let _ = done.send(());
        });
        // Long enough for the shutdown to have closed the stream.
        thread::sleep(Duration::from_millis(200));
        drop(release);
        ended.recv_timeout(SOON).expect("the reader outlived its shutdown");
        // Only now: a daemon that goes would end the reader too.
        drop(daemon);
    }
}

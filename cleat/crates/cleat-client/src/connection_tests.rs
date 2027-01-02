use std::{
    io::{self, PipeReader, PipeWriter},
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
};

use cleat_protocol::{
    codec,
    packet::{ChannelRole, PacketFrame, CHANNEL_CONTROL, MSG_CONTROL_OPEN_CHANNEL, MSG_SESSION_INPUT, PROTOCOL_VERSION},
    protocol::AttachmentIdentity,
    provider::{TerminalInputEvent, TerminalResizeEvent},
};

use super::*;
use crate::handshake::tests::opening;
#[cfg(unix)]
use crate::transport::Command;

const SOON: Duration = Duration::from_secs(10);

/// A transport made of two pipes, which is no socket: the far ends go to the
/// test.
struct Pipes {
    far: mpsc::Sender<(PipeReader, PipeWriter)>,
    refuse: AtomicU32,
}

/// A pipe's read cannot be ended from this side, so each test drops the far ends,
/// and with `streams` those of any stream opened since.
struct PipesLink;

impl Link for PipesLink {
    fn close(&self) {}
}

impl Open for Pipes {
    fn kind(&self) -> &'static str {
        "pipes"
    }

    fn open(&self) -> Result<ByteStream, String> {
        if self.refuse.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1)).is_ok() {
            return Err("not yet".into());
        }
        let ((reader, far_writer), (far_reader, writer)) = (io::pipe().unwrap(), io::pipe().unwrap());
        self.far.send((far_reader, far_writer)).map_err(|err| err.to_string())?;
        Ok(ByteStream { reader: Box::new(reader), writer: Box::new(writer), link: Box::new(PipesLink) })
    }
}

/// Read the request that opens a connection, and answer it.
fn accept(reader: &mut impl Read, writer: &mut impl Write) {
    let mut request = Vec::new();
    let mut byte = [0];
    while !request.ends_with(b"\r\n\r\n") {
        reader.read_exact(&mut byte).unwrap();
        request.push(byte[0]);
    }
    let head = String::from_utf8(request).unwrap();
    let length = head.lines().find_map(|line| line.strip_prefix("Content-Length: ")).unwrap();
    reader.read_exact(&mut vec![0; length.parse().unwrap()]).unwrap();
    writer.write_all(&opening(PROTOCOL_VERSION)).unwrap();
}

fn connection(refuse: u32) -> (Arc<Connection>, mpsc::Receiver<(PipeReader, PipeWriter)>, mpsc::Receiver<()>) {
    let (far, streams) = mpsc::channel();
    let (wake, woken) = mpsc::channel();
    let wake = Mutex::new(wake);
    let wake: WakeFn = Arc::new(move || {
        let _ = wake.lock().unwrap().send(());
    });
    (Connection::open(Box::new(Pipes { far, refuse: AtomicU32::new(refuse) }), Vec::new(), wake), streams, woken)
}

#[test]
fn any_byte_stream_carries_a_connection_and_is_opened_again() {
    let (connection, streams, woken) = connection(1);
    let geometry = TerminalResizeEvent { cols: 80, rows: 24, cell_width_px: 9.0, cell_height_px: 18.0 };
    let channel = connection
        .act(|client| client.attach("alpha".into(), AttachmentIdentity::default(), Some((geometry, ChannelRole::Controller))))
        .unwrap();
    for _ in 0..2 {
        let (mut reader, mut writer) = streams.recv_timeout(SOON).unwrap();
        accept(&mut reader, &mut writer);
        let open = PacketFrame::read(&mut reader).unwrap();
        assert_eq!((open.channel, open.msg_type), (CHANNEL_CONTROL, MSG_CONTROL_OPEN_CHANNEL));
        woken.recv_timeout(SOON).unwrap();
        assert!(connection.read(|client| client.status().connected));
        // The far end goes, and with it the stream.
    }
    let (mut reader, mut writer) = streams.recv_timeout(SOON).unwrap();
    accept(&mut reader, &mut writer);
    assert_eq!(PacketFrame::read(&mut reader).unwrap().channel, CHANNEL_CONTROL);
    assert!(connection.read(|client| client.attachment(channel).is_some()));
    let stop = std::thread::spawn(move || connection.shutdown());
    drop((reader, writer, streams));
    stop.join().unwrap();
}

/// What the daemon sends to say that a channel's first view drives.
fn controller(channel: u32) -> PacketFrame {
    role_of(channel, ChannelRole::Controller)
}

/// What the daemon sends to say what a channel's first view does.
fn role_of(channel: u32, role: ChannelRole) -> PacketFrame {
    let state = cleat_protocol::packet::RoleState {
        clipboard_writes: false,
        role,
        controller: None,
        denial_reason: None,
        participants: Vec::new(),
        exclusive: None,
        fixed_size: None,
        size_vote: Default::default(),
        limited: false,
    };
    PacketFrame::new(channel, cleat_protocol::packet::MSG_SESSION_ROLE, &state).unwrap()
}

/// What each read was given room for, and what it returned.
type Reads = Arc<Mutex<Vec<(usize, usize)>>>;

/// [`Pipes`] of which the near end's reads are recorded.
struct Recorded(Pipes, Reads);

impl Open for Recorded {
    fn kind(&self) -> &'static str {
        "recorded pipes"
    }

    fn open(&self) -> Result<ByteStream, String> {
        struct Recording(Box<dyn Read + Send>, Reads);
        impl Read for Recording {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let read = self.0.read(buffer)?;
                self.1.lock().unwrap().push((buffer.len(), read));
                Ok(read)
            }
        }
        let stream = self.0.open()?;
        Ok(ByteStream { reader: Box::new(Recording(stream.reader, Arc::clone(&self.1))), ..stream })
    }
}

// Behaviour: what a terminal prints at once is read in large pieces, and the connection waits for
// what comes after it with a small buffer again.
#[test]
fn a_burst_is_read_in_large_pieces_and_waited_for_in_a_small_one() {
    let (far, streams) = mpsc::channel();
    let (wake, woken) = mpsc::channel();
    let wake = Mutex::new(wake);
    let wake: WakeFn = Arc::new(move || {
        let _ = wake.lock().unwrap().send(());
    });
    let reads = Reads::default();
    let connection = Connection::open(Box::new(Recorded(Pipes { far, refuse: AtomicU32::new(0) }, Arc::clone(&reads))), Vec::new(), wake);
    let geometry = TerminalResizeEvent { cols: 80, rows: 24, cell_width_px: 9.0, cell_height_px: 18.0 };
    let channel = connection
        .act(|client| client.attach("alpha".into(), AttachmentIdentity::default(), Some((geometry, ChannelRole::Controller))))
        .unwrap();
    let (mut reader, mut writer) = streams.recv_timeout(SOON).unwrap();
    accept(&mut reader, &mut writer);
    let mut tell = |role: ChannelRole, printed: usize| {
        let mut bytes = Vec::new();
        // Of a type this build does not know, which a client passes over.
        PacketFrame { channel, msg_type: 250, payload: vec![b'x'; printed] }.write(&mut bytes).unwrap();
        cleat_protocol::packet::ViewFrame::wrap(0, &role_of(channel, role)).unwrap().write(&mut bytes).unwrap();
        writer.write_all(&bytes).unwrap();
        while connection.read(|client| client.role(channel, 0) != Some(role)) {
            woken.recv_timeout(SOON).unwrap();
        }
    };
    tell(ChannelRole::Controller, 1 << 20);
    let burst = std::mem::take(&mut *reads.lock().unwrap());
    // The burst's last read may have been filled by just what was left; this one is not.
    tell(ChannelRole::Watcher, 0);
    reads.lock().unwrap().clear();
    tell(ChannelRole::Controller, 0);

    let largest = burst.iter().map(|(_, read)| *read).max().unwrap();
    assert!(largest > 32 * 1024, "the largest read of a burst: {largest} bytes");
    let waited = reads.lock().unwrap()[0].0;
    assert!(waited <= 4 * 1024, "an idle connection waits with {waited} bytes");
    let stop = std::thread::spawn(move || connection.shutdown());
    drop((reader, writer, streams));
    stop.join().unwrap();
}

// Many threads type at once, more than a pipe holds before it is read.
#[test]
fn messages_from_several_threads_arrive_whole_and_in_each_ones_order() {
    const THREADS: u8 = 4;
    const EACH: u32 = 500;
    let (connection, streams, woken) = connection(0);
    let geometry = TerminalResizeEvent { cols: 80, rows: 24, cell_width_px: 9.0, cell_height_px: 18.0 };
    let channel = connection
        .act(|client| client.attach("alpha".into(), AttachmentIdentity::default(), Some((geometry, ChannelRole::Controller))))
        .unwrap();
    let (mut reader, mut writer) = streams.recv_timeout(SOON).unwrap();
    accept(&mut reader, &mut writer);
    woken.recv_timeout(SOON).unwrap();
    let role = controller(channel);
    cleat_protocol::packet::ViewFrame::wrap(0, &role).unwrap().write(&mut writer).unwrap();
    woken.recv_timeout(SOON).unwrap();

    let typing: Vec<_> = (0..THREADS)
        .map(|thread| {
            let connection = Arc::clone(&connection);
            std::thread::spawn(move || {
                for n in 0..EACH {
                    let bytes = [&[thread][..], &n.to_le_bytes(), &[0; 200]].concat();
                    connection.act(|client| client.input(channel, 0, TerminalInputEvent::RawBytes(bytes))).unwrap();
                }
            })
        })
        .collect();
    let mut next = [0; THREADS as usize];
    while next.iter().sum::<u32>() < u32::from(THREADS) * EACH {
        let frame = PacketFrame::read(&mut reader).unwrap();
        let Ok(wrapped) = frame.decode::<cleat_protocol::packet::ViewFrame>() else { continue };
        let (_, frame) = wrapped.unwrap(channel);
        if frame.msg_type != MSG_SESSION_INPUT {
            continue;
        }
        if let TerminalInputEvent::RawBytes(bytes) = frame.decode::<cleat_protocol::packet::Input>().unwrap().event {
            let n = u32::from_le_bytes(bytes[1..5].try_into().unwrap());
            assert_eq!(n, next[bytes[0] as usize], "thread {}", bytes[0]);
            next[bytes[0] as usize] += 1;
        }
    }
    typing.into_iter().for_each(|thread| thread.join().unwrap());

    // One that cannot be encoded is told to its sender and harms nothing else.
    let huge = TerminalInputEvent::RawBytes(vec![0; cleat_protocol::packet::MAX_PACKET_PAYLOAD_LEN + 1]);
    assert!(connection.act(|client| client.input(channel, 0, huge)).is_err());
    connection.act(|client| client.input(channel, 0, TerminalInputEvent::RawBytes(b"ok".to_vec()))).unwrap();
    assert!(codec::decode(PacketFrame::read(&mut reader).unwrap()).is_ok());
    drop((reader, writer, streams));
    connection.shutdown();
}

#[test]
fn a_panicking_caller_leaves_the_connection_usable() {
    let (connection, streams, _woken) = connection(0);
    let poisoner = Arc::clone(&connection);
    assert!(std::thread::spawn(move || poisoner.read(|_| panic!("poison the lock"))).join().is_err());
    let (mut reader, mut writer) = streams.recv_timeout(SOON).unwrap();
    accept(&mut reader, &mut writer);
    assert!(connection.read(|client| client.status().retrying));
    drop((reader, writer, streams));
    connection.shutdown();
}

#[cfg(unix)]
#[test]
fn a_command_that_fails_gives_its_own_reason_and_is_not_started_again() {
    let argv = ["sh", "-c", "echo 'ssh: no such host' >&2; exit 255"].map(String::from).to_vec();
    let (wake, woken) = mpsc::sync_channel(1);
    let wake = Arc::new(move || {
        let _ = wake.try_send(());
    });
    let connection = Connection::open(Box::new(Command(argv)), Vec::new(), wake);
    while connection.read(|client| client.status().retrying) {
        woken.recv_timeout(SOON).unwrap();
    }
    assert_eq!(connection.read(|client| client.status().error.clone()).as_deref(), Some("ssh: no such host"));
    connection.shutdown();
}

/// Opens the one stream it was given.
#[cfg(unix)]
struct Given(Mutex<Option<crate::transport::LocalStream>>);

#[cfg(unix)]
impl Open for Given {
    fn kind(&self) -> &'static str {
        "given"
    }

    fn open(&self) -> Result<ByteStream, String> {
        let stream = self.0.lock().unwrap().take().ok_or("already opened")?;
        ByteStream::local(stream).map_err(|err| err.to_string())
    }
}

// Input is left to the thread that is writing, and its sender told it is sent.
#[cfg(unix)]
#[test]
fn a_shutdown_lets_accepted_input_out() {
    let (near, mut far) = crate::transport::LocalStream::pair().unwrap();
    let (wake, woken) = mpsc::channel();
    let wake = Mutex::new(wake);
    let wake: WakeFn = Arc::new(move || {
        let _ = wake.lock().unwrap().send(());
    });
    let connection = Connection::open(Box::new(Given(Mutex::new(Some(near)))), Vec::new(), wake);
    let geometry = TerminalResizeEvent { cols: 80, rows: 24, cell_width_px: 9.0, cell_height_px: 18.0 };
    let attach =
        |client: &mut Client| client.attach("alpha".into(), AttachmentIdentity::default(), Some((geometry, ChannelRole::Controller)));
    let channel = connection.act(attach).unwrap();
    accept(&mut far.try_clone().unwrap(), &mut far);
    assert_eq!(PacketFrame::read(&mut far).unwrap().msg_type, MSG_CONTROL_OPEN_CHANNEL);
    cleat_protocol::packet::ViewFrame::wrap(0, &controller(channel)).unwrap().write(&mut far).unwrap();
    while !connection.read(|client| client.role(channel, 0) == Some(ChannelRole::Controller)) {
        woken.recv_timeout(SOON).unwrap();
    }

    let input =
        move |connection: &Connection, bytes| connection.act(|client| client.input(channel, 0, TerminalInputEvent::RawBytes(bytes)));
    // More than the socket holds, so that this write is under way until it is read.
    let typing = {
        let connection = Arc::clone(&connection);
        std::thread::spawn(move || input(&connection, vec![b'x'; 2 << 20]))
    };
    let (mut byte, mut typed) = ([0], 0);
    while typed < 64 {
        far.read_exact(&mut byte).unwrap();
        typed = if byte == *b"x" { typed + 1 } else { 0 };
    }
    input(&connection, b"the last word".to_vec()).unwrap();
    let stop = std::thread::spawn(move || connection.shutdown());
    std::thread::sleep(Duration::from_millis(100));
    let mut rest = Vec::new();
    far.read_to_end(&mut rest).unwrap();
    stop.join().unwrap();
    typing.join().unwrap().unwrap();
    assert!(rest.windows(13).any(|window| window == b"the last word"));
}

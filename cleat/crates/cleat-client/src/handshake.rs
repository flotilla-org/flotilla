//! How a connection to a daemon starts: an HTTP upgrade of `/connect`, the
//! daemon's hello, which settles the protocol version, and its directory.
//!
//! [`Handshake`] takes the bytes that arrived and does no reading itself.
//! [`Handshake::wanted`] says how many it can use, so that a caller that hands
//! the stream on afterwards reads nothing past the directory.

use std::io;

use cleat_protocol::packet::{
    ControlHello, DirectorySnapshot, PacketFrame, PacketSubscribeRequest, CHANNEL_CONTROL, MAX_PACKET_PAYLOAD_LEN,
    MSG_CONTROL_DIRECTORY_SNAPSHOT, MSG_CONTROL_HELLO, PROTOCOL_VERSION, VIEWS_PROTOCOL_VERSION,
};
use serde_json::Value;

/// The longest head either side accepts.
pub const MAX_HEADER_BYTES: usize = 16 * 1024;
/// How much of a refusal is read for its reason.
const MAX_REFUSAL_BYTES: usize = 64 * 1024;
const FRAME_HEADER_BYTES: usize = 9;
const SWITCHING_PROTOCOLS: u16 = 101;
/// The process that answered has been replaced; the same address now leads to
/// the one that serves.
const MISDIRECTED_REQUEST: u16 = 421;

/// The output context a client declares when the daemon cannot check it: one on
/// another machine, or that reached the daemon through something that forwards.
pub const REMOTE_OUTPUT_CONTEXT: &str = r#"{"version":1,"context":{"kind":"remote"}}"#;

/// The head of a daemon's answer to an upgrade.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseHead {
    pub status: u16,
    /// The daemon admitted this client's output context.
    pub admitted: bool,
    /// What the daemon warns of in the declared output context.
    pub output_warning: Option<String>,
}

impl ResponseHead {
    /// Read a head, up to and with its blank line.
    pub fn parse(head: &[u8]) -> Result<Self, String> {
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut parsed = httparse::Response::new(&mut headers);
        if parsed.parse(head).map_err(|err| err.to_string())?.is_partial() {
            return Err("partial HTTP response headers".into());
        }
        let status = parsed.code.ok_or("missing HTTP response status")?;
        let header = |name: &str| parsed.headers.iter().find(|header| header.name.eq_ignore_ascii_case(name)).map(|header| header.value);
        Ok(Self {
            status,
            admitted: header("x-cleat-output-admission") == Some(b"1"),
            output_warning: header("x-cleat-output-warning")
                .map(|warning| String::from_utf8_lossy(warning).chars().filter(|c| !c.is_control()).collect()),
        })
    }

    /// An upgrade that carries output needs the daemon's admission.
    pub fn require_admission(&self) -> Result<(), String> {
        if self.status == SWITCHING_PROTOCOLS && !self.admitted {
            return Err("daemon lacks output cycle admission; upgrade/restart the daemon".into());
        }
        Ok(())
    }
}

/// Why a daemon refused an upgrade, from its answer's body.
pub fn refusal(status: impl std::fmt::Display, body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| value.get("error").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| format!("output upgrade rejected: {status}"))
}

/// The bytes that open a connection.
pub fn request(subscribe: &PacketSubscribeRequest, output_context: &str) -> Vec<u8> {
    let body = serde_json::to_vec(subscribe).expect("a subscribe request is plain data");
    let mut request = format!(
        "POST /connect HTTP/1.1\r\nHost: cleat\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: Upgrade\r\nUpgrade: cleat-packet/1\r\nx-cleat-output-context: {output_context}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    request.extend_from_slice(&body);
    request
}

/// What the daemon said as the connection opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connected {
    pub directory: DirectorySnapshot,
    /// What the daemon warns of in the declared output context.
    pub warning: Option<String>,
    /// The daemon has views, and this client asked for them.
    pub views: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandshakeError {
    /// Another process has the address by now: open it again.
    Superseded,
    /// No daemon was reached, or the stream broke before one answered: it may be opened later.
    Unreached(String),
    Failed(String),
}

impl HandshakeError {
    pub fn into_reason(self) -> String {
        match self {
            Self::Superseded => "the daemon's process was replaced as it was asked".into(),
            Self::Unreached(reason) | Self::Failed(reason) => reason,
        }
    }
}

fn failed<T>(reason: impl Into<String>) -> Result<T, HandshakeError> {
    Err(HandshakeError::Failed(reason.into()))
}

#[derive(Debug)]
enum Step {
    Head,
    /// Collecting the reason that follows a refusal.
    Refused(u16),
    Hello,
    Directory {
        views: bool,
    },
}

#[derive(Debug)]
pub struct Handshake {
    step: Step,
    buffer: Vec<u8>,
    wants_views: bool,
    warning: Option<String>,
}

impl Handshake {
    /// The start of a connection whose [`request`] was `subscribe`.
    pub fn new(subscribe: &PacketSubscribeRequest) -> Self {
        Self { step: Step::Head, buffer: Vec::new(), wants_views: subscribe.views, warning: None }
    }

    /// What is being waited for, for an error that stops it.
    fn step(&self) -> &'static str {
        match self.step {
            Step::Head | Step::Refused(_) => "read packet upgrade response",
            Step::Hello => "read packet hello",
            Step::Directory { .. } => "read packet directory",
        }
    }

    /// How many more bytes belong to the handshake for certain.
    pub fn wanted(&self) -> usize {
        match self.step {
            // Where a head ends is known only from its last byte.
            Step::Head => 1,
            Step::Refused(_) => MAX_REFUSAL_BYTES - self.buffer.len(),
            Step::Hello | Step::Directory { .. } => match self.buffer.get(5..FRAME_HEADER_BYTES) {
                Some(len) => {
                    let len = u32::from_le_bytes(len.try_into().expect("four bytes")) as usize;
                    (FRAME_HEADER_BYTES + len.min(MAX_PACKET_PAYLOAD_LEN)).saturating_sub(self.buffer.len()).max(1)
                }
                None => FRAME_HEADER_BYTES - self.buffer.len(),
            },
        }
    }

    /// Take bytes that arrived. `Some` once the connection is open;
    /// [`Self::into_rest`] then has whatever came after.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Option<Connected>, HandshakeError> {
        self.buffer.extend_from_slice(bytes);
        loop {
            match self.step {
                Step::Head => {
                    let Some(end) = self.buffer.windows(4).position(|window| window == b"\r\n\r\n") else {
                        if self.buffer.len() >= MAX_HEADER_BYTES {
                            return failed(format!("{}: HTTP response headers exceeded maximum size", self.step()));
                        }
                        return Ok(None);
                    };
                    let head = ResponseHead::parse(&self.buffer[..end + 4])
                        .and_then(|head| head.require_admission().map(|()| head))
                        .or_else(|err| failed(format!("{}: {err}", self.step())))?;
                    self.buffer.drain(..end + 4);
                    self.step = match head.status {
                        SWITCHING_PROTOCOLS => Step::Hello,
                        MISDIRECTED_REQUEST => return Err(HandshakeError::Superseded),
                        status => Step::Refused(status),
                    };
                    self.warning = head.output_warning;
                }
                Step::Refused(_) if self.buffer.len() < MAX_REFUSAL_BYTES => return Ok(None),
                Step::Refused(_) => return Err(self.closed()),
                Step::Hello => {
                    let Some(frame) = self.frame()? else { return Ok(None) };
                    self.step = Step::Directory { views: self.agree(&frame)? };
                }
                Step::Directory { views } => {
                    let Some(frame) = self.frame()? else { return Ok(None) };
                    if (frame.channel, frame.msg_type) != (CHANNEL_CONTROL, MSG_CONTROL_DIRECTORY_SNAPSHOT) {
                        return failed("packet stream did not send a directory snapshot after hello");
                    }
                    let directory = frame.decode().or_else(|err| failed(format!("decode packet directory: {err}")))?;
                    return Ok(Some(Connected { directory, warning: self.warning.take(), views }));
                }
            }
        }
    }

    fn frame(&mut self) -> Result<Option<PacketFrame>, HandshakeError> {
        PacketFrame::read_from_buffer(&mut self.buffer).or_else(|err| failed(format!("{}: {err}", self.step())))
    }

    /// Settle the protocol version. Whether both sides have views.
    fn agree(&self, frame: &PacketFrame) -> Result<bool, HandshakeError> {
        if (frame.channel, frame.msg_type) != (CHANNEL_CONTROL, MSG_CONTROL_HELLO) {
            return failed("packet stream did not start with control hello");
        }
        let hello = frame.decode::<ControlHello>().or_else(|err| failed(format!("decode packet hello: {err}")))?;
        if !hello.compatible_with_current() {
            return failed(format!(
                "incompatible packet protocol: daemon supports {}..={}, client speaks {PROTOCOL_VERSION}",
                hello.min_supported_version, hello.version
            ));
        }
        Ok(self.wants_views && hello.version >= VIEWS_PROTOCOL_VERSION)
    }

    /// Why a stream that ended here opened no connection.
    pub fn closed(&self) -> HandshakeError {
        match self.step {
            Step::Refused(status) => HandshakeError::Failed(refusal(status, &self.buffer)),
            Step::Head => HandshakeError::Unreached(format!("{}: connection closed before HTTP response headers completed", self.step())),
            _ => HandshakeError::Unreached(format!("{}: connection closed", self.step())),
        }
    }

    /// Why a stream that failed here opened no connection. A daemon may reset
    /// it on closing, which must not hide that it refused.
    pub fn broken(&self, err: &io::Error) -> HandshakeError {
        match self.step {
            Step::Refused(_) => self.closed(),
            _ => HandshakeError::Unreached(format!("{}: {err}", self.step())),
        }
    }

    /// The bytes that came after the handshake.
    pub fn into_rest(self) -> Vec<u8> {
        self.buffer
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const ADMITTED: &[u8] = b"HTTP/1.1 101 Switching Protocols\r\nx-cleat-output-admission: 1\r\n\r\n";

    fn subscribe(views: bool) -> PacketSubscribeRequest {
        PacketSubscribeRequest { views, ..Default::default() }
    }

    fn frame(msg_type: u8, value: &impl serde::Serialize) -> Vec<u8> {
        let mut bytes = Vec::new();
        PacketFrame::new(CHANNEL_CONTROL, msg_type, value).unwrap().write(&mut bytes).unwrap();
        bytes
    }

    /// What a daemon at `version` sends to open a connection.
    pub(crate) fn opening(version: u16) -> Vec<u8> {
        let hello = ControlHello { version, min_supported_version: 12 };
        let directory = DirectorySnapshot { daemon: None, sessions: Vec::new() };
        [ADMITTED, &frame(MSG_CONTROL_HELLO, &hello), &frame(MSG_CONTROL_DIRECTORY_SNAPSHOT, &directory)].concat()
    }

    #[test]
    fn it_opens_however_the_bytes_are_cut_and_keeps_what_follows() {
        let bytes = [&opening(PROTOCOL_VERSION)[..], b"next"].concat();
        for cut in 0..bytes.len() {
            let mut handshake = Handshake::new(&subscribe(true));
            let first = handshake.receive(&bytes[..cut]).unwrap();
            let connected = first.or_else(|| handshake.receive(&bytes[cut..]).unwrap());
            assert!(connected.is_some_and(|connected| connected.views), "cut at {cut}");
            assert!(b"next".starts_with(&handshake.into_rest()), "cut at {cut}");
        }
    }

    #[test]
    fn it_wants_nothing_past_the_directory() {
        let opening = opening(PROTOCOL_VERSION);
        let mut handshake = Handshake::new(&subscribe(false));
        let mut read = 0;
        loop {
            let wanted = handshake.wanted();
            assert!(wanted > 0 && read + wanted <= opening.len(), "wanted {wanted} at {read} of {}", opening.len());
            let connected = handshake.receive(&opening[read..read + wanted]).unwrap();
            read += wanted;
            if connected.is_some() {
                break;
            }
        }
        assert_eq!(read, opening.len());
    }

    #[test]
    fn views_need_a_daemon_that_has_them_and_a_client_that_asked() {
        for (version, asked, views) in [(16, true, true), (16, false, false), (15, true, false), (17, true, true)] {
            let connected = Handshake::new(&subscribe(asked)).receive(&opening(version)).unwrap().unwrap();
            assert_eq!(connected.views, views, "version {version}, asked {asked}");
        }
    }

    #[test]
    fn a_daemon_of_another_protocol_is_refused_with_both_versions() {
        let hello = ControlHello { version: 40, min_supported_version: 30 };
        let error = Handshake::new(&subscribe(true)).receive(&[ADMITTED, &frame(MSG_CONTROL_HELLO, &hello)].concat()).unwrap_err();
        assert_eq!(error.into_reason(), "incompatible packet protocol: daemon supports 30..=40, client speaks 16");
    }

    #[test]
    fn a_refusal_gives_the_daemons_reason_once_the_stream_ends() {
        let mut handshake = Handshake::new(&subscribe(true));
        let refused = b"HTTP/1.1 409 Conflict\r\n\r\n{\"error\":\"output would feed itself\"}";
        assert_eq!(handshake.receive(refused), Ok(None));
        assert_eq!(handshake.closed().into_reason(), "output would feed itself");
        let mut handshake = Handshake::new(&subscribe(true));
        let endless = [&b"HTTP/1.1 500 Internal Server Error\r\n\r\n"[..], &vec![b'x'; MAX_REFUSAL_BYTES]].concat();
        assert_eq!(handshake.receive(&endless).unwrap_err().into_reason(), "output upgrade rejected: 500");
    }

    #[test]
    fn a_replaced_process_is_told_apart_from_a_refusal() {
        let answer = b"HTTP/1.1 421 Misdirected Request\r\n\r\n";
        assert_eq!(Handshake::new(&subscribe(true)).receive(answer), Err(HandshakeError::Superseded));
    }

    #[test]
    fn a_daemon_that_does_not_admit_output_is_refused() {
        let error = Handshake::new(&subscribe(true)).receive(b"HTTP/1.1 101 Switching Protocols\r\n\r\n").unwrap_err();
        assert!(error.into_reason().contains("upgrade/restart the daemon"));
    }

    #[test]
    fn the_admission_warning_reaches_the_client_without_control_characters() {
        let head = b"HTTP/1.1 101 Switching Protocols\r\nx-cleat-output-admission: 1\r\nx-cleat-output-warning: not\tcovered\r\n\r\n";
        let bytes = [&head[..], &opening(PROTOCOL_VERSION)[ADMITTED.len()..]].concat();
        assert_eq!(Handshake::new(&subscribe(true)).receive(&bytes).unwrap().unwrap().warning.as_deref(), Some("notcovered"));
    }

    #[test]
    fn endless_headers_and_an_early_end_are_errors() {
        assert!(Handshake::new(&subscribe(true)).receive(&vec![b'x'; MAX_HEADER_BYTES]).is_err());
        assert!(Handshake::new(&subscribe(true)).closed().into_reason().contains("closed before HTTP response headers"));
    }
}

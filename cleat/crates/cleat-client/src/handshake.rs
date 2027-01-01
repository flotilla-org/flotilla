//! How a connection to a daemon starts: an HTTP upgrade of `/connect`, the
//! daemon's hello, which settles the protocol version, and its directory.
//!
//! [`Handshake`] takes the bytes that arrived and does no reading itself.
//! [`Handshake::wanted`] says how many it can use, so that a caller that hands
//! the stream on afterwards reads nothing past the directory.

use std::{io, time::Duration};

#[cfg(feature = "packets")]
use cleat_protocol::packet::{ControlHello, PacketFrame, CHANNEL_CONTROL, MSG_CONTROL_HELLO, PROTOCOL_VERSION, VIEWS_PROTOCOL_VERSION};
use cleat_protocol::{
    compact,
    limit::Refusal,
    message::DaemonMessage,
    packet::{DirectorySnapshot, PacketSubscribeRequest, MAX_PACKET_PAYLOAD_LEN},
};
use serde::Deserialize;
use serde_json::Value;

use crate::speech::{self, Heard, Hearer, Speaker};

/// The longest head either side accepts.
pub const MAX_HEADER_BYTES: usize = 16 * 1024;
/// How much of a refusal is read for its reason.
const MAX_REFUSAL_BYTES: usize = 64 * 1024;
const FRAME_HEADER_BYTES: usize = 9;
const SWITCHING_PROTOCOLS: u16 = 101;
const BAD_REQUEST: u16 = 400;
/// The process that answered has been replaced; the same address now leads to
/// the one that serves.
const MISDIRECTED_REQUEST: u16 = 421;

/// What an HTTP upgrade calls packets.
const PACKETS_UPGRADE: &str = "cleat-packet/1";

/// The output context a client declares when the daemon cannot check it: one on
/// another machine, or that reached the daemon through something that forwards.
pub const REMOTE_OUTPUT_CONTEXT: &str = r#"{"version":1,"context":{"kind":"remote"}}"#;

/// The head of a daemon's answer to an upgrade.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseHead {
    pub status: u16,
    /// The daemon admitted this client's output context.
    pub admitted: bool,
    /// It goes on in the compact format.
    pub compact: bool,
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
            compact: header("upgrade").is_some_and(|upgrade| upgrade.eq_ignore_ascii_case(compact::UPGRADE.as_bytes())),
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

/// Why a daemon refused, where it gives a reason that a client can word itself.
fn refusal_reason(body: &[u8]) -> Option<Refusal> {
    let value = serde_json::from_slice::<Value>(body).ok()?;
    Refusal::deserialize(value.get("reason")?).ok()
}

/// Ask for the compact format, and take packets from a daemon without it.
pub fn offer(subscribe: PacketSubscribeRequest) -> PacketSubscribeRequest {
    PacketSubscribeRequest { protocols: vec![compact::VERSION], ..subscribe }
}

/// Whether only the compact format will do. A build without packets has no other. A daemon of packets would pass over
/// the limit, so it must not take the connection.
fn compact_only(subscribe: &PacketSubscribeRequest) -> bool {
    cfg!(not(feature = "packets")) || subscribe.limit.is_some()
}

/// The bytes that open a connection.
pub fn request(subscribe: &PacketSubscribeRequest, output_context: &str) -> Vec<u8> {
    let body = serde_json::to_vec(subscribe).expect("a subscribe request is plain data");
    let upgrade = if compact_only(subscribe) { compact::UPGRADE } else { PACKETS_UPGRADE };
    let mut request = format!(
        "POST /connect HTTP/1.1\r\nHost: cleat\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: Upgrade\r\nUpgrade: {upgrade}\r\nx-cleat-output-context: {output_context}\r\n\r\n",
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
    /// How often to say that this client is still there, to a daemon that
    /// otherwise drops its votes on size.
    pub alive_every: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandshakeError {
    /// Another process has the address by now: open it again.
    Superseded,
    /// No daemon was reached, or the stream broke before one answered: it may be opened later.
    Unreached(String),
    /// The daemon will not serve this client as it is.
    Refused {
        reason: Refusal,
        message: String,
    },
    Failed(String),
}

impl HandshakeError {
    pub fn into_reason(self) -> String {
        match self {
            Self::Superseded => "the daemon's process was replaced as it was asked".into(),
            Self::Unreached(reason) | Self::Failed(reason) | Self::Refused { message: reason, .. } => reason,
        }
    }

    pub fn refusal(&self) -> Option<Refusal> {
        match self {
            Self::Refused { reason, .. } => Some(*reason),
            _ => None,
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
    Directory,
}

/// What the two sides agreed to speak.
#[derive(Debug)]
struct Agreed {
    views: bool,
    alive_every: Option<Duration>,
    speaker: Speaker,
    hearer: Hearer,
}

#[derive(Debug)]
pub struct Handshake {
    step: Step,
    buffer: Vec<u8>,
    #[cfg(feature = "packets")]
    wants_views: bool,
    compact_only: bool,
    warning: Option<String>,
    compact: bool,
    agreed: Option<Agreed>,
}

impl Handshake {
    /// The start of a connection whose [`request`] was `subscribe`.
    pub fn new(subscribe: &PacketSubscribeRequest) -> Self {
        Self {
            step: Step::Head,
            buffer: Vec::new(),
            #[cfg(feature = "packets")]
            wants_views: subscribe.views,
            compact_only: compact_only(subscribe),
            warning: None,
            compact: false,
            agreed: None,
        }
    }

    /// What is being waited for, for an error that stops it.
    fn step(&self) -> &'static str {
        match self.step {
            Step::Head | Step::Refused(_) => "read packet upgrade response",
            Step::Hello => "read packet hello",
            Step::Directory => "read packet directory",
        }
    }

    /// How many more bytes belong to the handshake for certain.
    pub fn wanted(&self) -> usize {
        match self.step {
            // Where a head ends is known only from its last byte.
            Step::Head => 1,
            Step::Refused(_) => MAX_REFUSAL_BYTES - self.buffer.len(),
            Step::Hello | Step::Directory if self.compact => compact::wanted(&self.buffer),
            Step::Hello | Step::Directory => match self.buffer.get(5..FRAME_HEADER_BYTES) {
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
                    self.compact = head.compact;
                }
                Step::Refused(_) if self.buffer.len() < MAX_REFUSAL_BYTES => return Ok(None),
                Step::Refused(_) => return Err(self.closed()),
                Step::Hello => {
                    let agreed = if self.compact { self.agree_compact()? } else { self.agree_packets()? };
                    let Some(agreed) = agreed else { return Ok(None) };
                    self.agreed = Some(agreed);
                    self.step = Step::Directory;
                }
                Step::Directory => {
                    let Some(agreed) = &mut self.agreed else { unreachable!("agreed before the directory") };
                    let heard = agreed.hearer.take(&mut self.buffer).or_else(|err| failed(format!("decode packet directory: {err}")))?;
                    let directory = match heard {
                        None => return Ok(None),
                        Some(Heard::Message(message)) => match *message {
                            DaemonMessage::Directory(directory) => Some(directory),
                            _ => None,
                        },
                        Some(_) => None,
                    };
                    let Some(directory) = directory else {
                        return failed("packet stream did not send a directory snapshot after hello");
                    };
                    let (views, alive_every) = (agreed.views, agreed.alive_every);
                    return Ok(Some(Connected { directory, warning: self.warning.take(), views, alive_every }));
                }
            }
        }
    }

    fn agree_compact(&mut self) -> Result<Option<Agreed>, HandshakeError> {
        let hello = compact::take_hello(&mut self.buffer).or_else(|err| failed(format!("{}: {err}", self.step())))?;
        let Some(hello) = hello else { return Ok(None) };
        let reason = match () {
            () if hello.min_version > compact::VERSION => Refusal::ClientTooOld,
            () if hello.version < compact::MIN_VERSION => Refusal::DaemonTooOld,
            () => {
                let (speaker, hearer) = speech::compact();
                let alive_every = Some(Duration::from_millis(hello.alive_ms.max(1)));
                return Ok(Some(Agreed { views: true, alive_every, speaker, hearer }));
            }
        };
        let message =
            format!("incompatible protocol: daemon supports {}..={}, client speaks {}", hello.min_version, hello.version, compact::VERSION);
        Err(HandshakeError::Refused { reason, message })
    }

    /// An answer in a format that was not asked for.
    #[cfg(not(feature = "packets"))]
    fn agree_packets(&mut self) -> Result<Option<Agreed>, HandshakeError> {
        let message = "the daemon answered in packets, which this client does not speak".into();
        Err(HandshakeError::Refused { reason: Refusal::DaemonTooOld, message })
    }

    #[cfg(feature = "packets")]
    fn frame(&mut self) -> Result<Option<PacketFrame>, HandshakeError> {
        PacketFrame::read_from_buffer(&mut self.buffer).or_else(|err| failed(format!("{}: {err}", self.step())))
    }

    #[cfg(feature = "packets")]
    /// Settle the protocol version, and whether both sides have views.
    fn agree_packets(&mut self) -> Result<Option<Agreed>, HandshakeError> {
        let Some(frame) = self.frame()? else { return Ok(None) };
        if (frame.channel, frame.msg_type) != (CHANNEL_CONTROL, MSG_CONTROL_HELLO) {
            return failed("packet stream did not start with control hello");
        }
        let hello = frame.decode::<ControlHello>().or_else(|err| failed(format!("decode packet hello: {err}")))?;
        if !hello.compatible_with_current() {
            let (oldest, newest) = (hello.min_supported_version, hello.version);
            let reason = if oldest > PROTOCOL_VERSION { Refusal::ClientTooOld } else { Refusal::DaemonTooOld };
            let message = format!("incompatible packet protocol: daemon supports {oldest}..={newest}, client speaks {PROTOCOL_VERSION}");
            return Err(HandshakeError::Refused { reason, message });
        }
        let views = self.wants_views && hello.version >= VIEWS_PROTOCOL_VERSION;
        let (speaker, hearer) = speech::packets(views);
        Ok(Some(Agreed { views, alive_every: None, speaker, hearer }))
    }

    /// Why a stream that ended here opened no connection.
    pub fn closed(&self) -> HandshakeError {
        match self.step {
            Step::Refused(status) => match refusal_reason(&self.buffer) {
                Some(reason) => HandshakeError::Refused { reason, message: refusal(status, &self.buffer) },
                // A daemon that has never heard of the format says only that.
                None if status == BAD_REQUEST && self.compact_only => HandshakeError::Refused {
                    reason: Refusal::DaemonTooOld,
                    message: format!("the daemon is too old: it has no {}", compact::UPGRADE),
                },
                None => HandshakeError::Failed(refusal(status, &self.buffer)),
            },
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

    /// Once open: what to go on with, and the bytes that came after.
    pub fn into_speech(self) -> Option<(Speaker, Hearer, Vec<u8>)> {
        self.agreed.map(|agreed| (agreed.speaker, agreed.hearer, self.buffer))
    }
}

#[cfg(all(test, not(feature = "packets")))]
mod without_packets {
    use super::*;

    #[test]
    fn it_asks_for_the_compact_format_alone_and_takes_no_other() {
        let subscribe = offer(PacketSubscribeRequest::default());
        assert!(String::from_utf8(request(&subscribe, "x")).unwrap().contains("Upgrade: cleat-packet/2\r\n"));
        for (answer, ends) in [
            (&b"HTTP/1.1 400 Bad Request\r\n\r\n{\"error\":\"missing Upgrade: cleat-packet/1\"}"[..], true),
            (b"HTTP/1.1 101 Switching Protocols\r\nx-cleat-output-admission: 1\r\n\r\n", false),
        ] {
            let mut handshake = Handshake::new(&subscribe);
            let refused = if ends {
                handshake.receive(answer).unwrap();
                handshake.closed()
            } else {
                handshake.receive(answer).unwrap_err()
            };
            assert_eq!(refused.refusal(), Some(Refusal::DaemonTooOld));
        }
    }
}

#[cfg(all(test, feature = "packets"))]
pub(crate) mod tests {
    use cleat_protocol::packet::MSG_CONTROL_DIRECTORY_SNAPSHOT;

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

    /// What a daemon with the compact format sends to one that offered it.
    pub(crate) fn compact_opening(version: u16, min_version: u16) -> Vec<u8> {
        let head = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: cleat-packet/2\r\nx-cleat-output-admission: 1\r\n\r\n";
        let hello = compact::encode_hello(&compact::Hello { version, min_version, alive_ms: 5 }).unwrap();
        let directory = DaemonMessage::Directory(DirectorySnapshot { daemon: None, sessions: Vec::new() });
        [&head[..], &hello, &compact::DaemonCodec::default().encode(&directory).unwrap()].concat()
    }

    #[test]
    fn the_daemons_answer_chooses_the_format() {
        let subscribe = offer(subscribe(true));
        assert!(String::from_utf8(request(&subscribe, "x")).unwrap().contains("Upgrade: cleat-packet/1\r\n"), "an old daemon must take it");
        for (opening, compact) in [(opening(16), false), (compact_opening(17, 17), true), (compact_opening(18, 17), true)] {
            let mut handshake = Handshake::new(&subscribe);
            let connected = handshake.receive(&opening).unwrap().unwrap();
            assert!(connected.views);
            assert_eq!(connected.alive_every, compact.then_some(Duration::from_millis(5)));
            let (speaker, ..) = handshake.into_speech().unwrap();
            assert_eq!(matches!(speaker, Speaker::Compact(_)), compact);
        }
    }

    #[test]
    fn a_limited_client_is_not_served_by_a_daemon_that_would_pass_over_its_limit() {
        let limit = cleat_protocol::limit::Limit { sessions: cleat_protocol::limit::SessionLimit::All, rights: Default::default() };
        let subscribe = PacketSubscribeRequest { limit: Some(limit), ..offer(subscribe(true)) };
        assert!(String::from_utf8(request(&subscribe, "x")).unwrap().contains("Upgrade: cleat-packet/2\r\n"));
        let mut handshake = Handshake::new(&subscribe);
        let old = b"HTTP/1.1 400 Bad Request\r\n\r\n{\"error\":\"missing Upgrade: cleat-packet/1\"}";
        assert_eq!(handshake.receive(old), Ok(None));
        assert_eq!(handshake.closed().refusal(), Some(Refusal::DaemonTooOld));
    }

    #[test]
    fn a_reason_comes_with_the_daemons_words() {
        let mut handshake = Handshake::new(&offer(subscribe(true)));
        handshake.receive(b"HTTP/1.1 426 Upgrade Required\r\n\r\n{\"error\":\"speak 20\",\"reason\":\"client_too_old\"}").unwrap();
        assert_eq!(handshake.closed(), HandshakeError::Refused { reason: Refusal::ClientTooOld, message: "speak 20".into() });
        for (version, min_version, reason) in [(30, 20, Refusal::ClientTooOld), (16, 16, Refusal::DaemonTooOld)] {
            let error = Handshake::new(&offer(subscribe(true))).receive(&compact_opening(version, min_version)).unwrap_err();
            assert_eq!(error.refusal(), Some(reason));
        }
    }

    #[test]
    fn it_opens_however_the_bytes_are_cut_and_keeps_what_follows() {
        for opening in [opening(PROTOCOL_VERSION), compact_opening(17, 17)] {
            opens_however_it_is_cut(&opening);
        }
    }

    fn opens_however_it_is_cut(opening: &[u8]) {
        let bytes = [opening, b"next"].concat();
        for cut in 0..bytes.len() {
            let mut handshake = Handshake::new(&subscribe(true));
            let first = handshake.receive(&bytes[..cut]).unwrap();
            let connected = first.or_else(|| handshake.receive(&bytes[cut..]).unwrap());
            assert!(connected.is_some_and(|connected| connected.views), "cut at {cut}");
            let (_, _, rest) = handshake.into_speech().unwrap();
            assert!(b"next".starts_with(&rest), "cut at {cut}");
        }
    }

    #[test]
    fn it_wants_nothing_past_the_directory() {
        for opening in [opening(PROTOCOL_VERSION), compact_opening(17, 17)] {
            wants_nothing_past(&opening);
        }
    }

    fn wants_nothing_past(opening: &[u8]) {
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

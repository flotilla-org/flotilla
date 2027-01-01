use std::io::{Error, ErrorKind, Read, Write};

use serde::{Deserialize, Serialize};

use crate::{
    limit::{Limit, Refusal, Rights},
    protocol::AttachmentIdentity,
    provider::{TerminalInputEvent, TerminalRenderUpdate},
    screen_activity::ScreenActivity,
};

/// Version 16 adds opt-in views (several views on one attachment); 15 adds recognizer roles; 14 adds opt-in
/// program-status activity events; 13 adds virtual-declaration render envelopes. Protocol 12 remains supported with
/// byte-for-byte unchanged legacy render layouts.
///
/// Session observations have no version of their own: a daemon that has them answers who asks with
/// them, and one that does not with activity events. A client may refuse any other version than the
/// one it was built with, as Katzensteg does.
pub const PROTOCOL_VERSION: u16 = 16;
/// The first protocol that carries views. A connection that did not opt in, or
/// a daemon below it, keeps one implicit view per channel.
pub const VIEWS_PROTOCOL_VERSION: u16 = 16;
pub const MIN_SUPPORTED_PROTOCOL_VERSION: u16 = 12;
pub const CHANNEL_CONTROL: u32 = 0;

pub const MSG_CONTROL_HELLO: u8 = 1;
pub const MSG_CONTROL_DIRECTORY_SNAPSHOT: u8 = 2;
pub const MSG_CONTROL_DIRECTORY_DELTA: u8 = 3;
pub const MSG_CONTROL_OPEN_CHANNEL: u8 = 4;
pub const MSG_CONTROL_CLOSE_CHANNEL: u8 = 5;
pub const MSG_CONTROL_ERROR: u8 = 6;
pub const MSG_CONTROL_ACTIVITY_SNAPSHOT: u8 = 7;
pub const MSG_CONTROL_ACTIVITY_EVENT: u8 = 8;
/// Sent only by releases before #439, before closing the channel of a session
/// that moved. The session is found at the address the client already has.
pub const MSG_CONTROL_REDIRECT: u8 = 9;
/// Views protocol only: open an attachment with no views ([`OpenAttachment`]).
/// Nothing renders on it until its first view opens.
pub const MSG_CONTROL_OPEN_ATTACHMENT: u8 = 10;
/// Precedes the `ControlError` that closes a channel whose session's program
/// exited ([`ChannelExit`]). Clients that do not know it ignore it and see the close.
pub const MSG_CONTROL_EXIT: u8 = 11;
/// Observations opt-in only: what the daemon sees of a session ([`ObservationEvent`]).
pub const MSG_CONTROL_OBSERVATION: u8 = 12;

pub const MSG_SESSION_RENDER: u8 = 16;
pub const MSG_SESSION_ACK: u8 = 17;
pub const MSG_SESSION_INPUT: u8 = 18;
pub const MSG_SESSION_RESIZE: u8 = 19;
pub const MSG_SESSION_VIEWPORT: u8 = 20;
pub const MSG_SESSION_ROLE: u8 = 21;
pub const MSG_SESSION_VIEW_STATE: u8 = 22;
pub const MSG_SESSION_SIZE_POLICY: u8 = 23;
pub const MSG_SESSION_IMAGE: u8 = 24;
pub const MSG_SESSION_IMAGE_FILE: u8 = 25;
pub const MSG_SESSION_IMAGE_FILE_RESULT: u8 = 26;
pub const MSG_SESSION_CLIPBOARD: u8 = 27;
pub const MSG_SESSION_CLIPBOARD_LOSS: u8 = 28;
pub const MSG_SESSION_RENDER_VIRTUAL: u8 = 29;
/// Client: boolean opt-in on an admitted channel. Server: attach_status::StatusSnapshot.
pub const MSG_SESSION_PROGRAM_STATUS: u8 = 30;
/// Client: open another view on this attachment ([`OpenView`]). Views protocol only.
pub const MSG_SESSION_OPEN_VIEW: u8 = 31;
/// Client: close one view ([`CloseView`]); the attachment stays open.
/// Daemon: the view was refused (a reserved id, or more views than an
/// attachment may hold).
pub const MSG_SESSION_CLOSE_VIEW: u8 = 32;
/// Either direction: a per-view message wrapped in a [`ViewFrame`].
pub const MSG_SESSION_VIEW: u8 = 33;
/// The view every channel opens with. Unwrapped per-view client messages
/// (input, resize, viewport, role) address it.
pub const DEFAULT_VIEW: u32 = 0;

/// What a client asks for as it connects, before the first frame.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PacketSubscribeRequest {
    #[serde(default)]
    pub recognizer_roles: bool,
    /// Opt in to session-attributed ProgramStatusChanged activity events (protocol 14).
    #[serde(default)]
    pub program_status: bool,
    /// Opt in to atomic render envelopes carrying original virtual declarations.
    #[serde(default)]
    pub virtual_placements: bool,
    /// Opt in to several views per attachment (protocol 16).
    #[serde(default)]
    pub views: bool,
    /// Opt in to [`ObservationEvent`]s. A daemon that has them sends no
    /// [`ActivityEvent`]s for its own sessions then, so a client may ask for those too,
    /// for an older daemon and for sessions that an older process still holds.
    #[serde(default)]
    pub observations: bool,
    #[serde(default)]
    pub selectors: Vec<String>,
    #[serde(default)]
    pub screen_activity_stable_ms: Option<u64>,
    /// Protocols of [`crate::compact`] that the client speaks. A daemon that has one of
    /// them uses it; an older one passes over this field and answers with packets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<u16>,
    /// The most this connection may do. Only [`crate::compact`] has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<Limit>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ClipboardLoss {
    /// Cumulative observed drops for the current host actor; a new/restarted actor resets the total.
    pub dropped: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImageFile {
    pub image_id: u32,
    pub generation: u64,
    pub len: u64,
    pub path: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageFileResult {
    pub image_id: u32,
    pub generation: u64,
    pub acquired: bool,
}

/// Ordered chunks for an immutable image, scoped to this session channel.
/// All chunks precede the render update that references the completed asset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageChunk {
    pub image_id: u32,
    pub generation: u64,
    pub total_len: u64,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

const HEADER_LEN: usize = 9;
pub const MAX_PACKET_PAYLOAD_LEN: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlHello {
    pub version: u16,
    pub min_supported_version: u16,
}

impl ControlHello {
    pub fn current() -> Self {
        Self { version: PROTOCOL_VERSION, min_supported_version: MIN_SUPPORTED_PROTOCOL_VERSION }
    }

    pub fn compatible_with_current(&self) -> bool {
        self.accepts(PROTOCOL_VERSION) || self.accepts(MIN_SUPPORTED_PROTOCOL_VERSION)
    }

    /// The hello advertises the version range this daemon speaks,
    /// `min_supported_version..=version`. A client is compatible when its own
    /// protocol version falls inside that range.
    pub fn accepts(&self, client_version: u16) -> bool {
        (self.min_supported_version..=self.version).contains(&client_version)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectorySnapshot {
    #[serde(default)]
    pub daemon: Option<DirectoryDaemon>,
    pub sessions: Vec<DirectoryEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryDelta {
    #[serde(default)]
    pub daemon: Option<DirectoryDaemon>,
    pub upserted: Vec<DirectoryEntry>,
    pub removed_session_ids: Vec<String>,
}

/// Host metadata accompanies snapshots and changes independently of session selectors.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryDaemon {
    /// Always `None`: a daemon has no number. The field keeps its place on the
    /// wire, which has no names, until protocol 16 is no longer supported.
    pub generation: Option<u64>,
    pub build: crate::build_info::BuildInfo,
    pub drain_state: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryEntry {
    pub session_id: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub controller_count: u32,
    #[serde(default)]
    pub watcher_count: u32,
    #[serde(default)]
    pub controller: Option<AttachmentIdentity>,
    #[serde(default)]
    pub recreatable: bool,
    pub cols: u16,
    pub rows: u16,
    /// Which host of the session this is: it goes up when the session moves. `None` from a
    /// daemon that does not say. Not in packets, nor is the next.
    #[serde(skip)]
    pub epoch: Option<u64>,
    /// The newest protocol of the process that has the session.
    #[serde(skip, default = "packet_protocol")]
    pub protocol: u16,
}

fn packet_protocol() -> u16 {
    PROTOCOL_VERSION
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivitySession {
    pub session_id: String,
    pub tags: Vec<String>,
    pub activity: ScreenActivity,
    /// Unix timestamp in milliseconds for the beginning of the current quiet
    /// window. While activity is `Active`, this is the quiet window that will
    /// become `Stable` once the configured threshold elapses.
    pub stable_since_unix_ms: u64,
    /// Unix timestamp in milliseconds for the most recently observed
    /// render-changing output, or `None` before the screen has changed.
    pub last_output_at_unix_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivitySnapshot {
    pub stable_threshold_ms: u64,
    pub sessions: Vec<ActivitySession>,
}

#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivityEvent {
    ActivityChanged {
        session: ActivitySession,
        changed_at_unix_ms: u64,
    },
    MembershipAdded {
        session: ActivitySession,
        changed_at_unix_ms: u64,
    },
    MembershipRemoved {
        session_id: String,
        tags: Vec<String>,
        changed_at_unix_ms: u64,
    },
    /// Opt-in only: whole session store snapshot, including clears as an empty list.
    ProgramStatusChanged {
        session: ProgramStatusSession,
        changed_at_unix_ms: u64,
    },
    /// Protocol 15, explicitly requested with recognizer_roles.
    RolesChanged {
        session_id: String,
        tags: Vec<String>,
        roles: Vec<crate::recognizer::Role>,
        changed_at_unix_ms: u64,
    },
}

/// What a client hears of sessions it need not be attached to.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ObservationEvent {
    /// Everything the daemon sees of one session: sent for each session as the connection
    /// opens or the session appears, and again when something changed.
    Observed(SessionObservation),
    /// The session's program ended. The directory may keep the session for a while.
    Exited { session_id: String, exit_code: Option<i32> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionObservation {
    pub session_id: String,
    pub tags: Vec<String>,
    /// Whether the screen changes at all, a spinner included.
    pub activity: ScreenActivity,
    /// As [`ActivitySession::stable_since_unix_ms`].
    pub stable_since_unix_ms: u64,
    /// When the screen last changed other than by its harness's animation or by typing into
    /// its composer. `None` before that, and without a recognizer, which is what can tell.
    /// While output runs on, a newer time is sent every few seconds.
    pub output_changed_at_unix_ms: Option<u64>,
    pub program_status: Vec<crate::program_status::ProgramStatusRecord>,
    /// The program has reported its own status: records inferred from its screen give way.
    pub program_reported: bool,
    /// `None` for a session without one.
    pub recognizer: Option<RecognizerObservation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecognizerObservation {
    pub id: String,
    pub revision: u64,
    /// Why it could not read the present screen.
    pub error: Option<String>,
    pub roles: Vec<ObservedRole>,
}

/// A [`crate::recognizer::Role`] without its place on the screen, which moves with every
/// line of output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedRole {
    pub role: String,
    pub value: String,
    pub state: Option<crate::program_status::ProgramState>,
    pub kind: Option<crate::recognizer::RoleKind>,
}

impl From<crate::recognizer::Role> for ObservedRole {
    fn from(role: crate::recognizer::Role) -> Self {
        Self { role: role.role, value: role.value, state: role.state, kind: role.kind }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramStatusSession {
    pub session_id: String,
    pub tags: Vec<String>,
    pub available: bool,
    pub records: Vec<crate::program_status::ProgramStatusRecord>,
}

/// Packet controllers share input and intersect their content sizes.
/// Watchers do not send application input or contribute to PTY geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelRole {
    Watcher,
    Controller,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenChannel {
    pub channel: u32,
    pub session_id: String,
    /// Requested role; the granted role arrives as a `RoleState` before the
    /// initial render packet (a controller request may be granted Watcher).
    pub role: ChannelRole,
    /// Preempt the existing controller, which remains connected as a watcher.
    pub take: bool,
    #[serde(default)]
    pub identity: AttachmentIdentity,
    /// As a controller, take part in sizing the terminal. Packets cannot say otherwise.
    #[serde(skip, default = "yes")]
    pub size_vote: bool,
}

/// An attachment opened without its default view: no role is granted and no
/// render sent until a view opens on it with [`OpenView`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenAttachment {
    pub channel: u32,
    pub session_id: String,
    pub identity: AttachmentIdentity,
}

/// Client→server on an open session channel: request a role change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRequest {
    pub role: ChannelRole,
    pub take: bool,
    /// As [`OpenChannel::size_vote`].
    #[serde(skip, default = "yes")]
    pub size_vote: bool,
}

/// Server→client on a session channel: the granted role, sent on open and on
/// any later change (e.g. demotion because another client took control).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleState {
    /// Functional VT supports the live write channel; never implies reads.
    pub clipboard_writes: bool,
    pub role: ChannelRole,
    #[serde(default)]
    pub controller: Option<AttachmentIdentity>,
    #[serde(default)]
    pub denial_reason: Option<RoleDenialReason>,
    pub participants: Vec<Participant>,
    pub exclusive: Option<AttachmentIdentity>,
    pub fixed_size: Option<Resize>,
    /// What a controller's size counts for. Packets do not carry this, nor the next.
    #[serde(skip)]
    pub size_vote: SizeVote,
    /// The connection's limit allows no more than this.
    #[serde(skip)]
    pub limited: bool,
}

impl RoleState {
    pub fn rights(&self) -> Rights {
        Rights::new(self.role, self.size_vote == SizeVote::Counted)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SizeVote {
    #[default]
    Counted,
    /// The view types without one.
    None,
    /// Not counted while the client is silent. It counts again once the client is heard.
    Lapsed,
}

/// Presence is descriptive; transport-local IDs distinguish equal labels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
    pub connection: u64,
    pub channel: u32,
    pub identity: AttachmentIdentity,
    pub role: ChannelRole,
}

/// Why a controller request was granted as a watcher instead. This stays
/// separate from `controller`: identity answers who has control, while the
/// holder kind tells clients whether a retry with `take` can preempt it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleDenialReason {
    pub held_by: ControllerHolder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerHolder {
    Packet,
    Stream,
}

impl ControllerHolder {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Packet => "packet",
            Self::Stream => "stream",
        }
    }
}

/// Client→server on a views channel: open `view` with a requested role. The
/// granted role arrives as a view-wrapped `RoleState`; a live view then shares
/// the attachment's live render stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenView {
    pub view: u32,
    pub role: ChannelRole,
    pub take: bool,
    /// As [`OpenChannel::size_vote`].
    #[serde(skip, default = "yes")]
    pub size_vote: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseView {
    pub view: u32,
}

/// A per-view message. Client→server it carries input, resize, viewport, role
/// requests and history acks; server→client, history renders, view state and
/// role state. The live render stream and its acks stay unwrapped: they belong
/// to the attachment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewFrame {
    pub view: u32,
    pub msg_type: u8,
    pub payload: Vec<u8>,
}

impl ViewFrame {
    pub fn wrap(view: u32, frame: &PacketFrame) -> std::io::Result<PacketFrame> {
        PacketFrame::new(frame.channel, MSG_SESSION_VIEW, &ViewFrame { view, msg_type: frame.msg_type, payload: frame.payload.clone() })
    }

    /// The wrapped message as a frame on `channel`.
    pub fn unwrap(self, channel: u32) -> (u32, PacketFrame) {
        (self.view, PacketFrame { channel, msg_type: self.msg_type, payload: self.payload })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseChannel {
    pub channel: u32,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelExit {
    pub channel: u32,
    /// The program's exit status, or `None` when the host could not observe it.
    pub exit_code: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlError {
    pub channel: u32,
    pub message: String,
    /// Not in packets.
    #[serde(skip)]
    pub reason: Option<Refusal>,
}

impl ControlError {
    pub fn new(channel: u32, message: impl Into<String>) -> Self {
        Self { channel, message: message.into(), reason: None }
    }

    pub fn refused(channel: u32, reason: Refusal, message: impl Into<String>) -> Self {
        Self { channel, message: message.into(), reason: Some(reason) }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RenderPacket {
    pub update: TerminalRenderUpdate,
    pub links: Vec<crate::provider::TerminalViewLink>,
    pub view: crate::provider::ViewState,
    /// The scrollback at this frame, where rows of it can be asked for. Not in packets.
    #[serde(skip)]
    pub history: Option<crate::history::HistoryExtent>,
}

impl RenderPacket {
    pub fn live(update: TerminalRenderUpdate) -> Self {
        Self { update, links: Vec::new(), view: Default::default(), history: None }
    }
}

/// One atomic render generation: declarations are a complete replacement set,
/// including an empty set after deletion. Existing fragment fields are unchanged.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VirtualRenderPacket {
    pub render: RenderPacket,
    pub virtual_placements: Vec<crate::provider::TerminalVirtualPlacement>,
}

impl RenderPacket {
    pub fn frame(&self, channel: u32, virtual_placements: bool) -> std::io::Result<PacketFrame> {
        if virtual_placements {
            PacketFrame::new(
                channel,
                MSG_SESSION_RENDER_VIRTUAL,
                &VirtualRenderPacket { render: self.clone(), virtual_placements: self.update.virtual_placements.clone() },
            )
        } else {
            let mut legacy = self.clone();
            // Declarations without visible fragments must not introduce image
            // resources (or image transfers) into legacy clients' output.
            legacy.update.image_resources.retain(|resource| {
                !legacy.update.virtual_placements.iter().any(|p| p.image_id == resource.image_id && p.generation == resource.generation)
                    || legacy.update.image_placements.iter().any(|p| p.image_id == resource.image_id && p.generation == resource.generation)
            });
            PacketFrame::new(channel, MSG_SESSION_RENDER, &legacy)
        }
    }

    pub fn decode_frame(frame: &PacketFrame) -> std::io::Result<Self> {
        match frame.msg_type {
            MSG_SESSION_RENDER => frame.decode(),
            MSG_SESSION_RENDER_VIRTUAL => {
                let mut packet = frame.decode::<VirtualRenderPacket>()?;
                packet.render.update.virtual_placements = packet.virtual_placements;
                Ok(packet.render)
            }
            _ => Err(Error::new(ErrorKind::InvalidData, "not a render frame")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ack {
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Input {
    pub event: TerminalInputEvent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resize {
    pub cols: u16,
    pub rows: u16,
}

/// Client→server viewport movement (scrollbar drag, keyboard paging). The
/// resulting viewport/scrollbar state flows back through the next render
/// packet rather than a reply message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Viewport {
    pub command: crate::provider::ViewportCommand,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PacketFrame {
    pub channel: u32,
    pub msg_type: u8,
    pub payload: Vec<u8>,
}

impl PacketFrame {
    pub fn new<T: Serialize>(channel: u32, msg_type: u8, value: &T) -> std::io::Result<Self> {
        let payload = postcard::to_allocvec(value).map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
        if payload.len() > MAX_PACKET_PAYLOAD_LEN {
            return Err(Error::new(ErrorKind::InvalidInput, "packet payload exceeds maximum length"));
        }
        Ok(Self { channel, msg_type, payload })
    }

    pub fn decode<T: for<'de> Deserialize<'de>>(&self) -> std::io::Result<T> {
        postcard::from_bytes(&self.payload).map_err(|err| Error::new(ErrorKind::InvalidData, err))
    }

    /// Wire size of this frame (header plus payload), computed without
    /// encoding anything.
    pub fn encoded_len(&self) -> usize {
        HEADER_LEN + self.payload.len()
    }

    pub fn write(&self, writer: &mut impl Write) -> std::io::Result<()> {
        let len =
            u32::try_from(self.payload.len()).map_err(|_| Error::new(ErrorKind::InvalidInput, "packet payload exceeds u32 length"))?;
        writer.write_all(&self.channel.to_le_bytes())?;
        writer.write_all(&[self.msg_type])?;
        writer.write_all(&len.to_le_bytes())?;
        writer.write_all(&self.payload)
    }

    pub fn read(reader: &mut impl Read) -> std::io::Result<Self> {
        let mut header = [0u8; HEADER_LEN];
        reader.read_exact(&mut header)?;
        let channel = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let msg_type = header[4];
        let len = u32::from_le_bytes([header[5], header[6], header[7], header[8]]) as usize;
        if len > MAX_PACKET_PAYLOAD_LEN {
            return Err(Error::new(ErrorKind::InvalidData, "packet payload exceeds maximum length"));
        }
        let mut payload = vec![0u8; len];
        reader.read_exact(&mut payload)?;
        Ok(Self { channel, msg_type, payload })
    }

    pub fn read_from_buffer(buffer: &mut Vec<u8>) -> std::io::Result<Option<Self>> {
        if buffer.len() < HEADER_LEN {
            return Ok(None);
        }
        let channel = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]);
        let msg_type = buffer[4];
        let len = u32::from_le_bytes([buffer[5], buffer[6], buffer[7], buffer[8]]) as usize;
        if len > MAX_PACKET_PAYLOAD_LEN {
            return Err(Error::new(ErrorKind::InvalidData, "packet payload exceeds maximum length"));
        }
        let frame_len = HEADER_LEN.checked_add(len).ok_or_else(|| Error::new(ErrorKind::InvalidData, "packet length overflow"))?;
        if buffer.len() < frame_len {
            return Ok(None);
        }
        let payload = buffer[HEADER_LEN..frame_len].to_vec();
        buffer.drain(..frame_len);
        Ok(Some(Self { channel, msg_type, payload }))
    }
}

pub struct PacketClient<S> {
    stream: S,
    buffer: Vec<u8>,
}

impl<S: Read + Write> PacketClient<S> {
    pub fn new(stream: S) -> Self {
        Self { stream, buffer: Vec::new() }
    }

    /// The same client over what `f` makes of its transport.
    pub fn map_stream<T>(self, f: impl FnOnce(S) -> T) -> PacketClient<T> {
        PacketClient { stream: f(self.stream), buffer: self.buffer }
    }

    /// The underlying transport, e.g. to set socket timeouts.
    pub fn get_ref(&self) -> &S {
        &self.stream
    }

    pub fn open_channel(&mut self, channel: u32, session_id: &str, role: ChannelRole) -> std::io::Result<()> {
        self.write(
            CHANNEL_CONTROL,
            MSG_CONTROL_OPEN_CHANNEL,
            &OpenChannel {
                channel,
                session_id: session_id.to_string(),
                role,
                take: false,
                identity: AttachmentIdentity::default(),
                size_vote: true,
            },
        )
    }

    /// Views protocol: open an attachment with no views.
    pub fn open_attachment(&mut self, channel: u32, session_id: &str) -> std::io::Result<()> {
        self.write(
            CHANNEL_CONTROL,
            MSG_CONTROL_OPEN_ATTACHMENT,
            &OpenAttachment { channel, session_id: session_id.to_string(), identity: AttachmentIdentity::default() },
        )
    }

    pub fn close_channel(&mut self, channel: u32, reason: Option<String>) -> std::io::Result<()> {
        self.write(CHANNEL_CONTROL, MSG_CONTROL_CLOSE_CHANNEL, &CloseChannel { channel, reason })
    }

    pub fn ack(&mut self, channel: u32, generation: u64) -> std::io::Result<()> {
        self.write(channel, MSG_SESSION_ACK, &Ack { generation })
    }

    pub fn input(&mut self, channel: u32, event: TerminalInputEvent) -> std::io::Result<()> {
        self.write(channel, MSG_SESSION_INPUT, &Input { event })
    }

    pub fn resize(&mut self, channel: u32, cols: u16, rows: u16) -> std::io::Result<()> {
        self.write(channel, MSG_SESSION_RESIZE, &Resize { cols, rows })
    }

    /// None restores controller-intersection sizing.
    pub fn size_policy(&mut self, channel: u32, fixed: Option<Resize>) -> std::io::Result<()> {
        self.write(channel, MSG_SESSION_SIZE_POLICY, &fixed)
    }

    pub fn viewport(&mut self, channel: u32, command: crate::provider::ViewportCommand) -> std::io::Result<()> {
        self.write(channel, MSG_SESSION_VIEWPORT, &Viewport { command })
    }

    pub fn request_role(&mut self, channel: u32, role: ChannelRole, take: bool) -> std::io::Result<()> {
        self.write(channel, MSG_SESSION_ROLE, &RoleRequest { role, take, size_vote: true })
    }

    /// Views protocol: open another view on an open channel.
    pub fn open_view(&mut self, channel: u32, view: u32, role: ChannelRole, take: bool) -> std::io::Result<()> {
        self.write(channel, MSG_SESSION_OPEN_VIEW, &OpenView { view, role, take, size_vote: true })
    }

    pub fn close_view(&mut self, channel: u32, view: u32) -> std::io::Result<()> {
        self.write(channel, MSG_SESSION_CLOSE_VIEW, &CloseView { view })
    }

    /// Views protocol: send a per-view message (input, resize, viewport, role or history ack).
    pub fn write_view<T: Serialize>(&mut self, channel: u32, view: u32, msg_type: u8, value: &T) -> std::io::Result<()> {
        ViewFrame::wrap(view, &PacketFrame::new(channel, msg_type, value)?)?.write(&mut self.stream)
    }

    pub fn read_frame(&mut self) -> std::io::Result<PacketFrame> {
        loop {
            if let Some(frame) = PacketFrame::read_from_buffer(&mut self.buffer)? {
                return Ok(frame);
            }
            let mut chunk = [0; 8192];
            let n = self.stream.read(&mut chunk)?;
            if n == 0 {
                return Err(Error::new(ErrorKind::UnexpectedEof, "packet stream closed"));
            }
            self.buffer.extend_from_slice(&chunk[..n]);
        }
    }

    /// Read the channel's next render. This simple client never acquires image
    /// files: it declines each offer so the daemon sends the bytes instead,
    /// since the render that references an image waits for the offer's reply.
    pub fn read_render(&mut self, channel: u32) -> std::io::Result<RenderPacket> {
        loop {
            let frame = self.read_frame()?;
            if frame.channel == channel && frame.msg_type == MSG_SESSION_RENDER {
                return frame.decode();
            }
            if frame.channel == channel && frame.msg_type == MSG_SESSION_IMAGE_FILE {
                let offer = frame.decode::<ImageFile>()?;
                let declined = ImageFileResult { image_id: offer.image_id, generation: offer.generation, acquired: false };
                self.write(channel, MSG_SESSION_IMAGE_FILE_RESULT, &declined)?;
                continue;
            }
            if frame.channel == CHANNEL_CONTROL && frame.msg_type == MSG_CONTROL_ERROR {
                let error = frame.decode::<ControlError>()?;
                if error.channel == channel {
                    return Err(Error::new(ErrorKind::InvalidData, error.message));
                }
            }
        }
    }

    pub fn read_directory_delta(&mut self) -> std::io::Result<DirectoryDelta> {
        loop {
            let frame = self.read_frame()?;
            if frame.channel == CHANNEL_CONTROL && frame.msg_type == MSG_CONTROL_DIRECTORY_DELTA {
                return frame.decode();
            }
        }
    }

    pub fn read_activity_event(&mut self) -> std::io::Result<ActivityEvent> {
        loop {
            let frame = self.read_frame()?;
            if frame.channel == CHANNEL_CONTROL && frame.msg_type == MSG_CONTROL_ACTIVITY_EVENT {
                return frame.decode();
            }
        }
    }

    fn write<T: Serialize>(&mut self, channel: u32, msg_type: u8, value: &T) -> std::io::Result<()> {
        PacketFrame::new(channel, msg_type, value)?.write(&mut self.stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_accepts_client_versions_inside_advertised_range() {
        let hello = ControlHello { version: 4, min_supported_version: 2 };

        assert!(hello.accepts(2));
        assert!(hello.accepts(3));
        assert!(hello.accepts(4));
        assert!(!hello.accepts(1));
        assert!(!hello.accepts(5));
    }

    #[test]
    fn current_hello_accepts_current_protocol_version() {
        assert!(ControlHello::current().accepts(PROTOCOL_VERSION));
    }

    #[test]
    fn clipboard_effects_require_protocol_version_twelve() {
        assert_eq!(PROTOCOL_VERSION, 16);
        assert!(ControlHello::current().accepts(12));
        assert!(!ControlHello::current().accepts(11));
    }

    // Additive status events must not renumber the legacy activity variants or change legacy hello bytes.
    #[test]
    fn program_status_preserves_legacy_activity_wire_layout() {
        let event = ActivityEvent::MembershipRemoved { session_id: "s".into(), tags: vec![], changed_at_unix_ms: 0 };
        assert_eq!(postcard::to_allocvec(&event).unwrap(), [2, 1, b's', 0, 0]);
        assert_eq!(postcard::to_allocvec(&ControlHello { version: 12, min_supported_version: 12 }).unwrap(), [12, 12]);
    }

    #[test]
    fn view_frames_round_trip_the_wrapped_message() {
        let inner = PacketFrame::new(7, MSG_SESSION_INPUT, &Resize { cols: 3, rows: 4 }).expect("encode inner");
        let wrapped = ViewFrame::wrap(2, &inner).expect("wrap");
        assert_eq!((wrapped.channel, wrapped.msg_type), (7, MSG_SESSION_VIEW));
        let (view, unwrapped) = wrapped.decode::<ViewFrame>().expect("decode view frame").unwrap(7);
        assert_eq!(view, 2);
        assert_eq!(unwrapped, inner);
    }

    #[test]
    fn codec_round_trips_postcard_control_payloads() {
        let hello = ControlHello::current();
        let frame = PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_HELLO, &hello).expect("encode hello");
        let mut bytes = Vec::new();
        frame.write(&mut bytes).expect("write frame");

        let decoded = PacketFrame::read(&mut bytes.as_slice()).expect("read frame");

        assert_eq!(decoded.channel, CHANNEL_CONTROL);
        assert_eq!(decoded.msg_type, MSG_CONTROL_HELLO);
        assert_eq!(decoded.decode::<ControlHello>().expect("decode hello"), hello);
    }

    #[test]
    fn buffer_reader_skips_unknown_message_payload_by_length() {
        let unknown = PacketFrame { channel: CHANNEL_CONTROL, msg_type: 250, payload: vec![1, 2, 3, 4] };
        let directory = DirectorySnapshot {
            daemon: None,
            sessions: vec![DirectoryEntry {
                session_id: "alpha".to_string(),
                tags: vec!["role=impl".to_string()],
                state: "running".to_string(),
                controller_count: 0,
                watcher_count: 0,
                controller: None,
                recreatable: false,
                cols: 80,
                rows: 24,
                epoch: None,
                protocol: PROTOCOL_VERSION,
            }],
        };
        let known = PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_DIRECTORY_SNAPSHOT, &directory).expect("encode directory");
        let mut bytes = Vec::new();
        unknown.write(&mut bytes).expect("write unknown");
        known.write(&mut bytes).expect("write known");

        let first = PacketFrame::read_from_buffer(&mut bytes).expect("read unknown").expect("unknown frame");
        let second = PacketFrame::read_from_buffer(&mut bytes).expect("read known").expect("known frame");

        assert_eq!(first.msg_type, 250);
        assert_eq!(first.payload, vec![1, 2, 3, 4]);
        assert_eq!(second.decode::<DirectorySnapshot>().expect("decode directory"), directory);
        assert!(bytes.is_empty());
    }

    #[test]
    fn read_from_buffer_waits_for_complete_payload() {
        let frame = PacketFrame { channel: 3, msg_type: 99, payload: vec![1, 2, 3] };
        let mut bytes = Vec::new();
        frame.write(&mut bytes).expect("write frame");
        bytes.pop();

        assert!(PacketFrame::read_from_buffer(&mut bytes).expect("read partial").is_none());
    }

    #[test]
    fn oversized_packet_payload_is_rejected_before_allocation() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&CHANNEL_CONTROL.to_le_bytes());
        bytes.push(MSG_CONTROL_HELLO);
        bytes.extend_from_slice(&(MAX_PACKET_PAYLOAD_LEN as u32 + 1).to_le_bytes());

        let err = PacketFrame::read(&mut bytes.as_slice()).expect_err("oversized frame rejected");
        assert_eq!(err.kind(), ErrorKind::InvalidData);

        let err = PacketFrame::read_from_buffer(&mut bytes).expect_err("oversized buffered frame rejected");
        assert_eq!(err.kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn packet_client_read_render_surfaces_matching_control_error() {
        let mut bytes = Vec::new();
        PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_ERROR, &ControlError::new(7, "bad channel"))
            .expect("encode error")
            .write(&mut bytes)
            .expect("write error");
        let mut client = PacketClient::new(std::io::Cursor::new(bytes));

        let err = client.read_render(7).expect_err("control error should surface");
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert_eq!(err.to_string(), "bad channel");
    }

    #[test]
    fn packet_client_read_render_declines_image_file_offers() {
        struct Duplex {
            input: std::io::Cursor<Vec<u8>>,
            output: Vec<u8>,
        }
        impl Read for Duplex {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.input.read(buf)
            }
        }
        impl Write for Duplex {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.output.write(buf)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut input = Vec::new();
        let offer = ImageFile { image_id: 3, generation: 9, len: 64, path: "image".to_string() };
        PacketFrame::new(7, MSG_SESSION_IMAGE_FILE, &offer).expect("encode offer").write(&mut input).expect("write offer");
        PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_ERROR, &ControlError::new(7, "end"))
            .expect("encode error")
            .write(&mut input)
            .expect("write error");
        let mut client = PacketClient::new(Duplex { input: std::io::Cursor::new(input), output: Vec::new() });

        client.read_render(7).expect_err("stream ends with a control error");
        let reply = PacketFrame::read(&mut client.stream.output.as_slice()).expect("declined offer reply");
        assert_eq!((reply.channel, reply.msg_type), (7, MSG_SESSION_IMAGE_FILE_RESULT));
        let result = reply.decode::<ImageFileResult>().expect("decode reply");
        assert_eq!((result.image_id, result.generation, result.acquired), (3, 9, false));
    }

    #[test]
    fn packet_client_reads_activity_events() {
        let event = ActivityEvent::MembershipAdded {
            session: ActivitySession {
                session_id: "alpha".to_string(),
                tags: vec!["role=impl".to_string()],
                activity: ScreenActivity::Active,
                stable_since_unix_ms: 1_000,
                last_output_at_unix_ms: Some(1_000),
            },
            changed_at_unix_ms: 1_000,
        };
        let mut bytes = Vec::new();
        PacketFrame::new(
            CHANNEL_CONTROL,
            MSG_CONTROL_DIRECTORY_DELTA,
            &DirectoryDelta { daemon: None, upserted: Vec::new(), removed_session_ids: Vec::new() },
        )
        .expect("encode unrelated delta")
        .write(&mut bytes)
        .expect("write unrelated delta");
        PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_ACTIVITY_EVENT, &event)
            .expect("encode activity event")
            .write(&mut bytes)
            .expect("write activity event");
        let mut client = PacketClient::new(std::io::Cursor::new(bytes));

        assert_eq!(client.read_activity_event().expect("read activity event"), event);
    }
}

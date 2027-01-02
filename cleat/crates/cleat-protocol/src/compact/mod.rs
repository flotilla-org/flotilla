//! The compact format: CBOR messages (flotilla ADR 0063) in which a row is a
//! list of runs, a style is sent once, and a part of a frame that did not
//! change is left out. `compact.cddl` beside this file is the contract; a
//! client in another language needs only that.
//!
//! Each end of a connection has one codec, which holds what the other end was
//! told: [`DaemonCodec`], and the two halves of [`client`]. Messages must be encoded in the
//! order they are sent, and decoded in the order they arrive.

mod cells;
mod wire;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use flotilla_cbor::{Bytes, ErrorKind, Framing, Limits, Message, HEADER_LEN};

pub use self::wire::Hello;
use self::{
    cells::{KnownStyles, StyleTable},
    wire::{
        Cursor, CursorStyle, Daemon, Event, FromClient, FromDaemon, HistoryPart, Holder, ImageResource, Key, KeyAction, Modes, MouseButton,
        MouseKind, NamedKey, Participant, Placement, Render, Report, RightsState, Scroll, Session, State, Status, Tracking, ViewLink,
        Viewport, ViewportState, VirtualPlacement,
    },
};
use crate::{
    clipboard::ClipboardEvent,
    history::{HistoryExtent, HistoryRequest, HistoryRows, MAX_HISTORY_ROWS},
    limit::Rights,
    message::{ClientMessage, DaemonMessage},
    packet::{
        ChannelExit, ClipboardLoss, CloseChannel, ControlError, DirectoryDaemon, DirectoryDelta, DirectoryEntry, DirectorySnapshot,
        ImageChunk, ImageFile, ImageFileResult, ObservationEvent, OpenAttachment, OpenChannel, OpenView, RenderPacket, Resize,
        RoleDenialReason, RoleRequest, RoleState, SizeVote,
    },
    provider::{
        DirtyState, TerminalCursor, TerminalFocusEvent, TerminalGeometry, TerminalImagePlacement, TerminalImageResource,
        TerminalInputEvent, TerminalKey, TerminalKeyEvent, TerminalModifiers, TerminalMouseButtons, TerminalMouseEvent, TerminalPasteEvent,
        TerminalRenderUpdate, TerminalRenderUpdateOp, TerminalRenderUpdateOpKind as OpKind, TerminalResizeEvent, TerminalScrollbarState,
        TerminalTextEvent, TerminalViewLink, TerminalVirtualPlacement, ViewState, ViewStatus, ViewportCommand,
    },
    vt::TerminalModeState,
};

/// The protocol after the packets' 16.
pub const VERSION: u16 = 17;
pub const MIN_VERSION: u16 = 17;

/// What an HTTP upgrade calls this format.
pub const UPGRADE: &str = "cleat-packet/2";

/// Of one message. An element is at least a byte, so their number needs no
/// limit of its own.
pub const LIMITS: Limits =
    Limits { max_message: 4 * 1024 * 1024, max_depth: 32, max_elements: 4 * 1024 * 1024, max_byte_string: 4 * 1024 * 1024 };

pub const FRAMING: Framing = Framing::new(*b"cleat/17", LIMITS);

/// A frame of more cells than any screen has is not read: a run of empty cells
/// is far smaller written down than in memory.
const MAX_CELLS: usize = 4 * 1024 * 1024;

impl Message for FromDaemon {
    const TYPES: &'static [&'static str] = &[
        "hello",
        "directory",
        "directory_changed",
        "opened",
        "exited",
        "channel_error",
        "image_file",
        "image",
        "render",
        "history",
        "view_state",
        "rights",
        "view_refused",
        "clipboard",
        "clipboard_lost",
        "observed",
        "observed_exit",
    ];
}

impl Message for FromClient {
    const TYPES: &'static [&'static str] = &[
        "open",
        "close",
        "open_view",
        "close_view",
        "rights",
        "input",
        "resize",
        "fix_size",
        "scroll",
        "shown",
        "image_file",
        "history",
        "alive",
    ];
}

fn text(err: impl std::fmt::Display) -> String {
    err.to_string()
}

/// The first whole message in `buffer`, which it is taken out of.
fn take_body(buffer: &mut Vec<u8>) -> Result<Option<Vec<u8>>, String> {
    let Some(header) = buffer.first_chunk::<HEADER_LEN>() else { return Ok(None) };
    let end = HEADER_LEN + FRAMING.body_len(header).map_err(text)?;
    if buffer.len() < end {
        return Ok(None);
    }
    let body = buffer[HEADER_LEN..end].to_vec();
    buffer.drain(..end);
    Ok(Some(body))
}

/// How many bytes `buffer` lacks for certain before a message in it is whole.
pub fn wanted(buffer: &[u8]) -> usize {
    match buffer.first_chunk::<HEADER_LEN>() {
        None => HEADER_LEN - buffer.len(),
        Some(header) => (HEADER_LEN + FRAMING.body_len(header).unwrap_or(0)).saturating_sub(buffer.len()).max(1),
    }
}

/// Take the message a daemon opens with out of `buffer`, once it is there.
pub fn take_hello(buffer: &mut Vec<u8>) -> Result<Option<Hello>, String> {
    let Some(body) = take_body(buffer)? else { return Ok(None) };
    match flotilla_cbor::decode_message(&body, &LIMITS).map_err(text)? {
        FromDaemon::Hello(hello) => Ok(Some(hello)),
        _ => Err("the daemon did not start with its hello".into()),
    }
}

pub fn encode_hello(hello: &Hello) -> Result<Vec<u8>, String> {
    FRAMING.encode(&FromDaemon::Hello(hello.clone())).map_err(text)
}

/// The parts of a frame that a stream sends only when they change.
#[derive(Clone, Debug, Default, PartialEq)]
struct Parts {
    geometry: TerminalGeometry,
    viewport: (crate::provider::TerminalViewportKind, u64, TerminalScrollbarState),
    modes: TerminalModeState,
    cursor: TerminalCursor,
    history: Option<HistoryExtent>,
    images: Vec<TerminalImageResource>,
    placements: Vec<TerminalImagePlacement>,
    virtual_placements: Vec<TerminalVirtualPlacement>,
    links: Vec<TerminalViewLink>,
}

/// The daemon's end of a connection.
#[derive(Debug, Default)]
pub struct DaemonCodec {
    channels: HashMap<u32, Written>,
}

/// What a client was told on one channel. Every stream begins with
/// [`Parts::default`], and is known by its view.
#[derive(Debug, Default)]
struct Written {
    styles: StyleTable,
    streams: HashMap<Option<u32>, Parts>,
}

/// A client's message, and which host of the session it was meant for, if the
/// client said.
#[derive(Clone, Debug, PartialEq)]
pub struct Stamped {
    pub message: ClientMessage,
    pub epoch: Option<u64>,
}

impl DaemonCodec {
    /// After an error the client knows of everything encoded before, and
    /// nothing of this message: rows that only it had must be sent again.
    pub fn encode(&mut self, message: &DaemonMessage) -> Result<Vec<u8>, String> {
        let wire = match message {
            DaemonMessage::Render { channel, packet } => return self.encode_render(*channel, None, packet),
            DaemonMessage::ViewRender { channel, view, packet } => return self.encode_render(*channel, Some(*view), packet),
            DaemonMessage::History { channel, rows } => return self.encode_history(*channel, rows),
            DaemonMessage::Directory(DirectorySnapshot { daemon, sessions }) => {
                FromDaemon::Directory { daemon: daemon.as_ref().map(Daemon::from), sessions: sessions.iter().map(Session::from).collect() }
            }
            DaemonMessage::DirectoryChanged(DirectoryDelta { daemon, upserted, removed_session_ids }) => FromDaemon::DirectoryChanged {
                daemon: daemon.as_ref().map(Daemon::from),
                changed: upserted.iter().map(Session::from).collect(),
                removed: removed_session_ids.clone(),
            },
            DaemonMessage::Opened { channel, epoch } => {
                self.channels.insert(*channel, Written::default());
                FromDaemon::Opened { channel: *channel, epoch: *epoch }
            }
            DaemonMessage::Exited(ChannelExit { channel, exit_code }) => FromDaemon::Exited { channel: *channel, exit_code: *exit_code },
            DaemonMessage::ChannelError(ControlError { channel, message, reason }) => {
                self.channels.remove(channel);
                FromDaemon::ChannelError { channel: *channel, message: message.clone(), reason: *reason }
            }
            DaemonMessage::ImageFile { channel, file } => FromDaemon::ImageFile {
                channel: *channel,
                image: file.image_id,
                generation: file.generation,
                size: file.len,
                path: file.path.clone(),
            },
            DaemonMessage::Image { channel, chunk } => FromDaemon::Image(wire::Image {
                channel: *channel,
                image: chunk.image_id,
                generation: chunk.generation,
                size: chunk.total_len,
                offset: chunk.offset,
                bytes: Bytes(chunk.bytes.clone()),
            }),
            DaemonMessage::ViewState { channel, view, state } => {
                FromDaemon::ViewState { channel: *channel, view: *view, state: state.into() }
            }
            DaemonMessage::Role { channel, view, state } => FromDaemon::Rights { channel: *channel, view: *view, state: state.into() },
            DaemonMessage::ViewRefused { channel, view } => FromDaemon::ViewRefused { channel: *channel, view: *view },
            DaemonMessage::Clipboard { channel, event } => FromDaemon::Clipboard {
                channel: *channel,
                session_epoch: Bytes(event.session_epoch.to_vec()),
                connection_epoch: event.connection_epoch,
                sequence: event.sequence,
                destination: event.destination,
                text: event.text.clone(),
            },
            DaemonMessage::ClipboardLoss { channel, loss } => FromDaemon::ClipboardLost { channel: *channel, dropped: loss.dropped },
            DaemonMessage::Observation(ObservationEvent::Observed(session)) => FromDaemon::Observed { session: session.clone() },
            DaemonMessage::Observation(ObservationEvent::Exited { session_id, exit_code }) => {
                FromDaemon::ObservedExit { session: session_id.clone(), exit_code: *exit_code }
            }
            DaemonMessage::ActivitySnapshot(_) | DaemonMessage::Activity(_) => return Err("observations say this here".into()),
            DaemonMessage::Moved { .. } | DaemonMessage::SharedImage { .. } => return Err("not sent over a connection".into()),
        };
        FRAMING.encode(&wire).map_err(text)
    }

    /// The client closed a channel, and may use its number again.
    pub fn close_channel(&mut self, channel: u32) {
        self.channels.remove(&channel);
    }

    /// The same of a view, whose number then means another stream.
    pub fn close_view(&mut self, channel: u32, view: u32) {
        if let Some(written) = self.channels.get_mut(&channel) {
            written.streams.remove(&Some(view));
        }
    }

    fn encode_render(&mut self, channel: u32, view: Option<u32>, packet: &RenderPacket) -> Result<Vec<u8>, String> {
        let RenderPacket { update, links, view: state, history } = packet;
        let written = self.channels.entry(channel).or_default();
        let parts = Parts {
            geometry: update.geometry,
            viewport: (update.viewport_kind, update.scrollback_offset_rows, update.scrollbar),
            modes: update.terminal_modes,
            cursor: update.cursor,
            history: *history,
            images: update.image_resources.clone(),
            placements: update.image_placements.clone(),
            virtual_placements: update.virtual_placements.clone(),
            links: links.clone(),
        };
        let last = written.streams.remove(&view).unwrap_or_default();
        let mut render = Render {
            channel,
            view,
            generation: update.render_generation,
            size: (update.cols, update.rows),
            state: state.into(),
            geometry: (parts.geometry != last.geometry).then(|| {
                let of = parts.geometry;
                (of.cell_width_px, of.cell_height_px, of.content_x_px, of.content_y_px, of.content_width_px, of.content_height_px)
            }),
            viewport: (parts.viewport != last.viewport).then(|| {
                let (kind, back, bar) = parts.viewport;
                let (total, shown, top) = (bar.total_rows, bar.viewport_rows, bar.viewport_top_row);
                ViewportState(Viewport(kind), back, Viewport(bar.viewport_kind), total, shown, top, bar.at_bottom)
            }),
            modes: (parts.modes != last.modes).then(|| parts.modes.into()),
            cursor: (parts.cursor != last.cursor).then(|| parts.cursor.into()),
            history: (parts.history != last.history)
                .then(|| HistoryPart(parts.history.map(|extent| (extent.id, extent.first, extent.end)))),
            images: (parts.images != last.images).then(|| parts.images.iter().map(ImageResource::from).collect()),
            placements: (parts.placements != last.placements).then(|| parts.placements.iter().map(Placement::from).collect()),
            virtual_placements: (parts.virtual_placements != last.virtual_placements)
                .then(|| parts.virtual_placements.iter().map(VirtualPlacement::from).collect()),
            links: (parts.links != last.links)
                .then(|| parts.links.iter().map(|link| ViewLink(link.col, link.row, Bytes(link.uri.clone()))).collect()),
            ..Render::default()
        };
        let mut rows = Vec::new();
        for op in &update.ops {
            match op.kind {
                OpKind::ScrollCopy if rows.is_empty() => render.moved.push((op.src_row, op.dst_row, op.row_count)),
                OpKind::ScrollCopy => return Err("rows moved after others were replaced".into()),
                OpKind::FullVisibleReplace => {
                    render.full = true;
                    rows.extend(&op.rows);
                }
                OpKind::RowReplace => rows.extend(&op.rows),
            }
        }
        render.rows = written.styles.rows(rows);
        (render.styles, render.dropped_styles) = written.styles.changes();
        let encoded = FRAMING.encode(&FromDaemon::Render(Box::new(render))).map_err(text);
        if encoded.is_err() {
            written.styles.start_over();
        }
        written.streams.insert(view, if encoded.is_ok() { parts } else { last });
        encoded
    }

    fn encode_history(&mut self, channel: u32, rows: &HistoryRows) -> Result<Vec<u8>, String> {
        let written = self.channels.entry(channel).or_default();
        let mut history = wire::History {
            channel,
            history: (rows.extent.id, rows.extent.first, rows.extent.end),
            first: rows.first,
            cols: rows.cols,
            rows: written.styles.rows(&rows.rows),
            pictured: rows.pictured.clone(),
            styles: Vec::new(),
            dropped_styles: Vec::new(),
        };
        (history.styles, history.dropped_styles) = written.styles.changes();
        FRAMING.encode(&FromDaemon::History(history)).map_err(|err| {
            written.styles.start_over();
            text(err)
        })
    }

    /// The next message in `buffer`. `Ok(Some(None))` for one of a type that
    /// this daemon does not know. An error means that the client cannot be
    /// understood any further.
    #[allow(clippy::type_complexity)]
    pub fn take(&self, buffer: &mut Vec<u8>) -> Result<Option<Option<Stamped>>, String> {
        let Some(body) = take_body(buffer)? else { return Ok(None) };
        match flotilla_cbor::decode_message::<FromClient>(&body, &LIMITS) {
            Ok(message) => Ok(Some(Some(message.into()))),
            Err(err) if err.kind() == ErrorKind::UnknownType => Ok(Some(None)),
            Err(err) => Err(text(err)),
        }
    }
}

/// A client's end of a connection: what it says and what it hears, which may
/// be on two threads.
pub fn client() -> (ClientSpeaker, ClientHearer) {
    let hosts = Arc::<Mutex<Hosts>>::default();
    (ClientSpeaker { hosts: Arc::clone(&hosts) }, ClientHearer { hosts, channels: HashMap::new() })
}

/// Which host of a session a change is meant for.
#[derive(Debug, Default)]
struct Hosts {
    /// The present host of each session the daemon listed.
    sessions: HashMap<String, u64>,
    /// The host each open channel is on, if the daemon says.
    channels: HashMap<u32, Option<u64>>,
}

fn lock(hosts: &Mutex<Hosts>) -> MutexGuard<'_, Hosts> {
    hosts.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
pub struct ClientSpeaker {
    hosts: Arc<Mutex<Hosts>>,
}

#[derive(Debug)]
pub struct ClientHearer {
    hosts: Arc<Mutex<Hosts>>,
    channels: HashMap<u32, Read>,
}

#[derive(Debug, Default)]
struct Read {
    styles: KnownStyles,
    streams: HashMap<Option<u32>, Parts>,
}

impl ClientSpeaker {
    pub fn encode(&mut self, message: &ClientMessage) -> Result<Vec<u8>, String> {
        let mut hosts = lock(&self.hosts);
        let epoch = match message {
            ClientMessage::OpenChannel(OpenChannel { session_id, channel, .. })
            | ClientMessage::OpenAttachment(OpenAttachment { session_id, channel, .. }) => {
                let epoch = hosts.sessions.get(session_id).copied();
                hosts.channels.insert(*channel, epoch);
                epoch
            }
            ClientMessage::CloseChannel(close) => hosts.channels.remove(&close.channel).flatten(),
            message => hosts.channels.get(&message.channel()).copied().flatten(),
        };
        drop(hosts);
        FRAMING.encode(&FromClient::new(message, epoch)).map_err(text)
    }
}

impl ClientHearer {
    /// The next message in `buffer`. `Ok(Some(None))` for one of a type that
    /// this client does not know. An error means that the daemon cannot be
    /// understood any further.
    #[allow(clippy::type_complexity)]
    pub fn take(&mut self, buffer: &mut Vec<u8>) -> Result<Option<Option<DaemonMessage>>, String> {
        let Some(body) = take_body(buffer)? else { return Ok(None) };
        // The enum would read a frame's rows twice.
        let kind = match flotilla_cbor::message_type(&body, &LIMITS, FromDaemon::TYPES) {
            Ok(kind) => kind,
            Err(err) if err.kind() == ErrorKind::UnknownType => return Ok(Some(None)),
            Err(err) => return Err(text(err)),
        };
        match kind.as_str() {
            "render" => {
                let render: Render = flotilla_cbor::from_slice(&body, &LIMITS).map_err(text)?;
                self.open(render.channel).map(|read| read.render(render)).transpose()
            }
            "history" => {
                let history: wire::History = flotilla_cbor::from_slice(&body, &LIMITS).map_err(text)?;
                self.open(history.channel).map(|read| read.history(history)).transpose()
            }
            _ => self.other(flotilla_cbor::from_slice(&body, &LIMITS).map_err(text)?),
        }
        .map(Some)
    }

    /// What is known of a channel. None when the client has closed it: it then
    /// has no use for the frame, nor for the styles that came with it.
    fn open(&mut self, channel: u32) -> Option<&mut Read> {
        if lock(&self.hosts).channels.contains_key(&channel) {
            return Some(self.channels.entry(channel).or_default());
        }
        self.channels.remove(&channel);
        None
    }

    fn other(&mut self, message: FromDaemon) -> Result<Option<DaemonMessage>, String> {
        Ok(Some(match message {
            FromDaemon::Hello(_) | FromDaemon::Render(_) | FromDaemon::History(_) => return Ok(None),
            FromDaemon::Directory { daemon, sessions } => {
                let sessions: Vec<_> = sessions.into_iter().map(DirectoryEntry::from).collect();
                let mut hosts = lock(&self.hosts);
                hosts.sessions.clear();
                hosts.note(&sessions);
                DaemonMessage::Directory(DirectorySnapshot { daemon: daemon.map(DirectoryDaemon::from), sessions })
            }
            FromDaemon::DirectoryChanged { daemon, changed, removed } => {
                let upserted: Vec<_> = changed.into_iter().map(DirectoryEntry::from).collect();
                let mut hosts = lock(&self.hosts);
                hosts.note(&upserted);
                for session in &removed {
                    hosts.sessions.remove(session);
                }
                let daemon = daemon.map(DirectoryDaemon::from);
                DaemonMessage::DirectoryChanged(DirectoryDelta { daemon, upserted, removed_session_ids: removed })
            }
            FromDaemon::Opened { channel, epoch } => {
                self.channels.remove(&channel);
                if let Some(host) = lock(&self.hosts).channels.get_mut(&channel) {
                    *host = Some(epoch);
                }
                DaemonMessage::Opened { channel, epoch }
            }
            FromDaemon::Exited { channel, exit_code } => DaemonMessage::Exited(ChannelExit { channel, exit_code }),
            FromDaemon::ChannelError { channel, message, reason } => {
                self.channels.remove(&channel);
                lock(&self.hosts).channels.remove(&channel);
                DaemonMessage::ChannelError(ControlError { channel, message, reason })
            }
            FromDaemon::ImageFile { channel, image, generation, size, path } => {
                DaemonMessage::ImageFile { channel, file: ImageFile { image_id: image, generation, len: size, path } }
            }
            FromDaemon::Image(image) => image.into(),
            FromDaemon::ViewState { channel, view, state } => DaemonMessage::ViewState { channel, view, state: state.into() },
            FromDaemon::Rights { channel, view, state } => DaemonMessage::Role { channel, view, state: state.into() },
            FromDaemon::ViewRefused { channel, view } => DaemonMessage::ViewRefused { channel, view },
            FromDaemon::Clipboard { channel, session_epoch, connection_epoch, sequence, destination, text } => {
                let session_epoch = session_epoch.0.try_into().map_err(|_| "a clipboard epoch is 16 bytes")?;
                let event = ClipboardEvent { session_epoch, connection_epoch, sequence, destination, text };
                DaemonMessage::Clipboard { channel, event }
            }
            FromDaemon::ClipboardLost { channel, dropped } => DaemonMessage::ClipboardLoss { channel, loss: ClipboardLoss { dropped } },
            FromDaemon::Observed { session } => DaemonMessage::Observation(ObservationEvent::Observed(session)),
            FromDaemon::ObservedExit { session, exit_code } => {
                DaemonMessage::Observation(ObservationEvent::Exited { session_id: session, exit_code })
            }
        }))
    }
}

/// Reads what one attachment shows, its frames and images, out of what a
/// daemon said to some client: a recording of it, say. It can read no other
/// message, so that a page need not load the code for them.
#[derive(Debug, Default)]
pub struct ShownReader(Read);

impl ShownReader {
    /// The next frame or piece of an image in `buffer`. After an error nothing
    /// more can be read.
    pub fn take(&mut self, buffer: &mut Vec<u8>) -> Result<Option<DaemonMessage>, String> {
        while let Some(body) = take_body(buffer)? {
            match flotilla_cbor::message_type(&body, &LIMITS, FromDaemon::TYPES) {
                Ok(kind) if kind == "render" => {
                    return self.0.render(flotilla_cbor::from_slice(&body, &LIMITS).map_err(text)?).map(Some);
                }
                Ok(kind) if kind == "image" => {
                    return Ok(Some(flotilla_cbor::from_slice::<wire::Image>(&body, &LIMITS).map_err(text)?.into()));
                }
                // It may have brought styles that a frame then uses.
                Ok(kind) if kind == "history" => {
                    self.0.history(flotilla_cbor::from_slice(&body, &LIMITS).map_err(text)?)?;
                }
                Err(err) if err.kind() != ErrorKind::UnknownType => return Err(text(err)),
                _ => {}
            }
        }
        Ok(None)
    }
}

impl From<wire::Image> for DaemonMessage {
    fn from(image: wire::Image) -> Self {
        let wire::Image { channel, image, generation, size, offset, bytes } = image;
        Self::Image { channel, chunk: ImageChunk { image_id: image, generation, total_len: size, offset, bytes: bytes.0 } }
    }
}

impl Read {
    fn render(&mut self, render: Render) -> Result<DaemonMessage, String> {
        let (cols, rows) = render.size;
        if usize::from(cols) * usize::from(rows) > MAX_CELLS || render.rows.len() > usize::from(rows) {
            return Err(format!("a frame of {cols} columns and {rows} rows is too large"));
        }
        self.styles.learn(render.styles);
        let mut replaced = Vec::with_capacity(render.rows.len());
        for row in render.rows {
            replaced.push(self.styles.row(row, cols)?);
        }
        self.styles.forget(&render.dropped_styles);

        let parts = self.streams.entry(render.view).or_default();
        if let Some((cell_width_px, cell_height_px, content_x_px, content_y_px, content_width_px, content_height_px)) = render.geometry {
            parts.geometry =
                TerminalGeometry { cell_width_px, cell_height_px, content_x_px, content_y_px, content_width_px, content_height_px };
        }
        if let Some(ViewportState(kind, back, bar, total_rows, viewport_rows, viewport_top_row, at_bottom)) = render.viewport {
            let bar = TerminalScrollbarState { viewport_kind: bar.0, total_rows, viewport_rows, viewport_top_row, at_bottom };
            parts.viewport = (kind.0, back, bar);
        }
        if let Some(modes) = render.modes {
            parts.modes = modes.into();
        }
        if let Some(cursor) = render.cursor {
            parts.cursor = cursor.into();
        }
        if let Some(HistoryPart(extent)) = render.history {
            parts.history = extent.map(|(id, first, end)| HistoryExtent { id, first, end });
        }
        if let Some(images) = render.images {
            parts.images = images.into_iter().map(TerminalImageResource::try_from).collect::<Result<_, _>>()?;
        }
        if let Some(placements) = render.placements {
            parts.placements = placements.into_iter().map(TerminalImagePlacement::from).collect();
        }
        if let Some(placements) = render.virtual_placements {
            parts.virtual_placements = placements.into_iter().map(TerminalVirtualPlacement::from).collect();
        }
        if let Some(links) = render.links {
            parts.links = links.into_iter().map(|ViewLink(col, row, uri)| TerminalViewLink { col, row, uri: uri.0 }).collect();
        }

        let mut ops: Vec<_> = render
            .moved
            .into_iter()
            .map(|(src_row, dst_row, row_count)| TerminalRenderUpdateOp {
                kind: OpKind::ScrollCopy,
                src_row,
                dst_row,
                row_count,
                col_count: cols,
                ..TerminalRenderUpdateOp::default()
            })
            .collect();
        if render.full {
            ops.push(TerminalRenderUpdateOp {
                kind: OpKind::FullVisibleReplace,
                row_count: rows,
                col_count: cols,
                rows: replaced,
                ..TerminalRenderUpdateOp::default()
            });
        } else {
            ops.extend(replaced.into_iter().map(|row| TerminalRenderUpdateOp {
                kind: OpKind::RowReplace,
                first_row: row.row,
                row_count: 1,
                col_count: cols,
                rows: vec![row],
                ..TerminalRenderUpdateOp::default()
            }));
        }
        let packet = RenderPacket {
            update: TerminalRenderUpdate {
                cols,
                rows,
                geometry: parts.geometry,
                viewport_kind: parts.viewport.0,
                scrollback_offset_rows: parts.viewport.1,
                scrollbar: parts.viewport.2,
                terminal_modes: parts.modes,
                render_generation: render.generation,
                cursor: parts.cursor,
                // With no rows, something else changed: an image or the cursor.
                dirty: if render.full { DirtyState::Full } else { DirtyState::Partial },
                ops,
                image_resources: parts.images.clone(),
                image_placements: parts.placements.clone(),
                virtual_placements: parts.virtual_placements.clone(),
            },
            links: parts.links.clone(),
            view: render.state.into(),
            history: parts.history,
        };
        let channel = render.channel;
        Ok(match render.view {
            Some(view) => DaemonMessage::ViewRender { channel, view, packet },
            None => DaemonMessage::Render { channel, packet },
        })
    }

    fn history(&mut self, history: wire::History) -> Result<DaemonMessage, String> {
        if history.rows.len() > MAX_HISTORY_ROWS as usize {
            return Err("too many history rows in one message".into());
        }
        self.styles.learn(history.styles);
        let mut rows = Vec::with_capacity(history.rows.len());
        for row in history.rows {
            rows.push(self.styles.row(row, history.cols)?);
        }
        self.styles.forget(&history.dropped_styles);
        let (id, first, end) = history.history;
        let extent = HistoryExtent { id, first, end };
        let rows = HistoryRows { extent, first: history.first, cols: history.cols, rows, pictured: history.pictured };
        Ok(DaemonMessage::History { channel: history.channel, rows })
    }
}

impl Hosts {
    fn note(&mut self, sessions: &[DirectoryEntry]) {
        for session in sessions {
            match session.epoch {
                Some(epoch) => self.sessions.insert(session.session_id.clone(), epoch),
                None => self.sessions.remove(&session.session_id),
            };
        }
    }
}

// --- the values as they are written --------------------------------------------

impl From<&DirectoryDaemon> for Daemon {
    fn from(daemon: &DirectoryDaemon) -> Self {
        Self { build: daemon.build.clone(), state: daemon.drain_state.clone() }
    }
}

impl From<Daemon> for DirectoryDaemon {
    fn from(daemon: Daemon) -> Self {
        Self { generation: None, build: daemon.build, drain_state: daemon.state }
    }
}

impl From<&DirectoryEntry> for Session {
    fn from(entry: &DirectoryEntry) -> Self {
        Self {
            id: entry.session_id.clone(),
            tags: entry.tags.clone(),
            state: entry.state.clone(),
            controllers: entry.controller_count,
            watchers: entry.watcher_count,
            controller: entry.controller.clone(),
            recreatable: entry.recreatable,
            size: (entry.cols, entry.rows),
            epoch: entry.epoch,
            protocol: entry.protocol,
            at_prompt: entry.at_prompt,
            running: entry.running.clone(),
        }
    }
}

impl From<Session> for DirectoryEntry {
    fn from(session: Session) -> Self {
        Self {
            session_id: session.id,
            tags: session.tags,
            state: session.state,
            controller_count: session.controllers,
            watcher_count: session.watchers,
            controller: session.controller,
            recreatable: session.recreatable,
            cols: session.size.0,
            rows: session.size.1,
            epoch: session.epoch,
            protocol: session.protocol,
            at_prompt: session.at_prompt,
            running: session.running,
        }
    }
}

impl From<&ViewState> for State {
    fn from(state: &ViewState) -> Self {
        Self { status: (state.status != ViewStatus::Live).then_some(Status(state.status)), notice: state.notice.clone() }
    }
}

impl From<State> for ViewState {
    fn from(state: State) -> Self {
        Self { status: state.status.map_or(ViewStatus::Live, |status| status.0), notice: state.notice }
    }
}

const MODE_BITS: [fn(&mut TerminalModeState) -> &mut bool; 6] = [
    |modes| &mut modes.active_alternate_screen,
    |modes| &mut modes.application_cursor_keys,
    |modes| &mut modes.alternate_scroll,
    |modes| &mut modes.mouse_tracking,
    |modes| &mut modes.mouse_sgr,
    |modes| &mut modes.mouse_sgr_pixels,
];

const CURSOR_BITS: [fn(&mut TerminalCursor) -> &mut bool; 3] =
    [|cursor| &mut cursor.visible, |cursor| &mut cursor.blink, |cursor| &mut cursor.wide_tail];

fn pack<T>(mut value: T, bits: &[fn(&mut T) -> &mut bool]) -> u8 {
    bits.iter().enumerate().fold(0, |packed, (bit, flag)| packed | u8::from(*flag(&mut value)) << bit)
}

fn unpack<T>(mut value: T, packed: u8, bits: &[fn(&mut T) -> &mut bool]) -> T {
    for (bit, flag) in bits.iter().enumerate() {
        *flag(&mut value) = packed & 1 << bit != 0;
    }
    value
}

impl From<TerminalModeState> for Modes {
    fn from(modes: TerminalModeState) -> Self {
        Self(pack(modes, &MODE_BITS), Tracking(modes.mouse_tracking_mode), Report(modes.mouse_report_format))
    }
}

impl From<Modes> for TerminalModeState {
    fn from(Modes(bits, tracking, report): Modes) -> Self {
        unpack(Self { mouse_tracking_mode: tracking.0, mouse_report_format: report.0, ..Self::default() }, bits, &MODE_BITS)
    }
}

impl From<TerminalCursor> for Cursor {
    fn from(cursor: TerminalCursor) -> Self {
        Self(cursor.col, cursor.row, CursorStyle(cursor.style), pack(cursor, &CURSOR_BITS))
    }
}

impl From<Cursor> for TerminalCursor {
    fn from(Cursor(col, row, style, bits): Cursor) -> Self {
        unpack(Self { col, row, style: style.0, ..Self::default() }, bits, &CURSOR_BITS)
    }
}

impl From<&TerminalImageResource> for ImageResource {
    fn from(image: &TerminalImageResource) -> Self {
        let TerminalImageResource { image_id, generation, width_px, height_px, format, compression, data_len } = *image;
        Self(image_id, generation, width_px, height_px, format, compression, data_len as u64)
    }
}

impl TryFrom<ImageResource> for TerminalImageResource {
    type Error = String;

    fn try_from(image: ImageResource) -> Result<Self, String> {
        let ImageResource(image_id, generation, width_px, height_px, format, compression, len) = image;
        let data_len = usize::try_from(len).map_err(text)?;
        Ok(Self { image_id, generation, width_px, height_px, format, compression, data_len })
    }
}

impl From<&TerminalImagePlacement> for Placement {
    fn from(of: &TerminalImagePlacement) -> Self {
        Self {
            image: of.image_id,
            generation: of.generation,
            id: of.placement_id,
            z: of.z,
            at: (of.viewport_col, of.viewport_row),
            grid: (of.grid_cols, of.grid_rows),
            pixels: (of.pixel_width, of.pixel_height),
            source: (of.source_x, of.source_y, of.source_width, of.source_height),
            offset: (of.x_offset_px, of.y_offset_px),
            flags: of.flags,
        }
    }
}

impl From<Placement> for TerminalImagePlacement {
    fn from(of: Placement) -> Self {
        Self {
            image_id: of.image,
            generation: of.generation,
            placement_id: of.id,
            z: of.z,
            viewport_col: of.at.0,
            viewport_row: of.at.1,
            grid_cols: of.grid.0,
            grid_rows: of.grid.1,
            pixel_width: of.pixels.0,
            pixel_height: of.pixels.1,
            source_x: of.source.0,
            source_y: of.source.1,
            source_width: of.source.2,
            source_height: of.source.3,
            x_offset_px: of.offset.0,
            y_offset_px: of.offset.1,
            flags: of.flags,
        }
    }
}

impl From<&TerminalVirtualPlacement> for VirtualPlacement {
    fn from(of: &TerminalVirtualPlacement) -> Self {
        Self {
            handle: of.handle,
            order: of.creation_order,
            image: of.image_id,
            generation: of.generation,
            id: of.placement_id,
            id_explicit: of.placement_id_explicit,
            grid: (of.columns, of.rows),
            z: of.z,
            source: (of.source_x, of.source_y, of.source_width, of.source_height),
            offset: (of.x_offset_px, of.y_offset_px),
        }
    }
}

impl From<VirtualPlacement> for TerminalVirtualPlacement {
    fn from(of: VirtualPlacement) -> Self {
        Self {
            handle: of.handle,
            creation_order: of.order,
            image_id: of.image,
            generation: of.generation,
            placement_id: of.id,
            placement_id_explicit: of.id_explicit,
            columns: of.grid.0,
            rows: of.grid.1,
            z: of.z,
            source_x: of.source.0,
            source_y: of.source.1,
            source_width: of.source.2,
            source_height: of.source.3,
            x_offset_px: of.offset.0,
            y_offset_px: of.offset.1,
        }
    }
}

impl From<&RoleState> for RightsState {
    fn from(state: &RoleState) -> Self {
        Self {
            // What the view may do, and `silent` whether its size counts now.
            rights: Rights::new(state.role, state.size_vote != SizeVote::None),
            silent: state.size_vote == SizeVote::Lapsed,
            limited: state.limited,
            held_by: state.denial_reason.map(|denied| Holder(denied.held_by)),
            clipboard_writes: state.clipboard_writes,
            controller: state.controller.clone(),
            participants: state
                .participants
                .iter()
                .map(|of| Participant {
                    connection: of.connection,
                    channel: of.channel,
                    identity: of.identity.clone(),
                    controls: of.role == crate::packet::ChannelRole::Controller,
                })
                .collect(),
            exclusive: state.exclusive.clone(),
            fixed_size: state.fixed_size.map(|size| (size.cols, size.rows)),
        }
    }
}

impl From<RightsState> for RoleState {
    fn from(state: RightsState) -> Self {
        Self {
            clipboard_writes: state.clipboard_writes,
            role: state.rights.role(),
            controller: state.controller,
            denial_reason: state.held_by.map(|holder| RoleDenialReason { held_by: holder.0 }),
            participants: state
                .participants
                .into_iter()
                .map(|of| crate::packet::Participant {
                    connection: of.connection,
                    channel: of.channel,
                    identity: of.identity,
                    role: if of.controls { crate::packet::ChannelRole::Controller } else { crate::packet::ChannelRole::Watcher },
                })
                .collect(),
            exclusive: state.exclusive,
            fixed_size: state.fixed_size.map(|(cols, rows)| Resize { cols, rows }),
            size_vote: match (state.silent, state.rights) {
                (true, _) => SizeVote::Lapsed,
                (false, Rights::Type) => SizeVote::None,
                (false, _) => SizeVote::Counted,
            },
            limited: state.limited,
        }
    }
}

impl FromClient {
    fn new(message: &ClientMessage, epoch: Option<u64>) -> Self {
        match message.clone() {
            ClientMessage::OpenChannel(OpenChannel { channel, session_id, role, take, identity, size_vote }) => {
                Self::Open { channel, session: session_id, identity, rights: Some(Rights::new(role, size_vote)), take, epoch }
            }
            ClientMessage::OpenAttachment(OpenAttachment { channel, session_id, identity }) => {
                Self::Open { channel, session: session_id, identity, rights: None, take: false, epoch }
            }
            ClientMessage::CloseChannel(CloseChannel { channel, reason }) => Self::Close { channel, reason },
            ClientMessage::OpenView { channel, open: OpenView { view, role, take, size_vote } } => {
                Self::OpenView { channel, view, rights: Rights::new(role, size_vote), take, epoch }
            }
            ClientMessage::CloseView { channel, view } => Self::CloseView { channel, view },
            ClientMessage::Role { channel, view, request: RoleRequest { role, take, size_vote } } => {
                Self::Rights { channel, view, rights: Rights::new(role, size_vote), take, epoch }
            }
            ClientMessage::Input { channel, view, event } => Self::Input { channel, view, event: event.into(), epoch },
            ClientMessage::Resize { channel, view, size } => Self::Resize { channel, view, size: (size.cols, size.rows), epoch },
            ClientMessage::Viewport { channel, view, command } => {
                let to = match command {
                    ViewportCommand::Top => Scroll::Top,
                    ViewportCommand::Bottom => Scroll::Live,
                    ViewportCommand::DeltaRows(rows) => Scroll::By(rows),
                };
                Self::Scroll { channel, view, to }
            }
            ClientMessage::ViewportAt { channel, view, history, row } => Self::Scroll { channel, view, to: Scroll::At(history, row) },
            ClientMessage::SizePolicy { channel, fixed } => {
                Self::FixSize { channel, size: fixed.map(|size| (size.cols, size.rows)), epoch }
            }
            ClientMessage::Ack { channel, generation } => Self::Shown { channel, view: None, generation },
            ClientMessage::ViewAck { channel, view, generation } => Self::Shown { channel, view: Some(view), generation },
            ClientMessage::ImageFile { channel, result: ImageFileResult { image_id, generation, acquired } } => {
                Self::ImageFile { channel, image: image_id, generation, acquired }
            }
            ClientMessage::History { channel, request: HistoryRequest { id, first, count } } => Self::History { channel, id, first, count },
            ClientMessage::Alive => Self::Alive {},
        }
    }
}

impl From<FromClient> for Stamped {
    fn from(message: FromClient) -> Self {
        let mut stamp = None;
        let message = match message {
            FromClient::Open { channel, session, identity, rights, take, epoch } => {
                stamp = epoch;
                let session_id = session;
                match rights {
                    Some(rights) => {
                        let (role, size_vote) = (rights.role(), rights.size_vote());
                        ClientMessage::OpenChannel(OpenChannel { channel, session_id, role, take, identity, size_vote })
                    }
                    None => ClientMessage::OpenAttachment(OpenAttachment { channel, session_id, identity }),
                }
            }
            FromClient::Close { channel, reason } => ClientMessage::CloseChannel(CloseChannel { channel, reason }),
            FromClient::OpenView { channel, view, rights, take, epoch } => {
                stamp = epoch;
                let open = OpenView { view, role: rights.role(), take, size_vote: rights.size_vote() };
                ClientMessage::OpenView { channel, open }
            }
            FromClient::CloseView { channel, view } => ClientMessage::CloseView { channel, view },
            FromClient::Rights { channel, view, rights, take, epoch } => {
                stamp = epoch;
                let request = RoleRequest { role: rights.role(), take, size_vote: rights.size_vote() };
                ClientMessage::Role { channel, view, request }
            }
            FromClient::Input { channel, view, event, epoch } => {
                stamp = epoch;
                ClientMessage::Input { channel, view, event: event.into() }
            }
            FromClient::Resize { channel, view, size: (cols, rows), epoch } => {
                stamp = epoch;
                ClientMessage::Resize { channel, view, size: Resize { cols, rows } }
            }
            FromClient::FixSize { channel, size, epoch } => {
                stamp = epoch;
                ClientMessage::SizePolicy { channel, fixed: size.map(|(cols, rows)| Resize { cols, rows }) }
            }
            FromClient::Scroll { channel, view, to } => match to {
                Scroll::Top => ClientMessage::Viewport { channel, view, command: ViewportCommand::Top },
                Scroll::Live => ClientMessage::Viewport { channel, view, command: ViewportCommand::Bottom },
                Scroll::By(rows) => ClientMessage::Viewport { channel, view, command: ViewportCommand::DeltaRows(rows) },
                Scroll::At(history, row) => ClientMessage::ViewportAt { channel, view, history, row },
            },
            FromClient::Shown { channel, view: None, generation } => ClientMessage::Ack { channel, generation },
            FromClient::Shown { channel, view: Some(view), generation } => ClientMessage::ViewAck { channel, view, generation },
            FromClient::ImageFile { channel, image, generation, acquired } => {
                ClientMessage::ImageFile { channel, result: ImageFileResult { image_id: image, generation, acquired } }
            }
            FromClient::History { channel, id, first, count } => {
                ClientMessage::History { channel, request: HistoryRequest { id, first, count } }
            }
            FromClient::Alive {} => ClientMessage::Alive,
        };
        Self { message, epoch: stamp }
    }
}

impl From<TerminalInputEvent> for Event {
    fn from(event: TerminalInputEvent) -> Self {
        match event {
            TerminalInputEvent::Text(event) => Self::Text(event.text),
            TerminalInputEvent::Paste(event) => Self::Paste(event.text),
            TerminalInputEvent::RawBytes(bytes) => Self::Bytes(Bytes(bytes)),
            TerminalInputEvent::Focus(event) => Self::Focus(event.focused),
            TerminalInputEvent::Resize(event) => Self::Size(event.cols, event.rows, event.cell_width_px, event.cell_height_px),
            TerminalInputEvent::Key(event) => Self::Key {
                action: KeyAction(event.action),
                key: match event.key {
                    TerminalKey::UnicodeScalar(scalar) => Key::Scalar(scalar),
                    TerminalKey::Named(key) => Key::Named(NamedKey(key)),
                    TerminalKey::Code(code) => Key::Code(code),
                },
                modifiers: event.modifiers.bits(),
                consumed: event.consumed_modifiers.bits(),
                text: event.generated_text,
                code: event.physical_key,
                platform: event.platform_keycode,
            },
            TerminalInputEvent::Mouse(event) => Self::Mouse {
                kind: MouseKind(event.kind),
                button: event.button.map(MouseButton),
                buttons: event.buttons.bits(),
                modifiers: event.modifiers.bits(),
                cell: (event.cell_col, event.cell_row),
                pixel: (event.x_px, event.y_px),
                wheel: (event.wheel_delta_x, event.wheel_delta_y),
            },
        }
    }
}

impl From<Event> for TerminalInputEvent {
    fn from(event: Event) -> Self {
        match event {
            Event::Text(text) => Self::Text(TerminalTextEvent { text }),
            Event::Paste(text) => Self::Paste(TerminalPasteEvent { text }),
            Event::Bytes(bytes) => Self::RawBytes(bytes.0),
            Event::Focus(focused) => Self::Focus(TerminalFocusEvent { focused }),
            Event::Size(cols, rows, cell_width_px, cell_height_px) => {
                Self::Resize(TerminalResizeEvent { cols, rows, cell_width_px, cell_height_px })
            }
            Event::Key { action, key, modifiers, consumed, text, code, platform } => Self::Key(TerminalKeyEvent {
                key: match key {
                    Key::Scalar(scalar) => TerminalKey::UnicodeScalar(scalar),
                    Key::Named(key) => TerminalKey::Named(key.0),
                    Key::Code(code) => TerminalKey::Code(code),
                },
                modifiers: TerminalModifiers::from_bits_truncate(modifiers),
                consumed_modifiers: TerminalModifiers::from_bits_truncate(consumed),
                action: action.0,
                generated_text: text,
                platform_keycode: platform,
                physical_key: code,
            }),
            Event::Mouse { kind, button, buttons, modifiers, cell, pixel, wheel } => Self::Mouse(TerminalMouseEvent {
                kind: kind.0,
                button: button.map(|button| button.0),
                buttons: TerminalMouseButtons::from_bits_truncate(buttons),
                modifiers: TerminalModifiers::from_bits_truncate(modifiers),
                cell_col: cell.0,
                cell_row: cell.1,
                x_px: pixel.0,
                y_px: pixel.1,
                wheel_delta_x: wheel.0,
                wheel_delta_y: wheel.1,
            }),
        }
    }
}

#[cfg(test)]
mod schema;
#[cfg(test)]
mod tests;

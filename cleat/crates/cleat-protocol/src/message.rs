//! What a client and a daemon say to each other over one connection, as
//! values. Nothing in a message depends on how it travels: it holds what it
//! says, never a pointer or a handle, so the two sides need not share a
//! process. [`crate::codec`] turns messages into packet frames and back.
//!
//! `channel` names one attachment of a client to a session, and `view` one of
//! the places that attachment is shown.

use crate::{
    clipboard::ClipboardEvent,
    packet::{
        ActivityEvent, ActivitySnapshot, ChannelExit, ClipboardLoss, CloseChannel, ControlError, DirectoryDelta, DirectorySnapshot,
        ImageChunk, ImageFile, ImageFileResult, ObservationEvent, OpenAttachment, OpenChannel, OpenView, RenderPacket, Resize, RoleRequest,
        RoleState,
    },
    provider::{TerminalInputEvent, ViewState, ViewportCommand},
};

/// From the daemon to a client.
#[derive(Clone, Debug)]
pub enum DaemonMessage {
    Directory(DirectorySnapshot),
    DirectoryChanged(DirectoryDelta),
    /// The session moved, and the error that follows closes its channel. It is
    /// found again at the address the client already has.
    Moved {
        channel: u32,
    },
    Exited(ChannelExit),
    ChannelError(ControlError),
    /// An image the client may open itself, if it is on the daemon's machine.
    /// The daemon waits for the answer ([`ClientMessage::ImageFile`]).
    ImageFile {
        channel: u32,
        file: ImageFile,
    },
    Image {
        channel: u32,
        chunk: ImageChunk,
    },
    /// The attachment's one live frame, which its live views share.
    Render {
        channel: u32,
        packet: RenderPacket,
    },
    /// A frame for one view alone, such as a place in its history.
    ViewRender {
        channel: u32,
        view: u32,
        packet: RenderPacket,
    },
    ViewState {
        channel: u32,
        view: u32,
        state: ViewState,
    },
    Role {
        channel: u32,
        view: u32,
        state: RoleState,
    },
    ViewRefused {
        channel: u32,
        view: u32,
    },
    Clipboard {
        channel: u32,
        event: ClipboardEvent,
    },
    ClipboardLoss {
        channel: u32,
        loss: ClipboardLoss,
    },
    /// Only to a client that asked for observations.
    Observation(ObservationEvent),
    /// What a daemon without observations says instead, to a client that asked for these.
    ActivitySnapshot(ActivitySnapshot),
    Activity(ActivityEvent),
}

/// From a client to the daemon.
#[derive(Clone, Debug, PartialEq)]
pub enum ClientMessage {
    OpenChannel(OpenChannel),
    OpenAttachment(OpenAttachment),
    CloseChannel(CloseChannel),
    OpenView {
        channel: u32,
        open: OpenView,
    },
    CloseView {
        channel: u32,
        view: u32,
    },
    Role {
        channel: u32,
        view: u32,
        request: RoleRequest,
    },
    Input {
        channel: u32,
        view: u32,
        event: TerminalInputEvent,
    },
    Resize {
        channel: u32,
        view: u32,
        size: Resize,
    },
    Viewport {
        channel: u32,
        view: u32,
        command: ViewportCommand,
    },
    /// A grid size for every client, or `None` to size it to its controllers.
    SizePolicy {
        channel: u32,
        fixed: Option<Resize>,
    },
    /// The live frame was shown; the daemon may send the next.
    Ack {
        channel: u32,
        generation: u64,
    },
    /// As [`Self::Ack`], for a view's own frame.
    ViewAck {
        channel: u32,
        view: u32,
        generation: u64,
    },
    ImageFile {
        channel: u32,
        result: ImageFileResult,
    },
}

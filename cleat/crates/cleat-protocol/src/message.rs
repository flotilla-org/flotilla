//! What a client and its host say to each other, as values. The host is a
//! daemon at the other end of a connection, or one in the client's own
//! process, which takes and gives the messages as they are.
//! [`crate::codec`] turns messages into packet frames and back.
//!
//! Nothing in a message depends on how it travels, with one exception: an
//! image is large, so a host in the same process shares the one it has
//! ([`DaemonMessage::SharedImage`]), and a connection carries it as a file
//! offer or in chunks.
//!
//! `channel` names one attachment of a client to a session, and `view` one of
//! the places that attachment is shown.

use crate::{
    clipboard::ClipboardEvent,
    history::{HistoryRequest, HistoryRows},
    image_delivery,
    packet::{
        ActivityEvent, ActivitySnapshot, ChannelExit, ClipboardLoss, CloseChannel, ControlError, DirectoryDelta, DirectorySnapshot,
        ImageChunk, ImageFile, ImageFileResult, ObservationEvent, OpenAttachment, OpenChannel, OpenView, RenderPacket, Resize, RoleRequest,
        RoleState, CHANNEL_CONTROL,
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
    /// A whole image, from a host in this process.
    SharedImage {
        channel: u32,
        image: image_delivery::Image,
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
    /// The answer to [`ClientMessage::History`].
    History {
        channel: u32,
        rows: HistoryRows,
    },
    /// The attachment is open, at the session's host of this number.
    Opened {
        channel: u32,
        epoch: u64,
    },
    /// Only to a client that asked for observations.
    Observation(ObservationEvent),
    /// What a daemon without observations says instead, to a client that asked for these.
    ActivitySnapshot(ActivitySnapshot),
    Activity(ActivityEvent),
}

impl DaemonMessage {
    /// The channel that it is about, if any.
    pub fn channel(&self) -> Option<u32> {
        match self {
            Self::Exited(exit) => Some(exit.channel),
            Self::ChannelError(error) => Some(error.channel).filter(|channel| *channel != CHANNEL_CONTROL),
            Self::Moved { channel }
            | Self::ImageFile { channel, .. }
            | Self::Image { channel, .. }
            | Self::SharedImage { channel, .. }
            | Self::Render { channel, .. }
            | Self::ViewRender { channel, .. }
            | Self::ViewState { channel, .. }
            | Self::Role { channel, .. }
            | Self::ViewRefused { channel, .. }
            | Self::Clipboard { channel, .. }
            | Self::ClipboardLoss { channel, .. }
            | Self::History { channel, .. }
            | Self::Opened { channel, .. } => Some(*channel),
            Self::Directory(_) | Self::DirectoryChanged(_) | Self::Observation(_) | Self::ActivitySnapshot(_) | Self::Activity(_) => None,
        }
    }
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
    /// Rows of the history that a frame told of ([`crate::packet::RenderPacket::history`]).
    History {
        channel: u32,
        request: HistoryRequest,
    },
    /// Show a view at a position in that history, in frames from the daemon.
    ViewportAt {
        channel: u32,
        view: u32,
        history: u64,
        row: u64,
    },
    /// The client is still there. Anything it sends says so too.
    Alive,
}

impl ClientMessage {
    pub fn channel(&self) -> u32 {
        match self {
            Self::OpenChannel(open) => open.channel,
            Self::OpenAttachment(open) => open.channel,
            Self::CloseChannel(close) => close.channel,
            Self::OpenView { channel, .. }
            | Self::CloseView { channel, .. }
            | Self::Role { channel, .. }
            | Self::Input { channel, .. }
            | Self::Resize { channel, .. }
            | Self::Viewport { channel, .. }
            | Self::SizePolicy { channel, .. }
            | Self::Ack { channel, .. }
            | Self::ViewAck { channel, .. }
            | Self::ImageFile { channel, .. }
            | Self::History { channel, .. }
            | Self::ViewportAt { channel, .. } => *channel,
            Self::Alive => CHANNEL_CONTROL,
        }
    }
}

/// An image message that cannot be read. The daemon counts the image as
/// delivered, so its channel cannot go on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidImage {
    pub channel: u32,
    pub reason: String,
}

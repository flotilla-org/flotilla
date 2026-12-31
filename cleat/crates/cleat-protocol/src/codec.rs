//! Messages to packet frames and back: the client's half of the packet
//! protocol. Only a connection that carries bytes needs it.

use std::io::{Error, ErrorKind, Result};

use crate::{
    message::{ClientMessage, DaemonMessage},
    packet::{
        Ack, CloseView, Input, PacketFrame, RenderPacket, ViewFrame, Viewport, CHANNEL_CONTROL, DEFAULT_VIEW, MSG_CONTROL_ACTIVITY_EVENT,
        MSG_CONTROL_ACTIVITY_SNAPSHOT, MSG_CONTROL_CLOSE_CHANNEL, MSG_CONTROL_DIRECTORY_DELTA, MSG_CONTROL_DIRECTORY_SNAPSHOT,
        MSG_CONTROL_ERROR, MSG_CONTROL_EXIT, MSG_CONTROL_OBSERVATION, MSG_CONTROL_OPEN_ATTACHMENT, MSG_CONTROL_OPEN_CHANNEL,
        MSG_CONTROL_REDIRECT, MSG_SESSION_ACK, MSG_SESSION_CLIPBOARD, MSG_SESSION_CLIPBOARD_LOSS, MSG_SESSION_CLOSE_VIEW,
        MSG_SESSION_IMAGE, MSG_SESSION_IMAGE_FILE, MSG_SESSION_IMAGE_FILE_RESULT, MSG_SESSION_INPUT, MSG_SESSION_OPEN_VIEW,
        MSG_SESSION_RENDER, MSG_SESSION_RENDER_VIRTUAL, MSG_SESSION_RESIZE, MSG_SESSION_ROLE, MSG_SESSION_SIZE_POLICY, MSG_SESSION_VIEW,
        MSG_SESSION_VIEWPORT, MSG_SESSION_VIEW_STATE,
    },
};

/// An image message that cannot be read. The daemon counts the image as
/// delivered, so its channel cannot go on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidImage {
    pub channel: u32,
    pub reason: String,
}

/// The message in a daemon's frame. `None` for one this client does not know,
/// as a newer daemon may send, or that it cannot read.
pub fn decode(frame: PacketFrame) -> std::result::Result<Option<DaemonMessage>, InvalidImage> {
    let channel = frame.channel;
    if channel == CHANNEL_CONTROL {
        return Ok(decode_control(&frame));
    }
    let invalid = |what: &str, err: Error| InvalidImage { channel, reason: format!("invalid image {what}: {err}") };
    Ok(match frame.msg_type {
        MSG_SESSION_IMAGE_FILE => {
            Some(DaemonMessage::ImageFile { channel, file: frame.decode().map_err(|err| invalid("file offer", err))? })
        }
        MSG_SESSION_IMAGE => Some(DaemonMessage::Image { channel, chunk: frame.decode().map_err(|err| invalid("chunk", err))? }),
        MSG_SESSION_CLIPBOARD => frame.decode().ok().map(|event| DaemonMessage::Clipboard { channel, event }),
        MSG_SESSION_CLIPBOARD_LOSS => frame.decode().ok().map(|loss| DaemonMessage::ClipboardLoss { channel, loss }),
        MSG_SESSION_VIEW => frame.decode::<ViewFrame>().ok().and_then(|wrapped| {
            let (view, frame) = wrapped.unwrap(channel);
            decode_view(view, &frame, true)
        }),
        _ => decode_view(DEFAULT_VIEW, &frame, false),
    })
}

fn decode_control(frame: &PacketFrame) -> Option<DaemonMessage> {
    match frame.msg_type {
        MSG_CONTROL_DIRECTORY_SNAPSHOT => frame.decode().ok().map(DaemonMessage::Directory),
        MSG_CONTROL_DIRECTORY_DELTA => frame.decode().ok().map(DaemonMessage::DirectoryChanged),
        // The channel comes first. The rest names the session's new address,
        // which for this daemon is the one it already has.
        MSG_CONTROL_REDIRECT => postcard::take_from_bytes::<u32>(&frame.payload).ok().map(|(channel, _)| DaemonMessage::Moved { channel }),
        MSG_CONTROL_EXIT => frame.decode().ok().map(DaemonMessage::Exited),
        MSG_CONTROL_ERROR => frame.decode().ok().map(DaemonMessage::ChannelError),
        MSG_CONTROL_OBSERVATION => frame.decode().ok().map(DaemonMessage::Observation),
        MSG_CONTROL_ACTIVITY_SNAPSHOT => frame.decode().ok().map(DaemonMessage::ActivitySnapshot),
        MSG_CONTROL_ACTIVITY_EVENT => frame.decode().ok().map(DaemonMessage::Activity),
        _ => None,
    }
}

/// An unwrapped render is the attachment's live stream; everything else names
/// a view, the default one when it came unwrapped.
fn decode_view(view: u32, frame: &PacketFrame, wrapped: bool) -> Option<DaemonMessage> {
    let channel = frame.channel;
    match frame.msg_type {
        MSG_SESSION_RENDER | MSG_SESSION_RENDER_VIRTUAL => {
            let packet = RenderPacket::decode_frame(frame).ok()?;
            Some(if wrapped { DaemonMessage::ViewRender { channel, view, packet } } else { DaemonMessage::Render { channel, packet } })
        }
        MSG_SESSION_CLOSE_VIEW => frame.decode::<CloseView>().ok().map(|close| DaemonMessage::ViewRefused { channel, view: close.view }),
        MSG_SESSION_VIEW_STATE => frame.decode().ok().map(|state| DaemonMessage::ViewState { channel, view, state }),
        MSG_SESSION_ROLE => frame.decode().ok().map(|state| DaemonMessage::Role { channel, view, state }),
        _ => None,
    }
}

/// The frame for a client's message. `views` says that the daemon agreed to
/// views: each per-view message then names its view. A daemon without them
/// has only the default view, whose messages go as they are.
pub fn encode(message: &ClientMessage, views: bool) -> Result<PacketFrame> {
    let for_view = |view: u32, frame: PacketFrame| {
        if views {
            ViewFrame::wrap(view, &frame)
        } else if view == DEFAULT_VIEW {
            Ok(frame)
        } else {
            Err(Error::new(ErrorKind::InvalidInput, "the daemon has no views"))
        }
    };
    match message {
        ClientMessage::OpenChannel(open) => PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_OPEN_CHANNEL, open),
        ClientMessage::OpenAttachment(open) => PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_OPEN_ATTACHMENT, open),
        ClientMessage::CloseChannel(close) => PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_CLOSE_CHANNEL, close),
        ClientMessage::OpenView { channel, open } => PacketFrame::new(*channel, MSG_SESSION_OPEN_VIEW, open),
        ClientMessage::CloseView { channel, view } => PacketFrame::new(*channel, MSG_SESSION_CLOSE_VIEW, &CloseView { view: *view }),
        ClientMessage::Role { channel, view, request } => for_view(*view, PacketFrame::new(*channel, MSG_SESSION_ROLE, request)?),
        ClientMessage::Input { channel, view, event } => {
            for_view(*view, PacketFrame::new(*channel, MSG_SESSION_INPUT, &Input { event: event.clone() })?)
        }
        ClientMessage::Resize { channel, view, size } => for_view(*view, PacketFrame::new(*channel, MSG_SESSION_RESIZE, size)?),
        ClientMessage::Viewport { channel, view, command } => {
            for_view(*view, PacketFrame::new(*channel, MSG_SESSION_VIEWPORT, &Viewport { command: *command })?)
        }
        ClientMessage::SizePolicy { channel, fixed } => PacketFrame::new(*channel, MSG_SESSION_SIZE_POLICY, fixed),
        ClientMessage::Ack { channel, generation } => PacketFrame::new(*channel, MSG_SESSION_ACK, &Ack { generation: *generation }),
        ClientMessage::ViewAck { channel, view, generation } => {
            for_view(*view, PacketFrame::new(*channel, MSG_SESSION_ACK, &Ack { generation: *generation })?)
        }
        ClientMessage::ImageFile { channel, result } => PacketFrame::new(*channel, MSG_SESSION_IMAGE_FILE_RESULT, result),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        packet::{ChannelRole, OpenView, Resize, RoleRequest},
        provider::{TerminalInputEvent, TerminalRenderUpdate, TerminalVirtualPlacement, ViewState, ViewStatus},
    };

    fn render(generation: u64) -> RenderPacket {
        RenderPacket::live(TerminalRenderUpdate { render_generation: generation, ..Default::default() })
    }

    #[test]
    fn a_view_message_is_wrapped_only_for_a_daemon_with_views() {
        let resize = |view| ClientMessage::Resize { channel: 3, view, size: Resize { cols: 9, rows: 4 } };
        let bare = PacketFrame::new(3, MSG_SESSION_RESIZE, &Resize { cols: 9, rows: 4 }).unwrap();
        assert_eq!(encode(&resize(DEFAULT_VIEW), false).unwrap(), bare);
        assert!(encode(&resize(2), false).is_err(), "a daemon without views took a message for one");
        for view in [DEFAULT_VIEW, 2] {
            let (named, inner) = encode(&resize(view), true).unwrap().decode::<ViewFrame>().unwrap().unwrap(3);
            assert_eq!((named, inner), (view, bare.clone()));
        }
        // These belong to the attachment, or name their view themselves.
        let open = OpenView { view: 2, role: ChannelRole::Watcher, take: false };
        assert_eq!(encode(&ClientMessage::OpenView { channel: 3, open }, true).unwrap().msg_type, MSG_SESSION_OPEN_VIEW);
        assert_eq!(encode(&ClientMessage::Ack { channel: 3, generation: 5 }, true).unwrap().msg_type, MSG_SESSION_ACK);
        assert_eq!(encode(&ClientMessage::ViewAck { channel: 3, view: 2, generation: 5 }, true).unwrap().msg_type, MSG_SESSION_VIEW);
    }

    #[test]
    fn role_requests_and_input_keep_their_payloads() {
        let request = RoleRequest { role: ChannelRole::Controller, take: true };
        let role = encode(&ClientMessage::Role { channel: 1, view: 0, request }, false).unwrap();
        assert_eq!((role.msg_type, role.decode::<RoleRequest>().unwrap()), (MSG_SESSION_ROLE, request));
        let event = TerminalInputEvent::RawBytes(b"ls\r".to_vec());
        let input = encode(&ClientMessage::Input { channel: 1, view: 0, event: event.clone() }, false).unwrap();
        assert_eq!((input.msg_type, input.decode::<Input>().unwrap().event), (MSG_SESSION_INPUT, event));
    }

    #[test]
    fn a_render_is_the_live_stream_unless_it_names_a_view() {
        let live = render(7).frame(4, false).unwrap();
        assert!(matches!(decode(live.clone()), Ok(Some(DaemonMessage::Render { channel: 4, packet })) if packet == render(7)));
        let wrapped = ViewFrame::wrap(2, &live).unwrap();
        assert!(matches!(decode(wrapped), Ok(Some(DaemonMessage::ViewRender { channel: 4, view: 2, packet })) if packet == render(7)));
        let mut declared = render(8);
        declared.update.virtual_placements = vec![TerminalVirtualPlacement { image_id: 7, ..Default::default() }];
        let frame = declared.frame(4, true).unwrap();
        assert!(matches!(decode(frame), Ok(Some(DaemonMessage::Render { packet, .. })) if packet == declared));
        let state = ViewState { status: ViewStatus::History, notice: None };
        let frame = ViewFrame::wrap(2, &PacketFrame::new(4, MSG_SESSION_VIEW_STATE, &state).unwrap()).unwrap();
        assert!(matches!(decode(frame), Ok(Some(DaemonMessage::ViewState { view: 2, state: read, .. })) if read == state));
    }

    #[test]
    fn a_moved_channel_is_read_from_the_front_of_its_message() {
        let frame = PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_REDIRECT, &(300u32, "an address this client does not read")).unwrap();
        assert!(matches!(decode(frame), Ok(Some(DaemonMessage::Moved { channel: 300 }))));
    }

    #[test]
    fn unknown_and_unreadable_messages_are_passed_over_but_a_bad_image_is_not() {
        for (channel, msg_type) in [(CHANNEL_CONTROL, 250), (CHANNEL_CONTROL, MSG_CONTROL_ERROR), (5, 250), (5, MSG_SESSION_RENDER)] {
            assert!(matches!(decode(PacketFrame { channel, msg_type, payload: Vec::new() }), Ok(None)), "{channel} {msg_type}");
        }
        for msg_type in [MSG_SESSION_IMAGE, MSG_SESSION_IMAGE_FILE] {
            assert_eq!(decode(PacketFrame { channel: 5, msg_type, payload: Vec::new() }).unwrap_err().channel, 5);
        }
    }
}

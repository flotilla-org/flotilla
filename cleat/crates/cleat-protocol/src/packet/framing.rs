//! How packets go over a stream, and a client that speaks them.

use std::io::{Error, ErrorKind, Read, Write};

use serde::{Deserialize, Serialize};

use super::*;

const HEADER_LEN: usize = 9;

impl ViewFrame {
    pub fn wrap(view: u32, frame: &PacketFrame) -> std::io::Result<PacketFrame> {
        PacketFrame::new(frame.channel, MSG_SESSION_VIEW, &ViewFrame { view, msg_type: frame.msg_type, payload: frame.payload.clone() })
    }

    /// The wrapped message as a frame on `channel`.
    pub fn unwrap(self, channel: u32) -> (u32, PacketFrame) {
        (self.view, PacketFrame { channel, msg_type: self.msg_type, payload: self.payload })
    }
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
                at_prompt: false,
                running: None,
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

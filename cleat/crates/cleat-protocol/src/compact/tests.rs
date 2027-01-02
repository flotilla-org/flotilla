use std::collections::HashSet;

use super::{
    schema::{Schema, Value},
    *,
};
use crate::{
    build_info::BuildInfo,
    limit::{Limit, Refusal, SessionLimit},
    packet::{ChannelRole, ControllerHolder, Participant, SessionObservation},
    protocol::AttachmentIdentity,
    provider::{
        TerminalCellFlags, TerminalCellWidth, TerminalKeyAction, TerminalMouseButton, TerminalMouseEventKind, TerminalNamedKey,
        TerminalRenderCell, TerminalRenderRow, TerminalRenderStyle, TerminalRgb, TerminalStyleColor, TerminalViewportKind,
    },
    vt::{MouseReportFormat, MouseTrackingMode},
};

/// A shared image has no equality, so messages have none.
#[track_caller]
fn same(left: &DaemonMessage, right: &DaemonMessage) {
    assert_eq!(format!("{left:?}"), format!("{right:?}"));
}

fn schema() -> Schema {
    Schema::parse(include_str!("compact.cddl"))
}

fn value(encoded: &[u8]) -> Value {
    flotilla_cbor::from_slice(&encoded[HEADER_LEN..], &LIMITS).unwrap()
}

fn kind(value: &Value) -> String {
    let Value::Map(entries) = value else { panic!("a message is a map") };
    let Some((_, Value::Text(kind))) = entries.iter().find(|(key, _)| key == "type") else { panic!("a message has a type") };
    kind.clone()
}

fn cell(text: &str, style: TerminalRenderStyle) -> TerminalRenderCell {
    TerminalRenderCell {
        graphemes: text.chars().map(u32::from).collect(),
        style: TerminalRenderStyle { has_text: !text.is_empty(), ..style },
    }
}

fn row(number: u16, cells: Vec<TerminalRenderCell>) -> TerminalRenderRow {
    TerminalRenderRow { row: number, col_count: cells.len() as u16, cells: cells.into(), dirty: true, ..Default::default() }
}

fn blank() -> TerminalRenderCell {
    cell("", Default::default())
}

/// Eight cells of everything a row can hold.
fn motley(number: u16) -> TerminalRenderRow {
    let coloured = TerminalRenderStyle {
        flags: TerminalCellFlags::BOLD | TerminalCellFlags::ITALIC,
        fg_color: TerminalStyleColor::palette(3),
        bg_color: TerminalStyleColor::rgb(TerminalRgb { r: 1, g: 2, b: 3 }),
        underline_color: TerminalStyleColor { rgb: Some(TerminalRgb { r: 9, g: 8, b: 7 }), ..TerminalStyleColor::palette(255) },
        underline_style: 3,
        resolved_fg: TerminalRgb { r: 200, g: 100, b: 50 },
        protected: true,
        has_styling: true,
        semantic: 2,
        ..Default::default()
    };
    let linked =
        TerminalRenderStyle { has_hyperlink: true, hyperlink_id: 7, hyperlink_uri: b"https://example.org/".to_vec(), ..Default::default() };
    let wide = |width| TerminalRenderStyle { width, ..coloured.clone() };
    let mut odd = cell("", TerminalRenderStyle { content_tag: 2, ..Default::default() });
    odd.style.has_text = true;
    let mut surrogate = cell("x", Default::default());
    surrogate.graphemes = vec![0xd800, 97];
    let cells = vec![
        cell("a", coloured.clone()),
        cell("e\u{301}", coloured.clone()),
        cell("界", wide(TerminalCellWidth::Wide)),
        cell("", wide(TerminalCellWidth::SpacerTail)),
        cell("l", linked),
        odd,
        surrogate,
        cell("", TerminalRenderStyle { width: TerminalCellWidth::SpacerHead, ..Default::default() }),
    ];
    TerminalRenderRow { wrap: true, has_hyperlink: true, semantic_prompt: 1, ..row(number, cells) }
}

fn replace(rows: Vec<TerminalRenderRow>) -> Vec<TerminalRenderUpdateOp> {
    let (row_count, col_count) = (rows.len() as u16, rows[0].col_count);
    vec![TerminalRenderUpdateOp { kind: OpKind::FullVisibleReplace, row_count, col_count, rows, ..Default::default() }]
}

fn single(row: TerminalRenderRow) -> TerminalRenderUpdateOp {
    TerminalRenderUpdateOp {
        kind: OpKind::RowReplace,
        first_row: row.row,
        row_count: 1,
        col_count: row.col_count,
        rows: vec![row],
        ..Default::default()
    }
}

fn packet(generation: u64, dirty: DirtyState, ops: Vec<TerminalRenderUpdateOp>) -> RenderPacket {
    RenderPacket::live(TerminalRenderUpdate { cols: 8, rows: 2, render_generation: generation, dirty, ops, ..Default::default() })
}

fn rich_packet() -> RenderPacket {
    let mut rich = packet(1, DirtyState::Full, replace(vec![motley(0), motley(1)]));
    rich.update = TerminalRenderUpdate {
        geometry: TerminalGeometry { cell_width_px: 8.5, cell_height_px: 17.0, content_width_px: 640.0, ..Default::default() },
        viewport_kind: TerminalViewportKind::NormalScrollback,
        scrollback_offset_rows: 4,
        scrollbar: TerminalScrollbarState { total_rows: 90, viewport_rows: 2, viewport_top_row: 80, ..Default::default() },
        terminal_modes: TerminalModeState {
            mouse_sgr: true,
            mouse_tracking: true,
            mouse_tracking_mode: MouseTrackingMode::Any,
            mouse_report_format: MouseReportFormat::Sgr,
            ..Default::default()
        },
        cursor: TerminalCursor { col: 3, row: 1, visible: true, ..Default::default() },
        image_resources: vec![TerminalImageResource { image_id: 4, generation: 2, width_px: 10, data_len: 400, ..Default::default() }],
        image_placements: vec![TerminalImagePlacement { image_id: 4, generation: 2, viewport_row: -1, z: -5, ..Default::default() }],
        virtual_placements: vec![TerminalVirtualPlacement { handle: 9, image_id: 4, columns: 3, z: -1, ..Default::default() }],
        ..rich.update
    };
    rich.links = vec![TerminalViewLink { col: 1, row: 0, uri: b"file:///x".to_vec() }];
    rich.view = ViewState { status: ViewStatus::History, notice: Some("older rows are gone".into()) };
    rich.history = Some(HistoryExtent { id: 1 << 52, first: 10, end: 100 });
    rich
}

fn identity() -> AttachmentIdentity {
    AttachmentIdentity { name: "ada".into(), ..Default::default() }
}

fn from_daemon() -> Vec<DaemonMessage> {
    let entry = DirectoryEntry {
        session_id: "a".into(),
        tags: vec!["role:coder".into()],
        state: "running".into(),
        controller_count: 1,
        watcher_count: 2,
        controller: Some(identity()),
        recreatable: true,
        cols: 80,
        rows: 24,
        epoch: Some(3),
        protocol: VERSION,
        at_prompt: true,
        running: Some("make".into()),
    };
    let daemon = DirectoryDaemon {
        generation: None,
        build: BuildInfo {
            version: "1".into(),
            git_sha: None,
            dirty: Some(false),
            profile: "release".into(),
            opt_level: "3".into(),
            target: "t".into(),
            protocol_version: VERSION,
            ghostty_vt: true,
            capabilities: vec!["x".into()],
        },
        drain_state: "serving".into(),
    };
    let role = RoleState {
        clipboard_writes: true,
        role: ChannelRole::Controller,
        controller: Some(identity()),
        denial_reason: Some(RoleDenialReason { held_by: ControllerHolder::Stream }),
        participants: vec![Participant { connection: 4, channel: 3, identity: identity(), role: ChannelRole::Watcher }],
        exclusive: None,
        fixed_size: Some(Resize { cols: 9, rows: 4 }),
        size_vote: SizeVote::Lapsed,
        limited: true,
    };
    let older = DirectoryEntry { epoch: None, protocol: 16, at_prompt: false, running: None, session_id: "b".into(), ..entry.clone() };
    let channel = 3;
    vec![
        DaemonMessage::Directory(DirectorySnapshot { daemon: Some(daemon), sessions: vec![entry.clone(), older] }),
        DaemonMessage::DirectoryChanged(DirectoryDelta { daemon: None, upserted: vec![entry], removed_session_ids: vec!["b".into()] }),
        DaemonMessage::Opened { channel, epoch: 3 },
        DaemonMessage::Render { channel, packet: rich_packet() },
        DaemonMessage::ViewRender { channel, view: 2, packet: rich_packet() },
        DaemonMessage::History {
            channel,
            rows: HistoryRows {
                extent: HistoryExtent { id: 5, first: 10, end: 100 },
                first: 20,
                cols: 8,
                rows: vec![motley(0), motley(1)],
                pictured: vec![1],
            },
        },
        DaemonMessage::ViewState { channel, view: 2, state: ViewState { status: ViewStatus::Stale, notice: None } },
        DaemonMessage::Role { channel, view: 0, state: role.clone() },
        DaemonMessage::Role { channel, view: 0, state: RoleState { size_vote: SizeVote::None, denial_reason: None, ..role.clone() } },
        DaemonMessage::Role { channel, view: 0, state: RoleState { role: ChannelRole::Watcher, size_vote: SizeVote::Counted, ..role } },
        DaemonMessage::ViewRefused { channel, view: 2 },
        DaemonMessage::ImageFile { channel, file: ImageFile { image_id: 4, generation: 2, len: 400, path: "/tmp/x".into() } },
        DaemonMessage::Image {
            channel,
            chunk: ImageChunk { image_id: 4, generation: 2, total_len: 400, offset: 100, bytes: vec![0, 255, 7] },
        },
        DaemonMessage::Clipboard {
            channel,
            event: ClipboardEvent { session_epoch: [7; 16], connection_epoch: 1, sequence: 2, destination: 3, text: Some("t".into()) },
        },
        DaemonMessage::ClipboardLoss { channel, loss: ClipboardLoss { dropped: 2 } },
        DaemonMessage::Observation(ObservationEvent::Observed(SessionObservation {
            session_id: "a".into(),
            tags: Vec::new(),
            activity: Default::default(),
            stable_since_unix_ms: 5,
            output_changed_at_unix_ms: None,
            program_status: Vec::new(),
            program_reported: false,
            recognizer: None,
        })),
        DaemonMessage::Observation(ObservationEvent::Exited { session_id: "a".into(), exit_code: Some(-1) }),
        DaemonMessage::Exited(ChannelExit { channel, exit_code: Some(0) }),
        DaemonMessage::ChannelError(ControlError::refused(channel, Refusal::NotAllowed, "not in this connection's limit")),
        DaemonMessage::ChannelError(ControlError::new(0, "gone")),
    ]
}

fn from_client() -> Vec<ClientMessage> {
    let (channel, view, session_id) = (3, 2, String::from("a"));
    let (role, take) = (ChannelRole::Controller, true);
    let mut sent = vec![
        ClientMessage::OpenChannel(OpenChannel {
            channel,
            session_id: session_id.clone(),
            role,
            take,
            identity: identity(),
            size_vote: false,
        }),
        ClientMessage::OpenAttachment(OpenAttachment { channel: 4, session_id, identity: identity() }),
        ClientMessage::CloseView { channel, view },
        ClientMessage::Resize { channel, view, size: Resize { cols: 9, rows: 4 } },
        ClientMessage::SizePolicy { channel, fixed: None },
        ClientMessage::SizePolicy { channel, fixed: Some(Resize { cols: 9, rows: 4 }) },
        ClientMessage::Viewport { channel, view, command: ViewportCommand::Top },
        ClientMessage::Viewport { channel, view, command: ViewportCommand::Bottom },
        ClientMessage::Viewport { channel, view, command: ViewportCommand::DeltaRows(-3) },
        ClientMessage::ViewportAt { channel, view, history: 5, row: 40 },
        ClientMessage::History { channel, request: HistoryRequest { id: 5, first: 40, count: 100 } },
        ClientMessage::Ack { channel, generation: 5 },
        ClientMessage::ViewAck { channel, view, generation: 5 },
        ClientMessage::ImageFile { channel, result: ImageFileResult { image_id: 1, generation: 2, acquired: true } },
        ClientMessage::Alive,
    ];
    for (role, size_vote) in [(ChannelRole::Watcher, false), (ChannelRole::Controller, false), (ChannelRole::Controller, true)] {
        sent.push(ClientMessage::OpenView { channel, open: OpenView { view, role, take: false, size_vote } });
        sent.push(ClientMessage::Role { channel, view, request: RoleRequest { role, take: true, size_vote } });
    }
    let key = |key| {
        TerminalInputEvent::Key(TerminalKeyEvent {
            key,
            modifiers: TerminalModifiers::CTRL,
            consumed_modifiers: TerminalModifiers::empty(),
            action: TerminalKeyAction::Press,
            generated_text: Some("c".into()),
            platform_keycode: 54,
            physical_key: Some("KeyC".into()),
        })
    };
    let events = [
        key(TerminalKey::UnicodeScalar(99)),
        key(TerminalKey::Named(TerminalNamedKey::PageUp)),
        key(TerminalKey::Named(TerminalNamedKey::Function(12))),
        key(TerminalKey::Code("KeyC".into())),
        TerminalInputEvent::Text(TerminalTextEvent { text: "é".into() }),
        TerminalInputEvent::Paste(TerminalPasteEvent { text: "p".into() }),
        TerminalInputEvent::RawBytes(vec![27, 255]),
        TerminalInputEvent::Focus(TerminalFocusEvent { focused: true }),
        TerminalInputEvent::Resize(TerminalResizeEvent { cols: 9, rows: 4, cell_width_px: 8.0, cell_height_px: 16.25 }),
        TerminalInputEvent::Mouse(TerminalMouseEvent {
            kind: TerminalMouseEventKind::Wheel,
            button: Some(TerminalMouseButton::Left),
            buttons: TerminalMouseButtons::LEFT,
            modifiers: TerminalModifiers::empty(),
            cell_col: 1,
            cell_row: 2,
            x_px: 8.0,
            y_px: 33.0,
            wheel_delta_x: 0.0,
            wheel_delta_y: -1.0,
        }),
    ];
    sent.extend(events.map(|event| ClientMessage::Input { channel, view, event }));
    // The channel goes with this one.
    sent.push(ClientMessage::CloseChannel(CloseChannel { channel, reason: Some("done".into()) }));
    sent
}

/// Every message of both ends reads as it was, and is as the schema says.
#[test]
fn each_side_reads_the_other_and_both_keep_to_the_schema() {
    let schema = schema();
    let mut daemon = DaemonCodec::default();
    let (mut speaker, _) = client();
    let mut kinds = HashSet::new();
    let mut buffer = Vec::new();
    for message in from_client() {
        let bytes = speaker.encode(&message).unwrap();
        let written = value(&bytes);
        schema.check("client-message", &written).unwrap_or_else(|err| panic!("{message:?}: {err}"));
        kinds.insert(kind(&written));
        buffer.extend(bytes);
        assert_eq!(daemon.take(&mut buffer).unwrap().unwrap().unwrap().message, message);
        assert!(buffer.is_empty());
    }
    assert_eq!(kinds, schema.types("client-message").into_iter().collect(), "a message is missing here or in the schema");
    assert_eq!(kinds, FromClient::TYPES.iter().map(ToString::to_string).collect());

    let (mut speaker, mut hearer) = client();
    speaker.encode(&from_client()[0]).unwrap();
    let hello = encode_hello(&Hello { version: VERSION, min_version: MIN_VERSION, alive_ms: 1 }).unwrap();
    schema.check("daemon-message", &value(&hello)).unwrap();
    let mut kinds = HashSet::from([kind(&value(&hello))]);
    for message in from_daemon() {
        let bytes = daemon.encode(&message).unwrap();
        let written = value(&bytes);
        schema.check("daemon-message", &written).unwrap_or_else(|err| panic!("{message:?}: {err}"));
        kinds.insert(kind(&written));
        buffer.extend(bytes);
        same(&hearer.take(&mut buffer).unwrap().unwrap().unwrap(), &message);
        assert!(buffer.is_empty());
    }
    assert_eq!(kinds, schema.types("daemon-message").into_iter().collect(), "a message is missing here or in the schema");
    assert_eq!(kinds, FromDaemon::TYPES.iter().map(ToString::to_string).collect());
}

#[test]
fn the_limit_in_a_request_is_as_the_schema_says() {
    for sessions in [SessionLimit::All, SessionLimit::Named(vec!["a".into()]), SessionLimit::Tagged(vec!["x".into()])] {
        for rights in [Rights::Watch, Rights::Type, Rights::TypeAndSize] {
            let limit = serde_json::to_string(&Limit { sessions: sessions.clone(), rights }).unwrap();
            schema().check("limit", &serde_json::from_str(&limit).unwrap()).unwrap();
        }
    }
}

struct Pipe {
    daemon: DaemonCodec,
    speaker: ClientSpeaker,
    hearer: ClientHearer,
    shown: ShownReader,
    buffer: Vec<u8>,
}

impl Pipe {
    fn open() -> Self {
        let (mut speaker, hearer) = client();
        speaker.encode(&from_client()[0]).unwrap();
        let mut pipe = Self { daemon: DaemonCodec::default(), speaker, hearer, shown: ShownReader::default(), buffer: Vec::new() };
        pipe.send(&DaemonMessage::Opened { channel: 3, epoch: 1 });
        pipe
    }

    fn send(&mut self, message: &DaemonMessage) -> usize {
        let bytes = self.daemon.encode(message).unwrap();
        let len = bytes.len();
        self.buffer.extend(bytes);
        let mut copy = self.buffer.clone();
        same(&self.hearer.take(&mut self.buffer).unwrap().unwrap().unwrap(), message);
        match (self.shown.take(&mut copy).unwrap(), message) {
            (Some(shown), _) => same(&shown, message),
            (None, DaemonMessage::Render { .. } | DaemonMessage::ViewRender { .. } | DaemonMessage::Image { .. }) => panic!("not shown"),
            (None, _) => {}
        }
        len
    }

    fn live(&mut self, packet: RenderPacket) -> usize {
        self.send(&DaemonMessage::Render { channel: 3, packet })
    }
}

#[test]
fn what_did_not_change_is_not_sent_again() {
    let mut pipe = Pipe::open();
    let first = pipe.live(rich_packet());
    let mut next = rich_packet();
    next.update.render_generation = 2;
    next.update.ops = Vec::new();
    next.update.dirty = DirtyState::Partial;
    let again = pipe.live(next.clone());
    assert!(again < 160 && again * 5 < first, "{again} bytes for nothing new, {first} for all of it");
    // What is gone is told, too.
    next.history = None;
    next.links = Vec::new();
    next.update.image_placements = Vec::new();
    pipe.live(next);
}

#[test]
fn rows_that_moved_are_named_and_styles_are_shared_by_every_stream() {
    let mut pipe = Pipe::open();
    pipe.live(packet(1, DirtyState::Full, replace(vec![motley(0), motley(1)])));
    let copy =
        TerminalRenderUpdateOp { kind: OpKind::ScrollCopy, src_row: 1, dst_row: 0, row_count: 1, col_count: 8, ..Default::default() };
    pipe.live(packet(2, DirtyState::Partial, vec![copy, single(motley(1))]));
    let bytes = pipe
        .daemon
        .encode(&DaemonMessage::ViewRender { channel: 3, view: 7, packet: packet(1, DirtyState::Full, replace(vec![motley(0)])) })
        .unwrap();
    let Value::Map(entries) = value(&bytes) else { unreachable!("messages are maps") };
    assert!(!entries.iter().any(|(key, _)| key == "styles"), "a style was sent twice on one channel");
}

#[test]
fn a_flood_of_colours_does_not_fill_the_style_table() {
    let mut pipe = Pipe::open();
    let style = |number: u32| TerminalRenderStyle {
        fg_color: TerminalStyleColor::rgb(TerminalRgb { r: (number >> 16) as u8, g: (number >> 8) as u8, b: number as u8 }),
        ..Default::default()
    };
    let mut highest = 0;
    for generation in 0..2000 {
        let rows =
            (0..2).map(|at| row(at, (0..8).map(|col| cell("x", style((generation * 16 + u32::from(at) * 8 + col) % 9000))).collect()));
        let ops = replace(rows.collect());
        let message = DaemonMessage::Render { channel: 3, packet: packet(generation.into(), DirtyState::Full, ops) };
        let bytes = pipe.daemon.encode(&message).unwrap();
        if let Value::Map(entries) = value(&bytes) {
            for (_, styles) in entries.iter().filter(|(key, _)| key == "styles") {
                let Value::List(styles) = styles else { panic!("styles are a list") };
                for style in styles {
                    let Value::List(style) = style else { panic!("a style is a list") };
                    let Value::Int(number) = style[0] else { panic!("a style starts with its number") };
                    highest = highest.max(number);
                }
            }
        }
        pipe.buffer.extend(bytes);
        same(&pipe.hearer.take(&mut pipe.buffer).unwrap().unwrap().unwrap(), &message);
    }
    assert!(highest < 600, "the table grew to {highest}");
}

#[test]
fn a_message_too_large_to_send_leaves_the_client_able_to_read_the_next() {
    let mut pipe = Pipe::open();
    pipe.live(rich_packet());
    let huge = TerminalRenderStyle { hyperlink_uri: vec![b'x'; 5 * 1024 * 1024], ..Default::default() };
    let mut lost = rich_packet();
    lost.update.ops = replace(vec![row(0, vec![cell("a", huge); 8]), motley(1)]);
    lost.update.cursor.col = 5;
    assert!(pipe.daemon.encode(&DaemonMessage::Render { channel: 3, packet: lost }).is_err());
    // Whatever the client still holds from before, it is told anew.
    let mut next = rich_packet();
    next.update.render_generation = 3;
    next.update.cursor = Default::default();
    next.links = Vec::new();
    pipe.live(next);
}

#[test]
fn a_change_is_stamped_with_the_host_the_client_knows() {
    let mut pipe = Pipe::open();
    let daemon = DaemonCodec::default();
    let directory = from_daemon().remove(0);
    pipe.send(&directory);
    let mut stamp = |message: ClientMessage| {
        let mut bytes = pipe.speaker.encode(&message).unwrap();
        daemon.take(&mut bytes).unwrap().unwrap().unwrap().epoch
    };
    let open = |channel, session: &str| {
        ClientMessage::OpenAttachment(OpenAttachment { channel, session_id: session.into(), identity: identity() })
    };
    assert_eq!(stamp(open(5, "a")), Some(3));
    assert_eq!(stamp(ClientMessage::SizePolicy { channel: 5, fixed: None }), Some(3));
    assert_eq!(stamp(ClientMessage::SizePolicy { channel: 3, fixed: None }), Some(1), "the daemon said so as the channel opened");
    assert_eq!(stamp(open(6, "b")), None, "an older process does not say");
}

#[test]
fn an_unknown_message_or_field_is_passed_over_and_a_broken_one_is_not() {
    #[derive(serde::Serialize, serde::Deserialize)]
    struct Later {
        #[serde(rename = "type")]
        kind: String,
        channel: u32,
        colour: String,
    }
    impl Message for Later {
        const TYPES: &'static [&'static str] = &["sparkle", "view_refused"];
    }
    let later = |kind: &str| FRAMING.encode(&Later { kind: kind.into(), channel: 3, colour: "blue".into() }).unwrap();
    let (_, mut client) = client();
    assert!(matches!(client.take(&mut later("sparkle")), Ok(Some(None))));
    assert!(client.take(&mut later("view_refused")).is_err(), "it has no view");
    assert_eq!(DaemonCodec::default().take(&mut later("sparkle")), Ok(Some(None)));
    assert!(client.take(&mut b"cleat/16\0\0\0\x01\xa0".to_vec()).is_err());
    let whole = later("sparkle");
    for cut in 0..whole.len() {
        assert!(matches!(client.take(&mut whole[..cut].to_vec()), Ok(None)));
        assert!(wanted(&whole[..cut]) > 0 && cut + wanted(&whole[..cut]) <= whole.len());
    }
}

#[test]
fn a_count_of_cells_is_checked_before_any_is_made() {
    let mut pipe = Pipe::open();
    let mut wide = packet(1, DirtyState::Full, replace(vec![row(0, vec![blank(); 60_000])]));
    (wide.update.cols, wide.update.rows) = (8, 1);
    let mut bytes = pipe.daemon.encode(&DaemonMessage::Render { channel: 3, packet: wide }).unwrap();
    assert!(bytes.len() < 200);
    assert!(pipe.hearer.take(&mut bytes).unwrap_err().contains("longer than its 8 columns"));
}

use cleat_protocol::{
    limit::{Refusal, Rights},
    packet::{
        ActivitySession, ActivitySnapshot, ChannelExit, ClipboardLoss, ControlError, ControllerHolder, ImageChunk, ProgramStatusSession,
        RoleDenialReason, SizeVote,
    },
    program_status::{ProgramState, ProgramStatusRecord},
    provider::{TerminalImageResource, TerminalRenderCell, TerminalRenderRow, TerminalRenderUpdateOp, TerminalRenderUpdateOpKind},
    recognizer::Role,
};

use super::*;

const NOW: Duration = Duration::from_secs(1000);

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn geometry(cols: u16, rows: u16) -> TerminalResizeEvent {
    TerminalResizeEvent { cols, rows, cell_width_px: 9.0, cell_height_px: 18.0 }
}

fn entry(session_id: &str) -> DirectoryEntry {
    DirectoryEntry {
        session_id: session_id.into(),
        tags: vec!["project=uishell".into()],
        state: "running".into(),
        controller_count: 0,
        watcher_count: 0,
        controller: None,
        recreatable: false,
        cols: 80,
        rows: 24,
        epoch: None,
        protocol: cleat_protocol::packet::PROTOCOL_VERSION,
        at_prompt: false,
        running: None,
    }
}

fn opened(sessions: &[&str], views: bool) -> Connected {
    let sessions = sessions.iter().map(|id| entry(id)).collect();
    Connected { directory: DirectorySnapshot { daemon: None, sessions }, warning: None, views, alive_every: None }
}

/// A client connected to a daemon with a session named alpha.
fn connected(views: bool) -> Client {
    let mut client = Client::new(Retry::Always);
    client.tick(NOW);
    assert!(matches!(client.next_action(), Some(Action::Connect)));
    client.connected(NOW, opened(&["alpha"], views));
    assert!(client.take_changed());
    client
}

/// Everything the client wants sent; it wants nothing else.
fn sent(client: &mut Client) -> Vec<ClientMessage> {
    std::iter::from_fn(|| client.next_action())
        .map(|action| match action {
            Action::Send(message) => message,
            other => panic!("wanted {other:?}, not only to send"),
        })
        .collect()
}

fn attach(client: &mut Client, role: ChannelRole) -> u32 {
    client.attach("alpha".into(), AttachmentIdentity::default(), Some((geometry(80, 24), role))).unwrap()
}

fn open_channel(channel: u32, session_id: &str, role: ChannelRole) -> ClientMessage {
    let identity = AttachmentIdentity::default();
    ClientMessage::OpenChannel(OpenChannel {
        channel,
        session_id: session_id.into(),
        role,
        take: false,
        identity,
        size_vote: role == ChannelRole::Controller,
    })
}

fn size(channel: u32, view: u32, geometry: TerminalResizeEvent) -> ClientMessage {
    ClientMessage::Input { channel, view, event: TerminalInputEvent::Resize(geometry) }
}

fn role(channel: u32, view: u32, role: ChannelRole) -> DaemonMessage {
    let state = RoleState {
        clipboard_writes: true,
        role,
        controller: None,
        denial_reason: None,
        participants: Vec::new(),
        exclusive: None,
        fixed_size: None,
        size_vote: Default::default(),
        limited: false,
    };
    DaemonMessage::Role { channel, view, state }
}

fn update(generation: u64) -> TerminalRenderUpdate {
    TerminalRenderUpdate { render_generation: generation, cols: 80, rows: 24, dirty: DirtyState::Full, ..Default::default() }
}

fn render(channel: u32, update: TerminalRenderUpdate) -> DaemonMessage {
    DaemonMessage::Render { channel, packet: RenderPacket::live(update) }
}

fn rows(generation: u64, full: bool, rows: &[(u16, &str)]) -> TerminalRenderUpdate {
    let rows: Vec<_> = rows
        .iter()
        .map(|(row, text)| TerminalRenderRow {
            row: *row,
            col_count: 80,
            cells: (0..80)
                .map(|col| TerminalRenderCell {
                    graphemes: text.chars().nth(col).map(|ch| vec![ch as u32]).unwrap_or_default(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
        .collect();
    let ops = if full {
        let kind = TerminalRenderUpdateOpKind::FullVisibleReplace;
        vec![TerminalRenderUpdateOp { kind, row_count: 24, col_count: 80, rows, ..Default::default() }]
    } else {
        rows.into_iter()
            .map(|row| TerminalRenderUpdateOp {
                kind: TerminalRenderUpdateOpKind::RowReplace,
                first_row: row.row,
                row_count: 1,
                col_count: 80,
                rows: vec![row],
                ..Default::default()
            })
            .collect()
    };
    let dirty = if full { DirtyState::Full } else { DirtyState::Partial };
    TerminalRenderUpdate { dirty, ops, ..update(generation) }
}

fn text(update: &TerminalRenderUpdate) -> String {
    let cells = update.ops.iter().flat_map(|op| &op.rows).flat_map(|row| &row.cells);
    cells.flat_map(|cell| cell.graphemes.iter().filter_map(|scalar| char::from_u32(*scalar))).collect()
}

// --- connecting ----------------------------------------------------------------

#[test]
fn a_daemon_out_of_reach_is_tried_again_after_a_doubling_wait() {
    let mut client = Client::new(Retry::Always);
    let mut now = NOW;
    client.tick(now);
    for wait in [100, 200, 400, 800, 1600, 2000, 2000] {
        assert!(matches!(client.next_action(), Some(Action::Connect)));
        assert_eq!(client.deadline(), None, "nothing is due while it connects");
        client.connect_failed(now, "refused".into());
        assert_eq!(client.status().error.as_deref(), Some("refused"));
        assert!(client.status().retrying);
        assert_eq!(client.deadline(), Some(now + ms(wait)));
        client.tick(now + ms(wait - 1));
        assert!(client.next_action().is_none(), "tried again before {wait} ms");
        now += ms(wait);
        client.tick(now);
    }
    // A connection starts the waits over, and one that ends is opened at once.
    assert!(matches!(client.next_action(), Some(Action::Connect)));
    client.connected(now, opened(&[], true));
    assert_eq!(client.status(), &ConnectionStatus { connected: true, error: None, refusal: None, warning: None, retrying: true });
    client.disconnected(now);
    assert_eq!(client.status().error.as_deref(), Some("connection closed"));
    assert!(matches!(client.next_action(), Some(Action::Connect)));
    client.connect_failed(now, "refused".into());
    assert_eq!(client.deadline(), Some(now + ms(100)));
}

#[test]
fn attaching_cuts_the_wait_short() {
    // The caller may have just started the daemon, before or during a try.
    let mut client = Client::new(Retry::Always);
    client.tick(NOW);
    client.connect_failed(NOW, "refused".into());
    while client.next_action().is_some() {}
    attach(&mut client, ChannelRole::Controller);
    client.tick(NOW);
    assert!(matches!(client.next_action(), Some(Action::Connect)));
    attach(&mut client, ChannelRole::Controller);
    client.connect_failed(NOW, "refused".into());
    assert_eq!(client.deadline(), Some(NOW));
}

#[test]
fn a_transport_that_fails_is_not_opened_again() {
    let open = || {
        let mut client = Client::new(Retry::UntilFailure);
        client.tick(NOW);
        assert!(matches!(client.next_action(), Some(Action::Connect)));
        client
    };
    let given_up = |mut client: Client, reason: &str| {
        assert!(client.next_action().is_none() && client.deadline().is_none());
        assert!(client.take_changed());
        assert_eq!((client.status().retrying, client.status().error.as_deref()), (false, Some(reason)));
    };
    let mut client = open();
    client.connect_failed(NOW, "no such host".into());
    given_up(client, "no such host");

    let mut client = open();
    client.connected(NOW, opened(&[], true));
    client.disconnected(NOW + ms(9000));
    assert!(!client.status().connected && client.status().retrying, "it is down before anyone knows why");
    assert!(client.next_action().is_none());
    client.ended(false, "broken pipe".into());
    given_up(client, "broken pipe");
}

#[test]
fn a_transport_that_ends_cleanly_is_opened_again_but_not_for_ever() {
    let mut client = Client::new(Retry::UntilFailure);
    let mut now = NOW;
    client.tick(now);
    let mut end = |client: &mut Client, held: Duration| {
        assert!(matches!(client.next_action(), Some(Action::Connect)));
        client.connected(now, opened(&[], true));
        now += held;
        client.disconnected(now);
        client.ended(true, "proxy ended".into());
    };
    for _ in 0..4 {
        end(&mut client, ms(1999));
    }
    // One that held is a daemon that was updated, and starts the count over.
    end(&mut client, ms(2000));
    for _ in 0..4 {
        end(&mut client, ms(0));
        assert!(client.status().retrying);
    }
    end(&mut client, ms(0));
    assert!(client.next_action().is_none() && !client.status().retrying);
}

#[test]
fn a_connection_opens_what_is_attached_with_its_last_size_and_role() {
    let mut client = connected(false);
    let channel = attach(&mut client, ChannelRole::Controller);
    assert_eq!(sent(&mut client), [open_channel(channel, "alpha", ChannelRole::Controller), size(channel, 0, geometry(80, 24))]);
    client.received(role(channel, 0, ChannelRole::Controller));
    client.received(render(channel, update(99)));

    // What is typed while it is down is refused; a size is kept.
    client.disconnected(NOW);
    assert_eq!(client.stream(channel, 0), Stream::Disconnected);
    assert_eq!(client.role(channel, 0), None);
    assert!(client.input(channel, 0, TerminalInputEvent::RawBytes(b"lost".to_vec())).is_err());
    assert!(client.resize(channel, 0, 120, 50) && client.set_cell_size(channel, 0, 12.0, 24.0));
    assert!(matches!(client.next_action(), Some(Action::Connect)));
    client.connected(NOW, opened(&["alpha"], false));
    let wanted = TerminalResizeEvent { cols: 120, rows: 50, cell_width_px: 12.0, cell_height_px: 24.0 };
    assert_eq!(sent(&mut client), [open_channel(channel, "alpha", ChannelRole::Controller), size(channel, 0, wanted)]);
    assert!(client.take_frame(channel, 0).is_none(), "a frame of the old connection survived it");
    assert!(sent(&mut client).is_empty(), "a frame of the old connection was acknowledged");

    // Input flows again once the daemon grants the role again.
    let event = TerminalInputEvent::RawBytes(b"fresh".to_vec());
    assert!(client.input(channel, 0, event.clone()).is_err());
    client.received(role(channel, 0, ChannelRole::Controller));
    client.input(channel, 0, event.clone()).unwrap();
    assert_eq!(sent(&mut client), [ClientMessage::Input { channel, view: 0, event }]);
}

#[test]
fn a_demotion_is_kept_across_a_connection() {
    // Control taken by someone else is not taken back by reconnecting.
    let mut client = connected(true);
    let channel = attach(&mut client, ChannelRole::Controller);
    client.request_role(channel, 0, ChannelRole::Controller, true).unwrap();
    let request = RoleRequest { role: ChannelRole::Controller, take: true, size_vote: true };
    assert_eq!(sent(&mut client).last(), Some(&ClientMessage::Role { channel, view: 0, request }));
    client.received(role(channel, 0, ChannelRole::Watcher));
    client.disconnected(NOW);
    client.next_action();
    client.connected(NOW, opened(&["alpha"], true));
    assert_eq!(sent(&mut client)[0], open_channel(channel, "alpha", ChannelRole::Watcher));
}

#[test]
fn a_closed_channel_is_not_opened_again() {
    let mut client = connected(true);
    let closed = attach(&mut client, ChannelRole::Controller);
    let live = attach(&mut client, ChannelRole::Controller);
    client.received(DaemonMessage::Exited(ChannelExit { channel: closed, exit_code: Some(3) }));
    client.received(DaemonMessage::ChannelError(ControlError::new(closed, "session alpha exited")));
    assert_eq!(client.closed_reason(closed, 0), Some("session alpha exited"));
    assert_eq!(client.stream(closed, 0), Stream::Closed);
    assert_eq!(client.program(closed), Program::Exited(ChildExit::Code(3)));
    assert_eq!(client.program(live), Program::Running);
    sent(&mut client);
    client.disconnected(NOW);
    assert_eq!(client.program(live), Program::Unknown);
    client.next_action();
    client.connected(NOW, opened(&["alpha"], true));
    assert_eq!(sent(&mut client), [open_channel(live, "alpha", ChannelRole::Controller), size(live, 0, geometry(80, 24))]);
}

#[test]
fn a_session_that_moved_is_found_by_connecting_again() {
    let mut client = connected(true);
    let channel = attach(&mut client, ChannelRole::Controller);
    sent(&mut client);
    client.received(DaemonMessage::Moved { channel });
    client.received(DaemonMessage::ChannelError(ControlError::new(channel, "session moved")));
    assert!(matches!(client.next_action(), Some(Action::Disconnect)));
    assert_eq!(client.closed_reason(channel, 0), None);
    client.disconnected(NOW);
    assert!(matches!(client.next_action(), Some(Action::Connect)));
    client.connected(NOW, opened(&["alpha"], true));
    assert_eq!(sent(&mut client)[0], open_channel(channel, "alpha", ChannelRole::Controller));
    // The notice was for the old connection's channel.
    client.received(DaemonMessage::ChannelError(ControlError::new(channel, "gone")));
    assert_eq!(client.closed_reason(channel, 0), Some("gone"));
}

#[test]
fn the_directory_follows_the_daemon() {
    let mut client = Client::new(Retry::Always);
    assert_eq!(client.directory().generation, 0);
    client.tick(NOW);
    client.next_action();
    client.connected(NOW, opened(&["alpha"], true));
    let first = client.directory().generation;
    assert!(first > 0);
    client.take_changed();

    let mut retagged = entry("alpha");
    retagged.tags.push("purpose=test".into());
    let delta = DirectoryDelta { daemon: None, upserted: vec![retagged, entry("beta")], removed_session_ids: Vec::new() };
    client.received(DaemonMessage::DirectoryChanged(delta));
    assert!(client.take_changed() && client.directory().generation > first);
    assert_eq!((client.directory().entries.len(), client.directory().entries["alpha"].tags.len()), (2, 2));
    let delta = DirectoryDelta { daemon: None, upserted: Vec::new(), removed_session_ids: vec!["alpha".into()] };
    client.received(DaemonMessage::DirectoryChanged(delta));
    assert_eq!(client.directory().entries.keys().collect::<Vec<_>>(), ["beta"]);
}

// --- frames --------------------------------------------------------------------

#[test]
fn a_frame_is_acknowledged_when_it_is_taken() {
    let mut client = connected(false);
    let channel = attach(&mut client, ChannelRole::Controller);
    sent(&mut client);
    assert_eq!(client.stream(channel, 0), Stream::Connecting);
    client.received(render(channel, update(7)));
    assert!(client.take_changed());
    assert_eq!((client.stream(channel, 0), client.dirty(channel, 0)), (Stream::Streaming, DirtyState::Full));
    assert!(sent(&mut client).is_empty(), "acknowledged before anyone took it");
    assert_eq!(client.take_frame(channel, 0).unwrap().update, update(7));
    assert_eq!(sent(&mut client), [ClientMessage::Ack { channel, generation: 7 }]);
    assert!(client.take_frame(channel, 0).is_none());
    let unchanged = client.unchanged_frame(channel, 0).unwrap();
    assert_eq!((unchanged.render_generation, unchanged.dirty), (7, DirtyState::Clean));

    let command = ViewportCommand::DeltaRows(-12);
    client.scroll(channel, 0, command).unwrap();
    assert_eq!(sent(&mut client), [ClientMessage::Viewport { channel, view: 0, command }]);
}

#[test]
fn a_frames_declarations_replace_the_last_ones() {
    use cleat_protocol::provider::TerminalVirtualPlacement;
    let mut client = connected(false);
    let channel = attach(&mut client, ChannelRole::Watcher);
    let declared = vec![TerminalVirtualPlacement { handle: 1, image_id: 7, generation: 9, columns: 4, rows: 2, ..Default::default() }];
    client.received(render(channel, TerminalRenderUpdate { virtual_placements: declared.clone(), ..update(7) }));
    assert_eq!(client.take_frame(channel, 0).unwrap().update.virtual_placements, declared);
    assert_eq!(client.unchanged_frame(channel, 0).unwrap().virtual_placements, declared);
    client.received(render(channel, update(8)));
    assert!(client.take_frame(channel, 0).unwrap().update.virtual_placements.is_empty());
    assert!(client.unchanged_frame(channel, 0).unwrap().virtual_placements.is_empty());
}

/// An attachment whose default view drives and whose view 1 watches.
fn two_views(client: &mut Client) -> u32 {
    let channel = attach(client, ChannelRole::Controller);
    assert_eq!(client.open_view(channel, geometry(60, 20), ChannelRole::Watcher), Some(1));
    assert_eq!(
        sent(client),
        [
            open_channel(channel, "alpha", ChannelRole::Controller),
            size(channel, 0, geometry(80, 24)),
            ClientMessage::OpenView { channel, open: OpenView { view: 1, role: ChannelRole::Watcher, take: false, size_vote: false } },
            size(channel, 1, geometry(60, 20)),
        ]
    );
    channel
}

// The first live view to take a render gets it as sent and acknowledges it. A
// view that is behind catches up from the live frame, with no other render.
#[test]
fn live_views_share_one_stream_and_a_lagging_view_catches_up() {
    let mut client = connected(true);
    let channel = two_views(&mut client);
    let first = rows(7, true, &[(0, "prompt"), (1, "first")]);
    client.received(render(channel, first.clone()));
    assert_eq!((client.dirty(channel, 0), client.dirty(channel, 1)), (DirtyState::Full, DirtyState::Full));
    assert_eq!(client.take_frame(channel, 0).unwrap().update, first);
    assert_eq!(sent(&mut client), [ClientMessage::Ack { channel, generation: 7 }]);
    assert!(client.take_frame(channel, 0).is_none());
    assert_eq!(client.dirty(channel, 0), DirtyState::Clean);
    let caught_up = client.take_frame(channel, 1).unwrap().update;
    assert_eq!(caught_up.ops[0].kind, TerminalRenderUpdateOpKind::FullVisibleReplace);
    assert!(text(&caught_up).contains("first"));

    let second = rows(8, false, &[(2, "second")]);
    client.received(render(channel, second.clone()));
    assert_eq!(client.dirty(channel, 1), DirtyState::Partial);
    assert_eq!(client.take_frame(channel, 1).unwrap().update, second);
    let lagging = client.take_frame(channel, 0).unwrap().update;
    assert_eq!(lagging.ops.iter().map(|op| (op.kind, op.first_row)).collect::<Vec<_>>(), [(TerminalRenderUpdateOpKind::RowReplace, 2)]);
    assert_eq!(text(&lagging), "second");
    assert_eq!(sent(&mut client), [ClientMessage::Ack { channel, generation: 8 }], "one for each render, whoever takes it");
}

#[test]
fn history_belongs_to_one_view_until_it_returns_to_live() {
    let mut client = connected(true);
    let channel = two_views(&mut client);
    client.received(render(channel, rows(5, true, &[(0, "live")])));
    assert_eq!(text(&client.take_frame(channel, 1).unwrap().update), "live");
    let state = ViewState { status: ViewStatus::History, notice: None };
    let packet = RenderPacket { update: rows(6, true, &[(0, "history")]), links: Vec::new(), view: state.clone(), history: None };
    client.received(DaemonMessage::ViewRender { channel, view: 1, packet });
    sent(&mut client);
    assert_eq!(text(&client.take_frame(channel, 1).unwrap().update), "history");
    assert_eq!(sent(&mut client), [ClientMessage::ViewAck { channel, view: 1, generation: 6 }]);
    assert_eq!(client.view_state(channel, 1), Some(&state));
    assert_eq!(text(&client.take_frame(channel, 0).unwrap().update), "live");

    // In its history, view 1 ignores the live stream.
    client.received(render(channel, rows(7, false, &[(1, "more")])));
    assert_eq!((client.dirty(channel, 0), client.dirty(channel, 1)), (DirtyState::Partial, DirtyState::Clean));
    assert!(client.take_frame(channel, 1).is_none());
    assert!(client.take_frame(channel, 0).is_some());

    // It shows history rows, which only a whole live grid replaces.
    client.received(DaemonMessage::ViewState { channel, view: 1, state: ViewState::default() });
    assert_eq!(client.dirty(channel, 1), DirtyState::Full);
    let back = client.take_frame(channel, 1).unwrap().update;
    assert_eq!(back.ops.iter().map(|op| op.kind).collect::<Vec<_>>(), [TerminalRenderUpdateOpKind::FullVisibleReplace]);
    assert!(text(&back).contains("live") && text(&back).contains("more"));
    assert!(back.render_generation > 6, "a view's generation went backwards");

    client.received(DaemonMessage::ViewRefused { channel, view: 1 });
    assert!(client.closed_reason(channel, 1).is_some_and(|reason| reason.contains("refused")));
    assert_eq!(client.closed_reason(channel, 0), None);
}

#[test]
fn a_daemon_before_views_serves_only_the_default_view() {
    let mut client = connected(false);
    let channel = attach(&mut client, ChannelRole::Controller);
    let view = client.open_view(channel, geometry(60, 20), ChannelRole::Controller).unwrap();
    assert_eq!(sent(&mut client), [open_channel(channel, "alpha", ChannelRole::Controller), size(channel, 0, geometry(80, 24))]);
    assert!(client.closed_reason(channel, view).is_some_and(|reason| reason.contains("predates views")));
    assert!(client.scroll(channel, view, ViewportCommand::Top).is_err());
    assert!(client.close_view(channel, 0).is_err());
    assert!(client.close_view(channel, view).is_ok());
    assert!(client.resize(channel, 0, 100, 30));
    assert_eq!(sent(&mut client), [ClientMessage::Resize { channel, view: 0, size: Resize { cols: 100, rows: 30 } }]);
    // Such a daemon sends history down the one stream, and it is shown.
    let state = ViewState { status: ViewStatus::History, notice: None };
    client.received(DaemonMessage::Render {
        channel,
        packet: RenderPacket { update: update(3), links: Vec::new(), view: state, history: None },
    });
    assert_eq!(client.take_frame(channel, 0).unwrap().update, update(3));
    assert_eq!(sent(&mut client), [ClientMessage::Ack { channel, generation: 3 }]);
}

#[test]
fn views_come_and_go_with_the_daemon_that_has_them() {
    let mut client = connected(false);
    let channel = attach(&mut client, ChannelRole::Watcher);
    let view = client.open_view(channel, geometry(60, 20), ChannelRole::Watcher).unwrap();
    client.disconnected(NOW);
    while client.next_action().is_some() {}
    client.connected(NOW, opened(&["alpha"], true));
    assert_eq!(client.closed_reason(channel, view), None);
    let open = OpenView { view, role: ChannelRole::Watcher, take: false, size_vote: false };
    assert!(sent(&mut client).contains(&ClientMessage::OpenView { channel, open }));
    client.close_view(channel, 0).unwrap();
    assert_eq!(sent(&mut client), [ClientMessage::CloseView { channel, view: 0 }]);
    assert_eq!(client.closed_reason(channel, 0), Some("view is closed"));
}

#[test]
fn an_attachment_without_views_never_falls_back_to_a_default_view() {
    let without = |client: &mut Client| client.attach("alpha".into(), AttachmentIdentity::default(), None);
    let mut client = connected(true);
    let channel = without(&mut client).unwrap();
    let open = OpenAttachment { channel, session_id: "alpha".into(), identity: AttachmentIdentity::default() };
    assert_eq!(sent(&mut client), [ClientMessage::OpenAttachment(open)]);
    assert_eq!(client.open_view(channel, geometry(60, 20), ChannelRole::Watcher), Some(1));
    assert_eq!(client.closed_reason(channel, 0), Some("view is closed"));

    // A daemon that turns out to predate views closes it and opens nothing.
    let mut client = Client::new(Retry::Always);
    let channel = without(&mut client).unwrap();
    client.tick(NOW);
    client.next_action();
    client.connected(NOW, opened(&["alpha"], false));
    assert!(sent(&mut client).is_empty());
    assert!(client.closed_reason(channel, 1).is_some_and(|reason| reason.contains("without a default view")));
    assert!(client.open_view(channel, geometry(60, 20), ChannelRole::Watcher).is_none());
    assert!(without(&mut client).is_err_and(|reason| reason.contains("without a default view")));
}

#[test]
fn a_view_outlives_its_attachment_only_to_say_so() {
    let mut client = connected(true);
    let channel = two_views(&mut client);
    client.detach(channel);
    assert_eq!(sent(&mut client), [ClientMessage::CloseChannel(CloseChannel { channel, reason: None })]);
    assert_eq!(client.stream(channel, 1), Stream::Closed);
    assert_eq!(client.closed_reason(channel, 1), Some("session handle was destroyed"));
    assert!(!client.resize(channel, 1, 10, 10));
    client.received(render(channel, update(1)));
    client.detach(channel);
    assert!(sent(&mut client).is_empty());
}

#[test]
fn only_a_driving_view_types_but_any_may_scroll_and_focus() {
    use cleat_protocol::provider::TerminalFocusEvent;
    let mut client = connected(true);
    let channel = two_views(&mut client);
    client.received(role(channel, 0, ChannelRole::Controller));
    client.received(role(channel, 1, ChannelRole::Watcher));
    let typed = TerminalInputEvent::RawBytes(b"x".to_vec());
    let focus = TerminalInputEvent::Focus(TerminalFocusEvent { focused: true });
    client.input(channel, 0, typed.clone()).unwrap();
    assert!(client.input(channel, 1, typed).is_err());
    client.input(channel, 1, focus.clone()).unwrap();
    assert_eq!(sent(&mut client).last(), Some(&ClientMessage::Input { channel, view: 1, event: focus }));

    let fixed = Some(Resize { cols: 80, rows: 24 });
    client.set_fixed_size(channel, fixed).unwrap();
    assert_eq!(sent(&mut client), [ClientMessage::SizePolicy { channel, fixed }]);
    client.received(role(channel, 0, ChannelRole::Watcher));
    assert!(client.set_fixed_size(channel, None).is_err());
}

#[test]
fn a_view_that_asked_to_drive_types_before_the_answer_until_it_is_refused() {
    let mut client = connected(true);
    let channel = two_views(&mut client);
    client.received(role(channel, 1, ChannelRole::Watcher));
    let typed = || TerminalInputEvent::RawBytes(b"x".to_vec());
    let input = ClientMessage::Input { channel, view: 1, event: typed() };
    sent(&mut client);

    client.request_role(channel, 1, ChannelRole::Controller, false).unwrap();
    client.input(channel, 1, typed()).unwrap();
    let messages = sent(&mut client);
    assert!(matches!(messages[0], ClientMessage::Role { view: 1, .. }), "input went ahead of the request");
    assert_eq!(messages.last(), Some(&input));
    // The answer to what it asked before this.
    client.received(role(channel, 1, ChannelRole::Watcher));
    client.input(channel, 1, typed()).unwrap();
    assert_eq!(sent(&mut client), [input]);

    let DaemonMessage::Role { channel, view, state } = role(channel, 1, ChannelRole::Watcher) else { unreachable!() };
    let refusals = [
        RoleState { denial_reason: Some(RoleDenialReason { held_by: ControllerHolder::Packet }), ..state.clone() },
        RoleState { limited: true, ..state },
    ];
    for state in refusals {
        client.request_role(channel, view, ChannelRole::Controller, false).unwrap();
        client.received(DaemonMessage::Role { channel, view, state });
        assert!(client.input(channel, view, typed()).is_err());
    }

    client.request_role(channel, 1, ChannelRole::Controller, false).unwrap();
    client.request_role(channel, 1, ChannelRole::Watcher, false).unwrap();
    assert!(client.input(channel, 1, typed()).is_err());

    client.request_role(channel, 1, ChannelRole::Controller, false).unwrap();
    client.disconnected(NOW);
    client.next_action();
    client.connected(NOW, opened(&["alpha"], true));
    assert!(client.input(channel, 1, typed()).is_err(), "asked on the connection before");
}

// --- images and the clipboard ----------------------------------------------------

#[test]
fn an_image_file_is_answered_with_whether_it_could_be_opened() {
    let mut client = connected(false);
    let channel = attach(&mut client, ChannelRole::Watcher);
    sent(&mut client);
    let file = ImageFile { image_id: 7, generation: 1, len: 3, path: "/an/image".into() };
    let answer = |acquired| ClientMessage::ImageFile { channel, result: ImageFileResult { image_id: 7, generation: 1, acquired } };
    let shown = TerminalImageResource { image_id: 7, generation: 1, data_len: 3, ..Default::default() };
    let frame = TerminalRenderUpdate { image_resources: vec![shown], ..update(1) };

    client.received(DaemonMessage::ImageFile { channel, file: file.clone() });
    assert!(matches!(client.next_action(), Some(Action::OpenImage { channel: to, .. }) if to == channel));
    client.image_opened(channel, &file, None);
    assert_eq!(sent(&mut client), [answer(false)]);
    // So the daemon sends the bytes.
    let chunk = ImageChunk { image_id: 7, generation: 1, total_len: 3, offset: 0, bytes: vec![1, 2, 3] };
    client.received(DaemonMessage::Image { channel, chunk });
    client.received(render(channel, frame.clone()));
    assert_eq!(client.take_frame(channel, 0).unwrap().images[0].bytes(), [1, 2, 3]);
    sent(&mut client);
    // One it holds already is not opened again.
    client.received(DaemonMessage::ImageFile { channel, file: file.clone() });
    assert_eq!(sent(&mut client), [answer(false)]);

    let mut client = connected(false);
    attach(&mut client, ChannelRole::Watcher);
    sent(&mut client);
    client.received(DaemonMessage::ImageFile { channel, file: file.clone() });
    client.next_action();
    client.image_opened(channel, &file, Some(ImageBacking::Bytes(vec![4, 5, 6])));
    assert_eq!(sent(&mut client), [answer(true)]);
    client.received(render(channel, frame));
    assert_eq!(client.take_frame(channel, 0).unwrap().images[0].bytes(), [4, 5, 6]);
}

#[test]
fn a_broken_image_closes_its_channel_alone() {
    let chunk = ImageChunk { image_id: 7, generation: 1, total_len: 3, offset: 2, bytes: vec![1] };
    let missing = TerminalImageResource { image_id: 7, generation: 1, data_len: 3, ..Default::default() };
    type Break = Box<dyn Fn(&mut Client, u32)>;
    let breaks: [Break; 3] = [
        Box::new(|client, channel| client.received_invalid_image(InvalidImage { channel, reason: "unreadable".into() })),
        Box::new(move |client, channel| client.received(DaemonMessage::Image { channel, chunk: chunk.clone() })),
        Box::new(move |client, channel| {
            client.received(render(channel, TerminalRenderUpdate { image_resources: vec![missing.clone()], ..update(2) }))
        }),
    ];
    for broken in breaks {
        let mut client = connected(true);
        let channel = attach(&mut client, ChannelRole::Watcher);
        let sibling = attach(&mut client, ChannelRole::Watcher);
        client.received(render(channel, update(1)));
        sent(&mut client);
        broken(&mut client, channel);
        let reason = client.closed_reason(channel, 0).map(str::to_owned);
        assert!(reason.is_some());
        assert_eq!(sent(&mut client), [ClientMessage::CloseChannel(CloseChannel { channel, reason })]);
        assert!(client.take_frame(channel, 0).is_none());
        client.received(render(sibling, update(2)));
        assert!(client.take_frame(sibling, 0).is_some());
    }
    // An offer to a channel this client left still gets an answer.
    let mut client = connected(true);
    client.received(DaemonMessage::ImageFile {
        channel: 9,
        file: ImageFile { image_id: 7, generation: 1, len: 3, path: "/an/image".into() },
    });
    assert!(matches!(&sent(&mut client)[..], [ClientMessage::CloseChannel(CloseChannel { channel: 9, .. })]));
}

#[test]
fn clipboard_writes_reach_an_attachment_that_drives() {
    let write =
        |text: &str| ClipboardEvent { session_epoch: [1; 16], connection_epoch: 1, sequence: 1, destination: 0, text: Some(text.into()) };
    let mut client = connected(true);
    let channel = two_views(&mut client);
    client.received(role(channel, 1, ChannelRole::Watcher));
    assert!(client.clipboard_supported(channel));
    client.received(DaemonMessage::Clipboard { channel, event: write("unseen") });
    client.received(role(channel, 0, ChannelRole::Controller));
    assert!(client.take_clipboard(channel).is_none());
    client.received(DaemonMessage::Clipboard { channel, event: write("copied") });
    assert_eq!(client.take_clipboard(channel).unwrap().text.as_deref(), Some("copied"));
    // One nobody took is lost with the control that it was for.
    client.received(DaemonMessage::Clipboard { channel, event: write("late") });
    client.received(role(channel, 0, ChannelRole::Watcher));
    client.received(DaemonMessage::ClipboardLoss { channel, loss: ClipboardLoss { dropped: 5 } });
    assert!(client.take_clipboard(channel).is_none());
    assert_eq!(client.clipboard_dropped(channel), 6);
}

fn observation(session_id: &str) -> SessionObservation {
    SessionObservation {
        session_id: session_id.into(),
        tags: vec!["recognizer:codex".into()],
        activity: ScreenActivity::Active,
        stable_since_unix_ms: 5,
        output_changed_at_unix_ms: Some(4),
        program_status: Vec::new(),
        program_reported: false,
        recognizer: Some(RecognizerObservation { id: "codex".into(), revision: 2, error: None, roles: Vec::new() }),
    }
}

// What was seen before the connection went down is not what is, and an exit is told once.
#[test]
fn observations_last_as_long_as_the_connection() {
    let mut client = connected(true);
    let seen = |client: &Client| client.observations().sessions.keys().cloned().collect::<Vec<_>>();
    client.received(DaemonMessage::Observation(ObservationEvent::Observed(observation("alpha"))));
    assert!(client.take_changed());
    assert_eq!(client.observations().sessions["alpha"], Observation { session: observation("alpha"), whole: true });

    client.disconnected(NOW);
    assert_eq!(seen(&client), Vec::<String>::new());
    client.connected(NOW, opened(&["alpha"], true));
    assert_eq!(seen(&client), Vec::<String>::new(), "until the daemon says it again");

    client.received(DaemonMessage::Observation(ObservationEvent::Observed(observation("alpha"))));
    client.received(DaemonMessage::Observation(ObservationEvent::Exited { session_id: "alpha".into(), exit_code: Some(3) }));
    assert_eq!(seen(&client), Vec::<String>::new());
    assert_eq!(client.take_exits(), [("alpha".to_string(), ChildExit::Code(3))]);
    assert_eq!(client.take_exits(), []);

    client.received(DaemonMessage::Observation(ObservationEvent::Observed(observation("alpha"))));
    let refused = ControlError::new(CHANNEL_CONTROL, "output cycle");
    client.received(DaemonMessage::ChannelError(refused));
    assert_eq!(seen(&client), Vec::<String>::new());
    assert_eq!(client.observations().refused.as_deref(), Some("output cycle"));
}

// A daemon from before observations says some of it, and is not read as saying the rest.
#[test]
fn an_older_daemons_activity_events_make_partial_observations() {
    let mut client = connected(true);
    let tags = vec!["recognizer:codex".to_string()];
    let activity = |activity| ActivitySession {
        session_id: "alpha".into(),
        tags: tags.clone(),
        activity,
        stable_since_unix_ms: 7,
        last_output_at_unix_ms: Some(7),
    };
    let sessions = vec![activity(ScreenActivity::Active)];
    client.received(DaemonMessage::ActivitySnapshot(ActivitySnapshot { stable_threshold_ms: 1000, sessions }));
    let record = ProgramStatusRecord {
        id: String::new(),
        source: ProgramStatusSource::Osc7501,
        state: ProgramState::Working,
        kind: None,
        progress: None,
        app: "codex".into(),
        msg: String::new(),
        title: String::new(),
        since: 1,
    };
    let session = ProgramStatusSession { session_id: "alpha".into(), tags: tags.clone(), available: true, records: vec![record.clone()] };
    client.received(DaemonMessage::Activity(ActivityEvent::ProgramStatusChanged { session, changed_at_unix_ms: 8 }));
    let role = Role {
        role: "composer".into(),
        value: "draft".into(),
        col: 0,
        row: 3,
        width: 80,
        height: 1,
        provenance: "graph".into(),
        state: None,
        kind: None,
    };
    let roles = vec![role.clone()];
    client.received(DaemonMessage::Activity(ActivityEvent::RolesChanged {
        session_id: "alpha".into(),
        tags: tags.clone(),
        roles,
        changed_at_unix_ms: 9,
    }));
    let session = activity(ScreenActivity::Stable);
    client.received(DaemonMessage::Activity(ActivityEvent::ActivityChanged { session, changed_at_unix_ms: 10 }));

    let expected = SessionObservation {
        activity: ScreenActivity::Stable,
        stable_since_unix_ms: 7,
        output_changed_at_unix_ms: None,
        program_status: vec![record],
        program_reported: true,
        recognizer: Some(RecognizerObservation { id: "codex".into(), revision: 0, error: None, roles: vec![role.into()] }),
        ..observation("alpha")
    };
    assert_eq!(client.observations().sessions["alpha"], Observation { session: expected, whole: false });

    // The session moved to a newer process: the older one's farewell is not its end.
    client.received(DaemonMessage::Observation(ObservationEvent::Observed(observation("alpha"))));
    let gone = ActivityEvent::MembershipRemoved { session_id: "alpha".into(), tags, changed_at_unix_ms: 11 };
    client.received(DaemonMessage::Activity(gone));
    assert!(client.observations().sessions["alpha"].whole);

    let delta = DirectoryDelta { daemon: None, upserted: Vec::new(), removed_session_ids: vec!["alpha".into()] };
    client.received(DaemonMessage::DirectoryChanged(delta));
    assert!(client.observations().sessions.is_empty());
}

/// Who waits for a change hears why a daemon cannot be reached, though none ever was: once, however
/// often it is tried for the same reason.
#[test]
fn a_failure_to_connect_is_a_change() {
    let mut client = Client::new(Retry::Always);
    client.take_changed();
    for (reason, news) in [("refused", true), ("refused", false), ("no such socket", true)] {
        client.connect_failed(NOW, reason.into());
        assert_eq!((client.take_changed(), client.status().error.as_deref()), (news, Some(reason)));
    }
}

fn controlling(channel: u32, size_vote: SizeVote, limited: bool) -> DaemonMessage {
    let DaemonMessage::Role { view, state, .. } = role(channel, DEFAULT_VIEW, ChannelRole::Controller) else { unreachable!("a role") };
    DaemonMessage::Role { channel, view, state: RoleState { size_vote, limited, ..state } }
}

#[test]
fn a_view_says_whether_it_has_taken_control() {
    let mut client = connected(true);
    let channel = attach(&mut client, ChannelRole::Controller);
    assert!(!client.is_exclusive(channel, DEFAULT_VIEW));
    for (held, controls, expected) in
        [(true, ChannelRole::Controller, true), (true, ChannelRole::Watcher, false), (false, ChannelRole::Controller, false)]
    {
        let DaemonMessage::Role { view, state, .. } = role(channel, DEFAULT_VIEW, controls) else { unreachable!("a role") };
        let exclusive = held.then(AttachmentIdentity::default);
        client.received(DaemonMessage::Role { channel, view, state: RoleState { exclusive, ..state } });
        assert_eq!(client.is_exclusive(channel, DEFAULT_VIEW), expected, "{held} {controls:?}");
    }
}

#[test]
fn the_protocol_is_of_the_process_that_has_the_session() {
    let mut client = connected(true);
    let channel = attach(&mut client, ChannelRole::Controller);
    assert_eq!(client.session_protocol(channel), Some(cleat_protocol::packet::PROTOCOL_VERSION));
    let newer = DirectoryEntry { protocol: cleat_protocol::compact::VERSION, ..entry("alpha") };
    client.received(DaemonMessage::DirectoryChanged(DirectoryDelta { daemon: None, upserted: vec![newer], removed_session_ids: vec![] }));
    assert_eq!(client.session_protocol(channel), Some(cleat_protocol::compact::VERSION));
    client.disconnected(NOW);
    assert_eq!(client.session_protocol(channel), None);
}

#[test]
fn a_shell_at_its_prompt_is_as_the_daemon_last_said() {
    let mut client = connected(true);
    let channel = attach(&mut client, ChannelRole::Controller);
    assert!(!client.at_prompt(channel), "a daemon that doesn't say");
    for (at_prompt, running) in [(true, None), (false, Some("make")), (true, None)] {
        let upserted = vec![DirectoryEntry { at_prompt, running: running.map(str::to_owned), ..entry("alpha") }];
        client.received(DaemonMessage::DirectoryChanged(DirectoryDelta { daemon: None, upserted, removed_session_ids: vec![] }));
        assert_eq!((client.at_prompt(channel), client.running(channel)), (at_prompt, running));
    }
    client.disconnected(NOW);
    assert!(!client.at_prompt(channel));
}

#[test]
fn a_view_types_without_a_vote_until_it_asks_for_one_on_every_connection() {
    let mut client = connected(true);
    let channel = client.attach_with("alpha".into(), AttachmentIdentity::default(), Some((geometry(40, 90), Rights::Type))).unwrap();
    let opens_without = |sent: &[ClientMessage]| matches!(&sent[0], ClientMessage::OpenChannel(open) if open.role == ChannelRole::Controller && !open.size_vote);
    assert!(opens_without(&sent(&mut client)));
    client.received(controlling(channel, SizeVote::None, false));
    assert!(client.input(channel, DEFAULT_VIEW, TerminalInputEvent::RawBytes(b"ls".to_vec())).is_ok());
    sent(&mut client);

    client.disconnected(NOW);
    client.next_action();
    client.connected(NOW, opened(&["alpha"], true));
    assert!(opens_without(&sent(&mut client)), "the next connection gave it a vote");
    client.received(controlling(channel, SizeVote::None, false));

    client.request_rights(channel, DEFAULT_VIEW, Rights::TypeAndSize, false).unwrap();
    let asked = sent(&mut client);
    assert!(matches!(&asked[0], ClientMessage::Role { request: RoleRequest { size_vote: true, .. }, .. }));
    assert_eq!(asked[1], size(channel, DEFAULT_VIEW, geometry(40, 90)), "a daemon of packets has yet to hear it");
}

#[test]
fn a_lapsed_vote_is_asked_for_again_and_one_over_the_limit_is_not() {
    let mut client = connected(true);
    let channel = attach(&mut client, ChannelRole::Controller);
    client.received(controlling(channel, SizeVote::Lapsed, false));
    assert_eq!(client.role_state(channel, DEFAULT_VIEW).unwrap().size_vote, SizeVote::Lapsed);
    let again = |client: &mut Client| {
        client.disconnected(NOW);
        client.connected(NOW, opened(&["alpha"], true));
        let opened = sent_after_connect(client);
        matches!(&opened[0], ClientMessage::OpenChannel(OpenChannel { size_vote, .. }) if *size_vote)
    };
    assert!(again(&mut client));
    client.received(controlling(channel, SizeVote::None, true));
    assert!(client.role_state(channel, DEFAULT_VIEW).unwrap().limited);
    assert!(!again(&mut client));
}

fn sent_after_connect(client: &mut Client) -> Vec<ClientMessage> {
    let sends = std::iter::from_fn(|| client.next_action()).filter_map(|action| match action {
        Action::Send(message) => Some(message),
        _ => None,
    });
    sends.collect()
}

#[test]
fn a_connected_client_says_that_it_is_still_there() {
    let every = Duration::from_secs(5);
    let mut client = Client::new(Retry::Always);
    client.tick(NOW);
    client.next_action();
    client.connected(NOW, Connected { alive_every: Some(every), ..opened(&["alpha"], true) });
    for beat in 1..4 {
        let due = NOW + every * beat;
        assert_eq!(client.deadline(), Some(due));
        client.tick(due - Duration::from_millis(1));
        assert!(sent(&mut client).is_empty());
        client.tick(due);
        assert_eq!(sent(&mut client), [ClientMessage::Alive]);
    }
    client.disconnected(NOW + every * 4);
    client.next_action();
    assert_eq!(client.deadline(), None, "a closed connection has nobody to tell");
}

#[test]
fn a_refusal_says_why_in_a_word_the_caller_can_act_on() {
    let mut client = connected(true);
    let channel = attach(&mut client, ChannelRole::Controller);
    client.received(DaemonMessage::ChannelError(ControlError::refused(channel, Refusal::NotAllowed, "not in the limit")));
    assert_eq!(client.refusal(channel), Some(Refusal::NotAllowed));
    assert_eq!(client.stream(channel, DEFAULT_VIEW), Stream::Closed);

    let mut client = Client::new(Retry::Always);
    client.tick(NOW);
    client.connect_refused(NOW, Some(Refusal::ClientTooOld), "update it".into());
    assert_eq!(client.status().refusal, Some(Refusal::ClientTooOld));
    client.connected(NOW, opened(&[], true));
    assert_eq!(client.status().refusal, None);
}

#[test]
fn a_change_meant_for_an_earlier_host_sends_the_client_to_the_present_one() {
    let mut client = connected(true);
    let channel = attach(&mut client, ChannelRole::Controller);
    sent(&mut client);
    client.received(DaemonMessage::ChannelError(ControlError::refused(channel, Refusal::StaleHolder, "moved")));
    assert!(matches!(client.next_action(), Some(Action::Disconnect)));
    assert_ne!(client.stream(channel, DEFAULT_VIEW), Stream::Closed);
}

use std::{
    ffi::c_void,
    slice,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

use cleat_protocol::provider::{DirtyState, TerminalKeyAction, TerminalModifiers, TerminalRenderUpdate};

use super::*;
use crate::host::actor::{ObservationMirror, ObservationState, SessionActor, SessionCommand};

fn in_process(actor: SessionActor) -> *mut CleatSession {
    Box::into_raw(Box::new(CleatSession::hosted(Box::new(InProcessSession { actor }), TerminalGeometry::default(), Wake::default())))
}

unsafe extern "C" fn count_wake(user_data: *mut c_void) {
    let counter = unsafe { &*(user_data as *const AtomicUsize) };
    counter.fetch_add(1, Ordering::SeqCst);
}

#[cfg(all(unix, feature = "ghostty-vt"))]
unsafe extern "C" fn send_wake(user_data: *mut c_void) {
    let wakes = unsafe { &*(user_data as *const std::sync::mpsc::Sender<()>) };
    let _ = wakes.send(());
}

// Virtual declarations share the snapshot's borrow: they last until the
// matching release.
#[test]
fn snapshot_virtual_placements_last_until_release() {
    let declarations = vec![cleat_protocol::provider::TerminalVirtualPlacement {
        handle: 11,
        creation_order: 19,
        image_id: 7,
        generation: 23,
        placement_id: 0,
        placement_id_explicit: false,
        columns: 4,
        rows: 2,
        z: -5,
        source_x: 1,
        source_y: 2,
        source_width: 3,
        source_height: 4,
        x_offset_px: 5,
        y_offset_px: 6,
    }];
    unsafe {
        let provider = cleat_provider_open(ptr::null());
        let session = cleat_session_create(provider, ptr::null());
        let mut count = usize::MAX;
        assert!(cleat_session_snapshot_virtual_placements(session, &mut count).is_null());
        assert_eq!(count, 0);
        let snapshot = TerminalSnapshot { virtual_placements: declarations.clone(), ..mock::mock_snapshot(4, 2, DirtyState::Full, 0) };
        (*session).host::<Hosting>().last_snapshot = Some(OwnedSnapshot::from_snapshot(snapshot));
        let borrowed = cleat_session_snapshot_virtual_placements(session, &mut count);
        assert_eq!(count, 1);
        assert_eq!(*borrowed, virtual_placement_to_ffi(&declarations[0]));
        cleat_session_release_render_update(session, ptr::null_mut());
        assert!(!cleat_session_snapshot_virtual_placements(session, &mut count).is_null());
        cleat_session_release_snapshot(session, ptr::null_mut());
        assert!(cleat_session_snapshot_virtual_placements(session, &mut count).is_null());
        assert!(cleat_session_snapshot_virtual_placements(ptr::null_mut(), &mut count).is_null());
        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

/// The first snapshot `wanted` accepts, taking one after each wake. Observing the others asks
/// for the next wake, which comes at once if more was written since.
#[cfg(all(unix, feature = "ghostty-vt"))]
unsafe fn snapshot_when(
    session: *mut CleatSession,
    wakes: &std::sync::mpsc::Receiver<()>,
    mut wanted: impl FnMut(&CleatSnapshot) -> bool,
) -> CleatSnapshot {
    loop {
        let mut snapshot = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut snapshot));
        if wanted(&snapshot) {
            return snapshot;
        }
        assert!(cleat_session_mark_observed(session, snapshot.render_generation));
        cleat_session_release_snapshot(session, &mut snapshot);
        wakes.recv().expect("the wake callback outlives the session");
    }
}

#[test]
fn observation_generation_advances_until_latest_generation_is_observed() {
    let mut observation = ObservationState::new(24);
    assert_eq!(observation.render_generation, 1);
    assert_eq!(observation.dirty(), DirtyState::Full);

    assert!(observation.mark_observed(1));
    assert_eq!(observation.dirty(), DirtyState::Clean);

    assert!(observation.mark_partial_unknown());
    assert_eq!(observation.render_generation, 2);
    assert_eq!(observation.dirty(), DirtyState::Partial);

    assert!(!observation.mark_partial_unknown());
    assert_eq!(observation.render_generation, 3);
    assert_eq!(observation.dirty(), DirtyState::Partial);

    assert!(observation.mark_observed(2));
    assert_eq!(observation.dirty(), DirtyState::Partial);
    assert!(observation.mark_observed(3));
    assert_eq!(observation.dirty(), DirtyState::Clean);
    assert!(!observation.mark_observed(4));
}

#[test]
fn observation_generation_advances_for_terminal_mode_changes() {
    let mut observation = ObservationState::new(24);
    assert_eq!(observation.render_generation, 1);
    assert!(!observation.sync_terminal_modes(cleat_protocol::vt::TerminalModeState::default()));
    assert_eq!(observation.render_generation, 1);
    assert!(observation.mark_observed(1));
    assert_eq!(observation.dirty(), DirtyState::Clean);

    let modes = cleat_protocol::vt::TerminalModeState {
        mouse_tracking: true,
        mouse_tracking_mode: cleat_protocol::vt::MouseTrackingMode::Any,
        mouse_report_format: cleat_protocol::vt::MouseReportFormat::Sgr,
        mouse_sgr: true,
        ..cleat_protocol::vt::TerminalModeState::default()
    };
    assert!(observation.sync_terminal_modes(modes));
    assert_eq!(observation.render_generation, 2);
    assert_eq!(observation.dirty(), DirtyState::Partial);

    let mut update = TerminalRenderUpdate { dirty: DirtyState::Clean, ..TerminalRenderUpdate::default() };
    observation.annotate_render_update(&mut update);
    assert_eq!(update.render_generation, 2);
    assert_eq!(update.dirty, DirtyState::Partial);
    assert!(update.ops.is_empty());
}

#[test]
fn session_desc_colors_convert_to_terminal_defaults() {
    let colors = CleatSessionColors {
        size: std::mem::size_of::<CleatSessionColors>(),
        has_foreground: true,
        foreground: CleatRgb { r: 1, g: 2, b: 3 },
        has_background: true,
        background: CleatRgb { r: 4, g: 5, b: 6 },
        has_cursor: false,
        cursor: CleatRgb { r: 7, g: 8, b: 9 },
    };
    let converted = session_colors_from_desc(CleatSessionDesc { colors: &colors, ..CleatSessionDesc::default() });

    assert_eq!(converted.default_foreground, Some(Rgb { r: 1, g: 2, b: 3 }));
    assert_eq!(converted.default_background, Some(Rgb { r: 4, g: 5, b: 6 }));
    assert_eq!(converted.default_cursor, None);
}

#[test]
fn undersized_session_colors_are_ignored() {
    let colors =
        CleatSessionColors { size: 0, has_foreground: true, foreground: CleatRgb { r: 1, g: 2, b: 3 }, ..CleatSessionColors::default() };
    let converted = session_colors_from_desc(CleatSessionDesc { colors: &colors, ..CleatSessionDesc::default() });

    assert_eq!(converted, TerminalColors::default());
}

#[test]
fn session_creation_rejects_invalid_attachment_identity() {
    unsafe {
        let provider = cleat_provider_open(&CleatProviderDesc {
            abi_version: CLEAT_PROVIDER_ABI_VERSION,
            requested_features: ProviderFeatures::CELL_SNAPSHOTS.bits(),
            ..CleatProviderDesc::default()
        });
        assert!(!provider.is_null());
        let session = cleat_session_create(provider, &CleatSessionDesc { attachment_kind: u32::MAX, ..CleatSessionDesc::default() });
        assert!(session.is_null());
        cleat_provider_close(provider);
    }
}

#[test]
fn mock_provider_lifecycle_returns_and_releases_snapshot() {
    unsafe {
        let provider = cleat_provider_open(&CleatProviderDesc {
            abi_version: CLEAT_PROVIDER_ABI_VERSION,
            requested_features: ProviderFeatures::CELL_SNAPSHOTS.bits(),
            ..CleatProviderDesc::default()
        });
        assert!(!provider.is_null());
        let session = cleat_session_create(
            provider,
            &CleatSessionDesc { cols: 8, rows: 3, cell_width_px: 10.0, cell_height_px: 20.0, ..CleatSessionDesc::default() },
        );
        assert!(!session.is_null());

        let mut snapshot = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut snapshot));
        assert_eq!(snapshot.cols, 8);
        assert_eq!(snapshot.rows, 3);
        assert_eq!(snapshot.cell_count, 24);
        assert!(!snapshot.cells.is_null());
        let cells = slice::from_raw_parts(snapshot.cells, snapshot.cell_count);
        assert_eq!(slice::from_raw_parts(cells[0].graphemes, cells[0].grapheme_count), &['c' as u32]);

        cleat_session_release_snapshot(session, &mut snapshot);
        assert!(snapshot.cells.is_null());
        assert_eq!(snapshot.cell_count, 0);
        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

#[test]
fn snapshot_requires_release_before_next_snapshot() {
    unsafe {
        let provider = cleat_provider_open(ptr::null());
        let session = cleat_session_create(provider, ptr::null());

        let mut first = CleatSnapshot::default();
        let mut second = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut first));
        assert!(!first.cells.is_null());
        assert!(!cleat_session_snapshot(session, &mut second));
        assert!(second.cells.is_null());

        cleat_session_release_snapshot(session, &mut first);
        assert!(cleat_session_snapshot(session, &mut second));

        cleat_session_release_snapshot(session, &mut second);
        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

#[test]
fn live_viewport_snapshot_and_zero_scrollback_extent_are_exposed() {
    unsafe {
        let provider = cleat_provider_open(ptr::null());
        let session = cleat_session_create(provider, &CleatSessionDesc { cols: 12, rows: 5, ..CleatSessionDesc::default() });

        let mut extent = CleatScrollbackExtent::default();
        assert!(cleat_session_scrollback_extent(session, &mut extent));
        assert_eq!(extent, CleatScrollbackExtent { normal_scrollback_rows: 0, live_rows: 5, alternate_screen: false });

        let mut snapshot = CleatSnapshot::default();
        assert!(cleat_session_viewport_snapshot(session, ptr::null(), &mut snapshot));
        assert_eq!(snapshot.cols, 12);
        assert_eq!(snapshot.rows, 5);
        assert_eq!(snapshot.viewport_kind, CLEAT_VIEWPORT_LIVE_NORMAL);
        assert_eq!(snapshot.scrollback_offset_rows, 0);
        assert_eq!(
            snapshot.scrollbar,
            CleatTerminalScrollbarState {
                viewport_kind: CLEAT_VIEWPORT_LIVE_NORMAL,
                total_rows: 5,
                viewport_rows: 5,
                viewport_top_row: 0,
                at_bottom: true,
            }
        );
        cleat_session_release_snapshot(session, &mut snapshot);

        let request = CleatViewportRequest { kind: CLEAT_VIEWPORT_NORMAL_SCROLLBACK, scrollback_offset_rows: 1 };
        assert!(!cleat_session_viewport_snapshot(session, &request, &mut snapshot));

        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

#[test]
fn scrollbar_state_query_and_viewport_command_outcome_are_exposed() {
    unsafe {
        let provider = cleat_provider_open(ptr::null());
        let session = cleat_session_create(provider, &CleatSessionDesc { cols: 12, rows: 5, ..CleatSessionDesc::default() });

        let mut scrollbar = CleatTerminalScrollbarState::default();
        assert!(cleat_session_scrollbar_state(session, &mut scrollbar));
        assert_eq!(
            scrollbar,
            CleatTerminalScrollbarState {
                viewport_kind: CLEAT_VIEWPORT_LIVE_NORMAL,
                total_rows: 5,
                viewport_rows: 5,
                viewport_top_row: 0,
                at_bottom: true,
            }
        );

        let mut before = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut before));
        let before_generation = before.render_generation;
        cleat_session_release_snapshot(session, &mut before);

        let command = CleatViewportCommand { kind: CLEAT_VIEWPORT_COMMAND_DELTA_ROWS, delta_rows: 0 };
        let mut result = CleatViewportCommandResult::default();
        assert!(cleat_session_scroll_viewport(session, &command, &mut result));
        assert_eq!(result.outcome, CLEAT_VIEWPORT_OUTCOME_NO_OP);

        let mut after = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut after));
        assert_eq!(after.render_generation, before_generation);
        cleat_session_release_snapshot(session, &mut after);

        let bad_command = CleatViewportCommand { kind: u32::MAX, delta_rows: 0 };
        assert!(cleat_session_scroll_viewport(session, &bad_command, &mut result));
        assert_eq!(result.outcome, CLEAT_VIEWPORT_OUTCOME_UNSUPPORTED);

        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

#[test]
fn mock_provider_dirty_tracks_input_and_snapshot() {
    unsafe {
        let wake_count = AtomicUsize::new(0);
        let provider = cleat_provider_open(ptr::null());
        cleat_provider_set_wake_callback(provider, Some(count_wake), &wake_count as *const AtomicUsize as *mut c_void);
        let session = cleat_session_create(provider, ptr::null());
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Full);

        let mut initial = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut initial));
        assert_eq!(initial.dirty, CleatDirtyState::Full);
        assert_eq!(initial.render_generation, 1);
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Full);
        assert!(cleat_session_mark_observed(session, initial.render_generation));
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Clean);
        cleat_session_release_snapshot(session, &mut initial);

        let event =
            CleatInputEvent { kind: CLEAT_INPUT_KEY, key_kind: CLEAT_KEY_NAMED, key_code: CLEAT_KEY_ENTER, ..CleatInputEvent::default() };
        assert!(cleat_session_send_input(session, &event));
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Partial);
        assert_eq!(wake_count.load(Ordering::SeqCst), 1);

        let mut snapshot = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut snapshot));
        assert_eq!(snapshot.dirty, CleatDirtyState::Partial);
        assert_eq!(snapshot.render_generation, 2);
        assert_eq!(snapshot.dirty_row_count, 1);
        assert_eq!(slice::from_raw_parts(snapshot.dirty_rows, snapshot.dirty_row_count), &[0]);
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Partial);

        cleat_session_release_snapshot(session, &mut snapshot);
        assert!(cleat_session_send_input(session, &event));
        assert_eq!(wake_count.load(Ordering::SeqCst), 1, "dirty-to-dirty input should coalesce wakeups");
        assert!(cleat_session_mark_observed(session, 2));
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Partial, "stale observation must not clear newer dirty state");
        assert_eq!(wake_count.load(Ordering::SeqCst), 2, "stale observation must re-arm the wake");

        let mut later = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut later));
        assert_eq!(later.render_generation, 3);
        cleat_session_release_snapshot(session, &mut later);
        assert!(cleat_session_mark_observed(session, 3));
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Clean);
        assert_eq!(wake_count.load(Ordering::SeqCst), 2, "observing the latest render must not wake");
        assert!(!cleat_session_mark_observed(session, 4), "future observations should be rejected");

        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

#[test]
fn in_process_dirty_queries_do_not_wait_for_actor_replies() {
    let (tx, _rx) = mpsc::channel::<SessionCommand>();
    let observation = Arc::new(ObservationMirror::new());
    observation.store(1, 0, DirtyState::Full);
    let session = in_process(SessionActor::from_parts(tx, observation, None));

    let session_addr = session as usize;
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || unsafe {
        let dirty = cleat_session_dirty(session_addr as *const CleatSession);
        let poll = cleat_session_poll(session_addr as *mut CleatSession);
        let _ = done_tx.send((dirty, poll));
    });
    let result = done_rx.recv_timeout(Duration::from_millis(100)).expect("dirty queries blocked waiting for actor replies");
    assert_eq!(result, (CleatDirtyState::Full, CleatDirtyState::Full));

    unsafe {
        cleat_session_destroy(session);
    }
}

#[test]
fn in_process_clipboard_polls_do_not_wait_for_actor_replies() {
    // The receiver is held but never serviced: a request to the actor
    // would block until the reply deadline.
    let (tx, _rx) = mpsc::channel::<SessionCommand>();
    let session = in_process(SessionActor::from_parts(tx, Arc::new(ObservationMirror::new()), None));

    let session_addr = session as usize;
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || unsafe {
        let session = session_addr as *mut CleatSession;
        let event = cleat_session_acquire_clipboard_event(session);
        let dropped = cleat_session_clipboard_dropped(session);
        let supported = cleat_session_clipboard_supported(session);
        let _ = done_tx.send((event.is_null(), dropped, supported));
    });
    let result = done_rx.recv_timeout(Duration::from_millis(100)).expect("clipboard polls blocked waiting for actor replies");
    assert_eq!(result, (true, 0, false));

    unsafe {
        cleat_session_destroy(session);
    }
}

#[test]
fn in_process_dirty_queries_read_clean_mirror_state() {
    let (tx, _rx) = mpsc::channel::<SessionCommand>();
    let observation = Arc::new(ObservationMirror::new());
    observation.store(1, 1, DirtyState::Full);
    let session = in_process(SessionActor::from_parts(tx, observation, None));

    unsafe {
        let dirty = cleat_session_dirty(session);
        let poll = cleat_session_poll(session);
        assert_eq!((dirty, poll), (CleatDirtyState::Clean, CleatDirtyState::Clean));

        cleat_session_destroy(session);
    }
}

#[test]
fn in_process_dirty_queries_read_partial_mirror_state() {
    let (tx, _rx) = mpsc::channel::<SessionCommand>();
    let observation = Arc::new(ObservationMirror::new());
    observation.store(2, 1, DirtyState::Partial);
    let session = in_process(SessionActor::from_parts(tx, observation, None));

    unsafe {
        let dirty = cleat_session_dirty(session);
        let poll = cleat_session_poll(session);
        assert_eq!((dirty, poll), (CleatDirtyState::Partial, CleatDirtyState::Partial));

        cleat_session_destroy(session);
    }
}

#[test]
fn mock_provider_render_update_exposes_full_and_row_replace_ops() {
    unsafe {
        let provider = cleat_provider_open(ptr::null());
        let session = cleat_session_create(provider, &CleatSessionDesc { cols: 6, rows: 2, ..CleatSessionDesc::default() });

        let mut initial = CleatRenderUpdate::default();
        assert!(cleat_session_render_update(session, &mut initial));
        assert_eq!(initial.version, CLEAT_RENDER_UPDATE_VERSION);
        assert_eq!(initial.terminal_modes.mouse_tracking_mode, CLEAT_MOUSE_TRACKING_NONE);
        assert_eq!(initial.terminal_modes.mouse_report_format, CLEAT_MOUSE_FORMAT_LEGACY);
        assert_eq!(initial.dirty, CleatDirtyState::Full);
        assert_eq!(initial.op_count, 1);
        let initial_ops = slice::from_raw_parts(initial.ops, initial.op_count);
        assert_eq!(initial_ops[0].kind, CLEAT_RENDER_OP_FULL_VISIBLE_REPLACE);
        assert_eq!(initial_ops[0].row_desc_count, 2);
        assert!(!initial_ops[0].rows.is_null());
        assert_eq!(initial_ops[0].cell_count, 12);
        assert!(cleat_session_mark_observed(session, initial.render_generation));
        cleat_session_release_render_update(session, &mut initial);

        let event =
            CleatInputEvent { kind: CLEAT_INPUT_KEY, key_kind: CLEAT_KEY_NAMED, key_code: CLEAT_KEY_ENTER, ..CleatInputEvent::default() };
        assert!(cleat_session_send_input(session, &event));

        let mut update = CleatRenderUpdate::default();
        assert!(cleat_session_render_update(session, &mut update));
        assert_eq!(update.dirty, CleatDirtyState::Partial);
        assert_eq!(update.op_count, 1);
        let ops = slice::from_raw_parts(update.ops, update.op_count);
        assert_eq!(ops[0].kind, CLEAT_RENDER_OP_ROW_REPLACE);
        assert_eq!(ops[0].first_row, 0);
        assert_eq!(ops[0].row_count, 1);
        assert_eq!(ops[0].col_count, 6);
        assert_eq!(ops[0].row_desc_count, 1);
        let rows = slice::from_raw_parts(ops[0].rows, ops[0].row_desc_count);
        assert_eq!(rows[0].row, 0);
        assert_eq!(rows[0].col_count, 6);
        assert_eq!(rows[0].cell_count, 6);
        assert_eq!(ops[0].cell_count, 6);
        assert!(!ops[0].cells.is_null());
        cleat_session_release_render_update(session, &mut update);
        assert!(update.ops.is_null());
        assert_eq!(update.op_count, 0);

        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

#[test]
fn mock_provider_updates_geometry_without_cell_resize() {
    unsafe {
        let wake_count = AtomicUsize::new(0);
        let provider = cleat_provider_open(ptr::null());
        cleat_provider_set_wake_callback(provider, Some(count_wake), &wake_count as *const AtomicUsize as *mut c_void);
        let session = cleat_session_create(
            provider,
            &CleatSessionDesc { cols: 8, rows: 3, cell_width_px: 10.0, cell_height_px: 20.0, ..CleatSessionDesc::default() },
        );

        let mut initial = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut initial));
        assert_eq!(initial.cols, 8);
        assert_eq!(initial.rows, 3);
        assert_eq!(initial.geometry.cell_width_px, 10.0);
        assert_eq!(initial.geometry.cell_height_px, 20.0);
        assert_eq!(initial.geometry.content_width_px, 80.0);
        assert_eq!(initial.geometry.content_height_px, 60.0);
        let initial_generation = initial.render_generation;
        cleat_session_release_snapshot(session, &mut initial);
        assert!(cleat_session_mark_observed(session, initial_generation));

        let geometry = CleatTerminalGeometry {
            cell_width_px: 12.0,
            cell_height_px: 24.0,
            content_x_px: 5.0,
            content_y_px: 7.0,
            content_width_px: 96.0,
            content_height_px: 72.0,
        };
        assert!(cleat_session_update_geometry(session, &geometry));
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Full);
        assert_eq!(wake_count.load(Ordering::SeqCst), 1);

        let mut snapshot = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut snapshot));
        assert_eq!(snapshot.cols, 8);
        assert_eq!(snapshot.rows, 3);
        assert_eq!(snapshot.render_generation, initial_generation + 1);
        assert_eq!(snapshot.geometry, geometry);

        cleat_session_release_snapshot(session, &mut snapshot);
        assert!(cleat_session_mark_observed(session, initial_generation + 1));
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Clean);
        assert!(cleat_session_update_geometry(session, &geometry));
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Clean);
        assert_eq!(wake_count.load(Ordering::SeqCst), 1);

        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

#[test]
fn ffi_key_actions_reach_the_actor_without_byte_encoding() {
    let (tx, rx) = mpsc::channel::<SessionCommand>();
    let observation = Arc::new(ObservationMirror::new());
    let session = in_process(SessionActor::from_parts(tx, observation, None));
    let worker = std::thread::spawn(move || {
        let mut received = Vec::new();
        for _ in 0..3 {
            match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
                SessionCommand::Key { source, event, reply } => {
                    assert_eq!(source, 0);
                    received.push(*event);
                    reply.send(Ok(1)).unwrap();
                }
                _ => panic!("key was converted to a different actor operation"),
            }
        }
        received
    });
    for action in [CLEAT_KEY_ACTION_PRESS, CLEAT_KEY_ACTION_REPEAT, CLEAT_KEY_ACTION_RELEASE] {
        let event = CleatInputEvent {
            kind: CLEAT_INPUT_KEY,
            key_kind: CLEAT_KEY_UNICODE_SCALAR,
            key_code: 'z' as u32,
            key_action: action,
            modifiers: CLEAT_MOD_SHIFT,
            consumed_modifiers: CLEAT_MOD_SHIFT,
            generated_text: b"Z".as_ptr(),
            generated_text_len: 1,
            physical_key: b"KeyW".as_ptr(),
            physical_key_len: 4,
            platform_keycode: 123,
            ..Default::default()
        };
        let mut result = CleatInputResult::default();
        assert!(unsafe { cleat_session_send_input_ex(session, &event, &mut result) });
        assert_eq!(result.count, 1);
    }
    let received = worker.join().unwrap();
    let actions: Vec<_> = received.iter().map(|key| key.action).collect();
    assert_eq!(actions, [TerminalKeyAction::Press, TerminalKeyAction::Repeat, TerminalKeyAction::Release]);
    for key in received {
        assert_eq!(key.physical_key.as_deref(), Some("KeyW"));
        assert_eq!(key.generated_text.as_deref(), Some("Z"));
        assert_eq!(key.consumed_modifiers, TerminalModifiers::SHIFT);
    }
    unsafe { cleat_session_destroy(session) };
}

#[test]
fn send_input_reports_single_and_batch_sequence_ranges() {
    unsafe {
        let provider = cleat_provider_open(ptr::null());
        let session = cleat_session_create(provider, ptr::null());
        let event =
            CleatInputEvent { kind: CLEAT_INPUT_KEY, key_kind: CLEAT_KEY_NAMED, key_code: CLEAT_KEY_ENTER, ..CleatInputEvent::default() };

        let mut single = CleatInputResult::default();
        assert!(cleat_session_send_input_ex(session, &event, &mut single));
        assert_eq!(single, CleatInputResult { first_sequence: 1, count: 1 });

        let events = [event, event, CleatInputEvent { key_action: CLEAT_KEY_ACTION_RELEASE, ..event }];
        let mut batch = CleatInputResult::default();
        assert!(cleat_session_send_input_batch(session, events.as_ptr(), events.len(), &mut batch));
        assert_eq!(batch, CleatInputResult { first_sequence: 2, count: 2 });

        let mut empty = CleatInputResult::default();
        assert!(cleat_session_send_input_batch(session, ptr::null(), 0, &mut empty));
        assert_eq!(empty, CleatInputResult { first_sequence: 4, count: 0 });

        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

#[test]
fn mouse_events_are_semantic_and_do_not_emit_bytes_without_mouse_mode() {
    let event = CleatInputEvent {
        kind: CLEAT_INPUT_MOUSE,
        modifiers: CLEAT_MOD_SHIFT,
        mouse_kind: CLEAT_MOUSE_WHEEL,
        mouse_button: CLEAT_MOUSE_BUTTON_NONE,
        mouse_buttons: CLEAT_MOUSE_BUTTON_FLAG_LEFT,
        cell_col: 7,
        cell_row: 3,
        x_px: 70.5,
        y_px: 31.25,
        wheel_delta_y: -1.0,
        ..CleatInputEvent::default()
    };

    unsafe {
        let provider = cleat_provider_open(ptr::null());
        let session = cleat_session_create(provider, ptr::null());
        let mut result = CleatInputResult::default();
        assert!(cleat_session_send_input_ex(session, &event, &mut result));
        assert_eq!(result, CleatInputResult { first_sequence: 1, count: 0 });
        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

#[test]
fn no_byte_input_events_do_not_consume_sequence_numbers() {
    unsafe {
        let provider = cleat_provider_open(ptr::null());
        let session = cleat_session_create(provider, ptr::null());

        let release = CleatInputEvent {
            kind: CLEAT_INPUT_KEY,
            key_kind: CLEAT_KEY_NAMED,
            key_code: CLEAT_KEY_ENTER,
            key_action: CLEAT_KEY_ACTION_RELEASE,
            ..CleatInputEvent::default()
        };
        let mut release_result = CleatInputResult::default();
        assert!(cleat_session_send_input_ex(session, &release, &mut release_result));
        assert_eq!(release_result, CleatInputResult { first_sequence: 1, count: 0 });

        let press =
            CleatInputEvent { kind: CLEAT_INPUT_KEY, key_kind: CLEAT_KEY_NAMED, key_code: CLEAT_KEY_ENTER, ..CleatInputEvent::default() };
        let mut press_result = CleatInputResult::default();
        assert!(cleat_session_send_input_ex(session, &press, &mut press_result));
        assert_eq!(press_result, CleatInputResult { first_sequence: 1, count: 1 });

        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

#[test]
fn mock_provider_paste_is_semantic_input_and_consumes_sequence_number() {
    let text = b"hello";
    let paste = CleatInputEvent { kind: CLEAT_INPUT_PASTE, text: text.as_ptr(), text_len: text.len(), ..CleatInputEvent::default() };

    unsafe {
        let provider = cleat_provider_open(ptr::null());
        let session = cleat_session_create(provider, ptr::null());
        let mut result = CleatInputResult::default();
        assert!(cleat_session_send_input_ex(session, &paste, &mut result));
        assert_eq!(result, CleatInputResult { first_sequence: 1, count: 1 });
        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

// A snapshot is one instant of the session (#5109): its scrollbar counts exactly the rows its
// cells come from, however fast output arrives. The top row of a three-row screen is always a
// finished line, so the number on it says how many rows there are.
#[cfg(all(unix, feature = "ghostty-vt"))]
#[test]
fn in_process_snapshot_scrollbar_belongs_to_its_cells() {
    // Few enough that the engine keeps every row.
    const LINES: u64 = 1000;
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().to_string_lossy();
    let command = format!("i=0; while [ $i -lt {LINES} ]; do echo $i; i=$((i+1)); done; exec cat");

    unsafe {
        let (wake, wakes) = std::sync::mpsc::channel::<()>();
        let provider = cleat_provider_open(&CleatProviderDesc {
            abi_version: CLEAT_PROVIDER_ABI_VERSION,
            requested_features: ProviderFeatures::CELL_SNAPSHOTS.bits(),
            backend: CLEAT_PROVIDER_BACKEND_IN_PROCESS,
            runtime_root: root.as_ptr(),
            runtime_root_len: root.len(),
            ..CleatProviderDesc::default()
        });
        assert!(!provider.is_null());
        cleat_provider_set_wake_callback(provider, Some(send_wake), &wake as *const _ as *mut c_void);
        let session = cleat_session_create(
            provider,
            &CleatSessionDesc {
                cols: 20,
                rows: 3,
                vt_engine: CLEAT_PROVIDER_VT_GHOSTTY,
                command: command.as_ptr(),
                command_len: command.len(),
                ..CleatSessionDesc::default()
            },
        );
        assert!(!session.is_null());

        let mut last = snapshot_when(session, &wakes, |snapshot| {
            let top: String = slice::from_raw_parts(snapshot.cells, snapshot.cols as usize)
                .iter()
                .filter(|cell| cell.grapheme_count > 0)
                .filter_map(|cell| char::from_u32(*cell.graphemes))
                .collect();
            let total_rows = snapshot.scrollbar.total_rows;
            if total_rows > 3 {
                assert_eq!(top.trim().parse::<u64>().map(|line| line + 3), Ok(total_rows), "the scrollbar is newer than the cells");
            }
            total_rows > LINES
        });
        cleat_session_release_snapshot(session, &mut last);

        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

#[cfg(all(unix, feature = "ghostty-vt"))]
#[test]
fn in_process_viewport_move_advances_generation_and_reports_scrollback() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().to_string_lossy();
    let command = b"cat";

    unsafe {
        let (wake, wakes) = std::sync::mpsc::channel::<()>();
        let provider = cleat_provider_open(&CleatProviderDesc {
            abi_version: CLEAT_PROVIDER_ABI_VERSION,
            requested_features: ProviderFeatures::CELL_SNAPSHOTS.bits(),
            backend: CLEAT_PROVIDER_BACKEND_IN_PROCESS,
            runtime_root: root.as_ptr(),
            runtime_root_len: root.len(),
            ..CleatProviderDesc::default()
        });
        assert!(!provider.is_null());
        cleat_provider_set_wake_callback(provider, Some(send_wake), &wake as *const _ as *mut c_void);

        let session = cleat_session_create(
            provider,
            &CleatSessionDesc {
                cols: 20,
                rows: 3,
                vt_engine: CLEAT_PROVIDER_VT_GHOSTTY,
                command: command.as_ptr(),
                command_len: command.len(),
                ..CleatSessionDesc::default()
            },
        );
        assert!(!session.is_null());

        let mut initial = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut initial));
        assert!(cleat_session_mark_observed(session, initial.render_generation));
        cleat_session_release_snapshot(session, &mut initial);

        let input = b"line 0\nline 1\nline 2\nline 3\nline 4\nline 5\nline 6\nline 7\n";
        assert!(cleat_session_write_bytes(session, input.as_ptr(), input.len()));

        // The terminal's echo and cat's own copy, then the empty row the cursor is on: past
        // this snapshot nothing more is written, so observing it leaves the session clean.
        let rows = 2 * input.iter().filter(|byte| **byte == b'\n').count() as u64 + 1;
        let mut bottom = snapshot_when(session, &wakes, |snapshot| snapshot.scrollbar.total_rows == rows);
        assert_eq!(bottom.scrollbar.viewport_kind, CLEAT_VIEWPORT_LIVE_NORMAL);
        assert!(bottom.scrollbar.at_bottom);
        let bottom_generation = bottom.render_generation;
        assert!(cleat_session_mark_observed(session, bottom_generation));
        cleat_session_release_snapshot(session, &mut bottom);
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Clean);
        while wakes.try_recv().is_ok() {}

        let command = CleatViewportCommand { kind: CLEAT_VIEWPORT_COMMAND_DELTA_ROWS, delta_rows: -2 };
        let mut result = CleatViewportCommandResult::default();
        assert!(cleat_session_scroll_viewport(session, &command, &mut result));
        assert_eq!(result.outcome, CLEAT_VIEWPORT_OUTCOME_MOVED);
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Full);
        assert_eq!(wakes.try_iter().count(), 1);

        let mut scrolled = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut scrolled));
        assert!(scrolled.render_generation > bottom_generation);
        assert_eq!(scrolled.viewport_kind, CLEAT_VIEWPORT_NORMAL_SCROLLBACK);
        assert_eq!(scrolled.scrollbar.viewport_kind, CLEAT_VIEWPORT_NORMAL_SCROLLBACK);
        assert!(!scrolled.scrollbar.at_bottom);
        let scrolled_generation = scrolled.render_generation;
        assert!(cleat_session_mark_observed(session, scrolled_generation));
        cleat_session_release_snapshot(session, &mut scrolled);
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Clean);

        let wheel = CleatInputEvent {
            kind: CLEAT_INPUT_MOUSE,
            mouse_kind: CLEAT_MOUSE_WHEEL,
            mouse_button: CLEAT_MOUSE_BUTTON_NONE,
            wheel_delta_y: -2.0,
            ..CleatInputEvent::default()
        };
        let mut input_result = CleatInputResult::default();
        assert!(cleat_session_send_input_ex(session, &wheel, &mut input_result));
        assert_eq!(input_result, CleatInputResult { first_sequence: 1, count: 0 });
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Full);
        assert_eq!(wakes.try_iter().count(), 1);

        let mut wheel_snapshot = CleatSnapshot::default();
        assert!(cleat_session_snapshot(session, &mut wheel_snapshot));
        assert!(wheel_snapshot.render_generation > scrolled_generation);
        assert_eq!(wheel_snapshot.viewport_kind, CLEAT_VIEWPORT_LIVE_NORMAL);
        assert!(wheel_snapshot.scrollbar.at_bottom);
        cleat_session_release_snapshot(session, &mut wheel_snapshot);

        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

#[cfg(unix)]
#[test]
fn in_process_provider_creates_runtime_session_and_accepts_raw_input() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().to_string_lossy();
    let command = b"cat";

    unsafe {
        let provider = cleat_provider_open(&CleatProviderDesc {
            abi_version: CLEAT_PROVIDER_ABI_VERSION,
            requested_features: ProviderFeatures::CELL_SNAPSHOTS.bits(),
            backend: CLEAT_PROVIDER_BACKEND_IN_PROCESS,
            runtime_root: root.as_ptr(),
            runtime_root_len: root.len(),
            ..CleatProviderDesc::default()
        });
        assert!(!provider.is_null());

        let session = cleat_session_create(
            provider,
            &CleatSessionDesc {
                cols: 80,
                rows: 24,
                vt_engine: CLEAT_PROVIDER_VT_PASSTHROUGH,
                command: command.as_ptr(),
                command_len: command.len(),
                ..CleatSessionDesc::default()
            },
        );
        assert!(!session.is_null());
        assert!(cleat_session_mark_observed(session, 1));
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Clean);
        assert!(cleat_session_write_bytes(session, b"hello\n".as_ptr(), b"hello\n".len()));

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while cleat_session_dirty(session) == CleatDirtyState::Clean && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(cleat_session_dirty(session), CleatDirtyState::Partial);

        cleat_session_destroy(session);
        cleat_provider_close(provider);
    }
}

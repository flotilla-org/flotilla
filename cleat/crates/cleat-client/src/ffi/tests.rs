//! What the C interface asks of a host, told by one that only takes notes.
//! `cleat`'s `both_hosts` tests have hosts that answer.
use std::{
    ptr,
    sync::{Arc, Mutex},
};

use cleat_protocol::{
    message::{ClientMessage, DaemonMessage},
    packet::{ChannelRole, DirectorySnapshot, RoleState, SizeVote, DEFAULT_VIEW},
    provider::{TerminalInputEvent, TerminalKeyAction, TerminalModifiers, TerminalMouseEventKind},
};

use super::*;
use crate::{connection::Connection, transport::Host};

#[derive(Default)]
struct Notes(Mutex<Vec<ClientMessage>>);

impl Host for Notes {
    fn kind(&self) -> &'static str {
        "notes"
    }

    fn send(&self, message: ClientMessage) {
        self.0.lock().unwrap().push(message);
    }

    fn close(&self) {}
}

fn controlling() -> RoleState {
    RoleState {
        clipboard_writes: false,
        role: ChannelRole::Controller,
        controller: None,
        denial_reason: None,
        participants: Vec::new(),
        exclusive: None,
        fixed_size: None,
        size_vote: Default::default(),
        limited: false,
    }
}

struct Fixture {
    host: Arc<Notes>,
    provider: *mut CleatProvider,
    session: *mut CleatSession,
}

impl Fixture {
    /// A session whose default view may send input.
    fn controlling() -> Self {
        let host = Arc::new(Notes::default());
        let wake = Wake::default();
        let directory = DirectorySnapshot { daemon: None, sessions: Vec::new() };
        let connection = Connection::join(Arc::clone(&host) as Arc<dyn Host>, directory, wake.callback());
        let provider = Box::into_raw(Box::new(CleatProvider::new(Arc::clone(&connection), wake, None)));
        let desc = CleatAttachDesc { id: b"noted".as_ptr(), id_len: 5, cols: 8, rows: 3, ..Default::default() };
        let session = unsafe { cleat_session_attach(provider, &desc) };
        assert!(!session.is_null());
        let fixture = Self { host, provider, session };
        fixture.grant(controlling());
        fixture.host.0.lock().unwrap().clear();
        fixture
    }

    fn grant(&self, state: RoleState) {
        let channel = unsafe { &*self.session }.attached().channel();
        unsafe { &*self.provider }.connection().deliver([DaemonMessage::Role { channel, view: DEFAULT_VIEW, state }]);
    }

    fn send(&self, event: &CleatInputEvent) -> CleatInputResult {
        let mut result = CleatInputResult::default();
        assert!(unsafe { cleat_session_send_input_ex(self.session, event, &mut result) });
        result
    }

    fn input(&self) -> Vec<TerminalInputEvent> {
        let messages = std::mem::take(&mut *self.host.0.lock().unwrap());
        messages
            .into_iter()
            .map(|message| match message {
                ClientMessage::Input { event, .. } => event,
                other => panic!("input was sent as {other:?}"),
            })
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe {
            cleat_session_destroy(self.session);
            cleat_provider_close(self.provider);
        }
    }
}

const ENTER: CleatInputEvent =
    CleatInputEvent { kind: CLEAT_INPUT_KEY, key_kind: CLEAT_KEY_NAMED, key_code: CLEAT_KEY_ENTER, ..no_input() };

const fn no_input() -> CleatInputEvent {
    // Every field is a number or a pointer.
    unsafe { std::mem::zeroed() }
}

// A host gets the key itself, not what it would be on some terminal: only the
// terminal knows which encoding its program asked for.
#[test]
fn key_actions_reach_the_host_without_byte_encoding() {
    let fixture = Fixture::controlling();
    for action in [CLEAT_KEY_ACTION_PRESS, CLEAT_KEY_ACTION_REPEAT, CLEAT_KEY_ACTION_RELEASE] {
        fixture.send(&CleatInputEvent {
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
        });
    }
    let keys: Vec<_> = fixture
        .input()
        .into_iter()
        .map(|event| match event {
            TerminalInputEvent::Key(key) => key,
            other => panic!("a key was sent as {other:?}"),
        })
        .collect();
    let actions: Vec<_> = keys.iter().map(|key| key.action).collect();
    assert_eq!(actions, [TerminalKeyAction::Press, TerminalKeyAction::Repeat, TerminalKeyAction::Release]);
    for key in keys {
        assert_eq!(key.physical_key.as_deref(), Some("KeyW"));
        assert_eq!(key.generated_text.as_deref(), Some("Z"));
        assert_eq!(key.consumed_modifiers, TerminalModifiers::SHIFT);
    }
}

// Every event that was sent has a number, in the order sent.
#[test]
fn sequence_numbers_count_the_events_sent() {
    let fixture = Fixture::controlling();
    let release = CleatInputEvent { key_action: CLEAT_KEY_ACTION_RELEASE, ..ENTER };
    let wheel = CleatInputEvent {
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
        ..Default::default()
    };
    let paste = CleatInputEvent { kind: CLEAT_INPUT_PASTE, text: b"hello".as_ptr(), text_len: 5, ..Default::default() };
    assert_eq!(fixture.send(&release), CleatInputResult { first_sequence: 1, count: 1 });
    assert_eq!(fixture.send(&wheel), CleatInputResult { first_sequence: 2, count: 1 });
    assert_eq!(fixture.send(&ENTER), CleatInputResult { first_sequence: 3, count: 1 });
    assert_eq!(fixture.send(&paste), CleatInputResult { first_sequence: 4, count: 1 });

    let events = [ENTER, ENTER, release];
    let mut batch = CleatInputResult::default();
    assert!(unsafe { cleat_session_send_input_batch(fixture.session, events.as_ptr(), events.len(), &mut batch) });
    assert_eq!(batch, CleatInputResult { first_sequence: 5, count: 3 });
    assert!(unsafe { cleat_session_send_input_batch(fixture.session, ptr::null(), 0, &mut batch) });
    assert_eq!(batch, CleatInputResult { first_sequence: 8, count: 0 });

    let sent = fixture.input();
    assert_eq!(sent.len(), 7);
    assert!(matches!(&sent[1], TerminalInputEvent::Mouse(mouse) if mouse.kind == TerminalMouseEventKind::Wheel && mouse.cell_col == 7));
    assert!(matches!(&sent[3], TerminalInputEvent::Paste(paste) if paste.text == "hello"));
}

// A host in this process answers from another thread; polling must not wait
// for it.
#[test]
fn polls_do_not_ask_the_host() {
    let fixture = Fixture::controlling();
    unsafe {
        assert_eq!(cleat_session_poll(fixture.session), CleatDirtyState::Clean);
        assert!(cleat_session_acquire_clipboard_event(fixture.session).is_null());
        assert_eq!(cleat_session_clipboard_dropped(fixture.session), 0);
        assert!(!cleat_session_clipboard_supported(fixture.session));
        assert_eq!(cleat_session_connection_state(fixture.session), CLEAT_SESSION_CONNECTING);
    }
    assert!(fixture.host.0.lock().unwrap().is_empty());
}

// What a provider's sessions knew of a host that is gone is not shown as true.
#[test]
fn a_host_that_ends_leaves_its_sessions_disconnected() {
    let fixture = Fixture::controlling();
    unsafe { &*fixture.provider }.connection().lost("it broke");
    unsafe {
        assert_eq!(cleat_session_role(fixture.session), CLEAT_ROLE_UNKNOWN);
        assert_eq!(cleat_session_connection_state(fixture.session), CLEAT_SESSION_DISCONNECTED);
        assert!(!cleat_session_write_bytes(fixture.session, b"x".as_ptr(), 1));
    }
    assert!(fixture.host.0.lock().unwrap().is_empty());
}

#[test]
fn a_typist_drives_without_a_say_in_the_size() {
    let fixture = Fixture::controlling();
    unsafe {
        assert_eq!(cleat_session_size_vote(fixture.session), CLEAT_SIZE_VOTE_COUNTED);
        assert!(cleat_session_set_role(fixture.session, CLEAT_ROLE_TYPIST, false));
        assert!(!cleat_session_set_role(fixture.session, CLEAT_ROLE_UNKNOWN, false));
    }
    let asked = std::mem::take(&mut *fixture.host.0.lock().unwrap());
    assert!(matches!(&asked[..], [ClientMessage::Role { request, .. }] if request.role == ChannelRole::Controller && !request.size_vote));

    for (size_vote, limited, code) in [(SizeVote::None, true, CLEAT_SIZE_VOTE_NONE), (SizeVote::Lapsed, false, CLEAT_SIZE_VOTE_LAPSED)] {
        fixture.grant(RoleState { size_vote, limited, ..controlling() });
        unsafe {
            assert_eq!(cleat_session_role(fixture.session), CLEAT_ROLE_CONTROLLER);
            assert_eq!((cleat_session_size_vote(fixture.session), cleat_session_limited(fixture.session)), (code, limited));
        }
    }
}

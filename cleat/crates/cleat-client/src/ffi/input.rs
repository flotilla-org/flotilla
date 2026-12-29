//! Input events from C.
use std::str::Utf8Error;

use cleat_protocol::provider::{
    TerminalFocusEvent, TerminalInputEvent, TerminalKey, TerminalKeyAction, TerminalKeyEvent, TerminalModifiers, TerminalMouseButton,
    TerminalMouseButtons, TerminalMouseEvent, TerminalMouseEventKind, TerminalNamedKey, TerminalPasteEvent, TerminalResizeEvent,
    TerminalTextEvent,
};

use super::{text::read_optional_utf8, types::*};

/// The event to send, or `None` for one that says nothing. Keys, mouse events
/// and pastes keep their structure: how they are encoded depends on the
/// terminal's modes, which the session knows.
///
/// # Safety
/// The event's text pointers must be null or point to as many bytes as it says.
pub(super) unsafe fn input_event(event: &CleatInputEvent) -> Result<Option<TerminalInputEvent>, Utf8Error> {
    match event.kind {
        CLEAT_INPUT_TEXT => read_event_text(event).map(|text| Some(TerminalInputEvent::Text(TerminalTextEvent { text }))),
        CLEAT_INPUT_PASTE => read_event_text(event).map(|text| Some(TerminalInputEvent::Paste(TerminalPasteEvent { text }))),
        CLEAT_INPUT_KEY => key_event(event).map(|key| key.map(TerminalInputEvent::Key)),
        CLEAT_INPUT_MOUSE => Ok(mouse_event(event)),
        CLEAT_INPUT_FOCUS => Ok(Some(TerminalInputEvent::Focus(TerminalFocusEvent { focused: event.focused }))),
        CLEAT_INPUT_RESIZE => Ok(Some(TerminalInputEvent::Resize(TerminalResizeEvent {
            cols: event.cell_col.max(1),
            rows: event.cell_row.max(1),
            cell_width_px: event.x_px,
            cell_height_px: event.y_px,
        }))),
        _ => Ok(None),
    }
}

fn mouse_event(event: &CleatInputEvent) -> Option<TerminalInputEvent> {
    let kind = match event.mouse_kind {
        CLEAT_MOUSE_PRESS => TerminalMouseEventKind::Press,
        CLEAT_MOUSE_RELEASE => TerminalMouseEventKind::Release,
        CLEAT_MOUSE_MOVE => TerminalMouseEventKind::Move,
        CLEAT_MOUSE_WHEEL => TerminalMouseEventKind::Wheel,
        _ => return None,
    };
    let button = match event.mouse_button {
        CLEAT_MOUSE_BUTTON_LEFT => Some(TerminalMouseButton::Left),
        CLEAT_MOUSE_BUTTON_MIDDLE => Some(TerminalMouseButton::Middle),
        CLEAT_MOUSE_BUTTON_RIGHT => Some(TerminalMouseButton::Right),
        CLEAT_MOUSE_BUTTON_BACK => Some(TerminalMouseButton::Back),
        CLEAT_MOUSE_BUTTON_FORWARD => Some(TerminalMouseButton::Forward),
        _ => None,
    };
    Some(TerminalInputEvent::Mouse(TerminalMouseEvent {
        kind,
        button,
        buttons: TerminalMouseButtons::from_bits_truncate(event.mouse_buttons),
        modifiers: TerminalModifiers::from_bits_truncate(event.modifiers),
        cell_col: event.cell_col,
        cell_row: event.cell_row,
        x_px: event.x_px,
        y_px: event.y_px,
        wheel_delta_x: event.wheel_delta_x,
        wheel_delta_y: event.wheel_delta_y,
    }))
}

fn key_event(event: &CleatInputEvent) -> Result<Option<TerminalKeyEvent>, Utf8Error> {
    let key = match event.key_kind {
        CLEAT_KEY_UNICODE_SCALAR if char::from_u32(event.key_code).is_some() => TerminalKey::UnicodeScalar(event.key_code),
        CLEAT_KEY_CODE => TerminalKey::Code(read_event_text(event)?),
        CLEAT_KEY_NAMED => TerminalKey::Named(match event.key_code {
            CLEAT_KEY_ENTER => TerminalNamedKey::Enter,
            CLEAT_KEY_ESCAPE => TerminalNamedKey::Escape,
            CLEAT_KEY_BACKSPACE => TerminalNamedKey::Backspace,
            CLEAT_KEY_TAB => TerminalNamedKey::Tab,
            CLEAT_KEY_DELETE => TerminalNamedKey::Delete,
            CLEAT_KEY_INSERT => TerminalNamedKey::Insert,
            CLEAT_KEY_HOME => TerminalNamedKey::Home,
            CLEAT_KEY_END => TerminalNamedKey::End,
            CLEAT_KEY_PAGE_UP => TerminalNamedKey::PageUp,
            CLEAT_KEY_PAGE_DOWN => TerminalNamedKey::PageDown,
            CLEAT_KEY_ARROW_UP => TerminalNamedKey::ArrowUp,
            CLEAT_KEY_ARROW_DOWN => TerminalNamedKey::ArrowDown,
            CLEAT_KEY_ARROW_LEFT => TerminalNamedKey::ArrowLeft,
            CLEAT_KEY_ARROW_RIGHT => TerminalNamedKey::ArrowRight,
            101..=125 => TerminalNamedKey::Function((event.key_code - CLEAT_KEY_FUNCTION_BASE) as u8),
            _ => return Ok(None),
        }),
        _ => return Ok(None),
    };
    let action = match event.key_action {
        0 | CLEAT_KEY_ACTION_PRESS => TerminalKeyAction::Press,
        CLEAT_KEY_ACTION_REPEAT => TerminalKeyAction::Repeat,
        CLEAT_KEY_ACTION_RELEASE => TerminalKeyAction::Release,
        _ => return Ok(None),
    };
    Ok(Some(TerminalKeyEvent {
        key,
        action,
        physical_key: unsafe { read_optional_utf8(event.physical_key, event.physical_key_len) }?,
        modifiers: TerminalModifiers::from_bits_truncate(event.modifiers),
        consumed_modifiers: TerminalModifiers::from_bits_truncate(event.consumed_modifiers),
        generated_text: unsafe { read_optional_utf8(event.generated_text, event.generated_text_len) }?,
        platform_keycode: event.platform_keycode,
    }))
}

fn read_event_text(event: &CleatInputEvent) -> Result<String, Utf8Error> {
    unsafe { read_optional_utf8(event.text, event.text_len) }.map(Option::unwrap_or_default)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(event: &CleatInputEvent) -> Result<Option<TerminalInputEvent>, Utf8Error> {
        unsafe { input_event(event) }
    }

    #[test]
    fn input_event_maps_ffi_text_named_key_and_mouse_events() {
        let text = b"hello";
        let text_event =
            CleatInputEvent { kind: CLEAT_INPUT_TEXT, text: text.as_ptr(), text_len: text.len(), ..CleatInputEvent::default() };
        assert_eq!(read(&text_event).expect("text input"), Some(TerminalInputEvent::Text(TerminalTextEvent { text: "hello".to_string() })));

        let key_event =
            CleatInputEvent { kind: CLEAT_INPUT_KEY, key_kind: CLEAT_KEY_NAMED, key_code: CLEAT_KEY_ENTER, ..CleatInputEvent::default() };
        let Some(TerminalInputEvent::Key(key)) = read(&key_event).expect("key input") else { panic!("expected a key") };
        assert_eq!(key.key, TerminalKey::Named(TerminalNamedKey::Enter));

        let wheel_event = CleatInputEvent {
            kind: CLEAT_INPUT_MOUSE,
            mouse_kind: CLEAT_MOUSE_WHEEL,
            modifiers: CLEAT_MOD_SHIFT,
            cell_col: 3,
            cell_row: 4,
            wheel_delta_y: -2.5,
            ..CleatInputEvent::default()
        };
        match read(&wheel_event).expect("wheel input") {
            Some(TerminalInputEvent::Mouse(mouse)) => {
                assert_eq!(mouse.kind, TerminalMouseEventKind::Wheel);
                assert_eq!(mouse.modifiers, TerminalModifiers::SHIFT);
                assert_eq!((mouse.cell_col, mouse.cell_row), (3, 4));
                assert_eq!(mouse.wheel_delta_y, -2.5);
            }
            other => panic!("expected mouse event, got {other:?}"),
        }
    }

    #[test]
    fn a_key_keeps_its_layout_text_and_action() {
        for (tag, action) in [
            (CLEAT_KEY_ACTION_PRESS, TerminalKeyAction::Press),
            (CLEAT_KEY_ACTION_REPEAT, TerminalKeyAction::Repeat),
            (CLEAT_KEY_ACTION_RELEASE, TerminalKeyAction::Release),
        ] {
            let event = CleatInputEvent {
                kind: CLEAT_INPUT_KEY,
                key_kind: CLEAT_KEY_UNICODE_SCALAR,
                key_code: 'z' as u32,
                key_action: tag,
                consumed_modifiers: CLEAT_MOD_SHIFT,
                generated_text: b"Z".as_ptr(),
                generated_text_len: 1,
                physical_key: b"KeyW".as_ptr(),
                physical_key_len: 4,
                ..Default::default()
            };
            let Some(TerminalInputEvent::Key(key)) = read(&event).unwrap() else { panic!("expected a key") };
            assert_eq!(key.action, action);
            assert_eq!(key.physical_key.as_deref(), Some("KeyW"));
            assert_eq!(key.generated_text.as_deref(), Some("Z"));
            assert_eq!(key.consumed_modifiers, TerminalModifiers::SHIFT);
        }
    }
}

use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};

use crate::{Key, KeyCode, Mods};

/// A Mac's virtual key codes, as USB ones.
pub(super) fn code(mac: u16) -> KeyCode {
    #[rustfmt::skip]
    const USB: [u8; 128] = [
        0x04, 0x16, 0x07, 0x09, 0x0b, 0x0a, 0x1d, 0x1b, 0x06, 0x19, 0x64, 0x05, 0x14, 0x1a, 0x08, 0x15,
        0x1c, 0x17, 0x1e, 0x1f, 0x20, 0x21, 0x23, 0x22, 0x2e, 0x26, 0x24, 0x2d, 0x25, 0x27, 0x30, 0x12,
        0x18, 0x2f, 0x0c, 0x13, 0x28, 0x0f, 0x0d, 0x34, 0x0e, 0x33, 0x31, 0x36, 0x38, 0x11, 0x10, 0x37,
        0x2b, 0x2c, 0x35, 0x2a, 0x00, 0x29, 0xe7, 0xe3, 0xe1, 0x39, 0xe2, 0xe0, 0xe5, 0xe6, 0xe4, 0x00,
        0x6c, 0x63, 0x00, 0x55, 0x00, 0x57, 0x00, 0x53, 0x00, 0x00, 0x00, 0x54, 0x58, 0x00, 0x56, 0x6d,
        0x6e, 0x67, 0x62, 0x59, 0x5a, 0x5b, 0x5c, 0x5d, 0x5e, 0x5f, 0x6f, 0x60, 0x61, 0x00, 0x00, 0x00,
        0x3e, 0x3f, 0x40, 0x3c, 0x41, 0x42, 0x00, 0x44, 0x00, 0x68, 0x6b, 0x69, 0x00, 0x43, 0x00, 0x45,
        0x00, 0x6a, 0x49, 0x4a, 0x4b, 0x4c, 0x3d, 0x4d, 0x3b, 0x4e, 0x3a, 0x50, 0x4f, 0x51, 0x52, 0x00,
    ];
    KeyCode(USB.get(mac as usize).copied().unwrap_or(0).into())
}

pub(super) fn mods(flags: NSEventModifierFlags) -> Mods {
    let mut mods = Mods::empty();
    mods.set(Mods::CTRL, flags.contains(NSEventModifierFlags::Control));
    mods.set(Mods::SHIFT, flags.contains(NSEventModifierFlags::Shift));
    mods.set(Mods::ALT, flags.contains(NSEventModifierFlags::Option));
    mods.set(Mods::SUPER, flags.contains(NSEventModifierFlags::Command));
    mods
}

/// Only a key press or release has characters; AppKit raises for the rest.
pub(super) fn key(event: &NSEvent, code: KeyCode) -> Key {
    let keys = matches!(event.r#type(), NSEventType::KeyDown | NSEventType::KeyUp);
    let typed = if keys { event.charactersIgnoringModifiers() } else { None };
    Key::meaning(code, &typed.map(|typed| typed.to_string()).unwrap_or_default())
}

/// What a menu item's key is called. Keypad keys have none, as an item can't
/// tell them from the others.
pub(super) fn equivalent(key: Key) -> Option<char> {
    Some(match key {
        Key::Char(c) => c,
        Key::F(n @ 1..=35) => char::from_u32(0xf703 + u32::from(n))?,
        Key::Enter => '\r',
        Key::Escape => '\u{1b}',
        Key::Backspace => '\u{8}',
        Key::Delete => '\u{7f}',
        Key::Tab => '\t',
        Key::Up => '\u{f700}',
        Key::Down => '\u{f701}',
        Key::Left => '\u{f702}',
        Key::Right => '\u{f703}',
        Key::Home => '\u{f729}',
        Key::End => '\u{f72b}',
        Key::PageUp => '\u{f72c}',
        Key::PageDown => '\u{f72d}',
        _ => return None,
    })
}

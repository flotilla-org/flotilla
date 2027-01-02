//! Between the header's numbers and rigging-window's types.
use std::borrow::Cow;

use rigging_window::{Button, Chrome, Cursor, Key, MenuItem, Mods, Phase, Rect};

use crate::host;

pub fn phase(phase: Phase) -> u8 {
    match phase {
        Phase::Hover => 0,
        Phase::Begin => 1,
        Phase::Move => 2,
        Phase::End => 3,
        Phase::Cancel => 4,
    }
}

pub fn button(button: Button) -> u8 {
    match button {
        Button::None => 0,
        Button::Left => 1,
        Button::Right => 2,
        Button::Middle | Button::Other(_) => 3,
    }
}

pub fn mods(bits: u32) -> Mods {
    Mods::from_bits_truncate(bits as u8)
}

pub fn cursor(number: u32) -> Cursor {
    use Cursor::*;
    [Arrow, Text, LeftRight, UpDown, DownRight, UpRight, Move, Hand, No].get(number as usize).copied().unwrap_or_default()
}

#[repr(C)]
pub struct ChromeC {
    bar: f32,
    controls: *const host::Rect,
    control_count: usize,
    system_buttons: u32,
}

/// # Safety
/// `own`'s controls are there. None: the system's.
pub unsafe fn chrome<'a>(own: Option<&ChromeC>, room: &'a mut Vec<Rect>) -> Chrome<'a> {
    let Some(own) = own else { return Chrome::System };
    room.extend(crate::list(own.controls, own.control_count).iter().map(Rect::from));
    Chrome::Own { bar: own.bar, edge: 0.0, controls: room, system_buttons: own.system_buttons != 0 }
}

#[repr(C)]
pub struct MenuItemC {
    pub title: host::Text,
    level: u32,
    command: u32,
    shortcut: u32,
    mods: u32,
    disabled: u32,
}

pub fn menu<'a>(items: &[MenuItemC], titles: &'a [Cow<'a, str>]) -> Vec<MenuItem<'a>> {
    let item = |(item, title): (&MenuItemC, &'a Cow<'a, str>)| MenuItem {
        key: key(item.shortcut).map(|key| (key, mods(item.mods))),
        enabled: item.disabled == 0,
        ..MenuItem::new(item.level as u8, title, item.command)
    };
    items.iter().zip(titles).map(item).collect()
}

/// The key AppKit's character for it in a menu stands for.
pub fn key(shortcut: u32) -> Option<Key> {
    Some(match char::from_u32(shortcut)? {
        '\0' => return None,
        '\u{8}' => Key::Backspace,
        '\t' => Key::Tab,
        '\r' => Key::Enter,
        '\u{1b}' => Key::Escape,
        '\u{7f}' => Key::Delete,
        '\u{f700}' => Key::Up,
        '\u{f701}' => Key::Down,
        '\u{f702}' => Key::Left,
        '\u{f703}' => Key::Right,
        '\u{f704}'..='\u{f71b}' => Key::F((shortcut - 0xf704) as u8 + 1),
        '\u{f729}' => Key::Home,
        '\u{f72b}' => Key::End,
        '\u{f72c}' => Key::PageUp,
        '\u{f72d}' => Key::PageDown,
        c => Key::Char(c),
    })
}

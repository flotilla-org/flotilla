use bitflags::bitflags;

use crate::{Key, Mods, Rect};

/// How a popup behaves, and what it lies over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// Above its owner only. Stays while the program is inactive.
    Card,
    /// Above other windows. Hides while the program is inactive.
    Menu,
    /// Above menus, and takes no input.
    Tooltip,
}

/// Where a popup is. All of it is within the owner, and may reach past its edges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Popup<'a> {
    pub rect: Rect,
    /// What it belongs to, for a system that places popups itself.
    pub anchor: Rect,
    pub adjust: Adjust,
    /// Where it takes the pointer. Elsewhere a click goes to what is below.
    /// Empty: everywhere.
    pub input: &'a [Rect],
    pub blur: Option<Blur>,
}

bitflags! {
    /// How a system that places popups itself may move one that doesn't fit.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Adjust: u32 {
        const SLIDE_X = 1;
        const SLIDE_Y = 2;
        const FLIP_X = 4;
        const FLIP_Y = 8;
    }
}

/// Blurs what is behind `rect`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Blur {
    pub rect: Rect,
    pub radius: f32,
    pub opacity: f32,
    /// What is drawn over it is dark, for a system that tints its blur.
    pub dark: bool,
}

/// One line of a flat list. An item at the next level down belongs to the one
/// above it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuItem<'a> {
    pub level: u8,
    /// Empty: a line between items.
    pub title: &'a str,
    /// What `What::Menu` brings.
    pub command: u32,
    /// Shown by the item. It works while a menu is open; at other times the
    /// program gets the key press itself.
    pub key: Option<(Key, Mods)>,
    pub enabled: bool,
    pub checked: bool,
}

impl<'a> MenuItem<'a> {
    pub const fn new(level: u8, title: &'a str, command: u32) -> Self {
        Self { level, title, command, key: None, enabled: true, checked: false }
    }

    pub const fn separator(level: u8) -> Self {
        Self::new(level, "", 0)
    }

    pub const fn key(self, key: Key, mods: Mods) -> Self {
        Self { key: Some((key, mods)), ..self }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Board {
    Clipboard,
    /// What was last selected, for a middle click. On a Mac, the one Ghostty
    /// and cmux use.
    Selection,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    Text,
    LeftRight,
    UpDown,
    DownRight,
    UpRight,
    Move,
    Hand,
    No,
}

use std::time::Instant;

use crate::{Key, KeyCode, Mods, Point, WindowId};

/// One turn's events, in the order they happened.
#[derive(Clone, Copy, Debug)]
pub struct Events<'a> {
    pub list: &'a [Event],
    pub(crate) text: &'a str,
}

impl<'a> Events<'a> {
    /// Events of the program's own making, for its tests.
    pub fn new(list: &'a [Event], text: &'a str) -> Self {
        Self { list, text }
    }

    pub fn text(&self, at: &TextRef) -> &'a str {
        &self.text[at.start as usize..at.end as usize]
    }

    pub fn paths(&self, at: &TextRef) -> impl Iterator<Item = &'a str> + use<'a> {
        self.text(at).split('\0').filter(|path| !path.is_empty())
    }
}

/// Text an event carries: `Events::text` has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextRef {
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// A popup's input is its owner's, in the owner's coordinates.
    pub window: Option<WindowId>,
    pub at: Instant,
    pub what: What,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    /// Modifier keys send these too. `mods` is what is held after it.
    Key {
        code: KeyCode,
        key: Key,
        down: bool,
        repeat: bool,
        mods: Mods,
    },
    /// Typed while the window has no text input, by the key pressed before it.
    Text {
        text: TextRef,
        code: KeyCode,
        mods: Mods,
    },
    Pointer(Pointer),
    /// How far the content should move. A wheel's clicks are whole lines, and
    /// not `precise`. `coasting` is after the fingers have left.
    Scroll {
        at: Point,
        dx: f32,
        dy: f32,
        precise: bool,
        coasting: bool,
        phase: Phase,
        mods: Mods,
    },
    /// `by` is how much it grew: 0.1 is a tenth bigger.
    Magnify {
        at: Point,
        by: f32,
        phase: Phase,
        mods: Mods,
    },

    /// The system made a window. It is hidden until the program shows it.
    Opened,
    /// Read `Wm::window` again.
    Changed,
    /// The frame asked for: what is drawn now shows at `show_at`.
    Frame {
        show_at: Instant,
    },
    /// The user wants it closed. It stays until the program closes it.
    CloseAsked,
    /// The system took the window away.
    Closed,
    PopupDismissed,
    /// The system wrote in the window's text input, or moved its selection.
    Edited,
    /// The user put the keyboard away. It comes back once `App::text` has
    /// answered None, or with another input.
    TextEnded,
    /// `Events::paths` has them.
    FilesDropped {
        at: Point,
        paths: TextRef,
    },

    /// The menu bar or a text menu opened. Its command, if any, follows.
    MenuOpened,
    Menu {
        command: u32,
    },
    /// The window is no longer the one in use: stop what moves. It may still
    /// be seen.
    Pause,
    Resume,
    LowMemory,
    SettingsChanged,
    /// The user or the system wants the program to end. A logout waits until
    /// it has.
    QuitAsked,
    /// Every wake since the last turn, together.
    Woken {
        bits: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointer {
    /// Names a finger or pen while it is down. The mouse is 0.
    pub id: u32,
    pub kind: PointerKind,
    pub phase: Phase,
    pub at: Point,
    pub button: Button,
    /// 2 for the second press of a double click.
    pub clicks: u8,
    pub mods: Mods,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PointerKind {
    Mouse,
    Finger,
    /// `pressure` is 0 to 1. The angles are in radians.
    Pen {
        pressure: f32,
        altitude: f32,
        azimuth: f32,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// Over the window, not pressed.
    Hover,
    Begin,
    #[default]
    Move,
    End,
    /// The system took it back: undo what it began.
    Cancel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Button {
    #[default]
    None,
    Left,
    Right,
    Middle,
    Other(u8),
}

impl Button {
    pub(crate) fn bit(self) -> u32 {
        match self {
            Button::None => 0,
            Button::Left => 1,
            Button::Right => 2,
            Button::Middle => 4,
            Button::Other(n) => 1u32.checked_shl(n as u32).unwrap_or(0),
        }
    }
}

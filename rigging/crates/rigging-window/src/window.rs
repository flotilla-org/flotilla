use std::time::Duration;

use crate::event::Button;
use crate::key::KeySet;
use crate::{Insets, KeyCode, Mods, Point, Rect, Size};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowId(pub(crate) u32);

impl WindowId {
    /// For a C caller to hold. Never 0.
    pub fn number(self) -> u32 {
        self.0
    }

    pub fn from_number(number: u32) -> Option<Self> {
        (number != 0).then_some(Self(number))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MonitorId(pub u32);

/// What is so of a window. It is read before each turn, and stays as it is
/// during one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Window {
    /// Of what is drawn in. Its pixels are `size * scale`.
    pub size: Size,
    pub scale: f32,
    /// What a notch, a home bar or rounded corners cover.
    pub safe: Insets,
    /// How far up from the bottom the on-screen keyboard reaches.
    pub keyboard: f32,
    /// With its frame, on the desktop: from the top left of the primary
    /// monitor. A popup's is within its owner. None where the system doesn't
    /// say.
    pub place: Option<Rect>,
    pub monitor: Option<MonitorId>,
    /// A Mac's window can be both.
    pub maximized: bool,
    pub fullscreen: bool,
    pub minimized: bool,
    /// Has the keyboard.
    pub focused: bool,
    /// Has been put on screen.
    pub shown: bool,
    /// Some part of it may be seen.
    pub visible: bool,
    /// The user is dragging an edge.
    pub resizing: bool,
    pub refresh_hz: f32,
    /// 0 where the corners are square or the system doesn't say.
    pub corner_radius: f32,
    /// The system's close, minimize and zoom buttons, where they lie over
    /// what is drawn.
    pub controls: Option<Rect>,
}

#[derive(Clone, Copy, Debug)]
pub struct WindowSpec<'a> {
    pub title: &'a str,
    pub size: Size,
    pub least: Size,
    /// Its top left, with the frame. None: the middle of the screen.
    pub place: Option<Point>,
    pub resizable: bool,
    pub chrome: Chrome<'a>,
}

impl Default for WindowSpec<'_> {
    fn default() -> Self {
        Self { title: "", size: Size::new(800.0, 600.0), least: Size::default(), place: None, resizable: true, chrome: Chrome::System }
    }
}

/// Who draws the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Chrome<'a> {
    System,
    /// No frame at all.
    None,
    /// The program draws it, to the window's edges.
    Own {
        /// A press this far from the top moves the window, except on
        /// `controls`, which are the program's.
        bar: f32,
        /// A press this near an edge resizes it, where the system doesn't see
        /// to that itself.
        edge: f32,
        controls: &'a [Rect],
        /// Whether the system still draws its close, minimize and zoom
        /// buttons, if it can (`Window::controls`).
        system_buttons: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change<'a> {
    Shown(bool),
    /// Brings it forward, with the keyboard.
    Focus,
    Title(&'a str),
    Maximized(bool),
    Fullscreen(bool),
    Minimized(bool),
    /// Of what is drawn in. The top left stays.
    Size(Size),
    /// The top left, with the frame.
    Place(Point),
    /// To the middle of it.
    Monitor(MonitorId),
    Chrome(Chrome<'a>),
}

/// The platform has no such thing. Nothing was done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unsupported;

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not supported on this platform")
    }
}

impl std::error::Error for Unsupported {}

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub id: MonitorId,
    pub name: String,
    /// On the desktop, as `Window::place`.
    pub rect: Rect,
    /// Without the menu bar and the Dock.
    pub usable: Rect,
    pub scale: f32,
    pub primary: bool,
}

/// What is held down, after the turn's events.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Input {
    pub mods: Mods,
    pub(crate) keys: KeySet,
    pub(crate) buttons: u32,
}

impl Input {
    pub fn key(&self, code: KeyCode) -> bool {
        self.keys.contains(code)
    }

    pub fn button(&self, button: Button) -> bool {
        self.buttons & button.bit() != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub double_click: Duration,
    pub caret_blink: Duration,
    pub scroll_bars_always: bool,
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            double_click: Duration::from_millis(500),
            caret_blink: Duration::from_millis(500),
            scroll_bars_always: false,
            reduce_motion: false,
            reduce_transparency: false,
            increase_contrast: false,
        }
    }
}

/// How far up a window an on-screen keyboard reaches. One that floats, or is
/// split off to a side, lies over it instead and covers no strip.
#[cfg_attr(not(any(test, target_os = "ios")), allow(dead_code))]
pub(crate) fn covered(size: Size, keyboard: Rect) -> f32 {
    let slack = 1.0;
    let wide = keyboard.x <= slack && keyboard.right() >= size.width - slack;
    let low = keyboard.bottom() >= size.height - slack;
    if wide && low && !keyboard.is_empty() { (size.height - keyboard.y).clamp(0.0, size.height) } else { 0.0 }
}

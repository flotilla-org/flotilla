#![doc = include_str!("../README.md")]
// The shared rules are here on every platform, whether or not it has a layer.
#![cfg_attr(not(any(target_os = "macos", target_os = "ios")), allow(dead_code))]
mod app;
mod core;
mod event;
mod geom;
mod key;
mod platform;
mod popup;
mod surface;
mod text;
mod wake;
mod window;
mod wm;

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple;
#[cfg(target_os = "macos")]
#[path = "mac/mod.rs"]
mod native;
#[cfg(target_os = "ios")]
#[path = "ui/mod.rs"]
mod native;
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
#[path = "nowhere.rs"]
mod native;

// The tests' text input is also `tests/mac.rs`'s, which has the crate by name.
#[cfg(test)]
extern crate self as rigging_window;
#[cfg(test)]
mod tests;

pub use app::{App, Options, Stepper, Wait, run};
pub use event::{Button, Event, Events, Phase, Pointer, PointerKind, TextRef, What};
pub use geom::{Insets, Point, Rect, Size};
pub use key::{Key, KeyCode, Mods};
pub use popup::{Adjust, Blur, Board, Cursor, Layer, MenuItem, Popup};
pub use surface::Surface;
pub use text::{TextInput, TextKind, TextState};
pub use wake::Waker;
pub use window::{Change, Chrome, Input, Monitor, MonitorId, Settings, Unsupported, Window, WindowId, WindowSpec};
pub use wm::Wm;

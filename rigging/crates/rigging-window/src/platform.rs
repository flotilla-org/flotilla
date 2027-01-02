//! What a system's layer gives the shared part. The defaults are a system
//! that has no such thing.
use std::time::Instant;

use crate::surface::Surface;
use crate::text::Tell;
use crate::{
    Board, Chrome, Cursor, Layer, MenuItem, Mods, Monitor, MonitorId, Point, Popup, Rect, Settings, Size, Unsupported, Window, WindowId,
    WindowSpec,
};

/// A change made after the turn that asked for it, as the system may ask the
/// program questions before it is done.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Later {
    Shown(bool),
    Focus,
    Maximized(bool),
    Fullscreen(bool),
    Minimized(bool),
    Size(Size),
    Place(Point),
    Monitor(MonitorId),
    Close,
}

pub(crate) trait Platform {
    fn now(&self) -> Instant {
        Instant::now()
    }

    /// Takes in what the system has, waiting for the first of it until `until`
    /// (None: for as long as it takes).
    fn pump(&self, until: Option<Instant>);
    /// Ends the wait in `pump`, or brings a pass over the core soon after.
    fn rouse(&self);
    /// `rouse`, from any thread.
    fn rouser(&self) -> Box<dyn Fn() + Send + Sync>;

    /// None: the system took it away.
    fn window(&self, id: WindowId) -> Option<Window>;
    fn pointer(&self, _id: WindowId) -> Option<Point> {
        None
    }
    /// The modifiers held, where the system can say so at any time.
    fn mods(&self) -> Option<Mods> {
        None
    }
    fn monitors(&self, _out: &mut Vec<Monitor>) {}
    fn settings(&self) -> Settings {
        Settings::default()
    }

    fn open(&self, _id: WindowId, _spec: &WindowSpec) -> Result<(), Unsupported> {
        Err(Unsupported)
    }
    fn can(&self, _later: Later) -> bool {
        false
    }
    fn make(&self, _id: WindowId, _later: Later) {}
    fn title(&self, _id: WindowId, _title: &str) -> Result<(), Unsupported> {
        Err(Unsupported)
    }
    fn chrome(&self, _id: WindowId, _chrome: &Chrome) -> Result<(), Unsupported> {
        Err(Unsupported)
    }
    fn surface(&self, _id: WindowId) -> Option<Surface> {
        None
    }
    fn request_frame(&self, _id: WindowId) {}
    fn cursor(&self, _to: Cursor) {}

    /// Tells the system's text input what a turn did.
    fn tell(&self, _id: WindowId, _tell: Tell) {}
    /// A turn and its changes are done. `wait` is until when, if nothing else
    /// happens; `hold` is whether later presses still wait.
    fn turned(&self, _wait: Option<Instant>, _hold: bool) {}
    /// The program has stopped, or won't.
    fn answer_quit(&self, _agreed: bool) {}

    fn open_popup(&self, _id: WindowId, _owner: WindowId, _layer: Layer) -> Result<(), Unsupported> {
        Err(Unsupported)
    }
    fn place_popup(&self, _id: WindowId, _to: Option<&Popup>) {}
    fn popup_bounds(&self, _owner: WindowId) -> Option<Rect> {
        None
    }

    fn set_menus(&self, _menus: &[MenuItem]) -> Result<(), Unsupported> {
        Err(Unsupported)
    }
    fn open_menu(&self, _id: WindowId, _items: &[MenuItem], _at: Point) -> Result<(), Unsupported> {
        Err(Unsupported)
    }

    fn copy(&self, _to: Board, _text: &str, _html: &str) -> Result<(), Unsupported> {
        Err(Unsupported)
    }
    fn paste(&self, _from: Board, _into: &mut String) -> Result<bool, Unsupported> {
        Err(Unsupported)
    }
    fn has_text(&self, _board: Board) -> bool {
        false
    }
}

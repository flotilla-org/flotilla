use std::rc::Rc;

use crate::platform::{Later, Platform};
use crate::{
    Board, Change, Cursor, Input, Layer, MenuItem, Monitor, Point, Popup, Rect, Settings, Surface, Unsupported, Waker, Window, WindowId,
    WindowSpec,
};

/// The windows, and everything else the program asks of the system. It stays
/// on the main thread, as the compiler checks.
pub struct Wm {
    pub(crate) platform: Rc<dyn Platform>,
    pub(crate) windows: Vec<Held>,
    pub(crate) monitors: Vec<Monitor>,
    pub(crate) input: Input,
    pub(crate) settings: Settings,
    pub(crate) later: Vec<(WindowId, Later)>,
    pub(crate) waker: Waker,
    pub(crate) hold_presses: bool,
    last_id: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Held {
    pub id: WindowId,
    pub window: Window,
    pub pointer: Option<Point>,
    pub owner: Option<WindowId>,
}

impl Wm {
    pub(crate) fn new(platform: Rc<dyn Platform>) -> Self {
        let waker = Waker::new(platform.rouser());
        let settings = platform.settings();
        let mut monitors = vec![];
        platform.monitors(&mut monitors);
        Self {
            platform,
            windows: vec![],
            monitors,
            input: Input::default(),
            settings,
            later: vec![],
            waker,
            hold_presses: false,
            last_id: 0,
        }
    }

    pub(crate) fn next_id(&mut self) -> WindowId {
        self.last_id += 1;
        WindowId(self.last_id)
    }

    pub(crate) fn hold(&mut self, id: WindowId, owner: Option<WindowId>) {
        let window = self.platform.window(id).unwrap_or_default();
        self.windows.push(Held { id, window, pointer: self.platform.pointer(id), owner });
    }

    fn held(&self, id: WindowId) -> Option<&Held> {
        self.windows.iter().find(|held| held.id == id)
    }

    /// A window opens hidden, so that it can be drawn before it is seen.
    pub fn open(&mut self, spec: &WindowSpec) -> Result<WindowId, Unsupported> {
        let id = self.next_id();
        self.platform.open(id, spec)?;
        self.hold(id, None);
        Ok(id)
    }

    /// Its popups close with it.
    pub fn close(&mut self, id: WindowId) {
        if self.held(id).is_some() {
            self.windows.retain(|held| held.id != id && held.owner != Some(id));
            self.later.push((id, Later::Close));
        }
    }

    /// A title and a chrome change at once. The rest are made in order when the
    /// turn ends, and `window` shows them in the next one.
    pub fn change(&mut self, id: WindowId, to: Change) -> Result<(), Unsupported> {
        let later = match to {
            Change::Title(title) => return self.platform.title(id, title),
            Change::Chrome(chrome) => return self.platform.chrome(id, &chrome),
            Change::Shown(shown) => Later::Shown(shown),
            Change::Focus => Later::Focus,
            Change::Maximized(on) => Later::Maximized(on),
            Change::Fullscreen(on) => Later::Fullscreen(on),
            Change::Minimized(on) => Later::Minimized(on),
            Change::Size(size) => Later::Size(size),
            Change::Place(at) => Later::Place(at),
            Change::Monitor(monitor) => Later::Monitor(monitor),
        };
        if !self.platform.can(later) {
            return Err(Unsupported);
        }
        if self.held(id).is_some() {
            self.later.push((id, later));
        }
        Ok(())
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.held(id).map(|held| &held.window)
    }

    /// Every window but the popups.
    pub fn windows(&self) -> impl Iterator<Item = (WindowId, &Window)> {
        self.windows.iter().filter(|held| held.owner.is_none()).map(|held| (held.id, &held.window))
    }

    /// Where the mouse is, in the window, even when it is outside it. None
    /// where there is no mouse.
    pub fn pointer(&self, id: WindowId) -> Option<Point> {
        self.held(id)?.pointer
    }

    pub fn monitors(&self) -> &[Monitor] {
        &self.monitors
    }

    pub fn input(&self) -> &Input {
        &self.input
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn cursor(&mut self, to: Cursor) {
        self.platform.cursor(to);
    }

    /// What a renderer draws to. On the iPad and iPhone, a window has none
    /// until its scene is there.
    pub fn surface(&self, id: WindowId) -> Option<Surface> {
        self.platform.surface(id)
    }

    /// Brings one `What::Frame`, at the display's next refresh. A window that
    /// can't be seen may not get it until it can.
    pub fn request_frame(&mut self, id: WindowId) {
        self.platform.request_frame(id);
    }

    /// Where a text input has the keys, what is typed or clicked after a press
    /// waits in the system's queue until the turn that has the press is over.
    /// A program that acts on its events later than that keeps the rest
    /// waiting with `true`, until it has.
    pub fn hold_presses(&mut self, hold: bool) {
        self.hold_presses = hold;
    }

    /// The program goes on in spite of `What::QuitAsked`. The system is told,
    /// so that a logout stops at once and says which program stopped it.
    pub fn refuse_quit(&mut self) {
        self.platform.answer_quit(false);
    }

    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }

    /// A window of its own for a menu, card or tooltip, which can reach past
    /// its owner's edges. It opens hidden. Where it is unsupported, draw inside
    /// the owner.
    pub fn open_popup(&mut self, owner: WindowId, layer: Layer) -> Result<WindowId, Unsupported> {
        if self.held(owner).is_none_or(|held| held.owner.is_some()) {
            return Err(Unsupported);
        }
        let id = self.next_id();
        self.platform.open_popup(id, owner, layer)?;
        self.hold(id, Some(owner));
        Ok(id)
    }

    /// Moves it at once, and `window` shows it at once. None hides it.
    pub fn place_popup(&mut self, id: WindowId, to: Option<&Popup>) {
        self.platform.place_popup(id, to);
        if let Some(held) = self.windows.iter_mut().find(|held| held.id == id && held.owner.is_some())
            && let Some(window) = self.platform.window(id)
        {
            held.window = window;
        }
    }

    /// Where a popup may go, within its owner: the screen, or the owner itself.
    pub fn popup_bounds(&self, owner: WindowId) -> Rect {
        self.platform.popup_bounds(owner).unwrap_or_else(|| {
            let size = self.window(owner).copied().unwrap_or_default().size;
            Rect::new(0.0, 0.0, size.width, size.height)
        })
    }

    /// The whole menu bar. The first menu is the program's own, whatever its
    /// title. Unsupported: draw one.
    pub fn set_menus(&mut self, menus: &[MenuItem]) -> Result<(), Unsupported> {
        self.platform.set_menus(menus)
    }

    /// The system's menu at a point, for right-clicked text. It opens after
    /// the turn, and there is no turn until it closes.
    pub fn open_menu(&mut self, id: WindowId, items: &[MenuItem], at: Point) -> Result<(), Unsupported> {
        self.platform.open_menu(id, items, at)
    }

    /// `html` may be empty, for plain text alone. Both empty clears the board.
    pub fn copy(&mut self, to: Board, text: &str, html: &str) -> Result<(), Unsupported> {
        self.platform.copy(to, text, html)
    }

    /// Appends the board's text. Says whether it had any. Only when the user
    /// asks: the iPad and iPhone may ask them back.
    pub fn paste(&mut self, from: Board, into: &mut String) -> Result<bool, Unsupported> {
        self.platform.paste(from, into)
    }

    /// Doesn't read it.
    pub fn has_text(&self, board: Board) -> bool {
        self.platform.has_text(board)
    }
}

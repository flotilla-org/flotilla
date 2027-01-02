//! The rules every system's layer shares: when a turn comes, what it is given,
//! what waits until it is over, and what the system's text input meets.
use std::cell::{Cell, OnceCell, RefCell};
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::time::Instant;

use crate::event::Pointer;
use crate::platform::{Later, Platform};
use crate::text::{Tell, Told};
use crate::{App, Button, Event, Events, Input, KeyCode, Mods, Phase, TextInput, TextRef, TextState, Wait, What, WindowId, Wm};

#[derive(Default)]
struct Queue {
    events: Vec<Event>,
    text: String,
    /// Something that acts in the turn: a press or a menu's command. What is
    /// typed after it must meet the text as the program leaves it.
    acts: bool,
}

pub(crate) struct Core {
    app: OnceCell<Rc<RefCell<dyn App>>>,
    wm: RefCell<Wm>,
    platform: Rc<dyn Platform>,
    queue: RefCell<Queue>,
    /// The last turn's, for its room.
    spent: RefCell<Queue>,
    spent_later: RefCell<Vec<(WindowId, Later)>>,
    input: Cell<Input>,
    told: RefCell<Vec<(WindowId, Told)>>,
    wait: Cell<Wait>,
    /// In a turn, or making its changes.
    busy: Cell<bool>,
    /// A window's facts may have changed.
    stale: Cell<bool>,
    stale_system: Cell<bool>,
    suspended: Cell<bool>,
}

impl Core {
    pub fn new(platform: impl FnOnce(Weak<Core>) -> Rc<dyn Platform>) -> Rc<Self> {
        Rc::new_cyclic(|me| {
            let platform = platform(me.clone());
            Self {
                app: OnceCell::new(),
                wm: RefCell::new(Wm::new(platform.clone())),
                // The first turn follows the start.
                wait: Cell::new(Wait::Until(platform.now())),
                platform,
                queue: RefCell::default(),
                spent: RefCell::default(),
                spent_later: RefCell::default(),
                input: Cell::default(),
                told: RefCell::default(),
                busy: Cell::new(false),
                stale: Cell::new(false),
                stale_system: Cell::new(false),
                suspended: Cell::new(false),
            }
        })
    }

    pub fn start<A: App + 'static>(&self, start: impl FnOnce(&mut Wm) -> A) -> Rc<RefCell<A>> {
        self.busy.set(true);
        let app = Rc::new(RefCell::new(start(&mut self.wm.borrow_mut())));
        let shared: Rc<RefCell<dyn App>> = app.clone();
        assert!(self.app.set(shared).is_ok(), "started twice");
        self.settle();
        app
    }

    /// Outside a turn, as if in one, and without events.
    pub fn visit<R>(&self, visit: impl FnOnce(&mut Wm) -> R) -> R {
        assert!(!self.busy.replace(true), "inside a turn");
        let result = visit(&mut self.wm.borrow_mut());
        self.settle();
        if self.stale.get() {
            self.refresh();
        }
        result
    }

    /// Everything is read again before the next turn, or by the next `pass`.
    pub fn look_again(&self) {
        self.stale.set(true);
    }

    /// As a turn that answered `Wait::Exit` would.
    pub fn finish(&self) {
        if let Some(app) = self.app.get().filter(|_| !matches!(self.wait.get(), Wait::Exit(_))) {
            self.wait.set(Wait::Exit(0));
            self.stop(app);
        }
    }

    fn stop(&self, app: &RefCell<dyn App>) {
        self.busy.set(true);
        app.borrow_mut().stop(&mut self.wm.borrow_mut());
        self.settle();
        self.platform.answer_quit(true);
    }

    ////////////////////////////////
    // Events in

    pub fn push(&self, window: Option<WindowId>, at: Instant, what: What) {
        let mut queue = self.queue.borrow_mut();
        let mut input = self.input.get();
        match what {
            What::Key { code, down, mods, .. } => {
                input.keys.set(code, down);
                input.mods = mods;
                queue.acts |= down;
            }
            What::Pointer(Pointer { phase, button, mods, .. }) => {
                match phase {
                    Phase::Begin => input.buttons |= button.bit(),
                    Phase::End | Phase::Cancel => input.buttons &= !button.bit(),
                    Phase::Hover | Phase::Move => {}
                }
                input.mods = mods;
                queue.acts |= phase == Phase::Begin;
            }
            What::Menu { .. } => queue.acts = true,
            _ => {}
        }
        self.input.set(input);
        queue.events.push(Event { window, at, what });
    }

    /// An event that carries text: `what` is given where it is.
    pub fn push_text(&self, window: Option<WindowId>, at: Instant, write: impl FnOnce(&mut String), what: impl FnOnce(TextRef) -> What) {
        let text = {
            let mut queue = self.queue.borrow_mut();
            let start = queue.text.len() as u32;
            write(&mut queue.text);
            TextRef { start, end: queue.text.len() as u32 }
        };
        if text.start < text.end {
            self.push(window, at, what(text));
        }
    }

    /// `push`, from a callback that may come while the layer waits.
    pub fn tell(&self, window: Option<WindowId>, what: What) {
        self.push(window, self.platform.now(), what);
        self.platform.rouse();
    }

    /// Something about the windows may have changed.
    pub fn touch(&self) {
        self.stale.set(true);
        self.platform.rouse();
    }

    /// The monitors or the user's settings changed.
    pub fn touch_system(&self) {
        self.stale_system.set(true);
        self.touch();
    }

    pub fn key_is_down(&self, code: KeyCode) -> bool {
        self.input.get().keys.contains(code)
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn button_is_down(&self, button: Button) -> bool {
        self.input.get().button(button)
    }

    /// The program is no longer the one in use, so it won't hear them released.
    pub fn forget_modifiers(&self) {
        let mut input = self.input.get();
        input.keys.clear_modifiers();
        input.mods = Mods::empty();
        self.input.set(input);
    }

    /// The system made a window.
    #[cfg_attr(not(any(test, target_os = "ios")), allow(dead_code))]
    pub fn adopt(&self, bind: impl FnOnce(WindowId)) {
        let id = self.wm.borrow_mut().next_id();
        bind(id);
        self.wm.borrow_mut().hold(id, None);
        self.tell(Some(id), What::Opened);
    }

    ////////////////////////////////
    // Turns

    pub fn wait(&self) -> Wait {
        self.wait.get()
    }

    fn ready(&self) -> bool {
        self.app.get().is_some() && !self.busy.get() && !self.suspended.get() && !matches!(self.wait.get(), Wait::Exit(_))
    }

    /// Until when the layer may wait. None: until something happens.
    pub fn deadline(&self) -> Option<Instant> {
        if self.suspended.get() || matches!(self.wait.get(), Wait::Exit(_)) {
            return None;
        }
        if self.stale.get() || self.wm.borrow().waker.pending() || !self.queue.borrow().events.is_empty() {
            return Some(self.platform.now());
        }
        match self.wait.get() {
            Wait::Until(at) => Some(at),
            Wait::ForEvent | Wait::Exit(_) => None,
        }
    }

    /// Turns if there is something to turn for. Says whether it did.
    pub fn pass(&self) -> bool {
        if !self.ready() {
            return false;
        }
        if self.stale.get() {
            self.refresh();
        }
        let late = matches!(self.wait.get(), Wait::Until(at) if at <= self.platform.now());
        if !late && self.queue.borrow().events.is_empty() && !self.wm.borrow().waker.pending() {
            return false;
        }
        self.turn();
        true
    }

    /// A step of a live resize, which turns whether or not there is anything new.
    #[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
    pub fn step(&self) {
        if self.ready() {
            self.turn();
        }
    }

    /// Reads what is so again, and tells of what changed.
    fn refresh(&self) {
        self.stale.set(false);
        let now = self.platform.now();
        let mut wm = self.wm.borrow_mut();
        let wm = &mut *wm;
        wm.input = self.input.get();
        if let Some(mods) = self.platform.mods() {
            wm.input.mods = mods;
        }
        if self.stale_system.replace(false) {
            wm.monitors.clear();
            self.platform.monitors(&mut wm.monitors);
            let settings = self.platform.settings();
            if settings != wm.settings {
                wm.settings = settings;
                self.push(None, now, What::SettingsChanged);
            }
        }
        wm.windows.retain_mut(|held| {
            let Some(window) = self.platform.window(held.id) else {
                self.push(Some(held.id), now, What::Closed);
                return false;
            };
            held.pointer = self.platform.pointer(held.id);
            if held.window != window {
                held.window = window;
                self.push(Some(held.id), now, What::Changed);
            }
            true
        });
    }

    fn turn(&self) {
        let Some(app) = self.app.get() else { return };
        self.busy.set(true);
        self.refresh();
        if let Some(bits) = self.wm.borrow().waker.take() {
            self.push(None, self.platform.now(), What::Woken { bits });
        }
        let mut spent = self.spent.borrow_mut();
        std::mem::swap(&mut *spent, &mut *self.queue.borrow_mut());
        {
            let mut wm = self.wm.borrow_mut();
            self.wait.set(app.borrow_mut().turn(&mut wm, Events { list: &spent.events, text: &spent.text }));
        }
        spent.events.clear();
        spent.text.clear();
        spent.acts = false;
        drop(spent);
        self.settle();
        if matches!(self.wait.get(), Wait::Exit(_)) {
            self.stop(app);
        }
    }

    /// Makes the changes a call into the program asked for, now that it can
    /// answer questions again, and tells the system's text input what it did.
    fn settle(&self) {
        let mut later = self.spent_later.borrow_mut();
        std::mem::swap(&mut *later, &mut self.wm.borrow_mut().later);
        for (id, change) in later.drain(..) {
            self.platform.make(id, change);
            self.stale.set(true);
            if change == Later::Close {
                self.told.borrow_mut().retain(|(told, _)| *told != id);
            }
        }
        drop(later);
        // From inside the text input itself, there is nothing to tell of it.
        let tells = self.app.get().is_some_and(|app| app.try_borrow_mut().is_ok());
        for index in 0.. {
            if !tells {
                break;
            }
            let Some((id, popup)) = self.wm.borrow().windows.get(index).map(|held| (held.id, held.owner.is_some())) else { break };
            if popup {
                continue;
            }
            let now = self.with_text(id, |text| text.state());
            let tell = self.told(id, |told| told.turned(now));
            if tell != Tell::default() {
                self.platform.tell(id, tell);
            }
        }
        self.busy.set(false);
        let hold = self.wm.borrow().hold_presses;
        self.platform.turned(self.deadline(), hold);
    }

    fn told<R>(&self, id: WindowId, with: impl FnOnce(&mut Told) -> R) -> R {
        let mut all = self.told.borrow_mut();
        if !all.iter().any(|(told, _)| *told == id) {
            all.push((id, Told::default()));
        }
        with(all.iter_mut().find(|(told, _)| *told == id).map(|(_, told)| told).expect("just added"))
    }

    ////////////////////////////////
    // The background

    /// The system is about to stop the program: what has happened is told
    /// first, and there are no more turns until `resume`. It is done when this
    /// returns.
    #[cfg_attr(not(any(test, target_os = "ios")), allow(dead_code))]
    pub fn suspend(&self) {
        let Some(app) = self.app.get() else { return };
        self.stale.set(true);
        self.pass();
        if !self.ready() {
            return;
        }
        self.busy.set(true);
        app.borrow_mut().suspend(&mut self.wm.borrow_mut());
        self.settle();
        self.suspended.set(true);
    }

    #[cfg_attr(not(any(test, target_os = "ios")), allow(dead_code))]
    pub fn resume(&self) {
        if self.suspended.replace(false) {
            self.touch();
        }
    }

    ////////////////////////////////
    // The system's text input

    /// Whether the system's text input has the window's keys.
    pub fn has_input(&self, id: WindowId) -> bool {
        self.told(id, |told| told.has_input())
    }

    /// Asks the window's text input. None if it has none, or the program is in
    /// a turn.
    pub fn with_text<R>(&self, id: WindowId, ask: impl FnOnce(&mut dyn TextInput) -> R) -> Option<R> {
        let mut app = self.app.get()?.try_borrow_mut().ok()?;
        app.text(id).map(ask)
    }

    /// Writes in it, after whatever the program has yet to act on.
    pub fn edit_text(&self, id: WindowId, edit: impl FnOnce(&mut dyn TextInput)) {
        if self.queue.borrow().acts {
            self.pass();
        }
        let Some(now) = self.with_text(id, |text| {
            edit(text);
            text.state()
        }) else {
            return;
        };
        self.told(id, |told| told.wrote(Some(now)));
        let told_already = matches!(self.queue.borrow().events.last(), Some(last) if last.window == Some(id) && last.what == What::Edited);
        if !told_already {
            self.tell(Some(id), What::Edited);
        }
    }

    /// Keeps half-typed text as the window stops writing. Says whether there
    /// was any.
    #[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
    pub fn finish_text(&self, id: WindowId) -> bool {
        let marked = self.told(id, |told| told.marked());
        if marked {
            self.edit_text(id, |text| text.finish());
        }
        marked
    }

    /// The user put the keyboard away.
    #[cfg_attr(not(any(test, target_os = "ios")), allow(dead_code))]
    pub fn end_text(&self, id: WindowId) {
        if self.told(id, |told| told.ended()) {
            self.tell(Some(id), What::TextEnded);
        }
    }

    pub fn text_in(&self, id: WindowId, range: Range<u32>) -> Option<(String, Range<u32>)> {
        self.with_text(id, |text| {
            let mut out = String::new();
            let found = text.text(range, &mut out);
            (out, found)
        })
    }

    pub fn text_state(&self, id: WindowId) -> Option<TextState> {
        self.with_text(id, |text| text.state())
    }
}

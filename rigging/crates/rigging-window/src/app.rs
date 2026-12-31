use std::cell::{RefCell, RefMut};
use std::rc::Rc;
use std::time::Instant;

use crate::core::Core;
use crate::platform::Platform;
use crate::{Events, TextInput, Unsupported, WindowId, Wm};

/// A program with windows. All of it is called on the main thread, and never
/// from inside another of its own calls.
pub trait App {
    /// Handles events, draws what needs drawing, and says when to call again.
    /// It is called for events, at the time it asked for, for each step of a
    /// live resize, and once after the start.
    fn turn(&mut self, wm: &mut Wm, events: Events<'_>) -> Wait;

    /// What the keyboard writes in, for a window. None: no keyboard. Asked
    /// after each turn, and whenever the system wants to write or to know.
    ///
    /// When it answers with another input, or none, the program finishes the
    /// last one's half-typed text itself.
    fn text(&mut self, _window: WindowId) -> Option<&mut dyn TextInput> {
        None
    }

    /// The system is about to stop the program, and may never start it again.
    /// Finish GPU work and save before returning.
    fn suspend(&mut self, _wm: &mut Wm) {}

    /// Called once on the way out. A logout that is waiting is answered after
    /// it.
    fn stop(&mut self, _wm: &mut Wm) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    ForEvent,
    /// Or for an event, if one comes first. A time that has passed brings the
    /// next turn straight away, with whatever has happened.
    Until(Instant),
    Exit(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Has no Dock icon and no menu bar (Mac).
    pub accessory: bool,
    /// Comes to the front when it shows a window, or when one is pressed (Mac).
    /// With neither this nor a Dock icon, it never takes the keyboard from
    /// another program.
    pub activate: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { accessory: false, activate: true }
    }
}

/// Runs the program. Call it from `main`, on the main thread. `start` makes
/// the program, and its windows.
///
/// # Panics
/// Off the main thread, or on a platform the crate has no layer for.
pub fn run<A: App + 'static>(options: Options, start: impl FnOnce(&mut Wm) -> A + 'static) -> ! {
    crate::native::run(options, start)
}

/// The same turns, one at a time: for tests, and for programs that own their
/// loop. The iPad and iPhone have none.
pub struct Stepper<A> {
    core: Rc<Core>,
    platform: Rc<dyn Platform>,
    app: Rc<RefCell<A>>,
}

impl<A: App + 'static> Stepper<A> {
    /// # Panics
    /// Off the main thread.
    pub fn new(options: Options, start: impl FnOnce(&mut Wm) -> A) -> Result<Self, Unsupported> {
        Ok(Self::over(crate::native::stepped(options)?, start))
    }

    pub(crate) fn over((core, platform): (Rc<Core>, Rc<dyn Platform>), start: impl FnOnce(&mut Wm) -> A) -> Self {
        let app = core.start(start);
        Self { core, platform, app }
    }

    /// Waits until there is something to turn for, turns once, and answers as
    /// the turn did. If `until` comes first there is no turn, and it answers as
    /// the last one did.
    pub fn step(&mut self, until: Option<Instant>) -> Wait {
        while !matches!(self.core.wait(), Wait::Exit(_)) {
            let limit = [self.core.deadline(), until].into_iter().flatten().min();
            self.platform.pump(limit);
            if self.core.pass() || until.is_some_and(|until| until <= self.platform.now()) {
                break;
            }
        }
        self.core.wait()
    }

    pub fn app(&mut self) -> RefMut<'_, A> {
        self.app.borrow_mut()
    }

    /// Asks things of the system outside a turn. What is asked for is done when
    /// this returns.
    pub fn wm<R>(&mut self, ask: impl FnOnce(&mut Wm) -> R) -> R {
        self.core.visit(ask)
    }
}

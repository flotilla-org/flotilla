//! The Mac: AppKit's events taken from its queue one at a time, as the layer
//! must see a key before AppKit does.
mod clipboard;
mod delegate;
mod keys;
mod menu;
mod popup;
mod touch;
mod view;
mod window;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::{Rc, Weak};
use std::time::Instant;

use objc2::MainThreadMarker;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, NSObject, ProtocolObject};
use objc2_app_kit::{
    NSApplication, NSBeep, NSCursor, NSEvent, NSEventMask, NSEventModifierFlags, NSEventPhase, NSEventSubtype, NSEventType, NSMenu,
    NSMenuItem, NSPasteboard, NSResponder, NSScreen, NSScroller, NSScrollerStyle, NSWindow, NSWorkspace,
};
use objc2_foundation::{NSAppleEventManager, NSAppleEventManagerSuspensionID, NSDate, NSDefaultRunLoopMode, NSPoint};
use objc2_quartz_core::CADisplayLink;
use raw_window_handle::{AppKitWindowHandle, RawWindowHandle};

use crate::core::Core;
use crate::event::Pointer;
use crate::key::{self, KeySet};
use crate::platform::{Later, Platform};
use crate::text::Tell;
use crate::{
    App, Board, Button, Chrome, Cursor, KeyCode, Layer, MenuItem, Mods, Monitor, MonitorId, Options, Phase, Point, PointerKind, Popup,
    Rect, Settings, Stepper, Surface, Unsupported, Wait, What, Window, WindowId, WindowSpec, Wm, apple,
};

pub(crate) fn run<A: App + 'static>(options: Options, start: impl FnOnce(&mut Wm) -> A + 'static) -> ! {
    let mut stepper = Stepper::new(options, start).expect("a Mac has windows");
    loop {
        if let Wait::Exit(code) = stepper.step(None) {
            std::process::exit(code);
        }
    }
}

pub(crate) fn stepped(options: Options) -> Result<(Rc<Core>, Rc<dyn Platform>), Unsupported> {
    let mtm = MainThreadMarker::new().expect("windows belong to the main thread");
    let mut mac = None;
    let core = Core::new(|core| {
        let new = Mac::new(mtm, options, core);
        mac = Some(new.clone());
        new
    });
    let mac = mac.expect("just made");
    mac.launch();
    Ok((core, mac))
}

struct Native {
    id: WindowId,
    window: Retained<NSWindow>,
    /// What is drawn in, and the text input's client.
    view: Retained<view::View>,
    delegate: Option<Retained<delegate::WindowDelegate>>,
    popup: Option<popup::Parts>,
    chrome: RefCell<window::Frame>,
    resizable: bool,
    link: RefCell<Option<Retained<CADisplayLink>>>,
    frame_wanted: Cell<bool>,
    resizing: Cell<bool>,
}

struct Mac {
    me: Weak<Mac>,
    core: Weak<Core>,
    mtm: MainThreadMarker,
    app: Retained<NSApplication>,
    options: Options,
    delegate: Retained<delegate::AppDelegate>,
    windows: RefCell<Vec<Rc<Native>>>,
    screens: RefCell<Vec<(MonitorId, Retained<NSScreen>)>>,
    primary_height: Cell<f64>,
    monitors: RefCell<Vec<Retained<AnyObject>>>,
    /// The program's own idea of the window in use, which has menus' commands.
    focused: Cell<Option<WindowId>>,
    /// An event that ends the wait is in the queue.
    roused: Cell<bool>,

    /// A press is waiting for its turn, and a text input is set: later presses
    /// stay in AppKit's queue until the program has acted on it.
    held: Cell<bool>,
    /// Pressed while the text input took them, so their release is its too.
    text_keys: Cell<KeySet>,
    /// The text input gave back the key it was offered.
    text_command: Cell<bool>,

    /// A menu is open, and AppKit has the keys.
    tracking: Cell<bool>,
    menu_keys: Cell<KeySet>,
    menu_window: Cell<Option<WindowId>>,
    menu_told: Cell<bool>,
    next_bar: RefCell<Option<Retained<NSMenu>>>,
    text_menu: RefCell<Option<menu::TextMenu>>,
    open_text_menu: RefCell<Option<Retained<NSMenu>>>,

    /// The window a press on its bar moves: where the press was, and where the
    /// window was.
    moving: Cell<Option<(WindowId, NSPoint, NSPoint)>>,
    /// A drag that began on one of the program's controls on the bar.
    bar_drag: Cell<bool>,
    fingers: Cell<u32>,
    quitting: Cell<Option<NSAppleEventManagerSuspensionID>>,
}

impl Mac {
    fn new(mtm: MainThreadMarker, options: Options, core: Weak<Core>) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            me: me.clone(),
            core,
            mtm,
            app: NSApplication::sharedApplication(mtm),
            options,
            delegate: delegate::AppDelegate::new(mtm, me.clone()),
            windows: RefCell::default(),
            screens: RefCell::default(),
            primary_height: Cell::default(),
            monitors: RefCell::default(),
            focused: Cell::default(),
            roused: Cell::default(),
            held: Cell::default(),
            text_keys: Cell::default(),
            text_command: Cell::default(),
            tracking: Cell::default(),
            menu_keys: Cell::default(),
            menu_window: Cell::default(),
            menu_told: Cell::default(),
            next_bar: RefCell::default(),
            text_menu: RefCell::default(),
            open_text_menu: RefCell::default(),
            moving: Cell::default(),
            bar_drag: Cell::default(),
            fingers: Cell::default(),
            quitting: Cell::default(),
        })
    }

    fn launch(&self) {
        self.policy();
        self.delegate.observe();
        self.app.setDelegate(Some(ProtocolObject::from_ref(&*self.delegate)));
        self.app.finishLaunching();
        self.delegate.take_quit();
        menu::use_our_keys(self.mtm);
    }

    fn get(&self, id: WindowId) -> Option<Rc<Native>> {
        self.windows.borrow().iter().find(|native| native.id == id).cloned()
    }

    /// The window a system one belongs to: a popup's is its owner. None: the
    /// one with the keyboard.
    fn find(&self, window: Option<&NSWindow>) -> Option<Rc<Native>> {
        let key = if window.is_none() { self.app.keyWindow() } else { None };
        let window = window.or(key.as_deref())?;
        let found = self.windows.borrow().iter().find(|native| native.owns(window)).cloned()?;
        match &found.popup {
            Some(parts) => self.get(parts.owner),
            None => Some(found),
        }
    }

    /// Whose a menu's command is.
    fn target(&self) -> Option<WindowId> {
        if let Some(window) = self.menu_window.get() {
            // It stays the one the menu opened for. If that has closed, none.
            return self.get(window).map(|native| native.id);
        }
        self.focused
            .get()
            .filter(|id| self.get(*id).is_some())
            .or_else(|| self.find(None).map(|native| native.id))
            .or_else(|| self.find(self.app.mainWindow().as_deref()).map(|native| native.id))
    }

    fn tell(&self, window: Option<WindowId>, what: What) {
        if let Some(core) = self.core.upgrade() {
            core.tell(window, what);
        }
    }

    fn touch(&self) {
        if let Some(core) = self.core.upgrade() {
            core.touch();
        }
    }

    fn step(&self) {
        if let Some(core) = self.core.upgrade() {
            core.step();
        }
    }

    fn wake(&self) {
        if !self.roused.replace(true) {
            post_wake(self.mtm);
        }
    }

    fn chosen(&self, item: &NSMenuItem) {
        if !item.isEnabled() {
            return;
        }
        // The menus are the program's, which a sheet's window can't use.
        if self.app.keyWindow().is_some_and(|window| window.isSheet()) {
            // SAFETY: it only makes a sound.
            #[allow(unused_unsafe)]
            unsafe {
                NSBeep()
            };
            return;
        }
        let window = self.target();
        self.tell(window, What::Menu { command: item.tag() as u32 });
        self.hold(window);
    }

    fn dropped(&self, id: WindowId, at: Point, board: &NSPasteboard) {
        if let Some(core) = self.core.upgrade() {
            core.push_text(Some(id), Instant::now(), |text| clipboard::files(board, text), |paths| What::FilesDropped { at, paths });
            core.touch();
        }
    }

    ////////////////////////////////
    // Events

    fn hold(&self, window: Option<WindowId>) {
        if let (Some(core), Some(window)) = (self.core.upgrade(), window)
            && core.has_input(window)
        {
            self.held.set(true);
        }
    }

    fn mask(&self) -> NSEventMask {
        let mut mask = NSEventMask::Any;
        if self.held.get() {
            mask.remove(
                NSEventMask::KeyDown
                    | NSEventMask::KeyUp
                    | NSEventMask::FlagsChanged
                    | NSEventMask::LeftMouseDown
                    | NSEventMask::LeftMouseUp
                    | NSEventMask::LeftMouseDragged
                    | NSEventMask::RightMouseDown
                    | NSEventMask::RightMouseUp
                    | NSEventMask::RightMouseDragged
                    | NSEventMask::OtherMouseDown
                    | NSEventMask::OtherMouseUp
                    | NSEventMask::OtherMouseDragged,
            );
        }
        mask
    }

    fn take(&self, core: &Core, event: &NSEvent) {
        let kind = event.r#type();
        if kind == NSEventType::ApplicationDefined {
            if event.subtype() == NSEventSubtype(WAKE) {
                self.roused.set(false);
            } else {
                self.app.sendEvent(event);
            }
            return;
        }
        // A sheet's input is its own, and its window's goes nowhere.
        if self.is_for_sheet(event) {
            self.app.sendEvent(event);
            return;
        }
        let source = event.window(self.mtm);
        let native = self.find(source.as_deref());
        if matches!(kind, NSEventType::LeftMouseDown | NSEventType::RightMouseDown | NSEventType::OtherMouseDown)
            && self.options.activate
            && let Some(native) = &native
        {
            self.bring(native);
        }
        let forward = match kind {
            NSEventType::KeyDown | NSEventType::KeyUp | NSEventType::FlagsChanged => self.key(core, event, native.as_deref()),
            NSEventType::LeftMouseDown
            | NSEventType::LeftMouseUp
            | NSEventType::RightMouseDown
            | NSEventType::RightMouseUp
            | NSEventType::OtherMouseDown
            | NSEventType::OtherMouseUp => self.button(core, event, native.as_deref()),
            NSEventType::MouseMoved | NSEventType::LeftMouseDragged | NSEventType::RightMouseDragged | NSEventType::OtherMouseDragged => {
                self.moved(core, event, native.as_deref())
            }
            NSEventType::ScrollWheel => {
                self.scrolled(core, event, native.as_deref());
                true
            }
            NSEventType::Magnify => {
                if let Some(native) = &native {
                    let what = What::Magnify {
                        at: self.at(native, event),
                        by: event.magnification() as f32,
                        phase: phase(event.phase()),
                        mods: keys::mods(event.modifierFlags()),
                    };
                    core.push(Some(native.id), apple::instant(event.timestamp()), what);
                }
                true
            }
            _ => true,
        };
        if forward {
            self.app.sendEvent(event);
        }
    }

    fn is_for_sheet(&self, event: &NSEvent) -> bool {
        let Some(target) = event.window(self.mtm).or_else(|| self.app.keyWindow()) else { return false };
        if target.attachedSheet().is_some() {
            return true;
        }
        // What a panel opens over itself counts too.
        let mut above = Some(target);
        while let Some(window) = above {
            if window.isSheet() {
                return true;
            }
            above = window.parentWindow();
        }
        false
    }

    /// Where an event was, in a window it may not have gone to.
    fn at(&self, native: &Native, event: &NSEvent) -> Point {
        let mut at = event.locationInWindow();
        if let Some(source) = event.window(self.mtm).filter(|source| !native.owns(source)) {
            at = native.window.convertPointFromScreen(source.convertPointToScreen(at));
        }
        apple::point(native.view.flip(at))
    }

    /// Says whether AppKit has the event too.
    fn key(&self, core: &Core, event: &NSEvent, native: Option<&Native>) -> bool {
        let kind = event.r#type();
        let code = keys::code(event.keyCode());
        let mut menu_keys = self.menu_keys.get();
        // A fresh press recovers from a release that never came. Otherwise the
        // latch holds past the menu's end, so that a late release of a key the
        // menu had doesn't reach the program.
        if kind == NSEventType::KeyDown && !event.isARepeat() {
            menu_keys.set(code, false);
        }
        let was_menus = kind == NSEventType::KeyUp && menu_keys.set(code, false);
        self.menu_keys.set(menu_keys);
        if was_menus {
            return false;
        }
        if self.tracking.get() {
            // The layer's own pump is outside AppKit's tracking loop, so it
            // offers the key to the menus itself.
            let mut handled = false;
            if kind == NSEventType::KeyDown {
                if menu_keys.set(code, true) {
                    return false;
                }
                self.menu_keys.set(menu_keys);
                handled = self.app.mainMenu().is_some_and(|bar| bar.performKeyEquivalent(event));
            }
            return !handled;
        }

        let id = native.map(|native| native.id);
        let at = apple::instant(event.timestamp());
        let mods = keys::mods(event.modifierFlags());
        let key = keys::key(event, code);
        if kind == NSEventType::FlagsChanged {
            if let Some(modifier) = code.modifier() {
                // AppKit says which key moved, and whether its kind is still
                // held, by it or by its twin.
                let down = mods.contains(modifier) && !core.key_is_down(code);
                if down != core.key_is_down(code) {
                    core.push(id, at, What::Key { code, key, down, repeat: false, mods });
                }
            }
            // AppKit starts dictation from these (Fn twice).
            return true;
        }

        let down = kind == NSEventType::KeyDown;
        let mut text_keys = self.text_keys.get();
        let was_texts = text_keys.set(code, false);
        self.text_keys.set(text_keys);
        if !down && was_texts {
            return false;
        }
        let mut types = true;
        if down {
            let taken;
            (taken, types) = self.offer(core, event, native);
            if taken {
                let mut text_keys = self.text_keys.get();
                text_keys.set(code, !core.key_is_down(code));
                self.text_keys.set(text_keys);
                return false;
            }
            self.hold(id);
        }
        core.push(id, at, What::Key { code, key, down, repeat: event.isARepeat(), mods });
        // A shortcut must not also type, in what it may have just focused.
        if down
            && types
            && id.is_some()
            && !mods.intersects(Mods::SUPER | Mods::CTRL)
            && let Some(typed) = event.characters()
        {
            let typed = typed.to_string();
            core.push_text(id, at, |text| text.extend(typed.chars().filter(|c| key::types(*c))), |text| What::Text { text, code, mods });
        }
        false
    }

    /// Offers a press to the system's text input. Says whether that has dealt
    /// with it, and if not, whether it may still type.
    fn offer(&self, core: &Core, event: &NSEvent, native: Option<&Native>) -> (bool, bool) {
        let Some(native) = native.filter(|native| core.has_input(native.id)) else { return (false, true) };
        if !event.window(self.mtm).is_some_and(|window| native.owns(&window)) {
            return (false, true);
        }
        let flags = event.modifierFlags();
        if flags.contains(NSEventModifierFlags::Command) {
            // AppKit's own shortcut for the emoji panel is a menu's, and the
            // menus aren't offered keys.
            let palette = flags.contains(NSEventModifierFlags::Control) && keys::code(event.keyCode()) == KeyCode::SPACE;
            if palette {
                self.app.orderFrontCharacterPalette(Some(&native.window));
            }
            return (palette, true);
        }
        self.text_command.set(false);
        let handled = native.view.inputContext().is_some_and(|context| context.handleEvent(event));
        let command = self.text_command.get();
        (handled && !command, !command)
    }

    fn button(&self, core: &Core, event: &NSEvent, native: Option<&Native>) -> bool {
        use NSEventType as T;
        let kind = event.r#type();
        let button = match kind {
            T::LeftMouseDown | T::LeftMouseUp => Button::Left,
            T::RightMouseDown | T::RightMouseUp => Button::Right,
            _ if event.buttonNumber() == 2 => Button::Middle,
            _ => Button::Other(event.buttonNumber() as u8),
        };
        let down = matches!(kind, T::LeftMouseDown | T::RightMouseDown | T::OtherMouseDown);
        if kind == T::LeftMouseUp {
            self.bar_drag.set(false);
            self.moving.set(None);
        }
        let Some(native) = native else { return true };
        let at = self.at(native, event);
        // A press on a popup is the popup's, wherever it lies over the bar.
        let direct = event.window(self.mtm).is_none_or(|source| native.owns(&source));
        if direct && self.on_system_buttons(native, at) {
            return true;
        }
        let mut forward = true;
        if direct && down {
            if button == Button::Left && native.on_bar(at) {
                self.moving.set(Some((native.id, NSEvent::mouseLocation(), native.window.frame().origin)));
                return false;
            }
            if native.on_own_control(at) {
                // AppKit would move the window by it.
                forward = false;
                self.bar_drag.set(button == Button::Left || self.bar_drag.get());
            }
        }
        // One whose press went to the bar or the system ends nothing here.
        if !down && !core.button_is_down(button) {
            return true;
        }
        let phase = if down { Phase::Begin } else { Phase::End };
        self.point(core, native, event, phase, button, at);
        if down {
            self.hold(Some(native.id));
        }
        forward
    }

    fn moved(&self, core: &Core, event: &NSEvent, native: Option<&Native>) -> bool {
        let kind = event.r#type();
        if kind == NSEventType::LeftMouseDragged
            && let Some((id, from, origin)) = self.moving.get()
        {
            if let Some(native) = self.get(id) {
                let now = NSEvent::mouseLocation();
                native.window.setFrameOrigin(NSPoint::new(origin.x + now.x - from.x, origin.y + now.y - from.y));
            }
            return false;
        }
        if let Some(native) = native {
            let (phase, button) = match kind {
                NSEventType::MouseMoved => (Phase::Hover, Button::None),
                NSEventType::LeftMouseDragged => (Phase::Move, Button::Left),
                NSEventType::RightMouseDragged => (Phase::Move, Button::Right),
                _ if event.buttonNumber() == 2 => (Phase::Move, Button::Middle),
                _ => (Phase::Move, Button::Other(event.buttonNumber() as u8)),
            };
            let held = button == Button::None || core.button_is_down(button);
            let (phase, button) = if held { (phase, button) } else { (Phase::Hover, Button::None) };
            self.point(core, native, event, phase, button, self.at(native, event));
        }
        !(kind == NSEventType::LeftMouseDragged && self.bar_drag.get())
    }

    fn point(&self, core: &Core, native: &Native, event: &NSEvent, phase: Phase, button: Button, at: Point) {
        let clicks = if matches!(phase, Phase::Begin | Phase::End) { event.clickCount().clamp(0, 255) as u8 } else { 0 };
        let mods = keys::mods(event.modifierFlags());
        let pointer = Pointer { id: 0, kind: PointerKind::Mouse, phase, at, button, clicks, mods };
        core.push(Some(native.id), apple::instant(event.timestamp()), What::Pointer(pointer));
    }

    /// Where a press began a loop of AppKit's own, which had its release.
    fn cancel_press(&self, id: WindowId) {
        let Some(core) = self.core.upgrade() else { return };
        for button in [Button::Left, Button::Right, Button::Middle] {
            if core.button_is_down(button) {
                let at = Platform::pointer(self, id).unwrap_or_default();
                let mods = keys::mods(NSEvent::modifierFlags_class());
                let pointer = Pointer { id: 0, kind: PointerKind::Mouse, phase: Phase::Cancel, at, button, clicks: 0, mods };
                core.push(Some(id), Instant::now(), What::Pointer(pointer));
            }
        }
    }

    fn scrolled(&self, core: &Core, event: &NSEvent, native: Option<&Native>) {
        let Some(native) = native else { return };
        let coasting = !event.momentumPhase().is_empty();
        let what = What::Scroll {
            at: self.at(native, event),
            dx: event.scrollingDeltaX() as f32,
            dy: event.scrollingDeltaY() as f32,
            precise: event.hasPreciseScrollingDeltas(),
            coasting,
            phase: phase(if coasting { event.momentumPhase() } else { event.phase() }),
            mods: keys::mods(event.modifierFlags()),
        };
        core.push(Some(native.id), apple::instant(event.timestamp()), what);
    }

    /// Keeps half-typed text, and tells the input method it is over.
    fn finish_text(&self, id: WindowId) {
        if self.core.upgrade().is_some_and(|core| core.finish_text(id)) {
            self.discard(id);
        }
    }

    fn discard(&self, id: WindowId) {
        if let Some(context) = self.get(id).and_then(|native| native.view.inputContext()) {
            context.discardMarkedText();
        }
    }
}

fn phase(phase: NSEventPhase) -> Phase {
    if phase.contains(NSEventPhase::Began) {
        Phase::Begin
    } else if phase.contains(NSEventPhase::Ended) {
        Phase::End
    } else if phase.contains(NSEventPhase::Cancelled) {
        Phase::Cancel
    } else if phase.contains(NSEventPhase::MayBegin) {
        Phase::Hover
    } else {
        Phase::Move
    }
}

/// This layer's own events, among a program's others.
const WAKE: i16 = 0x7277;

fn post_wake(mtm: MainThreadMarker) {
    let wake = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::ZERO,
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        WAKE,
        0,
        0,
    );
    if let Some(wake) = wake {
        NSApplication::sharedApplication(mtm).postEvent_atStart(&wake, false);
    }
}

/// A run loop source runs without ending AppKit's wait for an event.
extern "C-unwind" fn woken(_: *mut c_void) {
    if let Some(mtm) = MainThreadMarker::new() {
        autoreleasepool(|_| post_wake(mtm));
    }
}

fn handle(view: NonNull<NSObject>) -> RawWindowHandle {
    RawWindowHandle::AppKit(AppKitWindowHandle::new(view.cast()))
}

impl Platform for Mac {
    fn pump(&self, until: Option<Instant>) {
        let Some(core) = self.core.upgrade() else { return };
        autoreleasepool(|_| self.open_text_menu());
        let mut first = true;
        loop {
            let more = autoreleasepool(|_| {
                let limit = match until {
                    _ if !first => NSDate::distantPast(),
                    Some(until) => NSDate::dateWithTimeIntervalSinceNow(until.saturating_duration_since(Instant::now()).as_secs_f64()),
                    None => NSDate::distantFuture(),
                };
                first = false;
                // SAFETY: a constant of Foundation's.
                let mode = unsafe { NSDefaultRunLoopMode };
                let event = self.app.nextEventMatchingMask_untilDate_inMode_dequeue(self.mask(), Some(&limit), mode, true);
                if let Some(event) = &event {
                    self.take(&core, event);
                }
                event.is_some()
            });
            if !more {
                break;
            }
        }
    }

    fn rouse(&self) {
        self.wake();
    }

    fn rouser(&self) -> Box<dyn Fn() + Send + Sync> {
        apple::run_loop::rouser(woken)
    }

    fn window(&self, id: WindowId) -> Option<Window> {
        self.get(id).map(|native| self.read(&native))
    }

    fn pointer(&self, id: WindowId) -> Option<Point> {
        let native = self.get(id)?;
        Some(apple::point(native.view.flip(native.window.mouseLocationOutsideOfEventStream())))
    }

    fn mods(&self) -> Option<Mods> {
        Some(keys::mods(NSEvent::modifierFlags_class()))
    }

    fn monitors(&self, out: &mut Vec<Monitor>) {
        self.read_monitors(out);
    }

    fn settings(&self) -> Settings {
        let workspace = NSWorkspace::sharedWorkspace();
        Settings {
            double_click: std::time::Duration::from_secs_f64(NSEvent::doubleClickInterval().clamp(0.0, 10.0)),
            scroll_bars_always: NSScroller::preferredScrollerStyle(self.mtm) == NSScrollerStyle::Legacy,
            reduce_motion: workspace.accessibilityDisplayShouldReduceMotion(),
            reduce_transparency: workspace.accessibilityDisplayShouldReduceTransparency(),
            increase_contrast: workspace.accessibilityDisplayShouldIncreaseContrast(),
            ..Settings::default()
        }
    }

    fn open(&self, id: WindowId, spec: &WindowSpec) -> Result<(), Unsupported> {
        self.open_window(id, spec);
        Ok(())
    }

    fn can(&self, _: Later) -> bool {
        true
    }

    fn make(&self, id: WindowId, later: Later) {
        autoreleasepool(|_| self.change(id, later));
    }

    fn title(&self, id: WindowId, title: &str) -> Result<(), Unsupported> {
        if let Some(native) = self.get(id) {
            native.window.setTitle(&objc2_foundation::NSString::from_str(title));
        }
        Ok(())
    }

    fn chrome(&self, id: WindowId, chrome: &Chrome) -> Result<(), Unsupported> {
        if let Some(native) = self.get(id) {
            self.set_chrome(&native, chrome);
        }
        Ok(())
    }

    fn surface(&self, id: WindowId) -> Option<Surface> {
        let view: Retained<objc2_app_kit::NSView> = self.get(id)?.view.clone().into_super();
        let responder: Retained<NSResponder> = view.into_super();
        Some(apple::view::surface(responder.into_super(), handle))
    }

    fn request_frame(&self, id: WindowId) {
        self.want_frame(id);
    }

    fn cursor(&self, to: Cursor) {
        let cursor = match to {
            Cursor::Text => NSCursor::IBeamCursor(),
            #[allow(deprecated)] // Its successor needs macOS 15.
            Cursor::LeftRight => NSCursor::resizeLeftRightCursor(),
            #[allow(deprecated)]
            Cursor::UpDown => NSCursor::resizeUpDownCursor(),
            Cursor::Hand => NSCursor::pointingHandCursor(),
            Cursor::No => NSCursor::operationNotAllowedCursor(),
            // AppKit has none of these to give.
            Cursor::Arrow | Cursor::DownRight | Cursor::UpRight | Cursor::Move => NSCursor::arrowCursor(),
        };
        cursor.set();
    }

    fn tell(&self, id: WindowId, tell: Tell) {
        let Some(native) = self.get(id) else { return };
        if tell.unmarked {
            self.discard(id);
        }
        if let Some(focus) = tell.focus {
            let view: &NSResponder = &native.view;
            native.window.makeFirstResponder(focus.then_some(view));
        }
        if tell.moved
            && let Some(context) = native.view.inputContext()
        {
            context.invalidateCharacterCoordinates();
        }
    }

    fn turned(&self, _: Option<Instant>) {
        self.held.set(false);
        self.menu_told.set(false);
    }

    fn stopped(&self) {
        if let Some(event) = self.quitting.take() {
            // SAFETY: the one `quit` put off, answered once.
            unsafe { NSAppleEventManager::sharedAppleEventManager().resumeWithSuspensionID(event) };
        }
    }

    fn open_popup(&self, id: WindowId, owner: WindowId, layer: Layer) -> Result<(), Unsupported> {
        self.popup(id, owner, layer);
        Ok(())
    }

    fn place_popup(&self, id: WindowId, to: Option<&Popup>) {
        if let Some(popup) = self.get(id) {
            self.place(&popup, to);
        }
    }

    fn popup_bounds(&self, owner: WindowId) -> Option<Rect> {
        // The screen that holds most of the owner: a popup doesn't reach onto
        // the next one, as a system menu doesn't.
        let native = self.get(owner)?;
        let usable = native.window.convertRectFromScreen(native.window.screen()?.visibleFrame());
        let top = native.view.flip(NSPoint::new(usable.origin.x, usable.origin.y + usable.size.height));
        Some(Rect::new(top.x as f32, top.y as f32, usable.size.width as f32, usable.size.height as f32))
    }

    fn set_menus(&self, menus: &[MenuItem]) -> Result<(), Unsupported> {
        autoreleasepool(|_| self.menu_bar(menus));
        Ok(())
    }

    fn open_menu(&self, id: WindowId, items: &[MenuItem], at: Point) -> Result<(), Unsupported> {
        let menu = self.menu(items, items.first().map_or(1, |item| item.level.max(1)), "");
        self.text_menu.replace(Some(menu::TextMenu { menu, window: id, at }));
        self.wake();
        Ok(())
    }

    fn copy(&self, to: Board, text: &str, html: &str) -> Result<(), Unsupported> {
        clipboard::copy(to, text, html)
    }

    fn paste(&self, from: Board, into: &mut String) -> Result<bool, Unsupported> {
        Ok(clipboard::paste(from, into))
    }

    fn has_text(&self, board: Board) -> bool {
        clipboard::has_text(board)
    }
}

impl Drop for Mac {
    fn drop(&mut self) {
        while let Some(native) = { self.windows.borrow().first().cloned() } {
            self.close(&native);
        }
        popup::stop_watching(&self.monitors.take());
        self.delegate.leave();
        self.app.setMainMenu(None);
        self.app.setDelegate(None);
    }
}

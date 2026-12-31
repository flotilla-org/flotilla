//! The example driven on a Mac by events posted to itself, for whoever wants
//! to see that it works without lending it a keyboard:
//!
//!     cargo run -p rigging-window --example window -- --drive <a folder>
//!
//! Its windows never take the keyboard, and the clipboard is left alone. It
//! says what it found, and leaves pictures in the folder.
use std::alloc::{GlobalAlloc, Layout, System};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSApplication, NSBitmapImageFileType, NSEvent, NSEventModifierFlags, NSEventType, NSGraphicsContext, NSMenu,
    NSMenuDidBeginTrackingNotification, NSTextInputClient, NSView, NSWindow,
};
use objc2_foundation::{
    NSDictionary, NSNotFound, NSNotification, NSNotificationCenter, NSPoint, NSRange, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rigging_window::{Board, Options, Stepper, Surface, Wait};

use crate::demo::{Demo, POPUP};

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: the system's own, counted.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Relaxed);
        // SAFETY: as the caller promises.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // SAFETY: as the caller promises.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

const NONE: NSEventModifierFlags = NSEventModifierFlags::empty();
const NOWHERE: NSRange = NSRange { location: NSNotFound as usize, length: 0 };

struct Drive {
    stepper: Stepper<Demo>,
    app: Retained<NSApplication>,
    window: Retained<NSWindow>,
    view: Retained<NSView>,
    folder: Option<String>,
    pictures: u32,
    failed: u32,
}

fn view_of(surface: &Surface) -> Retained<NSView> {
    let RawWindowHandle::AppKit(handle) = surface.window_handle().expect("a handle").as_raw() else { panic!("not AppKit's") };
    // SAFETY: the surface keeps the view, and this retains it.
    unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }.expect("a view")
}

fn mouse(window: &NSWindow, kind: NSEventType, at: NSPoint) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        at,
        NONE,
        0.0,
        window.windowNumber(),
        None,
        0,
        1,
        1.0,
    )
    .expect("an event")
}

fn every(seconds: f64, act: impl Fn(&NSTimer) + 'static) {
    // SAFETY: the run loop gives the timer.
    let act = RcBlock::new(move |timer: NonNull<NSTimer>| act(unsafe { timer.as_ref() }));
    // SAFETY: the main run loop, and a block that takes a timer.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(seconds, true, &act);
        NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }
}

pub fn drive(folder: Option<String>) {
    let mut stepper = Stepper::new(Options { accessory: true, activate: false }, Demo::new).expect("a Mac has windows");
    stepper.app().board = Board::Selection;
    let id = stepper.app().window();
    let view = view_of(&stepper.wm(|wm| wm.surface(id)).expect("a surface"));
    let window = view.window().expect("its window");
    let app = NSApplication::sharedApplication(MainThreadMarker::new().expect("the main thread"));
    let mut drive = Drive { stepper, app, window, view, folder, pictures: 0, failed: 0 };
    drive.pass(500);
    drive.picture("open");
    drive.typing();
    drive.accents();
    drive.half_typed();
    drive.popup();
    drive.menus();
    drive.clipboard();
    drive.wake();
    drive.resize();
    drive.idle();
    let quiet = !drive.app.isActive();
    drive.check("the program in front stayed there", quiet);
    let id = drive.stepper.app().window();
    drive.stepper.wm(|wm| wm.close(id));
    eprintln!("{} failed", drive.failed);
    std::process::exit((drive.failed != 0).into());
}

impl Drive {
    fn check(&mut self, what: &str, good: bool) {
        self.failed += u32::from(!good);
        println!("{} {what}", if good { "ok    " } else { "FAILED" });
    }

    fn pass(&mut self, milliseconds: u64) {
        let until = Instant::now() + Duration::from_millis(milliseconds);
        while Instant::now() < until && !matches!(self.stepper.step(Some(until)), Wait::Exit(_)) {}
    }

    fn picture(&mut self, name: &str) {
        let window = self.window.clone();
        self.picture_of(&window, name);
    }

    fn picture_of(&mut self, window: &NSWindow, name: &str) {
        self.pass(50);
        self.pictures += 1;
        shoot(self.folder.as_deref(), window, &format!("mac-{:02}-{name}", self.pictures));
    }

    fn key(&self, down: bool, characters: &str, plain: &str, code: u16, flags: NSEventModifierFlags, repeat: bool) {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            if down { NSEventType::KeyDown } else { NSEventType::KeyUp },
            NSPoint::ZERO,
            flags,
            0.0,
            self.window.windowNumber(),
            None,
            &NSString::from_str(characters),
            &NSString::from_str(plain),
            repeat,
            code,
        );
        self.app.postEvent_atStart(&event.expect("an event"), false);
    }

    fn press(&mut self, characters: &str, plain: &str, code: u16, flags: NSEventModifierFlags) {
        self.key(true, characters, plain, code, flags, false);
        self.key(false, characters, plain, code, flags, false);
        self.pass(20);
    }

    fn client(&self) -> Retained<ProtocolObject<dyn NSTextInputClient>> {
        self.view.inputContext().expect("a text input's view").client()
    }

    fn typing(&mut self) {
        for (characters, code) in [("h", 4), ("e", 14), ("l", 37), ("l", 37), ("o", 31), (" ", 49)] {
            self.press(characters, characters, code, NONE);
        }
        let text = self.stepper.app().text();
        self.check(&format!("typed keys are text: {text:?}"), text == "hello ");
        self.picture("typed");
    }

    fn accents(&mut self) {
        // A held key repeats, and the accent the user picks replaces it.
        self.key(true, "e", "e", 14, NONE, false);
        for _ in 0..3 {
            self.key(true, "e", "e", 14, NONE, true);
        }
        self.key(false, "e", "e", 14, NONE, false);
        self.pass(100);
        let text = self.stepper.app().text();
        println!("       a held e left {text:?}");
        let end = text.encode_utf16().count();
        // SAFETY: a string, as it wants.
        unsafe { self.client().insertText_replacementRange(&NSString::from_str("é"), NSRange::new(end - 1, 1)) };
        self.pass(20);
        let accented = self.stepper.app().text();
        self.check(&format!("an accent replaced the letter before it: {accented:?}"), accented.ends_with('é'));
        self.picture("accent");
        // Not a dead key: the input method has those only for the program in
        // front, and a made-up event for the letter after one isn't composed.
    }

    fn half_typed(&mut self) {
        let client = self.client();
        // SAFETY: strings, as both want.
        unsafe { client.setMarkedText_selectedRange_replacementRange(&NSString::from_str("にほんご"), NSRange::new(4, 0), NOWHERE) };
        self.picture("half-typed");
        self.check("half-typed text is marked", client.markedRange().length == 4);
        // SAFETY: as above.
        unsafe { client.insertText_replacementRange(&NSString::from_str("日本語"), NOWHERE) };
        self.pass(20);
        let text = self.stepper.app().text();
        self.check(&format!("and finished in its place: {text:?}"), text.ends_with("日本語") && !client.hasMarkedText());
    }

    fn popup(&mut self) {
        let height = self.view.bounds().size.height;
        // Its button in the window.
        let at = NSPoint::new(170.0, height - 30.0);
        for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
            self.app.postEvent_atStart(&mouse(&self.window, kind, at), false);
        }
        self.pass(200);
        let popup = self.stepper.app().popup();
        self.check("a press on the button opened the popup", popup.is_some());
        let Some(popup) = popup else { return };
        let panel = view_of(&self.stepper.wm(|wm| wm.surface(popup)).expect("a surface")).window().expect("a panel");
        let (inner, outer) = (panel.frame(), self.window.frame());
        self.check("it reaches past the window", inner.origin.x + inner.size.width > outer.origin.x + outer.size.width);
        self.picture("under-popup");
        self.picture_of(&panel, "popup");
        for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
            self.app.postEvent_atStart(&mouse(&panel, kind, NSPoint::new(20.0, 20.0)), false);
        }
        self.pass(100);
        let closed = self.stepper.app().popup().is_none();
        self.check("a press on it reached the program, which closed it", closed);
    }

    fn menus(&mut self) {
        let show = self.app.mainMenu().and_then(|bar| bar.itemAtIndex(2)).and_then(|item| item.submenu()).expect("the menu");
        show.performActionForItemAtIndex(1);
        self.pass(100);
        let opened = self.stepper.app().popup().is_some();
        self.check(&format!("a menu's item (command {POPUP}) opened the popup"), opened);
        show.performActionForItemAtIndex(1);
        show.performActionForItemAtIndex(0);
        self.pass(200);
        let first = self.stepper.app().window();
        let second = self.stepper.wm(|wm| wm.windows().map(|(id, _)| id).find(|id| *id != first));
        self.check("and another opened a second window", second.is_some());
        if let Some(second) = second {
            let window = view_of(&self.stepper.wm(|wm| wm.surface(second)).expect("a surface")).window().expect("its window");
            self.picture_of(&window, "second-window");
            window.performClose(None);
            self.pass(100);
            let gone = self.stepper.wm(|wm| wm.window(second).is_none());
            self.check("which its close button closed", gone);
        }

        let act = RcBlock::new(move |note: NonNull<NSNotification>| {
            // SAFETY: the centre gives a notification.
            let Some(menu) = unsafe { note.as_ref() }.object().and_then(|menu| menu.downcast::<NSMenu>().ok()) else { return };
            every(0.1, move |timer| {
                timer.invalidate();
                menu.performActionForItemAtIndex(0);
                menu.cancelTracking();
            });
        });
        let centre = NSNotificationCenter::defaultCenter();
        // SAFETY: a constant of AppKit's, and a block that takes a notification.
        let token =
            unsafe { centre.addObserverForName_object_queue_usingBlock(Some(NSMenuDidBeginTrackingNotification), None, None, &act) };
        let at = NSPoint::new(40.0, self.view.bounds().size.height - 80.0);
        self.app.postEvent_atStart(&mouse(&self.window, NSEventType::RightMouseDown, at), false);
        self.app.postEvent_atStart(&mouse(&self.window, NSEventType::RightMouseUp, at), false);
        self.pass(800);
        // SAFETY: what the centre gave.
        unsafe { centre.removeObserver((*token).as_ref()) };
        self.picture("after-text-menu");
    }

    fn clipboard(&mut self) {
        let mut had = String::new();
        let any = self.stepper.wm(|wm| wm.paste(Board::Selection, &mut had)).expect("a board");
        let before = self.stepper.app().text();
        let command = NSEventModifierFlags::Command;
        for (letter, code) in [("a", 0), ("c", 8), ("\u{f703}", 124), ("v", 9)] {
            self.press(letter, letter, code, if code == 124 { NONE } else { command });
        }
        let after = self.stepper.app().text();
        self.stepper.wm(|wm| wm.copy(Board::Selection, if any { &had } else { "" }, "")).expect("a board");
        self.check(&format!("copied and pasted: {after:?}"), after == before.repeat(2));
        self.picture("pasted");
    }

    fn wake(&mut self) {
        let before = self.stepper.app().woken;
        let show = self.app.mainMenu().and_then(|bar| bar.itemAtIndex(2)).and_then(|item| item.submenu()).expect("the menu");
        show.performActionForItemAtIndex(2);
        let began = Instant::now();
        while self.stepper.app().woken == before && began.elapsed() < Duration::from_secs(5) {
            self.stepper.step(Some(began + Duration::from_secs(5)));
        }
        let took = began.elapsed().as_millis();
        self.pass(50);
        let woken = self.stepper.app().woken - before;
        self.check(&format!("a thread's wakes came, as {woken}, after {took} ms"), woken >= 1 && took < 1000);
    }

    /// AppKit's own resizing, which keeps the loop to itself: only its display
    /// link brings turns.
    fn resize(&mut self) {
        let (window, app) = (self.window.clone(), self.app.clone());
        let before = window.frame();
        let turns = self.stepper.app().turns.get();
        let step = std::cell::Cell::new(0);
        let corner = NSPoint::new(before.size.width - 2.0, 2.0);
        app.postEvent_atStart(&mouse(&window, NSEventType::LeftMouseDown, corner), false);
        let folder = self.folder.clone();
        let posted = window.clone();
        every(0.02, move |timer| {
            step.set(step.get() + 1);
            let by = f64::from(step.get().min(20)) * 6.0;
            let height = posted.frame().size.height;
            // The window's bottom left moves down as it grows.
            let at = NSPoint::new(before.size.width - 2.0 + by, 2.0 - by + (height - before.size.height));
            let over = step.get() > 30;
            if step.get() == 28 {
                shoot(folder.as_deref(), &posted, "mac-resizing");
            }
            let kind = if over { NSEventType::LeftMouseUp } else { NSEventType::LeftMouseDragged };
            app.postEvent_atStart(&mouse(&posted, kind, at), false);
            if over {
                timer.invalidate();
            }
        });
        self.pass(1500);
        let after = window.frame();
        let turns = self.stepper.app().turns.get() - turns;
        let grew = (after.size.width - before.size.width, after.size.height - before.size.height);
        self.check(&format!("a drag of the corner grew it by {grew:?}, in {turns} turns"), grew.0 > 0.0 && turns > 10);
        self.picture("resized");
    }

    fn idle(&mut self) {
        self.pass(300);
        let (turns, allocations, time) = (self.stepper.app().turns.get(), ALLOCATIONS.load(Relaxed), processor());
        self.stepper.step(Some(Instant::now() + Duration::from_secs(3)));
        let (turns, allocations) = (self.stepper.app().turns.get() - turns, ALLOCATIONS.load(Relaxed) - allocations);
        let time = processor() - time;
        self.check(&format!("3 idle seconds: {turns} turns, {allocations} of our allocations, {time:?} of processor"), turns == 0);
    }
}

fn processor() -> Duration {
    // SAFETY: it reads a clock.
    unsafe extern "C" {
        safe fn clock() -> std::ffi::c_ulong;
    }
    Duration::from_micros(clock() as u64)
}

/// The window's own drawing of itself. A picture of the screen would take the
/// Screen Recording permission, and would show the blur too.
fn shoot(folder: Option<&str>, window: &NSWindow, name: &str) {
    let Some(folder) = folder else { return };
    let view = window.contentView().expect("a view");
    // SAFETY: a view keeps its superview, and it is used at once.
    let view = unsafe { view.superview() }.unwrap_or(view);
    let picture = view.bitmapImageRepForCachingDisplayInRect(view.bounds()).and_then(|picture| {
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&picture)?;
        view.layer()?.renderInContext(&context.CGContext());
        // SAFETY: a PNG needs no properties.
        unsafe { picture.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }
    });
    let kept = picture.is_some_and(|picture| std::fs::write(format!("{folder}/{name}.png"), picture.to_vec()).is_ok());
    if !kept {
        println!("       no picture of {name}");
    }
}

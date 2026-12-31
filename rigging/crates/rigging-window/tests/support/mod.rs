use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Imp, ProtocolObject, Sel};
use objc2::{AnyThread, ClassType, DefinedClass, MainThreadMarker, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rigging_window::*;

use crate::line::Line;

pub const NO_FLAGS: NSEventModifierFlags = NSEventModifierFlags::empty();
pub const NONE: NSRange = NSRange { location: NSNotFound as usize, length: 0 };

pub struct Program {
    pub window: WindowId,
    pub line: Option<Line>,
    pub seen: Vec<What>,
    pub typed: String,
    pub turns: u32,
    pub on_key: Option<fn(&mut Program, Key)>,
}

impl App for Program {
    fn turn(&mut self, _: &mut Wm, events: Events<'_>) -> Wait {
        self.turns += 1;
        for event in events.list {
            self.seen.push(event.what);
            match event.what {
                What::Text { text, .. } => self.typed.push_str(events.text(&text)),
                What::Key { key, down: true, .. } => {
                    if let Some(on_key) = self.on_key {
                        on_key(self, key);
                    }
                }
                _ => {}
            }
        }
        Wait::ForEvent
    }

    fn text(&mut self, _: WindowId) -> Option<&mut dyn TextInput> {
        self.line.as_mut().map(|line| line as _)
    }
}

pub struct Test {
    pub stepper: Stepper<Program>,
    pub id: WindowId,
    pub app: Retained<NSApplication>,
    pub window: Retained<NSWindow>,
    pub view: Retained<NSView>,
}

pub fn view_of(surface: &Surface) -> Retained<NSView> {
    let RawWindowHandle::AppKit(handle) = surface.window_handle().expect("a handle").as_raw() else { panic!("not AppKit's") };
    // SAFETY: the surface keeps the view, and this retains it.
    unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }.expect("a view")
}

pub fn write(client: &ProtocolObject<dyn NSTextInputClient>, text: &str, over: NSRange) {
    // SAFETY: a string, as the method wants.
    unsafe { client.insertText_replacementRange(&NSString::from_str(text), over) };
}

type OpenMenu = extern "C-unwind" fn(&NSMenu, Sel, *const NSMenuItem, NSPoint, *const NSView) -> Bool;

/// Stands in for AppKit's menu: while one is open, whatever is typed on the
/// Mac goes to it, and someone may be typing.
extern "C-unwind" fn open_menu(menu: &NSMenu, _: Sel, _: *const NSMenuItem, _: NSPoint, _: *const NSView) -> Bool {
    let centre = NSNotificationCenter::defaultCenter();
    // SAFETY: constants of AppKit's, with the menu each is about.
    unsafe { centre.postNotificationName_object(NSMenuDidBeginTrackingNotification, Some(menu)) };
    let soon = NSDate::dateWithTimeIntervalSinceNow(0.05);
    while soon.timeIntervalSinceNow() > 0.0 {
        // SAFETY: a mode of AppKit's.
        NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSEventTrackingRunLoopMode }, &soon);
    }
    // SAFETY: as above.
    unsafe { centre.postNotificationName_object(NSMenuDidEndTrackingNotification, Some(menu)) };
    Bool::YES
}

fn open_no_real_menu() {
    let method = NSMenu::class().instance_method(sel!(popUpMenuPositioningItem:atLocation:inView:)).expect("AppKit's method");
    // SAFETY: a function with the method's own arguments and result.
    unsafe { method.set_implementation(std::mem::transmute::<OpenMenu, Imp>(open_menu)) };
}

impl Test {
    pub fn new(line: Option<Line>) -> Self {
        open_no_real_menu();
        let options = Options { accessory: true, activate: false };
        let stepper = Stepper::new(options, |wm| {
            let spec = WindowSpec { title: "Test", size: Size::new(400.0, 300.0), ..WindowSpec::default() };
            let window = wm.open(&spec).expect("a window");
            Program { window, line, seen: vec![], typed: String::new(), turns: 0, on_key: None }
        })
        .expect("a Mac has windows");
        let id = stepper.app().window;
        let view = view_of(&stepper.wm(|wm| wm.surface(id)).expect("a surface"));
        let window = view.window().expect("its window");
        let app = NSApplication::sharedApplication(MainThreadMarker::new().expect("the main thread"));
        let mut test = Self { stepper, id, app, window, view };
        test.drain();
        test.stepper.app().seen.clear();
        test
    }

    /// Waits for a turn.
    pub fn step(&mut self) {
        self.stepper.step(None);
    }

    /// Takes in what there is already, for as many turns as that needs.
    pub fn drain(&mut self) {
        loop {
            let turns = self.stepper.app().turns;
            self.stepper.step(Some(Instant::now()));
            if self.stepper.app().turns == turns {
                break;
            }
        }
    }

    pub fn seen(&mut self) -> Vec<What> {
        std::mem::take(&mut self.stepper.app().seen)
    }

    pub fn pointers(&mut self) -> Vec<Pointer> {
        let seen = self.seen();
        seen.into_iter().filter_map(|what| if let What::Pointer(pointer) = what { Some(pointer) } else { None }).collect()
    }

    pub fn line(&mut self) -> String {
        self.stepper.app().line.as_ref().expect("a line").string()
    }

    pub fn is_first_responder(&self, responder: &NSResponder) -> bool {
        self.window.firstResponder().is_some_and(|first| std::ptr::eq(&*first, responder))
    }

    /// The view, as the system's text input has it.
    pub fn client(&self) -> Retained<ProtocolObject<dyn NSTextInputClient>> {
        self.view.inputContext().expect("a text input's view").client()
    }

    pub fn notify(&self, name: &NSNotificationName, from: Option<&AnyObject>) {
        // SAFETY: the object is what AppKit's own has.
        unsafe { NSNotificationCenter::defaultCenter().postNotificationName_object(name, from) };
    }

    pub fn post_key(&self, down: bool, characters: &str, code: u16, flags: NSEventModifierFlags) {
        self.post(if down { NSEventType::KeyDown } else { NSEventType::KeyUp }, characters, code, flags);
    }

    pub fn post_flags(&self, code: u16, flags: NSEventModifierFlags) {
        self.post(NSEventType::FlagsChanged, "", code, flags);
    }

    fn post(&self, kind: NSEventType, characters: &str, code: u16, flags: NSEventModifierFlags) {
        let characters = NSString::from_str(characters);
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind, NSPoint::ZERO, flags, 0.0, self.window.windowNumber(), None, &characters, &characters, false, code,
        );
        self.app.postEvent_atStart(&event.expect("an event"), false);
    }

    /// Presses and lets go, and waits for a turn.
    pub fn press(&mut self, characters: &str, code: u16, flags: NSEventModifierFlags) {
        self.post_key(true, characters, code, flags);
        self.post_key(false, characters, code, flags);
        self.step();
    }

    /// AppKit passes a posted position through the display's transform, which
    /// is wrong until the window server has caught up with a new window. Tries
    /// one until it is where the program is to hear of it.
    pub fn place_events_in(&mut self, window: &NSWindow, posted: NSPoint, heard: Point) {
        while self.pointers().last().is_none_or(|pointer| pointer.at != heard) {
            self.post_mouse_in(window, NSEventType::MouseMoved, posted, 0);
            self.step();
        }
    }

    pub fn place_events(&mut self) {
        let height = self.view.bounds().size.height;
        self.place_events_in(&self.window.clone(), NSPoint::new(11.0, height - 53.0), Point::new(11.0, 53.0));
    }

    pub fn post_mouse(&self, kind: NSEventType, at: Point, clicks: isize) {
        let height = self.view.bounds().size.height;
        self.post_mouse_in(&self.window, kind, NSPoint::new(at.x.into(), height - f64::from(at.y)), clicks);
    }

    pub fn post_mouse_in(&self, window: &NSWindow, kind: NSEventType, at: NSPoint, clicks: isize) {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            at,
            NO_FLAGS,
            0.0,
            window.windowNumber(),
            None,
            0,
            clicks,
            1.0,
        );
        self.app.postEvent_atStart(&event.expect("an event"), false);
    }

    /// Does this once, when a menu is open and its loop is
    /// running, which only what it runs can end.
    pub fn while_tracking(&self, act: impl Fn(&NSMenu) + 'static) {
        let open = Rc::new(RefCell::new(None));
        let opened = open.clone();
        let began = RcBlock::new(move |note: NonNull<NSNotification>| {
            // SAFETY: the centre gives a notification.
            opened.replace(unsafe { note.as_ref() }.object().and_then(|menu| menu.downcast::<NSMenu>().ok()));
        });
        let centre = NSNotificationCenter::defaultCenter();
        // SAFETY: a constant of AppKit's, and a block that takes a notification.
        let token =
            unsafe { centre.addObserverForName_object_queue_usingBlock(Some(NSMenuDidBeginTrackingNotification), None, None, &began) };
        let round = RcBlock::new(move |timer: NonNull<NSTimer>| {
            if let Some(menu) = open.take() {
                act(&menu);
                // SAFETY: the run loop gives the timer; and what the centre gave.
                unsafe {
                    timer.as_ref().invalidate();
                    NSNotificationCenter::defaultCenter().removeObserver((*token).as_ref());
                }
            }
        });
        // SAFETY: the main run loop, and a block that takes a timer.
        unsafe {
            let timer = NSTimer::timerWithTimeInterval_repeats_block(0.0, true, &round);
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
    }

    ////////////////////////////////
    // Fingers

    fn recognizer(&self) -> Retained<NSGestureRecognizer> {
        // SAFETY: used at once.
        let frame = unsafe { self.view.superview() }.expect("a frame view");
        let all = frame.gestureRecognizers();
        all.iter().find(|each| each.class().name().to_bytes() == b"RiggingWindowTouches").expect("the window's touches")
    }

    pub fn reset_touches(&self) {
        // SAFETY: AppKit's own call.
        unsafe { msg_send![&self.recognizer(), reset] }
    }

    /// Only AppKit makes touches, and only for a touch screen on macOS 27, so
    /// these stand in for them.
    pub fn touch(&mut self, phase: NSTouchPhase, fingers: &[(&'static str, NSTouchPhase, f64, f64)]) -> Vec<Pointer> {
        let height = self.view.bounds().size.height;
        let touches = fingers.iter().map(|(name, phase, x, y)| {
            let this = TestTouch::alloc().set_ivars((*name, *phase, NSPoint::new(*x, height - y)));
            // SAFETY: the superclass's own init.
            unsafe { msg_send![super(this), init] }
        });
        let this = TestEvent::alloc().set_ivars(touches.collect());
        // SAFETY: the superclass's own init.
        let event: Retained<TestEvent> = unsafe { msg_send![super(this), init] };
        let recognizer = self.recognizer();
        match phase {
            NSTouchPhase::Began => recognizer.touchesBeganWithEvent(&event),
            NSTouchPhase::Moved => recognizer.touchesMovedWithEvent(&event),
            NSTouchPhase::Ended => recognizer.touchesEndedWithEvent(&event),
            _ => recognizer.touchesCancelledWithEvent(&event),
        }
        self.drain();
        self.pointers()
    }
}

define_class!(
    // SAFETY: only the methods below are asked of it, and it has no Drop.
    #[unsafe(super(NSTouch))]
    #[name = "RiggingWindowTestTouch"]
    #[ivars = (&'static str, NSTouchPhase, NSPoint)]
    pub struct TestTouch;

    impl TestTouch {
        #[unsafe(method(phase))]
        fn phase(&self) -> NSTouchPhase {
            self.ivars().1
        }

        // A new object each time, as AppKit's may be.
        #[unsafe(method_id(identity))]
        fn identity(&self) -> Retained<AnyObject> {
            NSString::from_str(&format!("finger {}", self.ivars().0)).into()
        }

        #[unsafe(method(locationInView:))]
        fn location(&self, view: Option<&NSView>) -> NSPoint {
            view.map_or(self.ivars().2, |view| view.convertPoint_fromView(self.ivars().2, None))
        }
    }
);

define_class!(
    // SAFETY: as above.
    #[unsafe(super(NSEvent))]
    #[name = "RiggingWindowTestEvent"]
    #[ivars = Vec<Retained<TestTouch>>]
    pub struct TestEvent;

    impl TestEvent {
        #[unsafe(method(timestamp))]
        fn timestamp(&self) -> NSTimeInterval {
            NSProcessInfo::processInfo().systemUptime()
        }

        #[unsafe(method_id(touchesMatchingPhase:inView:))]
        fn touches(&self, phase: NSTouchPhase, _: Option<&NSView>) -> Retained<NSSet<NSTouch>> {
            let all = self.ivars().iter().filter(|touch| phase.contains(touch.ivars().1));
            NSSet::from_retained_slice(&all.map(|touch| touch.clone().into_super()).collect::<Vec<_>>())
        }
    }
);

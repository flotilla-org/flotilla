//! The iPad and iPhone. UIKit owns the loop, so the layer has its turns from
//! an observer that runs just before the loop sleeps.
mod scene;
mod text;
mod view;

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::rc::{Rc, Weak};
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, ProtocolObject};
use objc2::{ClassType, MainThreadMarker, sel};
use objc2_core_foundation::{
    CFAbsoluteTimeGetCurrent, CFRetained, CFRunLoop, CFRunLoopActivity, CFRunLoopObserver, CFRunLoopTimer, CGRect, kCFRunLoopCommonModes,
};
use objc2_foundation::{NSArray, NSDictionary, NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes, NSString, ns_string};
use objc2_quartz_core::CADisplayLink;
use objc2_ui_kit::{
    UIAccessibilityDarkerSystemColorsEnabled, UIAccessibilityIsReduceMotionEnabled, UIAccessibilityIsReduceTransparencyEnabled,
    UIApplication, UICoordinateSpace, UIPasteboard, UIResponder, UIScene, UISceneActivationState, UITraitEnvironment, UIView, UIWindow,
    UIWindowScene,
};
use raw_window_handle::{RawWindowHandle, UiKitWindowHandle};

use crate::core::Core;
use crate::platform::{Later, Platform};
use crate::text::Tell;
use crate::window::covered;
use crate::{App, Board, Insets, Options, Point, Settings, Surface, Unsupported, Wait, Window, WindowId, WindowSpec, Wm, apple};

type Start = Box<dyn FnOnce(&Core)>;

thread_local! {
    /// Until the first scene is there, which is when the program starts.
    static START: RefCell<Option<Start>> = const { RefCell::new(None) };
    /// UIKit makes its delegates itself, and can't be given this.
    static UI: OnceCell<Rc<Ui>> = const { OnceCell::new() };
}

pub(crate) fn run<A: App + 'static>(_: Options, start: impl FnOnce(&mut Wm) -> A + 'static) -> ! {
    let mtm = MainThreadMarker::new().expect("windows belong to the main thread");
    let start: Start = Box::new(move |core| drop(core.start(start)));
    START.with(|slot| slot.replace(Some(start)));
    let delegate = NSString::from_class(scene::AppDelegate::class());
    UIApplication::main(None, Some(&delegate), mtm)
}

pub(crate) fn stepped(_: Options) -> Result<(Rc<Core>, Rc<dyn Platform>), Unsupported> {
    Err(Unsupported)
}

fn with(act: impl FnOnce(&Ui, &Core)) {
    let ui = UI.with(|ui| ui.get().cloned());
    if let Some(ui) = ui
        && let Some(core) = ui.core.upgrade()
    {
        act(&ui, &core);
    }
}

struct Native {
    id: WindowId,
    scene: Retained<UIWindowScene>,
    window: Retained<UIWindow>,
    /// What is drawn in. It has the touches, and the keys that nothing types.
    view: Retained<view::View>,
    /// Over it, and unseen: what the keyboard writes to.
    text: Retained<text::Text>,
    link: RefCell<Option<Retained<CADisplayLink>>>,
    pointer: Cell<Option<Point>>,
    paused: Cell<bool>,
    background: Cell<bool>,
}

struct Ui {
    core: Weak<Core>,
    /// Keeps it, as nothing else does.
    keep: OnceCell<Rc<Core>>,
    mtm: MainThreadMarker,
    windows: RefCell<Vec<Rc<Native>>>,
    /// A scene that no window has yet.
    connecting: RefCell<Option<Retained<UIWindowScene>>>,
    timer: CFRetained<CFRunLoopTimer>,
    /// Where the on-screen keyboard is, on the screen.
    keyboard: Cell<CGRect>,
    /// The layer is moving the keyboard's focus itself.
    focusing: Cell<bool>,
    fingers: Cell<u32>,
}

/// Longer than any device stays on.
const NEVER: f64 = 1e10;

/// Makes the layer once UIKit is up, and starts the program on this scene.
fn launch(mtm: MainThreadMarker, scene: Retained<UIWindowScene>, start: Start) {
    let mut ui = None;
    let core = Core::new(|core| {
        let new = Rc::new(Ui {
            core,
            keep: OnceCell::new(),
            mtm,
            windows: RefCell::default(),
            connecting: RefCell::new(Some(scene)),
            timer: timer(),
            keyboard: Cell::new(CGRect::ZERO),
            focusing: Cell::new(false),
            fingers: Cell::new(0),
        });
        ui = Some(new.clone());
        new
    });
    let ui = ui.expect("just made");
    UI.with(|slot| slot.set(ui.clone()).ok());
    ui.keep.set(core.clone()).ok();
    observe();
    start(&core);
}

/// Goes off when a turn is due. That is enough to bring one, as the loop then
/// goes round to the observer.
fn timer() -> CFRetained<CFRunLoopTimer> {
    extern "C-unwind" fn due(_: *mut CFRunLoopTimer, _: *mut c_void) {}
    // SAFETY: there is no context, and `due` uses none.
    let timer = unsafe { CFRunLoopTimer::new(None, NEVER, NEVER, 0, 0, Some(due), ptr::null_mut()) }.expect("a timer");
    // SAFETY: a constant of Core Foundation's.
    main_loop().add_timer(Some(&timer), unsafe { kCFRunLoopCommonModes });
    timer
}

/// Before Core Animation's own observer (2000000), so that what a turn draws
/// is on screen with whatever UIKit changed.
fn observe() {
    extern "C-unwind" fn sleeping(_: *mut CFRunLoopObserver, _: CFRunLoopActivity, _: *mut c_void) {
        with(|_, core| {
            core.pass();
            if let Wait::Exit(code) = core.wait() {
                std::process::exit(code);
            }
        });
    }
    let before = CFRunLoopActivity::BeforeWaiting.0;
    // SAFETY: there is no context, and `sleeping` uses none.
    let observer = unsafe { CFRunLoopObserver::new(None, before, true, 0, Some(sleeping), ptr::null_mut()) };
    // SAFETY: a constant of Core Foundation's.
    main_loop().add_observer(observer.as_deref(), unsafe { kCFRunLoopCommonModes });
}

fn main_loop() -> CFRetained<CFRunLoop> {
    CFRunLoop::main().expect("the main run loop")
}

extern "C-unwind" fn woken(_: *mut c_void) {}

fn handle(view: NonNull<NSObject>) -> RawWindowHandle {
    RawWindowHandle::UiKit(UiKitWindowHandle::new(view.cast()))
}

impl Ui {
    fn get(&self, id: WindowId) -> Option<Rc<Native>> {
        self.windows.borrow().iter().find(|native| native.id == id).cloned()
    }

    fn of(&self, scene: &UIScene) -> Option<Rc<Native>> {
        self.windows.borrow().iter().find(|native| ptr::addr_eq(&raw const *native.scene, scene)).cloned()
    }

    fn has_text(&self, id: WindowId) -> bool {
        self.core.upgrade().is_some_and(|core| core.has_input(id))
    }

    fn make_window(&self, id: WindowId, scene: Retained<UIWindowScene>) {
        let native = view::make(self.mtm, id, scene);
        self.windows.borrow_mut().push(Rc::new(native));
    }

    fn drop_window(&self, native: &Native) {
        self.windows.borrow_mut().retain(|other| other.id != native.id);
        if let Some(link) = native.link.take() {
            link.invalidate();
        }
        native.window.setHidden(true);
        native.window.setRootViewController(None);
        native.window.setWindowScene(None);
    }

    /// The keyboard as the window has it. The system gives it on the screen,
    /// which a window need not fill.
    fn covered(&self, native: &Native) -> f32 {
        let keyboard = self.keyboard.get();
        if keyboard.size.height <= 0.0 {
            return 0.0;
        }
        let view: &UIView = &native.view;
        let view: &ProtocolObject<dyn UICoordinateSpace> = ProtocolObject::from_ref(view);
        let on_view = native.window.screen().coordinateSpace().convertRect_toCoordinateSpace(keyboard, view);
        let at = apple::point(on_view.origin);
        let size = apple::size(on_view.size);
        covered(apple::size(native.view.bounds().size), crate::Rect::new(at.x, at.y, size.width, size.height))
    }

    fn focus(&self, native: &Native, on_text: bool) {
        self.focusing.set(true);
        let to: &UIResponder = if on_text { &native.text } else { &native.view };
        to.becomeFirstResponder();
        self.focusing.set(false);
    }
}

impl Platform for Ui {
    // UIKit waits. Nothing calls this.
    fn pump(&self, _: Option<Instant>) {}

    fn rouse(&self) {
        main_loop().wake_up();
    }

    fn rouser(&self) -> Box<dyn Fn() + Send + Sync> {
        apple::run_loop::rouser(woken)
    }

    fn window(&self, id: WindowId) -> Option<Window> {
        let native = self.get(id)?;
        let (window, view) = (&native.window, &native.view);
        let safe = view.safeAreaInsets();
        let state = native.scene.activationState();
        let shown = !window.isHidden();
        let screen = window.screen();
        let geometry = native.scene.effectiveGeometry();
        let resizing = geometry.respondsToSelector(sel!(isInteractivelyResizing)) && geometry.isInteractivelyResizing();
        Some(Window {
            size: apple::size(view.bounds().size),
            // SAFETY: on the main thread, as traits want.
            scale: unsafe { window.traitCollection().displayScale() } as f32,
            safe: Insets { left: safe.left as f32, top: safe.top as f32, right: safe.right as f32, bottom: safe.bottom as f32 },
            keyboard: self.covered(&native),
            fullscreen: window.bounds().size == screen.bounds().size,
            focused: shown && window.isKeyWindow() && state == UISceneActivationState::ForegroundActive,
            shown,
            visible: shown && !native.background.get() && state != UISceneActivationState::Unattached,
            resizing,
            refresh_hz: screen.maximumFramesPerSecond() as f32,
            ..Window::default()
        })
    }

    fn pointer(&self, id: WindowId) -> Option<Point> {
        self.get(id)?.pointer.get()
    }

    fn settings(&self) -> Settings {
        Settings {
            reduce_motion: UIAccessibilityIsReduceMotionEnabled(),
            reduce_transparency: UIAccessibilityIsReduceTransparencyEnabled(),
            increase_contrast: UIAccessibilityDarkerSystemColorsEnabled(),
            ..Settings::default()
        }
    }

    fn open(&self, id: WindowId, spec: &WindowSpec) -> Result<(), Unsupported> {
        let scene = self.connecting.take().ok_or(Unsupported)?;
        self.make_window(id, scene);
        self.title(id, spec.title)
    }

    fn can(&self, later: Later) -> bool {
        matches!(later, Later::Shown(_) | Later::Focus | Later::Close)
    }

    fn make(&self, id: WindowId, later: Later) {
        let Some(native) = self.get(id) else { return };
        match later {
            Later::Shown(true) => native.window.makeKeyAndVisible(),
            Later::Shown(false) => native.window.setHidden(true),
            Later::Focus => native.window.makeKeyWindow(),
            Later::Close => {
                self.drop_window(&native);
                let app = UIApplication::sharedApplication(self.mtm);
                app.requestSceneSessionDestruction_options_errorHandler(&native.scene.session(), None, None);
            }
            _ => {}
        }
    }

    fn title(&self, id: WindowId, title: &str) -> Result<(), Unsupported> {
        if let Some(native) = self.get(id) {
            native.scene.setTitle(Some(&NSString::from_str(title)));
        }
        Ok(())
    }

    fn surface(&self, id: WindowId) -> Option<Surface> {
        let view: Retained<UIView> = self.get(id)?.view.clone().into_super();
        let responder: Retained<UIResponder> = view.into_super();
        Some(apple::view::surface(responder.into_super(), handle))
    }

    fn request_frame(&self, id: WindowId) {
        let Some(native) = self.get(id) else { return };
        let mut link = native.link.borrow_mut();
        if link.is_none() {
            // SAFETY: the view has the action, and it takes a link.
            let new = unsafe { CADisplayLink::displayLinkWithTarget_selector(&native.view, sel!(refresh:)) };
            // SAFETY: the main run loop, on the main thread, and a constant.
            unsafe { new.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
            *link = Some(new);
        }
        if let Some(link) = &*link {
            link.setPaused(false);
        }
    }

    fn tell(&self, id: WindowId, tell: Tell) {
        let Some(native) = self.get(id) else { return };
        if let Some(kind) = tell.kind {
            native.text.set_kind(kind);
        }
        if tell.unmarked || tell.edited || tell.moved {
            native.text.changed(tell.unmarked || tell.edited);
        }
        match tell.focus {
            Some(on_text) => self.focus(&native, on_text),
            None if tell.kind.is_some() => native.text.reloadInputViews(),
            None => {}
        }
    }

    fn turned(&self, wait: Option<Instant>, _: bool) {
        let after = wait.map_or(NEVER, |wait| wait.saturating_duration_since(Instant::now()).as_secs_f64());
        self.timer.set_next_fire_date(CFAbsoluteTimeGetCurrent() + after);
        // Keys go nowhere without a first responder.
        for index in 0.. {
            let Some(native) = self.windows.borrow().get(index).cloned() else { break };
            let has_one = native.view.isFirstResponder() || native.text.isFirstResponder();
            if !has_one && !native.window.isHidden() && !native.background.get() {
                self.focus(&native, false);
            }
        }
    }

    fn copy(&self, to: Board, text: &str, html: &str) -> Result<(), Unsupported> {
        if to != Board::Clipboard {
            return Err(Unsupported);
        }
        let mut names = vec![];
        let mut values: Vec<Retained<AnyObject>> = vec![];
        for (name, value) in [(ns_string!("public.utf8-plain-text"), text), (ns_string!("public.html"), html)] {
            if !value.is_empty() {
                names.push(name);
                values.push(NSString::from_str(value).into());
            }
        }
        let items = if names.is_empty() {
            NSArray::new()
        } else {
            NSArray::from_retained_slice(&[NSDictionary::from_retained_objects(&names, &values)])
        };
        // SAFETY: strings, which both types take.
        unsafe { UIPasteboard::generalPasteboard().setItems(&items) };
        Ok(())
    }

    fn paste(&self, from: Board, into: &mut String) -> Result<bool, Unsupported> {
        if from != Board::Clipboard {
            return Err(Unsupported);
        }
        // SAFETY: on the main thread, as the pasteboard wants.
        let text = unsafe { UIPasteboard::generalPasteboard().string() };
        if let Some(text) = &text {
            into.push_str(&text.to_string());
        }
        Ok(text.is_some())
    }

    fn has_text(&self, board: Board) -> bool {
        // SAFETY: as above.
        board == Board::Clipboard && unsafe { UIPasteboard::generalPasteboard().hasStrings() }
    }
}

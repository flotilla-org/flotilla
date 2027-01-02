//! Windows: making them, what is so of them, and changing them.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{MainThreadOnly, msg_send, sel};
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSBackingStoreType, NSModalResponseCancel, NSPasteboardTypeFileURL, NSScreen, NSWindow, NSWindowButton,
    NSWindowOcclusionState, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{NSArray, NSNumber, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize, NSString, ns_string};
use objc2_quartz_core::CADisplayLink;

use super::delegate::{Of, WindowDelegate};
use super::popup::Parts;
use super::touch::Touches;
use super::view::{self, View};
use super::{Mac, Native};
use crate::platform::Later;
use crate::{Chrome, Monitor, MonitorId, Options, Point, Rect, What, Window, WindowId, WindowSpec, apple};

/// How far the system's buttons reach where they don't say.
const BUTTONS: f32 = 88.0;

pub(super) enum Frame {
    System,
    None,
    Own { bar: f32, controls: Vec<Rect>, system_buttons: bool },
}

impl Native {
    pub(super) fn popup(id: WindowId, window: Retained<NSWindow>, view: Retained<View>, parts: Parts) -> Self {
        Self::new(id, window, view, None, Some(parts))
    }

    fn new(
        id: WindowId,
        window: Retained<NSWindow>,
        view: Retained<View>,
        delegate: Option<Retained<WindowDelegate>>,
        popup: Option<Parts>,
    ) -> Self {
        Self {
            id,
            window,
            view,
            delegate,
            popup,
            chrome: RefCell::new(Frame::System),
            resizable: true,
            link: RefCell::default(),
            frame_wanted: Cell::new(false),
            resizing: Cell::new(false),
        }
    }

    pub(super) fn owns(&self, window: &NSWindow) -> bool {
        std::ptr::eq(&*self.window, window)
    }

    fn fullscreen(&self) -> bool {
        self.window.styleMask().contains(NSWindowStyleMask::FullScreen)
    }

    /// On the bar the program draws, and not on one of its controls.
    pub(super) fn on_bar(&self, at: Point) -> bool {
        match &*self.chrome.borrow() {
            Frame::Own { bar, controls, .. } => at.y <= *bar && !controls.iter().any(|rect| rect.contains(at)),
            _ => false,
        }
    }

    pub(super) fn on_own_control(&self, at: Point) -> bool {
        match &*self.chrome.borrow() {
            Frame::Own { bar, controls, .. } => at.y <= *bar && controls.iter().any(|rect| rect.contains(at)),
            _ => false,
        }
    }

    fn button(&self, button: NSWindowButton) -> Option<Rect> {
        let button = self.window.standardWindowButton(button)?;
        // SAFETY: a view keeps its superview, and it is used at once.
        let above = unsafe { button.superview() }?;
        let rect = self.view.convertRect_fromView(button.frame(), Some(&above));
        let top = self.view.flip(NSPoint::new(rect.origin.x, rect.origin.y + rect.size.height));
        Some(Rect::new(top.x as f32, top.y as f32, rect.size.width as f32, rect.size.height as f32))
    }

    pub(super) fn system_buttons(&self) -> Option<Rect> {
        if !matches!(&*self.chrome.borrow(), Frame::Own { system_buttons: true, .. }) || self.fullscreen() {
            return None;
        }
        let close = self.button(NSWindowButton::CloseButton)?;
        let zoom = self.button(NSWindowButton::ZoomButton)?;
        let (x, y) = (close.x.min(zoom.x), close.y.min(zoom.y));
        Some(Rect::new(x, y, close.right().max(zoom.right()) - x, close.bottom().max(zoom.bottom()) - y))
    }

    // AppKit keeps this private (16 on macOS 26 for a titled window), so it is
    // asked only of a window that answers.
    fn corner_radius(&self) -> f32 {
        let ask: Sel = sel!(_cornerRadius);
        if self.fullscreen() || !self.window.respondsToSelector(ask) {
            return 0.0;
        }
        // SAFETY: it takes nothing and gives a CGFloat, on every macOS so far.
        let radius: f64 = unsafe { msg_send![&*self.window, _cornerRadius] };
        if radius > 0.0 && radius < 64.0 { radius as f32 } else { 0.0 }
    }
}

impl Mac {
    /// Where the system's buttons take a press: they, and the space around them.
    pub(super) fn on_system_buttons(&self, native: &Native, at: Point) -> bool {
        let bar = match &*native.chrome.borrow() {
            Frame::Own { bar, system_buttons: true, .. } => *bar,
            _ => return false,
        };
        let width = native.system_buttons().map_or(BUTTONS, |rect| BUTTONS.max(rect.right() + 16.0));
        !native.fullscreen() && (0.0..=bar).contains(&at.y) && (0.0..width).contains(&at.x)
    }

    /// Between AppKit's desktop, which runs up from the primary screen's bottom
    /// left, and the program's, which runs down from its top left.
    fn desktop(&self, rect: NSRect) -> Rect {
        let top = self.primary_height.get() - (rect.origin.y + rect.size.height);
        Rect::new(rect.origin.x as f32, top as f32, rect.size.width as f32, rect.size.height as f32)
    }

    fn put(&self, native: &Native, at: Point) {
        native.window.setFrameTopLeftPoint(NSPoint::new(at.x.into(), self.primary_height.get() - f64::from(at.y)));
    }

    pub(super) fn open_window(&self, id: WindowId, spec: &WindowSpec) {
        let mut style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable;
        if spec.chrome == Chrome::None {
            style = NSWindowStyleMask::Borderless;
        }
        style.set(NSWindowStyleMask::Resizable, spec.resizable);
        let rect = NSRect::new(NSPoint::ZERO, NSSize::new(spec.size.width.into(), spec.size.height.into()));
        let window = view::Window::alloc(self.mtm).set_ivars(());
        // SAFETY: NSWindow's own init.
        let window: Retained<view::Window> = unsafe {
            msg_send![super(window), initWithContentRect: rect, styleMask: style, backing: NSBackingStoreType::Buffered, defer: false]
        };
        let window = window.into_super();
        // SAFETY: `Native` keeps it, so AppKit must not release it.
        unsafe { window.setReleasedWhenClosed(false) };
        let of = || Of { mac: self.me.clone(), window: Cell::new(Some(id)) };
        let view = View::new(self.mtm, of(), rect);
        window.setContentView(Some(&view));
        // SAFETY: a constant of AppKit's.
        view.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));
        Touches::watch(self.mtm, self.me.clone(), &window);
        let delegate = WindowDelegate::new(self.mtm, of());
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        window.setAcceptsMouseMovedEvents(true);
        window.setContentMinSize(NSSize::new(spec.least.width.into(), spec.least.height.into()));
        window.setTitle(&NSString::from_str(spec.title));
        let native = Rc::new(Native { resizable: spec.resizable, ..Native::new(id, window, view, Some(delegate), None) });
        self.windows.borrow_mut().push(native.clone());
        self.set_chrome(&native, &spec.chrome);
        match spec.place {
            Some(at) => self.put(&native, at),
            None => native.window.center(),
        }
    }

    pub(super) fn set_chrome(&self, native: &Native, chrome: &Chrome) {
        let window = &native.window;
        let mut frame = native.chrome.borrow_mut();
        let kind = |frame: &Frame| match frame {
            Frame::System => (true, false, true),
            Frame::None => (false, false, false),
            Frame::Own { system_buttons, .. } => (true, true, *system_buttons),
        };
        let was = kind(&frame);
        match (*chrome, &mut *frame) {
            (Chrome::System, frame) => *frame = Frame::System,
            (Chrome::None, frame) => *frame = Frame::None,
            // Sent each frame, so it keeps its room.
            (Chrome::Own { bar, controls, system_buttons, .. }, Frame::Own { bar: b, controls: c, system_buttons: s }) => {
                (*b, *s) = (bar, system_buttons);
                c.clear();
                c.extend_from_slice(controls);
            }
            (Chrome::Own { bar, controls, system_buttons, .. }, frame) => {
                *frame = Frame::Own { bar, controls: controls.to_vec(), system_buttons }
            }
        }
        let now = kind(&frame);
        drop(frame);
        if now == was {
            return;
        }
        let (titled, own, buttons) = now;
        let mut style = window.styleMask();
        style.set(NSWindowStyleMask::Titled, titled);
        style.set(NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable, titled);
        style.set(NSWindowStyleMask::Resizable, native.resizable);
        style.set(NSWindowStyleMask::FullSizeContentView, own);
        window.setStyleMask(style);
        window.setTitleVisibility(if own { NSWindowTitleVisibility::Hidden } else { NSWindowTitleVisibility::Visible });
        window.setTitlebarAppearsTransparent(own);
        // AppKit would move it by any drag on the title bar's place, and take
        // the drag from what the program has there. The layer moves it.
        window.setMovable(!own);
        for button in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
            if let Some(button) = window.standardWindowButton(button) {
                button.setHidden(!buttons);
            }
        }
        self.touch();
    }

    pub(super) fn read(&self, native: &Native) -> Window {
        let window = &native.window;
        let screen = window.screen();
        let (fullscreen, popup) = (native.fullscreen(), native.popup.as_ref());
        Window {
            size: apple::size(native.view.bounds().size),
            scale: (window.backingScaleFactor() as f32).max(1.0),
            place: Some(popup.map_or_else(|| self.desktop(window.frame()), |parts| parts.rect.get())),
            monitor: screen.as_deref().and_then(|screen| self.monitor(screen)),
            maximized: popup.is_none() && window.isZoomed(),
            fullscreen,
            minimized: window.isMiniaturized(),
            focused: window.isKeyWindow(),
            shown: window.isVisible(),
            visible: window.occlusionState().contains(NSWindowOcclusionState::Visible),
            resizing: native.resizing.get(),
            refresh_hz: screen.map_or(0.0, |screen| screen.maximumFramesPerSecond() as f32),
            corner_radius: if popup.is_none() { native.corner_radius() } else { 0.0 },
            controls: native.system_buttons(),
            ..Window::default()
        }
    }

    fn monitor(&self, screen: &NSScreen) -> Option<MonitorId> {
        self.screens.borrow().iter().find(|(_, known)| std::ptr::eq(&**known, screen)).map(|(id, _)| *id).or_else(|| number(screen))
    }

    pub(super) fn read_monitors(&self, out: &mut Vec<Monitor>) {
        let screens = NSScreen::screens(self.mtm);
        if let Some(primary) = screens.firstObject() {
            self.primary_height.set(primary.frame().size.height);
        }
        let mut known = self.screens.borrow_mut();
        known.clear();
        for (index, screen) in screens.iter().enumerate() {
            let Some(id) = number(&screen) else { continue };
            out.push(Monitor {
                id,
                name: screen.localizedName().to_string(),
                rect: self.desktop(screen.frame()),
                usable: self.desktop(screen.visibleFrame()),
                scale: screen.backingScaleFactor() as f32,
                primary: index == 0,
            });
            known.push((id, screen));
        }
    }

    pub(super) fn change(&self, id: WindowId, later: Later) {
        let Some(native) = self.get(id) else { return };
        let window = &native.window;
        match later {
            Later::Shown(true) if self.options.activate => {
                self.bring(&native);
                #[allow(deprecated)] // `activate` alone may leave it behind.
                self.app.activateIgnoringOtherApps(true);
            }
            Later::Shown(true) => window.orderFrontRegardless(),
            Later::Shown(false) => window.orderOut(None),
            Later::Focus => self.bring(&native),
            Later::Fullscreen(on) => {
                if native.fullscreen() != on {
                    window.toggleFullScreen(None);
                }
            }
            Later::Maximized(on) => {
                if window.isZoomed() != on {
                    window.zoom(None);
                }
            }
            Later::Minimized(true) => window.miniaturize(None),
            Later::Minimized(false) => window.deminiaturize(None),
            Later::Size(size) => {
                let old = window.frame();
                let content = NSRect::new(NSPoint::ZERO, NSSize::new(size.width.into(), size.height.into()));
                let new = window.frameRectForContentRect(content).size;
                let top = old.origin.y + old.size.height;
                window.setFrame_display(NSRect::new(NSPoint::new(old.origin.x, top - new.height), new), true);
            }
            Later::Place(at) => self.put(&native, at),
            Later::Monitor(monitor) => {
                let usable = self.screens.borrow().iter().find(|(id, _)| *id == monitor).map(|(_, screen)| screen.visibleFrame());
                if let Some(usable) = usable {
                    let size = window.frame().size;
                    let x = usable.origin.x + (usable.size.width - size.width) / 2.0;
                    let y = usable.origin.y + (usable.size.height - size.height) / 2.0;
                    window.setFrame_display(NSRect::new(NSPoint::new(x, y), size), true);
                }
            }
            Later::Close => self.close(&native),
        }
    }

    pub(super) fn bring(&self, native: &Native) {
        self.focused.set(Some(native.id));
        native.window.makeKeyAndOrderFront(None);
    }

    pub(super) fn close(&self, native: &Native) {
        let popups: Vec<_> = {
            let windows = self.windows.borrow();
            windows.iter().filter(|other| other.popup.as_ref().is_some_and(|parts| parts.owner == native.id)).cloned().collect()
        };
        for popup in popups {
            self.close(&popup);
        }
        if let Some(owner) = native.popup.as_ref().and_then(|parts| self.get(parts.owner)) {
            owner.window.removeChildWindow(&native.window);
        }
        native.view.close();
        if let Some(link) = native.link.take() {
            link.invalidate();
        }
        // Answers what it was asking, as cancelled.
        if let Some(sheet) = native.window.attachedSheet() {
            native.window.endSheet_returnCode(&sheet, NSModalResponseCancel);
        }
        native.window.setDelegate(None);
        let next = {
            let mut windows = self.windows.borrow_mut();
            let tops: Vec<_> = windows.iter().filter(|other| other.popup.is_none()).map(|other| other.id).collect();
            windows.retain(|other| other.id != native.id);
            let at = tops.iter().position(|id| *id == native.id);
            at.and_then(|at| tops.get(at + 1).or_else(|| tops.get(at.checked_sub(1)?)).copied())
        };
        native.window.close();
        if self.focused.get() == Some(native.id) {
            self.focused.set(None);
            if let Some(next) = next.and_then(|next| self.get(next)).filter(|next| self.options.activate && next.window.isVisible()) {
                self.bring(&next);
            }
        }
    }

    ////////////////////////////////
    // Display refreshes

    /// One link serves the frames asked for and the steps of a live resize, and
    /// is paused when there is neither.
    fn run_link(&self, native: &Native) {
        let mut link = native.link.borrow_mut();
        if link.is_none() {
            let Some(target) = &native.delegate else { return };
            let target: &AnyObject = target;
            // SAFETY: the delegate has the action, and it takes a link.
            let new: Retained<CADisplayLink> = unsafe { native.window.displayLinkWithTarget_selector(target, sel!(refresh:)) };
            // SAFETY: the main run loop, on the main thread, and a constant.
            unsafe { new.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
            *link = Some(new);
        }
        if let Some(link) = &*link {
            link.setPaused(false);
        }
    }

    pub(super) fn want_frame(&self, id: WindowId) {
        // A popup's frames come with its owner's, whose screen it is on.
        let Some(native) = self.get(id) else { return };
        native.frame_wanted.set(true);
        let runs = native.popup.as_ref().and_then(|parts| self.get(parts.owner)).unwrap_or(native);
        self.run_link(&runs);
    }

    pub(super) fn refreshed(&self, id: WindowId, show_at: Instant) {
        let Some(native) = self.get(id) else { return };
        for index in 0.. {
            let Some(each) = self.windows.borrow().get(index).cloned() else { break };
            let runs = each.popup.as_ref().map_or(each.id, |parts| parts.owner);
            if runs == id && each.frame_wanted.replace(false) {
                self.tell(Some(each.id), What::Frame { show_at });
            }
        }
        if native.resizing.get() {
            self.step();
        } else if let Some(link) = &*native.link.borrow() {
            link.setPaused(true);
        }
    }

    pub(super) fn live_resize(&self, id: WindowId, on: bool) {
        let Some(native) = self.get(id) else { return };
        native.resizing.set(on);
        self.touch();
        if on {
            return self.run_link(&native);
        }
        self.cancel_press(id);
        self.step();
    }

    pub(super) fn policy(&self) {
        let policy = match self.options {
            // AppKit activates the others by itself soon after they start.
            Options { accessory: true, activate: false } => NSApplicationActivationPolicy::Prohibited,
            Options { accessory: true, .. } => NSApplicationActivationPolicy::Accessory,
            _ => NSApplicationActivationPolicy::Regular,
        };
        self.app.setActivationPolicy(policy);
    }
}

fn number(screen: &NSScreen) -> Option<MonitorId> {
    let number = screen.deviceDescription().objectForKey(ns_string!("NSScreenNumber"))?;
    Some(MonitorId(number.downcast::<NSNumber>().ok()?.unsignedIntValue()))
}

//! Windows of their own for menus, cards and tooltips.
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use block2::RcBlock;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions, NSBackingStoreType,
    NSBezierPath, NSColor, NSEvent, NSEventMask, NSImage, NSNormalWindowLevel, NSPanel, NSPopUpMenuWindowLevel, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use super::delegate::Of;
use super::touch::Touches;
use super::view::View;
use super::{Mac, Native};
use crate::{Blur, Layer, Popup, Rect, WindowId, apple};

pub(super) struct Parts {
    pub owner: WindowId,
    layer: Layer,
    behind: Retained<NSVisualEffectView>,
    pub rect: Cell<Rect>,
    blur: Cell<Option<Blur>>,
    input: RefCell<Vec<Rect>>,
}

impl Mac {
    pub(super) fn popup(&self, id: WindowId, owner: WindowId, layer: Layer) {
        let small = NSRect::new(NSPoint::ZERO, NSSize::new(16.0, 16.0));
        // A borderless panel never has the keyboard, so the owner keeps it.
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(self.mtm),
            small,
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        // SAFETY: `Native` keeps it, so AppKit must not release it.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setOpaque(false);
        // Not a clear color: AppKit keeps repainting a window with one.
        panel.setBackgroundColor(Some(&NSColor::colorWithCalibratedWhite_alpha(0.0, 0.001)));
        panel.setHasShadow(false);
        // A card is at its owner's level, below other programs. The rest float
        // over everything while the program is active, as system menus do.
        panel.setLevel(match layer {
            Layer::Card => NSNormalWindowLevel,
            Layer::Menu => NSPopUpMenuWindowLevel,
            Layer::Tooltip => NSPopUpMenuWindowLevel + 1,
        });
        panel.setHidesOnDeactivate(layer != Layer::Card);
        panel.setAcceptsMouseMovedEvents(true);
        panel.setBecomesKeyOnlyIfNeeded(true);
        // A tooltip lies under the pointer it follows, and past the owner's
        // edge it would keep clicks from the program below.
        panel.setIgnoresMouseEvents(layer == Layer::Tooltip);

        let fills = NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
        // It looks active although the popup never has the keyboard.
        let behind = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(self.mtm), small);
        behind.setMaterial(NSVisualEffectMaterial::Menu);
        behind.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        behind.setState(NSVisualEffectState::Active);
        behind.setAutoresizingMask(fills);
        let view = View::new(self.mtm, Of { mac: self.me.clone(), window: Cell::new(Some(id)) }, small);
        view.setAutoresizingMask(fills);
        // Beside the blur, not inside it, where the blur's mask and fading
        // would cut and fade what is drawn.
        let both = NSView::initWithFrame(NSView::alloc(self.mtm), small);
        both.setAutoresizesSubviews(true);
        both.addSubview(&behind);
        both.addSubview(&view);
        panel.setContentView(Some(&both));
        Touches::watch(self.mtm, self.me.clone(), &panel);
        behind.setHidden(true);

        let parts = Parts { owner, layer, behind, rect: Cell::default(), blur: Cell::new(None), input: RefCell::default() };
        self.windows.borrow_mut().push(Rc::new(Native::popup(id, panel.into_super(), view, parts)));
        if layer != Layer::Tooltip {
            self.watch_pointer();
        }
    }

    pub(super) fn place(&self, popup: &Native, to: Option<&Popup>) {
        let Some(parts) = &popup.popup else { return };
        let Some(owner) = self.get(parts.owner) else { return };
        let window = &popup.window;
        let Some(to) = to else {
            if window.isVisible() {
                owner.window.removeChildWindow(window);
                window.orderOut(None);
            }
            return;
        };
        let on_screen = owner.window.convertRectToScreen(owner.view.in_window(to.rect));
        if window.frame() != on_screen {
            window.setFrame_display(on_screen, false);
        }
        let moved = parts.rect.replace(to.rect) != to.rect;
        if parts.blur.replace(to.blur) != to.blur || moved {
            parts.show_blur();
        }
        {
            let mut input = parts.input.borrow_mut();
            input.clear();
            input.extend_from_slice(to.input);
        }
        if !window.isVisible() || window.parentWindow().is_none_or(|parent| parent != owner.window) {
            // SAFETY: neither is the other's child already.
            unsafe { owner.window.addChildWindow_ordered(window, NSWindowOrderingMode::Above) };
            window.orderFront(None);
        }
        // It may have moved under a pointer that hasn't.
        self.follow(popup, NSEvent::mouseLocation());
    }

    /// The window server passes a click on only where a window is wholly
    /// transparent, and a shadow isn't. So a popup ignores the mouse while the
    /// pointer is off its parts.
    fn follow(&self, popup: &Native, pointer: NSPoint) {
        let Some(parts) = &popup.popup else { return };
        let Some(owner) = self.get(parts.owner) else { return };
        if parts.layer == Layer::Tooltip {
            return;
        }
        let at = apple::point(owner.view.flip(owner.window.convertPointFromScreen(pointer)));
        let input = parts.input.borrow();
        let ignore = !input.is_empty() && !input.iter().any(|rect| rect.contains(at));
        if popup.window.ignoresMouseEvents() != ignore {
            popup.window.setIgnoresMouseEvents(ignore);
        }
    }

    fn follow_all(&self, moved: &NSEvent) {
        // One from another program has no window, and is on the screen.
        let at = moved.locationInWindow();
        let pointer = moved.window(self.mtm).map_or(at, |window| window.convertPointToScreen(at));
        for index in 0.. {
            let Some(native) = self.windows.borrow().get(index).cloned() else { break };
            self.follow(&native, pointer);
        }
    }

    /// Wherever the pointer is: over another program as well as over this one.
    /// Not while it drags, which stays with the window it began in.
    fn watch_pointer(&self) {
        let mut monitors = self.monitors.borrow_mut();
        if !monitors.is_empty() {
            return;
        }
        let follow = |mac: &Weak<Mac>, event: std::ptr::NonNull<NSEvent>| {
            if let Some(mac) = mac.upgrade() {
                // SAFETY: AppKit's, for as long as the block runs.
                mac.follow_all(unsafe { event.as_ref() });
            }
        };
        let mac = self.me.clone();
        let here = RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| {
            follow(&mac, event);
            event.as_ptr()
        });
        let mac = self.me.clone();
        let elsewhere = RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| follow(&mac, event));
        // SAFETY: the block gives back the event it was given.
        monitors.extend(unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::MouseMoved, &here) });
        monitors.extend(NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::MouseMoved, &elsewhere));
    }
}

pub(super) fn stop_watching(monitors: &[Retained<AnyObject>]) {
    for monitor in monitors {
        // SAFETY: one that `watch_pointer` was given, removed once.
        unsafe { NSEvent::removeMonitor(monitor) };
    }
}

impl Parts {
    /// The blur's mask is its shape, in the popup's own coordinates, which run
    /// up from the bottom.
    fn show_blur(&self) {
        let rect = self.rect.get();
        let Some(blur) = self.blur.get().filter(|blur| !blur.rect.is_empty() && !rect.is_empty()) else {
            self.behind.setMaskImage(None);
            self.behind.setHidden(true);
            return;
        };
        let shape = apple::cg_rect(Rect::new(blur.rect.x - rect.x, rect.bottom() - blur.rect.bottom(), blur.rect.width, blur.rect.height));
        let radius = f64::from(blur.radius);
        let draw = RcBlock::new(move |_: NSRect| {
            NSColor::blackColor().setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(shape, radius, radius).fill();
            Bool::YES
        });
        let size = NSSize::new(rect.width.into(), rect.height.into());
        self.behind.setMaskImage(Some(&NSImage::imageWithSize_flipped_drawingHandler(size, false, &draw)));
        // The system tints its blur for its own dark or light, which what is
        // drawn needn't share.
        // SAFETY: constants of AppKit's.
        let name = unsafe { if blur.dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
        self.behind.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        self.behind.setAlphaValue(blur.opacity.into());
        self.behind.setHidden(false);
    }
}

//! Fingers on a screen. AppKit gives them to gesture recognizers alone, from
//! macOS 27; before that none come.
use std::cell::{Cell, RefCell};
use std::rc::Weak;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSEvent, NSGestureRecognizer, NSGestureRecognizerDelegate, NSGestureRecognizerState, NSTouch, NSTouchPhase, NSTouchTypeMask, NSWindow,
};
use objc2_foundation::NSPoint;

use super::{Mac, Native};
use crate::event::{Button, Pointer, PointerKind};
use crate::{Mods, Phase, Point, What, apple};

struct Finger {
    identity: Retained<AnyObject>,
    id: u32,
    at: Point,
}

pub(super) struct Fingers {
    mac: Weak<Mac>,
    down: RefCell<Vec<Finger>>,
    /// The finger that moves the window, and the window's origin from it.
    dragging: Cell<Option<(u32, NSPoint)>>,
}

define_class!(
    // SAFETY: every override below calls super, as NSGestureRecognizer asks,
    // and this one has no Drop.
    #[unsafe(super(NSGestureRecognizer))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindowTouches"]
    #[ivars = Fingers]
    pub(super) struct Touches;

    // SAFETY: it asks nothing more.
    unsafe impl NSObjectProtocol for Touches {}

    // SAFETY: the signatures are AppKit's.
    unsafe impl NSGestureRecognizerDelegate for Touches {
        // The mouse, a trackpad and the keyboard are not its concern.
        #[unsafe(method(gestureRecognizer:shouldAttemptToRecognizeWithEvent:))]
        fn should_attempt(&self, _: &NSGestureRecognizer, _: &NSEvent) -> bool {
            false
        }

        // The system's own buttons take a touch themselves.
        #[unsafe(method(gestureRecognizer:shouldReceiveTouch:))]
        fn should_receive(&self, _: &NSGestureRecognizer, touch: &NSTouch) -> bool {
            self.with(|mac, native, source| {
                !(native.owns(source) && mac.on_system_buttons(native, self.at(touch, native, source)))
            })
            .unwrap_or(false)
        }
    }

    impl Touches {
        #[unsafe(method(canBePreventedByGestureRecognizer:))]
        fn can_be_prevented(&self, _: &NSGestureRecognizer) -> bool {
            false
        }

        #[unsafe(method(touchesBeganWithEvent:))]
        fn began(&self, event: &NSEvent) {
            // SAFETY: the superclass's own method.
            unsafe { let _: () = msg_send![super(self), touchesBeganWithEvent: event]; }
            self.touches(event, NSTouchPhase::Began, Phase::Begin);
            if self.state() == NSGestureRecognizerState::Possible && self.any() {
                self.setState(NSGestureRecognizerState::Began);
            }
        }

        #[unsafe(method(touchesMovedWithEvent:))]
        fn moved(&self, event: &NSEvent) {
            // SAFETY: as above.
            unsafe { let _: () = msg_send![super(self), touchesMovedWithEvent: event]; }
            self.touches(event, NSTouchPhase::Moved, Phase::Move);
            if self.any() {
                self.setState(NSGestureRecognizerState::Changed);
            }
        }

        #[unsafe(method(touchesEndedWithEvent:))]
        fn ended(&self, event: &NSEvent) {
            // SAFETY: as above.
            unsafe { let _: () = msg_send![super(self), touchesEndedWithEvent: event]; }
            self.touches(event, NSTouchPhase::Ended, Phase::End);
            if !self.any() {
                self.setState(NSGestureRecognizerState::Ended);
            }
        }

        #[unsafe(method(touchesCancelledWithEvent:))]
        fn cancelled(&self, event: &NSEvent) {
            // SAFETY: as above.
            unsafe { let _: () = msg_send![super(self), touchesCancelledWithEvent: event]; }
            self.touches(event, NSTouchPhase::Cancelled, Phase::Cancel);
            if !self.any() {
                self.setState(NSGestureRecognizerState::Cancelled);
            }
        }

        // AppKit may end it with fingers down, and no more is heard of them.
        #[unsafe(method(reset))]
        fn reset_touches(&self) {
            let down = self.ivars().down.take();
            self.with(|mac, native, _| {
                for finger in &down {
                    if self.ivars().dragging.get().is_none_or(|(dragging, _)| dragging != finger.id) {
                        push(mac, native, finger, Phase::Cancel, None);
                    }
                }
            });
            self.ivars().dragging.set(None);
            // SAFETY: as above.
            unsafe { let _: () = msg_send![super(self), reset]; }
        }
    }
);

fn push(mac: &Mac, native: &Native, finger: &Finger, phase: Phase, event: Option<&NSEvent>) {
    let Some(core) = mac.core.upgrade() else { return };
    let at = apple::instant(event.map_or(0.0, |event| event.timestamp()));
    let pointer =
        Pointer { id: finger.id, kind: PointerKind::Finger, phase, at: finger.at, button: Button::Left, clicks: 0, mods: Mods::empty() };
    core.push(Some(native.id), at, What::Pointer(pointer));
    mac.wake();
}

impl Touches {
    /// On the frame view, not the content: the title bar lies over the
    /// content, and a touch there would not find ours below AppKit's views.
    pub fn watch(mtm: MainThreadMarker, mac: Weak<Mac>, window: &NSWindow) {
        let ivars = Fingers { mac, down: RefCell::default(), dragging: Cell::new(None) };
        let this = Self::alloc(mtm).set_ivars(ivars);
        // SAFETY: NSGestureRecognizer's own init, without a target.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setDelegate(Some(ProtocolObject::from_ref(&*this)));
        this.setAllowedTouchTypes(NSTouchTypeMask::Direct);
        if let Some(content) = window.contentView() {
            // SAFETY: a view keeps its superview, and it is used at once.
            let frame = unsafe { content.superview() };
            frame.unwrap_or(content).addGestureRecognizer(&this);
        }
    }

    fn with<R>(&self, act: impl FnOnce(&Mac, &Native, &NSWindow) -> R) -> Option<R> {
        let mac = self.ivars().mac.upgrade()?;
        let source = self.view()?.window()?;
        let native = mac.find(Some(&source))?;
        Some(act(&mac, &native, &source))
    }

    fn any(&self) -> bool {
        !self.ivars().down.borrow().is_empty()
    }

    fn on_screen(&self, touch: &NSTouch, source: &NSWindow) -> NSPoint {
        let view = self.view();
        let at = touch.locationInView(view.as_deref());
        source.convertPointToScreen(view.map_or(at, |view| view.convertPoint_toView(at, None)))
    }

    fn at(&self, touch: &NSTouch, native: &Native, source: &NSWindow) -> Point {
        apple::point(native.view.flip(native.window.convertPointFromScreen(self.on_screen(touch, source))))
    }

    fn touches(&self, event: &NSEvent, matching: NSTouchPhase, phase: Phase) {
        self.with(|mac, native, source| {
            let ivars = self.ivars();
            for touch in event.touchesMatchingPhase_inView(matching, self.view().as_deref()) {
                let identity = touch.identity();
                let at = self.at(&touch, native, source);
                let screen = self.on_screen(&touch, source);
                let mut down = ivars.down.borrow_mut();
                // AppKit may give another object each time: only equality tells.
                let known = down.iter().position(|finger| {
                    // SAFETY: every object answers this.
                    unsafe { msg_send![&finger.identity, isEqual: &*identity] }
                });
                let index = match known {
                    Some(index) => index,
                    None if phase == Phase::Begin => {
                        let id = mac.fingers.get() + 1;
                        mac.fingers.set(id);
                        down.push(Finger { identity, id, at });
                        if native.owns(source) && ivars.dragging.get().is_none() && native.on_bar(at) {
                            let origin = native.window.frame().origin;
                            ivars.dragging.set(Some((id, NSPoint::new(origin.x - screen.x, origin.y - screen.y))));
                        }
                        down.len() - 1
                    }
                    None => continue,
                };
                down[index].at = at;
                let id = down[index].id;
                let over = matches!(phase, Phase::End | Phase::Cancel);
                let finger = if over { Some(down.remove(index)) } else { None };
                if phase == Phase::Begin && mac.options.activate {
                    drop(down);
                    mac.bring(native);
                    down = ivars.down.borrow_mut();
                }
                match ivars.dragging.get() {
                    Some((dragging, from)) if dragging == id => {
                        drop(down);
                        if phase == Phase::Move {
                            native.window.setFrameOrigin(NSPoint::new(screen.x + from.x, screen.y + from.y));
                        }
                        if over {
                            ivars.dragging.set(None);
                        }
                    }
                    _ => {
                        if let Some(finger) = finger.as_ref().or_else(|| down.iter().find(|finger| finger.id == id)) {
                            push(mac, native, finger, phase, Some(event));
                        }
                    }
                }
            }
        });
    }
}

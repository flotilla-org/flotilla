//! The view a window is drawn in, with its fingers, pointer and keys.
use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{NSArray, NSSet};
use objc2_quartz_core::CADisplayLink;
use objc2_ui_kit::{
    UIEvent, UIEventButtonMask, UIGestureRecognizer, UIGestureRecognizerState, UIHoverGestureRecognizer, UIKeyModifierFlags,
    UIPanGestureRecognizer, UIPress, UIPressesEvent, UIScrollTypeMask, UITouch, UITouchType, UIView, UIViewAutoresizing, UIViewController,
    UIWindow, UIWindowScene,
};

use super::{Native, Ui, text::Text, with};
use crate::core::Core;
use crate::key::types;
use crate::text::key_is_the_programs;
use crate::{Button, Key, KeyCode, Mods, Phase, Pointer, PointerKind, What, WindowId, apple};

struct Touch {
    /// UIKit has one object for a touch from its start to its end.
    object: *const UITouch,
    id: u32,
    button: Button,
}

pub(super) struct Ivars {
    window: WindowId,
    touches: RefCell<Vec<Touch>>,
}

define_class!(
    // SAFETY: UIView's subclassing notes ask only that some overrides call
    // super, which those below do. It has no Drop.
    #[unsafe(super(UIView))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindowView"]
    #[ivars = Ivars]
    pub(super) struct View;

    // SAFETY: it asks nothing more.
    unsafe impl NSObjectProtocol for View {}

    impl View {
        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(layoutSubviews))]
        fn layout(&self) {
            // SAFETY: the superclass's own method.
            unsafe { let _: () = msg_send![super(self), layoutSubviews]; }
            with(|_, core| core.touch());
        }

        #[unsafe(method(safeAreaInsetsDidChange))]
        fn safe_area_changed(&self) {
            // SAFETY: as above.
            unsafe { let _: () = msg_send![super(self), safeAreaInsetsDidChange]; }
            with(|_, core| core.touch());
        }

        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            self.touched(touches, event, Phase::Begin);
        }

        #[unsafe(method(touchesMoved:withEvent:))]
        fn touches_moved(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            self.touched(touches, event, Phase::Move);
        }

        #[unsafe(method(touchesEnded:withEvent:))]
        fn touches_ended(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            self.touched(touches, event, Phase::End);
        }

        #[unsafe(method(touchesCancelled:withEvent:))]
        fn touches_cancelled(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            self.touched(touches, event, Phase::Cancel);
        }

        // A key the system is to type goes on up from here, and comes back as
        // text. These get the text view's keys too, which is above this one.
        #[unsafe(method(pressesBegan:withEvent:))]
        fn presses_began(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            let rest = self.pressed(presses, true);
            if rest.count() > 0 {
                // SAFETY: as above.
                unsafe { let _: () = msg_send![super(self), pressesBegan: &*rest, withEvent: event]; }
            }
        }

        #[unsafe(method(pressesEnded:withEvent:))]
        fn presses_ended(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            let rest = self.pressed(presses, false);
            if rest.count() > 0 {
                // SAFETY: as above.
                unsafe { let _: () = msg_send![super(self), pressesEnded: &*rest, withEvent: event]; }
            }
        }

        #[unsafe(method(pressesCancelled:withEvent:))]
        fn presses_cancelled(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            let rest = self.pressed(presses, false);
            if rest.count() > 0 {
                // SAFETY: as above.
                unsafe { let _: () = msg_send![super(self), pressesCancelled: &*rest, withEvent: event]; }
            }
        }

        #[unsafe(method(hovered:))]
        fn hovered(&self, from: &UIHoverGestureRecognizer) {
            with(|ui, core| {
                let Some(native) = ui.get(self.ivars().window) else { return };
                let at = apple::point(from.locationInView(Some(self)));
                let over = matches!(from.state(), UIGestureRecognizerState::Began | UIGestureRecognizerState::Changed);
                native.pointer.set(over.then_some(at));
                let mods = mods(from.modifierFlags());
                let pointer = Pointer { id: 0, kind: PointerKind::Mouse, phase: Phase::Hover, at, button: Button::None, clicks: 0, mods };
                core.tell(Some(native.id), What::Pointer(pointer));
            });
        }

        #[unsafe(method(scrolled:))]
        fn scrolled(&self, from: &UIPanGestureRecognizer) {
            let phase = match from.state() {
                UIGestureRecognizerState::Began => Phase::Begin,
                UIGestureRecognizerState::Changed => Phase::Move,
                UIGestureRecognizerState::Ended => Phase::End,
                _ => Phase::Cancel,
            };
            let by = from.translationInView(Some(self));
            from.setTranslation_inView(objc2_core_foundation::CGPoint::ZERO, Some(self));
            let what = What::Scroll {
                at: apple::point(from.locationInView(Some(self))),
                dx: by.x as f32,
                dy: by.y as f32,
                precise: true,
                coasting: false,
                phase,
                mods: mods(from.modifierFlags()),
            };
            with(|_, core| core.tell(Some(self.ivars().window), what));
        }

        #[unsafe(method(refresh:))]
        fn refresh(&self, link: &CADisplayLink) {
            link.setPaused(true);
            with(|_, core| core.tell(Some(self.ivars().window), What::Frame { show_at: apple::show_at(link) }));
        }
    }
);

fn mods(flags: UIKeyModifierFlags) -> Mods {
    let mut mods = Mods::empty();
    mods.set(Mods::CTRL, flags.contains(UIKeyModifierFlags::Control));
    mods.set(Mods::SHIFT, flags.contains(UIKeyModifierFlags::Shift));
    mods.set(Mods::ALT, flags.contains(UIKeyModifierFlags::Alternate));
    mods.set(Mods::SUPER, flags.contains(UIKeyModifierFlags::Command));
    mods
}

pub(super) fn make(mtm: MainThreadMarker, id: WindowId, scene: Retained<UIWindowScene>) -> Native {
    let window = UIWindow::initWithWindowScene(UIWindow::alloc(mtm), &scene);
    let view = View::alloc(mtm).set_ivars(Ivars { window: id, touches: RefCell::default() });
    // SAFETY: UIView's own init.
    let view: Retained<View> = unsafe { msg_send![super(view), initWithFrame: window.bounds()] };
    view.setMultipleTouchEnabled(true);
    let text = Text::new(mtm, id, view.bounds());
    text.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight);
    view.addSubview(&text);
    // SAFETY: the view has the actions, each of which takes its recognizer.
    let (hover, scroll) = unsafe {
        (
            UIHoverGestureRecognizer::initWithTarget_action(UIHoverGestureRecognizer::alloc(mtm), Some(&view), Some(sel!(hovered:))),
            UIPanGestureRecognizer::initWithTarget_action(UIPanGestureRecognizer::alloc(mtm), Some(&view), Some(sel!(scrolled:))),
        )
    };
    // Wheels and trackpads only: fingers are the program's.
    scroll.setAllowedScrollTypesMask(UIScrollTypeMask::All);
    scroll.setAllowedTouchTypes(&NSArray::new());
    let both: [&UIGestureRecognizer; 2] = [&hover, &scroll];
    for each in both {
        each.setCancelsTouchesInView(false);
        view.addGestureRecognizer(each);
    }
    let controller = UIViewController::new(mtm);
    controller.setView(Some(&view));
    window.setRootViewController(Some(&controller));
    Native {
        id,
        scene,
        window,
        view,
        text,
        link: RefCell::default(),
        pointer: Cell::new(None),
        paused: Cell::new(false),
        background: Cell::new(false),
    }
}

impl View {
    fn touched(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>, phase: Phase) {
        with(|ui, core| {
            for touch in touches {
                self.touch(ui, core, &touch, event, phase);
            }
            core.touch();
        });
    }

    fn touch(&self, ui: &Ui, core: &Core, touch: &UITouch, event: Option<&UIEvent>, phase: Phase) {
        let mut all = self.ivars().touches.borrow_mut();
        let mouse = touch.r#type() == UITouchType::IndirectPointer;
        let index = match all.iter().position(|known| std::ptr::eq(known.object, touch)) {
            Some(index) => index,
            None if phase == Phase::Begin => {
                let id = if mouse { 0 } else { ui.fingers.get() + 1 };
                ui.fingers.set(ui.fingers.get().max(id));
                let second = mouse && event.is_some_and(|event| event.buttonMask().contains(UIEventButtonMask::Secondary));
                all.push(Touch { object: touch, id, button: if second { Button::Right } else { Button::Left } });
                all.len() - 1
            }
            None => return,
        };
        let (id, button) = (all[index].id, all[index].button);
        if matches!(phase, Phase::End | Phase::Cancel) {
            all.remove(index);
        }
        drop(all);
        let kind = match touch.r#type() {
            UITouchType::Pencil => PointerKind::Pen {
                pressure: (touch.force() / touch.maximumPossibleForce().max(1.0)).clamp(0.0, 1.0) as f32,
                altitude: touch.altitudeAngle() as f32,
                azimuth: touch.azimuthAngleInView(Some(self)) as f32,
            },
            UITouchType::IndirectPointer => PointerKind::Mouse,
            _ => PointerKind::Finger,
        };
        let clicks = if matches!(phase, Phase::Begin | Phase::End) { touch.tapCount().min(255) as u8 } else { 0 };
        let at = apple::point(touch.locationInView(Some(self)));
        let mods = event.map_or(Mods::empty(), |event| mods(event.modifierFlags()));
        let pointer = Pointer { id, kind, phase, at, button, clicks, mods };
        core.push(Some(self.ivars().window), apple::instant(touch.timestamp()), What::Pointer(pointer));
    }

    /// Takes the presses that are the program's. The rest are the system's.
    fn pressed(&self, presses: &NSSet<UIPress>, down: bool) -> Retained<NSSet<UIPress>> {
        let mut rest: Vec<Retained<UIPress>> = vec![];
        with(|ui, core| {
            for press in presses {
                if !self.press(ui, core, &press, down) {
                    rest.push(press);
                }
            }
            core.touch();
        });
        NSSet::from_retained_slice(&rest)
    }

    fn press(&self, ui: &Ui, core: &Core, press: &UIPress, down: bool) -> bool {
        // A remote's buttons have none.
        let Some(pressed) = press.key(self.mtm()) else { return false };
        let id = self.ivars().window;
        let code = KeyCode(pressed.keyCode().0 as u16);
        let typed = pressed.characters().to_string();
        let key = Key::meaning(code, &pressed.charactersIgnoringModifiers().to_string());
        let mut mods = mods(pressed.modifierFlags());
        if let Some(modifier) = code.modifier() {
            let twin = KeyCode(code.0 ^ 4);
            mods.set(modifier, down || core.key_is_down(twin));
        }
        let writes = ui.has_text(id);
        if down {
            let marked = writes && core.text_state(id).is_some_and(|state| state.marked.is_some());
            if writes && !key_is_the_programs(code, key, mods, marked) {
                return false;
            }
        } else if !core.key_is_down(code) {
            return false;
        }
        let at = apple::instant(press.timestamp());
        core.push(Some(id), at, What::Key { code, key, down, repeat: false, mods });
        if down && !writes && !mods.intersects(Mods::SUPER | Mods::CTRL) {
            let write = |text: &mut String| text.extend(typed.chars().filter(|c| types(*c)));
            core.push_text(Some(id), at, write, |text| What::Text { text, code, mods });
        }
        true
    }
}

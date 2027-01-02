//! The example driven on an iPad by itself, with `--drive`. Its fingers and
//! its typing go straight to the views, as UIKit would hand them over, so
//! UIKit's finding of the view and its keyboard's keys are not in it. After
//! "picture" it waits for one to be taken.
use std::cell::Cell;
use std::collections::VecDeque;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSPoint, NSRange, NSRunLoop, NSRunLoopCommonModes, NSSet, NSString, NSTimer};
use objc2_ui_kit::{UIKeyInput, UIResponder, UITextInput, UITouch, UITouchType, UIView};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rigging_window::{Options, Surface, Wm};

use crate::demo::Demo;

define_class!(
    // SAFETY: UITouch asks nothing of its subclasses. It has no Drop.
    #[unsafe(super(UITouch))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindowExampleTouch"]
    #[ivars = Cell<NSPoint>]
    struct Finger;

    // SAFETY: it asks nothing more.
    unsafe impl NSObjectProtocol for Finger {}

    impl Finger {
        #[unsafe(method(type))]
        fn kind(&self) -> UITouchType {
            UITouchType::Direct
        }

        #[unsafe(method(tapCount))]
        fn taps(&self) -> usize {
            1
        }

        #[unsafe(method(locationInView:))]
        fn location(&self, _: Option<&UIView>) -> NSPoint {
            self.ivars().get()
        }
    }
);

fn finger(x: f64, y: f64) -> Retained<Finger> {
    let finger = Finger::alloc(MainThreadMarker::new().expect("the main thread")).set_ivars(Cell::new(NSPoint::new(x, y)));
    // SAFETY: NSObject's own init.
    unsafe { msg_send![super(finger), init] }
}

struct Drive {
    view: Retained<UIView>,
    turns: Rc<Cell<u32>>,
    marked: Cell<u32>,
}

type Step = fn(&Drive);

pub fn drive() {
    rigging_window::run(Options::default(), |wm: &mut Wm| {
        let demo = Demo::new(wm);
        let drive =
            Drive { view: view_of(&wm.surface(demo.window()).expect("a surface")), turns: demo.turns.clone(), marked: Cell::new(0) };
        let mut steps = VecDeque::from(STEPS);
        let run = std::cell::RefCell::new(move |timer: &NSTimer| match steps.pop_front() {
            Some(step) => step(&drive),
            None => timer.invalidate(),
        });
        // SAFETY: the run loop gives the timer.
        let act = RcBlock::new(move |timer: NonNull<NSTimer>| run.borrow_mut()(unsafe { timer.as_ref() }));
        // SAFETY: the main run loop, and a block that takes a timer.
        unsafe {
            let timer = NSTimer::timerWithTimeInterval_repeats_block(3.0, true, &act);
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
        demo
    })
}

fn view_of(surface: &Surface) -> Retained<UIView> {
    let RawWindowHandle::UiKit(handle) = surface.window_handle().expect("a handle").as_raw() else { panic!("not UIKit's") };
    // SAFETY: the surface keeps the view, and this retains it.
    unsafe { Retained::retain(handle.ui_view.as_ptr().cast::<UIView>()) }.expect("a view")
}

impl Drive {
    fn touch(&self, fingers: &[Retained<Finger>], down: bool) {
        let all: Vec<Retained<UITouch>> = fingers.iter().map(|finger| finger.clone().into_super()).collect();
        let all = NSSet::from_retained_slice(&all);
        let view: &UIResponder = &self.view;
        if down { view.touchesBegan_withEvent(&all, None) } else { view.touchesEnded_withEvent(&all, None) }
    }

    fn tap(&self, x: f64, y: f64) {
        let finger = [finger(x, y)];
        self.touch(&finger, true);
        self.touch(&finger, false);
    }

    fn input(&self) -> Retained<ProtocolObject<dyn UITextInput>> {
        let input = self.view.subviews().firstObject().expect("the text's view");
        // SAFETY: that view is the layer's text input.
        unsafe { Retained::cast_unchecked(input) }
    }

    fn text(&self) -> String {
        let input = self.input();
        let all = input.textRangeFromPosition_toPosition(&input.beginningOfDocument(), &input.endOfDocument());
        all.and_then(|all| input.textInRange(&all)).map_or(String::new(), |text| text.to_string())
    }

    fn check(&self, what: &str, good: bool) {
        eprintln!("{} {what}: {:?}", if good { "ok    " } else { "FAILED" }, self.text());
    }

    fn writing(&self) -> bool {
        self.view.subviews().firstObject().is_some_and(|view| view.isFirstResponder())
    }
}

const STEPS: [Step; 12] = [
    |drive| {
        let fingers = [finger(200.0, 600.0), finger(420.0, 700.0), finger(640.0, 560.0)];
        drive.touch(&fingers, true);
        std::mem::forget(fingers);
        eprintln!("picture fingers");
    },
    |drive| drive.tap(300.0, 112.0),
    |drive| {
        drive.check("a tap on the text gave it the keyboard", drive.writing());
        eprintln!("picture keyboard");
    },
    |drive| {
        "hello e".chars().for_each(|c| drive.input().insertText(&NSString::from_str(&c.to_string())));
        let input = drive.input();
        let end = input.endOfDocument();
        let last = input.positionFromPosition_offset(&end, -1).and_then(|last| input.textRangeFromPosition_toPosition(&last, &end));
        input.replaceRange_withText(&last.expect("a letter"), &NSString::from_str("éx"));
        input.deleteBackward();
        drive.check("typed, an accent put over its letter, and one deleted", drive.text() == "hello é");
        input.setMarkedText_selectedRange(Some(&NSString::from_str("にほんご")), NSRange::new(4, 0));
        drive.check("half-typed", input.markedTextRange().is_some());
        eprintln!("picture half-typed");
    },
    |drive| {
        drive.input().insertText(&NSString::from_str("日本語"));
        drive.check("finished", drive.text() == "hello é日本語" && drive.input().markedTextRange().is_none());
        let caret = drive.input().caretRectForPosition(&drive.input().endOfDocument());
        eprintln!("       the caret is at {:.0},{:.0}", caret.origin.x, caret.origin.y);
    },
    |drive| {
        drive.tap(60.0, 62.0);
        drive.tap(170.0, 62.0);
    },
    |_| eprintln!("picture woken-and-popup"),
    |drive| drive.tap(400.0, 500.0),
    |drive| {
        eprintln!("{} a tap elsewhere put the keyboard away", if drive.writing() { "FAILED" } else { "ok    " });
        eprintln!("picture put-away");
    },
    |drive| drive.marked.set(drive.turns.get()),
    |drive| {
        let turns = drive.turns.get() - drive.marked.get();
        eprintln!("{} 3 idle seconds: {turns} turns", if turns == 0 { "ok    " } else { "FAILED" });
    },
    |_| eprintln!("done"),
];

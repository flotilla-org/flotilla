//! A Mac's windows, given events of the tests' own making: posted to this
//! process's queue, or handed to the views AppKit would call. The windows are
//! never shown, and take neither focus nor the user's clipboard.
//!
//! AppKit wants the main thread, which Cargo's own harness keeps for itself.
#[cfg(target_os = "macos")]
#[path = "../src/tests/line.rs"]
mod line;
#[cfg(target_os = "macos")]
mod support;

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    let only = std::env::args().nth(1).filter(|only| !only.starts_with('-')).unwrap_or_default();
    for (name, test) in mac::ALL.iter().filter(|(name, _)| name.contains(&only)) {
        eprintln!("{name}");
        objc2::rc::autoreleasepool(|_| test());
    }
    eprintln!("passed");
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;

    use objc2::rc::Retained;
    use objc2::runtime::{Imp, Sel};
    use objc2::{ClassType, msg_send, sel};
    use objc2_app_kit::*;
    use objc2_foundation::*;
    use rigging_window::*;

    use crate::line::Line;
    use crate::support::*;

    pub const ALL: &[(&str, fn())] = &[
        ("a key with no text input is a press and its text", keys_without_an_input),
        ("a text input has the letters, and the program the rest", keys_with_an_input),
        ("what is typed after a key waits for the program to act on it", typing_waits),
        ("modifiers are told apart by side", modifiers),
        ("the system's text input reads and writes the program's", text_client),
        ("half-typed text is kept when the window stops writing", half_typed),
        ("nothing reaches an input that is gone, or a closed window", gone),
        ("the mouse, and a bar the program draws", mouse),
        ("a wheel and a trackpad", scroll),
        ("fingers on a screen", fingers),
        ("the menu bar, and its keys while it is open", menus),
        ("the menu of right-clicked text", text_menu),
        ("closing and quitting are the program's to do", close_and_quit),
        ("a logout hears whether the program quits", quit_answers),
        ("a wake from another thread ends a wait", wake),
        ("windows go where they are put", places),
        ("each step of a live resize is a turn", live_resize),
        ("a popup is in its owner's coordinates", popups),
        ("copied text is there to paste", clipboard),
        ("nothing happening brings no turn", idle),
    ];

    fn keys_without_an_input() {
        let mut test = Test::new(None);
        test.press("a", 0, NO_FLAGS);
        assert!(test.is_first_responder(&test.window), "there is nothing for the system to write in");
        let seen = test.seen();
        let [What::Key { code, key, down: true, repeat: false, .. }, What::Text { code: by, .. }, What::Key { down: false, .. }] = seen[..]
        else {
            panic!("{seen:?}")
        };
        assert_eq!((code, key, by), (KeyCode::A, Key::Char('a'), KeyCode::A));
        assert_eq!(test.stepper.app().typed, "a");
        assert_eq!(test.client().selectedRange().location, NSNotFound as usize);

        test.press("a", 0, NSEventModifierFlags::Control);
        assert_eq!(test.seen().len(), 2, "a shortcut types nothing");
        test.press("\u{f700}", 126, NSEventModifierFlags::Function | NSEventModifierFlags::NumericPad);
        assert!(matches!(test.seen()[..], [What::Key { key: Key::Up, .. }, _]), "nor does an arrow");
    }

    fn keys_with_an_input() {
        let mut test = Test::new(Some(Line::default()));
        assert!(test.is_first_responder(&test.view));
        test.press("a", 0, NO_FLAGS);
        assert_eq!(test.seen(), [What::Edited]);
        assert_eq!(test.line(), "a");
        assert!(!test.stepper.wm(|wm| wm.input().key(KeyCode::A)));

        for (characters, code, key) in [
            ("\r", 36, Key::Enter),
            ("\t", 48, Key::Tab),
            ("\u{1b}", 53, Key::Escape),
            ("\u{f700}", 126, Key::Up),
            ("\u{f701}", 125, Key::Down),
            ("\u{7f}", 51, Key::Backspace),
        ] {
            test.post_key(true, characters, code, NO_FLAGS);
            test.step();
            let seen = test.seen();
            assert!(matches!(seen[..], [What::Key { key: is, down: true, .. }] if is == key), "{key:?}: {seen:?}");
            test.post_key(false, characters, code, NO_FLAGS);
            test.step();
            let seen = test.seen();
            assert!(matches!(seen[..], [What::Key { key: is, down: false, .. }] if is == key), "{key:?}: {seen:?}");
        }
        test.press("p", 35, NSEventModifierFlags::Command);
        test.drain();
        let seen = test.seen();
        assert!(matches!(seen[..], [What::Key { key: Key::Char('p'), mods: Mods::SUPER, down: true, .. }, What::Key { down: false, .. }]));
        assert_eq!(test.line(), "a");
    }

    fn typing_waits() {
        let mut test = Test::new(Some(Line::default()));
        test.press("a", 0, NO_FLAGS);
        test.stepper.app().on_key = Some(|program, key| {
            if key == Key::Left {
                program.line.as_mut().expect("a line").select(0..0);
            }
        });
        for (characters, code) in [("\u{f702}", 123), ("b", 11)] {
            test.post_key(true, characters, code, NO_FLAGS);
            test.post_key(false, characters, code, NO_FLAGS);
        }
        test.step();
        assert_eq!(test.line(), "a", "the letter is still in the queue");
        test.step();
        assert_eq!(test.line(), "ba");
    }

    fn modifiers() {
        let mut test = Test::new(None);
        let shift = NSEventModifierFlags::Shift;
        for (code, flags) in [(56, shift), (60, shift), (56, shift), (60, NO_FLAGS)] {
            test.post_flags(code, flags);
        }
        test.step();
        let seen: Vec<_> = test
            .seen()
            .into_iter()
            .map(|what| match what {
                What::Key { code, key: Key::Shift, down, mods, .. } => (code, down, mods),
                other => panic!("{other:?}"),
            })
            .collect();
        let (left, right) = (KeyCode::LEFT_SHIFT, KeyCode::RIGHT_SHIFT);
        let (on, off) = (Mods::SHIFT, Mods::empty());
        assert_eq!(seen, [(left, true, on), (right, true, on), (left, false, on), (right, false, off)]);

        test.post_flags(55, NSEventModifierFlags::Command);
        test.step();
        assert!(test.stepper.wm(|wm| wm.input().key(KeyCode::LEFT_SUPER)));
        test.notify(unsafe { NSApplicationDidResignActiveNotification }, None);
        test.drain();
        test.post_flags(56, shift);
        test.step();
        assert!(!test.stepper.wm(|wm| wm.input().key(KeyCode::LEFT_SUPER)), "another program has its release");
    }

    fn text_client() {
        let mut test = Test::new(Some(Line::default()));
        let client = test.client();
        write(&client, "ba", NONE);
        let marked = NSMutableAttributedString::from_nsstring(&NSString::from_str("日本語"));
        for (style, range) in [(1, NSRange::new(0, 2)), (2, NSRange::new(2, 1))] {
            unsafe { marked.addAttribute_value_range(NSUnderlineStyleAttributeName, &NSNumber::new_isize(style), range) };
        }
        unsafe { client.setMarkedText_selectedRange_replacementRange(&marked, NSRange::new(3, 0), NONE) };
        assert_eq!(test.line(), "ba日本語");
        assert_eq!((client.markedRange(), client.selectedRange()), (NSRange::new(2, 3), NSRange::new(5, 0)));
        assert_eq!(test.stepper.app().line.as_ref().expect("a line").clause, Some(2..3), "the thick underline");

        let mut actual = NSRange::new(0, 0);
        let rect = unsafe { client.firstRectForCharacterRange_actualRange(NSRange::new(2, 1), &mut actual) };
        let inside = test.window.convertRectFromScreen(rect);
        let height = test.view.bounds().size.height;
        assert_eq!(actual, NSRange::new(2, 1));
        assert_eq!(inside, NSRect::new(NSPoint::new(20.0, height - 20.0), NSSize::new(10.0, 20.0)), "on the screen, from the bottom");
        let on = NSPoint::new(rect.origin.x + 2.0, rect.origin.y + 5.0);
        assert_eq!(client.characterIndexForPoint(on), 2);
        let rest = unsafe { client.attributedSubstringForProposedRange_actualRange(NSRange::new(1, 100), &mut actual) };
        assert_eq!((rest.expect("some text").string().to_string().as_str(), actual), ("a日本語", NSRange::new(1, 4)));

        write(&client, "日本", NONE);
        assert_eq!((test.line().as_str(), client.hasMarkedText()), ("ba日本", false));
        write(&client, "é", NSRange::new(1, 1));
        assert_eq!(test.line(), "bé日本", "a held accent replaces the letter before it");
        write(&client, "👋🏽", NONE);
        assert_eq!(client.selectedRange(), NSRange::new(6, 0), "in UTF-16");
        test.step();
        assert_eq!(test.seen(), [What::Edited]);
    }

    fn half_typed() {
        let mut test = Test::new(Some(Line::default()));
        let client = test.client();
        let mark = |text: &str| unsafe {
            client.setMarkedText_selectedRange_replacementRange(&NSString::from_str(text), NSRange::new(1, 0), NONE)
        };
        mark("x");
        client.unmarkText();
        assert!(!client.hasMarkedText());
        mark("y");
        test.notify(unsafe { NSWindowDidResignKeyNotification }, Some(&test.window));
        assert!(!client.hasMarkedText(), "another window has the keys");
        assert_eq!(test.line(), "xy");
        mark("");
        assert_eq!(test.line(), "xy");
    }

    fn gone() {
        let mut test = Test::new(Some(Line::default()));
        let client = test.client();
        test.stepper.app().line = None;
        test.stepper.wm(|_| ());
        assert!(test.is_first_responder(&test.window));
        write(&client, "x", NONE);
        test.press("a", 0, NO_FLAGS);
        assert_eq!(test.stepper.app().typed, "a");

        test.stepper.app().line = Some(Line::default());
        let id = test.id;
        test.stepper.wm(|wm| wm.close(id));
        write(&client, "x", NONE);
        assert_eq!((test.line().as_str(), client.selectedRange().location), ("", NSNotFound as usize));
    }

    fn mouse() {
        use NSEventType as T;
        let mut test = Test::new(None);
        let id = test.id;
        test.place_events();
        for (kind, clicks) in
            [(T::LeftMouseDown, 1), (T::LeftMouseDragged, 1), (T::LeftMouseUp, 1), (T::LeftMouseDown, 2), (T::LeftMouseUp, 2)]
        {
            test.post_mouse(kind, Point::new(40.0, 60.0), clicks);
        }
        test.post_mouse(T::MouseMoved, Point::new(50.0, 60.0), 0);
        test.step();
        let seen: Vec<_> = test.pointers().iter().map(|p| (p.phase, p.button, p.clicks)).collect();
        use Phase::*;
        let left = Button::Left;
        assert_eq!(seen, [(Begin, left, 1), (Move, left, 0), (End, left, 1), (Begin, left, 2), (End, left, 2), (Hover, Button::None, 0)]);

        test.post_mouse(T::RightMouseDown, Point::new(40.0, 60.0), 1);
        test.step();
        let press = test.pointers()[0];
        assert_eq!((press.kind, press.button, press.at), (PointerKind::Mouse, Button::Right, Point::new(40.0, 60.0)));
        assert!(test.stepper.wm(|wm| wm.input().button(Button::Right)));

        let controls = [Rect::new(200.0, 0.0, 50.0, 30.0)];
        let own = |system_buttons| Chrome::Own { bar: 30.0, edge: 4.0, controls: &controls, system_buttons };
        test.stepper.wm(|wm| wm.change(id, Change::Chrome(own(true)))).expect("a bar");
        test.drain();
        let window = test.stepper.wm(|wm| *wm.window(id).expect("a window"));
        assert_eq!(window.size.height as f64, test.window.frame().size.height, "the bar is part of what is drawn");
        let buttons = window.controls.expect("the system's buttons");
        assert!(buttons.x > 0.0 && buttons.right() < 100.0 && buttons.bottom() < 40.0, "{buttons:?}");
        test.place_events();
        for (at, told) in
            [(Point::new(150.0, 10.0), 0), (Point::new(210.0, 10.0), 2), (Point::new(150.0, 40.0), 2), (Point::new(20.0, 10.0), 0)]
        {
            // The system's own buttons would track the mouse until it lets go.
            if told > 0 || at.x > 100.0 {
                test.post_mouse(T::LeftMouseDown, at, 1);
            }
            test.post_mouse(T::LeftMouseUp, at, 1);
            test.drain();
            let pointers = test.pointers();
            assert_eq!(pointers.len(), told, "{at:?}: {pointers:?}");
        }
        test.stepper.wm(|wm| wm.change(id, Change::Chrome(own(false)))).expect("a bar");
        test.drain();
        assert_eq!(test.stepper.wm(|wm| wm.window(id).expect("a window").controls), None);
    }

    fn scroll() {
        use objc2_core_graphics::{CGEvent, CGEventField, CGScrollEventUnit};
        // Which window an event is for. It has no public name.
        const WINDOW: u32 = 51;
        let mut test = Test::new(None);
        for (unit, precise) in [(CGScrollEventUnit::Line, false), (CGScrollEventUnit::Pixel, true)] {
            let event = CGEvent::new_scroll_wheel_event2(None, unit, 2, 3, -2, 0).expect("an event");
            // One made here is otherwise for the window under the pointer.
            CGEvent::set_integer_value_field(Some(&event), CGEventField(WINDOW), test.window.windowNumber() as i64);
            let event = NSEvent::eventWithCGEvent(&event).expect("an event");
            test.app.postEvent_atStart(&event, false);
            test.step();
            let seen = test.seen();
            let [What::Scroll { dx, dy, precise: is, .. }] = seen[..] else { panic!("{seen:?}") };
            assert_eq!((dx as f64, dy as f64, is), (event.scrollingDeltaX(), event.scrollingDeltaY(), precise));
        }
    }

    fn fingers() {
        let mut test = Test::new(None);
        let id = test.id;
        test.stepper
            .wm(|wm| {
                let controls = [Rect::new(300.0, 0.0, 100.0, 30.0)];
                wm.change(id, Change::Chrome(Chrome::Own { bar: 30.0, edge: 0.0, controls: &controls, system_buttons: true }))
            })
            .expect("a bar");
        test.drain();
        test.seen();
        let began = NSTouchPhase::Began;
        let (moved, ended, still) = (NSTouchPhase::Moved, NSTouchPhase::Ended, NSTouchPhase::Stationary);

        let a = test.touch(began, &[("a", began, 200.0, 150.0)])[0];
        assert_eq!((a.kind, a.phase, a.at), (PointerKind::Finger, Phase::Begin, Point::new(200.0, 150.0)));
        let b = test.touch(began, &[("a", still, 200.0, 150.0), ("b", began, 300.0, 250.0)]);
        assert_eq!((b.len(), b[0].at), (1, Point::new(300.0, 250.0)));
        assert_ne!(a.id, b[0].id);
        let both = test.touch(moved, &[("a", moved, 210.0, 160.0), ("b", moved, 310.0, 260.0)]);
        assert!(both.iter().any(|p| p.id == a.id && p.at == Point::new(210.0, 160.0)) && both.len() == 2);
        let up = test.touch(ended, &[("a", ended, 210.0, 160.0), ("b", still, 310.0, 260.0)]);
        assert_eq!((up.len(), up[0].id, up[0].phase), (1, a.id, Phase::End));
        test.reset_touches();
        test.drain();
        let rest = test.pointers();
        assert_eq!((rest.len(), rest[0].id, rest[0].phase), (1, b[0].id, Phase::Cancel), "AppKit ended it with one down");

        let before = test.window.frame().origin;
        for (phase, x, y) in [(began, 200.0, 10.0), (moved, 230.0, 30.0), (ended, 200.0, 10.0)] {
            assert_eq!(test.touch(phase, &[("c", phase, x, y)]).len(), 0);
        }
        let after = test.window.frame().origin;
        assert_eq!((after.x - before.x, before.y - after.y), (30.0, 20.0), "it moved the window by its bar");
        assert_eq!(test.touch(began, &[("d", began, 350.0, 10.0)]).len(), 1, "a control on the bar is the program's");
    }

    fn menus() {
        const OPEN: u32 = 7;
        const PALETTE: u32 = 8;
        let mut test = Test::new(None);
        let items = [
            MenuItem::new(0, "Example", 0),
            MenuItem::new(1, "Quit", 1).key(Key::Char('q'), Mods::SUPER),
            MenuItem::new(0, "File", 0),
            MenuItem::new(1, "Open", OPEN).key(Key::F(11), Mods::empty()),
            MenuItem::separator(1),
            MenuItem { enabled: false, checked: true, ..MenuItem::new(1, "Lines", 2) },
            MenuItem::new(1, "More", 0),
            MenuItem::new(2, "Palette", PALETTE).key(Key::Char('p'), Mods::SUPER.union(Mods::SHIFT)),
            MenuItem::new(0, "Empty", 0),
        ];
        test.stepper.wm(|wm| wm.set_menus(&items)).expect("a menu bar");
        let bar = test.app.mainMenu().expect("a menu bar");
        let titles: Vec<_> = bar.itemArray().iter().map(|item| item.title().to_string()).collect();
        assert_eq!(titles, ["Example", "File", "Empty"]);
        let file = bar.itemAtIndex(1).and_then(|item| item.submenu()).expect("a menu");
        assert_eq!(file.numberOfItems(), 4);
        let at = |menu: &NSMenu, index| menu.itemAtIndex(index).expect("an item");
        assert_eq!(at(&file, 0).keyEquivalent().to_string(), "\u{f70e}");
        assert!(at(&file, 1).isSeparatorItem());
        assert!(!at(&file, 2).isEnabled() && at(&file, 2).state() == NSControlStateValueOn);
        let more = at(&file, 3).submenu().expect("a menu");
        let palette = at(&more, 0);
        assert_eq!(
            (palette.keyEquivalent().to_string().as_str(), palette.keyEquivalentModifierMask()),
            ("P", NSEventModifierFlags::Command)
        );

        file.performActionForItemAtIndex(0);
        test.step();
        assert_eq!(test.seen(), [What::Menu { command: OPEN }]);

        // Closed, the program has the keys itself.
        let keys = NSEventModifierFlags::Command | NSEventModifierFlags::Shift;
        test.press("P", 35, keys);
        assert!(matches!(test.seen()[..], [What::Key { .. }, What::Key { .. }]));
        // Open, the menu does, and the release that follows is nobody's.
        test.notify(unsafe { NSMenuDidBeginTrackingNotification }, Some(&bar));
        test.post_key(true, "P", 35, keys);
        test.step();
        assert_eq!(test.seen(), [What::MenuOpened, What::Menu { command: PALETTE }]);
        test.stepper.wm(|wm| wm.set_menus(&items[..2])).expect("a menu bar");
        assert_eq!(test.app.mainMenu().as_ref(), Some(&bar), "the open one stays");
        test.notify(unsafe { NSMenuDidEndTrackingNotification }, Some(&bar));
        assert_eq!(test.app.mainMenu().expect("a menu bar").numberOfItems(), 1);
        test.post_key(false, "P", 35, keys);
        test.drain();
        assert_eq!(test.seen(), []);
    }

    fn text_menu() {
        let mut test = Test::new(None);
        let id = test.id;
        test.post_mouse(NSEventType::RightMouseDown, Point::new(20.0, 30.0), 1);
        test.step();
        assert_eq!(test.pointers().len(), 1);
        let items = [MenuItem { enabled: false, ..MenuItem::new(1, "Copy", 1) }, MenuItem::separator(1), MenuItem::new(1, "Paste", 2)];
        test.stepper.wm(|wm| wm.open_menu(id, &items, Point::new(20.0, 30.0))).expect("a menu");
        test.while_tracking(|menu| {
            assert_eq!(menu.numberOfItems(), 3);
            menu.performActionForItemAtIndex(2);
            menu.cancelTracking();
        });
        test.step();
        let seen = test.seen();
        assert!(matches!(
            seen[..],
            [What::MenuOpened, What::Menu { command: 2 }, What::Pointer(Pointer { phase: Phase::Cancel, button: Button::Right, .. })]
        ));
        assert!(!test.stepper.wm(|wm| wm.input().button(Button::Right)), "AppKit had the release");
    }

    fn close_and_quit() {
        let mut test = Test::new(None);
        let id = test.id;
        let close = test.window.standardWindowButton(NSWindowButton::CloseButton).expect("a button");
        unsafe { close.performClick(None) };
        test.app.terminate(None);
        test.step();
        assert_eq!(test.seen(), [What::CloseAsked, What::QuitAsked]);
        assert!(test.stepper.wm(|wm| wm.window(id).is_some()));

        let second = test.stepper.wm(|wm| wm.open(&WindowSpec::default())).expect("a window");
        assert_eq!(test.stepper.wm(|wm| wm.windows().count()), 2);
        test.stepper.wm(|wm| wm.close(id));
        assert_eq!(test.stepper.wm(|wm| wm.windows().map(|(id, _)| id).collect::<Vec<_>>()), [second]);
    }

    const fn code(name: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*name)
    }

    thread_local! {
        static ANSWERS: RefCell<Vec<i32>> = const { RefCell::new(vec![]) };
    }

    /// Stands where AppKit takes the answer from the program. A late answer
    /// to a program's own event is not sent, and another program's event wants
    /// the user's consent.
    extern "C-unwind" fn resume(manager: &NSAppleEventManager, _: Sel, event: NSAppleEventManagerSuspensionID) {
        // SAFETY: the event waits for its answer. By name, as below.
        let error: Option<Retained<NSAppleEventDescriptor>> = unsafe {
            let reply = manager.replyAppleEventForSuspensionID(event);
            msg_send![&reply, paramDescriptorForKeyword: code(b"errn")]
        };
        ANSWERS.with_borrow_mut(|answers| answers.push(error.map_or(0, |error| error.int32Value())));
    }

    fn quit_answers() {
        let mut test = Test::new(None);
        let method = NSAppleEventManager::class().instance_method(sel!(resumeWithSuspensionID:)).expect("a method");
        // SAFETY: of the method's own type.
        unsafe { method.set_implementation(std::mem::transmute::<extern "C-unwind" fn(_, _, _), Imp>(resume)) };
        for (refuse, answer) in [(true, -128), (false, 0)] {
            // What the Dock and a logout send.
            const WAIT_FOR_REPLY: usize = 3;
            let mut error: Option<Retained<NSError>> = None;
            // SAFETY: by name, as the bindings want Core Services' crate for
            // the numbers' types.
            let reply: Option<Retained<NSAppleEventDescriptor>> = unsafe {
                let class = NSAppleEventDescriptor::class();
                let to: Retained<NSAppleEventDescriptor> = msg_send![class, descriptorWithProcessIdentifier: std::process::id() as i32];
                let quit: Retained<NSAppleEventDescriptor> = msg_send![
                    class, appleEventWithEventClass: code(b"aevt"), eventID: code(b"quit"), targetDescriptor: &*to,
                    returnID: -1i16, transactionID: 0i32
                ];
                msg_send![&quit, sendEventWithOptions: WAIT_FOR_REPLY, timeout: 1.0f64, error: &mut error]
            };
            assert!(reply.is_none() && error.is_some(), "no answer yet");
            test.step();
            assert_eq!(test.seen(), [What::QuitAsked]);
            assert_eq!(ANSWERS.take(), [0; 0], "it waits for the program");
            if refuse {
                test.stepper.wm(|wm| wm.refuse_quit());
            } else {
                test.stepper.finish();
            }
            assert_eq!(ANSWERS.take(), [answer]);
        }
    }

    fn wake() {
        let mut test = Test::new(None);
        let waker = test.stepper.wm(|wm| wm.waker());
        let thread = std::thread::spawn(move || (0..1000).for_each(|n| waker.wake(1 << (n % 3))));
        test.step();
        let mut bits = 0;
        thread.join().expect("a thread");
        test.drain();
        for what in test.seen() {
            match what {
                What::Woken { bits: more } => bits |= more,
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(bits, 0b111);
    }

    fn places() {
        let mut test = Test::new(None);
        let id = test.id;
        let monitor = test.stepper.wm(|wm| wm.monitors().iter().find(|monitor| monitor.primary).cloned()).expect("a monitor");
        assert_eq!((monitor.rect.x, monitor.rect.y), (0.0, 0.0));
        let at = Point::new(monitor.usable.x + 60.0, monitor.usable.y + 70.0);
        test.stepper.wm(|wm| {
            wm.change(id, Change::Place(at)).expect("a place");
            wm.change(id, Change::Size(Size::new(500.0, 300.0))).expect("a size");
            wm.change(id, Change::Title("Moved")).expect("a title");
        });
        test.step();
        assert_eq!(test.seen(), [What::Changed]);
        let window = test.stepper.wm(|wm| *wm.window(id).expect("a window"));
        let place = window.place.expect("a place");
        assert_eq!((window.size, Point::new(place.x, place.y)), (Size::new(500.0, 300.0), at), "growing keeps the top left");
        assert_eq!((window.monitor, window.shown, window.focused), (Some(monitor.id), false, false));
        assert!(place.height > 300.0 && window.scale >= 1.0 && window.refresh_hz > 0.0);
        assert_eq!(test.window.title().to_string(), "Moved");
        // On the screen, from its bottom: AppKit's own idea of the same.
        let top = test.window.frame().origin.y + test.window.frame().size.height;
        assert_eq!(top, (monitor.rect.height - at.y) as f64);
    }

    fn live_resize() {
        let mut test = Test::new(None);
        let id = test.id;
        let turns = test.stepper.app().turns;
        let window = test.window.clone();
        test.notify(unsafe { NSWindowWillStartLiveResizeNotification }, Some(&window));
        test.step();
        assert!(test.stepper.wm(|wm| wm.window(id).expect("a window").resizing));
        window.setContentSize(NSSize::new(444.0, 333.0));
        test.notify(unsafe { NSWindowDidEndLiveResizeNotification }, Some(&window));
        assert!(test.stepper.app().turns >= turns + 2, "the end is a step, before AppKit goes on");
        let window = test.stepper.wm(|wm| *wm.window(id).expect("a window"));
        assert_eq!((window.size, window.resizing), (Size::new(444.0, 333.0), false));
    }

    fn popups() {
        let mut test = Test::new(None);
        let id = test.id;
        test.place_events();
        let popup = test.stepper.wm(|wm| wm.open_popup(id, Layer::Menu)).expect("a popup");
        assert_eq!(test.stepper.wm(|wm| wm.open_popup(popup, Layer::Menu)), Err(Unsupported));
        let rect = Rect::new(-20.0, 180.0, 200.0, 150.0);
        let blur = Some(Blur { rect, radius: 10.0, opacity: 0.9, dark: true });
        let to = Popup { rect, anchor: Rect::default(), adjust: Adjust::empty(), input: &[rect], blur };
        let (place, bounds, surface) = test.stepper.wm(|wm| {
            wm.place_popup(popup, Some(&to));
            (wm.window(popup).expect("a popup").place, wm.popup_bounds(id), wm.surface(popup).expect("a surface"))
        });
        assert_eq!(place, Some(rect));
        assert!(bounds.width >= 400.0 && bounds.height >= 300.0, "the whole screen: {bounds:?}");
        let panel = view_of(&surface).window().expect("a panel");
        let owner = test.window.contentRectForFrameRect(test.window.frame());
        let frame = panel.frame();
        assert_eq!(frame.size, NSSize::new(200.0, 150.0));
        assert_eq!(frame.origin.x, owner.origin.x - 20.0);
        assert_eq!(frame.origin.y + frame.size.height, owner.origin.y + owner.size.height - 180.0);
        assert!(!panel.canBecomeKeyWindow());

        // A press on it, as its own window gives it.
        let at = NSPoint::new(30.0, 150.0 - 40.0);
        test.place_events_in(&panel, at, Point::new(10.0, 220.0));
        test.post_mouse_in(&panel, NSEventType::LeftMouseDown, at, 1);
        test.post_mouse_in(&panel, NSEventType::LeftMouseUp, at, 1);
        test.drain();
        let pointers = test.pointers();
        assert_eq!((pointers.len(), pointers[0].at), (2, Point::new(10.0, 220.0)));

        // Off its parts, the mouse is for what is below.
        let part = Rect::new(-20.0, 180.0, 50.0, 60.0);
        test.stepper.wm(|wm| wm.place_popup(popup, Some(&Popup { input: &[part], ..to })));
        for (x, ignores) in [(30.0, false), (130.0, true), (30.0, false)] {
            // The Mac's own mouse counts too, and someone may be moving it.
            let followed = (0..10).any(|_| {
                test.post_mouse_in(&panel, NSEventType::MouseMoved, NSPoint::new(x, at.y), 0);
                test.step();
                panel.ignoresMouseEvents() == ignores
            });
            assert!(followed, "at {x}");
        }

        test.stepper.wm(|wm| wm.place_popup(popup, None));
        assert!(!panel.isVisible());
        test.stepper.wm(|wm| wm.close(popup));
        assert_eq!(test.stepper.wm(|wm| wm.window(popup).copied()), None);
    }

    fn clipboard() {
        let test = Test::new(None);
        // Not the clipboard itself, which is the user's. This one is too, if
        // less so, and gets back what it had.
        let board = Board::Selection;
        let mut had = String::new();
        let any = test.stepper.wm(|wm| wm.paste(board, &mut had)).expect("a board");
        let mut text = String::from("> ");
        let result = test.stepper.wm(|wm| {
            wm.copy(board, "naïve 日本", "<b>naïve</b>").expect("a board");
            let got = (wm.paste(board, &mut text), wm.has_text(board));
            wm.copy(board, if any { &had } else { "" }, "").expect("a board");
            got
        });
        assert_eq!((result, text.as_str()), ((Ok(true), true), "> naïve 日本"));
    }

    fn idle() {
        let mut test = Test::new(None);
        test.drain();
        let turns = test.stepper.app().turns;
        for _ in 0..3 {
            test.drain();
        }
        assert_eq!(test.stepper.app().turns, turns);
    }
}

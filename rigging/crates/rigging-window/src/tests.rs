//! The shared rules, over a system that does as a test says.
mod line;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use line::Line;

use crate::core::Core;
use crate::key::KeySet;
use crate::platform::{Later, Platform};
use crate::text::{Tell, key_is_the_programs};
use crate::window::covered;
use crate::*;

/// What the system does when it is next waited on.
type Then = Box<dyn FnOnce(&Fake, &Core)>;

struct Fake {
    core: Weak<Core>,
    now: Cell<Instant>,
    script: RefCell<VecDeque<Then>>,
    /// How long each wait was to be.
    waits: RefCell<Vec<Option<Duration>>>,
    windows: RefCell<Vec<(WindowId, Window)>>,
    roused: Cell<bool>,
    rouse: Sender<()>,
    rouses: Receiver<()>,
    log: RefCell<Vec<String>>,
    /// Asks the program things as each change is made, as AppKit does.
    nosy: Cell<bool>,
    monitors: Cell<u32>,
    held: Cell<bool>,
}

impl Fake {
    fn note(&self, line: String) {
        self.log.borrow_mut().push(line);
    }

    fn set(&self, id: WindowId, change: impl FnOnce(&mut Window)) {
        change(&mut self.windows.borrow_mut().iter_mut().find(|(each, _)| *each == id).expect("a window").1);
    }
}

impl Platform for Fake {
    fn now(&self) -> Instant {
        self.now.get()
    }

    fn pump(&self, until: Option<Instant>) {
        let core = self.core.upgrade().expect("the core");
        let wait = until.map(|until| until.saturating_duration_since(self.now()));
        self.waits.borrow_mut().push(wait);
        if self.roused.replace(false) || wait == Some(Duration::ZERO) {
            return;
        }
        let next = self.script.borrow_mut().pop_front();
        match (next, until) {
            (Some(act), _) => act(self, &core),
            (None, Some(until)) => self.now.set(until),
            // Only another thread can end this one.
            (None, None) => self.rouses.recv().expect("a wake"),
        }
    }

    fn rouse(&self) {
        self.roused.set(true);
    }

    fn rouser(&self) -> Box<dyn Fn() + Send + Sync> {
        let rouse = self.rouse.clone();
        Box::new(move || rouse.send(()).unwrap_or_default())
    }

    fn window(&self, id: WindowId) -> Option<Window> {
        self.windows.borrow().iter().find(|(each, _)| *each == id).map(|(_, window)| *window)
    }

    fn monitors(&self, out: &mut Vec<Monitor>) {
        for id in 0..self.monitors.get() {
            let rect = Rect::new(0.0, 0.0, 100.0, 100.0);
            out.push(Monitor { id: MonitorId(id), name: String::new(), rect, usable: rect, scale: 1.0, primary: id == 0 });
        }
    }

    fn open(&self, id: WindowId, spec: &WindowSpec) -> Result<(), Unsupported> {
        self.windows.borrow_mut().push((id, Window { size: spec.size, ..Window::default() }));
        Ok(())
    }

    fn can(&self, later: Later) -> bool {
        !matches!(later, Later::Minimized(_))
    }

    fn make(&self, id: WindowId, later: Later) {
        self.note(format!("{later:?}"));
        match later {
            Later::Shown(shown) => self.set(id, |window| window.shown = shown),
            Later::Size(size) => self.set(id, |window| window.size = size),
            Later::Close => self.windows.borrow_mut().retain(|(each, _)| *each != id),
            _ => {}
        }
        if self.nosy.get() {
            let core = self.core.upgrade().expect("the core");
            assert!(!core.pass(), "a turn inside a change");
            core.step();
            assert!(core.text_state(id).is_some(), "the system may ask for the text while it makes a change");
            core.tell(Some(id), What::CloseAsked);
        }
    }

    fn tell(&self, _: WindowId, tell: Tell) {
        self.note(format!("{tell:?}"));
    }

    fn turned(&self, _: Option<Instant>, hold: bool) {
        self.held.set(hold);
    }

    fn answer_quit(&self, agreed: bool) {
        self.note(if agreed { "agreed" } else { "refused" }.into());
    }
}

/// A turn's answer, for a program that says what each one does.
type Turn = Box<dyn FnMut(&mut Program, &mut Wm, &Events) -> Wait>;

struct Program {
    window: WindowId,
    line: Option<Line>,
    seen: Vec<What>,
    typed: String,
    turns: u32,
    does: Option<Turn>,
    log: Vec<&'static str>,
}

impl App for Program {
    fn turn(&mut self, wm: &mut Wm, events: Events<'_>) -> Wait {
        self.turns += 1;
        for event in events.list {
            self.seen.push(event.what);
            if let What::Text { text, .. } = &event.what {
                self.typed.push_str(events.text(text));
            }
        }
        let Some(mut does) = self.does.take() else { return Wait::ForEvent };
        let wait = does(self, wm, &events);
        self.does = Some(does);
        wait
    }

    fn text(&mut self, _: WindowId) -> Option<&mut dyn TextInput> {
        self.line.as_mut().map(|line| line as _)
    }

    fn suspend(&mut self, _: &mut Wm) {
        self.log.push("suspend");
    }

    fn stop(&mut self, _: &mut Wm) {
        self.log.push("stop");
    }
}

struct Test {
    fake: Rc<Fake>,
    core: Rc<Core>,
    stepper: Stepper<Program>,
    id: WindowId,
}

fn start(line: Option<Line>) -> Test {
    let (rouse, rouses) = channel();
    let mut fake = None;
    let core = Core::new(|core| {
        let new = Rc::new(Fake {
            core,
            now: Cell::new(Instant::now()),
            script: RefCell::default(),
            waits: RefCell::default(),
            windows: RefCell::default(),
            roused: Cell::default(),
            rouse,
            rouses,
            log: RefCell::default(),
            nosy: Cell::default(),
            monitors: Cell::new(1),
            held: Cell::default(),
        });
        fake = Some(new.clone());
        new
    });
    let fake = fake.expect("just made");
    let stepper = Stepper::over((core.clone(), fake.clone()), |wm| {
        let window = wm.open(&WindowSpec::default()).expect("a window");
        Program { window, line, seen: vec![], typed: String::new(), turns: 0, does: None, log: vec![] }
    });
    assert_eq!(stepper.step(None), Wait::ForEvent, "a turn follows the start");
    let id = stepper.app().window;
    fake.log.take();
    fake.waits.take();
    Test { fake, core, stepper, id }
}

impl Test {
    fn then(&self, act: impl FnOnce(&Fake, &Core) + 'static) {
        self.fake.script.borrow_mut().push_back(Box::new(act));
    }

    fn does(&mut self, does: impl FnMut(&mut Program, &mut Wm, &Events) -> Wait + 'static) {
        self.stepper.app().does = Some(Box::new(does));
    }

    fn seen(&mut self) -> Vec<What> {
        std::mem::take(&mut self.stepper.app().seen)
    }

    fn step(&mut self) {
        self.stepper.step(None);
    }

    fn line(&mut self) -> String {
        self.stepper.app().line.as_ref().expect("a line").string()
    }
}

fn key(code: KeyCode, down: bool) -> What {
    What::Key { code, key: Key::Unknown, down, repeat: false, mods: Mods::empty() }
}

#[test]
fn one_turn_has_everything_that_came_together_in_order() {
    let mut test = start(None);
    let id = test.id;
    test.then(move |fake, core| {
        core.push(Some(id), fake.now(), key(KeyCode::A, true));
        core.push_text(Some(id), fake.now(), |text| text.push('a'), |text| What::Text { text, code: KeyCode::A, mods: Mods::empty() });
        core.push(Some(id), fake.now(), key(KeyCode::B, true));
        core.push_text(Some(id), fake.now(), |text| text.push('é'), |text| What::Text { text, code: KeyCode::B, mods: Mods::empty() });
        core.push(Some(id), fake.now(), key(KeyCode::A, false));
    });
    test.does(|_, wm, _| {
        assert!(wm.input().key(KeyCode::B) && !wm.input().key(KeyCode::A), "what is held is as after the events");
        Wait::ForEvent
    });
    test.step();
    assert_eq!(test.stepper.app().turns, 2);
    assert_eq!(test.stepper.app().typed, "aé");
    let seen = test.seen();
    assert_eq!(seen.len(), 5);
    assert_eq!((seen[0], seen[2], seen[4]), (key(KeyCode::A, true), key(KeyCode::B, true), key(KeyCode::A, false)));
}

#[test]
fn what_is_asked_outside_a_turn_shows_at_once() {
    let test = start(None);
    let id = test.id;
    let size = Size::new(30.0, 40.0);
    test.stepper.wm(|wm| wm.change(id, Change::Size(size))).expect("a size");
    assert_eq!(test.stepper.wm(|wm| wm.window(id).map(|window| window.size)), Some(size));
    let mut test = test;
    test.step();
    assert_eq!(test.seen(), [What::Changed], "and is told, as any other change is");
}

#[test]
fn what_runs_while_the_layer_waits_may_ask_too() {
    let test = Rc::new(start(None));
    let (inner, id) = (test.clone(), test.id);
    test.then(move |fake, core| {
        inner.stepper.wm(|wm| wm.change(id, Change::Shown(true))).expect("a change");
        assert!(inner.stepper.wm(|wm| wm.window(id).is_some_and(|window| window.shown)));
        core.push(Some(id), fake.now(), key(KeyCode::A, true));
    });
    test.stepper.step(None);
    assert!(test.stepper.app().seen.contains(&key(KeyCode::A, true)));
}

#[test]
fn asking_from_inside_the_text_input_leaves_it_be() {
    let test = Rc::new(start(Some(Line::default())));
    let (inner, id) = (test.clone(), test.id);
    test.fake.log.take();
    test.core.edit_text(id, |_| {
        inner.stepper.wm(|wm| wm.window(id).is_some());
    });
    assert!(test.core.has_input(id));
    assert_eq!(test.fake.log.take(), [""; 0], "the system is told nothing");
}

#[test]
fn later_presses_wait_for_as_long_as_the_program_says() {
    let mut test = start(None);
    let id = test.id;
    test.then(move |fake, core| core.push(Some(id), fake.now(), key(KeyCode::A, true)));
    test.does(|_, wm, _| {
        wm.hold_presses(true);
        Wait::ForEvent
    });
    test.step();
    assert!(test.fake.held.get());
    test.stepper.wm(|wm| wm.window(id).is_some());
    assert!(test.fake.held.get(), "asking something else doesn't let them go");
    test.stepper.wm(|wm| wm.hold_presses(false));
    assert!(!test.fake.held.get());
}

#[test]
fn a_program_can_refuse_to_quit_or_be_told_to() {
    let mut test = start(None);
    test.does(|_, wm, _| {
        wm.refuse_quit();
        Wait::ForEvent
    });
    test.then(|_, core| core.tell(None, What::QuitAsked));
    test.step();
    assert_eq!(test.fake.log.take(), ["refused"]);
    test.stepper.finish();
    test.stepper.finish();
    assert_eq!(test.stepper.app().log, ["stop"], "once");
    assert_eq!(test.fake.log.take(), ["agreed"]);
    assert_eq!(test.stepper.step(None), Wait::Exit(0));
}

#[test]
fn an_empty_text_event_is_no_event() {
    let test = start(None);
    test.core.push_text(None, test.fake.now(), |_| {}, |_| What::Edited);
    assert!(!test.core.pass());
}

#[test]
fn a_turn_comes_when_it_was_asked_for() {
    let mut test = start(None);
    let began = test.fake.now();
    let mut left = 3;
    test.does(move |_, wm, _| {
        left -= 1;
        if left == 0 { Wait::ForEvent } else { Wait::Until(wm.platform.now() + Duration::from_millis(16)) }
    });
    test.then(|_, core| core.tell(None, What::Resume));
    test.step();
    test.step();
    test.step();
    assert_eq!(test.fake.now() - began, Duration::from_millis(32));
    assert_eq!(test.seen(), [What::Resume], "a deadline brings no event");
    let waits = test.fake.waits.take();
    assert!(waits.iter().flatten().all(|wait| [Duration::ZERO, Duration::from_millis(16)].contains(wait)), "{waits:?}");
}

#[test]
fn an_event_comes_before_the_time_asked_for() {
    let mut test = start(None);
    test.does(|_, wm, _| Wait::Until(wm.platform.now() + Duration::from_secs(5)));
    test.then(|_, core| core.tell(None, What::Pause));
    test.step();
    let began = test.fake.now();
    test.then(|fake, core| {
        fake.now.set(fake.now() + Duration::from_secs(1));
        core.tell(None, What::Resume);
    });
    test.step();
    assert_eq!(test.fake.now() - began, Duration::from_secs(1));
    assert_eq!(test.seen(), [What::Pause, What::Resume]);
}

#[test]
fn nothing_happening_brings_no_turn() {
    let test = start(None);
    for _ in 0..5 {
        test.then(|_, _| {});
    }
    let soon = test.fake.now() + Duration::from_secs(1);
    test.stepper.step(Some(soon));
    assert_eq!(test.stepper.app().turns, 1);
    // Something was looked at again, and was as before.
    test.then(|_, core| core.touch());
    test.stepper.step(Some(soon + Duration::from_secs(1)));
    assert_eq!(test.stepper.app().turns, 1);
}

#[test]
fn wakes_from_other_threads_arrive_as_one_event() {
    let mut test = start(None);
    let waker = test.stepper.wm(|wm| wm.waker());
    let threads: Vec<_> = (0..8)
        .map(|bit| {
            let waker = waker.clone();
            std::thread::spawn(move || (0..100).for_each(|_| waker.wake(1 << bit)))
        })
        .collect();
    for thread in threads {
        thread.join().expect("a thread");
    }
    test.step();
    assert_eq!(test.seen(), [What::Woken { bits: 0xff }]);
    assert_eq!(test.stepper.app().turns, 2);

    // One that comes while the layer waits, whose bits say nothing.
    std::thread::scope(|scope| {
        scope.spawn(|| waker.wake(0));
        test.step();
    });
    assert_eq!(test.seen(), [What::Woken { bits: 0 }]);
}

#[test]
fn a_change_is_made_after_the_turn_and_the_next_one_hears_of_it() {
    let mut test = start(None);
    let id = test.id;
    test.does(move |program, wm, _| {
        if program.turns == 2 {
            assert_eq!(wm.change(id, Change::Minimized(true)), Err(Unsupported));
            wm.change(id, Change::Size(Size::new(300.0, 200.0))).expect("a size");
            wm.change(id, Change::Shown(true)).expect("shown");
            assert_eq!(wm.window(id).expect("a window").size, Size::new(800.0, 600.0));
        }
        Wait::ForEvent
    });
    test.then(|_, core| core.tell(None, What::Resume));
    test.step();
    assert_eq!(test.fake.log.take(), ["Size(Size { width: 300.0, height: 200.0 })", "Shown(true)"]);
    test.step();
    assert_eq!(test.seen(), [What::Resume, What::Changed]);
    let window = test.stepper.wm(|wm| *wm.window(id).expect("a window"));
    assert_eq!((window.size, window.shown), (Size::new(300.0, 200.0), true));
}

#[test]
fn the_system_can_ask_while_a_change_is_made_but_not_bring_a_turn() {
    let mut test = start(Some(Line::default()));
    let id = test.id;
    test.fake.nosy.set(true);
    test.does(move |program, wm, _| {
        if program.turns == 2 {
            wm.change(id, Change::Focus).expect("focus");
        }
        Wait::ForEvent
    });
    test.then(|_, core| core.tell(None, What::Resume));
    test.step();
    assert_eq!(test.stepper.app().turns, 2);
    test.step();
    assert_eq!(test.seen(), [What::Resume, What::CloseAsked], "what it said comes in the next turn");
}

#[test]
fn a_question_during_a_turn_has_no_answer() {
    let mut test = start(Some(Line::default()));
    let (core, id) = (Rc::downgrade(&test.core), test.id);
    let asked = Rc::new(Cell::new(false));
    let said = asked.clone();
    test.does(move |_, _, _| {
        let core = core.upgrade().expect("the core");
        assert_eq!(core.text_state(id), None);
        assert!(!core.pass());
        said.set(true);
        Wait::ForEvent
    });
    test.then(|_, core| core.tell(None, What::Resume));
    test.step();
    assert!(asked.get());
}

#[test]
fn a_live_resize_turns_at_each_step() {
    let mut test = start(None);
    let id = test.id;
    test.then(move |fake, core| {
        for width in [400.0, 500.0] {
            fake.set(id, |window| window.size.width = width);
            core.step();
        }
        core.step();
    });
    let soon = test.fake.now() + Duration::from_secs(1);
    test.stepper.step(Some(soon));
    assert_eq!(test.stepper.app().turns, 4, "one for each, though the last brought nothing");
    assert_eq!(test.seen(), [What::Changed, What::Changed]);
}

#[test]
fn a_suspend_is_done_when_it_returns() {
    let mut test = start(None);
    let (id, core) = (test.id, test.core.clone());
    test.fake.set(id, |window| window.visible = true);
    core.suspend();
    assert_eq!(test.seen(), [What::Changed], "what had happened comes first");
    assert_eq!(test.stepper.app().log, ["suspend"]);
    core.tell(None, What::LowMemory);
    core.step();
    assert!(!core.pass());
    assert_eq!(core.deadline(), None, "or the system would be kept awake");
    core.suspend();
    assert_eq!(test.stepper.app().log, ["suspend"]);
    core.resume();
    assert!(core.pass());
    assert_eq!(test.seen(), [What::LowMemory]);
}

#[test]
fn the_end_comes_once() {
    let mut test = start(None);
    test.does(|_, _, _| Wait::Exit(3));
    test.then(|_, core| core.tell(None, What::QuitAsked));
    assert_eq!(test.stepper.step(None), Wait::Exit(3));
    assert_eq!(test.stepper.step(None), Wait::Exit(3));
    assert_eq!(test.stepper.app().log, ["stop"]);
    assert_eq!(test.stepper.app().turns, 2);
    assert_eq!(test.fake.log.take(), ["agreed"]);
}

#[test]
fn windows_the_system_makes_and_takes() {
    let mut test = start(None);
    test.then(|fake, core| core.adopt(|id| fake.windows.borrow_mut().push((id, Window::default()))));
    test.step();
    assert_eq!(test.seen(), [What::Opened]);
    let ids: Vec<_> = test.stepper.wm(|wm| wm.windows().map(|(id, _)| id).collect());
    assert_eq!(ids.len(), 2);
    let gone = ids[1];
    test.then(move |fake, core| {
        fake.windows.borrow_mut().retain(|(id, _)| *id != gone);
        core.touch();
    });
    test.step();
    assert_eq!(test.seen(), [What::Closed]);
    assert!(test.stepper.wm(|wm| wm.window(gone).is_none()));
}

#[test]
fn a_closed_window_is_gone_at_once() {
    let test = start(Some(Line::default()));
    let id = test.id;
    test.stepper.wm(|wm| {
        wm.close(id);
        assert!(wm.window(id).is_none());
    });
    assert_eq!(test.fake.log.take(), ["Close"]);
    assert!(!test.core.has_input(id));
}

#[test]
fn new_monitors_are_a_change_of_settings_only_when_settings_changed() {
    let mut test = start(None);
    test.fake.monitors.set(2);
    test.then(|_, core| core.touch_system());
    let soon = test.fake.now() + Duration::from_secs(1);
    test.stepper.step(Some(soon));
    assert_eq!(test.stepper.wm(|wm| wm.monitors().len()), 2);
    assert_eq!(test.seen(), []);
}

#[test]
fn the_system_writes_in_the_text_input() {
    let mut test = start(Some(Line::default()));
    let id = test.id;
    test.then(move |_, core| {
        core.edit_text(id, |text| text.insert("naive ", None));
        core.edit_text(id, |text| text.mark("にほ", 2..2, None, None));
        let state = core.text_state(id).expect("a text input");
        assert_eq!((state.marked, state.selected), (Some(6..8), 8..8));
        core.edit_text(id, |text| text.insert("日本", None));
        core.edit_text(id, |text| text.select(2..3));
        core.edit_text(id, |text| text.insert("ï", None));
        core.edit_text(id, |text| text.select(8..8));
        core.edit_text(id, |text| text.delete_back());
        assert_eq!(core.text_in(id, 0..99), Some(("naïve 日".into(), 0..7)));
    });
    test.step();
    assert_eq!(test.line(), "naïve 日");
    assert_eq!(test.seen(), [What::Edited], "one event, however much it wrote");
    assert_eq!(test.fake.log.take(), Vec::<String>::new(), "and it needs no telling of what it did");
}

#[test]
fn half_typed_text_can_be_kept() {
    let mut test = start(Some(Line::default()));
    let id = test.id;
    let core = test.core.clone();
    assert!(!core.finish_text(id), "there is none");
    core.edit_text(id, |text| text.mark("´", 1..1, None, None));
    assert!(core.finish_text(id));
    assert_eq!(core.text_state(id).expect("a text input").marked, None);
    test.step();
    assert_eq!(test.line(), "´");
}

#[test]
fn what_is_typed_after_a_press_meets_the_text_as_the_press_left_it() {
    let mut test = start(Some(Line::default()));
    let id = test.id;
    test.does(|program, _, events| {
        let enter = events.list.iter().any(|event| matches!(event.what, What::Key { code: KeyCode::ENTER, down: true, .. }));
        if enter {
            program.typed = program.line.replace(Line { id: 2, ..Line::default() }).expect("a line").string();
        }
        Wait::ForEvent
    });
    test.then(move |fake, core| {
        core.edit_text(id, |text| text.insert("ls", None));
        core.push(Some(id), fake.now(), key(KeyCode::ENTER, true));
        core.push(Some(id), fake.now(), key(KeyCode::ENTER, false));
        core.edit_text(id, |text| text.insert("x", None));
    });
    test.step();
    assert_eq!(test.stepper.app().typed, "ls");
    assert_eq!(test.line(), "x");
}

#[test]
fn the_system_hears_what_the_program_did_to_the_text() {
    let mut test = start(None);
    let id = test.id;
    let turn = |test: &mut Test, change: fn(&mut Program)| {
        test.does(move |program, _, _| {
            change(program);
            Wait::ForEvent
        });
        test.core.tell(None, What::Resume);
        test.step();
        test.fake.log.take()
    };
    let tell = |tell: Tell| vec![format!("{tell:?}")];

    let focused = turn(&mut test, |program| program.line = Some(Line::default()));
    assert_eq!(focused, tell(Tell { focus: Some(true), kind: Some(TextKind::Prose), ..Tell::default() }));
    assert_eq!(turn(&mut test, |_| {}), Vec::<String>::new());

    let typed = turn(&mut test, |program| program.line.as_mut().expect("a line").insert("a", None));
    assert_eq!(typed, tell(Tell { edited: true, moved: true, ..Tell::default() }));

    test.core.edit_text(id, |text| text.mark("´", 1..1, None, None));
    let kept = turn(&mut test, |program| program.line.as_mut().expect("a line").finish());
    assert_eq!(kept, tell(Tell { unmarked: true, edited: true, ..Tell::default() }));

    test.core.edit_text(id, |text| text.mark("´", 1..1, None, None));
    let gone = turn(&mut test, |program| program.line = None);
    assert_eq!(gone, tell(Tell { focus: Some(false), unmarked: true, ..Tell::default() }));
}

#[test]
fn a_keyboard_the_user_put_away_stays_away_until_there_is_another_input() {
    let mut test = start(Some(Line::default()));
    let id = test.id;
    test.core.end_text(id);
    test.step();
    assert_eq!(test.seen(), [What::TextEnded]);
    assert!(!test.core.has_input(id));
    assert_eq!(test.fake.log.take(), Vec::<String>::new());
    test.stepper.app().line = Some(Line { id: 9, ..Line::default() });
    test.stepper.wm(|_| ());
    assert!(test.core.has_input(id));
}

#[test]
fn modifiers_are_forgotten_when_another_program_has_them() {
    let mut test = start(None);
    let id = test.id;
    let core = test.core.clone();
    let mods = Mods::SHIFT;
    core.push(Some(id), test.fake.now(), What::Key { code: KeyCode::LEFT_SHIFT, key: Key::Shift, down: true, repeat: false, mods });
    core.push(Some(id), test.fake.now(), What::Key { code: KeyCode::A, key: Key::Char('A'), down: true, repeat: false, mods });
    core.forget_modifiers();
    assert!(!core.key_is_down(KeyCode::LEFT_SHIFT) && core.key_is_down(KeyCode::A));
    test.does(|_, wm, _| {
        assert_eq!(wm.input().mods, Mods::empty());
        Wait::ForEvent
    });
    test.step();
}

#[test]
fn a_popup_moves_at_once_or_is_unsupported() {
    let test = start(None);
    let id = test.id;
    test.stepper.wm(|wm| {
        assert_eq!(wm.open_popup(id, Layer::Menu), Err(Unsupported));
        assert_eq!(wm.set_menus(&[]), Err(Unsupported));
        assert_eq!(wm.copy(Board::Clipboard, "a", ""), Err(Unsupported));
        assert_eq!(wm.popup_bounds(id), Rect::new(0.0, 0.0, 800.0, 600.0), "the owner itself");
    });
}

#[test]
fn keys_know_their_meaning() {
    assert_eq!(Key::meaning(KeyCode::A, "q"), Key::Char('q'));
    assert_eq!(Key::meaning(KeyCode::UP, "\u{f700}"), Key::Up);
    assert_eq!(Key::meaning(KeyCode::F12, ""), Key::F(12));
    assert_eq!(Key::meaning(KeyCode::F13, ""), Key::F(13));
    assert_eq!(Key::meaning(KeyCode::RIGHT_ALT, ""), Key::Alt);
    assert_eq!(Key::meaning(KeyCode::QUOTE, ""), Key::Unknown, "a dead key");
    let mut keys = KeySet::default();
    assert!(!keys.set(KeyCode::RIGHT_SUPER, true) && keys.contains(KeyCode::RIGHT_SUPER));
    keys.set(KeyCode::UNKNOWN, true);
    keys.clear_modifiers();
    assert_eq!(keys, KeySet::default());
}

#[test]
fn a_text_input_has_the_keys_that_type() {
    let is = |code, key, mods, marked| key_is_the_programs(code, key, mods, marked);
    assert!(!is(KeyCode::A, Key::Char('a'), Mods::empty(), false));
    assert!(!is(KeyCode::A, Key::Char('å'), Mods::ALT, false));
    assert!(is(KeyCode::A, Key::Char('a'), Mods::CTRL, false));
    assert!(is(KeyCode::V, Key::Char('v'), Mods::SUPER, true));
    assert!(is(KeyCode::ENTER, Key::Enter, Mods::empty(), false));
    assert!(!is(KeyCode::ENTER, Key::Enter, Mods::empty(), true), "it picks what is half-typed");
    assert!(!is(KeyCode::QUOTE, Key::Unknown, Mods::ALT, false), "a dead key");
}

#[test]
fn only_a_docked_keyboard_covers_a_window() {
    let size = Size::new(800.0, 1000.0);
    assert_eq!(covered(size, Rect::new(0.0, 700.0, 800.0, 300.0)), 300.0);
    assert_eq!(covered(size, Rect::new(-200.0, 700.0, 1200.0, 400.0)), 300.0, "a window that isn't the whole screen");
    assert_eq!(covered(size, Rect::new(0.0, 1000.0, 800.0, 300.0)), 0.0, "put away");
    assert_eq!(covered(size, Rect::new(400.0, 600.0, 320.0, 250.0)), 0.0, "floating");
    assert_eq!(covered(size, Rect::default()), 0.0);
}

#[test]
fn dropped_files_are_paths() {
    let text = "/a b\0/ü\0";
    let events = Events::new(&[], text);
    let paths: Vec<_> = events.paths(&TextRef { start: 0, end: text.len() as u32 }).collect();
    assert_eq!(paths, ["/a b", "/ü"]);
}

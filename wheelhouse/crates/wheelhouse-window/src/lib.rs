//! rigging-window for the native host's window manager hooks; the C boundary
//! is include/window.h, which says what each call does.
#![allow(clippy::missing_safety_doc)] // The header says how long each pointer must last.
mod convert;
mod host;

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::ptr;
use std::slice::from_raw_parts;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use convert::{button, chrome, cursor, menu, phase};
pub use convert::{ChromeC, MenuItemC};
pub use host::{Host, Range, Rect, Text, TextState};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rigging_window::{
    Adjust, App, Blur, Board, Change, Events, Layer, MonitorId, Options, Point, PointerKind, Popup, Size, Stepper, TextInput, Wait, Waker,
    What, WindowId, WindowSpec, Wm,
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Event {
    kind: u32,
    window: u32,
    age: f64,
    id: u32,
    key: u16,
    mods: u8,
    down: u8,
    repeat: u8,
    precise: u8,
    phase: u8,
    button: u8,
    x: f32,
    y: f32,
    dx: f32,
    dy: f32,
    text: Text,
}

struct Shell {
    host: Host,
    /// A turn's events, kept for its room.
    events: Vec<Event>,
    input: host::Input,
}

impl App for Shell {
    fn turn(&mut self, wm: &mut Wm, events: Events<'_>) -> Wait {
        self.events.clear();
        self.events.extend(events.list.iter().filter_map(|event| flat(event, &events)));
        // Until `wheelhouse_window_text_acted`.
        wm.hold_presses(true);
        TURN.set(wm);
        let end = (self.host.turn)(self.events.as_ptr(), self.events.len());
        TURN.set(ptr::null_mut());
        if end != 0 {
            Wait::Exit(0)
        } else {
            Wait::ForEvent
        }
    }

    fn text(&mut self, window: WindowId) -> Option<&mut dyn TextInput> {
        self.input.of(&self.host, window.number()).then_some(&mut self.input as _)
    }
}

fn flat(event: &rigging_window::Event, events: &Events<'_>) -> Option<Event> {
    let mut to = Event {
        kind: 0,
        window: event.window.map_or(0, WindowId::number),
        age: event.at.elapsed().as_secs_f64(),
        id: 0,
        key: 0,
        mods: 0,
        down: 0,
        repeat: 0,
        precise: 0,
        phase: 0,
        button: 0,
        x: 0.0,
        y: 0.0,
        dx: 0.0,
        dy: 0.0,
        text: Text::of(""),
    };
    let mut at = Point::default();
    to.kind = match event.what {
        What::Key { code, down, repeat, mods, .. } => {
            (to.key, to.down, to.repeat, to.mods) = (code.0, down.into(), repeat.into(), mods.bits());
            1
        }
        What::Text { text, code, mods } => {
            (to.text, to.key, to.mods) = (Text::of(events.text(&text)), code.0, mods.bits());
            2
        }
        What::Pointer(pointer) => {
            at = pointer.at;
            (to.id, to.phase, to.button, to.mods) = (pointer.id, phase(pointer.phase), button(pointer.button), pointer.mods.bits());
            if pointer.kind == PointerKind::Finger {
                4
            } else {
                3
            }
        }
        What::Scroll { at: over, dx, dy, precise, phase: now, mods, .. } => {
            at = over;
            (to.dx, to.dy, to.precise, to.phase, to.mods) = (dx, dy, precise.into(), phase(now), mods.bits());
            5
        }
        What::Magnify { at: over, by, phase: now, mods } => {
            at = over;
            (to.dx, to.phase, to.mods) = (by, phase(now), mods.bits());
            6
        }
        What::Changed => 7,
        What::CloseAsked => 8,
        What::Edited => 9,
        What::FilesDropped { at: over, paths } => {
            at = over;
            to.text = Text::of(events.text(&paths));
            10
        }
        What::MenuOpened => 11,
        What::Menu { command } => {
            to.id = command;
            12
        }
        What::QuitAsked => 13,
        What::Woken { bits } => {
            to.id = bits;
            14
        }
        _ => return None,
    };
    (to.x, to.y) = (at.x, at.y);
    Some(to)
}

thread_local! {
    static STEPPER: OnceCell<Stepper<Shell>> = const { OnceCell::new() };
    /// The turn's own `Wm`, while the host is in one.
    static TURN: Cell<*mut Wm> = const { Cell::new(ptr::null_mut()) };
    static ASKING: Cell<bool> = const { Cell::new(false) };
    static PASTED: RefCell<String> = const { RefCell::new(String::new()) };
}

static WAKER: OnceLock<Waker> = OnceLock::new();

/// In a turn or out of one. None before the start.
fn with<R>(ask: impl FnOnce(&mut Wm) -> R) -> Option<R> {
    let turn = TURN.get();
    if !turn.is_null() {
        // SAFETY: `Shell::turn` put it there, and doesn't touch it until the
        // host has returned; the host's calls come one at a time.
        return Some(ask(unsafe { &mut *turn }));
    }
    STEPPER.with(|stepper| {
        let stepper = stepper.get()?;
        ASKING.set(true);
        let answer = stepper.wm(ask);
        ASKING.set(false);
        Some(answer)
    })
}

fn on<R>(window: u32, ask: impl FnOnce(&mut Wm, WindowId) -> R) -> Option<R> {
    let id = WindowId::from_number(window)?;
    with(|wm| ask(wm, id))
}

fn change(window: u32, to: Change<'_>) {
    on(window, |wm, id| wm.change(id, to));
}

/// # Safety
/// `items` has `count` of them, or is null.
unsafe fn list<'a, T>(items: *const T, count: usize) -> &'a [T] {
    if items.is_null() {
        &[]
    } else {
        from_raw_parts(items, count)
    }
}

////////////////////////////////
// The loop

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_window_start(host: *const Host) -> u32 {
    let host = *host;
    let Ok(stepper) = Stepper::new(Options::default(), |wm| {
        let _ = WAKER.set(wm.waker());
        Shell { host, events: vec![], input: host::Input::new(host) }
    }) else {
        return 0;
    };
    // The turn that follows the start has nothing for the host.
    stepper.step(Some(Instant::now()));
    STEPPER.with(|all| all.set(stepper).is_ok()).into()
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_step(timeout_us: u64) -> u32 {
    let until = (timeout_us != u64::MAX).then(|| Instant::now() + Duration::from_micros(timeout_us));
    STEPPER.with(|stepper| {
        let Some(stepper) = stepper.get() else { return 1 };
        matches!(stepper.step(until), Wait::Exit(_)).into()
    })
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_busy() -> u32 {
    (ASKING.get() || !TURN.get().is_null()).into()
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_text_acted() {
    with(|wm| wm.hold_presses(false));
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_wake(bits: u32) {
    if let Some(waker) = WAKER.get() {
        waker.wake(bits);
    }
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_finish() {
    STEPPER.with(|stepper| {
        if let Some(stepper) = stepper.get() {
            stepper.finish();
        }
    });
}

////////////////////////////////
// Windows

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Facts {
    width: f32,
    height: f32,
    scale: f32,
    place: Rect,
    monitor: u32,
    refresh_hz: f32,
    corner_radius: f32,
    controls_right: f32,
    mouse_x: f32,
    mouse_y: f32,
    fullscreen: u8,
    maximized: u8,
    minimized: u8,
    focused: u8,
    shown: u8,
    visible: u8,
    resizing: u8,
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_window_open(title: Text, place: *const Rect, own: *const ChromeC) -> u32 {
    let (place, mut controls) = (*place, vec![]);
    let spec = WindowSpec {
        title: &title.read(),
        size: Size::new(place.width, place.height),
        place: Some(Point::new(place.x, place.y)),
        chrome: chrome(own.as_ref(), &mut controls),
        ..WindowSpec::default()
    };
    with(|wm| wm.open(&spec).ok()).flatten().map_or(0, WindowId::number)
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_close(window: u32) {
    on(window, |wm, id| wm.close(id));
}

#[repr(C)]
#[derive(Default)]
pub struct System {
    primary_height: f32,
    double_click: f32,
    caret_blink: f32,
    mods: u32,
    scroll_bars_always: u32,
    reduce_motion: u32,
    reduce_transparency: u32,
    increase_contrast: u32,
}

fn facts(wm: &Wm, window: u32) -> Option<Facts> {
    let id = WindowId::from_number(window)?;
    let window = wm.window(id)?;
    let mouse = wm.pointer(id).unwrap_or_default();
    Some(Facts {
        width: window.size.width,
        height: window.size.height,
        scale: window.scale,
        place: window.place.unwrap_or_default().into(),
        monitor: window.monitor.map_or(0, |monitor| monitor.0),
        refresh_hz: window.refresh_hz,
        corner_radius: window.corner_radius,
        controls_right: window.controls.map_or(0.0, |rect| rect.right()),
        mouse_x: mouse.x,
        mouse_y: mouse.y,
        fullscreen: window.fullscreen.into(),
        maximized: window.maximized.into(),
        minimized: window.minimized.into(),
        focused: window.focused.into(),
        shown: window.shown.into(),
        visible: window.visible.into(),
        resizing: window.resizing.into(),
    })
}

fn system(wm: &Wm) -> System {
    let settings = wm.settings();
    System {
        primary_height: wm.monitors().iter().find(|monitor| monitor.primary).map_or(0.0, |monitor| monitor.rect.height),
        double_click: settings.double_click.as_secs_f32(),
        caret_blink: settings.caret_blink.as_secs_f32(),
        mods: wm.input().mods.bits().into(),
        scroll_bars_always: settings.scroll_bars_always.into(),
        reduce_motion: settings.reduce_motion.into(),
        reduce_transparency: settings.reduce_transparency.into(),
        increase_contrast: settings.increase_contrast.into(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_window_read(windows: *const u32, count: usize, out: *mut Facts, now: *mut System) {
    let windows = list(windows, count);
    with(|wm| {
        for (index, window) in windows.iter().enumerate() {
            out.add(index).write(facts(wm, *window).unwrap_or_default());
        }
        now.write(system(wm));
    });
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_view(window: u32) -> *mut c_void {
    let surface = on(window, |wm, id| wm.surface(id)).flatten();
    match surface.as_ref().and_then(|surface| Some(surface.window_handle().ok()?.as_raw())) {
        Some(RawWindowHandle::AppKit(handle)) => handle.ns_view.as_ptr(),
        _ => ptr::null_mut(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_window_set_title(window: u32, title: Text) {
    change(window, Change::Title(&title.read()));
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_window_set_chrome(window: u32, own: *const ChromeC) {
    let mut controls = vec![];
    change(window, Change::Chrome(chrome(own.as_ref(), &mut controls)));
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_show(window: u32) {
    change(window, Change::Shown(true));
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_focus(window: u32) {
    change(window, Change::Focus);
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_set_fullscreen(window: u32, on: u32) {
    change(window, Change::Fullscreen(on != 0));
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_set_maximized(window: u32, on: u32) {
    change(window, Change::Maximized(on != 0));
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_set_minimized(window: u32, on: u32) {
    change(window, Change::Minimized(on != 0));
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_set_monitor(window: u32, monitor: u32) {
    change(window, Change::Monitor(MonitorId(monitor)));
}

////////////////////////////////
// Popups

#[repr(C)]
pub struct PopupC {
    rect: Rect,
    blur: Rect,
    blur_radius: f32,
    blur_opacity: f32,
    blur_dark: u32,
    input: *const Rect,
    input_count: usize,
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_popup_open(owner: u32, layer: u32) -> u32 {
    let layer = match layer {
        0 => Layer::Card,
        1 => Layer::Menu,
        _ => Layer::Tooltip,
    };
    on(owner, |wm, id| wm.open_popup(id, layer).ok()).flatten().map_or(0, WindowId::number)
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_window_popup_place(popup: u32, to: *const PopupC) {
    let Some(to) = to.as_ref() else {
        on(popup, |wm, id| wm.place_popup(id, None));
        return;
    };
    let input: Vec<_> = list(to.input, to.input_count).iter().map(|rect| rect.into()).collect();
    let blur = Blur { rect: (&to.blur).into(), radius: to.blur_radius, opacity: to.blur_opacity, dark: to.blur_dark != 0 };
    let place = Popup {
        rect: (&to.rect).into(),
        anchor: (&to.rect).into(),
        adjust: Adjust::empty(),
        input: &input,
        blur: (to.blur.width > 0.0 && to.blur.height > 0.0).then_some(blur),
    };
    on(popup, |wm, id| wm.place_popup(id, Some(&place)));
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_popup_bounds(owner: u32) -> Rect {
    on(owner, |wm, id| wm.popup_bounds(id)).unwrap_or_default().into()
}

////////////////////////////////
// Menus

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_window_set_menus(items: *const MenuItemC, count: usize) {
    let titles: Vec<_> = list(items, count).iter().map(|item| item.title.read()).collect();
    with(|wm| wm.set_menus(&menu(list(items, count), &titles)));
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_window_open_menu(window: u32, items: *const MenuItemC, count: usize, x: f32, y: f32) {
    let titles: Vec<_> = list(items, count).iter().map(|item| item.title.read()).collect();
    on(window, |wm, id| wm.open_menu(id, &menu(list(items, count), &titles), Point::new(x, y)));
}

////////////////////////////////
// The rest of the system

#[repr(C)]
pub struct Monitor {
    id: u32,
    primary: u32,
    rect: Rect,
    scale: f32,
    name: Text,
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_window_monitor(index: usize, out: *mut Monitor) -> u32 {
    let found = with(|wm| {
        wm.monitors().get(index).map(|monitor| Monitor {
            id: monitor.id.0,
            primary: monitor.primary.into(),
            rect: monitor.rect.into(),
            scale: monitor.scale,
            name: Text::of(&monitor.name),
        })
    });
    let Some(monitor) = found.flatten() else { return 0 };
    *out = monitor;
    1
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_set_cursor(to: u32) {
    with(|wm| wm.cursor(cursor(to)));
}

fn board(selection: u32) -> Board {
    if selection != 0 {
        Board::Selection
    } else {
        Board::Clipboard
    }
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_window_copy(selection: u32, text: Text, html: Text) {
    with(|wm| wm.copy(board(selection), &text.read(), &html.read()));
}

#[no_mangle]
pub extern "C" fn wheelhouse_window_paste(selection: u32) -> Text {
    PASTED.with_borrow_mut(|text| {
        text.clear();
        with(|wm| wm.paste(board(selection), text));
        Text::of(text)
    })
}

#[cfg(test)]
mod tests;

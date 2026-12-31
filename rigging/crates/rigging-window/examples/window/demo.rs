use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rigging_window::*;

use crate::draw::{Canvas, Color, Picture};
use crate::field::{Field, TEXT};

const PAPER: Color = [0.98, 0.97, 0.94, 1.0];
const INK: Color = [0.13, 0.13, 0.16, 1.0];
const FAINT: Color = [0.13, 0.13, 0.16, 0.5];
const WELL: Color = [1.0, 1.0, 1.0, 1.0];
const LIVE: Color = [0.16, 0.42, 0.85, 1.0];
const CHOSEN: Color = [0.16, 0.42, 0.85, 0.25];
const MARKS: [Color; 5] =
    [[0.86, 0.24, 0.2, 0.75], [0.13, 0.6, 0.36, 0.75], [0.55, 0.3, 0.8, 0.75], [0.93, 0.6, 0.1, 0.75], [0.1, 0.6, 0.75, 0.75]];

const BUTTONS: [(&str, u32); 4] = [("Wake", WAKE), ("Popup", POPUP), ("Kind", KIND), ("New window", OPEN)];
const COPY: u32 = 1;
const PASTE: u32 = 2;
const SELECT_ALL: u32 = 3;
pub const OPEN: u32 = 4;
pub const POPUP: u32 = 5;
pub const WAKE: u32 = 6;
const KIND: u32 = 7;
const QUIT: u32 = 8;
const POPUP_SIZE: Size = Size::new(220.0, 120.0);

struct Pane {
    id: WindowId,
    canvas: Canvas,
    field: Field,
    /// It has the keyboard, as far as the program is concerned.
    writing: bool,
    /// Until when the caret stays as it is.
    blink: Option<Instant>,
    caret: bool,
    dirty: bool,
}

struct Mark {
    window: WindowId,
    id: u32,
    at: Point,
    down: bool,
}

struct Pop {
    owner: WindowId,
    rect: Rect,
    /// None where the platform has no popups, and its owner draws it.
    window: Option<(WindowId, Canvas)>,
}

pub struct Demo {
    panes: Vec<Pane>,
    marks: Vec<Mark>,
    popup: Option<Pop>,
    log: VecDeque<String>,
    fields: u64,
    pub board: Board,
    pub turns: Rc<Cell<u32>>,
    pub woken: u32,
    pub frames: u32,
    suspends: u32,
    waker: Waker,
}

impl Demo {
    pub fn new(wm: &mut Wm) -> Self {
        let mut demo = Self {
            panes: vec![],
            marks: vec![],
            popup: None,
            log: VecDeque::new(),
            fields: 0,
            board: Board::Clipboard,
            turns: Rc::default(),
            woken: 0,
            frames: 0,
            suspends: 0,
            waker: wm.waker(),
        };
        demo.open(wm);
        let key = |c| (Key::Char(c), Mods::SUPER);
        let item = |title, command, c| MenuItem { key: Some(key(c)), ..MenuItem::new(1, title, command) };
        let menus = wm.set_menus(&[
            MenuItem::new(0, "Window", 0),
            item("Quit", QUIT, 'q'),
            MenuItem::new(0, "Edit", 0),
            item("Copy", COPY, 'c'),
            item("Paste", PASTE, 'v'),
            MenuItem::separator(1),
            item("Select All", SELECT_ALL, 'a'),
            MenuItem::new(0, "Show", 0),
            item("New Window", OPEN, 'n'),
            item("Popup", POPUP, 'p'),
            item("Wake", WAKE, 'k'),
        ]);
        if menus.is_err() {
            demo.note("no menu bar here".into());
        }
        demo
    }

    fn open(&mut self, wm: &mut Wm) {
        let title = if self.panes.is_empty() { "Window" } else { "Another" };
        let spec = WindowSpec { title, size: Size::new(640.0, 420.0), least: Size::new(420.0, 260.0), ..WindowSpec::default() };
        match wm.open(&spec) {
            Ok(id) => self.take(wm, id),
            Err(Unsupported) => self.note("a second window is unsupported here".into()),
        }
    }

    fn take(&mut self, wm: &mut Wm, id: WindowId) {
        let Some(surface) = wm.surface(id) else { return };
        let canvas = Canvas::new(surface);
        self.fields += 1;
        let field = Field::new(self.fields);
        self.panes.push(Pane { id, canvas, field, writing: cfg!(target_os = "macos"), blink: None, caret: true, dirty: true });
        wm.change(id, Change::Shown(true)).expect("every platform shows windows");
    }

    pub fn window(&self) -> WindowId {
        self.panes[0].id
    }

    fn note(&mut self, line: String) {
        eprintln!("{line}");
        self.log.push_front(line);
        self.log.truncate(9);
        self.panes.iter_mut().for_each(|pane| pane.dirty = true);
    }

    fn command(&mut self, wm: &mut Wm, window: Option<WindowId>, command: u32) {
        let pane = self.panes.iter_mut().position(|pane| Some(pane.id) == window).unwrap_or(0);
        match command {
            COPY => {
                let text = self.panes[pane].field.selected_text();
                self.note(format!("copied {text:?}"));
                wm.copy(self.board, &text, "").unwrap_or_else(|Unsupported| self.note("no clipboard here".into()));
            }
            PASTE => {
                let mut text = String::new();
                match wm.paste(self.board, &mut text) {
                    Ok(true) => self.panes[pane].field.insert(&text, None),
                    other => self.note(format!("nothing to paste: {other:?}")),
                }
            }
            SELECT_ALL => self.panes[pane].field.select_all(),
            OPEN => self.open(wm),
            POPUP => self.toggle_popup(wm, pane),
            WAKE => {
                let waker = self.waker.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(300));
                    waker.wake(1);
                    waker.wake(2);
                });
            }
            KIND => {
                use TextKind::*;
                let field = &mut self.panes[pane].field;
                field.kind = match field.kind {
                    Prose => Code,
                    Code => Address,
                    Address => Number,
                    Number => Secret,
                    Secret => Prose,
                };
                let kind = field.kind;
                self.note(format!("the text is now {kind:?}"));
            }
            _ => {}
        }
    }

    fn toggle_popup(&mut self, wm: &mut Wm, pane: usize) {
        if let Some(popup) = self.popup.take() {
            if let Some((id, _)) = popup.window {
                wm.close(id);
            }
            self.panes.iter_mut().for_each(|pane| pane.dirty = true);
            return;
        }
        let owner = self.panes[pane].id;
        let size = wm.window(owner).copied().unwrap_or_default().size;
        // Past the owner's edge, where there may be room.
        let bounds = wm.popup_bounds(owner);
        let x = (size.width - 120.0).min(bounds.right() - POPUP_SIZE.width);
        let rect = Rect::new(x, 90.0, POPUP_SIZE.width, POPUP_SIZE.height);
        let window = wm.open_popup(owner, Layer::Card).ok().and_then(|id| {
            let blur = Some(Blur { rect, radius: 14.0, opacity: 1.0, dark: false });
            wm.place_popup(id, Some(&Popup { rect, anchor: rect, adjust: Adjust::SLIDE_X, input: &[rect], blur }));
            Some((id, Canvas::new(wm.surface(id)?)))
        });
        if window.is_none() {
            self.note("no popups here, so the window draws it".into());
        }
        let popup = Pop { owner, rect, window };
        if let Some((_, canvas)) = &popup.window {
            canvas.draw(POPUP_SIZE, wm.window(owner).map_or(1.0, |window| window.scale), |picture| draw_popup(picture, Point::default()));
        }
        self.popup = Some(popup);
        self.panes[pane].dirty = true;
    }

    fn pointed(&mut self, wm: &mut Wm, window: WindowId, pointer: Pointer) {
        let Some(index) = self.panes.iter().position(|pane| pane.id == window) else { return };
        let down = matches!(pointer.phase, Phase::Begin | Phase::Move);
        let gone = matches!(pointer.phase, Phase::End | Phase::Cancel) && pointer.kind != PointerKind::Mouse;
        self.marks.retain(|mark| mark.id != pointer.id);
        if !gone {
            self.marks.push(Mark { window, id: pointer.id, at: pointer.at, down });
        }
        self.panes[index].dirty = true;
        let begin = pointer.phase == Phase::Begin;
        if begin || pointer.phase == Phase::End || pointer.phase == Phase::Cancel {
            let Pointer { id, kind, phase, at, button, clicks, .. } = pointer;
            self.note(format!("{phase:?} {kind:?} {id} at {:.0},{:.0} {button:?} x{clicks}", at.x, at.y));
        }
        if begin && pointer.button == Button::Right {
            let items = [MenuItem::new(1, "Copy", COPY), MenuItem::new(1, "Paste", PASTE)];
            wm.open_menu(window, &items, pointer.at).unwrap_or_default();
            return;
        }
        if begin && self.popup.as_ref().is_some_and(|popup| popup.owner == window && popup.rect.contains(pointer.at)) {
            self.note("pressed the popup".into());
            return self.toggle_popup(wm, index);
        }
        let pane = &mut self.panes[index];
        let inside = pane.field.rect.contains(pointer.at);
        if begin {
            let safe = wm.window(window).copied().unwrap_or_default().safe;
            let hit = BUTTONS.iter().enumerate().find(|(index, _)| button(*index, safe).contains(pointer.at));
            if let Some((_, (_, command))) = hit {
                return self.command(wm, Some(window), *command);
            }
            pane.writing = inside;
            pane.blink = None;
            if !inside {
                pane.field.finish();
            }
        }
        if inside && down && pane.field.marked().is_none() {
            pane.field.point(pointer.at, begin);
        }
    }

    fn key(&mut self, wm: &mut Wm, window: WindowId, key: Key, mods: Mods) {
        let Some(pane) = self.panes.iter_mut().find(|pane| pane.id == window) else { return };
        pane.dirty = true;
        let shift = mods.contains(Mods::SHIFT);
        match key {
            Key::Char(c) if mods.contains(Mods::SUPER) => {
                let command = match c.to_ascii_lowercase() {
                    'c' => COPY,
                    'v' => PASTE,
                    'a' => SELECT_ALL,
                    'n' => OPEN,
                    'p' => POPUP,
                    'k' => WAKE,
                    'q' => return wm.waker().wake(1 << 31),
                    _ => return,
                };
                self.command(wm, Some(window), command);
            }
            Key::Left | Key::Right if pane.writing => pane.field.step(key == Key::Right, shift),
            Key::Backspace if pane.writing => pane.field.delete_back(),
            Key::Escape => {
                pane.field.finish();
                pane.writing = false;
            }
            _ => {}
        }
    }

    fn draw(&mut self, wm: &Wm) {
        for pane in &mut self.panes {
            let Some(window) = wm.window(pane.id) else { continue };
            let safe = window.safe;
            pane.field.rect =
                Rect::new(safe.left + 20.0, safe.top + 60.0, (window.size.width - safe.left - safe.right - 40.0).max(100.0), 42.0);
            if !std::mem::take(&mut pane.dirty) {
                continue;
            }
            let left = safe.left + 20.0;
            pane.canvas.draw(window.size, window.scale, |to| {
                to.rect(Rect::new(0.0, 0.0, window.size.width, window.size.height), PAPER);
                for (index, (name, _)) in BUTTONS.iter().enumerate() {
                    let rect = button(index, safe);
                    to.rect(rect, INK);
                    to.text(name, Point::new(rect.x + 10.0, rect.y + 19.0), 13.0, PAPER);
                }
                draw_field(to, &mut pane.field, pane.writing, pane.caret);
                let facts = format!(
                    "{:.0}x{:.0} @{} {:.0}Hz focused {} resizing {} keyboard {:.0} safe {:.0},{:.0},{:.0},{:.0}",
                    window.size.width,
                    window.size.height,
                    window.scale,
                    window.refresh_hz,
                    window.focused,
                    window.resizing,
                    window.keyboard,
                    safe.left,
                    safe.top,
                    safe.right,
                    safe.bottom,
                );
                to.text(&facts, Point::new(left, safe.top + 124.0), 11.0, FAINT);
                let counts = format!("turn {}  woken {}  suspended {}", self.turns.get(), self.woken, self.suspends);
                to.text(&counts, Point::new(left, safe.top + 142.0), 11.0, FAINT);
                for (index, line) in self.log.iter().enumerate() {
                    let ink = if index == 0 { INK } else { FAINT };
                    to.text(line, Point::new(left, safe.top + 172.0 + index as f32 * 20.0), 13.0, ink);
                }
                if window.keyboard > 0.0 {
                    let y = window.size.height - window.keyboard;
                    to.rect(Rect::new(0.0, y - 4.0, window.size.width, 4.0), LIVE);
                }
                if let Some(popup) = self.popup.as_ref().filter(|popup| popup.window.is_none() && popup.owner == pane.id) {
                    to.rect(popup.rect, WELL);
                    draw_popup(to, Point::new(popup.rect.x, popup.rect.y));
                }
                for mark in self.marks.iter().filter(|mark| mark.window == pane.id) {
                    to.disc(mark.at, if mark.down { 26.0 } else { 7.0 }, MARKS[mark.id as usize % MARKS.len()]);
                }
            });
        }
    }
}

#[cfg(target_os = "macos")]
impl Demo {
    pub fn text(&self) -> String {
        self.panes[0].field.string()
    }

    pub fn popup(&self) -> Option<WindowId> {
        self.popup.as_ref()?.window.as_ref().map(|(id, _)| *id)
    }
}

fn button(index: usize, safe: Insets) -> Rect {
    Rect::new(safe.left + 20.0 + index as f32 * 112.0, safe.top + 16.0, 104.0, 30.0)
}

fn draw_field(to: &Picture, field: &mut Field, writing: bool, caret: bool) {
    let rect = field.rect;
    to.rect(rect, if writing { LIVE } else { FAINT });
    to.rect(Rect::new(rect.x + 2.0, rect.y + 2.0, rect.width - 4.0, rect.height - 4.0), WELL);
    let selected = field.selected();
    if !selected.is_empty() {
        to.rect(field.rect(selected.clone()).0, CHOSEN);
    }
    to.text(&field.string(), Point::new(rect.x + 10.0, rect.y + 28.0), TEXT, INK);
    if let Some(marked) = field.marked() {
        let under = field.rect(marked).0;
        to.rect(Rect::new(under.x, under.bottom() + 1.0, under.width, 2.0), LIVE);
    }
    if writing && caret && selected.is_empty() {
        let mut at = field.rect(selected).0;
        at.width = 2.0;
        to.rect(at, LIVE);
    }
}

fn draw_popup(to: &Picture, at: Point) {
    for (index, line) in ["A window of its own", "that can reach past", "its owner's edge"].iter().enumerate() {
        to.text(line, Point::new(at.x + 16.0, at.y + 34.0 + index as f32 * 24.0), 13.0, INK);
    }
}

impl App for Demo {
    fn turn(&mut self, wm: &mut Wm, events: Events<'_>) -> Wait {
        self.turns.set(self.turns.get() + 1);
        for event in events.list {
            match event.what {
                What::Pointer(pointer) => {
                    if let Some(window) = event.window {
                        self.pointed(wm, window, pointer);
                    }
                }
                What::Key { code, key, down, repeat, mods } => {
                    let way = if repeat {
                        "repeated"
                    } else if down {
                        "pressed"
                    } else {
                        "let go"
                    };
                    self.note(format!("{way} {key:?} (key {:#x}) {mods:?}", code.0));
                    if let Some(window) = event.window.filter(|_| down) {
                        self.key(wm, window, key, mods);
                    }
                }
                What::Text { text, .. } => self.note(format!("typed {:?} with nothing to write in", events.text(&text))),
                What::Scroll { dx, dy, precise, coasting, phase, .. } => {
                    self.note(format!("scrolled {dx:.1},{dy:.1} {phase:?} precise {precise} coasting {coasting}"));
                }
                What::Menu { command } => self.command(wm, event.window, command),
                What::Woken { bits } if bits >> 31 == 1 => return Wait::Exit(0),
                What::Woken { bits } => {
                    self.woken += 1;
                    self.note(format!("woken with {bits:#b}"));
                }
                What::Frame { .. } => self.frames += 1,
                What::CloseAsked => {
                    if let Some(id) = event.window {
                        self.panes.retain(|pane| pane.id != id);
                        self.popup.take_if(|popup| popup.owner == id);
                        wm.close(id);
                    }
                    if self.panes.is_empty() {
                        return Wait::Exit(0);
                    }
                }
                What::Opened => {
                    if let Some(id) = event.window {
                        self.take(wm, id);
                        self.note("the system opened a window".into());
                    }
                }
                What::Closed => self.panes.retain(|pane| Some(pane.id) != event.window),
                What::TextEnded => {
                    if let Some(pane) = self.panes.iter_mut().find(|pane| Some(pane.id) == event.window) {
                        pane.writing = false;
                    }
                    self.note("the keyboard was put away".into());
                }
                What::FilesDropped { paths, .. } => {
                    for path in events.paths(&paths) {
                        self.note(format!("dropped {path}"));
                    }
                }
                What::QuitAsked => return Wait::Exit(0),
                What::Changed => self.panes.iter_mut().for_each(|pane| pane.dirty = true),
                What::Edited => {
                    for pane in &mut self.panes {
                        (pane.dirty, pane.blink) = (true, None);
                    }
                }
                other => self.note(format!("{other:?}")),
            }
        }

        // The caret blinks, which is all that brings a turn by itself.
        let now = Instant::now();
        let half = wm.settings().caret_blink;
        let mut next = Wait::ForEvent;
        for pane in &mut self.panes {
            let live = pane.writing && wm.window(pane.id).is_some_and(|window| window.focused);
            if !live {
                (pane.dirty, pane.caret, pane.blink) = (pane.dirty | !pane.caret, true, None);
                continue;
            }
            let at = match pane.blink {
                Some(at) if at > now => at,
                was => {
                    (pane.caret, pane.dirty) = (was.is_none() || !pane.caret, true);
                    *pane.blink.insert(now + half)
                }
            };
            next = match next {
                Wait::Until(other) => Wait::Until(other.min(at)),
                _ => Wait::Until(at),
            };
        }
        self.draw(wm);
        next
    }

    fn text(&mut self, window: WindowId) -> Option<&mut dyn TextInput> {
        self.panes.iter_mut().find(|pane| pane.id == window && pane.writing).map(|pane| &mut pane.field as _)
    }

    fn suspend(&mut self, wm: &mut Wm) {
        self.suspends += 1;
        self.note(format!("suspended at turn {}", self.turns.get()));
        self.draw(wm);
    }

    fn stop(&mut self, _: &mut Wm) {
        eprintln!("stopped after {} turns", self.turns.get());
    }
}

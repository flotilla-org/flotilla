//! One thread as this client reads and drives it: its watch, what it has
//! read, the draft and what was sent.
use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use conversation_events::{Event, Interrupt, StateSnapshot, ToolKind, STATUS, STATUS_IDLE, TASKS};
use fearnought_client::{
    retry_after, Completion, Connection, Edit, Endpoint, Moment, Post, Search, Standing, Subject, Thread, Update, Wake, Watch, FILE_LIMIT,
};
use ratatui::layout::Rect;
use rich_text::{
    Anchor, CopyAction, Detail, FindOptions, Input, Key, Kind, Metrics, Part, Pending, Position, RichText, Role, SubscriptionId,
    SurfaceKind, Tree, Typed, View, Window,
};
use serde_json::{from_slice, Value};
use surface::Item;
use uuid::Uuid;

use crate::cells::Canvas;
use crate::editor::Editor;
use crate::form::takes_input;
use crate::page::{entry as entry_at, folds, items, Focus, Page};

const PAGE_ITEMS: u32 = 50;
const STOPPING: &str = "Stopping…";
const BACK: &str = "What had yet to run is back in the composer";

/// What came of something asked of the server, for the thread it was asked of.
pub struct Settled {
    pub thread: String,
    pub what: What,
}

pub enum What {
    Prompt(String, Result<(), String>),
    Withdrawn(String, Result<bool, String>),
    Answer(Key, Result<(), String>),
    Stop(Result<bool, String>),
    Threads(Result<Vec<Thread>, String>),
}

/// Where requests settle: in the queue, and the wake that has it read.
#[derive(Clone)]
pub struct Settling {
    pub queue: Sender<Settled>,
    pub wake: Wake,
}

impl Settling {
    pub fn run(&self, thread: &str, wait: impl FnOnce() -> What + Send + 'static) {
        let (settling, thread) = (self.clone(), thread.to_owned());
        thread::spawn(move || {
            let settled = Settled { thread, what: wait() };
            if settling.queue.send(settled).is_ok() {
                (settling.wake)();
            }
        });
    }
}

/// A reply's flag, such as `{"withdrawn": true}`.
fn flag(post: Post, name: &str) -> Result<bool, String> {
    let reply = post.wait().map_err(refusal)?;
    Ok(from_slice::<Value>(&reply).is_ok_and(|reply| reply[name] == true))
}

/// The server's error body says why as JSON.
pub fn refusal(why: String) -> String {
    let body = from_slice::<Value>(why.as_bytes()).unwrap_or_default();
    match (body["error"].as_str(), body.get("by")) {
        (Some("answered"), Some(_)) => "it was already answered".to_owned(),
        (Some(error), _) => error.to_owned(),
        _ => why,
    }
}

/// What has been read since a snapshot, and the View of it.
struct Read {
    rich: RichText,
    view: SubscriptionId,
    standing: Standing,
    /// Its status has come.
    told: bool,
}

impl Read {
    fn new() -> Read {
        let mut rich = RichText::watch_conversation(None);
        let view = rich.subscribe();
        let (doc, shown) = rich.view_mut(view).expect("just subscribed");
        shown.fold_as_they_come(doc);
        Read { rich, view, standing: Standing::default(), told: false }
    }

    fn view(&mut self) -> (&Tree, &mut View) {
        self.rich.view_mut(self.view).expect("the View is this one's own")
    }

    fn set_size(&mut self, width: usize, height: usize) {
        let (doc, view) = self.view();
        let wide = width as f32;
        if view.metrics().width != wide {
            view.set_metrics(doc, Metrics { width: wide, line_height: 1.0, chars_per_line: wide });
        }
        view.set_viewport(height as f64);
    }

    fn open_surfaces(&self) -> Vec<Key> {
        let doc = self.rich.doc();
        let mut open: Vec<_> =
            self.rich.conversation_open_surfaces().filter_map(|key| Some((doc.entry_of(key, Part::Block)?, key))).collect();
        open.sort_unstable();
        open.into_iter().map(|(_, key)| key).collect()
    }
}

struct Sent {
    id: String,
    text: String,
    how: Pending,
    accepted: bool,
    /// The thread has gone idle since, without having shown it.
    idled: bool,
    /// The harness ran it as a command of its own, which shows instead of it.
    ran: bool,
    withdrawing: bool,
}

/// What a snapshot that restates the thread is to be shown with.
struct Kept {
    /// None while following the end.
    anchor: Option<Anchor>,
    /// The reader has gone elsewhere since in what is still shown.
    moved: bool,
    folds: Vec<(Key, bool)>,
    forms: Vec<(Key, Vec<Item>)>,
}

/// An Item of an open surface: by its id and value, as the items around it
/// may change.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub surface: Key,
    pub id: String,
    pub value: String,
}

pub struct Talk {
    pub endpoint: Endpoint,
    /// What it goes by here: a session's is its address.
    pub thread: String,
    /// An agent session's from flotillad, which has nothing else of its.
    pub saved: bool,
    settling: Settling,
    watch: Watch,
    pub connection: Option<Connection>,
    read: Read,
    /// The newer snapshot, until it has reached where the reader is.
    next: Option<Read>,
    kept: Option<Kept>,
    /// Where a snapshot was scrolled to, until its Block is laid out: till
    /// then the View can only guess where in it the line is.
    settle: Option<Anchor>,
    toggled: HashMap<Key, bool>,
    started: bool,
    asking: bool,
    stale_pages: u32,
    page_failures: u32,
    page: Page,
    window: Window,
    pub selected: Option<(Key, Part)>,
    pub draft: Editor,
    completion: Completion,
    search: Option<(String, Search)>,
    /// How far back in the prompts the draft is, and the text it brought.
    recalled: Option<(usize, String)>,
    sent: Vec<Sent>,
    /// The prompts given back as not sent, which may have arrived for all
    /// that: under the same id the server takes one once.
    unsure: Vec<Sent>,
    answering: Vec<Key>,
    pub control: Option<Control>,
    /// The control is yet to be scrolled to.
    to_control: bool,
    field: Option<(Control, Editor)>,
    find: Option<String>,
    /// The threads there are may have changed.
    pub threads_stale: bool,
    pub notice: Option<String>,
}

impl Talk {
    pub fn open(endpoint: Endpoint, subject: Subject, settling: Settling) -> Talk {
        let watch = endpoint.watch(&subject, settling.wake.clone());
        let (thread, saved) = match subject {
            Subject::Thread(thread) => (thread, false),
            Subject::Session(session) => (session, true),
        };
        let mut read = Read::new();
        read.view().1.scroll_to_end();
        Talk {
            endpoint,
            thread,
            saved,
            settling,
            watch,
            connection: None,
            read,
            next: None,
            kept: None,
            settle: None,
            toggled: HashMap::new(),
            started: false,
            asking: false,
            stale_pages: 0,
            page_failures: 0,
            page: Page::default(),
            window: Window { top: 0.0, viewport: 0.0, total: 0.0, at_end: true, new: 0, entries: vec![] },
            selected: None,
            draft: Editor::default(),
            completion: Completion::default(),
            search: None,
            recalled: None,
            sent: vec![],
            unsure: vec![],
            answering: vec![],
            control: None,
            to_control: false,
            field: None,
            find: None,
            threads_stale: !saved,
            notice: None,
        }
    }

    pub fn doc(&self) -> &Tree {
        self.read.rich.doc()
    }

    pub fn rich(&self) -> &RichText {
        &self.read.rich
    }

    pub fn window(&self) -> &Window {
        &self.window
    }

    fn view(&mut self) -> (&Tree, &mut View) {
        self.read.view()
    }

    fn shown(&self) -> &View {
        self.read.rich.view(self.read.view).expect("the View is this one's own")
    }

    /// Whether its server's threads are to be asked for.
    pub fn wants_threads(&self) -> bool {
        self.threads_stale && !self.saved && self.connection == Some(Connection::Open)
    }

    /// Whether its session has ended: what was kept of it can still be read.
    pub fn finished(&self) -> bool {
        matches!(self.connection, Some(Connection::Finished { .. }))
    }

    /// Reads what has come. Costs what came.
    pub fn pump(&mut self) {
        let updates: Vec<Update> = self.watch.take().collect();
        let mut events = vec![];
        for update in updates {
            match update {
                Update::Connection(connection) => self.connected(connection),
                Update::Hello(hello) => {
                    if hello.snapshot.is_some() && self.started {
                        self.receive(&mut events);
                        self.restart();
                    }
                    self.started = true;
                    events.push(Event::Hello(hello));
                }
                Update::Event(event) => {
                    self.note(&event);
                    events.push(event);
                }
                Update::Page(_) if self.stale_pages > 0 => self.stale_pages -= 1,
                Update::Page(page) => {
                    self.receive(&mut events);
                    self.asking = false;
                    match page {
                        Ok(page) => {
                            self.page_failures = 0;
                            self.newest().rich.receive_page(page);
                            self.restore();
                        }
                        Err(_) => self.page_failures += 1,
                    }
                }
            }
        }
        self.receive(&mut events);
        self.settle_sent();
        if self.control.as_ref().is_some_and(|control| !self.read.open_surfaces().contains(&control.surface)) {
            (self.control, self.field) = (None, None);
        }
        let open = self.read.open_surfaces();
        self.answering.retain(|key| open.contains(key));
        let stopping = self.connection == Some(Connection::Open) && matches!(self.moment(), Moment::Running | Moment::NeedsInput);
        self.notice.take_if(|notice| notice == STOPPING && !stopping);
        self.complete();
    }

    fn connected(&mut self, connection: Connection) {
        self.threads_stale |= connection == Connection::Open;
        self.connection = Some(connection);
    }

    fn note(&mut self, event: &Event) {
        self.newest().standing.push(event);
        self.newest().told |= matches!(event, Event::StateSnapshot(document) if document.key.as_deref() == Some(STATUS));
        match event {
            Event::ToolCallStart(call) => self.threads_stale |= call.kind == Some(ToolKind::Agent),
            Event::RunFinished(_) => self.threads_stale = true,
            Event::Custom(custom) if custom.name == "command" => {
                let named = |sent: &&mut Sent| {
                    let first = sent.text.split_whitespace().next().and_then(|word| word.strip_prefix('/'));
                    !sent.ran && first.is_some() && first == custom.value["name"].as_str()
                };
                // An idle from before the prompt, read after it, gives back a
                // command that is yet to run.
                let args = custom.value["args"].as_str().map(str::trim);
                let same = |text: &str| {
                    args.is_none_or(|args| text.trim().split_once(char::is_whitespace).map_or("", |(_, rest)| rest.trim()) == args)
                };
                let given_back = self.unsure.iter_mut().filter(|sent| sent.accepted && same(&sent.text));
                self.sent.iter_mut().chain(given_back).find(named).into_iter().for_each(|sent| sent.ran = true);
            }
            // An idle thread holds nothing it was given.
            Event::StateSnapshot(StateSnapshot { key: Some(key), snapshot, .. }) if key == STATUS && snapshot == STATUS_IDLE => {
                self.sent.iter_mut().for_each(|sent| sent.idled = true);
            }
            Event::StateSnapshot(StateSnapshot { key: Some(key), .. }) => self.threads_stale |= key == TASKS,
            _ => {}
        }
    }

    fn newest(&mut self) -> &mut Read {
        self.next.as_mut().unwrap_or(&mut self.read)
    }

    fn receive(&mut self, events: &mut Vec<Event>) {
        if !events.is_empty() {
            self.newest().rich.receive(std::mem::take(events));
            self.restore();
        }
    }

    /// A snapshot follows that restates the thread. What is shown stays until
    /// it reaches further back.
    fn restart(&mut self) {
        // The commands it restates may be older than a prompt given back.
        self.unsure.iter_mut().for_each(|sent| sent.accepted = false);
        self.stale_pages += u32::from(self.asking);
        (self.asking, self.page_failures) = (false, 0);
        let (width, height) = (self.shown().metrics().width as usize, self.shown().viewport() as usize);
        if self.next.is_none() {
            let anchor = self.kept.take().and_then(|kept| kept.anchor).or_else(|| self.place());
            self.kept = Some(Kept { anchor, moved: false, folds: vec![], forms: vec![] });
        }
        let mut next = Read::new();
        next.set_size(width.max(1), height.max(1));
        self.next = Some(next);
    }

    /// None at the end.
    fn place(&self) -> Option<Anchor> {
        self.shown().anchor().filter(|_| !self.shown().at_end())
    }

    /// Puts back what the reader had, as far as it has been read again.
    fn restore(&mut self) {
        let Some(mut kept) = self.kept.take() else { return };
        if kept.moved {
            (kept.anchor, kept.moved) = (self.place(), false);
        }
        let newest = self.next.as_ref().unwrap_or(&self.read);
        let doc = newest.rich.doc();
        // Of a thread with nothing in it, only its status comes.
        let empty = doc.entries().is_empty() && !(newest.told && newest.rich.conversation_earlier().0 == 0);
        let reached = kept.anchor.is_none_or(|anchor| doc.entry_of(anchor.key, anchor.part).is_some());
        // The first entry has no blank row above it until what is before it is read.
        let settled = kept.anchor.is_none_or(|anchor| doc.entry_of(anchor.key, anchor.part).is_some_and(|entry| entry > 0));
        let whole = newest.rich.earlier_wanted(newest.view).is_none();
        if self.next.is_some() {
            if empty || !(settled || whole) {
                self.kept = Some(kept);
                return;
            }
            kept.folds = self.toggled.iter().map(|(&key, &folded)| (key, folded)).collect();
            let open = self.read.open_surfaces().into_iter();
            kept.forms = open.filter_map(|key| Some((key, items(self.doc(), key)?.to_vec()))).collect();
            self.read = self.next.take().expect("it is there");
            self.page = Page::default();
            self.view().1.scroll_to_end();
            if let Some(query) = self.find.clone() {
                self.find(&query);
            }
        }
        let (doc, view) = self.view();
        let at_end = view.at_end();
        kept.folds.retain(|&(key, folded)| view.set_collapsed(doc, key, folded).is_err());
        if at_end {
            view.scroll_to_end();
        }
        if reached {
            if let Some(anchor) = kept.anchor.take() {
                let (doc, view) = self.view();
                let _ = view.scroll_to(doc, anchor);
                self.settle = Some(anchor);
            }
        }
        kept.forms.retain(|(key, was)| !self.refill(*key, was));
        if !(kept.folds.is_empty() && kept.forms.is_empty() && kept.anchor.is_none()) {
            self.kept = Some(kept);
        }
    }

    /// Whether the surface is there to be filled in as it `was`.
    fn refill(&mut self, key: Key, was: &[Item]) -> bool {
        let Some(now) = items(self.doc(), key).map(<[Item]>::to_vec) else { return false };
        for item in was {
            let Some(at) = now.iter().find(|i| (&i.id, i.kind, &i.value) == (&item.id, item.kind, &item.value)) else { continue };
            let input = match item.kind {
                SurfaceKind::TextField if at.text != item.text => Input::Text(&item.text),
                SurfaceKind::CheckBox if at.on != item.on => Input::Check(item.on),
                SurfaceKind::Choice if at.on != item.on && (item.on || item.variant == surface::Variant::Multiple) => {
                    Input::Choose(&item.value)
                }
                _ => continue,
            };
            self.read.rich.conversation_surface_input(key, &item.id, input);
        }
        true
    }

    pub fn moment(&self) -> Moment {
        self.read.standing.moment()
    }

    pub fn failure(&self) -> Option<&str> {
        self.read.standing.failure()
    }

    pub fn asks(&self) -> Option<&Interrupt> {
        self.read.standing.interrupts().first()
    }

    // ---- reading

    pub fn draw(&mut self, canvas: &mut Canvas, editing: bool, reading: bool) -> Option<(i64, usize)> {
        let Rect { width, height, .. } = canvas.area;
        self.read.set_size(usize::from(width), usize::from(height));
        self.place_rows(usize::from(width));
        if let Some(anchor) = self.settle.take() {
            self.settle_at(anchor, usize::from(width));
        }
        if std::mem::take(&mut self.to_control) {
            if let Some(rows) = self.control_off_screen(usize::from(width)) {
                self.scroll(rows);
                self.place_rows(usize::from(width));
            }
        }
        self.hold_header();
        self.page.retain(&self.window);
        let asked = self.control.as_ref().filter(|_| editing).and_then(|control| {
            let editor = self.field.as_ref().filter(|(of, _)| of == control).map(|(_, editor)| editor);
            Some((control.surface, self.index(control)?, editor))
        });
        let focus = Focus { selected: self.selected.filter(|_| reading), asked };
        self.page.draw(canvas, self.doc(), self.shown(), &self.window, &focus)
    }

    fn place_rows(&mut self, width: usize) {
        let (doc, view) = self.read.rich.view_mut(self.read.view).expect("the View is this one's own");
        let placed = view.place(doc, width as f32, &mut self.page.measure(doc, width), &mut self.window);
        debug_assert_eq!(placed, Ok(()));
    }

    fn settle_at(&mut self, mut anchor: Anchor, width: usize) {
        let Position::Text { byte, .. } = &mut anchor.position else { return };
        let Some(line) = self.page.line(anchor.key, *byte) else { return };
        *byte = line.start;
        let (doc, view) = self.view();
        if view.scroll_to(doc, anchor).is_ok() {
            view.relayout_anchor(line.top);
            self.place_rows(width);
        }
    }

    /// Anchors a header by its bottom. The blank row above it comes and goes
    /// with what is before it, as older items are read, and what is below it
    /// is to stay where it is.
    fn hold_header(&mut self) {
        let Some(mut anchor) = self.place().filter(|anchor| anchor.part == Part::Header) else { return };
        let (Position::Fraction(from), Some(entry)) = (anchor.position, self.doc().entry_of(anchor.key, anchor.part)) else { return };
        anchor.viewport_offset += f64::from(1.0 - from) * self.shown().heights().get(entry).size();
        anchor.position = Position::Fraction(1.0);
        let (doc, view) = self.view();
        let _ = view.scroll_to(doc, anchor);
    }

    /// How far to scroll for the control to be in view.
    fn control_off_screen(&self, width: usize) -> Option<f64> {
        let control = self.control.as_ref()?;
        let held = self.window.entries.iter().find(|e| e.key == control.surface)?;
        let rows = self.page.control(self.doc(), control.surface, self.index(control)?, width)?;
        let (top, bottom) = (held.top + rows.start as f64, held.top + rows.end as f64);
        let below = (bottom - self.window.top - self.window.viewport).max(0.0);
        let by = below.min(top - self.window.top);
        (by.abs() > 0.5).then_some(by)
    }

    /// Asks for older items where the reader is near the start of what there
    /// is, or a snapshot has yet to reach the reader's place.
    pub fn page_back(&mut self) {
        if self.connection != Some(Connection::Open) && !self.finished() {
            return;
        }
        let newest = self.next.as_ref().unwrap_or(&self.read);
        if let Some(before) = newest.rich.earlier_wanted(newest.view).filter(|_| !self.asking) {
            self.asking = true;
            self.watch.older(before, PAGE_ITEMS, retry_after(self.page_failures));
        }
    }

    /// The reader has moved, so where they were no longer matters.
    fn moves(&mut self) {
        self.settle = None;
        if let Some(kept) = &mut self.kept {
            kept.anchor = None;
            kept.moved = self.next.is_some();
        }
    }

    pub fn scroll(&mut self, rows: f64) {
        self.moves();
        let (doc, view) = self.view();
        view.scroll_by(doc, rows);
    }

    pub fn go_to_end(&mut self) {
        self.moves();
        self.view().1.scroll_to_end();
    }

    pub fn go_to_start(&mut self) {
        self.scroll(-self.window.total);
    }

    fn stops(&self, entry: usize) -> bool {
        let (doc, view) = (self.doc(), self.shown());
        let (node, part) = entry_at(doc, entry);
        let row = view.heights().get(entry);
        let stands = match part {
            Part::Block => true,
            Part::Header => folds(doc, node),
            Part::Footer => false,
        };
        stands && !row.hidden() && row.size() > 0.0
    }

    /// Selects the next Block that way, scrolling one taller than the screen.
    pub fn step(&mut self, down: bool) {
        let (top, bottom) = (self.window.top, self.window.top + self.window.viewport);
        let at = self.selected.and_then(|(key, part)| self.doc().entry_of(key, part)).filter(|&entry| self.stops(entry));
        let Some(at) = at else {
            self.select_visible();
            return;
        };
        let (from, height) = (self.shown().heights().offset_of(at), self.shown().heights().get(at).size());
        let beyond = if down { from + height - bottom } else { top - from };
        if beyond > 0.5 {
            let rows = beyond.min((self.window.viewport / 2.0).floor().max(1.0));
            return self.scroll(if down { rows } else { -rows });
        }
        let next = match down {
            true => (at + 1..self.doc().entries().len()).find(|&entry| self.stops(entry)),
            false => (0..at).rev().find(|&entry| self.stops(entry)),
        };
        let Some(next) = next else {
            return if down { self.go_to_end() } else { self.go_to_start() };
        };
        self.selected = self.doc().entry_key(next);
        let (from, height) = (self.shown().heights().offset_of(next), self.shown().heights().get(next).size());
        if from + height > bottom {
            self.scroll((from + height - bottom).min(from - top).max(1.0));
        } else if from < top {
            self.scroll((from - top).max(from + height - bottom));
        }
    }

    pub fn select_visible(&mut self) {
        let (top, bottom) = (self.window.top, self.window.top + self.window.viewport);
        let visible = |e: &&rich_text::WindowEntry| e.top < bottom && e.top + f64::from(e.height) > top;
        let current = self.selected;
        if self.window.entries.iter().filter(visible).any(|e| Some((e.key, e.part)) == current) {
            return;
        }
        let last = self.window.entries.iter().rev().filter(visible).find(|e| e.entry < self.doc().entries().len() && self.stops(e.entry));
        self.selected = last.map(|e| (e.key, e.part));
    }

    /// Folds or opens what is selected, or what holds it.
    pub fn toggle(&mut self) {
        let doc = self.doc();
        let mut at = self.selected.and_then(|(key, _)| doc.get(key));
        while let Some(id) = at.filter(|&id| !folds(doc, id)) {
            at = doc.parent(id);
        }
        let Some(id) = at else { return };
        let key = doc.key(id);
        let folded = !self.shown().is_collapsed(key);
        self.toggled.insert(key, folded);
        self.selected = Some((key, Part::Header));
        self.moves();
        let (doc, view) = self.view();
        let _ = view.set_collapsed(doc, key, folded);
        if folded {
            // Its header may have been above what is on screen.
            let from = self.doc().entry_of(key, Part::Header).map(|entry| self.shown().heights().offset_of(entry));
            let top = self.shown().top(self.doc());
            if let Some(above) = from.map(|from| top - from).filter(|above| *above > 0.0) {
                self.scroll(-above);
            }
        }
    }

    // ---- find

    /// Finds nothing for an empty query.
    pub fn find(&mut self, query: &str) {
        self.find = Some(query.to_owned()).filter(|query| !query.is_empty());
        let view = self.view().1;
        match query {
            "" => view.end_find(),
            query => drop(view.find(query, FindOptions::default())),
        }
        self.find_step();
    }

    /// Looks through a slice more. Whether there is more to look through.
    pub fn find_step(&mut self) -> bool {
        let (doc, view) = self.view();
        let first = view.find_state().is_some_and(|find| find.status().current.is_none() && find.matches().is_empty());
        let status = view.find_step(doc, rich_text::FIND_BUDGET);
        if status.is_some_and(|status| first && status.count > 0) {
            self.find_next(false);
        }
        self.finding()
    }

    pub fn finding(&self) -> bool {
        self.shown().find_state().is_some_and(|find| !find.status().done)
    }

    pub fn find_next(&mut self, forward: bool) {
        self.moves();
        let (doc, view) = self.view();
        view.find_next(doc, forward);
    }

    pub fn found(&self) -> String {
        let Some(find) = self.shown().find_state() else { return String::new() };
        let unread = if self.read.rich.conversation_earlier().0 > 0 { ", older ones not loaded" } else { "" };
        format!("{}{unread}", find.status().label())
    }

    // ---- the open question

    /// The open questions' inputs, in order.
    fn controls(&self) -> Vec<Control> {
        let of = |key: Key| {
            let items = items(self.doc(), key).unwrap_or_default();
            items.iter().filter(|item| takes_input(item)).map(move |item| Control {
                surface: key,
                id: item.id.clone(),
                value: item.value.clone(),
            })
        };
        self.read.open_surfaces().into_iter().filter(|key| !self.answering.contains(key)).flat_map(of).collect()
    }

    fn index(&self, control: &Control) -> Option<usize> {
        items(self.doc(), control.surface)?
            .iter()
            .position(|item| takes_input(item) && item.id == control.id && item.value == control.value)
    }

    fn item(&self) -> Option<&Item> {
        let control = self.control.as_ref()?;
        items(self.doc(), control.surface)?.get(self.index(control)?)
    }

    pub fn has_question(&self) -> bool {
        self.takes_input() && !self.controls().is_empty()
    }

    /// Goes to the open question's first input, or the one last left.
    pub fn enter_question(&mut self) -> bool {
        let controls = self.controls();
        let control = self.control.take().filter(|control| controls.contains(control)).or_else(|| controls.first().cloned());
        let found = control.is_some() && self.takes_input();
        self.at_control(control);
        found
    }

    fn at_control(&mut self, control: Option<Control>) {
        self.control = control;
        let Some(control) = self.control.clone() else { return };
        if self.item().is_some_and(|item| item.kind == SurfaceKind::TextField) {
            if self.field.as_ref().is_none_or(|(of, _)| *of != control) {
                self.field = self.item().map(|item| (control.clone(), Editor::with(&item.text)));
            }
        } else {
            self.field = None;
        }
        let on_screen = self
            .window
            .entries
            .iter()
            .find(|e| e.key == control.surface)
            .is_some_and(|e| e.top < self.window.top + self.window.viewport && e.top + f64::from(e.height) > self.window.top);
        self.to_control = true;
        if !on_screen {
            self.moves();
            let (doc, view) = self.view();
            let _ = view.reveal(doc, control.surface, 0);
        }
    }

    pub fn next_control(&mut self, forward: bool) {
        let controls = self.controls();
        let Some(at) = controls.iter().position(|control| Some(control) == self.control.as_ref()) else { return };
        let to = if forward { (at + 1).min(controls.len() - 1) } else { at.saturating_sub(1) };
        self.at_control(controls.get(to).cloned());
    }

    pub fn field(&mut self) -> Option<&mut Editor> {
        let control = self.control.as_ref()?;
        self.field.as_mut().filter(|(of, _)| of == control).map(|(_, editor)| editor)
    }

    /// Takes the field's text as typed.
    pub fn typed(&mut self) {
        let Some((control, text)) = self.field.as_ref().map(|(control, editor)| (control.clone(), editor.text().to_owned())) else {
            return;
        };
        self.input(&control, Input::Text(&text));
    }

    /// Presses, chooses or checks the input with the keyboard; `pressing` is
    /// false for a key that only ever marks.
    pub fn press(&mut self, pressing: bool) -> bool {
        let (Some(control), Some(item)) = (self.control.clone(), self.item().cloned()) else { return false };
        match item.kind {
            SurfaceKind::Button if !pressing => return false,
            SurfaceKind::Button if !item.enabled => self.notice = Some("Something it asks for is still empty".to_owned()),
            SurfaceKind::Button => self.input(&control, Input::Press),
            SurfaceKind::Choice => self.input(&control, Input::Choose(&item.value)),
            SurfaceKind::CheckBox => self.input(&control, Input::Check(!item.on)),
            _ => self.next_control(true),
        }
        true
    }

    fn input(&mut self, control: &Control, input: Input) {
        let key = control.surface;
        if self.answering.contains(&key) {
            return;
        }
        let Some(body) = self.read.rich.conversation_surface_input(key, &control.id, input) else { return };
        self.answering.push(key);
        let post = self.endpoint.run(&self.thread, body.into_bytes());
        self.settling.run(&self.thread, move || What::Answer(key, post.wait().map(drop).map_err(refusal)));
    }

    // ---- the composer

    /// Whether it holds text that was written and has yet to arrive.
    pub fn unsent(&self) -> bool {
        !(self.draft.is_empty() && self.sent.is_empty())
    }

    pub fn takes_input(&self) -> bool {
        self.read.rich.conversation_takes_input()
    }

    fn offers(&self, mode: &str) -> bool {
        self.read.rich.conversation_modes().iter().any(|offered| offered == mode)
    }

    /// Reads the draft for `/` and `@`.
    pub fn complete(&mut self) {
        let root = self.read.rich.conversation_capabilities().and_then(|c| c.roots.iter().find_map(|root| root.search.clone()));
        if self.search.as_ref().map(|(at, _)| at) != root.as_ref() {
            let wake = self.settling.wake.clone();
            self.search = root.and_then(|root| Some((root.clone(), self.endpoint.search(&root, wake).ok()?)));
        }
        if let Some(answer) = self.search.as_ref().and_then(|(_, search)| search.take()) {
            self.completion.answer(&answer.query, answer.matches.unwrap_or_default());
        }
        let documents = self.read.rich.conversation_documents();
        let commands =
            documents.into_iter().find_map(|d| if let Typed::Commands(commands) = d.typed() { Some(commands.as_slice()) } else { None });
        let searched = self.search.as_ref().map(|(root, _)| root.as_str());
        if let Some(query) = self.completion.update(commands, searched, self.draft.text(), self.draft.cursor()) {
            if let Some((_, search)) = &self.search {
                search.query(&query, FILE_LIMIT);
            }
        }
    }

    pub fn completion(&self) -> &Completion {
        &self.completion
    }

    /// Whether the popup took the key.
    pub fn complete_key(&mut self, key: fearnought_client::Key) -> bool {
        let (taken, edit) = self.completion.key(key);
        if let Some(Edit { range, text }) = edit {
            self.draft.replace_range(range, &text);
            self.complete();
        }
        taken
    }

    /// The draft goes `back` to an earlier prompt, or on to a later one.
    /// False where the keys are the draft's own.
    pub fn recall(&mut self, back: bool) -> bool {
        let at = match &self.recalled {
            Some((at, text)) if text == self.draft.text() => Some(*at),
            _ if self.draft.is_empty() => None,
            _ => return false,
        };
        let prompts = self.prompts();
        let to = match (at, back) {
            (None, true) => Some(0),
            (Some(at), true) => Some((at + 1).min(prompts.len().saturating_sub(1))),
            (Some(at), false) => at.checked_sub(1),
            (None, false) => return false,
        };
        let text = to.and_then(|to| prompts.get(to)).cloned().unwrap_or_default();
        self.draft.set(&text);
        self.recalled = to.filter(|_| !text.is_empty()).map(|to| (to, text));
        true
    }

    /// The user's prompts as they were written, newest first.
    fn prompts(&self) -> Vec<String> {
        let doc = self.doc();
        let turns = doc.root().into_iter().flat_map(|root| doc.children(root));
        let own = turns.filter(|&id| doc.kind(id) == Kind::Turn && matches!(doc.detail(id), Detail::Turn { role: Role::User, .. }));
        let mut prompts: Vec<String> = own.filter_map(|id| self.read.rich.copy_action(doc.key(id), CopyAction::Message)).collect();
        prompts.dedup();
        prompts.reverse();
        prompts
    }

    pub fn send(&mut self, queue: bool) {
        if self.draft.text().trim().is_empty() {
            return;
        }
        let moment = self.moment();
        let (mode, how) = match (moment, queue) {
            // While it waits on an answer a prompt waits its turn, and never
            // answers. A producer without a queue holds it all the same, but
            // hasn't said so.
            (Moment::NeedsInput, _) => (Some("queue"), if self.offers("queue") { Pending::Queued } else { Pending::Sent }),
            (Moment::Running, true) if self.offers("queue") => (Some("queue"), Pending::Queued),
            (Moment::Running, true) => {
                self.notice = Some("This conversation has no queue: Enter sends".to_owned());
                return;
            }
            (Moment::Running, false) if self.offers("steer") => (Some("steer"), Pending::Steering),
            _ => (None, Pending::Sent),
        };
        let text = self.draft.text().to_owned();
        let again = self.unsure.iter().position(|sent| sent.text == text).map(|at| self.unsure.remove(at));
        // The Claude SDK's log keeps only a UUID.
        let id = again.map_or_else(|| Uuid::new_v4().to_string(), |sent| sent.id);
        let post = self.endpoint.prompt(&self.thread, &id, &text, mode);
        let prompt = id.clone();
        self.settling.run(&self.thread, move || What::Prompt(prompt, post.wait().map(drop).map_err(refusal)));
        self.read.rich.pend_user_message(&id, &text, how);
        self.sent.push(Sent { id, text, how, accepted: false, idled: false, ran: false, withdrawing: false });
        self.draft = Editor::default();
        self.recalled = None;
        self.go_to_end();
        self.complete();
    }

    /// Asks for the newest queued prompt back.
    pub fn take_back(&mut self) {
        let offered = self.read.rich.conversation_withdraws();
        let Some(sent) = self.sent.iter_mut().rev().find(|sent| offered && sent.how == Pending::Queued && !sent.withdrawing) else {
            self.notice = Some(if offered { "No queued prompt to take back" } else { "This conversation gives no prompt back" }.to_owned());
            return;
        };
        sent.withdrawing = true;
        // One the thread has yet to accept is asked for once it has: asked
        // for first, it would look like one that has started.
        if sent.accepted {
            let id = sent.id.clone();
            self.withdraw(id);
        }
    }

    fn withdraw(&self, id: String) {
        let post = self.endpoint.withdraw(&self.thread, &id);
        self.settling.run(&self.thread, move || What::Withdrawn(id, flag(post, "withdrawn")));
    }

    /// The prompt `id` isn't to arrive: its text goes back to the draft. Should
    /// it arrive for all that, the draft lets go of it.
    fn back_to_draft(&mut self, id: &str) {
        let Some(at) = self.sent.iter().position(|sent| sent.id == id) else { return };
        let sent = self.sent.remove(at);
        let text = sent.text.clone();
        self.unsure.push(sent);
        self.read.rich.withdraw_user_message(id);
        let kept = self.draft.text();
        let text = if kept.is_empty() { text } else { format!("{text}\n\n{kept}") };
        self.draft.set(&text);
        self.complete();
    }

    /// Drops the prompts that arrived, and marks the rest in a conversation
    /// read anew.
    fn settle_sent(&mut self) {
        let rich = &mut self.read.rich;
        self.sent.iter().filter(|sent| sent.ran && sent.accepted).for_each(|sent| rich.withdraw_user_message(&sent.id));
        self.sent.retain(|sent| !(sent.ran && sent.accepted || rich.has_user_message(&sent.id)));
        self.sent.iter().for_each(|sent| rich.pend_user_message(&sent.id, &sent.text, sent.how));
        let (arrived, unsure) =
            std::mem::take(&mut self.unsure).into_iter().partition(|sent| sent.ran && sent.accepted || rich.has_user_message(&sent.id));
        self.unsure = unsure;
        for Sent { text, .. } in arrived {
            let rest = self.draft.text().strip_prefix(text.as_str());
            if let Some(rest) = rest.and_then(|rest| if rest.is_empty() { Some(rest) } else { rest.strip_prefix("\n\n") }) {
                let rest = rest.to_owned();
                self.draft.set(&rest);
                self.notice = None;
            }
        }
        // One the server took only after that idle is about to run, and shows.
        if self.next.is_some() || !matches!(self.moment(), Moment::Idle | Moment::Failed) {
            return;
        }
        let dropped: Vec<String> = self.sent.iter().filter(|s| s.accepted && s.idled).map(|s| s.id.clone()).collect();
        if !dropped.is_empty() {
            self.notice = Some(BACK.to_owned());
        }
        dropped.iter().rev().for_each(|id| self.back_to_draft(id));
    }

    /// Asks for the turn to stop. False where none runs.
    pub fn stop(&mut self) -> bool {
        if !self.takes_input() || !matches!(self.moment(), Moment::Running | Moment::NeedsInput) {
            return false;
        }
        let post = self.endpoint.stop(&self.thread);
        self.settling.run(&self.thread, move || What::Stop(flag(post, "stopped")));
        self.notice = Some(STOPPING.to_owned());
        true
    }

    pub fn settled(&mut self, what: What) {
        match what {
            What::Prompt(id, Ok(())) => {
                let Some(sent) = self.sent.iter_mut().find(|sent| sent.id == id) else { return };
                sent.accepted = true;
                if sent.withdrawing {
                    self.withdraw(id);
                }
            }
            What::Prompt(id, Err(why)) => {
                let Some(sent) = self.sent.iter().find(|sent| sent.id == id) else { return };
                let withdrawing = sent.withdrawing;
                self.notice = Some(format!("Couldn't send: {why}"));
                self.back_to_draft(&id);
                // The thread may have it all the same, its answer late or lost.
                if withdrawing {
                    self.withdraw(id);
                }
            }
            What::Withdrawn(id, Ok(true)) => {
                self.back_to_draft(&id);
                self.unsure.retain(|sent| sent.id != id);
            }
            What::Withdrawn(id, taken) => {
                self.pump();
                if !self.sent.iter().any(|sent| sent.id == id) {
                    return;
                }
                // Neither queued nor running: it was lost with its server.
                if taken == Ok(false) && self.moment() == Moment::Idle {
                    self.notice = Some(BACK.to_owned());
                    return self.back_to_draft(&id);
                }
                let why = taken.err().unwrap_or_else(|| "the prompt has started".to_owned());
                if let Some(sent) = self.sent.iter_mut().find(|sent| sent.id == id) {
                    sent.withdrawing = false;
                    self.notice = Some(format!("Couldn't take it back: {why}"));
                }
            }
            What::Answer(key, Err(why)) => {
                self.answering.retain(|answering| *answering != key);
                self.notice = Some(format!("Couldn't answer: {why}"));
            }
            What::Answer(_, Ok(())) => {}
            What::Stop(Ok(true)) | What::Threads(_) => {}
            What::Stop(Ok(false)) => self.notice = Some("No turn was running".to_owned()),
            What::Stop(Err(why)) => self.notice = Some(format!("Couldn't stop it: {why}")),
        }
    }

    /// Until the running time shown next changes.
    pub fn next_second(&self, now: u64) -> Option<Duration> {
        let ran = now.saturating_sub(self.running_since()?);
        Some(Duration::from_millis(1000 - ran % 1000))
    }

    pub fn running_since(&self) -> Option<u64> {
        self.read.rich.conversation_run_started().filter(|_| self.moment() == Moment::Running)
    }
}

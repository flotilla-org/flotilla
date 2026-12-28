//! A conversation for a page to draw (`web/` is the component over it). A
//! host that builds its own wasm module links this crate and exports
//! [`Conversation`] from there, so a page loads the shared code once.
use std::cell::Cell;
use std::time::Duration;

use conversation_events::{parse_line, Event, Lines, Page};
use js_sys::{Float32Array, Float64Array, Function};
use rich_text::{
    byte_at_utf16, Drawing, FindOptions, FindStatus, Format, Input, Key, Line, Measure, Metrics, Part, Placed, Point, Position, RichText,
    SubscriptionId, Tree, View, Window, FIND_BUDGET,
};
use tsify::{Ts, Tsify};
use wasm_bindgen::prelude::*;

pub mod types;
use types::{units_at, Copied, EarlierRequest, Element, FindState, Match, Placement, Selected};

fn error(message: impl ToString) -> JsError {
    JsError::new(&message.to_string())
}

#[wasm_bindgen]
pub struct Conversation {
    rich: RichText,
    view: SubscriptionId,
    thread: Option<String>,
    drawing: Drawing,
    window: Window,
    /// A watched conversation's lines still coming in; None for a log, whose
    /// own place in the file orders it.
    watched: Option<Lines>,
    started: bool,
    /// The newest `seq` the stream gave.
    seen: u64,
    /// The page of older items last asked for.
    asked: Option<Asked>,
    asks: u32,
    /// The forms answered, each with what the host was given to post. Kept
    /// until `answerFailed`: a stream that starts over may not carry the
    /// answer yet.
    sent: Vec<(Key, String)>,
    /// The find under way, for the View after a stream starts over.
    query: Option<(String, FindOptions)>,
}

struct Asked {
    id: u32,
    before: u64,
    failed: bool,
}

fn blank() -> Window {
    Window { top: 0.0, viewport: 0.0, total: 0.0, at_end: false, new: 0, entries: vec![] }
}

fn opened(mut rich: RichText) -> (RichText, SubscriptionId) {
    let id = rich.subscribe();
    let (doc, view) = rich.view_mut(id).expect("just subscribed");
    view.fold_as_they_come(doc);
    view.scroll_to_end();
    (rich, id)
}

#[wasm_bindgen]
impl Conversation {
    /// A whole conversation log (contract JSON Lines), its newest items
    /// first: `backfill` reads the rest. Without one, a watched
    /// conversation: `append` gives it the stream's events and `page` its
    /// older items. `thread` shows that thread alone.
    #[wasm_bindgen(constructor)]
    pub fn new(log: Option<Vec<u8>>, thread: Option<String>) -> Conversation {
        #[cfg(debug_assertions)]
        console_error_panic_hook::set_once();
        let (rich, view) = opened(match (&log, &thread) {
            (Some(log), Some(thread)) => RichText::open_thread(log, thread),
            (Some(log), None) => RichText::open_conversation(log),
            (None, thread) => RichText::watch_conversation(thread.as_deref()),
        });
        let watched = log.is_none().then(Lines::default);
        Conversation {
            rich,
            view,
            thread,
            drawing: Drawing::default(),
            window: blank(),
            watched,
            started: false,
            seen: 0,
            asked: None,
            asks: 0,
            sent: vec![],
            query: None,
        }
    }

    /// JSON Lines, cut anywhere. A watched stream that starts over, with a
    /// new Hello and snapshot, replaces what was there.
    pub fn append(&mut self, bytes: &[u8]) {
        let Some(lines) = &mut self.watched else {
            self.rich.append(bytes);
            return;
        };
        let mut events = vec![];
        lines.feed(bytes, |_, line| events.extend(parse_line(line).ok().flatten()));
        let mut batch = vec![];
        for event in events {
            if let Event::Hello(hello) = &event {
                if hello.snapshot.is_some() && self.started {
                    batch.clear();
                    (self.rich, self.view) = opened(RichText::watch_conversation(self.thread.as_deref()));
                    self.drawing = Drawing::default();
                    self.asked = None;
                    if let Some((query, options)) = &self.query {
                        let (_, view) = self.rich.view_mut(self.view).expect("just opened");
                        view.find(query, *options).expect("it was a query before");
                    }
                }
                self.started = true;
                if hello.snapshot.is_some() {
                    self.seen = 0;
                }
            }
            self.seen = self.seen.max(event.seq());
            batch.push(event);
        }
        self.rich.receive(batch);
    }

    /// The watched stream ended, or its connection was lost: gives the `seq`
    /// to resume `after`, if it gave any, and drops the line it was cut in,
    /// which the next stream sends whole.
    pub fn dropped(&mut self) -> Option<f64> {
        if let Some(lines) = &mut self.watched {
            *lines = Lines::default();
        }
        (self.seen > 0).then_some(self.seen as f64)
    }

    /// The page of older items asked for as `id`: `{"events",
    /// "earlierItems", "oldestSeq"}`. One asked for before the stream started
    /// over would leave a gap, so it is dropped.
    pub fn page(&mut self, id: u32, json: &[u8]) -> Result<(), JsError> {
        if self.asked.as_ref().is_none_or(|asked| asked.id != id) {
            return Ok(());
        }
        let page: Page = serde_json::from_slice(json).map_err(error)?;
        self.rich.receive_page(page);
        Ok(())
    }

    /// The page asked for as `id` didn't come: `retryPage` asks again.
    #[wasm_bindgen(js_name = pageFailed)]
    pub fn page_failed(&mut self, id: u32) {
        if let Some(asked) = self.asked.as_mut().filter(|asked| asked.id == id) {
            asked.failed = true;
        }
    }

    /// The reader moved: whether a page that failed is to be asked for again.
    #[wasm_bindgen(js_name = retryPage)]
    pub fn retry_page(&mut self) -> bool {
        self.asked.take_if(|asked| asked.failed).is_some()
    }

    /// Reads more of a log for about `budget` milliseconds by `clock`, in
    /// milliseconds; whether some is left.
    pub fn backfill(&mut self, budget: f64, #[wasm_bindgen(unchecked_param_type = "() => number")] clock: &Function) -> bool {
        // A browser's clock may be a millisecond coarse, so each reading
        // counts one more: a step that seems to take no time would make the
        // next far too big.
        let readings = Cell::new(0.0);
        let clock = || {
            readings.set(readings.get() + 1.0);
            let now = clock.call0(&JsValue::NULL).ok().and_then(|now| now.as_f64()).unwrap_or(0.0);
            Duration::from_secs_f64((now + readings.get()).max(0.0) / 1000.0)
        };
        self.rich.backfill(Duration::from_secs_f64(budget.max(0.0) / 1000.0), clock) > 0
    }

    pub fn resize(&mut self, width: f32, height: f64, line_height: f32, char_width: f32) {
        let (doc, view) = self.view();
        view.set_viewport(height);
        let metrics = Metrics { width, line_height, chars_per_line: (width / char_width.max(1.0)).max(1.0) };
        if view.metrics() != metrics {
            view.set_metrics(doc, metrics);
        }
    }

    #[wasm_bindgen(js_name = scrollBy)]
    pub fn scroll_by(&mut self, delta: f64) {
        let (doc, view) = self.view();
        view.scroll_by(doc, delta);
    }

    #[wasm_bindgen(js_name = scrollToEnd)]
    pub fn scroll_to_end(&mut self) {
        self.view().1.scroll_to_end();
    }

    /// Has `draw` put the elements in view on the page and return their
    /// heights, again until they agree, then says where they go.
    ///
    /// `draw(elements)` returns a Float32Array with a height for each row, in
    /// document order: a Container's header, a Block, a Container's footer,
    /// where `head` and `foot` say it has one; none for those held.
    /// `line(key, at, depth)` returns `[top, at, top]`: the top, in its
    /// Block, of the line with the text at `at`, then the start and top of
    /// the line `depth` into the Block; or nothing.
    /// Neither may call this object.
    pub fn place(
        &mut self,
        #[wasm_bindgen(unchecked_param_type = "(elements: Element[]) => Float32Array")] draw: &Function,
        #[wasm_bindgen(unchecked_param_type = "(key: bigint, at: number, depth: number) => Float64Array | undefined")] line: &Function,
    ) -> Result<Ts<Placement>, JsValue> {
        let (doc, view) = self.rich.view_mut(self.view).expect("the View is this object's own");
        let width = view.metrics().width;
        let anchor = view.anchor().and_then(|a| match a.position {
            Position::Text { byte, .. } if a.part == Part::Block => Some((a.key, byte, a.viewport_offset)),
            _ => None,
        });
        let mut page = PageMeasure {
            doc,
            width,
            drawing: &mut self.drawing,
            placed: vec![],
            draw,
            line,
            anchor,
            depth: None,
            stamp: 0,
            lines: vec![],
            failed: None,
        };
        view.place(doc, width, &mut page, &mut self.window).map_err(error)?;
        if let Some(failed) = page.failed {
            return Err(failed);
        }
        let top = view.top(doc);
        let status = view.find_state().map(|f| f.status());
        let mut matches = vec![];
        if let Some(find) = view.find_state() {
            for e in self.window.entries.iter().filter(|e| e.part == Part::Block) {
                let (from, found) = find.matches_in(doc, e.key);
                let text = if found.is_empty() { "" } else { doc.text(doc.get(e.key).expect("a Window's entry is in the Tree")) };
                matches.extend(found.iter().enumerate().map(|(i, m)| Match {
                    key: m.key.0,
                    start: units_at(text, m.start),
                    end: units_at(text, m.end),
                    current: status.and_then(|s| s.current) == Some(from + i),
                }));
            }
        }
        let again = (top - self.window.top).abs() > 0.5;
        let wanted = self.rich.earlier_wanted(self.view);
        let wanted = wanted.filter(|&seq| self.asked.as_ref().is_none_or(|asked| asked.before != seq));
        let earlier = wanted.map(|before| {
            self.asks += 1;
            self.asked = Some(Asked { id: self.asks, before, failed: false });
            EarlierRequest { id: self.asks, before: before as f64 }
        });
        let (busy, tool) = self.rich.conversation_activity();
        let waiting = self.rich.conversation_open_interrupt().is_some();
        let rich = &self.rich;
        let answered = waiting && rich.conversation_open_surfaces().all(|open| self.sent.iter().any(|(key, _)| *key == open));
        let placement = Placement {
            first: self.window.entries.first().map_or(0.0, |e| e.top),
            top,
            total: self.window.total,
            // With all of it in view there is no end to go to.
            at_end: self.window.at_end || top + self.window.viewport >= self.window.total - 1.0,
            unread: self.window.new,
            again,
            earlier,
            busy: busy && !waiting,
            waiting,
            sent: self.sent.iter().map(|(key, _)| key.0).collect(),
            answered,
            tool: tool.unwrap_or_default().to_owned(),
            matches,
        };
        Ok(placement.into_ts().map_err(error)?)
    }

    /// Folds or unfolds a Container; false if it has gone since it was
    /// drawn, as in `select`.
    pub fn toggle(&mut self, key: u64) -> bool {
        let (doc, view) = self.view();
        view.set_collapsed(doc, Key(key), !view.is_collapsed(Key(key))).is_ok()
    }

    pub fn select(&mut self, anchor: u64, anchor_at: u32, focus: u64, focus_at: u32) -> bool {
        let (doc, view) = self.view();
        let point = |key: u64, at: u32| Some(Point { key: Key(key), byte: byte_at_utf16(doc.text(doc.get(Key(key))?), at) });
        let (Some(anchor), Some(focus)) = (point(anchor, anchor_at), point(focus, focus_at)) else { return false };
        view.select(doc, anchor, focus).is_ok()
    }

    #[wasm_bindgen(js_name = selectAll)]
    pub fn select_all(&mut self) {
        let (doc, view) = self.view();
        view.select_all(doc);
    }

    #[wasm_bindgen(js_name = clearSelection)]
    pub fn clear_selection(&mut self) {
        self.view().1.clear_selection();
    }

    pub fn selection(&mut self) -> Result<Option<Ts<Selected>>, JsError> {
        let (doc, view) = self.view();
        let Some(s) = view.selection() else { return Ok(None) };
        let at = |p: Point| doc.get(p.key).map_or(0, |id| units_at(doc.text(id), p.byte));
        let selected = Selected { anchor: s.anchor.key.0, anchor_at: at(s.anchor), focus: s.focus.key.0, focus_at: at(s.focus) };
        Ok(Some(selected.into_ts()?))
    }

    /// The selection, whether or not it is all on the page.
    pub fn copy(&mut self) -> Result<Option<Ts<Copied>>, JsError> {
        let (doc, view) = self.view();
        let Some(text) = view.copy(doc, Format::Plain) else { return Ok(None) };
        Ok(Some(Copied { text, html: view.copy_html(doc).unwrap_or_default() }.into_ts()?))
    }

    /// Starts a find over everything loaded, folded or not; `findStep` runs
    /// it. Throws for a regex that isn't one.
    pub fn find(&mut self, query: &str, regex: bool, case_sensitive: bool) -> Result<(), JsError> {
        self.find_end();
        let options = FindOptions { regex, case_sensitive };
        self.view().1.find(query, options).map_err(error)?;
        self.query = Some((query.to_owned(), options));
        Ok(())
    }

    /// Scans a slice more, until it is `done`; nothing with no find.
    #[wasm_bindgen(js_name = findStep)]
    pub fn find_step(&mut self) -> Result<Option<Ts<FindState>>, JsError> {
        let (doc, view) = self.view();
        view.find_step(doc, FIND_BUDGET).map(find_state).transpose()
    }

    /// Goes to the next match, unfolding what hides it.
    #[wasm_bindgen(js_name = findNext)]
    pub fn find_next(&mut self, forward: bool) -> Result<Option<Ts<FindState>>, JsError> {
        let (doc, view) = self.view();
        view.find_next(doc, forward);
        view.find_state().map(|find| find_state(find.status())).transpose()
    }

    #[wasm_bindgen(js_name = findEnd)]
    pub fn find_end(&mut self) {
        self.query = None;
        self.view().1.end_find();
    }

    /// What the user did to component `id` of the form `key`: `press`,
    /// `choose` a value, `check` (`true` or `false`) or `text`. Returns the
    /// RunAgentInput to post, as JSON, once that completes an answer; the
    /// form then takes no more input unless `answerFailed`.
    pub fn answer(&mut self, key: u64, id: &str, input: &str, value: &str) -> Result<Option<String>, JsError> {
        if self.sent.iter().any(|(sent, _)| sent.0 == key) {
            return Ok(None);
        }
        let input = match input {
            "press" => Input::Press,
            "choose" => Input::Choose(value),
            "check" => Input::Check(value == "true"),
            "text" => Input::Text(value),
            other => return Err(error(format!("no input {other}"))),
        };
        let body = self.rich.conversation_surface_input(Key(key), id, input);
        self.sent.extend(body.iter().map(|body| (Key(key), body.clone())));
        Ok(body)
    }

    /// `body`, which `answer` returned, couldn't be posted: its form takes
    /// input again.
    #[wasm_bindgen(js_name = answerFailed)]
    pub fn answer_failed(&mut self, body: &str) {
        self.sent.retain(|(_, sent)| sent != body);
    }

    fn view(&mut self) -> (&Tree, &mut View) {
        self.rich.view_mut(self.view).expect("the View is this object's own")
    }
}

fn find_state(status: FindStatus) -> Result<Ts<FindState>, JsError> {
    Ok(FindState { label: status.label(), done: status.done }.into_ts()?)
}

/// The page's layout, through its two callbacks.
struct PageMeasure<'a> {
    doc: &'a Tree,
    width: f32,
    drawing: &'a mut Drawing,
    placed: Vec<Placed>,
    draw: &'a Function,
    line: &'a Function,
    /// The Scroll Anchor's Block, byte and offset from the viewport's top.
    anchor: Option<(Key, u32, f64)>,
    /// How far into the anchor's Block the anchor point was last placed.
    depth: Option<f64>,
    stamp: u64,
    lines: Vec<Line>,
    failed: Option<JsValue>,
}

impl PageMeasure<'_> {
    fn drawn(&mut self, view: &View, window: &Window) -> Result<Vec<f32>, JsValue> {
        self.drawing.place(self.doc, view, window, &mut self.placed);
        let elements = js_sys::Array::new();
        for placed in &self.placed {
            elements.push(&Element::new(self.doc, placed).into_ts().map_err(error)?.into());
        }
        Ok(self.draw.call1(&JsValue::NULL, &elements)?.dyn_into::<Float32Array>()?.to_vec())
    }

    fn line(&self, key: Key, byte: u32, depth: f64) -> Result<Option<[Line; 2]>, JsValue> {
        let Some(id) = self.doc.get(key) else { return Ok(None) };
        let text = self.doc.text(id);
        let given = self.line.call3(&JsValue::NULL, &key.0.into(), &units_at(text, byte).into(), &depth.into())?;
        let Ok(given) = given.dyn_into::<Float64Array>() else { return Ok(None) };
        let [top, at, at_top] = given.to_vec()[..] else { return Ok(None) };
        Ok(Some([Line { start: byte, top: top as f32 }, Line { start: byte_at_utf16(text, at as u32), top: at_top as f32 }]))
    }
}

impl Measure for PageMeasure<'_> {
    fn heights(&mut self, view: &View, window: &Window, heights: &mut [f32]) {
        if self.failed.is_some() {
            return;
        }
        match self.drawn(view, window) {
            Ok(drawn) => heights.iter_mut().zip(drawn).for_each(|(height, drawn)| *height = drawn),
            Err(error) => self.failed = Some(error),
        }
        let Some((key, _, offset)) = self.anchor else { return };
        let Some(i) = window.entries.iter().position(|e| e.key == key && e.part == Part::Block) else { return };
        self.depth = Some(window.top + offset - window.entries[i].top);
        let version = self.doc.get(key).map_or(0, |id| self.doc.version(id));
        self.stamp = [u64::from(self.width.to_bits()), u64::from(heights[i].to_bits())]
            .into_iter()
            .fold(version, |stamp, part| stamp.wrapping_mul(0x100_0000_01b3) ^ part);
    }

    /// Only the lines the View asks about: the one its anchor holds, and the
    /// one the viewport's top falls in.
    fn lines(&mut self, key: Key) -> Option<(u64, &[Line])> {
        let (_, byte, _) = self.anchor.filter(|a| a.0 == key)?;
        match self.line(key, byte, self.depth?) {
            Ok(Some(mut lines)) => {
                lines.sort_by_key(|l| l.start);
                self.lines = lines.to_vec();
                Some((self.stamp, &self.lines))
            }
            Ok(None) => None,
            Err(error) => {
                self.failed = Some(error);
                None
            }
        }
    }
}

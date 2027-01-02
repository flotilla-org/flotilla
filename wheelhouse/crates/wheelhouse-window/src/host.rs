//! The host's side: what it is called for, and its text input.
use std::borrow::Cow;
use std::slice::from_raw_parts;

use rigging_window::{Point, TextInput};

use crate::Event;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Text {
    str: *const u8,
    size: usize,
}

impl Text {
    pub fn of(text: &str) -> Text {
        Text { str: text.as_ptr(), size: text.len() }
    }

    /// # Safety
    /// The text is there, for as long as the answer is used.
    pub unsafe fn read<'a>(self) -> Cow<'a, str> {
        if self.size == 0 {
            return Cow::Borrowed("");
        }
        String::from_utf8_lossy(from_raw_parts(self.str, self.size))
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl From<&Rect> for rigging_window::Rect {
    fn from(rect: &Rect) -> Self {
        Self::new(rect.x, rect.y, rect.width, rect.height)
    }
}

impl From<rigging_window::Rect> for Rect {
    fn from(rect: rigging_window::Rect) -> Self {
        Self { x: rect.x, y: rect.y, width: rect.width, height: rect.height }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Range {
    start: u32,
    end: u32,
}

impl Range {
    const NONE: Range = Range { start: u32::MAX, end: u32::MAX };

    fn read(self) -> Option<std::ops::Range<u32>> {
        (self.start != u32::MAX).then_some(self.start..self.end)
    }
}

impl From<Option<std::ops::Range<u32>>> for Range {
    fn from(range: Option<std::ops::Range<u32>>) -> Self {
        range.map_or(Range::NONE, |range| Range { start: range.start, end: range.end })
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TextState {
    input: u64,
    len: u32,
    selected: Range,
    marked: Range,
    caret: Rect,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Host {
    pub turn: extern "C" fn(*const Event, usize) -> u32,
    pub text_state: extern "C" fn(u32, *mut TextState) -> u32,
    pub text: extern "C" fn(u32, Range, *mut Range) -> Text,
    pub text_rect: extern "C" fn(u32, Range, *mut Range) -> Rect,
    pub text_index_at: extern "C" fn(u32, f32, f32) -> u32,
    pub text_insert: extern "C" fn(u32, Text, Range),
    pub text_mark: extern "C" fn(u32, Text, Range, Range, Range),
    pub text_finish: extern "C" fn(u32),
}

/// One window's text input, the host's.
pub struct Input {
    host: Host,
    window: u32,
}

const EMPTY: TextState =
    TextState { input: 0, len: 0, selected: Range::NONE, marked: Range::NONE, caret: Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 } };

impl Input {
    pub fn turn(&self, events: &[Event]) -> u32 {
        (self.host.turn)(events.as_ptr(), events.len())
    }

    pub fn new(host: Host) -> Input {
        Input { host, window: 0 }
    }

    /// Whether the window has one.
    pub fn of(&mut self, window: u32) -> bool {
        self.window = window;
        (self.host.text_state)(window, &mut { EMPTY }) != 0
    }
}

impl TextInput for Input {
    fn state(&mut self) -> rigging_window::TextState {
        let mut state = EMPTY;
        (self.host.text_state)(self.window, &mut state);
        let selected = state.selected.read().unwrap_or(0..0);
        let marked = state.marked.read();
        // Text of the same length in its place goes unsaid, which AppKit,
        // that asks for the text each time, doesn't mind.
        let parts = [state.len, selected.start, selected.end, state.marked.start, state.marked.end];
        let revision = parts.iter().fold(0u64, |sum, part| (sum ^ u64::from(*part)).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29));
        rigging_window::TextState {
            id: state.input,
            revision,
            len: state.len,
            selected,
            marked,
            caret: (&state.caret).into(),
            ..Default::default()
        }
    }

    fn text(&mut self, range: std::ops::Range<u32>, out: &mut String) -> std::ops::Range<u32> {
        let mut actual = Range { start: 0, end: 0 };
        let text = (self.host.text)(self.window, Some(range).into(), &mut actual);
        // SAFETY: good until the input next changes.
        out.push_str(&unsafe { text.read() });
        actual.read().unwrap_or(0..0)
    }

    fn rect(&mut self, range: std::ops::Range<u32>) -> (rigging_window::Rect, std::ops::Range<u32>) {
        let mut actual = Range { start: 0, end: 0 };
        let rect = (self.host.text_rect)(self.window, Some(range).into(), &mut actual);
        ((&rect).into(), actual.read().unwrap_or(0..0))
    }

    fn index_at(&mut self, at: Point) -> u32 {
        (self.host.text_index_at)(self.window, at.x, at.y)
    }

    fn insert(&mut self, text: &str, over: Option<std::ops::Range<u32>>) {
        (self.host.text_insert)(self.window, Text::of(text), over.into());
    }

    fn mark(
        &mut self,
        text: &str,
        selected: std::ops::Range<u32>,
        clause: Option<std::ops::Range<u32>>,
        over: Option<std::ops::Range<u32>>,
    ) {
        (self.host.text_mark)(self.window, Text::of(text), Some(selected).into(), clause.or(Some(0..0)).into(), over.into());
    }

    fn finish(&mut self) {
        (self.host.text_finish)(self.window);
    }

    // The iPad's and iPhone's text input alone asks for these, and the host
    // has no such calls yet.
    fn select(&mut self, _: std::ops::Range<u32>) {}

    fn delete_back(&mut self) {}
}

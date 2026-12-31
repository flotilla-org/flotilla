//! A line of text to write in, and its drawing, with Core Text.
use std::ops::Range;

use objc2_core_foundation::{CFAttributedString, CFBoolean, CFDictionary, CFRetained, CFString, CFType, CGPoint};
use objc2_core_text::{CTFont, CTLine, kCTFontAttributeName, kCTForegroundColorFromContextAttributeName};
use rigging_window::{Point, Rect, TextInput, TextKind, TextState};

pub const TEXT: f64 = 20.0;

pub fn line_of(text: &str, size: f64) -> CFRetained<CTLine> {
    // SAFETY: the attributes are Core Text's own, each with its kind of value.
    unsafe {
        let font = CTFont::with_name(&CFString::from_static_str("Menlo-Regular"), size, std::ptr::null());
        let keys: [&CFString; 2] = [kCTFontAttributeName, kCTForegroundColorFromContextAttributeName];
        let values: [&CFType; 2] = [font.as_ref(), CFBoolean::new(true).as_ref()];
        let attributes = CFDictionary::from_slices(&keys, &values);
        let string = CFAttributedString::new(None, Some(&CFString::from_str(text)), Some(attributes.as_opaque())).expect("a string");
        CTLine::with_attributed_string(&string)
    }
}

#[derive(Default)]
pub struct Field {
    /// In UTF-16, as the offsets are.
    text: Vec<u16>,
    selected: Range<u32>,
    marked: Option<Range<u32>>,
    revision: u64,
    id: u64,
    pub kind: TextKind,
    pub rect: Rect,
    /// Where a drag over the text began.
    anchor: u32,
}

impl Field {
    pub fn new(id: u64) -> Self {
        Self { id, ..Self::default() }
    }

    pub fn string(&self) -> String {
        String::from_utf16_lossy(&self.text)
    }

    pub fn line(&self) -> CFRetained<CTLine> {
        line_of(&self.string(), TEXT)
    }

    pub fn selected(&self) -> Range<u32> {
        self.selected.clone()
    }

    pub fn marked(&self) -> Option<Range<u32>> {
        self.marked.clone()
    }

    pub fn selected_text(&self) -> String {
        String::from_utf16_lossy(&self.text[self.selected.start as usize..self.selected.end as usize])
    }

    fn put(&mut self, text: &str, over: Option<Range<u32>>) -> Range<u32> {
        let over = over.or(self.marked.take()).unwrap_or(self.selected.clone());
        let len = self.text.len() as u32;
        let over = over.start.min(len)..over.end.min(len);
        let new: Vec<u16> = text.encode_utf16().collect();
        let end = over.start + new.len() as u32;
        self.text.splice(over.start as usize..over.end as usize, new);
        self.selected = end..end;
        self.revision += 1;
        over.start..end
    }

    fn origin(&self) -> f32 {
        self.rect.x + 10.0
    }

    /// The caret goes past a whole character, which may be two units or more.
    pub fn step(&mut self, forward: bool, extend: bool) {
        let string = self.string();
        let ends = string.char_indices().map(|(at, _)| string[..at].encode_utf16().count() as u32).chain([self.text.len() as u32]);
        let caret = if self.anchor == self.selected.start { self.selected.end } else { self.selected.start };
        let to = if forward { ends.into_iter().find(|end| *end > caret) } else { ends.into_iter().take_while(|end| *end < caret).last() };
        let to = to.unwrap_or(caret);
        if !extend {
            self.anchor = to;
        }
        self.select(self.anchor.min(to)..self.anchor.max(to));
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.select(0..self.text.len() as u32);
    }

    /// A press puts the caret there, and a drag selects from it.
    pub fn point(&mut self, at: Point, begin: bool) {
        let index = self.index_at(at);
        if begin {
            self.anchor = index;
        }
        self.select(self.anchor.min(index)..self.anchor.max(index));
    }
}

impl TextInput for Field {
    fn state(&mut self) -> TextState {
        let end = self.selected.end;
        TextState {
            id: self.id,
            revision: self.revision,
            kind: self.kind,
            len: self.text.len() as u32,
            selected: self.selected.clone(),
            marked: self.marked.clone(),
            caret: self.rect(end..end).0,
        }
    }

    fn text(&mut self, range: Range<u32>, out: &mut String) -> Range<u32> {
        let len = self.text.len() as u32;
        let range = range.start.min(len)..range.end.min(len).max(range.start.min(len));
        out.push_str(&String::from_utf16_lossy(&self.text[range.start as usize..range.end as usize]));
        range
    }

    fn rect(&mut self, range: Range<u32>) -> (Rect, Range<u32>) {
        let line = self.line();
        // SAFETY: a null place for the second offset, which it allows.
        let x = |at: u32| unsafe { line.offset_for_string_index(at as isize, std::ptr::null_mut()) } as f32;
        let (start, end) = (x(range.start), x(range.end));
        (Rect::new(self.origin() + start, self.rect.y + 8.0, (end - start).max(2.0), self.rect.height - 16.0), range)
    }

    fn index_at(&mut self, at: Point) -> u32 {
        let at = CGPoint::new((at.x - self.origin()).into(), 0.0);
        // SAFETY: it takes any point.
        let index = unsafe { self.line().string_index_for_position(at) };
        index.clamp(0, self.text.len() as isize) as u32
    }

    fn insert(&mut self, text: &str, over: Option<Range<u32>>) {
        self.anchor = self.put(text, over).end;
        self.marked = None;
    }

    fn mark(&mut self, text: &str, selected: Range<u32>, _: Option<Range<u32>>, over: Option<Range<u32>>) {
        let put = self.put(text, over);
        self.selected = put.start + selected.start..put.start + selected.end;
        self.anchor = self.selected.start;
        self.marked = (!put.is_empty()).then_some(put);
    }

    fn finish(&mut self) {
        self.marked = None;
        self.revision += 1;
    }

    fn select(&mut self, range: Range<u32>) {
        self.selected = range;
        self.revision += 1;
    }

    fn delete_back(&mut self) {
        if self.selected.is_empty() {
            self.step(false, true);
        }
        let selected = self.selected.clone();
        self.insert("", Some(selected));
    }
}

//! A text input for the tests.
use std::ops::Range;

use rigging_window::{Point, Rect, TextInput, TextKind, TextState};

/// A line of text, each character ten wide and twenty high.
#[derive(Default)]
pub struct Line {
    pub id: u64,
    pub text: Vec<u16>,
    pub selected: Range<u32>,
    pub marked: Option<Range<u32>>,
    pub clause: Option<Range<u32>>,
    pub revision: u64,
}

impl Line {
    pub fn string(&self) -> String {
        String::from_utf16(&self.text).expect("whole characters")
    }

    fn put(&mut self, text: &str, over: Option<Range<u32>>) -> Range<u32> {
        let over = over.or(self.marked.take()).unwrap_or(self.selected.clone());
        let new: Vec<u16> = text.encode_utf16().collect();
        let end = over.start + new.len() as u32;
        self.text.splice(over.start as usize..over.end as usize, new);
        self.selected = end..end;
        self.revision += 1;
        over.start..end
    }
}

impl TextInput for Line {
    fn state(&mut self) -> TextState {
        TextState {
            id: self.id,
            revision: self.revision,
            kind: TextKind::Prose,
            len: self.text.len() as u32,
            selected: self.selected.clone(),
            marked: self.marked.clone(),
            caret: self.rect(self.selected.clone()).0,
        }
    }

    fn text(&mut self, range: Range<u32>, out: &mut String) -> Range<u32> {
        let len = self.text.len() as u32;
        let range = range.start.min(len)..range.end.min(len);
        out.push_str(&String::from_utf16_lossy(&self.text[range.start as usize..range.end as usize]));
        range
    }

    fn rect(&mut self, range: Range<u32>) -> (Rect, Range<u32>) {
        (Rect::new(range.start as f32 * 10.0, 0.0, range.len() as f32 * 10.0, 20.0), range)
    }

    fn index_at(&mut self, at: Point) -> u32 {
        ((at.x / 10.0).round().max(0.0) as u32).min(self.text.len() as u32)
    }

    fn insert(&mut self, text: &str, over: Option<Range<u32>>) {
        self.put(text, over);
        self.marked = None;
    }

    fn mark(&mut self, text: &str, selected: Range<u32>, clause: Option<Range<u32>>, over: Option<Range<u32>>) {
        let put = self.put(text, over);
        self.selected = put.start + selected.start..put.start + selected.end;
        self.clause = clause;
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
        let mut over = self.selected.clone();
        if over.is_empty() {
            over.start = over.start.saturating_sub(1);
        }
        self.put("", Some(over));
    }
}

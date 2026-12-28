//! A text field: its text, selection, half-typed text and undo history, laid
//! out by rigging-text. An operating system's text input edits it and asks
//! about it whenever it likes, so every answer is of the text as it is now.
//!
//! Offsets are bytes; `utf16` and `byte` convert them. One past the text, or
//! inside a character, counts as the nearest before it.
mod history;
mod motion;
mod splice;

use std::ops::Range;

use history::{History, Run, Step};
pub use motion::Motion;
use rigging_text::{
    Affinity, CLUSTER_HARD_BREAK, Caret, Cluster, Family, Input, Line, Paragraph, Position, Rect, Style, TextContext, caret_rect,
    offset_at, selection_rects,
};
use splice::Splice;
use unicode_segmentation::GraphemeCursor;

/// `caret` is the end that moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub caret: Position,
}

impl Selection {
    fn at(offset: usize) -> Self {
        Self { anchor: offset, caret: Position { offset, affinity: Affinity::Downstream } }
    }

    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.caret.offset)..self.anchor.max(self.caret.offset)
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.caret.offset
    }
}

/// How the field is laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub family: Family,
    /// In points, as is `line_height`; the context's scale makes them pixels.
    pub size: f32,
    pub weight: f32,
    pub line_height: f32,
    /// In pixels.
    pub width: f32,
    /// In pixels: how much of a selected line break shows, as it has no width.
    pub break_width: f32,
}

impl Default for Shape {
    fn default() -> Self {
        Self { family: Family::Main, size: 13.0, weight: 400.0, line_height: 18.0, width: f32::INFINITY, break_width: 0.0 }
    }
}

/// Text an input method has yet to finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marked {
    pub range: Range<usize>,
    /// The part of it being converted; empty where the method says none is.
    pub clause: Range<usize>,
}

/// The whole of a composition is one step, made when it finishes.
#[derive(Clone, Debug)]
struct Composition {
    marked: Marked,
    splice: Splice,
    before: Selection,
}

/// The edit would take the text past the field's limit, and was not made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

/// What a frame draws, from the field's own arrays.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    pub paragraph: &'a Paragraph,
    pub caret: Caret,
    pub selection: &'a [Rect],
    pub marked: &'a [Rect],
    pub clause: &'a [Rect],
}

#[derive(Debug)]
pub struct TextField {
    text: String,
    limit: usize,
    selection: Selection,
    composition: Option<Composition>,
    history: History,
    /// The column Up and Down keep to.
    goal_x: Option<f32>,
    revision: u64,
    shape: Shape,
    paragraph: Paragraph,
    laid_out: bool,
    painted: bool,
    caret: Caret,
    selection_rects: Vec<Rect>,
    marked_rects: Vec<Rect>,
    clause_rects: Vec<Rect>,
}

impl TextField {
    /// `limit` is the most bytes of text it holds.
    pub fn new(limit: usize) -> Self {
        Self {
            text: String::new(),
            limit: limit.min(u32::MAX as usize),
            selection: Selection::default(),
            composition: None,
            history: History::default(),
            goal_x: None,
            revision: 0,
            shape: Shape::default(),
            paragraph: Paragraph::default(),
            laid_out: false,
            painted: false,
            caret: Caret { x: 0.0, y: 0.0, height: 0.0, line: 0, rtl: false },
            selection_rects: vec![],
            marked_rects: vec![],
            clause_rects: vec![],
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Changes whenever the text does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    pub fn marked(&self) -> Option<&Marked> {
        self.composition.as_ref().map(|c| &c.marked)
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo() || self.composition.as_ref().is_some_and(|c| !c.splice.changes_nothing())
    }

    pub fn can_redo(&self) -> bool {
        self.composition.is_none() && self.history.can_redo()
    }

    /// Replaces everything, from outside: there is no undoing it, or what
    /// came before it.
    pub fn set_text(&mut self, text: &str) -> Result<(), TooLong> {
        let text = lines(text);
        if text.len() > self.limit {
            return Err(TooLong);
        }
        self.composition = None;
        self.history.clear();
        self.goal_x = None;
        self.text = text;
        self.select(Selection::at(self.text.len()));
        self.changed();
        Ok(())
    }

    /// Text as it is typed, over `replace`, else over the marked text, else
    /// over the selection. Finishes a composition.
    pub fn type_text(&mut self, text: &str, replace: Option<Range<usize>>) -> Result<(), TooLong> {
        let run = if replace.is_none() { Run::Typing } else { Run::Alone };
        self.insert(text, replace, run)
    }

    /// As `type_text`, as a step of its own.
    pub fn paste(&mut self, text: &str) -> Result<(), TooLong> {
        self.finish();
        self.insert(text, None, Run::Alone)
    }

    fn insert(&mut self, text: &str, replace: Option<Range<usize>>, run: Run) -> Result<(), TooLong> {
        let text = lines(text);
        let target = self.target(replace);
        self.room(&target, &text)?;
        let composition = self.composition.take();
        let before = self.selection;
        let end = target.start + text.len();
        let splice = self.splice(target, &text);
        self.selection = Selection::at(end);
        match composition {
            Some(mut composition) => {
                composition.splice.then(splice);
                self.push(composition.splice, composition.before, Run::Alone);
            }
            None => self.push(splice, before, run),
        }
        Ok(())
    }

    /// Half-typed text, over `replace`, else over what is marked already, else
    /// over the selection. `selected` and `clause` are within `text`. Empty
    /// text ends the composition.
    pub fn mark(&mut self, text: &str, selected: Range<usize>, clause: Range<usize>, replace: Option<Range<usize>>) -> Result<(), TooLong> {
        let target = self.target(replace);
        self.room(&target, text)?;
        let before = self.selection;
        let splice = self.splice(target.clone(), text);
        let (splice, before) = match self.composition.take() {
            Some(mut composition) => {
                composition.splice.then(splice);
                (composition.splice, composition.before)
            }
            None => (splice, before),
        };
        let within = |range: Range<usize>| {
            let end = floor(text, range.end);
            target.start + floor(text, range.start).min(end)..target.start + end
        };
        let (selected, clause) = (within(selected), within(clause));
        self.selection = Selection { anchor: selected.start, caret: Position { offset: selected.end, affinity: Affinity::Downstream } };
        if text.is_empty() {
            self.push(splice, before, Run::Alone);
        } else {
            let marked = Marked { range: target.start..target.start + text.len(), clause };
            self.composition = Some(Composition { marked, splice, before });
        }
        Ok(())
    }

    /// Keeps the marked text as it stands. Says whether there was any.
    pub fn finish(&mut self) -> bool {
        let Some(composition) = self.composition.take() else { return false };
        self.push(composition.splice, composition.before, Run::Alone);
        self.painted = false;
        true
    }

    pub fn select_all(&mut self) {
        self.finish();
        self.history.close();
        self.select(Selection { anchor: 0, ..Selection::at(self.text.len()) });
    }

    /// Moves the caret, dragging the selection with it when `extend`.
    pub fn move_to(&mut self, ctx: &TextContext, motion: Motion, extend: bool) {
        self.finish();
        self.history.close();
        let caret = if !extend && !self.selection.is_empty() && matches!(motion, Motion::Left | Motion::Right) {
            self.selection_side(ctx, motion == Motion::Left)
        } else {
            self.moved(ctx, motion)
        };
        let goal_x = self.goal_x.filter(|_| matches!(motion, Motion::Up | Motion::Down));
        self.select(Selection { anchor: if extend { self.selection.anchor } else { caret.offset }, caret });
        self.goal_x = goal_x;
    }

    /// Erases the selection, or from the caret to where `motion` would take
    /// it. Left and Right erase the character before and after it.
    pub fn erase(&mut self, ctx: &TextContext, motion: Motion) {
        self.finish();
        let caret = self.selection.caret.offset;
        let (range, run) = if !self.selection.is_empty() {
            (self.selection.range(), Run::Alone)
        } else {
            let to = match motion {
                Motion::Left => self.before(caret),
                Motion::Right => self.after(caret),
                Motion::WordLeft => self.word_before(caret),
                Motion::WordRight => self.word_after(caret),
                _ => self.moved(ctx, motion).offset,
            };
            (caret.min(to)..caret.max(to), if to < caret { Run::ErasingBack } else { Run::ErasingForward })
        };
        let before = self.selection;
        let start = range.start;
        let splice = self.splice(range, "");
        self.selection = Selection::at(start);
        self.push(splice, before, run);
    }

    /// Puts the caret at a point, dragging the selection with it when `extend`.
    pub fn point(&mut self, ctx: &TextContext, x: f32, y: f32, extend: bool) {
        self.finish();
        self.history.close();
        self.lay_out(ctx);
        let caret = self.pointed_at(x, y);
        self.select(Selection { anchor: if extend { self.selection.anchor } else { caret.offset }, caret });
    }

    pub fn undo(&mut self) -> bool {
        self.finish();
        let selection = self.history.undo(&mut self.text);
        self.restored(selection)
    }

    pub fn redo(&mut self) -> bool {
        self.finish();
        let selection = self.history.redo(&mut self.text);
        self.restored(selection)
    }

    fn restored(&mut self, selection: Option<Selection>) -> bool {
        let Some(selection) = selection else { return false };
        self.select(selection);
        self.changed();
        true
    }

    /// Lays out again only if something it depends on has changed.
    pub fn set_shape(&mut self, shape: Shape) {
        if self.shape != shape {
            self.shape = shape;
            self.laid_out = false;
        }
    }

    pub fn frame(&mut self, ctx: &TextContext) -> Frame<'_> {
        self.lay_out(ctx);
        if !self.painted {
            self.painted = true;
            let view = self.paragraph.view();
            self.caret = caret_rect(&view, self.selection.caret.offset, self.selection.caret.affinity);
            let selected = self.selection.range();
            self.selection_rects = selection_rects(&view, selected.start, selected.end);
            show_breaks(&mut self.selection_rects, &self.paragraph, &selected, self.shape.break_width);
            let (marked, clause) = self.composition.as_ref().map_or((0..0, 0..0), |c| (c.marked.range.clone(), c.marked.clause.clone()));
            self.marked_rects = selection_rects(&view, marked.start, marked.end);
            self.clause_rects = selection_rects(&view, clause.start, clause.end);
        }
        Frame {
            paragraph: &self.paragraph,
            caret: self.caret,
            selection: &self.selection_rects,
            marked: &self.marked_rects,
            clause: &self.clause_rects,
        }
    }

    /// Where the first line of `range` shows, and how much of it that is: the
    /// caret's place for an empty range.
    pub fn rect(&mut self, ctx: &TextContext, range: Range<usize>) -> (Rect, Range<usize>) {
        let range = self.within(range);
        self.lay_out(ctx);
        let view = self.paragraph.view();
        let caret = caret_rect(&view, range.start, Affinity::Downstream);
        let line = self.paragraph.lines.get(caret.line).copied().unwrap_or_default();
        let shown = range.start..range.end.min(line.text_end as usize).max(range.start);
        let mut rects = selection_rects(&view, shown.start, shown.end).into_iter().filter(|r| r.line as usize == caret.line);
        let Some(first) = rects.next() else {
            return (Rect { x: caret.x, y: caret.y, width: 0.0, height: caret.height, line: caret.line as u32 }, shown);
        };
        let rect = rects.fold(first, |a, b| {
            let x = a.x.min(b.x);
            Rect { x, width: (a.x + a.width).max(b.x + b.width) - x, ..a }
        });
        (rect, shown)
    }

    pub fn offset_at(&mut self, ctx: &TextContext, x: f32, y: f32) -> usize {
        self.lay_out(ctx);
        offset_at(&self.paragraph.view(), x, y).offset
    }

    /// `range` cut to the text and to whole characters.
    pub fn within(&self, range: Range<usize>) -> Range<usize> {
        let end = floor(&self.text, range.end);
        floor(&self.text, range.start).min(end)..end
    }

    /// The UTF-16 offset of a byte.
    pub fn utf16(&self, byte: usize) -> usize {
        utf16(&self.text, byte)
    }

    /// The byte at a UTF-16 offset.
    pub fn byte(&self, utf16: usize) -> usize {
        byte(&self.text, utf16)
    }

    fn lay_out(&mut self, ctx: &TextContext) {
        if self.laid_out && self.paragraph.epoch == ctx.epoch() {
            return;
        }
        let Shape { family, size, weight, line_height, width, .. } = self.shape;
        let styles = [Style { family, size, weight, line_height: Some(line_height), ..Style::default() }];
        // Refused only for a shape that can't be drawn, which leaves it empty.
        let _ = ctx.layout_into(&Input::plain(&self.text, &styles), width, &mut self.paragraph);
        self.laid_out = true;
        self.painted = false;
    }

    fn changed(&mut self) {
        self.revision += 1;
        self.laid_out = false;
    }

    fn select(&mut self, selection: Selection) {
        self.selection = selection;
        self.goal_x = None;
        self.painted = false;
    }

    fn splice(&mut self, range: Range<usize>, inserted: &str) -> Splice {
        self.goal_x = None;
        self.painted = false;
        let splice = Splice::apply(&mut self.text, range, inserted);
        if !splice.changes_nothing() {
            self.changed();
        }
        splice
    }

    fn push(&mut self, splice: Splice, before: Selection, run: Run) {
        self.history.push(Step { splice, before, after: self.selection, run });
    }

    /// What an insertion replaces. A composition elsewhere finishes first.
    fn target(&mut self, replace: Option<Range<usize>>) -> Range<usize> {
        let marked = self.marked().map(|m| m.range.clone());
        match replace.map(|r| self.within(r)) {
            Some(range) => {
                if self.composition.as_ref().is_some_and(|c| !c.splice.touches(&range)) {
                    self.finish();
                }
                range
            }
            None => marked.unwrap_or_else(|| self.selection.range()),
        }
    }

    fn room(&self, target: &Range<usize>, text: &str) -> Result<(), TooLong> {
        if self.text.len() - target.len() + text.len() > self.limit { Err(TooLong) } else { Ok(()) }
    }

    fn before(&self, offset: usize) -> usize {
        GraphemeCursor::new(offset, self.text.len(), true).prev_boundary(&self.text, 0).ok().flatten().unwrap_or(0)
    }

    fn after(&self, offset: usize) -> usize {
        GraphemeCursor::new(offset, self.text.len(), true).next_boundary(&self.text, 0).ok().flatten().unwrap_or(self.text.len())
    }
}

/// The UTF-16 offset of a byte of `text`.
pub fn utf16(text: &str, byte: usize) -> usize {
    text[..floor(text, byte)].encode_utf16().count()
}

/// The byte at a UTF-16 offset of `text`.
pub fn byte(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (at, c) in text.char_indices() {
        units += c.len_utf16();
        if units > utf16 {
            return at;
        }
    }
    text.len()
}

fn floor(text: &str, at: usize) -> usize {
    text.floor_char_boundary(at)
}

/// Every line break as one newline, however it was pasted.
fn lines(text: &str) -> String {
    if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text.to_owned() }
}

fn clusters<'a>(paragraph: &'a Paragraph, line: &Line) -> &'a [Cluster] {
    &paragraph.clusters[line.cluster_start as usize..(line.cluster_start + line.cluster_count) as usize]
}

/// Adds the line breaks in `selected`, at the far side of each line's text.
fn show_breaks(rects: &mut Vec<Rect>, paragraph: &Paragraph, selected: &Range<usize>, width: f32) {
    if selected.is_empty() || width <= 0.0 {
        return;
    }
    rects.retain(|r| r.width > 0.0);
    for (index, line) in paragraph.lines.iter().enumerate() {
        let is_selected = |c: &&Cluster| c.flags & CLUSTER_HARD_BREAK != 0 && selected.contains(&(c.start as usize));
        let Some(end) = clusters(paragraph, line).iter().find(is_selected) else { continue };
        let x = if paragraph.rtl { end.x + end.advance - width } else { end.x };
        rects.push(Rect { x, y: line.y, width, height: line.height, line: index as u32 });
    }
}

use rigging_text::{Affinity, CLUSTER_HARD_BREAK, CLUSTER_RTL, Cluster, Position, TextContext, caret_rect, offset_at};
use unicode_segmentation::UnicodeSegmentation;

use crate::{TextField, clusters};

/// Left, Right and the words go the way they look; the line's ends are those
/// of the line as it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    /// From the first line, to the start of the text.
    Up,
    /// From the last line, to its end.
    Down,
    TextStart,
    TextEnd,
}

fn rtl(cluster: &Cluster) -> bool {
    cluster.flags & CLUSTER_RTL != 0
}

/// A cluster's side as a position: the text it is the edge of.
fn side(cluster: &Cluster, left: bool) -> Position {
    if left != rtl(cluster) {
        Position { offset: cluster.start as usize, affinity: Affinity::Downstream }
    } else {
        Position { offset: (cluster.start + cluster.len) as usize, affinity: Affinity::Upstream }
    }
}

fn downstream(offset: usize) -> Position {
    Position { offset, affinity: Affinity::Downstream }
}

impl TextField {
    pub(crate) fn moved(&mut self, ctx: &TextContext, motion: Motion) -> Position {
        self.lay_out(ctx);
        let at = self.selection.caret;
        match motion {
            Motion::Left => self.step(at, true),
            Motion::Right => self.step(at, false),
            Motion::WordLeft | Motion::WordRight => {
                let rtl = caret_rect(&self.paragraph.view(), at.offset, at.affinity).rtl;
                let back = (motion == Motion::WordLeft) != rtl;
                downstream(if back { self.word_before(at.offset) } else { self.word_after(at.offset) })
            }
            Motion::LineStart => {
                let line = self.line_of(at);
                self.paragraph.lines.get(line).map_or(at, |l| downstream(l.text_start as usize))
            }
            Motion::LineEnd => self.line_end(self.line_of(at)),
            Motion::Up | Motion::Down => self.vertical(at, motion == Motion::Up),
            Motion::TextStart => downstream(0),
            Motion::TextEnd => downstream(self.text.len()),
        }
    }

    /// The left or right side of the selection.
    pub(crate) fn selection_side(&mut self, ctx: &TextContext, left: bool) -> Position {
        self.lay_out(ctx);
        let range = self.selection.range();
        let (start, end) = (downstream(range.start), Position { offset: range.end, affinity: Affinity::Upstream });
        let view = self.paragraph.view();
        let (a, b) = (caret_rect(&view, start.offset, start.affinity), caret_rect(&view, end.offset, end.affinity));
        let start_is_left = if a.line == b.line { a.x <= b.x } else { !self.paragraph.rtl };
        if left == start_is_left { start } else { end }
    }

    fn line_of(&self, at: Position) -> usize {
        caret_rect(&self.paragraph.view(), at.offset, at.affinity).line
    }

    /// The line's characters as they show, without the break that ends it.
    fn shown(&self, line: usize) -> &[Cluster] {
        let Some(l) = self.paragraph.lines.get(line) else { return &[] };
        let mut shown = clusters(&self.paragraph, l);
        while let [rest @ .., last] = shown
            && last.flags & CLUSTER_HARD_BREAK != 0
        {
            shown = rest;
        }
        while let [first, rest @ ..] = shown
            && first.flags & CLUSTER_HARD_BREAK != 0
        {
            shown = rest;
        }
        shown
    }

    /// The caret crosses one character of its line, or goes to the line that
    /// follows on from that side of it.
    fn step(&self, at: Position, left: bool) -> Position {
        let forward = left == self.paragraph.rtl;
        let at = if forward { self.settled(at) } else { at };
        let line = self.line_of(at);
        let shown = self.shown(line);
        let slot = self.slot(shown, at);
        if left && slot > 0 {
            return self.settled(side(&shown[slot - 1], true));
        }
        if !left && slot < shown.len() {
            return self.settled(side(&shown[slot], false));
        }
        let next = if forward { Some(line + 1) } else { line.checked_sub(1) };
        let Some(next) = next.filter(|&n| n < self.paragraph.lines.len()) else { return at };
        let shown = self.shown(next);
        let edge = if left { shown.last().map(|c| side(c, false)) } else { shown.first().map(|c| side(c, true)) };
        self.settled_on(next, edge.unwrap_or_else(|| downstream(self.paragraph.lines[next].text_start as usize)))
    }

    /// How many of `shown` are left of `at`.
    fn slot(&self, shown: &[Cluster], at: Position) -> usize {
        let offset = at.offset as u32;
        let leads = shown.iter().position(|c| c.start == offset).map(|i| i + rtl(&shown[i]) as usize);
        let trails = shown.iter().position(|c| c.start + c.len == offset).map(|i| i + !rtl(&shown[i]) as usize);
        let found = match at.affinity {
            Affinity::Downstream => leads.or(trails),
            Affinity::Upstream => trails.or(leads),
        };
        found.or_else(|| shown.iter().position(|c| c.start < offset && offset < c.start + c.len)).unwrap_or(if self.paragraph.rtl {
            0
        } else {
            shown.len()
        })
    }

    fn vertical(&mut self, at: Position, up: bool) -> Position {
        let caret = caret_rect(&self.paragraph.view(), at.offset, at.affinity);
        let x = *self.goal_x.get_or_insert(caret.x);
        let line = if up { caret.line.checked_sub(1) } else { Some(caret.line + 1) };
        match line.and_then(|l| self.paragraph.lines.get(l).map(|line| (l, line))) {
            Some((index, line)) => self.settled_on(index, offset_at(&self.paragraph.view(), x, line.y + line.height / 2.0)),
            None => downstream(if up { 0 } else { self.text.len() }),
        }
    }

    fn line_end(&self, line: usize) -> Position {
        let Some(l) = self.paragraph.lines.get(line) else { return downstream(self.text.len()) };
        let hard = clusters(&self.paragraph, l).iter().find(|c| c.flags & CLUSTER_HARD_BREAK != 0);
        match hard {
            Some(c) => downstream(c.start as usize),
            None => self.settled_on(line, Position { offset: l.text_end as usize, affinity: Affinity::Upstream }),
        }
    }

    /// Where a line wraps, crossing its last character goes to the next line.
    fn settled(&self, at: Position) -> Position {
        let lines = &self.paragraph.lines;
        let wraps = lines.binary_search_by(|l| (l.text_end as usize).cmp(&at.offset)).is_ok_and(|i| i + 1 < lines.len());
        if wraps { downstream(at.offset) } else { at }
    }

    pub(crate) fn pointed_at(&self, x: f32, y: f32) -> Position {
        let at = offset_at(&self.paragraph.view(), x, y);
        if self.paragraph.lines.is_empty() { at } else { self.settled_on(self.line_of(at), at) }
    }

    /// Kept to `line`: the space a wrapped line ends with has its far side
    /// past the edge, so the caret goes before it.
    fn settled_on(&self, line: usize, at: Position) -> Position {
        let end = self.paragraph.lines[line].text_end as usize;
        if at.offset != end || at.affinity != Affinity::Upstream || line + 1 >= self.paragraph.lines.len() {
            return at;
        }
        if self.text[..end].ends_with(char::is_whitespace) { downstream(self.before(end)) } else { at }
    }

    pub(crate) fn word_before(&self, offset: usize) -> usize {
        let words = self.text[..offset].split_word_bound_indices().rev().skip_while(|(_, w)| blank(w)).take_while(|(_, w)| !blank(w));
        let mut to = 0;
        // Punctuation goes with the word before it.
        for (at, word) in words {
            to = at;
            if let Some(named) = word.rfind(char::is_alphanumeric) {
                to += word[..named].rfind(splits).map_or(0, |i| i + 1);
                break;
            }
        }
        to
    }

    pub(crate) fn word_after(&self, offset: usize) -> usize {
        let words = self.text[offset..].split_word_bound_indices().skip_while(|(_, w)| blank(w)).take_while(|(_, w)| !blank(w));
        let mut to = self.text.len();
        for (at, word) in words {
            to = offset + at + word.len();
            if let Some(named) = word.find(char::is_alphanumeric) {
                to = offset + at + word[named..].find(splits).map_or(word.len(), |i| named + i);
                break;
            }
        }
        to
    }
}

fn blank(word: &str) -> bool {
    word.chars().all(char::is_whitespace)
}

/// Unicode has `file.rs` as one word; the caret stops in it.
fn splits(c: char) -> bool {
    c.is_ascii_punctuation() && c != '_'
}

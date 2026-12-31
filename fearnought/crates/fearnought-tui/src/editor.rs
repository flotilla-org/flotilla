use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

use crate::cells::{byte_at, caret, rows, Wrap};

/// The most text kept for undoing, over all steps.
const UNDO_BYTES: usize = 16 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Typing,
    Erasing,
    Alone,
}

/// A field of several lines, edited as shells and terminals edit one.
#[derive(Debug, Default)]
pub struct Editor {
    text: String,
    cursor: usize,
    /// The column Up and Down keep to.
    goal: Option<usize>,
    undo: Vec<(String, usize)>,
    last: Option<Step>,
    killed: String,
    /// The rows for the width last asked about; None once the text changes.
    laid: Option<(usize, Vec<Range<usize>>)>,
}

impl Editor {
    pub fn with(text: &str) -> Editor {
        Editor { cursor: text.len(), text: text.to_owned(), ..Editor::default() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Replaces everything, as a step that can be undone.
    pub fn set(&mut self, text: &str) {
        self.replace(0..self.text.len(), text, Step::Alone);
    }

    pub fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text: String = text.chars().filter(|&c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
        self.replace(self.cursor..self.cursor, &text, Step::Alone);
    }

    pub fn newline(&mut self) {
        self.replace(self.cursor..self.cursor, "\n", Step::Alone);
    }

    pub fn replace_range(&mut self, range: Range<usize>, text: &str) {
        self.replace(range, text, Step::Alone);
    }

    fn replace(&mut self, range: Range<usize>, text: &str, step: Step) {
        if range.is_empty() && text.is_empty() {
            return;
        }
        if step == Step::Alone || self.last != Some(step) {
            self.undo.push((self.text.clone(), self.cursor));
            let mut held: usize = self.undo.iter().map(|(text, _)| text.len()).sum();
            while held > UNDO_BYTES && self.undo.len() > 1 {
                held -= self.undo.remove(0).0.len();
            }
        }
        self.last = Some(step);
        self.cursor = range.start + text.len();
        self.text.replace_range(range, text);
        (self.goal, self.laid) = (None, None);
    }

    pub fn rows(&mut self, width: usize) -> &[Range<usize>] {
        if self.laid.as_ref().is_none_or(|(at, _)| *at != width) {
            self.laid = Some((width, rows(&self.text, width, Wrap::Words)));
        }
        self.laid()
    }

    /// The rows as last laid out.
    pub fn laid(&self) -> &[Range<usize>] {
        self.laid.as_ref().map_or(&[], |(_, rows)| rows)
    }

    /// The cursor's row and column, at the width last laid out for.
    pub fn caret(&self) -> (usize, usize) {
        caret(&self.text, self.laid(), self.cursor)
    }

    fn go(&mut self, to: usize) {
        (self.cursor, self.goal, self.last) = (to, None, None);
    }

    fn vertical(&mut self, down: bool) {
        self.rows(self.laid.as_ref().map_or(80, |(width, _)| *width));
        let (row, column) = self.caret();
        let goal = self.goal.unwrap_or(column);
        let to = if down { row + 1 } else { row.wrapping_sub(1) };
        let byte = match self.laid().get(to) {
            Some(range) => {
                let byte = byte_at(&self.text, range, goal);
                // Where a row wraps, its end is the next one's start.
                let wraps = self.laid().get(to + 1).is_some_and(|next| next.start == byte);
                if wraps && byte > range.start {
                    self.boundary_before(byte)
                } else {
                    byte
                }
            }
            None if down => self.text.len(),
            None => 0,
        };
        self.go(byte);
        self.goal = Some(goal);
    }

    fn boundary_before(&self, byte: usize) -> usize {
        GraphemeCursor::new(byte, self.text.len(), true).prev_boundary(&self.text, 0).ok().flatten().unwrap_or(0)
    }

    fn before(&self) -> usize {
        self.boundary_before(self.cursor)
    }

    fn after(&self) -> usize {
        GraphemeCursor::new(self.cursor, self.text.len(), true).next_boundary(&self.text, 0).ok().flatten().unwrap_or(self.text.len())
    }

    fn word_before(&self) -> usize {
        self.text[..self.cursor].unicode_word_indices().next_back().map_or(0, |(at, _)| at)
    }

    fn word_after(&self) -> usize {
        self.text[self.cursor..].unicode_word_indices().next().map_or(self.text.len(), |(at, word)| self.cursor + at + word.len())
    }

    fn line(&self) -> Range<usize> {
        let start = self.text[..self.cursor].rfind('\n').map_or(0, |at| at + 1);
        let end = self.text[self.cursor..].find('\n').map_or(self.text.len(), |at| self.cursor + at);
        start..end
    }

    fn kill(&mut self, range: Range<usize>) {
        if !range.is_empty() {
            self.killed = self.text[range.clone()].to_owned();
            self.replace(range, "", Step::Alone);
        }
    }

    /// Whether the key was the field's.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let (cursor, line) = (self.cursor, self.line());
        match key.code {
            KeyCode::Left if control || alt => self.go(self.word_before()),
            KeyCode::Right if control || alt => self.go(self.word_after()),
            KeyCode::Left => self.go(self.before()),
            KeyCode::Right => self.go(self.after()),
            KeyCode::Up => self.vertical(false),
            KeyCode::Down => self.vertical(true),
            KeyCode::Home => self.go(line.start),
            KeyCode::End => self.go(line.end),
            KeyCode::Backspace if control || alt => self.kill(self.word_before()..cursor),
            KeyCode::Backspace => self.replace(self.before()..cursor, "", Step::Erasing),
            KeyCode::Delete if control || alt => self.kill(cursor..self.word_after()),
            KeyCode::Delete => self.replace(cursor..self.after(), "", Step::Erasing),
            // AltGr comes as both, with the character it makes.
            KeyCode::Char(c) if control == alt => {
                self.replace(cursor..cursor, c.encode_utf8(&mut [0; 4]), Step::Typing);
            }
            KeyCode::Char('a') if control => self.go(line.start),
            KeyCode::Char('e') if control => self.go(line.end),
            KeyCode::Char('w') if control => self.kill(self.word_before()..cursor),
            KeyCode::Char('u') if control => self.kill(line.start..cursor),
            KeyCode::Char('k') if control => self.kill(cursor..if cursor == line.end { self.after() } else { line.end }),
            KeyCode::Char('y') if control => self.replace(cursor..cursor, &self.killed.clone(), Step::Alone),
            KeyCode::Char('z') if control => {
                if let Some((text, cursor)) = self.undo.pop() {
                    (self.text, self.laid) = (text, None);
                    self.go(cursor);
                }
            }
            KeyCode::Char('b') if alt => self.go(self.word_before()),
            KeyCode::Char('f') if alt => self.go(self.word_after()),
            KeyCode::Char('d') if alt => self.kill(cursor..self.word_after()),
            _ => return false,
        }
        true
    }
}

use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

use crate::cells::{byte_at, caret, rows, Wrap};

/// A field of several lines, edited as shells and terminals edit one.
#[derive(Debug, Default)]
pub struct Editor {
    text: String,
    cursor: usize,
    /// The column Up and Down keep to.
    goal: Option<usize>,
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

    /// Replaces everything.
    pub fn set(&mut self, text: &str) {
        self.replace(0..self.text.len(), text);
    }

    pub fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text: String = text.chars().filter(|&c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
        self.replace(self.cursor..self.cursor, &text);
    }

    pub fn newline(&mut self) {
        self.replace(self.cursor..self.cursor, "\n");
    }

    pub fn replace_range(&mut self, range: Range<usize>, text: &str) {
        self.replace(range, text);
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        if range.is_empty() && text.is_empty() {
            return;
        }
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
        (self.cursor, self.goal) = (to, None);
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
            KeyCode::Backspace if control || alt => self.replace(self.word_before()..cursor, ""),
            KeyCode::Backspace => self.replace(self.before()..cursor, ""),
            KeyCode::Delete if control || alt => self.replace(cursor..self.word_after(), ""),
            KeyCode::Delete => self.replace(cursor..self.after(), ""),
            // AltGr comes as both, with the character it makes.
            KeyCode::Char(c) if control == alt => {
                self.replace(cursor..cursor, c.encode_utf8(&mut [0; 4]));
            }
            KeyCode::Char('a') if control => self.go(line.start),
            KeyCode::Char('e') if control => self.go(line.end),
            KeyCode::Char('w') if control => self.replace(self.word_before()..cursor, ""),
            KeyCode::Char('u') if control => self.replace(line.start..cursor, ""),
            KeyCode::Char('k') if control => self.replace(cursor..if cursor == line.end { self.after() } else { line.end }, ""),
            _ => return false,
        }
        true
    }
}

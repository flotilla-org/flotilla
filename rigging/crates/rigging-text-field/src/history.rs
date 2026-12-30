use std::{collections::VecDeque, mem};

use unicode_segmentation::UnicodeSegmentation;

use crate::{Selection, splice::Splice};

/// The most text its steps hold, past which the oldest go.
const HELD_BYTES: usize = 4 << 20;
const STEPS: usize = 4096;

/// What a step may join with the one before it to make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Run {
    /// A step of its own.
    Alone,
    Typing,
    ErasingBack,
    ErasingForward,
}

#[derive(Clone, Debug)]
pub(crate) struct Step {
    pub splice: Splice,
    pub before: Selection,
    pub after: Selection,
    pub run: Run,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct History {
    done: VecDeque<Step>,
    undone: Vec<Step>,
    bytes: usize,
    /// Nothing but the last step's run has happened since it.
    open: bool,
}

impl History {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// What comes next starts a step of its own.
    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn can_undo(&self) -> bool {
        !self.done.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }

    pub fn push(&mut self, step: Step) {
        if step.splice.changes_nothing() {
            return;
        }
        self.bytes += step.splice.bytes();
        self.bytes -= mem::take(&mut self.undone).iter().map(|s| s.splice.bytes()).sum::<usize>();
        let open = mem::replace(&mut self.open, step.run != Run::Alone);
        match self.done.back_mut() {
            Some(last) if open && last.run == step.run && joins(&last.splice, &step) => {
                self.bytes -= last.splice.bytes() + step.splice.bytes();
                last.splice.then(step.splice);
                last.after = step.after;
                self.bytes += last.splice.bytes();
            }
            _ => self.done.push_back(step),
        }
        while self.done.len() > 1 && (self.bytes > HELD_BYTES || self.done.len() > STEPS) {
            self.bytes -= self.done.pop_front().map_or(0, |s| s.splice.bytes());
        }
    }

    pub fn undo(&mut self, text: &mut String) -> Option<Selection> {
        let step = self.done.pop_back()?;
        step.splice.undo(text);
        let before = step.before;
        self.undone.push(step);
        self.open = false;
        Some(before)
    }

    pub fn redo(&mut self, text: &mut String) -> Option<Selection> {
        let step = self.undone.pop()?;
        step.splice.redo(text);
        let after = step.after;
        self.done.push_back(step);
        self.open = false;
        Some(after)
    }
}

/// Typing goes on until a new word or line, so an undo takes back a word, not
/// a paragraph; erasing goes on while it keeps to one place.
fn joins(last: &Splice, step: &Step) -> bool {
    let (next, end) = (&step.splice, last.at + last.inserted.len());
    match step.run {
        Run::Alone => false,
        Run::Typing => {
            let new_word = last.inserted.ends_with(char::is_whitespace) && !next.inserted.starts_with(char::is_whitespace);
            let one = next.inserted.graphemes(true).nth(1).is_none();
            next.at == end && next.removed.is_empty() && one && !new_word && !next.inserted.contains('\n')
        }
        Run::ErasingBack => next.at + next.removed.len() == last.at,
        Run::ErasingForward => next.at == last.at,
    }
}

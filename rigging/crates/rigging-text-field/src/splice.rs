use std::ops::Range;

/// One replacement: `removed` at byte `at` became `inserted`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Splice {
    pub at: usize,
    pub removed: String,
    pub inserted: String,
}

impl Splice {
    pub fn apply(text: &mut String, range: Range<usize>, inserted: &str) -> Self {
        let removed = text[range.clone()].to_owned();
        text.replace_range(range.clone(), inserted);
        Self { at: range.start, removed, inserted: inserted.to_owned() }
    }

    pub fn undo(&self, text: &mut String) {
        text.replace_range(self.at..self.at + self.inserted.len(), &self.removed);
    }

    pub fn redo(&self, text: &mut String) {
        text.replace_range(self.at..self.at + self.removed.len(), &self.inserted);
    }

    pub fn changes_nothing(&self) -> bool {
        self.removed == self.inserted
    }

    pub fn bytes(&self) -> usize {
        self.removed.len() + self.inserted.len()
    }

    /// Whether `range`, of the text after this, meets what this inserted.
    pub fn touches(&self, range: &Range<usize>) -> bool {
        range.start <= self.at + self.inserted.len() && self.at <= range.end
    }

    /// This and then `next`, which touches it, as one.
    pub fn then(&mut self, next: Self) {
        let (start, end) = (self.at, self.at + self.inserted.len());
        let (next_start, next_end) = (next.at, next.at + next.removed.len());
        debug_assert!(self.touches(&(next_start..next_end)));
        if next_end > end {
            self.removed.push_str(&next.removed[end.max(next_start) - next_start..]);
        }
        if next_start < start {
            self.removed.insert_str(0, &next.removed[..start - next_start]);
        }
        self.inserted.replace_range(next_start.max(start) - start..next_end.min(end) - start, &next.inserted);
        self.at = start.min(next_start);
    }
}

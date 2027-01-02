//! The rows of a kind's log table, packed: a few numbers each, and every text among them once.

use std::cell::OnceCell;

use flotilla_schema::Timestamp;
use rigging_alloc::held::HeapBytes;
use rigging_condition::Value as Cell;

/// A text of some [`Words`]: its place among them. 0 is none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, HeapBytes)]
pub(crate) struct Word(u32);

impl Word {
    pub(crate) fn is_none(self) -> bool {
        self.0 == 0
    }
}

/// Texts one after another, each where the one before it ends.
#[derive(Debug, HeapBytes)]
pub(crate) struct Words {
    text: String,
    ends: Vec<u32>,
}

impl Default for Words {
    fn default() -> Self {
        Self { text: String::new(), ends: vec![0] }
    }
}

impl Words {
    pub(crate) fn add(&mut self, text: &str) -> Word {
        self.text.push_str(text);
        let word = Word(self.ends.len() as u32);
        self.ends.push(u32::try_from(self.text.len()).expect("the texts of a page of rows"));
        word
    }

    pub(crate) fn get(&self, word: Word) -> Option<&str> {
        let at = word.0 as usize;
        (at > 0).then(|| &self.text[self.ends[at - 1] as usize..self.ends[at] as usize])
    }
}

/// The columns a log table has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, HeapBytes)]
pub(crate) enum Column {
    Home,
    Sequence,
    Name,
    Cause,
    Edge,
    From,
    To,
    At,
    By,
    /// One this reader has no value for.
    Other,
}

impl Column {
    pub(crate) fn named(name: &str) -> Self {
        match name {
            "home" => Self::Home,
            "sequence" => Self::Sequence,
            "name" => Self::Name,
            "cause" => Self::Cause,
            "edge" => Self::Edge,
            "from" => Self::From,
            "to" => Self::To,
            "at" => Self::At,
            "by" => Self::By,
            _ => Self::Other,
        }
    }
}

/// One entry's row.
#[derive(Debug, Clone, Copy, Default, HeapBytes)]
pub(crate) struct Packed {
    pub(crate) sequence: u64,
    /// None for the key of an entry that is gone, which has no other value either.
    pub(crate) at: Option<Timestamp>,
    pub(crate) home: Word,
    pub(crate) name: Word,
    pub(crate) cause: Word,
    pub(crate) edge: Word,
    pub(crate) from: Word,
    pub(crate) to: Word,
    pub(crate) by: Word,
}

impl Packed {
    fn words(&mut self) -> [&mut Word; 7] {
        let Self { home, name, cause, edge, from, to, by, .. } = self;
        [home, name, cause, edge, from, to, by]
    }
}

/// One value of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogCell<'a> {
    Null,
    Int(i64),
    Text(&'a str),
}

/// Rows of a kind's log table.
#[derive(Debug, Default, HeapBytes)]
pub struct LogRows {
    /// The table's columns, its key's first.
    columns: Vec<Column>,
    words: Words,
    rows: Vec<Packed>,
}

/// One of some [`LogRows`].
#[derive(Clone, Copy)]
pub struct LogRow<'a> {
    rows: &'a LogRows,
    row: &'a Packed,
}

impl LogRows {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Row `at`, which there is.
    pub fn row(&self, at: usize) -> LogRow<'_> {
        LogRow { rows: self, row: &self.rows[at] }
    }

    pub fn iter(&self) -> impl Iterator<Item = LogRow<'_>> {
        (0..self.len()).map(|at| self.row(at))
    }
}

impl<'a> LogRow<'a> {
    /// Its value of the table's column `at`, counted from the key's first.
    pub fn cell(&self, at: usize) -> LogCell<'a> {
        cell(&self.rows.words, self.row, self.rows.columns[at])
    }
}

fn cell<'a>(words: &'a Words, row: &Packed, column: Column) -> LogCell<'a> {
    match word(row, column) {
        Some(word) => words.get(word).map_or(LogCell::Null, LogCell::Text),
        None => match column {
            Column::Sequence => LogCell::Int(i64::try_from(row.sequence).unwrap_or(i64::MAX)),
            Column::At => row.at.map_or(LogCell::Null, |at| LogCell::Int(at.micros())),
            _ => LogCell::Null,
        },
    }
}

/// The text `row` has in `column`, where the column holds texts.
fn word(row: &Packed, column: Column) -> Option<Word> {
    match column {
        Column::Home => Some(row.home),
        Column::Name => Some(row.name),
        Column::Cause => Some(row.cause),
        Column::Edge => Some(row.edge),
        Column::From => Some(row.from),
        Column::To => Some(row.to),
        Column::By => Some(row.by),
        Column::Sequence | Column::At | Column::Other => None,
    }
}

/// [`LogRows`] being read.
#[derive(Default)]
pub(crate) struct Writing {
    pub(crate) words: Words,
    pub(crate) rows: Vec<Packed>,
    /// Each word as a condition compares it, once one has.
    operands: Vec<OnceCell<Cell>>,
}

impl Writing {
    /// Makes room for the operands of the words there are.
    pub(crate) fn compared(&mut self) {
        self.operands.resize_with(self.words.ends.len(), OnceCell::new);
    }

    /// What a condition compares `row`'s text in `column` as, a column that holds texts, after
    /// [`Self::compared`].
    pub(crate) fn operand(&self, row: &Packed, column: Column) -> Option<&Cell> {
        let word = word(row, column)?;
        let text = self.words.get(word)?;
        Some(self.operands[word.0 as usize].get_or_init(|| Cell::String(text.to_owned())))
    }

    /// The rows read, of a table of `columns`, with the texts they have and no others.
    pub(crate) fn finish(mut self, columns: &[Column]) -> LogRows {
        let mut moved = vec![Word::default(); self.words.ends.len()];
        let mut words = Words::default();
        for word in self.rows.iter_mut().flat_map(Packed::words) {
            let to = &mut moved[word.0 as usize];
            if let (true, Some(text)) = (to.is_none(), self.words.get(*word)) {
                *to = words.add(text);
            }
            *word = *to;
        }
        words.text.shrink_to_fit();
        words.ends.shrink_to_fit();
        self.rows.shrink_to_fit();
        LogRows { columns: columns.to_vec(), words, rows: self.rows }
    }
}

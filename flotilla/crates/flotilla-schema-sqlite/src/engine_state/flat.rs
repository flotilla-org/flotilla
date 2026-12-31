//! A record packed into one run of bytes: how the state in memory holds it.
//!
//! In order, its numbers little-endian:
//!
//! - how many tables the kind has (`u16`), how many runs follow (`u16`), and how many cells (`u32`);
//! - per run of rows of one table and shape: the table, its key's and its values' columns (`u16` each)
//!   and how many rows (`u32`);
//! - a tag byte per cell;
//! - eight bytes per cell: an integer, a code's ([`Code::tag`]), or where its bytes start and how many there are (`u32` each);
//! - the bytes of every text, blob, reference and document hash.
//!
//! Cells are in order: table by table, row by row, each row's key and then its values. A table with
//! no rows has no run. The tags say what each cell is, so a record is read without its descriptor. A
//! code column's text is packed as the integer it is ([`CodeColumns`]), whether or not this build
//! declares it; text there that is no code stays text.
//! Why the record is as it is comes first, as two tables of its own ([`WHY`], [`ITEMS`]).

use std::{collections::BTreeSet, iter};

use flotilla_schema::{
    engine::Why, read::RowCells, By, Cell, ChangeItem, Code, ColumnType, Hash, KindCode, RecordName as Named, Row, Rows, TableSet,
    Timestamp, Value,
};

const HEADER: usize = 8;
const RUN: usize = 10;
const CELL: usize = 8;

/// The change that last wrote the record: who and when.
const WHY: usize = 0;
/// The records that change was made from: each one, and its revision.
const ITEMS: usize = 1;
/// Who asked for the change that created it, where someone did.
const MADE: usize = 2;
/// The kind's own first table.
const OWN: usize = 3;

/// How a cell is packed: a tag byte, eight bytes, and the bytes beside them it needs.
pub(crate) trait PackedCell {
    fn tag(&self) -> u8;
    fn len(&self) -> usize;
    fn write(&self, into: &mut Vec<u8>);
}

impl PackedCell for Cell<'_> {
    fn tag(&self) -> u8 {
        match self {
            Cell::Null => 0,
            Cell::Int(_) => 1,
            Cell::Text(_) => 2,
            Cell::Blob(_) => 3,
            Cell::Str(_) => 4,
            Cell::Ref(_) => 5,
            Cell::Object(_) => 6,
            Cell::Code(_) => 7,
        }
    }

    /// How many bytes it takes beside its eight.
    fn len(&self) -> usize {
        match self {
            Cell::Null | Cell::Int(_) | Cell::Code(_) => 0,
            Cell::Text(text) | Cell::Str(text) => text.len(),
            Cell::Blob(bytes) => bytes.len(),
            Cell::Ref(named) => 1 + named.kind.as_str().len() + 4 + named.name.len() + named.home.len(),
            Cell::Object(hash) => hash.0.len(),
        }
    }

    fn write(&self, into: &mut Vec<u8>) {
        match self {
            Cell::Null | Cell::Int(_) | Cell::Code(_) => {}
            Cell::Text(text) | Cell::Str(text) => into.extend_from_slice(text.as_bytes()),
            Cell::Blob(bytes) => into.extend_from_slice(bytes),
            Cell::Ref(named) => {
                let kind = named.kind.as_str();
                into.push(kind.len() as u8);
                into.extend_from_slice(kind.as_bytes());
                into.extend_from_slice(&size(named.name.len()).to_le_bytes());
                into.extend_from_slice(named.name.as_bytes());
                into.extend_from_slice(named.home.as_bytes());
            }
            Cell::Object(hash) => into.extend_from_slice(&hash.0),
        }
    }
}

/// A length or count within one record. Its log entries are far smaller than this holds.
fn size(len: usize) -> u32 {
    u32::try_from(len).expect("a record is under 4 GiB")
}

/// A table's number or a count of columns, which a kind's descriptor keeps small.
fn narrow(count: usize) -> u16 {
    u16::try_from(count).expect("a kind has under 65,536 tables and columns")
}

fn u16_at(bytes: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes(bytes[at..at + 2].try_into().expect("two bytes")))
}

fn u32_at(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes")) as usize
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).expect("packed from text")
}

/// The kind whose code is `bytes`, which were packed from one.
pub(crate) fn kind_code(bytes: &[u8]) -> KindCode {
    KindCode(Code::parse(text(bytes)).expect("packed from a code"))
}

/// Why a record is as it is, borrowed from a change or a [`Why`].
#[derive(Clone, Copy)]
pub(crate) struct Reason<'a> {
    pub writer: &'a str,
    pub at: Timestamp,
    pub items: &'a [ChangeItem],
    pub by: &'a By,
}

impl<'a> From<&'a Why> for Reason<'a> {
    fn from(why: &'a Why) -> Reason<'a> {
        Reason { writer: &why.writer, at: why.at, items: &why.items, by: &why.by }
    }
}

/// Which columns of a kind's tables hold codes: per table, by place in the row, its key first.
#[derive(Debug, Clone, Default)]
pub(crate) struct CodeColumns(Vec<Box<[bool]>>);

impl CodeColumns {
    pub(crate) fn of(set: &TableSet) -> CodeColumns {
        let coded = |table: &flotilla_schema::Table| {
            table.key.iter().chain(&table.columns).map(|column| matches!(column.ty, ColumnType::Code(_))).collect()
        };
        CodeColumns(set.tables.iter().map(coded).collect())
    }

    /// `value` of column `at` of `table`, as it is packed.
    fn cell<'v>(&self, table: usize, at: usize, value: &'v Value) -> Cell<'v> {
        match value {
            Value::Text(text) if self.0.get(table).is_some_and(|columns| columns.get(at) == Some(&true)) => {
                Code::parse(text).map_or(Cell::Text(text), |code| Cell::Code(code.tag()))
            }
            value => value.into(),
        }
    }
}

/// Rows of one table and shape that follow one another.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Shape {
    table: usize,
    key: usize,
    values: usize,
}

#[derive(Clone, Copy)]
struct Run {
    shape: Shape,
    rows: usize,
    /// Its first row's first cell.
    first: usize,
}

/// `by` as it is packed: no cell for nobody.
fn by_cell(by: &By) -> Option<Cell<'_>> {
    match by {
        By::Nobody => None,
        By::NotKnown => Some(Cell::Null),
        By::Known(address) => Some(Cell::Text(address)),
    }
}

fn by_of(cell: Option<Cell<'_>>) -> By {
    match cell {
        None => By::Nobody,
        Some(Cell::Text(address)) => By::Known(address.into()),
        Some(_) => By::NotKnown,
    }
}

/// Hands `each` every row to pack, in order: its shape, and its cells.
fn each_row<'v>(
    why: Option<Reason<'v>>,
    made: &'v By,
    rows: &'v Rows,
    codes: &CodeColumns,
    each: &mut dyn FnMut(Shape, &mut dyn Iterator<Item = Cell<'v>>),
) {
    if let Some(why) = why {
        let by = by_cell(why.by);
        let head = [Cell::Text(why.writer), Cell::Int(why.at.micros())].into_iter().chain(by);
        each(Shape { table: WHY, key: 0, values: 2 + usize::from(by.is_some()) }, &mut { head });
        for item in why.items {
            let revision = item.revision.as_deref().map_or(Cell::Null, Cell::Text);
            each(Shape { table: ITEMS, key: 0, values: 2 }, &mut [Cell::Ref((&item.record).into()), revision].into_iter());
        }
    }
    if let Some(made) = by_cell(made) {
        each(Shape { table: MADE, key: 0, values: 1 }, &mut [made].into_iter());
    }
    for (table, rows) in rows.tables.iter().enumerate() {
        for Row { key, values } in rows {
            let shape = Shape { table: OWN + table, key: key.len(), values: values.len() };
            each(shape, &mut key.iter().chain(values).enumerate().map(|(at, value)| codes.cell(table, at, value)));
        }
    }
}

/// A packed record: its rows, and why they are as they are.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Flat(Box<[u8]>);

impl Flat {
    /// `rows`, whose documents are left out and whose `codes` are its kind's, and `why`.
    pub(crate) fn pack(why: Option<Reason<'_>>, made: &By, rows: &Rows, codes: &CodeColumns) -> Flat {
        let mut runs: Vec<(Shape, usize)> = Vec::new();
        let (mut cells, mut bytes) = (0, 0);
        each_row(why, made, rows, codes, &mut |shape, row| {
            match runs.last_mut().filter(|(last, _)| *last == shape) {
                Some((_, rows)) => *rows += 1,
                None => runs.push((shape, 1)),
            }
            cells += shape.key + shape.values;
            bytes += row.map(|cell| cell.len()).sum::<usize>();
        });
        let mut packed = Vec::with_capacity(HEADER + runs.len() * RUN + cells * (1 + CELL) + bytes);
        packed.extend_from_slice(&narrow(rows.tables.len()).to_le_bytes());
        packed.extend_from_slice(&narrow(runs.len()).to_le_bytes());
        packed.extend_from_slice(&size(cells).to_le_bytes());
        for (shape, rows) in runs {
            for count in [shape.table, shape.key, shape.values] {
                packed.extend_from_slice(&narrow(count).to_le_bytes());
            }
            packed.extend_from_slice(&size(rows).to_le_bytes());
        }
        let tags = packed.len();
        let eights = tags + cells;
        let start = eights + cells * CELL;
        packed.resize(start, 0);
        let mut at = 0;
        each_row(why, made, rows, codes, &mut |_, row| {
            for cell in row {
                packed[tags + at] = cell.tag();
                let eight = match cell {
                    Cell::Null => 0,
                    Cell::Int(value) => value as u64,
                    Cell::Code(tag) => tag,
                    _ => u64::from(size(packed.len() - start)) | u64::from(size(cell.len())) << 32,
                };
                packed[eights + at * CELL..][..CELL].copy_from_slice(&eight.to_le_bytes());
                cell.write(&mut packed);
                at += 1;
            }
        });
        Flat(packed.into_boxed_slice())
    }

    /// How many bytes it takes.
    pub(crate) fn bytes(&self) -> usize {
        self.0.len()
    }

    /// `why` alone.
    pub(crate) fn reason(why: Reason<'_>) -> Flat {
        Flat::pack(Some(why), &By::Nobody, &Rows::default(), &CodeColumns::default())
    }

    fn runs(&self) -> impl Iterator<Item = Run> + '_ {
        let mut first = 0;
        self.0[HEADER..HEADER + u16_at(&self.0, 2) * RUN].as_chunks::<RUN>().0.iter().map(move |run| {
            let shape = Shape { table: u16_at(run, 0), key: u16_at(run, 2), values: u16_at(run, 4) };
            let run = Run { shape, rows: u32_at(run, 6), first };
            first += run.rows * (shape.key + shape.values);
            run
        })
    }

    fn cell(&self, at: usize) -> Cell<'_> {
        let tags = HEADER + u16_at(&self.0, 2) * RUN;
        let cells = u32_at(&self.0, 4);
        let eight = tags + cells + at * CELL;
        let bytes = || {
            let start = tags + cells * (1 + CELL) + u32_at(&self.0, eight);
            &self.0[start..start + u32_at(&self.0, eight + 4)]
        };
        match self.0[tags + at] {
            0 => Cell::Null,
            1 => Cell::Int(i64::from_le_bytes(self.0[eight..eight + CELL].try_into().expect("eight bytes"))),
            2 => Cell::Text(text(bytes())),
            3 => Cell::Blob(bytes()),
            4 => Cell::Str(text(bytes())),
            5 => {
                let (kind, rest) = bytes()[1..].split_at(usize::from(bytes()[0]));
                let (name, home) = rest[4..].split_at(u32_at(rest, 0));
                Cell::Ref(Named { kind: kind_code(kind), name: text(name), home: text(home) })
            }
            6 => Cell::Object(Hash(bytes().try_into().expect("a hash's bytes"))),
            7 => Cell::Code(u64::from_le_bytes(self.0[eight..eight + CELL].try_into().expect("eight bytes"))),
            tag => unreachable!("no cell is packed with tag {tag}"),
        }
    }

    fn rows_of(&self, table: usize) -> impl Iterator<Item = FlatRow<'_>> {
        self.runs().filter(move |run| run.shape.table == table).flat_map(|run| self.run(run))
    }

    fn run(&self, Run { shape: Shape { key, values, .. }, rows, first }: Run) -> impl Iterator<Item = FlatRow<'_>> {
        (0..rows).map(move |row| FlatRow { flat: self, first: first + row * (key + values), key, values })
    }

    /// The rows of the kind's table `table`.
    pub(crate) fn rows(&self, table: usize) -> impl Iterator<Item = FlatRow<'_>> {
        self.rows_of(OWN + table)
    }

    /// Every cell of the kind's tables.
    fn cells(&self) -> impl Iterator<Item = Cell<'_>> {
        let own = self.runs().find(|run| run.shape.table >= OWN).map_or(u32_at(&self.0, 4), |run| run.first);
        (own..u32_at(&self.0, 4)).map(|at| self.cell(at))
    }

    /// The records its rows name.
    pub(crate) fn references(&self) -> impl Iterator<Item = Named<'_>> {
        self.cells().filter_map(|cell| match cell {
            Cell::Ref(named) => Some(named),
            _ => None,
        })
    }

    /// The documents its rows name.
    pub(crate) fn documents(&self, into: &mut BTreeSet<Hash>) {
        into.extend(self.cells().filter_map(|cell| match cell {
            Cell::Object(hash) => Some(hash),
            _ => None,
        }));
    }

    /// The rows as they were packed.
    pub(crate) fn open(&self) -> Rows {
        let mut rows = Rows::with_tables(u16_at(&self.0, 0));
        for run in self.runs().filter(|run| run.shape.table >= OWN) {
            rows.tables[run.shape.table - OWN].extend(self.run(run).map(FlatRow::open));
        }
        rows
    }

    pub(crate) fn why(&self) -> Option<Why> {
        let head = self.rows_of(WHY).next()?;
        let (Some(Cell::Text(writer)), Some(Cell::Int(at))) = (head.value(0), head.value(1)) else { return None };
        let items = self.rows_of(ITEMS).filter_map(|item| {
            let Some(Cell::Ref(record)) = item.value(0) else { return None };
            let revision = match item.value(1) {
                Some(Cell::Text(revision)) => Some(revision.to_owned()),
                _ => None,
            };
            Some(ChangeItem { record: record.identity(), revision })
        });
        Some(Why { writer: writer.to_owned(), at: Timestamp(at), items: items.collect(), by: by_of(head.value(2)) })
    }

    /// Who asked for the change that created the record.
    pub(crate) fn made_by(&self) -> By {
        by_of(self.rows_of(MADE).next().and_then(|row| row.value(0)))
    }

    /// The records the change that last wrote it was made from.
    pub(crate) fn items(&self) -> impl Iterator<Item = Named<'_>> {
        self.rows_of(ITEMS).filter_map(|item| match item.value(0) {
            Some(Cell::Ref(record)) => Some(record),
            _ => None,
        })
    }

    /// Why the record is as it is, without its rows.
    pub(crate) fn reason_alone(&self) -> Flat {
        Flat::pack(self.why().as_ref().map(Reason::from), &By::Nobody, &Rows::default(), &CodeColumns::default())
    }
}

/// One row of a packed record.
#[derive(Clone, Copy)]
pub struct FlatRow<'a> {
    flat: &'a Flat,
    first: usize,
    key: usize,
    values: usize,
}

impl<'a> FlatRow<'a> {
    pub(crate) fn key(&self, at: usize) -> Option<Cell<'a>> {
        (at < self.key).then(|| self.flat.cell(self.first + at))
    }

    pub(crate) fn value(&self, at: usize) -> Option<Cell<'a>> {
        (at < self.values).then(|| self.flat.cell(self.first + self.key + at))
    }

    pub(crate) fn keys(self) -> impl Iterator<Item = Cell<'a>> {
        (0..self.key).map(move |at| self.flat.cell(self.first + at))
    }

    pub(crate) fn values(self) -> impl Iterator<Item = Cell<'a>> {
        (0..self.values).map(move |at| self.flat.cell(self.first + self.key + at))
    }

    /// Whether its key is `key`.
    pub(crate) fn is(&self, key: &[Value]) -> bool {
        self.key == key.len() && self.under(key)
    }

    /// Whether its key begins with `parent`.
    pub(crate) fn under(&self, parent: &[Value]) -> bool {
        self.key >= parent.len() && iter::zip(self.keys(), parent).all(|(cell, value)| cell == *value)
    }

    fn open(self) -> Row {
        Row { key: self.keys().map(Value::from).collect(), values: self.values().map(Value::from).collect() }
    }
}

impl<'a> RowCells<'a> for FlatRow<'a> {
    fn key_len(&self) -> usize {
        self.key
    }

    fn key(&self, at: usize) -> Option<Cell<'a>> {
        FlatRow::key(self, at)
    }

    fn value(&self, at: usize) -> Option<Cell<'a>> {
        FlatRow::value(self, at)
    }
}

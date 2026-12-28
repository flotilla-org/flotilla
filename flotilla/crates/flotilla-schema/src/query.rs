//! Backend-neutral index queries: what a generated query constructor returns.
//!
//! `#[store(index(name = "open_by_inbox", eq(inbox), ...))]` generates
//! `Message::open_by_inbox(inbox: &Ref<Inbox>) -> IndexQuery<'_, Message>`. The query names its kind
//! and index and borrows its `eq` arguments (strings and identities, not local ids), so making one
//! allocates nothing and any backend can run it; the sqlite runtime pages it by keyset. A kind's
//! spec declares the indexes of the kind its holder stores (`MessageSpec::open_by_inbox`), so the
//! query's type is the declaring type and the kind is named by its code.
//!
//! An argument is a reference to a value of its column's type, or what reading such a column in
//! place gives ([`crate::read`]).

use std::{fmt, marker::PhantomData};

use crate::{
    cell::{AsCell, Cell},
    codec::EncodeError,
    value::KindCode,
};

/// The most `eq` columns an index has.
pub const MAX_EQ: usize = 4;

/// A query's `eq` arguments, in declaration order.
#[derive(Debug, Clone, Copy)]
pub struct EqCells<'q> {
    cells: [Cell<'q>; MAX_EQ],
    len: usize,
}

impl<'q, const N: usize> From<[Cell<'q>; N]> for EqCells<'q> {
    fn from(given: [Cell<'q>; N]) -> EqCells<'q> {
        const { assert!(N <= MAX_EQ, "an index has at most four `eq` columns") };
        let mut cells = [Cell::Null; MAX_EQ];
        cells[..N].copy_from_slice(&given);
        EqCells { cells, len: N }
    }
}

impl<'q> EqCells<'q> {
    pub fn cells(&self) -> &[Cell<'q>] {
        &self.cells[..self.len]
    }
}

/// A query of one index that `K` declares (a kind, or a kind's spec): rows of the kind matching
/// its predicate whose `eq` columns equal the arguments, in `order..., id` order.
pub struct IndexQuery<'q, K> {
    kind: KindCode,
    index: &'static str,
    /// An argument that cannot be stored (a `u64` above `i64::MAX`) surfaces when the query runs,
    /// so constructors stay infallible.
    eq: Result<EqCells<'q>, EncodeError>,
    declared_by: PhantomData<fn() -> K>,
}

impl<'q, K> IndexQuery<'q, K> {
    /// For generated constructors: `kind` is the code of the kind the index is on, `index` the
    /// declared name, `eq` the arguments in declaration order.
    #[doc(hidden)]
    pub fn new(kind: KindCode, index: &'static str, eq: Result<EqCells<'q>, EncodeError>) -> IndexQuery<'q, K> {
        IndexQuery { kind, index, eq, declared_by: PhantomData }
    }

    /// The code of the kind whose rows the query reads.
    pub fn kind(&self) -> KindCode {
        self.kind
    }

    /// The declared index name, unique within `K`.
    pub fn index(&self) -> &'static str {
        self.index
    }

    pub(crate) fn eq_cells(self) -> Result<EqCells<'q>, EncodeError> {
        self.eq
    }

    /// The `eq` arguments.
    pub fn eq(&self) -> Result<&[Cell<'q>], EncodeError> {
        self.eq.as_ref().map(EqCells::cells).map_err(Clone::clone)
    }
}

impl<K> Clone for IndexQuery<'_, K> {
    fn clone(&self) -> Self {
        IndexQuery { kind: self.kind, index: self.index, eq: self.eq.clone(), declared_by: PhantomData }
    }
}

impl<K> fmt::Debug for IndexQuery<'_, K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IndexQuery").field("kind", &self.kind).field("index", &self.index).field("eq", &self.eq()).finish()
    }
}

/// An `eq` argument for a column of type `F`: a reference to one, or one read in place.
pub trait Arg<'q, F> {
    fn cell(self) -> Result<Cell<'q>, EncodeError>;
}

impl<'q, F: AsCell> Arg<'q, F> for &'q F {
    fn cell(self) -> Result<Cell<'q>, EncodeError> {
        self.as_cell()
    }
}

impl<'q> Arg<'q, crate::Text> for &'q str {
    fn cell(self) -> Result<Cell<'q>, EncodeError> {
        Ok(Cell::Text(self))
    }
}

/// `argument` for an `#[store(intern = "tx")]` column, which holds text as interned.
#[doc(hidden)]
pub fn interned(argument: Cell<'_>) -> Cell<'_> {
    match argument {
        Cell::Text(text) => Cell::Str(text),
        other => other,
    }
}

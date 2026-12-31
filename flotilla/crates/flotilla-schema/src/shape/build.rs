use std::{fmt, vec};

use serde::de;

use super::{Cell, Shaped};

/// Why a value could not be built or read, and where in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    path: String,
    reason: String,
}

impl Refused {
    pub fn new(reason: impl Into<String>) -> Self {
        Self { path: String::new(), reason: reason.into() }
    }

    pub(super) fn found(expected: &str, cell: &Cell<'_>) -> Self {
        Self::new(format!("invalid type: {}, expected {expected}", cell.kind()))
    }

    /// The same refusal, inside the field `name`.
    pub fn at(mut self, name: &str) -> Self {
        self.path = if self.path.is_empty() { name.to_owned() } else { format!("{name}.{}", self.path) };
        self
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            f.write_str(&self.reason)
        } else {
            write!(f, "{}: {}", self.path, self.reason)
        }
    }
}

impl std::error::Error for Refused {}

impl de::Error for Refused {
    fn custom<T: fmt::Display>(reason: T) -> Self {
        Self::new(reason.to_string())
    }
}

/// A record's or variant's cells, taken in the description's order by the code the derive writes.
pub struct Cells<'a>(vec::IntoIter<Cell<'a>>);

impl<'a> Cells<'a> {
    pub fn new(cells: Vec<Cell<'a>>) -> Self {
        Self(cells.into_iter())
    }

    pub fn of_record(cell: Cell<'a>) -> Result<Self, Refused> {
        match cell {
            Cell::Record(cells) => Ok(Self::new(cells)),
            other => Err(Refused::found("a record", &other)),
        }
    }

    /// The variant's position and its cells.
    pub fn of_choice(cell: Cell<'a>) -> Result<(usize, Self), Refused> {
        match cell {
            Cell::Choice(variant, cells) => Ok((variant, Self::new(cells))),
            other => Err(Refused::found("a variant", &other)),
        }
    }

    fn cell(&mut self) -> Cell<'a> {
        self.0.next().unwrap_or(Cell::Missing)
    }

    // One body for each field type, however many fields have it.
    #[inline(never)]
    pub fn take<T: Shaped>(&mut self, name: &'static str) -> Result<T, Refused> {
        T::build(self.cell()).map_err(|refused| refused.at(name))
    }

    /// As [`Cells::take`], or `default` where nothing was written.
    pub fn take_or<T: Shaped>(&mut self, name: &'static str, default: impl FnOnce() -> T) -> Result<T, Refused> {
        match self.0.as_slice().first() {
            None | Some(Cell::Missing) => {
                self.cell();
                Ok(default())
            }
            Some(_) => self.take(name),
        }
    }
}

use serde::{Deserializer, Serialize, Serializer};

use super::{read_cell, Cell, Field, Payload, Refused, Shape, Shaped, View, Written};
use crate::shape::{Body, Choice};

/// A record or a variant read against its shape but never built: its fields can be read and
/// replaced one at a time, and what this build does not know is written back as it was read.
#[derive(Clone)]
pub struct Document {
    shape: &'static Shape,
    cell: Cell,
}

impl Document {
    pub fn read<'de, D: Deserializer<'de>>(shape: &'static Shape, deserializer: D) -> Result<Self, D::Error> {
        Ok(Self { shape, cell: read_cell(shape, deserializer)? })
    }

    pub fn cell(&self) -> &Cell {
        &self.cell
    }

    /// The field `name` as a `T`; `None` where it was not written.
    pub fn get<T: Shaped>(&self, name: &str) -> Result<Option<T>, Refused> {
        let (index, _) = self.field(name)?;
        match self.cells().get(index) {
            None | Some(Cell::Missing) => Ok(None),
            Some(cell) => T::build(cell.clone()).map(Some).map_err(|refused| refused.at(name)),
        }
    }

    pub fn set<T: Shaped>(&mut self, name: &str, value: &T) -> Result<(), Refused> {
        let (index, field) = self.field(name)?;
        // A value has the cell its own writing reads back as.
        let written = serde_json::to_value(Written::new(T::SHAPE, value.view())).map_err(|error| Refused::new(error.to_string()))?;
        let cell = read_cell(field.shape, written).map_err(|error| Refused::new(error.to_string()).at(name))?;
        if let Cell::Record(cells) | Cell::Choice(_, cells) = &mut self.cell {
            cells[index] = cell;
        }
        Ok(())
    }

    fn cells(&self) -> &[Cell] {
        match &self.cell {
            Cell::Record(cells) | Cell::Choice(_, cells) => cells,
            _ => &[],
        }
    }

    fn field(&self, name: &str) -> Result<(usize, &'static Field), Refused> {
        let fields = match (self.shape.body, &self.cell) {
            (Body::Record(fields), _) => fields,
            (Body::Choice(Choice { variants, .. }), Cell::Choice(index, _)) => match variants[*index].payload {
                Payload::Record(fields) => fields,
                _ => &[],
            },
            _ => &[],
        };
        let found = fields.iter().enumerate().find(|(_, field)| field.name == name);
        found.ok_or_else(|| Refused::new(format!("{} has no field `{name}`", self.shape.name)))
    }
}

impl Serialize for Document {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let view = match &self.cell {
            // A variant this build does not name, kept whole.
            Cell::Map(entries) => View::Map(entries),
            cell => cell.view(),
        };
        Written::new(self.shape, view).serialize(serializer)
    }
}

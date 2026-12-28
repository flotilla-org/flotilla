use serde::{Deserializer, Serialize, Serializer};

use super::{read_cell, Body, Cell, Choice, Field, Payload, Refused, Shape, Shaped, Written};

/// A record or a variant read against its shape but never built: its fields, and those of the
/// value flattened into it, can be read and replaced one at a time, and what this build does not
/// know of the others is written back as it was read.
#[derive(Clone)]
pub struct Document<'a> {
    shape: &'static Shape,
    cell: Cell<'a>,
}

impl<'a> Document<'a> {
    pub fn read<D: Deserializer<'a>>(shape: &'static Shape, deserializer: D) -> Result<Self, D::Error> {
        Ok(Self { shape, cell: read_cell(shape, deserializer)? })
    }

    pub fn cell(&self) -> &Cell<'a> {
        &self.cell
    }

    /// The field `name` as a `T`; `None` where it was not written, or is another variant's.
    pub fn get<T: Shaped>(&self, name: &str) -> Result<Option<T>, Refused> {
        match self.find(name)? {
            None | Some((_, _, Cell::Missing)) => Ok(None),
            Some((_, _, cell)) => T::build(cell.clone()).map(Some).map_err(|refused| refused.at(name)),
        }
    }

    /// Replaces the whole of the field `name`. This is not a patch: what a later build wrote
    /// inside the old value goes with it. The fields beside it are untouched.
    pub fn replace<T: Shaped>(&mut self, name: &str, value: &T) -> Result<(), Refused> {
        let Some((path, field, _)) = self.find(name)? else {
            return Err(Refused::new(format!("the variant written has no field `{name}`")));
        };
        // A value has the cell its own writing reads back as.
        let written = serde_json::to_value(Written::new(T::SHAPE, value.view())).map_err(|error| Refused::new(error.to_string()))?;
        let new = read_cell(field.shape, written).map_err(|error| Refused::new(error.to_string()).at(name))?;
        let mut cell = &mut self.cell;
        for index in path {
            let (Cell::Record(cells) | Cell::Choice(_, cells)) = cell else { return Ok(()) };
            cell = &mut cells[index];
        }
        *cell = new;
        Ok(())
    }

    /// The field `name`: its index in each record on the way down to it, what describes it, and
    /// its cell. `None` where the shape has it, but not in the variant written.
    #[allow(clippy::type_complexity)]
    fn find(&self, name: &str) -> Result<Option<(Vec<usize>, &'static Field, &Cell<'a>)>, Refused> {
        self.shape.expect(name)?;
        let (mut path, mut body, mut cell) = (Vec::new(), self.shape.body, &self.cell);
        loop {
            let (fields, cells) = match (body, cell) {
                (Body::Record(fields), Cell::Record(cells)) => (fields, cells),
                (Body::Choice(Choice { variants, .. }), Cell::Choice(variant, cells)) => match variants[*variant].payload {
                    Payload::Nothing => return Ok(None),
                    Payload::Record(fields) => (fields, cells),
                    Payload::One(shape) => {
                        path.push(0);
                        (body, cell) = (shape.body, &cells[0]);
                        continue;
                    }
                },
                _ => return Err(Refused::new(format!("`{name}` may be a field of a variant this build does not know"))),
            };
            if let Some(index) = fields.iter().position(|field| !field.flatten && field.name == name) {
                path.push(index);
                return Ok(Some((path, &fields[index], &cells[index])));
            }
            let Some(index) = fields.iter().position(|field| field.flatten) else { return Ok(None) };
            path.push(index);
            (body, cell) = (fields[index].shape.body, &cells[index]);
        }
    }
}

impl Serialize for Document<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Written::new(self.shape, self.cell.view()).serialize(serializer)
    }
}

//! Effects and rows: building a write's named, field-level [`Effect`] from the rows it changes,
//! and lowering an effect to the row operations the kind's statements run (#3392 G8).
//!
//! Lowering happens here alone. A local write builds its effect, encodes it, decodes the bytes
//! and lowers what it decoded; `apply` lowers another home's effect the same way. So the rows a
//! store writes are always the rows its log entry describes, and a replica that applies the entry
//! writes the same rows. Names resolve through the descriptor's aliases (`#[store(alias)]`), so an
//! effect written under a field's earlier name still lowers.
//!
//! An effect a later build wrote may name tables, fields and columns this build does not declare.
//! Lowering leaves those parts out and lowers the rest: the entry is logged whole, so nothing it
//! carries is lost, and this build's rows hold what this build reads. A closed kind's record that
//! loses a part this way is marked unread ([`Op::Unread`]): the parts it keeps are not the record.

use flotilla_schema::{respell, Change, ColumnDef, ColumnType, Effect, Named, Row, Rows, Step, TableRole, Value, ADDRESS_DOMAIN};

use crate::{
    error::{Malformed, StoreError},
    record::TableHeader,
    sql::{KindSql, TableSql},
};

/// One row operation, in a kind's own table and field numbering. Keys exclude the owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Op {
    /// The root row of a created resource: its data values.
    Root {
        values: Vec<Value>,
    },
    /// An appended `records` or `history` row, its stamp first.
    Insert {
        table: usize,
        key: Vec<Value>,
        values: Vec<Value>,
    },
    /// A collection row inserted or replaced by its key.
    Put {
        table: usize,
        key: Vec<Value>,
        values: Vec<Value>,
    },
    /// One field of an existing row.
    Set {
        table: usize,
        key: Vec<Value>,
        field: usize,
        values: Vec<Value>,
    },
    /// A label-plus-data state of an existing row, every member of its group.
    State {
        table: usize,
        key: Vec<Value>,
        group: usize,
        members: Vec<Vec<Value>>,
    },
    Delete {
        table: usize,
        key: Vec<Value>,
    },
    /// The root row, and with it every child row.
    DeleteResource,
    /// Marks a closed kind's record unread: the entry named a part this build does not declare.
    Unread,
}

impl Op {
    /// Whether the op writes the root row, so the root's version moves with it.
    pub(crate) fn names_root(&self) -> bool {
        match self {
            Op::Root { .. } | Op::DeleteResource => true,
            Op::Set { table, .. } | Op::State { table, .. } => *table == 0,
            Op::Insert { .. } | Op::Put { .. } | Op::Delete { .. } | Op::Unread => false,
        }
    }

    /// Every value the op writes, keys included.
    pub(crate) fn values(&self) -> Box<dyn Iterator<Item = &Value> + '_> {
        match self {
            Op::Root { values } => Box::new(values.iter()),
            Op::Insert { key, values, .. } | Op::Put { key, values, .. } | Op::Set { key, values, .. } => {
                Box::new(key.iter().chain(values))
            }
            Op::State { key, members, .. } => Box::new(key.iter().chain(members.iter().flatten())),
            Op::Delete { key, .. } => Box::new(key.iter()),
            Op::DeleteResource | Op::Unread => Box::new(std::iter::empty()),
        }
    }
}

/// `value` as this build holds it in `column`: rows are compared and indexed by their text, so an
/// address or condition another build spelled its own way is held in this build's spelling (shim
/// `address-about-qualifier`). The entry or snapshot it came from keeps the text it has.
pub(crate) fn held(column: &ColumnDef, value: &Value) -> Value {
    match value {
        Value::Str(text) if column.ty == ColumnType::Interned(ADDRESS_DOMAIN) => Value::Str(respell(text).unwrap_or_else(|| text.clone())),
        value => value.clone(),
    }
}

/// `values` named by `columns`, null columns omitted.
pub(crate) fn named(columns: &[ColumnDef], values: &[Value]) -> Named {
    columns
        .iter()
        .zip(values)
        .filter(|(_, value)| **value != Value::Null)
        .map(|(column, value)| (column.name.clone(), value.clone()))
        .collect()
}

impl TableSql {
    /// The data columns: every column after the key.
    pub(crate) fn data(&self) -> &[ColumnDef] {
        &self.columns[self.key_len..]
    }

    /// The table's own key columns.
    pub(crate) fn own_key_columns(&self) -> &[ColumnDef] {
        &self.columns[self.key_len - self.own_key..self.key_len]
    }

    /// The row's data values with a `records` or `history` row's stamp left out: the entry's
    /// sequence is its stamp.
    fn stamped(&self) -> bool {
        matches!(self.role, TableRole::Records | TableRole::History)
    }

    /// The current name of a column an entry names: its own name, or an earlier one.
    pub(crate) fn current<'n>(&'n self, name: &'n str) -> &'n str {
        self.aliases.get(name).map_or(name, String::as_str)
    }

    /// The field named `name`, or `None` for a field this build does not declare.
    fn field(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|field| field.name == name || field.aliases.iter().any(|alias| alias == name))
    }

    /// Values for the data columns in `range` of the row, from `named`: a column not named is null
    /// (or its stored default), and a name that is none of those columns is a later build's,
    /// left out, which sets `left_out`.
    fn values(&self, range: std::ops::Range<usize>, named: &Named, left_out: &mut bool) -> Vec<Value> {
        let columns = &self.data()[range];
        let mut values: Vec<Value> = columns.iter().map(|column| column.default().map_or(Value::Null, Value::Int)).collect();
        for (name, value) in named {
            let current = self.current(name);
            match columns.iter().position(|column| column.name == current) {
                Some(at) => values[at] = held(&columns[at], value),
                None => *left_out = true,
            }
        }
        values
    }

    /// The table's own key from `named`: every own key column named. `None` when the key names a
    /// column this build does not declare, so the row is a later build's.
    fn own_key(&self, named: &Named) -> Result<Option<Vec<Value>>, StoreError> {
        let columns = self.own_key_columns();
        let mut key = vec![None; columns.len()];
        for (name, value) in named {
            let current = self.current(name);
            let Some(at) = columns.iter().position(|column| column.name == current) else { return Ok(None) };
            key[at] = Some(held(&columns[at], value));
        }
        key.into_iter().collect::<Option<Vec<_>>>().map(Some).ok_or_else(|| Malformed::Shape { table: self.name.clone() }.into())
    }
}

impl KindSql {
    /// The table storing `field` of `parent`'s rows, in one of `roles`, by its name or an earlier
    /// one; `None` for a table this build does not declare.
    pub(crate) fn child(&self, parent: usize, field: &str, roles: &[TableRole]) -> Option<usize> {
        self.tables.iter().position(|table| {
            table.parent == Some(parent)
                && roles.contains(&table.role)
                && (table.field == field || table.field_aliases.iter().any(|alias| alias == field))
        })
    }

    /// The table and full key of the row `path` addresses; `None` for a row in a table, or keyed
    /// by a column, this build does not declare.
    fn row(&self, path: &[Step]) -> Result<Option<(usize, Vec<Value>)>, StoreError> {
        let (mut table, mut key) = (0, Vec::new());
        for step in path {
            let Some(child) = self.child(table, &step.field, &[TableRole::Child, TableRole::Records, TableRole::History, TableRole::State])
            else {
                return Ok(None);
            };
            let Some(own) = self.tables[child].own_key(&step.key)? else { return Ok(None) };
            table = child;
            key.extend(own);
        }
        Ok(Some((table, key)))
    }

    /// The table and full key of the row of `collection` of `row` keyed by `key`, in one of `roles`;
    /// `None` when any part is a later build's.
    fn member(&self, row: &[Step], collection: &str, key: &Named, roles: &[TableRole]) -> Result<Option<(usize, Vec<Value>)>, StoreError> {
        let Some((parent, mut full)) = self.row(row)? else { return Ok(None) };
        let Some(table) = self.child(parent, collection, roles) else { return Ok(None) };
        let Some(own) = self.tables[table].own_key(key)? else { return Ok(None) };
        full.extend(own);
        Ok(Some((table, full)))
    }

    /// The path to the parent of row `key` of `table`, and the row's own key, both named.
    pub(crate) fn path(&self, table: usize, key: &[Value]) -> (Vec<Step>, Named) {
        let mut chain = vec![table];
        while let Some(parent) = self.tables[*chain.last().expect("non-empty")].parent {
            chain.push(parent);
        }
        chain.pop();
        chain.reverse();
        let (mut steps, mut offset) = (Vec::new(), 0);
        for &link in &chain {
            let link = &self.tables[link];
            let own = &key[offset..offset + link.own_key];
            offset += link.own_key;
            steps.push(Step { field: link.field.clone(), key: named(link.own_key_columns(), own) });
        }
        let own = steps.pop().map(|step| step.key).unwrap_or_default();
        (steps, own)
    }

    /// The path to row `key` of `table` itself: empty for the root.
    pub(crate) fn row_path(&self, table: usize, key: &[Value]) -> Vec<Step> {
        if table == 0 {
            return Vec::new();
        }
        let (mut path, own) = self.path(table, key);
        path.push(Step { field: self.tables[table].field.clone(), key: own });
        path
    }

    /// The root row's fields, each as a `Set`: how a create names its root.
    pub(crate) fn root_sets(&self, values: &[Value]) -> Vec<Change> {
        let root = &self.tables[0];
        root.fields
            .iter()
            .map(|field| Change::Set {
                row: Vec::new(),
                field: field.name.clone(),
                values: named(&root.data()[field.columns.clone()], &values[field.columns.clone()]),
            })
            .collect()
    }

    /// A row of a nested `table`, added: appended to a `records` or `history` table, put into a
    /// collection.
    pub(crate) fn added(&self, table: usize, row: &Row) -> Result<Change, StoreError> {
        let sql = &self.tables[table];
        let (path, key) = self.path(table, &row.key);
        if sql.stamped() {
            let position = match row.key.last() {
                Some(Value::Int(position)) => u32::try_from(*position).map_err(|_| Malformed::Shape { table: sql.name.clone() })?,
                _ => return Err(Malformed::Shape { table: sql.name.clone() }.into()),
            };
            let values = named(&sql.data()[1..], &row.values[1..]);
            return Ok(Change::Append { row: path, records: sql.field.clone(), position, values });
        }
        Ok(Change::Put { row: path, collection: sql.field.clone(), key, values: named(sql.data(), &row.values) })
    }

    /// A collection row of `table`, removed by its key.
    pub(crate) fn removed(&self, table: usize, key: &[Value]) -> Change {
        let (row, key) = self.path(table, key);
        Change::Remove { row, collection: self.tables[table].field.clone(), key }
    }

    /// The row operations `effect` writes, as a write at `sequence`. A create's root fields form
    /// its root row, which comes first; a delete is the root row's removal. A closed kind's effect
    /// naming a part this build does not declare ends with [`Op::Unread`].
    pub(crate) fn lower(&self, effect: &Effect, sequence: i64, create: bool, delete: bool) -> Result<Vec<Op>, StoreError> {
        if delete {
            if !effect.changes.is_empty() {
                return Err(Malformed::Shape { table: self.tables[0].name.clone() }.into());
            }
            return Ok(vec![Op::DeleteResource]);
        }
        let mut root =
            create.then(|| self.tables[0].data().iter().map(|column| column.default().map_or(Value::Null, Value::Int)).collect::<Vec<_>>());
        let mut ops = Vec::with_capacity(effect.changes.len() + 2);
        let mut left_out = false;
        for change in &effect.changes {
            match change {
                Change::Set { row, field, values } => {
                    // A field this build does not declare, set to null, holds nothing to leave out.
                    let Some((table, key)) = self.row(row)? else {
                        left_out |= !values.is_empty();
                        continue;
                    };
                    let sql = &self.tables[table];
                    let Some(field) = sql.field(field) else {
                        left_out |= !values.is_empty();
                        continue;
                    };
                    let columns = sql.fields[field].columns.clone();
                    let values = sql.values(columns.clone(), values, &mut left_out);
                    match (&mut root, table) {
                        (Some(root), 0) => drop(root.splice(columns, values)),
                        _ => ops.push(Op::Set { table, key, field, values }),
                    }
                }
                Change::State { row, field, values } => {
                    // A field this build does not declare, set to null, holds nothing to leave out.
                    let Some((table, key)) = self.row(row)? else {
                        left_out |= !values.is_empty();
                        continue;
                    };
                    let sql = &self.tables[table];
                    let Some(label) = sql.field(field) else {
                        left_out |= !values.is_empty();
                        continue;
                    };
                    if !sql.fields[label].label {
                        return Err(Malformed::UnknownField { table: sql.name.clone(), field: field.clone() }.into());
                    }
                    let members = match sql.fields[label].group {
                        Some(group) => sql.groups[group].fields.clone(),
                        None => vec![label],
                    };
                    let span = members.iter().map(|&member| sql.fields[member].columns.clone());
                    let (start, end) =
                        span.clone().fold((usize::MAX, 0), |(start, end), range| (start.min(range.start), end.max(range.end)));
                    // The columns of a state's fields are contiguous, label first.
                    let all = sql.values(start..end, values, &mut left_out);
                    let member_values: Vec<Vec<Value>> = span.map(|range| all[range.start - start..range.end - start].to_vec()).collect();
                    match (&mut root, table, sql.fields[label].group) {
                        (Some(root), 0, _) => drop(root.splice(start..end, all)),
                        (_, _, Some(group)) => ops.push(Op::State { table, key, group, members: member_values }),
                        (_, _, None) => {
                            let values = member_values.into_iter().next().expect("one member");
                            ops.push(Op::Set { table, key, field: label, values });
                        }
                    }
                }
                Change::Put { row, collection, key, values } => {
                    let Some((table, key)) = self.member(row, collection, key, &[TableRole::Child, TableRole::State])? else {
                        left_out = true;
                        continue;
                    };
                    let sql = &self.tables[table];
                    let values = sql.values(0..sql.data().len(), values, &mut left_out);
                    ops.push(Op::Put { table, key, values });
                }
                Change::Remove { row, collection, key } => {
                    // Replicates a child collection's replacement or a state row's removal from
                    // a trusted home log, applied in sequence under its version checks. This is
                    // not a public delete command; records and history stay append-only.
                    let Some((table, key)) = self.member(row, collection, key, &[TableRole::Child, TableRole::State])? else {
                        left_out = true;
                        continue;
                    };
                    ops.push(Op::Delete { table, key });
                }
                Change::Append { row, records, position, values } => {
                    let Some((parent, mut full)) = self.row(row)? else {
                        left_out = true;
                        continue;
                    };
                    let Some(table) = self.child(parent, records, &[TableRole::Records, TableRole::History]) else {
                        left_out = true;
                        continue;
                    };
                    let sql = &self.tables[table];
                    full.push(Value::Int(i64::from(*position)));
                    let mut row_values = vec![Value::Int(sequence)];
                    row_values.extend(sql.values(1..sql.data().len(), values, &mut left_out));
                    ops.push(Op::Insert { table, key: full, values: row_values });
                }
            }
        }
        if let Some(values) = root {
            ops.insert(0, Op::Root { values });
        }
        if left_out && self.unread.is_some() {
            ops.push(Op::Unread);
        }
        Ok(ops)
    }

    /// Each table's header, as a snapshot sent to another store names its rows.
    pub(crate) fn headers(&self) -> Vec<TableHeader> {
        (0..self.tables.len())
            .map(|table| {
                let mut path = Vec::new();
                let mut at = table;
                while let Some(parent) = self.tables[at].parent {
                    path.push(self.tables[at].field.clone());
                    at = parent;
                }
                path.reverse();
                let sql = &self.tables[table];
                let names = |columns: &[ColumnDef]| columns.iter().map(|column| column.name.clone()).collect();
                TableHeader { path, key: names(&sql.columns[..sql.key_len]), columns: names(sql.data()) }
            })
            .collect()
    }

    /// The row operations restoring `rows`, a snapshot's rows under `headers`, by name: a table,
    /// key column or column this build does not declare is left out, and a column the snapshot
    /// does not name takes its default. A closed kind's restore that leaves out a non-null part
    /// ends with [`Op::Unread`].
    pub(crate) fn lower_snapshot(&self, headers: &[TableHeader], rows: &Rows) -> Result<Vec<Op>, StoreError> {
        let shape = || -> StoreError { Malformed::Shape { table: self.tables[0].name.clone() }.into() };
        if headers.len() != rows.tables.len() || headers.first().is_none_or(|root| !root.path.is_empty()) {
            return Err(shape());
        }
        let mut ops = Vec::new();
        let mut left_out = false;
        for (header, rows) in headers.iter().zip(&rows.tables) {
            let mut table = Some(0);
            for field in &header.path {
                table = table.and_then(|parent| {
                    self.child(parent, field, &[TableRole::Child, TableRole::Records, TableRole::History, TableRole::State])
                });
            }
            let Some(table) = table else {
                left_out |= !rows.is_empty();
                continue;
            };
            let sql = &self.tables[table];
            let place = |names: &[String], columns: &[ColumnDef]| -> Option<Vec<Option<usize>>> {
                let at: Vec<Option<usize>> =
                    columns.iter().map(|column| names.iter().position(|name| sql.current(name) == column.name)).collect();
                // A name this build's columns do not hold is a later build's.
                let held = at.iter().flatten().count();
                (held == names.len()).then_some(at)
            };
            let key_at = place(&header.key, &sql.columns[..sql.key_len]).filter(|at| at.iter().all(Option::is_some));
            let Some(key_at) = key_at else {
                left_out |= !rows.is_empty();
                continue;
            };
            let data = sql.data();
            let values_at: Vec<Option<usize>> =
                data.iter().map(|column| header.columns.iter().position(|name| sql.current(name) == column.name)).collect();
            let unknown: Vec<usize> = (0..header.columns.len()).filter(|at| !values_at.contains(&Some(*at))).collect();
            for row in rows {
                if row.key.len() != header.key.len() || row.values.len() != header.columns.len() {
                    return Err(shape());
                }
                left_out |= unknown.iter().any(|at| row.values[*at] != Value::Null);
                let key: Vec<Value> = sql
                    .columns
                    .iter()
                    .zip(&key_at)
                    .map(|(column, at)| held(column, &row.key[at.expect("every key column placed")]))
                    .collect();
                let values: Vec<Value> = data
                    .iter()
                    .zip(&values_at)
                    .map(|(column, at)| match at {
                        Some(at) => held(column, &row.values[*at]),
                        None => column.default().map_or(Value::Null, Value::Int),
                    })
                    .collect();
                ops.push(match table {
                    0 => Op::Root { values },
                    _ => Op::Insert { table, key, values },
                });
            }
        }
        if !matches!(ops.first(), Some(Op::Root { .. })) || ops.iter().filter(|op| matches!(op, Op::Root { .. })).count() != 1 {
            return Err(shape());
        }
        if left_out && self.unread.is_some() {
            ops.push(Op::Unread);
        }
        Ok(ops)
    }
}

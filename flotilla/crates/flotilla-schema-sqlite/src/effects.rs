//! The effect of a local write: the named, field-level changes a create, a spec edit or an edge
//! makes to a record's rows. Pure: it reads the rows held and the descriptor's tables, and writes
//! nothing.

use std::{
    cmp::Ordering,
    collections::{btree_map::Entry, BTreeMap, BTreeSet},
};

use flotilla_schema::{
    held_code, Cell, Change, CreatedAt, DecodeError, EdgeHeader, EdgeParts, EdgeRow, Effect, Hash, KindCode, LabelCheck, Named, Row,
    RowEdit, RowPath, Rows, TableRole, Value,
};

use crate::{
    effect::named,
    engine_state::Flat,
    error::StoreError,
    record::ResourceId,
    sql::{KindSql, TableSql},
};

/// A create's effect: every root field, then every row in pre-order, so each parent row precedes
/// its children.
pub(crate) fn created(sql: &KindSql, rows: Rows, created: Option<CreatedAt>) -> Result<Effect, StoreError> {
    let mut changes = sql.root_sets(&rows.tables[0][0].values);
    for (table, table_rows) in rows.tables.iter().enumerate().skip(1) {
        for row in table_rows {
            changes.push(sql.added(table, row)?);
        }
    }
    let hashes: BTreeSet<Hash> = rows.tables.iter().flatten().flat_map(|row| set_objects(None, row)).collect();
    Ok(Effect { changes, objects: carried(hashes, rows.objects)?, expunged: None, created })
}

/// A spec edit's effect, from `old` to `new`; none when it changes no row.
pub(crate) fn edited(sql: &KindSql, mut old: Rows, mut new: Rows) -> Result<Option<Effect>, StoreError> {
    // The encoder already emits each table in key order (positions ascend, maps are
    // ordered, nested rows follow their parent); the diff's merge relies on that order,
    // so it is restored here rather than trusted.
    old.sort();
    new.sort();
    let Rows { tables: new, objects: new_objects } = new;
    let diffs = diff(&sql.tables, &old.tables, &new)?;
    let root_changed = old.tables[0][0].values != new[0][0].values;
    if root_changed {
        if let Some(column) = changed_state(&sql.tables[0], &old.tables[0][0], &new[0][0]) {
            return Err(StoreError::NotThroughEdge { table: sql.tables[0].name.clone(), column: Some(column) });
        }
    }
    if !root_changed && diffs.iter().all(Vec::is_empty) {
        return Ok(None);
    }
    // The root's changed fields first: the first of them is the optimistic version check, so a
    // stale version is refused before any child row changes.
    let mut changes = Vec::new();
    let (before, after) = (&old.tables[0][0].values, &new[0][0].values);
    for field in &sql.tables[0].fields {
        let columns = field.columns.clone();
        if before[columns.clone()] != after[columns.clone()] {
            let values = named(&sql.tables[0].data()[columns.clone()], &after[columns]);
            changes.push(Change::Set { row: Vec::new(), field: field.name.clone(), values });
        }
    }
    // Removals deepest table first, so no child outlives its parent row; then replaced rows;
    // then added rows shallowest table first, so every parent row exists before its children.
    for (table, diffs) in diffs.iter().enumerate().rev() {
        for diff in diffs {
            if let Diff::Delete(row) = diff {
                changes.push(sql.removed(table, &row.key));
            }
        }
    }
    for inserts in [false, true] {
        for (table, diffs) in diffs.iter().enumerate() {
            for diff in diffs {
                match (diff, inserts) {
                    (Diff::Update(_, row), false) | (Diff::Insert(row), true) => changes.push(sql.added(table, row)?),
                    _ => {}
                }
            }
        }
    }
    // Only objects this event sets: an unchanged object column names an object the receiver
    // already holds, from a snapshot or the event that set it.
    let changed = diffs.iter().flatten().filter_map(|diff| match diff {
        Diff::Insert(row) => Some((None, *row)),
        Diff::Update(before, after) => Some((Some(*before), *after)),
        Diff::Delete(_) => None,
    });
    let root = root_changed.then(|| (Some(&old.tables[0][0]), &new[0][0]));
    let hashes = changed.chain(root).flat_map(|(before, after)| set_objects(before, after)).collect();
    Ok(Some(Effect { changes, objects: carried(hashes, new_objects)?, ..Effect::default() }))
}

/// Refuses an edge whose codes are not the kind's: an edge code it does not declare
/// (`#[store(edges = E)]`), or a `from` or `to` that is no label of its root state.
pub(crate) fn check_edge(sql: &KindSql, kind: KindCode, event: &EdgeHeader, from: &LabelCheck) -> Result<(), StoreError> {
    let edge = event.edge;
    let Some((state, labels)) = sql.edge_state.as_ref().filter(|_| sql.edges.contains(&edge)) else {
        return Err(StoreError::UnknownEdge { kind, edge });
    };
    for label in [event.from, event.to] {
        if !labels.contains(&label) {
            return Err(StoreError::UnknownLabel { kind, label });
        }
    }
    match state == from.field {
        true => Ok(()),
        false => Err(StoreError::EdgeTarget { table: sql.tables[0].name.clone(), field: from.field.to_owned() }),
    }
}

/// The effect of an edge on `id`, which is `held`: refused when the stored label is not the
/// one it leaves. Its codes are checked ([`check_edge`]) and the caller's version is current.
pub(crate) fn edge(sql: &KindSql, id: ResourceId, held: &Flat, parts: EdgeParts) -> Result<Effect, StoreError> {
    let EdgeParts { sets, rows, appends, collections, objects, from, event: _ } = parts;
    let root = &sql.tables[0];
    let missing = || StoreError::EdgeTarget { table: root.name.clone(), field: from.field.to_owned() };
    let label = root.fields.iter().find(|field| field.name == from.field).ok_or_else(missing)?;
    let stored = match held.rows(0).next().and_then(|row| row.value(label.columns.start)) {
        Some(Cell::Code(tag)) => held_code(tag).as_str().to_owned(),
        Some(Cell::Text(label) | Cell::Str(label)) => label.to_owned(),
        _ => return Err(missing()),
    };
    if from.code != stored.as_str() {
        return Err(StoreError::WrongFrom { id, field: from.field.to_owned(), from: from.code, stored });
    }
    // The state as one unit first (its first write is the optimistic version check), then the
    // other fields, the root's before those of records rows; then the state's collection rows,
    // then the appends.
    let mut states: Vec<(usize, Vec<Value>, String, Named)> = Vec::new();
    let (mut root_sets, mut record_sets) = (Vec::new(), Vec::new());
    for set in sets {
        let (table, key) = edge_row(sql, set.row)?;
        held_row(sql, held, table, &key)?;
        let target = &sql.tables[table];
        let field = target
            .fields
            .iter()
            .position(|field| field.name == set.field)
            .ok_or_else(|| StoreError::EdgeTarget { table: target.name.clone(), field: set.field.to_owned() })?;
        let values = named(&target.data()[target.fields[field].columns.clone()], &set.values);
        // A state's label field, or a datum of it: its group's label field names the unit.
        let label = match target.fields[field].group {
            Some(group) => Some(target.groups[group].fields[0]),
            None => target.fields[field].label.then_some(field),
        };
        if let Some(label) = label {
            let label = target.fields[label].name.clone();
            match states.iter_mut().find(|(t, k, l, _)| *t == table && *k == key && *l == label) {
                Some((_, _, _, unit)) => unit.extend(values),
                None => states.push((table, key, label, values)),
            }
            continue;
        }
        let row = sql.row_path(table, &key);
        let change = Change::Set { row, field: set.field.to_owned(), values };
        if table == 0 {
            root_sets.push(change);
        } else {
            record_sets.push(change);
        }
    }
    let mut changes: Vec<Change> =
        states.into_iter().map(|(table, key, field, values)| Change::State { row: sql.row_path(table, &key), field, values }).collect();
    changes.extend(root_sets);
    changes.extend(record_sets);
    for EdgeRow { under, table, edit } in rows {
        let (parent, parent_key) = edge_row(sql, under)?;
        let index = child_table(sql, parent, table, TableRole::State)?;
        let full = |own: Vec<Value>| parent_key.iter().cloned().chain(own).collect::<Vec<_>>();
        changes.push(match edit {
            RowEdit::Insert { key, values } | RowEdit::Update { key, values } => sql.added(index, &Row { key: full(key), values })?,
            RowEdit::Delete { key } => sql.removed(index, &full(key)),
        });
    }
    // A replaced collection drops its old rows before inserting the new ones.
    // Version/from checks above cover the entire replacement.
    for collection in collections {
        let table = child_table(sql, 0, collection.table, collection.role)?;
        let count = 1 + descendants(&sql.tables, table);
        if collection.before.tables.len() != count || collection.after.tables.len() != count {
            return Err(StoreError::EdgeTarget { table: sql.tables[table].name.clone(), field: collection.table.to_owned() });
        }
        for (offset, rows) in collection.before.tables.into_iter().enumerate().rev() {
            for row in rows {
                changes.push(sql.removed(table + offset, &row.key));
            }
        }
        for (offset, rows) in collection.after.tables.into_iter().enumerate() {
            for row in rows {
                changes.push(sql.added(table + offset, &row)?);
            }
        }
    }
    // Positions taken by this edge, per table and parent row, after the first read.
    let mut taken: BTreeMap<(usize, Vec<Value>), i64> = BTreeMap::new();
    for append in appends {
        let (parent, parent_key) = edge_row(sql, append.under)?;
        let table = child_table(sql, parent, append.table, append.role)?;
        let position = match taken.entry((table, parent_key.clone())) {
            Entry::Occupied(mut slot) => {
                *slot.get_mut() += 1;
                *slot.get()
            }
            Entry::Vacant(slot) => {
                held_row(sql, held, parent, &parent_key)?;
                *slot.insert(last_position(held, table, &parent_key).map_or(0, |last| last + 1))
            }
        };
        if position > i64::from(u32::MAX) {
            return Err(StoreError::PositionsExhausted { table: sql.tables[table].name.clone() });
        }
        if append.rows.tables.len() != 1 + descendants(&sql.tables, table) {
            return Err(StoreError::EdgeTarget { table: sql.tables[table].name.clone(), field: append.table.to_owned() });
        }
        let mut prefix = parent_key;
        prefix.push(Value::Int(position));
        // The appended row's tables follow its own in pre-order, so its encoding's table `n`
        // is the kind's table `table + n`, and every parent row precedes its children.
        for (offset, rows) in append.rows.tables.into_iter().enumerate() {
            for row in rows {
                let key = prefix.iter().cloned().chain(row.key).collect();
                changes.push(sql.added(table + offset, &Row { key, values: row.values })?);
            }
        }
    }
    Ok(Effect { changes, objects, ..Effect::default() })
}

/// The table index and full key of the row an edge addresses.
fn edge_row(sql: &KindSql, row: RowPath) -> Result<(usize, Vec<Value>), StoreError> {
    match row {
        RowPath::Root => Ok((0, Vec::new())),
        RowPath::Record { table, position } => {
            Ok((child_table(sql, 0, table, TableRole::Records)?, vec![Value::Int(i64::from(position.0))]))
        }
    }
}

/// The table storing `field` of `parent`'s rows in `role`.
fn child_table(sql: &KindSql, parent: usize, field: &str, role: TableRole) -> Result<usize, StoreError> {
    sql.tables
        .iter()
        .position(|table| table.parent == Some(parent) && table.field == field && table.role == role)
        .ok_or_else(|| StoreError::EdgeTarget { table: sql.tables[parent].name.clone(), field: field.to_owned() })
}

/// Refuses an edge naming a row `held` does not hold.
fn held_row(sql: &KindSql, held: &Flat, table: usize, key: &[Value]) -> Result<(), StoreError> {
    match table == 0 || held.rows(table).any(|row| row.is(key)) {
        true => Ok(()),
        false => Err(StoreError::NoRecord { table: sql.tables[table].name.clone(), key: key.to_vec() }),
    }
}

/// The last position of `table` under the parent row `parent_key`: `None` when it has no rows.
fn last_position(held: &Flat, table: usize, parent_key: &[Value]) -> Option<i64> {
    let positions = held.rows(table).filter(|row| row.under(parent_key)).filter_map(|row| match row.keys().last() {
        Some(Cell::Int(position)) => Some(position),
        _ => None,
    });
    positions.max()
}

/// The objects a row write sets: every object of an inserted row (`before` is `None`), and the
/// object columns of an updated row whose value differs from `before`.
fn set_objects<'r>(before: Option<&'r Row>, after: &'r Row) -> impl Iterator<Item = Hash> + 'r {
    let all = before.is_none().then(|| after.key.iter()).into_iter().flatten();
    let changed =
        after.values.iter().enumerate().filter(move |(n, value)| before.is_none_or(|before| before.values.get(*n) != Some(*value)));
    all.chain(changed.map(|(_, value)| value)).filter_map(|value| match value {
        Value::Object(hash) => Some(*hash),
        _ => None,
    })
}

/// The first `state` column whose value differs between two versions of one row.
fn changed_state(table: &TableSql, before: &Row, after: &Row) -> Option<String> {
    let column = table.state_columns.iter().find(|column| before.values.get(**column) != after.values.get(**column))?;
    Some(table.columns[table.key_len + column].name.clone())
}

/// Per-table row changes between two sorted encodings of one resource, enforcing a spec edit's
/// limits: `child` rows change freely, except their `state` columns; `records`, `history` and
/// state data rows, and the child rows nested in them, change only through an edge
/// (`NotThroughEdge`). The one
/// exception is a row nested in a spec child row this write inserts or removes, which goes with
/// that row.
fn diff<'r>(tables: &[TableSql], old: &'r [Vec<Row>], new: &'r [Vec<Row>]) -> Result<Vec<Vec<Diff<'r>>>, StoreError> {
    let mut changes: Vec<Vec<Diff<'r>>> = (0..tables.len()).map(|_| Vec::new()).collect();
    let mut removed: Vec<BTreeSet<&'r [Value]>> = (0..tables.len()).map(|_| BTreeSet::new()).collect();
    let mut inserted: Vec<BTreeSet<&'r [Value]>> = (0..tables.len()).map(|_| BTreeSet::new()).collect();
    // Rows kept by this write that belong to an existing records or history row (the row itself or
    // a child row nested in it), by key, with the index of that records or history table.
    let mut sealed: Vec<BTreeMap<&'r [Value], usize>> = (0..tables.len()).map(|_| BTreeMap::new()).collect();
    let refuse = |sealing: usize| StoreError::NotThroughEdge { table: tables[sealing].name.clone(), column: None };
    for (index, table) in tables.iter().enumerate().skip(1) {
        let parent = table.parent.expect("child tables have a parent");
        let parent_key_len = tables[parent].key_len;
        // Rows only an edge writes: appended records and history, and state data, edited row by row.
        let appended = matches!(table.role, TableRole::Records | TableRole::History | TableRole::State);
        // The records or history row a row of this table belongs to, when it is kept by this write.
        let seal = |sealed: &[BTreeMap<&[Value], usize>], row: &Row| {
            if appended {
                Some(index)
            } else {
                sealed[parent].get(&row.key[..parent_key_len]).copied()
            }
        };
        let mut old_rows = old[index].iter().peekable();
        let mut new_rows = new[index].iter().peekable();
        loop {
            let order = match (old_rows.peek(), new_rows.peek()) {
                (None, None) => break,
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (Some(before), Some(after)) => before.key.cmp(&after.key),
            };
            match order {
                Ordering::Less => {
                    let row = old_rows.next().expect("peeked");
                    let parent_removed = parent != 0 && removed[parent].contains(&row.key[..parent_key_len]);
                    if let Some(sealing) = seal(&sealed, row).filter(|_| !parent_removed) {
                        return Err(refuse(sealing));
                    }
                    removed[index].insert(row.key.as_slice());
                    changes[index].push(Diff::Delete(row));
                }
                Ordering::Greater => {
                    let row = new_rows.next().expect("peeked");
                    let parent_inserted = parent != 0 && inserted[parent].contains(&row.key[..parent_key_len]);
                    if let Some(sealing) = seal(&sealed, row).filter(|_| !parent_inserted) {
                        return Err(refuse(sealing));
                    }
                    inserted[index].insert(row.key.as_slice());
                    changes[index].push(Diff::Insert(row));
                }
                Ordering::Equal => {
                    let (before, after) = (old_rows.next().expect("peeked"), new_rows.next().expect("peeked"));
                    let sealing = seal(&sealed, before);
                    if before.values != after.values {
                        if let Some(sealing) = sealing {
                            return Err(refuse(sealing));
                        }
                        if let Some(column) = changed_state(table, before, after) {
                            return Err(StoreError::NotThroughEdge { table: table.name.clone(), column: Some(column) });
                        }
                        changes[index].push(Diff::Update(before, after));
                    }
                    if let Some(sealing) = sealing {
                        sealed[index].insert(before.key.as_slice(), sealing);
                    }
                }
            }
        }
    }
    Ok(changes)
}

/// How many tables nest under `table`: they follow it in pre-order.
fn descendants(tables: &[TableSql], table: usize) -> usize {
    let within = |mut index: usize| loop {
        match tables[index].parent {
            Some(parent) if parent == table => return true,
            Some(parent) => index = parent,
            None => return false,
        }
    };
    (table + 1..tables.len()).take_while(|index| within(*index)).count()
}

/// The bytes of every object in `hashes`, taken from `objects`: an event carries every object it
/// sets, so it applies on its own to a receiver holding the resource's earlier state.
fn carried(hashes: BTreeSet<Hash>, mut objects: BTreeMap<Hash, Vec<u8>>) -> Result<BTreeMap<Hash, Vec<u8>>, StoreError> {
    hashes.into_iter().map(|hash| Ok((hash, objects.remove(&hash).ok_or(DecodeError::MissingObject { hash })?))).collect()
}

/// One table's change within an update.
enum Diff<'r> {
    Insert(&'r Row),
    /// The row before, and after.
    Update(&'r Row, &'r Row),
    Delete(&'r Row),
}

#[cfg(test)]
mod tests {
    use flotilla_schema::{ColumnType, KindCode, Layout, Row, Rows, TableRole, Value};

    use super::{diff, Diff};
    use crate::{error::StoreError, sql::KindSql};

    fn row(key: &[i64], value: &str) -> Row {
        Row { key: key.iter().map(|k| Value::Int(*k)).collect(), values: vec![Value::Text(value.into())] }
    }

    fn rows(child: Vec<Row>, grandchild: Vec<Row>) -> Rows {
        Rows { tables: vec![vec![Row { key: vec![], values: vec![] }], child, grandchild], objects: Default::default() }
    }

    fn tables(child: TableRole, grandchild: TableRole) -> KindSql {
        let mut layout = Layout::root("K", KindCode::new("k1"));
        layout.table("items", child, |layout| {
            layout.key(|layout| layout.column("pos", ColumnType::Integer, true));
            layout.column("label", ColumnType::Text, true);
            layout.table("notes", grandchild, |layout| {
                layout.key(|layout| layout.column("pos", ColumnType::Integer, true));
                layout.column("", ColumnType::Text, true);
            });
        });
        KindSql::render(&layout.finish())
    }

    fn summary(changes: &[Vec<Diff<'_>>]) -> Vec<(usize, &'static str, Vec<Value>)> {
        let mut out = Vec::new();
        for (table, changes) in changes.iter().enumerate() {
            for change in changes {
                let (kind, row) = match change {
                    Diff::Insert(row) => ("insert", row),
                    Diff::Update(_, row) => ("update", row),
                    Diff::Delete(row) => ("delete", row),
                };
                out.push((table, kind, row.key.clone()));
            }
        }
        out
    }

    // Behaviour (DESIGN writes): Child rows are inserted, updated and deleted by key; unchanged
    // rows produce no change.
    #[test]
    fn child_rows_diff_by_key() {
        let sql = tables(TableRole::Child, TableRole::Child);
        let old = rows(vec![row(&[0], "a"), row(&[1], "b"), row(&[2], "c")], vec![]);
        let new = rows(vec![row(&[0], "a"), row(&[1], "B"), row(&[3], "d")], vec![]);
        let changes = diff(&sql.tables, &old.tables, &new.tables).expect("diff");
        assert_eq!(
            summary(&changes),
            [(1, "update", vec![Value::Int(1)]), (1, "delete", vec![Value::Int(2)]), (1, "insert", vec![Value::Int(3)])]
        );
    }

    fn refusal(result: Result<Vec<Vec<Diff<'_>>>, StoreError>) -> String {
        match result {
            Err(StoreError::NotThroughEdge { table, column }) => format!("NotThroughEdge {table} {column:?}"),
            other => format!("{:?}", other.map(|changes| summary(&changes))),
        }
    }

    // Behaviour (#3320 ruling 1): a spec edit neither appends to, changes nor removes a records or
    // history row: those move only through an edge (`NotThroughEdge` naming the table).
    #[test]
    fn records_and_history_rows_change_only_through_edges() {
        for role in [TableRole::Records, TableRole::History] {
            let sql = tables(role, TableRole::Child);
            let old = rows(vec![row(&[0], "a")], vec![]);
            for (case, items) in
                [("appended", vec![row(&[0], "a"), row(&[1], "b")]), ("changed", vec![row(&[0], "A")]), ("removed", vec![])]
            {
                let new = rows(items, vec![]);
                assert_eq!(refusal(diff(&sql.tables, &old.tables, &new.tables)), "NotThroughEdge k_items None", "{role:?} {case}");
            }
        }
    }

    // Behaviour (#3320 rulings 1 and 2): a child table nested in a records or history row is part of
    // that row: adding, changing or removing its rows is refused as a change of the row, and so is
    // an append to a records table nested in it.
    #[test]
    fn rows_nested_in_an_existing_record_change_only_through_edges() {
        for (role, nested) in
            [(TableRole::Records, TableRole::Child), (TableRole::History, TableRole::Child), (TableRole::Records, TableRole::Records)]
        {
            let sql = tables(role, nested);
            let old = rows(vec![row(&[0], "a")], vec![row(&[0, 0], "n")]);
            for (case, grandchild) in
                [("added", vec![row(&[0, 0], "n"), row(&[0, 1], "m")]), ("changed", vec![row(&[0, 0], "N")]), ("removed", vec![])]
            {
                let new = rows(vec![row(&[0], "a")], grandchild);
                let refused = refusal(diff(&sql.tables, &old.tables, &new.tables));
                assert!(refused.starts_with("NotThroughEdge k_items"), "{role:?}/{nested:?}: a nested row {case}: {refused}");
            }
        }
    }

    // Behaviour: records nested in a spec child row go with it: removed with a removed row and
    // inserted with an inserted one, but never appended to a kept one.
    #[test]
    fn records_under_a_spec_child_row_go_with_it() {
        let sql = tables(TableRole::Child, TableRole::Records);
        let old = rows(vec![row(&[0], "a")], vec![row(&[0, 0], "n")]);
        let empty = rows(vec![], vec![]);
        let changes = diff(&sql.tables, &old.tables, &empty.tables).expect("cascade allowed");
        assert_eq!(summary(&changes), [(1, "delete", vec![Value::Int(0)]), (2, "delete", vec![Value::Int(0), Value::Int(0)])]);
        let grown = rows(vec![row(&[0], "a"), row(&[1], "b")], vec![row(&[0, 0], "n"), row(&[1, 0], "m")]);
        let changes = diff(&sql.tables, &old.tables, &grown.tables).expect("a new child row brings its records");
        assert_eq!(summary(&changes), [(1, "insert", vec![Value::Int(1)]), (2, "insert", vec![Value::Int(1), Value::Int(0)])]);
        assert_eq!(
            refusal(diff(&sql.tables, &old.tables, &rows(vec![row(&[0], "a")], vec![]).tables)),
            "NotThroughEdge k_items_notes None"
        );
        let appended = rows(vec![row(&[0], "a")], vec![row(&[0, 0], "n"), row(&[0, 1], "m")]);
        assert_eq!(refusal(diff(&sql.tables, &old.tables, &appended.tables)), "NotThroughEdge k_items_notes None");
    }
}

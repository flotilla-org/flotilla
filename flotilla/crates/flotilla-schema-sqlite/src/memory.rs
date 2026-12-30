//! A resource's rows held in memory, moved by its log entries: the same lowering a store runs on
//! its tables, applied to [`Rows`] instead (#4662). A view built this way depends on the log alone.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_schema::{Cause, Event, Hash, KindCode, KindRegistry, Row, Rows, Value};

use crate::{
    effect::Op,
    error::{Malformed, StoreError},
    sql::KindSql,
};

/// Every registered kind's lowering, to move rows held in memory by log entries.
pub struct Lowering {
    kinds: Arc<BTreeMap<KindCode, KindSql>>,
}

impl Lowering {
    pub fn new(kinds: &KindRegistry) -> Self {
        Self::over(Arc::new(kinds.iter().map(|set| (set.code, KindSql::render(set))).collect()))
    }

    pub(crate) fn over(kinds: Arc<BTreeMap<KindCode, KindSql>>) -> Self {
        Self { kinds }
    }

    /// The rows `event` leaves its resource with, from `rows`, the rows it held before: none once
    /// it is deleted or expunged. Refused for an entry its kind's tables cannot hold, or a create of
    /// rows already held. `unread` when the entry marks a closed kind's record unread: it named a
    /// part this build does not declare.
    pub fn apply(&self, rows: Option<Rows>, event: &Event) -> Result<Option<Lowered>, StoreError> {
        let Some(mut lowered) = self.move_rows(rows, event)? else { return Ok(None) };
        lowered.rows.objects.extend(event.effect.objects.iter().map(|(hash, bytes)| (*hash, bytes.clone())));
        forget_unnamed_objects(&mut lowered.rows);
        Ok(Some(lowered))
    }

    /// [`Lowering::apply`] of the rows alone: the documents `event` carries are left where they are.
    pub(crate) fn move_rows(&self, rows: Option<Rows>, event: &Event) -> Result<Option<Lowered>, StoreError> {
        let sql = self.kinds.get(&event.kind).ok_or(StoreError::UnknownKind { code: event.kind })?;
        let (create, delete) = match event.cause {
            Cause::Create => (true, false),
            Cause::Delete => (false, true),
            Cause::Expunge => return Ok(None),
            Cause::Edit | Cause::Edge { .. } => (false, false),
        };
        let sequence = i64::try_from(event.home_seq).map_err(|_| Malformed::Sequence { home_seq: event.home_seq })?;
        let ops = sql.lower(&event.effect, sequence, create, delete)?;
        let mut rows = match (rows, create) {
            (Some(_), true) => return Err(StoreError::Exists { kind: event.kind, name: event.name.clone() }),
            (None, true) => Rows::with_tables(sql.tables.len()),
            (Some(rows), false) => rows,
            (None, false) if delete => return Ok(None),
            (None, false) => return Err(Malformed::Shape { table: sql.tables[0].name.clone() }.into()),
        };
        let mut unread = false;
        for op in ops {
            if matches!(op, Op::Unread) {
                unread = true;
            } else if !apply_op(sql, &mut rows, op)? {
                return Ok(None);
            }
        }
        Ok(Some(Lowered { rows, unread }))
    }
}

/// What an entry leaves a resource held in memory with: see [`Lowering::apply`].
pub struct Lowered {
    pub rows: Rows,
    pub unread: bool,
}

/// Applies `op` to `rows`; false once the resource is deleted.
fn apply_op(sql: &KindSql, rows: &mut Rows, op: Op) -> Result<bool, StoreError> {
    let missing = |table: usize| -> StoreError { Malformed::Shape { table: sql.tables[table].name.clone() }.into() };
    match op {
        Op::Root { values } => rows.tables[0] = vec![Row { key: Vec::new(), values }],
        Op::Insert { table, key, values } => {
            if rows.tables[table].iter().any(|row| row.key == key) {
                return Err(missing(table));
            }
            rows.tables[table].push(Row { key, values });
        }
        Op::Put { table, key, values } => match rows.tables[table].iter_mut().find(|row| row.key == key) {
            Some(row) => row.values = values,
            None => rows.tables[table].push(Row { key, values }),
        },
        Op::Set { table, key, field, values } => {
            let columns = sql.tables[table].fields[field].columns.clone();
            let row = rows.tables[table].iter_mut().find(|row| row.key == key).ok_or_else(|| missing(table))?;
            row.values.splice(columns, values);
        }
        Op::State { table, key, group, members } => {
            let fields = sql.tables[table].groups[group].fields.clone();
            let row = rows.tables[table].iter_mut().find(|row| row.key == key).ok_or_else(|| missing(table))?;
            for (field, values) in fields.into_iter().zip(members) {
                row.values.splice(sql.tables[table].fields[field].columns.clone(), values);
            }
        }
        Op::Delete { table, key } => {
            rows.tables[table].retain(|row| row.key != key);
            // The rows nested in it go with it, as the store's foreign keys take them.
            for nested in descendants(sql, table) {
                rows.tables[nested].retain(|row| !row.key.starts_with(&key));
            }
        }
        Op::DeleteResource => return Ok(false),
        Op::Unread => {}
    }
    Ok(true)
}

/// The tables nested under `table`, at any depth.
pub(crate) fn descendants(sql: &KindSql, table: usize) -> Vec<usize> {
    let mut nested = Vec::new();
    let mut parents = BTreeSet::from([table]);
    for (index, child) in sql.tables.iter().enumerate().skip(table + 1) {
        if child.parent.is_some_and(|parent| parents.contains(&parent)) {
            parents.insert(index);
            nested.push(index);
        }
    }
    nested
}

/// Drops the objects no row names any more, as a store keeps only what its rows name.
fn forget_unnamed_objects(rows: &mut Rows) {
    if rows.objects.is_empty() {
        return;
    }
    let named: BTreeSet<Hash> = rows
        .tables
        .iter()
        .flatten()
        .flat_map(|row| row.key.iter().chain(&row.values))
        .filter_map(|value| match value {
            Value::Object(hash) => Some(*hash),
            _ => None,
        })
        .collect();
    rows.objects.retain(|hash, _| named.contains(hash));
}

//! What a kind's descriptor asks of a record's rows, checked on what a write here leaves: the
//! column types, the rules on a tag's and an optional value's columns, and uniqueness within a
//! record. They are the rules its tables' DDL states ([`crate::render_ddl`]).

use std::collections::BTreeSet;

use flotilla_schema::{ColumnDef, ColumnType, Guard, Row, Rows, Rule, Table, TableSet, Value, When};

use crate::StoreError;

/// Refuses `rows`, one record of `set`'s kind, when a row breaks a rule of its table.
pub(crate) fn check_rows(set: &TableSet, rows: &Rows) -> Result<(), StoreError> {
    for (table, rows) in set.tables.iter().zip(&rows.tables) {
        let refuse = |reason: String| StoreError::Row { table: table.name.clone(), reason };
        for row in rows {
            let cells = table.key.iter().zip(&row.key).chain(table.columns.iter().zip(&row.values));
            for (column, value) in cells {
                if !fits(column, value) {
                    return Err(refuse(format!("column {} takes no such value", column.name)));
                }
            }
            if let Some(guard) = table.guards.iter().find(|guard| !holds(table, guard, row)) {
                return Err(refuse(format!("the columns that go with {} do not match it", guard.column)));
            }
            if let Some(rule) = table.rules.iter().find(|rule| !keeps(table, rule, row)) {
                return Err(refuse(format!("columns {} do not agree", rule.columns().join(", "))));
            }
        }
        for index in set.indexes.iter().filter(|index| index.unique && index.table == table.name) {
            let mut seen = BTreeSet::new();
            for row in rows {
                // The owner is the parent row, as the index leads with its key.
                let owner = &row.key[..table.parent_key().len()];
                let key: Vec<&Value> = index.eq.iter().filter_map(|name| cell(table, row, name)).collect();
                if !key.contains(&&Value::Null) && !seen.insert((owner, key)) {
                    return Err(refuse(format!("two rows of one owner share {}", index.eq.join(", "))));
                }
            }
        }
    }
    Ok(())
}

fn fits(column: &ColumnDef, value: &Value) -> bool {
    match (&column.ty, value) {
        (_, Value::Null) => column.nullable,
        (ColumnType::Bool, Value::Int(value)) => matches!(value, 0 | 1),
        (ColumnType::Integer | ColumnType::Timestamp, Value::Int(_)) => true,
        (ColumnType::Text | ColumnType::Code(_), Value::Text(_)) => true,
        (ColumnType::Blob | ColumnType::Cbor, Value::Blob(_)) => true,
        (ColumnType::Interned(_), Value::Str(_)) => true,
        (ColumnType::Ref, Value::Ref(_)) => true,
        (ColumnType::Frozen, Value::Object(_)) => true,
        _ => false,
    }
}

fn cell<'r>(table: &Table, row: &'r Row, name: &str) -> Option<&'r Value> {
    let key = table.key.iter().position(|column| column.name == name).and_then(|at| row.key.get(at));
    key.or_else(|| table.columns.iter().position(|column| column.name == name).and_then(|at| row.values.get(at)))
}

fn holds(table: &Table, guard: &Guard, row: &Row) -> bool {
    let null = |name: &String| cell(table, row, name).is_none_or(|value| *value == Value::Null);
    let active = match (&guard.when, cell(table, row, &guard.column)) {
        (_, None | Some(Value::Null)) => false,
        (When::Present, Some(_)) => true,
        (When::Is(code), Some(value)) => matches!(value, Value::Text(text) if text == code),
    };
    match active {
        true => !guard.required.iter().any(null) && guard.absent.iter().all(null),
        false => guard.otherwise.iter().all(null),
    }
}

fn keeps(table: &Table, rule: &Rule, row: &Row) -> bool {
    let null = |name: &str| cell(table, row, name).is_none_or(|value| *value == Value::Null);
    match rule {
        Rule::Together(columns) => columns.iter().all(|name| null(name)) || !columns.iter().any(|name| null(name)),
        Rule::AnyOf(columns) => columns.iter().any(|name| !null(name)),
        Rule::Counted { count, needs } => matches!(cell(table, row, count), Some(Value::Int(0))) || !null(needs),
    }
}

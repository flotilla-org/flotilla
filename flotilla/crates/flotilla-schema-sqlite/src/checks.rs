//! What a kind's descriptor asks of a record's rows, checked on what a write here leaves: the
//! column types, the rules on a tag's and an optional value's columns, and uniqueness within a
//! record. They are the rules its tables' DDL states ([`crate::render_ddl`]).

use std::collections::BTreeSet;

use flotilla_schema::{held_code, Cell, ColumnDef, ColumnType, Guard, Rule, Table, TableSet, When};

use crate::{
    engine_state::{Flat, FlatRow},
    StoreError,
};

/// Refuses `record`, of `set`'s kind, when a row breaks a rule of its table.
pub(crate) fn check_rows(set: &TableSet, record: &Flat) -> Result<(), StoreError> {
    for (at, table) in set.tables.iter().enumerate() {
        let refuse = |reason: String| StoreError::Row { table: table.name.clone(), reason };
        for row in record.rows(at) {
            let cells = table.key.iter().zip(row.keys()).chain(table.columns.iter().zip(row.values()));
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
            for row in record.rows(at) {
                // The owner is the parent row, as the index leads with its key.
                let owner: Vec<Cell<'_>> = row.keys().take(table.parent_key().len()).collect();
                let key: Vec<Cell<'_>> = index.eq.iter().filter_map(|name| cell(table, row, name)).collect();
                if !key.contains(&Cell::Null) && !seen.insert((owner, key)) {
                    return Err(refuse(format!("two rows of one owner share {}", index.eq.join(", "))));
                }
            }
        }
    }
    Ok(())
}

fn fits(column: &ColumnDef, value: Cell<'_>) -> bool {
    match (&column.ty, value) {
        (_, Cell::Null) => column.may_lack(),
        (ColumnType::Bool, Cell::Int(value)) => matches!(value, 0 | 1),
        (ColumnType::Integer | ColumnType::Timestamp, Cell::Int(_)) => true,
        (ColumnType::Text, Cell::Text(_)) | (ColumnType::Code(_), Cell::Code(_) | Cell::Text(_)) => true,
        (ColumnType::Blob | ColumnType::Cbor, Cell::Blob(_)) => true,
        (ColumnType::Interned(_), Cell::Str(_)) => true,
        (ColumnType::Ref, Cell::Ref(_)) => true,
        (ColumnType::Frozen, Cell::Object(_)) => true,
        _ => false,
    }
}

fn cell<'r>(table: &Table, row: FlatRow<'r>, name: &str) -> Option<Cell<'r>> {
    let key = table.key.iter().position(|column| column.name == name).and_then(|at| row.key(at));
    key.or_else(|| table.columns.iter().position(|column| column.name == name).and_then(|at| row.value(at)))
}

fn holds(table: &Table, guard: &Guard, row: FlatRow<'_>) -> bool {
    let null = |name: &String| cell(table, row, name).is_none_or(|value| value == Cell::Null);
    let active = match (&guard.when, cell(table, row, &guard.column)) {
        (_, None | Some(Cell::Null)) => false,
        (When::Present, Some(_)) => true,
        (When::Is(code), Some(value)) => matches!(value, Cell::Code(tag) if held_code(tag).as_str() == code),
    };
    match active {
        true => !guard.required.iter().any(null) && guard.absent.iter().all(null),
        false => guard.otherwise.iter().all(null),
    }
}

fn keeps(table: &Table, rule: &Rule, row: FlatRow<'_>) -> bool {
    let null = |name: &str| cell(table, row, name).is_none_or(|value| value == Cell::Null);
    match rule {
        Rule::Together(columns) => columns.iter().all(|name| null(name)) || !columns.iter().any(|name| null(name)),
        Rule::AnyOf(columns) => columns.iter().any(|name| !null(name)),
        Rule::Counted { count, needs } => matches!(cell(table, row, count), Some(Cell::Int(0))) || !null(needs),
    }
}

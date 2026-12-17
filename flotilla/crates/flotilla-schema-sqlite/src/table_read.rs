//! Natural-value reads of a kind's log, the table the views do not hold, and of its observed
//! transitions. The SQL boundary validates every identifier and comparison before preparing a
//! statement, and applies all predicates. Enum columns read as their readable names
//! ([`Table::readable`]): short codes stay in storage and in the SQL below, and filters compare
//! names.
//!
//! A filter is a checked condition in the `rigging-condition` language (#4108), translated through
//! a [`ColumnMap`] of the expressions this module writes: field paths never reach the SQL, and
//! every literal is a parameter.
use crate::{ddl::text_literal, quote_ident, StoreError};
use flotilla_schema::{ColumnDef, ColumnType, Filterable, KindRegistry, Table, Value};
use rigging_condition::{Checked, Column, ColumnMap, Condition, Param, Path};
use rusqlite::{params_from_iter, types::Value as SqlValue, Connection};
use std::collections::BTreeMap;

/// `expression` named: each stored value of `column`'s categories read as its readable name.
/// There is no `ELSE`: a value outside the categories reads as null, never as a code on the wire.
/// None can be stored, as the column's CHECK lists exactly these codes; for the log's `edge`,
/// `from` and `to`, `log_view` already names the codes and its categories map each name to itself.
fn named(expression: String, column: &ColumnDef) -> String {
    if !matches!(column.ty, ColumnType::Code(_)) || column.categories.is_empty() {
        return expression;
    }
    let arms: String =
        column.categories.iter().map(|(value, name)| format!(" WHEN {} THEN {}", text_literal(value), text_literal(name))).collect();
    format!("CASE {expression}{arms} END")
}

pub struct TableRead {
    pub descriptor: Table,
    pub rows: Vec<BTreeMap<String, Value>>,
    pub sequence: u64,
}

/// Each filterable column of a read, by the path the table's [`Filterable`] gives it.
struct Columns {
    fields: Filterable,
    columns: BTreeMap<String, Column>,
}

impl ColumnMap for Columns {
    fn column(&self, path: &Path) -> Option<Column> {
        self.fields.column(path).and_then(|name| self.columns.get(name)).cloned()
    }
}

/// The `WHERE` text of `filter` and its parameters, numbered from `?1`; `1` with none.
fn translate(filter: Option<&Checked<Condition>>, columns: &Columns) -> Result<(String, Vec<SqlValue>), StoreError> {
    let Some(filter) = filter else { return Ok(("1".into(), vec![])) };
    let (sql, params) = filter.to_sql(columns).map_err(|error| StoreError::Stream(format!("filter: {error}")))?;
    let params = params
        .into_iter()
        .map(|param| match param {
            Param::Integer(value) => SqlValue::Integer(value),
            Param::Real(value) => SqlValue::Real(value),
            Param::Text(value) => SqlValue::Text(value),
        })
        .collect();
    Ok((sql, params))
}

/// Every home's last sequence summed: it moves with each entry any home's log adds here.
const SEQUENCE: &str = "SELECT coalesce(sum(last),0) FROM home_sequence";

pub(crate) fn observed(
    conn: &Connection,
    kind: &str,
    home: Option<&str>,
    name: Option<&str>,
) -> Result<Vec<(String, String, u64)>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT v.\"from\",v.\"to\",count(*) FROM log_view v \
         WHERE v.kind=? AND (? IS NULL OR v.home=?) AND v.cause='edge' AND (? IS NULL OR v.name=?) \
         GROUP BY v.\"from\",v.\"to\"",
    )?;
    let edges = statement
        .query_map(rusqlite::params![kind, home, home, name, name], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    Ok(edges)
}

pub(crate) fn read_log(
    conn: &Connection,
    kinds: &KindRegistry,
    name: &str,
    filter: Option<&Checked<Condition>>,
    limit: usize,
) -> Result<TableRead, StoreError> {
    if !(1..=10_001).contains(&limit) {
        return Err(StoreError::Stream("log read requires a bounded limit".into()));
    }
    let root = name.strip_suffix(".log").ok_or_else(|| StoreError::Stream("unknown log table".into()))?;
    let set = kinds.iter().find(|set| set.tables[0].name == root).ok_or_else(|| StoreError::Stream("unknown log kind".into()))?;
    let stored = set.log_projection();
    let descriptor = stored.readable();
    // The outer query reads the projection's readable names, so every column compares as the
    // rows carry it.
    let columns = descriptor
        .key
        .iter()
        .chain(&descriptor.columns)
        .map(|column| {
            let source = if column.name == "sequence" { "home_seq" } else { &column.name };
            (column.name.clone(), Column::Value { expr: quote_ident(source), codes: None })
        })
        .collect();
    let (clause, mut values) = translate(filter, &Columns { fields: descriptor.filterable(), columns })?;
    // The filter's parameters are `?1`…`?n`; the inner query's `kind` and the limit follow.
    let (kind_param, limit_param) = (values.len() + 1, values.len() + 2);
    values.extend([SqlValue::Text(set.code.to_string()), SqlValue::Integer(limit as i64)]);
    let tx = conn.unchecked_transaction()?;
    let sequence = tx.query_row(SEQUENCE, [], |row| row.get(0))?;
    let rows = {
        let projected: Vec<String> = stored
            .key
            .iter()
            .chain(&stored.columns)
            .map(|column| {
                let source = if column.name == "sequence" { "home_seq" } else { &column.name };
                format!("{} AS {}", named(quote_ident(source), column), quote_ident(source))
            })
            .collect();
        let sql = format!(
            "SELECT * FROM (SELECT {} FROM log_view WHERE kind=?{kind_param}) WHERE {clause} ORDER BY home, home_seq LIMIT ?{limit_param}",
            projected.join(","),
        );
        let mut statement = tx.prepare(&sql)?;
        let mapped = statement.query_map(params_from_iter(values), |row| {
            descriptor
                .key
                .iter()
                .chain(&descriptor.columns)
                .enumerate()
                .map(|(index, column)| {
                    let value = match row.get::<_, SqlValue>(index)? {
                        SqlValue::Null => Value::Null,
                        SqlValue::Text(value) => Value::Text(value),
                        SqlValue::Integer(value) => Value::Int(value),
                        _ => return Err(rusqlite::Error::InvalidQuery),
                    };
                    Ok((column.name.clone(), value))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()
        })?;
        mapped.collect::<Result<Vec<_>, _>>()?
    };
    tx.commit()?;
    Ok(TableRead { descriptor, rows, sequence })
}

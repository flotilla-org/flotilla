//! Natural-value reads for self-describing tables. The SQL boundary validates every
//! identifier and comparison before preparing a statement, and applies all predicates.
//! Enum columns read as their readable names ([`Table::readable`]): short codes stay in
//! storage and in the SQL below, and filters compare names.
//!
//! A filter is a checked condition in the `rigging-condition` language (#4108), translated through
//! a [`ColumnMap`] of the expressions this module writes: field paths never reach the SQL, and
//! every literal is a parameter. An address column is matched by its interned id, so `under` and
//! equality search the `strings` table's `UNIQUE(domain, s)` index.
use crate::{ddl::text_literal, quote_ident, StoreError};
use flotilla_schema::{ColumnDef, ColumnType, Described, Filterable, KindRegistry, Part, Table, Value, RESOURCE_NAME_DOMAIN};
use rigging_condition::{Checked, Column, ColumnMap, Condition, InternTable, Param, Path};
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

/// A stored enum column's readable names mapped to their codes, as parameters.
fn codes(column: &ColumnDef) -> Option<BTreeMap<String, Param>> {
    (matches!(column.ty, ColumnType::Code(_)) && !column.categories.is_empty())
        .then(|| column.categories.iter().map(|(code, name)| (name.clone(), Param::Text(code.clone()))).collect())
}

/// Whether a read serves the rows of retired records ([`Described::Retired`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retired {
    /// A listing: a retired record's rows are left out.
    Skip,
    /// A read of records by name, which still finds a retired one.
    Read,
}

/// The statement that reads table `name` of every home this store holds, with `filter` applied, its
/// arguments, and the table it describes.
pub(crate) fn statement(
    kinds: &KindRegistry,
    name: &str,
    filter: Option<&Checked<Condition>>,
    retired: Retired,
) -> Result<(String, Vec<SqlValue>, Table), StoreError> {
    let (set, source) = kinds
        .iter()
        .find_map(|set| set.tables.iter().find(|table| table.name == name).map(|table| (set, table)))
        .ok_or_else(|| StoreError::Stream("unknown table".into()))?;
    let mut table = source.with_natural_references().with_read_fields();
    let mut key = vec![ColumnDef::new("resource.home", ColumnType::Text, false), ColumnDef::new("resource.name", ColumnType::Text, false)];
    for column in &mut key {
        column.add_role("key");
    }
    key.extend(table.key.clone());
    table.key = key;
    let owner = if source.parent.is_none() { "id" } else { set.parent_key_column() };
    let mut expressions = vec![
        "(SELECT s FROM strings WHERE id=i.home) AS \"resource.home\"".into(),
        "(SELECT s FROM strings WHERE id=i.name) AS \"resource.name\"".into(),
    ];
    // What a filter reads: the projected expression, except that an address is matched by its
    // interned id and a stored enum by its code, so SQLite can search their indexes.
    let mut filterable = BTreeMap::from([
        ("resource.home".to_owned(), Column::Value { expr: "(SELECT s FROM strings WHERE id=i.home)".into(), codes: None }),
        ("resource.name".to_owned(), Column::Value { expr: "(SELECT s FROM strings WHERE id=i.name)".into(), codes: None }),
    ]);
    // A record named by its subject's address is matched by its interned name, which is never NULL,
    // so `==`, `in` and `under` search the strings index and then resource_identity's
    // `(kind, name, home)`.
    for mark in &source.described {
        let Described::NamedByAddress { column } = *mark else { continue };
        let strings = InternTable {
            table: "strings".into(),
            id: "id".into(),
            domain_column: "domain".into(),
            text_column: "s".into(),
            domain: RESOURCE_NAME_DOMAIN.to_string(),
        };
        filterable.insert(column.to_owned(), Column::RequiredInterned { expr: "i.name".into(), strings });
    }
    // Each read column's expression, for the computed fields after it.
    let mut read = BTreeMap::new();
    for column in table.key.iter().skip(2).chain(&table.columns) {
        let original = source.key.iter().chain(&source.columns).find(|original| original.name == column.name);
        let expression = if let Some(original) = original {
            let value = format!("t.{}", quote_ident(&original.name));
            match &original.ty {
                ColumnType::Interned(domain) if original.address => {
                    let strings = InternTable {
                        table: "strings".into(),
                        id: "id".into(),
                        domain_column: "domain".into(),
                        text_column: "s".into(),
                        domain: domain.to_string(),
                    };
                    filterable.insert(column.name.clone(), Column::Interned { expr: value.clone(), strings });
                }
                ColumnType::Code(_) => {
                    filterable.insert(column.name.clone(), Column::Value { expr: value.clone(), codes: codes(original) });
                }
                _ => {}
            }
            match original.ty {
                ColumnType::Interned(_) => format!("(SELECT s FROM strings WHERE id={value})"),
                ColumnType::Ref => format!("(SELECT s FROM strings WHERE id=(SELECT name FROM resource_identity WHERE id={value}))"),
                ColumnType::Frozen => format!("(SELECT bytes FROM objects WHERE hash={value})"),
                _ => named(value, original),
            }
        } else if let Some(expression) = read_field(kinds, source, &column.name, &read)? {
            expression
        } else {
            if let Some(reference) = column.name.strip_suffix(".home") {
                format!("(SELECT s FROM strings WHERE id=(SELECT home FROM resource_identity WHERE id=t.{}))", quote_ident(reference))
            } else if let Some(reference) = column.name.strip_suffix(".kind") {
                format!("(SELECT kind FROM resource_identity WHERE id=t.{})", quote_ident(reference))
            } else {
                return Err(StoreError::Stream("unknown reference component".into()));
            }
        };
        filterable.entry(column.name.clone()).or_insert_with(|| Column::Value { expr: expression.clone(), codes: None });
        expressions.push(format!("{expression} AS {}", quote_ident(&column.name)));
        read.insert(column.name.as_str(), expression);
    }
    let table = table.readable();
    let (mut clause, arguments) = translate(filter, &Columns { fields: table.filterable(), columns: filterable })?;
    if source.described.iter().any(|mark| matches!(mark, Described::NamedByAddress { .. })) {
        clause = format!("i.kind={} AND ({clause})", text_literal(set.code.as_str()));
    }
    for mark in &source.described {
        let Described::Withdrawn { column } = *mark else { continue };
        if !source.columns.iter().any(|stored| stored.name == column && stored.ty == ColumnType::Bool) {
            return Err(StoreError::Stream(format!("withdrawn rows' boolean column {column}")));
        }
        clause = format!("NOT t.{} AND ({clause})", quote_ident(column));
    }
    // A record's rows in every table of its kind are owned by its root row, `i`.
    let root = &set.tables[0];
    for mark in root.described.iter().filter(|_| retired == Retired::Skip) {
        let Described::Retired { column, state } = *mark else { continue };
        let code = root
            .columns
            .iter()
            .find(|stored| stored.name == column)
            .and_then(|stored| stored.categories.iter().find(|(_, name)| name == state))
            .map(|(code, _)| code)
            .ok_or_else(|| StoreError::Stream(format!("retired records' state {state} of column {column}")))?;
        clause = format!(
            "(SELECT r.{} FROM {} r WHERE r.id=i.id)<>{} AND ({clause})",
            quote_ident(column),
            quote_ident(&root.name),
            text_literal(code)
        );
    }
    let sql = format!(
        "SELECT {} FROM {} t JOIN resource_identity i ON i.id=t.{} WHERE {clause}",
        expressions.join(","),
        quote_ident(name),
        quote_ident(owner)
    );
    Ok((sql, arguments, table))
}

/// The expression of `name` when one of `source`'s [`Described::NamedByAddress`],
/// [`Described::Joined`] or [`Described::Computed`] marks adds it, from the expressions of the fields before it in `read`.
fn read_field(kinds: &KindRegistry, source: &Table, name: &str, read: &BTreeMap<&str, String>) -> Result<Option<String>, StoreError> {
    let unknown = |what: &str| StoreError::Stream(format!("{what} of read field {name}"));
    for mark in &source.described {
        match *mark {
            Described::Joined { table, on, columns } => {
                let Some((_, column)) = columns.iter().find(|(field, _)| *field == name) else { continue };
                let (set, stored) = kinds
                    .iter()
                    .find_map(|set| {
                        let joined = set.tables.iter().find(|candidate| candidate.name == table && candidate.parent.is_none())?;
                        Some((set, joined.columns.iter().find(|stored| stored.name == *column)?))
                    })
                    .ok_or_else(|| unknown("joined column"))?;
                let value = format!("j.{}", quote_ident(column));
                let value = match stored.ty {
                    ColumnType::Text => value,
                    ColumnType::Ref => format!("(SELECT s FROM strings WHERE id=(SELECT name FROM resource_identity WHERE id={value}))"),
                    _ => return Err(unknown("joined text or reference column")),
                };
                let from = format!("FROM {} j JOIN resource_identity ji ON ji.id=j.id", quote_ident(table));
                return Ok(Some(match on {
                    None => format!("(SELECT {value} {from} WHERE ji.home=i.home AND ji.name=i.name)"),
                    Some(on) => {
                        let on = read.get(on).ok_or_else(|| unknown("earlier field"))?;
                        format!(
                            "(SELECT CASE WHEN count(*)=1 THEN max({value}) END {from} WHERE ji.kind={} AND ji.name=\
                             (SELECT id FROM strings WHERE domain={} AND s={on}))",
                            text_literal(set.code.as_str()),
                            text_literal(RESOURCE_NAME_DOMAIN.as_str()),
                        )
                    }
                }));
            }
            Described::NamedByAddress { column } if column == name => return Ok(Some("(SELECT s FROM strings WHERE id=i.name)".into())),
            Described::Computed { column, parts } if column == name => {
                let mut pieces = Vec::new();
                for part in parts {
                    let field = |field: &str| read.get(field).cloned().ok_or_else(|| unknown("earlier field"));
                    pieces.push(match *part {
                        Part::Text(text) => text_literal(text),
                        Part::Present(present) => format!("CASE WHEN {} IS NOT NULL THEN '' END", field(present)?),
                        Part::Otherwise { field: from, text } => format!("coalesce({},{})", field(from)?, text_literal(text)),
                        Part::Reference(from) => reference(&field(from)?),
                        Part::Field { field: from, after, until } => {
                            let value = field(from)?;
                            let mut text = match after.chars().count() {
                                0 => value,
                                length => format!(
                                    "CASE WHEN substr({value},1,{length})={} THEN substr({value},{}) END",
                                    text_literal(after),
                                    length + 1
                                ),
                            };
                            if let Some(until) = until {
                                let until = text_literal(&until.to_string());
                                text = format!(
                                    "CASE WHEN instr({text},{until})>0 THEN substr({text},1,instr({text},{until})-1) ELSE {text} END"
                                );
                            }
                            text
                        }
                    });
                }
                return Ok(Some(format!("({})", pieces.join("||"))));
            }
            _ => {}
        }
    }
    Ok(None)
}

/// The [`Part::Reference`] of the address `value`: its forge reference when it names a change
/// request or an issue, else the address itself. `r` is the address after its `repo:` segment's
/// name, `tail` the segment after the repository, which must be the last.
fn reference(value: &str) -> String {
    format!(
        "(SELECT CASE WHEN f AND instr(tail,'/')=0 THEN CASE \
           WHEN substr(tail,1,3)='cr:' THEN repo||'!'||substr(tail,4) \
           WHEN substr(tail,1,6)='issue:' THEN repo||'#'||substr(tail,7) \
           ELSE v END ELSE v END \
         FROM (SELECT v,f,replace(substr(r,1,instr(r,'/')-1),'%2F','/') AS repo,\
           CASE WHEN instr(r,'/')>0 THEN substr(r,instr(r,'/')+1) END AS tail \
         FROM (SELECT v,substr(v,1,6)='forge:' AND instr(v,'/repo:')>0 AS f,substr(v,instr(v,'/repo:')+6) AS r \
         FROM (SELECT {value} AS v))))"
    )
}

/// Every home's last sequence summed: it moves with each entry any home's log adds here.
const SEQUENCE: &str = "SELECT coalesce(sum(last),0) FROM home_sequence";

pub(crate) fn read(
    conn: &Connection,
    kinds: &KindRegistry,
    name: &str,
    filter: Option<&Checked<Condition>>,
    retired: Retired,
) -> Result<TableRead, StoreError> {
    let (sql, arguments, table) = statement(kinds, name, filter, retired)?;
    let columns: Vec<_> = table.key.iter().chain(&table.columns).collect();
    let tx = conn.unchecked_transaction()?;
    let sequence = tx.query_row(SEQUENCE, [], |row| row.get(0))?;
    let rows = {
        let mut statement = tx.prepare(&sql)?;
        let mapped = statement.query_map(params_from_iter(arguments), |row| {
            columns
                .iter()
                .enumerate()
                .map(|(index, column)| {
                    let value = match row.get::<_, SqlValue>(index)? {
                        SqlValue::Null => Value::Null,
                        SqlValue::Integer(value) => Value::Int(value),
                        SqlValue::Text(value) => Value::Text(value),
                        SqlValue::Blob(value) => Value::Blob(value),
                        SqlValue::Real(_) => return Err(rusqlite::Error::InvalidQuery),
                    };
                    Ok((column.name.clone(), value))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()
        })?;
        mapped.collect::<Result<Vec<_>, _>>()?
    };
    tx.commit()?;
    Ok(TableRead { descriptor: table, rows, sequence })
}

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

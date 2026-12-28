//! Per-kind statements, rendered once from the descriptor when the store opens. Every statement
//! addresses rows by primary key: the root by `id`, child rows by `owner` plus their key.

use std::{collections::BTreeMap, ops::Range, sync::Arc};

use flotilla_schema::{Code, ColumnDef, ColumnType, FieldColumns, Index, Table, TableRole, TableSet};

use crate::{code_literal, quote_ident, IndexPredicateSql};

pub(crate) struct TableSql {
    pub name: String,
    pub role: TableRole,
    pub parent: Option<usize>,
    /// The field this table stores (empty for the root): how an edge names it.
    pub field: String,
    /// Key columns (excluding the owner), then data columns.
    pub columns: Arc<[ColumnDef]>,
    pub key_len: usize,
    /// How many trailing key columns are this table's own key.
    pub own_key: usize,
    /// Earlier names of `field`, which log entries may use.
    pub field_aliases: Vec<String>,
    /// Earlier column names, old to current, which log entries may use.
    pub aliases: BTreeMap<String, String>,
    pub insert: String,
    /// A `child` or state-data table: the row inserted, or its values replaced, by key. Empty for
    /// other tables.
    pub upsert: String,
    pub delete: String,
    /// Child tables: every row of one owner. The root: the row of one id, version first.
    pub select: String,
    /// Indexes into a row's data values of `state` columns, which only an edge moves.
    pub state_columns: Vec<usize>,
    /// The root's and `records` tables' column-shaped fields, each with the statement an edge
    /// sets it with: the root's also moves the version (`?1`) under the optimistic check.
    pub fields: Vec<FieldSql>,
    /// Each label-plus-data state's label field and data fields, which one statement sets.
    pub groups: Vec<GroupSql>,
}

/// One field an edge sets, and its statement. `columns` indexes the row's data values.
pub(crate) struct FieldSql {
    pub name: String,
    pub columns: Range<usize>,
    pub update: String,
    /// The label-plus-data state the field belongs to (its label or a datum): an index into
    /// [`TableSql::groups`].
    pub group: Option<usize>,
    /// A state's label field: a `state` field that is no datum.
    pub label: bool,
    /// Earlier names of the field, which log entries may use.
    pub aliases: Vec<String>,
}

/// A label-plus-data state's fields (the label field, then its column datums in declaration
/// order, as indexes into [`TableSql::fields`]) and the one statement that sets any of them.
///
/// The per-label CHECK holds after every statement, so a label change and the data it brings or
/// leaves behind are written together. Each field has a flag parameter, then one parameter per
/// column; a column whose field's flag is 0 keeps its value (`CASE WHEN ?flag THEN ?value ELSE
/// "column" END`), so the statement writes exactly the fields an edge names. On the root, `?1` is
/// the new version and the last two parameters the id and the expected version; on a `records`
/// row, the last parameters are the owner and the row's key.
pub(crate) struct GroupSql {
    pub fields: Vec<usize>,
    pub update: String,
}

pub(crate) struct KindSql {
    pub kind: String,
    pub tables: Vec<TableSql>,
    pub root_update_version: String,
    pub root_delete: String,
    pub root_version: String,
    /// The kind's edge codes (`#[store(edges = E)]`): the only `edge` codes its entries carry.
    pub edges: Vec<Code>,
    /// The root state an edge moves, and its label codes: what an entry's `from` and `to` name.
    pub edge_state: Option<(String, Vec<Code>)>,
    /// A closed kind's marking of a record unread, and its read: see [`flotilla_schema::TableSet::closed`].
    pub unread: Option<(String, String)>,
    /// The kind's declared indexes, each root one before a nested one of its name.
    pub indexes: Vec<IndexSql>,
    /// The records whose state is a code its label's column does not declare: every one, over the
    /// kind's rows as no declared index holds them, and record `(id)` if it is one.
    pub undeclared: Option<(String, String)>,
    /// The records of one name (`?1`, its string's id), by home.
    pub named: String,
    /// One held record of the kind at a home: `(home)`.
    pub(crate) any_at: String,
}

/// One declared index, as it is read by its leading columns.
pub(crate) struct IndexSql {
    pub name: String,
    pub table: usize,
    /// Its `eq` columns.
    pub eq: Vec<ColumnDef>,
    /// The ids of the records it holds under its first `n` `eq` columns, in its order, one a row.
    pub under: Vec<String>,
}

impl IndexSql {
    fn render(set: &TableSet, index: &Index) -> Option<IndexSql> {
        let table = set.tables.iter().position(|table| table.name == index.table)?;
        let described = &set.tables[table];
        let column = |name: &String| described.key.iter().chain(&described.columns).find(|column| column.name == *name);
        let columns = index.eq.iter().chain(&index.order).map(column).collect::<Option<Vec<_>>>()?;
        let name = quote_ident(&index.table);
        let owner = format!("{name}.{}", if table == 0 { "\"id\"".to_owned() } else { quote_ident(set.parent_key_column()) });
        // A unique index of a nested table leads with its owner, so it is not read by its columns.
        let by = match index.unique && table > 0 {
            true => String::new(),
            false => format!(" INDEXED BY {}", quote_ident(&index.object_name())),
        };
        let under = |given: usize| {
            let eq = columns[..given].iter().enumerate().map(|(n, column)| format!("{name}.{} = ?{}", quote_ident(&column.name), n + 1));
            let terms: Vec<String> = eq.chain(index.predicate_sql()).collect();
            let terms = if terms.is_empty() { String::new() } else { format!(" WHERE {}", terms.join(" AND ")) };
            let order: Vec<String> = columns[given..].iter().map(|column| order_expr(&name, column)).chain([owner.clone()]).collect();
            // Rows of one record with one key are one row of the index.
            format!("SELECT {owner} FROM {name}{by}{terms} GROUP BY {} ORDER BY {}", order.join(", "), order.join(", "))
        };
        Some(IndexSql {
            name: index.name.clone(),
            table,
            eq: columns[..index.eq.len()].iter().map(|column| (*column).clone()).collect(),
            under: (0..=index.eq.len()).map(under).collect(),
        })
    }
}

/// What orders a column as its logical value: an interned string by itself, a record by its key.
fn order_expr(table: &str, column: &ColumnDef) -> String {
    match column.ty {
        ColumnType::Ref => {
            let name = format!("{table}.{}", quote_ident(&column.name));
            let part =
                |expr: &str, join: &str| format!("(SELECT {expr} FROM \"resource_identity\" AS \"i\"{join} WHERE \"i\".\"id\" = {name})");
            let string = |of: &str| part("\"s\".\"s\"", &format!(" JOIN \"strings\" AS \"s\" ON \"s\".\"id\" = \"i\".\"{of}\""));
            [part("\"i\".\"kind\"", ""), string("name"), string("home")].join(", ")
        }
        _ => select_expr(table, column),
    }
}

/// Interned columns read back as their strings through `strings`' primary key.
/// The outer column is qualified with its table: unqualified, a field named `id` or `s` would
/// resolve to the `strings` column inside the subquery and match the wrong row.
fn select_expr(table: &str, column: &ColumnDef) -> String {
    let name = format!("{table}.{}", quote_ident(&column.name));
    match column.ty {
        ColumnType::Interned(_) => format!("(SELECT \"strings\".\"s\" FROM \"strings\" WHERE \"strings\".\"id\" = {name})"),
        _ => name,
    }
}

fn placeholders(from: usize, count: usize) -> String {
    (from..from + count).map(|n| format!("?{n}")).collect::<Vec<_>>().join(", ")
}

fn assignments(columns: &[ColumnDef], from: usize) -> Vec<String> {
    columns.iter().enumerate().map(|(n, column)| format!("{} = ?{}", quote_ident(&column.name), from + n)).collect()
}

impl KindSql {
    pub(crate) fn render(set: &TableSet) -> KindSql {
        let tables = set.tables.iter().map(|table| TableSql::render(set, table)).collect();
        let root = quote_ident(&set.tables[0].name);
        KindSql {
            kind: set.kind.clone(),
            tables,
            root_update_version: format!("UPDATE {root} SET \"version\" = ?1 WHERE \"id\" = ?2 AND \"version\" = ?3"),
            root_delete: format!("DELETE FROM {root} WHERE \"id\" = ?1 AND \"version\" = ?2"),
            root_version: format!("SELECT \"version\" FROM {root} WHERE \"id\" = ?1"),
            edges: set.edges.clone(),
            edge_state: set.edge_state().map(|(field, codes)| (field.name.clone(), codes)),
            unread: set.closed().then(|| {
                (
                    format!("UPDATE {root} SET \"unread\" = 1 WHERE \"id\" = ?1"),
                    format!("SELECT \"unread\" IS NOT NULL FROM {root} WHERE \"id\" = ?1"),
                )
            }),
            indexes: {
                let mut indexes: Vec<IndexSql> = set.indexes.iter().filter_map(|index| IndexSql::render(set, index)).collect();
                indexes.sort_by_key(|index| index.table > 0);
                indexes
            },
            undeclared: set.edge_state().map(|(field, codes)| {
                let label = quote_ident(&set.tables[0].columns[field.columns.start].name);
                let codes: Vec<String> = codes.into_iter().map(code_literal).collect();
                let every = format!("SELECT \"id\" FROM {root} WHERE {label} NOT IN ({})", codes.join(", "));
                let one = format!("{every} AND \"id\" = ?1");
                (every, one)
            }),
            named: format!(
                "SELECT \"i\".\"id\" FROM \"resource_identity\" AS \"i\" JOIN {root} ON {root}.\"id\" = \"i\".\"id\" \
                 JOIN \"strings\" AS \"h\" ON \"h\".\"id\" = \"i\".\"home\" \
                 WHERE \"i\".\"kind\" = {} AND \"i\".\"name\" = ?1 ORDER BY \"h\".\"s\"",
                code_literal(set.code.0)
            ),
            any_at: format!(
                "SELECT \"i\".\"id\" FROM \"resource_identity\" AS \"i\" CROSS JOIN {root} ON {root}.\"id\" = \"i\".\"id\" \
                 WHERE \"i\".\"home\" = ?1 AND \"i\".\"kind\" = {} LIMIT 1",
                code_literal(set.code.0)
            ),
        }
    }
}

impl TableSql {
    fn render(set: &TableSet, table: &Table) -> TableSql {
        let name = quote_ident(&table.name);
        let columns: Vec<ColumnDef> = table.key.iter().chain(&table.columns).cloned().collect();
        let names: Vec<String> = columns.iter().map(|column| quote_ident(&column.name)).collect();
        let exprs: Vec<String> = columns.iter().map(|column| select_expr(&name, column)).collect();
        let key_names = &names[..table.key.len()];
        let data = &table.columns;
        let (insert, upsert, delete, select) = if table.parent.is_none() {
            (
                format!(
                    "INSERT INTO {name} (\"id\", \"version\"{}) VALUES (?1, ?2{})",
                    prefixed(&names),
                    prefixed_placeholders(3, names.len())
                ),
                String::new(),
                String::new(),
                format!("SELECT \"version\"{} FROM {name} WHERE \"id\" = ?1", prefixed(&exprs)),
            )
        } else {
            let key_match: Vec<String> = key_names.iter().enumerate().map(|(n, key)| format!(" AND {key} = ?{}", n + 2)).collect();
            let owner = quote_ident(set.parent_key_column());
            let insert = format!("INSERT INTO {name} ({owner}{}) VALUES (?1{})", prefixed(&names), prefixed_placeholders(2, names.len()));
            // A collection row is put by its key: inserted, or its values replaced in place, so the
            // rows nested in it stay.
            let upsert = match table.role {
                TableRole::Child | TableRole::State => {
                    let conflict = format!("ON CONFLICT ({owner}{}) DO", prefixed(key_names));
                    if data.is_empty() {
                        format!("{insert} {conflict} NOTHING")
                    } else {
                        let set: Vec<String> = data
                            .iter()
                            .map(|column| {
                                let column = quote_ident(&column.name);
                                format!("{column} = excluded.{column}")
                            })
                            .collect();
                        format!("{insert} {conflict} UPDATE SET {}", set.join(", "))
                    }
                }
                TableRole::Root | TableRole::Records | TableRole::History => String::new(),
            };
            (
                insert,
                upsert,
                format!("DELETE FROM {name} WHERE {owner} = ?1{}", key_match.concat()),
                format!("SELECT {} FROM {name} WHERE {owner} = ?1 ORDER BY {}", exprs.join(", "), key_names.join(", ")),
            )
        };
        let state_columns = table.fields.iter().filter(|field| field.state).flat_map(|field| field.columns.clone()).collect();
        let (mut fields, groups): (Vec<FieldSql>, Vec<GroupSql>) = match table.role {
            TableRole::Root | TableRole::Records => {
                (table.fields.iter().map(|field| FieldSql::render(set, table, field)).collect(), GroupSql::render_all(set, table))
            }
            TableRole::Child | TableRole::History | TableRole::State => (Vec::new(), Vec::new()),
        };
        for (index, group) in groups.iter().enumerate() {
            for &field in &group.fields {
                fields[field].group = Some(index);
            }
        }
        TableSql {
            name: table.name.clone(),
            role: table.role,
            parent: table.parent,
            field: table.field.clone(),
            state_columns,
            fields,
            groups,
            key_len: table.key.len(),
            own_key: table.own_key,
            field_aliases: table.field_aliases.clone(),
            aliases: table.aliases.iter().cloned().collect(),
            columns: columns.into(),
            insert,
            upsert,
            delete,
            select,
        }
    }
}

impl FieldSql {
    fn render(set: &TableSet, table: &Table, field: &FieldColumns) -> FieldSql {
        let name = quote_ident(&table.name);
        let columns = &table.columns[field.columns.clone()];
        let update = if table.parent.is_none() {
            let set = assignments(columns, 2);
            let next = 2 + columns.len();
            format!("UPDATE {name} SET \"version\" = ?1, {} WHERE \"id\" = ?{next} AND \"version\" = ?{}", set.join(", "), next + 1)
        } else {
            let assigned = assignments(columns, 1);
            let owner = 1 + columns.len();
            let key: Vec<String> =
                table.key.iter().enumerate().map(|(n, key)| format!(" AND {} = ?{}", quote_ident(&key.name), owner + 1 + n)).collect();
            format!("UPDATE {name} SET {} WHERE {} = ?{owner}{}", assigned.join(", "), quote_ident(set.parent_key_column()), key.concat())
        };
        FieldSql {
            name: field.name.clone(),
            columns: field.columns.clone(),
            update,
            group: None,
            label: field.is_label(),
            aliases: field.aliases.clone(),
        }
    }
}

impl GroupSql {
    /// One group per label field that has column datums.
    fn render_all(set: &TableSet, table: &Table) -> Vec<GroupSql> {
        table
            .fields
            .iter()
            .enumerate()
            .filter(|(_, field)| field.is_label())
            .filter_map(|(label, field)| {
                let datums = table.fields.iter().enumerate().filter(|(_, datum)| datum.datum_of.as_deref() == Some(field.name.as_str()));
                let mut members = vec![label];
                members.extend(datums.map(|(index, _)| index));
                (members.len() > 1).then(|| GroupSql::render(set, table, members))
            })
            .collect()
    }

    fn render(set: &TableSet, table: &Table, fields: Vec<usize>) -> GroupSql {
        let name = quote_ident(&table.name);
        let root = table.parent.is_none();
        let mut next = if root { 2 } else { 1 };
        let mut sets = Vec::new();
        for &field in &fields {
            let flag = next;
            next += 1;
            for column in &table.columns[table.fields[field].columns.clone()] {
                let column = quote_ident(&column.name);
                sets.push(format!("{column} = CASE WHEN ?{flag} THEN ?{next} ELSE {column} END"));
                next += 1;
            }
        }
        let update = if root {
            format!("UPDATE {name} SET \"version\" = ?1, {} WHERE \"id\" = ?{next} AND \"version\" = ?{}", sets.join(", "), next + 1)
        } else {
            let key: Vec<String> =
                table.key.iter().enumerate().map(|(n, key)| format!(" AND {} = ?{}", quote_ident(&key.name), next + 1 + n)).collect();
            format!("UPDATE {name} SET {} WHERE {} = ?{next}{}", sets.join(", "), quote_ident(set.parent_key_column()), key.concat())
        };
        GroupSql { fields, update }
    }
}

fn prefixed(items: &[String]) -> String {
    items.iter().map(|item| format!(", {item}")).collect()
}

fn prefixed_placeholders(from: usize, count: usize) -> String {
    if count == 0 {
        String::new()
    } else {
        format!(", {}", placeholders(from, count))
    }
}

#[cfg(test)]
mod tests {
    use crate::{render_ddl, CODES_DDL};
    use flotilla_schema::{Code, ColumnType, KindCode, Layout, TableRole};
    use rusqlite::Connection;

    use super::KindSql;
    use crate::shared::SHARED_DDL;

    // Behaviour: an interned column named like a `strings` column (`s`, `id`) still reads its
    // own row's string; unqualified, the subquery would compare `strings` with itself.
    #[test]
    fn interned_columns_named_like_strings_columns_read_their_own_string() {
        let mut layout = Layout::root("Note", KindCode::new("k1"));
        layout.column("s", ColumnType::Interned(Code::new("tx")), true);
        layout.column("id_text", ColumnType::Text, true);
        let set = layout.finish();
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch(&format!("{SHARED_DDL}{CODES_DDL}{}", render_ddl(&set))).expect("ddl");
        conn.execute_batch(
            "INSERT INTO strings (id, domain, s) VALUES (1, 'tx', 'first'), (2, 'tx', 'second'), (3, 'rn', 'n'), (4, 'hm', 'h');
             INSERT INTO resource_identity (id, kind, name, home) VALUES (2, 1, 3, 4);
             INSERT INTO note (id, version, s, id_text) VALUES (2, 1, 1, 'x');",
        )
        .expect("rows");
        let select = &KindSql::render(&set).tables[0].select;
        let s: String = conn.query_row(select, [2], |row| row.get(1)).expect("select");
        assert_eq!(s, "first");
    }

    // Glue: the rendered statements name rows by primary key and bind parameters in the order the
    // runtime passes them (data values, then owner and key).
    #[test]
    fn statements_address_rows_by_primary_key() {
        let mut layout = Layout::root("Convoy", KindCode::new("k2"));
        layout.column("name", ColumnType::Interned(Code::new("tx")), true);
        layout.table("steps", TableRole::Child, |layout| {
            layout.key(|layout| layout.column("pos", ColumnType::Integer, true));
            layout.column("label", ColumnType::Text, true);
        });
        let sql = KindSql::render(&layout.finish());
        let root = &sql.tables[0];
        assert_eq!(root.insert, "INSERT INTO \"convoy\" (\"id\", \"version\", \"name\") VALUES (?1, ?2, ?3)");
        assert!(root.upsert.is_empty(), "the root row changes field by field");
        assert_eq!(
            root.select,
            "SELECT \"version\", (SELECT \"strings\".\"s\" FROM \"strings\" WHERE \"strings\".\"id\" = \"convoy\".\"name\") \
             FROM \"convoy\" WHERE \"id\" = ?1"
        );
        let steps = &sql.tables[1];
        assert_eq!(steps.insert, "INSERT INTO \"convoy_steps\" (\"convoy\", \"pos\", \"label\") VALUES (?1, ?2, ?3)");
        assert_eq!(
            steps.upsert,
            "INSERT INTO \"convoy_steps\" (\"convoy\", \"pos\", \"label\") VALUES (?1, ?2, ?3) \
             ON CONFLICT (\"convoy\", \"pos\") DO UPDATE SET \"label\" = excluded.\"label\""
        );
        assert_eq!(steps.delete, "DELETE FROM \"convoy_steps\" WHERE \"convoy\" = ?1 AND \"pos\" = ?2");
        assert_eq!(
            steps.select,
            "SELECT \"convoy_steps\".\"pos\", \"convoy_steps\".\"label\" FROM \"convoy_steps\" WHERE \"convoy\" = ?1 ORDER BY \"pos\""
        );
    }

    // Glue: an edge's statements: a root field moves the version under the optimistic check and
    // writes only its columns; a records field addresses one row by owner and key.
    #[test]
    fn edge_statements_write_one_field() {
        let mut layout = Layout::root("Convoy", KindCode::new("k2"));
        layout.field("label", false, |layout| layout.column("label", ColumnType::Text, true));
        layout.field("state", true, |layout| {
            layout.column("state", ColumnType::Code(vec!["c1".to_owned(), "c2".to_owned()]), true);
            layout.column("state_since", ColumnType::Timestamp, true);
        });
        layout.table("deliverables", TableRole::Records, |layout| {
            layout.key(|layout| layout.column("pos", ColumnType::Integer, true));
            layout.column("version", ColumnType::Integer, true);
            layout.field("state", true, |layout| layout.column("state", ColumnType::Code(vec!["c1".to_owned(), "c2".to_owned()]), true));
            layout.table("evidence", TableRole::Records, |layout| {
                layout.key(|layout| layout.column("pos", ColumnType::Integer, true));
                layout.column("version", ColumnType::Integer, true);
            });
        });
        let sql = KindSql::render(&layout.finish());
        let (root, deliverables, evidence) = (&sql.tables[0], &sql.tables[1], &sql.tables[2]);
        assert_eq!(root.state_columns, [1, 2]);
        assert_eq!(
            root.fields[1].update,
            "UPDATE \"convoy\" SET \"version\" = ?1, \"state\" = ?2, \"state_since\" = ?3 WHERE \"id\" = ?4 AND \"version\" = ?5"
        );
        assert_eq!(
            deliverables.fields[0].update,
            "UPDATE \"convoy_deliverables\" SET \"state\" = ?1 WHERE \"convoy\" = ?2 AND \"pos\" = ?3"
        );
        assert!(evidence.fields.is_empty());
    }
}

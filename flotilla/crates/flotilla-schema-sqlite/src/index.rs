//! A kind's declared indexes over rows held in memory: the keys a record takes in each, and where a
//! query's arguments fall.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_schema::{code_value, ColumnType, Condition, KindCode, KindRegistry, Row, Rows, TableSet, Value};

/// Where a column of an index lies in its table's rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Key(usize),
    Value(usize),
}

impl Column {
    fn of(self, row: &Row) -> &Value {
        match self {
            Column::Key(at) => &row.key[at],
            Column::Value(at) => &row.values[at],
        }
    }
}

/// One declared index: its table and columns, `eq` then `order`, and its partial predicate.
#[derive(Debug)]
pub struct Plan {
    pub name: String,
    table: usize,
    columns: Vec<Column>,
    /// How many of `columns` are its `eq` columns.
    pub eq: usize,
    /// Each column holds one of its values, or is present when none are named.
    predicate: Vec<(Column, Option<Vec<Value>>)>,
    /// It orders by one integer column.
    integer: bool,
}

impl Plan {
    /// Whether it orders by one integer column, so its keys page by their value.
    pub fn integer_order(&self) -> bool {
        self.integer
    }

    /// The columns after its `eq` columns.
    pub fn order(&self) -> usize {
        self.columns.len() - self.eq
    }
}

/// One record's keys in its kind's indexes: which index, and the key.
pub type Keys = Arc<[(usize, Vec<Value>)]>;

/// Every registered kind's declared indexes.
#[derive(Debug, Default)]
pub struct Plans(BTreeMap<KindCode, Vec<Plan>>);

impl Plans {
    pub fn of(kinds: &KindRegistry) -> Self {
        Self(kinds.iter().map(|set| (set.code, plans(set))).collect())
    }

    /// The keys `rows`, a record of `kind`, takes in its kind's indexes.
    pub fn keys(&self, kind: KindCode, rows: &Rows) -> Keys {
        let Some(plans) = self.0.get(&kind) else { return Arc::from(Vec::new()) };
        let mut keys = Vec::new();
        for (at, plan) in plans.iter().enumerate() {
            for row in rows.tables.get(plan.table).into_iter().flatten() {
                let holds = plan.predicate.iter().all(|(column, codes)| match (column.of(row), codes) {
                    (Value::Null, _) => false,
                    (_, None) => true,
                    (value, Some(codes)) => codes.contains(value),
                });
                let key = (at, plan.columns.iter().map(|column| column.of(row).clone()).collect::<Vec<_>>());
                if holds && !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        Arc::from(keys)
    }

    /// The index named `name` of `kind`: a root index before a nested one of the same name.
    pub fn find(&self, kind: KindCode, name: &str) -> Option<(usize, &Plan)> {
        let plans = self.0.get(&kind)?;
        let named = || plans.iter().enumerate().filter(|(_, plan)| plan.name == name);
        named().find(|(_, plan)| plan.table == 0).or_else(|| named().next())
    }
}

/// `set`'s declared indexes, each column placed in its table's rows.
fn plans(set: &TableSet) -> Vec<Plan> {
    let mut plans = Vec::new();
    for index in &set.indexes {
        let Some(table) = set.tables.iter().position(|table| table.name == index.table) else { continue };
        let place = |name: &str| -> Option<Column> {
            let described = &set.tables[table];
            let key = described.key.iter().position(|column| column.name == name).map(Column::Key);
            key.or_else(|| described.columns.iter().position(|column| column.name == name).map(Column::Value))
        };
        let Some(columns) = index.columns().map(place).collect::<Option<Vec<_>>>() else { continue };
        let predicate = index
            .predicate
            .iter()
            .map(|condition| {
                let column = place(condition.column())?;
                Some(match condition {
                    Condition::In { codes, .. } => (column, Some(codes.iter().map(|code| code_value(*code)).collect())),
                    Condition::NotNull { .. } => (column, None),
                })
            })
            .collect::<Option<Vec<_>>>();
        let Some(predicate) = predicate else { continue };
        let described = &set.tables[table];
        let integer = matches!(index.order.as_slice(), [order] if described.key.iter().chain(&described.columns)
            .any(|column| column.name == *order && !column.nullable && column.ty == ColumnType::Integer));
        plans.push(Plan { name: index.name.clone(), table, columns, eq: index.eq.len(), predicate, integer });
    }
    plans
}

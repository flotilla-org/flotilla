//! The rows route's `where` (#4108): conditions in the `rigging-condition` language, checked
//! against the served description. The SQLite source translates a condition to SQL; resource and
//! derived sources evaluate it over each row, after pushing what the store indexes down.
use super::{
    bad,
    row::{Called, Shape},
    Failure, KEY,
};
use flotilla_schema::{respell, where_operators, ColumnType, Filterable, Table, ADDRESS_DOMAIN};
use flotilla_store::StoreQuery;
use rigging_condition::{CheckError, Checked, Condition, Field, Literal, Operand, Path, Relop, Type, Value as Cell, Variable};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The columns a table's conditions may read. A resource kind's `metadata.labels`, inline CBOR
/// in rows, is the one map: `"k" in metadata.labels` and `metadata.labels["k"]`.
pub(crate) fn fields(table: &Table) -> Filterable {
    let mut fields = table.filterable();
    if table.columns.iter().any(|column| column.name == "metadata.labels" && column.ty == ColumnType::Cbor) {
        let labels = "metadata.labels".parse::<Path>().expect("a path");
        fields.declare("metadata.labels", labels, Type::Map(Box::new(Type::String)), false).expect("labels extend no other column");
    }
    fields
}

/// Lists on each column the operators its type allows (`whereOperators`).
pub(crate) fn describe_operators(table: &mut Table) {
    let fields = fields(table);
    for column in table.key.iter_mut().chain(&mut table.columns) {
        column.properties.insert("whereOperators".into(), json!(where_operators(fields.field_type(&column.name))));
        if let Some(values) = column.properties.get_mut("additionalProperties") {
            values["whereOperators"] = json!(where_operators(Some(&Type::String)));
        }
    }
}

/// The variables a read may bind with `bind.<variable>=<value>` (binnacle#289 ruling 3), each
/// declared for that read's `where` and `scope` only when bound: `row.subject`, the address of
/// the row a subject picker was opened from.
const BINDABLE: &[(&str, Bindable)] = &[("row.subject", || Type::Address)];

/// A bindable variable's type, made when it is declared.
type Bindable = fn() -> Type;

/// Checks a subject parameter's `pick_where` against the table of the kind it picks: it parses,
/// and reads only that table's fields and the variables a read may bind.
pub(crate) fn check_pick(text: &str, table: &Table) -> Result<(), String> {
    let mut schema = fields(table).schema().clone();
    for (name, ty) in BINDABLE {
        let variable = name.parse::<Path>().ok().and_then(|path| Variable::new(path).ok()).expect("a bindable name is a variable");
        schema.insert_variable(variable, ty()).map_err(|error| error.to_string())?;
    }
    let condition = Condition::parse_lenient(text).map_err(|error| error.to_string())?;
    Checked::new(condition, &schema).map(drop).map_err(|error| error.to_string())
}

/// A read's conditions: every `scope` and `where`, conjoined, and each apart.
pub(crate) struct Conditions {
    /// Every `scope` and `where`, conjoined: what the read's rows match. `None` when there is none.
    pub filter: Option<Checked<Condition>>,
    /// Every `scope`, conjoined: what a count's `total` counts.
    pub scope: Option<Checked<Condition>>,
    /// Each `where`, which a field's distinct values skip when it mentions only that field.
    pub clauses: Vec<Clause>,
    /// The bound values, by variable: another value is another query.
    pub bindings: BTreeMap<String, String>,
}

/// One `where` condition, and the one field it mentions, if it mentions just one.
#[derive(Clone)]
pub(crate) struct Clause {
    pub condition: Checked<Condition>,
    pub only: Option<String>,
}

/// Every `scope` and `where` parameter, checked, with each `bind.<variable>` bound. Parsing is
/// lenient (any CEL spelling of a condition in the subset); the cursor binds the canonical text of
/// their conjunction and the bound values.
///
/// A condition reads a renamed column by either name, and a term on a removed column is left out.
/// Each old name it gives is added to `old`.
pub(super) fn parse(params: &[(String, String)], shape: &Shape, old: &mut BTreeSet<String>) -> Result<Conditions, Failure> {
    let (table, fields) = (&shape.table, &shape.fields);
    let mut schema = fields.schema().clone();
    let (mut bindings, mut values) = (BTreeMap::new(), BTreeMap::new());
    for (name, value) in params.iter().filter_map(|(key, value)| Some((key.strip_prefix("bind.")?, value))) {
        let Some((_, ty)) = BINDABLE.iter().find(|(bindable, _)| *bindable == name) else {
            return Err(bad("invalid_request", format!("bind.{name}: no such variable")));
        };
        let variable = name.parse::<Path>().ok().and_then(|path| Variable::new(path).ok()).expect("a bindable name is a variable");
        if values.insert(variable.clone(), Cell::String(value.clone())).is_some() {
            return Err(bad("invalid_request", format!("bind.{name} is given twice")));
        }
        schema.insert_variable(variable, ty()).map_err(|error| bad("invalid_request", format!("bind.{name}: {error}")))?;
        bindings.insert(name.to_owned(), value.clone());
    }
    let mut terms = |parameter: &str| -> Result<Vec<Condition>, Failure> {
        let mut terms = Vec::new();
        for (_, text) in params.iter().filter(|(name, _)| name == parameter) {
            let term = Condition::parse_lenient(text).map_err(|error| bad("invalid_filter", format!("{parameter} {text}: {error}")))?;
            let Some(mut term) = renamed(term, shape, old) else { continue };
            respell_conditions(&mut term, table, fields);
            terms.push(term);
        }
        Ok(terms)
    };
    let (scope, clauses) = (terms("scope")?, terms("where")?);
    let check = |terms: Vec<Condition>| -> Result<Option<Checked<Condition>>, Failure> {
        if terms.is_empty() {
            return Ok(None);
        }
        let checked = Checked::new(Condition::and(terms), &schema).map_err(|error| refusal(error, table))?;
        checked.bind(&values).map(Some).map_err(|error| bad("type_mismatch", error))
    };
    Ok(Conditions {
        filter: check(scope.iter().chain(&clauses).cloned().collect())?,
        scope: check(scope)?,
        clauses: clauses
            .into_iter()
            .map(|term| {
                let only = only(&term, fields);
                Ok(Clause { condition: check(vec![term])?.expect("one term"), only })
            })
            .collect::<Result<_, Failure>>()?,
        bindings,
    })
}

/// `condition` with each column by the name it has now, and without the terms that name a removed
/// one; none when nothing is left. Each old name is added to `old`.
pub(super) fn renamed(condition: Condition, shape: &Shape, old: &mut BTreeSet<String>) -> Option<Condition> {
    let mut condition = match condition {
        Condition::And(terms) => {
            let mut terms: Vec<_> = terms.into_iter().filter_map(|term| renamed(term, shape, old)).collect();
            return if terms.len() > 1 { Some(Condition::And(terms)) } else { terms.pop() };
        }
        condition => condition,
    };
    name_now(&mut condition, shape, old).then_some(condition)
}

/// Names each column of `condition` as it is called now; false when it names a removed one.
fn name_now(condition: &mut Condition, shape: &Shape, old: &mut BTreeSet<String>) -> bool {
    let path = match condition {
        // Every term is renamed, whether or not one before it is of a removed column.
        Condition::And(terms) | Condition::Or(terms) => {
            let mut kept = true;
            for term in terms {
                kept &= name_now(term, shape, old);
            }
            return kept;
        }
        Condition::Not(term) => return name_now(term, shape, old),
        Condition::Has(path) => path,
        Condition::Compare { field, .. }
        | Condition::In { field, .. }
        | Condition::Member { field, .. }
        | Condition::Under { field, .. }
        | Condition::Field(field) => &mut field.path,
        _ => return true,
    };
    let name = path.segments().join(".");
    match shape.called(&name) {
        Called::Before(at) => {
            // A column that cannot be filtered has no path, and is refused by its old name.
            if let Some(now) = shape.fields.path(shape.name(shape.itself(at))) {
                *path = now.clone();
                old.insert(name);
            }
            true
        }
        Called::Removed => {
            old.insert(name);
            false
        }
        Called::Now(_) | Called::Unknown => true,
    }
}

/// Puts the spelling rows hold in place of each literal compared with a column of conditions, a
/// string to `where`: an address literal is read by [`Filterable`]'s schema.
pub(super) fn respell_conditions(condition: &mut Condition, table: &Table, fields: &Filterable) {
    let holds_conditions = |field: &Field| {
        let name = fields.column(&field.path);
        let column = table.key.iter().chain(&table.columns).find(|column| Some(column.name.as_str()) == name);
        column.is_some_and(|column| !column.address && column.ty == ColumnType::Interned(ADDRESS_DOMAIN))
    };
    let operands = match condition {
        Condition::And(terms) | Condition::Or(terms) => {
            return terms.iter_mut().for_each(|term| respell_conditions(term, table, fields));
        }
        Condition::Not(term) => return respell_conditions(term, table, fields),
        Condition::Compare { field, operand, .. } if holds_conditions(field) => std::slice::from_mut(operand),
        Condition::In { field, list } if holds_conditions(field) => list.as_mut_slice(),
        _ => return,
    };
    for operand in operands {
        if let Operand::Literal(Literal::String(text)) = operand {
            if let Some(spelled) = respell(text) {
                *text = spelled;
            }
        }
    }
}

/// The one column `condition` mentions; `None` when it mentions none, several, or a form this
/// walk does not know.
fn only(condition: &Condition, fields: &Filterable) -> Option<String> {
    fn walk<'a>(condition: &'a Condition, columns: &mut Vec<&'a Path>) -> bool {
        match condition {
            Condition::And(terms) | Condition::Or(terms) => terms.iter().all(|term| walk(term, columns)),
            Condition::Not(term) => walk(term, columns),
            Condition::Has(path) => {
                columns.push(path);
                true
            }
            Condition::Compare { field, .. }
            | Condition::In { field, .. }
            | Condition::Member { field, .. }
            | Condition::Under { field, .. }
            | Condition::Field(field) => {
                columns.push(&field.path);
                true
            }
            Condition::Bool(_) => true,
            // `Condition` is `#[non_exhaustive]`: a form rigging adds mentions what this walk
            // cannot see, so the clause always applies.
            _ => false,
        }
    }
    let mut paths = Vec::new();
    if !walk(condition, &mut paths) {
        return None;
    }
    let mut columns = paths.into_iter().map(|path| fields.column(path));
    let first = columns.next()??;
    columns.all(|column| column == Some(first)).then(|| first.to_owned())
}

/// The field a `values` parameter names, if the table can filter it.
pub(crate) fn distinct_field(name: &str, table: &Table, fields: &Filterable) -> Result<(), Failure> {
    if fields.path(name).is_some() {
        return Ok(());
    }
    if table.key.iter().chain(&table.columns).any(|column| column.name == name) {
        Err(bad("unsupported_filter", format!("{name} cannot be filtered")))
    } else {
        Err(bad("unknown_column", name))
    }
}

fn refusal(error: CheckError, table: &Table) -> Failure {
    match &error {
        CheckError::UnknownField(path) => {
            let name = path.segments().join(".");
            if table.key.iter().chain(&table.columns).any(|column| column.name == name) {
                bad("unsupported_filter", format!("{name} cannot be filtered"))
            } else {
                bad("unknown_column", error)
            }
        }
        CheckError::TypeMismatch { .. } | CheckError::OrderingNotAllowed { .. } | CheckError::InvalidLiteral { .. } => {
            bad("type_mismatch", error)
        }
        CheckError::UnknownVariable(_) => bad("invalid_filter", format!("{error}; a string literal is quoted")),
        // `CheckError` is `#[non_exhaustive]`: a variant rigging adds lands here until it is
        // mapped above. Limits and shape errors, and an empty `in` list, are malformed filters.
        _ => bad("invalid_filter", error),
    }
}

/// A JSON cell as a value of `ty`; `None` for null, which is absent.
pub(super) fn cell(ty: &Type, value: &Value) -> Option<Cell> {
    Some(match (ty, value) {
        (Type::Bool, Value::Bool(value)) => Cell::Bool(*value),
        (Type::Int, Value::Number(value)) => Cell::Int(value.as_i64()?),
        (Type::Number, Value::Number(value)) => Cell::Number(value.as_f64()?),
        (Type::String | Type::Enum(_) | Type::Address, Value::String(value)) => Cell::String(value.clone()),
        (Type::Timestamp, Value::String(value)) => {
            let micros = chrono::DateTime::parse_from_rfc3339(value).ok()?.timestamp_micros();
            Cell::Timestamp(rigging_condition::Timestamp::from_unix_micros(micros)?)
        }
        (Type::Map(_), Value::Object(entries)) => Cell::Map(
            entries.iter().filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), Cell::String(value.into())))).collect(),
        ),
        _ => return None,
    })
}

/// The one value `filter` needs `column` to equal, if it is a conjunction with such a term.
pub(crate) fn equal_to<'a>(filter: &'a Checked<Condition>, fields: &Filterable, column: &str) -> Option<&'a str> {
    let terms = match &**filter {
        Condition::And(terms) => terms.as_slice(),
        term => std::slice::from_ref(term),
    };
    terms.iter().find_map(|term| match term {
        Condition::Compare { field: Field { path, key: None }, op: Relop::Eq, operand: Operand::Literal(Literal::String(value)) } => {
            (fields.column(path) == Some(column)).then_some(value.as_str())
        }
        _ => None,
    })
}

/// The equalities among `filter`'s top-level conjuncts that the resource store indexes: a string
/// on a queryable field, or a label value. The store reads a superset of the matching rows, and
/// the condition decides each one.
pub(crate) fn pushdown(filter: Option<&Checked<Condition>>, fields: &Filterable, queryable: &[&str]) -> StoreQuery {
    let mut query = StoreQuery::default();
    let conjuncts = match filter.map(|filter| &**filter) {
        Some(Condition::And(terms)) => terms.as_slice(),
        Some(term) => std::slice::from_ref(term),
        None => &[],
    };
    for term in conjuncts {
        let Condition::Compare { field: Field { path, key }, op: Relop::Eq, operand: Operand::Literal(Literal::String(literal)) } = term
        else {
            continue;
        };
        // A URL is stored with any login the condition does not see.
        if literal.contains("://") {
            continue;
        }
        let target = match (fields.column(path), key) {
            (Some("metadata.labels"), Some(label)) => (&mut query.labels, label.as_str()),
            (Some(column), None) if queryable.contains(&column) => (&mut query.fields, column),
            _ => continue,
        };
        if target.0.get(target.1).is_some_and(|value| value != literal) {
            query.field_values.insert(KEY.into(), vec![]);
        }
        target.0.insert(target.1.into(), literal.clone());
    }
    query
}

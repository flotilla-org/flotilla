//! A Chart Spec's filter with its `bind.<name>` variables bound, and the
//! rows filter it makes with the linked view's.

use std::collections::BTreeMap;

use binnacle_core::{Condition, ConditionKind, ConditionTree, FilterSpec, TextQuery, Value};

/// What a variable's name follows in a value.
pub const BIND_PREFIX: &str = "bind.";

/// The variable a value's whole text names, if it names one.
fn variable(text: &str) -> Option<&str> {
    text.strip_prefix(BIND_PREFIX)
        .filter(|name| !name.is_empty())
}

/// The bound filter, or the names of the variables left unbound.
pub(crate) struct Bound {
    pub filter: FilterSpec,
    pub unbound: Vec<String>,
}

/// Looks variables up, noting the names left unbound.
struct Binder<'a> {
    bindings: &'a BTreeMap<String, Value>,
    unbound: Vec<String>,
}

impl Binder<'_> {
    /// The binding of the variable `text` names; `None` if it names none,
    /// or one left unbound.
    fn value(&mut self, text: &str) -> Option<Value> {
        let name = variable(text)?;
        let bound = self.bindings.get(name).cloned();
        if bound.is_none() && !self.unbound.iter().any(|u| u == name) {
            self.unbound.push(name.to_owned());
        }
        bound
    }

    /// The text a whole-text variable is bound to; `None` for one bound
    /// to a blank, whose condition is dropped.
    fn text(&mut self, text: &str) -> Option<String> {
        match self.value(text) {
            Some(Value::Text(t)) => Some(t),
            Some(Value::Blank) => None,
            None => Some(text.to_owned()),
        }
    }

    fn query(&mut self, query: &TextQuery) -> Option<TextQuery> {
        let mut query = query.clone();
        query.text = self.text(&query.text)?;
        Some(query)
    }
}

/// `filter`'s Conditions with each variable replaced by its binding. A
/// variable is a whole value whose text is `bind.<name>`: a OneOf element,
/// a Text Query's text or a Native condition. Text inside a longer value is
/// never read. A Comparison's scalars are numbers or dates, so they hold
/// none. A Text Query or Native condition whose variable is bound to a
/// blank is dropped, so a blank binding there narrows nothing, as the
/// "any" choice of a dashboard's picker; in a OneOf a blank keeps the
/// blank rows, as it does written out. The quick filter is not read: a
/// Drill-Down Spec carries only Conditions, so a chart filtered by a quick
/// query could not drill into the rows it drew.
pub(crate) fn bind(filter: &FilterSpec, bindings: &BTreeMap<String, Value>) -> Bound {
    let mut binder = Binder {
        bindings,
        unbound: Vec::new(),
    };
    // A Condition Tree is a flat `All` today, so its conditions are all
    // there is to carry over.
    let conditions: Vec<Condition> = (filter.conditions.conditions().iter())
        .filter_map(|c| {
            let kind = match &c.kind {
                ConditionKind::Text(q) => ConditionKind::Text(binder.query(q)?),
                ConditionKind::OneOf(values) => ConditionKind::OneOf(
                    (values.iter())
                        .map(|v| match v {
                            Value::Text(t) => binder.value(t).unwrap_or_else(|| v.clone()),
                            Value::Blank => Value::Blank,
                        })
                        .collect(),
                ),
                ConditionKind::Native(n) => ConditionKind::Native(binder.text(n)?),
                other => other.clone(),
            };
            let mut c = c.clone();
            c.kind = kind;
            Some(c)
        })
        .collect();
    let mut unbound = binder.unbound;
    unbound.sort();
    Bound {
        filter: FilterSpec::default().with_conditions(ConditionTree::from(conditions)),
        unbound,
    }
}

/// The rows filter a chart asks for: the linked view's conditions, then its
/// own bound filter's. Every filter in force is a Condition, so a
/// Drill-Down Spec can carry them all.
pub(crate) fn rows_filter(linked: &[Condition], own: FilterSpec) -> FilterSpec {
    let conditions: Vec<Condition> = (linked.iter().cloned())
        .chain(own.conditions.conditions().iter().cloned())
        .collect();
    FilterSpec::default().with_conditions(ConditionTree::from(conditions))
}

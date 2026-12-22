//! A projection of rows by resource into views scoped to a project, each view's sequence moving
//! only when its rows do: standing roles and Project repositories are both served this way.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

use flotilla_protocol::{QueryChanges, QueryScope, ResourceRef, ResultDelta, ResultSet, ResultSetState, Rows};

/// A row a [`ScopedProjection`] holds: keyed by its resource, in a view's scope or not.
pub trait ScopedRow: Clone + PartialEq {
    /// The resource the row is of.
    fn resource(&self) -> &ResourceRef;
    /// Whether the row belongs in the view scoped to `scope`.
    fn in_scope(&self, scope: &QueryScope) -> bool;
    /// The order a view lists its rows in.
    fn order(left: &Self, right: &Self) -> Ordering;
    /// A view's rows, as its result set carries them.
    fn rows(scope: Option<QueryScope>, rows: Vec<Self>) -> Rows;
    /// A view's changes, as its delta carries them.
    fn changes(scope: Option<QueryScope>, changed: Vec<Self>, removed: Vec<ResourceRef>) -> QueryChanges;
}

/// Rows by resource, and the views materialized from them with the sequence each last published.
#[derive(Debug)]
pub struct ScopedProjection<R> {
    rows: HashMap<ResourceRef, R>,
    sets: HashMap<Option<QueryScope>, (u64, HashMap<ResourceRef, R>)>,
}

impl<R> Default for ScopedProjection<R> {
    fn default() -> Self {
        Self { rows: HashMap::new(), sets: HashMap::new() }
    }
}

impl<R: ScopedRow> ScopedProjection<R> {
    /// Holds `rows` in place of those held, returning each view's delta: the unscoped view's and
    /// every scoped view read so far, those whose rows did not move publishing none.
    pub fn replace_rows(&mut self, rows: Vec<R>) -> Vec<ResultDelta> {
        self.rows = rows.into_iter().map(|row| (row.resource().clone(), row)).collect();
        let mut scopes = self.sets.keys().cloned().collect::<HashSet<_>>();
        scopes.insert(None);
        let mut scopes = scopes.into_iter().collect::<Vec<_>>();
        scopes.sort_by_key(|scope| scope.as_ref().map(|scope| (scope.namespace.clone(), scope.name.clone())));
        scopes.into_iter().filter_map(|scope| self.recompute(scope)).collect()
    }

    /// The view scoped to `scope`, materialized at sequence 0 on its first read.
    pub fn result_set(&mut self, scope: &Option<QueryScope>) -> ResultSet {
        let held = &self.rows;
        let (seq, rows) = self.sets.entry(scope.clone()).or_insert_with(|| (0, materialize(held, scope)));
        let mut rows = rows.values().cloned().collect::<Vec<_>>();
        rows.sort_by(R::order);
        ResultSet { seq: *seq, rows: R::rows(scope.clone(), rows), state: ResultSetState::default() }
    }

    fn recompute(&mut self, scope: Option<QueryScope>) -> Option<ResultDelta> {
        let replacement = materialize(&self.rows, &scope);
        let (seq, previous) = self.sets.remove(&scope).unwrap_or_default();
        let changed = replacement
            .iter()
            .filter(|(reference, row)| previous.get(*reference) != Some(*row))
            .map(|(_, row)| row.clone())
            .collect::<Vec<_>>();
        let removed = previous.keys().filter(|reference| !replacement.contains_key(*reference)).cloned().collect::<Vec<_>>();
        if changed.is_empty() && removed.is_empty() {
            self.sets.insert(scope, (seq, previous));
            return None;
        }
        let seq = seq.saturating_add(1);
        self.sets.insert(scope.clone(), (seq, replacement));
        Some(ResultDelta { seq, changes: R::changes(scope, changed, removed), state: None })
    }
}

/// The rows of `rows` in the view scoped to `scope`.
fn materialize<R: ScopedRow>(rows: &HashMap<ResourceRef, R>, scope: &Option<QueryScope>) -> HashMap<ResourceRef, R> {
    rows.iter()
        .filter(|(_, row)| scope.as_ref().is_none_or(|scope| row.in_scope(scope)))
        .map(|(reference, row)| (reference.clone(), row.clone()))
        .collect()
}

//! Standing project roles, keyed by their `ConvoyEnsure` declaration.
//!
//! Ensures are replicated definitions, so the Aggregator's replica-aware read
//! already yields the fleet view: there is no local/replica split to merge.
//! Project views filter by the declaration's own `project_ref`; they need no
//! repository catalog.

use std::cmp::Ordering;

use flotilla_protocol::{QueryChanges, QueryScope, ResourceRef, Rows, StandingRoleRow};

use crate::scoped_rows::{ScopedProjection, ScopedRow};

/// The standing roles, by their declarations.
pub type StandingRoleProjection = ScopedProjection<StandingRoleRow>;

impl ScopedRow for StandingRoleRow {
    fn resource(&self) -> &ResourceRef {
        &self.resource
    }

    /// A project's view holds the roles its declarations name it for, by name or namespaced.
    fn in_scope(&self, scope: &QueryScope) -> bool {
        self.resource.namespace == scope.namespace
            && (self.project_ref == scope.name || self.project_ref == format!("{}/{}", scope.namespace, scope.name))
    }

    fn order(left: &Self, right: &Self) -> Ordering {
        (&left.resource.namespace, &left.project_ref, &left.role, &left.resource.host).cmp(&(
            &right.resource.namespace,
            &right.project_ref,
            &right.role,
            &right.resource.host,
        ))
    }

    fn rows(scope: Option<QueryScope>, rows: Vec<Self>) -> Rows {
        Rows::StandingRoles { scope, rows }
    }

    fn changes(scope: Option<QueryScope>, changed: Vec<Self>, removed: Vec<ResourceRef>) -> QueryChanges {
        QueryChanges::StandingRoles { scope, changed, removed }
    }
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::{QueryId, QueryScope, ResourceRef, StandingRoleRow};

    use super::*;

    fn role(project: &str, role: &str) -> StandingRoleRow {
        StandingRoleRow::builder()
            .resource(ResourceRef::new("flotilla.work/v1", "ConvoyEnsure", "flotilla", format!("ensure-{project}-{role}")))
            .project_ref(project)
            .role(role)
            .build()
    }

    #[test]
    fn unscoped_view_publishes_changes_and_removals_with_contiguous_sequences() {
        let mut projection = StandingRoleProjection::default();
        let added = projection.replace_rows(vec![role("flotilla", "governor")]);
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].seq, 1);
        assert_eq!(added[0].query(), QueryId::StandingRoles { scope: None });

        assert!(projection.replace_rows(vec![role("flotilla", "governor")]).is_empty(), "unchanged rows emit nothing");

        let removed = projection.replace_rows(vec![]);
        assert_eq!(removed[0].seq, 2);
        assert_eq!(removed[0].changes.removed_resources().map(<[_]>::len), Some(1));
    }

    #[test]
    fn project_view_filters_by_declared_project() {
        let mut projection = StandingRoleProjection::default();
        let scope = Some(QueryScope::new("flotilla", "andamento"));
        assert!(projection.result_set(&scope).rows.is_empty());

        let deltas = projection.replace_rows(vec![role("flotilla", "governor"), role("andamento", "governor")]);
        let scoped = deltas.iter().find(|delta| delta.query() == QueryId::StandingRoles { scope: scope.clone() }).expect("scoped delta");
        let changed = scoped.changes.as_standing_roles().expect("standing role rows");
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].project_ref, "andamento");
        assert_eq!(projection.result_set(&None).rows.len(), 2);
    }
}

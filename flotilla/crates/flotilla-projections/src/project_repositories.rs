//! Authoritative Project repository definitions, including known-empty Projects.
//!
//! The Aggregator reads Projects through the replica-aware resolver. Scoped
//! views filter on the Project identity, independent of activity.

use std::cmp::Ordering;

use flotilla_protocol::{ProjectRepositoriesRow, QueryChanges, QueryScope, ResourceRef, Rows};

use crate::scoped_rows::{ScopedProjection, ScopedRow};

/// The Projects' repositories, by Project.
pub type ProjectRepositoryProjection = ScopedProjection<ProjectRepositoriesRow>;

impl ScopedRow for ProjectRepositoriesRow {
    fn resource(&self) -> &ResourceRef {
        &self.resource
    }

    /// A project's view holds that Project alone.
    fn in_scope(&self, scope: &QueryScope) -> bool {
        self.resource.namespace == scope.namespace && self.resource.name == scope.name
    }

    fn order(left: &Self, right: &Self) -> Ordering {
        (&left.resource.namespace, &left.resource.name).cmp(&(&right.resource.namespace, &right.resource.name))
    }

    fn rows(scope: Option<QueryScope>, rows: Vec<Self>) -> Rows {
        Rows::ProjectRepositories { scope, rows }
    }

    fn changes(scope: Option<QueryScope>, changed: Vec<Self>, removed: Vec<ResourceRef>) -> QueryChanges {
        QueryChanges::ProjectRepositories { scope, changed, removed }
    }
}

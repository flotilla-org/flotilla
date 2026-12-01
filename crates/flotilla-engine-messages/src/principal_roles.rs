//! The person roles' inboxes under each declared project (#3108), read from the engine's resident
//! Project declarations.

use std::collections::BTreeSet;

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_resources::{Project, ProjectSpec, ResourceError};
use flotilla_store::kind_ports::KindListed;

use crate::roles;

/// The person roles' inboxes under every project declared in `namespace`, and under the namespace
/// itself: a namespace no Project declares counts as one, as a convoy with no project is addressed
/// under its namespace.
pub(crate) async fn inboxes(projects: &dyn KindListed<Project>, namespace: &str) -> Result<BTreeSet<Address>, ResourceError> {
    let declared = projects.definitions(namespace).await?;
    let mut inboxes: BTreeSet<Address> =
        declared.iter().flat_map(|project| project_inboxes(&project.metadata.name, Some(&project.spec))).collect();
    if !declared.iter().any(|project| project.metadata.name == namespace) {
        inboxes.extend(project_inboxes(namespace, None));
    }
    Ok(inboxes)
}

/// The inboxes of each person role under `project`, and of each role its own charter declares a
/// principal holds. Declarations stay local: an inherited role shape names no holder in a child.
fn project_inboxes(project: &str, spec: Option<&ProjectSpec>) -> BTreeSet<Address> {
    let Ok(address) = Address::project(project) else {
        tracing::debug!(%project, "a project with no address has no person inboxes");
        return BTreeSet::new();
    };
    let declared = spec.into_iter().flat_map(|spec| {
        spec.role_definitions.iter().filter(|(_, definition)| definition.principal.is_some()).map(|(role, _)| role.as_str())
    });
    roles::PERSON_ROLES
        .iter()
        .map(|role| role.name)
        .chain(declared)
        .filter_map(|role| match address.child(AddressKind::Role, role) {
            Ok(inbox) => Some(inbox),
            Err(error) => {
                tracing::debug!(%project, %role, %error, "a person role with no address");
                None
            }
        })
        .collect()
}

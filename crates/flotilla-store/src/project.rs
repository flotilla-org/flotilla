use std::collections::BTreeMap;

use flotilla_resources::*;

pub async fn resolve_project_issue_sources(
    repositories: &dyn crate::kind_ports::KindKeyed<Repository>,
    namespace: &str,
    project: &ProjectSpec,
) -> IssueSourceResolution {
    let mut inventory = BTreeMap::new();
    for member in &project.repositories {
        inventory
            .insert(member.repo.to_string(), repositories.get_read(namespace, &member.repo.to_string()).await.map(|record| record.object));
    }
    resolve_project_issue_sources_from_inventory(&inventory, project)
}

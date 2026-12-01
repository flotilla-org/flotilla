use std::{collections::BTreeMap, sync::Arc};

use flotilla_resources::role_cascade::project_charter_revision;

use crate::{
    kind_ports::{KindKeyed, KindListed},
    *,
};

/// The definitions Project cascades and the Project hierarchy are read from.
#[derive(Clone)]
pub struct CascadeSources {
    pub projects: Arc<dyn KindListed<Project>>,
    pub designations: Arc<dyn KindKeyed<FleetDesignation>>,
    pub crew_defaults: Arc<dyn KindListed<CrewDefaults>>,
}

impl CascadeSources {
    /// The fleet's Project, as the FleetDesignation names it; none before the fleet is designated.
    pub async fn fleet(&self, namespace: &str) -> Result<Option<String>, ResourceError> {
        match self.designations.get(namespace, crate::FLEET_DESIGNATION_NAME).await {
            Ok(designation) => Ok(Some(designation.spec.project)),
            Err(ResourceError::NotFound { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The Project hierarchy, unvalidated, so an operator can inspect and repair a graph made
    /// invalid by concurrent declarations: ancestors still report cycles or missing parents, and
    /// descendants follow edges safely.
    pub async fn hierarchy_for_inspection(&self, namespace: &str) -> Result<ProjectHierarchy, ResourceError> {
        let projects = self.projects.definitions(namespace).await?;
        let fleet = self.fleet(namespace).await?;
        let declared = projects.into_iter().map(|project| (project.metadata.name, project.spec.parent)).collect();
        let hierarchy = ProjectHierarchy::from_declared(declared, fleet);
        if let Some(fleet) = hierarchy.fleet() {
            if hierarchy.parent(fleet).is_err() {
                tracing::warn!(namespace, fleet_project = %fleet, "FleetDesignation references an undeclared Project");
            }
        }
        Ok(hierarchy)
    }

    /// `project_name`'s cascade: root and ancestor CrewDefaults through the same graph as
    /// supervision.
    pub async fn cascade(&self, namespace: &str, project_name: &str, project: &ProjectSpec) -> Result<ResolvedCascade, ResourceError> {
        CascadeDeclarations::load(self, namespace).await?.resolve(project_name, project)
    }
}

/// The declarations every Project's cascade resolves from, read once so that a pass resolving
/// many Projects' cascades reads them once.
pub struct CascadeDeclarations {
    projects: Vec<ResourceObject<Project>>,
    specs: BTreeMap<String, ProjectSpec>,
    hierarchy: ProjectHierarchy,
    defaults: Vec<(String, CrewDefaultsSpec)>,
}

impl CascadeDeclarations {
    pub async fn load(sources: &CascadeSources, namespace: &str) -> Result<Self, ResourceError> {
        let projects = sources.projects.definitions(namespace).await?;
        let fleet = sources.fleet(namespace).await?;
        let specs: BTreeMap<_, _> = projects.iter().map(|object| (object.metadata.name.clone(), object.spec.clone())).collect();
        let hierarchy =
            ProjectHierarchy::from_declared(specs.iter().map(|(name, spec)| (name.clone(), spec.parent.clone())).collect(), fleet);
        let defaults = sources
            .crew_defaults
            .definitions(namespace)
            .await?
            .into_iter()
            .map(|defaults| (defaults.metadata.name, defaults.spec))
            .collect::<Vec<_>>();
        Ok(Self { projects, specs, hierarchy, defaults })
    }

    /// The declared Projects.
    pub fn projects(&self) -> &[ResourceObject<Project>] {
        &self.projects
    }

    /// The Project hierarchy, unvalidated, as an inspection reads it.
    pub fn hierarchy(&self) -> &ProjectHierarchy {
        &self.hierarchy
    }

    /// `project_name`'s cascade, its local content and revision from the declared Project, or
    /// from `project` when none is declared.
    pub fn resolve(&self, project_name: &str, project: &ProjectSpec) -> Result<ResolvedCascade, ResourceError> {
        let charter_commit = self.projects.iter().find(|object| object.metadata.name == project_name).and_then(project_charter_revision);
        let local = self.specs.get(project_name).unwrap_or(project);
        let mut resolved = ResolvedCascade::from_specs(&self.hierarchy, &self.specs, &self.defaults, project_name, local)?;
        resolved.charter_commit = charter_commit;
        Ok(resolved)
    }
}

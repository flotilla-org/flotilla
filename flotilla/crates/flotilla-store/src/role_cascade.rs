use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_resources::role_cascade::project_charter_revision;
use flotilla_resources::unreadable::{self, UnreadableRecord};

use crate::{
    kind_ports::{KindKeyed, KindListed, KindQueried},
    *,
};

/// What one Project's cascade is read from, each record by its key: the Project and its ancestors
/// by name, and the CrewDefaults bound to that chain.
#[derive(Clone)]
pub struct CascadeSources {
    pub projects: Arc<dyn KindKeyed<Project>>,
    pub designations: Arc<dyn KindKeyed<FleetDesignation>>,
    pub crew_defaults: Arc<dyn KindQueried<CrewDefaults>>,
}

impl CascadeSources {
    /// The fleet's Project, as the FleetDesignation names it; none before the fleet is designated.
    pub async fn fleet(&self, namespace: &str) -> Result<Option<String>, ResourceError> {
        fleet_project(&*self.designations, namespace).await
    }

    /// `project_name`'s cascade: root and ancestor CrewDefaults through the same graph as
    /// supervision.
    pub async fn cascade(&self, namespace: &str, project_name: &str, project: &ProjectSpec) -> Result<ResolvedCascade, ResourceError> {
        self.chain(namespace, project_name).await?.resolve(project_name, project)
    }

    /// The declarations `project_name`'s cascade resolves from: the Project and each ancestor its
    /// parents name, read until a parent is undeclared or repeats, and the CrewDefaults bound to
    /// the fleet layer or to one of them. Its hierarchy holds that chain alone.
    pub async fn chain(&self, namespace: &str, project_name: &str) -> Result<CascadeDeclarations, ResourceError> {
        let fleet = self.fleet(namespace).await?;
        let mut projects = Vec::new();
        let mut next = Some(project_name.to_owned());
        while let Some(name) = next.take() {
            if projects.iter().any(|project: &ResourceObject<Project>| project.metadata.name == name) {
                break;
            }
            let project = match self.projects.get(namespace, &name).await {
                Ok(project) => project,
                Err(ResourceError::NotFound { .. }) => break,
                Err(error) => return Err(error),
            };
            next = project.spec.parent.clone().or_else(|| fleet.clone().filter(|fleet| *fleet != name));
            projects.push(project);
        }
        let chain: BTreeSet<_> = projects.iter().map(|project| project.metadata.name.clone()).collect();
        let bound = StoreQuery {
            any_of: Some(vec![
                StoreQuery {
                    field_values: BTreeMap::from([("spec.project_ref".into(), chain.into_iter().collect())]),
                    ..Default::default()
                },
                StoreQuery { missing_fields: BTreeSet::from(["spec.project_ref".into()]), ..Default::default() },
            ]),
            ..Default::default()
        };
        let defaults = selected_definitions(&*self.crew_defaults, namespace, bound).await?;
        let unread = UnreadableLayers::read(&*self.projects, &*self.crew_defaults).await?;
        Ok(CascadeDeclarations::new(projects, fleet, defaults, unread))
    }
}

/// Every Project and CrewDefaults declared, read whole: for the operator's views of the hierarchy
/// and the readers that resolve many Projects' cascades at once, never a controller.
#[derive(Clone)]
pub struct CascadeCatalog {
    pub projects: Arc<dyn KindListed<Project>>,
    pub designations: Arc<dyn KindKeyed<FleetDesignation>>,
    pub crew_defaults: Arc<dyn KindListed<CrewDefaults>>,
}

impl CascadeCatalog {
    /// The Project hierarchy, unvalidated, so an operator can inspect and repair a graph made
    /// invalid by concurrent declarations: ancestors still report cycles or missing parents, and
    /// descendants follow edges safely.
    pub async fn hierarchy_for_inspection(&self, namespace: &str) -> Result<ProjectHierarchy, ResourceError> {
        let projects = self.projects.definitions(namespace).await?;
        let fleet = fleet_project(&*self.designations, namespace).await?;
        let declared = projects.into_iter().map(|project| (project.metadata.name, project.spec.parent)).collect();
        let hierarchy = ProjectHierarchy::from_declared(declared, fleet);
        if let Some(fleet) = hierarchy.fleet() {
            if hierarchy.parent(fleet).is_err() {
                tracing::warn!(namespace, fleet_project = %fleet, "FleetDesignation references an undeclared Project");
            }
        }
        Ok(hierarchy)
    }

    /// Its keyed sources, for the cascade of one Project.
    pub fn sources(&self) -> CascadeSources {
        CascadeSources {
            projects: Arc::clone(&self.projects) as Arc<dyn KindKeyed<Project>>,
            designations: Arc::clone(&self.designations),
            crew_defaults: Arc::clone(&self.crew_defaults) as Arc<dyn KindQueried<CrewDefaults>>,
        }
    }
}

async fn fleet_project(designations: &dyn KindKeyed<FleetDesignation>, namespace: &str) -> Result<Option<String>, ResourceError> {
    match designations.get(namespace, crate::FLEET_DESIGNATION_NAME).await {
        Ok(designation) => Ok(Some(designation.spec.project)),
        Err(ResourceError::NotFound { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The definitions `selection` selects among the stored ones, each merged across the homes
/// declaring it; a built-in is never stored, so never selected.
pub async fn selected_definitions<R: Resource>(
    records: &dyn KindQueried<R>,
    namespace: &str,
    selection: StoreQuery,
) -> Result<Vec<ResourceObject<R>>, ResourceError> {
    let names: BTreeSet<_> = records
        .query(namespace, &StoreQuery { include_replicas: true, ..selection })
        .await?
        .into_iter()
        .map(|read| read.object.metadata.name)
        .collect();
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let merged = StoreQuery { merged_definitions: true, suppress_self_origin: false, ..StoreQuery::names(names, true) };
    let mut resolved = BTreeMap::new();
    for read in records.query(namespace, &merged).await? {
        resolved.entry(read.object.metadata.name.clone()).or_insert(read.object);
    }
    Ok(resolved.into_values().collect())
}

/// The declarations Project cascades resolve from, read once so that a pass resolving many
/// Projects' cascades reads them once.
pub struct CascadeDeclarations {
    projects: Vec<ResourceObject<Project>>,
    specs: BTreeMap<String, ProjectSpec>,
    hierarchy: ProjectHierarchy,
    defaults: Vec<(String, CrewDefaultsSpec)>,
    unread: UnreadableLayers,
}

/// The Projects and CrewDefaults this build cannot read (#5339), which a cascade they may be a
/// layer of is refused for.
#[derive(Default)]
pub struct UnreadableLayers {
    projects: Vec<UnreadableRecord>,
    defaults: Vec<UnreadableRecord>,
}

impl UnreadableLayers {
    pub async fn read(projects: &dyn KindKeyed<Project>, defaults: &dyn KindKeyed<CrewDefaults>) -> Result<Self, ResourceError> {
        Ok(Self { projects: projects.unreadable().await?, defaults: defaults.unreadable().await? })
    }

    /// Refuses the cascade of `project_name`, declared as `project`, while one of its layers in
    /// `hierarchy` is unreadable: a Project it descends from, or defaults bound to one of them or,
    /// as far as they read, to the fleet.
    pub fn refuse(&self, hierarchy: &ProjectHierarchy, project_name: &str, project: &ProjectSpec) -> Result<(), String> {
        let mut layers = BTreeSet::new();
        let mut next = Some(project_name.to_owned());
        while let Some(name) = next.take().filter(|name| !layers.contains(name)) {
            let parent = match name == project_name {
                true => project.parent.clone().or_else(|| hierarchy.fleet().filter(|fleet| *fleet != name).map(str::to_owned)),
                false => hierarchy.parent(&name).ok().flatten().map(str::to_owned),
            };
            layers.insert(name);
            next = parent;
        }
        let projects = self.projects.iter().filter(|project| layers.contains(&project.name));
        let bound = |defaults: &&UnreadableRecord| defaults.texts.get("project_ref").is_none_or(|project| layers.contains(project));
        unreadable::none(projects.chain(self.defaults.iter().filter(bound)).cloned())
    }
}

impl CascadeDeclarations {
    /// Every declared Project and CrewDefaults.
    pub async fn load(catalog: &CascadeCatalog, namespace: &str) -> Result<Self, ResourceError> {
        let projects = catalog.projects.definitions(namespace).await?;
        let fleet = fleet_project(&*catalog.designations, namespace).await?;
        let defaults = catalog.crew_defaults.definitions(namespace).await?;
        let unread = UnreadableLayers::read(&*catalog.projects, &*catalog.crew_defaults).await?;
        Ok(Self::new(projects, fleet, defaults, unread))
    }

    fn new(
        projects: Vec<ResourceObject<Project>>,
        fleet: Option<String>,
        defaults: Vec<ResourceObject<CrewDefaults>>,
        unread: UnreadableLayers,
    ) -> Self {
        let specs: BTreeMap<_, _> = projects.iter().map(|object| (object.metadata.name.clone(), object.spec.clone())).collect();
        let hierarchy =
            ProjectHierarchy::from_declared(specs.iter().map(|(name, spec)| (name.clone(), spec.parent.clone())).collect(), fleet);
        let defaults = defaults.into_iter().map(|defaults| (defaults.metadata.name, defaults.spec)).collect();
        Self { projects, specs, hierarchy, defaults, unread }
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
        self.unread.refuse(&self.hierarchy, project_name, local).map_err(ResourceError::other)?;
        let mut resolved = ResolvedCascade::from_specs(&self.hierarchy, &self.specs, &self.defaults, project_name, local)?;
        resolved.charter_commit = charter_commit;
        Ok(resolved)
    }
}

//! Project on the engine (#3824 layer 3b): an eighth definition kind, plain (a spec and no
//! machine), and the project operations' record of each project, plain too.
//!
//! The Project definition keeps the authored spec, 14 nested fields that no read selects by, as
//! one frozen document, like WorkflowTemplate. Its columns are the ones a read does select by: the
//! parent the hierarchy walks, whether it declares a charter, and its repositories by key with
//! the host of each one's charter store. Like the other definition kinds, its row holds only its
//! own fields: why it was written is its change's (#4024). The one exception is the directory of
//! the declaration a Project was read from (#4792), which a change cannot hold: a change names the
//! declaring Repository at its commit, not a path in it. Like a WorkflowTemplate's `project`, it
//! is a column the origin is rebuilt with.
//!
//! A Project's status is project operations' two conditions, the declaration refusal and the
//! operational entries' readiness: [`ProjectOpsRecord`], one per project at the home that runs its
//! operations, latest values, per the observation ruling.

use std::collections::BTreeMap;

use flotilla_resources::{ProjectSpec, ProjectStatus};
use flotilla_schema::{Described, Frozen, Kind, KindRegistry, RegistryError, Stored, Text, Timestamp};

/// One repository of a project, by its key: the host of its charter store, if it has one.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub struct ProjectMember {
    pub charter_host: Option<Text>,
}

/// A Project, as the engine stores it: kind code `pj`.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "Project", code = "pj")]
pub struct ProjectDefinition {
    /// The declared parent; none inherits the designated fleet.
    pub parent: Option<Text>,
    /// Whether the project declares a charter source; charter registration selects by it.
    pub chartered: bool,
    /// The project's repositories by key; attach and the charter index select by them.
    #[store(child)]
    pub repositories: BTreeMap<Text, ProjectMember>,
    /// The authored project, read whole.
    #[store(frozen)]
    pub definition: Frozen<ProjectSpec>,
    /// The directory of its declaring repository whose `project.yaml` it was read from, relative to
    /// the repository's root; none for the root's own, and for a Project no declaration declares.
    /// A record written before #4792 holds none: every declaration was the root's.
    pub declaration_directory: Option<Text>,
}

impl ProjectDefinition {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled {
            title: "Project records",
            holds: "What is recorded of each project: its definition, its parent and where it was declared.",
        },
        Described::Link { table: "project", fields: &[("parent", "resource.name")] },
    ];
}

impl ProjectDefinition {
    /// The record of `spec`, declared in `declaration_directory` of its repository when a
    /// declaration in a directory declares it. A spec naming one repository twice is refused: its
    /// members are keyed by repository.
    pub fn new(spec: &ProjectSpec, declaration_directory: Option<&str>) -> Result<Self, String> {
        let mut repositories = BTreeMap::new();
        for member in &spec.repositories {
            let held = ProjectMember { charter_host: member.charter_store.as_ref().map(|store| store.host.as_str().into()) };
            if repositories.insert(member.repo.0.as_str().into(), held).is_some() {
                return Err(format!("names repository `{}` twice", member.repo.0));
            }
        }
        Ok(Self {
            parent: spec.parent.as_deref().map(Text::from),
            chartered: spec.charter.is_some(),
            repositories,
            definition: Frozen::new(spec.clone()).map_err(|error| format!("freeze the project: {error}"))?,
            declaration_directory: declaration_directory.map(Text::from),
        })
    }

    pub fn spec(&self) -> &ProjectSpec {
        self.definition.value()
    }
}

/// The declaration project operations last refused: the entry, the reason, and since when.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub struct DeclarationRefusal {
    pub entry_path: Text,
    pub message: Text,
    pub since: Timestamp,
    pub observed_at: Timestamp,
}

/// Project operations' record of one project, at the home that runs them: kind code `po`, named
/// by the project.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "ProjectOps", code = "po")]
pub struct ProjectOpsRecord {
    /// The declaration last refused, until a later pass accepts it.
    #[store(flatten)]
    pub refused: Option<DeclarationRefusal>,
    /// Whether the project's operational entries are ready, and why not.
    #[store(flatten)]
    pub entries: Option<EntriesReadiness>,
}

impl ProjectOpsRecord {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled {
            title: "Project setup",
            holds: "Whether each project was set up from its declaration, and what went wrong if not.",
        },
        Described::Link { table: "project", fields: &[("resource.name", "resource.name")] },
    ];
}

/// The operational entries' readiness project operations last observed.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub struct EntriesReadiness {
    pub ready: bool,
    pub message: Text,
}

impl ProjectOpsRecord {
    /// The record of the project operations' conditions in `status`, if it holds either.
    pub fn from_status(status: &ProjectStatus) -> Option<Self> {
        if status.declaration_refused.is_none() && status.operational_entries.is_none() {
            return None;
        }
        Some(Self {
            refused: status.declaration_refused.as_ref().map(|refused| DeclarationRefusal {
                entry_path: refused.entry_path.as_str().into(),
                message: refused.message.as_str().into(),
                since: Timestamp::from_datetime(&refused.since),
                observed_at: Timestamp::from_datetime(&refused.observed_at),
            }),
            entries: status
                .operational_entries
                .as_ref()
                .map(|entries| EntriesReadiness { ready: entries.ready, message: entries.message.as_str().into() }),
        })
    }
}

/// Registers Project `pj` and ProjectOps `po` into `registry`. Both are plain kinds.
pub fn register(registry: &mut KindRegistry) -> Result<(), RegistryError> {
    registry.register::<ProjectDefinition>()?;
    registry.describe_kind::<ProjectDefinition>(ProjectDefinition::DESCRIBED);
    registry.describe(
        ProjectDefinition::CODE,
        "project_repositories",
        &[Described::Link { table: "repository", fields: &[("key", "resource.name")] }],
    );
    registry.register::<ProjectOpsRecord>()?;
    registry.describe_kind::<ProjectOpsRecord>(ProjectOpsRecord::DESCRIBED);
    Ok(())
}

/// Project's kinds alone, for their DDL snapshot and the import rehearsal.
pub fn registry() -> Result<KindRegistry, RegistryError> {
    let mut registry = KindRegistry::new();
    register(&mut registry)?;
    Ok(registry)
}

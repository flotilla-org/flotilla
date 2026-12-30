//! The declared definition kinds on the engine (#3824 layer 2b): Forge, FleetDesignation,
//! CredentialSpec, CredentialGrant, CrewDefaults, ImageLayer and WorkflowTemplate, each a plain
//! kind (a spec with no machine) written by its home's single writer.
//!
//! Each kind keeps its serde spec, the shape manifests author, and stores it as typed columns. A row
//! holds only its own fields: why it was written is its change's (#4024), and the provenance the old
//! store kept as labels and annotations is rebuilt from that change. The two wide kinds, ImageLayer and
//! WorkflowTemplate, store the columns their reads select by and the authored definition as one
//! frozen document (ADR 0064, `frozen`); the others are laid out in full.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_protocol::{AgentOverride, RepositoryKey};
use flotilla_resources::{
    ConvoyEnsureSpec, CredentialConsumer, CredentialGrantSelector, CredentialGrantSpec, CredentialLifecycle,
    CredentialPlacementRequirements, CredentialSource, CredentialSpecSpec, CrewDefaultsSpec, DispatchWeightsSpec, FleetDesignationSpec,
    FleetPerson, ForgeKind, ForgeSpec, HostActionSelector, HostImageAction, ImageCacheBinding, ImageLayerSource, ImageLayerSpec,
    ImageLayerTier, ImageSelection, LandingCredentialScope, RepositoryTrust, RoleDefinition, WorkflowTemplateSpec,
};
use flotilla_schema::{Described, Frozen, Kind, KindRegistry, RegistryError, Stored, Text};

/// A Forge, as the engine stores it: kind code `fo`.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "Forge", code = "fo")]
pub struct ForgeDefinition {
    pub forge_id: Text,
    pub forge_kind: ForgeKind,
    /// DNS names and SSH aliases; the remote-host selection reads them.
    #[store(child)]
    pub hosts: BTreeSet<Text>,
    pub https_url: Text,
    pub git_ssh_host: Text,
}

impl ForgeDefinition {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] =
        &[Described::Titled { title: "Forges", holds: "The places repositories, issues and change requests are kept, such as GitHub." }];
}

impl ForgeDefinition {
    pub fn new(spec: &ForgeSpec) -> Self {
        Self {
            forge_id: Text::from(&spec.forge_id),
            forge_kind: spec.kind,
            hosts: spec.hosts.iter().map(Text::from).collect(),
            https_url: Text::from(&spec.https_url),
            git_ssh_host: Text::from(&spec.git_ssh_host),
        }
    }

    pub fn spec(&self) -> ForgeSpec {
        ForgeSpec {
            forge_id: self.forge_id.to_string(),
            kind: self.forge_kind,
            hosts: self.hosts.iter().map(Text::to_string).collect(),
            https_url: self.https_url.to_string(),
            git_ssh_host: self.git_ssh_host.to_string(),
        }
    }
}

/// The fleet's designation, as the engine stores it: kind code `fl`.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "FleetDesignation", code = "fl")]
pub struct FleetDesignationDefinition {
    pub fleet: Option<Text>,
    pub project: Text,
    #[store(flatten)]
    pub image_cache: Option<ImageCacheBinding>,
    /// The fleet's homes, by Tender instance fingerprint: the daemons that hold fleet state (#4981).
    #[store(child)]
    pub homes: BTreeSet<Text>,
    /// The fleet's people, by name, each with the Tender instances that act for them (#4981).
    #[store(child)]
    pub people: BTreeMap<Text, FleetPersonDefinition>,
}

impl FleetDesignationDefinition {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled { title: "Fleet", holds: "What this fleet is: its project, its homes, its people and its shared image cache." },
        Described::Link { table: "project", fields: &[("project", "resource.name")] },
        Described::Link { table: "credential_spec", fields: &[("image_cache_pull_credential", "resource.name")] },
        Described::Link { table: "credential_spec", fields: &[("image_cache_push_credential", "resource.name")] },
    ];
}

/// One person of the fleet, as stored: the Tender instances, by fingerprint, that act for them.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub struct FleetPersonDefinition {
    #[store(child)]
    pub instances: BTreeSet<Text>,
}

impl FleetDesignationDefinition {
    pub fn new(spec: &FleetDesignationSpec) -> Self {
        Self {
            fleet: spec.fleet.as_deref().map(Text::from),
            project: Text::from(&spec.project),
            image_cache: spec.image_cache.clone(),
            homes: spec.homes.iter().map(Text::from).collect(),
            people: spec
                .people
                .iter()
                .map(|person| {
                    (Text::from(&person.name), FleetPersonDefinition { instances: person.instances.iter().map(Text::from).collect() })
                })
                .collect(),
        }
    }

    pub fn spec(&self) -> FleetDesignationSpec {
        FleetDesignationSpec {
            fleet: self.fleet.as_deref().map(String::from),
            project: self.project.to_string(),
            image_cache: self.image_cache.clone(),
            homes: self.homes.iter().map(Text::to_string).collect(),
            people: self
                .people
                .iter()
                .map(|(name, person)| FleetPerson {
                    name: name.to_string(),
                    instances: person.instances.iter().map(Text::to_string).collect(),
                })
                .collect(),
        }
    }
}

/// A managed credential's declaration, as the engine stores it: kind code `cp`.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "CredentialSpec", code = "cp")]
pub struct CredentialSpecDefinition {
    pub consumer: CredentialConsumer,
    pub source: CredentialSource,
    pub lifecycle: CredentialLifecycle,
    /// The binaries a placement must provide.
    #[store(child)]
    pub binaries: BTreeSet<Text>,
    pub authorization_epoch: u32,
}

impl CredentialSpecDefinition {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled {
            title: "Credentials",
            holds: "The credentials that can be lent to agents: whom each is for and where it is read from, never the secret itself.",
        },
        Described::Link { table: "forge", fields: &[("consumer_forge_ref", "resource.name")] },
    ];
}

impl CredentialSpecDefinition {
    pub fn new(spec: &CredentialSpecSpec) -> Self {
        Self {
            consumer: spec.consumer.clone(),
            source: spec.source.clone(),
            lifecycle: spec.lifecycle,
            binaries: spec.placement.binaries.iter().map(Text::from).collect(),
            authorization_epoch: spec.authorization_epoch,
        }
    }

    pub fn spec(&self) -> CredentialSpecSpec {
        CredentialSpecSpec {
            consumer: self.consumer.clone(),
            source: self.source.clone(),
            lifecycle: self.lifecycle,
            placement: CredentialPlacementRequirements { binaries: self.binaries.iter().map(Text::to_string).collect() },
            authorization_epoch: self.authorization_epoch,
        }
    }
}

/// A grant's landing-credential constraint, as stored: the repository key as its text.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub enum LandingScope {
    #[store(code = "br")]
    Branch { repository: Text, branch: Text },
    #[store(code = "tm")]
    TemporalOnly,
}

impl From<&LandingCredentialScope> for LandingScope {
    fn from(scope: &LandingCredentialScope) -> Self {
        match scope {
            LandingCredentialScope::Branch { repository, branch } => {
                LandingScope::Branch { repository: Text::from(&repository.0), branch: Text::from(branch) }
            }
            LandingCredentialScope::TemporalOnly => LandingScope::TemporalOnly,
        }
    }
}

impl From<&LandingScope> for LandingCredentialScope {
    fn from(scope: &LandingScope) -> Self {
        match scope {
            LandingScope::Branch { repository, branch } => {
                LandingCredentialScope::Branch { repository: RepositoryKey(repository.to_string()), branch: branch.to_string() }
            }
            LandingScope::TemporalOnly => LandingCredentialScope::TemporalOnly,
        }
    }
}

/// A credential grant, as the engine stores it: kind code `gt`. The selector's sets are child
/// tables, which the grant query selects by.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "CredentialGrant", code = "gt", closed)]
pub struct CredentialGrantDefinition {
    /// The host action a host-action grant selects; none for a work grant.
    pub host_action: Option<HostImageAction>,
    /// The hosts a host-action grant names; empty selects every eligible host.
    #[store(child)]
    pub host_action_hosts: BTreeSet<Text>,
    #[store(child)]
    pub projects: BTreeSet<Text>,
    #[store(child)]
    pub repositories: BTreeSet<Text>,
    #[store(child)]
    pub roles: BTreeSet<Text>,
    pub repository_trust: Option<RepositoryTrust>,
    #[store(child)]
    pub credentials: BTreeSet<Text>,
    /// Per credential, the GitHub App permissions the grant allows: a document, read whole.
    #[store(cbor)]
    pub permissions: BTreeMap<String, BTreeMap<String, String>>,
    #[store(child)]
    pub landing_credentials: BTreeMap<Text, LandingScope>,
}

impl CredentialGrantDefinition {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] =
        &[Described::Titled { title: "Credential grants", holds: "Which work may use which credentials." }];
}

impl CredentialGrantDefinition {
    pub fn new(spec: &CredentialGrantSpec) -> Self {
        let selector = &spec.selector;
        Self {
            host_action: selector.host_action.as_ref().map(|host| host.action),
            host_action_hosts: selector.host_action.as_ref().map(|host| host.hosts.iter().map(Text::from).collect()).unwrap_or_default(),
            projects: selector.projects.iter().map(Text::from).collect(),
            repositories: selector.repositories.iter().map(|key| Text::from(&key.0)).collect(),
            roles: selector.roles.iter().map(Text::from).collect(),
            repository_trust: selector.repository_trust,
            credentials: spec.credentials.iter().map(Text::from).collect(),
            permissions: spec.permissions.clone(),
            landing_credentials: spec.landing_credentials.iter().map(|(name, scope)| (Text::from(name), scope.into())).collect(),
        }
    }

    pub fn spec(&self) -> CredentialGrantSpec {
        CredentialGrantSpec {
            selector: CredentialGrantSelector {
                host_action: self.host_action.map(|action| HostActionSelector {
                    action,
                    hosts: self.host_action_hosts.iter().map(Text::to_string).collect(),
                    unknown: BTreeMap::new(),
                }),
                projects: self.projects.iter().map(Text::to_string).collect(),
                repositories: self.repositories.iter().map(|key| RepositoryKey(key.to_string())).collect(),
                roles: self.roles.iter().map(Text::to_string).collect(),
                repository_trust: self.repository_trust,
                unknown: BTreeMap::new(),
            },
            credentials: self.credentials.iter().map(Text::to_string).collect(),
            permissions: self.permissions.clone(),
            landing_credentials: self.landing_credentials.iter().map(|(name, scope)| (name.to_string(), scope.into())).collect(),
        }
    }
}

/// One layer of crew defaults, as the engine stores it: kind code `dc`.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "CrewDefaults", code = "dc")]
pub struct CrewDefaultsDefinition {
    pub project_ref: Option<Text>,
    pub default_workflow_ref: Option<Text>,
    #[store(child)]
    pub roles: BTreeMap<Text, RoleDefinition>,
    /// Skill lists by role: a document, read whole by the cascade.
    #[store(cbor)]
    pub skills: BTreeMap<String, Vec<String>>,
    /// The installation image selection: a document, read whole by image resolution.
    #[store(cbor)]
    pub image: Option<ImageSelection>,
}

impl CrewDefaultsDefinition {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled {
            title: "Crew defaults",
            holds: "The workflow, image and agent settings a crew gets when its work asks for none, for everyone or for one project.",
        },
        Described::Link { table: "project", fields: &[("project_ref", "resource.name")] },
        Described::Link { table: "workflow_template", fields: &[("default_workflow_ref", "resource.name")] },
    ];
}

impl CrewDefaultsDefinition {
    pub fn new(spec: &CrewDefaultsSpec) -> Self {
        Self {
            project_ref: spec.project_ref.as_deref().map(Text::from),
            default_workflow_ref: spec.default_workflow_ref.as_deref().map(Text::from),
            roles: spec.roles.iter().map(|(name, role)| (Text::from(name), role.clone())).collect(),
            skills: spec.skills.clone(),
            image: spec.image.clone(),
        }
    }

    pub fn spec(&self) -> CrewDefaultsSpec {
        CrewDefaultsSpec {
            project_ref: self.project_ref.as_deref().map(String::from),
            default_workflow_ref: self.default_workflow_ref.as_deref().map(String::from),
            roles: self.roles.iter().map(|(name, role)| (name.to_string(), role.clone())).collect(),
            skills: self.skills.clone(),
            image: self.image.clone(),
        }
    }
}

/// An image layer, as the engine stores it: kind code `il`. The columns are the ones the
/// catalogue selects by; the authored layer, with its fragment, probe and context files, is one
/// frozen document.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "ImageLayer", code = "il")]
pub struct ImageLayerDefinition {
    pub layer: Text,
    pub layer_version: Text,
    pub tier: ImageLayerTier,
    pub source: ImageLayerSource,
    pub project: Option<Text>,
    #[store(child)]
    pub provides: BTreeSet<Text>,
    #[store(frozen)]
    pub definition: Frozen<ImageLayerSpec>,
}

impl ImageLayerDefinition {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled { title: "Image layers", holds: "The parts crew images are built from, and what each provides." },
        Described::Link { table: "project", fields: &[("project", "resource.name")] },
    ];
}

impl ImageLayerDefinition {
    pub fn new(spec: &ImageLayerSpec) -> Result<Self, String> {
        Ok(Self {
            layer: Text::from(&spec.name),
            layer_version: Text::from(&spec.version),
            tier: spec.tier,
            source: spec.source,
            project: spec.project.as_deref().map(Text::from),
            provides: spec.provides.iter().map(Text::from).collect(),
            definition: Frozen::new(spec.clone()).map_err(|error| format!("freeze the layer: {error}"))?,
        })
    }

    pub fn spec(&self) -> &ImageLayerSpec {
        self.definition.value()
    }
}

/// A workflow template, as the engine stores it: kind code `wt`. The role names are a child
/// table; the authored template is one frozen document, never queried by its internals.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "WorkflowTemplate", code = "wt")]
pub struct WorkflowTemplateDefinition {
    /// The project a template was materialised for: by project operations from its operational
    /// entries, or by a charter for the project it delegates to (#4024 ruling 2). Admission and
    /// project operations read it to know whose template it is.
    pub project: Option<Text>,
    #[store(child)]
    pub roles: BTreeSet<Text>,
    #[store(frozen)]
    pub template: Frozen<WorkflowTemplateSpec>,
}

impl WorkflowTemplateDefinition {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled { title: "Workflows", holds: "The workflows a convoy can follow, and the roles in each." },
        Described::Link { table: "project", fields: &[("project", "resource.name")] },
    ];
}

impl WorkflowTemplateDefinition {
    pub fn new(project: Option<Text>, spec: &WorkflowTemplateSpec) -> Result<Self, String> {
        Ok(Self {
            project,
            roles: spec.roles.iter().map(|role| Text::from(&role.role)).collect(),
            template: Frozen::new(spec.clone()).map_err(|error| format!("freeze the template: {error}"))?,
        })
    }

    pub fn spec(&self) -> &WorkflowTemplateSpec {
        self.template.value()
    }
}

/// A standing convoy's declaration, as the engine stores it: kind code `ce`. Project operations
/// materialise it from a project's operational entries. It holds no status: the ensure pass derives
/// that from the role's launches. The repositories and agent overrides keep
/// their authored order, which the configuration-drift comparison reads, so each is a document.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "ConvoyEnsure", code = "ce")]
pub struct ConvoyEnsureDefinition {
    pub project: Text,
    pub role: Text,
    pub driver: Option<Text>,
    pub workflow: Text,
    pub placement: Option<Text>,
    pub escalation_reason: Option<Text>,
    pub presents_as: Option<Text>,
    #[store(cbor)]
    pub repositories: Vec<String>,
    #[store(cbor)]
    pub agent_overrides: Vec<AgentOverride>,
}

impl ConvoyEnsureDefinition {
    pub fn new(spec: &ConvoyEnsureSpec) -> Self {
        Self {
            project: Text::from(&spec.project_ref),
            role: Text::from(&spec.role),
            driver: spec.driver_ref.as_deref().map(Text::from),
            workflow: Text::from(&spec.workflow_ref),
            placement: spec.placement_policy.as_deref().map(Text::from),
            escalation_reason: spec.escalation_reason.as_deref().map(Text::from),
            presents_as: spec.presents_as.as_deref().map(Text::from),
            repositories: spec.repositories.iter().map(|key| key.0.clone()).collect(),
            agent_overrides: spec.agent_overrides.clone(),
        }
    }

    pub fn spec(&self) -> ConvoyEnsureSpec {
        ConvoyEnsureSpec {
            project_ref: self.project.to_string(),
            role: self.role.to_string(),
            driver_ref: self.driver.as_deref().map(String::from),
            workflow_ref: self.workflow.to_string(),
            placement_policy: self.placement.as_deref().map(String::from),
            escalation_reason: self.escalation_reason.as_deref().map(String::from),
            repositories: self.repositories.iter().map(|key| RepositoryKey(key.clone())).collect(),
            presents_as: self.presents_as.as_deref().map(String::from),
            agent_overrides: self.agent_overrides.clone(),
        }
    }
}

/// The weights admission draws each role's model and harness by (#4783), as the engine stores
/// them: kind code `dw`. The whole document is one inline CBOR column, so reshaping it needs no
/// schema change. The fleet's is one record; the record's name leaves room for project or
/// principal layers above it later.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "DispatchWeights", code = "dw")]
pub struct DispatchWeightsDefinition {
    #[store(cbor)]
    pub weights: DispatchWeightsSpec,
}

impl DispatchWeightsDefinition {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[Described::Titled {
        title: "Dispatch weight records",
        holds: "What is recorded of the weights that choose which agent new work goes to.",
    }];
}

impl DispatchWeightsDefinition {
    pub fn new(spec: &DispatchWeightsSpec) -> Self {
        Self { weights: spec.clone() }
    }

    pub fn spec(&self) -> DispatchWeightsSpec {
        self.weights.clone()
    }
}

/// Registers the definition kinds into `registry` under their codes: Forge `fo`,
/// FleetDesignation `fl`, CredentialSpec `cp`, CredentialGrant `gt`, CrewDefaults `dc`,
/// ImageLayer `il`, WorkflowTemplate `wt`, ConvoyEnsure `ce` and DispatchWeights `dw`. All are
/// plain kinds.
pub fn register(registry: &mut KindRegistry) -> Result<(), RegistryError> {
    registry.register::<ForgeDefinition>()?;
    registry.describe_kind::<ForgeDefinition>(ForgeDefinition::DESCRIBED);
    registry.register::<FleetDesignationDefinition>()?;
    registry.describe_kind::<FleetDesignationDefinition>(FleetDesignationDefinition::DESCRIBED);
    registry.register::<CredentialSpecDefinition>()?;
    registry.describe_kind::<CredentialSpecDefinition>(CredentialSpecDefinition::DESCRIBED);
    registry.register::<CredentialGrantDefinition>()?;
    registry.describe_kind::<CredentialGrantDefinition>(CredentialGrantDefinition::DESCRIBED);
    registry.describe(
        CredentialGrantDefinition::CODE,
        "credential_grant_host_action_hosts",
        &[Described::Link { table: "host", fields: &[("value", "resource.name")] }],
    );
    registry.describe(
        CredentialGrantDefinition::CODE,
        "credential_grant_landing_credentials",
        &[Described::Link { table: "repository", fields: &[("repository", "resource.name")] }],
    );
    registry.describe(
        CredentialGrantDefinition::CODE,
        "credential_grant_credentials",
        &[Described::Link { table: "credential_spec", fields: &[("value", "resource.name")] }],
    );
    registry.describe(
        CredentialGrantDefinition::CODE,
        "credential_grant_repositories",
        &[Described::Link { table: "repository", fields: &[("value", "resource.name")] }],
    );
    registry.describe(
        CredentialGrantDefinition::CODE,
        "credential_grant_projects",
        &[Described::Link { table: "project", fields: &[("value", "resource.name")] }],
    );
    registry.register::<CrewDefaultsDefinition>()?;
    registry.describe_kind::<CrewDefaultsDefinition>(CrewDefaultsDefinition::DESCRIBED);
    registry.describe(
        CrewDefaultsDefinition::CODE,
        "crew_defaults_roles",
        &[Described::Link { table: "workflow_template", fields: &[("workflow", "resource.name")] }],
    );
    registry.register::<ImageLayerDefinition>()?;
    registry.describe_kind::<ImageLayerDefinition>(ImageLayerDefinition::DESCRIBED);
    registry.register::<WorkflowTemplateDefinition>()?;
    registry.describe_kind::<WorkflowTemplateDefinition>(WorkflowTemplateDefinition::DESCRIBED);
    registry.register::<ConvoyEnsureDefinition>()?;
    registry.register::<DispatchWeightsDefinition>()?;
    registry.describe_kind::<DispatchWeightsDefinition>(DispatchWeightsDefinition::DESCRIBED);
    Ok(())
}

/// The definition kinds alone, for their DDL snapshot.
pub fn registry() -> Result<KindRegistry, RegistryError> {
    let mut registry = KindRegistry::new();
    register(&mut registry)?;
    Ok(registry)
}

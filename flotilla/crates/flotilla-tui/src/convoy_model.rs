//! TUI-owned typed adapter for the surface-agnostic convoy table registry.
//!
//! The daemon wire contract is the typed convoys query result set
//! ([`flotilla_protocol::result_set`]). This adapter model is intentionally
//! surface-owned and may evolve with consumer-side view requirements.

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_protocol::{
    result_set::{self as wire, SurfaceState},
    HostName, PlacementDecision, PrincipalRef, RepoKey, ResourceRef,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConvoyId(String);

impl ConvoyId {
    pub fn new(namespace: impl Into<String>, name: impl Into<String>) -> Self {
        Self(format!("{}/{}", namespace.into(), name.into()))
    }

    /// Row identity for a convoy resource: `namespace/name`, with the origin
    /// host appended (`name@host`) for fleet-merged rows.
    pub fn for_resource(resource: &ResourceRef) -> Self {
        let name = match &resource.host {
            Some(host) => format!("{}@{}", resource.name, host.as_str()),
            None => resource.name.clone(),
        };
        Self::new(&resource.namespace, name)
    }

    pub fn parse(value: impl AsRef<str>) -> Result<Self, String> {
        let value = value.as_ref();
        if !value.contains('/') {
            return Err(format!("convoy id missing '/' separator: {value}"));
        }
        Ok(Self(value.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn namespace(&self) -> &str {
        self.0.split_once('/').map(|(namespace, _)| namespace).expect("ConvoyId always contains '/'")
    }

    pub fn name(&self) -> &str {
        self.0.split_once('/').map(|(_, name)| name).expect("ConvoyId always contains '/'")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvoyPhase {
    Pending,
    Active,
    Interrupted,
    Landing,
    Landed,
    Failed,
    Abandoned,
    /// Ended, how not held here.
    Ended,
}

impl From<wire::ConvoyPhase> for ConvoyPhase {
    fn from(phase: wire::ConvoyPhase) -> Self {
        match phase {
            wire::ConvoyPhase::Pending => Self::Pending,
            wire::ConvoyPhase::Active => Self::Active,
            wire::ConvoyPhase::Interrupted => Self::Interrupted,
            wire::ConvoyPhase::Landing => Self::Landing,
            wire::ConvoyPhase::Landed => Self::Landed,
            wire::ConvoyPhase::Failed => Self::Failed,
            wire::ConvoyPhase::Abandoned => Self::Abandoned,
            wire::ConvoyPhase::Ended => Self::Ended,
        }
    }
}

impl ConvoyPhase {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Landed | Self::Failed | Self::Abandoned | Self::Ended)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Interrupted => "interrupted",
            Self::Landing => "landing",
            Self::Landed => "landed",
            Self::Failed => "failed",
            Self::Abandoned => "abandoned",
            Self::Ended => "ended",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkPhase {
    Pending,
    Ready,
    Launching,
    Running,
    Stalled,
    Interrupted,
    Complete,
    Failed,
    Cancelled,
    Abandoned,
}

impl From<wire::WorkPhase> for WorkPhase {
    fn from(phase: wire::WorkPhase) -> Self {
        match phase {
            wire::WorkPhase::Pending => Self::Pending,
            wire::WorkPhase::Ready => Self::Ready,
            wire::WorkPhase::Launching => Self::Launching,
            wire::WorkPhase::Running => Self::Running,
            wire::WorkPhase::Stalled => Self::Stalled,
            wire::WorkPhase::Interrupted => Self::Interrupted,
            wire::WorkPhase::Complete => Self::Complete,
            wire::WorkPhase::Failed => Self::Failed,
            wire::WorkPhase::Cancelled => Self::Cancelled,
            wire::WorkPhase::Abandoned => Self::Abandoned,
        }
    }
}

pub type Timestamp = flotilla_protocol::result_set::Timestamp;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSummary {
    pub role: String,
    pub command_preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkCompletionTarget {
    pub convoy: String,
    pub vessel: String,
    pub host: HostName,
}

#[derive(Debug, Clone, PartialEq, Eq, bon::Builder)]
pub struct VesselSummary {
    #[builder(default)]
    pub readiness: wire::Readiness,
    pub name: String,
    #[builder(default)]
    pub surface_state: SurfaceState,
    pub depends_on: Vec<String>,
    pub phase: WorkPhase,
    pub placement_decision: Option<PlacementDecision>,
    pub crew: Vec<ProcessSummary>,
    /// Daemon that acts on the vessel; attach and completion address it.
    pub host: Option<HostName>,
    /// Machine the vessel runs on, when known (#4021).
    pub carried_by: Option<HostName>,
    /// The vessel's address, which `flotilla attach` views it by, while it has a terminal to attach to.
    pub attach: Option<String>,
    pub completion_target: Option<WorkCompletionTarget>,
    pub ready_at: Option<Timestamp>,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    pub message: Option<String>,
    pub image_ref: Option<String>,
    pub local_image_id: Option<String>,
    pub registry_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, bon::Builder)]
pub struct ConvoySummary {
    #[builder(default)]
    pub readiness: wire::Readiness,
    pub id: ConvoyId,
    pub namespace: String,
    /// Unique resource identity (`Convoy.metadata.name`), distinct from the display role in `name`.
    pub resource_name: String,
    pub name: String,
    #[builder(default)]
    pub generation: u64,
    pub origin_host: Option<HostName>,
    pub workflow_ref: String,
    #[builder(default)]
    pub dispatching_principal_ref: PrincipalRef,
    /// `None` exactly when the launch is `unreadable`.
    pub phase: Option<ConvoyPhase>,
    /// Why this launch's record could not be read.
    pub unreadable: Option<String>,
    pub placement_decision: Option<PlacementDecision>,
    pub message: Option<String>,
    pub disposition: Option<String>,
    pub repo_hint: Option<RepoKey>,
    /// The Project this convoy belongs to (`ConvoySpec.project_ref`).
    pub project_ref: String,
    #[builder(default)]
    pub issues: Vec<wire::ConvoyIssueRow>,
    #[builder(default)]
    pub subjects: Vec<wire::ConvoySubjectRow>,
    pub vessels: Vec<VesselSummary>,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    pub observed_workflow_ref: Option<String>,
    pub initializing: bool,
    #[builder(default)]
    pub surface_state: SurfaceState,
}

impl From<&wire::ConvoyRow> for ConvoySummary {
    fn from(row: &wire::ConvoyRow) -> Self {
        Self {
            readiness: row.readiness(),
            id: ConvoyId::for_resource(&row.resource),
            namespace: row.resource.namespace.clone(),
            resource_name: row.resource.name.clone(),
            name: row.name.clone(),
            generation: row.generation,
            origin_host: row.resource.host.clone(),
            workflow_ref: row.workflow_ref.clone(),
            dispatching_principal_ref: row.dispatching_principal_ref.clone(),
            phase: row.phase.map(Into::into),
            unreadable: row.unreadable.clone(),
            placement_decision: row.placement_decision.clone(),
            message: row.message.clone(),
            disposition: row.disposition.clone(),
            repo_hint: row.repo.clone(),
            project_ref: row.project_ref.clone(),
            issues: row.issues.clone(),
            subjects: row.subjects.clone(),
            vessels: row.vessels.iter().map(|vessel| vessel_summary(row, vessel)).collect(),
            started_at: row.started_at,
            finished_at: row.finished_at,
            observed_workflow_ref: row.observed_workflow_ref.clone(),
            initializing: row.initializing,
            surface_state: row.surface_state,
        }
    }
}

impl ConvoySummary {
    /// The launch has a known terminal phase.
    pub fn is_ended(&self) -> bool {
        self.phase.is_some_and(ConvoyPhase::is_terminal)
    }

    /// The phase as the surfaces label it; an unreadable launch has none.
    pub fn phase_label(&self) -> &'static str {
        self.phase.map_or("unreadable", ConvoyPhase::label)
    }

    pub fn address(&self) -> String {
        format!("{}@{}", self.name, self.project_ref)
    }

    pub fn display_name(&self) -> String {
        format!("{} @ {}", self.name, self.project_ref)
    }
}

fn vessel_summary(row: &wire::ConvoyRow, vessel: &wire::VesselRow) -> VesselSummary {
    let crew = vessel
        .crew
        .iter()
        .map(|member| ProcessSummary { role: member.role.clone(), command_preview: member.command_preview.clone() })
        .collect();
    VesselSummary {
        readiness: vessel.readiness.clone(),
        name: vessel.name.clone(),
        surface_state: vessel.surface_state,
        depends_on: vessel.depends_on.clone(),
        phase: vessel.phase.into(),
        placement_decision: vessel.placement_decision.clone(),
        crew,
        host: Some(vessel.host.clone()),
        carried_by: vessel.carried_by.clone(),
        attach: vessel.materialize.as_ref().and_then(|_| vessel_address(row, &vessel.name)),
        completion_target: vessel.complete_work.then(|| WorkCompletionTarget {
            convoy: wire_convoy_address(row),
            vessel: vessel.name.clone(),
            host: vessel.host.clone(),
        }),
        ready_at: vessel.ready_at,
        started_at: vessel.started_at,
        finished_at: vessel.finished_at,
        message: vessel.message.clone(),
        image_ref: vessel.image_ref.clone(),
        local_image_id: vessel.local_image_id.clone(),
        registry_digest: vessel.registry_digest.clone(),
    }
}

fn wire_convoy_address(row: &wire::ConvoyRow) -> String {
    format!("{}@{}", row.name, row.project_ref)
}

/// `<convoy>/vessel:<vessel>`, the convoy addressed as its subject row is: a live convoy by its
/// role, an ended one by its record, under its project.
fn vessel_address(row: &wire::ConvoyRow, vessel: &str) -> Option<String> {
    let convoy = row.address_role.as_deref().filter(|role| !row.is_ended() && !role.is_empty()).unwrap_or(&row.resource.name);
    let convoy = match Some(row.project_ref.as_str()).filter(|project| !project.is_empty()) {
        Some(project) => Address::project(project).and_then(|project| project.child(AddressKind::Convoy, convoy)),
        None => Address::convoy(convoy),
    };
    convoy.and_then(|convoy| convoy.child(AddressKind::Vessel, vessel)).ok().map(|address| address.to_string())
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvoyFixtureSnapshot {
    pub seq: u64,
    pub namespace: String,
    pub convoys: Vec<ConvoySummary>,
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq, bon::Builder)]
pub struct ConvoyFixtureDelta {
    pub seq: u64,
    pub namespace: String,
    pub changed: Vec<ConvoySummary>,
    pub removed: Vec<ConvoyId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convoy_summary_preserves_origin_host_for_action_routing() {
        let row = wire::ConvoyRow::builder()
            .resource(ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", "remote-convoy").on_host(HostName::new("feta")))
            .home(HostName::new("feta"))
            .name("remote-convoy")
            .workflow_ref("review-and-fix")
            .project_ref("flotilla")
            .phase(wire::ConvoyPhase::Failed)
            .build();

        let summary = ConvoySummary::from(&row);

        assert_eq!(summary.origin_host, Some(HostName::new("feta")));
    }

    #[test]
    fn a_vessel_with_a_terminal_attaches_by_its_address_under_its_convoys() {
        let resource = ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", "ensure-1#2");
        let vessel = |name: &str, materialize: Option<&str>| {
            wire::VesselRow::builder()
                .resource(resource.subresource(format!("vessels/{name}")))
                .name(name)
                .phase(wire::WorkPhase::Running)
                .host(HostName::new("kiwi"))
                .maybe_materialize(materialize.map(str::to_owned))
                .build()
        };
        let row = |phase| {
            wire::ConvoyRow::builder()
                .resource(resource.clone())
                .home(HostName::new("kiwi"))
                .address_role("governor")
                .name("governor")
                .workflow_ref("govern")
                .project_ref("flotilla")
                .phase(phase)
                .vessels(vec![vessel("main", Some("governor#2")), vessel("idle", None)])
                .build()
        };
        let attach = |phase| ConvoySummary::from(&row(phase)).vessels.into_iter().map(|vessel| vessel.attach).collect::<Vec<_>>();

        assert_eq!(attach(wire::ConvoyPhase::Active), [Some("project:flotilla/convoy:governor/vessel:main".to_owned()), None]);
        assert_eq!(attach(wire::ConvoyPhase::Failed), [Some("project:flotilla/convoy:ensure-1%232/vessel:main".to_owned()), None]);
    }
}

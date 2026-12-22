//! The kinds admission reads and writes, as typed ports: the composition root fills them from the
//! engine's records, and a request reads the same ports over its snapshot.
use std::sync::Arc;

use flotilla_agent::account_access::AccountDeclarations;
use flotilla_messaging::ReceiverCatalog;
use flotilla_resources::{
    ChangeRequest, Convoy, ConvoyEnsure, CredentialGrant, CredentialSpec, CrewDefaults, DispatchWeights, FleetDesignation, Forge,
    FulfilmentKind, Host, ImageLayer, Project, ReadResourceObject, Repository, Resource, ResourceError, ResourceObject, ResourceProvenance,
    TerminalSession, Vessel, WorkflowTemplate,
};
use flotilla_store::{
    kind_ports::{KindKeyed, KindListed, KindQueried},
    occupancy::OccupancyReads,
    CascadeCatalog, CascadeSources, ViewSnapshot,
};

use crate::account_access::AccountAccessReads;

/// Every kind admission reads, each as one port.
#[derive(Clone)]
pub struct AdmissionKinds {
    pub projects: Arc<dyn KindListed<Project>>,
    pub repositories: Arc<dyn KindQueried<Repository>>,
    pub forges: Arc<dyn KindListed<Forge>>,
    pub hosts: Arc<dyn KindListed<Host>>,
    pub fulfilment_kinds: Arc<dyn KindListed<FulfilmentKind>>,
    pub workflow_templates: Arc<dyn KindListed<WorkflowTemplate>>,
    pub convoys: Arc<dyn KindListed<Convoy>>,
    pub convoy_ensures: Arc<dyn KindListed<ConvoyEnsure>>,
    pub crew_defaults: Arc<dyn KindListed<CrewDefaults>>,
    pub designations: Arc<dyn KindKeyed<FleetDesignation>>,
    pub credential_grants: Arc<dyn KindQueried<CredentialGrant>>,
    pub credentials: Arc<dyn KindQueried<CredentialSpec>>,
    pub image_layers: Arc<dyn KindListed<ImageLayer>>,
    pub terminals: Arc<dyn KindListed<TerminalSession>>,
    pub change_requests: Arc<dyn KindQueried<ChangeRequest>>,
    pub vessels: Arc<dyn KindListed<Vessel>>,
    /// The fleet's dispatch weights (#4783).
    pub dispatch_weights: Arc<dyn KindListed<DispatchWeights>>,
}

impl AdmissionKinds {
    /// What `snapshot` holds of each kind; a kind it does not hold refuses every read.
    pub fn of_snapshot(snapshot: &ViewSnapshot) -> Self {
        Self {
            projects: snapshot.listed(),
            repositories: snapshot.queried(),
            forges: snapshot.listed(),
            hosts: snapshot.listed(),
            fulfilment_kinds: snapshot.listed(),
            workflow_templates: snapshot.listed(),
            convoys: snapshot.listed(),
            convoy_ensures: snapshot.listed(),
            crew_defaults: snapshot.listed(),
            designations: snapshot.keyed(),
            credential_grants: snapshot.queried(),
            credentials: snapshot.queried(),
            image_layers: snapshot.listed(),
            terminals: snapshot.listed(),
            change_requests: snapshot.queried(),
            vessels: snapshot.listed(),
            dispatch_weights: snapshot.listed(),
        }
    }

    pub fn cascade(&self) -> CascadeSources {
        self.cascade_catalog().sources()
    }

    pub fn cascade_catalog(&self) -> CascadeCatalog {
        CascadeCatalog {
            projects: Arc::clone(&self.projects),
            designations: Arc::clone(&self.designations),
            crew_defaults: Arc::clone(&self.crew_defaults),
        }
    }

    pub fn receiver_catalog(&self) -> ReceiverCatalog {
        ReceiverCatalog { convoys: Arc::clone(&self.convoys), terminals: Arc::clone(&self.terminals) }
    }

    /// What account access is resolved from, for harnesses that declare `declarations`.
    pub fn account_access(&self, declarations: AccountDeclarations) -> AccountAccessReads {
        AccountAccessReads {
            declarations,
            grants: Arc::clone(&self.credential_grants),
            credentials: Arc::clone(&self.credentials),
            repositories: Arc::clone(&self.repositories),
            hosts: Arc::clone(&self.hosts),
            templates: Arc::clone(&self.workflow_templates) as Arc<dyn KindKeyed<WorkflowTemplate>>,
        }
    }

    pub fn occupancy(&self) -> OccupancyReads {
        OccupancyReads {
            convoys: Arc::clone(&self.convoys),
            vessels: Arc::clone(&self.vessels),
            templates: Arc::clone(&self.workflow_templates),
        }
    }
}

pub use flotilla_store::selected_definitions;

/// This home's own record of definition `name`, when it holds one: a definition read by name is
/// the homes' resolved record, which reads as this home's whenever this home holds a copy.
pub async fn own_definition<R: Resource>(
    records: &dyn KindKeyed<R>,
    namespace: &str,
    name: &str,
) -> Result<Option<ResourceObject<R>>, ResourceError> {
    match records.get_read(namespace, name).await {
        Ok(ReadResourceObject { object, provenance: ResourceProvenance::Local }) => Ok(Some(object)),
        Ok(_) | Err(ResourceError::NotFound { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

//! The kinds admission reads and writes, as typed ports: the composition root fills them from the
//! engine's records, and a request reads the same ports over its snapshot.
use std::sync::Arc;

use flotilla_messaging::ReceiverReads;
use flotilla_resources::{
    builtins::is_builtin, ChangeRequest, Convoy, ConvoyEnsure, CredentialGrant, CredentialSpec, CrewDefaults, FleetDesignation, Forge,
    FulfilmentKind, Host, ImageLayer, Project, ReadResourceObject, Repository, Resource, ResourceError, ResourceObject, ResourceProvenance,
    TerminalSession, Vessel, WorkflowTemplate,
};
use flotilla_store::{
    kind_ports::{KindKeyed, KindListed},
    occupancy::OccupancyReads,
    CascadeSources, StoreQuery, ViewSnapshot,
};

use crate::account_access::AccountAccessReads;

/// Every kind admission reads, each as one port.
#[derive(Clone)]
pub struct AdmissionKinds {
    pub projects: Arc<dyn KindListed<Project>>,
    pub repositories: Arc<dyn KindListed<Repository>>,
    pub forges: Arc<dyn KindListed<Forge>>,
    pub hosts: Arc<dyn KindListed<Host>>,
    pub fulfilment_kinds: Arc<dyn KindListed<FulfilmentKind>>,
    pub workflow_templates: Arc<dyn KindListed<WorkflowTemplate>>,
    pub convoys: Arc<dyn KindListed<Convoy>>,
    pub convoy_ensures: Arc<dyn KindListed<ConvoyEnsure>>,
    pub crew_defaults: Arc<dyn KindListed<CrewDefaults>>,
    pub designations: Arc<dyn KindListed<FleetDesignation>>,
    pub credential_grants: Arc<dyn KindListed<CredentialGrant>>,
    pub credentials: Arc<dyn KindListed<CredentialSpec>>,
    pub image_layers: Arc<dyn KindListed<ImageLayer>>,
    pub terminals: Arc<dyn KindListed<TerminalSession>>,
    pub change_requests: Arc<dyn KindListed<ChangeRequest>>,
    pub vessels: Arc<dyn KindListed<Vessel>>,
}

impl AdmissionKinds {
    /// What `snapshot` holds of each kind; a kind it does not hold refuses every read.
    pub fn of_snapshot(snapshot: &ViewSnapshot) -> Self {
        Self {
            projects: snapshot.listed(),
            repositories: snapshot.listed(),
            forges: snapshot.listed(),
            hosts: snapshot.listed(),
            fulfilment_kinds: snapshot.listed(),
            workflow_templates: snapshot.listed(),
            convoys: snapshot.listed(),
            convoy_ensures: snapshot.listed(),
            crew_defaults: snapshot.listed(),
            designations: snapshot.listed(),
            credential_grants: snapshot.listed(),
            credentials: snapshot.listed(),
            image_layers: snapshot.listed(),
            terminals: snapshot.listed(),
            change_requests: snapshot.listed(),
            vessels: snapshot.listed(),
        }
    }

    pub fn cascade(&self) -> CascadeSources {
        CascadeSources {
            projects: Arc::clone(&self.projects),
            designations: Arc::clone(&self.designations) as Arc<dyn KindKeyed<FleetDesignation>>,
            crew_defaults: Arc::clone(&self.crew_defaults),
        }
    }

    pub fn receivers(&self) -> ReceiverReads {
        ReceiverReads { convoys: Arc::clone(&self.convoys), terminals: Arc::clone(&self.terminals) }
    }

    pub fn account_access(&self) -> AccountAccessReads {
        AccountAccessReads {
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

/// The definitions `selection` selects among the stored ones, each merged across the homes
/// declaring it; a built-in is never stored, so never selected.
pub async fn selected_definitions<R: Resource>(
    records: &dyn KindListed<R>,
    namespace: &str,
    selection: StoreQuery,
) -> Result<Vec<ResourceObject<R>>, ResourceError> {
    let stored: Vec<_> =
        records.definitions(namespace).await?.into_iter().filter(|object| !is_builtin(R::API_PATHS.kind, &object.metadata.name)).collect();
    let mut index = flotilla_store::QueryIndex::default();
    for object in &stored {
        index.update_object(&object.metadata.name, Some(object))?;
    }
    let selected = index.names(&selection);
    Ok(stored.into_iter().filter(|object| selected.contains(&object.metadata.name)).collect())
}

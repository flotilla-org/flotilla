//! The fleet's members, as this host's FleetDesignation lists them (#4981): its homes, the fleet
//! daemons that are host callers of each other's front doors, and its people, each with the Tender
//! instances that act for them. The front door is published to them alone, and the main socket
//! admits a Tender caller only as one of them.
//!
//! Shim `undesignated-front-door`: a host whose store holds no designation listing a home (none
//! yet, or one written before designations listed them) publishes its door to its Tender's whole
//! Trusted Group and admits every member as a host, as before #4981. Every charter of a fleet now
//! names its homes (a charter naming none is refused), so the shim retires once no host's store
//! holds a designation without homes.

use std::{collections::BTreeSet, sync::Arc};

use flotilla_core::in_process::InProcessDaemon;
use flotilla_resources::{FleetDesignation, FleetDesignationSpec, FleetPerson, ResourceError, FLEET_DESIGNATION_NAME};
use futures::{stream::BoxStream, StreamExt};
use tender_types::Fingerprint;

/// This host's reading of its fleet's members, at each call.
#[derive(Clone)]
pub struct FleetMembers {
    daemon: Arc<InProcessDaemon>,
}

impl FleetMembers {
    pub fn new(daemon: Arc<InProcessDaemon>) -> Self {
        Self { daemon }
    }

    /// The designation as it lists the fleet's members now, or `None` while it lists no home.
    pub async fn designation(&self) -> Result<Option<FleetDesignationSpec>, String> {
        Ok(self.held().await?.filter(|spec| !spec.homes.is_empty()))
    }

    /// The people it lists, or `None` where this host holds no designation.
    pub async fn people(&self) -> Result<Option<Vec<FleetPerson>>, String> {
        Ok(self.held().await?.map(|spec| spec.people))
    }

    async fn held(&self) -> Result<Option<FleetDesignationSpec>, String> {
        let namespace = self.daemon.provisioning_namespace().await;
        match self.daemon.resource_reads().keyed::<FleetDesignation>().get(&namespace, FLEET_DESIGNATION_NAME).await {
            Ok(designation) => Ok(Some(designation.spec)),
            Err(ResourceError::NotFound { .. }) => Ok(None),
            Err(error) => Err(format!("this host's FleetDesignation is unreadable: {error}")),
        }
    }

    /// Who the front door is published to: the homes and every person's instances, or `None`, the
    /// Trusted Group, while the designation lists no home.
    pub async fn audience(&self) -> Result<Option<BTreeSet<Fingerprint>>, String> {
        Ok(self.designation().await?.map(|spec| spec.instances().map(|instance| Fingerprint(instance.to_owned())).collect()))
    }

    /// A tick at each change that may have moved the designation, from now.
    pub async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        let namespace = self.daemon.provisioning_namespace().await;
        let names = self
            .daemon
            .resource_reads()
            .queried::<FleetDesignation>()
            .changed_names(&namespace)
            .await
            .map_err(|error| format!("following this host's FleetDesignation failed: {error}"))?;
        // A gap in the changes may have hidden one: it ticks too.
        let moved = |name: &Result<String, ResourceError>| name.as_ref().map_or(true, |name| name == FLEET_DESIGNATION_NAME);
        Ok(names.filter_map(move |name| std::future::ready(moved(&name).then_some(()))).boxed())
    }
}

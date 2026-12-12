//! [`LeaseTerms`] read from the records: the realisation from the work's frozen fulfilment kind,
//! and the cap from its host's record, as it is now.

use std::sync::Arc;

use flotilla_resources::{
    host_records::HostRecords,
    vessel_records::{HostCap, LeaseRealisation},
    FulfilmentKind, ResourceError,
};
use flotilla_store::kind_ports::KindKeyed;

use super::LeaseTerms;

pub struct RecordLeaseTerms {
    kinds: Arc<dyn KindKeyed<FulfilmentKind>>,
    hosts: Arc<dyn HostRecords>,
    namespace: String,
}

impl RecordLeaseTerms {
    pub fn new(kinds: Arc<dyn KindKeyed<FulfilmentKind>>, hosts: Arc<dyn HostRecords>, namespace: impl Into<String>) -> Self {
        Self { kinds, hosts, namespace: namespace.into() }
    }
}

#[async_trait::async_trait]
impl LeaseTerms for RecordLeaseTerms {
    async fn terms(&self, kind: Option<&str>, host: &str) -> Result<(Option<LeaseRealisation>, Option<HostCap>), String> {
        let realisation = match kind {
            Some(kind) => match self.kinds.get_read(&self.namespace, kind).await {
                Ok(read) => LeaseRealisation::of(&read.object.spec.realisation),
                Err(ResourceError::NotFound { .. }) => None,
                Err(error) => return Err(format!("fulfilment kind {kind}: {error}")),
            },
            None => None,
        };
        let cap = self.hosts.get(host)?.and_then(|host| host.lease_cap(realisation));
        Ok((realisation, cap))
    }
}

//! The observers' records for tests, read from an engine home's read surface.

use std::sync::Arc;

use flotilla_protocol::NodeId;
use flotilla_provisioning_testkit::EngineReads;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{HostSpec, HostStatus, InputMeta};

use crate::forge_observation::SourceOwnership;

/// What judges `reads`' home's forge sources, as the composition root wires it, with no election
/// made yet. The testkit cannot build it: it links the library, whose types are not this test build's.
pub(crate) fn ownership(reads: &EngineReads) -> SourceOwnership {
    SourceOwnership {
        home: NodeId::new(reads.home()),
        forges: reads.listed(),
        projects: reads.listed(),
        repositories: reads.keyed(),
        hosts: Arc::clone(&reads.ports.hosts) as _,
        elections: Arc::default(),
    }
}

/// `home`'s own daemon Host written through `reads`, with a heartbeat now when `heartbeat` says so.
pub(crate) async fn own_host(reads: &ResourceReads, namespace: &str, home: &str, heartbeat: bool) {
    let hosts = reads.keyed::<flotilla_resources::Host>();
    let host = hosts.create(namespace, &InputMeta::builder().name(home.into()).build(), HostSpec::default()).await.expect("own host");
    if heartbeat {
        let status = HostStatus { ready: true, heartbeat_at: Some(flotilla_resources::clock::now()), ..Default::default() };
        hosts.set_status(namespace, home, &host.metadata.resource_version, &status).await.expect("heartbeat");
    }
}

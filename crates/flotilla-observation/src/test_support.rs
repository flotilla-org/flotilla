//! The observers' records for tests, read from an engine home's read surface.

use flotilla_protocol::NodeId;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{HostSpec, HostStatus, InputMeta};

use crate::forge_observation::SourceOwnership;

/// What judges `home`'s forge sources, read through `reads` as the composition root wires it.
pub(crate) fn ownership(reads: &ResourceReads, home: &str) -> SourceOwnership {
    SourceOwnership {
        home: NodeId::new(home),
        forges: reads.listed(),
        projects: reads.listed(),
        repositories: reads.keyed(),
        hosts: reads.listed(),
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

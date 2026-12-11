#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::HashMap};

    use flotilla_protocol::{
        qualified_path::HostId, DaemonEvent, EnvironmentId, HostName, HostSummary, NodeId, NodeInfo, StreamKey, SystemInfo, ToolInventory,
    };

    use flotilla_projections::host_registry::HostRegistry;

    fn local_node() -> NodeInfo {
        NodeInfo::new(NodeId::new("local-node"), "local-host")
    }

    fn peer_node() -> NodeInfo {
        NodeInfo::new(NodeId::new("peer-node"), "peer-host")
    }

    fn summary_in(node: &NodeInfo, environment: &str) -> HostSummary {
        HostSummary {
            environment_id: EnvironmentId::host(HostId::new(environment)),
            host_name: Some(HostName::new(node.display_name.clone())),
            node: node.clone(),
            system: SystemInfo::default(),
            inventory: ToolInventory::default(),
            providers: vec![],
            environments: vec![],
        }
    }

    fn summary(node: &NodeInfo) -> HostSummary {
        summary_in(node, &format!("{}-host", node.node_id))
    }

    fn registry() -> HostRegistry {
        HostRegistry::new(local_node(), summary(&local_node()))
    }

    fn linked_snapshots(events: &[DaemonEvent]) -> Vec<(EnvironmentId, bool)> {
        events
            .iter()
            .filter_map(|event| match event {
                DaemonEvent::HostSnapshot(snapshot) => Some((snapshot.environment_id.clone(), snapshot.linked)),
                _ => None,
            })
            .collect()
    }

    // A home's link reaches every host presented for it, once per change.
    #[tokio::test]
    async fn linking_a_home_tells_each_of_its_hosts_once() {
        let registry = registry();
        let peer = peer_node();
        let (first, second) = (summary_in(&peer, "peer-a"), summary_in(&peer, "peer-b"));
        registry.publish_summary(first.clone(), &|_| {}).await;
        registry.publish_summary(second.clone(), &|_| {}).await;

        let events = RefCell::new(Vec::new());
        let emit = |event| events.borrow_mut().push(event);
        registry.set_linked(&peer.node_id, true, &emit).await;
        registry.set_linked(&peer.node_id, true, &emit).await;
        let mut told = linked_snapshots(&events.borrow());
        told.sort();
        assert_eq!(told, vec![(first.environment_id.clone(), true), (second.environment_id.clone(), true)]);
        assert!(registry.list_hosts(&HashMap::new()).await.hosts.iter().all(|entry| entry.linked));

        events.borrow_mut().clear();
        registry.set_linked(&peer.node_id, false, &emit).await;
        assert_eq!(linked_snapshots(&events.borrow()).len(), 2);
        let hosts = registry.list_hosts(&HashMap::new()).await.hosts;
        assert!(hosts.iter().filter(|entry| !entry.is_local).all(|entry| !entry.linked));
        assert!(hosts.iter().filter(|entry| entry.is_local).all(|entry| entry.linked));
    }

    #[tokio::test]
    async fn replay_uses_environment_id_stream_keys() {
        let registry = registry();
        registry.publish_summary(summary(&peer_node()), &|_| {}).await;

        let replay = registry.replay_host_events(&HashMap::new()).await;
        assert!(replay
            .iter()
            .any(|event| matches!(event, DaemonEvent::HostSnapshot(snapshot) if snapshot.node.node_id == peer_node().node_id)));

        let replay = registry
            .replay_host_events(&HashMap::from([(
                StreamKey::Host { environment_id: EnvironmentId::host(HostId::new("peer-node-host")) },
                2,
            )]))
            .await;
        assert!(!replay
            .iter()
            .any(|event| matches!(event, DaemonEvent::HostSnapshot(snapshot) if snapshot.node.node_id == peer_node().node_id)));
    }

    // Host records are the presentation's source: a host whose record goes is removed, and the
    // node's name then resolves through its remaining environment.
    #[tokio::test]
    async fn a_host_whose_record_goes_is_removed() {
        let registry = registry();
        let peer = peer_node();
        let (first, second) = (summary_in(&peer, "peer-a"), summary_in(&peer, "peer-b"));
        let local = summary(&local_node());
        registry
            .sync_resource_summaries(
                HashMap::from([
                    (local.environment_id.clone(), local.clone()),
                    (first.environment_id.clone(), first.clone()),
                    (second.environment_id.clone(), second.clone()),
                ]),
                &|_| {},
            )
            .await;

        let events = RefCell::new(Vec::new());
        registry
            .sync_resource_summaries(
                HashMap::from([(local.environment_id.clone(), local), (second.environment_id.clone(), second.clone())]),
                &|event| events.borrow_mut().push(event),
            )
            .await;
        assert!(events
            .borrow()
            .iter()
            .any(|event| matches!(event, DaemonEvent::HostRemoved { environment_id, .. } if *environment_id == first.environment_id)));
        assert!(registry.get_host_status(&first.environment_id, &HashMap::new()).await.is_err());
        assert_eq!(registry.environment_id_for_node(&peer.node_id).await, Some(second.environment_id));
        assert_eq!(registry.host_name_for_node(&peer.node_id).await, Some(HostName::new("peer-host")));
    }
}

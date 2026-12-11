use std::collections::{HashMap, HashSet};

use flotilla_protocol::{
    DaemonEvent, EnvironmentId, HostListEntry, HostListResponse, HostName, HostProvidersResponse, HostSnapshot, HostStatusResponse,
    HostSummary, NodeId, NodeInfo, StreamKey,
};
use tokio::sync::RwLock;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostCounts {
    pub repo_count: usize,
}

#[derive(Debug, Clone)]
struct HostState {
    node_id: NodeId,
    environment_id: EnvironmentId,
    summary: Option<HostSummary>,
    seq: u64,
    removed: bool,
}

/// The hosts this daemon presents: itself, and every host whose Host record it holds, each linked
/// while this host's Tender holds an available Binding of the host's front door.
pub struct HostRegistry {
    pub description_projection: tokio::sync::Mutex<()>,
    local_node: NodeInfo,
    hosts: RwLock<HashMap<EnvironmentId, HostState>>,
    node_environments: RwLock<HashMap<NodeId, EnvironmentId>>,
    local_host_summary: RwLock<HostSummary>,
    /// The homes whose front doors this host's Tender holds an available Binding of.
    linked: RwLock<HashSet<NodeId>>,
}

impl HostRegistry {
    pub fn new(local_node: NodeInfo, local_host_summary: HostSummary) -> Self {
        let mut hosts = HashMap::new();
        hosts.insert(
            local_host_summary.environment_id.clone(),
            HostState {
                node_id: local_node.node_id.clone(),
                environment_id: local_host_summary.environment_id.clone(),
                summary: Some(local_host_summary.clone()),
                seq: 1,
                removed: false,
            },
        );
        let mut node_environments = HashMap::new();
        node_environments.insert(local_node.node_id.clone(), local_host_summary.environment_id.clone());
        Self {
            description_projection: tokio::sync::Mutex::new(()),
            local_node,
            hosts: RwLock::new(hosts),
            node_environments: RwLock::new(node_environments),
            local_host_summary: RwLock::new(local_host_summary),
            linked: RwLock::new(HashSet::new()),
        }
    }

    #[allow(dead_code)]
    pub async fn local_host_summary(&self) -> HostSummary {
        self.local_host_summary.read().await.clone()
    }

    /// Whether `node` is this host or a home whose front door this host's Tender holds an available
    /// Binding of.
    pub async fn is_linked(&self, node: &NodeId) -> bool {
        *node == self.local_node.node_id || self.linked.read().await.contains(node)
    }

    /// The other homes linked now.
    pub async fn linked_homes(&self) -> Vec<NodeId> {
        let mut homes: Vec<_> = self.linked.read().await.iter().cloned().collect();
        homes.sort();
        homes
    }

    /// Records whether `home` is linked, telling subscribers of each of its hosts when that changes.
    pub async fn set_linked(&self, home: &NodeId, linked: bool, emit: &impl Fn(DaemonEvent)) {
        let changed = {
            let mut homes = self.linked.write().await;
            if linked {
                homes.insert(home.clone())
            } else {
                homes.remove(home)
            }
        };
        if !changed {
            return;
        }
        let snapshots: Vec<_> = {
            let mut hosts = self.hosts.write().await;
            hosts
                .values_mut()
                .filter(|state| !state.removed && state.node_id == *home)
                .map(|state| {
                    state.seq += 1;
                    build_host_snapshot(&self.local_node, state, linked)
                })
                .collect()
        };
        for snapshot in snapshots {
            emit(DaemonEvent::HostSnapshot(Box::new(snapshot)));
        }
    }

    pub async fn list_hosts(&self, counts: &HashMap<EnvironmentId, HostCounts>) -> HostListResponse {
        let linked = self.linked.read().await.clone();
        let hosts = self.hosts.read().await;
        let mut host_entries: Vec<_> = hosts
            .iter()
            .filter(|(_, state)| !state.removed)
            .map(|(environment_id, state)| build_host_list_entry(&self.local_node, &linked, counts, environment_id, state))
            .collect();
        host_entries.sort_by(|a, b| {
            b.is_local
                .cmp(&a.is_local)
                .then_with(|| a.node.as_ref().map(|node| &node.node_id).cmp(&b.node.as_ref().map(|node| &node.node_id)))
                .then_with(|| a.environment_id.cmp(&b.environment_id))
        });
        HostListResponse { hosts: host_entries }
    }

    pub async fn environment_id_for_node(&self, node_id: &NodeId) -> Option<EnvironmentId> {
        self.node_environments.read().await.get(node_id).cloned()
    }

    pub async fn node_id_for_host_name(&self, host: &HostName) -> Result<Option<NodeId>, String> {
        let hosts = self.hosts.read().await;
        let mut matches = hosts
            .values()
            .filter(|state| !state.removed)
            .filter_map(|state| {
                state
                    .summary
                    .as_ref()
                    .and_then(|summary| summary.host_name.as_ref())
                    .filter(|name| *name == host)
                    .map(|_| state.node_id.clone())
            })
            .collect::<Vec<_>>();
        matches.sort();
        matches.dedup();
        match matches.as_slice() {
            [] => Ok(None),
            [node_id] => Ok(Some(node_id.clone())),
            _ => Err(format!("host name '{host}' matches multiple homes")),
        }
    }

    pub async fn get_host_status(
        &self,
        environment_id: &EnvironmentId,
        counts: &HashMap<EnvironmentId, HostCounts>,
    ) -> Result<HostStatusResponse, String> {
        let hosts = self.hosts.read().await;
        let state = hosts.get(environment_id).filter(|state| !state.removed).ok_or_else(|| format!("host not found: {environment_id}"))?;
        let summary = state.summary.clone();
        let is_local = state.node_id == self.local_node.node_id;
        let node = summary.as_ref().map(|summary| summary.node.clone()).unwrap_or_else(|| self.node_info(&state.node_id));
        let host_name =
            summary.as_ref().and_then(|summary| summary.host_name.clone()).unwrap_or_else(|| HostName::new(node.display_name.clone()));
        Ok(HostStatusResponse {
            change_stream: None,
            environment_id: environment_id.clone(),
            host_name,
            node,
            is_local,
            linked: self.is_linked(&state.node_id).await,
            visible_environments: summary.as_ref().map(|summary| summary.environments.clone()).unwrap_or_default(),
            summary,
            repo_count: counts.get(environment_id).copied().unwrap_or_default().repo_count,
            blob_sync: None,
        })
    }

    pub async fn get_host_providers(
        &self,
        environment_id: &EnvironmentId,
        _counts: &HashMap<EnvironmentId, HostCounts>,
    ) -> Result<HostProvidersResponse, String> {
        let hosts = self.hosts.read().await;
        let state = hosts.get(environment_id).filter(|state| !state.removed).ok_or_else(|| format!("host not found: {environment_id}"))?;
        let summary = state.summary.clone().ok_or_else(|| format!("no summary available for host: {environment_id}"))?;
        Ok(HostProvidersResponse {
            environment_id: environment_id.clone(),
            host_name: summary.host_name.clone().unwrap_or_else(|| HostName::new(summary.node.display_name.clone())),
            node: summary.node.clone(),
            is_local: state.node_id == self.local_node.node_id,
            linked: self.is_linked(&state.node_id).await,
            visible_environments: summary.environments.clone(),
            summary,
        })
    }

    pub async fn host_name_for_node(&self, node_id: &NodeId) -> Option<HostName> {
        let environment_id = self.node_environments.read().await.get(node_id).cloned()?;
        self.hosts
            .read()
            .await
            .get(&environment_id)
            .filter(|state| !state.removed)
            .and_then(|state| state.summary.as_ref()?.host_name.clone())
    }

    pub async fn replay_host_events(&self, last_seen: &HashMap<StreamKey, u64>) -> Vec<DaemonEvent> {
        let linked = self.linked.read().await.clone();
        let mut events = Vec::new();
        for state in self.hosts.read().await.values() {
            let environment_id = state.environment_id.clone();
            let stream_key = StreamKey::Host { environment_id: environment_id.clone() };
            if last_seen.get(&stream_key).is_some_and(|seq| *seq == state.seq) {
                continue;
            }
            if state.removed {
                if last_seen.contains_key(&stream_key) {
                    events.push(DaemonEvent::HostRemoved { environment_id, seq: state.seq });
                }
            } else {
                let is_linked = state.node_id == self.local_node.node_id || linked.contains(&state.node_id);
                events.push(DaemonEvent::HostSnapshot(Box::new(build_host_snapshot(&self.local_node, state, is_linked))));
            }
        }
        events
    }

    /// Presents exactly the hosts `summaries` describe, from their Host records, beside this host.
    pub async fn sync_resource_summaries(&self, summaries: HashMap<EnvironmentId, HostSummary>, emit: &impl Fn(DaemonEvent)) {
        let removed: Vec<_> = {
            let hosts = self.hosts.read().await;
            hosts
                .values()
                .filter(|state| {
                    !state.removed && state.node_id != self.local_node.node_id && !summaries.contains_key(&state.environment_id)
                })
                .map(|state| state.environment_id.clone())
                .collect()
        };
        for environment_id in removed {
            self.remove_host_presentation(&environment_id, emit).await;
        }
        for summary in summaries.into_values() {
            if summary.node.node_id == self.local_node.node_id {
                *self.local_host_summary.write().await = summary.clone();
            }
            self.publish_summary(summary, emit).await;
        }
    }

    /// Presents `summary`'s host, as its Host record describes it.
    pub async fn publish_summary(&self, summary: HostSummary, emit: &impl Fn(DaemonEvent)) {
        let linked = self.is_linked(&summary.node.node_id).await;
        let snapshot = {
            let mut node_environments = self.node_environments.write().await;
            let mut hosts = self.hosts.write().await;
            if hosts.get(&summary.environment_id).is_some_and(|state| !state.removed && state.summary.as_ref() == Some(&summary)) {
                return;
            }
            let state = ensure_host_state(&mut hosts, &mut node_environments, &summary.node, summary.environment_id.clone());
            state.summary = Some(summary);
            state.removed = false;
            state.seq += 1;
            build_host_snapshot(&self.local_node, state, linked)
        };
        emit(DaemonEvent::HostSnapshot(Box::new(snapshot)));
    }

    async fn remove_host_presentation(&self, environment_id: &EnvironmentId, emit: &impl Fn(DaemonEvent)) {
        let mut environments = self.node_environments.write().await;
        let mut hosts = self.hosts.write().await;
        let Some(state) = hosts.get_mut(environment_id).filter(|state| !state.removed) else { return };
        let node_id = state.node_id.clone();
        state.summary = None;
        state.removed = true;
        state.seq += 1;
        let seq = state.seq;
        reassign_node_environment_if_needed(&hosts, &mut environments, &node_id, environment_id);
        emit(DaemonEvent::HostRemoved { environment_id: environment_id.clone(), seq });
    }

    pub fn apply_event(&self, event: &DaemonEvent) {
        match event {
            DaemonEvent::HostSnapshot(snap) => {
                let (Ok(mut hosts), Ok(mut node_environments)) = (self.hosts.try_write(), self.node_environments.try_write()) else {
                    return;
                };
                if hosts.get(&snap.environment_id).is_some_and(|state| state.seq > snap.seq) {
                    return;
                }
                let state = ensure_host_state(&mut hosts, &mut node_environments, &snap.node, snap.environment_id.clone());
                state.summary = Some(snap.summary.clone());
                state.seq = snap.seq;
                state.removed = false;
            }
            DaemonEvent::HostRemoved { environment_id, seq } => {
                let Ok(mut hosts) = self.hosts.try_write() else { return };
                let Some(state) = hosts.get_mut(environment_id).filter(|state| state.seq <= *seq) else { return };
                let node_id = state.node_id.clone();
                state.summary = None;
                state.seq = *seq;
                state.removed = true;
                if let Ok(mut node_environments) = self.node_environments.try_write() {
                    reassign_node_environment_if_needed(&hosts, &mut node_environments, &node_id, environment_id);
                }
            }
            _ => {}
        }
    }

    fn node_info(&self, node_id: &NodeId) -> NodeInfo {
        if *node_id == self.local_node.node_id {
            return self.local_node.clone();
        }
        NodeInfo::new(node_id.clone(), node_id.as_str())
    }
}

fn ensure_host_state<'a>(
    hosts: &'a mut HashMap<EnvironmentId, HostState>,
    node_environments: &mut HashMap<NodeId, EnvironmentId>,
    node: &NodeInfo,
    environment_id: EnvironmentId,
) -> &'a mut HostState {
    let node_id = node.node_id.clone();
    let should_update_mapping = node_environments
        .get(&node_id)
        .cloned()
        .is_none_or(|current| current == environment_id || hosts.get(&current).is_none_or(|state| state.removed));
    if should_update_mapping {
        node_environments.insert(node_id.clone(), environment_id.clone());
    }
    let state = hosts.entry(environment_id.clone()).or_insert_with(|| HostState {
        node_id: node_id.clone(),
        environment_id: environment_id.clone(),
        summary: None,
        seq: 1,
        removed: false,
    });
    state.node_id = node_id;
    state.environment_id = environment_id;
    state
}

fn build_host_snapshot(local_node: &NodeInfo, state: &HostState, linked: bool) -> HostSnapshot {
    debug_assert!(!state.removed, "removed hosts should not be materialized as snapshots");
    let summary = state.summary.clone().expect("a presented host has its summary");
    HostSnapshot {
        seq: state.seq,
        environment_id: state.environment_id.clone(),
        node: summary.node.clone(),
        is_local: state.node_id == local_node.node_id,
        linked,
        summary,
    }
}

fn reassign_node_environment_if_needed(
    hosts: &HashMap<EnvironmentId, HostState>,
    node_environments: &mut HashMap<NodeId, EnvironmentId>,
    node_id: &NodeId,
    removed_environment_id: &EnvironmentId,
) {
    if node_environments.get(node_id).is_some_and(|current| current != removed_environment_id) {
        return;
    }
    let replacement = hosts
        .values()
        .filter(|state| !state.removed && state.node_id == *node_id)
        .max_by(|left, right| left.seq.cmp(&right.seq).then_with(|| left.environment_id.cmp(&right.environment_id)))
        .map(|state| state.environment_id.clone());
    match replacement {
        Some(environment_id) => node_environments.insert(node_id.clone(), environment_id),
        None => node_environments.remove(node_id),
    };
}

fn build_host_list_entry(
    local_node: &NodeInfo,
    linked: &HashSet<NodeId>,
    counts: &HashMap<EnvironmentId, HostCounts>,
    environment_id: &EnvironmentId,
    state: &HostState,
) -> HostListEntry {
    let is_local = state.node_id == local_node.node_id;
    let node = state.summary.as_ref().map(|summary| summary.node.clone()).unwrap_or_else(|| local_node.clone());
    let host_name =
        state.summary.as_ref().and_then(|summary| summary.host_name.clone()).unwrap_or_else(|| HostName::new(node.display_name.clone()));
    HostListEntry {
        environment_id: Some(state.environment_id.clone()),
        host_name,
        node: Some(node),
        is_local,
        linked: is_local || linked.contains(&state.node_id),
        has_summary: state.summary.is_some(),
        repo_count: counts.get(environment_id).copied().unwrap_or_default().repo_count,
    }
}

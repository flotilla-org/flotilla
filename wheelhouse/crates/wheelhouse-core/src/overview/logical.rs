//! The overview's logical layout: its items (the sidebar's live workspaces
//! and the workspace subjects) grouped by the overview's Structure.
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use binnacle_core::{Key, Value};
use binnacle_group::items::{answer, Body, GroupKey as BGroupKey, Query};

use super::items::{default_structure, OverviewItems, Subject};

use crate::presentation::{PlacementNode, PresentationState, Presented, SurfaceSnapshot, UNPLACED_WORKSPACES_SECTION};
use crate::{EntityRef, PlacementKey, WorkspaceId};

/// The heading of the group holding workspaces nothing places.
pub const OTHER_WORKSPACES: &str = "Other workspaces";

/// One place the sidebar shows a live workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewEntry {
    pub section: String,
    /// The nodes from the section's top down to the workspace's own.
    pub path: Vec<OverviewStep>,
    /// It is a row of the workspaces nothing places, at the top of
    /// `section`.
    pub unplaced: bool,
    pub workspace_id: WorkspaceId,
    pub presented: Presented,
}

/// One node on an entry's path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewStep {
    pub key: PlacementKey,
    pub entity: EntityRef,
    pub label: String,
}

/// Every place `surface` shows a live workspace, in sidebar order: sections
/// in order, each walked depth first. Collapsed nodes' children count too.
pub fn entries(surface: &SurfaceSnapshot) -> Vec<OverviewEntry> {
    fn walk(section: &str, nodes: &[Rc<PlacementNode>], path: &mut Vec<OverviewStep>, out: &mut Vec<OverviewEntry>) {
        for node in nodes {
            path.push(OverviewStep { key: node.key.clone(), entity: node.entity.clone(), label: node.label.clone() });
            if let PresentationState::Live { workspace_id, .. } = node.state {
                out.push(OverviewEntry {
                    section: section.to_owned(),
                    unplaced: path.len() == 1 && node.loop_key.binding == UNPLACED_WORKSPACES_SECTION,
                    path: path.clone(),
                    workspace_id,
                    presented: node.content.presented.clone(),
                });
            }
            walk(section, &node.children, path, out);
            path.pop();
        }
    }
    let mut out = vec![];
    for section in &surface.sections {
        walk(&section.name, &section.nodes, &mut vec![], &mut out);
    }
    out
}

/// The kind of a local section's entity. It holds groups, so a path through
/// one is grouped by what comes after it.
pub const LOCAL_SECTION_KIND: &str = crate::presentation::system::SECTION;

/// What a group is: the entity at the top of a workspace's placement path,
/// below any local sections, whichever section places it, or none for
/// workspaces nothing places.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupKey {
    pub head: Option<EntityRef>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LogicalLayout {
    pub groups: Vec<Group>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub key: GroupKey,
    pub heading: String,
    pub clusters: Vec<Cluster>,
}

/// A group's workspaces under one of its children: a convoy's workspace and
/// its vessels', say. The group head's own workspace is a cluster of one.
#[derive(Debug, Clone, PartialEq)]
pub struct Cluster {
    pub key: PlacementKey,
    /// The cluster is the group head's own workspace, not a subtree under it.
    pub is_group_head: bool,
    /// Shown in the scene, in sidebar order.
    pub tiles: Vec<Tile>,
    /// Left out while collapsed, in sidebar order.
    pub hidden: Vec<Tile>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub workspace_id: WorkspaceId,
    /// What tells the workspace apart in its group: its own node's label.
    pub title: String,
    /// The kind of the entity its node presents.
    pub kind: String,
    pub presented: Presented,
    pub current: bool,
}

/// Group `entries` and `subjects` into the overview's logical layout,
/// through the overview's Structure ([`default_structure`]) over its items.
/// A local group is a group, like a project: the local sections above it
/// only arrange the sidebar. Each workspace appears once, at its deepest
/// place (the first, among equals), so a workspace the sidebar also lists
/// flat, under attention say, is grouped by its hierarchy. Groups, clusters
/// and tiles keep sidebar order.
///
/// A cluster in `collapsed` shows only its first workspace, unless it holds
/// `current`: the current workspace is always shown.
pub fn logical_layout(
    entries: &[OverviewEntry],
    subjects: &[Subject],
    current: Option<WorkspaceId>,
    collapsed: &BTreeSet<PlacementKey>,
) -> LogicalLayout {
    let mut chosen: BTreeMap<WorkspaceId, usize> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        let deeper = chosen.get(&entry.workspace_id).is_none_or(|&at| entry.path.len() > entries[at].path.len());
        if deeper {
            chosen.insert(entry.workspace_id, index);
        }
    }
    let mut order: Vec<usize> = chosen.into_values().collect();
    order.sort_unstable();
    let items = OverviewItems::new(entries, &order, subjects);
    let all = |query: &Query| answer(&items.description, &items.read, &query.clone().page(0..u64::MAX)).body;
    let group_of = |key: &BGroupKey| match key {
        BGroupKey::Item(id) => items.get(*id),
        BGroupKey::Value(Value::Text(id)) => id.parse().ok().and_then(|id| items.get(Key(id))),
        _ => None,
    };

    let mut layout = LogicalLayout::default();
    let Body::Groups(groups) = all(&Query::new(default_structure())) else { return layout };
    for group in groups.groups {
        let head = group_of(&group.key);
        let (key, heading) = match (&group.key, head) {
            (BGroupKey::Item(_), Some(head)) => (GroupKey { head: Some(head.entity.clone()) }, head.label.clone()),
            _ => (GroupKey { head: None }, OTHER_WORKSPACES.to_owned()),
        };
        let mut clusters = vec![];
        let Body::Groups(inner) = all(&group.members) else { continue };
        for cluster in inner.groups {
            let Some(item) = group_of(&cluster.key) else { continue };
            let Body::Members(members) = all(&cluster.members) else { continue };
            let tiles = (members.ids.iter().filter_map(|id| items.get(*id)))
                .filter_map(|member| {
                    let open = member.open.as_ref()?;
                    Some(Tile {
                        workspace_id: open.workspace_id,
                        title: member.label.clone(),
                        kind: member.entity.kind.clone(),
                        presented: open.presented.clone(),
                        current: Some(open.workspace_id) == current,
                    })
                })
                .collect();
            let is_group_head = key.head.is_some() && head.is_some_and(|head| head.id == item.id);
            clusters.push(Cluster { key: item.key.clone(), is_group_head, tiles, hidden: vec![] });
        }
        layout.groups.push(Group { key, heading, clusters });
    }
    for cluster in layout.groups.iter_mut().flat_map(|g| g.clusters.iter_mut()) {
        if collapsed.contains(&cluster.key) && !cluster.tiles.iter().any(|t| t.current) && cluster.tiles.len() > 1 {
            cluster.hidden = cluster.tiles.split_off(1);
        }
    }
    layout
}

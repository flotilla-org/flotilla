//! The overview's logical layout: its items (the sidebar's live workspaces
//! and the workspace subjects) grouped by the overview's Structure.
use std::collections::BTreeSet;
use std::rc::Rc;

use binnacle_core::{Key, Value};
use binnacle_group::items::{answer, membership, Body, GroupKey as BGroupKey, ItemId, Query};
use binnacle_group::Figure;

use super::items::{Facet, Grouping, OverviewItems, Subject};
use super::views::ItemView;
use crate::subject_source::subject_id;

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

/// The id of the group of workspaces nothing places, which no item's
/// (a hash with its top bit clear) can be.
pub const OTHER_GROUP_ID: u64 = u64::MAX;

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
    /// Its head's item id, or [`OTHER_GROUP_ID`]: stable while the head is.
    pub id: u64,
    pub key: GroupKey,
    pub heading: String,
    pub clusters: Vec<Cluster>,
}

/// A group's workspaces under one of its children: a convoy's workspace and
/// its vessels', say. The group head's own workspace is a cluster of one.
///
/// A cluster takes a slot for each of its open items, open or not, so
/// opening one moves nothing; collapsed, it takes one. Until it is opened
/// its members aren't read, and it is drawn from its label, count and
/// attention (wheelhouse#976: a collapsed group carries only its
/// aggregates).
#[derive(Debug, Clone, PartialEq)]
pub struct Cluster {
    /// The item it groups by.
    pub id: ItemId,
    pub key: PlacementKey,
    /// The cluster is the group head's own workspace, not a subtree under it.
    pub is_group_head: bool,
    /// Its label: the node it groups by.
    pub label: String,
    /// Its items open in a workspace.
    pub count: usize,
    /// How many of those want attention.
    pub attention: usize,
    /// Collapsed by hand: it takes one slot, and isn't opened.
    pub collapsed: bool,
    /// It holds the current workspace: it is never collapsed, and always
    /// opened.
    pub current: bool,
    /// Its members once opened, in sidebar order; none until then.
    pub tiles: Vec<Tile>,
    pub(super) open: bool,
    pub(super) members: Query,
}

impl Cluster {
    /// The slots it takes in the scene.
    pub fn slots(&self) -> usize {
        if self.collapsed {
            self.count.min(1)
        } else {
            self.count
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    /// The item it draws, its subject and the sidebar node that shows it.
    pub item: ItemId,
    pub entity: EntityRef,
    pub key: PlacementKey,
    pub workspace_id: WorkspaceId,
    /// What tells the workspace apart in its group: its own node's label.
    pub title: String,
    pub show_label: bool,
    /// The kind of the entity its node presents.
    pub kind: String,
    pub presented: Presented,
    pub current: bool,
    /// What it draws as, chosen for the camera the overview rests at.
    pub view: ItemView,
}

/// The tiles of the members `query` reads, in its range.
fn tiles(items: &OverviewItems, query: &Query, current: Option<WorkspaceId>) -> Vec<Tile> {
    let Body::Members(members) = answer(&items.description, &items.read, query).body else { return vec![] };
    (members.ids.iter().filter_map(|id| items.get(*id)))
        .filter_map(|member| {
            let open = member.open.as_ref()?;
            Some(Tile {
                item: member.id,
                entity: member.entity.clone(),
                key: member.key.clone(),
                workspace_id: open.workspace_id,
                title: member.label.clone(),
                show_label: true,
                kind: member.entity.kind.clone(),
                presented: open.presented.clone(),
                current: Some(open.workspace_id) == current,
                view: ItemView::default(),
            })
        })
        .collect()
}

pub(super) fn whole(items: &OverviewItems, query: &Query) -> Body {
    answer(&items.description, &items.read, &query.clone().page(0..u64::MAX)).body
}

pub(super) fn count(figure: Option<&Figure>) -> usize {
    match figure {
        Some(Figure::Count(n)) => *n as usize,
        _ => 0,
    }
}

/// The overview's logical layout over `items`, through its Structure
/// (the default grouping), with no cluster opened. A local group is a
/// group, like a project: the local sections above it only arrange the
/// sidebar. Groups and clusters keep sidebar order. A cluster in
/// `collapsed` is collapsed unless it holds `current`.
pub fn closed_layout(items: &OverviewItems, current: Option<WorkspaceId>, collapsed: &BTreeSet<PlacementKey>) -> LogicalLayout {
    grouped_layout(items, current, collapsed, Grouping::default())
}

// A category is a presentation location. Only its leaf tiles are actionable subjects.
fn category(facet: Facet, parent: u64, key: &BGroupKey) -> (EntityRef, String) {
    let (value, label) = match key {
        BGroupKey::Value(Value::Text(v)) => {
            (format!("value/{v}"), if facet == Facet::Attention { "Needs attention".to_owned() } else { v.clone() })
        }
        _ => ("missing".to_owned(), if facet == Facet::Attention { "No alert".to_owned() } else { format!("No {}", facet.name()) }),
    };
    (EntityRef::new("overview-category", facet.name(), format!("{parent}/{value}")), label)
}

pub(super) fn grouped_layout(
    items: &OverviewItems,
    current: Option<WorkspaceId>,
    collapsed: &BTreeSet<PlacementKey>,
    grouping: Grouping,
) -> LogicalLayout {
    let structure = grouping.structure();
    let item_of = |key: &BGroupKey| match key {
        BGroupKey::Item(id) => items.get(*id),
        BGroupKey::Value(Value::Text(id)) => id.parse().ok().and_then(|id| items.get(Key(id))),
        _ => None,
    };
    let focus =
        current.and_then(|workspace| items.open_in(workspace)).map(|id| membership(&items.description, &items.read, &structure, id));

    let mut layout = LogicalLayout::default();
    let Body::Groups(groups) = whole(items, &Query::new(structure)) else { return layout };
    for group in groups.groups {
        let head = (grouping.outer == Facet::Hierarchy).then(|| item_of(&group.key)).flatten();
        let (id, key, heading) = match (&group.key, head) {
            (BGroupKey::Item(_), Some(head)) => (head.id.0, GroupKey { head: Some(head.entity.clone()) }, head.label.clone()),
            _ if grouping.outer != Facet::Hierarchy => {
                let (entity, label) = category(grouping.outer, 0, &group.key);
                (subject_id(&entity).0, GroupKey { head: Some(entity) }, label)
            }
            _ => (OTHER_GROUP_ID, GroupKey { head: None }, OTHER_WORKSPACES.to_owned()),
        };
        let mut clusters = vec![];
        let Body::Groups(inner) = whole(items, &group.members) else { continue };
        for cluster in inner.groups {
            let (cluster_id, placement, label, is_group_head) = if grouping.inner != Facet::Hierarchy && grouping.inner != grouping.outer {
                let (entity, label) = category(grouping.inner, id, &cluster.key);
                (subject_id(&entity), PlacementKey::Subject(entity), label, false)
            } else {
                let Some(item) = item_of(&cluster.key) else { continue };
                (item.id, item.key.clone(), item.label.clone(), head.is_some_and(|head| head.id == item.id))
            };
            let holds_current = focus.as_ref().is_some_and(|m| m.contains(&cluster.members.within));
            clusters.push(Cluster {
                id: cluster_id,
                collapsed: !holds_current && collapsed.contains(&placement),
                key: placement,
                is_group_head,
                label,
                count: cluster.count as usize,
                attention: count(cluster.aggregates.get(1)),
                current: holds_current,
                tiles: vec![],
                open: false,
                members: cluster.members,
            });
        }
        layout.groups.push(Group { id, key, heading, clusters });
    }
    layout
}

impl LogicalLayout {
    /// Read cluster `cluster` of group `group`'s members, so it is drawn as
    /// its workspaces. A collapsed cluster stays closed.
    pub fn open(&mut self, items: &OverviewItems, group: usize, cluster: usize, current: Option<WorkspaceId>) {
        let Some(cluster) = self.groups.get_mut(group).and_then(|g| g.clusters.get_mut(cluster)) else { return };
        if cluster.collapsed || cluster.is_open() {
            return;
        }
        cluster.tiles = tiles(items, &cluster.members.clone().page(0..u64::MAX), current);
        cluster.open = true;
    }

    /// Every cluster, by group and cluster index.
    pub fn clusters(&self) -> impl Iterator<Item = (usize, usize, &Cluster)> {
        (self.groups.iter().enumerate()).flat_map(|(g, group)| group.clusters.iter().enumerate().map(move |(c, cluster)| (g, c, cluster)))
    }
}

/// Group `entries` and `subjects` into the overview's logical layout
/// ([`closed_layout`]), with every cluster that isn't collapsed opened. Each
/// workspace appears once, at its deepest place (the first, among equals),
/// so a workspace the sidebar also lists flat, under attention say, is
/// grouped by its hierarchy.
pub fn logical_layout(
    entries: &[OverviewEntry],
    subjects: &[Subject],
    current: Option<WorkspaceId>,
    collapsed: &BTreeSet<PlacementKey>,
) -> LogicalLayout {
    let items = OverviewItems::from_entries(entries, subjects);
    let mut layout = closed_layout(&items, current, collapsed);
    let all: Vec<(usize, usize)> = layout.clusters().map(|(g, c, _)| (g, c)).collect();
    for (g, c) in all {
        layout.open(&items, g, c, current);
    }
    layout
}

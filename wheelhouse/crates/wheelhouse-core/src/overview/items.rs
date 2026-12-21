//! The overview's items: the workspace subjects and the sidebar's live
//! workspaces, as binnacle items its Structure groups. See CONTEXT.md,
//! "Item Source", and wheelhouse#976.

use std::collections::BTreeMap;

use binnacle_core::{AggregateValue, SortColumn, SortDirection};
use binnacle_core::{Condition, Key, Scalar, Value};
use binnacle_group::items::{
    Attribute, Description, GroupBy, GroupOrder, Item, ItemField, ItemId, Missing, OrderBy, Relation, RelationField, Structure,
};

use super::logical::{OverviewEntry, LOCAL_SECTION_KIND};
use crate::presentation::{Presented, UNPLACED_WORKSPACES_SECTION};
use crate::subject_source::{subject_id, subject_kind};
use crate::{EntityRef, PlacementKey, WorkspaceId};

/// The item's own id, as text: a level on it puts each item in a group of
/// its own.
pub const ITEM_ID: Key = Key(0);
/// A grouping given over the item's tree: `other` for the workspaces
/// nothing places.
pub const ITEM_LOCAL_GROUP: Key = Key(1);
/// The parent's id, and the Parent Relation to it.
pub const ITEM_PARENT: Key = Key(2);
/// Where the sidebar shows its live workspace: its order.
pub const ITEM_ORDER: Key = Key(3);
/// `open` when it has a live workspace.
pub const ITEM_OPEN: Key = Key(4);
/// `attention` when its live workspace wants it.
pub const ITEM_ATTENTION: Key = Key(5);

pub(super) const KIND: Key = Key(6);
pub(super) const STATUS: Key = Key(7);
pub(super) const PROJECT: Key = Key(8);
pub(super) const CONVOY: Key = Key(9);
pub(super) const HOST: Key = Key(10);
pub(super) const SPEND: Key = Key(11);
pub(super) const COST: Key = Key(12);
pub(super) const REVENUE: Key = Key(13);
pub(super) const PRS: Key = Key(14);
const FIELDS: [(&str, Attribute); 15] = [
    ("id", Attribute::Categorical),
    ("local group", Attribute::Categorical),
    ("parent", Attribute::Categorical),
    ("order", Attribute::Continuous),
    ("open", Attribute::Categorical),
    ("attention", Attribute::Categorical),
    ("kind", Attribute::Categorical),
    ("status", Attribute::Categorical),
    ("project", Attribute::Categorical),
    ("convoy", Attribute::Categorical),
    ("host", Attribute::Categorical),
    ("spend", Attribute::Categorical),
    ("daily spend", Attribute::Continuous),
    ("revenue", Attribute::Continuous),
    ("prs", Attribute::Continuous),
];

/// [`ITEM_LOCAL_GROUP`]'s value for the workspaces nothing places.
pub const OTHER: &str = "other";
/// [`ITEM_OPEN`]'s value.
pub const OPEN: &str = "open";
/// [`ITEM_ATTENTION`]'s value.
pub const ATTENTION: &str = "attention";

/// A workspace subject the sidebar may not show: its entity, its parent's
/// and its label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub entity: EntityRef,
    pub parent: Option<EntityRef>,
    pub label: String,
}

/// One item: a subject, or a live workspace of one.
#[derive(Debug, Clone, PartialEq)]
pub struct OverviewItem {
    pub id: ItemId,
    pub entity: EntityRef,
    /// The sidebar node that shows it, or its subject's.
    pub key: PlacementKey,
    pub label: String,
    pub parent: Option<ItemId>,
    pub other: bool,
    pub order: Option<usize>,
    pub open: Option<Open>,
}

/// An item's live workspace, as the sidebar shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Open {
    pub workspace_id: WorkspaceId,
    pub presented: Presented,
}

/// The overview's items, described, with each one's binnacle reading.
#[derive(Debug, Clone, Default)]
pub struct OverviewItems {
    pub description: Description,
    pub items: Vec<OverviewItem>,
    pub read: Vec<Item>,
    by_id: BTreeMap<ItemId, usize>,
    by_workspace: BTreeMap<WorkspaceId, ItemId>,
}

/// An id for another item of the same subject: a second live workspace of
/// it, or the same node reached by another route.
fn another(id: ItemId, salt: &[u8]) -> ItemId {
    let mut hash = id.0 ^ 0x9e37_79b9_7f4a_7c15;
    for &byte in salt {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    Key(hash & !(1 << 63))
}

impl OverviewItems {
    /// The items of `entries` and `subjects`: each workspace once, at its
    /// deepest place in the sidebar (the first, among equals), so one the
    /// sidebar also lists flat, under attention say, is placed by its
    /// hierarchy.
    pub fn from_entries(entries: &[OverviewEntry], subjects: &[Subject]) -> Self {
        let mut chosen: BTreeMap<WorkspaceId, usize> = BTreeMap::new();
        for (index, entry) in entries.iter().enumerate() {
            let deeper = chosen.get(&entry.workspace_id).is_none_or(|&at| entry.path.len() > entries[at].path.len());
            if deeper {
                chosen.insert(entry.workspace_id, index);
            }
        }
        let mut order: Vec<usize> = chosen.into_values().collect();
        order.sort_unstable();
        OverviewItems::new(entries, &order, subjects)
    }

    /// The items of `entries` (each workspace once, at its first deepest
    /// place, as chosen) and of `subjects`. A placed item's parent is the
    /// node above it in the sidebar, below any local sections; a subject
    /// the sidebar doesn't place keeps its own.
    pub fn new(entries: &[OverviewEntry], chosen: &[usize], subjects: &[Subject]) -> Self {
        let mut out = OverviewItems {
            description: Description {
                fields: (FIELDS.iter().enumerate())
                    .map(|(i, (name, attribute))| ItemField::new(Key(i as u64), *name, *attribute))
                    .collect(),
                kinds: Vec::new(),
                kind: None,
                relations: vec![RelationField { field: ITEM_PARENT, relation: Some(Relation::Parent), resource: None }],
            },
            ..OverviewItems::default()
        };
        for &index in chosen {
            let entry = &entries[index];
            let start = entry.path.iter().take_while(|step| step.entity.kind == LOCAL_SECTION_KIND).count();
            let other = entry.section == UNPLACED_WORKSPACES_SECTION || entry.unplaced || entry.path.len() == start;
            let steps = if entry.path.len() == start { &entry.path[entry.path.len() - 1..] } else { &entry.path[start..] };
            let mut parent = None;
            for (at, step) in steps.iter().enumerate() {
                let own = at + 1 == steps.len();
                let mut id = subject_id(&step.entity);
                // Each workspace is grouped by its own path, so a node the
                // sidebar places under two parents is an item per route.
                if out.get(id).is_some_and(|item| item.parent != parent) {
                    id = another(id, &parent.map_or(0, |parent| parent.0).to_le_bytes());
                }
                if own && out.get(id).is_some_and(|item| item.open.is_some()) {
                    id = another(id, &entry.workspace_id.to_bytes());
                }
                let slot = match out.by_id.get(&id) {
                    Some(&slot) => slot,
                    None => {
                        out.by_id.insert(id, out.items.len());
                        out.items.push(OverviewItem {
                            id,
                            entity: step.entity.clone(),
                            key: step.key.clone(),
                            label: step.label.clone(),
                            parent,
                            other,
                            order: None,
                            open: None,
                        });
                        out.items.len() - 1
                    }
                };
                let item = &mut out.items[slot];
                if own {
                    item.order = Some(index);
                    item.open = Some(Open { workspace_id: entry.workspace_id, presented: entry.presented.clone() });
                    out.by_workspace.insert(entry.workspace_id, id);
                }
                parent = Some(id);
            }
        }
        for subject in subjects {
            let id = subject_id(&subject.entity);
            if out.by_id.contains_key(&id) {
                continue;
            }
            out.by_id.insert(id, out.items.len());
            out.items.push(OverviewItem {
                id,
                entity: subject.entity.clone(),
                key: PlacementKey::Subject(subject.entity.clone()),
                label: subject.label.clone(),
                parent: subject.parent.as_ref().map(subject_id),
                other: false,
                order: None,
                open: None,
            });
        }
        out.read = out.items.iter().map(|item| item.read(FIELDS.len())).collect();
        // Use the actual sidebar route. The same entity may be placed under several projects.
        for &index in chosen {
            let entry = &entries[index];
            let id = out.by_workspace[&entry.workspace_id];
            let row = &mut out.read[out.by_id[&id]];
            for step in entry.path.iter().rev() {
                let key = match subject_kind(&step.entity) {
                    "project" => PROJECT,
                    "convoy" => CONVOY,
                    "host" => HOST,
                    _ => continue,
                };
                let values = &mut row.values[key.0 as usize];
                if values.is_empty() {
                    values.push(Value::Text(step.entity.id.clone()));
                }
            }
        }
        out
    }

    pub fn get(&self, id: ItemId) -> Option<&OverviewItem> {
        self.by_id.get(&id).map(|&at| &self.items[at])
    }

    /// The item open in `workspace`.
    pub fn open_in(&self, workspace: WorkspaceId) -> Option<ItemId> {
        self.by_workspace.get(&workspace).copied()
    }
}

impl OverviewItem {
    fn read(&self, fields: usize) -> Item {
        let text = |s: &str| Value::Text(s.to_owned());
        let order = self.order.map(|order| order as f64);
        Item::new(self.id, fields, 1)
            .with_values(ITEM_ID.0 as usize, [text(&self.id.0.to_string())])
            .with_values(ITEM_LOCAL_GROUP.0 as usize, self.other.then(|| text(OTHER)))
            .with_values(ITEM_PARENT.0 as usize, self.parent.map(|parent| text(&parent.0.to_string())))
            .with_values(ITEM_ORDER.0 as usize, order.map(|order| text(&order.to_string())))
            .with_scalar(ITEM_ORDER.0 as usize, order.map(Scalar::Number))
            .with_values(ITEM_OPEN.0 as usize, self.open.as_ref().map(|_| text(OPEN)))
            .with_values(ITEM_ATTENTION.0 as usize, self.open.as_ref().filter(|open| open.presented.attention).map(|_| text(ATTENTION)))
            .with_values(KIND.0 as usize, Some(subject_kind(&self.entity)).filter(|s| !s.is_empty()).map(text))
            .with_values(
                STATUS.0 as usize,
                self.open.as_ref().and_then(|o| o.presented.status.as_deref()).filter(|s| !s.is_empty()).map(text),
            )
            .with_related(0, self.parent)
    }
}

/// The overview's default Structure: the open items, grouped by their local
/// group, else the top of their tree; then by the node below that, else
/// each by itself; groups and items in sidebar order.
pub fn default_structure() -> Structure {
    Structure {
        slicers: vec![Condition::one_of(ITEM_OPEN, vec![Value::Text(OPEN.to_owned())])],
        levels: vec![
            GroupBy::FirstOf {
                alternatives: vec![GroupBy::field(ITEM_LOCAL_GROUP), GroupBy::ancestor(ITEM_PARENT, 0)],
                missing: Missing::Overflow,
            },
            GroupBy::FirstOf { alternatives: vec![GroupBy::ancestor(ITEM_PARENT, 1), GroupBy::field(ITEM_ID)], missing: Missing::Overflow },
        ],
        values: vec![AggregateValue::new(Some(ITEM_ORDER), "minimum"), AggregateValue::new(Some(ITEM_ATTENTION), "count")],
        order: GroupOrder { by: OrderBy::Value(0), direction: SortDirection::Ascending },
        sort: vec![SortColumn { key: ITEM_ORDER, direction: SortDirection::Ascending }],
    }
}

/// Native overview choices over the facts available on every sidebar snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Facet {
    #[default]
    Hierarchy,
    Kind,
    Status,
    Attention,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Grouping {
    pub outer: Facet,
    pub inner: Facet,
}

impl Facet {
    fn field(self) -> Option<Key> {
        match self {
            Self::Hierarchy => None,
            Self::Kind => Some(KIND),
            Self::Status => Some(STATUS),
            Self::Attention => Some(ITEM_ATTENTION),
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Hierarchy => "hierarchy",
            Self::Kind => "kind",
            Self::Status => "status",
            Self::Attention => "attention",
        }
    }
}

impl Grouping {
    pub fn structure(self) -> Structure {
        let mut s = default_structure();
        if let Some(field) = self.outer.field() {
            s.levels[0] = GroupBy::field(field);
            s.levels[1] = GroupBy::field(ITEM_ID);
        }
        if self.inner != self.outer {
            if let Some(field) = self.inner.field() {
                s.levels[1] = GroupBy::field(field);
            }
        }
        s
    }
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Facts {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    pub project: Option<String>,
    pub convoy: Option<String>,
    pub hosts: Vec<String>,
    pub spend: u32,
    pub prs: u32,
    pub revenue: Option<u32>,
    pub age: f64,
}
impl OverviewItems {
    pub(super) fn enrich(&mut self, facts: &BTreeMap<String, Facts>) {
        for (item, row) in self.items.iter().zip(&mut self.read) {
            if let Some(f) = facts.get(&item.entity.id) {
                row.scalars[COST.0 as usize] = Some(Scalar::Number(f.spend as f64));
                row.scalars[REVENUE.0 as usize] = f.revenue.map(|v| Scalar::Number(v as f64));
                row.scalars[PRS.0 as usize] = Some(Scalar::Number(f.prs as f64));
                row.values[KIND.0 as usize] = vec![Value::Text(f.kind.clone())];
                row.values[PROJECT.0 as usize] = f.project.iter().cloned().map(Value::Text).collect();
                row.values[CONVOY.0 as usize] = f.convoy.iter().cloned().map(Value::Text).collect();
                row.values[HOST.0 as usize] = f.hosts.iter().cloned().map(Value::Text).collect();
                if f.spend > 0 {
                    row.values[SPEND.0 as usize] = vec![Value::Text(
                        match f.spend {
                            1..=9 => "<$10",
                            10..=40 => "$10–40",
                            _ => ">$40",
                        }
                        .into(),
                    )];
                }
            }
        }
    }
}

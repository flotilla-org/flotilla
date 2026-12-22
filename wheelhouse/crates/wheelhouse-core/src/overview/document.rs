//! Native presentation documents and nested placement. See docs/design/overview-acceptance.md.
use super::items::{default_structure, OverviewItems, ITEM_ATTENTION, KIND, STATUS};
use super::items::{CONVOY, COST, HOST, PROJECT, PRS, REVENUE, SPEND};
use super::logical::{count, whole, Cluster, Group, GroupKey, LogicalLayout};
use super::profiles::{self, Catalog, Setting};
use super::scene::{Scene, SceneCluster, SceneGroup, SceneOptions, SceneRect, SceneTile, ViewMode};
use crate::subject_source::subject_id;
use crate::{EntityRef, PlacementKey, WorkspaceId};
use binnacle_core::{AggregateValue, Condition, Value};
use binnacle_group::items::{membership, Body, GroupKey as Key, Query, Structure};

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Field {
    Project,
    Convoy,
    Kind,
    Status,
    Attention,
    Host,
    Spend,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Arrangement {
    Grid,
    Rows,
    Strip,
    Globe,
    Wall,
    Bubbles,
    Scatter,
    Table,
}
pub type Level = profiles::Level<Field>;

impl Field {
    fn binding(self) -> (&'static str, binnacle_core::Key) {
        match self {
            Field::Project => ("project", PROJECT),
            Field::Convoy => ("convoy", CONVOY),
            Field::Host => ("host", HOST),
            Field::Spend => ("spend", SPEND),
            Field::Status => ("status", STATUS),
            Field::Kind => ("kind", KIND),
            Field::Attention => ("attention", ITEM_ATTENTION),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub name: String,
    #[serde(default)]
    pub profiles: BTreeMap<String, Arrangement>,
    pub levels: Vec<Level>,
    pub members: String,
    #[serde(default)]
    pub catalog: Option<Catalog>,
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub edits: BTreeMap<usize, BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    pub item_overrides: BTreeMap<String, Setting>,
    #[serde(default)]
    pub instances: BTreeMap<u64, String>,
}
impl Document {
    pub fn parse(input: &str) -> Result<Self, String> {
        let doc: Self = serde_json::from_str(input).map_err(|e| e.to_string())?;
        doc.validate()?;
        Ok(doc)
    }
    /// Use the same grouping compiler with either sidebar or fixture field IDs.
    pub fn structure(&self, mut structure: Structure, key: impl Fn(Field) -> binnacle_core::Key) -> Structure {
        let Some(catalog) = &self.catalog else {
            // Earlier workspace documents grouped by ancestry. Keep their
            // original routes until saved presentations have been migrated.
            let hierarchy = default_structure().levels;
            structure.levels = self
                .levels
                .iter()
                .map(|level| match level.by {
                    Field::Project => hierarchy[0].clone(),
                    Field::Convoy => hierarchy[1].clone(),
                    field => binnacle_group::items::GroupBy::field(key(field)),
                })
                .collect();
            return structure;
        };
        structure.order = Default::default();
        if !self.kinds.is_empty() {
            structure.slicers.push(Condition::one_of(key(Field::Kind), self.kinds.iter().cloned().map(Value::Text).collect()));
        }
        structure.levels = self.levels.iter().map(|l| catalog.group_by(l, (l.by.binding().0, key(l.by)))).collect();
        structure
    }
    fn validate(&self) -> Result<(), String> {
        let doc = self;
        if doc.name.trim().is_empty() || doc.levels.is_empty() || doc.profiles.keys().any(|k| k.trim().is_empty()) {
            return Err("Expected a named presentation, levels and named profiles".into());
        }
        if let Some(catalog) = &doc.catalog {
            for (i, name) in doc.levels.iter().map(|l| &l.profile).chain([&doc.members]).enumerate() {
                if !catalog.names(if i == 0 { "groups" } else { "members" }, "").contains(name) || doc.arrangement(i, None).is_none() {
                    return Err(format!("Unknown profile {name}"));
                }
            }
            for (&id, name) in &doc.instances {
                if doc.arrangement(1, Some(id)).is_none() || !catalog.names("members", "").contains(name) {
                    return Err("Unknown override".into());
                }
            }
            return Ok(());
        }
        for name in doc.levels.iter().map(|l| &l.profile).chain([&doc.members]).chain(doc.instances.values()) {
            if !doc.profiles.contains_key(name) {
                return Err(format!("Unknown profile {name}"));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Caption {
    pub parent: u64,
    pub children_layout: Option<Arrangement>,
    pub id: u64,
    pub depth: usize,
    pub path: String,
    pub group: usize,
    pub text: String,
    pub rect: SceneRect,
}
#[derive(Default)]
struct Node {
    parent: u64,
    id: u64,
    depth: usize,
    path: String,
    children: Vec<usize>,
    group: usize,
    cluster: Option<usize>,
    title: String,
    profile: Option<Arrangement>,
    offsets: Vec<(f64, f64)>,
    size: (f64, f64),
    pos: (f64, f64),
}
#[derive(Default)]
pub(super) struct Tree {
    nodes: Vec<Node>,
    pub(super) metrics: Vec<Metrics>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metrics {
    pub children_layout: Option<Arrangement>,
    pub spend: Option<f64>,
    pub revenue: Option<f64>,
    pub prs: Option<f64>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub z: Option<f64>,
    pub size: f64,
}
impl Tree {
    pub(super) fn resolve(
        doc: &Document,
        items: &OverviewItems,
        current: Option<WorkspaceId>,
        collapsed: &BTreeSet<PlacementKey>,
    ) -> (LogicalLayout, Self) {
        let mut structure = doc.structure(default_structure(), |f| f.binding().1);
        if doc.catalog.is_some() {
            structure.values.extend([
                AggregateValue::new(Some(COST), "sum"),
                AggregateValue::new(Some(REVENUE), "maximum"),
                AggregateValue::new(Some(PRS), "sum"),
            ]);
        }
        let focus = current.and_then(|w| items.open_in(w)).map(|id| membership(&items.description, &items.read, &structure, id));
        let mut layout = LogicalLayout::default();
        let mut metrics = vec![];
        let axes = doc.resolution(0, None);
        let mut nodes = vec![Node { profile: doc.arrangement(0, None), ..Node::default() }];
        // Queries keep their Binnacle membership path. Keep only leaf queries for lazy opening.
        let mut stack = vec![(0usize, 0usize, 0u64, Query::new(structure))];
        while let Some((parent, depth, parent_id, q)) = stack.pop() {
            let Body::Groups(groups) = whole(items, &q) else { continue };
            let field = doc.levels[depth].by;
            let start = stack.len();
            for g in groups.groups {
                let title = match &g.key {
                    Key::Item(id) => items.get(*id).map(|i| i.label.clone()).unwrap_or_default(),
                    Key::Value(Value::Text(s)) => match field {
                        Field::Convoy if doc.catalog.is_some() => s.rsplit_once("convoy:").map_or(s.as_str(), |x| x.1).to_string(),
                        Field::Convoy => s
                            .parse()
                            .ok()
                            .and_then(|n| items.get(binnacle_core::Key(n)))
                            .map(|i| i.label.clone())
                            .unwrap_or_else(|| s.clone()),
                        Field::Attention => "Needs attention".into(),
                        _ => s.clone(),
                    },
                    _ if field == Field::Attention => "No alert".into(),
                    _ if doc.catalog.is_some() => "N/A".into(),
                    _ => "Unassigned".into(),
                };
                let entity = EntityRef::new("presentation", format!("{field:?}"), format!("{parent_id}/{:?}", g.key));
                let id = subject_id(&entity);
                let group = if depth == 0 {
                    let val = |i: usize| g.aggregates.get(i).and_then(|v| (*v).number());
                    let spend = val(2);
                    let revenue = if field == Field::Project { val(3) } else { None };
                    let prs = val(4);
                    let axis = |k: &str| match axes.text(k)? {
                        "count" => Some(g.count as f64),
                        "needsYou" => val(1),
                        "sum(spend)" => spend,
                        "revenue" => revenue,
                        "sum(prs)" => prs,
                        _ => None,
                    };
                    metrics.push(Metrics {
                        children_layout: doc.arrangement(1, Some(id.0)),
                        spend,
                        revenue,
                        prs,
                        x: axis("bindings.x"),
                        y: axis("bindings.y"),
                        z: axis("bindings.z"),
                        size: axis("bindings.size").unwrap_or(1.),
                    });
                    layout.groups.push(Group {
                        id: id.0,
                        key: GroupKey { head: Some(entity.clone()) },
                        heading: title.clone(),
                        clusters: vec![],
                    });
                    layout.groups.len() - 1
                } else {
                    nodes[parent].group
                };
                let index = nodes.len();
                nodes[parent].children.push(index);
                let profile = doc.arrangement(depth + 1, Some(id.0));
                let path = if parent == 0 { title.clone() } else { format!("{} › {title}", nodes[parent].path) };
                let mut node =
                    Node { parent: parent_id, id: id.0, depth: depth + 1, path, group, title: title.clone(), profile, ..Node::default() };
                if depth + 1 == doc.levels.len() {
                    let current = focus.as_ref().is_some_and(|m| m.contains(&g.members.within));
                    let key = PlacementKey::Subject(entity);
                    let clusters = &mut layout.groups[group].clusters;
                    node.cluster = Some(clusters.len());
                    clusters.push(Cluster {
                        id,
                        collapsed: !current && collapsed.contains(&key),
                        key,
                        is_group_head: false,
                        label: title,
                        count: g.count as usize,
                        attention: count(g.aggregates.get(1)),
                        current,
                        tiles: vec![],
                        open: false,
                        members: g.members,
                    });
                } else {
                    stack.push((index, depth + 1, id.0, g.members));
                }
                nodes.push(node);
            }
            stack[start..].reverse();
        }
        (layout, Self { nodes, metrics })
    }

    pub(super) fn place(&mut self, layout: &LogicalLayout, options: SceneOptions, captions: &mut Vec<Caption>) -> Scene {
        let w = options.aspect;
        let mut out = Scene {
            options: SceneOptions { mode: ViewMode::Grid, ..options },
            tiles: vec![],
            groups: vec![],
            clusters: vec![],
            bounds: SceneRect::default(),
        };
        captions.clear();
        for i in (0..self.nodes.len()).rev() {
            let n = &self.nodes[i];
            let sizes: Vec<_> = match n.cluster {
                Some(c) => vec![(w, 1.26); layout.groups[n.group].clusters[c].slots()],
                None => n.children.iter().map(|&j| self.nodes[j].size).collect(),
            };
            let n = &mut self.nodes[i];
            let len = sizes.len().max(1);
            let cols = match n.profile.unwrap_or(Arrangement::Grid) {
                Arrangement::Strip => len,
                Arrangement::Rows | Arrangement::Table => 1,
                Arrangement::Grid | Arrangement::Globe | Arrangement::Wall | Arrangement::Scatter | Arrangement::Bubbles => {
                    let (width, height) = sizes.iter().fold((0f64, 0f64), |(a, b), &(x, y)| (a.max(x), b.max(y)));
                    ((len as f64 * w * height / width.max(0.001)).sqrt().round() as usize).clamp(1, len)
                }
            };
            let gap = if n.cluster.is_some() { 0.08 } else { 0.22 };
            let mut width = 0f64;
            let mut y = if i == 0 { 0.0 } else { 0.34 };
            n.offsets.clear();
            for row in sizes.chunks(cols) {
                let mut x = 0.0;
                let mut h = 0f64;
                for &(a, b) in row {
                    n.offsets.push((x, y));
                    x += a + gap;
                    h = h.max(b);
                }
                width = width.max(x - gap);
                y += h + gap;
            }
            n.size = (width, y);
        }
        let (width, height) = self.nodes[0].size;
        out.bounds = SceneRect { x0: -0.18, y0: -0.55, x1: width + 0.18, y1: height + 0.1 };
        for i in 0..self.nodes.len() {
            let (parents, children) = self.nodes.split_at_mut(i + 1);
            let n = &parents[i];
            let (x, y) = n.pos;
            for (&j, &(dx, dy)) in n.children.iter().zip(&n.offsets) {
                children[j - i - 1].pos = (x + dx, y + dy);
            }
            if i == 0 {
                continue;
            }
            let (a, b) = n.size;
            let group = &layout.groups[n.group];
            let heading = SceneRect { x0: x, y0: y, x1: x + a, y1: y + 0.3 };
            if i <= parents[0].children.len() {
                out.groups.push(SceneGroup {
                    key: group.key.clone(),
                    heading,
                    bounds: SceneRect { x0: x, y0: y, x1: x + a, y1: y + b },
                    regions: vec![],
                    slide: 0.,
                    slide_min: 0.,
                });
            } else {
                captions.push(Caption {
                    parent: n.parent,
                    children_layout: n.profile,
                    id: n.id,
                    depth: n.depth,
                    path: n.path.clone(),
                    group: n.group,
                    text: n.title.clone(),
                    rect: heading,
                });
            }
            if let Some(c) = n.cluster {
                let cluster = &group.clusters[c];
                let mut cells = vec![];
                let mut regions = vec![];
                for (k, &(dx, dy)) in n.offsets.iter().enumerate() {
                    let rect = SceneRect { x0: x + dx, y0: y + dy, x1: x + dx + w, y1: y + dy + 1. };
                    let label = SceneRect { y0: rect.y1 + 0.02, y1: rect.y1 + 0.26, ..rect };
                    if let Some(tile) = cluster.tiles.get(k) {
                        out.tiles.push(SceneTile { workspace_id: tile.workspace_id, group: n.group, cluster: c, rect, label });
                    }
                    cells.push(rect);
                    regions.push(SceneRect { y1: label.y1, ..rect });
                }
                out.groups[n.group].regions.push(regions);
                out.clusters.push(SceneCluster { group: n.group, cluster: c, key: cluster.key.clone(), cells });
            }
        }
        out
    }
}

#[derive(Clone, Debug)]
pub struct Book {
    saved: Vec<Document>,
    index: usize,
    draft: Document,
    encoded: String,
}
impl Book {
    pub fn read(json: &str) -> Result<Self, String> {
        // Built-in books share a catalogue. Edited books can also carry per-document overrides.
        let (index, saved): (usize, Vec<Document>) = if json.trim_start().starts_with('{') {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct File {
                selected: usize,
                presentations: Vec<Document>,
                catalog: Catalog,
            }
            let mut shared: File = serde_json::from_str(json).map_err(|e| e.to_string())?;
            for doc in &mut shared.presentations {
                if doc.catalog.is_some() {
                    return Err("Conflicting catalogues".into());
                }
                doc.catalog = Some(shared.catalog.clone());
            }
            (shared.selected, shared.presentations)
        } else {
            serde_json::from_str(json).map_err(|e| e.to_string())?
        };
        for doc in &saved {
            doc.validate()?;
        }
        let draft = saved.get(index).ok_or("Missing presentation")?.clone();
        Ok(Self { saved, index, draft, encoded: json.into() })
    }
    pub fn draft(&self) -> &Document {
        &self.draft
    }
    pub fn changed(&self) -> bool {
        self.draft != self.saved[self.index]
    }
    pub fn encoded(&self) -> &str {
        &self.encoded
    }
    pub fn len(&self) -> usize {
        self.saved.len()
    }
    pub fn is_empty(&self) -> bool {
        self.saved.is_empty()
    }
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.saved.iter().map(|d| d.name.as_str())
    }
    pub fn index(&self) -> usize {
        self.index
    }
    pub fn jump(&mut self, index: usize) {
        if index < self.saved.len() {
            self.index = index;
            self.revert();
        }
    }
    pub fn select(&mut self, next: bool) {
        let n = self.saved.len();
        self.index = (self.index + if next { 1 } else { n - 1 }) % n;
        self.revert();
    }
    pub fn revert(&mut self) {
        self.draft = self.saved[self.index].clone();
    }
    /// Follow an append or update without importing the writer's selection.
    /// Keep the original base of a dirty draft for conflict detection at save.
    pub fn follow_saved(&mut self, current: &str) -> Result<bool, String> {
        if self.changed() || self.encoded == current {
            return Ok(false);
        }
        let mut latest = Self::read(current)?;
        if self.index >= latest.len() {
            return Err("Missing local presentation".into());
        }
        latest.jump(self.index);
        *self = latest;
        Ok(true)
    }
    /// Other windows can update or append entries while this one edits a draft.
    /// The native editor never reorders or removes saved documents. If the slot
    /// changed under an edit, preserve the local version as a separate copy.
    pub fn save_against(&mut self, copy: bool, current: &str) -> Result<(), String> {
        if current.is_empty() || current == self.encoded {
            self.save(copy);
            return Ok(());
        }
        let latest = Self::read(current)?;
        let slot = latest.saved.get(self.index);
        let diverged = slot != self.saved.get(self.index);
        let mut append = copy || slot.is_none();
        if !append && diverged {
            if self.changed() {
                append = slot != Some(&self.draft);
            } else {
                self.draft = latest.saved[self.index].clone();
            }
        }
        self.saved = latest.saved;
        self.save(append);
        Ok(())
    }
    pub fn save(&mut self, copy: bool) {
        if copy {
            self.index = self.saved.len();
            self.draft.name = format!("Presentation {}", self.index + 1);
            self.saved.push(self.draft.clone());
        } else {
            self.saved[self.index] = self.draft.clone();
        }
        // Trial installations can have ancestry layouts or private catalogues.
        // Keep these intact until they can be represented by a shared catalogue.
        self.encoded = match &self.draft.catalog {
            Some(catalog) if self.saved.iter().all(|d| d.profiles.is_empty() && d.catalog.as_ref() == Some(catalog)) => {
                let mut presentations = Vec::with_capacity(self.saved.len());
                for doc in &self.saved {
                    let mut value = serde_json::json!(doc);
                    let fields = value.as_object_mut().expect("document object");
                    fields.remove("profiles");
                    fields.remove("catalog");
                    presentations.push(value);
                }
                serde_json::json!({"selected":self.index,"presentations":presentations,"catalog":catalog}).to_string()
            }
            _ => serde_json::to_string(&(self.index, &self.saved)).expect("strings and indices"),
        };
    }
    pub fn add(&mut self) {
        let options = [Field::Project, Field::Convoy, Field::Kind, Field::Status, Field::Attention];
        let by = options.into_iter().find(|&f| self.draft.levels.iter().all(|l| l.by != f)).unwrap_or(Field::Kind);
        self.draft.levels.push(Level { by, many: Default::default(), none: Default::default(), profile: self.draft.members.clone() });
    }
    pub fn remove(&mut self, i: usize) {
        if self.draft.levels.len() > 1 && i < self.draft.levels.len() {
            if i == 0 && self.draft.catalog.is_some() {
                self.draft.levels[1].profile = self.draft.levels[0].profile.clone();
            }
            self.draft.levels.remove(i);
        }
    }
    pub fn earlier(&mut self, i: usize) {
        if i > 0 && i < self.draft.levels.len() {
            // Group and member profiles have different registries. Keep profile slots at their scope.
            if self.draft.catalog.is_some() {
                self.draft.levels.swap(i - 1, i);
                let (left, right) = self.draft.levels.split_at_mut(i);
                std::mem::swap(&mut left[i - 1].profile, &mut right[0].profile);
            } else {
                self.draft.levels.swap(i, i - 1);
            }
        }
    }
    pub fn field(&mut self, i: usize) {
        use Field::*;
        if let Some(l) = self.draft.levels.get_mut(i) {
            l.by = match l.by {
                Project => Convoy,
                Convoy => Kind,
                Kind => Status,
                Status => Attention,
                Attention if self.draft.catalog.is_some() => Host,
                Host => Spend,
                Spend | Attention => Project,
            };
        }
    }
    pub fn choose_local(&mut self, group: u64, name: &str) -> Result<(), String> {
        let cat = self.draft.catalog.as_ref().ok_or("No profile catalogue")?;
        if !cat.layout_names("members").iter().any(|n| n == name) {
            return Err("Invalid member profile".into());
        }
        self.draft.instances.insert(group, name.to_owned());
        Ok(())
    }
    pub fn choose_profile(&mut self, level: usize, name: &str) -> Result<(), String> {
        let d = &mut self.draft;
        let cat = d.catalog.as_ref().ok_or("No profile catalogue")?;
        let target = if level == 0 { "groups" } else { "members" };
        if level > d.levels.len() || !cat.layout_names(target).iter().any(|n| n == name) {
            return Err("Invalid level or profile".into());
        }
        if let Some(l) = d.levels.get_mut(level) {
            name.clone_into(&mut l.profile);
        } else {
            name.clone_into(&mut d.members);
        }
        Ok(())
    }
    pub fn profile(&mut self, i: usize, group: Option<u64>) {
        let d = &mut self.draft;
        let slot = if let Some(id) = group {
            d.instances.entry(id).or_insert_with(|| d.levels.get(1).map(|l| l.profile.clone()).unwrap_or_else(|| d.members.clone()))
        } else if let Some(l) = d.levels.get_mut(i) {
            &mut l.profile
        } else {
            &mut d.members
        };
        if let Some(cat) = &d.catalog {
            let names = cat.layout_names(if i == 0 && group.is_none() { "groups" } else { "members" });
            if let Some(index) = names.iter().position(|n| n == slot) {
                *slot = names[(index + 1) % names.len()].clone();
            }
            return;
        }
        *slot = d.profiles.keys().find(|s| *s > slot).or_else(|| d.profiles.keys().next()).unwrap().clone();
    }
    pub fn inherit(&mut self, id: u64) {
        self.draft.instances.remove(&id);
    }
}

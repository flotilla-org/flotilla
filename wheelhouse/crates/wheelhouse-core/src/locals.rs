//! Local sections, groups and pins: the one reading of the local entities
//! the core keeps, and the edits that change them (docs/design/drag-model.md,
//! "Sections and groups as data" and "Titles").
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{presentation::system, EntityRef, MetadataValue};

/// The default group's ID, and its section's, when the core makes them.
pub const DEFAULT_ID: &str = "workspaces";
/// Their name.
pub const DEFAULT_LABEL: &str = "Workspaces";
/// The title of a section with no groups and no name of its own.
pub const UNTITLED: &str = "Section";
/// A group's pins come after its workspaces, from this position on.
pub const PIN_POSITION_BASE: u64 = 1_000_000;

const POSITION: &str = ".position";
const LABEL: &str = "display.label";
const PIN_LABEL: &str = ".label";
const PIN_SOURCE: &str = ".source";
const PIN_COMPACT: &str = ".compact";

/// The local entities and their facts, as the core stores them.
pub type Entities = BTreeMap<EntityRef, BTreeMap<String, MetadataValue>>;

/// The local sections, each with its groups, each with its pins, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Locals {
    pub sections: Vec<Section>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Section {
    pub id: String,
    /// Its title: a name of its own, else its groups' names.
    pub label: String,
    /// The title is a name of its own, not its groups' names.
    pub named: bool,
    pub position: Option<u64>,
    pub groups: Vec<Group>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Group {
    pub id: String,
    pub label: String,
    /// Marked the default group, which hosts the workspaces nothing else
    /// places and can't be deleted.
    pub default: bool,
    pub position: Option<u64>,
    pub pins: Vec<Pin>,
}

/// A pin (a `.ref`, a ghost), known by its ID, the ghost id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Pin {
    pub ghost: String,
    #[serde(flatten)]
    pub facts: PinFacts,
    pub position: Option<u64>,
}

/// A pin's own facts. A pin whose target is gone still shows, by its label.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinFacts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<EntityRef>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub source: String,
    /// Shown as a row rather than a card.
    #[serde(default)]
    pub compact: bool,
}

/// An edit of the local sections, groups and pins. The host makes new IDs.
/// After any edit the core renumbers every run, keeps a default group when
/// asked to, and gives each section without a name of its own its groups'
/// names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum Edit {
    /// A section at the end, holding a new group when `group` names one:
    /// the section then borrows its name.
    AddSection {
        section: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<NewGroup>,
    },
    /// Rename a section. One without a name of its own showing one group
    /// renames that group; an empty name makes it show its groups' names.
    RenameSection {
        section: String,
        label: String,
    },
    /// Delete a section and its groups and pins, unless it holds the
    /// default group. Workspaces living in them move to the default group.
    DeleteSection {
        section: String,
    },
    /// A group at the end of a section.
    AddGroup {
        section: String,
        group: String,
        label: String,
    },
    /// Rename a group; the name can't be empty.
    RenameGroup {
        group: String,
        label: String,
    },
    /// Delete a group and its pins, and its section when that is left
    /// without groups; never the default group.
    DeleteGroup {
        group: String,
    },
    /// Move groups, in order, with their pins, leaving out the default
    /// group, which stays where it is. A section they leave without groups
    /// goes.
    MoveGroups {
        groups: Vec<String>,
        to: GroupsTo,
    },
    /// A new pin in a group, before the pin at `index`, or last.
    AddPin {
        group: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        ghost: String,
        #[serde(flatten)]
        pin: PinFacts,
    },
    /// Move a pin into a group (from wherever it is), before the pin there
    /// at `index`, or last. `index` counts the group's pins as an insertion
    /// line does, the pin moved included, so before itself it stays.
    MovePin {
        ghost: String,
        group: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    RemovePin {
        ghost: String,
    },
    /// Replace a pin's own facts; it stays where it is.
    UpdatePin {
        ghost: String,
        #[serde(flatten)]
        pin: PinFacts,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewGroup {
    pub id: String,
    pub label: String,
}

/// Where moved groups go.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "to", rename_all = "kebab-case")]
pub enum GroupsTo {
    /// Into a section, after one of its groups (none: before its first).
    Section {
        section: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    /// Into a new section of their own, at the end.
    NewSection { section: String },
}

impl Edit {
    /// Its stable name, the intent's.
    pub fn name(&self) -> &'static str {
        match self {
            Self::AddSection { .. } => "add-section",
            Self::RenameSection { .. } => "rename-section",
            Self::DeleteSection { .. } => "delete-section",
            Self::AddGroup { .. } => "add-group",
            Self::RenameGroup { .. } => "rename-group",
            Self::DeleteGroup { .. } => "delete-group",
            Self::MoveGroups { .. } => "move-groups",
            Self::AddPin { .. } => "add-pin",
            Self::MovePin { .. } => "move-pin",
            Self::RemovePin { .. } => "remove-pin",
            Self::UpdatePin { .. } => "update-pin",
        }
    }
}

/// A `.position` fact: an integer, or decimal text (as hosts write it).
/// None when missing or unreadable; such an entity sorts last.
pub fn position(facts: &BTreeMap<String, MetadataValue>) -> Option<u64> {
    match facts.get(POSITION) {
        Some(MetadataValue::Integer(n)) => u64::try_from(*n).ok(),
        Some(MetadataValue::Text(text)) => text.trim().parse().ok(),
        _ => None,
    }
}

/// An entity-reference fact's first entity.
fn first_ref<'a>(facts: &'a BTreeMap<String, MetadataValue>, key: &str) -> Option<&'a EntityRef> {
    match facts.get(key) {
        Some(MetadataValue::EntityRefs(refs)) => refs.first(),
        _ => None,
    }
}

fn text(facts: &BTreeMap<String, MetadataValue>, key: &str) -> String {
    match facts.get(key) {
        Some(MetadataValue::Text(text)) => text.to_string(),
        _ => String::new(),
    }
}

fn flag(facts: &BTreeMap<String, MetadataValue>, key: &str) -> bool {
    matches!(facts.get(key), Some(MetadataValue::Bool(true)))
}

/// A section's groups' names, joined; [`UNTITLED`] without any.
pub fn group_names(groups: &[Group]) -> String {
    match groups.is_empty() {
        true => UNTITLED.to_owned(),
        false => groups.iter().map(|group| group.label.as_str()).collect::<Vec<_>>().join(", "),
    }
}

impl Locals {
    /// The local entities as sections, groups and pins: each run in
    /// position order, ties in key order; a group whose section is gone, or
    /// a pin whose group is, is left out.
    pub fn of(local: &Entities) -> Self {
        let sorted = |kind: &str| {
            let mut entities: Vec<_> = local.iter().filter(|(entity, _)| entity.kind == kind).collect();
            // Stable: equal positions keep key order.
            entities.sort_by_key(|(_, facts)| position(facts).unwrap_or(u64::MAX));
            entities
        };
        let mut sections: Vec<Section> = sorted(system::SECTION)
            .into_iter()
            .map(|(entity, facts)| Section {
                id: entity.id.clone(),
                label: text(facts, LABEL),
                named: false,
                position: position(facts),
                groups: vec![],
            })
            .collect();
        let section_at: BTreeMap<String, usize> = sections.iter().enumerate().map(|(at, section)| (section.id.clone(), at)).collect();
        for (entity, facts) in sorted(system::GROUP) {
            let Some(&at) = first_ref(facts, system::SECTION).and_then(|section| section_at.get(&section.id)) else {
                continue;
            };
            sections[at].groups.push(Group {
                id: entity.id.clone(),
                label: text(facts, LABEL),
                default: flag(facts, system::DEFAULT),
                position: position(facts),
                pins: vec![],
            });
        }
        let mut group_at = BTreeMap::new();
        for (s, section) in sections.iter().enumerate() {
            for (g, group) in section.groups.iter().enumerate() {
                group_at.entry(group.id.clone()).or_insert((s, g));
            }
        }
        for (entity, facts) in sorted(system::REF) {
            let Some(&(s, g)) = first_ref(facts, system::GROUP).and_then(|group| group_at.get(&group.id)) else {
                continue;
            };
            sections[s].groups[g].pins.push(Pin {
                ghost: entity.id.clone(),
                facts: PinFacts {
                    target: first_ref(facts, system::TARGET).cloned(),
                    label: text(facts, PIN_LABEL),
                    source: text(facts, PIN_SOURCE),
                    compact: flag(facts, PIN_COMPACT),
                },
                position: position(facts),
            });
        }
        for section in &mut sections {
            section.named = section.label != group_names(&section.groups);
        }
        Self { sections }
    }

    pub fn section(&self, id: &str) -> Option<&Section> {
        self.sections.iter().find(|section| section.id == id)
    }

    /// A group, with its section.
    pub fn group(&self, id: &str) -> Option<(&Section, &Group)> {
        self.sections.iter().find_map(|section| section.groups.iter().find(|group| group.id == id).map(|group| (section, group)))
    }

    /// A pin, with its group.
    pub fn pin(&self, ghost: &str) -> Option<(&Group, &Pin)> {
        self.groups().find_map(|group| group.pins.iter().find(|pin| pin.ghost == ghost).map(|pin| (group, pin)))
    }

    pub fn groups(&self) -> impl Iterator<Item = &Group> {
        self.sections.iter().flat_map(|section| &section.groups)
    }

    /// The group workspaces with no other home live in: the first marked
    /// default, else [`DEFAULT_ID`] (which the host makes).
    pub fn default_group(&self) -> &str {
        self.groups().find(|group| group.default).map_or(DEFAULT_ID, |group| group.id.as_str())
    }

    fn has_default(&self) -> bool {
        self.groups().any(|group| group.default)
    }

    /// These locals with an edit applied, then [`settle`](Self::settle)d;
    /// a refused edit leaves these as they are.
    pub fn edited(&self, edit: Edit, keep_default: bool) -> Result<Locals, String> {
        let mut next = self.clone();
        next.apply(edit)?;
        next.settle(keep_default);
        Ok(next)
    }

    fn ids_in_use(&self) -> BTreeSet<&str> {
        self.sections.iter().map(|section| section.id.as_str()).chain(self.groups().map(|group| group.id.as_str())).collect()
    }

    fn section_mut(&mut self, id: &str) -> Result<&mut Section, String> {
        self.sections.iter_mut().find(|section| section.id == id).ok_or_else(|| format!("no section {id:?}"))
    }

    fn group_mut(&mut self, id: &str) -> Result<&mut Group, String> {
        self.sections
            .iter_mut()
            .flat_map(|section| &mut section.groups)
            .find(|group| group.id == id)
            .ok_or_else(|| format!("no group {id:?}"))
    }

    fn fresh(&self, id: &str, what: &str) -> Result<(), String> {
        if id.is_empty() {
            return Err(format!("a {what} needs an ID"));
        }
        if self.ids_in_use().contains(id) {
            return Err(format!("{id:?} is already a section or group"));
        }
        Ok(())
    }

    /// Takes the pin `ghost` out of whichever group holds it.
    fn take_pin(&mut self, ghost: &str) -> Result<Pin, String> {
        for group in self.sections.iter_mut().flat_map(|section| &mut section.groups) {
            if let Some(at) = group.pins.iter().position(|pin| pin.ghost == ghost) {
                return Ok(group.pins.remove(at));
            }
        }
        Err(format!("no pin {ghost:?}"))
    }

    /// Removes sections left without groups, but `keep`.
    fn drop_empty_sections(&mut self, emptied: &BTreeSet<String>, keep: Option<&str>) {
        self.sections.retain(|section| !section.groups.is_empty() || !emptied.contains(&section.id) || Some(section.id.as_str()) == keep);
    }

    fn apply(&mut self, edit: Edit) -> Result<(), String> {
        match edit {
            Edit::AddSection { section, group } => {
                self.fresh(&section, "section")?;
                let mut groups = vec![];
                if let Some(NewGroup { id, label }) = group {
                    if id == section {
                        return Err(format!("{id:?} is already a section or group"));
                    }
                    self.fresh(&id, "group")?;
                    groups.push(Group { id, label: named(&label)?, default: false, position: None, pins: vec![] });
                }
                self.sections.push(Section { id: section, label: String::new(), named: false, position: None, groups });
            }
            Edit::RenameSection { section, label } => {
                let label = label.trim().to_owned();
                let target = self.section_mut(&section)?;
                if !target.named && target.groups.len() == 1 {
                    let only = target.groups[0].id.clone();
                    return self.apply(Edit::RenameGroup { group: only, label });
                }
                target.named = !label.is_empty() && label != group_names(&target.groups);
                if target.named {
                    target.label = label;
                }
            }
            Edit::DeleteSection { section } => {
                let target = self.section(&section).ok_or_else(|| format!("no section {section:?}"))?;
                if target.groups.iter().any(|group| group.default) {
                    return Err("the section holding the default group can't be deleted".into());
                }
                self.sections.retain(|s| s.id != section);
            }
            Edit::AddGroup { section, group, label } => {
                self.fresh(&group, "group")?;
                let label = named(&label)?;
                self.section_mut(&section)?.groups.push(Group { id: group, label, default: false, position: None, pins: vec![] });
            }
            Edit::RenameGroup { group, label } => {
                let label = named(&label)?;
                self.group_mut(&group)?.label = label;
            }
            Edit::DeleteGroup { group } => {
                let (section, target) = self.group(&group).ok_or_else(|| format!("no group {group:?}"))?;
                if target.default {
                    return Err("the default group can't be deleted".into());
                }
                let section = section.id.clone();
                self.section_mut(&section)?.groups.retain(|g| g.id != group);
                self.drop_empty_sections(&BTreeSet::from([section]), None);
            }
            Edit::MoveGroups { groups, to } => {
                let mut moving: Vec<String> = vec![];
                for id in groups {
                    let movable = self.group(&id).is_some_and(|(_, group)| !group.default);
                    if movable && !moving.contains(&id) {
                        moving.push(id);
                    }
                }
                if moving.is_empty() {
                    return Err("no group to move".into());
                }
                let (target, after) = match to {
                    GroupsTo::Section { section, after } => {
                        self.section(&section).ok_or_else(|| format!("no section {section:?}"))?;
                        (section, after)
                    }
                    GroupsTo::NewSection { section } => {
                        self.fresh(&section, "section")?;
                        self.sections.push(Section {
                            id: section.clone(),
                            label: String::new(),
                            named: false,
                            position: None,
                            groups: vec![],
                        });
                        (section, None)
                    }
                };
                if let Some(after) = &after {
                    if moving.contains(after) {
                        return Err("a group can't move after itself".into());
                    }
                    if !self.section(&target).is_some_and(|section| section.groups.iter().any(|group| &group.id == after)) {
                        return Err(format!("no group {after:?} in section {target:?}"));
                    }
                }
                let mut emptied = BTreeSet::new();
                let mut carried = vec![];
                for id in &moving {
                    for section in &mut self.sections {
                        if let Some(at) = section.groups.iter().position(|group| &group.id == id) {
                            carried.push(section.groups.remove(at));
                            emptied.insert(section.id.clone());
                        }
                    }
                }
                let section = self.section_mut(&target)?;
                let at = match &after {
                    Some(after) => section.groups.iter().position(|group| &group.id == after).map_or(section.groups.len(), |at| at + 1),
                    None => 0,
                };
                section.groups.splice(at..at, carried);
                self.drop_empty_sections(&emptied, Some(&target));
            }
            Edit::AddPin { group, index, ghost, pin } => {
                if ghost.is_empty() {
                    return Err("a pin needs a ghost id".into());
                }
                if self.pin(&ghost).is_some() {
                    return Err(format!("{ghost:?} is already a pin"));
                }
                let target = self.group_mut(&group)?;
                let at = index.unwrap_or(usize::MAX).min(target.pins.len());
                target.pins.insert(at, Pin { ghost, facts: pin, position: None });
            }
            Edit::MovePin { ghost, group, index } => {
                self.pin(&ghost).ok_or_else(|| format!("no pin {ghost:?}"))?;
                let target = self.group(&group).ok_or_else(|| format!("no group {group:?}"))?.1;
                let before = index.and_then(|index| target.pins.get(index)).map(|pin| pin.ghost.clone());
                if before.as_deref() == Some(ghost.as_str()) {
                    return Ok(());
                }
                let pin = self.take_pin(&ghost)?;
                let target = self.group_mut(&group)?;
                let at = before.and_then(|before| target.pins.iter().position(|p| p.ghost == before)).unwrap_or(target.pins.len());
                target.pins.insert(at, pin);
            }
            Edit::RemovePin { ghost } => {
                self.take_pin(&ghost)?;
            }
            Edit::UpdatePin { ghost, pin } => {
                let target = self
                    .sections
                    .iter_mut()
                    .flat_map(|section| &mut section.groups)
                    .flat_map(|group| &mut group.pins)
                    .find(|p| p.ghost == ghost)
                    .ok_or_else(|| format!("no pin {ghost:?}"))?;
                target.facts = pin;
            }
        }
        Ok(())
    }

    /// What every edit ends with, as one change: with `keep_default`, the
    /// default section and group are made when no group is the default;
    /// only the first group marked default stays marked; every run is numbered from
    /// 0 again (pins from [`PIN_POSITION_BASE`]); and a section without a
    /// name of its own takes its groups' names.
    pub fn settle(&mut self, keep_default: bool) {
        if keep_default {
            self.ensure_default();
        }
        let mut seen_default = false;
        for (s, section) in self.sections.iter_mut().enumerate() {
            section.position = Some(s as u64);
            for (g, group) in section.groups.iter_mut().enumerate() {
                group.position = Some(g as u64);
                if group.default && seen_default {
                    group.default = false;
                }
                seen_default |= group.default;
                for (p, pin) in group.pins.iter_mut().enumerate() {
                    pin.position = Some(PIN_POSITION_BASE + p as u64);
                }
            }
            if !section.named {
                section.label = group_names(&section.groups);
            }
        }
    }

    /// Makes the default section and group when no group is the default;
    /// they can be renamed and moved but not deleted. Returns whether it
    /// made them.
    pub fn ensure_default(&mut self) -> bool {
        if self.has_default() {
            return false;
        }
        let group = Group { id: DEFAULT_ID.into(), label: DEFAULT_LABEL.into(), default: true, position: Some(0), pins: vec![] };
        if let Some(existing) = self.sections.iter_mut().flat_map(|section| &mut section.groups).find(|g| g.id == DEFAULT_ID) {
            existing.default = true;
        } else if let Some(section) = self.sections.iter_mut().find(|section| section.id == DEFAULT_ID) {
            let position = Some(section.groups.iter().filter_map(|group| group.position).max().map_or(0, |p| p + 1));
            section.groups.push(Group { position, ..group });
        } else {
            let position = Some(self.sections.iter().filter_map(|section| section.position).max().map_or(0, |p| p + 1));
            self.sections.push(Section { id: DEFAULT_ID.into(), label: DEFAULT_LABEL.into(), named: false, position, groups: vec![group] });
        }
        true
    }

    /// The facts each local entity has, as the core stores them.
    pub fn entities(&self) -> Entities {
        let mut out = Entities::new();
        let pos = |position: Option<u64>| position.map(|p| MetadataValue::Text(p.to_string().into()));
        let refers = |kind: &str, id: &str| MetadataValue::EntityRefs(vec![EntityRef::local(kind, id)]);
        for section in &self.sections {
            let mut facts = BTreeMap::from([(LABEL.to_owned(), MetadataValue::Text(section.label.as_str().into()))]);
            facts.extend(pos(section.position).map(|p| (POSITION.to_owned(), p)));
            out.insert(EntityRef::local(system::SECTION, &section.id), facts);
            for group in &section.groups {
                let mut facts = BTreeMap::from([
                    (LABEL.to_owned(), MetadataValue::Text(group.label.as_str().into())),
                    (system::SECTION.to_owned(), refers(system::SECTION, &section.id)),
                    (system::DEFAULT.to_owned(), MetadataValue::Bool(group.default)),
                ]);
                facts.extend(pos(group.position).map(|p| (POSITION.to_owned(), p)));
                out.insert(EntityRef::local(system::GROUP, &group.id), facts);
                for pin in &group.pins {
                    let mut facts = BTreeMap::from([(system::GROUP.to_owned(), refers(system::GROUP, &group.id))]);
                    facts.extend(pos(pin.position).map(|p| (POSITION.to_owned(), p)));
                    if let Some(target) = pin.facts.target.as_ref().filter(|target| !target.kind.is_empty() && !target.id.is_empty()) {
                        facts.insert(system::TARGET.to_owned(), MetadataValue::EntityRefs(vec![target.clone()]));
                    }
                    if !pin.facts.label.is_empty() {
                        facts.insert(PIN_LABEL.to_owned(), MetadataValue::Text(pin.facts.label.as_str().into()));
                    }
                    if !pin.facts.source.is_empty() {
                        facts.insert(PIN_SOURCE.to_owned(), MetadataValue::Text(pin.facts.source.as_str().into()));
                    }
                    if pin.facts.compact {
                        facts.insert(PIN_COMPACT.to_owned(), MetadataValue::Bool(true));
                    }
                    out.insert(EntityRef::local(system::REF, &pin.ghost), facts);
                }
            }
        }
        out
    }
}

/// A name as an edit gives it: trimmed, and never empty.
fn named(label: &str) -> Result<String, String> {
    let label = label.trim();
    match label.is_empty() {
        true => Err("a group needs a name".into()),
        false => Ok(label.to_owned()),
    }
}

#[cfg(test)]
mod tests;

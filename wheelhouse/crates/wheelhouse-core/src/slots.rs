//! A workspace's Slots and its arrangement document (Wheelhouse ADR 0012 and
//! 0013; docs/core/sidebar-design/slots-and-arrangements.md).
//!
//! A workspace's slots are the slots of its subject's Suggested Layout, kept
//! as a cached baseline, plus the slots the host adds in the user namespace
//! (`u:3`). A baseline slot the user overrides is detached: it shows the
//! override and no longer follows the provider. Its arrangement is one typed
//! document the host commits whole, at an expected generation.
use crate::suggested_layout::{self, Axis, BaselineVersion, Content, RebindPolicy, SuggestedLayout, ViewSpec};
use crate::variables::{unused_name, Variable, VariableType, ROW};
use crate::versioned::Versioned;
use crate::workspace_layout::{LayoutDefinition, LayoutPlan, Route, TEMPLATE_PREFIX};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The prefix of slot keys the host adds. Provider keys never contain `:`.
pub const USER_PREFIX: &str = "u:";

/// The cached copy of the Suggested Layout a workspace's slots follow.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Baseline {
    pub version: BaselineVersion,
    /// In the provider's order.
    pub slots: Vec<SlotDef>,
    /// The provider's arrangement hint, if any.
    pub hint: Option<ArrangementDoc>,
}

impl Baseline {
    pub fn from_layout(layout: &SuggestedLayout) -> Self {
        Self {
            version: layout.version.clone(),
            slots: layout
                .slots
                .iter()
                .map(|slot| SlotDef { key: slot.key.clone(), spec: slot.spec.clone(), rebind: slot.rebind })
                .collect(),
            hint: layout.arrangement.as_ref().map(ArrangementDoc::from_hint),
        }
    }

    pub fn slot(&self, key: &str) -> Option<&SlotDef> {
        self.slots.iter().find(|slot| slot.key == key)
    }
}

/// A slot's definition: its key, View Spec and rebind policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotDef {
    pub key: String,
    pub spec: ViewSpec,
    pub rebind: RebindPolicy,
}

/// Per-slot flags: [`SlotInfo::flags`], and the C ABI's
/// `WHEELHOUSE_SLOT_FLAG_*` bits.
pub mod flag {
    /// The user overrode the slot's content: it no longer follows the
    /// provider. Reattaching drops the override.
    pub const DETACHED: u32 = 1;
    /// The provider's content for this key is not what the user's override
    /// or tombstone was made against. An override still wins; a tombstone no
    /// longer hides the slot. Setting the slot again, removing it again or
    /// reattaching it settles the flag.
    pub const CHANGED: u32 = 1 << 1;
    /// The provider removed this overridden slot; it is kept as the user's
    /// own until the host removes it.
    pub const REMOVED: u32 = 1 << 2;
    /// The user changed the slot's rebind policy. This does not detach it.
    pub const REBIND: u32 = 1 << 3;
    /// The slot shows another Facet of its entity than the provider's. This
    /// does not detach it: it resolves from that entity's own layout slot.
    pub const FACET: u32 = 1 << 4;
}

/// The user's edit of one provider slot, keyed by slot key in
/// [`WorkspaceSlots::edits`]. Empty edits are never stored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotEdit {
    /// An override or a tombstone, with the baseline content it was made
    /// against.
    pub content: Option<ContentEdit>,
    /// A rebind policy other than the baseline's.
    pub rebind: Option<RebindPolicy>,
    /// A Facet of the baseline's entity other than the baseline's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facet: Option<String>,
}

impl SlotEdit {
    pub fn is_empty(&self) -> bool {
        self.content.is_none() && self.rebind.is_none() && self.facet.is_none()
    }

    fn overridden(&self) -> Option<&ViewSpec> {
        match &self.content {
            Some(ContentEdit { change: ContentChange::Override(spec), .. }) => Some(spec),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentEdit {
    pub change: ContentChange,
    /// The baseline content the edit was made against. When the provider's
    /// content for the key differs, the slot is flagged
    /// [`CHANGED`](flag::CHANGED).
    pub against: ViewSpec,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentChange {
    /// The slot shows this instead, and is detached.
    Override(ViewSpec),
    /// The user removed the slot: it is hidden while the provider's content
    /// is still what it was removed against.
    Tombstone,
}

/// One of a workspace's slots, as the host sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotInfo {
    pub key: String,
    pub spec: ViewSpec,
    pub rebind: RebindPolicy,
    /// The current baseline has this key.
    pub in_baseline: bool,
    /// The user overrode the baseline's content: the slot no longer follows
    /// the provider. A detached slot the baseline has since dropped is kept
    /// as the user's own.
    pub detached: bool,
    /// [`flag`] bits.
    pub flags: u32,
}

/// A workspace's slot set: the cached baseline, the user's edits of it, and
/// the slots the user added.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSlots {
    pub baseline: Option<Baseline>,
    /// Edits of provider slots, by slot key: normalised, so an edit that
    /// equals the baseline is not kept.
    pub edits: BTreeMap<String, SlotEdit>,
    /// The user's own slots (`u:<id>`), in the order they were added.
    pub user: Vec<SlotDef>,
    /// The user's name for the workspace, over the provider's.
    pub name: Option<String>,
    /// The user's mood for the workspace, over the provider's.
    pub mood: Option<String>,
    /// Untouched slots the provider removed, with the rebind policy their
    /// live instance follows, until the host releases the instance.
    pub departed: BTreeMap<String, RebindPolicy>,
    /// The workspace's variables, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variables: BTreeMap<String, Variable>,
}

impl WorkspaceSlots {
    pub fn is_empty(&self) -> bool {
        self.baseline.is_none()
            && self.edits.is_empty()
            && self.user.is_empty()
            && self.name.is_none()
            && self.mood.is_none()
            && self.departed.is_empty()
            && self.variables.is_empty()
    }

    /// Every live slot, in default placement order: the baseline's (less
    /// those the user removed), then overridden slots the baseline dropped,
    /// then the user's.
    pub fn slots(&self) -> Vec<SlotInfo> {
        let mut out = Vec::new();
        let baseline = self.baseline.iter().flat_map(|b| &b.slots);
        for slot in baseline {
            let edit = self.edits.get(&slot.key);
            let rebind_edit = edit.and_then(|edit| edit.rebind);
            let mut flags = if rebind_edit.is_some() { flag::REBIND } else { 0 };
            let mut spec = slot.spec.clone();
            if let (Some(chosen), Content::ProviderFacet { facet, .. }) = (edit.and_then(|edit| edit.facet.as_ref()), &mut spec.content) {
                flags |= flag::FACET;
                facet.clone_from(chosen);
            }
            if let Some(content) = edit.and_then(|edit| edit.content.as_ref()) {
                let changed = content.against != slot.spec;
                if changed {
                    flags |= flag::CHANGED;
                }
                match &content.change {
                    ContentChange::Tombstone if !changed => continue,
                    ContentChange::Tombstone => {}
                    ContentChange::Override(user) => {
                        flags = (flags | flag::DETACHED) & !flag::FACET;
                        spec = user.clone();
                    }
                }
            }
            out.push(SlotInfo {
                key: slot.key.clone(),
                spec,
                rebind: rebind_edit.unwrap_or(slot.rebind),
                in_baseline: true,
                detached: flags & flag::DETACHED != 0,
                flags,
            });
        }
        for (key, edit) in &self.edits {
            match edit.overridden() {
                Some(spec) if !self.in_baseline(key) => out.push(SlotInfo {
                    key: key.clone(),
                    spec: spec.clone(),
                    rebind: edit.rebind.unwrap_or_default(),
                    in_baseline: false,
                    detached: true,
                    flags: flag::DETACHED | flag::REMOVED,
                }),
                _ => {}
            }
        }
        for slot in &self.user {
            out.push(SlotInfo {
                key: slot.key.clone(),
                spec: slot.spec.clone(),
                rebind: slot.rebind,
                in_baseline: false,
                detached: false,
                flags: 0,
            });
        }
        out
    }

    pub fn slot(&self, key: &str) -> Option<SlotInfo> {
        self.slots().into_iter().find(|slot| slot.key == key)
    }

    pub fn keys(&self) -> BTreeSet<String> {
        self.slots().into_iter().map(|slot| slot.key).collect()
    }

    /// The slot that sets the variable slot `key` shows, if it shows one:
    /// only the user makes such a slot. Allocates nothing.
    pub fn followed(&self, key: &str) -> Option<&str> {
        let spec = match self.user.iter().find(|slot| slot.key == key) {
            Some(slot) => &slot.spec,
            None => self.edits.get(key)?.overridden()?,
        };
        match &spec.content {
            Content::Variable { name, .. } => self.variables.get(name)?.set_by.keys().next().map(String::as_str),
            _ => None,
        }
    }

    /// The name of the variable slot `of` sets from its chosen row, made if
    /// there is none.
    pub fn row_variable(&mut self, of: &str) -> String {
        let set = |(_, variable): &(&String, &Variable)| variable.set_by.get(of).is_some_and(|from| from == ROW);
        if let Some((name, _)) = self.variables.iter().find(set) {
            return name.clone();
        }
        let name = unused_name(|name| self.variables.contains_key(name));
        let variable = Variable { holds: VariableType::Item, set_by: BTreeMap::from([(of.to_owned(), ROW.to_owned())]) };
        self.variables.insert(name.clone(), variable);
        name
    }

    /// Whether `key` is a live slot, as [`slots`](Self::slots) lists them.
    /// Allocates nothing.
    pub fn has(&self, key: &str) -> bool {
        if self.user.iter().any(|slot| slot.key == key) {
            return true;
        }
        let edit = self.edits.get(key);
        match self.baseline.as_ref().and_then(|baseline| baseline.slot(key)) {
            Some(slot) => !edit
                .and_then(|edit| edit.content.as_ref())
                .is_some_and(|content| content.change == ContentChange::Tombstone && content.against == slot.spec),
            None => edit.is_some_and(|edit| edit.overridden().is_some()),
        }
    }

    /// Baseline slots the user removed, which are hidden.
    pub fn hidden(&self) -> BTreeSet<String> {
        let live = self.keys();
        self.baseline.iter().flat_map(|b| &b.slots).map(|slot| &slot.key).filter(|key| !live.contains(*key)).cloned().collect()
    }

    fn in_baseline(&self, key: &str) -> bool {
        self.baseline.as_ref().is_some_and(|b| b.slot(key).is_some())
    }

    /// Store `edit` for `key`, or drop it when empty. Returns whether
    /// anything changed.
    fn put(&mut self, key: &str, edit: SlotEdit) -> bool {
        if edit.is_empty() {
            return self.edits.remove(key).is_some();
        }
        if self.edits.get(key) == Some(&edit) {
            return false;
        }
        self.edits.insert(key.to_owned(), edit);
        true
    }

    /// Add or replace a slot. A user key (`u:<id>`) adds the user's own
    /// slot. A provider key edits that slot: content other than the
    /// baseline's overrides it, detaching it, and is recorded against the
    /// baseline's current content; a policy other than the baseline's is a
    /// rebind edit, which doesn't detach it. Setting the baseline's own
    /// spec and policy drops both, restoring a removed slot. Returns whether
    /// anything changed.
    pub fn set(&mut self, key: &str, spec: ViewSpec, rebind: RebindPolicy) -> Result<bool, String> {
        check_spec(&spec)?;
        match &spec.content {
            Content::HostDocument { relative_to, .. } if relative_to == key => return Err(format!("slot {key:?} can't be its own host")),
            Content::Variable { name, .. } if self.variables.get(name).is_some_and(|variable| variable.set_by.contains_key(key)) => {
                return Err(format!("slot {key:?} can't show the variable {name:?}, which it sets"));
            }
            _ => {}
        }
        if let Some(id) = key.strip_prefix(USER_PREFIX) {
            check_key(id).map_err(|_| format!("invalid user slot key {key:?}"))?;
            let slot = SlotDef { key: key.to_owned(), spec, rebind };
            return Ok(match self.user.iter_mut().find(|s| s.key == key) {
                Some(existing) if *existing == slot => false,
                Some(existing) => {
                    *existing = slot;
                    true
                }
                None => {
                    self.user.push(slot);
                    true
                }
            });
        }
        if let Some(baseline) = self.baseline.as_ref().and_then(|b| b.slot(key)).cloned() {
            // The spec it shows on its chosen Facet keeps that choice; any
            // other spec replaces it.
            let mut facet = self.edits.get(key).and_then(|edit| edit.facet.clone());
            let mut shown = baseline.spec.clone();
            if let (Some(chosen), Content::ProviderFacet { facet: provider, .. }) = (&facet, &mut shown.content) {
                provider.clone_from(chosen);
            }
            let keeps = facet.is_some() && spec == shown;
            facet = facet.filter(|_| keeps);
            let edit = SlotEdit {
                content: (!keeps && spec != baseline.spec)
                    .then(|| ContentEdit { change: ContentChange::Override(spec), against: baseline.spec.clone() }),
                rebind: (rebind != baseline.rebind).then_some(rebind),
                facet,
            };
            return Ok(self.put(key, edit));
        }
        // An overridden slot the baseline dropped: it keeps what it was
        // made against.
        let Some(against) = self
            .edits
            .get(key)
            .filter(|edit| edit.overridden().is_some())
            .and_then(|edit| edit.content.as_ref())
            .map(|content| content.against.clone())
        else {
            return Err(format!("no slot {key:?}: add the user's own slots with keys \"{USER_PREFIX}<id>\""));
        };
        let edit =
            SlotEdit { content: Some(ContentEdit { change: ContentChange::Override(spec), against }), rebind: Some(rebind), facet: None };
        Ok(self.put(key, edit))
    }

    /// Remove a slot. The user's own slot, or an overridden slot the
    /// baseline dropped, goes. A baseline slot gets a tombstone recording
    /// the content it was removed against: it stays hidden while the
    /// provider's content is the same, and reappears flagged
    /// [`CHANGED`](flag::CHANGED) if the provider reuses the key for
    /// different content. Returns whether anything changed.
    pub fn remove(&mut self, key: &str) -> Result<bool, String> {
        if let Some(index) = self.user.iter().position(|slot| slot.key == key) {
            self.user.remove(index);
            return Ok(true);
        }
        if let Some(baseline) = self.baseline.as_ref().and_then(|b| b.slot(key)).cloned() {
            let edit = SlotEdit {
                content: Some(ContentEdit { change: ContentChange::Tombstone, against: baseline.spec }),
                rebind: None,
                facet: None,
            };
            return Ok(self.put(key, edit));
        }
        Ok(self.edits.remove(key).is_some())
    }

    /// Drop a baseline slot's override or tombstone, so it follows the
    /// provider again. A rebind edit stays. Returns whether there was one.
    pub fn reattach(&mut self, key: &str) -> bool {
        if !self.in_baseline(key) {
            return false;
        }
        let Some(mut edit) = self.edits.get(key).cloned() else {
            return false;
        };
        if edit.content.take().is_none() {
            return false;
        }
        self.put(key, edit)
    }

    /// Show another Facet of a slot's entity. A baseline slot that follows
    /// its provider records it as a facet edit, which doesn't detach it, and
    /// choosing the provider's own Facet drops the edit; any other slot's
    /// spec changes. Returns whether anything changed. Only the key's syntax
    /// is checked here; `Sidebar::set_slot_facet`, which can read the
    /// entity's layout, checks it lists the Facet.
    pub fn set_facet(&mut self, key: &str, facet: &str) -> Result<bool, String> {
        check_key(facet).map_err(|_| format!("invalid facet {facet:?}"))?;
        let slot = self.slot(key).ok_or_else(|| format!("no slot {key:?}"))?;
        let Content::ProviderFacet { entity, .. } = &slot.spec.content else {
            return Err(format!("slot {key:?} shows no entity's Facet"));
        };
        if slot.in_baseline && !slot.detached {
            let baseline = self.baseline.as_ref().and_then(|b| b.slot(key)).expect("a baseline slot");
            let mut edit = self.edits.get(key).cloned().unwrap_or_default();
            edit.facet = match &baseline.spec.content {
                Content::ProviderFacet { facet: provider, .. } if provider == facet => None,
                _ => Some(facet.to_owned()),
            };
            return Ok(self.put(key, edit));
        }
        let spec = ViewSpec { content: Content::ProviderFacet { entity: entity.clone(), facet: facet.to_owned() }, ..slot.spec };
        self.set(key, spec, slot.rebind)
    }

    /// Adopt a new baseline, applying the baseline-change rules (ADR 0013):
    /// a removed overridden slot is kept as the user's own (its rebind
    /// policy frozen); a removed untouched slot departs, keeping its rebind
    /// policy for its live instance; a removed tombstoned slot's tombstone
    /// is spent. Edits the new baseline equals drop out. Returns whether
    /// anything changed.
    pub fn set_baseline(&mut self, baseline: Baseline) -> bool {
        if self.baseline.as_ref() == Some(&baseline) {
            return false;
        }
        let old = self.baseline.replace(baseline);
        let new = self.baseline.as_ref().expect("set above");
        for slot in old.iter().flat_map(|b| &b.slots) {
            if new.slot(&slot.key).is_some() {
                continue;
            }
            let edit = self.edits.get(&slot.key).cloned().unwrap_or_default();
            if edit.overridden().is_some() {
                let mut kept = edit;
                kept.rebind = Some(kept.rebind.unwrap_or(slot.rebind));
                self.edits.insert(slot.key.clone(), kept);
                continue;
            }
            if edit.content.is_none() {
                self.departed.insert(slot.key.clone(), edit.rebind.unwrap_or(slot.rebind));
            }
            self.edits.remove(&slot.key);
        }
        self.departed.retain(|key, _| new.slot(key).is_none());
        for (key, edit) in self.edits.iter_mut() {
            let Some(slot) = new.slot(key) else {
                continue;
            };
            if edit.overridden() == Some(&slot.spec) {
                edit.content = None;
            }
            if edit.rebind == Some(slot.rebind) {
                edit.rebind = None;
            }
            // A Facet was chosen among one entity's: it lasts while the
            // provider still names that entity, with another Facet shown.
            let was = old.as_ref().and_then(|b| b.slot(key)).map(|slot| &slot.spec.content);
            match (&slot.spec.content, was) {
                (Content::ProviderFacet { entity, facet }, Some(Content::ProviderFacet { entity: was, .. }))
                    if entity == was && edit.facet.as_ref() != Some(facet) => {}
                _ => edit.facet = None,
            }
        }
        let keep: Vec<String> = self
            .edits
            .iter()
            .filter(|(key, edit)| !edit.is_empty() && (new.slot(key).is_some() || edit.overridden().is_some()))
            .map(|(key, _)| key.clone())
            .collect();
        self.edits.retain(|key, _| keep.contains(key));
        true
    }

    /// Forget a departed slot once the host has dealt with its live
    /// instance. Returns whether it had departed.
    pub fn release_departed(&mut self, key: &str) -> bool {
        self.departed.remove(key).is_some()
    }
}

/// Slot keys and panel IDs: what a Suggested Layout allows.
pub(crate) fn check_key(id: &str) -> Result<(), String> {
    let mut chars = id.chars();
    let valid = id.len() <= 64
        && chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if valid {
        Ok(())
    } else {
        Err(format!("invalid key {id:?}"))
    }
}

/// A slot another slot's View Spec names.
fn check_slot(key: &str) -> Result<(), String> {
    let id = [USER_PREFIX, TEMPLATE_PREFIX].iter().find_map(|prefix| key.strip_prefix(prefix)).unwrap_or(key);
    check_key(id).map_err(|_| format!("a view spec's host {key:?} is no slot key"))
}

fn check_spec(spec: &ViewSpec) -> Result<(), String> {
    use suggested_layout::{CommandLine, LocalRecipe};
    let empty = |what: &str| Err(format!("a view spec needs {what}"));
    match &spec.content {
        Content::ProviderFacet { entity, facet } => {
            if entity.kind.is_empty() || entity.id.is_empty() {
                return empty("an entity kind and ID");
            }
            if facet.is_empty() {
                return empty("a facet");
            }
        }
        Content::Local(LocalRecipe::Command { line, .. }) => match line {
            CommandLine::Shell(shell) if shell.is_empty() => return empty("a command"),
            CommandLine::Argv(argv) if argv.is_empty() => return empty("a command"),
            _ => {}
        },
        Content::Variable { name, .. } => check_key(name).map_err(|_| format!("a view spec's variable {name:?} is no name"))?,
        Content::HostDocument { relative_to, key } => {
            check_slot(relative_to)?;
            if key.is_empty() {
                return empty("a document key");
            }
        }
        Content::Local(LocalRecipe::AgentDocument { transport, host, endpoint, thread, key }) => {
            if let Some(field) = suggested_layout::invalid_agent_field(*transport, host, endpoint, thread) {
                return Err(format!("a view spec's agent {field} can't be reached over {}", transport.as_str()));
            }
            if key.is_empty() {
                return empty("a document key");
            }
        }
        Content::Local(LocalRecipe::File { path }) if path.is_empty() => return empty("a path"),
        Content::Local(LocalRecipe::Url { url }) if url.is_empty() => return empty("a URL"),
        Content::Local(LocalRecipe::Jackstay { launcher, endpoint }) if launcher.is_empty() || endpoint.is_empty() => {
            return empty("a launcher and an endpoint")
        }
        Content::Local(LocalRecipe::AgentSession { endpoint, thread, .. }) if endpoint.is_empty() || thread.is_empty() => {
            return empty("an endpoint and a thread")
        }
        Content::Local(LocalRecipe::AgentSession { transport, host, endpoint, thread }) => {
            if let Some(field) = suggested_layout::invalid_agent_field(*transport, host, endpoint, thread) {
                return Err(format!("a view spec's agent {field} can't be reached over {}", transport.as_str()));
            }
        }
        Content::Local(
            LocalRecipe::AgentBinding { scope, name, thread } | LocalRecipe::AgentBindingDocument { scope, name, thread, .. },
        ) => {
            if let Some(field) = suggested_layout::invalid_agent_binding_field(scope, name, thread) {
                return Err(format!("a view spec's agent {field} must be nonempty text without control characters"));
            }
        }
        Content::Local(LocalRecipe::CleatBinding { scope, name, session }) => {
            if let Some(field) = suggested_layout::invalid_cleat_field(scope, name, session) {
                return Err(format!("a view spec's Cleat {field} must be nonempty text without control characters"));
            }
        }
        Content::Local(_) => {}
    }
    Ok(())
}

/// A whole arrangement: a tree of panels with stable IDs. Leaves are tab
/// panels holding slot keys; inner panels split along an axis.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ArrangementDoc {
    /// `None`: no panels.
    pub root: Option<Panel>,
    /// The View Docks of the workspace's Views, by host (CONTEXT.md, "View
    /// Dock"). Their tabs are the workspace's slots like any other, so a
    /// docked slot is placed, and never placed again in the main panels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docks: Vec<ViewDock>,
}

/// The panels a View shows inside its own content.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewDock {
    /// The host View's slot key.
    pub host: String,
    /// `None` once every View has left it; it is kept while `away` names any.
    pub root: Option<Panel>,
    /// Slots that left this dock for the workspace's panels, which closing
    /// sends back here instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub away: Vec<String>,
}

impl ViewDock {
    pub fn panels(&self) -> Vec<&Panel> {
        self.root.iter().flat_map(Panel::preorder).collect()
    }

    pub fn tabs(&self) -> Vec<&str> {
        self.root.as_ref().map(Panel::tabs).unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Panel {
    /// Stable within its arrangement; nonempty and unique.
    pub id: String,
    /// Relative to its siblings: finite and positive. The root's is kept but
    /// means nothing.
    pub weight: f64,
    pub node: PanelNode,
}

impl Panel {
    /// This panel and its descendants, in preorder.
    pub fn preorder(&self) -> Vec<&Panel> {
        fn walk<'a>(panel: &'a Panel, out: &mut Vec<&'a Panel>) {
            out.push(panel);
            if let PanelNode::Split { children, .. } = &panel.node {
                children.iter().for_each(|child| walk(child, out));
            }
        }
        let mut out = Vec::new();
        walk(self, &mut out);
        out
    }

    /// Slot (or section) keys of this panel's tabs and its descendants', in
    /// preorder.
    pub fn tabs(&self) -> Vec<&str> {
        self.preorder()
            .into_iter()
            .flat_map(|panel| match &panel.node {
                PanelNode::Tabs { tabs, .. } => tabs.iter().map(String::as_str).collect(),
                PanelNode::Split { .. } => Vec::new(),
            })
            .collect()
    }

    /// No tab is in this panel or under it.
    pub fn is_empty(&self) -> bool {
        self.tabs().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PanelNode {
    Split {
        axis: Axis,
        children: Vec<Panel>,
    },
    Tabs {
        /// Slot keys, in tab order.
        tabs: Vec<String>,
        /// The Selected View: one of `tabs`, or none.
        selected: Option<String>,
    },
}

impl ArrangementDoc {
    /// A Suggested Layout's arrangement hint as a document.
    pub fn from_hint(hint: &suggested_layout::Arrangement) -> Self {
        fn panel(hint: &suggested_layout::Arrangement, id: &str) -> Panel {
            let source = &hint.panels[id];
            Panel {
                id: id.to_owned(),
                weight: f64::from(source.weight),
                node: match &source.node {
                    suggested_layout::PanelNode::Split { axis, children } => {
                        PanelNode::Split { axis: *axis, children: children.iter().map(|child| panel(hint, child)).collect() }
                    }
                    suggested_layout::PanelNode::Tabs { slots, selected } => {
                        PanelNode::Tabs { tabs: slots.clone(), selected: Some(selected.clone()) }
                    }
                },
            }
        }
        Self { root: Some(panel(hint, &hint.root)), docks: Vec::new() }
    }

    /// The main panels in preorder; a View Dock's are its own.
    pub fn panels(&self) -> Vec<&Panel> {
        self.root.iter().flat_map(Panel::preorder).collect()
    }

    /// Every tab's slot key: the main panels' in preorder, then each View
    /// Dock's.
    pub fn tabs(&self) -> Vec<&str> {
        let main = self.root.as_ref().map(Panel::tabs).unwrap_or_default();
        main.into_iter().chain(self.docks.iter().flat_map(ViewDock::tabs)).collect()
    }

    /// The document's shape rules, independent of any slot set. Each View
    /// Dock's panels follow them on their own (its panel IDs are its own); a
    /// slot has at most one tab across them all, a host one dock, and no
    /// View is docked in its own dock.
    pub fn check(&self) -> Result<(), String> {
        check_panels(self.panels(), false)?;
        let mut hosts = BTreeSet::new();
        for dock in &self.docks {
            if dock.host.is_empty() {
                return Err("a View Dock needs a host".into());
            }
            if !hosts.insert(dock.host.as_str()) {
                return Err(format!("{:?} has two View Docks", dock.host));
            }
            check_panels(dock.panels(), false)?;
            if dock.tabs().contains(&dock.host.as_str()) {
                return Err(format!("{:?} is docked in its own View Dock", dock.host));
            }
            if dock.away.iter().any(String::is_empty) {
                return Err(format!("{:?}'s View Dock has an away slot with no key", dock.host));
            }
        }
        let mut tabs = BTreeSet::new();
        if let Some(tab) = self.tabs().into_iter().find(|tab| !tabs.insert(*tab)) {
            return Err(format!("slot {tab:?} has two tabs"));
        }
        Ok(())
    }

    /// Place every slot in `order` that has no tab by the default rule:
    /// append it to the first tab panel in preorder, selecting it there if
    /// that panel selects nothing. With no panels, a tab panel is made for
    /// them. Returns the slots placed.
    pub fn place(&mut self, order: &[String]) -> Vec<String> {
        let present: BTreeSet<String> = self.tabs().into_iter().map(str::to_owned).collect();
        let missing: Vec<String> = order.iter().filter(|key| !present.contains(*key)).cloned().collect();
        if missing.is_empty() {
            return missing;
        }
        if self.root.is_none() {
            self.root = Some(Panel { id: "1".into(), weight: 1.0, node: PanelNode::Tabs { tabs: Vec::new(), selected: None } });
        }
        fn first_tabs(panel: &mut Panel) -> Option<(&mut Vec<String>, &mut Option<String>)> {
            match &mut panel.node {
                PanelNode::Tabs { tabs, selected } => Some((tabs, selected)),
                PanelNode::Split { children, .. } => children.iter_mut().find_map(first_tabs),
            }
        }
        let (tabs, selected) = first_tabs(self.root.as_mut().expect("made above")).expect("every leaf is a tab panel");
        tabs.extend(missing.iter().cloned());
        if selected.is_none() {
            *selected = missing.first().cloned();
        }
        missing
    }
}

/// Shape rules for panels in preorder: IDs nonempty and unique, weights
/// finite and positive, splits nonempty, tabs nonempty, a selected tab one of
/// its panel's, and, unless `duplicate_tabs`, each key tabbed at most once.
pub(crate) fn check_panels(panels: Vec<&Panel>, duplicate_tabs: bool) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    let mut tabs = BTreeSet::new();
    for panel in panels {
        if panel.id.is_empty() {
            return Err("a panel needs an ID".into());
        }
        if !ids.insert(panel.id.as_str()) {
            return Err(format!("panel ID {:?} is used twice", panel.id));
        }
        if !(panel.weight.is_finite() && panel.weight > 0.0) {
            return Err(format!("panel {:?} has weight {}; weights are positive", panel.id, panel.weight));
        }
        match &panel.node {
            PanelNode::Split { children, .. } if children.is_empty() => {
                return Err(format!("split {:?} has no panels", panel.id));
            }
            PanelNode::Split { .. } => {}
            PanelNode::Tabs { tabs: panel_tabs, selected } => {
                for tab in panel_tabs {
                    if tab.is_empty() {
                        return Err(format!("panel {:?} has a tab with no slot", panel.id));
                    }
                    if !tabs.insert(tab.as_str()) && !duplicate_tabs {
                        return Err(format!("slot {tab:?} has two tabs"));
                    }
                }
                if let Some(selected) = selected {
                    if !panel_tabs.contains(selected) {
                        return Err(format!("panel {:?} selects {selected:?}, which is not one of its tabs", panel.id));
                    }
                }
            }
        }
    }
    Ok(())
}

/// A soft override of one panel, keyed by panel ID: a split weight or the
/// Selected View. Soft overrides never take ownership of the arrangement,
/// so the provider's structure keeps flowing under them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SoftOverride {
    pub weight: Option<f64>,
    pub selected: Option<String>,
}

impl SoftOverride {
    pub fn is_empty(&self) -> bool {
        self.weight.is_none() && self.selected.is_none()
    }
}

/// A workspace's arrangement once stored. Its generation is the
/// [`Versioned`] around it ([`StoredArrangement`]), so every field here,
/// `provider_changed` among them, moves the generation when it changes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Arrangement {
    /// The user made a structural edit (split, move, close, reorder, add), so
    /// the overlay owns the whole document. Until then it is derived from the
    /// baseline's hint, with the soft overrides applied.
    pub owned: bool,
    pub doc: ArrangementDoc,
    /// Tabs the core placed since the host last committed.
    pub placed: BTreeSet<String>,
    /// Soft overrides by panel ID, while not owned.
    pub soft: BTreeMap<String, SoftOverride>,
    /// The provider changed its arrangement hint, or the configuration its
    /// layout's template, while the user owned the document. It is not
    /// applied; the host keeps the user's arrangement or follows the
    /// provider's ([`Arrangement::resolve`]).
    pub provider_changed: bool,
    /// The Workspace Layout this is an arrangement of, as its template was
    /// when last followed; `None` for one from the provider's hint.
    #[serde(default)]
    pub layout: Option<LayoutDefinition>,
    /// Slots the layout doesn't show, in slot order: those its template
    /// leaves out, and those the user's commit gave no tab. Only a layout's
    /// arrangement has any.
    #[serde(default)]
    pub unplaced: Vec<String>,
}

/// A workspace's stored arrangement: `None`, at generation 0, until first
/// stored.
pub type StoredArrangement = Versioned<Option<Arrangement>>;

/// An arrangement as the host reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct ArrangementView {
    /// 0 when nothing is stored yet.
    pub generation: u64,
    pub owned: bool,
    pub doc: ArrangementDoc,
    /// Tabs the core placed since the host last committed.
    pub placed: BTreeSet<String>,
    /// Tabs whose slot has gone. They stay until the host removes them.
    pub gone: BTreeSet<String>,
    pub soft: BTreeMap<String, SoftOverride>,
    pub provider_changed: bool,
    /// Panel IDs of soft overrides that no longer resolve: the panel has
    /// gone, or the tab it selects is not in it. They are kept.
    pub unresolved: BTreeSet<String>,
    /// The Workspace Layout's name; `None` for an arrangement from the
    /// provider's hint.
    pub layout: Option<String>,
    /// Slots the layout doesn't show, in slot order.
    pub unplaced: Vec<String>,
    /// For each unplaced Slot, the tab panel showing it puts it in
    /// ([`LayoutPlan::home`]).
    pub homes: BTreeMap<String, String>,
}

/// What a commit did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArrangementCommit {
    pub generation: u64,
    /// Slots that had no tab, which reconciling placed.
    pub placed: Vec<String>,
    /// Tabs whose slot has gone.
    pub gone: Vec<String>,
    /// The commit was structural and the overlay owns the arrangement.
    pub owned: bool,
}

/// How to settle a provider change to an owned arrangement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolve {
    /// Keep the user's arrangement; the flag clears.
    Keep,
    /// Drop the user's arrangement and soft overrides, and follow the
    /// provider's hint again.
    Follow,
}

/// The document with weights and selections cleared: what a structural edit
/// changes.
fn shape(doc: &ArrangementDoc) -> ArrangementDoc {
    fn walk(panel: &Panel) -> Panel {
        Panel {
            id: panel.id.clone(),
            weight: 1.0,
            node: match &panel.node {
                PanelNode::Split { axis, children } => PanelNode::Split { axis: *axis, children: children.iter().map(walk).collect() },
                PanelNode::Tabs { tabs, .. } => PanelNode::Tabs { tabs: tabs.clone(), selected: None },
            },
        }
    }
    let docks = doc
        .docks
        .iter()
        .map(|dock| ViewDock { host: dock.host.clone(), root: dock.root.as_ref().map(walk), away: dock.away.clone() })
        .collect();
    ArrangementDoc { root: doc.root.as_ref().map(walk), docks }
}

impl ArrangementDoc {
    /// Remove the tabs of `keys`, then tab panels and splits the removal
    /// emptied. A selection of a removed tab moves to the panel's first.
    pub fn strip(&mut self, keys: &BTreeSet<String>) {
        fn walk(panel: &mut Panel, keys: &BTreeSet<String>) -> bool {
            match &mut panel.node {
                PanelNode::Tabs { tabs, selected } => {
                    let had = !tabs.is_empty();
                    tabs.retain(|tab| !keys.contains(tab));
                    if selected.as_ref().is_some_and(|tab| keys.contains(tab)) {
                        *selected = tabs.first().cloned();
                    }
                    !had || !tabs.is_empty()
                }
                PanelNode::Split { children, .. } => {
                    let had = !children.is_empty();
                    children.retain_mut(|child| walk(child, keys));
                    !had || !children.is_empty()
                }
            }
        }
        if keys.is_empty() {
            return;
        }
        if let Some(root) = &mut self.root {
            if !walk(root, keys) {
                self.root = None;
            }
        }
        // A removed host's dock goes; its Views, no longer tabbed, are
        // placed like any untabbed slot.
        self.docks.retain(|dock| !keys.contains(&dock.host));
        for dock in &mut self.docks {
            if dock.root.as_mut().is_some_and(|root| !walk(root, keys)) {
                dock.root = None;
            }
            dock.away.retain(|key| !keys.contains(key));
        }
        self.docks.retain(|dock| dock.root.is_some() || !dock.away.is_empty());
    }

    fn panel_mut(&mut self, id: &str) -> Option<&mut Panel> {
        fn walk<'a>(panel: &'a mut Panel, id: &str) -> Option<&'a mut Panel> {
            if panel.id == id {
                return Some(panel);
            }
            match &mut panel.node {
                PanelNode::Split { children, .. } => children.iter_mut().find_map(|child| walk(child, id)),
                PanelNode::Tabs { .. } => None,
            }
        }
        self.root.as_mut().and_then(|root| walk(root, id))
    }

    /// The document as the host is shown it: a panel with no tabs under it
    /// that `collapses` (by ID) takes no space (weight 0) while a sibling has
    /// tabs. The document keeps it, at its weight, for slots to land in, and
    /// shows it at that weight once one does. Weights stay relative; the host
    /// takes shares of them.
    pub fn shown(&self, collapses: impl Fn(&str) -> bool) -> ArrangementDoc {
        fn walk(panel: &mut Panel, collapses: &dyn Fn(&str) -> bool) {
            if let PanelNode::Split { children, .. } = &mut panel.node {
                let live = children.iter().any(|child| !child.is_empty());
                for child in children.iter_mut() {
                    match live && child.is_empty() && collapses(&child.id) {
                        true => child.weight = 0.0,
                        false => walk(child, collapses),
                    }
                }
            }
        }
        let mut doc = self.clone();
        if let Some(root) = &mut doc.root {
            walk(root, &collapses);
        }
        doc
    }

    /// Read a host's commit against `stored`: the host commits shares of
    /// each split, and the panels [`shown`](Self::shown) without space at
    /// none. A panel committed at 0 gets back its stored weight, though the
    /// commit gives it a tab (showing a slot there); an empty one the host
    /// gives a weight keeps it. With `to_stored`, the others are scaled so
    /// the ones `stored` has keep its total, and an unchanged split commits
    /// exactly what is stored; otherwise they keep the host's weights and
    /// the restored panels' are scaled to them.
    fn rescale_to(&mut self, stored: &ArrangementDoc, to_stored: bool) {
        fn walk(panel: &mut Panel, stored: &BTreeMap<&str, f64>, to_stored: bool) {
            let PanelNode::Split { children, .. } = &mut panel.node else {
                return;
            };
            let dormant = |child: &Panel| child.weight <= 0.0;
            let (mut from, mut to) = (0.0, 0.0);
            for child in children.iter().filter(|child| !dormant(child)) {
                if let Some(weight) = stored.get(child.id.as_str()) {
                    from += child.weight;
                    to += weight;
                }
            }
            let scale = if from > 0.0 && to > 0.0 { to / from } else { 1.0 };
            let (live_scale, dormant_scale) = if to_stored { (scale, 1.0) } else { (1.0, 1.0 / scale) };
            for child in children.iter_mut() {
                match dormant(child) {
                    true => child.weight = stored.get(child.id.as_str()).copied().filter(|w| *w > 0.0).unwrap_or(1.0) * dormant_scale,
                    false => child.weight *= live_scale,
                }
                walk(child, stored, to_stored);
            }
        }
        let weights: BTreeMap<&str, f64> = stored.panels().into_iter().map(|panel| (panel.id.as_str(), panel.weight)).collect();
        if let Some(root) = &mut self.root {
            walk(root, &weights, to_stored);
        }
    }

    /// Apply soft overrides whose panel (and selected tab) resolve.
    fn apply_soft(&mut self, soft: &BTreeMap<String, SoftOverride>) {
        for (id, edit) in soft {
            let Some(panel) = self.panel_mut(id) else {
                continue;
            };
            if let Some(weight) = edit.weight {
                panel.weight = weight;
            }
            if let (Some(tab), PanelNode::Tabs { tabs, selected }) = (&edit.selected, &mut panel.node) {
                if tabs.contains(tab) {
                    *selected = Some(tab.clone());
                }
            }
        }
    }
}

impl Arrangement {
    /// The document the arrangement's source gives, before soft overrides,
    /// with the slots it placed by the default rule and those it leaves
    /// unplaced. A layout's is its template evaluated over the slots, which
    /// leaves out what no matcher takes. Otherwise it is the baseline's hint
    /// less the slots the user removed, with every slot placed.
    fn derived(baseline: Option<&Baseline>, slots: &[SlotInfo], plan: Option<&LayoutPlan>) -> (ArrangementDoc, Vec<String>, Vec<String>) {
        let order: Vec<String> = slots.iter().map(|slot| slot.key.clone()).collect();
        if let Some(plan) = plan {
            let (doc, unplaced) = plan.evaluate(&order);
            return (doc, Vec::new(), unplaced);
        }
        let mut doc = baseline.and_then(|b| b.hint.clone()).unwrap_or_default();
        let live: BTreeSet<&str> = slots.iter().map(|slot| slot.key.as_str()).collect();
        let hidden: BTreeSet<String> =
            baseline.iter().flat_map(|b| &b.slots).map(|slot| slot.key.clone()).filter(|key| !live.contains(key.as_str())).collect();
        doc.strip(&hidden);
        let placed = doc.place(&order);
        (doc, placed, Vec::new())
    }

    /// `plan`, if it is of this arrangement's layout.
    fn plan_for<'a>(&self, plan: Option<&'a LayoutPlan>) -> Option<&'a LayoutPlan> {
        plan.filter(|plan| self.layout.as_ref().is_some_and(|layout| layout.name == plan.name()))
    }

    /// Validate `doc` against the slot set and make it the stored
    /// arrangement, reconciled. Tabs may name current slots, or slots
    /// already tabbed in the stored document that have since gone. Returns
    /// the slots reconciling placed.
    ///
    /// The commit is diffed against the stored document. If only weights
    /// and selections differ and the user doesn't own the arrangement yet,
    /// they become soft overrides (against the provider's document) and the
    /// provider's structure keeps flowing. Any structural difference (a
    /// split, move, close, reorder or added tab) makes the overlay own the
    /// whole document from now on.
    ///
    /// In a layout's arrangement, a slot the commit gives no tab is
    /// unplaced; otherwise it is placed by the default rule.
    pub fn commit(
        stored: &mut Option<Self>,
        mut doc: ArrangementDoc,
        baseline: Option<&Baseline>,
        slots: &[SlotInfo],
        plan: Option<&LayoutPlan>,
    ) -> Result<Vec<String>, String> {
        // A commit of weights and selections alone is read in the stored
        // document's scale, so an unchanged weight is no override (#477).
        let soft_from = stored.as_ref().filter(|a| !a.owned && shape(&doc) == shape(&a.doc));
        doc.rescale_to(stored.as_ref().map(|stored| &stored.doc).unwrap_or(&ArrangementDoc::default()), soft_from.is_some());
        doc.check()?;
        let known: BTreeSet<&str> = slots.iter().map(|slot| slot.key.as_str()).collect();
        let tabbed: BTreeSet<&str> = stored.iter().flat_map(|a| a.doc.tabs()).collect();
        if let Some(tab) = doc.tabs().into_iter().find(|tab| !known.contains(tab) && !tabbed.contains(tab)) {
            return Err(format!("no slot {tab:?}: add a slot before giving it a tab"));
        }
        if let Some(dock) = doc.docks.iter().find(|dock| !known.contains(dock.host.as_str())) {
            return Err(format!("no slot {:?} to host a View Dock", dock.host));
        }
        // A dock's away slots are those still the workspace's and not back
        // in it.
        for dock in &mut doc.docks {
            let home: BTreeSet<String> = dock.tabs().into_iter().map(str::to_owned).collect();
            dock.away.retain(|key| known.contains(key.as_str()) && !home.contains(key));
        }
        doc.docks.retain(|dock| dock.root.is_some() || !dock.away.is_empty());
        let layout = match stored.as_ref() {
            Some(stored) => stored.layout.clone(),
            None => plan.map(|plan| plan.definition.clone()),
        };
        let mut next = Self { owned: true, doc, layout, ..Self::default() };
        if next.layout.is_some() {
            let tabs: BTreeSet<&str> = next.doc.tabs().into_iter().collect();
            next.unplaced = slots.iter().map(|slot| &slot.key).filter(|key| !tabs.contains(key.as_str())).cloned().collect();
        }
        if let Some(stored) = soft_from {
            next.owned = false;
            next.soft = stored.soft.clone();
            let (base, _, _) = Self::derived(baseline, slots, next.plan_for(plan));
            for panel in next.doc.panels() {
                let Some(from) = base.panels().into_iter().find(|p| p.id == panel.id) else {
                    continue;
                };
                // The host's shares are quantized, so a weight within
                // their precision of the provider's is the provider's.
                let moved = (panel.weight - from.weight).abs() > 1e-4 * panel.weight.abs().max(from.weight.abs());
                let mut edit = SoftOverride { weight: moved.then_some(panel.weight), selected: None };
                if let (PanelNode::Tabs { selected, .. }, PanelNode::Tabs { selected: provider, .. }) = (&panel.node, &from.node) {
                    if selected != provider {
                        edit.selected = selected.clone();
                    }
                }
                if edit.is_empty() {
                    next.soft.remove(&panel.id);
                } else {
                    next.soft.insert(panel.id.clone(), edit);
                }
            }
        }
        let placed = next.reconcile(slots, plan);
        *stored = Some(next);
        Ok(placed)
    }

    /// Place slots with no tab, and that aren't unplaced, and drop gone
    /// slots from the unplaced. A layout's arrangement gives a new slot to
    /// the first of its matching panels that survives, as if the template
    /// were evaluated over the user's panels, and leaves it unplaced when
    /// none does; any other places it by the default rule. Returns the
    /// slots given tabs.
    fn reconcile(&mut self, slots: &[SlotInfo], plan: Option<&LayoutPlan>) -> Vec<String> {
        let order: Vec<String> = slots.iter().map(|slot| slot.key.clone()).collect();
        if self.layout.is_none() {
            let placed = self.doc.place(&order);
            self.placed.extend(placed.iter().cloned());
            return placed;
        }
        let plan = self.plan_for(plan);
        let tabbed: BTreeSet<String> = self.doc.tabs().into_iter().map(str::to_owned).collect();
        let unplaced: BTreeSet<String> = self.unplaced.iter().cloned().collect();
        let mut placed = Vec::new();
        let mut left = Vec::new();
        for key in order.iter().filter(|key| !tabbed.contains(*key) && !unplaced.contains(*key)) {
            let targets = match plan.and_then(|plan| plan.routes.get(key)) {
                Some(Route::To(targets)) => targets.as_slice(),
                _ => &[],
            };
            let panels = self.doc.panels();
            let target = targets
                .iter()
                .find(|target| panels.iter().any(|panel| panel.id == target.panel && matches!(panel.node, PanelNode::Tabs { .. })));
            let panel = target.and_then(|target| self.doc.panel_mut(&target.panel)).and_then(|panel| match &mut panel.node {
                PanelNode::Tabs { tabs, selected } => Some((tabs, selected)),
                PanelNode::Split { .. } => None,
            });
            match panel {
                Some((tabs, selected)) => {
                    tabs.push(key.clone());
                    selected.get_or_insert_with(|| key.clone());
                    placed.push(key.clone());
                }
                None => left.push(key.clone()),
            }
        }
        let live: BTreeSet<&str> = order.iter().map(String::as_str).collect();
        self.unplaced.retain(|key| live.contains(key.as_str()));
        self.unplaced.extend(left);
        let position: BTreeMap<&str, usize> = order.iter().enumerate().map(|(index, key)| (key.as_str(), index)).collect();
        self.unplaced.sort_by_key(|key| position[key.as_str()]);
        self.placed.extend(placed.iter().cloned());
        placed
    }

    /// Follow a changed slot set, baseline or layout, storing the
    /// arrangement if nothing is stored yet. One the user doesn't own is
    /// derived again ([`derived`](Self::derived)), soft overrides reapplied.
    /// An owned one only gets new slots placed, and is flagged when its
    /// layout's template changed.
    pub fn follow(stored: &mut Option<Self>, baseline: Option<&Baseline>, slots: &[SlotInfo], plan: Option<&LayoutPlan>) {
        let mut next = stored.take().unwrap_or_default();
        if next.owned {
            if next.plan_for(plan).is_some_and(|plan| !next.layout.as_ref().is_some_and(|layout| layout.arranges_like(&plan.definition))) {
                next.provider_changed = true;
            }
        } else {
            let (mut doc, placed, unplaced) = Self::derived(baseline, slots, plan);
            doc.apply_soft(&next.soft);
            next.doc = doc;
            next.placed = placed.into_iter().collect();
            next.unplaced = unplaced;
            next.layout = plan.map(|plan| plan.definition.clone());
        }
        next.reconcile(slots, plan);
        // Placed marks only tabs that still exist.
        let tabs: BTreeSet<String> = next.doc.tabs().into_iter().map(str::to_owned).collect();
        next.placed.retain(|tab| tabs.contains(tab));
        *stored = Some(next);
    }

    /// The provider's arrangement hint changed. An owned arrangement of it
    /// is flagged rather than changed.
    pub fn note_hint_change(stored: &mut Option<Self>) {
        if let Some(arrangement) = stored.as_mut().filter(|a| a.owned && a.layout.is_none()) {
            arrangement.provider_changed = true;
        }
    }

    /// Keep the user's arrangement over a provider or template change, or
    /// follow its source again, dropping ownership and soft overrides:
    /// resetting the layout.
    pub fn resolve(stored: &mut Option<Self>, choice: Resolve, baseline: Option<&Baseline>, slots: &[SlotInfo], plan: Option<&LayoutPlan>) {
        match choice {
            Resolve::Keep => {
                if let Some(arrangement) = stored {
                    arrangement.provider_changed = false;
                    if let Some(plan) = arrangement.plan_for(plan) {
                        arrangement.layout = Some(plan.definition.clone());
                    }
                }
            }
            Resolve::Follow => {
                *stored = None;
                Self::follow(stored, baseline, slots, plan);
            }
        }
    }

    pub fn gone(&self, slots: &[SlotInfo]) -> BTreeSet<String> {
        let known: BTreeSet<&str> = slots.iter().map(|slot| slot.key.as_str()).collect();
        self.doc.tabs().into_iter().filter(|tab| !known.contains(tab)).map(str::to_owned).collect()
    }

    /// Soft overrides whose panel, or selected tab, is no longer in the
    /// document.
    pub fn unresolved(&self) -> BTreeSet<String> {
        let panels = self.doc.panels();
        self.soft
            .iter()
            .filter(|(id, edit)| match panels.iter().find(|panel| panel.id == **id) {
                None => true,
                Some(panel) => match (&edit.selected, &panel.node) {
                    (Some(tab), PanelNode::Tabs { tabs, .. }) => !tabs.contains(tab),
                    (Some(_), PanelNode::Split { .. }) => true,
                    (None, _) => false,
                },
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn view(stored: &StoredArrangement, slots: &[SlotInfo], plan: Option<&LayoutPlan>) -> ArrangementView {
        let arrangement = stored.get().clone().unwrap_or_default();
        let homes = plan
            .map(|plan| arrangement.unplaced.iter().filter_map(|key| Some((key.clone(), plan.home(key, &arrangement.doc)?))).collect())
            .unwrap_or_default();
        // An empty panel the provider arranges takes no space until a slot
        // lands in it. Once the user owns the arrangement, one they made
        // keeps its space (they split to put something there); the layout's
        // own still don't.
        let layout: BTreeSet<&str> =
            plan.map(|plan| plan.definition.panels().into_iter().map(|panel| panel.id.as_str()).collect()).unwrap_or_default();
        let doc = arrangement.doc.shown(|id| !arrangement.owned || layout.contains(id));
        ArrangementView {
            homes,
            generation: stored.generation(),
            gone: arrangement.gone(slots),
            unresolved: arrangement.unresolved(),
            layout: arrangement.layout.map(|layout| layout.name),
            unplaced: arrangement.unplaced,
            owned: arrangement.owned,
            doc,
            placed: arrangement.placed,
            soft: arrangement.soft,
            provider_changed: arrangement.provider_changed,
        }
    }
}

/// A workspace's overlay as the host reads it, beyond each slot's
/// [`flag`]s.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayView {
    /// The Suggested Layout version the edits were made against; `None`
    /// for a workspace with no Suggested Layout (an empty baseline).
    pub baseline: Option<BaselineVersion>,
    /// The user's name and mood for the workspace, over the provider's.
    pub name: Option<String>,
    pub mood: Option<String>,
    /// The provider's name: its subject's display label now. A workspace is
    /// named by the user's name if it has one, else this.
    pub subject_name: Option<String>,
    /// The overlay owns the arrangement.
    pub owned: bool,
    /// Baseline slots the user removed, hidden while the provider's content
    /// is what they were removed against. Reattach one to show it again.
    pub tombstoned: BTreeSet<String>,
    /// Untouched slots the provider removed, with the rebind policy their
    /// live instance follows, until the host releases the instance.
    pub departed: BTreeMap<String, RebindPolicy>,
}

impl OverlayView {
    pub fn new(slots: &WorkspaceSlots, arrangement: Option<&Arrangement>, subject_name: Option<String>) -> Self {
        Self {
            baseline: slots.baseline.as_ref().map(|b| b.version.clone()),
            name: slots.name.clone(),
            mood: slots.mood.clone(),
            subject_name,
            owned: arrangement.is_some_and(|a| a.owned),
            tombstoned: slots.hidden(),
            departed: slots.departed.clone(),
        }
    }
}

#[cfg(test)]
mod tests;

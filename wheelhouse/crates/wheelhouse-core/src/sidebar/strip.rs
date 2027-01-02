//! A workspace's tool strip (docs/core/sidebar-design/tool-strip.md), from
//! its slots, the catalog and what the host shows of it.
use std::collections::{HashMap, HashSet};

use super::Sidebar;
use crate::managed::{DesiredContent, SlotSource};
use crate::slots::{flag, SlotInfo};
use crate::suggested_layout::Content;
use crate::tool_strip::{
    document_entry, is_over, kind_icon, kind_title, recipe_kind, sentence, ItemDefinition, Opens, Place, Reports, ShownView, Strip,
    StripDefinition, StripEntry, StripLayout, StripSection, AGENT_ROLE,
};
use crate::workspace::WorkspaceRecord;
use crate::workspace_layout::SlotFields;
use crate::{EntityRef, WorkspaceId};

/// What a strip's `slots` item calls and marks the slots it takes.
struct Taken<'a> {
    section: usize,
    item: usize,
    title: Option<&'a String>,
    icon: Option<&'a String>,
}

/// A workspace as its strip reads it.
struct Shown<'a> {
    record: &'a WorkspaceRecord,
    slots: Vec<SlotInfo>,
    views: HashMap<&'a str, &'a ShownView>,
}

impl Shown<'_> {
    fn view(&self, slot: &str) -> Option<&ShownView> {
        self.views.get(slot).copied()
    }

    fn slot(&self, key: &str) -> Option<&SlotInfo> {
        self.slots.iter().find(|slot| slot.key == key)
    }

    fn focused(&self, slot: &str) -> bool {
        self.view(slot).is_some_and(|view| view.focused)
    }

    /// The agent the strip's documents are of: the one focused or whose
    /// document is, else the first on screen, else the first.
    fn agent_in_front(&self) -> Option<&SlotInfo> {
        let agents = || self.slots.iter().filter(|slot| is_agent(slot));
        let focused = self.slots.iter().find(|slot| self.focused(&slot.key)).and_then(|slot| match &slot.spec.content {
            Content::HostDocument { relative_to, .. } => self.slot(relative_to),
            _ => Some(slot),
        });
        focused
            .filter(|slot| is_agent(slot))
            .or_else(|| agents().find(|slot| self.view(&slot.key).is_some_and(|view| view.showing)))
            .or_else(|| agents().find(|slot| self.view(&slot.key).is_some()))
            .or_else(|| agents().next())
    }

    /// The slot showing document `key` of the agent in `host`.
    fn document(&self, host: &str, key: &str) -> Option<&SlotInfo> {
        let shows = |slot: &&SlotInfo| matches!(&slot.spec.content, Content::HostDocument { relative_to, key: of } if relative_to == host && of == key);
        self.slots.iter().find(shows)
    }
}

fn is_agent(slot: &SlotInfo) -> bool {
    slot.spec.role.as_deref() == Some(AGENT_ROLE)
}

impl Sidebar {
    /// What `workspace`'s tool strip lists, with `views` the host's tabs of
    /// it. Empty for one not registered.
    pub fn strip(&self, workspace: WorkspaceId, views: &[ShownView]) -> Strip {
        let Ok(record) = self.workspace(workspace) else {
            return Strip::default();
        };
        let evaluation = self.evaluation();
        let subject = record.subject();
        let words = self.state.default_strip();
        let declared = subject.and_then(|subject| self.state.strip_declared(evaluation, subject));
        let plain = StripDefinition::plain();
        let definition = declared.or(words.filter(|strip| !strip.sections.is_empty())).unwrap_or(&plain);
        let words = words.unwrap_or(&plain);
        let slots = record.slots.get().slots().into_iter().filter(|slot| slot.flags & flag::REMOVED == 0).collect();
        let shown = Shown { record, slots, views: views.iter().map(|view| (view.slot.as_str(), view)).collect() };

        let taken: Vec<Option<Taken>> = shown.slots.iter().map(|slot| self.takes(definition, &shown, slot)).collect();
        // An agent one section lists isn't listed again as a subject.
        let mut listed: HashSet<&EntityRef> = (shown.slots.iter().zip(&taken))
            .filter(|(slot, taken)| is_agent(slot) && taken.is_some())
            .filter_map(|(slot, _)| facet_entity(slot))
            .collect();
        let matches = self.state.strip_matches(evaluation, subject, definition);
        let mut matches = matches.iter();
        let mut sections = Vec::new();
        for (section, declaration) in definition.sections.iter().enumerate() {
            let declared_title = declaration.title.as_str();
            // Places' headings start sections of their own.
            let mut title = declared_title;
            let mut entries = Vec::new();
            for (item, declaration) in declaration.items.iter().enumerate() {
                if !matches!(declaration, ItemDefinition::Places { .. }) {
                    start_section(&mut sections, &mut title, declared_title, &mut entries);
                }
                match declaration {
                    ItemDefinition::Slots { .. } => {
                        let here = (shown.slots.iter().zip(&taken))
                            .filter_map(|(slot, taken)| Some((slot, taken.as_ref()?)))
                            .filter(|(_, taken)| (taken.section, taken.item) == (section, item));
                        entries.extend(here.map(|(slot, taken)| self.slot_entry(words, &shown, slot, taken)));
                    }
                    ItemDefinition::For(_) => {
                        let matched = matches.next().into_iter().flatten();
                        entries.extend(matched.filter(|entity| listed.insert(entity)).map(|entity| self.entity_entry(words, entity)));
                    }
                    ItemDefinition::Document { key } => entries.push(self.document_entry(&shown, key)),
                    ItemDefinition::Places { slot: key } => {
                        let Some(slot) = shown.slot(key) else { continue };
                        let view = shown.view(key);
                        let places = view.map_or(&[][..], |view| &view.places);
                        if places.is_empty() {
                            start_section(&mut sections, &mut title, declared_title, &mut entries);
                            let taken = Taken { section, item, title: None, icon: None };
                            entries.push(self.slot_entry(words, &shown, slot, &taken));
                        }
                        let showing = view.is_some_and(|view| view.showing);
                        let mut heading = declared_title;
                        for place in places {
                            if !place.heading.is_empty() {
                                heading = &place.heading;
                            }
                            start_section(&mut sections, &mut title, heading, &mut entries);
                            entries.push(place_entry(key, place, showing));
                        }
                    }
                }
            }
            if !entries.is_empty() {
                sections.push(StripSection { title: title.to_owned(), entries });
            }
        }

        let layouts = self.layouts(workspace).unwrap_or_default();
        let arrangement = (!layouts.is_empty()).then(|| self.arrangement(workspace).ok()).flatten();
        let says = match &arrangement {
            Some(arrangement) if arrangement.owned => "Rearranged",
            Some(arrangement) if arrangement.soft.values().any(|edit| edit.weight.is_some()) => "Resized",
            _ => "",
        };
        let layout = (!layouts.is_empty()).then(|| StripLayout {
            title: words.layout.clone().unwrap_or_default(),
            name: layouts.iter().find(|layout| layout.current).map(|layout| sentence(&layout.name)).unwrap_or_default(),
            says: says.to_owned(),
        });
        let hidden = || shown.slots.iter().any(|slot| !shown.view(&slot.key).is_some_and(|view| view.showing));
        Strip {
            sections,
            layout,
            shown: declared.is_some() || layouts.len() >= 2 || !says.is_empty() || hidden(),
            place_slots: definition.place_slots().map(str::to_owned).collect(),
        }
    }

    /// The item of `strip` that lists `slot`: the first whose matcher names
    /// it, else the first `rest`. None for one it doesn't list, such as a
    /// document it lists by itself.
    fn takes<'a>(&self, strip: &'a StripDefinition, shown: &Shown<'_>, slot: &SlotInfo) -> Option<Taken<'a>> {
        if matches!(&slot.spec.content, Content::HostDocument { key, .. } if strip.lists_document(key))
            || strip.place_slots().any(|listed| listed == slot.key)
        {
            return None;
        }
        let (entity, facet) = match &slot.spec.content {
            Content::ProviderFacet { entity, facet } => (Some(entity), Some(facet.as_str())),
            _ => (None, None),
        };
        let facts = entity.or(shown.record.subject()).map(|entity| self.state.entity_facts(entity));
        let fields = SlotFields {
            key: &slot.key,
            role: slot.spec.role.as_deref(),
            facet,
            presentation: slot.spec.presentation.as_deref(),
            entity_kind: entity.map(|entity| entity.kind.as_str()),
            facts: facts.as_ref(),
        };
        let items = || {
            (strip.sections.iter().enumerate()).flat_map(|(section, declaration)| {
                (declaration.items.iter().enumerate()).filter_map(move |(item, declaration)| match declaration {
                    ItemDefinition::Slots { matcher, title, icon } => {
                        Some((matcher, Taken { section, item, title: title.as_ref(), icon: icon.as_ref() }))
                    }
                    _ => None,
                })
            })
        };
        (items().find(|(matcher, _)| !matcher.rest && matcher.accepts(&fields)))
            .or_else(|| items().find(|(matcher, _)| matcher.rest))
            .map(|(_, taken)| taken)
    }

    fn slot_entry(&self, words: &StripDefinition, shown: &Shown<'_>, slot: &SlotInfo, taken: &Taken<'_>) -> StripEntry {
        let view = shown.view(&slot.key);
        // A View of its subject's own is named for what it is, not for the
        // subject, unless it is the subject's agent and the item names none.
        let own = |entity: &&EntityRef| (is_agent(slot) && taken.title.is_none()) || shown.record.subject() != Some(*entity);
        let mut entry = match facet_entity(slot).filter(own) {
            Some(entity) => self.entity_entry(words, entity),
            None => StripEntry { name: self.slot_name(slot, view, taken), ..StripEntry::default() },
        };
        entry.key = format!("slot/{}", slot.key);
        entry.opens = Opens::Slot(slot.key.clone());
        entry.focused = view.is_some_and(|view| view.focused);
        entry.weak = view.is_none();
        if entry.entity.is_none() {
            entry.icon = taken.icon.cloned().or_else(|| match view {
                Some(view) if !view.kind.is_empty() => kind_icon(&view.kind),
                _ => self.slot_kind(shown.record, slot).as_deref().and_then(kind_icon),
            });
            if entry.weak {
                entry.says = "Not shown".into();
            }
        }
        entry
    }

    /// A slot of the workspace's own is called by its key; one of the
    /// person's by its tab, else by the kind of View it is.
    fn slot_name(&self, slot: &SlotInfo, view: Option<&ShownView>, taken: &Taken<'_>) -> String {
        if let Some(title) = taken.title {
            return title.clone();
        }
        if slot.in_baseline || slot.detached {
            return sentence(slot.key.strip_prefix("t:").unwrap_or(&slot.key));
        }
        let title = view.map(|view| view.title.trim()).filter(|title| !title.is_empty());
        title.map(str::to_owned).or_else(|| kind_title(&view?.kind)).unwrap_or_else(|| "View".into())
    }

    /// The kind of View `slot` would be shown by.
    fn slot_kind(&self, record: &WorkspaceRecord, slot: &SlotInfo) -> Option<String> {
        match self.managed.desired(&record.slot_source(slot, &self.managed))? {
            DesiredContent::Ready(resolved) => Some(recipe_kind(&resolved.recipe).to_owned()),
            _ => None,
        }
    }

    fn entity_entry(&self, words: &StripDefinition, entity: &EntityRef) -> StripEntry {
        let presented = self.state.presented(self.evaluation(), entity).unwrap_or_default();
        let over = presented.status.as_deref().filter(|status| is_over(status));
        let said = over.or(presented.says.as_deref()).or(presented.status.as_deref()).unwrap_or(&entity.kind);
        let (says, waits) = words.read(said);
        let label = self.state.subject_label(entity).filter(|label| !label.trim().is_empty());
        StripEntry {
            key: format!("entity/{}/{}/{}", entity.provider, entity.kind, entity.id),
            name: label.unwrap_or_else(|| entity.id.clone()),
            says,
            icon: presented.icon,
            attention: over.is_none() && (presented.attention || waits),
            status: presented.status,
            entity: Some(entity.clone()),
            opens: Opens::Entity,
            ..StripEntry::default()
        }
    }

    fn document_entry(&self, shown: &Shown<'_>, key: &str) -> StripEntry {
        let Some(agent) = shown.agent_in_front() else {
            return document_entry(key, &Reports::NoAgent, None);
        };
        let document = shown.document(&agent.key, key);
        // A document's own View reads its thread too, as when its agent
        // shows a terminal.
        let read = |slot: &SlotInfo| shown.view(&slot.key).and_then(|view| view.documents.as_deref());
        let source = shown.record.slot_source(agent, &self.managed);
        let reports = match self.managed.agent_session(&source) {
            Some(_) => match read(agent).or_else(|| read(document?)) {
                Some(tallies) => Reports::Read { host: &agent.key, tallies },
                None => Reports::Unread { host: &agent.key },
            },
            None if self.terminal_only(&source) => Reports::Never,
            None => Reports::NoAgent,
        };
        let slot = document.map(|slot| (slot.key.as_str(), shown.focused(&slot.key)));
        document_entry(key, &reports, slot)
    }

    /// Whether `source` resolves to something that is no agent's thread.
    fn terminal_only(&self, source: &SlotSource) -> bool {
        matches!(self.managed.desired(source), Some(DesiredContent::Ready(_)))
    }
}

/// Ends the section being gathered where `next` is another's title.
fn start_section<'a>(sections: &mut Vec<StripSection>, title: &mut &'a str, next: &'a str, entries: &mut Vec<StripEntry>) {
    if *title != next && !entries.is_empty() {
        sections.push(StripSection { title: (*title).to_owned(), entries: std::mem::take(entries) });
    }
    *title = next;
}

fn place_entry(slot: &str, place: &Place, showing: bool) -> StripEntry {
    StripEntry {
        key: format!("place/{slot}/{}", place.key),
        name: place.name.clone(),
        icon: (!place.icon.is_empty()).then(|| place.icon.clone()),
        focused: place.current && showing,
        opens: Opens::Place { slot: slot.to_owned(), key: place.key.clone() },
        ..StripEntry::default()
    }
}

fn facet_entity(slot: &SlotInfo) -> Option<&EntityRef> {
    match &slot.spec.content {
        Content::ProviderFacet { entity, .. } => Some(entity),
        _ => None,
    }
}

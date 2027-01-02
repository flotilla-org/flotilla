//! What the tool strip beside a workspace lists: one list of entries under
//! the sections a template's `strip` block declares, and the layout at its
//! foot (docs/core/sidebar-design/tool-strip.md). A frontend draws the
//! entries; their sections, order, names, states and counts are decided here.
use std::collections::{BTreeMap, BTreeSet};

use kdl::KdlNode;
use serde::Deserialize;

use crate::lifecycle::Outcome;
use crate::suggested_layout::LocalRecipe;
use crate::template_config::{PlacementLoop, TemplateConfigError};
use crate::view_kinds::{document_kind, view_kind};
use crate::workspace_layout::SlotMatcher;
use crate::EntityRef;

/// The role of a slot showing an agent, which documents belong to.
pub(crate) const AGENT_ROLE: &str = "agent";

/// A `strip` block: a kind's, or the one for every workspace whose kind has
/// none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct StripDefinition {
    #[serde(default)]
    pub sections: Vec<SectionDefinition>,
    /// What the layout's entry at the foot is headed; the default block's.
    #[serde(default)]
    pub layout: Option<String>,
    /// How a state or a kind reads, by its own word; the default block's.
    #[serde(default)]
    pub words: BTreeMap<String, Word>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct SectionDefinition {
    pub title: String,
    pub items: Vec<ItemDefinition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ItemDefinition {
    /// The workspace's slots a matcher takes: each goes to the first that
    /// names it, and what none does to the first `rest`.
    Slots { matcher: SlotMatcher, title: Option<String>, icon: Option<String> },
    /// The entities a loop matches, the subject bound by its kind's name.
    For(PlacementLoop),
    /// State document `key` of the agent in front, which is listed whether
    /// or not it has one.
    Document { key: String },
    /// The places of the View in `slot`, or the slot while it has none.
    Places { slot: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Word {
    pub text: String,
    /// It waits on the person.
    #[serde(default)]
    pub attention: bool,
}

impl StripDefinition {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub(crate) fn loops(&self) -> impl Iterator<Item = &PlacementLoop> {
        self.sections.iter().flat_map(|section| &section.items).filter_map(|item| match item {
            ItemDefinition::For(item) => Some(item),
            _ => None,
        })
    }

    fn documents(&self) -> impl Iterator<Item = &str> {
        self.sections.iter().flat_map(|section| &section.items).filter_map(|item| match item {
            ItemDefinition::Document { key } => Some(key.as_str()),
            _ => None,
        })
    }

    /// The slots whose Views' places it lists.
    pub(crate) fn place_slots(&self) -> impl Iterator<Item = &str> {
        self.sections.iter().flat_map(|section| &section.items).filter_map(|item| match item {
            ItemDefinition::Places { slot } => Some(slot.as_str()),
            _ => None,
        })
    }

    pub(crate) fn lists_document(&self, key: &str) -> bool {
        self.documents().any(|listed| listed == key)
    }

    /// What a workspace lists where no template says: its slots.
    pub(crate) fn plain() -> Self {
        let matcher = SlotMatcher { rest: true, ..SlotMatcher::default() };
        let items = vec![ItemDefinition::Slots { matcher, title: None, icon: None }];
        Self { sections: vec![SectionDefinition { title: String::new(), items }], ..Self::default() }
    }

    /// How `value` reads, and whether it waits on the person. A value of
    /// several, joined by commas, reads as the first of them with a word.
    pub(crate) fn read(&self, value: &str) -> (String, bool) {
        let word = self.words.get(value).or_else(|| value.split(',').find_map(|part| self.words.get(part.trim())));
        match word {
            Some(word) => (word.text.clone(), word.attention),
            None => (sentence(value), false),
        }
    }
}

/// A View the host has in a tab of the workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShownView {
    pub slot: String,
    /// The kind of View, as data/views.kdl names them.
    pub kind: String,
    /// Its tab's title, which names a View of the person's own.
    pub title: String,
    /// Its tab is the selected one.
    pub showing: bool,
    pub focused: bool,
    /// The state documents of the agent's thread it shows, once it has read
    /// them.
    pub documents: Option<Vec<DocumentTally>>,
    /// The places it has, in order.
    pub places: Vec<Place>,
}

/// Somewhere within a View that it can be asked to go to, such as a page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    /// Which place it is, whatever it is called.
    pub key: String,
    pub name: String,
    /// A symbolic name or a glyph; empty for none.
    pub icon: String,
    /// What the places from here are under; empty for the same as the last.
    pub heading: String,
    /// It is the one the View is showing.
    pub current: bool,
}

/// How far what a state document lists has come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentTally {
    pub key: String,
    pub done: u32,
    pub of: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Strip {
    /// Those with an entry, in order.
    pub sections: Vec<StripSection>,
    /// None for a workspace without layouts.
    pub layout: Option<StripLayout>,
    /// Whether the workspace shows its strip: always when its subject's kind
    /// declares one, which lists what the workspace is among, and otherwise
    /// only while there is something not already on screen: a View that isn't
    /// showing, a second layout to choose, or a rearranged one to reset (no
    /// other menu offers that).
    pub shown: bool,
    /// The slots whose Views' places are listed. While the host shows the
    /// strip, such a View needs no picker of its own.
    pub place_slots: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StripSection {
    /// Empty for one without.
    pub title: String,
    pub entries: Vec<StripEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StripEntry {
    /// Which entry it is in its strip, whatever it says now.
    pub key: String,
    pub name: String,
    /// What it is, or its state; empty for a View with nothing to say.
    pub says: String,
    /// Why there is nothing to open, where there isn't.
    pub why: String,
    /// A symbolic name or a glyph; None for a kind with neither, which a
    /// frontend gives its one plain mark.
    pub icon: Option<String>,
    /// Its state in its provider's word, which a frontend colors by.
    pub status: Option<String>,
    pub attention: bool,
    /// How many are left of what it counts.
    pub count: Option<u32>,
    /// There is nothing in it yet, or it isn't on screen.
    pub weak: bool,
    /// Its View has the focus, or it is the place showing.
    pub focused: bool,
    /// What its card and its menu are of.
    pub entity: Option<EntityRef>,
    pub opens: Opens,
}

/// What choosing an entry does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Opens {
    #[default]
    Nothing,
    /// Shows this slot's View.
    Slot(String),
    /// Opens the document `key` of the agent in the slot `host`.
    Document { host: String, key: String },
    /// Takes the entity's own primary action.
    Entity,
    /// Shows this slot's View and has it go to its place `key`.
    Place { slot: String, key: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StripLayout {
    pub title: String,
    /// The one shown now.
    pub name: String,
    /// Whether it has been rearranged or resized, which a reset undoes.
    pub says: String,
}

/// What is known of the agent in front's documents.
pub(crate) enum Reports<'a> {
    /// No agent is connected to read them from.
    NoAgent,
    /// Its agent can't report them.
    Never,
    /// The host hasn't read its thread.
    Unread {
        host: &'a str,
    },
    Read {
        host: &'a str,
        tallies: &'a [DocumentTally],
    },
}

/// The entry of document `key`; `slot` is the one showing it already.
pub(crate) fn document_entry(key: &str, reports: &Reports<'_>, slot: Option<(&str, bool)>) -> StripEntry {
    let kind = document_kind(key);
    let name = kind.and_then(|kind| kind.title.clone()).unwrap_or_else(|| sentence(key));
    let mut entry = StripEntry {
        key: format!("document/{key}"),
        icon: kind.and_then(|kind| kind.icon.clone()),
        weak: true,
        focused: slot.is_some_and(|(_, focused)| focused),
        ..StripEntry::default()
    };
    let open = |host: &str| Opens::Document { host: host.to_owned(), key: key.to_owned() };
    match reports {
        Reports::NoAgent => {
            entry.says = "No agent".into();
            entry.why = "No agent is connected to read it from".into();
        }
        Reports::Never => {
            entry.says = "Not reported".into();
            entry.why = format!("This agent runs in a terminal, which can't report its {}", name.to_lowercase());
        }
        Reports::Unread { host } => {
            entry.says = "Not read yet".into();
            entry.opens = open(host);
        }
        Reports::Read { host, tallies } => {
            entry.opens = open(host);
            match tallies.iter().find(|tally| tally.key == key && tally.of > 0) {
                Some(tally) => {
                    entry.says = format!("{} of {}", tally.done, tally.of);
                    entry.count = Some(tally.of.saturating_sub(tally.done)).filter(|left| *left > 0);
                    entry.weak = false;
                }
                None => entry.says = "None yet".into(),
            }
        }
    }
    if let Some((slot, _)) = slot {
        entry.opens = Opens::Slot(slot.to_owned());
    }
    entry.name = name;
    entry
}

/// Whether `status` says its entity is over, which outranks what it was
/// doing.
pub(crate) fn is_over(status: &str) -> bool {
    Outcome::of(status).is_some_and(|outcome| outcome != Outcome::Failed)
}

/// The kind of View that shows `recipe`, as data/views.kdl names them.
pub(crate) fn recipe_kind(recipe: &LocalRecipe) -> &str {
    match recipe {
        LocalRecipe::Command { .. } | LocalRecipe::CleatBinding { .. } => "terminal",
        LocalRecipe::File { .. } => "text",
        LocalRecipe::Text { .. } => "rich_text",
        LocalRecipe::Url { url } => match url.strip_prefix("wheelhouse:") {
            Some(page) => page.split('?').next().unwrap_or(page),
            None => "web",
        },
        LocalRecipe::AgentSession { .. } | LocalRecipe::AgentBinding { .. } | LocalRecipe::SavedConversation { .. } => "conversation",
        LocalRecipe::AgentDocument { key, .. } | LocalRecipe::AgentBindingDocument { key, .. } => {
            document_kind(key).map_or("", |kind| &kind.name)
        }
        LocalRecipe::Jackstay { .. } => "jackstay",
    }
}

pub(crate) fn kind_icon(kind: &str) -> Option<String> {
    view_kind(kind)?.icon.clone()
}

pub(crate) fn kind_title(kind: &str) -> Option<String> {
    view_kind(kind)?.title.clone()
}

/// A word of a program's (`ci_failing`, `NeedsInput`, `agents-and-files`) as
/// a person reads it.
pub(crate) fn sentence(word: &str) -> String {
    let mut out = String::with_capacity(word.len() + 4);
    let mut chars = word.trim().chars().peekable();
    let mut last: Option<char> = None;
    while let Some(c) = chars.next() {
        let starts = last.is_some_and(char::is_lowercase) && c.is_uppercase();
        if starts {
            out.push(' ');
        }
        match c {
            '-' | '_' => out.push(' '),
            // A word of capitals stays one.
            c if starts && chars.peek().is_none_or(|next| !next.is_uppercase()) => out.extend(c.to_lowercase()),
            c if last.is_none() => out.extend(c.to_uppercase()),
            c => out.push(c),
        }
        last = Some(c);
    }
    out
}

/// Read a `strip` node. `kind` is the subject kind it is for; None for the
/// default block, which alone says what the layouts and words are called.
pub(crate) fn parse_kdl_strip(node: &KdlNode, kind: Option<&str>) -> Result<StripDefinition, TemplateConfigError> {
    let at = place(kind);
    only(node, 0, &[], &at)?;
    let scope: BTreeSet<String> = kind.map(str::to_owned).into_iter().collect();
    let mut strip = StripDefinition::default();
    for child in node.children().map(|children| children.nodes()).unwrap_or_default() {
        match child.name().value() {
            "section" => {
                only(child, 1, &[], &at)?;
                let title = text(child, 0, &at)?;
                let mut items = Vec::new();
                for item in child.children().map(|children| children.nodes()).unwrap_or_default() {
                    items.push(match item.name().value() {
                        "slots" => ItemDefinition::Slots {
                            matcher: crate::workspace_layout::parse_strip_matcher(item, &at)?,
                            title: optional(item, "title", &at)?,
                            icon: optional(item, "icon", &at)?,
                        },
                        "for" => ItemDefinition::For(crate::template_config::parse_kdl_placement_loop(item, &scope)?),
                        "places" => {
                            only(item, 0, &["key"], &at)?;
                            let slot = optional(item, "key", &at)?.ok_or_else(|| invalid(format!("{at}: places needs a slot's key")))?;
                            ItemDefinition::Places { slot }
                        }
                        "document" => {
                            only(item, 1, &[], &at)?;
                            ItemDefinition::Document { key: text(item, 0, &at)? }
                        }
                        other => {
                            return Err(invalid(format!(
                                "{at} section {title:?} only accepts slots, for, document and places, not {other}"
                            )))
                        }
                    });
                }
                strip.sections.push(SectionDefinition { title, items });
            }
            "layout" if kind.is_none() && strip.layout.is_none() => {
                only(child, 1, &[], &at)?;
                strip.layout = Some(text(child, 0, &at)?);
            }
            "word" if kind.is_none() => {
                only(child, 1, &["text", "attention"], &at)?;
                let value = text(child, 0, &at)?;
                let reads = optional(child, "text", &at)?.ok_or_else(|| invalid(format!("{at} word {value} needs text")))?;
                let attention = match child.get("attention") {
                    None => false,
                    Some(entry) => {
                        entry.value().as_bool().ok_or_else(|| invalid(format!("{at} word {value} attention must be boolean")))?
                    }
                };
                if strip.words.insert(value.clone(), Word { text: reads, attention }).is_some() {
                    return Err(invalid(format!("{at} gives word {value} twice")));
                }
            }
            other => return Err(invalid(format!("{at} doesn't accept {other} here"))),
        }
    }
    validate(kind, &strip)?;
    Ok(strip)
}

/// A strip's loops list entities and nothing else: they nest no loops and
/// declare no fields, templates or presentation, which a strip would ignore.
/// Each section has a title of its own, and each document and each slot's
/// places are listed once.
pub(crate) fn validate(kind: Option<&str>, strip: &StripDefinition) -> Result<(), TemplateConfigError> {
    let at = place(kind);
    let scope: BTreeSet<String> = kind.map(str::to_owned).into_iter().collect();
    let loops: Vec<PlacementLoop> = strip.loops().cloned().collect();
    crate::template_config::validate_placement_loops(&loops, &scope)?;
    for item in &loops {
        let ignored = !item.loops.is_empty()
            || !item.fields.is_empty()
            || item.apply_template.is_some()
            || item.layout.is_some()
            || item.default_collapsed
            || item.tier.is_some();
        if ignored {
            return Err(invalid(format!(
                "{at} loop {} only selects and orders: it takes no for, field, apply-template, layout, default-collapsed or tier",
                item.binding
            )));
        }
    }
    let mut titles = BTreeSet::new();
    if let Some(section) = strip.sections.iter().find(|section| !titles.insert(&section.title)) {
        return Err(invalid(format!("{at} declares section {:?} twice", section.title)));
    }
    let mut documents = BTreeSet::new();
    if let Some(key) = strip.documents().find(|key| !documents.insert(*key)) {
        return Err(invalid(format!("{at} lists document {key} twice")));
    }
    let mut places = BTreeSet::new();
    if let Some(slot) = strip.place_slots().find(|slot| !places.insert(*slot)) {
        return Err(invalid(format!("{at} lists the places of {slot} twice")));
    }
    Ok(())
}

fn place(kind: Option<&str>) -> String {
    kind.map_or_else(|| "strip".to_owned(), |kind| format!("workspace {kind} strip"))
}

/// That `node` has `arguments` arguments and no property but `properties`.
fn only(node: &KdlNode, arguments: usize, properties: &[&str], at: &str) -> Result<(), TemplateConfigError> {
    let (named, unnamed): (Vec<_>, Vec<_>) = node.entries().iter().partition(|entry| entry.name().is_some());
    let unknown = named.iter().filter_map(|entry| entry.name()).find(|name| !properties.contains(&name.value()));
    match unknown {
        Some(name) => Err(invalid(format!("{at}: {} takes no {}", node.name().value(), name.value()))),
        None if unnamed.len() != arguments => Err(invalid(format!("{at}: {} takes {arguments} arguments", node.name().value()))),
        None => Ok(()),
    }
}

fn text(node: &KdlNode, index: usize, at: &str) -> Result<String, TemplateConfigError> {
    let value = node.get(index).and_then(|entry| entry.value().as_string());
    value.map(str::to_owned).ok_or_else(|| invalid(format!("{at}: {} needs text", node.name().value())))
}

fn optional(node: &KdlNode, key: &str, at: &str) -> Result<Option<String>, TemplateConfigError> {
    let Some(entry) = node.get(key) else { return Ok(None) };
    entry.value().as_string().map(|value| Some(value.to_owned())).ok_or_else(|| invalid(format!("{at}: {key} must be text")))
}

fn invalid(message: String) -> TemplateConfigError {
    TemplateConfigError::Validation(message)
}

#[cfg(test)]
mod tests {
    use super::sentence;

    #[test]
    fn a_programs_word_reads_as_a_persons() {
        for (word, reads) in [
            ("ci_failing", "Ci failing"),
            ("NeedsInput", "Needs input"),
            ("agents-and-files", "Agents and files"),
            ("Ready to merge", "Ready to merge"),
            ("TUI", "TUI"),
            ("", ""),
        ] {
            assert_eq!(sentence(word), reads);
        }
    }
}

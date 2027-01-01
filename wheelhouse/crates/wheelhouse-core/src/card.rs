//! What a card of any subject shows, as parts a client only draws: the
//! sidebar, cards, the overview and the web share it. docs/design/cards.md.
mod kinds;
mod parts;
mod rows;

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

pub use kinds::{Catalog, Choices, KindProfiles, ROLES, SETTING};
pub use parts::{Agent, Content, Figure, Less, Link, Mark, Meter, Needs, Part};
pub use rows::{Fact, Level, Linked, Relation, Row, Rows, Value};

use crate::detail::DetailCard;
use crate::sidebar::Sidebar;
use crate::subject_source::{subject_id, SubjectRead};
use crate::template_config::DetailRole;
use crate::{EntityRef, MetadataValue};

/// The kind whose things have a colour of their own.
const PROJECT: &str = "project";
/// A local workspace's project, by its ID.
const KEY_PROJECT: &str = "flotilla.project";
/// Parents that go round end here.
const DEEPEST: usize = 16;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Project {
    pub entity: EntityRef,
    pub title: String,
}

/// A card's header, which no Profile changes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Identity {
    pub entity: EntityRef,
    pub title: String,
    /// What it is referred to by, where that isn't its title.
    pub reference: Option<String>,
    /// What a person calls its kind.
    pub what: String,
    /// A name a client has an icon for, or a glyph. None: the kind's.
    pub icon: Option<String>,
    /// Whose colour it has. None: neutral.
    pub project: Option<Project>,
    pub mark: Mark,
    pub state: Option<Fact>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Card {
    pub identity: Identity,
    pub profile: String,
    pub parts: Vec<Part>,
    /// More may come: some of its linked rows are still being read.
    pub reading: bool,
    /// Its provider's connection is down, so it is as it last was.
    pub stale: bool,
}

impl Card {
    /// It as it fits `width` ems by `lines` lines below its header. A part too
    /// wide is left out. Then the last parts give up what they can, and only
    /// after that do parts go, from the last.
    pub fn fit(&self, width: f32, lines: usize) -> Card {
        let mut card = self.clone();
        card.parts.retain(|part| part.needs.width <= width);
        let mut taken: usize = card.parts.iter().map(|part| part.needs.lines).sum();
        for part in card.parts.iter_mut().rev() {
            if taken <= lines {
                break;
            }
            let had = part.needs.lines;
            taken -= had - part.cut(had.saturating_sub(taken - lines));
        }
        while taken > lines {
            let Some(part) = card.parts.pop() else { break };
            taken -= part.needs.lines;
        }
        card
    }
}

/// The cards on screen, and what their providers gave them.
#[derive(Debug, Default)]
pub(crate) struct Cards {
    shown: Vec<EntityRef>,
    rows: BTreeMap<EntityRef, Rows>,
    generation: u64,
    catalog: Option<Box<Catalog>>,
}

impl Cards {
    fn catalog(&self) -> &Catalog {
        self.catalog.as_deref().unwrap_or_else(|| Catalog::builtin())
    }
}

impl Sidebar {
    /// Names the entities whose cards are on screen: their providers read what
    /// is linked to them, and to nothing else. Told the same again it
    /// allocates nothing, so a client may say so each frame.
    pub fn show_cards(&mut self, entities: &[EntityRef]) {
        if self.cards.shown == entities {
            return;
        }
        self.cards.shown.clear();
        self.cards.shown.extend_from_slice(entities);
        self.cards.rows.retain(|entity, _| entities.contains(entity));
        self.cards.generation += 1;
    }

    /// Those of `provider`, for it to read.
    pub fn cards_shown<'s>(&'s self, provider: &'s str) -> impl Iterator<Item = &'s EntityRef> + Clone {
        self.cards.shown.iter().filter(move |entity| entity.provider == provider)
    }

    /// What `provider` read for the cards on screen, by their entities.
    pub fn give_cards(&mut self, provider: &str, cards: impl IntoIterator<Item = (EntityRef, Rows)>) {
        for (mut entity, mut rows) in cards {
            entity.provider = provider.to_owned();
            if self.cards.shown.contains(&entity) {
                rows.stamp_provider(provider);
                self.cards.rows.insert(entity, rows);
                self.cards.generation += 1;
            }
        }
    }

    /// The Profiles cards choose from, in place of the built-in ones.
    pub fn set_card_profiles(&mut self, catalog: Catalog) {
        self.cards.catalog = Some(Box::new(catalog));
        self.cards.generation += 1;
    }

    /// Moves whenever [`Sidebar::card`] may say something else.
    pub fn cards_revision(&self) -> (u64, u64) {
        (self.revision(), self.cards.generation)
    }

    pub fn card_profiles(&self, kind: &str) -> Vec<String> {
        self.cards.catalog().names(kind)
    }

    /// The card of `entity` in the Profile `choices` come to. None for one
    /// the catalog doesn't have. Until its rows have been read, it is made
    /// from what its provider says of it in the sidebar.
    pub fn card(&self, entity: &EntityRef, choices: &Choices) -> Option<Card> {
        let detail = self.detail_card(entity)?;
        let catalog = self.cards.catalog();
        let kind = catalog.kind(&entity.kind);
        let said;
        let (rows, read) = match self.cards.rows.get(entity).filter(|rows| !rows.own.is_empty()) {
            Some(rows) => (rows, true),
            None => {
                said = self.said(&detail);
                (&said, false)
            }
        };
        let resolved = catalog.resolve(&entity.kind, choices);
        let own = Row { subject: Some(entity.clone()), facts: rows.own.clone() };
        let named = parts::title(&own, kind);
        let title = if !read && detail.label != entity.id { detail.label.clone() } else { named };
        let reference = parts::reference(&own, &title);
        let state = parts::first(&rows.own, &["role:state".to_owned()]).cloned();
        let mark = match parts::mark(&rows.own, kind) {
            _ if detail.presented.attention => Mark::NeedsYou,
            mark => mark,
        };
        let project = self.project_of(entity);
        let icon = |kind: &str, entity: Option<&EntityRef>| {
            let presented = entity.and_then(|entity| self.detail_card(entity)).and_then(|card| card.presented.icon);
            presented.filter(|icon| !icon.is_empty()).or_else(|| catalog.kind(kind).icon.clone())
        };
        let said = [Some(title.clone()), reference.clone(), project.as_ref().map(|project| project.title.clone())];
        let maker = parts::Maker {
            catalog,
            rows,
            resolved: &resolved,
            icon: &icon,
            project: project.as_ref().map(|project| &project.entity),
            part: String::new(),
            used: shown_above(&rows.own, state.as_ref(), &title, reference.as_deref()),
            said: said.into_iter().flatten().collect(),
            more: 0,
        };
        let parts = maker.parts();
        Some(Card {
            identity: Identity {
                entity: entity.clone(),
                title,
                reference,
                what: parts::what(&entity.kind, kind),
                icon: icon(&entity.kind, Some(entity)),
                project,
                mark,
                state,
            },
            profile: resolved.profile.unwrap_or_default(),
            parts,
            reading: rows.reading,
            stale: self.provider_is_stale(&entity.provider),
        })
    }

    /// The facts of an entity no table describes, as its detail template
    /// labels them.
    fn said(&self, detail: &DetailCard) -> Rows {
        let mut rows = Rows::default();
        for field in &detail.fields {
            let role = match field.role {
                DetailRole::Identity | DetailRole::Title => continue,
                DetailRole::Relation => {
                    rows.linked.extend(field.relations.iter().map(|entity| self.linked_by_name(entity)));
                    continue;
                }
                DetailRole::State => Some("state"),
                DetailRole::Fact => None,
            };
            let Some(text) = field.text.as_deref().filter(|text| !text.is_empty()) else { continue };
            let mut fact = Fact::text(&field.source_key, &field.label, role.as_slice(), text);
            match field.observation.as_ref().map(|entry| &entry.value) {
                Some(MetadataValue::Bool(yes)) => (fact.declared, fact.value) = ("boolean".to_owned(), Value::Bool(*yes)),
                Some(MetadataValue::Integer(n)) => (fact.declared, fact.value) = ("integer".to_owned(), Value::Integer(*n)),
                _ => {}
            }
            rows.own.push(fact);
        }
        rows
    }

    fn linked_by_name(&self, entity: &EntityRef) -> Linked {
        let label = self.subjects().read(subject_id(entity)).map_or_else(|| parts::called(entity), |read| label(&read));
        let row = Row { subject: Some(entity.clone()), facts: vec![Fact::text("display.label", "Name", &["caption"], &label)] };
        let title = parts::what(&entity.kind, self.cards.catalog().kind(&entity.kind));
        Linked { relation: Relation::Names, kind: entity.kind.clone(), table: String::new(), title, count: 1, rows: vec![row] }
    }

    /// The project `entity` is in, or is: the nearest above it.
    fn project_of(&self, entity: &EntityRef) -> Option<Project> {
        let subjects = self.subjects();
        let mut at = entity.clone();
        for _ in 0..DEEPEST {
            let read = subjects.read(subject_id(&at));
            if at.kind == PROJECT {
                let title = read.map_or_else(|| parts::called(&at), |read| label(&read));
                return Some(Project { entity: at, title });
            }
            let read = read?;
            let Some(parent) = read.parent() else {
                let Some(MetadataValue::Text(id)) = read.value(KEY_PROJECT) else { return None };
                let named = subjects.reads().into_iter().find(|read| read.entity().kind == PROJECT && read.entity().id == **id)?;
                return Some(Project { entity: named.entity().clone(), title: label(&named) });
            };
            at = parent.clone();
        }
        None
    }
}

fn label(read: &SubjectRead) -> String {
    let label = read.label();
    if label == read.entity().id {
        parts::called(read.entity())
    } else {
        label.to_owned()
    }
}

/// The names of the facts a card's header shows.
fn shown_above(facts: &[Fact], state: Option<&Fact>, title: &str, reference: Option<&str>) -> BTreeSet<String> {
    let named = |fact: &&Fact| {
        let shown = fact.shown();
        (shown == title || Some(shown.as_str()) == reference) && matches!(fact.value, Value::Text(_))
    };
    facts.iter().filter(named).chain(state).map(|fact| fact.name.clone()).collect()
}

//! Workspace subjects as a local Item Source: binnacle's shared Presentation
//! model (`binnacle_group::items`) read straight from the metadata store's
//! entity records. See CONTEXT.md, "Item Source", and wheelhouse#975.

use std::borrow::Cow;
use std::collections::BTreeMap;

use binnacle_core::{Condition, Key, Scalar, Value};
use binnacle_group::items::{
    answer, Attribute, Delta, Description, Item, ItemField, ItemId, ItemRead, ItemSource, Journal, Predicate, Query, Relation,
    RelationField, Response, Version,
};

use crate::item_actions::{item_actions, ItemAction, ItemActions, Opening, Role, SourceVerb};
use crate::metadata::{MetadataStore, ResolvedFacts};
use crate::presentation::KEY_SUBJECT_NUMBER;
use crate::sidebar::{Intent, IntentReceipt, Sidebar};
pub use crate::state::{KEY_DISPLAY_LABEL, KEY_SUBJECT_PARENT, KEY_SUBJECT_STATE};
use crate::{EntityRef, FastHashMap, MetadataValue, PlacementKey};

/// The fields every subject has, by Key: the Key is the field's index.
pub const FIELD_KIND: Key = Key(0);
pub const FIELD_PROVIDER: Key = Key(1);
pub const FIELD_ADDRESS: Key = Key(2);
pub const FIELD_LABEL: Key = Key(3);
pub const FIELD_STATE: Key = Key(4);
pub const FIELD_BADGES: Key = Key(5);
pub const FIELD_NUMBER: Key = Key(6);
/// The parent's address, and the Parent Relation to it.
pub const FIELD_PARENT: Key = Key(7);

const FIELDS: [(&str, Attribute); 8] = [
    ("kind", Attribute::Categorical),
    ("provider", Attribute::Categorical),
    ("address", Attribute::Categorical),
    ("label", Attribute::Categorical),
    ("state", Attribute::Categorical),
    ("badges", Attribute::Categorical),
    ("number", Attribute::Continuous),
    ("parent", Attribute::Categorical),
];

pub const KEY_BADGES: &str = "card.badges";

/// The top bit is binnacle's mark of a summary row's Key, so ids keep clear
/// of it.
const ID_MASK: u64 = !(1 << 63);

/// A subject's stable id: a hash of its provider, kind and id, so it is the
/// same in every session and a parent's is known before the parent comes,
/// with nothing interned. Two subjects sharing one (a 1 in 2^63 chance a
/// pair) would read as one item.
pub fn subject_id(entity: &EntityRef) -> ItemId {
    // FNV-1a, each part ended by a byte no UTF-8 text holds.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in [&entity.provider, &entity.kind, &entity.id] {
        for byte in part.bytes().chain([0xff]) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    Key(hash & ID_MASK)
}

/// A subject's kind as its address names it: the kind of the address's
/// last segment (`project:p/convoy:c` is a convoy), as flotilla's facet
/// addresses spell it (wheelhouse#963), else the kind it was published as.
pub fn subject_kind(entity: &EntityRef) -> &str {
    let last = entity.id.rsplit('/').next().unwrap_or_default();
    match last.split_once(':') {
        Some((kind, _)) if !kind.is_empty() && kind.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') => kind,
        _ => &entity.kind,
    }
}

/// What the store keeps for the source as its entity records change: the
/// description, a journal of the ids changed, the entity behind each id
/// present (for verbs), and how many subjects of each kind there are.
#[derive(Debug)]
pub(crate) struct SubjectIndex {
    description: Description,
    journal: Journal,
    entities: FastHashMap<ItemId, EntityRef>,
    kinds: BTreeMap<String, usize>,
}

impl Default for SubjectIndex {
    fn default() -> Self {
        let fields = (FIELDS.iter().enumerate()).map(|(i, (name, attribute))| ItemField::new(Key(i as u64), *name, *attribute)).collect();
        SubjectIndex {
            description: Description {
                fields,
                kinds: Vec::new(),
                kind: Some(FIELD_KIND),
                relations: vec![RelationField { field: FIELD_PARENT, relation: Some(Relation::Parent), resource: None }],
            },
            journal: Journal::default(),
            entities: FastHashMap::default(),
            kinds: BTreeMap::new(),
        }
    }
}

impl SubjectIndex {
    /// `entity`'s record changed, and now is (or is not) `present`.
    pub(crate) fn changed(&mut self, entity: &EntityRef, present: bool) {
        let id = subject_id(entity);
        self.journal.changed(id);
        let kind = subject_kind(entity);
        let relist = match (present, self.entities.contains_key(&id)) {
            (true, false) => {
                self.entities.insert(id, entity.clone());
                let count = self.kinds.entry(kind.to_owned()).or_default();
                *count += 1;
                *count == 1
            }
            (false, true) => {
                self.entities.remove(&id);
                let gone = self.kinds.get_mut(kind).is_some_and(|count| {
                    *count -= 1;
                    *count == 0
                });
                if gone {
                    self.kinds.remove(kind);
                }
                gone
            }
            _ => false,
        };
        if relist {
            self.description.kinds = self.kinds.keys().cloned().collect();
        }
    }
}

/// One subject as the engine reads it: its entity and its record's facts,
/// borrowed from the store.
#[derive(Clone, Copy)]
pub struct SubjectRead<'a> {
    id: ItemId,
    entity: &'a EntityRef,
    facts: &'a ResolvedFacts,
}

fn texts(value: Option<&MetadataValue>) -> Vec<Value> {
    match value {
        Some(MetadataValue::Text(text)) if !text.is_empty() => vec![Value::Text(text.to_string())],
        Some(MetadataValue::StringList(list)) => list.iter().filter(|t| !t.is_empty()).map(|t| Value::Text(t.clone())).collect(),
        Some(MetadataValue::Integer(n)) => vec![Value::Text(n.to_string())],
        Some(MetadataValue::Bool(b)) => vec![Value::Text(b.to_string())],
        _ => Vec::new(),
    }
}

impl<'a> SubjectRead<'a> {
    fn value(&self, key: &str) -> Option<&'a MetadataValue> {
        self.facts.get(key).map(|entry| &entry.value)
    }

    fn parent(&self) -> Option<&'a EntityRef> {
        match self.value(KEY_SUBJECT_PARENT)? {
            MetadataValue::EntityRefs(refs) => refs.first(),
            _ => None,
        }
    }
}

impl ItemRead for SubjectRead<'_> {
    fn id(&self) -> ItemId {
        self.id
    }

    fn values(&self, field: usize) -> Cow<'_, [Value]> {
        let one = |text: &str| Cow::Owned(vec![Value::Text(text.to_owned())]);
        match Key(field as u64) {
            FIELD_KIND => one(subject_kind(self.entity)),
            FIELD_PROVIDER => one(&self.entity.provider),
            FIELD_ADDRESS => one(&self.entity.id),
            FIELD_LABEL => match self.value(KEY_DISPLAY_LABEL) {
                Some(MetadataValue::Text(label)) if !label.is_empty() => one(label),
                _ => one(&self.entity.id),
            },
            FIELD_STATE => Cow::Owned(texts(self.value(KEY_SUBJECT_STATE))),
            FIELD_BADGES => Cow::Owned(texts(self.value(KEY_BADGES))),
            FIELD_NUMBER => Cow::Owned(self.scalar(field).map(|_| texts(self.value(KEY_SUBJECT_NUMBER))).unwrap_or_default()),
            FIELD_PARENT => Cow::Owned(self.parent().map(|parent| vec![Value::Text(parent.id.clone())]).unwrap_or_default()),
            _ => Cow::Borrowed(&[]),
        }
    }

    fn scalar(&self, field: usize) -> Option<Scalar> {
        if Key(field as u64) != FIELD_NUMBER {
            return None;
        }
        match self.value(KEY_SUBJECT_NUMBER)? {
            MetadataValue::Integer(n) => Some(Scalar::Number(*n as f64)),
            MetadataValue::Text(text) => text.trim().parse::<f64>().ok().filter(|n| n.is_finite()).map(Scalar::Number),
            _ => None,
        }
    }

    fn related(&self, relation: usize) -> Option<ItemId> {
        (relation == 0).then(|| self.parent().map(subject_id)).flatten()
    }
}

/// The workspace subjects as an Item Source: every entity record in the
/// metadata store, read where it is held.
#[derive(Clone, Copy)]
pub struct SubjectSource<'a> {
    store: &'a MetadataStore,
}

impl<'a> SubjectSource<'a> {
    pub(crate) fn new(store: &'a MetadataStore) -> Self {
        SubjectSource { store }
    }

    fn index(&self) -> &'a SubjectIndex {
        self.store.subjects()
    }

    /// Every subject, in ascending id order.
    pub fn reads(&self) -> Vec<SubjectRead<'a>> {
        let mut reads: Vec<SubjectRead<'a>> =
            (self.store.entity_records()).map(|(entity, facts)| SubjectRead { id: subject_id(entity), entity, facts }).collect();
        reads.sort_unstable_by_key(|read| read.id);
        reads
    }

    /// The subject with id `id`, if there is one.
    pub fn read(&self, id: ItemId) -> Option<SubjectRead<'a>> {
        let entity = self.index().entities.get(&id)?;
        let facts = self.store.entity_record(entity)?;
        Some(SubjectRead { id, entity, facts })
    }

    /// The entity behind `id`, if it is a subject's.
    pub fn entity(&self, id: ItemId) -> Option<&'a EntityRef> {
        self.index().entities.get(&id)
    }

    /// How many subjects there are.
    pub fn len(&self) -> usize {
        self.index().entities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The deltas since `since`, kept to those for which `keep` says
    /// whether the item is in: one that is not is removed.
    fn deltas_where(&self, since: Version, out: &mut Vec<Delta>, keep: impl Fn(&SubjectRead<'_>) -> bool) -> Option<Version> {
        out.clear();
        let index = self.index();
        // Nothing changed: no ids to read, and nothing allocated.
        if since == index.journal.version() {
            return Some(since);
        }
        let description = &index.description;
        for id in index.journal.since(since)? {
            out.push(match self.read(id).filter(|read| keep(read)) {
                Some(read) => Delta::Upsert(Item::read(&read, description)),
                None => Delta::Remove(id),
            });
        }
        Some(index.journal.version())
    }
}

impl ItemSource for SubjectSource<'_> {
    fn description(&self) -> &Description {
        &self.index().description
    }

    fn version(&self) -> Version {
        self.index().journal.version()
    }

    fn snapshot(&self, out: &mut Vec<Item>) -> Version {
        out.clear();
        let description = self.description();
        out.extend(self.reads().iter().map(|read| Item::read(read, description)));
        self.version()
    }

    fn deltas(&self, since: Version, out: &mut Vec<Delta>) -> Option<Version> {
        self.deltas_where(since, out, |_| true)
    }

    fn query(&self, query: &Query) -> Response {
        answer(self.description(), &self.reads(), query)
    }
}

/// A narrowed source: a predicate (conditions, ANDed, as a Structure's
/// slicers) and a subscription (the version its holder has caught up to)
/// over the subjects in the store, holding no items of its own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Narrowed {
    pub conditions: Vec<Condition>,
    since: Option<Version>,
}

/// What a narrowed source's [`Narrowed::poll`] brings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Polled {
    /// The deltas since the last poll, none if nothing changed.
    Deltas,
    /// Its holder takes a snapshot: the first poll, or the journal no
    /// longer reached back.
    Snapshot,
}

impl Narrowed {
    pub fn new(conditions: Vec<Condition>) -> Self {
        Narrowed { conditions, since: None }
    }

    /// A narrowed source to the subjects of kind `kind`.
    pub fn kind(kind: &str) -> Self {
        Narrowed::new(vec![Condition::one_of(FIELD_KIND, vec![Value::Text(kind.to_owned())])])
    }

    /// It as an Item Source over `subjects`.
    pub fn over<'s>(&'s self, subjects: SubjectSource<'s>) -> NarrowedSource<'s> {
        NarrowedSource { subjects, conditions: &self.conditions }
    }

    /// The changes since the last poll into `out`: its deltas, or with
    /// [`Polled::Snapshot`] every item it holds now.
    pub fn poll(&mut self, subjects: SubjectSource<'_>, deltas: &mut Vec<Delta>, snapshot: &mut Vec<Item>) -> Polled {
        let source = NarrowedSource { subjects, conditions: &self.conditions };
        if let Some(since) = self.since {
            if let Some(now) = source.deltas(since, deltas) {
                self.since = Some(now);
                return Polled::Deltas;
            }
        }
        deltas.clear();
        self.since = Some(source.snapshot(snapshot));
        Polled::Snapshot
    }
}

/// A [`Narrowed`] source as an Item Source over the subjects.
#[derive(Clone, Copy)]
pub struct NarrowedSource<'a> {
    subjects: SubjectSource<'a>,
    conditions: &'a [Condition],
}

impl NarrowedSource<'_> {
    fn kept<'r>(&self, reads: Vec<SubjectRead<'r>>) -> Vec<SubjectRead<'r>> {
        let predicate = Predicate::new(self.description(), self.conditions);
        reads.into_iter().filter(|read| predicate.keeps(read)).collect()
    }
}

impl ItemSource for NarrowedSource<'_> {
    fn description(&self) -> &Description {
        self.subjects.description()
    }

    fn version(&self) -> Version {
        self.subjects.version()
    }

    fn snapshot(&self, out: &mut Vec<Item>) -> Version {
        out.clear();
        let description = self.description();
        out.extend(self.kept(self.subjects.reads()).iter().map(|read| Item::read(read, description)));
        self.version()
    }

    fn deltas(&self, since: Version, out: &mut Vec<Delta>) -> Option<Version> {
        // Reading the conditions allocates: an idle frame doesn't.
        if since == self.version() {
            out.clear();
            return Some(since);
        }
        let predicate = Predicate::new(self.description(), self.conditions);
        self.subjects.deltas_where(since, out, |read| predicate.keeps(read))
    }

    fn query(&self, query: &Query) -> Response {
        answer(self.description(), &self.kept(self.subjects.reads()), query)
    }
}

/// A subject's verbs: the workspace actions on a subject, each the intent it
/// has always been.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SubjectVerb {
    /// [`Intent::Activate`]: open its workspace, or focus it.
    Activate,
    /// [`Intent::CopySubjectUrl`].
    CopyUrl,
    /// [`Intent::DismissConvoy`], for a failed convoy.
    DismissConvoy,
    /// [`Intent::RemoveEnded`], for one that has ended.
    RemoveEnded,
}

impl SubjectVerb {
    pub const ALL: [SubjectVerb; 4] = [SubjectVerb::Activate, SubjectVerb::CopyUrl, SubjectVerb::DismissConvoy, SubjectVerb::RemoveEnded];

    /// Its name: the intent's.
    pub fn name(self) -> &'static str {
        self.intent(EntityRef::local("", "")).name()
    }

    /// It as one of a subject's Item Actions: none for activate, which is
    /// the subject's Open. Dismiss is a pill on the row; the others wait in
    /// its `⋯`.
    pub fn source_verb(self) -> Option<SourceVerb<SubjectVerb>> {
        let (label, role) = match self {
            SubjectVerb::Activate => return None,
            SubjectVerb::CopyUrl => ("Copy URL", Role::Secondary),
            SubjectVerb::DismissConvoy => ("Dismiss", Role::Inline),
            SubjectVerb::RemoveEnded => ("Remove", Role::Secondary),
        };
        Some(SourceVerb { verb: self, label: Cow::Borrowed(label), role })
    }

    /// The intent it sends for `entity`.
    pub fn intent(self, entity: EntityRef) -> Intent {
        match self {
            SubjectVerb::Activate => Intent::Activate { entity },
            SubjectVerb::CopyUrl => Intent::CopySubjectUrl { entity },
            SubjectVerb::DismissConvoy => Intent::DismissConvoy { entity },
            SubjectVerb::RemoveEnded => Intent::RemoveEnded { entity },
        }
    }
}

impl Sidebar {
    /// The workspace subjects, as an Item Source.
    pub fn subjects(&self) -> SubjectSource<'_> {
        SubjectSource::new(self.controller_state().metadata_store())
    }

    /// The verbs subject `id` offers now: activate always, and each other
    /// where the core would act on it.
    pub fn subject_verbs(&self, id: ItemId) -> Vec<SubjectVerb> {
        let Some(entity) = self.subjects().entity(id) else {
            return Vec::new();
        };
        (SubjectVerb::ALL.into_iter()).filter(|verb| self.offers(entity, *verb)).collect()
    }

    /// Subject `id`'s Item Actions: its kind's, then the verbs it offers
    /// now. Built when asked, as a menu opens or a row is activated.
    pub fn subject_actions(&self, id: ItemId) -> Option<ItemActions<SubjectVerb>> {
        let entity = self.subjects().entity(id)?;
        Some(self.entity_actions(entity))
    }

    /// `entity`'s Item Actions, as [`Sidebar::subject_actions`] gives them.
    pub fn entity_actions(&self, entity: &EntityRef) -> ItemActions<SubjectVerb> {
        let verbs = (SubjectVerb::ALL.into_iter()).filter(|verb| self.offers(entity, *verb)).filter_map(SubjectVerb::source_verb);
        item_actions(subject_kind(entity), verbs)
    }

    fn offers(&self, entity: &EntityRef, verb: SubjectVerb) -> bool {
        match verb {
            SubjectVerb::Activate => true,
            SubjectVerb::RemoveEnded => self.removable_ended(entity),
            SubjectVerb::CopyUrl => self.subject_url(entity).is_some(),
            SubjectVerb::DismissConvoy => self.convoy_dismissal(entity).is_some(),
        }
    }

    /// The intent Item Action `action` sends for `entity`.
    pub fn item_intent(action: &ItemAction<SubjectVerb>, entity: EntityRef) -> Intent {
        match action {
            ItemAction::Open(Opening::Best) => Intent::Activate { entity },
            ItemAction::Open(Opening::OwnWorkspace) => Intent::OpenOwnWorkspace { entity },
            ItemAction::Open(Opening::InSplit) => Intent::OpenInSplit { entity },
            ItemAction::Verb(verb) => verb.intent(entity),
        }
    }

    /// The intent Item Action `action` sends from the sidebar row at `key`
    /// presenting `entity`: opening it in its best workspace goes through
    /// the row, which may already show it live.
    pub fn placement_intent(key: &PlacementKey, action: &ItemAction<SubjectVerb>, entity: &EntityRef) -> Intent {
        match action {
            ItemAction::Open(Opening::Best) => Intent::ActivatePlacement { key: key.clone() },
            _ => Sidebar::item_intent(action, entity.clone()),
        }
    }

    /// Run `verb` on subject `id`: its intent, applied as any other.
    pub fn invoke_subject_verb(&mut self, id: ItemId, verb: SubjectVerb) -> IntentReceipt {
        match self.subjects().entity(id) {
            Some(entity) => self.apply_intent(verb.intent(entity.clone())),
            None => IntentReceipt::Refused { reason: format!("no subject {}", id.0) },
        }
    }
}

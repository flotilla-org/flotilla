//! The Item Source: the shared Presentation model's data side. A source
//! describes its items (fields, kinds and Relations), gives them as a
//! snapshot followed by deltas keyed by stable id, and answers grouped
//! queries over a Structure.
//!
//! Every type here is plain data, so a Presentation that holds a Structure
//! or a [`Query`] can be saved, sent or built by an agent. A source in
//! memory answers its queries with the shared engine ([`answer`]);
//! a remote one forwards them.

use std::borrow::Cow;
use std::ops::Range;

use binnacle_core::{AggregateValue, Condition, Key, Scalar, SortColumn, SortDirection, Value};

pub use crate::engine::{GroupWalk, Predicate, answer, membership};
pub use crate::memory::Figure;
pub use crate::store::{ItemStore, JOURNAL, Journal};

/// An item's stable id: it never changes while the item lives, so view
/// state (selection, scroll, a nested Presentation's camera) is keyed by
/// it. A source with ids of its own maps them to these through a
/// `KeyInterner`.
pub type ItemId = Key;

/// What kind of attribute a field holds, which says what a level can take
/// it as: a grouping level takes one categorical attribute; continuous
/// ones go to channels such as a scatter's x, y and size. Bucketing and
/// projection, which would translate between the two, are left for later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Attribute {
    /// A value from a set: text, a category, a bool, an id.
    Categorical,
    /// A number or a date.
    Continuous,
}

/// One field of an Item Source's description.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ItemField {
    pub key: Key,
    pub name: String,
    pub attribute: Attribute,
}

impl ItemField {
    pub fn new(key: Key, name: impl Into<String>, attribute: Attribute) -> Self {
        ItemField {
            key,
            name: name.into(),
            attribute,
        }
    }
}

/// What the item a Relation refers to is to the item that holds it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Relation {
    /// The item it refers to is this item's parent, in the tree a surface
    /// shows (an agent session's convoy, a convoy's project).
    Parent,
    /// This item is a way to open the item it refers to (a terminal launch
    /// opens its agent session).
    FacetOf,
    /// A relation this crate does not know, by its name.
    Other(String),
}

impl Relation {
    pub fn from_name(name: &str) -> Relation {
        match name {
            "parent" => Relation::Parent,
            "facet-of" => Relation::FacetOf,
            other => Relation::Other(other.to_owned()),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Relation::Parent => "parent",
            Relation::FacetOf => "facet-of",
            Relation::Other(name) => name,
        }
    }
}

/// A field whose values refer to other items: a Relation, or with no
/// `relation` a plain reference column. `resource` names the source the
/// items referred to are in, `None` for this one; only a Relation within
/// the source can build a tree.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RelationField {
    pub field: Key,
    pub relation: Option<Relation>,
    pub resource: Option<String>,
}

impl RelationField {
    /// Whether it is a plain reference column, naming no Relation.
    pub fn is_reference(&self) -> bool {
        self.relation.is_none()
    }
}

/// What an Item Source says about its items: their fields, the kinds of
/// item it holds and the field naming each item's kind (the Structure
/// filters on it, `kind = agent`), and the fields that relate items.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Description {
    pub fields: Vec<ItemField>,
    pub kinds: Vec<String>,
    pub kind: Option<Key>,
    pub relations: Vec<RelationField>,
}

impl Description {
    /// The index of field `key` in [`Description::fields`].
    pub fn field_at(&self, key: Key) -> Option<usize> {
        self.fields.iter().position(|f| f.key == key)
    }

    /// The index in [`Description::relations`] of the relation held in
    /// field `key`.
    pub fn relation_at(&self, key: Key) -> Option<usize> {
        self.relations.iter().position(|r| r.field == key)
    }

    /// The first relation field marked `relation`.
    pub fn relation(&self, relation: &Relation) -> Option<&RelationField> {
        (self.relations.iter()).find(|r| r.relation.as_ref() == Some(relation))
    }

    /// The field relating each item to its parent, if the source has one.
    pub fn parent(&self) -> Option<&RelationField> {
        self.relation(&Relation::Parent)
    }
}

/// How the engine reads one item, so a source holding its items in its own
/// store answers queries without copying them into [`Item`]s. Fields and
/// relations are named by their index in the [`Description`].
pub trait ItemRead {
    fn id(&self) -> ItemId;
    /// Its values in field `field`: none, one, or several. A blank is no
    /// value and is never listed.
    fn values(&self, field: usize) -> Cow<'_, [Value]>;
    /// Its number or date in field `field`, which aggregates and
    /// comparisons read.
    fn scalar(&self, field: usize) -> Option<Scalar>;
    /// The item relation `relation` refers it to, if any.
    fn related(&self, relation: usize) -> Option<ItemId>;
}

impl<T: ItemRead + ?Sized> ItemRead for &T {
    fn id(&self) -> ItemId {
        (**self).id()
    }

    fn values(&self, field: usize) -> Cow<'_, [Value]> {
        (**self).values(field)
    }

    fn scalar(&self, field: usize) -> Option<Scalar> {
        (**self).scalar(field)
    }

    fn related(&self, relation: usize) -> Option<ItemId> {
        (**self).related(relation)
    }
}

/// An item as a snapshot or a delta carries it: its id, then per field of
/// the description its values and its scalar, and per relation the item it
/// refers to.
#[derive(Clone, Debug)]
pub struct Item {
    pub id: ItemId,
    pub values: Vec<Vec<Value>>,
    pub scalars: Vec<Option<Scalar>>,
    pub related: Vec<Option<ItemId>>,
}

impl Item {
    /// An item with no values, for a description of `fields` fields and
    /// `relations` relations.
    pub fn new(id: ItemId, fields: usize, relations: usize) -> Self {
        Item {
            id,
            values: vec![Vec::new(); fields],
            scalars: vec![None; fields],
            related: vec![None; relations],
        }
    }

    /// The item `read` reads, copied out.
    pub fn read(read: &impl ItemRead, description: &Description) -> Self {
        let fields = description.fields.len();
        Item {
            id: read.id(),
            values: (0..fields).map(|f| read.values(f).into_owned()).collect(),
            scalars: (0..fields).map(|f| read.scalar(f)).collect(),
            related: (0..description.relations.len())
                .map(|r| read.related(r))
                .collect(),
        }
    }

    /// With `values` in field `field`, blanks dropped.
    pub fn with_values(mut self, field: usize, values: impl IntoIterator<Item = Value>) -> Self {
        self.values[field] = (values.into_iter())
            .filter(|v| *v != Value::Blank)
            .collect();
        self
    }

    /// With the scalar `scalar` in field `field`.
    pub fn with_scalar(mut self, field: usize, scalar: Option<Scalar>) -> Self {
        self.scalars[field] = scalar;
        self
    }

    /// Referred by relation `relation` to `to`.
    pub fn with_related(mut self, relation: usize, to: Option<ItemId>) -> Self {
        self.related[relation] = to;
        self
    }
}

fn same_scalar(a: &Option<Scalar>, b: &Option<Scalar>) -> bool {
    match (a, b) {
        (Some(Scalar::Number(a)), Some(Scalar::Number(b))) => a.to_bits() == b.to_bits(),
        (Some(Scalar::Date(a)), Some(Scalar::Date(b))) => a == b,
        (None, None) => true,
        _ => false,
    }
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.values == other.values
            && self.related == other.related
            && self.scalars.len() == other.scalars.len()
            && (self.scalars.iter().zip(&other.scalars)).all(|(a, b)| same_scalar(a, b))
    }
}

impl ItemRead for Item {
    fn id(&self) -> ItemId {
        self.id
    }

    fn values(&self, field: usize) -> Cow<'_, [Value]> {
        Cow::Borrowed(self.values.get(field).map_or(&[][..], Vec::as_slice))
    }

    fn scalar(&self, field: usize) -> Option<Scalar> {
        self.scalars.get(field).copied().flatten()
    }

    fn related(&self, relation: usize) -> Option<ItemId> {
        self.related.get(relation).copied().flatten()
    }
}

/// Where an Item Source's data is: each change moves it on. A snapshot is
/// taken at a version, and the deltas since it bring a copy to a later one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Version(pub u64);

/// One change to an Item Source's items.
#[derive(Clone, Debug, PartialEq)]
pub enum Delta {
    /// The item is new, or replaces the one with its id.
    Upsert(Item),
    /// The item with this id is gone.
    Remove(ItemId),
}

/// `deltas` applied to `items`, a snapshot in ascending id order: it stays
/// in that order, so a snapshot plus the deltas since equals a fresh
/// snapshot.
pub fn apply(items: &mut Vec<Item>, deltas: &[Delta]) {
    for delta in deltas {
        match delta {
            Delta::Upsert(item) => match items.binary_search_by_key(&item.id, |i| i.id) {
                Ok(at) => items[at] = item.clone(),
                Err(at) => items.insert(at, item.clone()),
            },
            Delta::Remove(id) => {
                if let Ok(at) = items.binary_search_by_key(id, |i| i.id) {
                    items.remove(at);
                }
            }
        }
    }
}

/// What a by-field level does with an item holding several values there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Several {
    /// The item is in the group of each of its values (a copy in each).
    #[default]
    Each,
    /// The item is in one group of items with several values.
    Mixed,
    /// The item is in the group of its first value only.
    First,
}

/// What a level does with an item holding no value there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Missing {
    /// The item is in the overflow group (N/A), sorted last.
    #[default]
    Overflow,
    /// The item is in no group; the level's response counts it as hidden.
    Hide,
}

/// One level of a Structure: what it groups its items by.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GroupBy {
    /// The item's values in a categorical field (`Grouping.row_levels`).
    Field {
        field: Key,
        several: Several,
        missing: Missing,
    },
    /// A categorical field with an explicit ascending key order. Listed
    /// values precede unlisted values, which keep their ordinary key order.
    /// The earliest listed value wins for Several::First regardless of
    /// display direction. With none listed the source's first value wins.
    /// Duplicate ranks use the first occurrence. Group keys stay unchanged.
    OrderedField {
        field: Key,
        several: Several,
        missing: Missing,
        order: std::sync::Arc<[Value]>,
    },
    /// The item the relation held in field `relation` refers it to: its
    /// parent, under a Parent relation. Each item has one, so there is no
    /// policy for several. Consecutive levels on the same relation follow
    /// it up a tree: the innermost groups by the item's parent, the one
    /// outside it by the parent's parent, and so on; an item whose chain
    /// stops short has none there.
    Relation { relation: Key, missing: Missing },
    /// The item's ancestor `depth` steps below the root of its chain along
    /// the relation held in `relation`: 0 for the root. The chain is the
    /// item, its parent, the parent's parent and so on, ending at an item
    /// with none, at an id no item has (which is then the root), or before
    /// the first repeat. The item is its own ancestor at its own depth; an
    /// item whose chain is shorter than `depth + 1` has none here. Unlike
    /// [`GroupBy::Relation`], it counts from the top, so items at mixed
    /// depths group by the same level of their trees.
    Ancestor {
        relation: Key,
        depth: usize,
        missing: Missing,
    },
    /// The groups of the first of `alternatives` that puts the item in a
    /// group, each read as if its `missing` were [`Missing::Hide`] (and as
    /// a single level: a relation alternative is the parent); `missing`
    /// applies when none does. A local grouping, if the item has one, else
    /// its tree, say.
    FirstOf {
        alternatives: Vec<GroupBy>,
        missing: Missing,
    },
}

impl GroupBy {
    /// A level on `field` with the default policies (`each`, `overflow`).
    pub fn field(field: Key) -> Self {
        GroupBy::Field {
            field,
            several: Several::default(),
            missing: Missing::default(),
        }
    }

    /// A level on the relation held in `relation`, with no parent going to
    /// overflow.
    pub fn relation(relation: Key) -> Self {
        GroupBy::Relation {
            relation,
            missing: Missing::default(),
        }
    }

    /// A level on the ancestor `depth` below the root along `relation`,
    /// with none going to overflow.
    pub fn ancestor(relation: Key, depth: usize) -> Self {
        GroupBy::Ancestor {
            relation,
            depth,
            missing: Missing::default(),
        }
    }
}

/// What sibling groups are ordered by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OrderBy {
    /// Their key: a value's text, or an item's id.
    #[default]
    Key,
    /// Their count.
    Count,
    /// Their figure for the Structure's value at this index.
    Value(usize),
}

/// The order of sibling groups at every level. Ties fall back to the key,
/// ascending; the mixed group and then the overflow group always come
/// last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GroupOrder {
    pub by: OrderBy,
    pub direction: SortDirection,
}

impl Default for GroupOrder {
    fn default() -> Self {
        GroupOrder {
            by: OrderBy::Key,
            direction: SortDirection::Ascending,
        }
    }
}

/// The logical structure of a Presentation over an Item Source: which items
/// (the slicers, each ANDed; a kind filter is one), how they group (the
/// levels, outermost first), the figures each group carries (the values),
/// and their order (the groups', and the items' within the last level).
/// How things look is never here.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Structure {
    pub slicers: Vec<Condition>,
    pub levels: Vec<GroupBy>,
    pub values: Vec<AggregateValue>,
    pub order: GroupOrder,
    /// The members' order: by each column's field (a number or date by its
    /// scalar, else by its first value's text; none lowest), then by id.
    pub sort: Vec<SortColumn>,
}

/// One group's key at its level.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GroupKey {
    /// A by-field level's value.
    Value(Value),
    /// A by-relation level's item: the parent.
    Item(ItemId),
    /// The items with several values at a `mixed` level.
    Mixed,
    /// The items with no value at an `overflow` level (N/A).
    Overflow,
}

/// One item's placements in the applied Structure, independent of paging or
/// expansion. See [`membership`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Membership {
    /// None if absent or sliced out. Otherwise each level lists its distinct
    /// keys, in source order. An empty level hides the item from there down.
    /// Keeping levels separate avoids expanding a product of copies.
    pub levels: Option<Vec<Vec<GroupKey>>>,
    /// The same diagnostics as a root [`answer`].
    pub not_applied: Vec<NotApplied>,
}

impl Membership {
    /// Whether this item belongs under a group's [`Query::within`] in the
    /// same Structure and snapshot. An empty path tests the root.
    pub fn contains(&self, within: &[GroupKey]) -> bool {
        self.levels.as_ref().is_some_and(|levels| {
            within.len() <= levels.len()
                && within
                    .iter()
                    .zip(levels)
                    .all(|(key, keys)| keys.contains(key))
        })
    }
}

/// How many groups or members a link asks for at first.
pub const PAGE: u64 = 100;

/// A grouped query: a Structure, the groups it is narrowed to (one key per
/// level from the outermost: `within` empty asks for the top level), and
/// the range of the answer's groups or members wanted.
///
/// Narrowed to fewer keys than it has levels, it is answered with the
/// groups of the next level; narrowed through every level, with a page of
/// that group's members. Each group answered carries its own narrowed
/// query, so a client follows links and never builds one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Query {
    pub structure: Structure,
    pub within: Vec<GroupKey>,
    pub range: Range<u64>,
}

impl Query {
    /// The top level of `structure`, its first page.
    pub fn new(structure: Structure) -> Self {
        Query {
            structure,
            within: Vec::new(),
            range: 0..PAGE,
        }
    }

    /// The same query for another page.
    pub fn page(mut self, range: Range<u64>) -> Self {
        self.range = range;
        self
    }

    /// The query narrowed to the group `key` of its next level.
    pub fn narrowed(&self, key: GroupKey) -> Self {
        let mut within = self.within.clone();
        within.push(key);
        Query {
            structure: self.structure.clone(),
            within,
            range: 0..PAGE,
        }
    }
}

/// One group in a grouped response.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub key: GroupKey,
    /// The items in it, each once.
    pub count: u64,
    /// Its figures, one per value of the Structure, each over its items.
    pub aggregates: Vec<Figure>,
    /// Its narrowed source: the query for its members, or with more levels
    /// below, its child groups. Members open lazily and page on their own.
    pub members: Query,
}

/// The groups of one level under a narrowing.
#[derive(Clone, Debug, PartialEq)]
pub struct Groups {
    /// The distinct items under the narrowing: the parent's total.
    pub count: u64,
    /// Of those, the items no group holds (a `hide` level's, with no
    /// value).
    pub hidden: u64,
    /// Of those, the items in more than one group (`each` copies). Group
    /// counts include copies, so they may sum past `count`.
    pub copies: u64,
    /// The parent's figures, over its distinct items.
    pub aggregates: Vec<Figure>,
    /// How many groups there are in all.
    pub total: u64,
    /// Where `groups` starts among them.
    pub start: u64,
    pub groups: Vec<Group>,
}

/// A page of one group's members.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Members {
    /// How many members the group has.
    pub total: u64,
    pub start: u64,
    pub ids: Vec<ItemId>,
}

/// What a grouped query is answered with.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Groups(Groups),
    Members(Members),
}

/// A part of a query the source left out, and answered without.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NotApplied {
    /// A level naming a field or relation the source lacks, or a by-field
    /// level on a continuous field. The levels after it move up, and the
    /// query's `within` and every link answered name the levels applied.
    Level(usize),
    /// A slicer on a field the source lacks, or of a kind it cannot read
    /// (a Native condition).
    Slicer(usize),
    /// A value over a field the source lacks.
    Value(usize),
    /// A sort column on a field the source lacks.
    Sort(usize),
    /// A narrowing past the last level: answered with no members.
    Within,
}

/// A grouped query's answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    pub body: Body,
    pub not_applied: Vec<NotApplied>,
}

/// An Item Source: a described set of items, given as a snapshot followed
/// by deltas, which answers grouped queries. A server table and a local
/// source (Wheelhouse's workspace subjects) implement it alike; one holding
/// its items in memory answers queries with [`answer`].
pub trait ItemSource {
    fn description(&self) -> &Description;

    /// Where its data is now.
    fn version(&self) -> Version;

    /// Every item into `out` (cleared first), in ascending id order, and
    /// the version they are at.
    fn snapshot(&self, out: &mut Vec<Item>) -> Version;

    /// The deltas from version `since` to now into `out` (cleared first),
    /// and the version they reach; `None` when the source no longer has
    /// them, and the client takes a snapshot again. Applied to the snapshot
    /// at `since` with [`apply`], they give the snapshot now.
    fn deltas(&self, since: Version, out: &mut Vec<Delta>) -> Option<Version>;

    /// The answer to `query` over the items now.
    fn query(&self, query: &Query) -> Response;
}

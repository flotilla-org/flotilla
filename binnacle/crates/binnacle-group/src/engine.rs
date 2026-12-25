//! The shared in-memory grouping and aggregate engine: it answers a grouped
//! [`Query`] over items held in memory, read through [`ItemRead`]. Every
//! in-memory Item Source answers with it: [`crate::items::ItemStore`], a
//! [`crate::GroupedMemory`] table ([`crate::GroupedMemory::query`]), and a
//! host's own store (Wheelhouse's workspace subjects), which implements
//! [`ItemRead`] over its items and calls [`answer`].
//!
//! Its figures are the In-Memory Table Source's own: the same aggregate
//! arithmetic answers a grouped table's cells.

use std::cmp::Ordering;
use std::collections::HashMap;

use binnacle_core::{
    AggregateValue, Condition, ConditionKind, Key, Scalar, SortColumn, SortDirection, Value,
};
use binnacle_memory::{TextMatcher, compare_f64};

use crate::items::Attribute;
use crate::items::{
    Body, Description, Group, GroupBy, GroupKey, GroupOrder, Groups, ItemId, ItemRead, Members,
    Membership, Missing, NotApplied, OrderBy, Query, Response, Several, Structure,
};
use crate::memory::{Figure, Read, figure};

/// A level as the engine reads it.
enum Level {
    Field {
        field: usize,
        ranks: HashMap<Value, usize>,
        several: Several,
        missing: Missing,
    },
    /// `hops` steps up relation `relation`: 1 for the item's own parent.
    Relation {
        relation: usize,
        hops: usize,
        missing: Missing,
    },
    /// The ancestor `depth` below the root along relation `relation`.
    Ancestor {
        relation: usize,
        depth: usize,
        missing: Missing,
    },
    /// The first alternative's groups, each read with `Missing::Hide`.
    FirstOf {
        alternatives: Vec<Level>,
        missing: Missing,
    },
}

impl Level {
    fn rank(&self, key: &GroupKey) -> usize {
        match (self, key) {
            (Level::Field { ranks, .. }, GroupKey::Value(value)) => {
                ranks.get(value).copied().unwrap_or(usize::MAX)
            }
            _ => usize::MAX,
        }
    }

    /// Whether reading it walks relations past an item's own parent.
    fn walks(&self) -> bool {
        match self {
            Level::Field { .. } => false,
            Level::Relation { hops, .. } => *hops > 1,
            Level::Ancestor { .. } => true,
            Level::FirstOf { alternatives, .. } => alternatives.iter().any(Level::walks),
        }
    }
}

/// `level` as the engine reads it, if `description` has what it names;
/// `missing` replaces its own when given (an alternative's).
fn read_level(
    description: &Description,
    level: &GroupBy,
    missing: Option<Missing>,
) -> Option<Level> {
    match level {
        GroupBy::Field {
            field,
            several,
            missing: own,
        }
        | GroupBy::OrderedField {
            field,
            several,
            missing: own,
            ..
        } => description
            .field_at(*field)
            .filter(|&f| description.fields[f].attribute == Attribute::Categorical)
            .map(|field| Level::Field {
                ranks: {
                    let mut ranks = HashMap::new();
                    if let GroupBy::OrderedField { order, .. } = level {
                        for (i, value) in order.iter().enumerate() {
                            ranks.entry(value.clone()).or_insert(i);
                        }
                    }
                    ranks
                },
                field,
                several: *several,
                missing: missing.unwrap_or(*own),
            }),
        GroupBy::Relation {
            relation,
            missing: own,
        } => description
            .relation_at(*relation)
            .map(|relation| Level::Relation {
                relation,
                hops: 1,
                missing: missing.unwrap_or(*own),
            }),
        GroupBy::Ancestor {
            relation,
            depth,
            missing: own,
        } => description
            .relation_at(*relation)
            .map(|relation| Level::Ancestor {
                relation,
                depth: *depth,
                missing: missing.unwrap_or(*own),
            }),
        GroupBy::FirstOf {
            alternatives,
            missing: own,
        } => {
            let read: Option<Vec<Level>> = (alternatives.iter())
                .map(|a| read_level(description, a, Some(Missing::Hide)))
                .collect();
            read.filter(|a| !a.is_empty())
                .map(|alternatives| Level::FirstOf {
                    alternatives,
                    missing: missing.unwrap_or(*own),
                })
        }
    }
}

/// A slicer as the engine reads it.
enum Slicer<'a> {
    OneOf(usize, &'a [Value], bool),
    Compare(usize, &'a binnacle_core::Comparison, bool),
    Text(usize, TextMatcher, bool),
}

/// The Structure's parts the source can apply, read against
/// `description`, and those it cannot.
struct Applied<'a> {
    structure: Structure,
    levels: Vec<Level>,
    slicers: Predicate<'a>,
    values: Vec<AggregateValue>,
    sort: Vec<(usize, SortDirection)>,
    not_applied: Vec<NotApplied>,
}

fn applied<'a>(description: &Description, structure: &'a Structure) -> Applied<'a> {
    let mut not_applied = Vec::new();
    let mut levels = Vec::new();
    let mut kept = Vec::new();
    for (i, level) in structure.levels.iter().enumerate() {
        let read = read_level(description, level, None);
        match read {
            Some(read) => {
                levels.push(read);
                kept.push(level.clone());
            }
            None => not_applied.push(NotApplied::Level(i)),
        }
    }
    // A run of levels on one relation follows it up the tree: each level's
    // hops count the levels of the run from it inward.
    for at in (0..levels.len()).rev() {
        let inner = match levels.get(at + 1) {
            Some(Level::Relation { relation, hops, .. }) => Some((*relation, *hops)),
            _ => None,
        };
        if let (Level::Relation { relation, hops, .. }, Some((r, h))) = (&mut levels[at], inner)
            && *relation == r
        {
            *hops = h + 1;
        }
    }
    let mut slicers = Vec::new();
    let mut kept_slicers = Vec::new();
    for (i, condition) in structure.slicers.iter().enumerate() {
        match slicer(description, condition) {
            Some(s) => {
                slicers.push(s);
                kept_slicers.push(condition.clone());
            }
            None => not_applied.push(NotApplied::Slicer(i)),
        }
    }
    let mut values = Vec::new();
    for (i, value) in structure.values.iter().enumerate() {
        match value.field {
            Some(f) if description.field_at(f).is_none() => {
                not_applied.push(NotApplied::Value(i));
            }
            _ => values.push(value.clone()),
        }
    }
    let mut sort = Vec::new();
    let mut kept_sort: Vec<SortColumn> = Vec::new();
    for (i, column) in structure.sort.iter().enumerate() {
        match description.field_at(column.key) {
            Some(f) => {
                sort.push((f, column.direction));
                kept_sort.push(*column);
            }
            None => not_applied.push(NotApplied::Sort(i)),
        }
    }
    let mut order = structure.order;
    if let OrderBy::Value(v) = order.by {
        // The index names the values applied.
        let skipped = (structure.values.iter().take(v))
            .filter(|value| {
                value
                    .field
                    .is_some_and(|f| description.field_at(f).is_none())
            })
            .count();
        let at_value = structure.values.get(v);
        order.by = match at_value {
            Some(value)
                if value
                    .field
                    .is_none_or(|f| description.field_at(f).is_some()) =>
            {
                OrderBy::Value(v - skipped)
            }
            _ => OrderBy::Key,
        };
    }
    Applied {
        structure: Structure {
            slicers: kept_slicers,
            levels: kept,
            values: values.clone(),
            order,
            sort: kept_sort,
        },
        levels,
        slicers: Predicate { slicers },
        values,
        sort,
        not_applied,
    }
}

fn slicer<'a>(description: &Description, condition: &'a Condition) -> Option<Slicer<'a>> {
    let field = description.field_at(condition.key)?;
    Some(match &condition.kind {
        ConditionKind::OneOf(values) => Slicer::OneOf(field, values, condition.not),
        ConditionKind::Compare(c) => Slicer::Compare(field, c, condition.not),
        ConditionKind::Text(query) => Slicer::Text(field, TextMatcher::new(query)?, condition.not),
        _ => return None,
    })
}

/// Whether `item` passes `slicer`: a OneOf keeps an item with any value it
/// lists, or with none if it lists a blank; a comparison reads the item's
/// scalar; a text query any of its values.
fn passes(slicer: &Slicer<'_>, item: &impl ItemRead) -> bool {
    let (kept, not) = match slicer {
        Slicer::OneOf(field, listed, not) => {
            let values = item.values(*field);
            let kept = match values.is_empty() {
                true => listed.contains(&Value::Blank),
                false => values.iter().any(|v| listed.contains(v)),
            };
            (kept, *not)
        }
        Slicer::Compare(field, comparison, not) => (comparison.passes(item.scalar(*field)), *not),
        Slicer::Text(field, matcher, not) => {
            let values = item.values(*field);
            let kept = values.iter().any(|v| match v {
                Value::Text(t) => matcher.is_match(t),
                Value::Blank => false,
            });
            (kept, *not)
        }
    };
    kept != not
}

/// Conditions read against a description and ANDed, as a Structure's
/// slicers are: the engine slices with one, and a narrowed source keeps the
/// items it passes. A condition it cannot read (on a field the description
/// lacks, or a Native one) is left out.
pub struct Predicate<'a> {
    slicers: Vec<Slicer<'a>>,
}

impl<'a> Predicate<'a> {
    pub fn new(description: &Description, conditions: &'a [Condition]) -> Self {
        Predicate {
            slicers: (conditions.iter())
                .filter_map(|c| slicer(description, c))
                .collect(),
        }
    }

    /// Whether `item` passes every condition applied.
    pub fn keeps(&self, item: &impl ItemRead) -> bool {
        self.slicers.iter().all(|s| passes(s, item))
    }
}

/// Reads items by id, for walking relations.
struct Items<'a, I> {
    items: &'a [I],
    by_id: HashMap<ItemId, usize>,
}

impl<'a, I: ItemRead> Items<'a, I> {
    fn new(items: &'a [I], levels: &[Level]) -> Self {
        let by_id = if levels.iter().any(Level::walks) {
            items
                .iter()
                .enumerate()
                .map(|(i, item)| (item.id(), i))
                .collect()
        } else {
            HashMap::new()
        };
        Self { items, by_id }
    }

    /// Narrowing checks one key. Under Each the presence of a nonblank
    /// value is sufficient, regardless of duplicates or category order.
    fn belongs(&self, i: usize, level: &Level, key: &GroupKey) -> bool {
        if let (
            Level::Field {
                field,
                several: Several::Each,
                ..
            },
            GroupKey::Value(value),
        ) = (level, key)
        {
            return *value != Value::Blank && self.items[i].values(*field).contains(value);
        }
        self.keys(i, level).contains(key)
    }

    /// The groups item `i` is in at `level`, each once.
    fn keys(&self, i: usize, level: &Level) -> Vec<GroupKey> {
        let item = &self.items[i];
        match *level {
            Level::Ancestor {
                relation,
                depth,
                missing,
            } => {
                let chain = self.chain(i, relation);
                match chain.len().checked_sub(depth + 1) {
                    Some(at) => vec![GroupKey::Item(chain[at])],
                    None => none(missing),
                }
            }
            Level::FirstOf {
                ref alternatives,
                missing,
            } => alternatives
                .iter()
                .map(|alternative| self.keys(i, alternative))
                .find(|keys| !keys.is_empty())
                .unwrap_or_else(|| none(missing)),
            Level::Field {
                field,
                ref ranks,
                several,
                missing,
            } => {
                let values = item.values(field);
                let mut distinct: Vec<&Value> = Vec::with_capacity(values.len());
                for v in values.iter().filter(|v| **v != Value::Blank) {
                    if !distinct.contains(&v) {
                        distinct.push(v);
                    }
                }
                match (distinct.len(), several) {
                    (0, _) => none(missing),
                    (1, _) => vec![GroupKey::Value(distinct[0].clone())],
                    (_, Several::First) => {
                        let first = distinct
                            .iter()
                            .copied()
                            .min_by_key(|v| ranks.get(*v).copied().unwrap_or(usize::MAX))
                            .unwrap();
                        vec![GroupKey::Value(first.clone())]
                    }
                    (_, Several::Mixed) => vec![GroupKey::Mixed],
                    (_, Several::Each) => distinct
                        .into_iter()
                        .map(|v| GroupKey::Value(v.clone()))
                        .collect(),
                }
            }
            Level::Relation {
                relation,
                hops,
                missing,
            } => {
                let mut to = item.related(relation);
                for _ in 1..hops {
                    to = to
                        .and_then(|id| self.by_id.get(&id))
                        .and_then(|&at| self.items[at].related(relation));
                }
                match to {
                    Some(id) => vec![GroupKey::Item(id)],
                    None => none(missing),
                }
            }
        }
    }
}

impl<I: ItemRead> Items<'_, I> {
    /// Item `i`'s chain along `relation`, from it to its root: it, its
    /// parent, and so on, ending at an item with none, at an id no item has,
    /// or before the first repeat.
    fn chain(&self, i: usize, relation: usize) -> Vec<ItemId> {
        let mut chain = vec![self.items[i].id()];
        let mut at = Some(i);
        while let Some(parent) = at.and_then(|at| self.items[at].related(relation)) {
            if chain.contains(&parent) {
                break;
            }
            chain.push(parent);
            at = self.by_id.get(&parent).copied();
        }
        chain
    }
}

fn none(missing: Missing) -> Vec<GroupKey> {
    match missing {
        Missing::Overflow => vec![GroupKey::Overflow],
        Missing::Hide => Vec::new(),
    }
}

/// Whether a key is one of the groups that always come last.
fn last(key: &GroupKey) -> bool {
    matches!(key, GroupKey::Mixed | GroupKey::Overflow)
}

fn by_figure(a: Figure, b: Figure) -> Ordering {
    match (a.number(), b.number()) {
        (Some(a), Some(b)) => compare_f64(a, b),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => Ordering::Equal,
    }
}

/// Locate one selected item without querying or opening its sibling groups.
/// Uses the same slicers, relation walks and value policies as [`answer`].
/// Intended for a single focus change, not a loop over every item.
pub fn membership<I: ItemRead>(
    description: &Description,
    items: &[I],
    structure: &Structure,
    id: ItemId,
) -> Membership {
    let applied = applied(description, structure);
    let levels = items
        .iter()
        .position(|item| item.id() == id)
        .filter(|&i| applied.slicers.keeps(&items[i]))
        .map(|i| {
            let lookup = Items::new(items, &applied.levels);
            applied
                .levels
                .iter()
                .map(|level| lookup.keys(i, level))
                .collect()
        });
    Membership {
        levels,
        not_applied: applied.not_applied,
    }
}

/// The answer to `query` over `items`, which `description` describes. Each
/// item's id is its own; `items` may come in any order.
///
/// The slicers keep the items first (`WHERE`); then each key of `within`
/// narrows to that group of its level. Narrowed through every level, the
/// answer is a page of the group's members in the Structure's sort, ties by
/// id. Otherwise it is a page of the next level's groups: each with its
/// count of items and its figures over them, and its narrowed query; and
/// for the parent, its distinct items, how many no group holds and how many
/// several do, and its figures over the distinct items.
pub fn answer<I: ItemRead>(description: &Description, items: &[I], query: &Query) -> Response {
    evaluate(
        &mut GroupWalk::new(description, items, &query.structure),
        query,
        false,
    )
}

/// A traversal of an immutable item source. When reading whole levels, retain
/// the row indices already partitioned for the next level. Each child consumes
/// its partition once. Out-of-order, repeated and paged reads remain valid.
/// Drop the walk after constructing the hierarchy. The items must provide
/// stable values for its lifetime, including through interior mutability.
pub struct GroupWalk<'a, I> {
    structure: &'a Structure,
    description: &'a Description,
    applied: Applied<'a>,
    lookup: Items<'a, I>,
    pending: HashMap<Vec<GroupKey>, Vec<usize>>,
}

impl<'a, I: ItemRead> GroupWalk<'a, I> {
    pub fn new(description: &'a Description, items: &'a [I], structure: &'a Structure) -> Self {
        let applied = applied(description, structure);
        let lookup = Items::new(items, &applied.levels);
        Self {
            structure,
            description,
            applied,
            lookup,
            pending: HashMap::new(),
        }
    }

    /// Follow the member queries returned by a parent. Other structures
    /// use the ordinary evaluator and cannot reuse these partitions.
    pub fn answer(&mut self, query: &Query) -> Response {
        if &query.structure != self.structure {
            return answer(self.description, self.lookup.items, query);
        }
        evaluate(self, query, true)
    }
}

fn evaluate<I: ItemRead>(
    walk: &mut GroupWalk<'_, I>,
    query: &Query,
    retain_children: bool,
) -> Response {
    let description = walk.description;
    let lookup = &walk.lookup;
    let items = lookup.items;
    let applied = &walk.applied;
    let mut not_applied = applied.not_applied.clone();
    if query.within.len() > applied.levels.len() {
        not_applied.push(NotApplied::Within);
        return Response {
            body: Body::Members(Members {
                total: 0,
                start: query.range.start,
                ids: Vec::new(),
            }),
            not_applied,
        };
    }
    let mut kept = walk.pending.remove(&query.within).unwrap_or_else(|| {
        let mut rows: Vec<usize> = (0..items.len())
            .filter(|&i| applied.slicers.keeps(&items[i]))
            .collect();
        for (key, level) in query.within.iter().zip(&applied.levels) {
            rows.retain(|&i| lookup.belongs(i, level, key));
        }
        rows
    });
    let value = |field: Key, i: usize| match description.field_at(field) {
        Some(f) => items[i].values(f).first().cloned().unwrap_or(Value::Blank),
        None => Value::Blank,
    };
    let scalar = |field: Key, i: usize| -> Option<Scalar> {
        description.field_at(field).and_then(|f| items[i].scalar(f))
    };
    let read = Read {
        value: &value,
        scalar: &scalar,
        levels: &[],
        columns: &[],
        time: None,
    };
    let figures = |rows: &[usize]| -> Vec<Figure> {
        (applied.values.iter())
            .map(|v| figure(v, rows, &read))
            .collect()
    };
    let narrowed = Query {
        structure: applied.structure.clone(),
        within: query.within.clone(),
        range: query.range.clone(),
    };

    let Some(level) = applied.levels.get(query.within.len()) else {
        // Members: sorted, then paged.
        kept.sort_by(|&a, &b| {
            for &(f, direction) in &applied.sort {
                let o = member_order(&items[a], &items[b], f);
                let o = match direction {
                    SortDirection::Ascending => o,
                    SortDirection::Descending => o.reverse(),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
            items[a].id().cmp(&items[b].id())
        });
        let total = kept.len() as u64;
        let ids = page(&kept, &query.range)
            .iter()
            .map(|&i| items[i].id())
            .collect();
        return Response {
            body: Body::Members(Members {
                total,
                start: query.range.start.min(total),
                ids,
            }),
            not_applied,
        };
    };

    let mut index: HashMap<GroupKey, usize> = HashMap::new();
    let mut groups: Vec<(GroupKey, Vec<usize>)> = Vec::new();
    let (mut hidden, mut copies) = (0u64, 0u64);
    for &i in &kept {
        let keys = lookup.keys(i, level);
        match keys.len() {
            0 => hidden += 1,
            1 => {}
            _ => copies += 1,
        }
        for key in keys {
            let at = *index.entry(key.clone()).or_insert_with(|| {
                groups.push((key, Vec::new()));
                groups.len() - 1
            });
            groups[at].1.push(i);
        }
    }
    let save = retain_children
        && query.within.len() + 1 < applied.levels.len()
        && query.range.start == 0
        && query.range.end >= groups.len() as u64;
    let mut answered: Vec<(GroupKey, u64, Vec<Figure>)> = (groups.into_iter())
        .map(|(key, rows)| {
            let figures = figures(&rows);
            let count = rows.len() as u64;
            if save {
                let mut path = query.within.clone();
                path.push(key.clone());
                walk.pending.insert(path, rows);
            }
            (key, count, figures)
        })
        .collect();
    let order: GroupOrder = applied.structure.order;
    answered.sort_by(|a, b| match (last(&a.0), last(&b.0)) {
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        (true, true) => a.0.cmp(&b.0),
        (false, false) => {
            let o = match order.by {
                OrderBy::Key => Ordering::Equal,
                OrderBy::Count => a.1.cmp(&b.1),
                OrderBy::Value(v) => by_figure(a.2[v], b.2[v]),
            };
            let o = match order.direction {
                SortDirection::Ascending => o,
                SortDirection::Descending => o.reverse(),
            };
            match order.by {
                OrderBy::Key => {
                    let cmp = level
                        .rank(&a.0)
                        .cmp(&level.rank(&b.0))
                        .then_with(|| a.0.cmp(&b.0));
                    match order.direction {
                        SortDirection::Ascending => cmp,
                        SortDirection::Descending => cmp.reverse(),
                    }
                }
                _ => o.then_with(|| a.0.cmp(&b.0)),
            }
        }
    });
    let total = answered.len() as u64;
    let start = query.range.start.min(total);
    let end = query.range.end.clamp(start, total);
    let groups = (answered.into_iter())
        .skip(start as usize)
        .take((end - start) as usize)
        .map(|(key, count, aggregates)| Group {
            members: narrowed.narrowed(key.clone()),
            key,
            count,
            aggregates,
        })
        .collect();
    Response {
        body: Body::Groups(Groups {
            count: kept.len() as u64,
            hidden,
            copies,
            aggregates: figures(&kept),
            total,
            start,
            groups,
        }),
        not_applied,
    }
}

/// Members `a` and `b` in field `f`, ascending: those with nothing there
/// first, then those with values but no scalar by their first value's
/// text, then numbers, then dates.
fn member_order(a: &impl ItemRead, b: &impl ItemRead, f: usize) -> Ordering {
    match (a.scalar(f), b.scalar(f)) {
        (Some(Scalar::Number(x)), Some(Scalar::Number(y))) => compare_f64(x, y),
        (Some(Scalar::Date(x)), Some(Scalar::Date(y))) => x.cmp(&y),
        (Some(Scalar::Number(_)), Some(Scalar::Date(_))) => Ordering::Less,
        (Some(Scalar::Date(_)), Some(Scalar::Number(_))) => Ordering::Greater,
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => {
            let (va, vb) = (a.values(f), b.values(f));
            match (va.first(), vb.first()) {
                (Some(x), Some(y)) => x.cmp(y),
                (Some(_), None) => Ordering::Greater,
                (None, Some(_)) => Ordering::Less,
                (None, None) => Ordering::Equal,
            }
        }
    }
}

fn page<'a>(items: &'a [usize], range: &std::ops::Range<u64>) -> &'a [usize] {
    let len = items.len() as u64;
    let start = range.start.min(len) as usize;
    let end = range.end.clamp(start as u64, len) as usize;
    &items[start..end]
}

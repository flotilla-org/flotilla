//! The shared grouping engine against a naive grouping. Items carry a tag
//! field of none, one or several values, a kind of none or one, a weight,
//! and a parent (which may be missing, outside the items, or a cycle).
//! The model asks of each candidate group, one at a time, whether an item
//! belongs to it under the level's policies (`each`, `mixed`, `first`;
//! `overflow`, `hide`), of a run of parent levels which ancestor it
//! groups by, of an ancestor level which item of its chain counted from the
//! root, and of a first-of level which alternative places it first; the
//! engine groups in one pass. They must agree on every
//! level's groups, counts (copies included), sums, the parent's distinct
//! count, hidden and copied items, and on each group's members, paged
//! through its narrowed query. A snapshot plus the deltas since equals a
//! fresh snapshot.

use std::collections::BTreeMap;

use binnacle_core::{AggregateValue, Condition, ConditionKind, Key, Scalar, SortDirection, Value};
use binnacle_group::items::{
    Attribute, Body, Delta, Description, Figure, GroupBy, GroupKey, GroupOrder, Item, ItemField,
    ItemSource, ItemStore, Missing, OrderBy, Query, Relation, RelationField, Response, Several,
    Structure, Version, apply, membership,
};
use hegel::TestCase;
use hegel::generators as gs;

const TAG: usize = 0;
const KIND: usize = 1;
const WEIGHT: usize = 2;
const PARENT: Key = Key(103);
const TAGS: [&str; 4] = ["a", "b", "c", "d"];
const KINDS: [&str; 2] = ["agent", "vessel"];

fn description() -> Description {
    Description {
        fields: vec![
            ItemField::new(Key(100), "tag", Attribute::Categorical),
            ItemField::new(Key(101), "kind", Attribute::Categorical),
            ItemField::new(Key(102), "weight", Attribute::Continuous),
            ItemField::new(PARENT, "parent", Attribute::Categorical),
        ],
        kinds: KINDS.iter().map(|k| k.to_string()).collect(),
        kind: Some(Key(101)),
        relations: vec![RelationField {
            field: PARENT,
            relation: Some(Relation::Parent),
            resource: None,
        }],
    }
}

fn text(s: &str) -> Value {
    Value::Text(s.to_owned())
}

/// An item as drawn: tags (repeats allowed), a kind, a weight and a parent
/// id, each optional.
#[derive(Clone, Debug)]
struct Drawn {
    id: u64,
    tags: Vec<usize>,
    kind: Option<usize>,
    weight: Option<i64>,
    parent: Option<u64>,
}

impl Drawn {
    fn item(&self) -> Item {
        let weight = self.weight.map(|w| Scalar::Number(w as f64));
        Item::new(Key(self.id), 4, 1)
            .with_values(TAG, self.tags.iter().map(|&t| text(TAGS[t])))
            .with_values(KIND, self.kind.map(|k| text(KINDS[k])))
            .with_values(WEIGHT, self.weight.map(|w| text(&w.to_string())))
            .with_scalar(WEIGHT, weight)
            .with_values(3, self.parent.map(|p| text(&p.to_string())))
            .with_related(0, self.parent.map(Key))
    }
}

/// Ids are drawn from a small pool so parents often name another item.
const IDS: u64 = 24;

#[hegel::composite]
fn drawn(tc: &TestCase) -> Drawn {
    Drawn {
        id: tc.draw(gs::integers::<u64>().max_value(IDS - 1)),
        tags: tc.draw(gs::vecs(gs::integers::<usize>().max_value(TAGS.len() - 1)).max_size(3)),
        kind: tc.draw(gs::optional(gs::integers::<usize>().max_value(1))),
        weight: tc.draw(gs::optional(
            gs::integers::<i64>().min_value(-5).max_value(20),
        )),
        parent: tc.draw(gs::optional(gs::integers::<u64>().max_value(IDS + 2))),
    }
}

#[hegel::composite]
fn items(tc: &TestCase) -> Vec<Drawn> {
    let mut drawn: Vec<Drawn> = tc.draw(gs::vecs(drawn()).max_size(30));
    drawn.sort_by_key(|d| d.id);
    drawn.dedup_by_key(|d| d.id);
    drawn
}

#[hegel::composite]
fn missing(tc: &TestCase) -> Missing {
    tc.draw(gs::sampled_from(vec![Missing::Overflow, Missing::Hide]))
}

/// A level that isn't [`GroupBy::FirstOf`].
#[hegel::composite]
fn single(tc: &TestCase) -> GroupBy {
    let several = tc.draw(gs::sampled_from(vec![
        Several::Each,
        Several::Mixed,
        Several::First,
    ]));
    let missing = tc.draw(missing());
    match tc.draw(gs::integers::<u8>().max_value(4)) {
        4 => GroupBy::OrderedField {
            field: Key(100),
            several,
            missing,
            order: [text("d"), text("b"), text("d")].into(),
        },
        3 => GroupBy::Ancestor {
            relation: PARENT,
            depth: tc.draw(gs::integers::<usize>().max_value(3)),
            missing,
        },
        0 => GroupBy::Field {
            field: Key(100),
            several,
            missing,
        },
        1 => GroupBy::Field {
            field: Key(101),
            several,
            missing,
        },
        _ => GroupBy::Relation {
            relation: PARENT,
            missing,
        },
    }
}

#[hegel::composite]
fn level(tc: &TestCase) -> GroupBy {
    match tc.draw(gs::integers::<u8>().max_value(3)) {
        0 => GroupBy::FirstOf {
            alternatives: tc.draw(gs::vecs(single()).min_size(1).max_size(3)),
            missing: tc.draw(missing()),
        },
        _ => tc.draw(single()),
    }
}

#[hegel::composite]
fn structure(tc: &TestCase) -> Structure {
    let levels = tc.draw(gs::vecs(level()).min_size(1).max_size(3));
    let slicers = match tc.draw(gs::optional(gs::integers::<usize>().max_value(1))) {
        Some(k) => {
            vec![Condition::one_of(Key(101), vec![text(KINDS[k])]).not(tc.draw(gs::booleans()))]
        }
        None => Vec::new(),
    };
    Structure {
        slicers,
        levels,
        values: vec![
            AggregateValue::new(None, "count"),
            AggregateValue::new(Some(Key(102)), "sum"),
        ],
        order: GroupOrder {
            by: tc.draw(gs::sampled_from(vec![
                OrderBy::Key,
                OrderBy::Count,
                OrderBy::Value(1),
            ])),
            direction: tc.draw(gs::sampled_from(vec![
                SortDirection::Ascending,
                SortDirection::Descending,
            ])),
        },
        ..Structure::default()
    }
}

/// The model's reading of the items.
struct Model<'a> {
    items: &'a [Drawn],
    structure: &'a Structure,
}

impl Model<'_> {
    fn by_id(&self, id: u64) -> Option<&Drawn> {
        self.items.iter().find(|d| d.id == id)
    }

    fn sliced(&self, d: &Drawn) -> bool {
        self.structure.slicers.iter().all(|c| {
            let ConditionKind::OneOf(listed) = &c.kind else {
                unreachable!()
            };
            let kept = d.kind.is_some_and(|k| listed.contains(&text(KINDS[k])));
            kept != c.not
        })
    }

    /// The ancestor level `at` groups `d` by: as many steps up the parent
    /// relation as there are parent levels from `at` inward in a run.
    fn ancestor(&self, d: &Drawn, at: usize) -> Option<u64> {
        let levels = &self.structure.levels;
        let run = levels[at..]
            .iter()
            .take_while(|l| matches!(l, GroupBy::Relation { .. }))
            .count();
        let mut to = d.parent;
        for _ in 1..run {
            to = to.and_then(|id| self.by_id(id)).and_then(|p| p.parent);
        }
        to
    }

    fn distinct_tags(d: &Drawn) -> Vec<usize> {
        let mut seen = Vec::new();
        for &t in &d.tags {
            if !seen.contains(&t) {
                seen.push(t);
            }
        }
        seen
    }

    fn values(d: &Drawn, field: Key) -> Vec<Value> {
        match field {
            Key(100) => Self::distinct_tags(d)
                .iter()
                .map(|&t| text(TAGS[t]))
                .collect(),
            _ => d.kind.map(|k| text(KINDS[k])).into_iter().collect(),
        }
    }

    /// `d`'s chain up the parent relation, from it to its root: it, its
    /// parent and so on, ending at an item with no parent, at an id no item
    /// has, or before the first repeat.
    fn chain(&self, d: &Drawn) -> Vec<u64> {
        let mut chain = vec![d.id];
        let mut at = Some(d);
        while let Some(parent) = at.and_then(|d| d.parent) {
            if chain.contains(&parent) {
                break;
            }
            chain.push(parent);
            at = self.by_id(parent);
        }
        chain
    }

    /// Whether `d` is in the group `key` of level `at`.
    fn member(&self, d: &Drawn, at: usize, key: &GroupKey) -> bool {
        let level = &self.structure.levels[at];
        self.member_of(d, level, Some(at), key)
    }

    /// Whether `d` is in any group of `level`, read as an alternative.
    fn placed(&self, d: &Drawn, level: &GroupBy) -> bool {
        self.candidates()
            .iter()
            .any(|key| self.member_of(d, &hidden(level), None, key))
    }

    /// Whether `d` is in the group `key` of `level`: the Structure's level
    /// `at`, or an alternative (`None`), which reads a relation as the
    /// parent alone.
    fn member_of(&self, d: &Drawn, level: &GroupBy, at: Option<usize>, key: &GroupKey) -> bool {
        match level {
            GroupBy::Ancestor { depth, missing, .. } => {
                let chain = self.chain(d);
                match chain.len().checked_sub(depth + 1) {
                    Some(i) => *key == GroupKey::Item(Key(chain[i])),
                    None => *key == GroupKey::Overflow && *missing == Missing::Overflow,
                }
            }
            GroupBy::FirstOf {
                alternatives,
                missing,
            } => match alternatives.iter().find(|a| self.placed(d, a)) {
                Some(first) => self.member_of(d, &hidden(first), None, key),
                None => *key == GroupKey::Overflow && *missing == Missing::Overflow,
            },
            GroupBy::Field {
                field,
                several,
                missing,
            }
            | GroupBy::OrderedField {
                field,
                several,
                missing,
                ..
            } => {
                let mut values = Self::values(d, *field);
                if let GroupBy::OrderedField { order, .. } = level {
                    values.sort_by_key(|v| order.iter().position(|x| x == v).unwrap_or(usize::MAX));
                }
                match key {
                    GroupKey::Overflow => values.is_empty() && *missing == Missing::Overflow,
                    GroupKey::Mixed => values.len() > 1 && *several == Several::Mixed,
                    GroupKey::Value(v) => match several {
                        Several::Each => values.contains(v),
                        Several::First => values.first() == Some(v),
                        Several::Mixed => values.len() == 1 && values[0] == *v,
                    },
                    GroupKey::Item(_) => false,
                }
            }
            GroupBy::Relation { missing, .. } => {
                match (key, at.map_or(d.parent, |at| self.ancestor(d, at))) {
                    (GroupKey::Item(p), Some(a)) => *p == Key(a),
                    (GroupKey::Overflow, None) => *missing == Missing::Overflow,
                    _ => false,
                }
            }
        }
    }

    /// Every key a group could have at level `at`.
    fn candidates(&self) -> Vec<GroupKey> {
        let mut keys: Vec<GroupKey> = TAGS
            .iter()
            .chain(&KINDS)
            .map(|t| GroupKey::Value(text(t)))
            .collect();
        keys.extend((0..IDS + 3).map(|id| GroupKey::Item(Key(id))));
        keys.push(GroupKey::Mixed);
        keys.push(GroupKey::Overflow);
        keys
    }

    /// The items under `within`, by the model.
    fn under(&self, within: &[GroupKey]) -> Vec<&Drawn> {
        (self.items.iter())
            .filter(|d| self.sliced(d))
            .filter(|d| {
                within
                    .iter()
                    .enumerate()
                    .all(|(at, k)| self.member(d, at, k))
            })
            .collect()
    }
}

/// `level` with no value hiding the item, as an alternative reads it.
fn hidden(level: &GroupBy) -> GroupBy {
    let mut level = level.clone();
    match &mut level {
        GroupBy::Field { missing, .. }
        | GroupBy::OrderedField { missing, .. }
        | GroupBy::Relation { missing, .. }
        | GroupBy::Ancestor { missing, .. }
        | GroupBy::FirstOf { missing, .. } => *missing = Missing::Hide,
    }
    level
}

fn sum(items: &[&Drawn]) -> Figure {
    let weights: Vec<i64> = items.iter().filter_map(|d| d.weight).collect();
    match weights.is_empty() {
        true => Figure::Blank,
        false => Figure::Number(weights.iter().sum::<i64>() as f64),
    }
}

fn figures(items: &[&Drawn]) -> Vec<Figure> {
    vec![Figure::Count(items.len() as u64), sum(items)]
}

fn groups_of(response: Response) -> binnacle_group::items::Groups {
    assert!(
        response.not_applied.is_empty(),
        "{:?}",
        response.not_applied
    );
    match response.body {
        Body::Groups(groups) => groups,
        Body::Members(_) => panic!("members where groups were due"),
    }
}

/// Checks the level under `within` against the model, and every group
/// under it through its link, down to the members, paged by `page`.
fn check(store: &ItemStore, model: &Model<'_>, query: &Query, page: u64) {
    let at = query.within.len();
    let under = model.under(&query.within);
    if at == model.structure.levels.len() {
        let mut ids = Vec::new();
        let mut start = 0;
        loop {
            let response = store.query(&query.clone().page(start..start + page));
            let Body::Members(members) = response.body else {
                panic!("groups where members were due")
            };
            assert_eq!(members.total, under.len() as u64);
            if members.ids.is_empty() {
                break;
            }
            assert!(members.ids.len() as u64 <= page);
            ids.extend(members.ids);
            start += page;
        }
        let expected: Vec<Key> = under.iter().map(|d| Key(d.id)).collect();
        assert_eq!(ids, expected, "members of {:?}", query.within);
        return;
    }
    let response = groups_of(store.query(&query.clone().page(0..u64::MAX)));
    // The parent's totals count distinct items.
    assert_eq!(response.count, under.len() as u64, "parent count");
    assert_eq!(response.aggregates, figures(&under), "parent figures");
    let mut expected: Vec<(GroupKey, Vec<&Drawn>)> = model
        .candidates()
        .into_iter()
        .map(|k| {
            let members = under
                .iter()
                .copied()
                .filter(|d| model.member(d, at, &k))
                .collect();
            (k, members)
        })
        .filter(|(_, m): &(GroupKey, Vec<&Drawn>)| !m.is_empty())
        .collect();
    // By the order asked (a key's order, a count, or the sum: no sum
    // lowest), ties by key ascending (values before items); the mixed
    // group and then overflow last.
    let order = model.structure.order;
    let rank = |m: &[&Drawn]| -> (u64, Option<i64>) {
        let weights: Vec<i64> = m.iter().filter_map(|d| d.weight).collect();
        (
            m.len() as u64,
            (!weights.is_empty()).then(|| weights.iter().sum()),
        )
    };
    let tail = |k: &GroupKey| matches!(k, GroupKey::Mixed | GroupKey::Overflow);
    let position = |key: &GroupKey| match (&model.structure.levels[at], key) {
        (GroupBy::OrderedField { order, .. }, GroupKey::Value(value)) => {
            order.iter().position(|v| v == value).unwrap_or(usize::MAX)
        }
        _ => usize::MAX,
    };
    expected.sort_by(|a, b| {
        let primary = match order.by {
            OrderBy::Key => position(&a.0)
                .cmp(&position(&b.0))
                .then_with(|| a.0.cmp(&b.0)),
            OrderBy::Count => rank(&a.1).0.cmp(&rank(&b.1).0),
            OrderBy::Value(_) => rank(&a.1).1.cmp(&rank(&b.1).1),
        };
        let primary = match order.direction {
            SortDirection::Ascending => primary,
            SortDirection::Descending => primary.reverse(),
        };
        match (tail(&a.0), tail(&b.0)) {
            (false, false) => primary.then_with(|| a.0.cmp(&b.0)),
            _ => tail(&a.0).cmp(&tail(&b.0)).then_with(|| a.0.cmp(&b.0)),
        }
    });
    let keys: Vec<&GroupKey> = response.groups.iter().map(|g| &g.key).collect();
    let expected_keys: Vec<&GroupKey> = expected.iter().map(|(k, _)| k).collect();
    assert_eq!(keys, expected_keys, "groups under {:?}", query.within);
    assert_eq!(response.total, expected.len() as u64);
    let in_groups = |d: &Drawn| {
        expected
            .iter()
            .filter(|(_, m)| m.iter().any(|x| x.id == d.id))
            .count()
    };
    let hidden = under.iter().filter(|d| in_groups(d) == 0).count() as u64;
    let copies = under.iter().filter(|d| in_groups(d) > 1).count() as u64;
    assert_eq!(response.hidden, hidden, "hidden");
    assert_eq!(response.copies, copies, "copies");
    // Group counts include copies: they sum to the distinct items, less
    // those hidden, plus each extra copy.
    let copied: u64 = under
        .iter()
        .map(|d| (in_groups(d) as u64).saturating_sub(1))
        .sum();
    let summed: u64 = response.groups.iter().map(|g| g.count).sum();
    assert_eq!(summed, response.count - hidden + copied);
    for (group, (_, members)) in response.groups.iter().zip(&expected) {
        assert_eq!(group.count, members.len() as u64);
        assert_eq!(group.aggregates, figures(members));
        assert_eq!(group.members.within.len(), at + 1);
        check(store, model, &group.members, page);
    }
}

fn store_of(items: &[Drawn]) -> ItemStore {
    let mut store = ItemStore::new(description());
    for d in items {
        store.upsert(d.item());
    }
    store
}

#[hegel::test(test_cases = 300)]
fn the_engine_groups_as_the_naive_model_does(tc: TestCase) {
    let items = tc.draw(items());
    let structure = tc.draw(structure());
    let page = tc.draw(gs::integers::<u64>().min_value(1).max_value(7));
    let store = store_of(&items);
    let model = Model {
        items: &items,
        structure: &structure,
    };
    let read: Vec<_> = items.iter().map(Drawn::item).collect();
    let candidates = model.candidates();
    for d in &items {
        let found = membership(&description(), &read, &structure, Key(d.id));
        assert!(found.not_applied.is_empty());
        assert_eq!(found.contains(&[]), model.sliced(d));
        if let Some(levels) = found.levels {
            assert_eq!(levels.len(), structure.levels.len());
            for (at, keys) in levels.iter().enumerate() {
                for key in &candidates {
                    assert_eq!(keys.contains(key), model.member(d, at, key));
                }
            }
        }
    }
    check(&store, &model, &Query::new(structure.clone()), page);
}

#[hegel::test(test_cases = 300)]
fn grouped_walk_matches_independent_queries(tc: TestCase) {
    use binnacle_group::items::{GroupWalk, answer};
    let rows: Vec<_> = tc.draw(items()).iter().map(Drawn::item).collect();
    let mut structure = tc.draw(structure());
    if tc.draw(gs::booleans()) {
        structure.levels.push(GroupBy::field(Key(999)));
    }
    let desc = description();
    let mut walk = GroupWalk::new(&desc, &rows, &structure);
    let mut stack = vec![Query::new(structure.clone())];
    while let Some(query) = stack.pop() {
        let whole = query.clone().page(0..u64::MAX);
        let expected = answer(&desc, &rows, &whole);
        assert_eq!(walk.answer(&whole), expected);
        let page = query.page(1..3);
        assert_eq!(walk.answer(&page), answer(&desc, &rows, &page));
        if let Body::Groups(groups) = expected.body {
            stack.extend(groups.groups.into_iter().map(|g| g.members));
        }
    }
}

#[hegel::test(test_cases = 100)]
fn a_page_of_groups_is_a_slice_of_all_of_them(tc: TestCase) {
    let items = tc.draw(items());
    let structure = tc.draw(structure());
    let store = store_of(&items);
    let all = groups_of(store.query(&Query::new(structure.clone()).page(0..u64::MAX)));
    let start = tc.draw(gs::integers::<u64>().max_value(12));
    let len = tc.draw(gs::integers::<u64>().max_value(12));
    let part = groups_of(store.query(&Query::new(structure).page(start..start + len)));
    let from = (start as usize).min(all.groups.len());
    let to = (start as usize + len as usize).min(all.groups.len());
    assert_eq!(part.groups, all.groups[from..to]);
    assert_eq!((part.total, part.start), (all.total, from as u64));
}

#[derive(Clone, Debug)]
enum Op {
    Upsert(Drawn),
    Remove(u64),
}

#[hegel::composite]
fn op(tc: &TestCase) -> Op {
    match tc.draw(gs::booleans()) {
        true => Op::Upsert(tc.draw(drawn())),
        false => Op::Remove(tc.draw(gs::integers::<u64>().max_value(IDS - 1))),
    }
}

/// Runs `ops` on the store and on `model`, the items by id, and checks the
/// store holds what the model does.
fn run(store: &mut ItemStore, model: &mut BTreeMap<u64, Item>, ops: &[Op]) {
    for op in ops {
        match op {
            Op::Upsert(d) => {
                store.upsert(d.item());
                model.insert(d.id, d.item());
            }
            Op::Remove(id) => {
                store.remove(Key(*id));
                model.remove(id);
            }
        }
    }
    let expected: Vec<Item> = model.values().cloned().collect();
    assert_eq!(store.items(), expected);
}

#[hegel::test(test_cases = 300)]
fn a_snapshot_plus_the_deltas_since_is_a_fresh_snapshot(tc: TestCase) {
    let mut store = ItemStore::new(description());
    let mut model = BTreeMap::new();
    run(
        &mut store,
        &mut model,
        &tc.draw(gs::vecs(op()).max_size(30)),
    );
    let mut copy = Vec::new();
    let at = store.snapshot(&mut copy);
    assert_eq!(at, store.version());
    let mut deltas = Vec::new();
    // Several catch-ups, each from where the last left the copy.
    let mut since = at;
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(3)) {
        run(
            &mut store,
            &mut model,
            &tc.draw(gs::vecs(op()).max_size(30)),
        );
        since = store
            .deltas(since, &mut deltas)
            .expect("the journal reaches back");
        apply(&mut copy, &deltas);
        let mut fresh = Vec::new();
        store.snapshot(&mut fresh);
        assert_eq!(copy, fresh);
    }
    // No changes: no deltas, and the version stays.
    assert_eq!(store.deltas(since, &mut deltas), Some(since));
    assert!(deltas.is_empty());
    // A version the store has not reached has no deltas.
    assert_eq!(store.deltas(Version(since.0 + 1), &mut deltas), None);
}

#[test]
fn a_store_reset_by_a_new_description_has_no_deltas_from_before() {
    let mut store = ItemStore::new(description());
    store.upsert(Item::new(Key(1), 4, 1));
    let before = store.version();
    store.describe(description(), vec![Item::new(Key(2), 4, 1)]);
    assert_eq!(store.deltas(before, &mut Vec::new()), None);
    let mut out = Vec::new();
    store.snapshot(&mut out);
    assert_eq!(out, vec![Item::new(Key(2), 4, 1)]);
}

#[test]
fn levels_the_source_cannot_apply_are_left_out_and_named() {
    let store = store_of(&[]);
    let structure = Structure {
        // A continuous field cannot be grouped by, and Key(9) is no field.
        levels: vec![
            GroupBy::field(Key(102)),
            GroupBy::field(Key(9)),
            GroupBy::field(Key(101)),
        ],
        ..Structure::default()
    };
    let response = store.query(&Query::new(structure));
    assert_eq!(
        response.not_applied,
        vec![
            binnacle_group::items::NotApplied::Level(0),
            binnacle_group::items::NotApplied::Level(1)
        ]
    );
    let Body::Groups(groups) = response.body else {
        panic!()
    };
    assert_eq!(groups.total, 0);
}

#[test]
fn a_deltas_journal_too_short_asks_for_a_snapshot() {
    let mut store = ItemStore::new(description());
    let start = store.version();
    for i in 0..=binnacle_group::items::JOURNAL as u64 {
        store.upsert(Item::new(Key(i), 4, 1));
    }
    assert_eq!(store.deltas(start, &mut Vec::new()), None);
    let mut deltas = Vec::new();
    let recent = Version(store.version().0 - 1);
    assert!(store.deltas(recent, &mut deltas).is_some());
    assert_eq!(deltas.len(), 1);
    assert!(
        matches!(&deltas[0], Delta::Upsert(item) if item.id == Key(binnacle_group::items::JOURNAL as u64))
    );
}

/// A small table: rows of three optional integers.
type Record = [Option<i64>; 3];

#[hegel::test(test_cases = 150)]
fn a_grouped_table_answers_as_the_engine_does_over_its_rows(tc: TestCase) {
    let rows: Vec<Record> = tc.draw(
        gs::vecs(gs::arrays::<_, _, 3>(gs::optional(
            gs::integers::<i64>().min_value(0).max_value(3),
        )))
        .max_size(25),
    );
    let table = (0..3).fold(
        binnacle_memory::MemorySource::<Record>::new(rows.len(), 3),
        |s, c| s.i64_column(Key(c as u64), move |r: &Record| r[c]),
    );
    let table = binnacle_group::GroupedMemory::new(table);
    let description = Description {
        fields: vec![
            ItemField::new(Key(0), "a", Attribute::Categorical),
            ItemField::new(Key(1), "b", Attribute::Categorical),
            ItemField::new(Key(2), "n", Attribute::Continuous),
        ],
        ..Description::default()
    };
    // The same rows as items, as a host would hand them to a store.
    let mut store = ItemStore::new(description.clone());
    for (i, row) in rows.iter().enumerate() {
        let mut item = Item::new(Key(i as u64), 3, 0);
        for (c, value) in row.iter().enumerate() {
            item = item
                .with_values(c, value.map(|n| text(&n.to_string())))
                .with_scalar(c, value.map(|n| Scalar::Number(n as f64)));
        }
        store.upsert(item);
    }
    let level = |field: u64, tc: &TestCase| GroupBy::Field {
        field: Key(field),
        several: Several::Each,
        missing: tc.draw(missing()),
    };
    let structure = Structure {
        levels: vec![level(0, &tc), level(1, &tc)],
        values: vec![
            AggregateValue::new(None, "count"),
            AggregateValue::new(Some(Key(2)), "sum"),
        ],
        ..Structure::default()
    };
    let none = |_: usize, _: usize| None;
    let mut queries = vec![Query::new(structure)];
    while let Some(query) = queries.pop() {
        let answered = table.query(&rows, &description, &none, &query);
        assert_eq!(answered, store.query(&query));
        if let Body::Groups(groups) = answered.body {
            queries.extend(groups.groups.into_iter().map(|g| g.members));
        }
    }
}

#[test]
fn locate_follows_narrowed_sources_through_copies_and_hidden_children() {
    let rows = [Item::new(Key(1), 4, 1).with_values(TAG, [text("a"), text("a"), text("b")])];
    let structure = Structure {
        levels: vec![
            GroupBy::field(Key(999)),
            GroupBy::field(Key(100)),
            GroupBy::Field {
                field: Key(101),
                several: Several::Each,
                missing: Missing::Hide,
            },
        ],
        ..Structure::default()
    };
    let desc = description();
    assert!(!membership(&desc, &rows, &structure, Key(2)).contains(&[]));
    let focus = membership(&desc, &rows, &structure, Key(1));
    let root = binnacle_group::items::answer(&desc, &rows, &Query::new(structure));
    assert_eq!(focus.not_applied, root.not_applied);
    assert_eq!(
        root.not_applied,
        [binnacle_group::items::NotApplied::Level(0)]
    );
    let Body::Groups(groups) = root.body else {
        panic!("expected tag groups")
    };
    assert_eq!(groups.total, 2);
    for group in groups.groups {
        assert!(focus.contains(&group.members.within));
        assert!(!focus.contains(&group.members.narrowed(GroupKey::Overflow).within));
        assert_eq!(
            groups_of(binnacle_group::items::answer(&desc, &rows, &group.members)).hidden,
            1
        );
    }
}

#[test]
fn category_order_precedes_paging_and_selects_first_in_source_independent_order() {
    let desc = description();
    let rows = [
        Item::new(Key(1), 4, 1).with_values(TAG, [text("a"), text("d"), text("b")]),
        Item::new(Key(2), 4, 1).with_values(TAG, [text("c")]),
        Item::new(Key(3), 4, 1),
    ];
    let mut structure = Structure {
        levels: vec![GroupBy::OrderedField {
            field: Key(100),
            several: Several::Each,
            missing: Missing::Overflow,
            order: [text("d"), text("b"), text("d")].into(),
        }],
        ..Structure::default()
    };
    let page = |s: &Structure, range| {
        groups_of(binnacle_group::items::answer(
            &desc,
            &rows,
            &Query::new(s.clone()).page(range),
        ))
    };
    let keys = |groups: binnacle_group::items::Groups| {
        groups.groups.into_iter().map(|g| g.key).collect::<Vec<_>>()
    };
    let k = |v| GroupKey::Value(text(v));
    assert_eq!(keys(page(&structure, 1..4)), vec![k("b"), k("a"), k("c")]);
    structure.order.direction = SortDirection::Descending;
    assert_eq!(
        keys(page(&structure, 0..10)),
        vec![k("c"), k("a"), k("b"), k("d"), GroupKey::Overflow]
    );
    let GroupBy::OrderedField { several, .. } = &mut structure.levels[0] else {
        unreachable!()
    };
    *several = Several::First;
    let focus = membership(&desc, &rows, &structure, Key(1));
    assert!(focus.contains(&[k("d")]));
    assert!(!focus.contains(&[k("a")]));
    let groups = page(&structure, 0..10);
    assert_eq!(groups.copies, 0);
    assert_eq!(keys(groups), vec![k("c"), k("d"), GroupKey::Overflow]);
}

#[test]
fn each_narrowing_matches_enumeration_even_for_blank_and_duplicate_values() {
    let rows = [
        Item::new(Key(1), 4, 1).with_values(TAG, [Value::Blank, text("a"), text("a"), text("b")]),
        Item::new(Key(2), 4, 1).with_values(TAG, [Value::Blank]),
    ];
    let desc = description();
    for missing in [Missing::Hide, Missing::Overflow] {
        let structure = Structure {
            levels: vec![GroupBy::Field {
                field: Key(100),
                several: Several::Each,
                missing,
            }],
            ..Structure::default()
        };
        for key in [
            GroupKey::Value(text("a")),
            GroupKey::Value(text("b")),
            GroupKey::Value(Value::Blank),
            GroupKey::Overflow,
            GroupKey::Mixed,
        ] {
            let q = Query::new(structure.clone()).narrowed(key);
            let expected: Vec<_> = [Key(1), Key(2)]
                .into_iter()
                .filter(|&id| membership(&desc, &rows, &structure, id).contains(&q.within))
                .collect();
            let Body::Members(m) = binnacle_group::items::answer(&desc, &rows, &q).body else {
                panic!()
            };
            assert_eq!(m.ids, expected);
        }
    }
}

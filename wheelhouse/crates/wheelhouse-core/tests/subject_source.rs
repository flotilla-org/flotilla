//! Workspace subjects as a local Item Source (wheelhouse#975), against a
//! model. Random adds, removes and field changes go to a Sidebar as a
//! producer's patches. The source's items must read as the model's subjects
//! do (kinds from their addresses, fields, the parent Relation); its
//! grouped queries, answered by binnacle's shared engine, must agree with a
//! naive grouping; and a snapshot plus the deltas since must equal a fresh
//! snapshot, for the whole source and for a narrowed one.
mod common;

use std::collections::BTreeMap;

use binnacle_core::{AggregateValue, Condition, Key, Scalar, SortDirection, Value};
use binnacle_group::items::{
    apply, Body, Delta, Figure, GroupBy, GroupKey, GroupOrder, Item, ItemSource, Missing, OrderBy, Query, Several, Structure,
};
use common::{entity, list, refs, text, update, Feed, CONFIG};
use hegel::generators as gs;
use hegel::TestCase;
use wheelhouse_core::sidebar::{Intent, IntentReceipt};
use wheelhouse_core::subject_source::{
    subject_id, Narrowed, Polled, SubjectVerb, FIELD_ADDRESS, FIELD_BADGES, FIELD_KIND, FIELD_LABEL, FIELD_NUMBER, FIELD_PARENT,
    FIELD_PROVIDER, FIELD_STATE, KEY_BADGES, KEY_DISPLAY_LABEL as KEY_LABEL, KEY_SUBJECT_PARENT as KEY_PARENT,
    KEY_SUBJECT_STATE as KEY_STATE,
};
use wheelhouse_core::{EntityRef, MetadataPatch, MetadataTarget, MetadataValue, Sidebar};

/// The subjects' addresses, and the kind each was published as. The kind
/// an address's last segment names wins; `plain` names none.
const SUBJECTS: [(&str, &str); 10] = [
    ("project:alpha", "subject"),
    ("project:beta", "subject"),
    ("project:alpha/convoy:c1", "subject"),
    ("project:alpha/convoy:c2", "subject"),
    ("project:beta/convoy:c3", "subject"),
    ("project:alpha/convoy:c1/agent:a1", "subject"),
    ("agent:loose", "agent"),
    ("plain", "thing"),
    ("project:alpha/convoy:c1/artifact:report/of:project%3Abeta", "subject"),
    ("project:alpha/convoy:c1/artifact:report/about:project%3Aalpha", "subject"),
];
const LABELS: [&str; 2] = ["A", "B"];
const STATES: [&str; 3] = ["running", "failed", "landed"];
const BADGES: [&str; 3] = ["x", "y", "z"];
/// Keeps a record alive whatever else it holds.
const PRESENT: &str = "test.present";
const NUMBER: &str = "subject.number";

fn subject(at: usize) -> EntityRef {
    entity(SUBJECTS[at].1, SUBJECTS[at].0)
}

/// A subject's facts as drawn: each optional.
#[derive(Clone, Debug, PartialEq)]
struct Facts {
    label: Option<usize>,
    state: Option<usize>,
    badges: Vec<usize>,
    /// An integer, or (`Err`) one written as text.
    number: Option<Result<i64, i64>>,
    parent: Option<usize>,
}

#[hegel::composite]
fn facts(tc: &TestCase) -> Facts {
    Facts {
        label: tc.draw(gs::optional(gs::integers::<usize>().max_value(LABELS.len() - 1))),
        state: tc.draw(gs::optional(gs::integers::<usize>().max_value(STATES.len() - 1))),
        badges: tc.draw(gs::vecs(gs::integers::<usize>().max_value(BADGES.len() - 1)).max_size(3)),
        number: tc.draw(gs::optional(gs::integers::<i64>().min_value(-3).max_value(9))).map(|n| match tc.draw(gs::booleans()) {
            true => Ok(n),
            false => Err(n),
        }),
        parent: tc.draw(gs::optional(gs::integers::<usize>().max_value(SUBJECTS.len() - 1))),
    }
}

#[derive(Clone, Debug)]
enum Op {
    Upsert(usize, Facts),
    Remove(usize),
}

#[hegel::composite]
fn op(tc: &TestCase) -> Op {
    let at = tc.draw(gs::integers::<usize>().max_value(SUBJECTS.len() - 1));
    match tc.draw(gs::integers::<u8>().max_value(3)) {
        0 => Op::Remove(at),
        _ => Op::Upsert(at, tc.draw(facts())),
    }
}

const KEYS: [&str; 6] = [PRESENT, KEY_LABEL, KEY_STATE, KEY_BADGES, NUMBER, KEY_PARENT];

/// The patch making `at`'s record hold `facts`, or (none) go.
fn patch(at: usize, facts: Option<&Facts>) -> MetadataPatch {
    let mut set = BTreeMap::new();
    if let Some(f) = facts {
        set.insert(PRESENT.to_owned(), update(MetadataValue::Bool(true)));
        if let Some(l) = f.label {
            set.insert(KEY_LABEL.to_owned(), update(text(LABELS[l])));
        }
        if let Some(s) = f.state {
            set.insert(KEY_STATE.to_owned(), update(text(STATES[s])));
        }
        if !f.badges.is_empty() {
            let badges: Vec<&str> = f.badges.iter().map(|&b| BADGES[b]).collect();
            set.insert(KEY_BADGES.to_owned(), update(list(&badges)));
        }
        match f.number {
            Some(Ok(n)) => {
                set.insert(NUMBER.to_owned(), update(MetadataValue::Integer(n)));
            }
            Some(Err(n)) => {
                set.insert(NUMBER.to_owned(), update(text(&n.to_string())));
            }
            None => {}
        }
        if let Some(p) = f.parent {
            set.insert(KEY_PARENT.to_owned(), update(refs(subject(p))));
        }
    }
    let unset = KEYS.iter().filter(|k| !set.contains_key(**k)).map(|k| k.to_string()).collect();
    MetadataPatch { target: MetadataTarget::Entity(subject(at)), source_id: "fixture".into(), set, unset }
}

fn run(sidebar: &mut Sidebar, model: &mut BTreeMap<usize, Facts>, ops: &[Op]) {
    for op in ops {
        let (at, facts) = match op {
            Op::Upsert(at, facts) => (*at, Some(facts.clone())),
            Op::Remove(at) => (*at, None),
        };
        sidebar.feed(0, [patch(at, facts.as_ref())]);
        match facts {
            Some(facts) => model.insert(at, facts),
            None => model.remove(&at),
        };
    }
}

fn texts<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<Value> {
    values.into_iter().map(|t| Value::Text(t.to_owned())).collect()
}

/// The item the model says subject `at` is.
fn expected(at: usize, f: &Facts) -> Item {
    let (address, published) = SUBJECTS[at];
    let mut segments = address.rsplit('/').filter_map(|segment| segment.split_once(':'));
    // An artifact's `of:` or `about:` says what it is about, not what it is.
    let kind = segments.find(|(kind, _)| !["of", "about"].contains(kind)).map_or(published, |(kind, _)| kind);
    let number = f.number.map(|n| n.unwrap_or_else(|n| n));
    Item::new(subject_id(&subject(at)), 8, 1)
        .with_values(FIELD_KIND.0 as usize, texts([kind]))
        .with_values(FIELD_PROVIDER.0 as usize, texts([common::PROVIDER]))
        .with_values(FIELD_ADDRESS.0 as usize, texts([address]))
        .with_values(FIELD_LABEL.0 as usize, texts([f.label.map_or(address, |l| LABELS[l])]))
        .with_values(FIELD_STATE.0 as usize, texts(f.state.map(|s| STATES[s])))
        .with_values(FIELD_BADGES.0 as usize, texts(f.badges.iter().map(|&b| BADGES[b])))
        .with_values(FIELD_NUMBER.0 as usize, number.map(|n| Value::Text(n.to_string())))
        .with_scalar(FIELD_NUMBER.0 as usize, number.map(|n| Scalar::Number(n as f64)))
        .with_values(FIELD_PARENT.0 as usize, texts(f.parent.map(|p| SUBJECTS[p].0)))
        .with_related(0, f.parent.map(|p| subject_id(&subject(p))))
}

fn provider_is_test(item: &Item) -> bool {
    item.values[FIELD_PROVIDER.0 as usize] == texts([common::PROVIDER])
}

#[hegel::composite]
fn level(tc: &TestCase) -> GroupBy {
    let missing = tc.draw(gs::sampled_from(vec![Missing::Overflow, Missing::Hide]));
    let several = tc.draw(gs::sampled_from(vec![Several::Each, Several::Mixed, Several::First]));
    match tc.draw(gs::integers::<u8>().max_value(3)) {
        0 => GroupBy::Field { field: FIELD_KIND, several, missing },
        1 => GroupBy::Field { field: FIELD_STATE, several, missing },
        2 => GroupBy::Field { field: FIELD_BADGES, several, missing },
        _ => GroupBy::Relation { relation: FIELD_PARENT, missing },
    }
}

#[hegel::composite]
fn structure(tc: &TestCase) -> Structure {
    // Distinct levels, so no run of parent levels follows the tree up.
    let mut levels: Vec<GroupBy> = Vec::new();
    for level in tc.draw(gs::vecs(level()).max_size(3)) {
        let same = |l: &GroupBy| std::mem::discriminant(l) == std::mem::discriminant(&level) && key_of(l) == key_of(&level);
        if !levels.iter().any(same) {
            levels.push(level);
        }
    }
    let slicers = match tc.draw(gs::optional(gs::sampled_from(vec!["project", "convoy", "agent", "thing"]))) {
        Some(kind) => vec![Condition::one_of(FIELD_KIND, texts([kind])).not(tc.draw(gs::booleans()))],
        None => Vec::new(),
    };
    Structure {
        slicers,
        levels,
        values: vec![AggregateValue::new(None, "count"), AggregateValue::new(Some(FIELD_NUMBER), "sum")],
        order: GroupOrder {
            by: tc.draw(gs::sampled_from(vec![OrderBy::Key, OrderBy::Count])),
            direction: tc.draw(gs::sampled_from(vec![SortDirection::Ascending, SortDirection::Descending])),
        },
        ..Structure::default()
    }
}

fn key_of(level: &GroupBy) -> Key {
    match level {
        GroupBy::Field { field, .. } => *field,
        GroupBy::Relation { relation, .. } => *relation,
        other => unreachable!("not drawn: {other:?}"),
    }
}

/// The naive grouping: each item's groups at a level, read off its own
/// values one level at a time.
fn keys(item: &Item, level: &GroupBy) -> Vec<GroupKey> {
    match level {
        GroupBy::Field { field, several, missing } => {
            let mut values: Vec<Value> = Vec::new();
            for v in &item.values[field.0 as usize] {
                if !values.contains(v) {
                    values.push(v.clone());
                }
            }
            match (values.len(), several) {
                (0, _) => match missing {
                    Missing::Overflow => vec![GroupKey::Overflow],
                    Missing::Hide => vec![],
                },
                (1, _) | (_, Several::Each) => values.into_iter().map(GroupKey::Value).collect(),
                (_, Several::First) => vec![GroupKey::Value(values[0].clone())],
                (_, Several::Mixed) => vec![GroupKey::Mixed],
            }
        }
        GroupBy::Relation { missing, .. } => match (item.related[0], missing) {
            (Some(parent), _) => vec![GroupKey::Item(parent)],
            (None, Missing::Overflow) => vec![GroupKey::Overflow],
            (None, Missing::Hide) => vec![],
        },
        other => unreachable!("not drawn: {other:?}"),
    }
}

fn sum(items: &[&Item]) -> Figure {
    let numbers: Vec<f64> = items
        .iter()
        .filter_map(|i| match i.scalars[FIELD_NUMBER.0 as usize] {
            Some(Scalar::Number(n)) => Some(n),
            _ => None,
        })
        .collect();
    match numbers.is_empty() {
        true => Figure::Blank,
        false => Figure::Number(numbers.iter().sum()),
    }
}

/// Checks the answer to `query` and every link under it against the naive
/// grouping of `items`.
fn check(source: &impl ItemSource, items: &[Item], query: &Query) {
    let structure = &query.structure;
    let kept = |item: &&Item| {
        structure.slicers.iter().all(|c| {
            let binnacle_core::ConditionKind::OneOf(listed) = &c.kind else { unreachable!() };
            item.values[FIELD_KIND.0 as usize].iter().any(|v| listed.contains(v)) != c.not
        })
    };
    let under: Vec<&Item> = (items.iter().filter(kept))
        .filter(|item| (query.within.iter().enumerate()).all(|(at, key)| keys(item, &structure.levels[at]).contains(key)))
        .collect();
    let response = source.query(&query.clone().page(0..u64::MAX));
    assert!(response.not_applied.is_empty(), "{:?}", response.not_applied);
    let at = query.within.len();
    let groups = match response.body {
        Body::Members(members) => {
            assert_eq!(at, structure.levels.len());
            let ids: Vec<Key> = under.iter().map(|i| i.id).collect();
            assert_eq!(members.ids, ids, "members under {:?}", query.within);
            return;
        }
        Body::Groups(groups) => groups,
    };
    assert_eq!(groups.count, under.len() as u64);
    let mut expected: BTreeMap<GroupKey, Vec<&Item>> = BTreeMap::new();
    for item in &under {
        for key in keys(item, &structure.levels[at]) {
            expected.entry(key).or_default().push(item);
        }
    }
    let mut order: Vec<(GroupKey, Vec<&Item>)> = expected.into_iter().collect();
    let tail = |k: &GroupKey| matches!(k, GroupKey::Mixed | GroupKey::Overflow);
    order.sort_by(|a, b| {
        let primary = match structure.order.by {
            OrderBy::Count => a.1.len().cmp(&b.1.len()),
            _ => a.0.cmp(&b.0),
        };
        let primary = match structure.order.direction {
            SortDirection::Ascending => primary,
            SortDirection::Descending => primary.reverse(),
        };
        match (tail(&a.0), tail(&b.0)) {
            (false, false) => primary.then_with(|| a.0.cmp(&b.0)),
            _ => tail(&a.0).cmp(&tail(&b.0)).then_with(|| a.0.cmp(&b.0)),
        }
    });
    let got: Vec<&GroupKey> = groups.groups.iter().map(|g| &g.key).collect();
    let want: Vec<&GroupKey> = order.iter().map(|(k, _)| k).collect();
    assert_eq!(got, want, "groups under {:?}", query.within);
    for (group, (_, members)) in groups.groups.iter().zip(&order) {
        assert_eq!(group.count, members.len() as u64);
        assert_eq!(group.aggregates, vec![Figure::Count(members.len() as u64), sum(members)]);
        check(source, items, &group.members);
    }
}

#[hegel::test(test_cases = 200)]
fn subjects_read_and_group_as_the_naive_model_does(tc: TestCase) {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    let mut model = BTreeMap::new();
    run(&mut sidebar, &mut model, &tc.draw(gs::vecs(op()).max_size(30)));
    let source = sidebar.subjects();
    let mut items = Vec::new();
    source.snapshot(&mut items);
    let ours: Vec<Item> = items.iter().filter(|i| provider_is_test(i)).cloned().collect();
    let mut want: Vec<Item> = model.iter().map(|(at, f)| expected(*at, f)).collect();
    want.sort_by_key(|i| i.id);
    assert_eq!(ours, want);
    // The description lists the kinds the items have, each once, in order.
    let kinds: std::collections::BTreeSet<Value> = items.iter().flat_map(|i| i.values[FIELD_KIND.0 as usize].clone()).collect();
    assert_eq!(texts(source.description().kinds.iter().map(String::as_str)), kinds.into_iter().collect::<Vec<_>>());
    // Only the model's subjects, so the naive grouping sees what the
    // engine does.
    let narrowed = Narrowed::new(vec![Condition::one_of(FIELD_PROVIDER, texts([common::PROVIDER]))]);
    check(&narrowed.over(source), &want, &Query::new(tc.draw(structure())));
}

#[hegel::test(test_cases = 200)]
fn a_snapshot_plus_the_deltas_since_is_a_fresh_snapshot(tc: TestCase) {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    let mut model = BTreeMap::new();
    run(&mut sidebar, &mut model, &tc.draw(gs::vecs(op()).max_size(20)));
    let mut copy = Vec::new();
    let mut since = sidebar.subjects().snapshot(&mut copy);
    // A narrowed source to one kind, kept by polling.
    let kind: &str = tc.draw(gs::sampled_from(vec!["agent", "convoy", "project"]));
    let mut agents = Narrowed::kind(kind);
    let (mut deltas, mut narrowed) = (Vec::new(), Vec::new());
    assert_eq!(agents.poll(sidebar.subjects(), &mut deltas, &mut narrowed), Polled::Snapshot);
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(3)) {
        run(&mut sidebar, &mut model, &tc.draw(gs::vecs(op()).max_size(20)));
        let source = sidebar.subjects();
        since = source.deltas(since, &mut deltas).expect("the journal reaches back");
        apply(&mut copy, &deltas);
        let mut fresh = Vec::new();
        source.snapshot(&mut fresh);
        assert_eq!(copy, fresh);

        assert_eq!(agents.poll(source, &mut deltas, &mut Vec::new()), Polled::Deltas);
        apply(&mut narrowed, &deltas);
        agents.over(source).snapshot(&mut fresh);
        assert_eq!(narrowed, fresh);
        assert!(fresh.iter().all(|i| i.values[FIELD_KIND.0 as usize] == texts([kind])));
    }
    let source = sidebar.subjects();
    assert_eq!(source.deltas(since, &mut deltas), Some(since));
    assert!(deltas.is_empty());
}

#[test]
fn verbs_are_the_workspace_actions_on_a_subject() {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    let agent = subject(5);
    sidebar.feed(0, [patch(5, Some(&Facts { label: Some(0), state: None, badges: vec![], number: None, parent: None }))]);
    let id = subject_id(&agent);
    let verbs = sidebar.subject_verbs(id);
    assert!(verbs.contains(&SubjectVerb::Activate));
    // A live subject has not ended: removing it as ended would be refused.
    assert!(!verbs.contains(&SubjectVerb::RemoveEnded));
    assert_eq!(SubjectVerb::Activate.intent(agent.clone()), Intent::Activate { entity: agent.clone() });
    assert_eq!(SubjectVerb::RemoveEnded.name(), "remove-ended");
    // The verb is the intent: the same receipt as sending it.
    let mut direct = Sidebar::new(CONFIG).unwrap();
    direct.feed(0, [patch(5, Some(&Facts { label: Some(0), state: None, badges: vec![], number: None, parent: None }))]);
    let by_verb = sidebar.invoke_subject_verb(id, SubjectVerb::RemoveEnded);
    let by_intent = direct.apply_intent(Intent::RemoveEnded { entity: agent });
    assert_eq!(by_verb, by_intent);
    assert!(matches!(sidebar.invoke_subject_verb(Key(1), SubjectVerb::Activate), IntentReceipt::Refused { .. }));
    assert!(sidebar.subject_verbs(Key(1)).is_empty());
}

#[test]
fn removed_subjects_leave_and_their_kinds_with_them() {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    let before = sidebar.subjects().description().kinds.clone();
    sidebar.feed(0, [patch(6, Some(&Facts { label: None, state: None, badges: vec![], number: None, parent: None }))]);
    assert!(!before.contains(&"agent".to_owned()));
    assert!(sidebar.subjects().description().kinds.contains(&"agent".to_owned()));
    let since = sidebar.subjects().version();
    sidebar.feed(0, [patch(6, None)]);
    let mut deltas = Vec::new();
    sidebar.subjects().deltas(since, &mut deltas).unwrap();
    assert_eq!(deltas, vec![Delta::Remove(subject_id(&subject(6)))]);
    assert_eq!(sidebar.subjects().description().kinds, before);
}

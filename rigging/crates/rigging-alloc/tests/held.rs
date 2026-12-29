//! What a part claims, against what the allocator counts as freed when it is dropped.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    hint::black_box,
    sync::Arc,
};

use rigging_alloc::{
    CountingAllocator, counted,
    held::{Built, Figure, HeapBytes, Holds, Parts, Table, Tree, TreeSet, contents, register, report},
};

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn freed(value: impl HeapBytes) -> (usize, usize) {
    let claimed = value.heap_bytes();
    let ((), counts) = counted(|| drop(black_box(value)));
    (claimed, usize::try_from(counts.live_bytes().unsigned_abs()).expect("a size"))
}

#[track_caller]
fn exact(value: impl HeapBytes) {
    let (claimed, freed) = freed(value);
    assert_eq!(claimed, freed);
    assert!(freed > 0);
}

#[track_caller]
fn near(value: impl HeapBytes) {
    let (claimed, freed) = freed(value);
    assert!(claimed.abs_diff(freed) * 10 <= freed, "claimed {claimed}, freed {freed}");
}

fn names(count: usize) -> impl Iterator<Item = String> {
    // In no order.
    (0..count).map(|at| {
        let mixed = (at + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mixed = (mixed ^ mixed >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        format!("name-{:x}", mixed ^ mixed >> 27)
    })
}

#[derive(HeapBytes)]
struct Record {
    name: String,
    _version: u64,
    tags: Vec<Tag>,
    #[heap(skip)]
    _elsewhere: Arc<str>,
    #[heap(with = twice)]
    doubled: (Box<str>, Box<str>),
}

#[derive(HeapBytes)]
enum Tag {
    None,
    Named(String),
    Pair { left: Box<str>, right: Option<Box<Record>> },
}

fn twice(both: &(Box<str>, Box<str>)) -> usize {
    both.0.len() + both.1.len()
}

fn record(name: &str, elsewhere: &Arc<str>) -> Record {
    let inner = Record {
        name: name.to_owned(),
        _version: 1,
        tags: vec![Tag::Named("inner".to_owned())],
        _elsewhere: Arc::clone(elsewhere),
        doubled: ("a".into(), "bc".into()),
    };
    let mut tags = Vec::with_capacity(9);
    tags.extend([Tag::None, Tag::Named(name.repeat(3)), Tag::Pair { left: name.into(), right: Some(Box::new(inner)) }]);
    Record { name: name.to_owned(), _version: 2, tags, _elsewhere: Arc::clone(elsewhere), doubled: ("left".into(), "right".into()) }
}

#[test]
fn a_value_holds_what_dropping_it_frees() {
    let elsewhere: Arc<str> = "held elsewhere".into();
    exact(record("a record", &elsewhere));
    exact(Arc::new(record("a shared record", &elsewhere)));
    exact(Arc::<str>::from("a shared string"));
    exact(names(40).collect::<VecDeque<_>>());
    exact(names(40).collect::<Vec<_>>().into_boxed_slice());
    for count in [1, 3, 4, 7, 8, 14, 15, 28, 29, 1000] {
        exact(names(count).zip(0_u32..).collect::<HashMap<_, _>>());
        exact((0..count as u8 as u16).collect::<HashSet<_>>());
        exact(names(count).map(|name| (name, 0_u128)).collect::<HashMap<_, _>>());
    }
    for count in [1, 11] {
        exact(names(count).zip(0_u8..).collect::<BTreeMap<_, _>>());
        exact(names(count).collect::<BTreeSet<_>>());
    }
    // Past one node the count of them is reckoned.
    for count in [200, 500, 5000] {
        let mut set = BTreeSet::new();
        for name in names(count) {
            set.insert(name);
        }
        near(set);
    }
}

#[test]
fn a_counted_map_keeps_its_figure_as_it_changes() {
    let mut tree = Tree::default();
    let mut table = Table::default();
    let mut set = TreeSet::default();
    for (at, name) in names(3000).enumerate() {
        tree.insert(name.clone(), name.repeat(2));
        table.insert(name.clone(), vec![at]);
        set.insert((at, name.clone()));
        if at % 3 == 0 {
            // Replaced, changed, inserted again.
            tree.insert(name.clone(), String::new());
            table.change(&name, |value| value.resize(9, 0));
            assert!(!set.insert((at, name.clone())));
        }
        if at % 5 == 0 {
            assert!(tree.remove(&name).is_some() && tree.remove(&name).is_none());
            assert!(table.remove(&name).is_some());
            assert!(set.remove(&(at, name.clone())) && !set.remove(&(at, name)));
        }
    }
    assert_eq!((tree.len(), table.len(), set.len()), (2400, 2400, 2400));
    exact(tree);
    exact(table);
    exact(set);
}

struct Names(Vec<String>);

impl Holds for Names {
    fn held(&self, parts: &mut Parts) {
        parts.add("names", self.0.heap_bytes(), self.0.len());
    }
}

// One test, as a report is of the whole process.
#[test]
fn a_report_gives_every_part_there_is_and_what_none_claims() {
    let part = |name: &str| report().parts.into_iter().find(|part| part.name == name).map(|part| (part.bytes, part.items));
    let held = Arc::new(Names(names(10).collect()));
    let again = Arc::new(Names(names(5).collect()));
    register(&held);
    register(&again);
    let bytes = |names: &Names| i64::try_from(names.0.heap_bytes()).expect("a size");
    assert_eq!(part("names"), Some((bytes(&held) + bytes(&again), Some(15))), "parts of one name add up");
    drop(again);
    assert_eq!(part("names"), Some((bytes(&held), Some(10))));
    drop(held);
    assert_eq!(part("names"), None);

    let answers = Figure::new("answers");
    let first = answers.claim(1000, 1);
    let second = answers.claim(500, 2);
    assert_eq!(part("answers"), Some((1500, Some(3))));
    drop(first);
    assert_eq!(part("answers"), Some((500, Some(2))));
    drop((second, answers));
    assert_eq!(part("answers"), None);

    let (built, counts) = counted(|| Built::new("built", Vec::len, || names(100).collect::<Vec<_>>()));
    let claimed = i64::try_from(built.capacity() * size_of::<String>() + contents(&*built)).expect("a size");
    assert_eq!(part("built"), Some((claimed, Some(100))));
    assert!(counts.live_bytes() >= claimed);

    let report = report();
    let total = report.total.expect("this program counts");
    assert_eq!(report.unclaimed(), Some(total - report.claimed()));
    assert!(total > claimed);
    let over = Figure::new("more than there is");
    over.set(1 << 40, 1);
    let report = rigging_alloc::held::report();
    assert_eq!(report.parts[0].name, "more than there is", "most bytes first");
    assert!(report.unclaimed().expect("counted") < 0, "never clipped");
}

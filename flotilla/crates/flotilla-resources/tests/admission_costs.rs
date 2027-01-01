//! What reading some fields of a stored admission document takes: the readers written by hand for
//! them, the one reader walking [`AdmissionDocument`]'s table, and decoding the whole (#4539). A
//! target of its own, with one test, since it counts the allocations of the whole process. The
//! times are printed, and mean something in an optimised build alone:
//!
//! ```text
//! buck2 build -c flotilla.release=true //flotilla:flotilla-resources-test-admission_costs --show-full-output
//! <the path it prints> --nocapture
//! ```

use std::{borrow::Cow, collections::BTreeMap, hint::black_box, time::Instant};

use flotilla_cbor::{from_slice, from_slice_seed, to_vec, DEFAULT_LIMITS};
use flotilla_protocol::{CanonicalHostId, PlacementDecision};
use flotilla_resources::{
    convoy::admission::{admitted_works, AdmissionDocument},
    convoy_records::WorkPlacement,
};
use flotilla_schema::shape::{read, read_cell, Cell, HasShape, Paths, Shaped};
use serde_json::json;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

/// The size of a real one: three vessels of two crew with prompts, two of them pinned, and a brief.
fn document() -> AdmissionDocument {
    let pinned = AdmissionDocument::decode("c", include_bytes!("../src/convoy/fixtures/admission-document-v1.cbor")).expect("pinned");
    let mut value = serde_json::to_value(pinned).expect("a document");
    let decision = |host: &str| {
        json!({"kind": "docker", "target_host": {"ref": host, "display_name": host}, "minimal_alternatives": ["a", "b"],
            "refused_candidates": [{"kind": "k8s", "target_host": {"ref": "kiwi", "display_name": "kiwi"}, "reason": "no room"}]})
    };
    let vessels = value["workflow_snapshot"]["vessels"].as_array_mut().expect("vessels");
    let mut vessel = vessels.pop().expect("a vessel");
    let member = vessel["crew"][0].clone();
    vessel["crew"].as_array_mut().expect("crew").push(member);
    for name in ["work", "review", "land"] {
        vessel["name"] = json!(name);
        vessels.push(vessel.clone());
    }
    value["placement_decision"] = decision("feta");
    value["vessel_placements"] = json!({"review": {"kind_ref": "docker", "decision": decision("kiwi")}});
    value["ensure_admission"] = json!({"project_ref": "flotilla", "role": "governor", "repositories": ["flotilla"]});
    value["role"] = json!("coder");
    value["instruction"] = json!("Do what the issue says, and show it. ".repeat(160));
    serde_json::from_value(value).expect("a document")
}

/// One read's time, and what it allocated: how many times, and how many bytes.
fn cost(name: &str, mut read: impl FnMut()) -> (u64, u64) {
    const RUNS: u32 = 500;
    const BATCHES: u32 = 20;
    read();
    let before = rigging_alloc::process().sum();
    let batch = |_| {
        let started = Instant::now();
        (0..RUNS).for_each(|_| read());
        started.elapsed() / RUNS
    };
    // The quickest of several batches is the one the rest of the machine disturbed least.
    let time = (0..BATCHES).map(batch).min().expect("a batch");
    let spent = rigging_alloc::process().sum().since(&before);
    let runs = u64::from(RUNS * BATCHES);
    let each = (spent.allocations / runs, spent.allocated_bytes / runs);
    println!("{name:<58} {:>8.2} us {:>5} allocations {:>7} bytes", time.as_secs_f64() * 1e6, each.0, each.1);
    each
}

fn picked<'d>(document: &'d [u8], paths: &[&str], found: &mut dyn FnMut(usize, Option<&str>, Cell<'d>)) {
    let paths = Paths::new(AdmissionDocument::SHAPE, paths).expect("paths");
    from_slice_seed(document, &DEFAULT_LIMITS, paths.seed(found)).expect("reads")
}

const STANDING: &[&str] = &["ensure_admission.role"];
const WORKS: &[&str] =
    &["workflow_snapshot.vessels.name", "placement_decision.target_host.ref", "vessel_placements.decision.target_host.ref"];

/// What `admitted_works` answers, through the table.
fn works(document: &[u8]) -> Vec<WorkPlacement> {
    let (mut names, mut convoy, mut pins) = (Vec::new(), None, BTreeMap::new());
    picked(document, WORKS, &mut |path, key, cell| match (path, key) {
        (0, _) => names.push(String::build(cell).expect("a name")),
        (1, _) => convoy = Some(CanonicalHostId::build(cell).expect("a host")),
        (_, key) => {
            pins.insert(key.expect("a vessel").to_owned(), CanonicalHostId::build(cell).expect("a host"));
        }
    });
    names.into_iter().map(|name| WorkPlacement { host: pins.remove(&name).or_else(|| convoy.clone()), name }).collect()
}

struct AsShaped<T>(std::marker::PhantomData<T>);
impl<'de, T: Shaped> serde::de::DeserializeSeed<'de> for AsShaped<T> {
    type Value = T;
    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<T, D::Error> {
        read(deserializer)
    }
}

struct AsCell;
impl<'de> serde::de::DeserializeSeed<'de> for AsCell {
    type Value = Cell<'de>;
    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<Cell<'de>, D::Error> {
        read_cell(AdmissionDocument::SHAPE, deserializer)
    }
}

// Behaviour: fields read through the table are what the whole decodes to and what the readers
// written by hand answer, and reading them in place allocates less than either.
#[test]
fn fields_are_read_through_the_table_for_less() {
    let whole = document();
    let bytes = whole.encode().expect("canonical");
    let decision = whole.placement_decision.clone().expect("placed");
    let decision_bytes = to_vec(&decision, &DEFAULT_LIMITS).expect("canonical");
    println!("a document of {} bytes; a placement decision of {}", bytes.len(), decision_bytes.len());

    let checked =
        cost("the CBOR checks every reader here makes first", || flotilla_cbor::check(black_box(&bytes), &DEFAULT_LIMITS).expect("CBOR"));

    let mut standing = None;
    picked(&bytes, STANDING, &mut |_, _, cell| standing = Some(cell));
    assert_eq!(standing, Some(Cell::Text(Cow::Borrowed("governor"))));
    let hand =
        cost("one nested field: by hand", || drop(black_box(AdmissionDocument::standing_role_in("c", black_box(&bytes)).expect("reads"))));
    let table = cost("one nested field: table, borrowed", || picked(black_box(&bytes), STANDING, &mut |_, _, cell| drop(black_box(cell))));
    assert!(table.0 < hand.0, "nothing is allocated for the field: {table:?}, by hand {hand:?}");
    assert_eq!(table, checked, "nor for the walk to it");

    assert_eq!(Some(works(&bytes)), admitted_works(&bytes));
    let hand = cost("three fields, one pass: by hand", || drop(black_box(admitted_works(black_box(&bytes)))));
    let built = cost("three fields, one pass: table, the same answer", || drop(black_box(works(black_box(&bytes)))));
    let table =
        cost("three fields, one pass: table, borrowed", || picked(black_box(&bytes), WORKS, &mut |_, _, cell| drop(black_box(cell))));
    assert!(built.0 <= hand.0, "{built:?}, by hand {hand:?}");
    assert_eq!(table, checked);

    cost("the whole: serde, built", || drop(black_box(AdmissionDocument::decode("c", black_box(&bytes)).expect("decodes"))));
    cost("the whole: table, as borrowed cells, not built", || {
        drop(black_box(from_slice_seed(black_box(&bytes), &DEFAULT_LIMITS, AsCell).expect("reads")))
    });
    let shaped = || from_slice_seed(black_box(&decision_bytes), &DEFAULT_LIMITS, AsShaped::<PlacementDecision>(std::marker::PhantomData));
    assert_eq!(shaped().expect("reads"), decision);
    cost("a whole placement decision: serde, built", || {
        drop(black_box(from_slice::<PlacementDecision>(black_box(&decision_bytes), &DEFAULT_LIMITS).expect("reads")))
    });
    cost("a whole placement decision: table, built", || drop(black_box(shaped().expect("reads"))));
}

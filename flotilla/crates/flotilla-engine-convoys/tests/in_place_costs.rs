//! What a read in place allocates: nothing, for an index lookup and for the readers that answer yes or
//! no. A target of its own, since it counts the whole process's allocations.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicU64, Ordering},
};

use flotilla_engine_convoys::reads::{holds_vessel, over, Over};
use flotilla_schema::{
    read::{EngineRead, RefIn},
    ReadError, State, Timestamp,
};
use flotilla_schema_sqlite::Store;
use flotilla_schema_sqlite_testkit::{convoy, engine::resource, origin, registry, states::BothStates};
use flotilla_state_machines::{
    machines::{
        convoy::{Convoy, ConvoyId, ConvoyState, Priority, VesselClass},
        lifecycle::{Ending, LifecycleState},
        vessel::{Vessel, VesselSpec},
    },
    placement::{Host, Lease, Request},
    Resource,
};

/// Counts every allocation; each call goes on to [`System`].
struct Counting;
static MADE: AtomicU64 = AtomicU64::new(0);

// SAFETY: every operation is `System`'s, with the arguments it was given.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        MADE.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        MADE.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const HERE: &str = "here";
const CONVOYS: u64 = 200;

fn a_convoy(n: u64) -> Resource<Convoy> {
    let state = match n % 4 {
        0 => ConvoyState::Open { retired_duties: Default::default() },
        1 => ConvoyState::Delivered { retired_duties: Default::default(), disposition: "merged".into() },
        _ => ConvoyState::Retired,
    };
    resource(convoy::sample().spec().clone(), State::new(state, Timestamp(n as i64)))
}

fn a_vessel(n: u64) -> Resource<Vessel> {
    let request = Request {
        convoy: ConvoyId::new(format!("c{n}#{n}"), HERE),
        class: VesselClass::new("small"),
        shape: Default::default(),
        priority: Priority(1),
    };
    let spec = VesselSpec { launch: n, ..VesselSpec::of(format!("c{n}-work"), Lease { request, host: Host::new("h") }) };
    // One ended unreleased of a convoy that delivered, so the reader looks at every one.
    let ending = if n % 4 == 1 { Ending::Lost } else { Ending::Released };
    resource(spec, State::new(LifecycleState::Gone { ending }, Timestamp(n as i64)))
}

// Behaviour: in memory, an index lookup, whether a home holds a vessel and whether a convoy is over
// allocate nothing, however many records they pass.
#[test]
fn a_yes_or_no_read_in_memory_allocates_nothing() {
    let mut store = Store::in_memory(HERE, registry()).expect("a store");
    let mut write = store.write().expect("write");
    for n in 0..CONVOYS {
        write.insert(&format!("c{n}#{n}"), &a_convoy(n), &origin()).expect("insert");
        write.insert(&format!("c{n}-work#{n}"), &a_vessel(n), &origin()).expect("insert");
    }
    write.commit().expect("commit");
    let states = BothStates::of(&mut store, &registry());
    let read = states.memory();
    let ask = || {
        let looked_up = read.walk(VesselSpec::by_launch(RefIn::new("c8#8", HERE), "c8-work")).expect("a lookup").count();
        let held = holds_vessel(&read, HERE, |_, _| Ok::<_, ReadError>(false)).expect("an answer");
        (looked_up, held, over(&read, "c8#8", HERE).expect("an answer"), over(&read, "c9#9", HERE).expect("an answer"))
    };
    let expected = (1, false, Some(Over::Open), Some(Over::Ended));
    assert_eq!(ask(), expected);
    let before = MADE.load(Ordering::Relaxed);
    let answers = ask();
    let made = MADE.load(Ordering::Relaxed) - before;
    assert_eq!((answers, made), (expected, 0));
}

//! What the allocator counts, with it installed.
//!
//! The process's totals take in the test harness's own threads, so the tests that read them
//! allocate far more than those do, or run alone.

use std::{
    sync::{Arc, Barrier, Mutex, MutexGuard, PoisonError},
    thread,
};

use rigging_alloc::{CountingAllocator, Counts, Stretch, most_held, process, set_inside, start_stretch, thread as counted};

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// One test at a time: they compare the whole process's totals.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn during(work: impl FnOnce()) -> Counts {
    let before = counted().expect("a slot").sum();
    work();
    counted().expect("a slot").sum().since(&before)
}

#[test]
fn each_call_counts_the_size_asked_for() {
    let _alone = alone();
    let counts = during(|| drop(std::hint::black_box(Vec::<u8>::with_capacity(1000))));
    assert_eq!(counts, Counts { allocations: 1, allocated_bytes: 1000, frees: 1, freed_bytes: 1000 });

    let counts = during(|| drop(std::hint::black_box(vec![0_u8; 3000])));
    assert_eq!(counts, Counts { allocations: 1, allocated_bytes: 3000, frees: 1, freed_bytes: 3000 }, "zeroed");

    let counts = during(|| {
        let mut grown = std::hint::black_box(Vec::<u8>::with_capacity(100));
        grown.reserve_exact(700);
        drop(std::hint::black_box(grown));
    });
    assert_eq!(counts, Counts { allocations: 2, allocated_bytes: 800, frees: 2, freed_bytes: 800 }, "a resize is a new block and a free");
}

#[test]
fn a_thread_counts_in_the_half_it_picked() {
    let _alone = alone();
    let before = counted().expect("a slot");
    let first = std::hint::black_box(vec![1_u8; 100]);
    set_inside(true);
    let second = std::hint::black_box(vec![1_u8; 200]);
    drop(first);
    set_inside(false);
    drop(second);
    let after = counted().expect("a slot");
    assert_eq!(after.inside.since(&before.inside), Counts { allocations: 1, allocated_bytes: 200, frees: 1, freed_bytes: 100 });
    assert_eq!(after.outside.since(&before.outside), Counts { allocations: 1, allocated_bytes: 100, frees: 1, freed_bytes: 200 });
}

/// More threads than there are slots, a few at a time: each ends and leaves its slot, and its
/// counts, to a later one.
#[test]
fn the_totals_keep_what_ended_threads_counted() {
    const EACH: u64 = 1 << 20;
    let _alone = alone();
    let before = process().sum();
    for _ in 0..400 {
        let threads = [(); 4].map(|()| {
            thread::spawn(|| {
                let slot = counted().is_some();
                drop(std::hint::black_box(vec![1_u8; EACH as usize]));
                slot
            })
        });
        for thread in threads {
            assert!(thread.join().expect("thread") || cfg!(not(unix)), "slots are given up as threads end");
        }
    }
    let counts = process().sum().since(&before);
    let bytes = 1600 * EACH;
    assert!((bytes..bytes + bytes / 100).contains(&counts.allocated_bytes), "{counts:?}");
    assert!((bytes..bytes + bytes / 100).contains(&counts.freed_bytes), "{counts:?}");
}

/// Threads past the last slot are still counted, together.
#[test]
fn threads_without_a_slot_are_counted_outside() {
    const THREADS: usize = 1100;
    const EACH: u64 = 1 << 16;
    let _alone = alone();
    let before = process();
    let (started, finish) = (Arc::new(Barrier::new(THREADS + 1)), Arc::new(Barrier::new(THREADS + 1)));
    let threads = (0..THREADS)
        .map(|_| {
            let (started, finish) = (Arc::clone(&started), Arc::clone(&finish));
            thread::Builder::new()
                .stack_size(64 * 1024)
                .spawn(move || {
                    set_inside(true);
                    let slot = counted().is_some();
                    drop(std::hint::black_box(vec![1_u8; EACH as usize]));
                    set_inside(false);
                    started.wait();
                    finish.wait();
                    slot
                })
                .expect("spawn")
        })
        .collect::<Vec<_>>();
    started.wait();
    let after = process();
    finish.wait();
    let without = threads.into_iter().map(|thread| thread.join().expect("thread")).filter(|slot| !slot).count() as u64;
    assert!(without >= (THREADS - 1024) as u64, "{without} threads had no slot");
    assert_eq!(after.inside.since(&before.inside).allocated_bytes, (THREADS as u64 - without) * EACH);
    assert!(after.outside.since(&before.outside).allocated_bytes >= without * EACH);
}

#[test]
fn a_stretch_keeps_the_most_it_held_at_once() {
    let _alone = alone();
    let earlier = std::hint::black_box(vec![1_u8; 5000]);
    start_stretch(true, 0);
    let first = std::hint::black_box(vec![1_u8; 1000]);
    let second = std::hint::black_box(vec![1_u8; 700]);
    drop(first);
    let third = std::hint::black_box(vec![1_u8; 200]);
    assert!(most_held() >= 1700, "while the thread is still in it");
    assert_eq!(start_stretch(true, 900), Stretch { held: 900, most_held: 1700 });
    drop((second, third, earlier));
    let fourth = std::hint::black_box(vec![1_u8; 600]);
    assert_eq!(start_stretch(false, 0), Stretch { held: 600, most_held: 900 }, "from 900, and never below zero");
    drop(fourth);
    assert_eq!(most_held(), 0, "no thread is inside");
    drop(std::hint::black_box(vec![1_u8; 1 << 20]));
    assert_eq!(most_held(), 0, "a stretch outside is not told");
    assert_eq!(start_stretch(false, 0).most_held, 1 << 20, "but is measured, like any other");
    assert_eq!(start_stretch(false, 0).most_held, 0, "from nothing each time");
}

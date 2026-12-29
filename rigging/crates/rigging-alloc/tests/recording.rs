//! What a recording finds, with the allocator installed.

use std::{
    hint::black_box,
    sync::{Mutex, MutexGuard, PoisonError},
    thread,
};

use rigging_alloc::{
    CountingAllocator,
    sampling::{Estimate, start, stop},
};

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// One recording at a time.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What was allocated, and what is held, in blocks of `size` where each is sampled: the test
/// harness's own threads allocate too, in other sizes. Told apart by their stacks, which a
/// recording has only on Unix.
#[cfg(unix)]
fn of_size(recorded: &rigging_alloc::sampling::Recorded, size: u64) -> (Estimate, Estimate) {
    let stacks = recorded.stacks.iter().filter(|stack| stack.allocated.bytes == stack.allocated.blocks * size);
    stacks.fold(Default::default(), |(allocated, held): (Estimate, Estimate), stack| {
        let sum = |a: Estimate, b: Estimate| Estimate { blocks: a.blocks + b.blocks, bytes: a.bytes + b.bytes };
        (sum(allocated, stack.allocated), sum(held, stack.held))
    })
}

#[inline(never)]
fn block(size: usize) -> Vec<u8> {
    black_box(Vec::with_capacity(size))
}

#[cfg(unix)]
#[test]
fn what_is_not_freed_is_held() {
    const SIZE: usize = 77_777;
    let _alone = alone();
    let before = block(SIZE);
    assert!(start(1));
    assert!(!start(1), "one recording at a time");
    drop(before);
    let mut kept = (0..10).map(|_| block(SIZE)).collect::<Vec<_>>();
    kept.truncate(6);
    // Freed by another thread than allocated it.
    let moved = kept.pop();
    thread::spawn(move || drop(moved)).join().expect("thread");
    let recorded = stop().expect("a recording");
    let size = SIZE as u64;
    assert_eq!(of_size(&recorded, size), (Estimate { blocks: 10, bytes: 10 * size }, Estimate { blocks: 5, bytes: 5 * size }));
    assert_eq!(recorded.not_followed, 0);
    assert!(stop().is_none());
}

#[cfg(unix)]
#[test]
fn a_grown_block_is_held_at_its_last_size() {
    let _alone = alone();
    assert!(start(1));
    let mut grown = block(55_555);
    grown.reserve_exact(66_666);
    let recorded = stop().expect("a recording");
    let held = |size| of_size(&recorded, size).1.blocks;
    assert_eq!((held(55_555), held(66_666)), (0, 1));
    drop(grown);
}

/// Blocks far smaller and far larger than the interval between samples both add up to about what
/// was allocated.
#[test]
fn samples_stand_for_all_that_was_allocated() {
    const EVERY: u64 = 64 * 1024;
    let _alone = alone();
    for (size, blocks) in [(256_usize, 400_000_u64), (1 << 20, 400)] {
        assert!(start(EVERY));
        let threads = [(); 4].map(|()| thread::spawn(move || (0..blocks / 4).for_each(|_| drop(block(size)))));
        threads.into_iter().for_each(|thread| thread.join().expect("thread"));
        let recorded = stop().expect("a recording");
        let sum = |of: fn(&Estimate) -> u64| recorded.stacks.iter().map(|stack| of(&stack.allocated)).sum::<u64>() as f64;
        let bytes = (size as u64 * blocks) as f64;
        // About 1,600 samples or 400: a tenth is over twice what chance gives the first.
        assert!((sum(|e| e.bytes) / bytes - 1.0).abs() < 0.15, "{size}: {} of {bytes}", sum(|e| e.bytes));
        assert!((sum(|e| e.blocks) / blocks as f64 - 1.0).abs() < 0.15, "{size}: {} of {blocks}", sum(|e| e.blocks));
        assert!(recorded.stacks.iter().map(|stack| stack.held.bytes).sum::<u64>() < bytes as u64 / 20);
    }
}

/// Recordings start and stop while other threads allocate and free without pause.
#[test]
fn recordings_come_and_go_while_threads_allocate() {
    let _alone = alone();
    let going = std::sync::atomic::AtomicBool::new(true);
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                while going.load(std::sync::atomic::Ordering::Relaxed) {
                    let blocks = (1..50).map(|size| block(size * 16)).collect::<Vec<_>>();
                    drop(blocks);
                }
            });
        }
        for _ in 0..50 {
            assert!(start(1024));
            thread::yield_now();
            let recorded = stop().expect("a recording");
            assert!(recorded.stacks.iter().all(|stack| stack.held.bytes <= stack.allocated.bytes));
        }
        going.store(false, std::sync::atomic::Ordering::Relaxed);
    });
}

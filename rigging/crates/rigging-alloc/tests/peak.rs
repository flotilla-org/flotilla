//! Its own target: the peak is the process's, so its one test owns it.

#[global_allocator]
static ALLOCATOR: rigging_alloc::PeakAllocator = rigging_alloc::PeakAllocator;

#[test]
fn the_peak_is_the_most_held_at_once_since_the_reset() {
    const MB: usize = 1 << 20;
    let near = |bytes: usize| bytes as i64..bytes as i64 + 100_000;
    drop(vec![0_u8; 8 * MB]);
    let held = vec![0_u8; MB];
    rigging_alloc::reset_peak();
    let base = rigging_alloc::peak_bytes();
    (0..3).for_each(|_| drop(vec![0_u8; 2 * MB]));
    assert!(near(2 * MB).contains(&(rigging_alloc::peak_bytes() - base)), "freed blocks do not add up");
    let mut grown = Vec::<u8>::with_capacity(2 * MB);
    grown.reserve_exact(3 * MB);
    assert!(near(5 * MB).contains(&(rigging_alloc::peak_bytes() - base)), "a resize holds both blocks");
    let (_, counted) = rigging_alloc::counted(|| drop(vec![0_u8; MB]));
    assert_eq!((counted.allocations, counted.live_bytes()), (1, 0), "it counts as the other does");
    drop((held, grown));
}

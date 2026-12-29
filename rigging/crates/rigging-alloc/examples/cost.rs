//! What counting adds to an allocation and its free, and what a recording adds to that while it is
//! made: `buck2 run -c flotilla.release=true //rigging:rigging-alloc-example-cost`.
//!
//! Each round times the system allocator and the counting one in turn; the figure is the lowest of
//! the rounds, the one least disturbed by whatever else the machine did.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    time::Instant,
};

use rigging_alloc::{CountingAllocator, sampling};

const CALLS: u32 = 2_000_000;

fn nanoseconds(allocator: &impl GlobalAlloc, layout: Layout) -> f64 {
    let began = Instant::now();
    for _ in 0..CALLS {
        // SAFETY: the layout has a size, and the block is freed once with the layout it was made with.
        unsafe {
            let block = black_box(allocator.alloc(black_box(layout)));
            allocator.dealloc(block, layout);
        }
    }
    began.elapsed().as_secs_f64() * 1e9 / f64::from(CALLS)
}

fn main() {
    println!("{:>8} {:>10} {:>10} {:>10} {:>12}", "bytes", "system ns", "counted ns", "added ns", "recording ns");
    for size in [16, 64, 256, 4096, 65536] {
        let layout = Layout::from_size_align(size, 8).expect("layout");
        let (mut system, mut counted) = (f64::MAX, f64::MAX);
        for _ in 0..15 {
            system = system.min(nanoseconds(&System, layout));
            counted = counted.min(nanoseconds(&CountingAllocator, layout));
        }
        assert!(sampling::start(512 * 1024), "a recording is being made already");
        let recorded = (0..15).map(|_| nanoseconds(&CountingAllocator, layout)).fold(f64::MAX, f64::min);
        sampling::stop();
        println!("{size:>8} {system:>10.2} {counted:>10.2} {:>10.2} {recorded:>12.2}", counted - system);
    }
}

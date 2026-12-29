//! Run alone in release mode so allocation counts exclude GPU and test workers.
use prism_panels::study::Prepared;
use std::time::Instant;
#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

fn main() {
    use std::hint::black_box;
    let panel = Prepared::parse(include_str!("../src/study.json")).unwrap();
    let held = panel.sample([0.5; 6], [0.; 15]);
    let mut elapsed = [0u64; 1000];
    let mut before = rigging_alloc::Counts::default();
    for n in 0..1100 {
        if n == 100 {
            before = rigging_alloc::process().sum();
        }
        let start = Instant::now();
        let amount = black_box((n % 100) as f32 / 100.);
        let next = panel.sample([amount; 6], [1.; 15]);
        let hit = black_box(&held)
            .pick_cap_mm(4, [-154., 25., 0.], [0., -1., 0.])
            .unwrap();
        let (id, point) = hit.resolve(&4, black_box(&next)).unwrap();
        assert_eq!(id, "strip-1");
        assert_eq!(point[2], -72. + amount * 144.);
        assert!(hit.resolve(&5, &next).is_none());
        if n >= 100 {
            elapsed[n - 100] = start.elapsed().as_nanos() as u64;
        }
    }
    let made = rigging_alloc::process().sum().since(&before);
    let (count, bytes) = (made.allocations, made.allocated_bytes);
    elapsed.sort_unstable();
    println!(
        "1000 samples and delayed picks, {count} allocations, {bytes} bytes, p50 {} ns, p95 {} ns",
        elapsed[500], elapsed[950]
    );
    assert_eq!((count, bytes), (0, 0));
}

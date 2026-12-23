//! Run alone in release mode so allocation counts exclude GPU and test workers.
use prism_panels::study::Prepared;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};
struct Count;
static N: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);
// SAFETY: Only the system allocator owns memory. Accounting uses atomics
// without allocating or touching the returned pointer.
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        N.fetch_add(1, Relaxed);
        BYTES.fetch_add(l.size(), Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static COUNT: Count = Count;

fn main() {
    use std::hint::black_box;
    let panel = Prepared::parse(include_str!("../src/study.json")).unwrap();
    let held = panel.sample([0.5; 6], [0.; 15]);
    let mut elapsed = [0u64; 1000];
    for n in 0..1100 {
        if n == 100 {
            N.store(0, Relaxed);
            BYTES.store(0, Relaxed);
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
    let count = N.load(Relaxed);
    let bytes = BYTES.load(Relaxed);
    elapsed.sort_unstable();
    println!(
        "1000 samples and delayed picks, {count} allocations, {bytes} bytes, p50 {} ns, p95 {} ns",
        elapsed[500], elapsed[950]
    );
    assert_eq!((count, bytes), (0, 0));
}

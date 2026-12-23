//! Release probe for the contact-only path. Run in a separate process to
//! keep allocator counts independent of the test runner and GPU workers.
use prism_world::{swell, Ground, Input, World, RACE};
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
    for (name, r) in [
        ("hulls", &swell::COURSE),
        ("race", &RACE),
        ("mounted", &RACE),
        ("double", &RACE),
    ] {
        for (mode, step) in [("steady", 1), ("repeat", 0), ("skip", 2)] {
            let mut world = World::default();
            if matches!(name, "mounted" | "double") {
                world.select(r, &[&prism_world::TOUCH]).unwrap();
                world
                    .mount_behaviour(r, "first", &prism_world::COUPES)
                    .unwrap();
                if name == "double" {
                    let other = world
                        .mount_behaviour(r, "second", &prism_world::COUPES)
                        .unwrap();
                    world.drive(other).unwrap().channels[2] = Some(0.7);
                }
            }
            let mut times = [0u64; 300];
            let mut tick = 0;
            for i in 0..500 {
                tick += if i < 200 { 1 } else { step };
                let input = Input {
                    state: [tick as f32 / 60., 0., 0., 0., 0., 0., 0., 0.],
                    fingers: [None; 2],
                    ground: if name == "hulls" {
                        Ground::sea(&[0.; 256], &[[0.; 3]; 256])
                    } else {
                        Ground::road(&[0.; 256])
                    },
                };
                if i == 200 {
                    N.store(0, Relaxed);
                    BYTES.store(0, Relaxed);
                }
                let t = Instant::now();
                world.advance_hidden(r, &input, &[], &[], false);
                if i >= 200 {
                    times[i - 200] = t.elapsed().as_nanos() as u64;
                }
            }
            times.sort_unstable();
            println!(
                "{} {} allocations={} bytes={} p50={}ns p95={}ns",
                name,
                mode,
                N.load(Relaxed),
                BYTES.load(Relaxed),
                times[150],
                times[285]
            );
        }
    }
}

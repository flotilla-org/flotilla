//! What counting allocations by span adds to a span: a poll of one (entered and left), and one
//! made, entered, left and closed.
//!
//! `buck2 run -c flotilla.release=true //flotilla:flotilla-tracing-example-span_cost`

use std::{hint::black_box, time::Instant};

use tracing_subscriber::layer::SubscriberExt as _;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

const TIMES: u32 = 1_000_000;

/// The best of several runs, in nanoseconds each: anything slower is the machine's doing.
fn nanos(mut work: impl FnMut()) -> f64 {
    let run = |_| {
        let started = Instant::now();
        (0..TIMES).for_each(|_| work());
        started.elapsed().as_secs_f64() * 1e9 / f64::from(TIMES)
    };
    (0..9).map(run).fold(f64::INFINITY, f64::min)
}

fn measure(name: &str) {
    let held = tracing::info_span!("held");
    let polled = nanos(|| drop(black_box(held.enter())));
    let whole = nanos(|| drop(black_box(tracing::info_span!("whole", task = "one").entered())));
    println!("{name:<24} polled {polled:6.1} ns   made and closed {whole:6.1} ns");
}

fn main() {
    tracing::subscriber::with_default(tracing_subscriber::registry(), || measure("spans alone"));
    let counted = tracing_subscriber::registry().with(flotilla_tracing::allocations::layer());
    tracing::subscriber::with_default(counted, || measure("with their allocations"));
}

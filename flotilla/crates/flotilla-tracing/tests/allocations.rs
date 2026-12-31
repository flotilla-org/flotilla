//! What the allocation layer gives each operation, with the counting allocator installed: a target
//! of its own, because both are the whole process's.

use std::{
    future::Future,
    hint::black_box,
    io,
    pin::{pin, Pin},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll, Waker},
    thread,
};

use flotilla_schema::reads::{attributed, caller, carry, carry_task, within};
use flotilla_tracing::{
    allocations::{self, report, traced, Allocated, Report},
    json_layer, SdkTracerProvider, TracerProvider as _,
};
use rigging_alloc::CountingAllocator;
use span_exporter::InMemorySpanExporter;
use tracing::{info_span, Dispatch, Instrument};
use tracing_subscriber::{filter::filter_fn, layer::SubscriberExt, Layer};

#[path = "../../../tests/support/span_exporter.rs"]
mod span_exporter;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// One test at a time: they compare the whole process's lines.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn allocate(bytes: usize) {
    drop(black_box(vec![1_u8; bytes]));
}

fn counted() -> Dispatch {
    Dispatch::new(tracing_subscriber::registry().with(allocations::layer()))
}

/// How many times `operation` ran, and what it holds.
fn line(report: &Report, operation: &str) -> (u64, Allocated) {
    report.operations.iter().find(|line| line.operation == operation).map_or((0, Allocated::default()), |line| (line.runs, line.allocated))
}

/// Ready at its second poll.
fn once_pending() -> impl Future<Output = ()> {
    let mut polled = false;
    std::future::poll_fn(move |_| match std::mem::replace(&mut polled, true) {
        true => Poll::Ready(()),
        false => Poll::Pending,
    })
}

#[test]
fn an_allocation_counts_for_the_innermost_span() {
    let _alone = alone();
    let _default = tracing::dispatcher::set_default(&counted());
    let outer = info_span!("innermost.outer");
    let inner = info_span!("innermost.inner");
    outer.in_scope(|| {
        allocate(1000);
        inner.in_scope(|| allocate(20_000));
        inner.in_scope(|| allocate(20_000));
        allocate(300);
    });
    let report = report();
    let (runs, outer) = line(&report, "innermost.outer");
    assert_eq!((runs, outer.freed_bytes), (1, 1300));
    assert!((1300..2300).contains(&outer.bytes), "its own, and at most what keeping its inner spans takes: {outer:?}");
    let (runs, inner) = line(&report, "innermost.inner");
    assert_eq!((runs, inner.bytes, inner.allocations), (1, 40_000, 2), "one span entered twice ran once");
}

/// A task polled on two threads, in a span the first thread's other work is not in.
#[test]
fn a_task_adds_up_over_the_threads_that_poll_it() {
    let _alone = alone();
    let dispatch = counted();
    let mut task: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(tracing::dispatcher::with_default(&dispatch, || {
        async {
            allocate(5000);
            once_pending().await;
            allocate(700);
        }
        .instrument(info_span!("polled"))
    }));
    let poll = |task: &mut Pin<Box<dyn Future<Output = ()> + Send>>| {
        tracing::dispatcher::with_default(&dispatch, || task.as_mut().poll(&mut Context::from_waker(Waker::noop())))
    };
    assert_eq!(poll(&mut task), Poll::Pending);
    assert_eq!(line(&report(), "polled").1.bytes, 5000, "counted while the task still runs");
    allocate(90_000);
    thread::scope(|scope| scope.spawn(|| assert_eq!(poll(&mut task), Poll::Ready(()))).join().expect("second poll"));
    assert_eq!(
        line(&report(), "polled"),
        (1, Allocated { bytes: 5700, allocations: 2, freed_bytes: 5700, frees: 2, most_held_bytes: Some(5000) })
    );
}

/// Every line, with spans entered and left on several threads, others inside no span, and one
/// still running as the report is made.
#[test]
fn the_lines_add_up_to_the_process_total() {
    let _alone = alone();
    let dispatch = counted();
    let _default = tracing::dispatcher::set_default(&dispatch);
    let before = report();
    let began = rigging_alloc::process().sum();
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                tracing::dispatcher::with_default(&dispatch, || {
                    for _ in 0..500 {
                        info_span!("adds up.outer").in_scope(|| {
                            allocate(2000);
                            info_span!("adds up.inner").in_scope(|| allocate(1000));
                        });
                        allocate(500);
                    }
                })
            });
        }
        scope.spawn(|| (0..500).for_each(|_| allocate(3000)));
    });
    let running = info_span!("adds up.running").entered();
    allocate(1 << 20);
    let after = report();
    drop(running);

    // More, if anything was given to two lines. What was given to none is in `running`.
    for of in [
        |line: &Allocated| line.bytes,
        |line: &Allocated| line.allocations,
        |line: &Allocated| line.freed_bytes,
        |line: &Allocated| line.frees,
    ] {
        let lines = after.operations.iter().map(|line| of(&line.allocated)).sum::<u64>() + of(&after.outside) + of(&after.running);
        assert_eq!(lines, of(&after.total));
    }
    let independent = rigging_alloc::process().sum().since(&began).allocated_bytes;
    let made = after.total.bytes - before.total.bytes;
    assert!(made.abs_diff(independent) < 100_000, "the report's total is the allocator's: {made} of {independent}");
    let (runs, outer) = line(&after, "adds up.outer");
    assert_eq!(runs, 2000);
    assert!((2000 * 2000..2000 * 3000).contains(&outer.bytes), "its own, and what making its inner spans takes: {outer:?}");
    assert_eq!(line(&after, "adds up.inner").1.bytes, 2000 * 1000);
    let running = after.running.bytes;
    assert!((1 << 20..(1 << 20) + 100_000).contains(&running), "the running span's, and what making the report takes: {running}");
    let outside = after.outside.bytes - before.outside.bytes;
    assert!(outside >= 2000 * 500 + 500 * 3000, "{outside}");
}

/// A closing span adds its total to its parent, and both go out with the exported span. A scope
/// that only names an operation is counted and exported nowhere: a span in it starts a trace.
#[test]
fn exported_spans_carry_their_cost_and_operations_stay_out_of_traces_and_logs() {
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);
    impl io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("log").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let _alone = alone();
    let (exporter, log) = (InMemorySpanExporter::default(), Log::default());
    let provider = SdkTracerProvider::builder().with_simple_exporter(exporter.clone()).build();
    let writer = log.clone();
    let subscriber = tracing_subscriber::registry()
        .with(allocations::layer())
        .with(flotilla_tracing::layer().with_tracer(provider.tracer("allocations")).with_filter(filter_fn(traced)))
        .with(json_layer(move || writer.clone()));
    tracing::subscriber::with_default(subscriber, || {
        within(&caller("a loop"), || {
            info_span!("exported.parent").in_scope(|| {
                allocate(1000);
                info_span!("exported.child").in_scope(|| {
                    allocate(1 << 20);
                    tracing::info!("in the child");
                });
            });
        });
    });
    let spans = exporter.get_finished_spans().expect("spans");
    assert_eq!(spans.iter().map(|span| span.name.as_ref()).collect::<Vec<_>>(), ["exported.child", "exported.parent"]);
    let attribute = |span: usize, name: &str| {
        let value = spans[span].attributes.iter().find(|attribute| attribute.key.as_str() == name).map(|attribute| &attribute.value);
        match value {
            Some(opentelemetry::Value::I64(value)) => *value,
            other => panic!("{name}: {other:?}"),
        }
    };
    assert!(attribute(0, "alloc.self_bytes") >= 1 << 20);
    assert_eq!(attribute(0, "alloc.bytes"), attribute(0, "alloc.self_bytes"));
    assert_eq!(attribute(1, "alloc.bytes"), attribute(1, "alloc.self_bytes") + attribute(0, "alloc.bytes"));
    assert_eq!(attribute(1, "alloc.count"), attribute(1, "alloc.self_count") + attribute(0, "alloc.count"));
    assert_eq!(spans[1].parent_span_id, opentelemetry::trace::SpanId::INVALID, "the root of its trace");
    let log = String::from_utf8(log.0.lock().expect("log").clone()).expect("UTF-8");
    assert!(log.contains("exported.child") && !log.contains("a loop"), "{log}");
}

/// The named scopes reads are counted by are operations: async, on this thread, and carried with
/// the current span to another.
#[test]
fn a_named_scope_is_an_operation() {
    let _alone = alone();
    let dispatch = counted();
    let _default = tracing::dispatcher::set_default(&dispatch);
    let on_another_thread = |work: Box<dyn FnOnce() + Send>| {
        let dispatch = dispatch.clone();
        thread::spawn(move || tracing::dispatcher::with_default(&dispatch, work)).join().expect("thread");
    };
    within(&caller("scope: here"), || allocate(1000));
    let mut task = pin!(attributed(caller("scope: task"), async { allocate(2000) }));
    assert_eq!(task.as_mut().poll(&mut Context::from_waker(Waker::noop())), Poll::Ready(()));
    let carried = within(&caller("scope: carried"), || carry(|| allocate(4000)));
    on_another_thread(Box::new(carried));
    let in_span = within(&caller("scope: outer"), || info_span!("scope.span", task = "carried").in_scope(|| carry(|| allocate(8000))));
    on_another_thread(Box::new(in_span));

    let report = report();
    let held = |operation| line(&report, operation).1.bytes;
    assert_eq!((held("scope: here"), held("scope: task")), (1000, 2000));
    assert!((4000..5000).contains(&held("scope: carried")), "{}", held("scope: carried"));
    assert!((8000..9000).contains(&held("scope.span carried")), "{}", held("scope.span carried"));
    assert_eq!(line(&report, "scope: carried").0, 1, "carrying starts no second run");
}

/// A read inside a named scope opens the scope again: what it allocates is still the work's of the
/// span between the two.
#[test]
fn a_scope_opened_again_inside_itself_is_not_another_run() {
    let _alone = alone();
    let _subscriber = tracing::dispatcher::set_default(&counted());
    let scope = caller("again: scope");
    within(&scope, || {
        info_span!("again.pass").in_scope(|| {
            within(&scope, || allocate(100_000));
            within(&caller("again: other"), || within(&scope, || allocate(50_000)));
        });
    });
    let report = report();
    // Making the other two spans allocates a little.
    let pass = line(&report, "again.pass").1.bytes;
    assert!((100_000..110_000).contains(&pass), "{pass}");
    let (runs, allocated) = line(&report, "again: scope");
    assert_eq!(runs, 2, "another scope in between makes it a run of its own");
    assert!((50_000..60_000).contains(&allocated.bytes), "{allocated:?}");
}

// A span with its operation's name, begun under another span inside a run of it, is part of the run.
// What a carried task allocates on another thread counts for the operation it was carried from.
#[test]
fn work_carried_from_a_run_is_part_of_it() {
    let _alone = alone();
    let dispatch = counted();
    tracing::dispatcher::with_default(&dispatch, || {
        let task = within(&caller("a command"), || {
            info_span!(parent: None, "received").in_scope(|| {
                info_span!("answer", operation = "a command").in_scope(|| {
                    allocate(1000);
                    carry_task(async { allocate(1 << 20) })
                })
            })
        });
        let dispatch = dispatch.clone();
        let polled = thread::spawn(move || {
            tracing::dispatcher::with_default(&dispatch, || pin!(task).as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready())
        });
        assert!(polled.join().expect("the other thread"));
    });
    let report = report();
    let (runs, cost) = line(&report, "a command");
    assert_eq!(runs, 1);
    assert!(cost.bytes >= 1000 + (1 << 20), "{} bytes", cost.bytes);
    assert_eq!(line(&report, "answer").0, 0);
}

fn most_held(operation: &str) -> u64 {
    line(&report(), operation).1.most_held_bytes.expect("counted")
}

/// `bytes`, and a little that making spans takes.
fn about(bytes: u64) -> std::ops::Range<u64> {
    bytes..bytes + 4_000
}

/// A run's buffer grows over its polls, on two threads, and its next run starts from nothing.
#[test]
fn a_run_holds_what_it_keeps_from_one_poll_to_the_next() {
    let _alone = alone();
    let dispatch = counted();
    let _default = tracing::dispatcher::set_default(&dispatch);
    for _ in 0..3 {
        let mut task = Box::pin(
            async {
                let first = black_box(vec![1_u8; 300_000]);
                once_pending().await;
                let second = black_box(vec![1_u8; 200_000]);
                drop((first, second));
                allocate(400_000);
            }
            .instrument(info_span!("held.polled")),
        );
        let mut poll = || tracing::dispatcher::with_default(&dispatch, || task.as_mut().poll(&mut Context::from_waker(Waker::noop())));
        assert_eq!(poll(), Poll::Pending);
        thread::scope(|scope| scope.spawn(|| assert_eq!(poll(), Poll::Ready(()))).join().expect("second poll"));
    }
    assert_eq!(most_held("held.polled"), 500_000);
}

/// A span holds its own; what it leaves as it closes is the span's it was in.
#[test]
fn what_a_span_leaves_passes_to_the_one_it_was_in() {
    let _alone = alone();
    let _default = tracing::dispatcher::set_default(&counted());
    info_span!("left.outer").in_scope(|| {
        let own = black_box(vec![1_u8; 100_000]);
        let answer = info_span!("left.inner").in_scope(|| {
            allocate(500_000);
            black_box(vec![1_u8; 300_000])
        });
        drop(own);
        let written = black_box(vec![1_u8; 300_000]);
        drop((answer, written));
        allocate(550_000);
    });
    assert_eq!(most_held("left.inner"), 500_000);
    assert!(about(600_000).contains(&most_held("left.outer")), "{}", most_held("left.outer"));
}

/// Freeing what another run allocated hides nothing this one allocates.
#[test]
fn freeing_what_others_allocated_takes_nothing_below_zero() {
    let _alone = alone();
    let _default = tracing::dispatcher::set_default(&counted());
    let given = black_box(vec![1_u8; 1_000_000]);
    info_span!("given").in_scope(|| {
        drop(given);
        allocate(700_000);
    });
    assert_eq!(most_held("given"), 700_000);
}

/// A loop hands on all it makes. Its scope starts over at each poll, and work in no span as it
/// is left for one, so neither adds up.
#[test]
fn a_loop_and_work_outside_spans_start_over() {
    let _alone = alone();
    // A thread of its own: what earlier work outside held is not this test's.
    let dispatch = counted();
    let outside = || report().outside.most_held_bytes.expect("counted");
    let before = outside();
    thread::spawn(move || {
        tracing::dispatcher::with_default(&dispatch, || {
            let mut handed = Vec::with_capacity(100);
            let mut task = pin!(attributed(caller("held: loop"), async {
                for _ in 0..50 {
                    handed.push(black_box(vec![1_u8; 200_000]));
                    once_pending().await;
                }
            }));
            let mut kept = Vec::with_capacity(100);
            while task.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending() {
                kept.push(black_box(vec![1_u8; 3_000_000]));
            }
        });
    })
    .join()
    .expect("thread");
    assert!(about(200_000).contains(&most_held("held: loop")), "{}", most_held("held: loop"));
    let outside = outside();
    assert!((3_000_000..3_100_000).contains(&outside), "{outside}, {before} before");
}

#[test]
fn a_span_still_running_shows_what_it_has_held() {
    let _alone = alone();
    let _default = tracing::dispatcher::set_default(&counted());
    let running = info_span!("held.running").entered();
    allocate(2_000_000);
    let held = report().running.most_held_bytes.expect("counted");
    drop(running);
    assert!(about(2_000_000).contains(&held), "{held}");
    assert_eq!(report().running.most_held_bytes, Some(0));
}
